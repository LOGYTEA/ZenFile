/// 粘贴冲突卡片：目标目录已有同名项。四个动作「取消 / 跳过 / 保留两者 /
/// 替换」，Enter 默认「替换」（与 Explorer 回车语义一致）。
fn draw_confirm_paste_conflict(d: &mut Draw, ctx: &Context) {
    let Some(crate::app::ConfirmKind::PasteConflict { leaf, n }) = d.confirm else { return; };
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 470.0_f32.min(sr.width() - 40.0).max(340.0);
    let h = 208.0_f32.min(sr.height() - 40.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, "zf-confirm-in", true, 0.20);
    let card = anim::rise(card0, a, 12.0);
    let mut actions: Vec<Action> = Vec::new();
    let _ = egui::Area::new(Id::new("zf-confirm"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((86.0 * a) as u8));
            for i in (1..=3).rev() {
                let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(sh, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let inner = card.shrink(22.0);
            let badge = Rect::from_min_size(inner.min, egui::vec2(38.0, 38.0));
            p.circle_filled(badge.center(), 19.0, anim::dim(t.danger, 0.16 * a));
            mono_icon(d, p, MonoIcon::Delete,
                      Rect::from_min_size(
                          egui::pos2(badge.left() + 9.0, badge.top() + 9.0),
                          egui::vec2(20.0, 20.0)),
                      anim::dim(t.danger, a));
            let tx = inner.left() + 50.0;
            text(p, egui::pos2(tx, inner.top() + 10.0), Align2::LEFT_CENTER,
                 "替换或跳过文件？", 15.0, anim::dim(t.text, a));
            text(p, egui::pos2(tx, inner.top() + 30.0), Align2::LEFT_CENTER,
                 "目标文件夹已包含同名项目", 10.5, anim::dim(t.text_faint, a));

            let line1 = if n == 1 {
                "目标文件夹中已存在 1 个同名项目。".to_string()
            } else {
                format!("目标文件夹中已存在 {} 个同名项目。", n)
            };
            let body = Rect::from_min_size(
                egui::pos2(inner.left(), inner.top() + 58.0),
                egui::vec2(inner.width(), 52.0));
            p.rect_filled(body, CornerRadius::same(7),
                          anim::dim(t.control_bg, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 18.0),
                 Align2::LEFT_CENTER,
                 &fit(p, &line1, 11.5, body.width() - 24.0), 11.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 37.0),
                 Align2::LEFT_CENTER, "「替换」将覆盖原有文件，此操作无法撤销。",
                 11.0, anim::dim(t.danger, a));

            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let (replace_w, keep_w, skip_w, cancel_w) =
                (72.0_f32, 84.0_f32, 72.0_f32, 84.0_f32);
            let replace_r = Rect::from_min_size(
                egui::pos2(foot.right() - replace_w, foot.top()),
                egui::vec2(replace_w, 34.0));
            let keep_r = Rect::from_min_size(
                egui::pos2(replace_r.left() - keep_w - 10.0, foot.top()),
                egui::vec2(keep_w, 34.0));
            let skip_r = Rect::from_min_size(
                egui::pos2(keep_r.left() - skip_w - 10.0, foot.top()),
                egui::vec2(skip_w, 34.0));
            let cancel_r = Rect::from_min_size(
                egui::pos2(skip_r.left() - cancel_w - 10.0, foot.top()),
                egui::vec2(cancel_w, 34.0));
            if confirm_button(d, ui, p, cancel_r, "取消", false, "cancel") {
                actions.push(Action::CloseConfirm);
            }
            if confirm_button(d, ui, p, skip_r, "跳过", false, "skip") {
                actions.push(Action::PasteSkip { leaf });
            }
            if confirm_button(d, ui, p, keep_r, "保留两者", false, "keep") {
                actions.push(Action::PasteKeepBoth { leaf });
            }
            if confirm_button(d, ui, p, replace_r, "替换", true, "replace") {
                actions.push(Action::PasteReplace { leaf });
            }
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { actions.push(Action::CloseConfirm); }
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseConfirm);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        actions.push(Action::PasteReplace { leaf });
    }
    for a in actions { emit(d, a); }
}

/// 「open 动词」模式的风险确认卡片。与回收站确认共用遮罩/卡片语言，但
/// 文案说明的是注册表风险，按钮是「取消 / 仍要启用」。
fn draw_confirm_folder_verb(d: &mut Draw, ctx: &Context) {
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 470.0_f32.min(sr.width() - 40.0).max(340.0);
    let h = 236.0_f32.min(sr.height() - 40.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, "zf-confirm-in", true, 0.20);
    let card = anim::rise(card0, a, 12.0);
    let mut actions: Vec<Action> = Vec::new();
    let _ = egui::Area::new(Id::new("zf-confirm-folder"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((86.0 * a) as u8));
            for i in (1..=3).rev() {
                let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(sh, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let inner = card.shrink(22.0);
            let badge = Rect::from_min_size(inner.min, egui::vec2(38.0, 38.0));
            p.circle_filled(badge.center(), 19.0, anim::dim(t.danger, 0.16 * a));
            mono_icon(d, p, MonoIcon::Shield,
                      Rect::from_min_size(
                          egui::pos2(badge.left() + 9.0, badge.top() + 9.0),
                          egui::vec2(20.0, 20.0)),
                      anim::dim(t.danger, a));
            let tx = inner.left() + 50.0;
            text(p, egui::pos2(tx, inner.top() + 10.0), Align2::LEFT_CENTER,
                 "启用「open 动词」接管？", 15.0, anim::dim(t.text, a));
            text(p, egui::pos2(tx, inner.top() + 30.0), Align2::LEFT_CENTER,
                 "该方式会改写系统的文件夹打开动词", 10.5,
                 anim::dim(t.text_faint, a));

            let body = Rect::from_min_size(
                egui::pos2(inner.left(), inner.top() + 58.0),
                egui::vec2(inner.width(), 76.0));
            p.rect_filled(body, CornerRadius::same(7), anim::dim(t.control_bg, a));
            let warn = "这将删除（并备份）Explorer 文件夹「打开」动词的 COM 委托标记。\
                        可能影响「在新标签页中打开」「打开新窗口」等派生操作；\
                        关闭接管时会自动还原。资源管理器可能需重启才能生效。";
            // 用真实字形度量折行：中英混排时按字宽估算会溢出卡片。
            let galley = p.layout(warn.to_owned(), body_font(11.5),
                                  anim::dim(t.text, a), body.width() - 24.0);
            let gpos = egui::pos2(body.left() + 12.0, body.top() + 8.0);
            // 裁到正文框内：文案比卡片长时不要画到卡片外面。
            let clip = ui.painter().with_clip_rect(body.shrink(4.0));
            clip.galley(gpos, galley, anim::dim(t.text, a));

            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let ok_w = 108.0;
            let cancel_w = 84.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - ok_w, foot.top()),
                egui::vec2(ok_w, 34.0));
            let cancel_r = Rect::from_min_size(
                egui::pos2(ok_r.left() - cancel_w - 10.0, foot.top()),
                egui::vec2(cancel_w, 34.0));
            if confirm_button(d, ui, p, cancel_r, "取消", false, "fvac") {
                actions.push(Action::CloseConfirm);
            }
            if confirm_button(d, ui, p, ok_r, "仍要启用", true, "fvok") {
                actions.push(Action::SetFolderOpenMode(2));
            }
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { actions.push(Action::CloseConfirm); }
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseConfirm);
    }
    for a in actions { emit(d, a); }
}

