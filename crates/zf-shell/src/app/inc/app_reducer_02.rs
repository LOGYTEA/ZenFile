impl App {
    fn apply_one_rest2(&mut self, ctx: &Context, a: Action) {
        match a {
            Action::StageAdd { paths } => {
                for path in paths {
                    if is_virtual(&path) { continue; }
                    if self.staging.contains(&path) { continue; }
                    // Newest first: the flyout only shows five rows, so a
                    // freshly dropped file must be visible without scrolling.
                    self.staging.insert(0, path);
                }
                // Bounded so a huge selection cannot bloat state.json.
                while self.staging.len() > 60 { self.staging.pop(); }
                // Open the right-hand flyout so the drop has visible feedback.
                self.stage_panel_open = true;
                self.dirty = true;
            }
            Action::StageRemove { path } => {
                self.staging.retain(|x| x != &path);
                self.dirty = true;
            }
            Action::StagePin { path } => {
                if let Some(i) = self.staging.iter().position(|x| x == &path) {
                    if i > 0 {
                        let p = self.staging.remove(i);
                        self.staging.insert(0, p);
                        self.dirty = true;
                    }
                }
            }
            Action::StageClear => { self.staging.clear(); self.dirty = true; }
            Action::ToggleStagePanel => {
                self.stage_panel_open = !self.stage_panel_open;
                self.dirty = true;
            }
            Action::OpenStaged { path } => {
                if path.is_dir() {
                    self.apply_one(ctx, Action::Navigate { leaf: self.active_leaf, path });
                } else {
                    let _ = open::that(&path);
                }
            }
            Action::SetSettingsSection(idx) => {
                self.settings_section = idx.min(crate::ui::INTERNAL_SECTION_COUNT - 1);
                self.press.settings_page_scroll = 0.0;
                // 从搜索结果点某一行跳过来时，搜索串必须一起清掉：留着它的话
                // 页面下一帧又会被渲染成「搜索结果」，看起来像跳到了一个空页。
                // 清空后 `searching` 变 false，分区内容正常铺开。
                crate::ui::clear_settings_search(ctx);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::OpenWithCurrent { leaf } => {
                let path = self.press.context_path.clone().or_else(|| {
                    self.tree.pane(leaf).and_then(|p| p.tab().view
                        .selected_entries().first().map(|e| e.path.clone()))
                });
                if let Some(p) = path.filter(|p| p.is_file()) {
                    self.apply_one(ctx, Action::OpenWith { path: p });
                }
            }
            Action::OpenWith { path } => {
                self.open_with = Some(crate::openwith::Dialog::new(path));
                self.dirty = true;
            }
            Action::OpenWithClose => { self.open_with = None; }
            Action::OpenWithPick(i) => {
                if let Some(d) = self.open_with.as_mut() {
                    d.selected = i.min(d.choices.len().saturating_sub(1));
                }
            }
            Action::OpenWithToggleAlways => {
                if let Some(d) = self.open_with.as_mut() { d.always = !d.always; }
            }
            Action::OpenWithBrowse => {
                // No OS common dialog: use the ZenFile picker for every
                // "browse for an application" request.
                // 旧实现在这里同步 `pick_sync`（`while … sleep(40ms)`，最长
                // 600 s）→ UI 线程不返回、主窗口「(未响应)」、选择器也拿不到
                // 前台焦点。现在只发起请求，结果由 `poll_ui_picks` 取回并落进
                // `open_with` 的候选列表。
                self.start_ui_pick(PickSlot::OpenWith);
            }
            Action::OpenWithConfirm => {
                if let Some(d) = self.open_with.take() {
                    if let Some(c) = d.chosen() {
                        let exe = c.exe.clone();
                        let path = d.path.clone();
                        if d.always {
                            self.default_apps.insert(
                                crate::openwith::ext_key(&path), exe.clone());
                            self.dirty = true;
                        }
                        let _ = std::thread::Builder::new()
                            .name("zenfile-open-with".into())
                            .stack_size(256 * 1024)
                            .spawn(move || { let _ = crate::openwith::launch(&exe, &path); });
                    }
                }
            }
            Action::HideOperationWindow { id } => {
                self.hidden_op_windows.insert(id);
            }
            Action::OpenInReader { path } => {
                if self.reader_active() {
                    let leaf = self.active_leaf;
                    self.apply_one(ctx, Action::Navigate {
                        leaf, path: reader_root(&path) });
                } else { spawn_external_open(path); }
            }
            Action::SetReaderEncoding(enc) => {
                self.reader_enc = enc;
                if let Some(src) = self.active_tab()
                    .and_then(|t| reader_source(&t.path)) {
                    self.load_reader_doc(&src);
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ToggleReaderView => {
                self.apply_one(ctx, Action::SetReaderView(
                    if self.reader_view == 0 { 1 } else { 0 }));
            }
            Action::SetReaderFont(f) => {
                self.reader_font = f.clamp(11.0, 28.0);
                self.dirty = true;
            }
            Action::SetReaderView(v) => {
                // 只有两个预览模式：0 排版、1 源码（源码本身即可直接编辑）。
                if v == 0 {
                    self.flush_reader_edit(ctx, true);
                    self.reader_edit = None;
                    self.reader_view = 0;
                    if let Some(src) = self.active_tab()
                        .and_then(|t| reader_source(&t.path)) {
                        self.load_reader_doc(&src);
                    }
                } else {
                    self.reader_view = 1;
                    if self.reader_edit.is_none() {
                        if let Some(doc) = self.reader_doc.clone() {
                            self.reader_edit = Some(ReaderEdit::new(&doc));
                        }
                    }
                }
                self.reader_inline = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetReaderEdit(on) => {
                self.apply_one(ctx, Action::SetReaderView(if on { 1 } else { 0 }));
            }
            Action::ReaderSaveNow => {
                self.flush_reader_edit(ctx, true);
                self.dirty = true;
            }
            Action::ReaderInsert(text) => {
                self.ensure_reader_edit();
                if let Some(e) = self.reader_edit.as_mut() { e.insert(&text, None); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderWrap { before, after } => {
                self.ensure_reader_edit();
                if let Some(e) = self.reader_edit.as_mut() { e.wrap(&before, &after); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderSelectAll => {
                self.ensure_reader_edit();
                if let Some(e) = self.reader_edit.as_mut() {
                    let n = e.text.chars().count();
                    e.caret = (0, n);
                    e.sync_caret = true;
                }
                ctx.request_repaint();
            }
            Action::SetReaderImagePicker(on) => {
                self.reader_image_picker = on;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetReaderTab(t) => {
                self.reader_tab = t.min(3);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetReaderAutoSave(on) => {
                self.plugin_registry.set_setting_value(
                    "zenfile.reader", "auto_save", if on { "1" } else { "0" });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderExport(fmt) => {
                let Some(doc) = self.reader_doc.clone() else { return; };
                let text = self.reader_edit.as_ref()
                    .map(|e| e.text.clone()).unwrap_or_else(|| doc.text.clone());
                let stem = doc.path.file_stem()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "document".into());
                let ext = match fmt.as_str() {
                    "pdf" => "pdf", "html" => "html", "txt" => "txt", _ => "md",
                };
                let dir = doc.path.parent()
                    .map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
                let mut out = dir.join(format!("{stem}.{ext}"));
                // 导出到同格式时不能覆盖原文件（例如 .md -> .md）。
                if out == doc.path {
                    out = dir.join(format!("{stem}_export.{ext}"));
                }
                let result = crate::loader::reader_export(&text, &fmt, &out, &dir);
                self.reader_export_status = Some(match result {
                    Ok(n) => (true, format!("已导出 {} ({n} B)",
                        out.file_name().unwrap_or_default().to_string_lossy())),
                    Err(e) => (false, e),
                });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::StartReaderInline { block, ln, text } => {
                self.reader_inline = Some((block, ln, text, true));
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderInlineChange(text) => {
                let (idx, ln) = match self.reader_inline.as_ref() {
                    Some((i, l, _, _)) => (*i, *l),
                    None => return,
                };
                let Some(doc) = self.reader_doc.as_mut() else { return; };
                let mut lines: Vec<String> = doc.text.split('\n')
                    .map(|v| v.to_owned()).collect();
                let end = doc.blocks.get(idx + 1)
                    .and_then(|q| q.get("ln")).and_then(|v| v.as_u64())
                    .map(|n| (n as usize).min(lines.len()))
                    .unwrap_or(lines.len());
                let lo = ln.min(lines.len());
                let hi = end.max(lo).min(lines.len());
                let replacement: Vec<String> = text.split('\n')
                    .map(|v| v.to_owned()).collect();
                lines.splice(lo..hi, replacement);
                doc.text = lines.join("\n");
                // 实时保存：不重排 blocks，避免编辑过程中块索引漂移。
                let _ = crate::loader::reader_save(&doc.path, &doc.text, &doc.enc);
                if let Some(e) = self.reader_edit.as_mut() {
                    e.text = doc.text.clone();
                    e.state = SaveState::Saved;
                    e.saved_at = Some(Instant::now());
                }
                if let Some(x) = self.reader_inline.as_mut() { x.2 = text; }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CancelReaderInline => {
                self.reader_inline = None;
                // 草稿已实时写盘；退出时重新解析块结构保持一致。
                if let Some(src) = self.active_tab()
                    .and_then(|t| reader_source(&t.path)) {
                    self.load_reader_doc(&src);
                }
                ctx.request_repaint();
            }
            Action::ApplyReaderInline(new_text) => {
                let Some((idx, ln, _, _)) = self.reader_inline.take() else { return; };
                let Some(doc) = self.reader_doc.as_mut() else { return; };
                let mut lines: Vec<String> = doc.text.split('\n')
                    .map(|s| s.to_owned()).collect();
                let end = doc.blocks.get(idx + 1)
                    .and_then(|b| b.get("ln")).and_then(|v| v.as_u64())
                    .map(|n| (n as usize).min(lines.len()))
                    .unwrap_or(lines.len());
                let lo = ln.min(lines.len());
                let hi = end.max(lo).min(lines.len());
                let replacement: Vec<String> = new_text.split('\n')
                    .map(|s| s.to_owned()).collect();
                lines.splice(lo..hi, replacement);
                doc.text = lines.join("\n");
                doc.blocks = if doc.kind == "markdown" {
                    crate::loader::reader_blocks(&doc.text)
                } else { Vec::new() };
                let _ = crate::loader::reader_save(&doc.path, &doc.text, &doc.enc);
                if let Some(e) = self.reader_edit.as_mut() {
                    e.text = doc.text.clone();
                    e.state = SaveState::Saved;
                    e.saved_at = Some(Instant::now());
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderClipboard(op) => {
                self.ensure_reader_edit();
                let Some(e) = self.reader_edit.as_mut() else { return; };
                let (a, b) = if e.caret.0 <= e.caret.1 {
                    (e.caret.0, e.caret.1)
                } else { (e.caret.1, e.caret.0) };
                let chars: Vec<char> = e.text.chars().collect();
                let (a, b) = (a.min(chars.len()), b.min(chars.len()));
                match op {
                    0 | 1 => {
                        let picked: String = chars[a..b].iter().collect();
                        if !picked.is_empty() {
                            ctx.copy_text(picked.clone());
                            if op == 1 { e.text = chars[..a].iter()
                                .chain(chars[b..].iter()).collect();
                                e.caret = (a, a); e.sync_caret = true; e.mark_dirty(); }
                        }
                    }
                    _ => {
                        let pasted = {
                            #[cfg(target_os = "windows")]
                            { arboard::Clipboard::new().ok()
                                .and_then(|mut c| c.get_text().ok()).unwrap_or_default() }
                            #[cfg(not(target_os = "windows"))]
                            { String::new() }
                        };
                        if !pasted.is_empty() { e.insert(&pasted, None); }
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::TogglePluginEnabled(id) => {
                if !self.plugin_disabled.remove(&id) {
                    self.plugin_disabled.insert(id);
                }
                self.reload_plugins();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleAiPanel => {
                // 配置从插件设置读回；改了之后 dirty 会触发写回。
                let (providers, active) = crate::ai::settings(&self.plugin_registry);
                self.ai.providers = providers;
                self.ai.active = active;
                self.ai.allow_ops = crate::ai::settings_allow_ops(&self.plugin_registry);
                self.ai.toggle();
                ctx.request_repaint();
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            Action::OpenUrl(url) => match url_target(&url) {
                UrlTarget::Settings => self.apply_one(ctx, Action::OpenSettings),
                UrlTarget::System => { let _ = open::that(&url); }
                UrlTarget::Rejected => {}
            },
            Action::RunAiOp(op) => self.run_ai_op(ctx, op),
            Action::PickAiAttachments => {
                for p in crate::ai::pick_attachments() {
                    self.ai.attach(p);
                }
                ctx.request_repaint();
            }
            Action::UninstallPlugin(id) => {
                if self.plugin_detail.as_deref() == Some(id.as_str()) {
                    self.plugin_detail = None;
                }
                self.plugin_uninstalled.insert(id);
                self.reload_plugins();
                self.flush_state();
            }
            Action::RestorePlugin(id) => {
                self.plugin_uninstalled.remove(&id);
                self.reload_plugins();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ShowFolderVerbConfirm => {
                self.confirm = Some(ConfirmKind::FolderOpenVerb);
                ctx.request_repaint();
            }
            Action::SetFolderOpenMode(mode) => {
                // 从风险确认卡片点「仍要启用」进来：先把卡片收掉。
                if matches!(self.confirm, Some(ConfirmKind::FolderOpenVerb)) {
                    self.confirm = None;
                }
                let old_mask = self.shell_mask;
                let old_mode = self.cfg.folder_open_mode;
                let mode = mode.min(3);
                // 模式位 8-9 与 bit0 一起维护，mask 是注册表侧的唯一真相。
                self.shell_mask = crate::loader::with_folder_mode(self.shell_mask, mode);
                self.cfg.folder_open_mode = mode;
                if !self.apply_shell_now() {
                    self.shell_mask = old_mask;
                    self.cfg.folder_open_mode = old_mode;
                }
                // 模式 3 的实现在代理里：把模式同步给代理配置并确保它在跑。
                self.sync_win_e_agent_config();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleShellBit(i) => {
                // bit0 是「接管文件夹打开」的三态开关，必须走下拉菜单与
                // 模式位，不能简单异或——否则会留下 bit0 开、模式位为 0 的
                // 半状态（虽然会被当成默认动词，但 UI 与下拉会对不上）。
                if i == 0 {
                    let cur = self.cfg.folder_open_mode;
                    let next = if cur == 0 { 1 } else { 0 };
                    self.apply_one(ctx, Action::SetFolderOpenMode(next));
                    return;
                }
                let (old_mask, old_assoc) = (self.shell_mask, self.shell_assoc);
                // 1..7 = 接管位（含系统文件选择框、Win+E、打开文件夹），
                // 8..12 = 文件打开方式分组。
                if i < 8 { self.shell_mask ^= 1u32 << i; }
                else if i < 13 { self.shell_assoc ^= 1u32 << (i - 8); }
                // 开关即生效：不写入注册表就会「重启后看着是开的、实际没接管」。
                if !self.apply_shell_now() {
                    self.shell_mask = old_mask;
                    self.shell_assoc = old_assoc;
                }
                self.flush_state();
                ctx.request_repaint();
            }
            a @ (Action::TogglePickHotkey | Action::TogglePickAutoEnter
                 | Action::TogglePickHook) => {
                let mut c = crate::pickagent::load_config();
                match a {
                    Action::TogglePickHotkey => c.enable_hotkey = !c.enable_hotkey,
                    Action::TogglePickAutoEnter => c.auto_enter = !c.auto_enter,
                    Action::TogglePickHook => c.enable_hook = !c.enable_hook,
                    _ => unreachable!(),
                }
                let _ = crate::pickagent::save_config(&c);
                if self.shell_mask & 16 == 0 {
                    self.shell_feedback = Some((false,
                        "请先打开「文件选择接管」总开关".into()));
                }
                ctx.request_repaint();
            }
            Action::SetShellIcons(v) => {
                let old = self.shell_icons;
                self.shell_icons = v.min(2);
                if !self.apply_shell_now() { self.shell_icons = old; }
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ApplyShellIntegration => {
                let _ = self.apply_shell_now();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::RestoreShellIntegration => {
                self.shell_feedback = Some(match crate::loader::shellint_restore() {
                    Ok(()) => {
                        self.shell_mask = 0;
                        self.shell_assoc = 0;
                        self.shell_icons = 0;
                        self.shell_applied = 0;
                        self.shell_pending = false;
                        (true, "已全部还原系统默认".to_owned())
                    }
                    Err(e) => (false, e),
                });
                self.flush_state();
                ctx.request_repaint();
            }
            Action::SetPluginSubPage(idx) => {
                self.plugin_subpage = idx.min(1);
                self.plugin_detail = None;
                self.press.settings_page_scroll = 0.0;
                self.dirty = true;
            }
            Action::SetPluginDetail(id) => {
                self.plugin_detail = id;
                // 独立整页每次从顶部开始，不继承列表的滚动位置。
                self.press.settings_page_scroll = 0.0;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ToggleSystem => {
                self.show_system = !self.show_system;
                self.dirty = true;
            }
            Action::ToggleVisualHidden => {
                self.cfg.visual_hidden = !self.cfg.visual_hidden;
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleVisualSystem => {
                self.cfg.visual_system = !self.cfg.visual_system;
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleVisualNtfs => {
                self.cfg.visual_ntfs = !self.cfg.visual_ntfs;
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleArchiveFlat => {
                self.archive_flat = !self.archive_flat;
                let info = self.active_tab()
                    .and_then(|t| archive_source(&t.path));
                if let Some((src, inner)) = info {
                    let leaf = self.active_leaf;
                    // 切换视图必须先清空旧条目，否则 push_batch 会把上一层的
                    // 内容追加在后面，平铺视图里就会出现两套混排的行。
                    if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                        t.view.begin_load(u64::MAX);
                    }
                    self.load_archive_view(leaf, &src, &inner);
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CopyText(text) => {
                ctx.copy_text(text.clone());
                self.press.copied_flash = Some((format!("已复制：{text}"), Instant::now()));
            }
            Action::SetIndexMode(on) => {
                let want = on && self.index_plugin_enabled();
                if want != self.index_mode {
                    self.index_mode = want;
                    let leaf = self.active_leaf;
                    self.spawn_recursive(leaf);
                    self.reindex_dirty();
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RebuildIndex => {
                let _ = crate::loader::index_rebuild();
                self.index_build_at = Instant::now();
                self.refresh_index_status();
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
                ctx.request_repaint();
            }
            Action::ClearIndex => {
                // 不在 UI 线程里清空（旧实现会在这里无限等插件锁 → 主窗口
                // 永久「未响应」）。只置「进行中」并起工作线程，界面立刻显示
                // 「正在清空…」，结果由 `poll_index_ops` 每帧非阻塞取回。
                self.start_index_clear();
                ctx.request_repaint();
            }
            Action::ClearCaches => {
                self.icons.clear();
                // Explicit "clear caches" is the one place the on-disk
                // thumbnail store should go too; icon changes only need the
                // in-memory textures dropped.
                self.thumbs.clear_all();
                self.prop_thumbs.clear_all();
                self.previews.clear();
                self.dirty = true;
            }
            Action::UnloadIdlePlugins => {
                self.plugin_registry.unload_idle();
                self.dirty = true;
            }
            Action::ShellTakeover(on) => {
                // 注册表写入是同步的 Win32 调用，但只在用户点按钮时发生一次，
                // 不值得为它开线程。结果通过 Toast 反馈，失败原因写进
                // shell.log（GUI 子系统没有控制台）。
                #[cfg(all(windows, feature = "shell"))]
                {
                    let result = if on {
                        std::env::current_exe()
                            .map_err(|e| format!("{e}"))
                            .and_then(|exe| crate::shellmode::registry::apply(&exe))
                            .map(|()| "已接管登录外壳，下次登录生效".to_string())
                    } else {
                        crate::shellmode::registry::restore()
                            .map(|()| "已还原登录外壳".to_string())
                    };
                    match result {
                        Ok(msg) => crate::notify::push(msg, false),
                        Err(e) => {
                            crate::shellmode::guard::log(&format!("registry takeover failed: {e}"));
                            crate::notify::push(format!("登录外壳操作失败：{e}"), true);
                        }
                    }
                }
                #[cfg(not(all(windows, feature = "shell")))]
                {
                    let _ = on;
                }
                self.dirty = true;
            }
            Action::ShellHost(on) => {
                #[cfg(all(windows, feature = "shell"))]
                {
                    let result = if on {
                        crate::shellmode::guard::spawn_host()
                            .map(|pid| format!("已启动外壳宿主（pid {pid}）"))
                    } else {
                        crate::shellmode::guard::request_stop()
                            .map(|()| "已请求停止外壳，系统任务栏将恢复".to_owned())
                    };
                    match result {
                        Ok(msg) => crate::notify::push(msg, false),
                        Err(e) => {
                            crate::shellmode::guard::log(&format!("shell host control failed: {e}"));
                            crate::notify::push(format!("外壳控制失败：{e}"), true);
                        }
                    }
                }
                #[cfg(not(all(windows, feature = "shell")))]
                {
                    let _ = on;
                }
                self.dirty = true;
            }
            Action::SetTaskbarDensity(compact) => {
                #[cfg(all(windows, feature = "shell"))]
                match crate::shellmode::set_density_compact(compact) {
                    Ok(()) => crate::notify::push(
                        if compact { "任务栏已设为紧凑".into() } else { "任务栏已设为标准".into() },
                        false),
                    Err(e) => crate::notify::push(format!("任务栏密度设置失败：{e}"), true),
                }
                #[cfg(not(all(windows, feature = "shell")))]
                { let _ = compact; }
                self.dirty = true;
            }
            Action::SetTaskbarIconSpacing(tight) => {
                #[cfg(all(windows, feature = "shell"))]
                match crate::shellmode::set_icon_spacing_tight(tight) {
                    Ok(()) => crate::notify::push(
                        if tight { "任务栏图标间距已设为紧".into() } else { "任务栏图标间距已设为标准".into() },
                        false),
                    Err(e) => crate::notify::push(format!("任务栏图标间距设置失败：{e}"), true),
                }
                #[cfg(not(all(windows, feature = "shell")))]
                { let _ = tight; }
                self.dirty = true;
            }
            Action::OpenPreview(path) => {
                let entry = self.active_tab().and_then(|t| {
                    if t.view.selection.contains(&path) {
                        t.view.entries.iter().find(|e| e.path == path).cloned()
                    } else { None }
                }).or_else(|| {
                    self.active_tab().and_then(|t| {
                        t.view.entries.iter().find(|e| e.path == path).cloned()
                    })
                });
                if let Some(entry) = entry {
                    self.preview = Some(crate::ui::PreviewState {
                        entry, born: std::time::Instant::now(), closing: None,
                    });
                }
                self.dirty = true;
            }
            Action::ClosePreview => {
                // 不是立刻消失：先进入淡出，播完由 update 里的定时回收真正移除。
                if let Some(p) = self.preview.as_mut() {
                    if p.closing.is_none() { p.closing = Some(std::time::Instant::now()); }
                }
                self.dirty = true;
            }
            Action::SetPreviewKey(code) => {
                self.cfg.preview_key = code;
                self.preview_capture = false;
                self.dirty = true;
            }
            Action::CapturePreviewKey(on) => { self.preview_capture = on; self.dirty = true; }
            Action::ToggleHoverPreview => {
                self.cfg.hover_preview = !self.cfg.hover_preview;
                self.dirty = true;
            }
            Action::ToggleDialogBar => {
                // 老动作保留：等价于在 1 / 0 之间切换。
                self.cfg.dialog_mode = if self.cfg.dialog_mode == 0 { 1 } else { 0 };
                self.dirty = true;
            }
            Action::SetDialogMode(mode) => {
                self.cfg.dialog_mode = mode.min(2);
                sync_dialog_hook(self);
                self.dirty = true;
            }
            Action::AddInjectDir => {
                if let Some(dir) = crate::inject::choose_folder() {
                    if !self.inject_dirs.iter().any(|p| p == &dir) {
                        self.inject_dirs.push(dir);
                        rescan_inject(self);
                        self.dirty = true;
                    }
                }
            }
            Action::RemoveInjectDir(i) => {
                if i < self.inject_dirs.len() { self.inject_dirs.remove(i); }
                rescan_inject(self);
                self.dirty = true;
            }
            Action::InjectNow => { sync_dialog_hook(self); self.dirty = true; }
            Action::ToggleDialogBarConfirm => {
                self.cfg.dialog_bar_confirm = !self.cfg.dialog_bar_confirm;
                self.dirty = true;
            }
            Action::SetHoverDelay(ms) => {
                self.cfg.hover_delay_ms = ms.clamp(200, 3000);
                self.dirty = true;
            }
            Action::SetRenameClickDelay(ms) => {
                self.cfg.rename_click_ms = clamp_rename_click_ms(ms);
                self.dirty = true;
            }
            Action::ToggleFastRecycle => {
                self.cfg.fast_recycle = !self.cfg.fast_recycle;
                crate::fast_recycle::set_enabled(self.cfg.fast_recycle);
                self.dirty = true;
            }
            Action::OpenRecovery => {
                #[cfg(feature = "plugins")]
                {
                    self.settings_section = crate::ui::SEC_PLUGINS;
                    self.plugin_subpage = 0;
                    self.plugin_detail = Some("zenfile.recovery".into());
                    self.apply_one(ctx, Action::OpenSettings);
                    ctx.request_repaint();
                }
                #[cfg(not(feature = "plugins"))]
                {
                    self.ops.push_msg("精简版不含「已删除文件恢复」插件".into(), true);
                }
            }
            Action::RecoveryScan { drive } => {
                if !crate::loader::recovery_available() {
                    self.recovery.notice = "恢复插件未安装或 DLL 版本过旧".into();
                    ctx.request_repaint();
                    return;
                }
                if self.recovery.scanning { return; }
                self.recovery.scanning = true;
                self.recovery.rows.clear();
                self.recovery.error.clear();
                self.recovery.notice = format!("正在只读扫描 {drive}: 的空闲 MFT 记录…");
                let (tx, rx) = std::sync::mpsc::channel();
                self.recovery_rx = Some(rx);
                let spawned = std::thread::Builder::new()
                    .name("zf-recovery-scan".into()).stack_size(256 * 1024)
                    .spawn(move || {
                        let json = crate::loader::recovery_scan(drive).unwrap_or_else(|| {
                            r#"{"rows":[],"scanned":0,"truncated":false,"error":"恢复插件没有返回数据"}"#.into()
                        });
                        let _ = tx.send((0u8, json));
                    });
                if spawned.is_err() {
                    self.recovery.scanning = false;
                    self.recovery_rx = None;
                    self.recovery.notice = "无法启动扫描线程".into();
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            Action::RecoveryRestore { id, dest } => {
                if !crate::loader::recovery_available() {
                    self.recovery.notice = "恢复插件未安装或 DLL 版本过旧".into();
                    ctx.request_repaint();
                    return;
                }
                if self.recovery.scanning { return; }
                self.recovery.scanning = true;
                self.recovery.notice = "正在按数据运行表恢复文件…".into();
                let (tx, rx) = std::sync::mpsc::channel();
                self.recovery_rx = Some(rx);
                let spawned = std::thread::Builder::new()
                    .name("zf-recovery-restore".into()).stack_size(256 * 1024)
                    .spawn(move || {
                        let json = crate::loader::recovery_restore(&id, &dest).unwrap_or_else(|| {
                            r#"{"ok":false,"path":"","bytes":0,"error":"恢复插件没有返回数据"}"#.into()
                        });
                        let _ = tx.send((1u8, json));
                    });
                if spawned.is_err() {
                    self.recovery.scanning = false;
                    self.recovery_rx = None;
                    self.recovery.notice = "无法启动恢复线程".into();
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            // 设置 ·「曲线」页的三个动作：只改 `cfg.op_chart`，随后走和其它
            // 设置开关完全相同的 `dirty` 持久化路径（不再造第二套保存时机）。
            Action::ToggleOpChartSeries { series } => {
                self.dirty |= opchart_toggle(&mut self.cfg.op_chart, series);
                ctx.request_repaint();
            }
            Action::CycleOpChartColor { series } => {
                self.dirty |= opchart_cycle_color(&mut self.cfg.op_chart, series);
                // 换色是 0.18s 渐变，需要连续重绘把过渡画完。
                ctx.request_repaint();
            }
            Action::ResetOpChart => {
                self.dirty |= opchart_reset(&mut self.cfg.op_chart);
                ctx.request_repaint();
            }
            Action::ToggleRestoreUpScroll => {
                self.cfg.restore_up_scroll = !self.cfg.restore_up_scroll;
                self.flush_state();
            }
            Action::ToggleRestoreUpSelection => {
                self.cfg.restore_up_selection = !self.cfg.restore_up_selection;
                self.flush_state();
            }
            Action::SetMenuBackdrop(m) => {
                self.cfg.menu_backdrop = m.min(1);
                // 切到自研模式：立刻清掉系统 DWM 背板，下一帧起 clear_color 转为不透明。
                if self.cfg.menu_backdrop == 1 && self.hwnd != 0 {
                    let build = self.backdrop.caps().build;
                    let _ = crate::sysbackdrop::apply(
                        self.hwnd, crate::sysbackdrop::Kind::None, build, self.theme.dark);
                    self.sys_backdrop = None;
                    self.sys_backdrop_ok = false;
                }
                self.dirty = true;
            }
            Action::SetMenuWindow(m) => {
                self.cfg.menu_window = m.min(1);
                self.dirty = true;
            }
            Action::SetMenuMaxHeight(pct) => {
                self.cfg.menu_max_height = pct.clamp(35, 85);
                self.dirty = true;
            }
            Action::ToggleMenuItem(menu, key) => {
                self.menu_cfg.toggle(&menu, &key);
                self.dirty = true;
            }
            Action::MoveMenuItem(menu, key, delta) => {
                self.menu_cfg.nudge(&menu, &key, delta);
                self.dirty = true;
            }
            Action::MoveMenuItemTo(menu, key, to) => {
                self.menu_cfg.move_to(&menu, &key, to);
                self.dirty = true;
            }
            Action::ResetMenuItem(menu) => {
                self.menu_cfg.reset(&menu);
                self.dirty = true;
            }
            Action::SetMaxConcurrency(n) => {
                self.max_concurrency = n.clamp(1, 8);
                self.ops.set_concurrency(self.max_concurrency);
                // 并发路数变化会改变单 job 的线程上限，立即收紧已有策略。
                self.ops.set_policy(self.copy_policy);
                self.dirty = true;
            }
            Action::SetCopyPolicy(policy) => {
                use zenfile_core::model::CopyPolicy;
                self.copy_policy = match policy {
                    CopyPolicy::Multi(_) => CopyPolicy::Multi(
                        self.copy_threads.min(crate::ops::effective_thread_limit(self.max_concurrency)) as u8),
                    p => p,
                };
                self.ops.set_policy(self.copy_policy);
                self.dirty = true;
            }
            Action::SetCopyThreads(n) => {
                use zenfile_core::model::CopyPolicy;
                let limit = crate::ops::effective_thread_limit(self.max_concurrency);
                self.copy_threads = n.clamp(1, limit);
                self.copy_policy = CopyPolicy::Multi(self.copy_threads as u8);
                self.ops.set_policy(self.copy_policy);
                self.dirty = true;
            }
            Action::SetOperationPolicy { id, policy } => {
                if let Some(p) = self.ops.active().iter().find(|p| p.id == id) {
                    if let Ok(mut g) = p.policy.lock() { *g = policy; }
                    if let Ok(mut g) = p.auto_candidate.lock() { *g = None; }
                }
            }
            Action::RevealFolder(path) => {
                let p = path.clone();
                let _ = std::thread::Builder::new().name("zenfile-reveal".into())
                    .stack_size(256 * 1024)
                    .spawn(move || { let _ = open::that(&p); });
            }
            Action::ToggleFavorite(path) => {
                // 同一个入口负责收藏与取消：点在已收藏项上就是移除。
                if let Some(i) = self.favorites.iter().position(|p| p == &path) {
                    self.favorites.remove(i);
                } else {
                    self.favorites.insert(0, path);
                    // 收藏区是导航窗格，不是文件柜；超出可见范围就没有意义。
                    self.favorites.truncate(FAVORITE_CAP);
                }
                self.dirty = true;
            }
            Action::JumpToShortcut(path) => {
                if let Some(dir) = crate::shortcut::reveal_folder(&path) {
                    self.apply_one(ctx, Action::Navigate { leaf: self.active_leaf, path: dir });
                }
            }
            Action::OpenInExplorer { path } => {
                let p = path.clone();
                let _ = std::thread::Builder::new().name("zenfile-explorer".into())
                    .stack_size(256 * 1024)
                    .spawn(move || { open_in_explorer(&p); });
            }
            Action::SetPluginSetting { plugin, key, value } => {
                if plugin == "zenfile.recovery" {
                    crate::loader::recovery_set(&key, &value);
                }
                if plugin == "zenfile.index" {
                }
                // 设置页「索引」分区的按钮需要弹系统选择器、或直接驱动 DLL 的
                // 扫描控制，这类活只能在宿主侧做。它们复用同一个动作通道，用
                // `__index/` 前缀与真正的设置项区分：带前缀的**不**写进插件
                // 设置、**不**下发给 DLL，也不参与持久化。
                if plugin == "zenfile.index" {
                    if let Some(op) = key.strip_prefix("__index/") {
                        self.index_command(op, &value);
                        self.flush_state();
                        ctx.request_repaint();
                        return;
                    }
                }
                // 索引设置必须即时下发给 DLL；结构性变更自动重建索引。
                if plugin == "zenfile.index" {
                    crate::loader::index_set(&key, &value);
                    let structural = matches!(key.as_str(),
                        "roots" | "max_depth" | "exclude_dirs" | "include_hidden"
                        | "index_dirs" | "max_entries"
                        // 设备类型开关会改变自动发现的盘符集合，必须重建；
                        // 否则 UI 显示已改但索引范围仍旧，属于「设置不生效」。
                        | "include_removable" | "include_optical" | "include_network");
                    // `enabled` 要看**新**值：`set_setting` 还没执行，`plugin_str`
                    // 拿到的是旧值，用它判断「刚被关掉」会反过来重建一次。
                    let on = if key == "enabled" {
                        value != "0"
                    } else {
                        self.plugin_str("zenfile.index", "enabled", "1") != "0"
                    };
                    if key == "enabled" {
                        // 启用/停用都算「门控刚被用户动过」：空闲起点从现在算，
                        // 重新启用后的第一次 tick 不会因为旧时间戳立刻全盘重建。
                        self.reset_index_idle();
                    }
                    if key == "enabled" && !on {
                        crate::loader::index_cancel();
                        self.index_mode = false;
                    } else if (structural || key == "enabled") && on {
                        // 用户亲手打开的开关 / 改的范围：这是**显式**操作，和
                        // 「立即重建」按钮同一类，不走三道门。
                        let _ = crate::loader::index_rebuild();
                        self.index_build_at = Instant::now();
                    }
                    self.refresh_index_status();
                }
                if let Some(id) = key.strip_prefix("__contrib/") {
                    self.plugin_registry.set_contribution(&plugin, id,
                        value == "1" || value == "true");
                } else {
                    PluginHost::set_setting(&mut self.plugin_registry, &plugin, &key, &value);
                    if plugin == "zenfile.archive" && key == "sevenzip_path" {
                        crate::loader::archive_set_sevenzip(&value);
                    }
                }
                // 插件设置 / 贡献开关必须即时落盘，不能被 1.5s 防抖吞掉。
                self.flush_state();
                ctx.request_repaint();
            }
            other => self.apply_one_rest3(ctx, other),
        }
    }
}

/// `OpenUrl` 的落点：外部系统页交给 ShellExecute，ZenFile 自己的 URI 走内部动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UrlTarget { Settings, System, Rejected }

/// 只放行 http(s) 与 `ms-` 系统协议；其余 scheme 一律拒绝，避免借 URI 起任意命令。
fn url_target(url: &str) -> UrlTarget {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once(':') else { return UrlTarget::Rejected };
    let scheme = scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" if rest.starts_with("//") => UrlTarget::System,
        "zenfile" if rest.trim_start_matches('/') == "settings" => UrlTarget::Settings,
        s if s.starts_with("ms-") && s.len() > 3 => UrlTarget::System,
        _ => UrlTarget::Rejected,
    }
}

#[cfg(test)]
mod url_target_tests {
    use super::{url_target, UrlTarget};

    /// 系统设置页必须放行：54 条设置行全靠它。
    #[test]
    fn system_schemes_are_allowed() {
        for url in ["ms-settings:", "ms-settings:display", "ms-clock:", "ms-actioncenter:",
                    "http://example.com", "https://example.com/x?y=1"] {
            assert_eq!(url_target(url), UrlTarget::System, "{url} 必须放行");
        }
    }

    /// ZenFile 自己的 URI 不走 ShellExecute，改派内部动作。
    #[test]
    fn zenfile_uri_is_dispatched_internally() {
        assert_eq!(url_target("zenfile:settings"), UrlTarget::Settings);
        assert_eq!(url_target("zenfile://settings"), UrlTarget::Settings);
        assert_eq!(url_target("zenfile:unknown"), UrlTarget::Rejected);
    }

    /// 未知 scheme 与本地路径全部拒绝，不留任意命令执行的入口。
    #[test]
    fn unknown_schemes_are_rejected() {
        for url in ["file:///C:/Windows/System32/cmd.exe", "javascript:alert(1)",
                    "cmd:/c calc", "shell:startup", "C:/Windows/notepad.exe", "",
                    "https:/example.com", "ms-", "http:example.com"] {
            assert_eq!(url_target(url), UrlTarget::Rejected, "{url} 必须拒绝");
        }
    }
}
