struct CopyTask {
    from: PathBuf,
    to: PathBuf,
    /// Cross-volume move: unlink the source after the copy succeeded.
    move_after: bool,
}

/// Try every worker's queue without blocking first. Only when all queues are
/// full do we block on one of them, which is the memory ceiling (128 × N).
/// `try_send` gives the task back on Full/Disconnected, so no cloning needed.
///
/// The round-robin start matters: always probing sender[0] first would keep
/// that one queue busy forever while the other three workers sit idle, i.e.
/// the "parallel" pipeline would silently degrade to one worker.
fn dispatch(senders: &[SyncSender<CopyTask>], mut task: CopyTask) -> bool {
    if senders.is_empty() { return false; }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let start = NEXT.fetch_add(1, Ordering::Relaxed) % senders.len();
    for k in 0..senders.len() {
        let s = &senders[(start + k) % senders.len()];
        match s.try_send(task) {
            Ok(()) => return true,
            Err(TrySendError::Full(t)) | Err(TrySendError::Disconnected(t)) => { task = t; }
        }
    }
    senders[start].send(task).is_ok()
}

fn auto_policy_for_bucket(
    policy: CopyPolicy,
    candidate: Option<AutoCandidate>,
    bucket: &str,
) -> CopyPolicy {
    if policy == CopyPolicy::Auto {
        candidate.filter(|c| c.bucket == bucket).map(|c| c.policy).unwrap_or(policy)
    } else {
        policy
    }
}

fn may_probe_bucket(bucket: &str, has_history: bool) -> bool {
    has_history || !matches!(bucket, "remote_large" | "removable_large")
}

/// 文件边界处给自动模式一次纠偏机会。worker 在下一个文件会读到新的候选。
/// 分桶必须使用该文件真实的源/目的路径，不能假设所有文件都在同卷。
fn auto_probe(p: &Arc<Progress>, size: u64, from: &Path, to: &Path) {
    let same = same_volume(from, to);
    let source = classify_drive(from);
    let dest = classify_drive(to);
    let bucket = autopilot::bucket(size, same, size.is_multiple_of(4096), source, dest);
    if !may_probe_bucket(bucket, autopilot::best(bucket).is_some()) { return; }
    if let Some(next) = autopilot::should_switch(
        p, bucket, p.thread_limit, p.files_done.load(Ordering::Relaxed)) {
        if let Ok(mut g) = p.auto_candidate.lock() {
            *g = Some(AutoCandidate { bucket, policy: next });
        }
    }
}

/// Sample top-level source sizes off the UI thread. Only `run_job` calls this
/// in production; `submit` must remain free of filesystem I/O.
fn sample_average_source_size(sources: &[PathBuf]) -> u64 {
    const SAMPLE: usize = 64;
    let sampled = sources.len().min(SAMPLE);
    if sampled == 0 { return 0; }
    let total = sources.iter().take(SAMPLE).fold(0u64, |total, source| {
        let size = match std::fs::metadata(source) {
            Ok(m) if m.is_file() => m.len(),
            // A directory's real size is unknown until the worker walks it.
            Ok(m) if m.is_dir() => 64 * 1024,
            _ => 4096,
        };
        total.saturating_add(size)
    });
    total / sampled as u64
}

/// Auto 无历史时的纯启发式：只有"多且小"（≥16 个且平均 <8 MiB）
/// 才上高并发，其余单线程；结果始终钳制在安全线程上限内。
fn heuristic_batch_workers(files: usize, avg_source_size: u64, limit: usize) -> usize {
    let limit = limit.clamp(1, 16);
    if files >= 16 && avg_source_size < 8 * 1024 * 1024 {
        limit.clamp(1, 8)
    } else {
        1
    }
}

/// 多文件批量的 worker 数由策略决定。`Single`/`NoBuffer` 是严格单线程；
/// `Multi(n)` 用 n 个 worker 重叠文件 I/O；`Auto` 查实测基准挑最快策略，
/// 无历史时按来源平均大小选择保守启发式。所有结果都钳制到 `p.thread_limit`
/// （已按并发路数分摊的安全上限），防止线程/内存失控。
fn batch_workers(p: &Progress, avg_source_size: u64) -> usize {
    let limit = p.thread_limit.clamp(1, 16);
    let requested = p.policy.lock().ok().map(|g| *g).unwrap_or(CopyPolicy::Auto);
    match requested {
        CopyPolicy::Single | CopyPolicy::NoBuffer => 1,
        CopyPolicy::Multi(n) => (n as usize).clamp(1, limit),
        CopyPolicy::Auto => {
            // 优先用本机多文件实测历史。没有历史时按真机基准（E: NVMe
            // 同盘）的启发式：
            //   200×1 MiB   Single 0.129s → Multi8 0.034s（快 3.8×）
            //   40×16 MiB   各策略 0.19–0.20s（无差异）
            //   8×128 MiB   Single 0.266s 最快，多线程反而 0.34–0.44s
            // 故只有"多且小"（≥16 个且平均 <8 MiB）才上高并发，其余单线程。
            if let Some(w) = autopilot::best_batch_workers(p.files_total) {
                w.clamp(1, limit)
            } else {
                heuristic_batch_workers(p.files_total, avg_source_size, limit)
            }
        },
    }
}

fn ensure_dir(path: &Path, made: &mut HashSet<PathBuf>) -> Result<(), String> {
    if made.contains(path) { return Ok(()); }
    // `made` 只收录本次任务真正新建的目录（对齐 Explorer 的合并语义判断）：
    // 嵌套文件的冲突检测只在「目标目录已存在」时进行，新建目录里不可能
    // 有同名项，省掉整树 exists() 扫描。
    let existed = path.exists();
    // The DLL export is a one-line `create_dir_all` wrapper. Calling it here
    // would add an FFI hop plus a UTF-8 encode/decode for every directory,
    // which dominates a folder tree made of thousands of empty directories.
    // This is the same local, idempotent operation the core component uses.
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    if !existed { made.insert(path.to_path_buf()); }
    Ok(())
}

fn run_copy_task(p: &Arc<Progress>, task: &CopyTask, abort: &AtomicBool) -> Result<(), String> {
    control(p)?;
    #[cfg(windows)]
    fast_copy::copy(p, &task.from, &task.to, abort)?;
    #[cfg(not(windows))]
    {
        let _ = abort;
        copy_stream_fallback(p, &task.from, &task.to)?;
    }
    if task.move_after { loader::core_remove_file(&task.from)?; }
    p.files_done.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// 统计整棵源树的字节总量。`DirEntry::metadata` 在 Windows 上取自枚举缓存，
/// 不额外发系统调用，因此这次遍历几乎不花钱。
fn count_tree(p: &Arc<Progress>, root: &Path) -> Result<(), String> {
    const FLUSH: u64 = 64 * 1024 * 1024;
    let mut pending = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        control(p)?;
        let Ok(rd) = std::fs::read_dir(&dir) else { continue; };
        for de in rd.flatten() {
            match de.file_type() {
                Ok(ft) if ft.is_dir() => { stack.push(de.path()); continue; }
                Ok(ft) if ft.is_file() => {}
                _ => continue,
            }
            if let Ok(md) = de.metadata() { pending = pending.saturating_add(md.len()); }
            if pending >= FLUSH {
                p.total_live.fetch_add(pending, Ordering::Relaxed);
                pending = 0;
            }
        }
    }
    if pending > 0 { p.total_live.fetch_add(pending, Ordering::Relaxed); }
    Ok(())
}

/// 建分母：只有真正要复制的源才计数。同卷移动由 rename 短路，多遍历一棵
/// 大树会让本该 O(1) 的移动退化，所以跳过。
fn count_sources(p: &Arc<Progress>, sources: &[PathBuf], dest: &Path,
                 is_move: bool) -> Result<(), String> {
    for src in sources {
        control(p)?;
        if is_move && same_volume(src, dest) { continue; }
        let Ok(md) = std::fs::metadata(src) else { continue; };
        if md.is_dir() { count_tree(p, src)?; }
        else { p.total_live.fetch_add(md.len(), Ordering::Relaxed); }
    }
    Ok(())
}

/// 跳过项要从分母里扣掉，否则带跳过的任务永远到不了 100%。
fn discount_total(p: &Progress, bytes: u64) {
    if bytes == 0 { return; }
    let _ = p.total_live.try_update(Ordering::Relaxed, Ordering::Relaxed,
                                    |v| Some(v.saturating_sub(bytes)));
}