fn cloud_dialog_button(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    rect: Rect,
    label: &str,
    primary: bool,
    enabled: bool,
    id: Id,
) -> bool {
    let t = d.theme;
    let response = ui.interact(rect, id, Sense::click());
    let hover = anim::fade(d.ctx, id, enabled && response.hovered(), anim::HOVER);
    let pressed = anim::pressed_scale(
        d.ctx,
        id.with("pressed"),
        enabled && response.is_pointer_button_down_on(),
    );
    let rect = anim::scale(rect, pressed);
    let base = if primary { t.accent } else { t.control_bg };
    let fill = anim::mix(base, Color32::WHITE, hover * 0.12);
    p.rect_filled(
        rect,
        CornerRadius::same(7),
        if enabled { fill } else { anim::dim(fill, 0.38) },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(
            1.0_f32,
            if primary { t.accent } else { t.control_border },
        ),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        11.5,
        if enabled {
            if primary { t.on_accent } else { t.text }
        } else {
            anim::dim(t.text_sub, 0.55)
        },
    );
    enabled && ow_click(d, rect)
}

fn cloud_cookie_field(d: &mut Draw, ui: &mut Ui, rect: Rect, value: &mut String) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), t.list_bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, t.control_border),
        egui::StrokeKind::Inside,
    );
    let _ = ui.put(
        rect.shrink(4.0),
        egui::TextEdit::multiline(value)
            .id(Id::new("zf-cloud-cookie"))
            .frame(false)
            .hint_text("在此显式粘贴浏览器 Cookie")
            .font(body_font(11.0))
            .text_color(t.text)
            .desired_width(rect.width() - 8.0)
            .desired_rows(4),
    );
}

