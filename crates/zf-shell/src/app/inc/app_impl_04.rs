impl App {
    /// 立即把偏好写盘，绕过 1.5s 防抖。设置类改动必须即时持久化：
    /// 用户改完立刻关闭 / 重启时，防抖未触发会表现为「又自己变回去了」。
    fn flush_state(&mut self) {
        self.dirty = true;
        self.last_save = Instant::now() - Duration::from_secs(10);
        self.state_retry_at = None;
        self.maybe_save();
    }

    /// Build the complete in-memory persistence snapshot. This method performs
    /// no serde serialization, disk I/O or merge; the state writer owns those
    /// operations so the UI thread never pays for them on the exit path.
    fn persisted_snapshot(&self) -> Option<Persisted> {
        let (mode, sort, desc) = self.active_tab()
            .map(|t| (format!("{:?}", t.view_mode), format!("{:?}", t.view.sort), t.view.desc))
            .unwrap_or_default();
        let mut paths = Vec::new();
        for_each_tab(&self.tree, &mut |t| {
            if persistable_path(&t.path) {
                paths.push(t.path.to_string_lossy().into_owned());
            }
        });
        Some(Persisted {
            dark: self.theme.dark,
            show_nav: self.cfg.layout.show_nav,
            show_preview: self.cfg.layout.show_preview,
            view_mode: mode,
            sort,
            desc,
            zoom: self.cfg.zoom,
            zoom_migrated: true,
            close_tray_migrated: true,
            show_system: self.show_system,
            shell_mask: self.shell_mask,
            shell_assoc: self.shell_assoc,
            shell_icons: self.shell_icons,
            maximized: self.maximized,
            pc_expanded: self.cfg.pc_expanded,
            fav_expanded: self.cfg.fav_expanded,
            paths,
            shortcuts: self.shortcuts.to_pairs(),
            new_menu: Some(self.new_menu.clone()),
            default_new: self.default_new.clone(),
            layout: Some(self.cfg.layout.clamped()),
            columns: Some(self.cfg.columns.clamped()),
            column_scope: self.cfg.column_scope,
            directory_columns: self.dir_columns.iter()
                .map(|(path, cfg)| (path.to_string_lossy().into_owned(), cfg.clamped()))
                .collect(),
            silent_start: self.cfg.silent_start,
            autostart: self.cfg.autostart,
            startup_mode: match self.startup_mode { 1 => "last", 2 => "ask", _ => "new" }.to_string(),
            staging: self.staging.iter().map(|x| x.to_string_lossy().into_owned()).collect(),
            favorites: self.favorites.iter().map(|x| x.to_string_lossy().into_owned()).collect(),
            menu_cfg: self.menu_cfg.clone(),
            // Never persist the flyout's open state: the next launch starts closed.
            stage_panel_open: false,
            window: self.window_rect,
            menu_material: self.cfg.menu_material,
            window_material: self.cfg.window_material,
            background: self.background.as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            background_dim: self.cfg.background_dim,
            plugin_settings: self.plugin_registry.saved_settings(),
            archive_status: self.archive_status.clone(),
            default_apps: self.default_apps.iter()
                .map(|(k, v)| (k.clone(), v.to_string_lossy().into_owned())).collect(),
            plugin_disabled: self.plugin_disabled.iter().cloned().collect(),
            plugin_uninstalled: self.plugin_uninstalled.iter().cloned().collect(),
            copy_policy: self.copy_policy,
            copy_threads: self.copy_threads,
            preview_key: self.cfg.preview_key,
            hover_preview: self.cfg.hover_preview,
            hover_delay_ms: self.cfg.hover_delay_ms,
            rename_click_ms: self.cfg.rename_click_ms,
            dialog_bar: None,
            dialog_mode: Some(self.cfg.dialog_mode),
            inject_dirs: self.inject_dirs.iter()
                .map(|p| p.to_string_lossy().into_owned()).collect(),
            dialog_bar_confirm: self.cfg.dialog_bar_confirm,
            fast_recycle: self.cfg.fast_recycle,
            menu_backdrop: self.cfg.menu_backdrop,
            menu_window: self.cfg.menu_window,
            menu_max_height: self.cfg.menu_max_height,
            folder_open_mode: self.cfg.folder_open_mode,
            restore_up_scroll: self.cfg.restore_up_scroll,
            restore_up_selection: self.cfg.restore_up_selection,
            visual_hidden: self.cfg.visual_hidden,
            visual_system: self.cfg.visual_system,
            visual_ntfs: self.cfg.visual_ntfs,
            // 只落两个原始值，归一化留到读取时做一次，避免写出「半个配置」。
            op_chart_active: self.cfg.op_chart.active,
            op_chart_colors: self.cfg.op_chart.colors,
        })
    }

    fn schedule_state_retry(&mut self) {
        self.dirty = true;
        self.state_retry_delay = next_state_retry_delay(self.state_retry_delay);
        self.state_retry_at = Some(Instant::now() + self.state_retry_delay);
    }

    /// Drain the single ordinary save. Only its generation may change retry
    /// state; changes made while it runs remain dirty for the next snapshot.
    fn poll_state_saves(&mut self) {
        if self.state_saves.is_empty() {
            return;
        }
        let result = match self.state_saves.pending_mut().expect("pending save exists")
            .receiver.try_recv()
        {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("state writer thread disconnected before completing the save".to_string())
            }
        };
        let ticket = self.state_saves.take().expect("pending save exists");
        if ticket.generation != self.state_generation {
            return;
        }
        match result {
            Ok(()) => {
                self.state_retry_delay = Duration::ZERO;
                self.state_retry_at = None;
            }
            Err(error) => {
                eprintln!("[ZenFile] failed to save state: {error}");
                self.schedule_state_retry();
            }
        }
    }

    fn maybe_save(&mut self) {
        if !should_persist_state(self.persist_paths, self.hot_mode)
            || !self.dirty
            || !self.state_saves.is_empty()
            || self.last_save.elapsed() < STATE_SAVE_DEBOUNCE
        {
            return;
        }
        if let Some(retry_at) = self.state_retry_at {
            if Instant::now() < retry_at {
                return;
            }
        }
        let Some(snapshot) = self.persisted_snapshot() else { return; };
        let merge_baseline = if self.merge_with_disk {
            self.startup_baseline.clone()
        } else {
            None
        };
        self.state_generation = self.state_generation.wrapping_add(1);
        let generation = self.state_generation;
        match self.state_writer.enqueue_with_options(snapshot, generation, merge_baseline, false) {
            Ok(ticket) => {
                self.state_saves.push(ticket);
                self.dirty = false;
                self.last_save = Instant::now();
                self.state_retry_at = None;
            }
            Err(error) => {
                eprintln!("[ZenFile] failed to enqueue state save: {error}");
                self.schedule_state_retry();
            }
        }
    }
}