/// Iterative bounded walk + bounded parallel copy. The producer (this thread)
/// serialises path allocation and directory creation, so two workers can never
/// race for the same destination name; workers only touch disjoint files.
fn copy_or_move(p: &Arc<Progress>, sources: &[PathBuf], dest: Option<&Path>, is_move: bool,
                conflict: ConflictPolicy, avg_source_size: u64) -> Result<(), String> {
    let dest = dest.ok_or("缺少目标目录")?;
    // Explorer 会拒绝「目标位于源内部」的提交；放行会让生产者在往目标写入
    // 的同时遍历同一棵源树，递归复制直到塞满磁盘。
    for src in sources {
        if dest_inside_source(src, dest) {
            return Err(format!(
                "无法将「{}」复制或移动到其自身内部，请选择其他目标文件夹",
                src.file_name().map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| src.to_string_lossy().into_owned())));
        }
    }
    // 先把真正要复制的树数清，分母一次到位。生产者受有界队列背压，边数边拷
    // 时分母永远只比 done 大几 MB，比例被钳在 99%，大量文件的进度就此不动。
    count_sources(p, sources, dest, is_move)?;
    p.counting.store(false, Ordering::Relaxed);
    // Single file: no worker thread and no queue. For a 1 KiB file a thread
    // spawn plus a channel hop would be a large fraction of the whole copy.
    if sources.len() == 1 {
        let name = sources[0].file_name().map(|n| n.to_string_lossy().into_owned());
        if let (Some(_), Ok(md)) = (name, std::fs::metadata(&sources[0])) {
            if !md.is_dir() {
                let mut used = HashSet::new();
                let Some(to) = resolve_top(&sources[0], dest, conflict, is_move,
                                           &mut used, p) else { return Ok(()); };
                let size = md.len();
                // 同卷移动走 rename 短路，不计入统计，命中时分子分母同时补齐。
                if is_move && loader::core_rename(&sources[0], &to).is_ok() {
                    p.total_live.fetch_add(size, Ordering::Relaxed);
                    p.done.fetch_add(size, Ordering::Relaxed);
                    p.files_done.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                let no_abort = AtomicBool::new(false);
                let task = CopyTask { from: sources[0].clone(), to, move_after: is_move };
                return run_copy_task(p, &task, &no_abort);
            }
        }
    }
    // Worker count follows the selected copy policy (safe-clamped). A single
    // large file is already handled above by one synchronous kernel call.
    let workers = batch_workers(p, avg_source_size);
    let mut senders: Vec<SyncSender<CopyTask>> = Vec::with_capacity(workers);
    let mut receivers = Vec::with_capacity(workers);
    for _ in 0..workers {
        let (tx, rx) = sync_channel::<CopyTask>(128);
        senders.push(tx);
        receivers.push(rx);
    }

    let abort = Arc::new(AtomicBool::new(false));
    let job_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut moved_trees: Vec<PathBuf> = Vec::new();

    let produced: Result<(), String> = std::thread::scope(|scope| {
        for rx in receivers.drain(..) {
            let p = p.clone();
            let abort = abort.clone();
            let job_err = job_err.clone();
            scope.spawn(move || {
                while let Ok(task) = rx.recv() {
                    if p.cancelled.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Err(e) = run_copy_task(&p, &task, &abort) {
                        if e != CANCEL_TOKEN {
                            if let Ok(mut g) = job_err.lock() {
                                if g.is_none() { *g = Some(e); }
                            }
                            abort.store(true, Ordering::Relaxed);
                        }
                        break;
                    }
                }
            });
        }
        let r = produce_tasks(p, &senders, sources, dest, is_move, conflict, &abort, &mut moved_trees);
        p.counting.store(false, Ordering::Relaxed);
        // Closing every sender drains the workers and joins them at scope end.
        senders.clear();
        r
    });

    let reported_err = job_err.lock().ok().and_then(|g| g.clone());
    // Never remove a source tree after a failed / cancelled / aborted move:
    // some files may not have been copied yet. The original serial worker had
    // the same guarantee because `?` returned before `core_remove_tree`.
    let clean = reported_err.is_none()
        && produced.is_ok()
        && !p.cancelled.load(Ordering::Relaxed)
        && !abort.load(Ordering::Relaxed);
    if let Some(e) = reported_err { return Err(e); }
    produced?;
    // Cross-volume directory moves: files are already unlinked by the workers,
    // only the empty source tree remains.
    if clean {
        for d in moved_trees { let _ = loader::core_remove_tree(&d); }
    }
    Ok(())
}