fn draw_cloud_login(d: &mut Draw, ctx: &Context) {
    let Some(mut dialog) = d.cloud_ui.dialog.take() else {
        return;
    };
    let error = d.cloud_ui.last_error.clone();
    let provider = dialog.provider.clone();
    let descriptor = crate::cloud::PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider);
    let fallback_name = {
        #[cfg(debug_assertions)]
        {
            if provider == "mock" {
                "mock（调试）"
            } else {
                "云盘"
            }
        }
        #[cfg(not(debug_assertions))]
        {
            "云盘"
        }
    };
    let provider_name = descriptor
        .map(|descriptor| descriptor.display_name)
        .unwrap_or(fallback_name);
    let methods = crate::cloud::ui::auth_methods(&provider);
    let risk_note = descriptor.and_then(|descriptor| descriptor.risk_note);
    let cookie_mode = dialog.method == crate::cloud::AuthMethod::BrowserCookie;
    let t = d.theme;
    let screen = ctx.screen_rect();
    let width = 460.0_f32.min(screen.width() - 40.0).max(360.0);
    let height: f32 = if cookie_mode { 520.0 } else { 446.0 };
    let height = height.min(screen.height() - 40.0).max(360.0);
    let card0 = Rect::from_center_size(screen.center(), egui::vec2(width, height));
    let open = anim::fade(ctx, ("cloud-login-open", &provider), true, anim::NORMAL);
    let card = anim::rise(card0, open, 12.0);
    let title_reveal = anim::since_change(
        ctx,
        ("cloud-login", &provider),
        &provider,
        anim::NORMAL,
    );

    let _ = egui::Area::new(Id::new("zf-cloud-login"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(screen.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_black_alpha((78.0 * open) as u8),
            );
            for i in (1..=3).rev() {
                let shadow = card
                    .expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(
                    shadow,
                    CornerRadius::same(14),
                    Color32::from_black_alpha((9.0 * open) as u8),
                );
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, open));
            p.rect_stroke(
                card,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, anim::dim(t.border, open)),
                egui::StrokeKind::Inside,
            );

            let inner = card.shrink(20.0);
            paint_icon(
                d,
                p,
                ColorIcon::Cloud,
                Rect::from_min_size(inner.min, egui::vec2(26.0, 26.0)),
            );
            let title = format!("登录 {provider_name}");
            text(
                p,
                egui::pos2(inner.left() + 36.0, inner.top() + 10.0 + (1.0 - title_reveal) * 6.0),
                Align2::LEFT_CENTER,
                &title,
                14.0,
                anim::dim(t.text, open * title_reveal),
            );
            let subtitle = risk_note.unwrap_or("凭据仅用于本次登录，不会写入 state.json");
            text(
                p,
                egui::pos2(inner.left() + 36.0, inner.top() + 31.0 + (1.0 - title_reveal) * 6.0),
                Align2::LEFT_CENTER,
                &fit(p, subtitle, 9.5, inner.width() - 76.0),
                9.5,
                anim::dim(t.text_sub, open * title_reveal),
            );
            let close = Rect::from_min_size(
                egui::pos2(inner.right() - 30.0, inner.top() + 2.0),
                egui::vec2(30.0, 30.0),
            );
            let close_hover = anim::fade(
                d.ctx,
                "cloud-login-close-hover",
                ui.rect_contains_pointer(close),
                anim::HOVER,
            );
            if close_hover > 0.001 {
                p.rect_filled(
                    close,
                    CornerRadius::same(6),
                    anim::dim(t.control_hover, close_hover),
                );
            }
            mono_icon(
                d,
                p,
                MonoIcon::Dismiss,
                Rect::from_min_size(
                    egui::pos2(close.center().x - 6.0, close.center().y - 6.0),
                    egui::vec2(12.0, 12.0),
                ),
                t.text_sub,
            );
            if ow_click(d, close) {
                emit(d, Action::CloseCloudLogin);
            }

            let tabs_y = inner.top() + 58.0;
            let tab_gap = 6.0;
            let tab_w = ((inner.width() - tab_gap * methods.len().saturating_sub(1) as f32)
                / methods.len().max(1) as f32)
                .max(40.0);
            for (index, method) in methods.iter().copied().enumerate() {
                let tab = Rect::from_min_size(
                    egui::pos2(inner.left() + index as f32 * (tab_w + tab_gap), tabs_y),
                    egui::vec2(tab_w, 30.0),
                );
                let selected = dialog.method == method;
                let response = ui.interact(
                    tab,
                    Id::new(("cloud-login-tab", &provider, crate::cloud::auth_method_label(method))),
                    Sense::click(),
                );
                let amount = anim::fade(
                    d.ctx,
                    ("cloud-login-tab-active", &provider, crate::cloud::auth_method_label(method)),
                    selected || response.hovered(),
                    anim::HOVER,
                );
                p.rect_filled(
                    tab,
                    CornerRadius::same(6),
                    anim::mix(t.control_bg, t.accent, amount),
                );
                text(
                    p,
                    tab.center(),
                    Align2::CENTER_CENTER,
                    crate::cloud::auth_method_label(method),
                    10.5,
                    anim::mix(t.text_sub, t.on_accent, amount),
                );
                if !dialog.busy && ow_click(d, tab) && !selected {
                    dialog.method = method;
                    dialog.submitted = false;
                    d.cloud_ui.last_error = None;
                    dialog.password.clear();
                    dialog.sms_code.clear();
                    dialog.cookie.clear();
                }
            }

            let body_y = tabs_y + 44.0;
            if dialog.busy {
                let waiting = Rect::from_min_size(
                    egui::pos2(inner.left(), body_y + 28.0),
                    egui::vec2(inner.width(), 74.0),
                );
                p.rect_filled(waiting, CornerRadius::same(8), t.control_bg);
                ai_dots(
                    p,
                    egui::pos2(waiting.center().x - 7.0, waiting.center().y - 8.0),
                    ctx.input(|input| input.time as f32),
                    t.accent,
                );
                text(
                    p,
                    egui::pos2(waiting.center().x, waiting.center().y + 14.0),
                    Align2::CENTER_CENTER,
                    "正在登录…",
                    11.0,
                    t.text_sub,
                );
            } else {
                match dialog.method {
                    crate::cloud::AuthMethod::Password => {
                        text(
                            p,
                            egui::pos2(inner.left(), body_y),
                            Align2::LEFT_CENTER,
                            "账号",
                            10.5,
                            t.text_sub,
                        );
                        let account = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 16.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            account,
                            Id::new("zf-cloud-account"),
                            &mut dialog.account,
                            "请输入账号",
                            false,
                        );
                        text(
                            p,
                            egui::pos2(inner.left(), body_y + 58.0),
                            Align2::LEFT_CENTER,
                            "密码",
                            10.5,
                            t.text_sub,
                        );
                        let password = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 74.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            password,
                            Id::new("zf-cloud-password"),
                            &mut dialog.password,
                            "请输入密码",
                            true,
                        );
                    }
                    crate::cloud::AuthMethod::Sms => {
                        text(
                            p,
                            egui::pos2(inner.left(), body_y),
                            Align2::LEFT_CENTER,
                            "手机号 / 账号",
                            10.5,
                            t.text_sub,
                        );
                        let account = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 16.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            account,
                            Id::new("zf-cloud-sms-account"),
                            &mut dialog.account,
                            "请输入手机号或账号",
                            false,
                        );
                        text(
                            p,
                            egui::pos2(inner.left(), body_y + 58.0),
                            Align2::LEFT_CENTER,
                            "短信验证码",
                            10.5,
                            t.text_sub,
                        );
                        let code = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 74.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            code,
                            Id::new("zf-cloud-sms-code"),
                            &mut dialog.sms_code,
                            "请输入验证码",
                            false,
                        );
                    }
                    crate::cloud::AuthMethod::BrowserCookie => {
                        let browser = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y),
                            egui::vec2(inner.width(), 30.0),
                        );
                        if cloud_dialog_button(
                            d,
                            ui,
                            p,
                            browser,
                            "打开浏览器登录",
                            false,
                            true,
                            Id::new("zf-cloud-open-browser"),
                        ) {
                            emit(
                                d,
                                Action::OpenCloudBrowser {
                                    provider: provider.clone(),
                                },
                            );
                        }
                        text(
                            p,
                            egui::pos2(inner.left(), body_y + 44.0),
                            Align2::LEFT_CENTER,
                            "Cookie",
                            10.5,
                            t.text_sub,
                        );
                        let cookie = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 60.0),
                            egui::vec2(inner.width(), 104.0),
                        );
                        cloud_cookie_field(d, ui, cookie, &mut dialog.cookie);
                    }
                }
            }

            if let Some(message) = error.as_deref() {
                text(
                    p,
                    egui::pos2(inner.left(), inner.bottom() - 58.0),
                    Align2::LEFT_CENTER,
                    &fit(p, message, 10.5, inner.width()),
                    10.5,
                    t.danger,
                );
            }
            let footer = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0),
            );
            let login_width = 96.0;
            let login = Rect::from_min_size(
                egui::pos2(footer.right() - login_width, footer.top()),
                egui::vec2(login_width, 34.0),
            );
            let cancel = login.translate(egui::vec2(-(login_width + 10.0), 0.0));
            if cloud_dialog_button(
                d,
                ui,
                p,
                cancel,
                "取消",
                false,
                true,
                Id::new("zf-cloud-login-cancel"),
            ) {
                emit(d, Action::CloseCloudLogin);
            }
            let can_login = !dialog.busy
                && match dialog.method {
                    crate::cloud::AuthMethod::Password => {
                        !dialog.account.trim().is_empty() && !dialog.password.is_empty()
                    }
                    crate::cloud::AuthMethod::Sms => {
                        !dialog.account.trim().is_empty() && !dialog.sms_code.is_empty()
                    }
                    crate::cloud::AuthMethod::BrowserCookie => !dialog.cookie.trim().is_empty(),
                };
            if cloud_dialog_button(
                d,
                ui,
                p,
                login,
                if dialog.busy { "登录中…" } else { "登录" },
                true,
                can_login,
                Id::new("zf-cloud-login-submit"),
            ) {
                emit(d, Action::CloudLoginSubmit);
            }
            let outside = ctx.input(|input| {
                input.pointer.primary_released()
                    && input
                        .pointer
                        .latest_pos()
                        .map(|point| !card.contains(point))
                        .unwrap_or(false)
            });
            if outside {
                emit(d, Action::CloseCloudLogin);
            }
        });

    d.cloud_ui.dialog = Some(dialog);
    if d.cloud_ui.is_busy() {
        ctx.request_repaint_after(Duration::from_millis(33));
    }
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        emit(d, Action::CloseCloudLogin);
    }
}

