/// 模板图标：只有图标本体，没有色块底。官方标志用品牌色，缺素材才退回首字母。
fn ai_preset_glyph(d: &mut Draw, p: &Painter, pr: &crate::ai::presets::Preset,
                   r: Rect, a: f32) {
    let color = crate::ai::presets::brand_color(pr.id, d.theme.dark)
        .map(|c| ai_tint(c, a))
        .unwrap_or_else(|| ai_tint(d.theme.text_sub, a));
    if let Some(name) = crate::ai::presets::brand_icon(pr.id) {
        if let Some(icon) = MonoIcon::from_key(name) {
            mono_icon(d, p, icon, r, color);
            return;
        }
    }
    let initial: String = pr.name.chars().next().map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    p.text(r.center(), Align2::CENTER_CENTER, initial, body_font(13.0), color);
}

fn ai_message_list(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    if d.ai.messages.is_empty() && !d.ai.busy {
        // 空会话：给一句开场白和三条可点的示例，避免一片空白。
        let cx = area.center().x;
        let ic = egui::pos2(cx, area.top() + 90.0);
        p.circle_filled(ic, 22.0, ai_tint(t.accent, 0.12 * a));
        mono_icon(d, p, MonoIcon::Spark,
                  Rect::from_center_size(ic, egui::vec2(24.0, 24.0)), ai_tint(t.accent, a));
        text(p, egui::pos2(cx, area.top() + 132.0), Align2::CENTER_CENTER,
             "想让我帮你做点什么？", 13.5, ai_tint(t.text, a));
        text(p, egui::pos2(cx, area.top() + 152.0), Align2::CENTER_CENTER,
             "可以问文件、整理文件夹，或让我解释当前目录。", 10.0, ai_tint(t.text_sub, a));
        // 让用户看见模型此刻能读到哪个目录、能否动手改文件。
        if !d.ai.dir_ctx.path.as_os_str().is_empty() {
            let name = d.ai.dir_ctx.path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| d.ai.dir_ctx.path.to_string_lossy().into_owned());
            let cap = if d.ai.allow_ops { "可改文件" } else { "只读" };
            let line = format!("正在读取：{name}（{} 项，{cap}）", d.ai.dir_ctx.entries.len());
            let lw = (p.layout_no_wrap(line.clone(), body_font(9.5), Color32::WHITE).size().x
                + 20.0).min(area.width() - 24.0);
            let lr = Rect::from_min_size(egui::pos2(cx - lw / 2.0, area.top() + 168.0),
                                         egui::vec2(lw, 22.0));
            ai_block(p, lr, 6.0, ai_tint(t.control_bg, a), ai_tint(t.control_border, a));
            p.text(lr.center(), Align2::CENTER_CENTER,
                   ai_clip_text(p, &line, 9.5, lw - 16.0), body_font(9.5),
                   ai_tint(t.text_faint, a));
        }
        let mut y = area.top() + 202.0;
        for (i, s) in ["整理这个文件夹", "批量重命名", "解释选中的文件"].iter().enumerate() {
            let w = (p.layout_no_wrap(s.to_string(), body_font(11.0), Color32::WHITE).size().x
                + 28.0).min(area.width() - 70.0);
            let r = Rect::from_min_size(egui::pos2(cx - w / 2.0, y), egui::vec2(w, 28.0));
            let resp = ui.interact(r, Id::new(("ai-ex", i)), Sense::click());
            let hov = anim::fade(d.ctx, ("ai-ex-h", i), resp.hovered(), anim::HOVER);
            ai_block(p, r, 8.0, ai_tint(anim::mix(t.control_bg, t.control_hover, hov), a),
                     ai_tint(t.control_border, a));
            text(p, r.center(), Align2::CENTER_CENTER, s, 11.0,
                 anim::mix(t.text_sub, t.text, hov));
            if resp.clicked() { d.ai.input = (*s).to_owned(); }
            y += 36.0;
        }
        return;
    }
    let max_w = (area.width() * 0.86).min(320.0);
    let mut heights: Vec<f32> = Vec::with_capacity(d.ai.messages.len());
    let mut total = 0.0;
    for m in &d.ai.messages {
        let g = ai_wrap(p, &m.text, max_w - 22.0, t, m.role);
        let extra = if m.files.is_empty() { 0.0 } else { m.files.len() as f32 * 15.0 + 4.0 };
        let h = g.size().y + 20.0 + extra;
        heights.push(h);
        total += h + 8.0;
    }
    if d.ai.busy { total += 26.0; }
    let max_scroll = (total - area.height()).max(0.0);
    if d.ai.stick { d.ai.scroll = max_scroll; }
    d.ai.scroll = d.ai.scroll.clamp(0.0, max_scroll);
    let over = ui.ctx().input(|i| i.pointer.latest_pos())
        .map(|q| area.contains(q)).unwrap_or(false);
    if over && max_scroll > 0.0 {
        let dy = ui.ctx().input(|i| i.raw_scroll_delta.y);
        if dy.abs() > 0.01 {
            d.ai.scroll = (d.ai.scroll - dy).clamp(0.0, max_scroll);
            d.ai.stick = d.ai.scroll >= max_scroll - 0.5;
        }
    }

    let clip = p.with_clip_rect(area);
    let mut y = area.top() + 6.0 - d.ai.scroll;
    for (i, m) in d.ai.messages.iter().enumerate() {
        let enter = ai_smooth(m.born.elapsed().as_secs_f32() / 0.22);
        let bh = heights[i];
        let w = max_w;
        let mine = m.role == 0;
        let x = if mine { area.right() - w } else { area.left() };
        let br = Rect::from_min_size(
            egui::pos2(x, y + (1.0 - enter) * 10.0), egui::vec2(w, bh));
        let (fill, edge, fg) = match m.role {
            0 => (t.row_selected, t.row_selected, t.text),
            2 => (anim::mix(t.control_bg, t.danger, 0.14), t.danger, t.danger),
            _ => (t.control_bg, t.popup, t.text),
        };
        ai_block(&clip, br, 9.0, ai_tint(fill, a * enter), ai_tint(edge, a * enter));
        let g = ai_wrap(&clip, &m.text, w - 22.0, t, m.role);
        let text_h = g.size().y;
        clip.galley(egui::pos2(br.left() + 11.0, br.top() + 9.0), g,
                    ai_tint(fg, a * enter));
        let mut fy = br.top() + 9.0 + text_h + 4.0;
        for f in &m.files {
            let name = std::path::Path::new(f).file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| f.clone());
            clip.circle_filled(egui::pos2(br.left() + 15.0, fy + 6.0), 2.5,
                               ai_tint(t.accent, a * enter));
            text(&clip, egui::pos2(br.left() + 22.0, fy + 6.0), Align2::LEFT_CENTER,
                 &ai_clip_text(&clip, &name, 9.5, w - 44.0), 9.5,
                 ai_tint(t.text_sub, a * enter));
            fy += 15.0;
        }
        y += bh + 8.0;
    }
    if d.ai.busy {
        let t0 = ui.ctx().input(|i| i.time) as f32;
        for k in 0..3 {
            let ph = t0 * 4.0 - k as f32 * 0.7;
            let dy = (ph.sin() * 2.4).max(0.0);
            clip.circle_filled(
                egui::pos2(area.left() + 10.0 + k as f32 * 12.0, y + 9.0 - dy),
                3.0, ai_tint(t.accent, 0.85 * a));
        }
    }
}

fn ai_smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ai_wrap(p: &Painter, text: &str, max_w: f32, t: crate::theme::Theme, role: u8)
    -> std::sync::Arc<egui::Galley> {
    let color = if role == 2 { t.danger } else { t.text };
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(), body_font(12.5), color, max_w);
    job.wrap.max_rows = 10_000;
    p.layout_job(job)
}

