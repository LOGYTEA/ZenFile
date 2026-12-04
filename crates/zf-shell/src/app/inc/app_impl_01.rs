impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, detached: Option<PathBuf>,
               select_path: Option<PathBuf>, picker_mode: bool, hot_mode: bool,
               persisted: Persisted) -> eframe::Result<Self> {
        hot_trace("app_new_enter", || format!("hot={hot_mode} detached={detached:?}"));
        // Install the fail-closed guard before starting any hot-mode workers or
        // publishing readiness. Returning Err aborts this optional prewarm
        // process through eframe so the launcher can fall back to a cold start.
        // 首帧前挂钩：真实 HWND 备好就立刻装无边框闸门，50ms 巡检只作兜底。
        let hwnd = {
            use raw_window_handle::HasWindowHandle as _;
            cc.window_handle()
                .ok()
                .and_then(|handle| match handle.as_raw() {
                    raw_window_handle::RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                    _ => None,
                })
                .or_else(|| hot_mode.then(|| {
                    crate::sysbackdrop::find_hwnd_by_title(crate::edition::HOT_TITLE)
                }))
                .unwrap_or(0)
        };
        let prewarm_window_guard = require_hot_window_guard(hwnd, hot_mode)?;
        crate::frameless::enforce(hwnd);
        hot_trace("prewarm_guard_ready", || format!("hot={hot_mode} hwnd={hwnd:#x} guard={}", prewarm_window_guard.is_some()));
        let mut p = persisted;
        let default_apps: HashMap<String, PathBuf> = p.default_apps.iter()
            .map(|(k, v)| (k.clone(), PathBuf::from(v))).collect();
        let theme = Theme::load(p.dark, &crate::loader::paths().assets);
        theme::apply_visuals(&cc.egui_ctx, theme);
        // 给窗口类设深色背景刷：系统缩放时新暴露区域用它擦除，避免黑块。
        tray::set_root_background((theme.list_bg.r(), theme.list_bg.g(), theme.list_bg.b()));
        // The tray thread needs a way to wake this event loop after the shell
        // has been hidden (no redraw events are generated for a hidden root).
        tray::bind_ui_context(&cc.egui_ctx);
        let _ = hot_mode && !crate::hotwindow::start_command_watcher(&cc.egui_ctx);
        hot_trace("command_watcher_started", || format!("hot={hot_mode}"));
        // 硬盘信息在后台线程采集；它写完缓存要靠这个上下文唤醒事件循环，
        // 否则属性页/状态栏要等用户下一次交互才看到速度。
        crate::diskinfo::bind_ui_context(&cc.egui_ctx);

        // Layout is one struct; older state files only had the two pane
        // toggles, so seed the rest from defaults when `layout` is absent.
        // Files written before the drag-and-drop blueprint existed are
        // migrated once, honouring their legacy booleans.
        let mut layout = p.layout.unwrap_or(LayoutConfig {
            show_nav: p.show_nav,
            show_preview: p.show_preview,
            blueprint_version: 0,
            ..LayoutConfig::default()
        });
        layout.migrate_legacy();
        let layout = layout.clamped();
        let columns = p.columns.unwrap_or_default().clamped();
        let directory_columns = std::mem::take(&mut p.directory_columns)
            .into_iter()
            .map(|(path, cfg)| (PathBuf::from(path), cfg.clamped()))
            .collect::<HashMap<_, _>>();

        let sort = match p.sort.as_str() {
            "Modified" => SortKey::Modified,
            "Type" => SortKey::Type,
            "Size" => SortKey::Size,
            _ => SortKey::Name,
        };
        let mode = match p.view_mode.as_str() {
            "ExtraLarge" => ViewMode::ExtraLarge,
            "Large" => ViewMode::Large,
            "Medium" => ViewMode::Medium,
            "Small" => ViewMode::Small,
            "List" => ViewMode::List,
            "Tiles" => ViewMode::Tiles,
            "Content" => ViewMode::Content,
            // 旧配置里的 "Icons" 是原来的唯一图标网格，迁移到大图标。
            "Icons" => ViewMode::Large,
            _ => ViewMode::Details,
        };
        let startup_mode = match p.startup_mode.as_str() {
            "last" => 1u8,
            "ask" => 2u8,
            _ => 0u8,
        };
        let detached = detached.filter(|path| restorable_path(path));
        let saved_paths: Vec<PathBuf> = persisted_startup_paths(p.paths.iter().map(String::as_str));
        // Default is ONE fresh tab ("This PC"), never the whole old session.
        let mut roots: Vec<PathBuf> = match &detached {
            Some(path) => vec![path.clone()],
            None => match startup_mode {
                1 if !saved_paths.is_empty() => saved_paths.clone(),
                _ => vec![this_pc_path()],
            },
        };
        let ask_restore = if detached.is_none() && startup_mode == 2 && !saved_paths.is_empty() {
            Some(saved_paths.clone())
        } else { None };
        if roots.is_empty() { roots.push(this_pc_path()); }
        let root = roots[0].clone();
        if let Some(path) = &detached {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                if hot_mode { crate::edition::HOT_TITLE.to_string() }
                else { format!("{} — {}", crate::edition::PRODUCT, folder_name(path)) },
            ));
        }

        let mut tabs = Vec::with_capacity(roots.len());
        for (i, path) in roots.iter().enumerate() {
            let mut tab = Tab::new(i as u64 + 1, path.clone());
            tab.view.sort = sort;
            tab.view.desc = p.desc;
            tab.view_mode = mode;
            // 「在磁盘中显示」：首个标签落下时要选中并滚到目标文件。
            if i == 0 {
                if let Some(sel) = &select_path {
                    tab.view.reveal = Some(sel.clone());
                }
            }
            tabs.push(tab);
        }
        let tab_count = tabs.len();
        let pane = Pane { id: 1, tabs, active: 0 };
        let (search_tx, search_rx) = std::sync::mpsc::channel::<(u64, u64, Vec<Entry>)>();
        // 目录时间戳探针的后台线程：网络盘掉线时 metadata 可阻塞数十秒，
        // 只能在独立线程里做，结果经通道回到绘制线程。
        let (watch_tx, watch_jobs) =
            std::sync::mpsc::channel::<(u64, PathBuf, u64, bool, bool)>();
        let (watch_done_tx, watch_rx) =
            std::sync::mpsc::channel::<(u64, u64, Option<(u64, u64)>, bool, bool)>();
        // Startup also removes only stale temp files whose owning process is
        // gone. All later snapshots from this process share this one writer.
        let state_writer = StateWriter::spawn(state_file());
        std::thread::Builder::new()
            .name("zf-dir-watch".into())
            .spawn(move || {
                while let Ok((tab_id, path, generation, complete, baseline)) = watch_jobs.recv() {
                    let stamp = crate::loader::dir_stamp(&path);
                    if watch_done_tx
                        .send((tab_id, generation, stamp, complete, baseline))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        let (cloud, cloud_init_error) = match crate::cloud::CloudManager::new() {
            Ok(manager) => (manager, None),
            Err(error) => (crate::cloud::CloudManager::unavailable(), Some(error)),
        };
        let cloud = Arc::new(cloud);
        let mut ops = OpQueue::with_policy(p.copy_policy, 4);
        ops.install_cloud_manager(Arc::clone(&cloud));
        let inject_dirs: Vec<std::path::PathBuf> = p.inject_dirs.iter().map(Into::into).collect();
        let mut app = Self {
            tree: Node::Leaf(pane),
            active_leaf: 1,
            theme,
            cfg: UiConfig {
                layout,
                columns,
                column_scope: p.column_scope.min(1),
                zoom: p.zoom.clamp(0.7, 2.0),
                pc_expanded: p.pc_expanded,
                fav_expanded: p.fav_expanded,
                silent_start: p.silent_start,
                // The registry is the source of truth for autostart.
                autostart: tray::autostart_enabled(),
                // 用枚举归一化而不是写死上限：新增材质时无需再改 clamp，
                // 任何越界的历史值都会安全地落到 Material::None。
                menu_material: menu_material_setting(p.menu_material),
                window_material: Material::from_u8(p.window_material).as_u8(),
                background_dim: p.background_dim.clamp(0.15, 0.9),
                preview_key: p.preview_key,
                hover_preview: p.hover_preview,
                hover_delay_ms: p.hover_delay_ms.clamp(200, 3000),
                rename_click_ms: if p.rename_click_ms == 0 {
                    system_double_click_ms()
                } else {
                    clamp_rename_click_ms(p.rename_click_ms)
                },
                dialog_mode: p.dialog_mode.unwrap_or(
                    if p.dialog_bar.unwrap_or(true) { 1 } else { 0 }),
                dialog_bar_confirm: p.dialog_bar_confirm,
                fast_recycle: p.fast_recycle,
                    menu_backdrop: if cfg!(feature = "mini") { 0 } else { p.menu_backdrop },
                menu_window: p.menu_window,
                menu_max_height: p.menu_max_height,
                folder_open_mode: p.folder_open_mode.min(3),
                restore_up_scroll: p.restore_up_scroll,
                restore_up_selection: p.restore_up_selection,
                visual_hidden: p.visual_hidden,
                visual_system: p.visual_system,
                visual_ntfs: p.visual_ntfs,
                // 快照已在 `initialized_persisted_snapshot` 里归一化过；
                // 这里再走一遍是幂等的，也让直接构造 App 的调用方同样安全。
                op_chart: normalized_op_chart(p.op_chart_active, p.op_chart_colors),
            },
            enums: Enumerator::new(),
            ops,
            icons: ColorIconCache::default(),
            mono_icons: MonoIconCache::default(),
            previews: PreviewCache::default(),
            thumbs: ThumbCache::default(),
            clipboard: Clipboard::default(),
            nav: nav_entries(),
            shell_menu: crate::shellmenu::ShellMenuState::default(),
            actions: Vec::new(),
            menu: None,
            menu_rect: None,
            hwnd: 0,
            shell_hooks_ready: false,
            sys_backdrop: None,
            sys_backdrop_ok: false,
            menu_exit: crate::menu_exit::MenuExit::default(),
            submenu: None,
            submenu_rect: None,
            picker_rect: None,
            submenu_pinned: false,
            menu_seq: 0,
            sub_seq: 0,
            theme_target: theme,
            theme_from: None,
            theme_start: Instant::now(),
            address: display_path(&root),
            address_editing: false,
            search: String::new(),
            rename: None,
            rename_path: None,
            rename_error: None,
            pending_rename: None,
            search_tx,
            search_rx,
            search_gen: 0,
            dir_modes: HashMap::new(),
            dir_columns: directory_columns,
            dir_scrolls: HashMap::new(),
            staging: p.staging.iter().map(PathBuf::from).collect(),
            favorites: p.favorites.iter().map(PathBuf::from).collect(),
            menu_cfg: p.menu_cfg.clone(),
            // Transient UI state: the flyout must always start CLOSED after a
            // restart, even if the previous session was closed while open.
            stage_panel_open: false,
            default_view_mode: mode,
            maximized: false,
            // 打开设置默认落在「常规」；写常量而不是 0，分区表再重排也不会偏。
            settings_section: crate::ui::SEC_GENERAL,
            plugin_subpage: 0,
            plugin_detail: None,
            recovery: RecoveryUi::default(),
            recovery_rx: None,
            archive_flat: false,
            device_jobs: HashMap::new(),
            cloud,
            cloud_jobs: HashMap::new(),
            cloud_generation: 0,
            cloud_ui: crate::cloud::ui::CloudUiState::default(),
            cloud_accounts: Self::cloud_provider_ids()
                .into_iter()
                .map(|id| (id, crate::cloud::ui::CloudAccountState::Unknown))
                .collect(),
            cloud_accounts_job: None,
            cloud_accounts_started: false,
            cloud_store_job: None,
            cloud_logout_jobs: HashMap::new(),
            show_system: p.show_system,
            picker_mode,
            shell_mask: p.shell_mask,
            shell_assoc: p.shell_assoc,
            shell_icons: p.shell_icons,
            shell_applied: crate::loader::shellint_status(),
            shell_feedback: None,
            shell_pending: false,
            need_refresh: false,
            need_refresh_seen: false,
            need_refresh_frames: 0,
            max_concurrency: 4,
            last_ipc_poll: std::time::Instant::now(),
            window_focused: true,
            last_proc_poll: std::time::Instant::now() - Duration::from_secs(1),
            last_recycle_poll: std::time::Instant::now(),
            pending_new: Vec::new(),
            recycle_gen: 0,
            confirm: None,
            paste_pending: None,
            purge_pending: None,
            verify: None,
            picker: None,
            backdrop: Backdrop::new(),
            live_blur: crate::live_blur::LiveBlur::new(),
            background: p.background.map(PathBuf::from).filter(|q| q.is_file()),
            shortcuts: Shortcuts::from_pairs(&p.shortcuts),
            shortcut_capture: None,
            shortcut_error: String::new(),
            persist_paths: detached.is_none(),
            search_panel: false,
            window_rect: p.window,
            force_quit: false,
            startup_mode,
            ask_restore,
            properties: BTreeMap::new(),
            properties_active: PathBuf::new(),
            property_instance: 0,
            format_dialog: None,
            space_windows: BTreeMap::new(),
            space_cache: BTreeMap::new(),
            space_instance: 0,
            space_gen: 0,
            prop_thumbs: ThumbCache::default(),
            preview: None,
            preview_capture: false,
            dlgbar_started: false,
            inject_dirs,
            inject_scan: Vec::new(),
            inject_labels: Vec::new(),
            property_gen: 0,
            hash_cache: spawn_hash_cache_load(),
            compact_scan: Arc::new(Mutex::new(None)),
            compact_progress: Arc::new(Mutex::new(crate::compact::Progress::default())),
            compact_stop: Arc::new(AtomicBool::new(true)),
            compact_path: PathBuf::new(),
            compact_finished: false,
            operations_open: false,
            operations_pos: None,
            open_with: None,
            new_menu: p.new_menu.unwrap_or_else(crate::newitem::default_menu),
            default_new: p.default_new,
            new_menu_editor: None,
            default_apps,
            hidden_op_windows: HashSet::new(),
            seen_busy: false,
            suspended: hot_mode || (p.silent_start && detached.is_none() && !picker_mode),
            hot_mode,
            hot_ready_phase: crate::hotwindow::HotReadyPhase::new(hot_mode),
            hot_handoff: None,
            prewarm_window_guard,
            press: PressState::default(),
            ai: crate::ai::AiState::default(),
            plugin_registry: {
                let mut reg = PluginRegistry::default();
                reg.load_manifests(
                    parse_manifests(crate::loader::plugin_manifests_json()
                        .as_deref().unwrap_or("[]")),
                    parse_contributions(crate::loader::plugin_contributions_json()
                        .as_deref().unwrap_or("[]")),
                );
                reg.apply_saved_settings(&p.plugin_settings);
                for id in &p.plugin_uninstalled { reg.uninstall(id); }
                for id in &p.plugin_disabled { reg.set_enabled(id, false); }
                reg
            },
            archive_status: p.archive_status.clone(),
            reader_doc: None,
            reader_view: 0,
            reader_font: p.plugin_settings.get("zenfile.reader/font_size")
                .and_then(|s| s.parse::<f32>().ok()).unwrap_or(15.0),
            reader_enc: String::new(),
            reader_enc_list: crate::loader::reader_encodings(),
            reader_edit: None,
            reader_image_picker: false,
            reader_tab: 0,
            reader_inline: None,
            reader_export_status: None,
            reader_images: HashMap::new(),
            plugin_disabled: p.plugin_disabled.iter().cloned().collect(),
            plugin_uninstalled: p.plugin_uninstalled.iter().cloned().collect(),
            copy_policy: p.copy_policy,
            copy_threads: p.copy_threads,
            id_gen: tab_count as u64 + 2,
            watch_stamps: HashMap::new(),
            watch_pending: HashMap::new(),
            watch_tx: watch_tx.clone(),
            watch_rx,
            watch_inflight: HashMap::new(),
            last_watch: Instant::now(),
            last_save: Instant::now(),
            state_writer,
            state_saves: StateSaveQueue::default(),
            exit_ticket: None,
            startup_baseline: None,
            startup_tasks_pending: !hot_mode,
            startup_tasks_at: None,
            merge_with_disk: false,
            state_generation: 0,
            state_retry_at: None,
            state_retry_delay: Duration::ZERO,
            last_activity: Instant::now(),
            last_trim: Instant::now() - Duration::from_secs(61),
            dirty: false,
            focus_search: false,
            focus_address: false,
            index_mode: false,
            index_status: String::new(),
            index_status_at: Instant::now() - Duration::from_secs(10),
            index_dir_stats: HashMap::new(),
            index_dir_stats_at: Instant::now() - Duration::from_secs(10),
            index_dir_used: 0,
            index_dir_seen: HashMap::new(),
            index_dir_retry: HashMap::new(),
            index_pane_view: HashMap::new(),
            index_trunc_note: String::new(),
            index_trunc_at: Instant::now() - Duration::from_secs(10),
            index_build_at: Instant::now(),
            // 缺陷修复引入的三个「进行中」状态：启动时全部空闲。
            index_clear: None,
            index_pick: None,
            index_notice: None,
            // 打开方式 / 自定义背景两处选择器：启动时都空闲。
            picks: PickShelf::default(),
            index_last_input: Instant::now(),
            // 构造时两个起点都是「现在」：程序刚启动不可能已经空闲，空闲门要
            // 重新走满 `idle_minutes` 才可能打开。
            index_gate_at: Instant::now(),
            index_gate_sig: None,
        };
        // 把持久化的自定义 7-Zip 路径下发给插件 DLL。
        if let Some(v) = app.plugin_registry.setting("zenfile.archive", "sevenzip_path") {
            crate::loader::archive_set_sevenzip(&v);
        }
        // 删除路径的全局开关必须与设置页一致，否则「关掉」只改内存里的配置。
        crate::fast_recycle::set_enabled(app.cfg.fast_recycle);
        app.sync_recovery_plugin();
        if let Some(error) = cloud_init_error {
            app.ops
                .push_msg(format!("云盘不可用：{error}"), true);
        }
        for i in 0..tab_count { app.start_load(1, i); }
        // Shell reconciliation and index startup are deliberately deferred to
        // the first update's tail, then run only after a 100 ms post-present
        // delay. Hot windows keep them disabled.
        // Capture only after layout migration and defaults have settled. This
        // is the exact live document that later hot-handoff merges compare.
        // Cold starts never merge with disk, so avoid serializing it there.
        app.startup_baseline = startup_baseline_for_mode(app.hot_mode, || {
            app.persisted_snapshot()
                .and_then(|snapshot| serde_json::to_value(&snapshot).ok())
        });
        Ok(app)
    }

    /// 启动时把持久化的接管配置与 HKCU 实际状态对齐：
    /// - 注册表处于接管态 -> 以注册表为准修正 UI 开关；
    /// - 持久化配置非零但注册表未接管 -> 自动补写，让「打开」真正生效。
    ///
    /// Win+E 没有可写的注册表键，开关只存在代理配置里。任何以
    /// `shell_mask` 为准的路径都必须把这一位同步过去，否则重启后
    /// 资源管理器会照常响应 Win+E，而设置页显示「已接管」。
    fn sync_win_e_agent_config(&self) {
        let want_e = self.shell_mask & crate::loader::SHELL_WIN_E != 0;
        let want_f = self.shell_mask & crate::loader::SHELL_OPEN_FOLDER != 0;
        let mut c = crate::pickagent::load_config();
        let mut changed = false;
        if c.take_win_e != want_e { c.take_win_e = want_e; changed = true; }
        if c.take_folder_links != want_f { c.take_folder_links = want_f; changed = true; }
        // 模式三（代理监视）完全由代理实现，模式必须实时同步过去。
        if c.folder_open_mode != self.cfg.folder_open_mode {
            c.folder_open_mode = self.cfg.folder_open_mode;
            changed = true;
        }
        if changed { let _ = crate::pickagent::save_config(&c); }
    }

    /// 常驻代理必须活着的条件：文件选择接管 / Win+E / 应用内打开文件夹
    /// 钩子（bit4/6/7），或「接管文件夹打开」选了模式三（代理监视）。
    fn agent_needed(&self) -> bool {
        self.shell_mask & (crate::loader::SHELL_PICKER | crate::loader::SHELL_WIN_E
            | crate::loader::SHELL_OPEN_FOLDER) != 0
            || self.cfg.folder_open_mode == 3
    }

    fn reconcile_shell_integration(&mut self) {
        // Win+E 的实现在常驻代理里：只要开关是开的，就必须保证代理在跑，
        // 否则用户重启后会发现热键失效（注册表看不出任何异常）。
        let mut want_agent = self.agent_needed();
        let status = crate::loader::shellint_status();
        let applied = status & 0x8000_0000 != 0;
        if applied {
            let mask = status & 0xffff;
            let icons = ((status >> 16) & 0xff) as u8;
            if mask != self.shell_mask || icons != self.shell_icons {
                self.shell_mask = mask;
                self.shell_icons = icons;
            }
            want_agent = self.agent_needed();
            self.shell_applied = status;
            self.shell_pending = false;
            // 旧版「所有文件」会把 exe 和所有第三方 ProgID 的 DefaultIcon
            // 一并改写。该范围已收窄为「只补无图标类型」；apply() 先完整
            // 还原再按新规则重写，启动时跑一次即可清掉旧的全量劫持。
            if icons == 2 && crate::loader::shellint_apply(
                    self.shell_mask, self.shell_icons, self.shell_assoc).is_ok() {
                self.shell_applied = crate::loader::shellint_status();
                self.shell_feedback = Some((true,
                    "已修正图标接管：恢复 exe 与已有图标类型的原图标".into()));
            }
            self.sync_win_e_agent_config();
            if want_agent { crate::pickagent::spawn_agent(); }
            return;
        }
        if self.shell_mask != 0 || self.shell_assoc != 0 || self.shell_icons != 0 {
            if crate::loader::shellint_apply(
                self.shell_mask, self.shell_icons, self.shell_assoc).is_ok() {
                self.shell_applied = crate::loader::shellint_status();
                self.shell_feedback = Some((true, "已恢复上次的系统接管配置".into()));
            } else {
                // 写不进去就把 UI 开关复位，避免「显示已打开却没生效」。
                self.shell_mask = 0;
                self.shell_assoc = 0;
                self.shell_icons = 0;
                self.shell_feedback = Some((false, "上次接管配置未能写入，已复位".into()));
            }
            self.shell_pending = false;
        }
        self.sync_win_e_agent_config();
        if want_agent { crate::pickagent::spawn_agent(); }
    }

    /// 立即写 HKCU，返回是否成功。设置页的开关改动不再需要手动点「应用」。
    fn apply_shell_now(&mut self) -> bool {
        match crate::loader::shellint_apply(
            self.shell_mask, self.shell_icons, self.shell_assoc) {
            Ok(n) => {
                self.shell_applied = crate::loader::shellint_status();
                self.shell_pending = false;
                self.shell_feedback = Some((true, format!("已应用 · 生效 {n} 类接管")));
                // 注册表动词本身不会启动进程：打开总开关后立刻拉起常驻
                // agent，否则用户要等到下次登录才看到效果。
                if self.agent_needed() {
                    crate::pickagent::spawn_agent();
                }
                // Win+E 的实现完全在代理里：把开关同步到代理配置，代理的
                // 1.5s 轮询会即时装上 / 卸下键盘钩子。
                self.sync_win_e_agent_config();
                true
            }
            Err(e) => {
                self.shell_feedback = Some((false, e));
                false
            }
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.id_gen;
        self.id_gen += 1;
        id
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tree.pane(self.active_leaf).map(|p| p.tab())
    }

    /// Effective column layout for a directory. Directory overrides are only
    /// persisted for real filesystem paths; virtual pages inherit the default.
    pub fn columns_for_path(&self, path: &std::path::Path) -> ColumnConfig {
        self.dir_columns.get(path).copied().unwrap_or(self.cfg.columns).clamped()
    }

    fn current_columns(&self) -> ColumnConfig {
        self.active_tab()
            .map(|tab| self.columns_for_path(&tab.path))
            .unwrap_or(self.cfg.columns)
            .clamped()
    }

    /// Returns the directory override target when the active page is persistable.
    fn current_column_override(&self) -> Option<std::path::PathBuf> {
        let path = self.active_tab()?.path.clone();
        persistable_path(&path).then_some(path)
    }

    fn store_current_columns(&mut self, next: ColumnConfig) {
        if self.cfg.column_scope == 1 {
            if next != self.cfg.columns {
                self.cfg.columns = next.clamped();
                self.dirty = true;
            }
        } else if let Some(path) = self.current_column_override() {
            if next == self.cfg.columns {
                self.dir_columns.remove(&path);
            } else {
                self.dir_columns.insert(path, next.clamped());
            }
            self.dirty = true;
        }
    }

    fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tree.pane_mut(self.active_leaf).map(|p| p.tab_mut())
    }

    fn entry_is_dir(&self, leaf: u64, path: &Path) -> Option<bool> {
        let tab = self.tree.pane(leaf)?.tab();
        if tab.path == path { return Some(true); }
        tab.view.entries.iter().find(|entry| entry.path == path).map(|entry| entry.is_dir)
    }

    fn selected_paths(&self, leaf: u64) -> Vec<PathBuf> {
        self.tree.pane(leaf)
            .map(|pane| pane.tab().view.selected_entries().into_iter()
                .map(|entry| entry.path).collect())
            .unwrap_or_default()
    }

    /// 复制/剪切的唯一出口：内部状态和系统剪贴板一起写，并记下写入后的
    /// 剪贴板序号。任何「复制」都必须落到系统剪贴板，否则粘贴会拿到上一个
    /// 程序留下的旧内容。
    fn set_file_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        self.clipboard.paths = paths;
        self.clipboard.cut = cut;
        if self.clipboard.paths.is_empty() {
            self.clipboard.seq = None;
            return;
        }
        crate::native_drag::write_file_clipboard(&self.clipboard.paths, cut);
        // 写失败也记序号：此时系统剪贴板没变，粘贴必须继续用内部内容。
        self.clipboard.seq = Some(crate::native_drag::clipboard_sequence());
    }

    /// 系统剪贴板被别人换过才同步进来，绝不覆盖本窗口刚复制的内容。
    fn sync_system_clipboard(&mut self) {
        let now = crate::native_drag::clipboard_sequence();
        if !crate::native_drag::clipboard_changed(self.clipboard.seq, now) { return; }
        if let Some((paths, cut)) = crate::native_drag::read_file_clipboard() {
            self.clipboard.paths = paths;
            self.clipboard.cut = cut;
            self.clipboard.seq = Some(now);
        }
    }

    fn current_path(&self, leaf: u64) -> Option<PathBuf> {
        self.tree.pane(leaf).map(|pane| pane.tab().path.clone())
    }

    /// One reducer-boundary guard for every action that can hand a path to
    /// filesystem, Shell, OLE, `open`, rename or operation-queue code.
    fn cloud_action_paths(&self, action: &Action) -> Vec<PathBuf> {
        let mut paths = crate::cloud::path::direct_cloud_action_paths(action);
        match action {
            Action::CopySel { leaf } | Action::CutSel { leaf } | Action::DeleteSel { leaf }
            | Action::ShowPropertiesSelected { leaf } => {
                paths.extend(crate::cloud::path::selection_cloud_action_paths(
                    action, &self.selected_paths(*leaf)));
            }
            Action::RenameStart { leaf, path } => {
                let selected = self.selected_paths(*leaf);
                paths.extend(path.clone()
                    .or_else(|| self.rename_path.clone())
                    .or_else(|| selected.into_iter().next()));
            }
            Action::Rename { leaf, .. } => {
                let selected = self.selected_paths(*leaf);
                paths.extend(self.rename_path.clone().or_else(|| selected.into_iter().next()));
            }
            Action::OpenWithCurrent { leaf } => {
                let selected = self.selected_paths(*leaf);
                paths.extend(self.press.context_path.clone()
                    .or_else(|| selected.into_iter().next()));
            }
            Action::NewFolder { leaf } | Action::NewFile { leaf } | Action::NewItem { leaf, .. } => {
                paths.extend(self.current_path(*leaf));
            }
            Action::Paste { leaf } => {
                paths.extend(self.current_path(*leaf));
                paths.extend(self.clipboard.paths.iter().cloned());
            }
            Action::InvokeShellVerb { .. } => {
                paths.extend(self.press.context_paths.iter().cloned());
            }
            Action::OpenWithConfirm => {
                paths.extend(self.open_with.as_ref().map(|dialog| dialog.path.clone()));
            }
            Action::UnlockAndRetryRename => {
                paths.extend(self.rename_error.as_ref().map(|failure| failure.path.clone()));
            }
            Action::RefreshProperties
            | Action::RefreshFileHolders
            | Action::TerminateHolder { .. }
            | Action::ComputeFileHashes
            | Action::OpenCompactPanel
            | Action::CompactRescan
            | Action::CompactStart
            | Action::CompactDecompress => {
                paths.push(self.properties_active.clone());
            }
            Action::PickVerifyFile => {
                paths.extend(self.verify.as_ref().map(|state| state.path.clone()));
            }
            Action::SetFormatOption { .. } => {
                paths.extend(self.format_dialog.as_ref().map(|state| state.path.clone()));
            }
            Action::ReaderSaveNow
            | Action::ReaderInsert(_)
            | Action::ReaderWrap { .. }
            | Action::SetReaderView(_)
            | Action::SetReaderEdit(_)
            | Action::ReaderClipboard(_)
            | Action::ReaderInlineChange(_)
            | Action::ApplyReaderInline(_)
            | Action::ReaderExport(_) => {
                paths.extend(self.reader_doc.as_ref().map(|doc| doc.path.clone()));
            }
            _ => {}
        }
        paths.retain(|path| crate::cloud::path::cloud_namespace_candidate(path));
        paths
    }

    fn reject_cloud_local_operation(&mut self, ctx: &Context, paths: &[PathBuf]) -> bool {
        let Some(message) = crate::cloud::path::local_operation_denial(paths) else {
            return false;
        };
        self.ops.push_msg(message.into(), true);
        self.dirty = true;
        ctx.request_repaint();
        true
    }

    fn split_target(&self, leaf: u64, path: &Path) -> crate::cloud::path::SplitPathPlan {
        let cloud = crate::cloud::path::cloud_namespace_candidate(path);
        let entry_is_dir = self.entry_is_dir(leaf, path);
        let local_is_dir = !cloud && path.is_dir();
        crate::cloud::path::split_path_plan(
            path,
            entry_is_dir,
            local_is_dir,
            !cloud && crate::ui::opens_in_app(path),
        )
    }

    fn start_load(&mut self, leaf: u64, idx: usize) {
        let (tab_id, path, hidden, system) = {
            let Some(p) = self.tree.pane(leaf) else { return; };
            let Some(t) = p.tabs.get(idx) else { return; };
            (t.id, t.path.clone(), t.show_hidden, t.show_system)
        };
        if crate::cloud::path::malformed_cloud_namespace(&path) {
            self.ops.push_msg(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
            self.dirty = true;
            return;
        }
        // 阅读器虚拟页不进文件系统枚举器，内容由 reader_decode 提供。
        // 会话恢复、切换到已有标签、关闭其他标签都会走这里；必须重新解码，
        // 否则恢复出来的阅读器标签会停留在「无法读取该文件」的空页面。
        if let Some(src) = reader_source(&path) {
            self.load_reader_doc(&src);
            return;
        }
        // 压缩包虚拟页不进文件系统枚举器：条目直接由插件的 list 提供。
        if let Some((src, inner)) = archive_source(&path) {
            if let Some(t) = self.tree.pane_mut(leaf).and_then(|p| p.tabs.get_mut(idx)) {
                t.view.begin_load(u64::MAX);
                t.view.path = path.clone();
            }
            self.load_archive_view(leaf, &src, &inner);
            return;
        }
        // 便携设备虚拟页：会话恢复 / 切换标签同样要重新枚举。
        if let Some((name, id, inner)) = device_source(&path) {
            self.load_device_view(leaf, &path, &name, &id, &inner);
            return;
        }
        if is_cloud_listing_path(&path) {
            self.start_cloud_load(leaf, idx);
            return;
        }
        if is_tasks(&path) {
            crate::procman::refresh(true);
            crate::sysmon::refresh(true);
            crate::sysservices::refresh(true);
            crate::sysconnections::refresh(true);
            crate::taskhistory::sample();
            return;
        }
        let gen = self.enums.start(tab_id, path.clone(), hidden, system);
        if let Some(t) = self.tree.pane_mut(leaf).and_then(|p| p.tabs.get_mut(idx)) {
            t.view.begin_load(gen);
            t.view.path = path.clone();
        }
        // Re-baseline the watcher: a reload we issued ourselves must never be
        // detected as an external change on the next 1.2 s poll.
        self.rebaseline_watch(tab_id);
    }

    fn rebaseline_watch(&mut self, tab_id: u64) {
        reset_watch_baseline(
            tab_id,
            &mut self.watch_stamps,
            &mut self.watch_pending,
            &mut self.watch_inflight,
        );
        let Some((leaf, idx)) = find_tab(&self.tree, tab_id) else { return };
        let Some((path, generation)) = self.tree.pane(leaf)
            .and_then(|pane| pane.tabs.get(idx))
            .map(|tab| (tab.path.clone(), tab.view.generation))
        else { return };
        if !filesystem_watch_allowed(&path) { return; }
        // Do not wait for the next 1.2 s poll: queue a baseline immediately so
        // the post-reload directory state is recorded without scheduling a
        // refresh. A failed send simply falls back to first-sighting baseline.
        if self.watch_tx.send((tab_id, path, generation, true, true)).is_ok() {
            self.watch_inflight.insert(tab_id, generation);
        }
    }

    /// 把压缩包条目映射成一层只读的虚拟目录视图。
    /// 只展开当前 `inner` 前缀的直接子项，子目录折叠成一个 Folder 条目，
    /// 因此大压缩包也只需要一次 list，不会随层级增长重复解压。
    fn load_archive_view(&mut self, leaf: u64, src: &Path, inner: &str) {
        let (entries, error) = match crate::loader::archive_list(src) {
            Some(json) => {
                let names: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
                // 完整条目表 -> 当前层（或递归平铺）的唯一条目集合。
                // 显式目录条目与由子路径推导出的目录在这里合并成一行。
                let layered = archive_view(&names, inner, self.archive_flat, MAX_ENTRIES);
                // 很多包把全部内容套在一个同名根目录下（GitHub 的 zip、
                // 交付包等）。逐层模式下顶层就只剩一行，看起来像「包里只有
                // 一个文件」。只在根层且恰好只有这一个目录时自动平铺，
                // 不改 tab 路径与面包屑，条目的 rel 仍是完整路径。
                let items = if !self.archive_flat && inner.is_empty()
                    && layered.len() == 1 && layered[0].is_dir {
                    archive_view(&names, inner, true, MAX_ENTRIES)
                } else { layered };
                let mut out: Vec<Entry> = Vec::with_capacity(items.len());
                for it in items {
                    out.push(Entry {
                        name: it.name.clone(),
                        kind: classify(&PathBuf::from(&it.name), it.is_dir),
                        path: archive_at(src, &it.rel),
                        is_dir: it.is_dir,
                        size: 0,
                        modified: 0,
                        attributes: 0,
                    });
                }
                let err = if names.is_empty() {
                    Some("压缩包内没有可用条目".to_owned())
                } else if out.is_empty() {
                    Some("这一层是空的，可用「展开全部」查看包内所有内容".to_owned())
                } else { None };
                (out, err)
            }
            None => (Vec::new(),
                     Some("无法读取压缩包内容；私有格式请在 设置 > 插件 指定 7-Zip 路径".to_owned())),
        };
        if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
            t.view.push_batch(entries);
            t.view.reindex();
            t.view.complete = true;
            t.view.error = error;
            t.view.dirty = true;
        }
    }

    /// 便携设备虚拟页：Shell 命名空间枚举可能耗时数秒（MTP 传输），必须
    /// 放在后台线程；完成后由 `poll_device_jobs` 填进对应标签的视图。
    fn load_device_view(&mut self, leaf: u64, path: &Path,
                        _name: &str, id: &str, inner: &str) {
        let Some(tab_id) = self.tree.pane(leaf).map(|p| p.tab().id) else { return; };
        if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
            // 不写 error：view.complete=false 时列表自己会画加载态，
            // 写进 error 会被渲染成「无法读取目录：…」。
            t.view.begin_load(u64::MAX);
            t.view.path = path.to_path_buf();
        }
        let slot = Arc::new(Mutex::new(None));
        self.device_jobs.insert(tab_id, (path.to_path_buf(), slot.clone()));
        let (dname, did, drel) = (_name.to_owned(), id.to_owned(), inner.to_owned());
        let _ = std::thread::Builder::new()
            .name("zenfile-device-list".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let r = crate::portable::list(&dname, &did, &drel);
                if let Ok(mut g) = slot.lock() { *g = Some(r); }
            });
    }

    /// 云盘虚拟页：Provider 列表在独立worker中读取，避免网络请求阻塞UI。
    fn start_cloud_load(&mut self, leaf: u64, idx: usize) {
        let Some((tab_id, path)) = self
            .tree
            .pane(leaf)
            .and_then(|pane| pane.tabs.get(idx))
            .map(|tab| (tab.id, tab.path.clone()))
        else {
            return;
        };
        self.cloud_generation = self.cloud_generation.wrapping_add(1);
        let generation = self.cloud_generation;
        if let Some(tab) = self.tree.pane_mut(leaf).and_then(|pane| pane.tabs.get_mut(idx)) {
            tab.view.begin_load(generation);
            tab.view.path = path.clone();
        }
        match crate::cloud::listing::spawn_list(
            Arc::clone(&self.cloud),
            tab_id,
            generation,
            path,
        ) {
            Ok(job) => {
                self.cloud_jobs.insert(tab_id, job);
            }
            Err(error) => {
                if let Some(tab) = self.tree.pane_mut(leaf).and_then(|pane| pane.tabs.get_mut(idx)) {
                    tab.view.complete = true;
                    tab.view.error = Some(format!("无法读取云盘：{error}"));
                    tab.view.dirty = true;
                }
                self.dirty = true;
            }
        }
    }

    /// 回收已完成的云盘列表；路径或任一代号不匹配时丢弃过期结果。
    fn poll_cloud_jobs(&mut self, ctx: &Context) {
        if !self.cloud_jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let mut done = Vec::new();
        for (tab_id, job) in std::mem::take(&mut self.cloud_jobs) {
            let result = job.slot.lock().ok().and_then(|mut slot| slot.take());
            if let Some(result) = result {
                done.push((job, result));
            } else {
                self.cloud_jobs.insert(tab_id, job);
            }
        }
        for (job, result) in done {
            let Some((leaf, idx)) = find_tab(&self.tree, job.tab_id) else {
                continue;
            };
            let Some(tab) = self.tree.pane_mut(leaf).and_then(|pane| pane.tabs.get_mut(idx))
            else {
                continue;
            };
            if !crate::cloud::listing::accept_list_result(
                &tab.path,
                tab.view.generation,
                &job.path,
                job.generation,
            ) {
                continue;
            }
            match result {
                Ok(entries) => {
                    #[cfg(debug_assertions)]
                    let entries = if job.path == cloud_root() {
                        let mut entries = entries;
                        entries.push(Entry {
                            name: "mock（调试）".into(),
                            path: cloud_provider_root("mock").unwrap_or_default(),
                            is_dir: true,
                            size: 0,
                            modified: 0,
                            kind: classify(Path::new("mock"), true),
                            attributes: 0,
                        });
                        entries
                    } else {
                        entries
                    };
                    let empty = entries.is_empty();
                    tab.view.push_batch(entries);
                    tab.view.reindex();
                    tab.view.complete = true;
                    tab.view.error = if empty { Some("该目录为空".into()) } else { None };
                    tab.view.dirty = true;
                }
                Err(error) => {
                    let expired = matches!(error, crate::cloud::CloudError::AuthExpired);
                    tab.view.complete = true;
                    tab.view.error = Some(if expired {
                        "请先登录云盘账号".into()
                    } else {
                        format!("无法读取云盘：{error}")
                    });
                    tab.view.dirty = true;
                    if expired {
                        if let Some((provider, _)) = cloud_source(&job.path) {
                            self.cloud_ui.open_provider(&provider);
                        }
                    }
                }
            }
            self.dirty = true;
            ctx.request_repaint();
        }
    }

    fn cloud_provider_ids() -> Vec<String> {
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut ids: Vec<String> = crate::cloud::PROVIDERS
            .iter()
            .map(|descriptor| descriptor.id.to_owned())
            .collect();
        #[cfg(debug_assertions)]
        ids.push("mock".to_owned());
        ids
    }

    /// Account display is disk-backed (DPAPI). Load it only when the cloud
    /// settings page is opened, and never on the UI thread.
    fn ensure_cloud_accounts_loaded(&mut self, ctx: &Context) {
        let cloud_settings_open = self
            .tree
            .pane(self.active_leaf)
            .map(|pane| is_settings(&pane.tab().path))
            .unwrap_or(false)
            && self.settings_section == crate::ui::SEC_CLOUD;
        if !cloud_settings_open || self.cloud_accounts_started {
            return;
        }
        self.cloud_accounts_started = true;
        for state in self.cloud_accounts.values_mut() {
            *state = crate::cloud::ui::CloudAccountState::Loading;
        }
        self.cloud_accounts_job = Some(crate::cloud::ui::spawn_account_load(
            Arc::clone(&self.cloud),
            Self::cloud_provider_ids(),
        ));
        ctx.request_repaint();
    }

    fn poll_cloud_accounts(&mut self, ctx: &Context) {
        if self.cloud_accounts_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let result = self
            .cloud_accounts_job
            .as_ref()
            .and_then(|job| job.slot.lock().ok().and_then(|mut slot| slot.take()));
        let Some(result) = result else {
            return;
        };
        self.cloud_accounts_job = None;
        match result {
            Ok(accounts) => {
                for (provider, account) in accounts {
                    let state = match account {
                        Ok(Some(account)) => crate::cloud::ui::CloudAccountState::LoggedIn(
                            sanitize_cloud_account(&account),
                        ),
                        Ok(None) => crate::cloud::ui::CloudAccountState::LoggedOut,
                        Err(_) => crate::cloud::ui::CloudAccountState::Failed,
                    };
                    self.cloud_accounts.insert(provider, state);
                }
            }
            Err(_) => {
                for state in self.cloud_accounts.values_mut() {
                    *state = crate::cloud::ui::CloudAccountState::Failed;
                }
            }
        }
        ctx.request_repaint();
    }

    fn poll_cloud_login(&mut self, ctx: &Context) {
        let Some(result) = self.cloud_ui.poll() else {
            return;
        };
        if let Ok(session) = result {
            let provider = session.provider.clone();
            if !crate::cloud::ui::is_known_provider(&provider) {
                crate::notify::push("云盘登录返回了未知账号".into(), true);
                ctx.request_repaint();
                return;
            }
            self.cloud_accounts.insert(
                provider.clone(),
                crate::cloud::ui::CloudAccountState::LoggedIn(sanitize_cloud_account(
                    &session.account,
                )),
            );
            self.cloud_store_job = Some(crate::cloud::ui::spawn_store_session(
                Arc::clone(&self.cloud),
                session,
            ));
        }
        ctx.request_repaint();
    }

    fn poll_cloud_session_jobs(&mut self, ctx: &Context) {
        if self.cloud_store_job.is_some() || !self.cloud_logout_jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let mut changed = false;
        let stored = self
            .cloud_store_job
            .as_ref()
            .and_then(|job| job.slot.lock().ok().and_then(|mut slot| slot.take()));
        if let Some(result) = stored {
            changed = true;
            let job = self.cloud_store_job.take().expect("store job was present");
            match result {
                Ok(()) => {
                    if let Some(root) = cloud_provider_root(&job.provider) {
                        self.apply_one(
                            ctx,
                            Action::Navigate {
                                leaf: self.active_leaf,
                                path: root,
                            },
                        );
                    }
                }
                Err(error) => {
                    self.cloud_accounts.insert(
                        job.provider,
                        crate::cloud::ui::CloudAccountState::Failed,
                    );
                    crate::notify::push(
                        format!("云盘登录成功，但本机账号保存失败：{error}"),
                        true,
                    );
                }
            }
        }

        let mut completed = Vec::new();
        for (provider, job) in &self.cloud_logout_jobs {
            if let Some(result) = job.slot.lock().ok().and_then(|mut slot| slot.take()) {
                completed.push((provider.clone(), result));
            }
        }
        for (provider, result) in completed {
            changed = true;
            self.cloud_logout_jobs.remove(&provider);
            match result {
                Ok(()) => {
                    self.cloud_accounts.insert(
                        provider,
                        crate::cloud::ui::CloudAccountState::LoggedOut,
                    );
                }
                Err(_) => {
                    self.cloud_accounts.insert(
                        provider.clone(),
                        crate::cloud::ui::CloudAccountState::Failed,
                    );
                    crate::notify::push("退出云盘账号失败，请重试".into(), true);
                }
            }
        }
        if changed {
            ctx.request_repaint();
        }
    }

    fn clear_provider_cloud_state(&mut self, provider: &str) {
        self.cloud_jobs.retain(|_, job| {
            cloud_source(&job.path)
                .as_ref()
                .map(|(id, _)| id.as_str() != provider)
                .unwrap_or(true)
        });
        let mut leaves = Vec::new();
        self.tree.leaf_ids(&mut leaves);
        for leaf in leaves {
            let Some(pane) = self.tree.pane_mut(leaf) else {
                continue;
            };
            for tab in &mut pane.tabs {
                let same_provider = cloud_source(&tab.path)
                    .as_ref()
                    .map(|(id, _)| id.as_str() == provider)
                    .unwrap_or(false);
                if same_provider {
                    tab.view.begin_load(0);
                    tab.view.complete = true;
                    tab.view.error = Some("账号已退出，请重新登录".into());
                    tab.view.dirty = true;
                }
            }
        }
    }

    /// 把已完成的设备枚举结果写入对应标签，并驱动一次重绘。
    fn poll_device_jobs(&mut self, ctx: &Context) {
        // MTP 枚举可能在数秒后返回；只要还有任务在跑就保持重绘，否则结果
        // 会一直停在后台槽里，界面永远显示「正在读取」。
        if !self.device_jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let done: Vec<(u64, PathBuf, crate::portable::ListResult)> = self.device_jobs
            .iter()
            .filter_map(|(id, (path, slot))| {
                slot.lock().ok().and_then(|mut g| g.take())
                    .map(|r| (*id, path.clone(), r))
            })
            .collect();
        for (tab_id, _, _) in &done { self.device_jobs.remove(tab_id); }
        for (tab_id, path, result) in done {
            let Some((leaf, idx)) = find_tab(&self.tree, tab_id) else { continue; };
            let Some(t) = self.tree.pane_mut(leaf).and_then(|p| p.tabs.get_mut(idx))
                else { continue; };
            if t.path != path { continue; }   // 用户已导航走，丢弃过期结果
            match result {
                Ok(items) => {
                    let entries: Vec<Entry> = items.into_iter().map(|it| Entry {
                        name: it.name.clone(),
                        kind: classify(&PathBuf::from(&it.name), it.is_dir),
                        path: if it.is_dir { device_child(&path, &it.name) }
                              else {
                                  let (n, d, inner) = device_source(&path)
                                      .unwrap_or_default();
                                  let rel = if inner.is_empty() { it.name.clone() }
                                            else { format!("{inner}/{}", it.name) };
                                  device_at(&n, &d, &rel)
                              },
                        is_dir: it.is_dir,
                        size: it.size,
                        modified: 0,
                        attributes: 0,
                    }).collect();
                    let empty = entries.is_empty();
                    t.view.push_batch(entries);
                    t.view.reindex();
                    t.view.complete = true;
                    t.view.error = if empty { Some("该目录为空，或设备未授权访问".into()) }
                                   else { None };
                    t.view.dirty = true;
                }
                Err(e) => {
                    t.view.complete = true;
                    t.view.error = Some(e);
                    t.view.dirty = true;
                }
            }
            self.dirty = true;
            ctx.request_repaint();
        }
    }


}