fn draw_cloud_logout_confirm(d: &mut Draw, ctx: &Context) {
    let Some(provider) = d.cloud_ui.logout_confirm.clone() else {
        return;
    };
    let provider_name = crate::cloud::PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider)
        .map(|descriptor| descriptor.display_name)
        .unwrap_or(provider.as_str());
    let t = d.theme;
    let screen = ctx.screen_rect();
    let width = 380.0_f32.min(screen.width() - 40.0).max(300.0);
    let height = 178.0_f32.min(screen.height() - 40.0).max(150.0);
    let card0 = Rect::from_center_size(screen.center(), egui::vec2(width, height));
    let open = anim::fade(
        ctx,
        ("cloud-logout-open", &provider),
        true,
        CLOUD_LOGOUT_ANIM_SECONDS,
    );
    let card = anim::rise(card0, open, CLOUD_LOGOUT_RISE_PX);

    let _ = egui::Area::new(Id::new("zf-cloud-logout-confirm"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(screen.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_black_alpha((78.0 * open) as u8),
            );
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, open));
            p.rect_stroke(
                card,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, anim::dim(t.border, open)),
                egui::StrokeKind::Inside,
            );

            let inner = card.shrink(20.0);
            text(
                p,
                egui::pos2(inner.left(), inner.top() + 4.0),
                Align2::LEFT_CENTER,
                &format!("退出 {provider_name}？"),
                14.0,
                anim::dim(t.text, open),
            );
            text(
                p,
                egui::pos2(inner.left(), inner.top() + 36.0),
                Align2::LEFT_CENTER,
                "将删除本机保存的云盘会话，并清理该账号的目录缓存。",
                10.5,
                anim::dim(t.text_sub, open),
            );
            text(
                p,
                egui::pos2(inner.left(), inner.top() + 56.0),
                Align2::LEFT_CENTER,
                "云端文件不会被删除。此操作需要再次确认。",
                10.5,
                anim::dim(t.text_sub, open),
            );

            let button_w = 92.0;
            let button_h = 34.0;
            let confirm = Rect::from_min_size(
                egui::pos2(inner.right() - button_w, inner.bottom() - button_h),
                egui::vec2(button_w, button_h),
            );
            let cancel = confirm.translate(egui::vec2(-(button_w + 10.0), 0.0));
            if cloud_dialog_button(
                d,
                ui,
                p,
                cancel,
                "取消",
                false,
                true,
                Id::new("zf-cloud-logout-cancel"),
            ) {
                emit(d, Action::CloudLogoutCancel);
            }
            if cloud_dialog_button(
                d,
                ui,
                p,
                confirm,
                "确认退出",
                true,
                true,
                Id::new("zf-cloud-logout-confirm"),
            ) {
                emit(
                    d,
                    Action::CloudLogoutConfirm {
                        provider: provider.clone(),
                    },
                );
            }
            let outside = ctx.input(|input| {
                input.pointer.primary_released()
                    && input
                        .pointer
                        .latest_pos()
                        .map(|point| !card.contains(point))
                        .unwrap_or(false)
            });
            if outside {
                emit(d, Action::CloudLogoutCancel);
            }
        });
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        emit(d, Action::CloudLogoutCancel);
    }
}

/// 主窗口内的「打开方式」对话框：一层遮罩 + 居中卡片，不是独立 OS 视口。
/// 打开期间 Draw.clicks_blocked 为真，底层文件列表不会误吃同一次点击；
/// 对话框内部用自己的命中判定，绕开该门控。
fn ow_click(d: &Draw, r: Rect) -> bool {
    d.ctx.input(|i| {
        i.pointer.primary_released()
            && i.pointer.latest_pos().is_some_and(|q| r.contains(q))
    })
}

