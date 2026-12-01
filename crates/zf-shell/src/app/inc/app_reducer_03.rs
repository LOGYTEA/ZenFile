impl App {
    fn apply_one_rest3(&mut self, ctx: &Context, a: Action) {
        match a {
            Action::OpenExtensions => {
                // mini 版没有插件分区，这个动作没有落点。
                #[cfg(feature = "plugins")]
                {
                    self.settings_section = crate::ui::SEC_PLUGINS;
                    self.apply_one(ctx, Action::OpenSettings);
                }
            }
            Action::OpenArchive { path } => {
                // 直接把压缩包作为只读虚拟目录打开，可逐层浏览内部条目。
                let leaf = self.active_leaf;
                self.apply_one(ctx, Action::Navigate { leaf, path: archive_root(&path) });
            }
            Action::ExtractArchive { src, dst } => {
                let del = self.plugin_registry
                    .setting("zenfile.archive", "delete_after_extract")
                    .map(|v| v == "1" || v == "true").unwrap_or(false);
                let opts = archive_options(&self.plugin_registry, del);
                let _ = std::fs::create_dir_all(&dst);
                match crate::loader::archive_extract(&src, &dst, &opts) {
                    Ok(n) => {
                        self.archive_status = Some((true,
                            format!("已解压 {n} 个条目到 {}", dst.display())));
                        self.apply_one(ctx, Action::Refresh { leaf: self.active_leaf });
                    }
                    Err(e) => self.archive_status = Some((false, e)),
                }
                self.dirty = true;
            }
            Action::CompressArchive { paths, dst, format } => {
                let del = self.plugin_registry
                    .setting("zenfile.archive", "delete_after_compress")
                    .map(|v| v == "1" || v == "true").unwrap_or(false);
                let opts = archive_options(&self.plugin_registry, del);
                match crate::loader::archive_compress(&paths, &dst, &format, &opts) {
                    Ok(n) => {
                        self.archive_status = Some((true,
                            format!("已压缩 {n} 个项目到 {}", dst.display())));
                        self.apply_one(ctx, Action::Refresh { leaf: self.active_leaf });
                    }
                    Err(e) => self.archive_status = Some((false, e)),
                }
                self.dirty = true;
            }
            Action::SetMenuMaterial(v) => {
                self.cfg.menu_material = Material::from_u8(v).as_u8();
                self.dirty = true;
            }
            Action::SetWindowMaterial(v) => {
                self.cfg.window_material = Material::from_u8(v).as_u8();
                self.dirty = true;
            }
            Action::SetBackground { path } => {
                self.background = path.filter(|q| q.is_file());
                self.dirty = true;
            }
            Action::PickBackground => {
                // 旧实现在这里同步 `pick_sync`（最长 600 s），会把主窗口和选择器
                // 一起冻死。现在只发起请求，结果由 `poll_ui_picks` 取回并设成背景。
                self.start_ui_pick(PickSlot::Background);
            }
            Action::SetBackgroundDim(v) => {
                self.cfg.background_dim = v.clamp(0.15, 0.9);
                self.dirty = true;
            }
            Action::MarqueeSelect { leaf, paths, add } => {
                if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                    if !add { t.view.selection.clear(); }
                    for path in paths { t.view.selection.insert(path); }
                }
            }
            Action::MoveTo { paths, dest } => {
                let safe: Vec<PathBuf> = paths.into_iter()
                    .filter(|p| !is_virtual(&dest)
                        && p.parent() != Some(dest.as_path())
                        && !(p.is_dir() && dest.starts_with(p)))
                    .collect();
                if !safe.is_empty() {
                    self.ops.submit(OpKind::Move, safe, Some(dest));
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
            }
            Action::CopyTo { paths, dest } => {
                let safe: Vec<PathBuf> = paths.into_iter()
                    .filter(|p| !is_virtual(&dest)
                        && !(p.is_dir() && dest.starts_with(p)))
                    .collect();
                if !safe.is_empty() {
                    self.ops.submit(OpKind::Copy, safe, Some(dest));
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
            }
            Action::OpenCloudLogin { provider } => {
                if crate::cloud::ui::is_known_provider(&provider) {
                    self.cloud_ui.open_provider(&provider);
                    self.menu = None;
                    self.submenu = None;
                    self.submenu_pinned = false;
                    ctx.request_repaint();
                }
            }
            Action::CloudLoginSubmit => {
                self.cloud_ui.submit(Arc::clone(&self.cloud));
                ctx.request_repaint();
            }
            Action::CloseCloudLogin => {
                self.cloud_ui.close();
                ctx.request_repaint();
            }
            Action::OpenCloudBrowser { provider } => {
                if let Some(url) = crate::cloud::ui::browser_login_url(&provider) {
                    let _ = std::thread::Builder::new()
                        .name("zenfile-cloud-browser".into())
                        .stack_size(256 * 1024)
                        .spawn(move || {
                            if open::that(url).is_err() {
                                crate::notify::push("无法打开浏览器，请手动访问云盘官网".into(), true);
                            }
                        });
                }
            }
            Action::CloudLogout { provider } => {
                match request_cloud_logout(
                    &mut self.cloud_ui,
                    self.cloud_store_job.as_ref(),
                    &self.cloud_logout_jobs,
                    &provider,
                ) {
                    CloudLogoutGate::Open => ctx.request_repaint(),
                    CloudLogoutGate::SavePending => {
                        crate::notify::push("云盘账号正在保存，请稍后再退出".into(), true);
                        ctx.request_repaint();
                    }
                    CloudLogoutGate::Unavailable => {}
                }
            }
            Action::CloudLogoutConfirm { provider } => {
                if !begin_confirmed_cloud_logout(
                    Arc::clone(&self.cloud),
                    &mut self.cloud_ui,
                    self.cloud_store_job.as_ref(),
                    &mut self.cloud_logout_jobs,
                    provider.clone(),
                ) {
                    return;
                }
                if self.cloud_ui.dialog.as_ref().map(|d| d.provider.as_str()) == Some(provider.as_str()) {
                    self.cloud_ui.close();
                }
                self.clear_provider_cloud_state(&provider);
                self.cloud_accounts.insert(
                    provider.clone(),
                    crate::cloud::ui::CloudAccountState::Loading,
                );
                self.apply_one(
                    ctx,
                    Action::Navigate {
                        leaf: self.active_leaf,
                        path: cloud_root(),
                    },
                );
                self.dirty = true;
            }
            Action::CloudLogoutCancel => {
                self.cloud_ui.cancel_logout();
                ctx.request_repaint();
            }
            Action::OpenSettings => {
                // 面板属于 TOPMOST 的任务栏进程：面板关掉后主窗口仍压在它下面，
                // 所以无论是否 suspended 都要取回可见状态并主动提到前台。
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                let _ = tray::activate_hwnd(self.hwnd);
                if self.suspended {
                    self.suspended = false;
                    self.last_activity = Instant::now();
                }
                let leaf = self.active_leaf;
                let settings = settings_path();
                let existing = self.tree.pane(leaf)
                    .and_then(|p| p.tabs.iter().position(|t| is_settings(&t.path)));
                if let Some(idx) = existing {
                    if let Some(pane) = self.tree.pane_mut(leaf) { pane.active = idx; }
                } else {
                    let id = self.next_id();
                    let tab = Tab::new(id, settings.clone());
                    if let Some(pane) = self.tree.pane_mut(leaf) {
                        pane.tabs.push(tab);
                        pane.active = pane.tabs.len() - 1;
                        let idx = pane.active;
                        self.start_load(leaf, idx);
                    }
                }
                self.active_leaf = leaf;
                self.address = display_path(&settings);
                self.address_editing = false;
                self.search.clear();
                self.menu = None;
                self.submenu = None;
        self.submenu_pinned = false;
                self.dirty = true;
            }
            Action::TogglePreview => {
                self.cfg.layout.toggle_kind(LayoutKind::PreviewPane, LayoutDock::Right);
                self.dirty = true;
            }
            Action::ToggleHidden => { if let Some(t) = self.active_tab_mut() { t.show_hidden = !t.show_hidden; } self.refresh_all(); }
            Action::ToggleProtected => { if let Some(t) = self.active_tab_mut() { t.show_system = !t.show_system; } self.refresh_all(); }
            Action::SetAccentWidths { nav, preview } => {
                if let Some(n) = nav { self.cfg.layout.nav_width = n; }
                if let Some(p) = preview { self.cfg.layout.preview_width = p; }
                self.cfg.layout = self.cfg.layout.clamped();
                self.dirty = true;
            }
            Action::SetLayout(l) => {
                if self.cfg.layout != l {
                    self.cfg.layout = l.clamped();
                    self.dirty = true;
                }
            }
            Action::ResetLayout => {
                self.cfg.layout = LayoutConfig::default();
                self.press.layout_drag = None;
                self.press.layout_editor = None;
                self.press.layout_selected = None;
                self.dirty = true;
            }
            Action::ToggleLayoutSnap => {
                self.cfg.layout.snap = !self.cfg.layout.snap;
                self.dirty = true;
            }
            Action::SetSearchOptions(opt) => {
                if let Some(t) = self.active_tab_mut() {
                    t.view.search = opt;
                    t.view.dirty = true;
                }
                self.reindex_dirty();
                self.dirty = true;
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
            }
            Action::ToggleSearchPanel => {
                self.search_panel = !self.search_panel;
                self.menu = None;
                self.submenu = None;
        self.submenu_pinned = false;
            }
            Action::ToggleAutostart => {
                let want = !self.cfg.autostart;
                let ok = std::env::current_exe()
                    .map(|exe| crate::tray::set_autostart(want, &exe))
                    .unwrap_or(false);
                if ok { self.cfg.autostart = want; self.dirty = true; }
            }
            Action::ToggleSilentStart => {
                self.cfg.silent_start = !self.cfg.silent_start;
                self.dirty = true;
            }
            Action::RequestClose => {
                // 标准后台常驻：关闭只是把窗口藏起来，进程与状态都留着，
                // 再次启动 exe 由新进程通过单实例把这一份唤起。
                self.hide_window(ctx);
            }
            Action::ShowWindow => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                self.suspended = false;
                self.last_activity = Instant::now();
            }
            Action::HideWindow => { self.hide_window(ctx); }
            Action::ForceQuit => {
                self.begin_exit(ctx);
            }
            Action::SetStartupMode(m) => {
                self.startup_mode = m.min(2);
                self.dirty = true;
            }
            Action::DismissRestore => { self.ask_restore = None; }
            Action::ShowProperties { path } => {
                // Re-opening an already-open target just brings it to the
                // front; a brand-new target gets its own state + viewport.
                if !self.properties.contains_key(&path) {
                    // Stop a previous read loop so a huge-file hash never runs
                    // with no consumer.
                    if let Some(old) = self.properties.get(&path) {
                        if let Some(job) = &old.hash { job.cancel.store(true, Ordering::Relaxed); }
                    }
                    let (readonly, hidden, _) = file_attributes(&path);
                    let result = Arc::new(Mutex::new(None));
                    spawn_stat(path.clone(), result.clone());
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(path.clone(), holders.clone());
                    // Computed once: the OS window stays draggable afterwards.
                    let pos = child_viewport_pos(ctx, theme::PROP_W, theme::PROP_H, 0.0, 0.0);
                    let is_dir = path.is_dir();
                    let is_drive = zenfile_core::model::is_drive_root(&path);
                    // 只在**打开**驱动器属性页时触发一次后台采集（幂等）：
                    // 这里不是绘制路径，不会每帧打一次。属性页的「常规」tab 与
                    // 状态栏都只读 diskinfo::cached()，缓存未命中时显示占位文案。
                    if is_drive { crate::diskinfo::request(&path); }
                    // Prefill a cached digest when one exists and still matches.
                    let mut hash_preset: Option<HashView> = None;
                    let mut hash_stale = false;
                    if !is_dir {
                        if let Some((size, mtime)) = hash_size_mtime(&path) {
                            if let Ok(g) = self.hash_cache.lock() {
                                if let Some(e) = g.get(&path) {
                                    if e.size == size && e.mtime == mtime
                                        && e.sha256.len() == 64 {
                                        hash_preset = Some(HashView::Done {
                                            md5: e.md5.clone(), sha1: e.sha1.clone(),
                                            sha256: e.sha256.clone() });
                                    } else {
                                        hash_stale = true;
                                    }
                                }
                            }
                        }
                    }
                    self.property_gen = self.property_gen.wrapping_add(1);
                    self.property_instance = self.property_instance.wrapping_add(1);
                    let instance_id = self.property_instance;
                    self.properties.insert(path.clone(), PropertiesState {
                        path: path.clone(), instance_id, is_dir, result, holders,
                        readonly, hidden,
                        draft: (readonly, hidden), tab: 0, pos, status: None,
                        page_gen: self.property_gen,
                        compact_open: false, compact_gen: 0, compact_fmt: 0, compact_auto: false,
                        compact_efficient: true, compact_skip_on: true,
                        compact_skip: "jpg, png, mp4, mp3, zip, 7z, pdf".into(),
                        hash: None, is_drive, hash_preset, hash_stale,
                    });
                    self.menu = None;
                    self.compact_stop.store(true, Ordering::SeqCst);
                }
                self.properties_active = path.clone();
            }
            Action::CloseProperties => {
                let path = self.properties_active.clone();
                self.compact_stop.store(true, Ordering::SeqCst);
                if let Some(st) = self.properties.get(&path) {
                    if let Some(job) = &st.hash { job.cancel.store(true, Ordering::Relaxed); }
                }
                self.properties.remove(&path);
                if self.verify.as_ref().map(|v| v.path == path).unwrap_or(false) {
                    self.verify = None;
                }
                if self.picker.as_ref().map(|v| v.owner == path).unwrap_or(false) {
                    self.picker = None;
                }
                if self.properties_active == path {
                    self.properties_active = PathBuf::new();
                }
            }
            Action::FocusProperty { path } => {
                // Re-opened windows keep their existing state; just focus them.
                if self.properties.contains_key(&path) {
                    self.properties_active = path;
                }
            }
            Action::OpenHashVerify { path } => {
                // From the context menu there may be no Properties window yet;
                // create it first (it also seeds the cached digests).
                if !self.properties.contains_key(&path) {
                    self.apply_one(ctx, Action::ShowProperties { path: path.clone() });
                }
                // Verification must be one-click: start hashing immediately
                // if this file has no fresh digests yet, then open the popup.
                self.properties_active = path.clone();
                let (is_dir, need) = self.properties.get(&path).map(|st| {
                    let hv = st.hash.as_ref().map(|j| j.snapshot())
                        .unwrap_or_else(|| st.hash_preset.clone()
                            .unwrap_or(HashView::Idle));
                    (st.is_dir, !matches!(hv, HashView::Done { .. }))
                }).unwrap_or((true, true));
                if !is_dir && need { start_hashes(self); }
                if self.verify.as_ref().map(|v| v.path != path).unwrap_or(true) {
                    self.verify = Some(VerifyState::new(path));
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CloseHashVerify => {
                self.verify = None;
                self.picker = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::PickVerifyFile => {
                // No OS common dialog: open ZenFile's own file browser.
                let Some(v) = self.verify.as_ref() else { return; };
                let start = v.path.parent().map(|p| p.to_path_buf())
                    .unwrap_or_default();
                self.picker = Some(FilePickerState::new(v.path.clone(), start));
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CloseFilePicker => {
                self.picker = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerNavigate { path } => {
                if path.is_file() {
                    self.apply_one(ctx, Action::FilePickerConfirm { path });
                    return;
                }
                if !path.as_os_str().is_empty() && !path.is_dir() { return; }
                if let Some(p) = self.picker.as_mut() {
                    p.cwd = path;
                    p.refresh();
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerUp => {
                if let Some(p) = self.picker.as_mut() {
                    if !p.at_root() {
                        p.cwd = p.cwd.parent().map(|x| x.to_path_buf())
                            .unwrap_or_default();
                        p.refresh();
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerSelect { path } => {
                if let Some(p) = self.picker.as_mut() { p.selected = Some(path); }
                self.dirty = true;
            }
            Action::FilePickerToggleFilter => {
                if let Some(p) = self.picker.as_mut() {
                    p.show_all = !p.show_all;
                    p.refresh();
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerRefresh => {
                if let Some(p) = self.picker.as_mut() { p.refresh(); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerConfirm { path } => {
                if !path.is_file() {
                    self.apply_one(ctx, Action::FilePickerNavigate { path });
                    return;
                }
                let Some(v) = self.verify.as_mut() else { return; };
                let target = v.path.file_name()
                    .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let label = path.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let take = bytes.len().min(256 * 1024);
                        let text = String::from_utf8_lossy(&bytes[..take]);
                        let mut e = crate::hash::parse_expected(&text, &target);
                        if e.is_empty() {
                            v.expected = crate::hash::Expected::default();
                            v.note = Some(format!(
                                "{label} 中没有找到可用的 MD5 / SHA-1 / SHA-256 校验值"));
                        } else {
                            e.source = format!("校验文件：{label}");
                            v.expected = e;
                            v.note = None;
                        }
                    }
                    Err(e) => {
                        v.expected = crate::hash::Expected::default();
                        v.note = Some(format!("无法读取校验文件：{e}"));
                    }
                }
                v.gen = v.gen.wrapping_add(1);
                self.picker = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::HashVerifyManual { value } => {
                let Some(v) = self.verify.as_mut() else { return; };
                v.manual = value.clone();
                let mut e = crate::hash::Expected::default();
                if let Some((n, h)) = crate::hash::normalize_hash(&value) {
                    match n {
                        32 => e.md5 = Some(h),
                        40 => e.sha1 = Some(h),
                        _ => e.sha256 = Some(h),
                    }
                } else {
                    e = crate::hash::parse_expected(&value, "");
                }
                if e.is_empty() {
                    v.expected = crate::hash::Expected::default();
                    v.note = Some("请输入 32 / 40 / 64 位十六进制校验值，或选择校验清单文件".into());
                } else {
                    e.source = "手动输入 / 剪贴板".into();
                    v.expected = e;
                    v.note = None;
                }
                v.gen = v.gen.wrapping_add(1);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::HashVerifyPaste => {
                let text = arboard::Clipboard::new().ok()
                    .and_then(|mut c| c.get_text().ok());
                if let Some(t) = text {
                    self.apply_one(ctx, Action::HashVerifyManual { value: t });
                }
            }
            Action::ComputeFileHashes => { start_hashes(self); }
            Action::CancelFileHashes => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    if let Some(job) = st.hash.take() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
            Action::SetPropertiesTab(tab) => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    st.tab = tab.min(3);
                    st.compact_open = false;
                }
            }
            Action::OpenCompactPanel => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    st.compact_open = true;
                    st.compact_gen = st.compact_gen.wrapping_add(1);
                    compact_rescan(self);
                }
            }
            Action::CloseCompactPanel => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) { st.compact_open = false; }
                self.compact_stop.store(true, Ordering::SeqCst);
            }
            Action::SetCompactOption { fmt, auto, efficient, skip_on, skip } => {
                let mut rescan = false;
                let mut auto_off = false;
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    if let Some(v) = fmt { st.compact_fmt = v.min(3); }
                    if let Some(v) = auto {
                        if st.compact_auto && !v { auto_off = true; }
                        st.compact_auto = v;
                    }
                    if let Some(v) = efficient { st.compact_efficient = v; rescan = true; }
                    if let Some(v) = skip_on { st.compact_skip_on = v; rescan = true; }
                    if let Some(v) = skip { st.compact_skip = v; rescan = true; }
                }
                if auto_off { self.compact_stop.store(true, Ordering::SeqCst); }
                if rescan { compact_rescan(self); }
            }
            Action::CompactRescan => { compact_rescan(self); }
            Action::CompactStart => {
                let Some(st) = self.properties.get(&self.properties_active) else { return; };
                let path = st.path.clone();
                // Remember which folder the worker is acting on so a finished
                // job re-stats exactly this target and refreshes its on-disk
                // size (compression is otherwise invisible in 磁盘占用).
                self.compact_path = path.clone();
                self.compact_finished = false;
                let skips = if st.compact_skip_on { crate::compact::parse_skips(&st.compact_skip) }
                            else { Vec::new() };
                let fmt = crate::compact::Format::from_u8(st.compact_fmt);
                crate::compact::start_compress_with_scan(
                    path, skips, st.compact_efficient, fmt, st.compact_auto,
                    self.compact_scan.clone(), self.compact_progress.clone(),
                    self.compact_stop.clone());
                self.compact_finished = false;
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    st.status = Some(("已开始压缩，可在下方查看进度".to_owned(), false));
                }
            }
            Action::CompactDecompress => {
                let Some(st) = self.properties.get(&self.properties_active) else { return; };
                let snap = self.compact_scan.lock().ok().and_then(|g| g.clone());
                let Some(snap) = snap else { return; };
                let skips = if st.compact_skip_on { crate::compact::parse_skips(&st.compact_skip) }
                            else { Vec::new() };
                crate::compact::start_decompress(
                    st.path.clone(), snap, skips, st.compact_efficient,
                    self.compact_scan.clone(), self.compact_progress.clone(),
                    self.compact_stop.clone());
            }
            Action::CompactStop => {
                self.compact_stop.store(true, Ordering::SeqCst);
                if let Ok(mut g) = self.compact_progress.lock() {
                    g.running = false;
                    g.monitoring = false;
                }
            }
            Action::RefreshProperties => {
                let had_hash = self.properties.get(&self.properties_active)
                    .map(|s| s.hash.is_some()).unwrap_or(false);
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    let result = Arc::new(Mutex::new(None));
                    spawn_stat(st.path.clone(), result.clone());
                    st.result = result;
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(st.path.clone(), holders.clone());
                    st.holders = holders;
                }
                // The bytes may have changed; a stale digest would be worse
                // than no digest. Only re-run when the user already asked for
                // one, so 刷新 never silently starts hashing a huge file.
                if had_hash { start_hashes(self); }
            }
            Action::RefreshFileHolders => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(st.path.clone(), holders.clone());
                    st.holders = holders;
                }
            }
            Action::TerminateHolder { pid } => {
                let res = crate::filelock::terminate_holder(pid);
                set_prop_status(self, res);
                // 占用者变了：作废右键菜单的探测缓存，下一次右键重新查。
                if !self.properties_active.as_os_str().is_empty() {
                    crate::lockprobe::invalidate(&self.properties_active);
                }
                // Always re-scan: a failed termination must not leave a
                // stale "terminated" row, and a successful one must remove it.
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(st.path.clone(), holders.clone());
                    st.holders = holders;
                }
            }
            Action::EndProcess { pid } => {
                let res = crate::procman::end_process(pid);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Action::RefreshProcesses => {
                crate::procman::refresh(true);
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Action::RefreshTaskManager => {
                crate::procman::refresh(true);
                crate::sysmon::refresh(true);
                crate::sysservices::refresh(true);
                crate::sysconnections::refresh(true);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Action::ControlService { name, start } => {
                let res = crate::sysservices::control_service(&name, start);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
                crate::sysconnections::refresh(true);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Action::SetStartup { key, scope, enabled } => {
                let found = crate::sysservices::snapshot().and_then(|s| {
                    s.startup.into_iter().find(|x| x.key == key && x.scope == scope)
                });
                let res = match found {
                    Some(item) => crate::sysservices::set_startup(&item, enabled),
                    None => Err("启动项已变化，请刷新后重试".into()),
                };
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
                crate::sysconnections::refresh(true);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Action::RestartService { name } => {
                let res = crate::sysservices::restart_service(&name);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
            }
            Action::SetServiceStartType { name, start_type } => {
                let res = crate::sysservices::set_service_start_type(&name, &start_type);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
            }
            Action::SetProcessPriority { pid, priority } => {
                let res = crate::procman::set_priority(pid, &priority);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
            }
            Action::SetProcessEfficiency { pid, enabled } => {
                let res = crate::procman::set_efficiency(pid, enabled);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
            }
            Action::SetProcessSuspended { pid, suspended } => {
                let res = crate::procman::set_suspended(pid, suspended);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
            }
            Action::CloseConnection {
                protocol, local_addr, local_port, remote_addr, remote_port, state, pid,
            } => {
                let res = crate::sysconnections::close_tcp(&crate::sysconnections::ConnectionInfo {
                    protocol, local_addr, local_port, remote_addr, remote_port, state, pid,
                });
                match res {
                    Ok(()) => self.ops.push_msg("连接已断开".into(), false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysconnections::refresh(true);
            }
            Action::SetPropertyDraft { readonly, hidden } => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) { st.draft = (readonly, hidden); }
            }
            Action::SetFileAttributes { path, readonly, hidden } => {
                match write_file_attributes(&path, readonly, hidden) {
                    Ok(()) => {
                        if let Some(st) = self.properties.get_mut(&self.properties_active) {
                            if st.path == path {
                                st.readonly = readonly;
                                st.hidden = hidden;
                                st.draft = (readonly, hidden);
                                if let Ok(mut g) = st.result.lock() {
                                    if let Some(v) = g.as_mut() {
                                        v.readonly = readonly;
                                        v.hidden = hidden;
                                    }
                                }
                            }
                        }
                        self.refresh_all();
                    }
                    Err(e) => self.ops.push_msg(e, true),
                }
            }
            Action::CommitProperties { path, readonly, hidden, write_attributes, icon, close } => {
                let mut errors = Vec::new();
                let changed_icon = icon.is_some();
                if write_attributes {
                    if let Err(e) = write_file_attributes(&path, readonly, hidden) {
                        errors.push(e);
                    }
                }
                if let Some((file, index)) = icon {
                    if let Err(e) = crate::foldericon::apply(&path, &file, index) {
                        errors.push(e);
                    }
                }
                if errors.is_empty() {
                    self.dirty = true;
                    self.refresh_all();
                    if changed_icon { self.clear_icon_caches(&path); }
                    if close {
                        self.properties.remove(&self.properties_active);
                        self.properties_active = PathBuf::new();
                    } else {
                        self.apply_one(ctx, Action::RefreshProperties);
                    }
                } else {
                    set_prop_status(self, Err(errors.join("；")));
                }
            }
            Action::ApplyFolderIcon { path, file, index } => {
                let res = crate::foldericon::apply(&path, &file, index)
                    .map(|_| "文件夹图标已更新，资源管理器已同步刷新".to_string());
                // A stale cached thumbnail would keep showing the OLD folder
                // artwork in ZenFile even after Explorer picked up the change.
                // Clear the target, every cached ancestor (fan previews) and
                // any other thumbnail that may embed it, so the new icon is
                // visible on the very next frame instead of after the 1.5 s
                // fast-path window.
                self.clear_icon_caches(&path);
                self.apply_one(ctx, Action::RefreshProperties);
                set_prop_status(self, res);
            }
            Action::ResetFolderIcon { path } => {
                let res = crate::foldericon::reset(&path)
                    .map(|_| "已还原默认文件夹图标，资源管理器已同步刷新".to_string());
                // Clear the target, every cached ancestor (fan previews) and
                // any other thumbnail that may embed it, so the new icon is
                // visible on the very next frame instead of after the 1.5 s
                // fast-path window.
                self.clear_icon_caches(&path);
                self.apply_one(ctx, Action::RefreshProperties);
                set_prop_status(self, res);
            }
            Action::SetAccessRight { path, principal, right, allow } => {
                let r = crate::sysinfo::grant_right(&path, &principal, &right, allow);
                let ok = r.ok;
                set_prop_status(self,
                                if ok { Ok(r.message) } else { Err(r.message) });
                // ACL-only refresh: no blank frame, no re-hash, no page flip.
                if ok { refresh_acl_only(self, &path, Some((&principal, &right, allow))); }
            }
            Action::RemoveAccessPrincipal { path, principal } => {
                let r = crate::sysinfo::remove_principal(&path, &principal);
                let ok = r.ok;
                set_prop_status(self,
                                if ok { Ok(r.message) } else { Err(r.message) });
                if ok { refresh_acl_only(self, &path, None); }
            }
            Action::FormatDrive { path, fs, unit, quick, label, confirm } => {
                if !confirm {
                    // The UI performs the two-step confirm; this is a guard.
                    set_prop_status(self, Err("请再次点击以确认格式化".into()));
                    if let Some(st) = self.format_dialog.as_mut() {
                        st.status = Some((false, "请再次点击以确认格式化".into()));
                    }
                } else if let Some(st) = self.format_dialog.as_mut() {
                    if st.job.is_some() {
                        st.status = Some((false, "格式化正在进行中".into()));
                    } else {
                        // format.com is blocking. Run it off the draw loop and
                        // publish the outcome into this window's own slot so a
                        // stale result can never land in a newer wizard.
                        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                        st.job = Some(slot.clone());
                        st.status = Some((true, "正在格式化，请勿拔出设备…".into()));
                        st.confirming = false;
                        let (p, f, u, q, l) =
                            (path.clone(), fs.clone(), unit.clone(), quick, label.clone());
                        let _ = std::thread::Builder::new()
                            .name("zenfile-format".into()).spawn(move || {
                                let r = crate::sysinfo::format_drive(&p, &f, &u, q, &l);
                                crate::devices::invalidate_drive_cache();
                                if let Ok(mut g) = slot.lock() {
                                    *g = Some((r.ok, r.message));
                                }
                            });
                    }
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
                self.dirty = true;
            }
            Action::OpenFormat { path } => {
                let class = crate::devices::classify(&path);
                let fs = crate::devices::default_fs(class);
                if fs.is_empty() {
                    self.shell_feedback = Some((false,
                        crate::devices::unsupported_reason(class).to_owned()));
                } else {
                    // 每类设备一套默认参数：内置盘 NTFS/系统默认簇/快速，
                    // 移动盘 exFAT/64 KB，U 盘 exFAT/32 KB/完整，读卡器
                    // FAT32/4 KB/完整。切换文件系统时同样按档案回落。
                    let unit = crate::devices::default_format_unit(class, &fs);
                    let quick = crate::devices::quick_format_default(class);
                    self.property_instance = self.property_instance.wrapping_add(1);
                    self.format_dialog = Some(FormatState {
                        path: path.clone(), instance_id: self.property_instance,
                        fs, unit, quick, label: String::new(),
                        confirming: false,
                        pos: child_viewport_pos(ctx, theme::FORMAT_W, theme::FORMAT_H, 24.0, 24.0),
                        job: None, status: None,
                    });
                    self.menu = None;
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CloseFormat => {
                self.format_dialog = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetFormatOption { key, value } => {
                if let Some(st) = self.format_dialog.as_mut() {
                    match key.as_str() {
                        "fs" => {
                            let class = crate::devices::classify(&st.path);
                            st.fs = value;
                            if !crate::devices::valid_format_unit(class, &st.fs, &st.unit) {
                                st.unit = crate::devices::default_format_unit(class, &st.fs);
                            }
                            st.confirming = false;
                        }
                        "unit" => {
                            let class = crate::devices::classify(&st.path);
                            if crate::devices::valid_format_unit(class, &st.fs, &value) {
                                st.unit = value;
                            }
                            st.confirming = false;
                        }
                        "quick" => { st.quick = value == "1"; }
                        "label" => { st.label = value; }
                        "confirm" => { st.confirming = value == "1"; }
                        "reset" => {
                            st.confirming = false;
                            st.status = None;
                        }
                        _ => {}
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            other => self.apply_one_rest4(ctx, other),
        }
    }
}
