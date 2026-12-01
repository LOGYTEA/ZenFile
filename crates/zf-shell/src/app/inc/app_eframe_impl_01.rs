impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // 独立菜单窗/子菜单窗的圆角走「借背景」：窗口隐藏帧把
        // 背后的真实桌面抓成贴图，显示时铺满整窗，卡片自绘细弧叠上去 ——
        // 所以清屏色在那些窗口里只会出现在「贴图与卡片都没盖到」的角落，
        // 这里统一给不透明底色兜底。清屏色留全透明没用：`clear_color` 拿不到
        // 当前 viewport（eframe 在 `update` 之前调用它），而且 Win10 的 glow
        // 交换链本就按不透明窗合成（实测 `with_transparent` + alpha=0 仍黑）。
        // 默认**永远不透明**：Win10 的 glow 交换链没有逐像素 alpha，
        // `with_transparent` 会被 DWM 合成成纯黑（用户实测主界面全黑）。
        // 窗口/菜单模糊都走「自研」：窗口底是真实壁纸的模糊切片，菜单底
        // 回读主窗口自己的画面，两者都不需要透明清屏。只有用户显式选择
        // 「系统 DWM」且它真的启用成功时才透明——那是唯一能透出 DWM 背板
        // 的场景，失败即回退不透明（自研菜单回读要求不透明，否则回读到
        // 的是黑）。
        let on = self.cfg.menu_backdrop == 0
            && self.sys_backdrop_ok
            && self.sys_backdrop.map(|s| s.0)
                != Some(crate::sysbackdrop::Kind::None);
        let c = if on { egui::Color32::TRANSPARENT } else { self.theme.list_bg };
        c.to_normalized_gamma_f32()
    }


    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        // env-gated 帧诊断：ZF_FRAME_DIAG=1 时收集各阶段耗时，每 240 帧
        // 汇总写临时文件。正常运行为空操作（一次 atomic 读）。
        let mut fdiag = FrameDiag::start();

        // Reap background persistence results before any early return. A failed
        // latest snapshot restores `dirty` and schedules bounded backoff.
        self.poll_state_saves();
        // 索引页两个后台会话（清空 / 选择器）的结果也必须早点收：任何一帧
        // 提前 return 都不能让「正在清空…」「等待选择…」卡在界面上。
        self.poll_index_ops(ctx);
        // 「打开方式浏览 / 自定义背景」两处非阻塞选择器同样要早点收：与索引页
        // 那套完全独立（各自的槽位与提示），任何一帧提前 return 都不能让
        // 「等待选择…」卡在界面上。
        self.poll_ui_picks(ctx);
        self.poll_recovery(ctx);

        // A handoff frame has presented by the time the next update starts.
        // Only now may this process release its single-instance slot and create
        // the replacement hot window.
        let mut handoff_complete = false;
        if let Some(handoff) = self.hot_handoff.as_mut() {
            handoff_complete = crate::hotwindow::complete_hot_handoff_after_present(
                handoff,
                crate::hotwindow::release_hot_instance,
                crate::hotwindow::ensure_hot,
            );
            hot_trace("handoff_complete_check", || format!("complete={handoff_complete}"));
        }
        if handoff_complete {
            hot_trace("handoff_complete_release", || "releasing hot instance and stopping watcher".into());
            self.hot_handoff = None;
            crate::hotwindow::stop_command_watcher();
            if let Some(mut guard) = self.prewarm_window_guard.take() {
                guard.restore();
            }
            let activated = tray::activate_hwnd(self.hwnd);
            hot_trace("handoff_foreground", || format!("hwnd={:#x} activated={activated}", self.hwnd));
            hot_trace("handoff_complete_released", || "foreground restored".into());
        }

        // Emit at most one handoff action per update. In particular, Title must
        // reach winit before opacity is restored and before Visible(true).
        if let Some(handoff) = self.hot_handoff.as_mut() {
            if let Some(action) = handoff.next_action() {
                hot_trace("handoff_next_action", || format!("action={action:?}"));
                match action {
                    crate::hotwindow::HotHandoffAction::Title(title) => {
                        hot_trace("handoff_title_send", || format!("title={title:?}"));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
                    }
                    crate::hotwindow::HotHandoffAction::AllowVisible => {
                        hot_trace("handoff_allow_visible", || "restoring alpha/exstyle".into());
                        if let Some(guard) = &self.prewarm_window_guard {
                            guard.allow_visible();
                            hot_trace("handoff_allow_visible_done", || "guard.allow_visible returned".into());
                        } else {
                            hot_trace("handoff_allow_visible_missing_guard", || "visibility guard missing".into());
                            eprintln!("ZenFile: hot handoff lost its prewarm guard");
                        }
                    }
                    crate::hotwindow::HotHandoffAction::Visible => {
                        hot_trace("handoff_visible_send", || "ViewportCommand::Visible(true)".into());
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
            }
            // AwaitingTitle intentionally emits no command; keep the update
            // loop alive so the next phase still runs.
            ctx.request_repaint();
        }

        if self.hot_mode {
            let ready_before = self.hot_ready_phase;
            match crate::hotwindow::advance_hot_ready_phase(&mut self.hot_ready_phase) {
                crate::hotwindow::HotReadyUpdate::PublishReady => {
                    hot_trace("hot_ready_publish", || format!("phase={:?}", self.hot_ready_phase));
                    crate::hotwindow::mark_ready(std::process::id());
                }
                crate::hotwindow::HotReadyUpdate::None => {}
            }
            if ready_before != self.hot_ready_phase {
                hot_trace("hot_ready_phase_changed", || format!("from={ready_before:?} to={:?}", self.hot_ready_phase));
            }
        }

        // 窗口重新获得焦点时同步一次系统文件剪贴板，跨窗口粘贴的按钮
        // 可用性才会跟着另一个窗口的 Ctrl+C 更新。
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.window_focused {
            if let Some((paths, cut)) = crate::native_drag::read_file_clipboard() {
                self.clipboard.paths = paths;
                self.clipboard.cut = cut;
            }
        }
        self.window_focused = focused;
        // A command may only hand off a hot window after its first transparent
        // frame was submitted and presented.
        if self.hot_mode && self.hot_ready_phase.is_ready() {
            hot_trace("command_poll", || "ready=true".into());
            let command = crate::hotwindow::take_command();
            hot_trace("command_poll_result", || format!("command={command:?}"));
            if let Some(command) = command {
                hot_trace("command_consumed", || format!("command={command:?}"));
                if self.prewarm_window_guard.is_none() {
                    hot_trace("command_abort_missing_guard", || "prewarm guard is None".into());
                    eprintln!("ZenFile: refusing hot handoff without visibility guard");
                    return;
                }
                // A prewarmed process only becomes the persistent main shell
                // if it can claim the main-instance slot. Otherwise it remains
                // a detached window and must never overwrite state.json.
                hot_trace("ownership_claim_enter", || "try_claim_single_instance".into());
                let ownership = HotOwnership::from_claim(tray::try_claim_single_instance());
                hot_trace("ownership_claim_exit", || format!("ownership={ownership:?}"));
                self.persist_paths = ownership.persist_paths();
                self.startup_tasks_pending =
                    startup_tasks_for_ownership(self.hot_mode, ownership);
                self.startup_tasks_at = None;
                if ownership.owns_tray() {
                    self.merge_with_disk = true;
                    self.dirty = true;
                }
                self.hot_mode = false;
                self.suspended = false;
                let leaf = self.active_leaf;
                let path = match command {
                    crate::hotwindow::OpenCommand::ThisPc => zenfile_core::model::this_pc_path(),
                    crate::hotwindow::OpenCommand::Path(path) => path,
                };
                let current = self.tree.pane(leaf).map(|pane| pane.tab().path.clone());
                hot_trace("command_path_resolved", || format!("leaf={leaf} path={} current={current:?}", path.display()));
                if current.as_ref() != Some(&path) {
                    self.load_path(ctx, leaf, path.clone(), true);
                }
                // 先按旧标题 ZenFileHot 计算，避免把即将显示的自己算进已有窗口。
                hot_trace("cascade_enter", || "tray::cascade_pos".into());
                let cascade = tray::cascade_pos();
                hot_trace("cascade_exit", || format!("cascade={cascade:?}"));
                if let Some((x, y)) = cascade {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                        egui::pos2(x, y),
                    ));
                }
                // Queue only the title in this update. The following updates
                // restore opacity and then show the viewport, so the old
                // ZenFileHot title can never flash in the handed-off shell.
                hot_trace("handoff_create_enter", || format!("ready_phase={:?}", self.hot_ready_phase));
                let Some(mut handoff) = crate::hotwindow::HotHandoff::for_ready_phase(
                    format!("{} — {}", crate::edition::PRODUCT, folder_name(&path)),
                    self.hot_ready_phase,
                ) else {
                    hot_trace("handoff_create_refused", || "ready phase cannot hand off".into());
                    eprintln!("ZenFile: refusing handoff before first-frame presentation");
                    return;
                };
                hot_trace("handoff_created", || "HotHandoff::for_ready_phase returned Some".into());
                if let Some(action) = handoff.next_action() {
                    hot_trace("handoff_initial_action", || format!("action={action:?}"));
                    match action {
                        crate::hotwindow::HotHandoffAction::Title(title) => {
                            hot_trace("handoff_initial_title_send", || format!("title={title:?}"));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
                        }
                        _ => unreachable!("a new handoff always starts with Title"),
                    }
                }
                self.hot_handoff = Some(handoff);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                self.last_activity = Instant::now();
                ctx.request_repaint();
                hot_trace("command_handoff_queued", || "title queued and repaint requested".into());
            }
        }
        // 首次进入 update 才知道真实 DPI：这里拉起对话框探测线程。
        if !self.dlgbar_started && !self.hot_mode {
            self.dlgbar_started = true;
            sync_dialog_hook(self);
            if !self.inject_dirs.is_empty() { rescan_inject(self); }
            crate::dlgbar::start_poller(ctx.pixels_per_point());
            // 位置由 Win32 线程直接搬（8ms），比等 egui 重绘跟得紧。
            crate::dlgbar::start_follower(ctx.pixels_per_point());
        }
        // AI 回复在后台线程里跑；这里只把结果并入消息，界面不必等待。
        self.ai.poll_reply();
        // 每个活动帧都把「当前目录 + 选中项」写进 AI 状态：发送时注入提示，
        // 模型便永远看到用户此刻真正所在的目录。
        if self.ai.open {
            let (path, sel) = self.tree.pane(self.active_leaf)
                .map(|p| {
                    let t = p.tab();
                    (t.path.clone(), t.view.selection.iter().cloned().collect::<Vec<_>>())
                })
                .unwrap_or_default();
            // 虚拟页（::{ZENFILE-…}）没有真实文件系统，不要拿去枚举。
            let real = !path.as_os_str().is_empty()
                && !path.to_string_lossy().starts_with("::");
            if real && path != self.ai.dir_ctx.path {
                self.ai.dir_ctx = crate::ai::DirContext::collect(&path, &sel);
            } else if path == self.ai.dir_ctx.path && !sel.is_empty() {
                // 目录没变但选中项变了：只更新选中名，不重新枚举整目录。
                self.ai.dir_ctx.selected = sel.iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect();
            }
        }
        // 模型提议的文件操作：交给 ZenFile 自己的动作队列执行。
        if !self.ai.out_ops.is_empty() {
            let ops = std::mem::take(&mut self.ai.out_ops);
            for op in ops {
                self.apply_one(ctx, Action::RunAiOp(op));
            }
        }
        // 模型列表拉取同样走后台；结果并入正在编辑的草稿。
        self.ai.poll_fetch();
        // 提供商 / 模型改动：写回插件设置并落盘（按变更触发，不逐帧写）。
        if self.ai.dirty {
            self.ai.dirty = false;
            for (k, v) in crate::ai::persist_pairs(&self.ai) {
                zenfile_core::plugins::PluginHost::set_setting(
                    &mut self.plugin_registry, "zenfile.ai", &k, &v);
            }
            self.flush_state();
        }
        // 没有对话框时界面会睡过去，探测结果就没人消费了。开了一条 250ms 的
        // 心跳，让它有机会发现「打开了对话框」这件事；有对话框时 draw_dialog_bar
        // 自己会提到 16ms。
        if self.cfg.dialog_mode == 1 {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        // 菜单背景是纯主题色圆角渐变，不再有 grab-pass / 材质贴图 / 低频重绘。
        // 另一个窗口把标签拖进本窗口：读取一次性投送文件并新建标签。
        // Task Manager: sample processes once a second only while at least one
        // leaf shows the page. Sampling itself runs on a background worker.
        if self.last_proc_poll.elapsed() >= crate::taskprefs::refresh_interval() {
            self.last_proc_poll = Instant::now();
            let mut ids = Vec::new();
            self.tree.leaf_ids(&mut ids);
            let visible = ids.into_iter().any(|id| {
                self.tree.pane(id)
                    .map(|p| is_tasks(&p.tab().path))
                    .unwrap_or(false)
            });
            if visible {
                crate::procman::refresh(false);
                crate::sysmon::refresh(false);
                crate::sysservices::refresh(false);
                crate::sysconnections::refresh(false);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        if self.last_ipc_poll.elapsed() >= std::time::Duration::from_millis(350) {
            self.last_ipc_poll = std::time::Instant::now();
            for path in ipc_collect_tabs(std::process::id()) {
                let leaf = self.active_leaf;
                self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) });
            }
            if ipc_collect_commands(std::process::id()).iter().any(|c| c == "settings") {
                self.apply_one(ctx, Action::OpenSettings);
            }
        }
        // Expire a finished close animation BEFORE any Draw is built, so no
        // frame can ever paint a ghost after its fade has completed. The
        // expired frame and the following CLEAR_FRAMES frames are identical
        // menu-free frames, which flushes stale compositor buffers.
        let now = Instant::now();
        self.menu_exit.begin_frame(now);
        // Authoritative menu state at the end of the previous frame. The close
        // edge is consumed exactly once at the end of THIS frame, and the next
        // frame's snapshot becomes `None`, so it can never be counted twice.
        let menu_before = self.menu;
        menu_trace::frame_start(menu_before, self.menu_exit.epoch(), self.menu_exit.alpha(now));
        self.sync_press(ctx);
        // A queued OLE handoff runs HERE, at the very start of a frame. The
        // PREVIOUS frame was painted and swapped without an in-window drag
        // ghost, so the blocking DoDragDrop loop cannot leave a stale ghost
        // frozen on screen next to the OLE image. Its result is consumed by
        // draw_global_drag after this frame's hit rects are rebuilt.
        if let Some((paths, copy)) = self.press.ole_pending.take() {
            if self.reject_cloud_local_operation(ctx, &paths) {
                self.press.swallow_release = true;
                self.press.gesture_locked = false;
                self.press.press_at = None;
                self.press.marquee = None;
                self.press.file_drag = None;
            } else {
                let icon = ui::build_drag_icon(&paths);
                let res = crate::native_drag::start(&paths, copy, icon);
                self.press.swallow_release = true;
                self.press.gesture_locked = true;
                self.press.press_at = None;
                self.press.marquee = None;
                self.press.file_drag = None;
                self.press.ole_result = Some((paths, res));
                ctx.request_repaint();
            }
        }
        self.press.closing_tabs.retain(|(_, _, _, _, t)| t.elapsed() < Duration::from_millis(220));
        if !self.suspended {
            self.thumbs.tick(ctx);
            self.prop_thumbs.tick(ctx);
        } else {
            // 预热窗靠「可见但全透明」维持渲染循环；
            // 这里只负责把不透明度压回 0，防止外部改动（缩放、主题、DPI）把
            // 一个本该看不见的窗口重新点亮。
            if self.hwnd != 0 && self.prewarm_window_guard.is_some() {
                if !tray::enforce_transparent_hwnd(self.hwnd) {
                    eprintln!("ZenFile: failed to keep suspended shell transparent");
                }
            }
            // 隐藏的窗口不产生任何可见输出，只需要低频心跳；系统消息（再次启动
            // 的唤起广播）由 `wake_ui()` 立刻唤醒，不依赖这个节拍。
            let idle_ms = if self.prewarm_window_guard.is_none() {
                200
            } else if self.hot_ready_phase.is_ready() {
                300
            } else {
                16
            };
            ctx.request_repaint_after(Duration::from_millis(idle_ms));
        }

        // 再次启动 exe 时，新进程通过注册消息把「我要显示」转给这一份：
        // 窗口从 SW_HIDE 状态回到前台，停泊标记一起清掉。
        if self.hwnd != 0 && tray::take_show_all_request() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            let _ = tray::activate_hwnd(self.hwnd);
            self.suspended = false;
            self.last_activity = Instant::now();
        }

        // 最大化状态参与会话恢复。最大化时 winit 的 outer_rect 是整块屏幕，
        // 若照抄会把用户上次还原后的窗口位置 / 尺寸永久冲掉。
        let max_now = ctx.input(|i| i.viewport().maximized);
        if let Some(m) = max_now {
            if m != self.maximized { self.maximized = m; self.dirty = true; }
        }
        // Remember the outer window rect in egui points. `with_position` and
        // `with_inner_size` use the same unit, so the next launch restores the
        // user's placement instead of always opening at the default spot.
        if !self.maximized {
            if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
                if r.width() > 200.0 && r.height() > 150.0 {
                    let cur = [r.min.x, r.min.y, r.width(), r.height()];
                    let changed = self.window_rect.map(|w| {
                        (0..4).any(|k| (w[k] - cur[k]).abs() > 1.5)
                    }).unwrap_or(true);
                    if changed { self.window_rect = Some(cur); self.dirty = true; }
                }
            }
        }

        // 标准后台常驻：Alt+F4 / 任务栏关闭 / 标题栏关闭按钮一律只是隐藏窗口，
        // 进程留着等下一次启动唤起；显式退出（菜单里的退出、--bench）走
        // `force_quit`，不受这里拦。
        if !self.force_quit && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }

        // Palette cross-fade: every colour in the UI moves together, so a
        // theme switch reads as one continuous motion rather than a blink.
        if let Some(from) = self.theme_from {
            let p = (self.theme_start.elapsed().as_secs_f32() / anim::SLOW).min(1.0);
            self.theme = Theme::lerp(from, self.theme_target, anim::ease(p));
            theme::apply_visuals(ctx, self.theme);
            if p >= 1.0 {
                self.theme = self.theme_target;
                self.theme_from = None;
                theme::apply_visuals(ctx, self.theme);
                tray::set_root_background(
                    (self.theme.list_bg.r(), self.theme.list_bg.g(), self.theme.list_bg.b()));
            }
        }

        let was_busy = self.ops.running();
        self.ops.tick();

        {
            let mut views: Vec<(&mut DirView, u64)> = Vec::new();
            collect_views(&mut self.tree, &mut views);
            self.enums.pump(&mut views);
        }
        fdiag.mark("enums_pump");
        // Bounded recursive search results land on the UI thread here.
        let mut hits: Vec<(u64, u64, Vec<Entry>)> = Vec::new();
        while let Ok(h) = self.search_rx.try_recv() { hits.push(h); }
        let latest = self.search_gen;
        if !hits.is_empty() {
            let mut views: Vec<(&mut DirView, u64)> = Vec::new();
            collect_views(&mut self.tree, &mut views);
            for (gen, tid, results) in hits {
                if gen != latest { continue; }
                for (v, id) in views.iter_mut() {
                    if *id == tid { v.set_recursive_results(results.clone()); }
                }
            }
            self.reindex_dirty();
        }
        self.reindex_dirty();
        fdiag.mark("reindex");
        // 枚举推进 / 结束之后才取列表的索引子项统计（不逐帧跨 FFI）。
        self.refresh_index_dir_stats();
        // A newly created item is selected and put straight into rename mode
        // with its whole name highlighted, once enumeration has finished.
        if let Some((wleaf, want)) = self.pending_rename.clone() {
            let mut ready = false;
            {
                let mut views: Vec<(&mut DirView, u64)> = Vec::new();
                collect_views(&mut self.tree, &mut views);
                for (v, _) in views.iter_mut() {
                    if v.complete && v.entries.iter().any(|e| e.path == want) {
                        v.selection.clear();
                        v.selection.insert(want.clone());
                        ready = true;
                    }
                }
            }
            if ready {
                let name = want.file_name()
                    .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                self.rename = Some((wleaf, 0, name, true));
                self.rename_path = Some(want);
                self.pending_rename = None;
            }
        }
        if !self.suspended {
            self.watch();
        }
        fdiag.mark("watch");
        if was_busy && !self.ops.running() { self.refresh_all(); }
        // 删除这类极短的后台任务可能在两帧之间就结束，单靠
        // was_busy 会漏掉刷新。独立标记保证至少刷新一次。
        if self.need_refresh {
            self.need_refresh_frames = self.need_refresh_frames.saturating_add(1);
            if self.ops.running() { self.need_refresh_seen = true; }
            if !self.ops.running()
                && (self.need_refresh_seen || self.need_refresh_frames > 4) {
                self.refresh_all();
                ctx.request_repaint();
                self.need_refresh = false;
                self.need_refresh_seen = false;
                self.need_refresh_frames = 0;
            }
        }

        let keys = self.collect_keys(ctx);
        let pending = std::mem::take(&mut self.actions);
        let mut batch = keys;
        batch.extend(pending);
        self.apply_actions(ctx, batch);

        // Escape and other keyboard reducers close the menu in this FIRST
        // batch, i.e. before `Draw` is built. Arm the fade HERE so the ghost
        // exists on the closing frame at alpha 1.0: no blank frame, then no
        // "fresh full-opacity menu" one frame later. `arm` is idempotent; the
        // later end-of-frame call is refused.
        if let Some((m, p)) = menu_before {
            if self.menu.is_none() && !self.menu_exit.active() {
                self.menu_exit.arm(m, p, now, self.menu_seq);
            }
        }

        if !self.address_editing {
            self.address = self.active_tab().map(|t| display_path(&t.path)).unwrap_or_default();
        }

        // The ONLY menu paint permit for this frame. It is `Some` during the
        // fade (alpha 1 -> 0) and permanently `None` once it is over, so the
        // UI is structurally unable to create any menu layer afterwards.
        let ghost = self.menu_exit.paint_ghost(now);

        // Material textures are refreshed once per frame (video publishes a
        // new frame at ~15 Hz). Only this frame's palette copy is tinted, so
        // the dark/light cross-fade keeps operating on `self.theme`.
        let mut backdrop_conf = BackdropConf {
            // mini 版不含菜单模糊与自定义背景：无论旧配置写了什么，这里一律清空。
            menu: if cfg!(feature = "mini") {
                Material::None
            } else {
                Material::from_u8(self.cfg.menu_material)
            },
            window: Material::from_u8(self.cfg.window_material),
            background: if cfg!(feature = "mini") { None } else { self.background.clone() },
            dim: self.cfg.background_dim,
            system_backdrop: false,
            menu_system_backdrop: false,
            menu_self_blur: false,
        };
        // --- 插件扩展点：背景图覆盖 ---
        if !self.plugin_registry
            .active_contributions(ExtensionPoint::BackgroundImage).is_empty() {
            if let Some(p) = self.plugin_registry
                .setting("zenfile.archive", "plugin_background") {
                if !p.trim().is_empty() {
                    let q = PathBuf::from(p.trim());
                    if q.is_file() { backdrop_conf.background = Some(q); }
                }
            }
        }
        self.backdrop.sync(ctx, &backdrop_conf);
        fdiag.mark("backdrop_sync");

        // --- 系统 DWM 背板（Acrylic / Mica） ---------------------------
        // WinUI 的 AcrylicBrush / MicaBrush 用的就是这层能力：DWM 把窗口
        // 背后的实时合成结果模糊后送到窗口背后，天然不含自己的窗口，
        // 不需要抓屏、壁纸或 framebuffer 回读。
        if self.hwnd == 0 {
            use raw_window_handle::HasWindowHandle as _;
            if let Ok(h) = frame.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(w) = h.as_raw() {
                    self.hwnd = w.hwnd.get();
                }
            }
            if self.hwnd == 0 {
                let title = if self.hot_mode { crate::edition::HOT_TITLE.to_string() }
                            else if self.picker_mode { crate::edition::picker_title() }
                            else { crate::edition::PRODUCT.to_string() };
                self.hwnd = crate::sysbackdrop::find_hwnd_by_title(&title);
            }
            if self.hwnd == 0 {
                self.hwnd = crate::sysbackdrop::find_main_hwnd();
            }
        }
        // 命中测试必须尽早挂上：拖动 / 边缘缩放 / 双击最大化全部走
        // `DefWindowProc` 的模态循环，晚一帧挂载就会漏掉这一帧。窗口句柄
        // 可能在上面的分支之前就已经拿到，所以这里用独立的一次性开关，
        // 不能挂在「句柄为空」的分支里。
        if self.hwnd != 0 && !self.shell_hooks_ready {
            self.shell_hooks_ready = true;
            crate::hit::install(self.hwnd);
            if let Err(error) = crate::native_drag::install_drop_target(self.hwnd) {
                eprintln!("ZenFile: external drop target unavailable: {error}");
                crate::notify::push(format!("外部文件拖放不可用：{error}"), true);
            }
            if self.hot_mode && !tray::hide_shell_hwnd(self.hwnd) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
        let dark = self.theme.dark;
        // 系统 DWM 背板只在用户显式选「系统 DWM」时才尝试：Win10 的 glow
        // 交换链没有逐像素 alpha，`with_transparent` 会被 DWM 合成成纯黑
        // （用户实测主界面全黑）。默认走自研的「抓屏 + 模糊」实时路径。
        let want = if self.cfg.menu_backdrop == 1
            || backdrop_conf.window == Material::None {
            crate::sysbackdrop::Kind::None
        } else {
            crate::sysbackdrop::Kind::from_material(backdrop_conf.window)
        };
        let build = self.backdrop.caps().build;
        let blocked = crate::sysbackdrop::blocker(build);
        self.backdrop.set_system_blocker(blocked);
        let sig = (want, dark, blocked);
        // HWND 可能要到第二帧才拿到；没拿到时不要锁死失败状态。
        if self.hwnd != 0 && self.sys_backdrop != Some(sig) {
            self.sys_backdrop = Some(sig);
            self.sys_backdrop_ok =
                crate::sysbackdrop::apply(self.hwnd, want, build, dark);
            self.backdrop.set_system_active(
                self.sys_backdrop_ok && want != crate::sysbackdrop::Kind::None);
        } else if self.hwnd == 0 {
            self.sys_backdrop_ok = false;
        }
        // DWM 背板生效时客户区保持透明（themed 会把 chrome 一起透明化），
        // 实时模糊从窗口背后透出。菜单用纯主题色自绘，不受透明化影响。
        backdrop_conf.system_backdrop = self.sys_backdrop_ok
            && want != crate::sysbackdrop::Kind::None;
        backdrop_conf.menu_system_backdrop = self.sys_backdrop_ok
            && want != crate::sysbackdrop::Kind::None;
        backdrop_conf.menu_self_blur = !cfg!(feature = "mini") && self.cfg.menu_backdrop == 1;
        let _ = blocked;

        let mut draw_theme = self.backdrop.themed(self.theme, &backdrop_conf);
        // --- 插件扩展点：主题色覆盖 ---
        if !self.plugin_registry
            .active_contributions(ExtensionPoint::ThemeColor).is_empty() {
            if let Some(hex) = self.plugin_registry
                .setting("zenfile.archive", "plugin_accent") {
                if let Some(c) = parse_theme_color(&hex) {
                    draw_theme.accent = c;
                    draw_theme.row_selected = egui::Color32::from_rgba_unmultiplied(
                        (c.r() as u16 * 45 / 100) as u8,
                        (c.g() as u16 * 45 / 100) as u8,
                        (c.b() as u16 * 45 / 100) as u8, 255);
                }
            }
        }

        // --- 插件扩展点：UI 自定义（按页面语义色覆盖） ---
        {
            let page = self.tree.pane(self.active_leaf)
                .map(|p| p.tab().path.to_string_lossy().into_owned())
                .unwrap_or_default();
            let custom = zenfile_core::plugins::ui_customize_for(
                self.plugin_registry.active_contributions(ExtensionPoint::UiCustomize).into_iter(),
                &page);
            if let Some(hex) = custom.accent.as_deref() {
                if let Some(c) = parse_theme_color(hex) {
                    draw_theme.accent = c;
                    draw_theme.row_selected = egui::Color32::from_rgba_unmultiplied(
                        (c.r() as u16 * 45 / 100) as u8,
                        (c.g() as u16 * 45 / 100) as u8,
                        (c.b() as u16 * 45 / 100) as u8, 255);
                }
            }
            if let Some(hex) = custom.popup.as_deref() {
                if let Some(c) = parse_theme_color(hex) { draw_theme.popup = c; }
            }
        }

        // 在借用 self 的可变字段构造 Draw 之前先取好默认值，避免借用冲突。
        let reader_default_source =
            self.plugin_str("zenfile.reader", "default_view", "render") == "source";
        // Draw 会可变借用 self 的多个缓存字段，先取出索引快照避免借用冲突。
        let index_enabled_snapshot = self.index_plugin_enabled();
        let index_status_snapshot = self.index_status.clone();
        let index_mode_snapshot = self.index_mode;
        let index_available_snapshot = crate::loader::index_available();
        // 列表「大小」列的占用条：**每个标签各自当前目录**的子项统计。分屏时
        // 两栏是不同的目录，`Draw` 只拿到一张表的话另一栏会查到对面目录的名字
        // —— 名字撞上就画错位的霓虹条，撞不上就把有索引的文件画成「未收录」。
        // 所以这里按标签 id 铺一张小表（值里全是 `Arc` 克隆，原地重建零分配）。
        self.rebuild_index_pane_view();
        // 状态栏的「该目录条目过多、索引状态只覆盖前 N 项」提示（非阻塞）。
        // 返回值是「这一帧是否仍然截断」，`Draw` 拿它当淡入淡出的目标。
        let index_trunc_fresh = self.poll_index_trunc_note();
        // 往下到 `Draw` 之间还有一堆 `&mut self` 的轮询，长期借着
        // `&self.index_pane_view` / `&self.index_trunc_note` 会打架，所以
        // `mem::take` 把这两样搬到栈上再借；块尾原样放回（只搬指针，不分配）。
        let index_pane_owned: HashMap<u64, IndexPaneStats> =
            std::mem::take(&mut self.index_pane_view);
        let index_pane_snapshot: &HashMap<u64, IndexPaneStats> = &index_pane_owned;
        let index_trunc_note_owned = std::mem::take(&mut self.index_trunc_note);
        // 索引页两个后台会话的只读快照（清空进行中 / 等待选择器 / 页内提示）。
        // 在这里取好，避免构造 Draw 时和 `self` 的可变借用打架。
        let index_ops_snapshot = self.index_ops_snapshot();
        // 打开方式 / 自定义背景两处选择器的只读快照（等待中 + 页内提示），
        // 同样在这里取好，避免构造 Draw 时和 `self` 的可变借用打架。
        let pick_ui_snapshot = self.ui_picks_snapshot();
        // 回收站快照：只在 generation 变化时重建 DirView。此前每 400 ms
        // 无条件克隆 359 条 Entry + reindex，是常驻内存持续上涨的主因。
        let rgen = crate::recycle::generation();
        if rgen != self.recycle_gen {
            self.recycle_gen = rgen;
            let mut leaves: Vec<u64> = Vec::new();
            self.tree.leaf_ids(&mut leaves);
            for leaf in leaves {
                if self.tree.pane(leaf).map(|p| is_recycle(&p.tab().path))
                    .unwrap_or(false) {
                    self.apply_recycle_snapshot(leaf);
                }
            }
        }
        // 只有真的停在回收站页时才轮询；否则关闭索引后仍会每隔几秒把整个
        // 回收站枚举 + 读元数据一遍，白占 CPU 和内存。
        if self.last_recycle_poll.elapsed() >= Duration::from_millis(1500) {
            self.last_recycle_poll = Instant::now();
            let mut leaves: Vec<u64> = Vec::new();
            self.tree.leaf_ids(&mut leaves);
            if leaves.iter().any(|leaf| self.tree.pane(*leaf)
                .map(|p| is_recycle(&p.tab().path)).unwrap_or(false)) {
                crate::recycle::refresh(false);
            }
        }
        // UAC 提权新建的结果要在 Draw 之前并入，保证文件一出现就进入重命名。
        self.poll_new_jobs(ctx);
        // Independent-window snapshots are taken BEFORE Draw borrows &mut
        // fields. TreeMap roots are Arcs, so this is O(windows), not O(nodes).
        let format_snapshot = self.format_dialog.as_mut().map(take_format_view);
        self.poll_space_cache();
        let space_snapshot = space_views(&self.space_windows, &self.space_cache);
        if format_snapshot.as_ref().is_some_and(|v| v.running)
            || space_snapshot.iter().any(|v| !v.progress.done) {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
        let (ui_actions, exit_request) = {
            // Shell 动词的 InvokeCommand 需要主窗口 HWND 作为 owner。
            self.shell_menu.set_hwnd(self.hwnd);
            handle_preview_input(self, ctx);
            let mut d = Draw {
                ctx,
                theme: draw_theme,
                base_theme: self.theme,
                backdrop: &self.backdrop,
                backdrop_conf: backdrop_conf.clone(),
                icons: &mut self.icons,
                mono_icons: &mut self.mono_icons,
                previews: &mut self.previews,
                thumbs: &mut self.thumbs,
                prop_thumbs: &mut self.prop_thumbs,
                preview: &mut self.preview,
                preview_capture: self.preview_capture,
                inject_scan: &self.inject_scan,
                leaf_count: self.tree.leaf_count(),
                pane_anim_salt: 0,
                pane_cells: Vec::new(),
                inject_labels: &self.inject_labels,
                hover_preview: None,
                menu: self.menu,
                menu_rect: self.menu_rect,
                picker_rect: self.picker_rect,
                // Pure snapshot: the UI paints exactly what App published and
                // can only REQUEST a new fade, never create one itself.
                menu_exit: ghost.map(|(m, p, _)| (m, p)),
                menu_exit_alpha: ghost.map(|(_, _, a)| a).unwrap_or(0.0),
                menu_exit_request: None,
                ghost: false,
                menu_layer: false,
                // 只有「菜单仍然打开」的这一帧才挡住底层 raw-input，避免
                // 关闭菜单的那一次 release 穿透到下面的行。淡出中的 ghost 是
                // inert 的，不会响应点击；若在淡出的 200ms 里继续挡，用户
                // 「关掉菜单立刻点别处」就得点两次（用户反馈的卡顿感）。
                clicks_blocked: self.open_with.is_some() || self.cloud_ui.dialog.is_some()
                    || cloud_logout_blocks_clicks(&self.cloud_ui)
                    || self.confirm.is_some() || self.verify.is_some() || self.picker.is_some()
                    || self.new_menu_editor.is_some()
                    || self.menu.is_some(),
                input_override: None,
                menu_origin: egui::Pos2::ZERO,
                submenu: self.submenu,
                submenu_rect: self.submenu_rect,
                submenu_pinned: self.submenu_pinned,
                submenu_request: None,
                submenu_close: false,
                shell_menu: &mut self.shell_menu,
                new_menu: &self.new_menu,
                default_new: self.default_new.clone(),
                new_menu_editor: self.new_menu_editor.as_mut(),
                address: std::mem::take(&mut self.address),
                address_editing: self.address_editing,
                search: std::mem::take(&mut self.search),
                index_mode: index_mode_snapshot,
                index_status: index_status_snapshot,
                index_available: index_available_snapshot,
                index_enabled: index_enabled_snapshot,
                // 标签 id → 该标签当前目录的子项索引统计（大小列的霓虹占用条 /
                // 扫光动画用）。**必须按栏位取**：分屏时两栏是不同目录。
                // 缺数据的标签给空表 + missing=2，列表退回旧的纯文件大小条画法。
                index_by_tab: index_pane_snapshot,
                // 状态栏的「目录条目被插件截断」提示（截断后仍保留一会儿，
                // 让状态栏能把这句话淡出）。
                index_trunc_note: index_trunc_note_owned.as_str(),
                index_trunc_fresh,
                index_ops: index_ops_snapshot,
                pick_ui: pick_ui_snapshot,
                cfg: self.cfg,
                dir_columns: &self.dir_columns,
                active_columns: self.cfg.columns,
                active_leaf: self.active_leaf,
                clipboard: &self.clipboard,
                ops: &self.ops,
                nav: &self.nav,
                rename: self.rename.clone(),
                rename_path: self.rename_path.clone(),
                rename_error: self.rename_error.clone(),
                staging: &self.staging,
                favorites: &self.favorites,
                stage_panel_open: self.stage_panel_open,
                actions: Vec::new(),
                maximized: self.maximized,
                settings_section: self.settings_section,
                plugin_subpage: self.plugin_subpage,
                plugin_detail: self.plugin_detail.clone(),
                recovery: &self.recovery,
                archive_flat: self.archive_flat,
                show_system: self.show_system,
                max_concurrency: self.max_concurrency,
                copy_policy: self.copy_policy,
                copy_threads: self.copy_threads,
                thread_limit: crate::ops::effective_thread_limit(self.max_concurrency),
                crumb_dropdowns: Vec::new(),
                shortcuts: &self.shortcuts,
                shortcut_capture: self.shortcut_capture,
                shortcut_error: self.shortcut_error.as_str(),
                search_panel: self.search_panel,
                startup_mode: self.startup_mode,
                        properties: {
                    let cv = self.compact_scan.lock().ok().and_then(|g| g.clone());
                    let cp = self.compact_progress.lock().ok()
                        .map(|g| g.clone()).unwrap_or_default();
                    self.properties.values().map(|st| PropertiesView {
                        path: st.path.clone(),
                        instance_id: st.instance_id,
                        is_dir: st.is_dir,
                        stat: st.result.lock().ok().and_then(|g| g.clone()),
                        readonly: st.readonly,
                        hidden: st.hidden,
                        draft_readonly: st.draft.0,
                        draft_hidden: st.draft.1,
                        tab: st.tab,
                        pos: st.pos,
                        page_gen: st.page_gen,
                        status: st.status.clone(),
                        holders: st.holders.lock().ok().and_then(|g| g.clone()),
                        hash: st.hash.as_ref().map(|j| j.snapshot())
                            .unwrap_or_else(|| st.hash_preset.clone()
                                .unwrap_or(HashView::Idle)),
                        hash_stale: st.hash_stale
                            && !matches!(st.hash.as_ref().map(|j| j.snapshot())
                                .unwrap_or(HashView::Idle), HashView::Done { .. }),
                        is_drive: st.is_drive,
                        compact: CompactView {
                            open: st.compact_open,
                            gen: st.compact_gen,
                            fmt: st.compact_fmt,
                            auto: st.compact_auto,
                            efficient: st.compact_efficient,
                            skip_on: st.compact_skip_on,
                            skip: st.compact_skip.clone(),
                            snapshot: cv.clone(),
                            progress: cp.clone(),
                        },
                    }).collect()
                },
                format_view: format_snapshot,
                space: space_snapshot,
                operations_open: self.operations_open,
                ops_pos: self.operations_pos,
                picker_mode: self.picker_mode,
                open_with: self.open_with.clone(),
                cloud_ui: &mut self.cloud_ui,
                cloud_accounts: &self.cloud_accounts,
                confirm: self.confirm,
                verify: &mut self.verify,
                picker: self.picker.clone(),
                shell_mask: self.shell_mask,
                shell_assoc: self.shell_assoc,
                pick_cfg: crate::pickagent::load_config_cached(),
                shell_icons: self.shell_icons,
                shell_applied: self.shell_applied,
                shell_feedback: self.shell_feedback.clone(),
                folder_open_mode: self.cfg.folder_open_mode,
                shell_pending: self.shell_pending,
                reader_doc: self.reader_doc.clone(),
                reader_view: if self.reader_view == 255 {
                    if reader_default_source { 1 } else { 0 }
                } else { self.reader_view.min(1) },
                reader_font: self.reader_font,
                reader_enc: self.reader_enc.clone(),
                reader_enc_list: self.reader_enc_list.clone(),
                reader_edit: &mut self.reader_edit,
                reader_image_picker: self.reader_image_picker,
                reader_tab: self.reader_tab,
                reader_inline: &mut self.reader_inline,
                reader_export_status: self.reader_export_status.clone(),
                reader_images: &mut self.reader_images,
                plugin_uninstalled: self.plugin_uninstalled.iter().cloned().collect(),
                hidden_op_windows: self.hidden_op_windows.clone(),
                ask_restore: self.ask_restore.as_ref()
                    .map(|v| v.iter().map(|p| p.to_string_lossy().into_owned()).collect())
                    .unwrap_or_default(),
                press: &mut self.press,
                fallback_split_target: None,
                plugins: &self.plugin_registry,
                ai: &mut self.ai,
                hwnd: self.hwnd,
                archive_status: self.archive_status.clone(),
                marquee_active: false,
                focus_search: self.focus_search,
                focus_address: self.focus_address,
                menu_alpha: 1.0,
                inert: false,
                menu_seq: self.menu_seq,
                sub_seq: self.sub_seq,
                menu_cfg: self.menu_cfg.clone(),
            };
            // Persist a freshly computed digest into the cache so re-opening
            // the same unchanged file skips the (multi-gigabyte) recompute.
            // Only mark the cache dirty (and save) when an entry is genuinely
            // new or changed, so an already-Done card does not rewrite disk
            // every frame.
            let mut cache_dirty = false;
            for pv in &d.properties {
                if let HashView::Done { md5, sha1, sha256 } = &pv.hash {
                    if !pv.is_dir {
                        if let Some((size, mtime)) = hash_size_mtime(&pv.path) {
                            if let Ok(mut g) = self.hash_cache.lock() {
                                let changed = match g.get(&pv.path) {
                                    Some(e) => e.size != size || e.mtime != mtime
                                        || e.md5 != *md5 || e.sha1 != *sha1
                                        || e.sha256 != *sha256,
                                    None => true,
                                };
                                if changed {
                                    g.insert(pv.path.clone(), HashCacheEntry {
                                        size, mtime, md5: md5.clone(),
                                        sha1: sha1.clone(), sha256: sha256.clone() });
                                    cache_dirty = true;
                                }
                            }
                        }
                    }
                }
            }
            if cache_dirty { save_hash_cache(&self.hash_cache); }
            ui::draw_all(&mut d, &mut self.tree, &self.live_blur);
            // 预览层永远最后画：悬停浮层 → 遮罩层，都盖在菜单与列表之上。
            ui::draw_preview_layers(&mut d);
            ui::draw_dialog_bar(&mut d);
            fdiag.mark("draw_all");
            self.address = std::mem::take(&mut d.address);
            self.address_editing = d.address_editing;
            self.search = std::mem::take(&mut d.search);
            self.menu = d.menu;
            self.menu_rect = d.menu_rect;
            self.picker_rect = d.picker_rect;
            self.submenu = d.submenu;
            self.submenu_rect = d.submenu_rect;
            self.submenu_pinned = d.submenu_pinned;
            // A dismissal detected during draw is stamped here. The closing
            // frame already painted the LIVE menu at alpha 1.0, so the ghost
            // stream that starts next frame continues seamlessly. Idempotent:
            // `arm` refuses if a fade is already running or just expired.
            let exit_request = d.menu_exit_request.take();

            // Popup generation tokens are owned by the UI layer: it bumps them
            // on the very frame a menu/submenu opens, so entrances start at 0.
            self.menu_seq = d.menu_seq;
            self.sub_seq = d.sub_seq;

            self.rename = d.rename.take();
            self.rename_path = d.rename_path.take();
            self.maximized = d.maximized;
            self.settings_section = d.settings_section;
            self.focus_search = false;
            self.focus_address = false;
            let actions = std::mem::take(&mut d.actions);
            drop(d);
            // 把整份「标签 → 索引快照」放回字段：`mem::take` 只是搬指针，
            // 下一帧 `rebuild_index_pane_view` 继续复用这份容量（逐帧零分配）。
            self.index_pane_view = index_pane_owned;
            self.index_trunc_note = index_trunc_note_owned;
            (actions, exit_request)
        };
            // 编辑态只活在「新建」菜单打开期间：菜单一关（点外部 / 点了某一项 /
            // 切换菜单），就把编辑结果收下并退出编辑态，否则下次打开会直接
            // 停在编辑界面上。
            if self.new_menu_editor.is_some() {
                let is_new_menu = |m: &MenuState| matches!(
                    m, Some((MenuId::NewItem, _)) | Some((MenuId::SubNew, _)));
                if !is_new_menu(&self.menu) && !is_new_menu(&self.submenu) {
                    if let Some(ed) = self.new_menu_editor.take() {
                        self.new_menu = ed.items;
                    }
                    self.dirty = true;
                }
            }
        self.apply_actions(ctx, ui_actions);
        // 实时保存：编辑缓冲在停止输入 400ms 后由这里统一落盘。
        self.flush_reader_edit(ctx, false);
        self.poll_compact_finish();
        self.poll_cloud_jobs(ctx);
        self.ensure_cloud_accounts_loaded(ctx);
        self.poll_cloud_accounts(ctx);
        self.poll_cloud_login(ctx);
        self.poll_cloud_session_jobs(ctx);
        self.poll_device_jobs(ctx);

        // Every path that closes a menu (reducer, item click, outside click,
        // Escape) converges here. Arming is idempotent AND generation-keyed:
        // a duplicate/stale edge in the same open->close cycle is refused,
        // while a genuine re-open (new `menu_seq`) still gets its own fade.
        // For UI-detected closes the closing frame was already painted as the
        // live menu; the ghost stream starts next frame at ~1.0 and descends
        // monotonically, followed by a short burst of clean frames.
        if self.menu.is_some() {
            self.menu_exit.cancel();
        } else {
            if let Some((m, p, at)) = exit_request {
                self.menu_exit.arm(m, p, at, self.menu_seq);
            }
            if let Some((m, p)) = menu_before {
                self.menu_exit.arm(m, p, now, self.menu_seq);
            }
        }
        menu_trace::frame_end(menu_before, self.menu, self.menu_exit.epoch(),
                             self.menu_exit.alpha(now), self.menu_exit.refused());
        if self.menu_exit.active() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Actions (Paste / Delete / MoveTo / CopyTo) submit jobs here, not in
        // the tick above. Detect the idle -> busy rising edge AFTER the reducer
        // so the self-drawn transfer window takes over on that exact frame.
        let busy_now = self.ops.is_busy();
        // 新提交必须开窗口：秒删的 worker 可能在下一帧之前就结束，
        // 只靠 is_busy 的上升沿会整个漏掉这次操作。
        if self.ops.take_just_submitted() || (busy_now && !self.seen_busy) {
            self.operations_open = true;
            self.operations_pos = child_viewport_pos(ctx, theme::OP_W, theme::OP_H_BAR, 56.0, 44.0);
        }
        self.seen_busy = busy_now;

        // Search is a live, bounded index filter - never a full re-enumeration.
        if let Some(t) = self.active_tab() {
            if t.view.filter != self.search {
                let text = self.search.clone();
                self.apply_one(ctx, Action::SetFilter { leaf: self.active_leaf, text });
                self.reindex_dirty();
            }
        }

        self.maybe_save();
        self.tick_index(ctx);

        if !self.suspended {
            crate::loader::media_tick();
        }
        let ops_live = self.ops.is_busy();
        let busy = ops_live || self.enums.has_active();
        if trim_due(
            self.suspended,
            busy,
            self.last_activity.elapsed(),
            self.last_trim.elapsed(),
        ) {
            self.last_trim = Instant::now();
            let _ = crate::loader::trim_working_set();
        }
        // A held pointer or an active marquee must repaint every frame; the
        // 300 ms idle heartbeat otherwise makes the rubber band lag the mouse.
        // A live drag that has LEFT the window must also keep repainting: winit
        // stops delivering CursorMoved at the boundary, so without this the
        // OLE handoff never gets a frame and files/tabs cannot be dragged out.
        let drag_live = self.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false)
            || self.press.tab_drag.is_some();
        let gesture = self.press.marquee.map(|m| m.active).unwrap_or(false)
            || drag_live
            || ctx.input(|i| i.pointer.primary_down() || i.pointer.secondary_down());
        if gesture {
            ctx.request_repaint();
        } else {
            // Input must feel immediate. A 300 ms idle heartbeat made Esc and
            // shortcuts land up to a third of a second late; popups and any
            // in-flight animation now run at frame rate, plain idle stays low.
            // AI 面板开着但静止时不该把整壳拖在 60fps：只有开合动画、
            // 等回复、消息入场才走 20ms 心跳。
            let ai_anim = self.ai.open
                && crate::ai::animating(&self.ai, crate::ai::progress(&self.ai));
            let popup = self.menu.is_some() || self.submenu.is_some()
                || self.theme_from.is_some() || ai_anim;
            // While hidden to tray there is no OS-driven redraw, so a 500 ms
            // heartbeat made a tray right-click take half a second (or more,
            // once the popup's warm-up frames were counted) to appear. Keep a
            // modest tick so queued tray events are consumed promptly even if
            // the cross-thread repaint request is coalesced away.
            // 悬停高亮、工具提示、行浮起都是**每帧**在 egui 里重算的：窗口
            // 不聚焦时原来的 200ms 心跳会让指针移上去像「完全没反应」。
            // Windows 的标准行为是后台窗口的悬停照样生效，所以失焦状态下
            // 只要指针压在窗口上就按帧跑；指针不在窗口上仍走长心跳，不白烧 CPU。
            let unfocused = !crate::tray::is_foreground();
            let hovered = unfocused && crate::tray::pointer_over_root();
            // A running transfer only needs a few progress samples per second.
            // Repainting the whole shell (and every child viewport) at 60 fps
            // made the operation window compete with its own worker for CPU.
            // 菜单/弹层开着时**不要**每帧心跳：菜单的入场动画、hover 高亮、
            // 子菜单淡入都由 `anim::*` 的 busy 自己请求 16ms 重绘（见
            // `anim::with`），指针移动又由 winit 输入事件驱动。旧的 `popup => 20ms`
            // 是重复保险，结果菜单一开就一直 50fps 空转（实测静置 4 秒烧
            // 2.06 秒 CPU ≈ 单核 50%）。降到和普通前台一样的 90ms 低频心跳，
            // 动画期间仍由 anim 自驱 16ms，视觉无差别，静止后立即省电。
            // 最大化时外沿留给系统会把窗口拖成还原态；菜单/弹层打开时那 5px
            // 属于菜单的命中区。两种情况都关掉，让窗口过程回到默认 HTCLIENT。
            // 拖动期间**不降帧**：满帧绘制是流畅的前提。过去为了让同步
            // SetWindowPos 快点生效，这里把重绘压到 20fps，跟手数字好看了但
            // 画面明显发卡。现在改尺寸走 SWP_ASYNCWINDOWPOS（只投队列立即
            // 返回），消息泵不再被阻塞，两者可以同时成立。
            // 热备用与隐藏待机的窗口屏幕上什么都没有：静置时只需要低频心跳。
            // 过去 `hot_mode => 16ms` 让一个隐藏进程长期烧掉整整一个核（实测
            // 静置 5 秒耗 4.77 秒 CPU），而切换命令本来就由 command watcher 命中
            // 时主动 request_repaint，不靠满帧空转来收事件。
            let hot_idle = if self.hot_ready_phase.is_ready() { 300 } else { 16 };
            // 文件操作期间按显示刷新节奏连续重绘：进度百分比、曲线末端和
            // 时间窗压缩都必须逐帧推进，不能 90ms 一跳。代价是传输期间整壳
            // 满帧绘制，这是用户为「持续更新」明确接受的取舍。
            let idle = if self.hot_mode { hot_idle }
                       else if self.suspended { 200 }
                       else if ops_live { 16 }
                       else if busy { if unfocused { 120 } else { 90 } }
                       else if popup { 90 }
                       else if hovered { 16 }
                       else if unfocused { 200 } else { 90 };
            ctx.request_repaint_after(Duration::from_millis(idle));
        }
        fdiag.end("tail");
        if self.hot_mode {
            let ready_before = self.hot_ready_phase;
            self.hot_ready_phase.on_frame_submitted();
            hot_trace("hot_frame_submitted", || format!("from={ready_before:?} to={:?}", self.hot_ready_phase));
            if !self.hot_ready_phase.is_ready() {
                // Let the next update observe that this first frame reached
                // present before the ready file becomes visible to other processes.
                ctx.request_repaint();
            }
        }
        // 首帧绘制完成：本帧的绘制命令已全部提交（present 在 update 返回后
        // 立即发生），这是启动链路上最后一个可打点的位置。只打一次。
        // `--bench` 时落盘后再等 1 秒让窗口稳定，然后自行退出，不留残进程。
        {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                crate::bench::mark("first_frame");
                if crate::bench::enabled() {
                    let p = std::env::temp_dir().join("zenfile-bench-startup.json");
                    let _ = crate::bench::dump_to(&p);
                }
                if crate::BENCH_MODE.load(Ordering::Relaxed) {
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(1000));
                        std::process::exit(0);
                    });
                } else if !self.hot_mode {
                    // 首帧已经提交：此刻才让窗口出现在屏幕上（启动时窗口不可见，
                    // 由系统在收到这一帧之后再合成，不存在纯色占位阶段）。
                    if !self.suspended {
                        tray::activate_hwnd(self.hwnd);
                    }
                }
            });
        }

        // The first update only arms the deadline. Later updates may run the
        // work, so the frame that submitted the first present is never blocked
        // by registry reconciliation or index initialization.
        if self.startup_tasks_pending {
            if self.startup_tasks_at.is_none() {
                self.startup_tasks_at = Some(Instant::now() + Duration::from_millis(100));
                ctx.request_repaint_after(Duration::from_millis(100));
            } else if startup_tasks_due(
                self.startup_tasks_pending,
                self.startup_tasks_at,
                Instant::now(),
            ) {
                self.startup_tasks_pending = false;
                self.startup_tasks_at = None;
                self.reconcile_shell_integration();
                self.init_index_plugin();
            }
        }
    }

    /// 退出时窗口已经消失，这里只负责把已经排队的最终快照等完（有上限）。
    /// 不再重新生成快照：`begin_exit` 已经在同一帧排好队，重复排队会取消
    /// 正在写的那一次，反而丢掉状态。
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.hot_mode {
            crate::hotwindow::clear_ready(std::process::id());
            return;
        }
        let Some(mut ticket) = self.exit_ticket.take() else { return };
        let deadline = Instant::now() + EXIT_SAVE_WAIT;
        match wait_for_state_save(&mut ticket.receiver, deadline) {
            Some(Ok(())) => {}
            Some(Err(error)) => eprintln!("[ZenFile] failed to save final state: {error}"),
            None => ticket.cancel(),
        }
    }
}