fn ow_button(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, label: &str,
             primary: bool, enabled: bool, key: &str) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("zf-ow-btn", key)), Sense::click());
    let hv = anim::fade(d.ctx, ("zf-ow-btn-h", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("zf-ow-btn-p", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = if primary {
        anim::mix(t.accent, Color32::WHITE, hv * 0.16)
    } else {
        anim::mix(t.control_bg, t.control_hover, hv)
    };
    p.rect_filled(rr, CornerRadius::same(7),
                  if enabled { bg } else { anim::dim(bg, 0.4) });
    p.rect_stroke(rr, CornerRadius::same(7),
                  Stroke::new(1.0_f32, if primary { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if enabled {
             if primary { t.on_accent } else { t.text }
         } else { anim::dim(t.text_sub, 0.6) });
    enabled && ow_click(d, r)
}

/// 候选应用图标：优先用 exe 自己的真实图标，DLL 拿不到时回退内置彩色图标。
fn paint_choice_icon(d: &mut Draw, p: &Painter, c: &crate::openwith::AppChoice,
                     r: Rect, a: f32) {
    if let Some(tex) = crate::openwith::icon_texture(d.ctx, &c.exe) {
        p.image(tex.id(), r,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::from_white_alpha((255.0 * a).clamp(0.0, 255.0) as u8));
    } else {
        paint_icon(d, p, c.icon, r);
    }
}

fn draw_open_with(d: &mut Draw, ctx: &Context) {
    let Some(dlg) = d.open_with.clone() else { return; };
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 476.0_f32.min(sr.width() - 40.0).max(360.0);
    let h = 468.0_f32.min(sr.height() - 40.0).max(380.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, ("zf-ow-in", dlg.path.clone()), true, 0.22);
    let card = anim::rise(card0, a, 14.0);
    let ext = crate::openwith::ext_key(&dlg.path);
    let fname = dlg.path.file_name()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文件".to_owned());

    let _ = egui::Area::new(Id::new("zf-open-with"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            // 占满画布，保证 painter 的裁剪矩形覆盖整张卡片。
            let (_, full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((78.0 * a) as u8));
            // 三层柔和投影，不用描边来制造层次。
            for i in (1..=3).rev() {
                let s = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(s, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let pad = 20.0;
            let inner = card.shrink(pad);
            // ---- 标题 ---------------------------------------------------
            let head = Rect::from_min_size(inner.min, egui::vec2(inner.width(), 46.0));
            paint_icon(d, p, ColorIcon::for_path(&dlg.path),
                       Rect::from_min_size(egui::pos2(head.left(), head.top() + 3.0),
                                          egui::vec2(24.0, 24.0)));
            text(p, egui::pos2(head.left() + 34.0, head.top() + 12.0),
                 Align2::LEFT_CENTER, "你要如何打开这个文件？", 13.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(head.left() + 34.0, head.top() + 32.0),
                 Align2::LEFT_CENTER, "选择要使用的应用", 10.0,
                 anim::dim(t.text_sub, a));
            let cr = Rect::from_min_size(
                egui::pos2(head.right() - 30.0, head.top() + 3.0), egui::vec2(30.0, 30.0));
            let cresp = ui.interact(cr, Id::new("zf-ow-close"), Sense::click());
            let chv = anim::fade(d.ctx, "zf-ow-close-h", cresp.hovered(), anim::HOVER);
            if chv > 0.001 {
                p.rect_filled(cr, CornerRadius::same(6),
                              anim::dim(t.control_hover, chv * a));
            }
            mono_icon(d, p, MonoIcon::Dismiss,
                      Rect::from_min_size(egui::pos2(cr.center().x - 6.0, cr.center().y - 6.0),
                                         egui::vec2(12.0, 12.0)),
                      anim::dim(t.text_sub, a));
            if ow_click(d, cr) { emit(d, Action::OpenWithClose); }

            // ---- 文件信息条 ---------------------------------------------
            let file_r = Rect::from_min_size(
                egui::pos2(inner.left(), head.bottom() + 6.0),
                egui::vec2(inner.width(), 48.0));
            p.rect_filled(file_r, CornerRadius::same(8),
                          anim::dim(t.control_bg, a));
            paint_icon(d, p, ColorIcon::for_path(&dlg.path),
                       Rect::from_min_size(
                           egui::pos2(file_r.left() + 12.0, file_r.center().y - 13.0),
                           egui::vec2(26.0, 26.0)));
            text(p, egui::pos2(file_r.left() + 48.0, file_r.center().y - 8.0),
                 Align2::LEFT_CENTER,
                 &fit(p, &fname, 11.5, file_r.width() - 130.0), 11.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(file_r.left() + 48.0, file_r.center().y + 9.0),
                 Align2::LEFT_CENTER, "选择一次要使用的应用", 9.5,
                 anim::dim(t.text_faint, a));
            let ext_label = if ext.is_empty() { "文件".to_owned() }
                            else { format!(".{ext}") };
            let ew = width(p, &ext_label, 10.0) + 18.0;
            let er = Rect::from_min_size(
                egui::pos2(file_r.right() - ew - 12.0, file_r.center().y - 11.0),
                egui::vec2(ew, 22.0));
            p.rect_filled(er, CornerRadius::same(6), anim::dim(t.accent, 0.16 * a));
            text(p, er.center(), Align2::CENTER_CENTER, &ext_label, 10.0,
                 anim::dim(t.accent, a));

            // ---- 候选列表 -----------------------------------------------
            let lab_r = Rect::from_min_size(
                egui::pos2(inner.left(), file_r.bottom() + 12.0),
                egui::vec2(inner.width(), 18.0));
            text(p, egui::pos2(lab_r.left() + 2.0, lab_r.center().y),
                 Align2::LEFT_CENTER, "应用", 10.5, anim::dim(t.text_sub, a));
            text(p, egui::pos2(lab_r.right() - 2.0, lab_r.center().y),
                 Align2::RIGHT_CENTER, &format!("{} 个可选", dlg.choices.len()),
                 9.5, anim::dim(t.text_faint, a));

            let list_r = Rect::from_min_size(
                egui::pos2(inner.left(), lab_r.bottom() + 4.0),
                egui::vec2(inner.width(), 186.0));
            p.rect_filled(list_r, CornerRadius::same(8),
                          anim::dim(t.chrome, a));
            let mut picked: Option<usize> = None;
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(list_r.shrink(4.0)), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("zf-open-with-list")
                    .max_height(list_r.height() - 8.0)
                    .animated(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, c) in dlg.choices.iter().enumerate() {
                            let (row, _) = ui.allocate_exact_size(
                                egui::vec2(list_r.width() - 8.0, 44.0), Sense::hover());
                            let rr = row.shrink2(egui::vec2(3.0, 2.0));
                            let qp = ui.painter().clone();
                            let q = &qp;
                            let resp = ui.interact(rr, Id::new(("zf-ow-row", i)), Sense::click());
                            let sel = i == dlg.selected;
                            // 切换时旧行淡出、新行淡入，左侧指示条随之生长；
                            // 不依赖滚动偏移，滚到哪一行都保持过渡。
                            let sa = anim::fade(d.ctx, ("zf-ow-sel", i), sel, 0.20);
                            let hv = anim::fade(d.ctx, ("zf-ow-row-h", i),
                                                resp.hovered(), anim::HOVER);
                            let bg = anim::mix(
                                anim::dim(t.control_hover, hv * 0.6 * a),
                                anim::dim(t.accent, 0.15 * a), sa);
                            if sa > 0.001 || hv > 0.001 {
                                q.rect_filled(rr, CornerRadius::same(6), bg);
                            }
                            if sa > 0.001 {
                                let bh = (rr.height() - 16.0) * sa;
                                q.rect_filled(Rect::from_min_size(
                                    egui::pos2(rr.left() + 1.0, rr.center().y - bh / 2.0),
                                    egui::vec2(3.0, bh)),
                                    CornerRadius::same(2),
                                    anim::dim(t.accent, sa * a));
                            }
                            paint_choice_icon(d, q, c,
                                Rect::from_min_size(
                                    egui::pos2(rr.left() + 12.0, rr.center().y - 13.0),
                                    egui::vec2(26.0, 26.0)), a);
                            text(q, egui::pos2(rr.left() + 48.0, rr.center().y - 8.0),
                                 Align2::LEFT_CENTER,
                                 &fit(q, &c.name, 11.5, rr.width() - 130.0), 11.5,
                                 anim::dim(t.text, a));
                            let sub = c.exe.file_name()
                                .map(|x| x.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            text(q, egui::pos2(rr.left() + 48.0, rr.center().y + 8.0),
                                 Align2::LEFT_CENTER,
                                 &fit(q, &sub, 9.5, rr.width() - 130.0), 9.5,
                                 anim::dim(t.text_faint, a));
                            if c.recommended {
                                let tw = width(q, "推荐", 9.0) + 14.0;
                                let tr = Rect::from_min_size(
                                    egui::pos2(rr.right() - tw - 10.0, rr.center().y - 9.0),
                                    egui::vec2(tw, 18.0));
                                // 与「确定」按钮同一套高对比配色：实心强调色底
                                // + on_accent 文字，叠在蓝色选中行上也清晰。
                                q.rect_filled(tr, CornerRadius::same(5),
                                              anim::dim(t.accent, a));
                                text(q, tr.center(), Align2::CENTER_CENTER, "推荐", 9.0,
                                     anim::dim(t.on_accent, a));
                            }
                            // 命中判定完全交给 egui：raw 坐标与 ScrollArea 内容
                            // 坐标可能错位，曾把点击落到第 6 行（资源管理器）。
                            // 整轮只记录一次，循环外统一派发。
                            let released = d.ctx.input(|i| i.pointer.primary_released());
                            if resp.clicked() || (picked.is_none() && released && resp.contains_pointer()) {
                                picked = Some(i);
                            }
                        }
                    });
            });
            if let Some(i) = picked { emit(d, Action::OpenWithPick(i)); }

            // ---- 浏览 / 始终使用 ---------------------------------------
            // 这处「浏览」是非阻塞选择器：等待中只画进度，App 侧忽略重复点击。
            let picking = d.pick_ui.openwith_picking;
            let browse_r = Rect::from_min_size(
                egui::pos2(inner.left(), list_r.bottom() + 8.0),
                egui::vec2(inner.width(), 32.0));
            let br = ui.interact(browse_r, Id::new("zf-ow-browse"), Sense::click());
            let bhv = anim::fade(d.ctx, "zf-ow-browse-h", br.hovered(), anim::HOVER);
            p.rect_stroke(browse_r, CornerRadius::same(7),
                          Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                          egui::StrokeKind::Inside);
            if bhv > 0.001 {
                p.rect_filled(browse_r, CornerRadius::same(7),
                              anim::dim(t.control_hover, bhv * 0.7 * a));
            }
            mono_icon(d, p, MonoIcon::Add,
                      Rect::from_min_size(
                          egui::pos2(browse_r.left() + 10.0, browse_r.center().y - 7.0),
                          egui::vec2(14.0, 14.0)),
                      anim::dim(t.text_sub, if picking { 0.45 } else { a }));
            // 「浏览」这一行同时是这处非阻塞选择器的反馈位：
            //   * 等待中 → 文案变「正在等待选择…」+ 三点跳动 + 右侧呼吸点；
            //   * 出结果 → 右侧淡入一句页内提示（成功用强调色，取消用次要色），
            //     4 s 内淡出。都不弹阻塞框，也不新增行。
            let browse_label = if picking {
                let dots = ".".repeat(((d.pick_ui.openwith_secs / 0.35) as i32)
                    .rem_euclid(4) as usize);
                format!("正在等待选择{dots}")
            } else {
                "在这台电脑上选择其它应用…".to_owned()
            };
            text(p, egui::pos2(browse_r.left() + 32.0, browse_r.center().y),
                 Align2::LEFT_CENTER, &browse_label, 10.5,
                 anim::dim(if picking { t.accent } else { t.text_sub }, a));
            if picking {
                let now = d.ctx.input(|i| i.time);
                let pulse = 0.45 + 0.55
                    * ((now * std::f64::consts::TAU / 1.2).sin() as f32 * 0.5 + 0.5);
                p.circle_filled(
                    egui::pos2(browse_r.right() - 12.0, browse_r.center().y), 3.5,
                    anim::dim(t.accent, pulse * a));
                // 点跳动期间才请帧，等待结束立刻停。
                d.ctx.request_repaint_after(Duration::from_millis(33));
            } else if let Some((msg, age, ok)) = d.pick_ui.openwith_notice.as_ref() {
                if *age < 4.0 {
                    let enter = anim::enter(
                        d.ctx, ("zf-ow-pick-notice", msg.as_str()), 0.0, 0.22);
                    let alpha = if *age > 3.2 {
                        (1.0 - (*age - 3.2) / 0.8).clamp(0.0, 1.0)
                    } else { 1.0 };
                    let col = if *ok { t.accent } else { t.text_sub };
                    let label = fit(p, msg, 10.0, browse_r.width() * 0.56);
                    text(p, egui::pos2(browse_r.right() - 10.0,
                                       browse_r.center().y - (1.0 - enter) * 4.0),
                         Align2::RIGHT_CENTER, &label, 10.0,
                         anim::dim(col, alpha * enter * a));
                    d.ctx.request_repaint_after(Duration::from_millis(50));
                }
            }
            // 等待中再点也没用（App 侧按槽位忽略重复请求，不叠加），这里照常
            // 发出点击，保证「点了有反馈」不会因为静默失败而更困惑。
            if ow_click(d, browse_r) { emit(d, Action::OpenWithBrowse); }

            let chk_r = Rect::from_min_size(
                egui::pos2(inner.left(), browse_r.bottom() + 8.0),
                egui::vec2(inner.width(), 26.0));
            let box_r = Rect::from_min_size(
                egui::pos2(chk_r.left() + 2.0, chk_r.center().y - 8.0),
                egui::vec2(16.0, 16.0));
            let ckr = ui.interact(chk_r, Id::new("zf-ow-always"), Sense::click());
            let kv = anim::fade(d.ctx, "zf-ow-always-a", dlg.always, anim::HOVER);
            p.rect_filled(box_r, CornerRadius::same(4),
                          anim::mix(t.control_bg, t.accent, kv));
            p.rect_stroke(box_r, CornerRadius::same(4),
                          Stroke::new(1.0_f32,
                                      anim::mix(t.control_border, t.accent, kv)),
                          egui::StrokeKind::Inside);
            if kv > 0.05 {
                let k = box_r.center();
                p.line_segment([egui::pos2(k.x - 4.0, k.y), egui::pos2(k.x - 1.0, k.y + 3.0)],
                               Stroke::new(2.0_f32, anim::dim(t.on_accent, kv)));
                p.line_segment([egui::pos2(k.x - 1.0, k.y + 3.0), egui::pos2(k.x + 5.0, k.y - 4.0)],
                               Stroke::new(2.0_f32, anim::dim(t.on_accent, kv)));
            }
            let always_label = if ext.is_empty() {
                "始终使用此应用打开此类文件".to_owned()
            } else { format!("始终使用此应用打开 .{ext} 文件") };
            text(p, egui::pos2(chk_r.left() + 26.0, chk_r.center().y),
                 Align2::LEFT_CENTER, &always_label, 10.5, anim::dim(t.text, a));
            if ow_click(d, chk_r) { emit(d, Action::OpenWithToggleAlways); }
            let _ = ckr;

            // ---- 底部按钮 -----------------------------------------------
            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let bw = 96.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - bw, foot.top()), egui::vec2(bw, 34.0));
            let cancel_r = ok_r.translate(egui::vec2(-(bw + 10.0), 0.0));
            if ow_button(d, ui, p, cancel_r, "取消", false, true, "cancel") {
                emit(d, Action::OpenWithClose);
            }
            let can_ok = dlg.chosen().is_some();
            if ow_button(d, ui, p, ok_r, "确定", true, can_ok, "ok") {
                emit(d, Action::OpenWithConfirm);
            }
            // 点遮罩（卡片外）关闭；卡片内由各控件自己处理。
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { emit(d, Action::OpenWithClose); }
            let _ = full;
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        emit(d, Action::OpenWithClose);
    }
}

fn draw_restore_prompt(d: &mut Draw, ctx: &Context) {
    if d.ask_restore.is_empty() { return; }
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 356.0;
    let h = 126.0;
    let pos = egui::pos2(sr.center().x - w / 2.0, sr.center().y - h / 2.0);
    let _ = egui::Area::new(Id::new("zf-restore"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme, 1.0, false, false, false, false, None, None, |ui| {
                ui.set_width(w - 14.0);
                let p = ui.painter().clone();
                let head = ui.cursor().min;
                text(&p, egui::pos2(head.x + 4.0, head.y + 14.0),
                     Align2::LEFT_CENTER, "恢复上次会话？", 13.0, t.text);
                text(&p, egui::pos2(head.x + 4.0, head.y + 36.0),
                     Align2::LEFT_CENTER,
                     &format!("检测到 {} 个上次打开的标签页", d.ask_restore.len()),
                     10.5, t.text_sub);
                let (_, _) = ui.allocate_exact_size(egui::vec2(w - 14.0, 52.0), Sense::hover());
                let r = Rect::from_min_size(ui.cursor().min, egui::vec2(w - 14.0, 30.0));
                let bw = (r.width() - 8.0) / 2.0;
                layout_button(d, ui, &p,
                    Rect::from_min_size(r.min, egui::vec2(bw, 30.0)),
                    "恢复标签页", MonoIcon::Refresh, "restore-session", Action::RestoreSession);
                layout_button(d, ui, &p,
                    Rect::from_min_size(egui::pos2(r.left() + bw + 8.0, r.top()), egui::vec2(bw, 30.0)),
                    "全新标签", MonoIcon::Add, "dismiss-restore", Action::DismissRestore);
                let (_, _) = ui.allocate_exact_size(egui::vec2(w - 14.0, 30.0), Sense::hover());
            });
        });
}


/// 千分位，用于索引条目计数。
fn grouped_count(n: u64) -> String {
    let mut out = String::new();
    for (i, c) in n.to_string().chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 { out.push(','); }
        out.push(c);
    }
    out.chars().rev().collect()
}