fn produce_tasks(
    p: &Arc<Progress>,
    senders: &[SyncSender<CopyTask>],
    sources: &[PathBuf],
    dest: &Path,
    is_move: bool,
    conflict: ConflictPolicy,
    abort: &AtomicBool,
    moved_trees: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut made: HashSet<PathBuf> = HashSet::new();
    let mut used: HashSet<PathBuf> = HashSet::new();
    // 嵌套层级各自的候选名登记表（KeepBoth 的 `X - 副本 (i)` 序列按目录隔离）。
    let mut nested_used: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();
    for src in sources {
        control(p)?;
        if abort.load(Ordering::Relaxed) { break; }
        let md = std::fs::metadata(src).ok();
        let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = md.as_ref().map(|m| m.len()).unwrap_or(0);

        if is_dir {
            let Some(root) = resolve_top(src, dest, conflict, is_move, &mut used, p) else { continue };
            // Same-volume directory move is a single metadata operation.
            // Reading even one file here would be a massive regression for a
            // folder containing thousands of items.
            if is_move && loader::core_rename(src, &root).is_ok() {
                p.total_live.fetch_add(64 * 1024, Ordering::Relaxed);
                p.done.fetch_add(64 * 1024, Ordering::Relaxed);
                p.files_done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            ensure_dir(&root, &mut made)?;
            let mut stack: VecDeque<(PathBuf, PathBuf)> = VecDeque::new();
            stack.push_back((src.clone(), root));
            while let Some((dir, target)) = stack.pop_front() {
                control(p)?;
                if abort.load(Ordering::Relaxed) { break; }
                ensure_dir(&target, &mut made)?;
                let rd = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
                let mut subdirs: Vec<(PathBuf, PathBuf)> = Vec::new();
                for de in rd.flatten() {
                    control(p)?;
                    if abort.load(Ordering::Relaxed) { break; }
                    // file_type() comes from the FindFirstFile/FindNextFile
                    // cache - zero extra syscalls, unlike path.is_dir() +
                    // path.is_file() which used to stat every entry twice.
                    let ft = match de.file_type() { Ok(f) => f, Err(_) => continue };
                    let path = de.path();
                    let to = target.join(de.file_name());
                    if ft.is_dir() {
                        subdirs.push((path, to));
                        continue;
                    }
                    let mut to = to;
                    let size = de.metadata().map(|m| m.len()).unwrap_or(0);
                    // 冲突检测只需针对「目标目录已存在」的层级：ensure_dir
                    // 刚新建的目录（made 含 target）里不可能有同名项，直接
                    // 跳过 exists() 探测。
                    if !made.contains(&target) && to.exists() {
                        match conflict {
                            ConflictPolicy::Replace => {}
                            ConflictPolicy::Skip => {
                                p.skipped.fetch_add(1, Ordering::Relaxed);
                                p.files_done.fetch_add(1, Ordering::Relaxed);
                                discount_total(p, size);
                                continue;
                            }
                            ConflictPolicy::KeepBoth => {
                                let leaf = path.file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let used = nested_used.entry(target.clone())
                                    .or_insert_with(HashSet::new);
                                to = alloc_dest(&target, &leaf, used);
                            }
                        }
                    }
                    let task = CopyTask { from: path, to, move_after: is_move };
                    auto_probe(p, size, &task.from, &task.to);
                    if !dispatch(senders, task) { return Ok(()); }
                }
                for pair in subdirs { stack.push_back(pair); }
            }
            // Only a fully walked tree is safe to remove later.
            if is_move && !abort.load(Ordering::Relaxed)
                && !p.cancelled.load(Ordering::Relaxed) {
                moved_trees.push(src.clone());
            }
        } else {
            let Some(to) = resolve_top(src, dest, conflict, is_move, &mut used, p) else {
                discount_total(p, size);
                continue;
            };
            // Same-volume rename: no bytes are read at all.
            if is_move && loader::core_rename(src, &to).is_ok() {
                p.total_live.fetch_add(size, Ordering::Relaxed);
                p.done.fetch_add(size, Ordering::Relaxed);
                p.files_done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let task = CopyTask { from: src.clone(), to, move_after: is_move };
            auto_probe(p, size, &task.from, &task.to);
            if !dispatch(senders, task) { return Ok(()); }
        }
    }
    Ok(())
}

/// Delete to the recycle bin in batches. `trash::delete(path)` internally
/// creates one COM `IFileOperation` per call; for 5 000 small files that is
/// 5 000 COM object creations plus 5 000 `PerformOperations` calls. One
/// `trash::delete_all` per 64 items collapses that into ~78 Shell operations.
/// A failed batch falls back to per-item handling so permission errors still
/// reach the existing single UAC prompt path.
/// 删除任务每处理完一项就同时推进字节位（条目计数）和文件计数。
/// 快路径以前只推文件数，导致 done 在整段删除里恒为 0。
fn credit_delete_item(p: &Progress) {
    p.done.fetch_add(1, Ordering::Relaxed);
    p.files_done.fetch_add(1, Ordering::Relaxed);
}

fn delete_all(p: &Arc<Progress>, sources: &[PathBuf]) -> Result<(), String> {
    const BATCH: usize = 64;
    let mut denied: Vec<PathBuf> = Vec::new();
    // Non-permission failures are collected rather than returned on the spot:
    // one file held open by another program used to abort the whole job and
    // leave the remaining items untouched.
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    // Fast path first: on a local NTFS drive whose bin is already laid out for
    // this user, an item goes to the bin by writing its `$I` record and
    // renaming it, without the copy engine visiting (and antivirus scanning)
    // every file inside. Anything the fast path can't prove safe stays in
    // `left` and goes through the engine below.
    let mut fast = crate::fast_recycle::Batch::default();
    let mut left: Vec<PathBuf> = Vec::new();
    for s in sources {
        control(p)?;
        // 删除是条目型任务：每处理完一项就推进一次 done，否则快路径下
        // 整个删除过程 done 恒为 0，窗口只会从 0% 直接闪到 100%。
        if !s.exists() { credit_delete_item(p); continue; }
        match fast.recycle(s) {
            Some(_) => credit_delete_item(p),
            None => left.push(s.clone()),
        }
    }
    fast.finish();

    for batch in left.chunks(BATCH) {
        control(p)?;
        // One IFileOperation over a directory tree can block for seconds with
        // no cancel point (the reason recycle::run_chunked handles Shell
        // items one at a time). Batching is only safe for plain files.
        let contains_tree = batch.iter().any(|x| x.is_dir());
        let batched = !contains_tree
            && trash::delete_all(batch.iter().map(|x| x.as_path())).is_ok();
        if batched {
            for _ in 0..batch.len() { credit_delete_item(p); }
        } else {
            for s in batch {
                // A partially successful IFileOperation may already have
                // removed some of the batch; do not report those as failures.
                if !s.exists() { credit_delete_item(p); continue; }
                match crate::recycle::trash_path(s) {
                    Ok(()) => {}
                    // C:\ 根目录 / Program Files 等受限位置先攒起来，循环结束后
                    // 只提权一次。逐项提权会弹 N 个 UAC，看起来就是「卡 N 下」。
                    Err(e) if crate::recycle::is_denied(&e) => denied.push(s.clone()),
                    Err(e) => failed.push((s.clone(), e.to_string())),
                }
                credit_delete_item(p);
            }
        }
    }
    if !failed.is_empty() {
        return Err(explain_delete_failures(&failed));
    }
    if denied.is_empty() { return Ok(()); }
    crate::notify::push(
        format!("{} 项需要管理员权限，正在请求授权…", denied.len()), false);
    crate::newitem::elevate_trash_batch(&denied)?;
    crate::notify::push("已以管理员权限移入回收站".into(), false);
    Ok(())
}

/// Turns failed deletes into one readable message. "Access denied" on a file a
/// program holds open is reported as such, with the program's name and PID, so
/// the user knows what to close instead of seeing a bare error code.
///
/// Lookups are capped: each one walks the folder for a lock, and a failed batch
/// of thousands must not turn into minutes of extra work.
fn explain_delete_failures(failed: &[(PathBuf, String)]) -> String {
    const SHOW: usize = 3;
    let mut parts = Vec::new();
    for (path, err) in failed.iter().take(SHOW) {
        let name = path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let holders = crate::filelock::holders(path);
        if holders.is_empty() {
            parts.push(format!("{name}：{err}"));
        } else {
            let who = holders.iter().take(2)
                .map(|h| format!("{} (PID {})", h.name, h.pid))
                .collect::<Vec<_>>().join("、");
            let more = if holders.len() > 2 { " 等" } else { "" };
            parts.push(format!("{name} 被 {who}{more} 占用"));
        }
    }
    let tail = if failed.len() > SHOW {
        format!(" 等 {} 项", failed.len())
    } else {
        String::new()
    };
    format!("{} 项无法删除：{}{tail}", failed.len(), parts.join("；"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(id: u64, total: u64) -> Arc<Progress> {
        Arc::new(Progress {
            id, kind: OpKind::Copy, label: "copy".into(), detail: String::new(),
            started: Instant::now(), done: Arc::new(AtomicU64::new(0)), total,
            total_live: Arc::new(AtomicU64::new(0)),
            counting: AtomicBool::new(false),
            unit: OpUnit::Bytes, total_bytes: total,
            files_done: Arc::new(AtomicUsize::new(0)), files_total: 1,
            skipped: Arc::new(AtomicUsize::new(0)),
            finished: Arc::new(AtomicBool::new(false)),
            policy: Arc::new(Mutex::new(CopyPolicy::Single)),
            effective_policy: Arc::new(Mutex::new(CopyPolicy::Single)),
            auto_candidate: Arc::new(Mutex::new(None)),
            auto_tried: Arc::new(Mutex::new(Vec::new())),
            thread_limit: effective_thread_limit(4),
            finished_at: Arc::new(Mutex::new(None)),
            reported: AtomicBool::new(false),
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
        })
    }

    fn finished_card(at: Instant) -> Arc<Progress> {
        let p = progress(1, 4096);
        p.done.store(4096, Ordering::Relaxed);
        p.finished.store(true, Ordering::Relaxed);
        if let Ok(mut g) = p.finished_at.lock() { *g = Some(at); }
        p
    }

    #[test]
    fn submit_does_not_stat_on_ui_thread() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let missing = std::env::temp_dir()
            .join(format!("zenfile-task7-missing-{}-{nonce}", std::process::id()));
        assert!(!missing.exists(), "test source must not exist");

        let mut q = OpQueue::new();
        q.submit(OpKind::Copy, vec![missing], None);
        let job = q.pending.front().expect("job queued");
        assert_eq!(job.total, 0, "submit must leave byte total for the worker");
        assert_eq!(job.total_bytes, 0, "submit must not sample source sizes");
        assert_eq!(job.files, 1, "source count is known without filesystem I/O");
    }

    fn missing_download_dest() -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "zf-task7-download-missing-{}-{nonce}",
            std::process::id()
        ))
    }

    fn download_spec(dest: PathBuf) -> crate::cloud::download::DownloadSpec {
        crate::cloud::download::DownloadSpec {
            provider: "mock".into(),
            remote_path: "/readme.txt".into(),
            dest,
            size: 4 * 1024 * 1024,
        }
    }

    #[test]
    fn submit_download_records_remote_metadata_without_network_or_filesystem_io() {
        let dest = missing_download_dest();
        assert!(!dest.exists(), "download destination must not exist before submit");
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));

        q.submit_download(download_spec(dest.clone()));

        assert!(!dest.exists(), "submit must not create destination directories or files");
        assert!(q.active.is_empty(), "submit must not start network work");
        let job = q.pending.front().expect("download job queued");
        assert_eq!(job.kind, OpKind::Download);
        assert_eq!(job.total, 4 * 1024 * 1024);
        assert_eq!(job.unit, OpUnit::Bytes);
        assert_eq!(job.files, 1);
        assert_eq!(job.detail, format!("mock · /readme.txt → {}", dest.display()));
        let spec = job.cloud_download.as_ref().expect("download spec retained");
        assert_eq!(spec.dest, dest);
        assert_eq!(spec.size, 4 * 1024 * 1024);
        let p = start_job(7, job, 1);
        assert_eq!(p.kind, OpKind::Download);
        assert!(!p.counting.load(Ordering::Relaxed));
        assert_eq!(p.total, 4 * 1024 * 1024);
        assert_eq!(p.files_total, 1);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn submit_download_job_dispatches_through_installed_manager() {
        let root = missing_download_dest();
        let dest = root.join("file.bin");
        let manager = Arc::new(crate::cloud::CloudManager::with_vault(
            crate::cloud::creds::Vault::new(root.join("vault")),
        ));
        manager.sessions.lock().unwrap().insert(
            "mock".into(),
            crate::cloud::provider::Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: None,
            },
        );
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::clone(&manager));
        q.submit_download(crate::cloud::download::DownloadSpec {
            provider: "mock".into(),
            remote_path: "/readme.txt".into(),
            dest: dest.clone(),
            size: 1024 * 1024,
        });
        let job = q.pending.pop_front().expect("download job queued");
        let p = start_job(9, &job, 1);

        run_job(p.clone(), job, Some(manager), q.download_dests.clone());

        assert!(p.finished.load(Ordering::Relaxed));
        assert!(
            p.error.lock().unwrap().is_none(),
            "download dispatch error: {:?}",
            p.error.lock().unwrap()
        );
        assert_eq!(p.done.load(Ordering::Relaxed), 1024 * 1024);
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), 1024 * 1024);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn submit_download_allocates_distinct_pending_names_without_probing_disk() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));

        q.submit_download(download_spec(dest.clone()));
        q.submit_download(download_spec(dest.clone()));

        assert_eq!(q.pending.len(), 2);
        let first = q.pending[0].cloud_download.as_ref().unwrap().dest.clone();
        let second = q.pending[1].cloud_download.as_ref().unwrap().dest.clone();
        assert_eq!(first, dest);
        assert_ne!(first, second);
        assert!(!first.exists() && !second.exists());
    }

    #[test]
    fn submit_download_case_aliases_get_distinct_destinations() {
        let dest = missing_download_dest().join("File.bin");
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));

        q.submit_download(download_spec(dest.clone()));
        q.submit_download(download_spec(dest.with_file_name("file.bin")));

        let first = q.pending[0].cloud_download.as_ref().unwrap().dest.clone();
        let second = q.pending[1].cloud_download.as_ref().unwrap().dest.clone();
        assert_eq!(first, dest);
        assert_eq!(second, dest.with_file_name("file - 副本 (2).bin"));
        assert!(!first.exists() && !second.exists());
    }

    #[test]
    fn submit_download_failure_releases_destination_for_retry() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
        q.submit_download(download_spec(dest.clone()));

        q.tick();
        let worker = q.active[0].clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.finished.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(worker.finished.load(Ordering::Relaxed), "worker did not finish");
        assert!(worker.error.lock().unwrap().is_some(), "worker must fail without a provider");

        q.submit_download(download_spec(dest.clone()));

        assert_eq!(q.pending[0].cloud_download.as_ref().unwrap().dest, dest);
    }

    #[test]
    fn submit_download_cancel_releases_destination_only_after_worker_finishes() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
        q.submit_download(download_spec(dest.clone()));
        let job = q.pending.pop_front().unwrap();
        let worker = start_job(17, &job, 1);
        q.start_download_job(worker.id, &job);
        q.active.push(worker.clone());
        q.cancel(worker.id);

        q.submit_download(download_spec(dest.clone()));
        assert_ne!(
            q.pending[0].cloud_download.as_ref().unwrap().dest,
            dest,
            "a cancelled but still-running worker must retain its destination"
        );

        run_job(worker.clone(), job, None, q.download_dests.clone());

        assert!(worker.finished.load(Ordering::Relaxed));
        q.submit_download(download_spec(dest.clone()));
        assert_eq!(q.pending[1].cloud_download.as_ref().unwrap().dest, dest);
    }

    #[test]
    fn successful_download_keeps_reservation_after_late_cancel() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
        q.submit_download(download_spec(dest.clone()));
        let job = q.pending.pop_front().unwrap();
        let worker = start_job(17, &job, 1);
        q.start_download_job(worker.id, &job);
        worker.files_done.store(1, Ordering::Relaxed);
        worker.cancelled.store(true, Ordering::Relaxed);

        release_finished_download_reservation(&worker, &job, true, &q.download_dests);

        assert!(
            q.download_dests
                .lock()
                .unwrap()
                .contains_key(&download_dest_key(&dest)),
            "a successful final must stay reserved even if cancel arrives late"
        );
    }

    #[test]
    fn submit_download_rejects_missing_manager_and_invalid_identity_or_destination() {
        let mut q = OpQueue::new();
        q.submit_download(download_spec(missing_download_dest()));
        assert!(q.pending.is_empty());
        assert!(q.messages.back().is_some_and(|(_, error)| *error));

        let valid_dest = missing_download_dest();
        let mut invalid = Vec::new();
        let mut spec = download_spec(valid_dest.clone());
        spec.provider = "../bad".into();
        invalid.push(spec);
        let mut spec = download_spec(valid_dest.clone());
        spec.remote_path = "/../escape".into();
        invalid.push(spec);
        let mut spec = download_spec(valid_dest.clone());
        spec.remote_path = "readme.txt".into();
        invalid.push(spec);
        invalid.push(download_spec(PathBuf::from("relative.bin")));
        invalid.push(download_spec(PathBuf::from(r"\\server\share\file.bin")));
        invalid.push(download_spec(PathBuf::from(r"C:\")));
        invalid.push(download_spec(valid_dest.join("bad:name.bin")));
        invalid.push(download_spec(valid_dest.join("CON.txt")));

        for spec in invalid {
            let mut q = OpQueue::new();
            q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
            q.submit_download(spec);
            assert!(q.pending.is_empty(), "invalid download must not be queued");
            assert!(q.messages.back().is_some_and(|(_, error)| *error));
        }
    }

    #[test]
    fn submit_marks_the_operation_window_to_open() {
        let mut q = OpQueue::new();
        assert!(!q.take_just_submitted());
        q.submit(OpKind::Delete, vec![PathBuf::from("zenfile-instant-delete")], None);
        assert!(q.take_just_submitted(), "秒删也必须先开操作窗口");
        assert!(!q.take_just_submitted(), "标记只能消费一次");
    }

    #[test]
    fn delete_progress_advances_per_item() {
        let p = progress(3, 3);
        assert_eq!(p.done.load(Ordering::Relaxed), 0);
        credit_delete_item(&p);
        assert_eq!(p.done.load(Ordering::Relaxed), 1,
                   "快路径删除必须逐项推进进度，不能等结束才补成 100%");
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        credit_delete_item(&p);
        assert_eq!(p.fraction(), 2.0 / 3.0);
    }

    #[test]
    fn delete_and_new_folder_submit_item_totals_without_io() {
        let mut q = OpQueue::new();
        let sources = vec![
            PathBuf::from("zenfile-task7-fix2-missing-a"),
            PathBuf::from("zenfile-task7-fix2-missing-b"),
        ];
        q.submit(OpKind::Delete, sources.clone(), None);
        let job = q.pending.front().expect("delete job queued");
        assert_eq!(job.unit, OpUnit::Items, "delete advances by item count");
        assert_eq!(job.total, sources.len() as u64);
        assert_eq!(job.total_bytes, 0, "submit must not inspect source sizes");
        assert_eq!(job.files, sources.len());

        let mut q = OpQueue::new();
        let target = PathBuf::from("zenfile-task7-fix2-new-folder");
        q.submit(OpKind::NewFolder, vec![target.clone()], Some(target));
        let job = q.pending.front().expect("new-folder job queued");
        assert_eq!(job.unit, OpUnit::Items, "new folder is one item");
        assert_eq!(job.total, 1);
        assert_eq!(job.total_bytes, 0, "submit must not inspect source sizes");
        assert_eq!(job.files, 1);
    }

    #[test]
    fn new_folder_completion_counts_only_successful_creation() {
        let mut q = OpQueue::new();
        let target = PathBuf::from("zenfile-new-folder-progress");
        q.submit(OpKind::NewFolder, vec![target.clone()], Some(target));
        let job = q.pending.front().expect("new-folder job queued");
        let p = start_job(1, job, 8);

        assert!(finish_new_folder(&p, Ok(())).is_ok());
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1,
                   "successful creation must count one completed item");
        assert_eq!(p.done.load(Ordering::Relaxed), 1);

        let failed = start_job(2, job, 8);
        assert!(finish_new_folder(&failed, Err("create failed".into())).is_err());
        assert_eq!(failed.files_done.load(Ordering::Relaxed), 0);
        assert_eq!(failed.done.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn start_job_marks_only_copy_and_move_as_counting() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let mut q = OpQueue::new();
            q.submit(kind, vec![PathBuf::from("missing-source")], None);
            let p = start_job(1, q.pending.front().expect("job queued"), 8);
            assert!(p.counting.load(Ordering::Relaxed), "{kind:?} starts by counting bytes");
        }
        for kind in [OpKind::Delete, OpKind::NewFolder] {
            let mut q = OpQueue::new();
            let source = PathBuf::from("missing-source");
            q.submit(kind, vec![source.clone()], Some(source));
            let p = start_job(2, q.pending.front().expect("job queued"), 8);
            assert!(!p.counting.load(Ordering::Relaxed), "{kind:?} has a known item total");
        }
        let mut q = OpQueue::new();
        q.submit_recycle(OpKind::RecycleEmpty, vec![PathBuf::from("::{}")], 1, 0);
        let p = start_job(3, q.pending.front().expect("job queued"), 8);
        assert!(!p.counting.load(Ordering::Relaxed), "recycle jobs count items");
    }

    #[test]
    fn directories_never_submit_a_zero_item_queue() {
        let mut q = OpQueue::new();
        q.submit(OpKind::Copy, vec![std::env::temp_dir()], None);
        let job = q.pending.front().expect("job queued");
        assert_eq!(job.total, 0, "byte total starts unknown for the worker");
        assert_eq!(job.total_bytes, job.total, "no UI-side size sampling");
        assert_eq!(job.files, 1, "file count must be non-zero");
    }

    #[test]
    fn finished_card_is_held_visible_without_blocking_refresh() {
        let mut q = OpQueue::new();
        q.active.push(finished_card(Instant::now()));
        q.tick();
        assert_eq!(q.active.len(), 1, "card stays visible during its grace period");
        assert!(q.is_busy(), "window still has a card to show");
        assert!(!q.running(), "view refresh must fire immediately");
        assert_eq!(q.messages.len(), 1, "completion toast pushed once");
        q.tick();
        assert_eq!(q.messages.len(), 1, "toast is not repeated while held");
        // Expire the grace period and confirm the card is retired.
        if let Ok(mut g) = q.active[0].finished_at.lock() {
            *g = Some(Instant::now() - Duration::from_secs(3));
        }
        q.tick();
        assert!(q.active.is_empty());
        assert!(!q.is_busy());
    }

    /// 回收站条目的伪路径在文件系统里不存在，进度必须按显式条目数推进。
    /// 这里只检查入队，绝不 tick()：tick 会真的清空用户回收站。
    #[test]
    fn recycle_job_carries_an_explicit_item_count() {
        let mut q = OpQueue::new();
        let paths: Vec<PathBuf> = (0..3)
            .map(|i| PathBuf::from(format!("::{{ZENFILE-RECYCLE}}/{i:02x}")))
            .collect();
        q.submit_recycle(OpKind::RecycleEmpty, paths.clone(), 230, 15_300_000);
        let job = q.pending.front().expect("recycle job queued");
        assert_eq!(job.kind, OpKind::RecycleEmpty);
        assert_eq!(job.total, 230);
        assert_eq!(job.unit, OpUnit::Items);
        assert_eq!(job.total_bytes, 15_300_000);
        assert_eq!(job.files, 230);
        assert_eq!(job.sources.len(), paths.len());
        assert!(job.label.contains("230"));
        assert!(job.detail.contains("无法撤销"));
        // 没有 worker 启动，也就没有触碰真实回收站。
        assert!(q.active.is_empty());
    }

    #[test]
    fn byte_jobs_keep_byte_units() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let mut q = OpQueue::new();
            q.submit(kind, vec![std::env::temp_dir()], None);
            let job = q.pending.front().expect("byte job queued");
            assert_eq!(job.unit, OpUnit::Bytes);
            assert_eq!(job.total, 0, "worker must discover the byte total");
            assert_eq!(job.total_bytes, 0, "submit must not sample source sizes");
        }
    }

    /// 字节任务在 submit 时分母为 0；worker 边走边累加真实字节，
    /// 分母必须切换到实测值，避免统计期间把进度误算成 100%。
    #[test]
    fn walking_total_supplies_the_byte_denominator() {
        let p = progress(1, 64 * 1024);
        assert_eq!(p.effective_total(), 64 * 1024);
        p.total_live.fetch_add(2 * 1024 * 1024 * 1024, Ordering::Relaxed);
        p.done.fetch_add(1024 * 1024 * 1024, Ordering::Relaxed);
        assert_eq!(p.effective_total(), 2 * 1024 * 1024 * 1024);
        assert!((p.fraction() - 0.5).abs() < 1e-4, "progress must be ~50%, not 100%");
    }

    #[test]
    fn counting_byte_total_still_moves_but_never_reports_completion() {
        let p = progress(1, 0);
        p.total_live.store(4096, Ordering::Relaxed);
        p.done.store(1024, Ordering::Relaxed);
        p.counting.store(true, Ordering::Relaxed);
        assert!((p.fraction() - 0.25).abs() < 1e-4,
                "worker already copying while counting must show real progress");

        p.done.store(4096, Ordering::Relaxed);
        assert!(p.fraction() <= 0.99, "counting must not claim a transient 100%");

        p.counting.store(false, Ordering::Relaxed);
        assert_eq!(p.fraction(), 1.0, "completed count restores the real ratio");
    }

    /// dispatch 必须把任务交给任意空闲 worker 且永不丢任务；队列全满时才
    /// 阻塞形成背压（有界内存）。
    #[test]
    fn dispatch_spreads_tasks_without_losing_any() {
        let (tx1, rx1) = sync_channel::<CopyTask>(8);
        let (tx2, rx2) = sync_channel::<CopyTask>(8);
        let senders = vec![tx1, tx2];
        for i in 0..8 {
            assert!(dispatch(&senders, CopyTask {
                from: PathBuf::from(format!("src{i}")),
                to: PathBuf::from(format!("dst{i}")),
                move_after: false,
            }));
        }
        drop(senders);
        let got1: Vec<PathBuf> = rx1.into_iter().map(|t| t.from).collect();
        let got2: Vec<PathBuf> = rx2.into_iter().map(|t| t.from).collect();
        assert!(!got1.is_empty() && !got2.is_empty(),
                "round-robin must spread tasks across every worker, not just the first");
        assert_eq!(got1.len() + got2.len(), 8, "every task reaches exactly one worker");
        let mut names: Vec<String> = got1.iter().chain(got2.iter())
            .map(|p| p.to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names[0], "src0");
        assert_eq!(names[7], "src7");
    }

    /// 暂停 / 取消标志由 &OpQueue 上的 &self 方法直接写入原子量，
    /// worker 的 control() 必须在同一帧之后就看到，不依赖动作回传。
    #[test]
    fn cancel_and_pause_are_visible_to_the_worker_control_point() {
        use crate::ops::control;
        let mut q = OpQueue::new();
        let p = progress(42, 10);
        q.active.push(p.clone());

        q.set_paused(42, true);
        assert!(p.paused.load(Ordering::Relaxed));
        let bg = p.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            bg.paused.store(false, Ordering::Relaxed);
        });
        assert!(control(&p).is_ok(), "control must wait while paused, then resume");
        releaser.join().unwrap();

        q.cancel(42);
        assert!(p.cancelled.load(Ordering::Relaxed));
        assert!(!p.paused.load(Ordering::Relaxed), "cancel clears pause");
        assert_eq!(control(&p).unwrap_err(), CANCEL_TOKEN);
    }

    /// The whole speed-up hinges on CopyFileExW actually working and
    /// crediting progress per chunk. This exercises the real Win32 path.
    #[cfg(windows)]
    #[test]
    fn win32_fast_copy_transfers_bytes_and_reports_progress() {
        let dir = std::env::temp_dir().join(format!("zf-fastcopy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        let payload = vec![0x5Au8; 3 * 1024 * 1024 + 7];
        std::fs::write(&from, &payload).unwrap();

        let p = progress(1, payload.len() as u64);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy(&p, &from, &to, &no_abort);
        assert!(r.is_ok(), "CopyFileExW failed: {r:?}");
        assert_eq!(std::fs::read(&to).unwrap(), payload, "destination bytes differ");
        assert_eq!(p.done.load(Ordering::Relaxed), payload.len() as u64,
                   "progress must be credited exactly once per transferred byte");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn win32_fast_copy_stops_on_cancel() {
        let dir = std::env::temp_dir().join(format!("zf-fastcancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        std::fs::write(&from, vec![0x33u8; 32 * 1024 * 1024]).unwrap();

        let p = progress(1, 32 * 1024 * 1024);
        p.cancelled.store(true, Ordering::Relaxed);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy(&p, &from, &to, &no_abort);
        assert_eq!(r.unwrap_err(), CANCEL_TOKEN);
        assert!(!to.exists(), "cancelled copy must not leave a partial file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn single_file_copy_clears_counting_once_size_is_known() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "zf-single-counting-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(root.join("dst")).unwrap();
        let src = root.join("src.bin");
        std::fs::write(&src, vec![0x5Au8; 8192]).unwrap();

        let p = progress(1, 0);
        p.counting.store(true, Ordering::Relaxed);
        let r = copy_or_move(&p, &[src], Some(&root.join("dst")), false,
                             ConflictPolicy::KeepBoth, 8192);
        assert!(r.is_ok(), "single-file copy failed: {r:?}");
        assert!(!p.counting.load(Ordering::Relaxed), "known size must leave counting state");
        assert_eq!(p.effective_total(), 8192);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Segment-parallel must reconstruct every byte exactly, including the
    /// final partial segment when the size is not divisible by worker count.
    #[cfg(windows)]
    #[test]
    fn parallel_copy_splits_ranges_without_gaps_or_overlaps() {
        let dir = std::env::temp_dir().join(format!("zf-parcopy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        let len = 16 * 1024 * 1024 + 123usize; // deliberately not a multiple of 4
        let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        std::fs::write(&from, &payload).unwrap();

        let p = progress(1, len as u64);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy_parallel(&p, &from, &to, &no_abort, len as u64, 4);
        assert!(r.is_ok(), "segmented copy failed: {r:?}");
        assert_eq!(std::fs::read(&to).unwrap(), payload, "range boundary corrupted");
        assert_eq!(p.done.load(Ordering::Relaxed), len as u64);
        assert_eq!(std::fs::metadata(&to).unwrap().len(), len as u64,
                   "pre-sized destination must have exact EOF");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cancelling mid-copy must roll back every byte credited by any segment.
    #[cfg(windows)]
    #[test]
    fn parallel_copy_cancel_rolls_back_progress() {
        let dir = std::env::temp_dir().join(format!("zf-parcancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        let len = 64 * 1024 * 1024usize;
        std::fs::write(&from, vec![0x77u8; len]).unwrap();

        let p = progress(1, len as u64);
        p.cancelled.store(true, Ordering::Relaxed);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy_parallel(&p, &from, &to, &no_abort, len as u64, 4);
        assert_eq!(r.unwrap_err(), CANCEL_TOKEN);
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "no segment may leak credited bytes");
        assert!(!to.exists(), "cancelled segmented copy must not leave a partial file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End-to-end check of the bounded parallel pipeline: nested directories,
    /// 64 files of different sizes, and exact byte/file accounting.
    #[cfg(windows)]
    #[test]
    fn batch_copy_reconstructs_a_tree_without_losing_files() {
        let root = std::env::temp_dir().join(format!("zf-optree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("a/b")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        let mut expected: Vec<(String, Vec<u8>)> = Vec::new();
        for i in 0..64usize {
            let rel = match i % 3 {
                0 => format!("a/b/f{i}.bin"),
                1 => format!("a/f{i}.bin"),
                _ => format!("f{i}.bin"),
            };
            let data = vec![i as u8; 1024 + i * 37];
            std::fs::write(src.join(&rel), &data).unwrap();
            expected.push((rel, data));
        }

        let p = progress(1, 1);
        p.counting.store(true, Ordering::Relaxed);
        let r = copy_or_move(&p, std::slice::from_ref(&src), Some(&dst), false,
                             ConflictPolicy::KeepBoth, 64 * 1024);
        assert!(r.is_ok(), "batch copy failed: {r:?}");
        assert!(!p.counting.load(Ordering::Relaxed), "task production must leave counting state");
        let mut expected_bytes = 0u64;
        for (rel, data) in &expected {
            let out = dst.join("src").join(rel);
            assert_eq!(std::fs::read(&out).unwrap(), *data, "wrong/missing: {rel}");
            expected_bytes += data.len() as u64;
        }
        assert_eq!(p.files_done.load(Ordering::Relaxed), 64);
        assert_eq!(p.done.load(Ordering::Relaxed), expected_bytes);
        assert_eq!(p.effective_total(), expected_bytes);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_policy_cycles_and_thread_limits_stay_safe() {
        let limit = 4;
        assert_eq!(CopyPolicy::Auto.next(limit), CopyPolicy::Single);
        assert_eq!(CopyPolicy::Single.next(limit), CopyPolicy::NoBuffer);
        assert_eq!(CopyPolicy::NoBuffer.next(limit), CopyPolicy::Multi(2));
        assert_eq!(CopyPolicy::Multi(2).next(limit), CopyPolicy::Multi(3));
        assert_eq!(CopyPolicy::Multi(4).next(limit), CopyPolicy::Auto);
        assert!((1..=16).contains(&safe_thread_ceiling()));
        assert!(effective_thread_limit(8) <= effective_thread_limit(1));
        assert!(effective_thread_limit(8) <= 16);

        let mut q = OpQueue::with_policy(CopyPolicy::NoBuffer, 2);
        assert_eq!(q.default_policy(), CopyPolicy::NoBuffer);
        q.set_policy(CopyPolicy::Multi(8));
        assert_eq!(q.default_policy(), CopyPolicy::Multi(8));
        assert!(q.thread_limit() <= effective_thread_limit(2));
        q.submit(OpKind::Copy, vec![std::env::temp_dir()], None);
        assert_eq!(q.pending.front().unwrap().policy, CopyPolicy::Multi(8));
    }

    #[test]
    fn auto_mode_clamps_threads_and_uses_default_without_history() {
        let (p, n) = autopilot::choose_from_best(CopyPolicy::Auto, "removable_large", 4, None);
        assert_eq!(p, CopyPolicy::Single, "no history must use the serial default");
        assert_eq!(n, 1);
        let (p, n) = autopilot::choose_from_best(CopyPolicy::Auto, "same_aligned", 4, None);
        assert_eq!(p, CopyPolicy::NoBuffer, "same-volume aligned files keep the unbuffered default");
        assert_eq!(n, 1);
        let (p, n) = autopilot::choose_from_best(CopyPolicy::Multi(8), "other", 2, None);
        assert_eq!(p, CopyPolicy::Multi(2), "thread count must follow the safe ceiling");
        assert_eq!(n, 2);
        let (p, n) = autopilot::choose_from_best(
            CopyPolicy::Auto, "other", 4, Some((CopyPolicy::Multi(3), 10.0)));
        assert_eq!(p, CopyPolicy::Multi(3), "available history must still take priority");
        assert_eq!(n, 3);
    }

    #[test]
    fn failed_new_folder_is_not_finalized_as_complete() {
        let p = multi_progress(1, 1, 1, CopyPolicy::Auto, 1);
        finalize_progress(&p, false, false);
        assert!(!p.counting.load(Ordering::Relaxed));
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "failure must preserve actual progress");
        assert_eq!(p.files_done.load(Ordering::Relaxed), 0);

        let p = multi_progress(2, 1, 1, CopyPolicy::Auto, 1);
        finalize_progress(&p, true, true);
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "cancellation must preserve actual progress");

        let p = multi_progress(3, 1, 1, CopyPolicy::Auto, 1);
        finalize_progress(&p, true, false);
        assert_eq!(p.done.load(Ordering::Relaxed), 1, "success reaches the known total");
    }

    #[test]
    fn autopilot_bucket_puts_usb_large_files_in_removable_bucket() {
        use crate::devices::DriveClass::{Fixed, Removable, UsbDisk, UsbFlash};
        const LARGE: u64 = 64 * 1024 * 1024;
        assert_eq!(autopilot::bucket(LARGE, false, true, UsbFlash, Fixed), "removable_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, UsbFlash), "removable_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, UsbDisk, Fixed), "removable_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, Removable), "removable_large");
    }

    #[test]
    fn autopilot_bucket_prioritizes_network_over_removable() {
        use crate::devices::DriveClass::{Fixed, Network, UsbFlash};
        const LARGE: u64 = 128 * 1024 * 1024;
        assert_eq!(autopilot::bucket(LARGE, false, true, Network, Fixed), "remote_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, Network), "remote_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Network, UsbFlash), "remote_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, UsbFlash, Network), "remote_large");
    }

    #[test]
    fn autopilot_bucket_keeps_fixed_volume_and_alignment_rules() {
        use crate::devices::DriveClass::Fixed;
        const LARGE: u64 = 128 * 1024 * 1024;
        assert_eq!(autopilot::bucket(LARGE, true, true, Fixed, Fixed), "same_aligned");
        assert_eq!(autopilot::bucket(LARGE, true, false, Fixed, Fixed), "other");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, Fixed), "other");
    }

    #[test]
    fn autopilot_bucket_puts_every_small_file_in_small_bucket() {
        use crate::devices::DriveClass::{Fixed, Network, Removable, UsbDisk, UsbFlash};
        let classes = [Fixed, Network, Removable, UsbDisk, UsbFlash];
        for source in classes {
            for dest in classes {
                assert_eq!(autopilot::bucket(64 * 1024 * 1024 - 1, false, false, source, dest),
                           "small", "{source:?} -> {dest:?}");
            }
        }
    }

    #[test]
    fn autopilot_new_media_buckets_default_to_single_stream() {
        let (policy, threads) = autopilot::choose_from_best(CopyPolicy::Auto, "removable_large", 8, None);
        assert_eq!(policy, CopyPolicy::Single, "a new removable bucket must be conservative");
        assert_eq!(threads, 1);
        let (policy, threads) = autopilot::choose_from_best(CopyPolicy::Auto, "remote_large", 8, None);
        assert_eq!(policy, CopyPolicy::Single, "a new network bucket must be conservative");
        assert_eq!(threads, 1);
    }

    #[test]
    fn auto_candidate_is_scoped_to_its_media_bucket() {
        let candidate = AutoCandidate { bucket: "small", policy: CopyPolicy::Multi(4) };
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Auto, Some(candidate), "small"),
                   CopyPolicy::Multi(4), "same-bucket probing must remain active");
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Auto, Some(candidate), "removable_large"),
                   CopyPolicy::Auto, "another bucket must use its own default or history");
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Auto, Some(candidate), "remote_large"),
                   CopyPolicy::Auto, "network files must not inherit small-file candidates");
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Single, Some(candidate), "small"),
                   CopyPolicy::Single, "explicit user policy must win");
    }

    #[test]
    fn new_media_buckets_do_not_blind_probe_before_history() {
        assert!(!may_probe_bucket("removable_large", false));
        assert!(!may_probe_bucket("remote_large", false));
        assert!(may_probe_bucket("removable_large", true));
        assert!(may_probe_bucket("remote_large", true));
        assert!(may_probe_bucket("small", false));
        assert!(may_probe_bucket("same_aligned", false));
    }

    #[cfg(windows)]
    #[test]
    fn classify_drive_normalizes_file_paths_to_cached_drive_roots() {
        assert_eq!(drive_root(Path::new(r"E:\folder\file.bin")), Some(PathBuf::from(r"E:\")));
        assert_eq!(drive_root(Path::new(r"e:/folder/file.bin")), Some(PathBuf::from(r"E:\")));
        assert_eq!(drive_root(Path::new(r"\\?\E:\folder\file.bin")), Some(PathBuf::from(r"E:\")));
        assert_eq!(drive_root(Path::new(r"\\server\share\file.bin")), None);
        assert_eq!(drive_root(Path::new(r"folder\file.bin")), None);
        assert_eq!(drive_root(Path::new(r"E:file.bin")), None);
        assert_eq!(classify_drive(Path::new(r"\\server\share\file.bin")),
                   crate::devices::DriveClass::Network);
        assert_eq!(classify_drive(Path::new(r"\\?\UNC\server\share\file.bin")),
                   crate::devices::DriveClass::Network);
    }

    #[cfg(windows)]
    #[test]
    fn same_volume_compares_real_roots_including_unc_shares() {
        assert!(same_volume(Path::new(r"C:\one\file.bin"), Path::new(r"c:\two\file.bin")));
        assert!(!same_volume(Path::new(r"C:\one\file.bin"), Path::new(r"D:\two\file.bin")));
        assert!(!same_volume(Path::new(r"one\file.bin"), Path::new(r"two\file.bin")));
        assert!(same_volume(Path::new(r"\\Server\Share\one.bin"),
                            Path::new(r"\\server\share\two.bin")));
        assert!(!same_volume(Path::new(r"\\server\share-one\one.bin"),
                             Path::new(r"\\server\share-two\two.bin")));
        assert!(!same_volume(Path::new(r"Z:\one.bin"), Path::new(r"\\server\share\two.bin")));
    }

    #[test]
    fn worker_source_size_sample_averages_file_and_directory() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "zenfile-task7-worker-sample-{}-{nonce}", std::process::id()));
        assert!(!root.exists(), "temporary test directory must be unique");
        std::fs::create_dir(&root).unwrap();
        let _cleanup = TempDir(root.clone());

        let file = root.join("file.bin");
        let directory = root.join("directory");
        std::fs::write(&file, vec![0x5Au8; 12 * 1024]).unwrap();
        std::fs::create_dir(&directory).unwrap();

        assert_eq!(sample_average_source_size(&[file, directory]), 38 * 1024);
        assert_eq!(sample_average_source_size(&[root.join("missing")]), 4096);
        assert_eq!(sample_average_source_size(&[]), 0);
    }

    #[test]
    fn heuristic_batch_workers_does_not_treat_unknown_total_as_small_files() {
        assert_eq!(heuristic_batch_workers(40, 16 * 1024 * 1024, 8), 1,
                   "未知提交总量不能触发小文件高并发");
    }

    /// 验证 batch_workers 把策略正确映射到 worker 数，且永不越过安全上限。
    #[test]
    fn batch_workers_follow_policy_and_respect_ceiling() {
        let mk = |limit: usize, policy| multi_progress(1, 2, 0, policy, limit);
        let p = mk(8, CopyPolicy::Single);
        assert_eq!(batch_workers(&p, 1024), 1, "单线程必须是 1 个 worker");
        let p = mk(8, CopyPolicy::NoBuffer);
        assert_eq!(batch_workers(&p, 1024), 1, "无缓冲是单线程策略");
        let p = mk(8, CopyPolicy::Multi(4));
        assert_eq!(batch_workers(&p, 1024), 4);
        let p = mk(8, CopyPolicy::Multi(16));
        assert_eq!(batch_workers(&p, 1024), 8, "超过上限必须钳制到 thread_limit");
        let p = mk(2, CopyPolicy::Multi(8));
        assert_eq!(batch_workers(&p, 1024), 2, "并发分摊后进一步收紧");
        // Auto 无历史启发式是纯函数，不读取用户基准历史。
        assert_eq!(heuristic_batch_workers(200, 1024 * 1024, 8), 8,
                   "大量小文件默认并发");
        assert_eq!(heuristic_batch_workers(200, 1024 * 1024, 4), 4,
                   "并发数必须钳制到 thread_limit");
        assert_eq!(heuristic_batch_workers(200, 1024 * 1024, 0), 1,
                   "线程下限必须为 1");
        assert_eq!(heuristic_batch_workers(15, 1024 * 1024, 8), 1,
                   "少量文件保持单线程");
        assert_eq!(heuristic_batch_workers(40, 8 * 1024 * 1024, 8), 1,
                   "平均大小达到 8 MiB 时保持单线程");
        assert_eq!(heuristic_batch_workers(8, 128 * 1024 * 1024, 8), 1,
                   "大文件批量保持单线程");
    }

    /// 构造带正确 files_total 的多文件任务进度（分段并行需 files_total>1 禁用）。
    fn multi_progress(id: u64, files: usize, total: u64, policy: CopyPolicy, limit: usize) -> Arc<Progress> {
        Arc::new(Progress {
            id, kind: OpKind::Copy, label: "copy".into(), detail: String::new(),
            started: Instant::now(), done: Arc::new(AtomicU64::new(0)), total,
            total_live: Arc::new(AtomicU64::new(0)),
            counting: AtomicBool::new(false),
            unit: OpUnit::Bytes, total_bytes: total,
            files_done: Arc::new(AtomicUsize::new(0)), files_total: files,
            skipped: Arc::new(AtomicUsize::new(0)),
            finished: Arc::new(AtomicBool::new(false)),
            policy: Arc::new(Mutex::new(policy)),
            effective_policy: Arc::new(Mutex::new(policy)),
            auto_candidate: Arc::new(Mutex::new(None)),
            auto_tried: Arc::new(Mutex::new(Vec::new())),
            thread_limit: limit,
            finished_at: Arc::new(Mutex::new(None)),
            reported: AtomicBool::new(false),
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
        })
    }

    /// 造一棵 `dirs` 个目录、每目录 `per_dir` 个 `size` 字节文件的源树。
    fn make_tree(root: &Path, dirs: usize, per_dir: usize, size: u64) -> (usize, u64) {
        use std::io::Write;
        let buf = vec![0x5Au8; 1024];
        for d in 0..dirs {
            let dir = root.join(format!("d{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for i in 0..per_dir {
                let mut f = std::fs::File::create(dir.join(format!("f{i:03}.bin"))).unwrap();
                let mut left = size;
                while left > 0 {
                    let n = (left as usize).min(buf.len());
                    f.write_all(&buf[..n]).unwrap();
                    left -= n as u64;
                }
            }
        }
        (dirs * per_dir, dirs as u64 * per_dir as u64 * size)
    }

    #[cfg(windows)]
    fn make_bench_files(dir: &Path, count: usize, size: u64) -> Vec<PathBuf> {
        use std::io::Write;
        std::fs::create_dir_all(dir).unwrap();
        let buf = vec![0x5Au8; 64 * 1024];
        let mut paths = Vec::with_capacity(count);
        for i in 0..count {
            let p = dir.join(format!("f{i:05}.bin"));
            let mut f = std::fs::File::create(&p).unwrap();
            let mut left = size;
            while left > 0 {
                let n = (left as usize).min(buf.len());
                f.write_all(&buf[..n]).unwrap();
                left -= n as u64;
            }
            paths.push(p);
        }
        paths
    }

    /// 多文件真机基准：小文件 / 中文件 / 大文件三种负载，逐个策略测墙钟
    /// 总耗时。所有副本永久删除（不进回收站）。手动运行：
    /// cargo test --release -p zf-shell --lib bench_multi_file_worker_scaling \
    ///   -- --ignored --nocapture --test-threads=1
    #[cfg(windows)]
    #[test]
    #[ignore = "generates test data and times multi-file copies; run explicitly"]
    fn bench_multi_file_worker_scaling() {
        use std::time::Instant;
        let root = std::path::Path::new(r"E:\zf_bench_multi");
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root).unwrap();
        let scenarios: &[(&str, usize, u64)] = &[
            ("small_1M_x200", 200, 1024 * 1024),
            ("medium_16M_x40", 40, 16 * 1024 * 1024),
            ("large_128M_x8", 8, 128 * 1024 * 1024),
        ];
        let policies: &[(&str, CopyPolicy)] = &[
            ("Single", CopyPolicy::Single),
            ("NoBuffer", CopyPolicy::NoBuffer),
            ("Multi2", CopyPolicy::Multi(2)),
            ("Multi4", CopyPolicy::Multi(4)),
            ("Multi8", CopyPolicy::Multi(8)),
        ];
        for &(sname, count, fsize) in scenarios {
            let src_dir = root.join(sname).join("src");
            let src = make_bench_files(&src_dir, count, fsize);
            let total = count as u64 * fsize;
            for &(plabel, policy) in policies {
                let dst = root.join(sname).join(plabel);
                let _ = std::fs::remove_dir_all(&dst);
                std::fs::create_dir_all(&dst).unwrap();
                let p = multi_progress(1, count, total, policy, safe_thread_ceiling());
                let t = Instant::now();
                let r = copy_or_move(&p, &src, Some(&dst), false,
                                     ConflictPolicy::Replace, fsize);
                let _e = t.elapsed();
                let copied = std::fs::read_dir(&dst).map(|it| it.count()).unwrap_or(0);
                std::fs::remove_dir_all(&dst).ok();
                assert!(r.is_ok(), "{sname}/{plabel} failed: {r:?}");
                assert_eq!(copied, count, "{sname}/{plabel} lost files");
            }
            std::fs::remove_dir_all(src_dir.parent().unwrap()).ok();
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Real-machine benchmark on the Windows LTSC ISO. Run explicitly with:
    /// cargo test --release -p zf-shell --lib bench_real_iso_copy_strategies \
    ///   -- --ignored --nocapture --test-threads=1
    /// Every copy is permanently deleted (never trashed), so the recycle bin
    /// is not touched.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the 6.9 GiB benchmark ISO; run explicitly"]
    fn bench_real_iso_copy_strategies() {
        use std::time::Instant;
        let src = std::path::Path::new(
            r"E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        let dst = std::path::Path::new(
            r"E:\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        assert!(src.is_file(), "benchmark ISO missing");
        let size = std::fs::metadata(src).unwrap().len();
        let no_abort = AtomicBool::new(false);

        let run = |name: &str, f: &dyn Fn() -> Result<(), String>| {
            let _ = std::fs::remove_file(dst);
            let t = Instant::now();
            let r = f();
            let _e = t.elapsed();
            let ok = r.is_ok();
            let removed = std::fs::remove_file(dst).is_ok();
            assert!(ok, "{name} failed: {r:?}");
            assert!(removed, "benchmark copy was not cleaned up");
        };

        run("std::fs::copy", &|| std::fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string()));
        run("manual_stream_512K", &|| { let p = progress(1, size); copy_stream_fallback(&p, src, dst) });
        run("CopyFileExW", &|| { let p = progress(1, size); fast_copy::copy_file_ex(&p, src, dst, &no_abort, 0) });
        run("ZenFile dispatch", &|| { let p = progress(1, size); fast_copy::copy(&p, src, dst, &no_abort) });
        run("parallel_4", &|| { let p = progress(1, size); fast_copy::copy_parallel(&p, src, dst, &no_abort, size, 4) });
        run("parallel_8", &|| { let p = progress(1, size); fast_copy::copy_parallel(&p, src, dst, &no_abort, size, 8) });
    }

    /// 真机功能实测：用 6.90 GiB ISO 逐个策略跑一遍，验证策略分发、
    /// 生效策略回写、基准库落盘与副本清理。每次复制后永久删除目标。
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the 6.9 GiB benchmark ISO; run explicitly"]
    fn bench_policy_system_on_real_iso() {
        use std::time::Instant;
        let src = std::path::Path::new(
            r"E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        let dst = std::path::Path::new(
            r"E:\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        assert!(src.is_file(), "benchmark ISO missing");
        let size = std::fs::metadata(src).unwrap().len();

        for (name, policy) in [
            ("Single", CopyPolicy::Single),
            ("NoBuffer", CopyPolicy::NoBuffer),
            ("Multi4", CopyPolicy::Multi(4)),
            ("Auto", CopyPolicy::Auto),
        ] {
            let _ = std::fs::remove_file(dst);
            let p = progress(1, size);
            *p.policy.lock().unwrap() = policy;
            let no_abort = AtomicBool::new(false);
            let t = Instant::now();
            let r = fast_copy::copy(&p, src, dst, &no_abort);
            let elapsed = t.elapsed();
            let effective = *p.effective_policy.lock().unwrap();
            let removed = std::fs::remove_file(dst).is_ok();
            let _ = (elapsed, effective);
            assert!(r.is_ok(), "{name} failed: {r:?}");
            assert!(removed, "{name} left a copy behind");
        }
        autopilot::flush();
        let bench = dirs::config_dir().unwrap()
            .join("ZenFile").join("op_bench.json");
        let txt = std::fs::read_to_string(&bench).expect("bench file must exist");
        assert!(txt.contains("same_aligned"), "auto bench must record wall-clock timings");
    }

    /// 建分母必须发生在复制之前：生产者受有界队列背压，边数边拷时分母只比
    /// `done` 大几 MB，比例被钳在 99%，大量文件的进度就此凝固。
    #[cfg(windows)]
    #[test]
    fn many_file_copy_knows_the_whole_total_before_dispatching() {
        let root = std::env::temp_dir().join(format!("zf-manyfiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(&dst).unwrap();
        let (files, expected) = make_tree(&src, 8, 250, 4096);
        assert_eq!(files, 2000);

        let mut q = OpQueue::new();
        q.submit(OpKind::Copy, vec![src], Some(dst));
        q.tick();
        let p = q.active[0].clone();

        let deadline = Instant::now() + Duration::from_secs(30);
        while p.counting.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(p.effective_total(), expected,
                   "分母必须一次到位，不能随背压慢慢长");
        assert!(p.files_done.load(Ordering::Relaxed) < files,
                "统计必须发生在任何文件复制之前");

        let deadline = Instant::now() + Duration::from_secs(120);
        while !p.finished.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(p.finished.load(Ordering::Relaxed), "批量复制未结束");
        assert_eq!(p.files_done.load(Ordering::Relaxed), files);
        assert_eq!(p.done.load(Ordering::Relaxed), expected);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn count_tree_sums_every_nested_file() {
        let root = std::env::temp_dir().join(format!("zf-counttree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (files, expected) = make_tree(&root.join("src"), 3, 4, 1024);
        assert_eq!(files, 12);
        let p = progress(1, 0);
        p.counting.store(true, Ordering::Relaxed);
        assert!(count_tree(&p, &root.join("src")).is_ok());
        assert_eq!(p.total_live.load(Ordering::Relaxed), expected);
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "统计不能推进已处理量");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 分母为 0 时（元数据读不到尺寸）百分比会永远停在 0.0%：内核上报的
    /// 文件尺寸必须补上，已有分母时不得覆盖。
    #[cfg(windows)]
    #[test]
    fn engine_reported_size_supplies_a_missing_denominator() {
        let p = progress(1, 0);
        assert_eq!(p.effective_total(), 0);
        fast_copy::credit_engine_total(&p, 7_411_269_632);
        assert_eq!(p.effective_total(), 7_411_269_632);
        fast_copy::credit_engine_total(&p, 1024);
        assert_eq!(p.effective_total(), 7_411_269_632, "已有分母不能被覆盖");
        fast_copy::credit_engine_total(&p, 0);
        assert_eq!(p.effective_total(), 7_411_269_632);
    }

    /// 跳过项必须从分母里扣掉，否则带冲突跳过的任务永远停在 99%。
    #[cfg(windows)]
    #[test]
    fn skipped_conflicts_are_removed_from_the_total() {
        let root = std::env::temp_dir().join(format!("zf-skipdiscount-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let mut sources = Vec::new();
        for i in 0..20 {
            let name = format!("f{i:03}.bin");
            let path = src.join(&name);
            std::fs::write(&path, vec![0x5Au8; 4096]).unwrap();
            if i < 10 {
                std::fs::write(dst.join(&name), vec![0u8; 4096]).unwrap();
            }
            sources.push(path);
        }
        let p = multi_progress(1, 20, 0, CopyPolicy::Single, 4);
        p.counting.store(true, Ordering::Relaxed);
        let r = copy_or_move(&p, &sources, Some(&dst), false, ConflictPolicy::Skip, 4096);
        assert!(r.is_ok(), "skip copy failed: {r:?}");
        assert_eq!(p.skipped.load(Ordering::Relaxed), 10);
        assert_eq!(p.done.load(Ordering::Relaxed), 10 * 4096);
        assert_eq!(p.effective_total(), 10 * 4096, "跳过项必须从分母里扣除");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Second probe: is the ~1 GiB/s ceiling the filesystem/software path or
    /// simply the fact that source and destination share one NVMe controller?
    /// E: and C: are disk#1; D: is a separate disk#0. COPY_FILE_NO_BUFFERING
    /// (0x1000) is also tested because the ISO is 4096-byte aligned.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the 6.9 GiB benchmark ISO; run explicitly"]
    fn bench_same_disk_vs_cross_disk_and_nobuffer() {
        use std::time::Instant;
        use windows_sys::Win32::Storage::FileSystem::CopyFileExW;

        let src = std::path::Path::new(
            r"E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        assert!(src.is_file(), "benchmark ISO missing");
        let same = std::path::Path::new(r"E:\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        let cross = std::path::Path::new(r"D:\zf_bench_copy.iso");
        const NO_BUFFERING: u32 = 0x1000;

        fn raw_copy(from: &Path, to: &Path, flags: u32) -> Result<(), String> {
            use std::os::windows::ffi::OsStrExt;
            let wf: Vec<u16> = from.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let wt: Vec<u16> = to.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let ok = unsafe {
                CopyFileExW(wf.as_ptr(), wt.as_ptr(), None, std::ptr::null(),
                            std::ptr::null_mut(), flags)
            };
            if ok == 0 { Err(format!("CopyFileExW flags={flags:#x} failed")) } else { Ok(()) }
        }

        let run = |name: &str, to: &Path, flags: u32| {
            let _ = std::fs::remove_file(to);
            let t = Instant::now();
            let r = raw_copy(src, to, flags);
            let _e = t.elapsed();
            let removed = std::fs::remove_file(to).is_ok();
            assert!(r.is_ok(), "{name} failed: {r:?}");
            assert!(removed, "{name} left a copy behind");
        };

        run("E->E serial", same, 0);
        run("E->D serial (other disk)", cross, 0);
        run("E->E NO_BUFFERING", same, NO_BUFFERING);
        run("E->D NO_BUFFERING", cross, NO_BUFFERING);
    }
}