fn ai_input_box(d: &mut Draw, ui: &mut Ui, p: &Painter, outer: Rect, a: f32) {
    let ctx = ui.ctx().clone();
    let t = d.theme;
    // 聚焦时外框浮起一点并亮起描边——和文件列表里选中行浮起同一套语气。
    let focused = ui.ctx().memory(|m| m.focused()).is_some_and(|id| id == egui::Id::new("ai-input"));
    let lift = anim::fade(&ctx, "ai-input-focus", focused, anim::NORMAL);
    let outer = outer.translate(egui::vec2(0.0, -2.0 * lift));
    ai_block(p, outer, AI_RADIUS, ai_tint(t.control_bg, a),
             anim::mix(ai_tint(t.control_border, a), ai_tint(t.accent, a), lift * 0.7));

    let mut top = outer.top() + 8.0;
    // 附件胶囊。
    if !d.ai.attachments.is_empty() {
        let mut x = outer.left() + 8.0;
        let mut remove: Option<usize> = None;
        let names: Vec<String> = d.ai.attachments.iter()
            .map(|at| at.path.file_name().map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| at.path.to_string_lossy().into_owned()))
            .collect();
        for (i, name) in names.iter().enumerate() {
            let name_w = p.layout_no_wrap(name.clone(), body_font(9.5), Color32::WHITE)
                .size().x;
            let w = (name_w + 34.0).min(150.0);
            if x + w > outer.right() - 8.0 { break; }
            let chip = Rect::from_min_size(egui::pos2(x, top), egui::vec2(w, 22.0));
            ai_block(p, chip, 6.0, ai_tint(t.list_bg, a), ai_tint(t.control_border, a));
            text(p, egui::pos2(chip.left() + 8.0, chip.center().y), Align2::LEFT_CENTER,
                 &ai_clip_text(p, name, 9.5, w - 30.0), 9.5, ai_tint(t.text_sub, a));
            let xr = Rect::from_center_size(
                egui::pos2(chip.right() - 10.0, chip.center().y), egui::vec2(14.0, 14.0));
            if ai_icon_btn(d, ui, xr, MonoIcon::Dismiss, ("ai-att-x", i), true, false) {
                remove = Some(i);
            }
            x += w + 6.0;
        }
        if let Some(i) = remove { d.ai.attachments.remove(i); }
        top += 28.0;
    }

    let bar_h = 32.0;
    let bar = Rect::from_min_max(
        egui::pos2(outer.left() + 6.0, outer.bottom() - bar_h - 4.0),
        egui::pos2(outer.right() - 6.0, outer.bottom() - 4.0));
    let te_rect = Rect::from_min_max(
        egui::pos2(outer.left() + 10.0, top),
        egui::pos2(outer.right() - 10.0, bar.top() - 6.0));

    let te_id = Id::new("ai-input");
    let te = egui::TextEdit::multiline(&mut d.ai.input)
        .id(te_id)
        .hint_text("让 ZenFile 助手帮你找文件、整理文件夹…")
        .frame(false)
        .margin(egui::Margin::symmetric(2, 2))
        .text_color(ai_tint(t.text, a))
        .desired_width(te_rect.width())
        .return_key(egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Enter));
    ui.put(te_rect, te);

    // 左下：附件 / 提供商设置。
    let att_r = Rect::from_min_size(bar.min, egui::vec2(28.0, bar.height()));
    if ai_icon_btn(d, ui, att_r, MonoIcon::Add, "ai-attach", true, false) {
        d.ai.want_pick_files = true;
    }
    let cfg_r = Rect::from_min_size(
        egui::pos2(bar.left() + 30.0, bar.top()), egui::vec2(28.0, bar.height()));
    if ai_icon_btn(d, ui, cfg_r, MonoIcon::Settings, "ai-prov-gear", true, false) {
        d.ai.edit_active();
    }
    // 「允许改文件」开关：默认关闭（只读）。打开后模型才能提议新建/改名/删除，
    // 每一次都仍走 ZenFile 自己的队列，并在操作窗口里显示进度。
    let perm = Rect::from_min_size(
        egui::pos2(bar.left() + 62.0, bar.top() + (bar.height() - 18.0) * 0.5),
        egui::vec2(84.0, 18.0));
    let before = d.ai.allow_ops;
    let label = if d.ai.allow_ops { "可改文件" } else { "只读" };
    if ai_switch(d, ui, p, perm, "ai-allow-ops", d.ai.allow_ops, label) {
        d.ai.allow_ops = !d.ai.allow_ops;
        d.ai.dirty = true;
    }
    if d.ai.allow_ops != before { d.ai.dirty = true; }

    // 右下：语音 / 发送。
    let send_r = Rect::from_min_size(
        egui::pos2(bar.right() - 34.0, bar.top() + 1.0),
        egui::vec2(34.0, bar.height() - 2.0));
    let mic_r = Rect::from_min_size(
        egui::pos2(send_r.left() - 32.0, bar.top()), egui::vec2(30.0, bar.height()));

    let can_send = !d.ai.busy
        && (!d.ai.input.trim().is_empty() || !d.ai.attachments.is_empty());
    let sresp = ui.interact(send_r, Id::new("ai-send"), Sense::click());
    let shov = anim::fade(&ctx, "ai-send-h", sresp.hovered() && can_send, anim::HOVER);
    let spress = anim::pressed_scale(&ctx, "ai-send-p",
                                     can_send && sresp.is_pointer_button_down_on());
    // 可发送时按钮从"禁用灰"平滑亮起，而不是一有字就硬变蓝。
    let ready = anim::fade(&ctx, "ai-send-ready", can_send, anim::NORMAL);
    let sr = anim::scale(send_r, spress * (0.94 + 0.06 * ready));
    let fill = anim::mix(t.control_bg, anim::mix(t.accent, Color32::WHITE, shov * 0.14), ready);
    let edge = anim::mix(t.control_border, t.accent, ready);
    let arrow = anim::mix(t.text_faint, t.on_accent, ready);
    ai_block(p, sr, 8.0, ai_tint(fill, a), ai_tint(edge, a));
    mono_icon(d, p, MonoIcon::ArrowUp,
              Rect::from_center_size(sr.center(), egui::vec2(16.0, 16.0)),
              ai_tint(arrow, a));

    // 语音：录音时按钮变红并显示跳动电平。
    let mic = ui.interact(mic_r, Id::new("ai-mic"), Sense::click());
    let mhov = anim::fade(&ctx, "ai-mic-h", mic.hovered(), anim::HOVER);
    if d.ai.voice.recording || mhov > 0.001 {
        let bg = if d.ai.voice.recording { anim::mix(t.control_bg, t.danger, 0.18) }
                 else { anim::mix(t.control_bg, t.control_hover, mhov) };
        p.rect_filled(mic_r, CornerRadius::same(7), ai_tint(bg, a));
    }
    if d.ai.voice.recording {
        let t0 = ctx.input(|i| i.time) as f32;
        for k in 0..3 {
            let ph = t0 * 6.0 - k as f32 * 0.8;
            let hh = 4.0 + (ph.sin() * 0.5 + 0.5) * 9.0;
            let cx = mic_r.center().x - 6.0 + k as f32 * 6.0;
            p.rect_filled(
                Rect::from_center_size(egui::pos2(cx, mic_r.center().y),
                                       egui::vec2(2.5, hh)),
                CornerRadius::same(2), ai_tint(t.danger, a));
        }
    } else {
        mono_icon(d, p, MonoIcon::Mic,
                  Rect::from_center_size(mic_r.center(), egui::vec2(15.0, 15.0)),
                  ai_tint(anim::mix(t.text_sub, t.text, mhov), a));
    }
    if mic.clicked() {
        if d.ai.voice.recording { d.ai.stop_voice(); } else { d.ai.start_voice(); }
    }

    let ctrl_enter = ctx.input(|i| i.events.iter().any(|e| matches!(e,
        egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
        if modifiers.ctrl || modifiers.command)));
    if (sresp.clicked() || ctrl_enter) && can_send {
        let provider = d.ai.active_provider().cloned();
        d.ai.send(provider);
    }

    // 中间：模型胶囊（点击展开提供商/模型/强度/上下文）。
    let pill_w = (bar.width() - 152.0 - 70.0).clamp(80.0, 190.0);
    let pill = Rect::from_min_size(
        egui::pos2(bar.left() + 150.0, bar.top() + 3.0),
        egui::vec2(pill_w, bar.height() - 6.0));
    let title = d.ai.active_provider().map(|pr| pr.short())
        .unwrap_or_else(|| "选择模型".into());
    let presp = ui.interact(pill, Id::new("ai-model-pill"), Sense::click());
    let phov = anim::fade(&ctx, "ai-mp-h", presp.hovered(), anim::HOVER);
    if phov > 0.001 {
        p.rect_filled(pill, CornerRadius::same(7), anim::dim(t.control_hover, phov));
    }
    text(p, egui::pos2(pill.left() + 8.0, pill.center().y), Align2::LEFT_CENTER,
         &ai_clip_text(p, &title, 11.0, pill_w - 30.0), 11.0,
         anim::mix(t.text_sub, t.text, phov));
    // 换了模型/强度时胶囊轻微脉冲一下，提示"这里变了"。
    let tag = format!("{title}|{}", d.ai.active_provider().map(|pr| pr.short()).unwrap_or_default());
    let pop = anim::pulse(&ctx, "ai-pill-pulse", tag, 0.30);
    if pop > 0.02 {
        p.rect_stroke(anim::shift(pill, 0.0, 0.0), CornerRadius::same(7),
                      Stroke::new(1.0_f32, anim::dim(t.accent, pop * 0.55)),
                      egui::StrokeKind::Inside);
    }
    let car = Rect::from_center_size(
        egui::pos2(pill.right() - 10.0, pill.center().y), egui::vec2(10.0, 10.0));
    let dy = anim::fade(&ctx, "ai-mp-caret", presp.hovered(), anim::FAST) * 1.5 - 0.75;
    p.add(egui::Shape::line(vec![
        egui::pos2(car.left(), car.center().y - 2.0 + dy),
        egui::pos2(car.center().x, car.center().y + 2.0 + dy),
        egui::pos2(car.right(), car.center().y - 2.0 + dy),
    ], Stroke::new(1.2_f32, t.text_sub)));
    if presp.clicked() { d.ai.toggle_menu("model"); }

    if d.ai.menu.as_deref() == Some("model") {
        ai_model_popup(d, ui, p, pill, outer);
    }
}

