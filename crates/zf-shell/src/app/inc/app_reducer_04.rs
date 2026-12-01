impl App {
    fn apply_one_rest4(&mut self, ctx: &Context, a: Action) {
        match a {
            Action::OpenSpaceAnalysis { path } => {
                // 同一目标已经开着窗口就不再重扫；否则优先复用缓存结果，
                // 避免「每次进这页面都会重新扫描」。
                if self.space_windows.contains_key(&path) {
                    self.menu = None;
                    return;
                }
                let hit = self.space_cache.get(&path)
                    .filter(|e| e.at.elapsed() < SPACE_CACHE_TTL)
                    .map(|e| (e.root.clone(), e.progress.clone()));
                let (scan, cached) = match hit {
                    Some((root, progress)) =>
                        (crate::space::ScanHandle::completed(root, progress), true),
                    None => (crate::space::spawn_scan(path.clone()), false),
                };
                if !cached { self.space_cache.remove(&path); }
                self.space_gen = self.space_gen.wrapping_add(1);
                self.space_instance = self.space_instance.wrapping_add(1);
                self.space_windows.insert(path.clone(), SpaceState {
                    path: path.clone(), instance_id: self.space_instance,
                    focus: path.clone(),
                    scan,
                    pos: child_viewport_pos(ctx, theme::SPACE_W, theme::SPACE_H, 0.0, 0.0),
                    gen: self.space_gen,
                    cached,
                    focus_history: vec![path.clone()],
                    focus_pos: 0,
                });
                self.menu = None;
                self.dirty = true;
                ctx.request_repaint_after(Duration::from_millis(80));
            }
            Action::CloseSpaceAnalysis { path } => {
                if let Some(st) = self.space_windows.remove(&path) { st.scan.cancel(); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceRescan { path } => {
                // 手动重扫作废旧缓存，新结果完成后由 poll_space_cache 写回。
                if let Some(st) = self.space_windows.get_mut(&path) {
                    st.scan.cancel();
                    st.focus = path.clone();
                    st.focus_history = vec![path.clone()];
                    st.focus_pos = 0;
                    st.cached = false;
                    st.scan = crate::space::spawn_scan(path.clone());
                    self.space_gen = self.space_gen.wrapping_add(1);
                    st.gen = self.space_gen;
                }
                self.space_cache.remove(&path);
                self.dirty = true;
                ctx.request_repaint_after(Duration::from_millis(80));
            }
            Action::SpaceFocus { path, focus } => {
                self.space_set_focus(&path, focus, true);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceBack { path } => {
                self.space_step_focus(&path, -1);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceForward { path } => {
                self.space_step_focus(&path, 1);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceHome { path } => {
                self.space_set_focus(&path, path.clone(), true);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceReveal { path } => {
                let target = if path.is_dir() { path.clone() }
                             else { path.parent().map(|p| p.to_path_buf()).unwrap_or(path) };
                self.apply_one(ctx, Action::RevealFolder(target));
            }
            Action::OpenDiskCleanup { path } => {
                let r = crate::sysinfo::disk_cleanup(&path);
                set_prop_status(self,
                                if r.ok { Ok(r.message) } else { Err(r.message) });
            }
            Action::CreateShare { path, name, remark, all_access, max_uses } => {
                // The stat now lives behind the shared `result` slot (filled by the
                // background thread); a poisoned or not-yet-ready slot keeps the old
                // "no share yet" behaviour instead of creating a duplicate share.
                let existing = self.properties.get(&self.properties_active)
                    .and_then(|st| st.result.lock().ok().and_then(|g| g.clone()))
                    .and_then(|s| s.own_share.clone());
                let r = if existing.is_some() {
                    crate::sysinfo::update_share(&path, &name, &remark, all_access, max_uses)
                } else {
                    crate::sysinfo::create_share(&path, &name, &remark, all_access, max_uses)
                };
                set_prop_status(self,
                                if r.ok { Ok(r.message) } else { Err(r.message) });
                self.apply_one(ctx, Action::RefreshProperties);
            }
            Action::DeleteShare { path, name } => {
                let r = if crate::sysinfo::share_owned_by(&path, &name) {
                    crate::sysinfo::delete_share(&name)
                } else {
                    crate::sysinfo::OpResult {
                        ok: false,
                        message: "该共享不属于当前文件夹，已阻止删除".into(),
                    }
                };
                set_prop_status(self,
                                if r.ok { Ok(r.message) } else { Err(r.message) });
                self.apply_one(ctx, Action::RefreshProperties);
            }
            Action::ToggleOperations => {
                self.operations_open = !self.operations_open;
                if self.operations_open {
                    // 从状态栏重新打开时，把此前手动隐藏的窗口全部恢复。
                    self.hidden_op_windows.clear();
                    self.operations_pos = child_viewport_pos(
                        ctx, theme::OP_W, theme::OP_H_BAR, 56.0, 44.0);
                }
            }
            Action::CancelOperation { id } => { self.ops.cancel(id); }
            Action::PauseOperation { id, paused } => { self.ops.set_paused(id, paused); }
            Action::RestoreSession => {
                if let Some(paths) = self.ask_restore.take() {
                    for path in paths {
                        self.apply_one(ctx, Action::NewTab { leaf: self.active_leaf, path: Some(path) });
                    }
                    self.dirty = true;
                }
            }
            Action::FocusAddress => {
                self.address = self.active_tab().map(|t| display_path(&t.path))
                    .unwrap_or_else(|| "此电脑".into());
                self.address_editing = true;
                self.focus_address = true;
                self.press.addr_select = 3;
            }
            Action::FocusSearch => { self.focus_search = true; }
            Action::CopyPath { leaf } => {
                let text = self.press.context_path.clone()
                    .or_else(|| {
                        self.tree.pane(leaf)
                            .and_then(|p| p.tab().view.selected_entries().first().map(|e| e.path.clone()))
                    })
                    .or_else(|| self.tree.pane(leaf).map(|p| p.tab().path.clone()))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !text.is_empty() {
                    ctx.copy_text(text.clone());
                    self.press.copied_flash =
                        Some((format!("已复制路径：{text}"), Instant::now()));
                }
            }
            Action::CaptureShortcut(v) => {
                self.shortcut_capture = v;
                if v.is_some() { self.shortcut_error.clear(); }
                self.dirty = true;
            }
            Action::RunCmd { cmd } => {
                if let Some(c) = Cmd::from_index(cmd) {
                    let leaf = self.active_leaf;
                    let index = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                    self.apply_one(ctx, cmd_action(c, leaf, index));
                }
            }
            Action::AssignShortcut { index, chord } => {
                let Some(cmd) = Cmd::from_index(index) else { return; };
                let binding = if chord.is_empty() { None } else { Binding::parse(&chord) };
                match self.shortcuts.set(cmd, binding) {
                    Ok(()) => { self.shortcut_error.clear(); }
                    Err(e) => { self.shortcut_error = e; }
                }
                self.shortcut_capture = None;
                self.dirty = true;
            }
            Action::ResetShortcuts => {
                self.shortcuts.reset();
                self.shortcut_capture = None;
                self.shortcut_error.clear();
                self.dirty = true;
            }
            // "退出" is an explicit quit, not a window close: it must bypass
            // the close-to-tray preference.
            Action::Quit => { self.apply_one(ctx, Action::ForceQuit); }
            // 前序 reducer 已覆盖其余动作；这里只满足 match 穷尽检查。
            other => { let _ = other; }
        }
    }
}
