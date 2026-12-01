impl App {
    fn index_plugin_enabled(&self) -> bool {
        crate::loader::index_available()
            && self.plugin_registry.is_enabled("zenfile.index")
            && self.plugin_str("zenfile.index", "enabled", "1") != "0"
    }

    /// 把插件页里的全部设置一次性下发给 DLL（启动 / reload 后调用）。
    fn push_index_settings(&self) {
        if !crate::loader::index_available() { return; }
        let pairs: Vec<(String, String)> = self.plugin_registry.all_manifests().iter()
            .find(|m| m.id == "zenfile.index")
            .map(|m| m.settings.iter()
                 .map(|x| (x.key.clone(), x.value.clone())).collect())
            .unwrap_or_default();
        crate::loader::index_push_settings(&pairs);
    }

    /// 把「已删除文件恢复」插件设置即时下发给 DLL。
    fn sync_recovery_plugin(&self) {
        if !crate::loader::recovery_available() { return; }
        let pairs: Vec<(String, String)> = self.plugin_registry.all_manifests().iter()
            .find(|m| m.id == "zenfile.recovery")
            .map(|m| m.settings.iter()
                 .map(|x| (x.key.clone(), x.value.clone())).collect())
            .unwrap_or_default();
        crate::loader::recovery_push_settings(&pairs);
    }

    fn refresh_index_status(&mut self) {
        // 状态字符串变了（尤其 scanning→ready）就必须重取子项统计，否则列表里
        // 的扫光永远变不成实心霓虹条；顺手清掉「已取过」标记强制刷一次。
        let was_scanning = index_status_state(&self.index_status) == "scanning";
        let Some(v) = crate::loader::index_status() else { return };
        // 插件本帧拿不到锁（`state:"busy"`）—— 「暂时不知道」不是「变了」：
        //   * 不覆盖 `self.index_status`，界面保持上一帧的状态卡文案与霓虹条；
        //   * 不动 `index_status_at`，下一帧（16 ms 后）立刻重试，而不是再等
        //     500 ms；也不会触发下面的 `index_dir_seen.clear()` —— 那一清
        //     会让整页霓虹条重新长一遍，也就是肉眼可见的闪烁。
        if !merge_index_status(&mut self.index_status, &v) { return; }
        self.index_status_at = Instant::now();
        if (index_status_state(&self.index_status) == "scanning") != was_scanning {
            self.index_dir_seen.clear();
            self.index_dir_stats_at = Instant::now() - Duration::from_secs(10);
        }
    }

    /// 当前标签所在目录；虚拟页（本机 / 回收站 / 阅读器 / 压缩包 …）返回 None。
    fn active_index_dir(&self) -> Option<PathBuf> {
        let path = self.tree.pane(self.active_leaf).map(|p| p.tab().path.clone())?;
        if is_virtual(&path) { None } else { Some(path) }
    }

    /// 取一个目录的子项统计。ABI 缺符号 / 调用失败返回 false（调用方据此
    /// 保持旧画法）。写入的是有界 LRU 缓存：最多 `INDEX_DIR_CACHE_MAX` 个目录、
    /// 总估算占用 ≤ `INDEX_DIR_CACHE_BYTES`。
    ///
    /// 插件报 `state:"busy"`（本帧拿不到 `db` 读锁）时同样返回 false，且
    /// **不覆盖已有数据**：
    ///   * 这个目录之前取到过 —— 整条缓存原封不动，霓虹条 / 扫光都不动；
    ///   * 从没取到过 —— 塞一条「索引中」（`missing_state = 1`）占位，
    ///     列表画扫光。关键是不能让 `missing_state` 落成 2（未收录）：
    ///     「暂时不知道」被画成「这个文件没被索引」正是之前闪烁的根源。
    fn fetch_index_dir_stats(&mut self, dir: &Path) -> bool {
        if !crate::loader::index_dir_stats_available() { return false; }
        let Some(js) = crate::loader::index_dir_stats(&dir.to_string_lossy()) else {
            return false;
        };
        if index_is_busy(&js) {
            // 有真数据就完全保持上一帧（霓虹条、体积条都不动）；没数据才占位。
            if let Some(mut stats) = busy_placeholder(self.index_dir_stats.get(dir)) {
                self.index_dir_used = self.index_dir_used.wrapping_add(1);
                stats.used = self.index_dir_used;
                stats.children = empty_index_children();
                self.index_dir_stats.insert(dir.to_path_buf(), stats);
                trim_index_dir_cache(&mut self.index_dir_stats);
                // 让补取通道接手（`pick_index_dir_retry` 仍按 400 ms 节流，
                // 所以这不会变成逐帧跨 FFI）。
                self.index_dir_retry.remove(dir);
            }
            // 让「扫描进行中每 ~700 ms 重取一次」的闸门立刻到期，尽快重试。
            self.index_dir_stats_at =
                Instant::now() - Duration::from_millis(INDEX_DIR_REFRESH_MS + 1);
            return false;
        }
        let mut stats = parse_index_dir_stats(&js);
        self.index_dir_used = self.index_dir_used.wrapping_add(1);
        stats.used = self.index_dir_used;
        self.index_dir_stats.insert(dir.to_path_buf(), stats);
        // 有界：逛过的目录再多也只留最近用过的 8 个、且总估算字节不超过
        // `INDEX_DIR_CACHE_BYTES`，绝不随目录数 / 目录大小增长。
        trim_index_dir_cache(&mut self.index_dir_stats);
        self.index_dir_stats_at = Instant::now();
        true
    }

    /// 目录列表有推进时调用（`enums.pump` / `reindex_dirty` 之后）。只有
    /// 「某个标签的枚举刚完成」「换了目录」或「扫描进行中且距上次 ≥~700ms」
    /// 才跨 FFI —— 逐帧调用会把绘制线程拖死。
    fn refresh_index_dir_stats(&mut self) {
        // 索引未启用 / ABI 缺符号：完全不做，列表保持旧的纯文件大小条。
        if !self.index_plugin_enabled() { return; }
        if !crate::loader::index_dir_stats_available() { return; }
        let mut want: Vec<(u64, PathBuf, usize)> = Vec::new();
        let mut live: HashSet<u64> = HashSet::new();
        let mut leaves = Vec::new();
        self.tree.leaf_ids(&mut leaves);
        for leaf in leaves {
            let Some(pane) = self.tree.pane(leaf) else { continue };
            for tab in pane.tabs.iter() {
                // 只取「枚举已经结束」的真实目录：虚拟页没有文件系统子项。
                if !tab.view.complete || is_virtual(&tab.path) { continue; }
                live.insert(tab.id);
                // 常见情况（已经取过、条目数没变）不克隆路径，逐帧零分配。
                let fresh = self.index_dir_seen.get(&tab.id)
                    .map(|(p, n)| *n == tab.view.entries.len() && *p == tab.path)
                    .unwrap_or(false);
                if !fresh {
                    want.push((tab.id, tab.path.clone(), tab.view.entries.len()));
                }
            }
        }
        // 关掉 / 换掉的标签不再需要「已取过」标记。
        self.index_dir_seen.retain(|id, _| live.contains(id));
        // 一帧最多取两个目录：切标签只是偶尔的事，一次打太多 FFI 会掉帧。
        want.truncate(2);
        let mut fetched = 0usize;
        for (tab_id, dir, len) in want {
            // 无论取没取到都记下「已处理」，否则 ABI 异常时会逐帧重试。
            self.fetch_index_dir_stats(&dir);
            self.index_dir_seen.insert(tab_id, (dir, len));
            fetched += 1;
        }
        // 扫描进行中：当前可见目录最多每 ~700ms 重取一次，扫光才能及时变成
        // 实心霓虹条；扫描一停就不再取（状态变化由 refresh_index_status 触发）。
        if index_status_state(&self.index_status) == "scanning"
            && self.index_dir_stats_at.elapsed() >= Duration::from_millis(INDEX_DIR_REFRESH_MS)
        {
            if let Some(dir) = self.active_index_dir() {
                self.fetch_index_dir_stats(&dir);
                fetched += 1;
            }
        }
        // 缓存被**淘汰**（条数上限 / 字节预算）后，`index_dir_seen` 仍认为这个
        // 标签「已取过」，于是列表会一直「没有数据」（霓虹条 / 扫光消失），直到
        // 用户换目录。这里补一次：每帧最多一个 FFI、同一目录 400 ms 内最多一次，
        // 且只在本次没有别的取数动作时才发起（见 `pick_index_dir_retry`）。
        // 候选只取**各栏当前正在显示的目录**（`pane.tab()`）：背景标签的目录
        // 不值得占用这个额度，切过去时主循环自然会取。
        if fetched == 0 {
            let mut owed: Vec<PathBuf> = Vec::new();
            let mut leaves = Vec::new();
            self.tree.leaf_ids(&mut leaves);
            for leaf in leaves {
                let Some(pane) = self.tree.pane(leaf) else { continue };
                let tab = pane.tab();
                if !tab.view.complete || is_virtual(&tab.path) { continue; }
                // 「欠着数据」= 没有条目，或者只有一条 busy 占位（插件上次
                // 拿不到锁）。真数据（`busy == false`）一律跳过。
                if self.index_dir_stats.get(&tab.path).map_or(false, |s| !s.busy) {
                    continue;
                }
                owed.push(tab.path.clone());
            }
            // 只留前两个候选：真正的「每帧最多一个」由 `pick_index_dir_retry`
            // 保证，这里只是别为了一屏窗格克隆一串路径。
            owed.truncate(2);
            let now = Instant::now();
            if let Some(dir) = pick_index_dir_retry(&owed, &mut self.index_dir_retry, now) {
                self.fetch_index_dir_stats(&dir);
            }
        }
    }

    /// 每帧原地重建「标签 id → 该标签当前目录的索引快照」。
    ///
    /// `Draw` 里的列表按**栏位自己的** `tab.id` 取表，分屏两栏才不会互相拿到
    /// 对面目录的名字表。原地 `clear` + `insert` 复用 HashMap 容量；每个值只是
    /// `Arc` 引用计数克隆 + 两个小字段，所以重建成本是「标签数」级、零堆分配。
    fn rebuild_index_pane_view(&mut self) {
        let mut leaves = Vec::new();
        self.tree.leaf_ids(&mut leaves);
        self.index_pane_view.clear();
        for leaf in leaves {
            let Some(pane) = self.tree.pane(leaf) else { continue };
            // 只铺**这一栏正在显示的那个标签**：绘制时用的就是 `pane.tab()`
            // 的 id，背景标签这一帧根本不会被画（切过去时下一帧自然就铺上）。
            let tab = pane.tab();
            // 虚拟页（本机 / 回收站 / 阅读器 / 压缩包 …）没有文件系统子项。
            if is_virtual(&tab.path) { continue; }
            // 缺数据时按「未收录」：画法与「没有索引数据」一致，等补取
            // 成功再变成真数据，中途不会闪成别的状态。
            let stats = index_pane_entry(self.index_dir_stats.get(&tab.path));
            self.index_pane_view.insert(tab.id, stats);
        }
    }

    /// 状态栏「该目录条目过多，索引状态只覆盖前 N 项」提示。
    ///
    /// 返回**这一帧是否仍然截断**，`Draw` 拿它当 `anim::fade` 的目标：成立时
    /// 淡入，取消后淡出。文本本身在取消后再留 `INDEX_TRUNC_LINGER_MS`，否则
    /// 淡出走不完就会被清成空串。
    fn poll_index_trunc_note(&mut self) -> bool {
        let now = Instant::now();
        if let Some(text) = self.index_trunc_note_now() {
            self.index_trunc_note = text;
            self.index_trunc_at = now;
            return true;
        }
        if now.saturating_duration_since(self.index_trunc_at)
            >= Duration::from_millis(INDEX_TRUNC_LINGER_MS)
        {
            self.index_trunc_note.clear();
        }
        false
    }

    /// 当前可见目录被插件截断时的那句提示（`None` = 不需要提示）。
    fn index_trunc_note_now(&self) -> Option<String> {
        if !self.index_plugin_enabled() { return None; }
        let dir = self.active_index_dir()?;
        let stats = self.index_dir_stats.get(&dir)?;
        // 空表 + 截断标记没有信息量（连「前几项」都数不出来）。
        if !stats.truncated || stats.children.is_empty() { return None; }
        Some(format!("索引状态只覆盖该目录前 {} 项", stats.children.len()))
    }

    /// 启动：读回持久化的插件设置，加载快照，并按 auto_rebuild 后台重建。
    fn init_index_plugin(&mut self) {
        self.push_index_settings();
        self.refresh_index_status();
        if !self.index_plugin_enabled() { return; }
        let global = self.plugin_str("zenfile.index", "default_global", "0") == "1";
        self.index_mode = global;
        // 只有快照缺失或超过重建间隔时才在启动时扫描：否则每次启动都全盘
        // 重扫，既拖慢冷启动又反复占用磁盘。
        let loaded = crate::loader::index_load();
        self.refresh_index_status();
        let (interval, built_ms) =
            serde_json::from_str::<serde_json::Value>(&self.index_status)
                .map(|v| (
                    v["interval_min"].as_u64().unwrap_or(0),
                    v["built_ms"].as_u64().unwrap_or(0),
                )).unwrap_or((0, 0));
        let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64).unwrap_or(0);
        let stale = interval > 0 && now.saturating_sub(built_ms) > interval * 60_000;
        let auto = self.plugin_str("zenfile.index", "auto_rebuild", "1") != "0";
        // 启动重建只看 `auto_rebuild`，**不**套空闲/时间段两道门：冷启动时索引进
        // 内存是「补齐缺失的快照」，不是用户正在用电脑时的后台重扫。启动之后
        // 周期性的后台重建一律由 `tick_index` 的三道门（周期 / 空闲 / 时间段）
        // 共同把关。
        if auto && (loaded <= 0 || stale) {
            let _ = crate::loader::index_rebuild();
            self.index_build_at = Instant::now();
            self.refresh_index_status();
        }
    }

    /// 插件被禁用 / 卸载 / 恢复后重新对齐：停用即取消扫描并退出全盘模式。
    fn sync_index_plugin(&mut self) {
        self.push_index_settings();
        let ok = self.index_plugin_enabled();
        if !ok {
            crate::loader::index_cancel();
            // cancel() 只停扫描线程，索引表仍常驻；必须显式释放，
            // 否则设置页关掉插件后内存占用纹丝不动。
            crate::loader::index_release();
            if self.index_mode {
                self.index_mode = false;
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
            }
            // 停用期间门控参数可能被改过（重置默认、重新加载设置）；把签名清空，
            // 重新启用时必然按「参数刚变」处理，空闲起点从那一刻重新计时。
            self.index_gate_sig = None;
        } else {
            // 插件重新加载（`reload_plugins` 会走到这里）可能带来一份新读出的
            // 门控设置，也可能是「禁用 → 启用」这条边；两种情况都把空闲起点
            // 重置到现在，否则旧时间戳会让下一帧立刻通过空闲门 → 立刻全盘重建。
            self.reset_index_idle();
            // `state:"busy"`（插件本帧拿不到锁）**不是**「没就绪」：这时去
            // `index_load()` 会在 UI 线程上白读一遍 26 MB 快照，还可能把刚清空
            // 掉的索引又装回来。拿不准就跳过，下一次 `refresh_index_status`
            // 拿到真实状态后再说。
            if let Some(s) = crate::loader::index_status() {
                if !index_is_busy(&s) && !s.contains("\"state\":\"ready\"") {
                    let _ = crate::loader::index_load();
                }
            }
        }
        self.refresh_index_status();
    }

    /// 设置页「索引」分区里那些**只有宿主能做**的按钮。
    ///
    /// UI 通过 `Action::SetPluginSetting { plugin: "zenfile.index",
    /// key: "__index/<op>" }` 发命令（见 `apply_one` 里的前缀拦截）。
    /// * `add_root_dir` / `add_root_file`：**非阻塞**拉起 `filepicker` 选择器，
    ///   选中后追加进 `roots`（见 `start_index_pick`）；
    /// * `cancel`：停止后台扫描（索引表仍在，搜索照常可用）；
    /// * `release`：停止扫描并释放常驻的索引表 / 全盘模式。
    ///
    /// 手动按钮不受任何自动重建门控限制——用户点了就执行。
    fn index_command(&mut self, op: &str, _value: &str) {
        match op {
            "add_root_dir" => self.start_index_pick(true),
            "add_root_file" => self.start_index_pick(false),
            "cancel" => {
                crate::loader::index_cancel();
                self.refresh_index_status();
            }
            "release" => {
                crate::loader::index_cancel();
                crate::loader::index_release();
                if self.index_mode {
                    self.index_mode = false;
                    let leaf = self.active_leaf;
                    self.spawn_recursive(leaf);
                }
                self.refresh_index_status();
            }
            _ => {}
        }
    }

    /// 把一条路径追加进 `roots`（插件按 `;` 拆分，单个文件也算一个根）。
    /// 返回 true 表示确实新增并触发了重建；false = 已经在范围里。
    fn index_push_root(&mut self, path: &Path) -> bool {
        let current = self.plugin_str("zenfile.index", "roots", "");
        let add = path.display().to_string();
        let Some(next) = push_root_unique(&current, &add) else { return false };
        self.index_write_roots(&next);
        true
    }

    /// 写一条索引页的页内提示（不弹阻塞框）。
    fn index_note(&mut self, text: impl Into<String>, ok: bool) {
        self.index_notice = Some((text.into(), Instant::now(), ok));
    }

    // -----------------------------------------------------------------------
    // 索引页的两个「点了就卡死」缺陷（真机验证抓到）→ 全改成后台线程 + 每帧轮询
    // -----------------------------------------------------------------------

    /// 发起一次**非阻塞**选择器请求（索引页「添加文件夹 / 添加文件」）。
    ///
    /// 根因回顾：旧代码在这里同步调 `pick_sync`，它是一个
    /// `while … sleep(40ms)` 的轮询循环（最长 600 s），跑在 `App::update`
    /// 里 → winit 消息循环停摆 → 主窗口「(未响应)」，而被这个僵死前台窗口
    /// 拉起来的独立选择器进程也拿不到输入焦点，两个窗口一起死。
    ///
    /// 现在：`pick_async` 只在工作线程里等，UI 立刻返回。
    fn start_index_pick(&mut self, folder: bool) {
        // 已经有一个选择器在等结果：不叠加（第二次点击直接忽略）。
        if self.index_pick.is_some() { return; }
        let title = if folder {
            "选择要加入索引范围的文件夹"
        } else {
            "选择要加入索引范围的文件"
        };
        match crate::filepicker::pick_async(None, &[], title, folder) {
            Some(job) => {
                self.index_pick = Some(IndexPick { folder, job, at: Instant::now() });
                // 新请求开始：清掉上一次的结果提示，避免新旧提示并排闪。
                self.index_notice = None;
            }
            None => self.index_note("选择器无法启动（找不到 ZenFile.exe）", false),
        }
    }

    /// 发起一次**非阻塞**清空（索引页「清空索引」）。
    ///
    /// 根因回顾：旧代码在 `App::update` 里同步调 `loader::index_clear()`，
    /// 插件侧 `clear()` 要拿 `db` 写锁（并释放整份旧索引）、删快照文件、
    /// 再拿 `prog` 锁；任一处等待都直接停住 UI 线程，而且没有任何超时或反馈。
    /// 现在工作线程去做，UI 只显示「正在清空…」（带动效），结果经 mpsc 回投。
    ///
    /// 回读判定（`index_clear_verdict`）在工作线程里做，所以插件刚清空完、
    /// 正好有人占着锁而回报 `state:"busy"` 时，可以在这里**短暂重试**：
    /// busy 不是结论，不能因为它就报「清空失败」吓用户。
    fn start_index_clear(&mut self) {
        // 已经在清空：不叠加（按钮同时会被置灰，这里是第二道保险）。
        if self.index_clear.is_some() { return; }
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        let spawned = std::thread::Builder::new()
            .name("zenfile-index-clear".to_owned())
            .stack_size(128 * 1024)
            .spawn(move || {
                crate::loader::index_clear();
                // 回读一次状态：清空后条目数必须为 0，才算真的生效。
                // 插件报 busy（本帧拿不到锁）时重试，最多约 2 s —— 这里在
                // 工作线程上，阻塞一会儿不影响 UI。
                let mut ok = false;
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    match crate::loader::index_status() {
                        Some(s) if index_is_busy(&s) => {
                            if Instant::now() >= deadline { break; }
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        other => {
                            ok = index_clear_verdict(other.as_deref());
                            break;
                        }
                    }
                }
                let _ = tx.send(ok);
            });
        match spawned {
            Ok(_) => {
                self.index_clear = Some((Instant::now(), rx));
                self.index_notice = None;
            }
            Err(_) => self.index_note("无法启动清空线程", false),
        }
    }

    /// 每帧轮询两个后台会话（清空 / 选择器）并把结果**只应用一次**。
    ///
    /// 调用点在 `App::update` 的最前面：即使本帧因为别的原因提前 return，
    /// 状态也不会滞留。全程 `try_recv`/`try_take`，不阻塞。
    /// 收取 zenfile.recovery 后台插件任务结果；任何提前 return 前都要跑。
    fn poll_recovery(&mut self, ctx: &Context) {
        let Some(rx) = self.recovery_rx.as_ref() else { return };
        match rx.try_recv() {
            Ok((op, json)) => {
                self.recovery.scanning = false;
                self.recovery_rx = None;
                let v = serde_json::from_str::<serde_json::Value>(&json).ok();
                if op == 0 {
                    self.recovery.rows.clear();
                    self.recovery.error.clear();
                    if let Some(v) = v {
                        self.recovery.scanned = v.get("scanned").and_then(|x| x.as_u64()).unwrap_or(0);
                        self.recovery.truncated = v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false);
                        self.recovery.error = v.get("error").and_then(|x| x.as_str())
                            .unwrap_or("").to_owned();
                        self.recovery.rows = v.get("rows").and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|x| serde_json::from_value(x.clone()).ok())
                                 .collect()).unwrap_or_default();
                    }
                    if self.recovery.error.is_empty() {
                        self.recovery.notice = format!(
                            "只读扫描完成：{} 条可恢复记录{}",
                            self.recovery.rows.len(),
                            if self.recovery.truncated { "（已到上限，缩小范围可看全）" } else { "" });
                    } else {
                        self.recovery.notice.clear();
                    }
                } else {
                    let ok = v.as_ref().and_then(|x| x.get("ok")).and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    if ok {
                        let path = v.as_ref().and_then(|x| x.get("path"))
                            .and_then(|x| x.as_str()).unwrap_or("");
                        let bytes = v.as_ref().and_then(|x| x.get("bytes"))
                            .and_then(|x| x.as_u64()).unwrap_or(0);
                        self.recovery.notice = format!(
                            "已恢复 {bytes} 字节 → {path}（原位置与卷均未改动）");
                    } else {
                        let e = v.as_ref().and_then(|x| x.get("error"))
                            .and_then(|x| x.as_str()).unwrap_or("插件没有返回结果");
                        self.recovery.notice = format!("恢复失败：{e}");
                    }
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.recovery.scanning = false;
                self.recovery_rx = None;
                self.recovery.notice = "恢复插件线程已退出，请重试".into();
                ctx.request_repaint();
            }
        }
    }

    fn poll_index_ops(&mut self, ctx: &Context) {
        let mut repaint = false;

        // ① 清空索引 -------------------------------------------------------
        let mut clear_done: Option<bool> = None;
        let mut clear_late = false;
        if let Some((at, rx)) = self.index_clear.as_ref() {
            match rx.try_recv() {
                Ok(ok) => clear_done = Some(ok),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if at.elapsed() >= INDEX_CLEAR_UI_TIMEOUT { clear_late = true; }
                    else { repaint = true; }   // 让「正在清空…」的扫光动起来
                }
                // 工作线程没投递就没了：按失败处理，界面必须回到可用状态。
                Err(std::sync::mpsc::TryRecvError::Disconnected) => clear_done = Some(false),
            }
        }
        if clear_late {
            self.index_clear = None;
            self.index_note("清空超时：索引组件没有响应（已放弃等待）", false);
            repaint = true;
        }
        if let Some(ok) = clear_done {
            self.index_clear = None;
            self.refresh_index_status();
            if self.index_mode {
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
            }
            self.index_note(
                if ok { "索引已清空（内存索引与磁盘快照都已删除）" }
                else { "清空已完成，但索引仍报告有条目（可用「立即重建」重来）" },
                ok);
            repaint = true;
        }

        // ② 添加索引范围的选择器 -------------------------------------------
        let mut pick_done: Option<(bool, Option<Vec<PathBuf>>)> = None;
        let mut pick_late = false;
        if let Some(pick) = self.index_pick.as_mut() {
            match pick.job.try_take() {
                Some(res) => pick_done = Some((pick.folder, res)),
                None => {
                    if pick.at.elapsed() >= INDEX_PICK_UI_TIMEOUT { pick_late = true; }
                    else { repaint = true; }   // 「等待选择…」的三点跳动
                }
            }
        }
        if pick_late {
            self.index_pick = None;
            self.index_note("选择器没有返回结果（已放弃等待）", false);
            repaint = true;
        }
        if let Some((folder, res)) = pick_done {
            // 先丢弃会话句柄：同一份结果绝不会在下一帧被应用第二次。
            self.index_pick = None;
            match res {
                Some(paths) if !paths.is_empty() => {
                    let mut added = 0usize;
                    let mut first = String::new();
                    for path in &paths {
                        if self.index_push_root(path) {
                            added += 1;
                            if first.is_empty() {
                                first = path.display().to_string();
                            }
                        }
                    }
                    if added == 0 {
                        self.index_note(format!(
                            "已在索引范围内：{}", paths[0].display()), false);
                    } else {
                        self.index_note(format!(
                            "已加入索引范围（{added} 项，正在重建）：{first}"), true);
                    }
                }
                _ => {
                    self.index_note(
                        if folder { "已取消选择文件夹" } else { "已取消选择文件" },
                        false);
                }
            }
            repaint = true;
        }

        if repaint { ctx.request_repaint(); }
    }

    /// 把两个后台会话的状态打包给 UI（只读快照，UI 不持有任何锁）。
    fn index_ops_snapshot(&self) -> crate::ui::IndexOps {
        crate::ui::IndexOps {
            clearing: self.index_clear.is_some(),
            clearing_secs: self.index_clear.as_ref()
                .map(|(at, _)| at.elapsed().as_secs_f32()).unwrap_or(0.0),
            picking: self.index_pick.is_some(),
            picking_secs: self.index_pick.as_ref()
                .map(|p| p.at.elapsed().as_secs_f32()).unwrap_or(0.0),
            picking_folder: self.index_pick.as_ref().map(|p| p.folder).unwrap_or(true),
            notice: self.index_notice.as_ref()
                .map(|(s, at, ok)| (s.clone(), at.elapsed().as_secs_f32(), *ok)),
        }
    }

    // -----------------------------------------------------------------------
    // 另两处「点浏览就冻死主窗口」的旧调用点：打开方式浏览 / 自定义背景
    // -----------------------------------------------------------------------

    /// 发起一次**非阻塞**选择器请求（打开方式浏览 / 自定义背景）。
    ///
    /// 根因与索引页那两个按钮完全同源：旧代码在 `Action` 分支里同步调
    /// `pick_sync`（`while … sleep(40ms)` 轮询结果文件，最长 600 s），于是
    /// `App::update` 不返回、winit 消息循环停摆，主窗口「(未响应)」；而被这个
    /// 僵死前台窗口拉起来的独立选择器进程又拿不到输入焦点，两个窗口一起死。
    /// 现在只 `pick_async` 起工作线程，UI 立刻返回，结果由 `poll_ui_picks` 取。
    fn start_ui_pick(&mut self, slot: PickSlot) {
        // 同一路已经在等：直接忽略这次点击（不叠加、不排队、不重置计时）。
        if !self.picks.accepting(slot) { return; }
        let (exts, title): (&[&str], &str) = match slot {
            PickSlot::OpenWith => (
                &["exe", "com", "bat", "cmd", "lnk"], "选择打开方式"),
            PickSlot::Background => (
                &["png", "jpg", "jpeg", "bmp", "webp", "gif",
                  "mp4", "mkv", "avi", "mov", "wmv", "webm"],
                "选择背景图片或视频"),
        };
        match crate::filepicker::pick_async(None, exts, title, false) {
            Some(job) => {
                self.picks.install(slot, job);
                self.dirty = true;
            }
            None => self.picks.note(slot, "选择器无法启动（找不到 ZenFile.exe）", false),
        }
    }

    /// 每帧轮询两处非阻塞选择器，并把结果**只落地一次**。
    ///
    /// 与 `poll_index_ops` 同构：`try_take()` 绝不阻塞；拿到结果的当帧就把槽位
    /// `take()` 掉（清空），所以同一份结果不可能被应用两次。重绘也只在动效
    /// 期间请求：呼吸点（等待中）与提示的淡入淡出。
    fn poll_ui_picks(&mut self, ctx: &Context) {
        let mut repaint = false;
        let mut animating = false;
        for slot in [PickSlot::OpenWith, PickSlot::Background] {
            let step = match self.picks.slot_mut(slot).as_mut() {
                Some(w) => pick_step(w.job.try_take(), w.at.elapsed()),
                None => continue,
            };
            match step {
                // 还在等：只让「等待选择…」的呼吸点继续动，不阻塞任何东西。
                PickStep::Pending => animating = true,
                PickStep::Timeout => {
                    self.picks.take(slot);
                    self.picks.note(slot, "选择器没有响应（已放弃等待，可重试）", false);
                    repaint = true;
                }
                PickStep::Got(found) => {
                    // 先把槽位清空，再落地结果：即使落地逻辑出错也不会重复应用。
                    self.picks.take(slot);
                    match slot {
                        PickSlot::OpenWith => self.finish_openwith_pick(found),
                        PickSlot::Background => self.finish_background_pick(found),
                    }
                    repaint = true;
                }
            }
        }
        // 提示还在展示期（含 3.2→4.0 s 的淡出）也要继续请帧，静默后彻底安静。
        if self.picks.notice_live(PickSlot::OpenWith) || self.picks.notice_live(PickSlot::Background) {
            animating = true;
        }
        if animating { ctx.request_repaint_after(Duration::from_millis(33)); }
        if repaint { ctx.request_repaint(); }
    }

    /// 「打开方式 → 在这台电脑上选择其它应用…」的结果落地。
    ///
    /// 与原同步逻辑一致：把选中的应用插到候选最前并选中（`add_choice` 自己处理
    /// 同名去重）。对话框如果在等待期间被关掉了，就没有可加的候选，安静丢弃
    /// —— 这是用户自己关的窗，不需要再提示。
    fn finish_openwith_pick(&mut self, found: Option<Vec<PathBuf>>) {
        let Some((exe, name)) = openwith_pick_choice(found) else {
            self.picks.note(PickSlot::OpenWith, "已取消选择", false);
            return;
        };
        let choice = crate::openwith::AppChoice {
            name: name.clone(),
            exe,
            icon: crate::coloricons::ColorIcon::App,
            recommended: false,
        };
        if let Some(d) = self.open_with.as_mut() {
            d.add_choice(choice);
            self.picks.note(PickSlot::OpenWith, format!("已加入候选应用：{name}"), true);
            self.dirty = true;
        }
    }

    /// 「自定义背景 → 选择图片 / 视频…」的结果落地（只接受存在且是文件的路径）。
    fn finish_background_pick(&mut self, found: Option<Vec<PathBuf>>) {
        let (path, text, ok) = background_pick_outcome(found);
        if let Some(p) = path {
            self.background = Some(p);
            self.dirty = true;
        }
        self.picks.note(PickSlot::Background, text, ok);
    }

    /// 两处选择器的只读快照（UI 不持有句柄，也不加锁）。
    fn ui_picks_snapshot(&self) -> crate::ui::PickUi {
        fn notice(n: Option<&(String, Instant, bool)>) -> Option<(String, f32, bool)> {
            n.map(|(s, at, ok)| (s.clone(), at.elapsed().as_secs_f32(), *ok))
        }
        crate::ui::PickUi {
            openwith_picking: !self.picks.accepting(PickSlot::OpenWith),
            openwith_secs: self.picks.waiting_secs(PickSlot::OpenWith).unwrap_or(0.0),
            openwith_notice: notice(self.picks.notice(PickSlot::OpenWith)),
            background_picking: !self.picks.accepting(PickSlot::Background),
            background_secs: self.picks.waiting_secs(PickSlot::Background).unwrap_or(0.0),
            background_notice: notice(self.picks.notice(PickSlot::Background)),
        }
    }

    /// 写入 `roots` 并立刻重建：范围变了还等周期门到点才扫，用户会以为设置没生效。
    fn index_write_roots(&mut self, roots: &str) {
        if self.plugin_str("zenfile.index", "roots", "") == roots { return; }
        crate::loader::index_set("roots", roots);
        PluginHost::set_setting(
            &mut self.plugin_registry, "zenfile.index", "roots", roots);
        let _ = crate::loader::index_rebuild();
        self.index_build_at = Instant::now();
        self.refresh_index_status();
    }

    /// 每帧节流状态刷新 + 按间隔自动重建。
    ///
    /// 自动重建要同时过**三道门**（见 `index_auto_due`）：周期门（`auto_rebuild`
    /// + `rebuild_interval_min`）、空闲门（`auto_idle` + `idle_minutes`）、时间段
    /// 门（`auto_schedule` + `schedule_start..schedule_end`）。三者的关系是
    /// **与**：全部满足才触发，任一条不满足就整轮跳过（不累计「欠下的重建」，
    /// 否则从休眠/全屏会议回来会立刻连扫好几次）。此外还要求：插件与 DLL 都在、
    /// DLL 报的 `enabled` 与 `auto_rebuild` 都开着、当前没有扫描在跑。
    ///
    /// 空闲门的起点是 `max(index_last_input, index_gate_at)`：**本窗口**最后一次
    /// 键鼠输入，或门控参数最后一次被改动，取较晚的一个（见 `index_idle_origin`）。
    /// 门控参数一改就把起点抬到当前时刻，所以「刚打开开关就立刻全盘重建」不可能
    /// 发生；一直有输入时也不会误判为空闲。
    ///
    /// 设置页的「立即重建」按钮走 `Action::RebuildIndex`，**不经过这里**，因此
    /// 手动重建永远不受任何门控限制。
    fn tick_index(&mut self, ctx: &Context) {
        // 插件在设置页关掉之后必须彻底停摆：不再轮询状态、不再按间隔重建
        // 索引，否则「关闭索引」对内存/CPU 没有任何效果。
        if !self.index_plugin_enabled() { return; }
        if !crate::loader::index_available() { return; }
        // 空闲门的数据源：只有真正发生了本窗口键鼠事件才推进计时。
        if frame_has_user_input(ctx.input(|i| InputProbe {
            events: i.events.len(),
            pointer_delta: i.pointer.delta(),
            pointer_down: i.pointer.any_down(),
        })) {
            self.index_last_input = Instant::now();
        }
        // 门控参数刚被改过（含本轮第一次看到这个签名）：空闲起点直接抬到此刻。
        // 参数一变，空闲计时从 0 重新开始，所以「刚打开开关 / 刚把 idle_minutes
        // 改小」之后的第一次 tick 一定不会通过空闲门。
        let sig = self.index_gate_signature();
        if sig.changed_from(self.index_gate_sig) {
            self.index_gate_sig = Some(sig);
            self.index_gate_at = Instant::now();
        }
        if self.index_status_at.elapsed() >= Duration::from_millis(500) {
            self.refresh_index_status();
        }
        let (running, interval, enabled, auto) =
            serde_json::from_str::<serde_json::Value>(&self.index_status)
                .map(|v| (
                    v["running"].as_bool().unwrap_or(false),
                    v["interval_min"].as_u64().unwrap_or(0),
                    v["enabled"].as_bool().unwrap_or(false),
                    v["auto_rebuild"].as_bool().unwrap_or(false),
                )).unwrap_or((false, 0, false, false));
        // 三道门各自求值再汇总：分开写是为了让「为什么这轮没扫」一眼可读。
        let interval_due = interval_gate_open(interval, self.index_build_at.elapsed());
        // 空闲起点 = max(最后一次本窗口键鼠输入, 门控参数最后一次被改动)。
        let idle_ok = idle_gate_open(
            sig.auto_idle,
            index_idle_origin(self.index_last_input, self.index_gate_at).elapsed(),
            sig.idle_minutes,
            self.ops.is_busy(),
        );
        let window_ok =
            schedule_window_open(sig.auto_schedule, sig.start, sig.end, local_minute_of_day());
        if index_auto_due(enabled && auto, running, interval_due, idle_ok, window_ok) {
            let _ = crate::loader::index_rebuild();
            self.index_build_at = Instant::now();
            self.refresh_index_status();
        }
        if running { ctx.request_repaint_after(Duration::from_millis(120)); }
    }

    /// 当前门控参数签名（空闲门 + 时间段门的全部输入，一次读全）。
    fn index_gate_signature(&self) -> IndexGateSig {
        IndexGateSig {
            auto_idle: self.plugin_str("zenfile.index", "auto_idle", "1") != "0",
            idle_minutes: self.plugin_str("zenfile.index", "idle_minutes", "5")
                .parse().unwrap_or(5),
            auto_schedule: self.plugin_str("zenfile.index", "auto_schedule", "0") != "0",
            start: parse_hhmm(&self.plugin_str("zenfile.index", "schedule_start", "02:00")),
            end: parse_hhmm(&self.plugin_str("zenfile.index", "schedule_end", "06:00")),
        }
    }

    /// 把空闲门的起点重置到当前时刻。
    ///
    /// 调用点：索引从「禁用」变「启用」（`sync_index_plugin` / 设置写入分支）、
    /// 门控参数被改动、插件重新加载之后。少了这一步，一个很旧的时间戳（甚至
    /// 构造时的时间戳）会让空闲门在下一帧就通过 → 立刻自动全盘重建。
    fn reset_index_idle(&mut self) {
        self.index_gate_at = Instant::now();
        // `None` 让下一帧的比较必然视为「参数变了」：先关再开这类参数值恰好
        // 没变的操作也要重新计时。
        self.index_gate_sig = None;
    }

    /// 把索引命中转成 Entry，复用已有的 recursive-results 通道与列表渲染。
    fn spawn_index_query(&mut self, leaf: u64) {
        let Some((tab_id, needle)) = self.tree.pane(leaf).map(|p| {
            let t = p.tab();
            (t.id, t.view.filter.clone())
        }) else { return };
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        let tx = self.search_tx.clone();
        if needle.trim().is_empty() {
            let _ = tx.send((gen, tab_id, Vec::new()));
            return;
        }
        let _ = std::thread::Builder::new()
            .name("zenfile-index-query".to_owned())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut results: Vec<Entry> = Vec::new();
                if let Some(json) = crate::loader::index_query(&needle, 0) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) {
                        if let Some(arr) = v.as_array() {
                            for it in arr {
                                let path = it["p"].as_str().unwrap_or("");
                                if path.is_empty() { continue; }
                                let pb = PathBuf::from(path);
                                let is_dir = it["d"].as_i64().unwrap_or(0) != 0;
                                let raw = it["n"].as_str().unwrap_or("");
                                // 开启「也匹配完整路径」时，命中可能只在目录名里。
                                // 列表还会按查询词做一次过滤，因此把路径带进显示名，
                                // 既保证结果可见，也让不同目录的同名文件可区分。
                                let name = if raw.to_lowercase().contains(&needle.to_lowercase()) {
                                    raw.to_owned()
                                } else {
                                    format!("{raw} · {path}")
                                };
                                results.push(Entry {
                                    name,
                                    kind: classify(pb.as_path(), is_dir),
                                    path: pb,
                                    is_dir,
                                    size: it["s"].as_u64().unwrap_or(0),
                                    modified: it["m"].as_i64().unwrap_or(0),
                                    attributes: 0,
                                });
                            }
                        }
                    }
                }
                let _ = tx.send((gen, tab_id, results));
            });
    }

    /// Kick off (or clear) the bounded recursive search for one tab.
    fn spawn_recursive(&mut self, leaf: u64) {
        // 全盘模式：改走内存索引，不再对当前目录做递归枚举。
        if self.index_mode {
            self.spawn_index_query(leaf);
            return;
        }
        let Some((tab_id, path, needle, opt)) = self.tree.pane(leaf).map(|p| {
            let t = p.tab();
            (t.id, t.path.clone(), t.view.filter.clone(), t.view.search)
        }) else { return; };
        if !opt.recursive || needle.trim().is_empty() || is_virtual(&path) {
            if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                t.view.set_recursive_results(Vec::new());
            }
            self.reindex_dirty();
            return;
        }
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        let tx = self.search_tx.clone();
        let _ = std::thread::Builder::new()
            .name("zenfile-recursive-search".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let results = recursive_search(&path, &needle, opt);
                let _ = tx.send((gen, tab_id, results));
            });
    }

    /// One place that guarantees an icon change is visible on the NEXT frame:
    /// drop thumbnails (including every ancestor fan preview), rasterised
    /// Fluent glyphs and preview-pane textures, then re-enumerate every tab.
    fn clear_icon_caches(&mut self, path: &std::path::Path) {
        self.thumbs.invalidate(path);
        self.thumbs.clear();
        self.icons.clear();
        self.previews.clear();
        self.refresh_all();
    }

    fn fail_rename(&mut self, ctx: &Context, path: &std::path::Path, name: &str,
                   new_name: &str, error: String) {
        self.rename_error = Some(RenameFailure {
            path: path.to_path_buf(),
            name: name.to_owned(),
            new_name: new_name.to_owned(),
            error,
            holders: crate::filelock::describe(path),
            pos: child_viewport_pos(ctx, crate::theme::RENAME_FAIL_W,
                                    crate::theme::RENAME_FAIL_H, 0.0, 0.0),
        });
    }

    fn reload_plugins(&mut self) {
        let saved = self.plugin_registry.saved_settings();
        let mut reg = PluginRegistry::default();
        reg.load_manifests(
            parse_manifests(crate::loader::plugin_manifests_json()
                .as_deref().unwrap_or("[]")),
            parse_contributions(crate::loader::plugin_contributions_json()
                .as_deref().unwrap_or("[]")));
        reg.apply_saved_settings(&saved);
        for id in &self.plugin_uninstalled { reg.uninstall(id); }
        for id in &self.plugin_disabled { reg.set_enabled(id, false); }
        self.plugin_registry = reg;
        self.sync_index_plugin();
        self.sync_recovery_plugin();
    }

    /// 阅读器插件当前是否可用（已安装、已启用、DLL 能力存在）。
    fn reader_active(&self) -> bool {
        self.plugin_registry.is_enabled("zenfile.reader")
    }

    fn plugin_str(&self, plugin: &str, key: &str, fallback: &str) -> String {
        self.plugin_registry.setting(plugin, key)
            .filter(|s| !s.is_empty()).unwrap_or_else(|| fallback.to_owned())
    }

    /// 右键菜单 / 补全可能在非编辑态触发，先自动进入编辑态再插入。
    fn ensure_reader_edit(&mut self) {
        if self.reader_edit.is_none() {
            if let Some(doc) = self.reader_doc.clone() {
                self.reader_edit = Some(ReaderEdit::new(&doc));
            }
        }
    }

    /// 编辑缓冲落盘。force = 立即写；否则等 400ms 防抖窗口。
    fn flush_reader_edit(&mut self, ctx: &Context, force: bool) {
        let Some(edit) = self.reader_edit.as_ref() else { return; };
        if !edit.dirty { return; }
        let auto = self.plugin_str("zenfile.reader", "auto_save", "1") != "0";
        if !force && (!auto || edit.changed.elapsed() < Duration::from_millis(400)) {
            ctx.request_repaint_after(Duration::from_millis(80));
            return;
        }
        let (path, text, enc) = (edit.path.clone(), edit.text.clone(), edit.enc.clone());
        let e = self.reader_edit.as_mut().unwrap();
        match crate::loader::reader_save(&path, &text, &enc) {
            Ok(used) => {
                e.dirty = false;
                e.enc = used.clone();
                e.state = SaveState::Saved;
                e.saved_at = Some(Instant::now());
                e.error.clear();
                if let Some(doc) = self.reader_doc.as_mut() {
                    if doc.path == path {
                        doc.text = text.clone();
                        doc.enc = used;
                        if doc.kind == "markdown" {
                            doc.blocks = crate::loader::reader_blocks(&text);
                        }
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Err(err) => {
                e.dirty = false;
                e.state = SaveState::Failed;
                e.error = err;
                ctx.request_repaint();
            }
        }
    }

    /// 按当前编码 / 视图重新解码文档并预算 Markdown 块。
    fn load_reader_doc(&mut self, src: &Path) {
        if crate::cloud::path::cloud_namespace_candidate(src) {
            self.ops.push_msg(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
            self.reader_doc = None;
            self.dirty = true;
            return;
        }
        // 同一个文件还有未保存的编辑时不要用磁盘内容覆盖缓冲区。
        if let Some(e) = self.reader_edit.as_ref() {
            if e.path == src && e.dirty { return; }
        }
        self.reader_edit = None;
        self.reader_inline = None;
        self.reader_export_status = None;
        self.reader_images.clear();
        let want = if self.reader_enc.is_empty() {
            self.plugin_str("zenfile.reader", "default_encoding", "auto")
        } else { self.reader_enc.clone() };
        let Some((text, used)) = crate::loader::reader_decode(src, &want) else {
            self.reader_doc = None;
            return;
        };
        let kind = crate::loader::reader_kind(src);
        let default_view = self.plugin_str("zenfile.reader", "default_view", "render");
        let view = if self.reader_view == 255 {
            if default_view == "source" || default_view == "edit" { 1 } else { 0 }
        } else { self.reader_view.min(1) };
        let blocks = if kind == "markdown" && view == 0 {
            crate::loader::reader_blocks(&text)
        } else { Vec::new() };
        let doc = ReaderDoc {
            path: src.to_path_buf(), enc: used, text, kind, blocks };
        // 源码视图本身就是可编辑预览：重新解码后立刻重建编辑缓冲，
        // 否则切换标签 / 改编码后视图会变成只读空白。
        if self.reader_view == 1 {
            self.reader_edit = Some(ReaderEdit::new(&doc));
        }
        self.reader_doc = Some(doc);
    }

    fn refresh_all(&mut self) {
        let mut jobs = Vec::new();
        collect_tab_ids(&self.tree, &mut jobs);
        for (leaf, idx) in jobs { self.start_load(leaf, idx); }
        self.dirty = true;
    }

    fn reindex_dirty(&mut self) {
        for_each_view(&mut self.tree, &mut |v: &mut DirView| { if v.dirty { v.reindex(); } });
    }

    fn watch(&mut self) {
        // 目录时间戳只能在后台线程取：`std::fs::metadata` 打到掉线的网络盘
        // 时单次可阻塞数十秒，而旧实现每 1.2 秒在绘制线程对每个标签页各做
        // 一次 —— 这就是「窗口莫名未响应」的另一条路径。
        let mut got = Vec::new();
        while let Ok(item) = self.watch_rx.try_recv() { got.push(item); }
        let now = Instant::now();
        for (tab_id, generation, stamp, complete, baseline) in got {
            if self.watch_inflight.get(&tab_id) == Some(&generation) {
                self.watch_inflight.remove(&tab_id);
            }
            let Some(stamp) = stamp else { continue; };
            let current_generation = find_tab(&self.tree, tab_id)
                .and_then(|(leaf, idx)| self.tree.pane(leaf).and_then(|pane| pane.tabs.get(idx)))
                .map(|tab| tab.view.generation);
            let Some(current_generation) = current_generation else { continue; };
            if !watch_result_is_current(current_generation, generation) { continue; }
            apply_watch_result(
                tab_id,
                stamp,
                complete,
                baseline,
                &mut self.watch_stamps,
                &mut self.watch_pending,
                now,
            );
        }
        if self.last_watch.elapsed() >= Duration::from_millis(1200) {
            self.last_watch = now;
            let mut jobs = Vec::new();
            collect_paths(&self.tree, &mut jobs);
            let live: std::collections::HashSet<u64> =
                jobs.iter().map(|(id, ..)| *id).collect();
            self.watch_stamps.retain(|id, _| live.contains(id));
            self.watch_pending.retain(|id, _| live.contains(id));
            for (tab_id, path, generation, complete) in jobs {
                if !filesystem_watch_allowed(&path) { continue; }
                if self.watch_inflight.contains_key(&tab_id) { continue; }
                self.watch_inflight.insert(tab_id, generation);
                if self.watch_tx.send((tab_id, path, generation, complete, false)).is_err() {
                    self.watch_inflight.remove(&tab_id);
                    break;
                }
            }
        }
        let due: Vec<u64> = self.watch_pending.iter()
            .filter(|(_, t)| t.elapsed() >= Duration::from_millis(320))
            .map(|(k, _)| *k)
            .collect();
        for id in due {
            self.watch_pending.remove(&id);
            if let Some((leaf, idx)) = find_tab(&self.tree, id) {
                self.start_load(leaf, idx);
            }
        }
    }

    /// Drop transient caches and return the working set when the shell is hidden.
    /// Hide the shell and drop its transient child viewports. An immediate
    /// viewport is a separate top-level window, so hiding only the root would
    /// leave an orphan Properties / transfer window on the desktop.
    fn hide_window(&mut self, _ctx: &Context) {
        self.properties.clear();
        self.properties_active = PathBuf::new();
        self.compact_path = PathBuf::new();
        self.compact_finished = false;
        self.compact_stop.store(true, Ordering::SeqCst);
        self.operations_open = false;
        // Closing the window is a session boundary for transient UI: the
        // staging flyout must be collapsed again when the tray restores it.
        self.stage_panel_open = false;
        self.press.stage_edit = false;
        // 关闭＝隐藏窗口、进程留在后台：不建托盘图标，窗口用 SW_HIDE
        // 真正藏起来，不再保留任何可见或半透明窗口资源，也不占任务栏。
        tray::hide_shell_hwnd(self.hwnd);
        self.suspended = true;
        self.suspend_cleanup();
    }

    /// Real exit: 只有显式「退出」动作（菜单 / ForceQuit / --bench）才走到这里。
    ///
    /// The visible windows go away inside this frame — the close button must
    /// not sit on a fully painted window while the final save runs — and the
    /// `Close` command is only a courtesy. `SW_HIDE` on the root stops winit
    /// from dispatching, so the run loop may never reach `on_exit`; the exit
    /// snapshot is therefore queued on the writer thread here and a one-shot
    /// watchdog guarantees the process leaves Task Manager either way.
    fn begin_exit(&mut self, ctx: &Context) {
        self.force_quit = true;
        tray::hide_shell_popups(self.hwnd);
        tray::hide_shell_hwnd(self.hwnd);
        // 界面先走：窗口消失的同一帧把热窗子进程清掉，剩下的只有状态落盘。
        crate::hotwindow::stop_hot();
        self.queue_final_save();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
        arm_exit_watchdog();
    }

    /// Queue the exit snapshot without waiting for it: the window is already
    /// gone, so nothing observable depends on the write landing this frame.
    fn queue_final_save(&mut self) {
        if !should_persist_state(self.persist_paths, self.hot_mode) {
            return;
        }
        self.state_saves.cancel_pending();
        let Some(snapshot) = self.persisted_snapshot() else { return };
        let merge_baseline = if self.merge_with_disk {
            self.startup_baseline.clone()
        } else {
            None
        };
        self.state_generation = self.state_generation.wrapping_add(1);
        let generation = self.state_generation;
        match self
            .state_writer
            .enqueue_with_options(snapshot, generation, merge_baseline, true)
        {
            Ok(ticket) => self.exit_ticket = Some(ticket),
            Err(error) => eprintln!("[ZenFile] failed to queue the exit state save: {error}"),
        }
    }

}
