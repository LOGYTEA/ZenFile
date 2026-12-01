impl App {
    fn suspend_cleanup(&mut self) {
        self.previews = PreviewCache::default();
        self.icons = ColorIconCache::default();
        self.thumbs = ThumbCache::default();
        self.menu = None;
        self.submenu = None;
        self.submenu_pinned = false;
        self.search_panel = false;
        let _ = crate::loader::trim_working_set();
    }

    /// Records press origins only. Every action fires on the corresponding
    /// RELEASE (see `ui::released` / `key_released` / `button_released`).
    fn sync_press(&mut self, ctx: &Context) {
        // Set by the title strip on the frame a tab drag finishes, so that the
        // releasing click cannot also activate/close a tab or a list row.
        self.press.tab_drag_consumed = false;
        // 右键拖到边缘分屏：提交那一帧吞掉同一次右键松开，下一帧再放开。
        self.press.split_drag_consumed = false;
        let (pp, sp, pr, sr, pos, origin, time, pdown) = ctx.input(|i| {
            let p = &i.pointer;
            (
                p.primary_pressed(), p.secondary_pressed(),
                p.primary_released(), p.secondary_released(),
                p.latest_pos(), p.press_origin(), i.time, p.primary_down(),
            )
        });
        // A sash gesture or a layout-editor brick drag is kept alive through
        // the release frame (where it commits), and retired on the next idle
        // frame. This also prevents a stale drag if the user leaves the page.
        if !pdown && !pr {
            self.press.layout_drag = None;
            self.press.layout_editor = None;
            self.press.column_drag = None;
        }
        // A selected preview chip belongs to the settings tab only; leaving
        // the page must not leave a stale outline when the user comes back.
        let in_settings = self.active_tab().map(|t| is_settings(&t.path)).unwrap_or(false);
        if !in_settings { self.press.layout_selected = None; }
        if self.press.clear_primary {
            self.press.primary_origin = None;
            self.press.clear_primary = false;
        }
        if self.press.clear_secondary {
            self.press.secondary_origin = None;
            self.press.clear_secondary = false;
        }
        if pp {
            // 快速点击可能在同一帧同时按下并松开；此时 egui 已清掉
            // press_origin，但 latest_pos 仍是这次点击的位置。
            self.press.primary_origin = origin.or(pos);
            self.press.press_at = pos.map(|p| (p, time));
            // A NEW gesture always starts clean. Without this, a latch left
            // by a cancelled OLE drag could survive into the next drag and
            // swallow its release (the drop would silently do nothing).
            self.press.swallow_release = false;
            // Only a genuine new press unlocks gestures. Clearing this on an
            // idle frame would let the stale "button held" state right after
            // DoDragDrop seed a rubber band under the staging flyout.
            self.press.gesture_locked = false;
        }
        // A right-button drag is a first-class gesture (Explorer uses it to
        // offer Copy/Move). Seed the same press origin/time for it.
        if sp {
            self.press.secondary_origin = origin;
            self.press.press_at = pos.map(|p| (p, time));
            // 右键按下的物理光标：分屏拖拽用它 + 物理位移推算窗口内光标，
            // 保证与 egui 的 rect 同坐标系（外框换算会偏一圈，窗口移动更偏）。
            self.press.split_phys_origin = Some(crate::native_drag::screen_cursor());
        }
        if pp {
            self.press.primary_mods = ctx.input(|i| i.events.iter().find_map(|event| match *event {
                egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: true, modifiers, .. } => Some(modifiers),
                _ => None,
            }));
        }
        if pr {
            self.press.clear_primary = true;
            self.press.prev_primary = self.press.last_primary;
            self.press.last_primary = pos.map(|p| (p, time));
            self.press.prev_primary_mods = self.press.primary_mods;
            // 连点手势：同一点上连续的松开只允许改变一次布局，后续松开退回
            // 单击（见 ui::PressState::note_chain_release）。三击的第三下因此
            // 不会再被当成新控件上的双击。
            self.press.note_chain_release(pos, time);
        } else {
            self.press.chain_hot = false;
            self.press.drop_expired_chain(time);
        }
        if sr { self.press.clear_secondary = true; }
        // 右键拖拽分屏的兜底：物理右键早就松了、却连松开事件都没收到
        // （焦点被抢 / 系统吞了事件），会话必须收掉，否则下一次普通右键
        // 会被它挡住、菜单弹不出来。
        if self.press.split_drag.is_some() && !sr && !crate::native_drag::secondary_down() {
            self.press.split_drag = None;
            crate::native_drag::release_capture();
        }
    }

    fn collect_keys(&self, ctx: &Context) -> Vec<Action> {
        let leaf = self.active_leaf;
        // Mouse side buttons (X1/X2) map to Explorer-style back / forward.
        // winit reports them as Back/Forward, egui-winit maps those to Extra1/Extra2.
        let side: Vec<Action> = ctx.input(|i| {
            let mut s = Vec::new();
            if i.pointer.button_released(egui::PointerButton::Extra1) {
                s.push(Action::Back { leaf });
            }
            if i.pointer.button_released(egui::PointerButton::Extra2) {
                s.push(Action::Forward { leaf });
            }
            s
        });

        // Recording a new chord owns the whole keyboard: no shell shortcut,
        // including Esc-to-close-menu, may fire while the settings page waits.
        if let Some(index) = self.shortcut_capture {
            return ctx.input(move |i| {
                let mut v = side;
                if i.key_released(egui::Key::Escape) {
                    v.push(Action::CaptureShortcut(None));
                    return v;
                }
                for e in &i.events {
                    if let egui::Event::Key { key, pressed: false, repeat: false, modifiers, .. } = e {
                        // A bare Backspace clears the binding instead of assigning it.
                        let chord = if *key == egui::Key::Backspace
                            && !modifiers.ctrl && !modifiers.shift && !modifiers.alt
                        {
                            String::new()
                        } else {
                            Binding::new(*key, modifiers.ctrl, modifiers.shift, modifiers.alt).chord()
                        };
                        v.push(Action::AssignShortcut { index, chord });
                        break;
                    }
                }
                v
            });
        }

        // egui keeps `Memory::focused()` on a TextEdit even after the pointer
        // clicks elsewhere. Suppressing the whole keyboard there would kill
        // every shell shortcut for the rest of the session, so only the chords
        // that genuinely type into the field are held back. Escape gives the
        // field an explicit way to release focus.
        let editing = ctx.memory(|m| m.focused());
        if ctx.input(|i| i.key_released(egui::Key::Escape)) {
            if let Some(id) = editing { ctx.memory_mut(|m| m.surrender_focus(id)); }
        }
        // 阅读器编辑器同样是模态文本输入：Ctrl+A/C/X/V 等和文件列表冲突的
        // 和弦必须让给 TextEdit，否则打字时会顺带选中/剪切磁盘文件。
        let in_text = editing.is_some() || self.reader_edit.is_some();
        // An inline rename is a MODAL text edit. `Memory::focused()` is not a
        // reliable guard: the virtualised row (and therefore its TextEdit) may
        // be scrolled out of view, and focus is only requested during draw -
        // AFTER this function has already dispatched keys. Without this gate,
        // Enter fires `Cmd::OpenSelected` and walks INTO the folder instead of
        // committing the new name. egui's TextEdit still handles Ctrl+A/C/X/V.
        let renaming = self.rename.is_some();
        // 菜单编辑器开着时，Esc 归编辑器：先退出改名，再退出编辑态。菜单本身
        // 不能因为按了一下 Esc 就整个消失（用户会以为改动丢了）。
        let editing_menu = self.new_menu_editor.is_some();
        let zoom = self.cfg.zoom;
        let index = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
        ctx.input(move |i| {
            let mut v = side;
            if !editing_menu && i.key_released(egui::Key::Escape) {
                v.push(Action::CloseMenu);
            }
            // One table drives both dispatch and the settings page. Each chord
            // is unique, so at most one command fires per released key.
            if !renaming {
                for cmd in Cmd::ALL {
                    let mut matched = false;
                    for binding in [self.shortcuts.get(*cmd), Shortcuts::additional(*cmd)]
                        .into_iter().flatten() {
                        if in_text && binding.text_edit_conflict() { continue; }
                        if binding.released_in(&i.events) { matched = true; break; }
                    }
                    if matched { v.push(cmd_action(*cmd, leaf, index)); }
                }
            }
            if i.modifiers.ctrl && i.smooth_scroll_delta.y.abs() > 0.5 {
                v.push(Action::SetZoom(zoom + i.smooth_scroll_delta.y * 0.0015));
            }
            v
        })
    }

    fn apply_actions(&mut self, ctx: &Context, actions: Vec<Action>) {
        for a in actions { self.apply_one(ctx, a); }
    }

    /// When the global WOF compression job finishes, re-stat the folder it
    /// acted on so 磁盘占用 / 占用空间 reflect the new (compressed) on-disk
    /// size. Driven off a rising edge so it fires exactly once per job, even
    /// in auto-compress mode where `finished` then stays latched.
    fn poll_compact_finish(&mut self) {
        let finished = self.compact_progress.lock().map(|g| g.finished).unwrap_or(false);
        if finished && !self.compact_finished {
            self.compact_finished = true;
            let path = self.compact_path.clone();
            if !path.as_os_str().is_empty() {
                if let Some(st) = self.properties.get_mut(&path) {
                    st.status = Some(("压缩任务已完成，正在刷新占用空间".to_owned(), false));
                    let result = st.result.clone();
                    spawn_stat(path.clone(), result);
                }
            }
        }
        if !finished { self.compact_finished = false; }
    }

    /// 把一次已完成的扫描写入有限大小的缓存。缓存让「关掉再打开」不再
    /// 触发整盘遍历；显式重新扫描会先作废旧条目。
    fn poll_space_cache(&mut self) {
        let fresh: Vec<(PathBuf, Arc<crate::space::SpaceNode>, crate::space::ScanProgress)> =
            self.space_windows.iter()
                .filter(|(_, st)| !st.cached)
                .filter_map(|(k, st)| {
                    let (r, p) = st.scan.snapshot();
                    match r { Some(Ok(n)) => Some((k.clone(), n, p)), _ => None }
                }).collect();
        for (k, root, progress) in fresh {
            self.space_cache.insert(k.clone(), SpaceCacheEntry {
                root, progress, at: Instant::now(),
            });
            if let Some(st) = self.space_windows.get_mut(&k) { st.cached = true; }
        }
        self.space_cache.retain(|_, e| e.at.elapsed() < SPACE_CACHE_TTL);
        while self.space_cache.len() > 4 {
            let oldest = self.space_cache.iter().min_by_key(|(_, e)| e.at)
                .map(|(k, _)| k.clone());
            match oldest { Some(k) => { self.space_cache.remove(&k); }, None => break }
        }
    }

    /// 下钻 / 回到根：记录历史，使鼠标侧键与 Alt+←→ 能原路返回。
    fn space_set_focus(&mut self, path: &Path, focus: PathBuf, remember: bool) {
        let Some(st) = self.space_windows.get_mut(path) else { return; };
        if st.focus == focus { return; }
        st.focus = focus.clone();
        if remember {
            st.focus_history.truncate(st.focus_pos + 1);
            st.focus_history.push(focus);
            if st.focus_history.len() > 64 {
                let drop = st.focus_history.len() - 64;
                st.focus_history.drain(0..drop);
                st.focus_pos = st.focus_pos.saturating_sub(drop);
            }
            st.focus_pos = st.focus_history.len() - 1;
        }
        self.space_gen = self.space_gen.wrapping_add(1);
        st.gen = self.space_gen;
    }

    /// 沿下钻历史前进一步或后退一步。
    fn space_step_focus(&mut self, path: &Path, delta: isize) {
        let Some(st) = self.space_windows.get_mut(path) else { return; };
        let np = if delta < 0 { st.focus_pos.saturating_sub(1) }
            else { (st.focus_pos + 1).min(st.focus_history.len().saturating_sub(1)) };
        if np == st.focus_pos { return; }
        st.focus_pos = np;
        st.focus = st.focus_history[np].clone();
        self.space_gen = self.space_gen.wrapping_add(1);
        st.gen = self.space_gen;
    }

    /// Load `path` into one tab. `remember` is true for a fresh navigation
    /// (pushes a history entry) and false for Back / Forward (the cursor has
    /// already been moved by the caller).
    ///
    /// Virtual pages (MTP devices, archives, readers) are NOT Win32 paths:
    /// they must be dispatched to their own loaders. Sending one to
    /// `Enumerator::start` makes the worker call std::fs::read_dir on a
    /// `::{ZENFILE-…}` string, which renders as the red "无法读取目录" error.
    fn load_path(&mut self, ctx: &Context, leaf: u64, path: PathBuf, remember: bool) {
        hot_trace("load_path_enter", || format!("leaf={leaf} remember={remember} path={}", path.display()));
        self.load_path_inner(ctx, leaf, path, remember);
        hot_trace("load_path_exit", || "completed".into());
    }

    fn load_path_inner(&mut self, ctx: &Context, leaf: u64, path: PathBuf, remember: bool) {
        if crate::cloud::path::malformed_cloud_namespace(&path) {
            self.reject_cloud_local_operation(ctx, &[path]);
            return;
        }
        if remember {
            if let Some(tab) = self.tree.pane(leaf).map(|pane| pane.tab()) {
                self.dir_scrolls.insert((tab.id, tab.view.path.clone()), tab.view.scroll_offset);
            }
        }
        // 进入驱动器根：状态栏要显示硬盘信息，这里就触发一次后台采集。
        // `request` 自带缓存与 in-flight 去重，重复进入同一盘不会重复测速。
        if zenfile_core::model::is_drive_root(&path) {
            crate::diskinfo::request(&path);
        }
        if is_cloud_listing_path(&path) {
            let Some(pane) = self.tree.pane_mut(leaf) else { return; };
            let idx = pane.active;
            pane.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.start_cloud_load(leaf, idx);
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        // 压缩包内部路径：不启动文件系统枚举，直接由插件填视图。
        if let Some((src, inner)) = archive_source(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_archive_view(leaf, &src, &inner);
            self.finish_load(ctx, &path);
            return;
        }
        // 阅读器页：同样不进文件系统枚举器，由插件解码填充。
        if let Some(src) = reader_source(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_reader_doc(&src);
            self.finish_load(ctx, &path);
            return;
        }
        // 便携设备虚拟页：内容来自 Shell 命名空间，后台线程枚举。
        if let Some((name, id, inner)) = device_source(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_device_view(leaf, &path, &name, &id, &inner);
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        // 回收站虚拟页：内容来自系统回收站快照，绝不能交给 Win32 枚举器。
        if is_recycle(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_recycle_view(leaf);
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        if is_tasks(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            crate::procman::refresh(true);
            crate::sysmon::refresh(true);
            crate::sysservices::refresh(true);
            crate::sysconnections::refresh(true);
            crate::taskhistory::sample();
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        let Some((tab_id, hidden, system)) = self.tree.pane(leaf)
            .map(|p| { let t = p.tab(); (t.id, t.show_hidden, t.show_system) }) else { return; };
        let gen = self.enums.start(tab_id, path.clone(), hidden, system);
        let cur_mode = self.tree.pane(leaf).map(|p| p.tab().view_mode);
        let remembered = self.dir_modes.get(&path).copied()
            .or(cur_mode).unwrap_or(self.default_view_mode);
        if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
            t.navigate(path.clone(), gen, remember);
            t.view_mode = remembered;
        }
        self.rebaseline_watch(tab_id);
        self.finish_load(ctx, &path);
    }

    /// 进入回收站页时立刻触发一次后台刷新，并先把已有快照填进视图。
    fn load_recycle_view(&mut self, leaf: u64) {
        crate::recycle::refresh(true);
        self.apply_recycle_snapshot(leaf);
    }

    /// 把回收站快照写成 DirView 条目；重建时保留仍然有效的选择态，否则
    /// 每 400 ms 的轮询会把用户刚选中的项目清掉，导致「还原」永远为空。
    fn apply_recycle_snapshot(&mut self, leaf: u64) {
        let entries = crate::recycle::entries();
        let err = crate::recycle::error();
        let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) else { return; };
        let selected = t.view.selection.clone();
        t.view.begin_load(u64::MAX);
        t.view.path = recycle_path();
        t.view.push_batch(entries);
        t.view.reindex();
        t.view.complete = true;
        t.view.error = err;
        t.view.dirty = true;
        t.view.selection = selected.into_iter()
            .filter(|p| t.view.entries.iter().any(|e| e.path == *p))
            .collect();
    }

    /// 执行一条 AI 提议的文件操作。
    ///
    /// 全部走 ZenFile 自己的落盘路径：新建复用 `new_item` 的目录创建分支，
    /// 重命名复用 `loader::core_rename`（与界面里 F2 重命名同一实现），
    /// 删除走 `OpQueue` 的回收站任务（可还原），导航走 `load_dir`。
    /// 任何情况下都不启动命令行或外部进程。
    fn run_ai_op(&mut self, ctx: &Context, op: zenfile_core::model::AiFileOp) {
        use zenfile_core::model::AiFileOp;
        let leaf = self.active_leaf;
        let dir = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
        if is_virtual(&dir) || dir.as_os_str().is_empty() {
            self.ops.push_msg("当前位置不支持文件操作".into(), true);
            self.dirty = true;
            return;
        }
        match op {
            AiFileOp::NewFolder { dir: _, name } => {
                let target = crate::ai::resolve_target(&dir, std::path::Path::new(&name));
                let Some(target) = target else {
                    self.ops.push_msg("已忽略：目标不在当前目录内".into(), true);
                    self.dirty = true;
                    return;
                };
                if target.exists() {
                    self.ops.push_msg(format!("已存在同名项：{name}"), true);
                } else {
                    // NewFolder 只读 dest：sources 仅用于进度卡片的来源显示。
                    // 传成 sources 会「成功完成 0 个文件」却什么都没建。
                    self.ops.submit(OpKind::NewFolder, vec![target.clone()], Some(target));
                    // 任务在后台线程里落盘，完成后由 need_refresh 重新枚举；
                    // 立即 start_load 会读到一个还没建好的目录。
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
                self.dirty = true;
            }
            AiFileOp::Rename { from, to } => {
                let Some(src) = crate::ai::resolve_target(&dir, &from) else {
                    self.ops.push_msg("已忽略：源位置不在当前目录内".into(), true);
                    self.dirty = true;
                    return;
                };
                // `to` 只是名字时拼到源文件所在目录，避免跨目录移动。
                let base = src.parent().unwrap_or(&dir).to_path_buf();
                let Some(dst) = crate::ai::resolve_target(&base, &to) else {
                    self.ops.push_msg("已忽略：目标名不合法".into(), true);
                    self.dirty = true;
                    return;
                };
                if !src.exists() {
                    self.ops.push_msg(format!("找不到要重命名的项：{}", from.display()), true);
                } else if dst.exists() {
                    self.ops.push_msg(format!("已存在同名项：{}", to.display()), true);
                } else {
                    match crate::loader::core_rename(&src, &dst) {
                        Ok(()) => {
                            let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                            self.start_load(leaf, idx);
                        }
                        Err(e) => self.ops.push_msg(format!("重命名失败：{e}"), true),
                    }
                }
                self.dirty = true;
            }
            AiFileOp::Trash { paths } => {
                let mut targets = Vec::new();
                for p in &paths {
                    match crate::ai::resolve_target(&dir, p) {
                        Some(t) if t.exists() => targets.push(t),
                        Some(_) => {}
                        None => {
                            self.ops.push_msg(format!("已忽略目录外的路径：{}", p.display()), true);
                        }
                    }
                }
                if targets.is_empty() {
                    self.ops.push_msg("没有可删除的项目".into(), true);
                } else {
                    // 回收站语义：可还原，不是永久删除。
                    self.ops.submit(OpKind::Delete, targets, None);
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
                self.dirty = true;
            }
            AiFileOp::Navigate { path } => {
                let target = if path.is_absolute() { path } else { dir.join(path) };
                if crate::cloud::path::cloud_namespace_candidate(&target) {
                    match crate::cloud::path::open_path_plan(
                        &target, self.entry_is_dir(leaf, &target)) {
                        crate::cloud::path::OpenPathPlan::Navigate(target) => {
                            self.load_path(ctx, leaf, target, true);
                        }
                        crate::cloud::path::OpenPathPlan::Reject => {
                            self.reject_cloud_local_operation(ctx, &[target]);
                        }
                        crate::cloud::path::OpenPathPlan::Local(_) => unreachable!(),
                    }
                } else if target.is_dir() {
                    self.load_path(ctx, leaf, target, true);
                } else {
                    self.ops.push_msg(format!("目录不存在：{}", target.display()), true);
                }
                self.dirty = true;
            }
        }
        ctx.request_repaint();
    }

    /// 「新建」菜单所有条目的唯一落盘入口。虚拟页给出明确反馈而不是静默
    /// 什么都不做；成功后统一交给 pending_rename 选中并进入内联重命名。
    fn new_item(&mut self, ctx: &Context, leaf: u64, key: &str) {
        let dir = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
        if is_virtual(&dir) || dir.as_os_str().is_empty() {
            self.ops.push_msg("此位置不支持新建，请先进入一个本地磁盘文件夹".into(), true);
            self.dirty = true;
            return;
        }
        let Some(spec) = crate::newitem::find(key) else {
            self.ops.push_msg(format!("未知的新建类型：{key}"), true);
            self.dirty = true;
            return;
        };
        // 快捷方式交给 Windows 自己的向导（与资源管理器一致），向导会负责
        // 命名，ZenFile 不抢重命名焦点，只在完成后刷新目录。
        if spec.wizard {
            let ok = std::process::Command::new("rundll32.exe")
                .arg("appwiz.cpl,NewLinkHere")
                .arg(&dir)
                .spawn().is_ok();
            self.ops.push_msg(
                if ok { "已打开「创建快捷方式」向导".into() }
                else { "无法打开快捷方式向导".into() }, !ok);
            if ok {
                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                self.start_load(leaf, idx);
            }
            self.dirty = true;
            return;
        }
        // 普通目录同步落盘（保持点击即刻进入重命名的手感）；只有需要 UAC
        // 时才把 ShellExecuteExW(runas) + 等待助手进程丢到后台线程。后者
        // 会阻塞数秒，留在 UI 线程里就是「点新建卡一下」。
        match crate::newitem::create_or_request(&dir, &spec) {
            Ok(crate::newitem::CreateStep::Done(target)) => {
                self.pending_rename = Some((leaf, target));
                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                self.start_load(leaf, idx);
            }
            Ok(crate::newitem::CreateStep::Elevate(req)) => {
                let id = crate::newitem::spawn_elevate(req);
                self.pending_new.push((id, leaf));
                ctx.request_repaint();
            }
            Err(e) => self.ops.push_msg(e, true),
        }
        self.dirty = true;
    }

    /// 把回收站操作提交到 OpQueue，与复制/移动共用同一个进度窗口。
    fn start_recycle_job(&mut self, ctx: &Context, leaf: u64,
                         kind: crate::recycle::ActionKind, paths: Vec<PathBuf>) {
        if crate::recycle::action_busy() {
            self.ops.push_msg("回收站正在处理上一项操作，请稍候".into(), true);
            self.dirty = true;
            return;
        }
        let (count, total_bytes, _) = crate::recycle::summary();
        let n = match kind {
            crate::recycle::ActionKind::Empty => count,
            _ => paths.len(),
        };
        if n == 0 {
            self.ops.push_msg("没有需要处理的项目".into(), true);
            self.dirty = true;
            return;
        }
        let op = match kind {
            crate::recycle::ActionKind::Restore => crate::ops::OpKind::RecycleRestore,
            crate::recycle::ActionKind::Purge => crate::ops::OpKind::RecyclePurge,
            crate::recycle::ActionKind::Empty => crate::ops::OpKind::RecycleEmpty,
        };
        crate::recycle::set_op_busy(true);
        self.ops.submit_recycle(op, paths, n, total_bytes);
        self.dirty = true;
        ctx.request_repaint();
        let _ = leaf;
    }

    /// 回收后台提权新建的结果：成功后选中并进入内联重命名，失败弹提示。
    fn poll_new_jobs(&mut self, ctx: &Context) {
        if self.pending_new.is_empty() { return; }
        let mut done: Vec<(u64, Result<PathBuf, String>)> = Vec::new();
        self.pending_new.retain(|(id, leaf)| {
            match crate::newitem::take_result(*id) {
                None => true,
                Some(r) => { done.push((*leaf, r)); false }
            }
        });
        for (leaf, r) in done {
            match r {
                Ok(target) => {
                    // UAC 可能耗时数秒，用户期间也许已经切走。只在同一目录
                    // 才抢重命名焦点，否则留下一个永远等不到条目的悬挂状态。
                    let same_dir = target.parent().is_some_and(|parent| {
                        self.tree.pane(leaf)
                            .is_some_and(|p| p.tab().path == parent)
                    });
                    if same_dir {
                        self.pending_rename = Some((leaf, target));
                    }
                    let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                    self.start_load(leaf, idx);
                }
                Err(e) => self.ops.push_msg(e, true),
            }
            self.dirty = true;
        }
        // UAC 期间主窗口也要继续重绘（提示浮层、悬停等），否则看起来又像卡住。
        if self.pending_new.is_empty() { ctx.request_repaint(); }
        else { ctx.request_repaint_after(Duration::from_millis(50)); }
    }

    fn finish_load(&mut self, ctx: &Context, path: &Path) {
        self.search.clear();
        self.address = display_path(path);
        self.address_editing = false;
        self.dirty = true;
        ctx.request_repaint();
    }

    /// 打开一个**文件**的统一策略：始终使用此应用 → 阅读器（插件启用且
    /// 接管该类型）→ 软件自己的「打开方式」对话框。
    ///
    /// 最后一步刻意不直接 `open::that`：交给系统关联时，没关联的类型会
    /// 静默失败，用户看到「双击没反应」。弹自己的打开方式框，用户能自己
    /// 选程序，也能勾「始终使用此应用」下次直接走第一条。
    /// 所有入口（文件列表双击、收藏栏、快捷方式…）都必须走这里。
    fn open_file_by_policy(&mut self, ctx: &Context, path: PathBuf, leaf: u64) {
        use zenfile_core::model::reader_root;
        if self.reject_cloud_local_operation(ctx, std::slice::from_ref(&path)) { return; }
        if let Some(exe) = self.default_apps
            .get(&crate::openwith::ext_key(&path)).cloned() {
            let p2 = path;
            let _ = std::thread::Builder::new()
                .name("zenfile-open-with".into())
                .stack_size(256 * 1024)
                .spawn(move || { let _ = crate::openwith::launch(&exe, &p2); });
        } else if self.reader_active()
            && !crate::loader::reader_kind(&path).is_empty() {
            self.apply_one(ctx, Action::Navigate { leaf, path: reader_root(&path) });
        } else if is_direct_open_ext(&path) {
            // 快捷方式 / 程序 / 脚本 / 协议文件：它们本身就是要「执行」的
            // 东西，弹「选一个程序打开」反而不对，直接交系统处理。
            spawn_external_open(path);
        } else {
            // 普通数据文件、没有默认应用、阅读器也不接管：弹软件自己的
            // 打开方式框。之前静默交系统，没关联时等于「双击没反应」。
            self.apply_one(ctx, Action::OpenWith { path });
        }
    }

    fn apply_one(&mut self, ctx: &Context, a: Action) {
        self.last_activity = Instant::now();
        let cloud_paths = self.cloud_action_paths(&a);
        if self.reject_cloud_local_operation(ctx, &cloud_paths) { return; }
        let is_back = matches!(&a, Action::Back { .. });
        let is_cut = matches!(&a, Action::CutSel { .. });
        match a {
            Action::Navigate { leaf, path } => self.load_path(ctx, leaf, path, true),
            Action::Back { leaf } | Action::Forward { leaf } => {
                // 历史回退只改游标，不往 history 里再压一条；随后与正向导航
                // 共用同一套虚拟页装载逻辑。以前这里无条件调用 enums.start，
                // 遇到「::{ZENFILE-DEVICE}:…」这类 Shell 命名空间路径就会
                // 落到 std::fs::read_dir，报 os error 3。
                let next = {
                    let Some(p) = self.tree.pane(leaf) else { return; };
                    let t = p.tab();
                    let np = if is_back { t.hist_pos.saturating_sub(1) }
                        else { (t.hist_pos + 1).min(t.history.len().saturating_sub(1)) };
                    if np == t.hist_pos { return; }
                    np
                };
                let cur = self.tree.pane(leaf).map(|pane| pane.tab().path.clone()).unwrap_or_default();
                let tab_id = self.tree.pane(leaf).map(|pane| pane.tab().id);
                if let Some(p) = self.tree.pane_mut(leaf) { p.tab_mut().hist_pos = next; }
                let path = self.tree.pane(leaf)
                    .map(|p| p.tab().history[next].clone()).unwrap_or_default();
                let restore_parent = is_back && is_direct_parent(&cur, &path);
                let restore_scroll = if restore_parent && self.cfg.restore_up_scroll {
                    tab_id.and_then(|id| self.dir_scrolls.get(&(id, path.clone())).copied())
                } else { None };
                let restore_selection = (restore_parent && self.cfg.restore_up_selection)
                    .then_some(cur.clone());
                self.load_path(ctx, leaf, path.clone(), false);
                if restore_parent && self.tree.pane(leaf).is_some_and(|pane| pane.tab().path == path) {
                    if let Some(tab) = self.tree.pane_mut(leaf).map(|pane| pane.tab_mut()) {
                        if restore_scroll.is_some() || restore_selection.is_some() {
                            tab.view.restart_restore_animation();
                        }
                        tab.view.restore_scroll_offset = restore_scroll;
                        tab.view.restore_selection = restore_selection;
                    }
                }
            }
            Action::Up { leaf } => {
                let cur = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
                // 压缩包虚拟目录按包内层级向上；已在包根时回到压缩包所在
                // 的磁盘文件夹，而不是「此电脑」或一段无效路径。
                let up = if let Some((src, inner)) = archive_source(&cur) {
                    let root = archive_root(&src);
                    if inner.is_empty() {
                        src.parent().map(Path::to_path_buf).unwrap_or_else(this_pc_path)
                    } else {
                        let parts: Vec<&str> = inner.split('/').filter(|s| !s.is_empty()).collect();
                        if parts.len() <= 1 { root }
                        else { archive_child(&root, &parts[..parts.len() - 1].join("/")) }
                    }
                } else if let Some((name, id, inner)) = device_source(&cur) {
                    // 设备内向上：回到上一层；已在设备根时回「此电脑」。
                    let parts: Vec<&str> = inner.split('/').filter(|s| !s.is_empty()).collect();
                    if parts.is_empty() { this_pc_path() }
                    else { device_at(&name, &id, &parts[..parts.len() - 1].join("/")) }
                } else if is_virtual(&cur)
                    || cur.to_string_lossy().starts_with(VIRTUAL_DEVICE)
                {
                    // 残损的设备虚拟路径（缺 `|id|` 段，例如旧面包屑拆出来的
                    // 「::{ZENFILE-DEVICE}:Xiaomi 17」）不是有效页，向上只能回此电脑。
                    this_pc_path()
                }
                else { cur.parent().map(|p| p.to_path_buf()).unwrap_or_else(this_pc_path) };
                let tab_id = self.tree.pane(leaf).map(|pane| pane.tab().id);
                let restore_scroll = if self.cfg.restore_up_scroll {
                    tab_id.and_then(|id| self.dir_scrolls.get(&(id, up.clone())).copied())
                } else { None };
                let restore_selection = self.cfg.restore_up_selection.then_some(cur.clone());
                self.apply_one(ctx, Action::Navigate { leaf, path: up.clone() });
                if self.tree.pane(leaf).is_some_and(|pane| pane.tab().path == up) {
                    if let Some(tab) = self.tree.pane_mut(leaf).map(|pane| pane.tab_mut()) {
                        if restore_scroll.is_some() || restore_selection.is_some() {
                            tab.view.restart_restore_animation();
                        }
                        tab.view.restore_scroll_offset = restore_scroll;
                        tab.view.restore_selection = restore_selection;
                    }
                }
            }
            Action::Refresh { leaf } => {
                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                self.start_load(leaf, idx);
            }
            Action::NewTab { leaf, path } => {
                // A fresh tab always lands on "This PC"; cloning the current
                // path made a new tab opened from Settings unusable.
                let base = path.unwrap_or_else(this_pc_path);
                let id = self.next_id();
                let sort = self.active_tab().map(|t| t.view.sort).unwrap_or(SortKey::Name);
                // A new tab must not inherit the current directory's layout.
                let mode = self.dir_modes.get(&base).copied()
                    .unwrap_or(self.default_view_mode);
                let mut t = Tab::new(id, base.clone());
                t.view.sort = sort;
                t.view_mode = mode;
                let Some(p) = self.tree.pane_mut(leaf) else { return; };
                p.tabs.push(t);
                p.active = p.tabs.len() - 1;
                let idx = p.active;
                self.active_leaf = leaf;
                self.start_load(leaf, idx);
                self.address = display_path(&base);
                self.dirty = true;
            }
            Action::DuplicateTab { leaf, index } => {
                let path = self.tree.pane(leaf).and_then(|p| p.tabs.get(index)).map(|t| t.path.clone());
                if let Some(path) = path { self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) }); }
            }
            Action::NewWindow { path } => {
                let p = path.unwrap_or_else(|| self.active_tab()
                    .map(|t| t.path.clone()).unwrap_or_else(home_path));
                spawn_window(&p, self.window_rect);
            }
            Action::DetachTab { leaf, index } => {
                let Some(path) = self.tree.pane(leaf)
                    .and_then(|p| p.tabs.get(index)).map(|t| t.path.clone()) else { return; };
                spawn_window(&path, self.window_rect);
                // Moving the only tab out would leave an empty window; in that
                // case keep the tab and simply open an independent window.
                let count = self.tree.pane(leaf).map(|p| p.tabs.len()).unwrap_or(0);
                if count > 1 { self.apply_one(ctx, Action::CloseTab { leaf, index }); }
            }
            Action::ReorderTab { leaf, from, to } => {
                if let Some(p) = self.tree.pane_mut(leaf) {
                    if from < p.tabs.len() && to < p.tabs.len() && from != to {
                        let tab = p.tabs.remove(from);
                        p.tabs.insert(to, tab);
                        p.active = to;
                        self.address = display_path(&p.tabs[to].path);
                    }
                }
                self.dirty = true;
            }
            Action::RefreshTab { leaf, index } => { self.start_load(leaf, index); }
            Action::CopyTabPath { leaf, index } => {
                let text = self.tree.pane(leaf).and_then(|p| p.tabs.get(index))
                    .map(|t| t.path.to_string_lossy().into_owned()).unwrap_or_default();
                ctx.copy_text(text);
            }
            Action::ActivateRelative { leaf, delta } => {
                let n = self.tree.pane(leaf).map(|p| p.tabs.len()).unwrap_or(0);
                if n == 0 { return; }
                let cur = self.tree.pane(leaf).map(|p| p.active as i32).unwrap_or(0);
                let next = (cur + delta).rem_euclid(n as i32) as usize;
                self.apply_one(ctx, Action::ActivateTab { leaf, index: next });
            }
            Action::CloseTab { leaf, index } => {
                let count = self.tree.pane(leaf).map(|p| p.tabs.len()).unwrap_or(0);
                if count <= 1 {
                    self.apply_one(ctx, Action::CloseLeaf { leaf });
                    return;
                }
                if let Some(p) = self.tree.pane_mut(leaf) {
                    // The replay entry is pushed by the tab strip itself, which
                    // knows the tab's real screen rect. Keys/shortcuts close
                    // without a replay rather than animating a wrong position.
                    p.tabs.remove(index);
                    p.active = p.active.min(p.tabs.len() - 1);
                }
                let idx = self.tree.pane(leaf).unwrap().active;
                self.start_load(leaf, idx);
                self.address = display_path(&self.tree.pane(leaf).unwrap().tab().path);
                self.dirty = true;
            }
            Action::CloseOtherTabs { leaf, index } => {
                let keep = self.tree.pane(leaf).and_then(|p| p.tabs.get(index)).cloned();
                if let (Some(t), Some(p)) = (keep, self.tree.pane_mut(leaf)) {
                    p.tabs = vec![t];
                    p.active = 0;
                    self.start_load(leaf, 0);
                }
                self.dirty = true;
            }
            Action::CloseTabsRight { leaf, index } => {
                let mut reload = None;
                if let Some(p) = self.tree.pane_mut(leaf) {
                    if index + 1 < p.tabs.len() {
                        p.tabs.truncate(index + 1);
                        p.active = p.active.min(index);
                        reload = Some(p.active);
                    }
                }
                if let Some(i) = reload {
                    self.start_load(leaf, i);
                    self.address = display_path(&self.tree.pane(leaf).unwrap().tab().path);
                }
                self.dirty = true;
            }
            Action::ActivateTab { leaf, index } => {
                let Some(n) = self.tree.pane(leaf).map(|p| p.tabs.len()) else { return; };
                if n == 0 { return; }
                let idx = index.min(n - 1);
                let already = self.active_leaf == leaf
                    && self.tree.pane(leaf).map(|p| p.active) == Some(idx);
                if let Some(p) = self.tree.pane_mut(leaf) { p.active = idx; }
                self.active_leaf = leaf;
                // Clicking the tab that is already active must not re-enumerate
                // the directory (it used to replay the whole loading animation).
                if already { return; }
                self.start_load(leaf, idx);
                self.address = display_path(&self.tree.pane(leaf).unwrap().tab().path);
                self.search.clear();
                self.dirty = true;
            }
            Action::FocusLeaf { leaf } => { self.active_leaf = leaf; }
            Action::Split { leaf, axis } => {
                let path = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_else(home_path);
                let tab_id = self.next_id();
                let pane_id = self.next_id();
                let mut t = Tab::new(tab_id, path.clone());
                t.view_mode = self.dir_modes.get(&path).copied()
                    .unwrap_or(self.default_view_mode);
                if let Some(cur) = self.active_tab() {
                    t.view.sort = cur.view.sort;
                    t.view.desc = cur.view.desc;
                }
                let pane = Pane { id: pane_id, tabs: vec![t], active: 0 };
                self.tree.split_leaf(leaf, axis, pane);
                self.start_load(pane_id, 0);
                self.dirty = true;
            }
            Action::OpenInSplit { leaf, path } => {
                // 目标：文件夹→自己；软件内可打开的文件→阅读器页；其余→所在目录。
                let target = match self.split_target(leaf, &path) {
                    crate::cloud::path::SplitPathPlan::Navigate(path) => path,
                    crate::cloud::path::SplitPathPlan::Reader(path) => path,
                    crate::cloud::path::SplitPathPlan::Parent => {
                        path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.clone())
                    }
                    crate::cloud::path::SplitPathPlan::Reject => {
                        self.reject_cloud_local_operation(ctx, &[path]);
                        return;
                    }
                };
                let tab_id = self.next_id();
                let pane_id = self.next_id();
                let mut t = Tab::new(tab_id, target);
                t.view_mode = self.default_view_mode;
                if let Some(cur) = self.active_tab() {
                    t.view.sort = cur.view.sort;
                    t.view.desc = cur.view.desc;
                }
                let pane = Pane { id: pane_id, tabs: vec![t], active: 0 };
                // Axis::Horizontal = 沿水平方向切一刀 → 左右两个窗格（Axis::Vertical 是上下）。
                if self.tree.split_leaf(leaf, zenfile_core::model::Axis::Horizontal, pane) {
                    self.active_leaf = pane_id;
                    self.start_load(pane_id, 0);
                    self.dirty = true;
                }
            }
            Action::OpenInSplitSide { leaf, path, side } => {
                // 右键拖到窗格某条边：在该方向拆出新窗格。左/右用水平刀口，
                // 上/下用竖直刀口；左侧与上侧的新窗格必须排在前面，否则它
                // 会跑到源窗格右边 / 下面，方向就反了。
                use zenfile_core::model::Axis;
                let target = match self.split_target(leaf, &path) {
                    crate::cloud::path::SplitPathPlan::Navigate(path) => path,
                    crate::cloud::path::SplitPathPlan::Reader(path) => path,
                    crate::cloud::path::SplitPathPlan::Parent => {
                        path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.clone())
                    }
                    crate::cloud::path::SplitPathPlan::Reject => {
                        self.reject_cloud_local_operation(ctx, &[path]);
                        return;
                    }
                };
                let tab_id = self.next_id();
                let pane_id = self.next_id();
                let mut t = Tab::new(tab_id, target);
                t.view_mode = self.default_view_mode;
                if let Some(cur) = self.active_tab() {
                    t.view.sort = cur.view.sort;
                    t.view.desc = cur.view.desc;
                }
                let pane = Pane { id: pane_id, tabs: vec![t], active: 0 };
                let axis = if side <= 1 { Axis::Horizontal } else { Axis::Vertical };
                if self.tree.split_leaf(leaf, axis, pane) {
                    // 新窗格落在后侧（b）。左 / 上方向还要再把两半换位。
                    if side == 0 || side == 2 {
                        self.tree.swap_children_containing(pane_id);
                    }
                    ctx.data_mut(|m| m.insert_temp(
                        egui::Id::new("zf-swap-flash"), std::time::Instant::now()));
                    self.active_leaf = pane_id;
                    self.start_load(pane_id, 0);
                    self.dirty = true;
                    ctx.request_repaint();
                }
            }
            Action::SwapPanes { leaf } => {
                if self.tree.swap_children_containing(leaf) {
                    // 记一个时间戳，让分栏线闪一下，用户能看出「换了」。
                    ctx.data_mut(|m| m.insert_temp(
                        egui::Id::new("zf-swap-flash"),
                        std::time::Instant::now()));
                    self.dirty = true;
                    ctx.request_repaint();
                }
            }
            Action::CloseLeaf { leaf } => {
                if self.tree.leaf_count() <= 1 {
                    self.apply_one(ctx, Action::RequestClose);
                    return;
                }
                if let Some(survivor) = self.tree.close_leaf(leaf) {
                    self.active_leaf = survivor;
                    self.address = display_path(&self.tree.pane(survivor).unwrap().tab().path);
                }
                self.dirty = true;
            }
            Action::OpenEntry { leaf, path, new_tab } => {
                // Cloud paths are not Win32 paths. Decide only from the current
                // remote Entry before picker/archive/filesystem probes.
                if crate::cloud::path::cloud_namespace_candidate(&path) {
                    if crate::cloud::path::malformed_cloud_namespace(&path) {
                        self.reject_cloud_local_operation(ctx, &[path]);
                        return;
                    }
                    match self.entry_is_dir(leaf, &path) {
                        Some(true) => {
                            if new_tab {
                                self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) });
                            } else {
                                self.apply_one(ctx, Action::Navigate { leaf, path });
                            }
                        }
                        Some(false) => {
                            let entry = self.tree.pane(leaf).and_then(|pane| {
                                pane.tab()
                                    .view
                                    .entries
                                    .iter()
                                    .find(|entry| entry.path == path)
                                    .cloned()
                            });
                            let Some(spec) = entry.as_ref().and_then(cloud_download_spec) else {
                                self.ops.push_msg("云文件信息无效，无法下载".into(), true);
                                self.dirty = true;
                                return;
                            };
                            self.ops.submit_download(spec);
                            self.dirty = true;
                            ctx.request_repaint();
                        }
                        None => {
                            self.reject_cloud_local_operation(ctx, &[path]);
                        }
                    }
                    return;
                }
                // --pick：选中磁盘文件后把路径交给调用方并关闭选择器窗口。
                if self.picker_mode && path.is_file() {
                    let _ = std::fs::write(
                        std::env::temp_dir().join("zenfile-pick.txt"),
                        path.to_string_lossy().as_bytes());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                // 便携设备内条目：目录在 Shell 命名空间下钻，文件通过
                // IStream 复制出来后在 ZenFile 内打开，绝不交给 Explorer。
                if let Some((name, id, inner)) = device_source(&path) {
                    let is_dir = self.tree.pane(leaf)
                        .and_then(|p| p.tab().view.entries.iter()
                            .find(|e| e.path == path).map(|e| e.is_dir))
                        .unwrap_or(false);
                    if is_dir {
                        self.apply_one(ctx, Action::Navigate { leaf, path });
                        return;
                    }
                    let leaf_name = inner.rsplit('/').next().unwrap_or(&name).to_owned();
                    let safe = leaf_name.replace(['/', '\\', ':', '|'], "_");
                    let dir = crate::portable::staging_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let target = dir.join(&safe);
                    let (dname, did, drel) = (name.clone(), id.clone(), inner.clone());
                    let t2 = target.clone();
                    let _ = std::thread::Builder::new()
                        .name("zenfile-device-export".into())
                        .stack_size(256 * 1024)
                        .spawn(move || {
                            if crate::portable::export(&dname, &did, &drel, &t2).is_ok() {
                                spawn_external_open(t2);
                            }
                        });
                    self.shell_feedback = Some((true,
                        format!("正在从设备读取 {leaf_name}…")));
                    self.dirty = true;
                    return;
                }
                // 压缩包内条目：目录进入下一层，文件解压到临时目录后打开。
                if let Some((src, inner)) = archive_source(&path) {
                    let is_dir = self.tree.pane(leaf)
                        .and_then(|p| p.tab().view.entries.iter()
                            .find(|e| e.path == path).map(|e| e.is_dir))
                        .unwrap_or(false);
                    if is_dir {
                        // 平铺视图里点目录要落回该层的逐层浏览，否则画面
                        // 看起来没有变化（平铺本来就列了所有层级）。
                        self.archive_flat = false;
                        self.apply_one(ctx, Action::Navigate { leaf, path });
                    } else {
                        let safe = inner.replace(['/', '\\', ':'], "_");
                        let dir = std::env::temp_dir()
                            .join("ZenFileArchiveView")
                            .join(format!("{}_{safe}", std::process::id()));
                        let opts = archive_options(&self.plugin_registry, false);
                        if crate::loader::archive_extract(&src, &dir, &opts).is_ok() {
                            let target = dir.join(
                                inner.replace('/', std::path::MAIN_SEPARATOR_STR));
                            if target.is_dir() {
                                self.apply_one(ctx, Action::Navigate { leaf, path: target });
                            } else if target.exists() {
                                spawn_external_open(target);
                            } else {
                                self.archive_status = Some((false, "条目解压后未找到".to_owned()));
                            }
                        } else {
                            self.archive_status = Some((false, "无法解压该条目".to_owned()));
                        }
                    }
                    return;
                }
                // 磁盘上的压缩包：双击/回车直接打开为只读虚拟目录。
                if !path.is_dir() && crate::loader::archive_classify(&path).0 > 0 {
                    self.apply_one(ctx, Action::OpenArchive { path });
                    return;
                }
                if path.is_dir() || is_virtual(&path) {
                    if new_tab { self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) }); }
                    else { self.apply_one(ctx, Action::Navigate { leaf, path }); }
                } else {
                    self.open_file_by_policy(ctx, path, leaf);
                }
            }
            // 导航栏（收藏等）里的文件：没有「当前窗格」语义，打开到活动窗格。
            Action::OpenViaPolicy { path } => {
                let leaf = self.active_leaf;
                if crate::cloud::path::cloud_namespace_candidate(&path) {
                    match crate::cloud::path::open_via_policy_plan(
                        &path, self.entry_is_dir(leaf, &path)) {
                        crate::cloud::path::OpenPathPlan::Navigate(path) => {
                            self.apply_one(ctx, Action::Navigate { leaf, path });
                        }
                        crate::cloud::path::OpenPathPlan::Reject => {
                            self.reject_cloud_local_operation(ctx, &[path]);
                        }
                        crate::cloud::path::OpenPathPlan::Local(_) => unreachable!(),
                    }
                } else if path.is_dir() || is_virtual(&path) {
                    self.apply_one(ctx, Action::Navigate { leaf, path });
                } else {
                    self.open_file_by_policy(ctx, path, leaf);
                }
            }
            Action::OpenExternal { path } => { spawn_external_open(path); }
            Action::InvokeShellVerb { ctx, id } => {
                // 不清空快照：菜单关闭后的淡出残影仍要按同一套行渲染，否则
                // shell 子菜单入口会在淡出中途消失。下次右键 rebuild 时整体替换。
                let label = self.shell_menu.items.iter()
                    .find(|v| v.ctx == ctx && v.id == id)
                    .map(|v| v.label.clone())
                    .unwrap_or_default();
                if !self.shell_menu.invoke(ctx, id) {
                    // 之前是静默失败，用户只看到「点了没反应」。Shell 返回失败
                    // 时给出可见反馈，并带上条目名便于定位。
                    self.ops.push_msg(
                        format!("「{label}」未能执行，系统返回失败"), true);
                }
            }
            Action::OpenPortableDevice { id, name, leaf } => {
                // 在 ZenFile 内打开设备虚拟页，不再 ShellExecute 跳到 Explorer。
                let path = device_at(&name, &id, "");
                self.apply_one(ctx, Action::Navigate { leaf, path });
            }
            Action::OpenPortableExternal { id } => {
                // 仅当用户从右键菜单显式选择时才交给 Explorer。
                std::thread::Builder::new()
                    .name("zenfile-device-external".into())
                    .stack_size(256 * 1024)
                    .spawn(move || { let _ = crate::devices::open_device(&id); })
                    .ok();
            }
            Action::OpenSelected { leaf } => {
                let sel = self.tree.pane(leaf).map(|p| p.tab().view.selected_entries()).unwrap_or_default();
                // 回收站里回车 = 还原选中项，不去打开不存在的伪路径。
                if self.tree.pane(leaf).map(|p| is_recycle(&p.tab().path))
                    .unwrap_or(false) {
                    let paths: Vec<PathBuf> = sel.iter().map(|e| e.path.clone()).collect();
                    if !paths.is_empty() {
                        self.apply_one(ctx, Action::RecycleRestore { leaf, paths });
                    }
                    return;
                }
                if let Some(e) = sel.first() {
                    let path = e.path.clone();
                    let new_tab = false;
                    self.apply_one(ctx, Action::OpenEntry { leaf, path, new_tab });
                }
            }
            Action::SelectAll { leaf } => {
                if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                    let paths: Vec<PathBuf> = t.view.visible.iter().filter_map(|&i| t.view.entries.get(i)).map(|e| e.path.clone()).collect();
                    t.view.selection = paths.into_iter().collect();
                }
            }
            Action::SetSort(key) => {
                if let Some(t) = self.active_tab_mut() { t.view.sort = key; t.view.dirty = true; }
                self.dirty = true;
            }
            Action::ToggleSortDir => {
                if let Some(t) = self.active_tab_mut() { t.view.desc = !t.view.desc; t.view.dirty = true; }
                self.dirty = true;
            }
            Action::ReorderColumn { from, to } => {
                let next = self.current_columns().move_column(from, to);
                self.store_current_columns(next);
            }
            Action::ResizeColumn { id, width } => {
                let next = self.current_columns().set_width(id, width);
                self.store_current_columns(next);
            }
            Action::ToggleColumn(id) => {
                let next = self.current_columns().toggle_column(id);
                self.store_current_columns(next);
            }
            Action::ResetColumns => {
                if self.cfg.column_scope == 1 {
                    if ColumnConfig::default() != self.cfg.columns {
                        self.cfg.columns = ColumnConfig::default();
                        self.dirty = true;
                    }
                } else if let Some(path) = self.current_column_override() {
                    if self.dir_columns.remove(&path).is_some() {
                        self.dirty = true;
                    }
                }
            }
            Action::SetColumnScope(scope) => {
                let next = scope.min(1);
                if self.cfg.column_scope != next {
                    self.cfg.column_scope = next;
                    self.dirty = true;
                }
            }
            Action::SetViewMode(mode) => {
                // Only this directory is affected, and it is remembered for
                // when the user comes back to it.
                let path = self.active_tab().map(|t| t.path.clone());
                if let Some(t) = self.active_tab_mut() { t.view_mode = mode; }
                if let Some(p) = path { self.dir_modes.insert(p, mode); }
                self.dirty = true;
            }
            Action::SetZoom(z) => {
                self.cfg.zoom = z.clamp(0.7, 2.0);
                self.dirty = true;
            }
            Action::SetFilter { leaf, text } => {
                if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                    t.view.filter = text;
                    t.view.dirty = true;
                }
                self.dirty = true;
                self.spawn_recursive(leaf);
            }
            Action::CopySel { leaf } | Action::CutSel { leaf } => {
                let cut = is_cut;
                let sel = self.tree.pane(leaf).map(|p| p.tab().view.selected_entries()).unwrap_or_default();
                self.clipboard.paths = sel.into_iter().map(|e| e.path).collect();
                self.clipboard.cut = cut;
                if !self.clipboard.paths.is_empty() {
                    crate::native_drag::write_file_clipboard(&self.clipboard.paths, cut);
                }
            }
            Action::ShowPropertiesSelected { leaf } => {
                let selected = self.selected_paths(leaf);
                let Some(path) = selected.into_iter().next() else { return; };
                self.apply_one(ctx, Action::ShowProperties { path });
            }
            Action::Paste { leaf } => {
                if let Some((paths, cut)) = crate::native_drag::read_file_clipboard() {
                    self.clipboard.paths = paths;
                    self.clipboard.cut = cut;
                }
                if self.clipboard.paths.is_empty() { return; }
                let dest = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
                if is_virtual(&dest) {
                    // 之前是静默 return；回收站/云盘等虚拟页里按 Ctrl+V 会
                    // 像按键失灵，明确告知更符合 Explorer 行为。
                    self.ops.push_msg("此位置不支持粘贴".into(), true);
                    return;
                }
                let src = self.clipboard.paths.clone();
                let cut = self.clipboard.cut;
                let mut conflicts = 0usize;
                for s in &src {
                    if let Some(name) = s.file_name() {
                        let candidate = dest.join(name);
                        // 剪切到源目录自身是无害 no-op，不算冲突。
                        if cut && candidate == *s { continue; }
                        if candidate.exists() { conflicts += 1; }
                    }
                }
                if conflicts > 0 {
                    // 目标已有同名项：挂起提交参数，等用户在模态弹窗里选择
                    // 替换 / 保留两者 / 跳过（对齐 Explorer「替换或跳过文件」）。
                    self.paste_pending = Some((dest, cut, src));
                    self.confirm = Some(ConfirmKind::PasteConflict { leaf, n: conflicts });
                    self.dirty = true;
                    ctx.request_repaint();
                    return;
                }
                let kind = if cut { OpKind::Move } else { OpKind::Copy };
                self.ops.submit_with_conflict(kind, src, Some(dest),
                    crate::ops::ConflictPolicy::KeepBoth);
                if cut { self.clipboard.paths.clear(); }
            }
            Action::DeleteSel { leaf } => {
                // 回收站页里的「删除」语义是永久删除，不是把伪路径再丢进回收站。
                if self.tree.pane(leaf).map(|p| is_recycle(&p.tab().path))
                    .unwrap_or(false) {
                    let paths: Vec<PathBuf> = self.tree.pane(leaf)
                        .map(|p| p.tab().view.selection.iter().cloned().collect())
                        .unwrap_or_default();
                    self.apply_one(ctx, Action::RecyclePurge { leaf, paths });
                    return;
                }
                let sel = self.tree.pane(leaf).map(|p| p.tab().view.selected_entries()).unwrap_or_default();
                if sel.is_empty() { return; }
                let paths: Vec<PathBuf> = sel.into_iter().map(|e| e.path).collect();
                self.ops.submit(OpKind::Delete, paths, None);
                self.need_refresh = true;
                self.need_refresh_seen = false;
                self.need_refresh_frames = 0;
            }
            Action::CopyPaths(paths) => {
                self.clipboard.paths = paths;
                self.clipboard.cut = false;
                crate::native_drag::write_file_clipboard(&self.clipboard.paths, false);
            }
            Action::CutPaths(paths) => {
                self.clipboard.paths = paths;
                self.clipboard.cut = true;
                crate::native_drag::write_file_clipboard(&self.clipboard.paths, true);
            }
            Action::DeletePaths(paths) => {
                let paths: Vec<PathBuf> = paths
                    .into_iter().filter(|p| !is_virtual(p)).collect();
                if paths.is_empty() { return; }
                self.ops.submit(OpKind::Delete, paths, None);
                self.need_refresh = true;
                self.need_refresh_seen = false;
                self.need_refresh_frames = 0;
            }
            Action::NewFolder { leaf } => self.new_item(ctx, leaf, "folder"),
            Action::NewFile { leaf } => self.new_item(ctx, leaf, "txt"),
            Action::NewItem { leaf, key } => self.new_item(ctx, leaf, &key),
            Action::SetDefaultNew { key } => {
                // 只接受菜单里真实存在的类型，避免删掉类型后残留一个指向
                // 不存在条目的默认值（主区会静默退回空白文件，看起来像失灵）。
                self.default_new = key.filter(|k| {
                    self.new_menu.iter().any(|e| &e.key == k)
                });
                self.dirty = true;
            }
            Action::EditNewMenu => {
                // 就地编辑：菜单必须留着，编辑态由 new_menu_body 自己切换。
                if self.new_menu_editor.is_none() {
                    self.new_menu_editor = Some(NewMenuEditor {
                        items: self.new_menu.clone(),
                        // 「取消」要还原到进编辑之前，所以先留一份快照。
                        backup: self.new_menu.clone(),
                        // 旧的位置表留着会让刚打开的菜单播一轮无意义的滑动。
                        prev: Default::default(),
                        ..Default::default()
                    });
                }
                self.dirty = true;
            }
            Action::CloseNewMenuEditor => {
                // 「完成」只是退出编辑态回到类型面板，菜单本身不动。
                if let Some(ed) = self.new_menu_editor.take() {
                    self.new_menu = ed.items;
                }
                self.dirty = true;
            }
            Action::MoveNewMenuEntry { from, to } => {
                // 浏览态直接拖格子的落点提交；索引越界/原位不动都算无操作。
                if crate::newitem::move_entry_to(&mut self.new_menu, from, to) {
                    self.dirty = true;
                }
            }
            Action::OpenRecycleBin { leaf } => {
                self.apply_one(ctx, Action::Navigate { leaf, path: recycle_path() });
            }
            Action::RecycleRefresh { leaf } => {
                crate::recycle::refresh(true);
                self.dirty = true;
                ctx.request_repaint_after(Duration::from_millis(120));
                let _ = leaf;
            }
            Action::RecycleRestore { leaf, paths } => {
                self.start_recycle_job(ctx, leaf,
                    crate::recycle::ActionKind::Restore, paths);
            }
            Action::RecyclePurge { leaf, paths } => {
                // 永久删除不可撤销：与「清空回收站」一致，先过模态确认。
                self.purge_pending = Some(paths);
                let n = self.purge_pending.as_ref().map(|v| v.len()).unwrap_or(0);
                self.confirm = Some(ConfirmKind::RecyclePurge { leaf, n });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RecyclePurgeConfirm { leaf } => {
                self.confirm = None;
                let paths = self.purge_pending.take().unwrap_or_default();
                if !paths.is_empty() {
                    self.start_recycle_job(ctx, leaf,
                        crate::recycle::ActionKind::Purge, paths);
                }
            }
            Action::PasteReplace { leaf } => {
                self.confirm = None;
                if let Some((dest, cut, src)) = self.paste_pending.take() {
                    let kind = if cut { OpKind::Move } else { OpKind::Copy };
                    self.ops.submit_with_conflict(kind, src, Some(dest),
                        crate::ops::ConflictPolicy::Replace);
                    if cut { self.clipboard.paths.clear(); }
                }
                let _ = leaf;
            }
            Action::PasteKeepBoth { leaf } => {
                self.confirm = None;
                if let Some((dest, cut, src)) = self.paste_pending.take() {
                    let kind = if cut { OpKind::Move } else { OpKind::Copy };
                    self.ops.submit_with_conflict(kind, src, Some(dest),
                        crate::ops::ConflictPolicy::KeepBoth);
                    if cut { self.clipboard.paths.clear(); }
                }
                let _ = leaf;
            }
            Action::PasteSkip { leaf } => {
                self.confirm = None;
                if let Some((dest, cut, src)) = self.paste_pending.take() {
                    let kind = if cut { OpKind::Move } else { OpKind::Copy };
                    self.ops.submit_with_conflict(kind, src, Some(dest),
                        crate::ops::ConflictPolicy::Skip);
                    if cut { self.clipboard.paths.clear(); }
                }
                let _ = leaf;
            }
            Action::RecycleEmpty { leaf } => {
                // 改成明确的模态确认弹窗，不再用「6 秒内再点一次」。
                self.confirm = Some(ConfirmKind::RecycleEmpty { leaf });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RecycleEmptyConfirm { leaf } => {
                self.confirm = None;
                self.start_recycle_job(ctx, leaf,
                    crate::recycle::ActionKind::Empty, Vec::new());
            }
            Action::CloseConfirm => {
                self.confirm = None;
                // 取消时一并释放挂起的提交参数，避免下次弹窗拿到旧数据。
                self.paste_pending = None;
                self.purge_pending = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RenameStart { leaf, path } => {
                let one = path.or_else(|| self.tree.pane(leaf).and_then(|p| {
                    let t = p.tab();
                    if t.view.selection.len() == 1 { t.view.selection.iter().next().cloned() } else { None }
                }));
                if let Some(target) = one {
                    // Pin the selection to the exact item being renamed.
                    if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                        t.view.selection.clear();
                        t.view.selection.insert(target.clone());
                    }
                    let name = target.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    self.rename = Some((leaf, 0, name, true));
                    self.rename_path = Some(target);
                }
            }
            Action::Rename { leaf, new_name } => {
                let trimmed = new_name.trim().to_owned();
                let path = self.rename_path.clone().or_else(|| self.tree.pane(leaf).and_then(|p| {
                    let t = p.tab();
                    if t.view.selection.len() == 1 { t.view.selection.iter().next().cloned() } else { None }
                }));
                let invalid = trimmed.is_empty()
                    || trimmed.chars().count() > 255
                    || trimmed.ends_with('.')
                    || trimmed.chars().any(|c| c.is_control())
                    || trimmed.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']);
                if let Some(path) = path {
                    let name = path.file_name()
                        .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    if invalid {
                        self.fail_rename(ctx, &path, &name, &trimmed,
                            "名称无效：不能为空 / 不能以句点结尾 / 不超过 255 字符，且不能包含 \\ / : * ? \" < > |".into());
                        self.ops.push_msg("名称无效".into(), true);
                    } else {
                        let target = path.with_file_name(&trimmed);
                        if target != path {
                            if let Err(e) = crate::loader::core_rename(&path, &target) {
                                self.fail_rename(ctx, &path, &name, &trimmed, e.to_string());
                                self.ops.push_msg(format!("重命名失败：{e}"), true);
                            } else {
                                self.rename_error = None;
                                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                                self.start_load(leaf, idx);
                            }
                        }
                    }
                }
                self.rename = None;
                self.rename_path = None;
            }
            Action::DismissRenameError => { self.rename_error = None; }
            Action::UnlockFile { path } => {
                let res = crate::filelock::unlock(&path);
                match &res {
                    Ok(msg) => { self.ops.push_msg(msg.clone(), false); self.refresh_all(); }
                    Err(msg) => { self.ops.push_msg(msg.clone(), true); }
                }
                // 占用状态刚被改过：下一次右键必须重新探测，不能拿旧缓存。
                crate::lockprobe::invalidate(&path);
                set_prop_status(self, res);
                // An open Properties window must not keep showing holders
                // that were just terminated from the context menu.
                self.apply_one(ctx, Action::RefreshFileHolders);
            }
            Action::UnlockAndRetryRename => {
                if let Some(mut f) = self.rename_error.clone() {
                    match crate::filelock::unlock(&f.path) {
                        Ok(msg) => {
                            self.ops.push_msg(msg, false);
                            crate::lockprobe::invalidate(&f.path);
                            let target = f.path.with_file_name(&f.new_name);
                            match crate::loader::core_rename(&f.path, &target) {
                                Ok(()) => {
                                    self.rename_error = None;
                                    self.refresh_all();
                                }
                                Err(e) => {
                                    f.error = format!("重试仍然失败：{e}");
                                    f.holders = crate::filelock::describe(&f.path);
                                    self.rename_error = Some(f);
                                }
                            }
                        }
                        Err(e) => {
                            f.error = e.clone();
                            f.holders = crate::filelock::describe(&f.path);
                            self.rename_error = Some(f);
                            self.ops.push_msg(e, true);
                        }
                    }
                }
            }
            Action::RefreshIconCache { path } => {
                self.clear_icon_caches(&path);
                self.apply_one(ctx, Action::RefreshProperties);
                set_prop_status(self,
                                Ok("图标缓存已清空，正在重新加载".into()));
            }
            Action::ShowMenu { menu, pos } => {
                self.menu = Some((menu, Pos2::new(pos.0, pos.1)));
                self.submenu = None;
        self.submenu_pinned = false;
                self.submenu_rect = None;
                self.menu_seq = self.menu_seq.wrapping_add(1);
            }
            Action::CloseMenu => {
                self.menu = None;
                self.submenu = None;
                self.submenu_pinned = false;
            }
            Action::ToggleTheme => {
                // Start a cross-fade from the currently displayed palette to
                // the new one; update() drives the interpolation each frame.
                let next = Theme::load(!self.theme_target.dark, &crate::loader::paths().assets);
                        self.theme_from = Some(self.theme);
                self.theme_target = next;
                self.theme_start = Instant::now();
                self.dirty = true;
                let _ = ctx;
            }
            Action::ToggleNav => {
                self.cfg.layout.toggle_kind(LayoutKind::NavPane, LayoutDock::Left);
                self.dirty = true;
            }
            Action::TogglePcExpand => { self.cfg.pc_expanded = !self.cfg.pc_expanded; self.dirty = true; }
            Action::ToggleFavExpand => { self.cfg.fav_expanded = !self.cfg.fav_expanded; self.dirty = true; }
            Action::PinFavorite(path) => {
                pin_favorite(&mut self.favorites, &path);
                self.dirty = true;
            }
            Action::MoveFavorite { path, delta } => {
                if move_favorite(&mut self.favorites, &path, delta) { self.dirty = true; }
            }
            other => self.apply_one_rest2(ctx, other),
        }
    }
}