/// 从索引状态 JSON 里取一行人话，作为搜索框 hint。
fn index_status_brief(status: &str) -> String {
    let n = status.find("\"entries\":")
        .and_then(|i| status[i + 10..].split([',', '}']).next())
        .and_then(|x| x.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let running = status.contains("\"running\":true")
        || status.contains("\"state\":\"scanning\"");
    if running {
        format!("正在建立索引 · 已收录 {} 项", grouped_count(n))
    } else if n == 0 {
        "索引为空 · 到插件设置点「立即重建」".to_owned()
    } else {
        format!("已索引 {} 项", grouped_count(n))
    }
}




fn draw_search_panel(d: &mut Draw, ctx: &Context, tree: &Node) {
    if !d.search_panel { return; }
    let Some(sr) = d.press.search_rect else { return; };
    let t = d.theme;
    let w = 276.0;
    let h = 272.0;
    let pos = egui::pos2((sr.right() - w).max(4.0), sr.bottom() + 4.0);
    let panel = Rect::from_min_size(pos, egui::vec2(w, h));
    let outside = ctx.input(|i| {
        i.pointer.primary_released() && i.pointer.latest_pos()
            .is_some_and(|q| !panel.contains(q) && !sr.contains(q))
    });
    if outside { emit(d, Action::ToggleSearchPanel); return; }

    let opt = tree.pane(d.active_leaf).map(|p| p.tab().view.search).unwrap_or_default();
    let _ = egui::Area::new(Id::new("zf-search-panel"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme, 1.0, false, false, false, false, None, None, |ui| {
                ui.set_width(w - 14.0);
                let (r, _) = ui.allocate_exact_size(
                    egui::vec2(w - 14.0, h - 14.0), Sense::hover());
                let p = ui.painter().clone();
                let b = r.min;
                text(&p, egui::pos2(b.x + 4.0, b.y + 10.0), Align2::LEFT_CENTER,
                     "高级搜索", 12.0, t.text);
                let close_r = Rect::from_min_size(
                    egui::pos2(r.right() - 22.0, b.y + 2.0), egui::vec2(20.0, 18.0));
                let cr = ui.interact(close_r, ui.id().with("sr-close"), Sense::click());
                let cir = Rect::from_min_size(
                    egui::pos2(close_r.center().x - 5.0, close_r.center().y - 5.0),
                    egui::vec2(10.0, 10.0));
                mono_icon(d, &p, MonoIcon::Dismiss, cir, t.text_sub);
                if released_r(d, &cr) { emit(d, Action::ToggleSearchPanel); }

                text(&p, egui::pos2(b.x + 4.0, b.y + 32.0), Align2::LEFT_CENTER,
                     "类型", 10.5, t.text_faint);
                let kinds: [(&str, Option<FileKind>); 7] = [
                    ("全部", None), ("文件夹", Some(FileKind::Folder)),
                    ("图片", Some(FileKind::Image)), ("文档", Some(FileKind::Document)),
                    ("视频", Some(FileKind::Video)), ("音频", Some(FileKind::Audio)),
                    ("压缩包", Some(FileKind::Archive)),
                ];
                let cw = (r.width() - 12.0) / 4.0;
                for (i, (label, kind)) in kinds.iter().enumerate() {
                    let cr = Rect::from_min_size(
                        egui::pos2(b.x + (i % 4) as f32 * (cw + 4.0),
                                   b.y + 42.0 + (i / 4) as f32 * 26.0),
                        egui::vec2(cw, 22.0));
                    let mut o = opt; o.kind = *kind;
                    search_chip(d, ui, cr, label, opt.kind == *kind,
                                Action::SetSearchOptions(o));
                }

                text(&p, egui::pos2(b.x + 4.0, b.y + 102.0), Align2::LEFT_CENTER,
                     "最小大小", 10.5, t.text_faint);
                let sizes: [(&str, u32); 4] = [
                    ("不限", 0), ("> 1 MB", 1024), ("> 10 MB", 10240), ("> 100 MB", 102400),
                ];
                for (i, (label, kb)) in sizes.iter().enumerate() {
                    let cr = Rect::from_min_size(
                        egui::pos2(b.x + i as f32 * (cw + 4.0), b.y + 112.0),
                        egui::vec2(cw, 22.0));
                    let mut o = opt; o.min_kb = *kb;
                    search_chip(d, ui, cr, label, opt.min_kb == *kb,
                                Action::SetSearchOptions(o));
                }

                let case_r = Rect::from_min_size(
                    egui::pos2(b.x, b.y + 144.0), egui::vec2(r.width() * 0.55, 24.0));
                let case_resp = ui.interact(case_r, ui.id().with("sr-case"), Sense::click());
                let on = opt.case_sensitive;
                p.rect_filled(Rect::from_min_size(
                    egui::pos2(case_r.left() + 4.0, case_r.center().y - 7.0),
                    egui::vec2(14.0, 14.0)), CornerRadius::same(3),
                    if on { t.accent } else { t.control_bg });
                text(&p, egui::pos2(case_r.left() + 24.0, case_r.center().y),
                     Align2::LEFT_CENTER, "区分大小写", 10.5, t.text_sub);
                if released_r(d, &case_resp) {
                    let mut o = opt; o.case_sensitive = !on;
                    emit(d, Action::SetSearchOptions(o));
                }

                let clear_r = Rect::from_min_size(
                    egui::pos2(b.x + r.width() * 0.58, b.y + 144.0),
                    egui::vec2(r.width() * 0.42, 24.0));
                search_chip(d, ui, clear_r, "清除全部", false,
                            Action::SetSearchOptions(SearchOptions::default()));
                // Recursive search switch.
                let rec_r = Rect::from_min_size(
                    egui::pos2(b.x, b.y + 172.0), egui::vec2(r.width(), 24.0));
                let rec_resp = ui.interact(rec_r, ui.id().with("sr-recursive"), Sense::click());
                let rec_on = opt.recursive;
                let rec_hv = anim::fade(d.ctx, "sr-rec-hov", rec_resp.hovered(), anim::HOVER);
                if rec_hv > 0.001 {
                    p.rect_filled(rec_r, CornerRadius::same(5),
                                  anim::dim(t.control_bg, rec_hv * 0.6));
                }
                p.rect_filled(Rect::from_min_size(
                        egui::pos2(rec_r.left() + 4.0, rec_r.center().y - 7.0),
                        egui::vec2(14.0, 14.0)), CornerRadius::same(3),
                    if rec_on { t.accent } else { t.control_bg });
                p.rect_stroke(Rect::from_min_size(
                        egui::pos2(rec_r.left() + 4.0, rec_r.center().y - 7.0),
                        egui::vec2(14.0, 14.0)), CornerRadius::same(3),
                    Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
                if rec_on {
                    paint_check(&p, egui::pos2(rec_r.left() + 11.0, rec_r.center().y),
                                10.0, Color32::WHITE);
                }
                text(&p, egui::pos2(rec_r.left() + 24.0, rec_r.center().y),
                     Align2::LEFT_CENTER, "递归搜索子文件夹", 10.5, t.text_sub);
                if released_r(d, &rec_resp) {
                    let mut o = opt; o.recursive = !rec_on;
                    emit(d, Action::SetSearchOptions(o));
                }

                text(&p, egui::pos2(b.x + 4.0, b.y + 214.0), Align2::LEFT_CENTER,
                     "条件与搜索词作用于当前目录，递归时含子文件夹", 9.5, t.text_faint);
            });
        });
}

// ---------------------------------------------------------------------------
// popup menus
// ---------------------------------------------------------------------------

/// 独立菜单窗口的显隐闸门：保证「圆角区域」与窗口**当前的真实尺寸**一致。
///
/// 为什么必须有这一步：Win10 的 glow 交换链没有逐像素 alpha，独立窗口的
/// 清屏色是不透明黑，卡片圆角之外的像素就是纯黑楔形（用户说的「边角黑色
/// 不明物」）。唯一能让那圈像素真透明的手段是 `SetWindowRgn` 圆角裁剪。
/// 因此每次区域都按 OS 窗口的真实客户区重建，尺寸一变就重装，重装成功才
/// 允许显示；实测装区域这一帧窗口都还处在隐藏的预热帧里。
/// 返回这一帧真正要传给 `ViewportBuilder` 的显隐。
/// 弹层窗口的「借背景」底：抓窗口背后（弹层还在隐藏时）的真实屏幕像素，
/// 铺成整窗底层贴图，卡片自绘的圆角抗锯齿边叠在它上面。
///
/// Win10 的 glow 交换链没有逐像素 alpha，`SetWindowRgn` 只能给出像素级锯齿
/// 的硬边 —— 这就是「右上角脏、坑坑洼洼」。改用背景贴图后，卡片圆角的
/// 抗锯齿像素混的是**真实背景色**，肉眼与真透明一致。抓不到就返回 `None`，
/// 调用点退回整窗纯色铺底（旧行为，不会出现黑角）。
fn menu_patch(ctx: &Context, title: &str, slot: Id, hidden: bool) -> Option<egui::TextureHandle> {
    let cached = ctx.data_mut(|d| d.get_temp::<egui::TextureHandle>(slot));
    if !hidden {
        return cached;
    }
    let Some((rect, rgba)) = crate::tray::capture_client_rgba(title) else {
        return cached;
    };
    let (w, h) = (rect[2].max(1) as usize, rect[3].max(1) as usize);
    if rgba.len() < w * h * 4 {
        return cached;
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
    let tex = ctx.load_texture(title, img, egui::TextureOptions::NEAREST);
    ctx.data_mut(|d| d.insert_temp(slot, tex.clone()));
    Some(tex)
}

fn menu_window_vis(ctx: &Context, title: &str, slot: Id, _wsz: [f32; 2], want_vis: bool) -> bool {
    /// `w`/`h` 是窗口真实客户区像素尺寸；`settle` 是「尺寸已稳定」的帧数；
    /// `want` 记录上一次是否要显示，用来在每次新开菜单时强制留一帧隐藏帧
    /// 给 `menu_patch` 抓背景；`wait` 是「等窗口出现的帧数」，窗口迟迟建不
    /// 出来时用来兜底显示（宁可丢了圆角，也不能让菜单打不开）。
    #[derive(Clone, Copy, Default)]
    struct St {
        w: i32,
        h: i32,
        settle: u8,
        want: bool,
        wait: u8,
    }
    let mut st = ctx.data_mut(|d| d.get_temp::<St>(slot).unwrap_or_default());
    if want_vis && !st.want {
        st.settle = 0;
        st.wait = 0;
    }
    st.want = want_vis;
    // 必须以 OS 窗口的**真实客户区**为准，不能拿请求尺寸当依据：eframe 会在
    // 显示过程中把窗口改成内容实际需要的高度（实测子菜单窗口比请求高 8px）。
    // 尺寸收敛后停掉枚举：`EnumWindows` 要遍历全系统的顶层窗口。
    if st.settle < 20 {
        match crate::tray::viewport_client_size(title) {
            None => {
                st.w = 0;
                st.h = 0;
                st.settle = 0;
                st.wait = st.wait.saturating_add(1);
            }
            Some([rw, rh]) => {
                st.wait = 0;
                if st.w != rw || st.h != rh {
                    st.w = rw;
                    st.h = rh;
                    st.settle = 0;
                } else {
                    st.settle = st.settle.saturating_add(1);
                }
            }
        }
    }
    // 少一帧显示，换一帧隐藏帧：窗口在隐藏状态下把背景抓到、把尺寸对齐，
    // 再显示出来，避免第一帧闪出旧尺寸或旧背景。
    let vis = want_vis && (st.settle >= 1 || st.wait >= 6);
    ctx.data_mut(|d| d.insert_temp(slot, st));
    vis
}