fn ai_model_popup(d: &mut Draw, ui: &mut Ui, p: &Painter, anchor: Rect, input_rect: Rect) {
    let ctx = ui.ctx().clone();
    let t = d.theme;
    let row_h = 26.0;
    let n = d.ai.providers.len();
    let models = d.ai.active_provider().map(|pr| pr.models.len()).unwrap_or(0);
    let model_rows = models.min(4);
    // 高度必须与实际绘制顺序逐项对齐，否则滑块会掉到框外面。
    // 6 顶距 + 18 标题 + N 家提供商 + 30 添加按钮 + 18 分隔标题
    // + 模型行 + 40 思考强度 + 34 上下文 + 20 开关 + 8 底距
    let h = 6.0 + 18.0 + n as f32 * (row_h + 2.0) + 30.0 + 18.0
        + model_rows as f32 * row_h + 40.0 + 34.0 + 20.0 + 8.0;
    let w = anchor.width().clamp(272.0, 320.0);
    // 以输入框上沿为向上展开的天花板：宁可整体上移，也不压住输入框。
    let screen = ctx.screen_rect();
    let ceil = input_rect.top() - 8.0;
    let up_top = anchor.top() - h - 6.0;
    let down_top = anchor.bottom() + 6.0;
    let top = if up_top >= ceil { up_top }
              else if down_top + h <= screen.bottom() - 8.0 { down_top }
              else { (ceil - h).max(screen.top() + 8.0) };
    let drop_rect = Rect::from_min_size(
        egui::pos2(anchor.left().max(screen.left() + 6.0), top),
        egui::vec2(w, h));
    // 入场：从锚点方向上浮 6px（整体位移，内容与底色同步，不会有"框淡字不淡"）。
    let pa = anim::since_change(d.ctx, "ai-popup-in",
                                d.ai.menu.clone().unwrap_or_default(), 0.16);
    let drop_rect = drop_rect.translate(egui::vec2(0.0, (1.0 - pa) * 6.0));
    p.rect_filled(drop_rect.translate(egui::vec2(0.0, 4.0)), CornerRadius::same(9),
                  Color32::from_black_alpha((40.0 * pa) as u8));
    ai_block(p, drop_rect, 9.0, anim::mix(t.surface, t.popup, pa), t.border);
    let mut y = drop_rect.top() + 6.0;
    text(p, egui::pos2(drop_rect.left() + 10.0, y + 5.0), Align2::LEFT_CENTER,
         "提供商", 9.5, t.text_faint);
    y += 18.0;
    let mut pick: Option<String> = None;
    let snapshot: Vec<(String, String, String, bool)> = d.ai.providers.iter()
        .map(|pr| (pr.id.clone(), pr.name.clone(),
                   format!("{} · {}", crate::ai::effort_label(
                               pr.current().map(|m| m.effort.as_str()).unwrap_or("medium")),
                           crate::ai::context_label(
                               pr.current().map(|m| m.context).unwrap_or(0))),
                   d.ai.active.as_deref() == Some(pr.id.as_str())))
        .collect();
    for (i, (pid, pname, hint, on)) in snapshot.iter().enumerate() {
        let rr = Rect::from_min_size(
            egui::pos2(drop_rect.left() + 4.0, y),
            egui::vec2(drop_rect.width() - 8.0, row_h));
        let clicked = ai_row(d, ui, rr, ("ai-prov", i), pname, Some(hint), *on);
        let edit = Rect::from_min_size(
            egui::pos2(rr.right() - 22.0, rr.top()), egui::vec2(20.0, row_h));
        if ai_icon_btn(d, ui, edit, MonoIcon::Rename, ("ai-prov-edit", i), true, false) {
            if let Some(pr) = d.ai.providers.iter().find(|p| &p.id == pid) {
                d.ai.draft = Some(pr.clone());
            }
            d.ai.editing = Some(pid.clone());
            d.ai.edit_step = 1;
            d.ai.modal_closing = false;
            d.ai.close_menu();
        }
        if clicked { pick = Some(pid.clone()); }
        y += row_h + 2.0;
    }
    if let Some(id) = pick { d.ai.active = Some(id); d.ai.dirty = true; d.ai.close_menu(); }
    let add = Rect::from_min_size(
        egui::pos2(drop_rect.left() + 4.0, y), egui::vec2(drop_rect.width() - 8.0, 24.0));
    if ai_small_button(d, ui, add, "ai-popup-add", "＋ 添加提供商", false) {
        d.ai.start_new_provider();
        return;
    }
    y += 30.0;

    if let Some(pr) = d.ai.active_provider().cloned() {
        p.line_segment([egui::pos2(drop_rect.left() + 8.0, y - 4.0),
                        egui::pos2(drop_rect.right() - 8.0, y - 4.0)],
                       Stroke::new(1.0_f32, t.divider));
        text(p, egui::pos2(drop_rect.left() + 10.0, y + 5.0), Align2::LEFT_CENTER,
             &format!("模型（{}）", pr.models.len()), 9.5, t.text_faint);
        y += 18.0;
        let mut choose: Option<String> = None;
        let shown = pr.models.len().min(model_rows);
        for (i, m) in pr.models.iter().enumerate().take(shown) {
            let rr = Rect::from_min_size(
                egui::pos2(drop_rect.left() + 4.0, y),
                egui::vec2(drop_rect.width() - 8.0, row_h));
            let right = if m.note.is_empty() { None } else { Some(m.note.as_str()) };
            if ai_row(d, ui, rr, ("ai-m", i), &m.id, right, m.id == pr.model) {
                choose = Some(m.id.clone());
            }
            y += row_h;
        }
        if let Some(m) = choose {
            if let Some(cur) = d.ai.active_provider_mut() { cur.model = m; }
            d.ai.dirty = true;
        }
        // 当前模型的思考强度 / 上下文：滑块，即时生效。
        let cur = pr.current().cloned();
        if let Some(cur) = cur {
            let full = drop_rect.width() - 20.0;
            // 思考强度
            let sr = Rect::from_min_size(egui::pos2(drop_rect.left() + 10.0, y + 14.0),
                                         egui::vec2(full, 16.0));
            let labels: Vec<&str> = crate::ai::EFFORTS.iter().map(|(_, l)| *l).collect();
            let idx = crate::ai::EFFORTS.iter().position(|(k, _)| *k == cur.effort).unwrap_or(2);
            if let Some(ni) = ai_steps(d, ui, p, sr, ("ai-dp-e", pr.id.clone()), idx, &labels) {
                let e = crate::ai::EFFORTS[ni].0.to_owned();
                if let Some(m) = d.ai.active_provider_mut().and_then(|x| x.model_cfg_mut(&cur.id)) {
                    m.effort = e;
                }
                d.ai.dirty = true;
            }
            y += 40.0;
            // 上下文
            let cr = Rect::from_min_size(egui::pos2(drop_rect.left() + 10.0, y + 14.0),
                                         egui::vec2(full, 16.0));
            let ctxs = crate::ai::CONTEXTS;
            let ci = ctxs.iter().position(|n| *n >= cur.context).unwrap_or(ctxs.len() - 1);
            let frac = if ctxs.len() <= 1 { 0.0 } else { ci as f32 / (ctxs.len() - 1) as f32 };
            if let Some(f) = ai_slider(d, ui, p, cr, ("ai-dp-c", pr.id.clone()), frac,
                                       "上下文", &crate::ai::context_label(cur.context)) {
                let k = (f * (ctxs.len() - 1) as f32).round() as usize;
                let n = ctxs[k.min(ctxs.len() - 1)];
                if let Some(m) = d.ai.active_provider_mut().and_then(|x| x.model_cfg_mut(&cur.id)) {
                    m.context = n;
                }
                d.ai.dirty = true;
            }
            y += 34.0;
            // 能力开关
            let tw = full / 3.0;
            for (i, (lab, on, key)) in [
                ("图片", cur.vision, "v"), ("工具", cur.tools, "t"), ("深思", cur.reasoning, "r"),
            ].iter().enumerate() {
                let r = Rect::from_min_size(egui::pos2(drop_rect.left() + 8.0 + i as f32 * tw, y),
                                            egui::vec2(tw - 4.0, 20.0));
                if ai_switch(d, ui, p, r, ("ai-dp-sw", pr.id.clone(), *key), *on, lab) {
                    if let Some(m) = d.ai.active_provider_mut().and_then(|x| x.model_cfg_mut(&cur.id)) {
                        match *key { "v" => m.vision = !m.vision, "t" => m.tools = !m.tools,
                                     _ => m.reasoning = !m.reasoning }
                    }
                    d.ai.dirty = true;
                }
            }
        }
    }

    if let Some(q) = ctx.input(|i| i.pointer.latest_pos()) {
        if ctx.input(|i| i.pointer.any_click()) && !drop_rect.contains(q) && !anchor.contains(q) {
            d.ai.close_menu();
        }
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { d.ai.close_menu(); }
}

/// 宿主真正消费插件贡献的 UI 扩展点：界面图层、桌面整理栏 / Dock。
/// 贡献点开关由「设置 > 插件 > 扩展点」持久化控制。
fn draw_plugin_fx(d: &mut Draw, ctx: &Context) {
    use zenfile_core::plugins::ExtensionPoint;
    // 没有桌面 Dock 贡献时直接返回，避免每帧白白创建 Foreground 图层 painter。
    let docks = d.plugins.active_contributions(ExtensionPoint::DesktopDock);
    if docks.is_empty() { return; }
    let t = d.theme;
    let screen = ctx.screen_rect();
    let p = ctx.layer_painter(
        egui::LayerId::new(egui::Order::Foreground, Id::new("zf-plugin-fx")));

    {
        let h = 30.0;
        let bar = Rect::from_min_max(
            egui::pos2(screen.left() + 10.0, screen.bottom() - h - 10.0),
            egui::pos2(screen.right() - 10.0, screen.bottom() - 10.0));
        p.rect_filled(bar, CornerRadius::same(7), anim::dim(t.chrome, 0.96));
        p.rect_stroke(bar, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let mut x = bar.left() + 10.0;
        for c in &docks {
            let w = (width(&p, &c.label, 10.5) + 22.0).min(180.0);
            let b = Rect::from_min_size(egui::pos2(x, bar.top() + 4.0),
                                        egui::vec2(w, h - 8.0));
            p.rect_filled(b, CornerRadius::same(5), anim::dim(t.accent, 0.18));
            text(&p, b.center(), Align2::CENTER_CENTER,
                 &fit(&p, &c.label, 10.5, w - 8.0), 10.5, t.text);
            // 原始指针命中，避免 egui 的 clicked() 在轻微位移后被吞掉。
            let hit = d.ctx.input(|i| i.pointer.primary_released()
                && i.pointer.latest_pos().is_some_and(|q| b.contains(q)));
            if hit { emit(d, Action::OpenExtensions); }
            x += w + 8.0;
            if x > bar.right() - 40.0 { break; }
        }
    }
}


// ---------------------------------------------------------------------------
// titlebar / tab strip (Windows Terminal inspired)
// ---------------------------------------------------------------------------

fn draw_titlebar(d: &mut Draw, ui: &Ui, tree: &mut Node, role: u8) {
    // One shared duration for every tab-strip transition. The exit replay used
    // a hardcoded 0.24 s while the entrance used 0.20 s, so a closing ghost
    // was still on screen when its replacement started rising into the slot.
    const TAB_ANIM: f32 = anim::NORMAL;
    let t = d.theme;
    let rect = ui.max_rect();
    let p = ui.painter();
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    // Window brand icon (drag handle doubles as the window icon).
    let brand = Rect::from_min_size(egui::pos2(rect.left() + 10.0, rect.top() + 10.0), egui::vec2(20.0, 20.0));
    paint_icon(d, p, ColorIcon::Folder, brand);
    // The brand tile is a PERMANENT drag handle. The empty-titlebar drag area
    // below shrinks to a few pixels once the tab strip fills up, and does not
    // exist at all on a split title bar whose upper row has no tabs.
    let br = ui.interact(brand, ui.id().with("brand"), Sense::click());
    let brand_moved = d.ctx.input(|i| {
        i.pointer.press_origin().zip(i.pointer.latest_pos())
            .map(|(o, q)| o.distance(q) > 4.0).unwrap_or(false)
    });
    if released_r(d, &br) && !brand_moved { emit(d, Action::OpenSettings); }

    // Two title-bar bricks are ONE double-row title bar: the upper row owns
    // the window controls, the lower row owns the tabs. A single brick shows
    // both together exactly as before.
    let show_tabs = role != 1;
    let show_win = role != 2;
    let win_start = rect.right() - if show_win { WINBTN_W * 3.0 } else { 12.0 };
    if role == 1 {
        text(p, egui::pos2(rect.left() + 38.0, rect.center().y),
             Align2::LEFT_CENTER, "ZenFile", 12.0, t.text_sub);
    }
    let mut ghost: Option<TabDrag> = None;
    let mut tabs: Vec<(u64, String, PathBuf, bool)> = Vec::new();
    let (mut tab_w, mut tab_h) = (TAB_MAX_W, TITLE_H - 6.0);
    if show_tabs {
    let pane = tree.pane(d.active_leaf);
    // 分屏时标签名带上另一半：`主栏名丨分栏名`。切换活动窗格后，主栏换了，
    // 这个后缀也跟着换成「另一半」的名字——所以它必须每帧按当前树算。
    let other_name: Option<String> = {
        let mut ids = Vec::new();
        tree.leaf_ids(&mut ids);
        ids.iter().copied().find(|id| *id != d.active_leaf)
            .and_then(|id| tree.pane(id))
            .map(|p| p.tab().title.clone())
    };
    tabs = pane
        .map(|x| x.tabs.iter().enumerate().map(|(i, tb)| {
            let title = split_tab_title(&tb.title, other_name.as_deref(), d.leaf_count);
            (tb.id, title, tb.path.clone(), i == x.active)
        }).collect())
        .unwrap_or_default();
    let n = tabs.len().max(1);
    let tab_x0 = rect.left() + 38.0;
    let plus_w = 34.0;
    let drop_w = 28.0;
    let overflow_w = 32.0;
    // Reserve the whole right-hand chrome up front. Previously tabs had a
    // 96 px minimum, so a dozen tabs pushed the "+" / menu buttons into the
    // window controls.
    let avail = (win_start - tab_x0 - plus_w - drop_w - overflow_w - 12.0).max(90.0);
    const MIN_TAB_W: f32 = 34.0;
    let fit_count = ((avail / MIN_TAB_W).floor() as usize).max(1);
    let drawn = n.min(fit_count);
    let hidden = n.saturating_sub(drawn);
    tab_w = (avail / drawn as f32).min(TAB_MAX_W);
    let tab_top = rect.top() + 6.0;
    tab_h = TITLE_H - 6.0;

    // 拖动时直接把其它标签滑到让位后的槽位（实时更新位置），
    // 不再画一个半透明占位框 + 插入指示条。
    let drag_from = d.press.tab_drag.as_ref().filter(|td| !td.out);
    let slot_of = |i: usize| -> usize {
        if let Some(td) = drag_from {
            let (from, to) = (td.index, td.to);
            if i == from { return to; }
            if from < to && i > from && i <= to { return i - 1; }
            if from > to && i >= to && i < from { return i + 1; }
        }
        i
    };
    // 拖动过程中直接落到让位后的槽位（实时顺移、没有占位框）；松手后
    // 才用缓动归位。原来的 0.2s number 动画让标签始终慢半拍，读起来
    // 就像有一个半透明占位在拖。
    let live_drag = drag_from.is_some();
    let ax: Vec<f32> = tabs.iter().take(drawn).enumerate().map(|(i, (id, ..))| {
        let target = tab_x0 + slot_of(i) as f32 * tab_w;
        if live_drag { target }
        else { anim::number(d.ctx, ("tab-x", *id), target, TAB_ANIM) }
    }).collect();
    // The "+" chrome follows the ANIMATED end of the strip. Using the static
    // end made it jump out from under the pointer while the tabs were still
    // gliding into their new slots.
    let tab_end = ax.last().map(|x| x + tab_w)
        .unwrap_or(tab_x0 + drawn as f32 * tab_w);
    let tab_rect = |i: usize| {
        let x = ax.get(i).copied().unwrap_or(tab_x0 + i as f32 * tab_w);
        Rect::from_min_size(egui::pos2(x, tab_top), egui::vec2(tab_w - 2.0, tab_h))
    };
    let close_rect = |i: usize| {
        let r = tab_rect(i);
        Rect::from_min_size(egui::pos2(r.right() - 25.0, r.center().y - 10.0), egui::vec2(20.0, 20.0))
    };

    // --- tab drag state machine -------------------------------------------
    // Press records the origin; a 6 px move starts a live drag. Releasing over
    // the strip reorders, releasing outside it detaches into a new window.
    let drag_origin = d.press.primary_origin;
    let (down, prim_rel, middle_rel, latest) = d.ctx.input(|i| (
        i.pointer.primary_down(),
        i.pointer.primary_released(),
        i.pointer.button_released(egui::PointerButton::Middle),
        i.pointer.latest_pos(),
    ));
    // Once the pointer leaves the window, winit stops delivering CursorMoved
    // and Release. Falling back to the physical OS state is what makes
    // tearing a tab out into its own window work at all.
    let physical_down = crate::native_drag::pointer_down();
    let down = down || (d.press.tab_drag.is_some() && physical_down);
    // 鼠标一旦离开窗口，winit 的 latest_pos 会停在最后一个窗口内坐标，
    // 导致 td.out 永远为 false、标签拖不出去。拖动期间优先使用物理光标。
    let latest = if d.press.tab_drag.is_some() {
        crate::native_drag::pointer_pos(d.ctx).or(latest)
    } else { latest };
    let prim_rel = prim_rel || (d.press.tab_drag.is_some() && !physical_down);
    if d.press.tab_drag.is_some() {
        d.ctx.request_repaint_after(Duration::from_millis(8));
    }
    let gestures_busy = d.press.marquee.map(|m| m.active).unwrap_or(false)
        || d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false);
    let mut drop_result: Option<(usize, usize, bool)> = None;

    if let Some(mut td) = d.press.tab_drag.take() {
        if let Some(pos) = latest {
            td.pos = pos;
            td.to = ((pos.x - tab_x0) / tab_w).round()
                .clamp(0.0, (drawn.saturating_sub(1)) as f32) as usize;
            // 双保险：Win32 窗口矩形 + 物理光标换算出的逻辑坐标是否越过
            // 画布边界。窗口外松开时 winit 不投递事件，只靠其中一个判定
            // 会让 td.out 长期为 false，浮层就一直被 clamp 在窗口里，
            // 看起来「标签拖不出去」。
            let bounds = d.ctx.screen_rect();
            td.out = crate::native_drag::cursor_outside_window()
                || pos.x < bounds.left() - 4.0 || pos.x > bounds.right() + 4.0
                || pos.y < bounds.top() - 4.0 || pos.y > bounds.bottom() + 4.0;
        }
        if down {
            ghost = Some(td);
            d.press.tab_drag = Some(td);
        } else if prim_rel && td.pos.distance(td.origin) > 9.0 {
            // 释放帧再取一次物理真值：窗口外松开时 winit 不再投递事件，
            // td.out 可能是上一帧的缓存，单靠它容易漏掉分离动作。
            let out = td.out || crate::native_drag::cursor_outside_window();
            drop_result = Some((td.index, td.to, out));
            // The releasing click must not also activate a tab / list row.
            d.press.tab_drag_consumed = true;
        }
        // A tiny wiggle that ends where it started stays an ordinary click.
    } else if down && !gestures_busy {
        if let (Some(o), Some(pos)) = (drag_origin, latest) {
            if pos.distance(o) > 9.0 {
                for (i, tab) in tabs.iter().enumerate().take(drawn) {
                    if tab_rect(i).contains(o) && !close_rect(i).contains(o) {
                        let td = TabDrag {
                            leaf: d.active_leaf, index: i, tab_id: tab.0,
                            origin: o, pos, to: i, out: false,
                        };
                        ghost = Some(td);
                        d.press.tab_drag = Some(td);
                        crate::native_drag::set_capture();
                        break;
                    }
                }
            }
        }
    }
    if let Some((from, to, out)) = drop_result {
        if out {
            // 落在另一个 ZenFile 窗口上：直接变成那个窗口的标签，
            // 而不是再开一个新窗口。
            let (sx, sy) = crate::native_drag::screen_cursor();
            let target_pid = crate::native_drag::other_zenfile_window_at(sx, sy);
            let path = tabs.get(from).map(|t| t.2.clone());
            if let (Some(pid), Some(path)) = (target_pid, path) {
                crate::app::ipc_send_tab(pid, &path);
                if tabs.len() > 1 {
                    emit(d, Action::CloseTab { leaf: d.active_leaf, index: from });
                }
            } else {
                emit(d, Action::DetachTab { leaf: d.active_leaf, index: from });
            }
        } else if from != to {
            emit(d, Action::ReorderTab { leaf: d.active_leaf, from, to });
        }
    }
    // Drop the mouse capture once no gesture needs it. Capturing the window is
    // what keeps both file and tab drags alive past the window edge; releasing
    // it here (only when neither drag is live) hands control back cleanly and
    // never clobbers the other gesture's capture.
    if d.press.tab_drag.is_none() && d.press.file_drag.is_none() {
        crate::native_drag::release_capture();
    }

    // Closing replays are painted UNDER the live tabs. They used to be drawn
    // last, so a fading ghost sat ON TOP of a tab rising into the same slot -
    // the visible "two animations overlapping" artefact. Both transitions now
    // share TAB_ANIM, and the ghost fades out exactly as the replacement tab
    // finishes rising, so the two never stack up.
    let rising = tabs.iter().take(drawn)
        .map(|(id, ..)| 1.0 - anim::enter(d.ctx, ("tab-enter", *id), 0.0, TAB_ANIM))
        .fold(0.0_f32, f32::max);
    let closing_snapshot: Vec<(Rect, String, PathBuf, Instant)> = d.press.closing_tabs.iter()
        .map(|(r, _, title, path, at)| (*r, title.clone(), path.clone(), *at))
        .collect();
    for (base, title, cpath, started) in &closing_snapshot {
        let a = 1.0 - (started.elapsed().as_secs_f32() / TAB_ANIM).min(1.0);
        if a <= 0.001 { continue; }
        let eased = anim::ease(a) * (1.0 - rising);
        if eased <= 0.001 { continue; }
        let gr = base.translate(egui::vec2(0.0, (1.0 - eased) * 20.0));
        p.rect_filled(gr, top_radius(7), anim::dim(t.tab_active, eased * 0.9));
        paint_icon(d, p, ColorIcon::for_path(cpath),
                   Rect::from_min_size(egui::pos2(gr.left() + 10.0, gr.center().y - 8.0),
                                      egui::vec2(16.0, 16.0)));
        let label = fit(p, title, 12.5, (gr.width() - 40.0).max(20.0));
        text(p, egui::pos2(gr.left() + 32.0, gr.center().y), Align2::LEFT_CENTER,
             &label, 12.5, anim::dim(t.text_sub, eased));
    }

    let mut indicator: Option<Rect> = None;
    let mut active_id: Option<u64> = None;
    for (i, (id, title, path, is_active)) in tabs.iter().take(drawn).enumerate() {
        let r = tab_rect(i);
        // A new tab rises from below its OWN slot. The animated rect is also
        // the interaction rect, so clicks never land beside the pixels drawn.
        let born = anim::enter(d.ctx, ("tab-enter", *id), 0.0, TAB_ANIM);
        let lift = (1.0 - born) * 20.0;
        let rr = r.translate(egui::vec2(0.0, lift));
        let resp = ui.interact(rr, ui.id().with(("tab", *id)), Sense::click_and_drag());
        let act = anim::fade(d.ctx, ("tab-active", *id), *is_active, TAB_ANIM);
        let hov = anim::fade(d.ctx, ("tab-hover", *id), resp.hovered() && !*is_active, anim::HOVER);
        // 用明显更亮的实心填充区分激活态（属性窗口的分段标签做法），
        // 不依赖描边；未激活只用极淡的底色，hover 才有反馈。
        // 浏览器式标签：未激活标签也是一块与标题栏明显不同的实心色，
        // 不是只有激活态才有底色。激活态再往强调色方向提亮一档。
        // 全程不描边，只用填充和圆角区分层级。
        let idle = anim::mix(t.titlebar, t.control_bg, 0.90);
        // 当前标签不要额外的强调色背景块：与标签栏融为一体，
        // 靠底部指示线与更亮的文字区分；未激活标签仍是一层实心色。
        let active_fill = t.titlebar;
        let bg = anim::mix(anim::mix(idle, t.control_hover, hov),
                           active_fill, act);
        p.rect_filled(rr, top_radius(7), anim::mix(t.titlebar, bg, born));
        // The accent bar follows the STABLE slot, never the rising rect.
        if *is_active { indicator = Some(r); active_id = Some(*id); }
        if act < 0.01 && hov < 0.01 && i > 0 {
            separator(p, r.left() - 1.0, tab_top + 8.0, tab_top + tab_h - 8.0, t.border);
        }

        // Tab contents are left aligned: icon, then label, with the close
        // button pinned at the right. Centring the group left an unexplained
        // empty gap at the start of every tab.
        let gx = rr.left() + 10.0;
        let label_x = gx + 22.0;
        let label_w = (rr.right() - 26.0 - label_x).max(18.0);
        let label = fit(p, title, 12.5, label_w);
        paint_icon(d, p, ColorIcon::for_path(path),
                   Rect::from_min_size(egui::pos2(gx, rr.center().y - 8.0), egui::vec2(16.0, 16.0)));
        // 标签名变化（交换分栏 / 切换主栏）时淡一下，而不是硬换掉。
        let fresh = anim::since_change(d.ctx, ("tab-lbl", *id), title.as_str(), 0.22);
        let label_c = anim::dim(if *is_active { t.text } else { t.text_sub },
                                born * (0.35 + 0.65 * fresh));
        text(p, egui::pos2(label_x, rr.center().y), Align2::LEFT_CENTER, &label, 12.5, label_c);

        let close_r = close_rect(i).translate(egui::vec2(0.0, lift));
        let cr = ui.interact(close_r, ui.id().with(("tabclose", *id)), Sense::click());
        let close_h = anim::fade(d.ctx, ("tab-close-h", *id),
                                 *is_active || resp.hovered() || cr.hovered(), anim::HOVER);
        if close_h > 0.001 {
            let ch = anim::fade(d.ctx, ("tab-close-x", *id), cr.hovered(), anim::HOVER);
            if ch > 0.001 { p.rect_filled(close_r, CornerRadius::same(4), anim::dim(t.row_hover, ch * born)); }
            let ir = Rect::from_min_size(egui::pos2(close_r.center().x - 5.0, close_r.center().y - 5.0),
                                         egui::vec2(10.0, 10.0));
            mono_icon(d, p, MonoIcon::Dismiss, ir, anim::dim(t.text_sub, close_h * born));
        }

        let middle_here = middle_rel && latest.is_some_and(|q| rr.contains(q));
        // 连点手势：同一点上紧跟的松开不再关闭任何标签——那一下是用户想
        // 「切到滑过来的那个标签」，不是想再关一个。没有这条守卫，双击关掉
        // 一个标签后，第三下会在同一位置、同一矩形上再凑成一次双击。
        let hot = d.press.chain_hot;
        let closing = (!hot && released_r(d, &cr)) || middle_here
            || (!hot && double_r(d, &resp));
        if closing {
            // Capture the real slot before the tree changes; the reducer no
            // longer guesses a position from the post-close index.
            d.press.closing_tabs.push((r, *id, title.clone(), path.clone(), Instant::now()));
            spend_click_chain(d, DOUBLE_CLICK_MS as f64 / 1000.0);
            emit(d, Action::CloseTab { leaf: d.active_leaf, index: i });
        } else if secondary_r(d, &resp) {
            open_menu_centered(d, MenuId::TabContext(d.active_leaf, i),
                               rr.center().x, rr.bottom());
        } else if released_r(d, &resp) || (hot && latest.is_some_and(|q| r.contains(q))) {
            // 关掉一个标签后，下一个标签还在 0.2s 的滑动里；连点的那一下按
            // 「稳定槽位」命中，才能立刻切过去，而不是落在动画中的缝里。
            emit(d, Action::ActivateTab { leaf: d.active_leaf, index: i });
        }
    }


    // The tab x is ALREADY animated by `anim::number`. Smoothing it a second
    // time (and the width separately) made the underline lag a whole animation
    // behind its tab - a short bar stranded at the old slot. Draw it directly
    // on the animated rect, and only fade it in when the active tab changes.
    if let Some(ir) = indicator {
        let fade = anim::since_change(d.ctx, "tab-indicator", active_id, TAB_ANIM);
        p.line_segment(
            [egui::pos2(ir.left(), ir.bottom() - 0.5),
             egui::pos2(ir.right(), ir.bottom() - 0.5)],
            Stroke::new(2.0_f32, anim::dim(t.accent, fade)),
        );
    }

    // Right-hand chrome is pinned to the END of the drawn tabs and clamped so
    // it can never enter the window-control area.
    let after_target = (tab_end + 4.0).min(win_start - plus_w - drop_w - overflow_w - 6.0);
    let after_tabs = anim::number(d.ctx, ("tab-after", d.active_leaf), after_target, TAB_ANIM);
    let plus_r = Rect::from_min_size(egui::pos2(after_tabs + 3.0, rect.top() + 8.0), egui::vec2(24.0, 24.0));
    let plus = mono_button(d, ui, plus_r, MonoIcon::Add, None, true, "newtab", 12.0);
    // 三击里的后两下还压在「+」滑走前的位置上：这个手势已经建过一个标签，
    // 后续松开一律退回单击（去选中新标签），不能再建第二个。
    if !d.press.chain_hot && released_r(d, &plus) {
        spend_click_chain(d, DOUBLE_CLICK_MS as f64 / 1000.0);
        emit(d, Action::NewTab { leaf: d.active_leaf, path: None });
    }

    let drop_r = Rect::from_min_size(egui::pos2(after_tabs + plus_w, rect.top() + 9.0), egui::vec2(22.0, 22.0));
    let drop = mono_button(d, ui, drop_r, MonoIcon::ChevronDown, None, true, "tabdrop", 10.0);
    if released_r(d, &drop) {
        open_menu_centered(d, MenuId::TabBar, drop_r.center().x, rect.bottom() - 2.0);
    }

    if hidden > 0 {
        let ov_r = Rect::from_min_size(
            egui::pos2(after_tabs + plus_w + drop_w, rect.top() + 8.0),
            egui::vec2(overflow_w - 4.0, 24.0));
        let resp = ui.interact(ov_r, ui.id().with("taboverflow"), Sense::click());
        let hv = anim::fade(d.ctx, "tab-overflow-hov", resp.hovered(), anim::HOVER);
        p.rect_filled(ov_r, CornerRadius::same(5), anim::mix(t.control_bg, t.control_hover, hv));
        text(p, ov_r.center(), Align2::CENTER_CENTER,
             &format!("+{}", hidden), 10.5, t.text_sub);
        if released_r(d, &resp) {
            open_menu_centered(d, MenuId::TabOverflow(drawn), ov_r.center().x, rect.bottom() - 2.0);
        }
    }

    // Empty title-bar area: 交给系统的标题栏命中。拖动、双击最大化、Aero
    // Snap、摇动贴边、Alt+Space 都在 `DefWindowProc` 的模态循环里跑。
    let drag_r = Rect::from_min_max(
        egui::pos2(after_tabs + plus_w + drop_w + overflow_w, rect.top()),
        egui::pos2(win_start, rect.bottom()),
    );
    // 标签条（含 + / 下拉 / 溢出按钮）必须留给标签拖拽，只有其右侧的空白
    // 才是窗口标题栏。
    crate::hit::publish_caption(drag_r, d.ctx.screen_rect(), d.ctx.pixels_per_point());
    } // show_tabs

    // A split title bar has an upper row (role 1) with the window controls but
    // NO tab strip, so the drag area above is never created. Give that row its
    // own full-width blank drag area, otherwise the window cannot be moved at
    // all in that layout.
    if !show_tabs {
        let plain = Rect::from_min_max(
            egui::pos2(rect.left() + 38.0, rect.top()),
            egui::pos2(win_start, rect.bottom()));
        if plain.width() > 2.0 {
            crate::hit::publish_caption(plain, d.ctx.screen_rect(), d.ctx.pixels_per_point());
        }
    }

    // Native-style window controls.
    if show_win {
    for (i, (g, key)) in [(MonoIcon::Subtract, "min"), (MonoIcon::Maximize, "max"), (MonoIcon::Dismiss, "close")].iter().enumerate() {
        let r = Rect::from_min_size(egui::pos2(win_start + i as f32 * WINBTN_W, rect.top()), egui::vec2(WINBTN_W, TITLE_H));
        let resp = ui.interact(r, ui.id().with(*key), Sense::click());
        let is_close = i == 2;
        let hv = anim::fade(d.ctx, ("winbtn-hover", *key), resp.hovered(), anim::HOVER);
        if hv > 0.001 {
            p.rect_filled(r, CornerRadius::ZERO,
                          anim::dim(if is_close { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { t.row_hover }, hv));
        }
        let fg = anim::mix(t.text, Color32::WHITE, if is_close { hv } else { 0.0 });
        let g = if i == 1 && d.maximized { MonoIcon::Square } else { *g };
        let ir = Rect::from_min_size(egui::pos2(r.center().x - 6.0, r.center().y - 6.0), egui::vec2(12.0, 12.0));
        mono_icon(d, p, g, ir, fg);
        if released_r(d, &resp) {
            match i {
                0 => d.ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => toggle_max(d),
                // Route through the reducer so "exit to tray" is honoured.
                _ => emit(d, Action::RequestClose),
            }
        }
    }
    } // show_win

    // Floating tab copy. A foreground layer is required: the address and
    // command panels are created after the title panel and would otherwise
    // paint over a ghost dragged down into the content area.
    if let Some(td) = ghost {
        if td.out {
            // egui 的 layer painter 被 OS 窗口裁剪，标签一拖出边界就消失。
            // 交给 TOPMOST 分层窗口，光标到哪标签就跟到哪。
            let (sx, sy) = crate::native_drag::screen_cursor();
            let label = tabs.get(td.index).map(|x| x.1.clone())
                .unwrap_or_default();
            crate::native_drag::tab_ghost_show(&label, sx + 14, sy + 10);
            // 窗口内不再重复画一份，避免边缘出现两个标签。
            return;
        }
        crate::native_drag::tab_ghost_hide();
        let gp = d.ctx.layer_painter(
            egui::LayerId::new(egui::Order::Foreground, Id::new("zf-tab-ghost")),
        );
        // A layer painter in the root viewport is CLIPPED by the OS window.
        // Once the cursor crosses an edge winit stops updating it (or reports
        // an out-of-window position), so the floating tab used to be sliced
        // in half. Clamp the tab AND its badge fully inside the screen rect.
        let screen = d.ctx.screen_rect();
        let badge_h = 30.0; // 6 px gap + 24 px chip
        let bw = if td.out { 146.0 } else { 112.0 };
        let w = (tab_w - 2.0).min(230.0)
            .min(screen.width() - 8.0).max(20.0);
        let half_w = w * 0.5;
        let half_h = tab_h * 0.5;
        let lo_x = screen.left() + half_w + 2.0;
        let hi_x = (screen.right() - half_w - 2.0).max(lo_x);
        let lo_y = screen.top() + half_h + 2.0;
        let hi_y = (screen.bottom() - half_h - badge_h - 2.0).max(lo_y);
        let cx = td.pos.x.clamp(lo_x, hi_x);
        let cy = td.pos.y.clamp(lo_y, hi_y);
        let gr = Rect::from_min_size(
            egui::pos2(cx - half_w, cy - half_h),
            egui::vec2(w, tab_h),
        );
        gp.rect_filled(gr, top_radius(7), anim::dim(t.tab_active, 0.96));
        if td.out {
            gp.rect_stroke(gr, top_radius(7), Stroke::new(2.0_f32, t.accent),
                           egui::StrokeKind::Inside);
        }
        if let Some((_, title, path, _)) = tabs.get(td.index) {
            let ir = Rect::from_min_size(egui::pos2(gr.left() + 10.0, gr.center().y - 8.0),
                                         egui::vec2(16.0, 16.0));
            paint_icon(d, &gp, ColorIcon::for_path(path), ir);
            let label = fit(&gp, title, 12.5, (w - 42.0).max(20.0));
            text(&gp, egui::pos2(gr.left() + 32.0, gr.center().y), Align2::LEFT_CENTER,
                 &label, 12.5, t.text);
        }
        let bx = gr.left().max(screen.left() + 2.0)
            .min((screen.right() - bw - 2.0).max(screen.left() + 2.0));
        let badge = Rect::from_min_size(
            egui::pos2(bx, gr.bottom() + 6.0),
            egui::vec2(bw, 24.0),
        );
        gp.rect_filled(badge, CornerRadius::same(6), t.popup);
        text(&gp, badge.center(), Align2::CENTER_CENTER,
             "拖动以排序", 10.5, t.text);
    } else if d.press.tab_drag.is_none() {
        // 分栏布局会画两条标题栏，只有一条参与拖动；另一条不能把刚显示的
        // 浮层又隐藏掉。仅在整场拖动结束时收起。
        crate::native_drag::tab_ghost_hide();
    }
}

fn toggle_max(d: &mut Draw) {
    // 真值来源只有一个：窗口当前的系统缩放状态。`d.maximized` 只是本帧的
    // 快照，拿它取反会在快速连点两下时发出两次同向命令。
    d.ctx.send_viewport_cmd(ViewportCommand::Maximized(!crate::tray::is_zoomed()));
}

/// Side panes are shown before the chrome rows, so egui already clips those
/// rows to the content area. Only the settings page needs an explicit inset:
/// its rail is drawn inside the central panel rather than as a real side pane.
fn chrome_content_rect(full: Rect, _in_settings: bool) -> Rect {
    // 设置分区已移到顶部目录栏，左侧不再有 216px 导航栏，
    // 命令栏 / 状态栏都应当占满整行。
    full
}

/// 合并当前页面上所有已启用插件的 host_chrome 声明。
/// 任何第三方插件只要贡献 `host_chrome` 扩展点即可复用这套接管机制。
fn chrome_mask_for_active(d: &Draw<'_>, tree: &Node) -> zenfile_core::plugins::ChromeMask {
    use zenfile_core::plugins::{chrome_mask_for, ui_customize_for, ExtensionPoint};
    let page = tree.pane(d.active_leaf)
        .map(|p| p.tab().path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let host = chrome_mask_for(
        d.plugins.active_contributions(ExtensionPoint::HostChrome).into_iter(),
        &page);
    let custom = ui_customize_for(
        d.plugins.active_contributions(ExtensionPoint::UiCustomize).into_iter(),
        &page);
    host.union(custom.hide)
}

/// 当前页面生效的 UI 自定义规则（语义色 / 外壳部件）。
fn ui_customize_active(d: &Draw<'_>, tree: &Node) -> zenfile_core::plugins::UiCustomize {
    use zenfile_core::plugins::{ui_customize_for, ExtensionPoint};
    let page = tree.pane(d.active_leaf)
        .map(|p| p.tab().path.to_string_lossy().into_owned())
        .unwrap_or_default();
    ui_customize_for(
        d.plugins.active_contributions(ExtensionPoint::UiCustomize).into_iter(),
        &page)
}

// ---------------------------------------------------------------------------
// command bar
// ---------------------------------------------------------------------------

/// 命令栏右侧簇：排序 / 查看 / 更多 + 插件 AI 按钮。
///
/// 关键：自定义按钮（用户改过顺序的栏）走 `native_chip_row`，旧实现只画那排
/// 按钮就 return，右侧簇和 AI 按钮整段丢失，于是右边一大块空白、AI 键也
/// 不见了。抽出这个函数，内置分支和自定义分支都调用它。
fn draw_command_right_cluster(
    d: &mut Draw, ui: &Ui, _p: &Painter, t: Theme,
    rect: Rect, y: f32, h: f32, compact: bool, only_ai: bool,
) {
    let plugin_w = if compact { PLUGIN_W_ICON } else { PLUGIN_W_LABEL };
    let rw = if compact { 34.0 } else { RIGHT_W_LABEL };
    let mut rx = rect.right() - (rw * 2.0 + 34.0 + 42.0 + plugin_w + 4.0);
    let right: [(MonoIcon, &str, MenuId, &str, bool); 3] = [
        (MonoIcon::Sort, "排序", MenuId::Sort, "cmd-sort", true),
        (MonoIcon::View, "查看", MenuId::View, "cmd-view", true),
        // 「更多」点开的也是菜单，箭头不能少（和左边自定义排同一规则）。
        (MonoIcon::More, "", MenuId::More, "cmd-more", true),
    ];
    // 自定义按钮排里已经含排序 / 查看 / 更多时，不再重复画右侧簇——否则
    // 会出现两份并叠在一起（用户实测「全挤成一坨」）。AI 按钮不在可拖拽
    // 的 LayoutButton 枚举里，所以永远只由这里补画。
    for (g, label, menu, key, arrow) in right.into_iter().filter(|_| !only_ai) {
        let w = if label.is_empty() { 34.0 } else { rw };
        let r = Rect::from_min_size(egui::pos2(rx, y), egui::vec2(w, h));
        let resp = mono_button(d, ui, r, g,
                               if label.is_empty() || compact { None } else { Some(label) },
                               true, key, 15.0);
        if arrow && !compact {
            let hv = anim::fade(d.ctx, ("dd-chev", key), resp.hovered(), anim::HOVER);
            // 纯图标按钮（更多）：图标居中，箭头挤在图标右边，不能压在图标上。
            let (x, sz) = if label.is_empty() {
                (r.right() - 9.0, 7.0)
            } else {
                (r.right() - 18.0, 9.0)
            };
            let cr = Rect::from_min_size(
                egui::pos2(x, r.center().y - sz * 0.5), egui::vec2(sz, sz));
            mono_icon(d, ui.painter(), MonoIcon::ChevronDown, cr,
                      anim::mix(t.text_faint, t.text, hv));
        }
        if released_r(d, &resp) { open_menu_below(d, menu, r); }
        rx += w + 2.0;
    }

    // 命令栏插件按钮：占用右侧保留空白，紧贴窗口最右缘。
    let injected: Vec<zenfile_core::plugins::CommandBarItem> = {
        use zenfile_core::plugins::{parse_command_bar_item, ExtensionPoint};
        d.plugins.active_contributions(ExtensionPoint::CommandBarButton)
            .into_iter().filter_map(parse_command_bar_item)
            .filter(|it| it.command == "ai:toggle").take(1).collect()
    };
    for item in injected {
        let br = Rect::from_min_size(
            egui::pos2(rect.right() - plugin_w - 4.0, y),
            egui::vec2(plugin_w, h));
        let resp = mono_button(d, ui, br, MonoIcon::Spark,
            if compact { None } else { Some(item.label.as_str()) }, true,
            "cmd-plugin-ai", 15.0);
        if d.ai.open {
            let k = anim::fade(d.ctx, "cmd-plugin-ai-on", true, anim::NORMAL);
            ui.painter().rect_filled(br, CornerRadius::same(4),
                                     anim::dim(d.theme.row_selected, 0.55 * k));
            ui.painter().rect_stroke(br, CornerRadius::same(4),
                Stroke::new(1.0_f32, anim::dim(d.theme.accent, 0.65 * k)),
                egui::StrokeKind::Inside);
        }
        if released_r(d, &resp) { emit(d, Action::ToggleAiPanel); }
    }
}

fn draw_command_bar(d: &mut Draw, ui: &Ui, tree: &Node,
                    native_buttons: bool, custom: Option<&[LayoutButton]>) {
    let t = d.theme;
    // Settings has no file operations: the whole command row adapts instead.
    let in_settings = tree.pane(d.active_leaf)
        .map(|x| is_settings(&x.tab().path)).unwrap_or(false);
    let full = ui.max_rect();
    let rect = chrome_content_rect(full, in_settings);
    let p = ui.painter();

    // 任务管理器通过 ui_customize 贡献点声明隐藏命令栏：保留一条与页头同色
    // 的空栏，避免内容区上移留下空洞。这里不再硬编码页面判断。
    if ui_customize_active(d, tree).hide.hides(
        zenfile_core::plugins::ChromePart::CommandBar)
    {
        p.rect_filled(rect, CornerRadius::ZERO, t.chrome);
        return;
    }

    // 回收站没有「新建 / 剪切 / 复制 / 重命名 / 删除」这些概念。直接把
    // 命令栏这一行换成回收站专属操作栏，列表整体上移，不再多一条空行。
    if let Some(pane) = tree.pane(d.active_leaf) {
        if is_recycle(&pane.tab().path) {
            draw_recycle_bar(d, ui, pane, rect);
            return;
        }
    }

    // 任务管理器沿用资源管理器的整条外壳（导航窗格 / 地址栏 / 命令栏 / 状态栏），
    // 但文件操作按钮在这里没有意义：换成同款样式的任务操作栏。
    if tree.pane(d.active_leaf)
        .map(|x| is_tasks(&x.tab().path)).unwrap_or(false)
    {
        draw_tasks_bar(d, ui, rect);
        return;
    }

    // 插件页面接管：整条命令栏完全隐藏，不再画任何替代信息栏。
    let mask = chrome_mask_for_active(d, tree);
    if mask.hides(zenfile_core::plugins::ChromePart::CommandBar) {
        return;
    }
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    if in_settings {
        let ir = Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.center().y - 10.0),
                                     egui::vec2(20.0, 20.0));
        mono_icon(d, p, MonoIcon::Settings, ir, t.text);
        text(p, egui::pos2(rect.left() + 42.0, rect.center().y), Align2::LEFT_CENTER,
             "设置", 14.0, t.text);
        let cr = Rect::from_min_size(egui::pos2(rect.right() - 116.0, rect.top() + 7.0),
                                     egui::vec2(108.0, COMMAND_H - 14.0));
        if released(d, cr) {
            let idx = tree.pane(d.active_leaf).map(|x| x.active).unwrap_or(0);
            emit(d, Action::CloseTab { leaf: d.active_leaf, index: idx });
        }
        return;
    }

    // User-ordered chips replace the built-in command groups entirely.
    if native_buttons {
      if let Some(list) = custom {
        let h = COMMAND_H - 14.0;
        let y = rect.top() + 7.0;
        // 紧凑与否按「左侧这排按钮排完后还剩多少空间」决定，而不是只看窗口
        // 总宽：自定义排每格 78pt，10 项就 800pt，窗口 1200 时按总宽判不算
        // 紧凑，右侧簇也带文字，两者直接叠在一起（用户实测「全挤成一坨」）。
        // 自定义排自带排序/查看/更多时，右侧只补 AI，不需要为整簇留位。
        let has_own_right = list.iter().any(|b| matches!(
            b, LayoutButton::Sort | LayoutButton::View | LayoutButton::More));
        let compact = !command_row_fits_labelled(list.len(), rect.width(), !has_own_right);
        // 右边要给谁留位：自定义排没有排序/查看/更多时，右侧簇还要画这三个；
        // 否则只留 AI 按钮那一段（和右侧簇的落位用同一套常量）。
        let rw = if compact { 34.0 } else { RIGHT_W_LABEL };
        let plugin_w = if compact { PLUGIN_W_ICON } else { PLUGIN_W_LABEL };
        let right_reserved = if has_own_right {
            plugin_w + 12.0
        } else {
            rw * 2.0 + 34.0 + 42.0 + plugin_w + 12.0
        };
        native_chip_row(d, ui, rect.left() + 8.0, Some(rect.right() - right_reserved),
                        y, h, list, 77, !compact);
        draw_command_right_cluster(d, ui, p, t, rect, y, h, compact, has_own_right);
      } else {
        let sel_count = tree.pane(d.active_leaf)
            .map(|x| x.tab().view.selection.len()).unwrap_or(0);
        let has_sel = sel_count > 0;
        let can_paste = !d.clipboard.paths.is_empty();
        // 左侧固定 10 个 74pt 按钮（含分屏的预留）+ 右侧簇，按剩余空间判定
        // 是否收紧成纯图标。只看总宽会在中等窗口下让两组撞在一起。
        let left_need = 90.0 + 8.0 + 74.0 * 6.0 + 74.0;
        let right_need = RIGHT_W_LABEL * 2.0 + 34.0 + 42.0 + PLUGIN_W_LABEL + 4.0 + 8.0;
        let compact = left_need + right_need > rect.width();
        let h = COMMAND_H - 14.0;
        let y = rect.top() + 7.0;
        let mut x = rect.left() + 8.0;

        // 「新建」拆成两段：左段主区点一下直接新建（默认类型，没设过就建
        // 空白文件），右段小箭头才展开完整菜单。两段各自独立命中、独立悬停
        // 底色，中间一条 1px 分隔线把它们分开。
        let new_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(90.0, h));
        let split_x = new_r.right() - 24.0;
        let main_r = Rect::from_min_max(new_r.min, egui::pos2(split_x, new_r.bottom()));
        let arrow_r = Rect::from_min_max(egui::pos2(split_x, new_r.top()), new_r.max);

        let main_resp = ui.interact(main_r, ui.id().with("cmd-new-main"), Sense::click_and_drag());
        let arrow_resp = ui.interact(arrow_r, ui.id().with("cmd-new-arrow"), Sense::click());
        let mh = anim::fade(d.ctx, "cmd-new-main-hover", main_resp.hovered(), anim::HOVER);
        let ah = anim::fade(d.ctx, "cmd-new-arrow-hover", arrow_resp.hovered(), anim::HOVER);
        if mh > 0.001 { p.rect_filled(main_r, CornerRadius::same(4), anim::dim(t.control_hover, mh)); }
        if ah > 0.001 { p.rect_filled(arrow_r, CornerRadius::same(4), anim::dim(t.control_hover, ah)); }
        // 按下收缩：点主区时整块轻微缩小，给一点触感。
        let press = anim::fade(d.ctx, "cmd-new-press", main_resp.is_pointer_button_down_on(), anim::FAST);
        let body = if press > 0.001 { anim::scale(new_r, 1.0 - 0.03 * press) } else { new_r };
        let ni = Rect::from_min_size(egui::pos2(body.left() + 8.0, body.center().y - 8.0),
                                     egui::vec2(16.0, 16.0));
        mono_icon(d, p, MonoIcon::Add, ni, t.text);
        text(p, egui::pos2(body.left() + 30.0, body.center().y), Align2::LEFT_CENTER,
             "新建", 12.5, t.text);
        separator(p, split_x, y + 5.0, y + h - 5.0, anim::dim(t.border, 0.9));
        let cr = Rect::from_min_size(
            egui::pos2(arrow_r.center().x - 5.0, arrow_r.center().y - 5.0),
            egui::vec2(10.0, 10.0));
        mono_icon(d, p, MonoIcon::ChevronDown, cr, anim::mix(t.text_sub, t.text, ah));

        if released_r(d, &main_resp) {
            // 主区：按默认类型新建；没设默认（或默认类型已被删掉）就建空白文件。
            let leaf = d.active_leaf;
            let key = d.default_new.clone()
                .filter(|k| d.new_menu.iter().any(|e| &e.key == k))
                .unwrap_or_else(|| "blank".to_owned());
            emit(d, Action::NewItem { leaf, key });
        }
        // 从主区按下并拖出超过 6pt → 进入轮排模式（松手时由轮排层处理，
        // 不走上面的单击新建）。轮排菜单暂时下线：RADIAL_ENABLED=false。
        if RADIAL_ENABLED && main_resp.is_pointer_button_down_on()
            && d.press.radial_new.is_none() {
            if let Some(o) = d.press.primary_origin {
                if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                    if (q - o).length() > 6.0 {
                        d.press.radial_new = Some(RadialNew {
                            leaf: d.active_leaf, center: main_r.center(), origin: o,
                        });
                    }
                }
            }
        }
        if released_r(d, &arrow_resp) {
            // 贴整个「新建」按钮正下方展开（不是居中、也不是跟指针）。
            open_menu_below(d, MenuId::NewItem, new_r);
        }
        x += 94.0;
        separator(p, x, y + 4.0, y + h - 4.0, t.border);
        x += 8.0;

        let group: [(MonoIcon, &str, bool, &str); 6] = [
            (MonoIcon::Cut, "剪切", has_sel, "cmd-cut"),
            (MonoIcon::Copy, "复制", has_sel, "cmd-copy"),
            (MonoIcon::Paste, "粘贴", can_paste, "cmd-paste"),
            (MonoIcon::Rename, "重命名", has_sel, "cmd-rename"),
            (MonoIcon::Share, "共享", has_sel, "cmd-share"),
            (MonoIcon::Delete, "删除", has_sel, "cmd-delete"),
        ];
        for (g, label, enabled, key) in group {
            let w = if compact { 34.0 } else { 74.0 };
            let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
            let resp = mono_button(d, ui, r, g, if compact { None } else { Some(label) }, enabled, key, 15.0);
            if enabled && released_r(d, &resp) {
                let leaf = d.active_leaf;
                let a = match key {
                    "cmd-cut" => Action::CutSel { leaf },
                    "cmd-copy" => Action::CopySel { leaf },
                    "cmd-paste" => Action::Paste { leaf },
                    "cmd-rename" => Action::RenameStart { leaf, path: None },
                    "cmd-share" => Action::CopyPath { leaf },
                    _ => Action::DeleteSel { leaf },
                };
                emit(d, a);
            }
            x += w + 2.0;
        }

        // 「分屏打开」：只在选中单个文件夹、或选中单个能在软件内打开的文件时
        // 出现——对图片/视频这类交给系统程序的东西没意义。
        let split_target: Option<PathBuf> = tree.pane(d.active_leaf).and_then(|pn| {
            let tab = pn.tab();
            if tab.view.selection.len() != 1 { return None; }
            let path = tab.view.selection.iter().next()?.clone();
            let e = tab.view.entries.iter().find(|e| e.path == path)?;
            (e.is_dir || opens_in_app(&e.path)).then_some(path)
        });
        if let Some(path) = split_target {
            let w = if compact { 34.0 } else { 74.0 };
            let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
            let resp = mono_button(d, ui, r, MonoIcon::PanelRight,
                                   if compact { None } else { Some("分屏") },
                                   true, "cmd-split", 15.0);
            if released_r(d, &resp) {
                let leaf = d.active_leaf;
                emit(d, Action::OpenInSplit { leaf, path });
            }
        }

        draw_command_right_cluster(d, ui, p, t, rect, y, h, compact, false);
      } // custom chips
    }

    // 压缩包虚拟页：一键列出包内所有层级（递归预览），再点回到逐层浏览。
    let in_archive = tree.pane(d.active_leaf)
        .map(|x| archive_source(&x.tab().path).is_some()).unwrap_or(false);
    if in_archive {
        let h = COMMAND_H - 14.0;
        let y = rect.top() + 7.0;
        let compact = rect.width() < 980.0;
        let rw = if compact { 34.0 } else { 78.0 };
        let bw = if compact { 34.0 } else { 108.0 };
        let bx = (rect.right() - (rw * 3.0 + 40.0) - bw - 12.0)
            .max(rect.left() + 8.0);
        let br = Rect::from_min_size(egui::pos2(bx, y), egui::vec2(bw, h));
        let label = if d.archive_flat { "逐层浏览" } else { "展开全部" };
        let resp = mono_button(d, ui, br,
                               if d.archive_flat { MonoIcon::FolderOpen }
                               else { MonoIcon::AppsList },
                               if compact { None } else { Some(label) }, true,
                               "cmd-archive-flat", 14.0);
        if released_r(d, &resp) { emit(d, Action::ToggleArchiveFlat); }
    }

    // No progress strip under the command bar. File operations have their own
    // window; a 2px line here showed "0" for drags that never enqueued work.
}

// ---------------------------------------------------------------------------
// address bar + search
// ---------------------------------------------------------------------------

/// 地址栏联想下拉。条目：图标 + 文本 + 右侧目标路径提示。
/// 键盘上下键由调用方处理，这里只负责绘制与点击。
fn draw_addr_suggest(d: &mut Draw, ui: &mut Ui,
                     items: &[(String, PathBuf, u8)], sel: usize,
                     addr_r: Rect, cur: &std::path::Path) {
    let t = d.theme;
    let row_h = 26.0;
    let pad = 6.0;
    let w = addr_r.width().max(360.0);
    let h = items.len() as f32 * row_h + pad * 2.0;
    let top = addr_r.bottom() + 4.0;
    // 底部空间不够就翻到地址栏上方。
    let sr = ui.ctx().screen_rect();
    let rect = if top + h <= sr.bottom() - 8.0 {
        Rect::from_min_size(egui::pos2(addr_r.left(), top), egui::vec2(w, h))
    } else {
        Rect::from_min_size(egui::pos2(addr_r.left(), addr_r.top() - h - 4.0), egui::vec2(w, h))
    };
    let a = anim::fade(d.ctx, "addr-sugg", true, anim::FAST);
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("zf-addr-sugg"));
    let p = d.ctx.layer_painter(layer);
    p.rect_filled(rect.translate(egui::vec2(0.0, 2.0)), CornerRadius::same(8),
                  anim::dim(t.shadow, a));
    p.rect_filled(rect, CornerRadius::same(8), anim::dim(t.popup, a));
    p.rect_stroke(rect, CornerRadius::same(8),
                  Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                  egui::StrokeKind::Inside);

    for (i, (text_s, path, kind)) in items.iter().enumerate() {
        let rr = Rect::from_min_size(
            egui::pos2(rect.left() + pad * 0.5, rect.top() + pad + i as f32 * row_h),
            egui::vec2(rect.width() - pad, row_h - 2.0));
        let resp = ui.interact(rr, ui.id().with(("addr-sugg-row", i)), Sense::click());
        let hov = resp.hovered() || i == sel;
        if hov {
            p.rect_filled(rr, CornerRadius::same(5),
                          anim::dim(t.accent, 0.16 * a));
        }
        let (icon, tint) = match kind {
            0 => (MonoIcon::FolderOpen, t.accent),
            1 => (MonoIcon::Info, t.accent),
            _ => (MonoIcon::FolderOpen, t.text_sub),
        };
        let ir = Rect::from_min_size(
            egui::pos2(rr.left() + 8.0, rr.center().y - 7.0), egui::vec2(14.0, 14.0));
        mono_icon(d, &p, icon, ir, anim::dim(tint, a));
        let hint = path.to_string_lossy();
        let hint_w = (rr.width() * 0.42).min(240.0);
        let hint_s = fit(&p, &hint, 10.0, hint_w);
        let hint_measured = width(&p, &hint_s, 10.0);
        text(&p, egui::pos2(rr.right() - 8.0, rr.center().y), Align2::RIGHT_CENTER,
             &hint_s, 10.0, anim::dim(t.text_faint, a));
        let text_w = rr.width() - 32.0 - hint_measured - 16.0;
        let label = fit(&p, text_s, 11.5, text_w.max(40.0));
        text(&p, egui::pos2(ir.right() + 8.0, rr.center().y), Align2::LEFT_CENTER,
             &label, 11.5, anim::dim(t.text, a));
        if resp.clicked() {
            d.address = text_s.clone();
            if let Some(target) = address_target(text_s, cur) {
                d.address_editing = false;
                let leaf = d.active_leaf;
                emit(d, Action::Navigate { leaf, path: target });
            } else {
                crate::notify::push(format!("找不到该位置：{text_s}"), true);
            }
        }
    }
}

