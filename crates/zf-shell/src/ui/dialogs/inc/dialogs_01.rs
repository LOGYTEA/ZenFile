const PAD: f32 = 20.0;

fn fmt_sys_time(v: Option<SystemTime>) -> String {
    let Some(t) = v else { return "未知".to_string(); };
    let secs = t.duration_since(UNIX_EPOCH).map(|x| x.as_secs() as i64).unwrap_or(0);
    crate::loader::format_time(secs)
}

fn did(ns: &str, key: &str) -> Id { Id::new(("zf-dlg", ns, key)) }

/// The root viewport tracks its own press origin, so the shared `released()`
/// helper cannot be used inside a child viewport. Resolve clicks against the
/// pointer state of the viewport currently being painted.
pub(super) fn dclick(ctx: &Context, r: &Response) -> bool {
    if r.clicked() { return true; }
    // 独立视口重入时 egui 的 pointer 坐标空间可能与 Response.rect 不一致
    // （子视口用局部坐标），用物理窗口矩形换算的本地坐标兜底。
    let phys = crate::native_drag::window_local_cursor(ctx);
    ctx.input(|i| {
        if !i.pointer.primary_released() { return false; }
        let in_ui = i.pointer.latest_pos().is_some_and(|q| r.rect.contains(q));
        in_ui || phys.is_some_and(|q| r.rect.contains(q))
    })
}

fn dcard(p: &Painter, r: Rect, t: Theme) {
    p.rect_filled(r, CornerRadius::same(8), t.control_bg);
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
}

fn dcard_head(d: &mut Draw, p: &Painter, r: Rect, title: &str, icon: MonoIcon) {
    let t = d.theme;
    dcard(p, r, t);
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(r.left() + 14.0, r.top() + 10.0),
                                 egui::vec2(18.0, 18.0)),
              t.text_sub);
    text(p, egui::pos2(r.left() + 40.0, r.top() + 19.0), Align2::LEFT_CENTER,
         title, 12.5, t.text);
    hline(p, r.left() + 12.0, r.right() - 12.0, r.top() + 38.0, t.divider);
}

fn dbutton(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, primary: bool, enabled: bool, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "btn-hov", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "btn-prs", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = if primary {
        anim::mix(t.accent, Color32::WHITE, hov * 0.14)
    } else {
        anim::mix(t.control_bg, t.control_hover, hov)
    };
    p.rect_filled(rr, CornerRadius::same(6),
                  if enabled { bg } else { anim::dim(bg, 0.45) });
    p.rect_stroke(rr, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if primary { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    let fg = if primary { t.on_accent } else { t.text };
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if enabled { fg } else { anim::dim(fg, 0.45) });
    enabled && dclick(d.ctx, &resp)
}

/// Destructive ghost button (danger-tinted) for actions such as removing a
/// trustee. Kept separate so ordinary buttons keep their neutral palette.
fn dbutton_danger(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "dbg-hov", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "dbg-prs", key), resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    p.rect_filled(rr, CornerRadius::same(6),
                  anim::mix(anim::dim(t.danger, 0.10), t.control_hover, hov * 0.6));
    p.rect_stroke(rr, CornerRadius::same(6),
                  Stroke::new(1.0_f32, anim::dim(t.danger, 0.55)), egui::StrokeKind::Inside);
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0, t.danger);
    dclick(d.ctx, &resp)
}

/// Compact ghost button used inside card headers.
fn dmini(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, icon: MonoIcon, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "mini-hov", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "mini-prs", key),
                                    resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    if hov > 0.001 { p.rect_filled(rr, CornerRadius::same(5), anim::dim(t.control_hover, hov)); }
    p.rect_stroke(rr, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    // Centre the icon+label GROUP, not just the glyphs. The old left-pinned
    // layout made 刷新 look off-centre in both the 磁盘占用 and 共享 cards.
    let iw = 14.0;
    let gap = 6.0;
    let tw = width(p, label, 10.5);
    let x0 = r.center().x - (iw + gap + tw) * 0.5;
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(x0, r.center().y - 7.0),
                                 egui::vec2(iw, 14.0)),
              t.text_sub);
    text(p, egui::pos2(x0 + iw + gap, r.center().y), Align2::LEFT_CENTER,
         label, 10.5, t.text);
    dclick(d.ctx, &resp)
}

/// Compact destructive button used per occupying process in 磁盘占用.
fn dholder_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    enabled: bool, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "hb-hov", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "hb-prs", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let base = if enabled { anim::dim(t.danger, 0.14) } else { t.control_bg };
    p.rect_filled(rr, CornerRadius::same(4), anim::mix(base, t.control_hover, hov));
    p.rect_stroke(rr, CornerRadius::same(4),
                  Stroke::new(1.0_f32,
                      if enabled { anim::dim(t.danger, 0.55) } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, rr.center(), Align2::CENTER_CENTER, "终止", 9.5,
         if enabled { t.danger } else { t.text_faint });
    enabled && dclick(d.ctx, &resp)
}

fn dswitch(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    icon: MonoIcon, label: &str, desc: &str, on: bool, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "sw-hov", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "sw-prs", key),
                                    resp.is_pointer_button_down_on());
    if hov > 0.001 {
        p.rect_filled(anim::scale(r, press), CornerRadius::same(6),
                      anim::dim(t.control_hover, hov));
    }
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(r.left() + 12.0, r.center().y - 10.0),
                                 egui::vec2(20.0, 20.0)),
              t.text);
    let sw = Rect::from_min_size(egui::pos2(r.right() - 48.0, r.center().y - 10.0),
                                 egui::vec2(36.0, 20.0));
    let tw = (sw.left() - (r.left() + 40.0) - 8.0).max(32.0);
    text(p, egui::pos2(r.left() + 40.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, label, 12.0, tw), 12.0, t.text);
    text(p, egui::pos2(r.left() + 40.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.0, tw), 10.0, t.text_sub);
    let on_t = anim::fade(d.ctx, (ns, "sw-on", key), on, anim::NORMAL);
    p.rect_filled(sw, CornerRadius::same(10), anim::mix(t.control_border, t.accent, on_t));
    let kx = anim::lerp(sw.left() + 2.0, sw.right() - 18.0, on_t);
    p.circle_filled(egui::pos2(kx + 9.0, sw.center().y), 7.0,
                    anim::mix(t.text_sub, Color32::WHITE, on_t));
    dclick(d.ctx, &resp)
}

fn dchip(p: &Painter, r: Rect, label: &str, t: Theme, accent: bool) {
    p.rect_filled(r, CornerRadius::same(10),
                  if accent { anim::dim(t.accent, 0.18) } else { t.surface });
    if !accent {
        p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
    }
    text(p, r.center(), Align2::CENTER_CENTER, label, 10.0,
         if accent { t.accent } else { t.text_sub });
}

/// Colour for the "file type" pill, derived from the real path so ZIP 文件,
/// 图像文件, 应用程序 etc. each read as their own category at a glance.
fn kind_color(path: &std::path::Path, is_dir: bool, t: Theme) -> Color32 {
    use zenfile_core::model::{classify, FileKind};
    let (r, g, b) = match classify(path, is_dir) {
        FileKind::Folder   => (232, 178, 74),
        FileKind::Drive    => (116, 164, 224),
        FileKind::Image    => (182, 126, 238),
        FileKind::Video    => (240, 116, 142),
        FileKind::Audio    => (72, 200, 192),
        FileKind::Document => (92, 156, 255),
        FileKind::Archive  => (242, 164, 72),
        FileKind::Code     => (108, 204, 130),
        FileKind::App      => (146, 142, 248),
        FileKind::Text     => (140, 190, 222),
        FileKind::Other    => (152, 162, 178),
    };
    let c = Color32::from_rgb(r, g, b);
    if t.dark { c } else { anim::mix(c, Color32::from_rgb(24, 26, 32), 0.42) }
}

fn dtype_chip(p: &Painter, r: Rect, label: &str, t: Theme, col: Color32) {
    p.rect_filled(r, CornerRadius::same(10), anim::dim(col, if t.dark { 0.22 } else { 0.15 }));
    p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0_f32, anim::dim(col, 0.55)),
                  egui::StrokeKind::Inside);
    text(p, r.center(), Align2::CENTER_CENTER, label, 10.0, col);
}

fn dbar(p: &Painter, r: Rect, frac: f32, t: Theme) {
    p.rect_filled(r, CornerRadius::same(4), t.control_border);
    let w = (r.width() * frac.clamp(0.0, 1.0)).max(0.0);
    if w > 0.5 {
        p.rect_filled(Rect::from_min_size(r.min, egui::vec2(w, r.height())),
                      CornerRadius::same(4), t.accent);
    }
}

fn mark_copied(d: &Draw, key: &str) {
    d.ctx.data_mut(|m| m.insert_temp(Id::new(("zf-dlg-copied", key)), Instant::now()));
}

fn just_copied(d: &Draw, key: &str) -> bool {
    d.ctx.data(|m| m.get_temp::<Instant>(Id::new(("zf-dlg-copied", key)))
        .map(|x| x.elapsed().as_secs_f32() < 1.8).unwrap_or(false))
}

/// Custom title strip shared by both dialogs.
#[allow(clippy::too_many_arguments)]
fn dtitlebar(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    ns: &str, icon: MonoIcon, title: &str, subtitle: &str,
    chip: Option<String>, close_action: Action,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    p.rect_filled(r, CornerRadius::ZERO, t.titlebar);
    hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 8.0),
                                 egui::vec2(16.0, 16.0)),
              t.accent);
    let mut x = r.left() + 38.0;
    text(p, egui::pos2(x, r.center().y), Align2::LEFT_CENTER, title, 12.5, t.text);
    x += width(p, title, 12.5) + 10.0;
    let chip_left = chip.as_ref().map(|c| r.right() - WINBTN_W - 14.0 - (width(p, c, 10.0) + 20.0));
    let max_sub = chip_left.unwrap_or(r.right() - WINBTN_W - 12.0) - x;
    if max_sub > 24.0 {
        text(p, egui::pos2(x, r.center().y), Align2::LEFT_CENTER,
             &fit(p, subtitle, 10.5, max_sub), 10.5, t.text_faint);
    }
    if let (Some(c), Some(l)) = (chip.as_ref(), chip_left) {
        let cr = Rect::from_min_size(egui::pos2(l, r.center().y - 10.0),
                                    egui::vec2(r.right() - WINBTN_W - 14.0 - l, 20.0));
        dchip(p, cr, c, t, true);
    }
    // 拖动命中区止于关闭按钮左边界（r.right() - WINBTN_W），与关闭按钮
    // 不重叠，点关闭不会误触发 StartDrag。
    let drag_r = Rect::from_min_max(r.min, egui::pos2(r.right() - WINBTN_W, r.bottom()));
    let drag = ui.interact(drag_r, did(ns, "drag"), Sense::click_and_drag());
    // eframe 的 immediate viewport 不处理 ViewportCommand::StartDrag，
    // 发视口命令对独立窗口无效（实测拖动位移 0px）。改用 Win32 直接移动
    // 光标下的那个 OS 窗口，按住标题栏期间每帧跟随物理光标。状态按视口
    // 隔离，其他空闲对话框不会把正在拖动的那个窗口的状态清掉。
    let key = egui::util::hash(ui.ctx().viewport_id());
    if drag.dragged() { crate::native_drag::dialog_drag_step(key); }
    else { crate::native_drag::dialog_drag_end(key); }
    let cr = Rect::from_min_size(egui::pos2(r.right() - WINBTN_W, r.top()),
                                 egui::vec2(WINBTN_W, r.height()));
    let resp = ui.interact(cr, did(ns, "close"), Sense::click());
    let hv = anim::fade(d.ctx, (ns, "close-hov"), resp.hovered(), anim::HOVER);
    if hv > 0.001 {
        p.rect_filled(cr, CornerRadius::ZERO,
                      anim::dim(Color32::from_rgb(0xC4, 0x2B, 0x1C), hv));
    }
    mono_icon(d, p, MonoIcon::Dismiss,
              Rect::from_min_size(egui::pos2(cr.center().x - 6.0, cr.center().y - 6.0),
                                 egui::vec2(12.0, 12.0)),
              anim::mix(t.text, Color32::WHITE, hv));
    if dclick(ui.ctx(), &resp) { actions.push(close_action); }
    actions
}

/// Creates (or refreshes) one undecorated, fixed-size native viewport. Calling
/// this every frame is how an immediate viewport stays alive; the builder is
/// patched, so a dragged window keeps its new position.
///
/// `want` is the logical open state. A newly created OS window must paint two
/// complete, OPAQUE frames while hidden before it is shown, otherwise Windows
/// flashes the raw (white) window surface for one frame. See `crate::popup`.
fn show_dialog(
    d: &mut Draw,
    ctx: &Context,
    key: &str,
    title: &str,
    size: [f32; 2],
    pos: Option<[f32; 2]>,
    close_action: Action,
    want: bool,
    mut content: impl FnMut(&mut Draw, &mut Ui, Rect) -> Vec<Action>,
) -> Vec<Action> {
    // Separate OS viewports have no app content behind them. A translucent
    // material palette would expose the raw (white) swapchain, so their frame
    // and warm-up frames always use the untinted opaque surface colour.
    let opaque = d.base_theme.surface;
    let gate = crate::popup::frame(ctx, key, want);
    let mut b = egui::ViewportBuilder::default()
        .with_title(title.to_owned())
        .with_decorations(false)
        .with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_inner_size(size)
        .with_min_inner_size(size)
        .with_max_inner_size(size)
        .with_clamp_size_to_monitor_size(true)
        .with_visible(gate.visible);
    if let Some(icon) = crate::window_icon_cached() { b = b.with_icon(icon); }
    // 只在窗口尚未显示（首次创建 + 隐藏预热帧）时下发初始位置。窗口一旦显示
    // 就停止 patch 位置：否则每帧都用 App 保存的旧 pos 下发 OuterPosition，
    // 用户拖动后窗口会被立刻拉回原位，表现为「拖不动」。
    // gate 来自 popup::frame：预热两帧 visible=false，第三帧起 visible=true。
    if want && !gate.visible {
        if let Some([x, y]) = pos { b = b.with_position([x, y]); }
    }

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of(key), b,
        |vctx, class| {
            // While closed, keep an OPAQUE theme-coloured frame in the hidden
            // window's swapchain. A transparent frame leaves the surface blank,
            // so any DWM redraw (visibility toggle, SetWindowRgn, focus change)
            // can expose it as a white flash.
            if !want {
                if class != egui::ViewportClass::Embedded {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(opaque))
                        .show(vctx, |ui| {
                            ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO, opaque);
                        });
                }
                return Vec::new();
            }

            let mut a = Vec::new();
            if class == egui::ViewportClass::Embedded {
                egui::Window::new(title.to_owned())
                    .id(Id::new((key, "embedded")))
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .fixed_size(size)
                    .frame(egui::Frame::NONE.fill(opaque))
                    .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .show(vctx, |ui| {
                        let r = ui.max_rect();
                        a = content(d, ui, r);
                    });
            } else {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(opaque))
                    .show(vctx, |ui| {
                        let r = ui.max_rect();
                        ui.painter().rect_filled(r, CornerRadius::ZERO, opaque);
                        a = content(d, ui, r);
                    });
            }
            // Warm-up frames are painted but must not be interactive: the user
            // cannot see them yet, so clicks/Escape from the opening gesture
            // must not be consumed.
            if !gate.visible { return Vec::new(); }
            // A modal control inside the dialog (e.g. the format wizard's
            // dropdown) may consume Escape first. In that case the key closes
            // the dropdown only, not the whole OS window.
            let esc_eaten: bool = vctx.data(|m| m.get_temp(dlg_esc_key()).unwrap_or(false));
            vctx.data_mut(|m| m.insert_temp(dlg_esc_key(), false));
            if vctx.input(|i| i.viewport().close_requested()
                || (i.key_pressed(egui::Key::Escape) && !esc_eaten)) {
                a.push(close_action.clone());
            }
            a
        },
    )
}

// ---------------------------------------------------------------------------
// Rename-failure feedback: an independent, fixed-size OS viewport
// ---------------------------------------------------------------------------

const RF_PAD: f32 = 20.0;
const RF_TITLE_H: f32 = 40.0;

/// Unlike the old in-window `Area`, this is a real viewport with its own
/// title strip, drag handle, close button and the same hidden warm-up as the
/// Properties window (no white first frame).
pub(super) fn draw_rename_failure_window(d: &mut Draw, ctx: &Context) {
    let Some(f) = d.rename_error.clone() else {
        crate::popup::reset(ctx, "zf-rename-fail-viewport");
        return;
    };
    let close = Action::DismissRenameError;
    let actions = show_dialog(
        d, ctx, "zf-rename-fail-viewport", "重命名失败",
        [RENAME_FAIL_W, RENAME_FAIL_H], f.pos, close.clone(), true,
        |d, ui, rect| draw_rename_failure_content(d, ui, rect, &f, close.clone()),
    );
    for a in actions { emit(d, a); }
}

/// Fixed-pixel layout: every row has an explicit rect, so nothing can drift
/// into a button or spill out of a card. Source and target are two clearly
/// LABELLED rows instead of one ambiguous "a -> b" line.
fn draw_rename_failure_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    f: &RenameFailure, close: Action,
) -> Vec<Action> {
    let t = d.theme;
    let p = ui.painter().clone();
    let mut actions = Vec::new();
    let bx = rect.left() + RF_PAD;
    let bw = rect.width() - RF_PAD * 2.0;

    let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), RF_TITLE_H));
    actions.extend(dtitlebar(d, ui, &p, head, "rf", MonoIcon::Rename,
        "重命名失败", "文件未能按目标名称保存", None, close.clone()));

    // Three compact rows instead of five stacked ones. Anything that does not
    // need its own line is a COLUMN: source|target, and reason|holders.
    let y0 = rect.top() + RF_TITLE_H + 12.0;

    // --- row 1: source | target, side by side -----------------------------
    let names = Rect::from_min_size(egui::pos2(bx, y0), egui::vec2(bw, 58.0));
    dcard(&p, names, t);
    let gap = 10.0;
    let col_w = (bw - gap) / 2.0;
    let div_x = bx + col_w + gap * 0.5;
    p.line_segment(
        [egui::pos2(div_x, names.top() + 9.0), egui::pos2(div_x, names.top() + 23.0)],
        Stroke::new(1.0_f32, t.divider));
    p.line_segment(
        [egui::pos2(div_x, names.bottom() - 23.0), egui::pos2(div_x, names.bottom() - 9.0)],
        Stroke::new(1.0_f32, t.divider));
    text(&p, egui::pos2(div_x, names.center().y), Align2::CENTER_CENTER,
         "→", 12.0, t.text_faint);
    for (i, (label, value, icon, colour)) in [
        ("源文件名", &f.name, MonoIcon::Document, t.text),
        ("目标文件名", &f.new_name, MonoIcon::Rename, t.accent),
    ].iter().enumerate() {
        let cx = bx + i as f32 * (col_w + gap);
        mono_icon(d, &p, *icon,
            Rect::from_min_size(egui::pos2(cx + 12.0, names.top() + 9.0),
                                egui::vec2(14.0, 14.0)), *colour);
        text(&p, egui::pos2(cx + 32.0, names.top() + 16.0), Align2::LEFT_CENTER,
             label, 10.0, t.text_sub);
        text(&p, egui::pos2(cx + 12.0, names.top() + 39.0), Align2::LEFT_CENTER,
             &fit(&p, value, 12.5, col_w - 24.0), 12.5, *colour);
    }
    let mut y = y0 + 58.0 + 10.0;

    // --- row 2: folder, label and value on ONE line -----------------------
    let loc = f.path.parent()
        .map(|q| q.to_string_lossy().into_owned())
        .unwrap_or_default();
    text(&p, egui::pos2(bx + 2.0, y + 9.0), Align2::LEFT_CENTER,
         "所在文件夹", 10.0, t.text_sub);
    text(&p, egui::pos2(bx + 82.0, y + 9.0), Align2::LEFT_CENTER,
         &fit(&p, &loc, 10.0, bw - 84.0), 10.0, t.text_faint);
    y += 20.0 + 12.0;

    // --- row 3: reason | holders, side by side ----------------------------
    let lw = (bw - gap) * 0.60;
    let rw = bw - lw - gap;
    let lr = Rect::from_min_size(egui::pos2(bx, y), egui::vec2(lw, 60.0));
    let hr = Rect::from_min_size(egui::pos2(bx + lw + gap, y), egui::vec2(rw, 60.0));
    p.rect_filled(lr, CornerRadius::same(8), anim::mix(t.control_bg, t.danger, 0.10));
    p.rect_stroke(lr, CornerRadius::same(8),
        Stroke::new(1.0_f32, anim::dim(t.danger, 0.45)), egui::StrokeKind::Inside);
    text(&p, egui::pos2(lr.left() + 14.0, lr.top() + 13.0), Align2::LEFT_CENTER,
         "失败原因", 10.0, t.danger);
    for (i, line) in fit_lines(&p, &f.error, 10.5, lw - 28.0).iter().take(2).enumerate() {
        text(&p, egui::pos2(lr.left() + 14.0, lr.top() + 30.0 + i as f32 * 14.0),
             Align2::LEFT_CENTER, line, 10.5, t.text);
    }
    dcard(&p, hr, t);
    text(&p, egui::pos2(hr.left() + 12.0, hr.top() + 13.0), Align2::LEFT_CENTER,
         "占用进程", 10.0, t.text_sub);
    for (i, line) in fit_lines(&p, &f.holders, 10.0, rw - 24.0).iter().take(2).enumerate() {
        text(&p, egui::pos2(hr.left() + 12.0, hr.top() + 30.0 + i as f32 * 14.0),
             Align2::LEFT_CENTER, line, 10.0, t.text);
    }

    // --- footer -----------------------------------------------------------
    let fy = rect.bottom() - 52.0;
    hline(&p, rect.left(), rect.right(), fy, t.border);
    let btn_w = 156.0;
    let r2 = Rect::from_min_size(
        egui::pos2(rect.right() - RF_PAD - btn_w, fy + 11.0),
        egui::vec2(btn_w, 30.0));
    let r1 = r2.translate(egui::vec2(-(btn_w + 10.0), 0.0));
    if dbutton(d, ui, &p, r1, "关闭", false, true, "rf", "close") {
        actions.push(close);
    }
    if dbutton(d, ui, &p, r2, "解除占用并重试", true, true, "rf", "retry") {
        actions.push(Action::UnlockAndRetryRename);
    }
    actions
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

const PROP_TABS: [&str; 4] = ["常规", "共享", "安全", "个性化"];
const PROP_TAB_ICONS: [MonoIcon; 4] =
    [MonoIcon::Info, MonoIcon::Share, MonoIcon::Shield, MonoIcon::Color];

fn draw_prop_tabs(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
                  active: u8, indicator_secs: f32) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    p.rect_filled(r, CornerRadius::ZERO, t.chrome);
    hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);

    // Lay out all tabs first: the active indicator needs the destination rect
    // before it can interpolate from its previous position.
    let mut rects: Vec<Rect> = Vec::with_capacity(PROP_TABS.len());
    let mut x = r.left() + PAD;
    for label in PROP_TABS.iter() {
        let tw = (width(p, label, 12.0) + 48.0).max(92.0);
        rects.push(Rect::from_min_size(egui::pos2(x, r.top() + 4.0),
                                      egui::vec2(tw, r.height() - 8.0)));
        x += tw + 5.0;
    }
    let ai = (active as usize).min(rects.len() - 1);
    let target = rects[ai];
    // The underline travels with the page strip: a 0→3 jump takes longer and
    // visibly crosses the two tabs in between instead of teleporting.
    let ind_x = anim::number(d.ctx, "prop-tab-indicator-x", target.left() + 8.0, indicator_secs);
    let ind_w = anim::number(d.ctx, "prop-tab-indicator-w", target.width() - 16.0, indicator_secs);

    for (i, (label, tr)) in PROP_TABS.iter().zip(rects.iter()).enumerate() {
        let resp = ui.interact(*tr, did("prop", &format!("tab{i}")), Sense::click());
        let on = i == ai;
        let hov = anim::fade(d.ctx, ("prop-tab-hov", i), resp.hovered() && !on, anim::HOVER);
        // The active fill cross-fades with the indicator instead of blinking.
        let act = anim::fade(d.ctx, ("prop-tab-active", i), on, anim::NORMAL);
        // Quiet segmented tabs. A full-brightness accent outline plus glow
        // read as a keyboard focus ring; a hairline border, a tinted active
        // fill and the sliding underline are enough to say "tab".
        let bg = anim::mix(anim::mix(t.control_bg, t.accent, 0.10 * act),
                           t.control_hover, hov * 0.55);
        p.rect_filled(*tr, CornerRadius::same(6), bg);
        p.rect_stroke(*tr, CornerRadius::same(6),
                      Stroke::new(1.0_f32,
                                  anim::mix(t.control_border,
                                            anim::dim(t.accent, 0.52), act)),
                      egui::StrokeKind::Inside);
        // Centre the icon + label as one group inside the chip.
        let iw = 14.0;
        let gap = 6.0;
        let lw = width(p, label, 12.0);
        let gx = tr.center().x - (iw + gap + lw) * 0.5;
        mono_icon(d, p, PROP_TAB_ICONS[i],
                  Rect::from_min_size(egui::pos2(gx, tr.center().y - 7.0),
                                     egui::vec2(iw, 14.0)),
                  anim::mix(t.text_sub, t.accent, act));
        text(p, egui::pos2(gx + iw + gap, tr.center().y), Align2::LEFT_CENTER,
             label, 12.0, anim::mix(t.text_sub, t.accent, act * 0.75));
        if dclick(d.ctx, &resp) && !on { actions.push(Action::SetPropertiesTab(i as u8)); }
    }
    p.rect_filled(Rect::from_min_size(egui::pos2(ind_x, r.bottom() - 3.0),
                                     egui::vec2(ind_w, 2.0)),
                  CornerRadius::ZERO, anim::dim(t.accent, 0.8));
    actions
}

/// One aligned label/value cell of the two-column 常规 grid.
fn dinfo_cell(
    d: &mut Draw, p: &Painter, r: Rect,
    icon: MonoIcon, label: &str, value: &str, t: Theme,
) {
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 7.0),
                                 egui::vec2(14.0, 14.0)),
              t.text_faint);
    text(p, egui::pos2(r.left() + 30.0, r.center().y), Align2::LEFT_CENTER,
         label, 11.0, t.text_sub);
    let vx = r.left() + 84.0;
    text(p, egui::pos2(vx, r.center().y), Align2::LEFT_CENTER,
         &fit(p, value, 11.0, (r.right() - 6.0 - vx).max(20.0)), 11.0, t.text);
}

/// 「硬盘信息」卡片高度：38 表头 + 6 间距 + 单行 24 + 4 下留白。
const DISK_CARD_H: f32 = 38.0 + 6.0 + 24.0 + 4.0;
const DISK_CHIP_COUNT: usize = 6;
const DISK_CHIP_W: f32 = 136.0;
const DISK_CHIP_H: f32 = 24.0;
const DISK_CHIP_GAP: f32 = 6.0;
/// 跑马灯速度：约 6.8 秒走完一个 chip，保证长链路串也能读清。
const DISK_SCROLL_SPEED: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskChipKind {
    Media,
    Channel,
    Form,
    Link,
    Speed,
    Capacity,
}

#[derive(Clone, Debug)]
struct DiskChipSpec {
    kind: DiskChipKind,
    label: &'static str,
    value: String,
}

fn disk_chip_specs(info: &crate::diskinfo::DiskInfo) -> Vec<DiskChipSpec> {
    vec![
        DiskChipSpec { kind: DiskChipKind::Media, label: "介质", value: info.media.to_owned() },
        DiskChipSpec { kind: DiskChipKind::Channel, label: "通道", value: info.channel.clone() },
        DiskChipSpec {
            kind: DiskChipKind::Form,
            label: "形态",
            value: info.form.clone().unwrap_or_else(|| "无法自动识别".to_owned()),
        },
        DiskChipSpec { kind: DiskChipKind::Link, label: "连接", value: info.link.clone() },
        DiskChipSpec {
            kind: DiskChipKind::Speed,
            label: "实测速度",
            value: info.seq_read_mbps.map_or_else(|| "—".to_owned(), |v| format!("{v} MB/s")),
        },
        DiskChipSpec {
            kind: DiskChipKind::Capacity,
            label: "容量",
            value: crate::loader::format_size(info.capacity),
        },
    ]
}

fn disk_chip_rgb(kind: DiskChipKind) -> (u8, u8, u8) {
    match kind {
        DiskChipKind::Media => (0x4C, 0x8D, 0xFF),
        DiskChipKind::Channel => (0x9B, 0x7B, 0xFF),
        DiskChipKind::Form => (0xE0, 0xA0, 0x50),
        DiskChipKind::Link => (0x35, 0xC2, 0xA0),
        DiskChipKind::Speed => (0x4C, 0xC2, 0x6D),
        DiskChipKind::Capacity => (0x5C, 0xA8, 0xD8),
    }
}

fn disk_chip_color(kind: DiskChipKind) -> Color32 {
    let (r, g, b) = disk_chip_rgb(kind);
    Color32::from_rgb(r, g, b)
}

/// 单行 chip 轨道：表头 38 pt 下留 6 pt，左右各 14 pt。
fn disk_chip_row(card: Rect) -> Rect {
    Rect::from_min_size(
        egui::pos2(card.left() + 14.0, card.top() + 44.0),
        egui::vec2((card.width() - 28.0).max(40.0), DISK_CHIP_H),
    )
}

/// 固定 chip 宽度，避免长链路串被挤成省略号；超出轨道宽度时由跑马灯补偿。
fn disk_chip_xs(count: usize) -> (Vec<f32>, f32) {
    let xs = (0..count)
        .map(|i| i as f32 * (DISK_CHIP_W + DISK_CHIP_GAP))
        .collect();
    let content_w = count as f32 * DISK_CHIP_W
        + count.saturating_sub(1) as f32 * DISK_CHIP_GAP;
    (xs, content_w)
}

/// 超出可视宽度才滚动；循环长度多留一个 GAP，让首尾副本无缝衔接。
fn disk_marquee_offset(time_s: f64, content_w: f32, viewport_w: f32) -> f32 {
    if content_w <= viewport_w { return 0.0; }
    let cycle = (content_w + DISK_CHIP_GAP) as f64;
    (time_s * DISK_SCROLL_SPEED as f64).rem_euclid(cycle) as f32
}

/// 驱动器属性页的「硬盘信息」卡（常规信息之后）。
///
/// 彩色 chip 现在排成单行轨道；内容超出窗口宽度时以慢速跑马灯无缝循环，
/// 避免两行布局挤到下方卡片。只读 `diskinfo::cached()`：缓存未命中立刻画
/// 占位，绝不在这条绘制路径上查询 WMI / SetupAPI（后台采集完成后由
/// `diskinfo::request` 的 `wake_ui()` 触发重绘）。`?` 悬停用
/// `Area(Order::Tooltip)` 逐条列出判定依据。
fn draw_disk_info_card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) {
    let t = d.theme;
    let info = crate::diskinfo::cached(&view.path);
    // 动画 / 交互 id 都挂在 `ui.id()` 下：属性页翻页时会同时画「路上那一页」和
    // 目标页，两页共用 instance_id 会让同一个 Area 在一帧里被画两次。
    let key = ui.id().with(("zf-diskinfo", view.instance_id));
    // 出现动画：占位 → 有数据时重播一次（切走再切回也会重播），≤200ms。
    let a = anim::since_change(d.ctx, key.with("in"), info.is_some(), anim::NORMAL);
    let cr = anim::rise(r, a, 6.0);
    p.rect_filled(cr, CornerRadius::same(8), anim::dim(t.control_bg, a));
    p.rect_stroke(cr, CornerRadius::same(8),
                  Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                  egui::StrokeKind::Inside);
    mono_icon(d, p, MonoIcon::HardDrive,
              Rect::from_min_size(egui::pos2(cr.left() + 14.0, cr.top() + 10.0),
                                  egui::vec2(18.0, 18.0)),
              anim::dim(t.text_sub, a));
    text(p, egui::pos2(cr.left() + 40.0, cr.top() + 19.0), Align2::LEFT_CENTER,
         "硬盘信息", 12.5, anim::dim(t.text, a));
    hline(p, cr.left() + 12.0, cr.right() - 12.0, cr.top() + 38.0,
          anim::dim(t.divider, a));

    let row = disk_chip_row(cr);
    let clipped = p.with_clip_rect(row);
    let (chip_xs, content_w) = disk_chip_xs(DISK_CHIP_COUNT);
    let Some(info) = info else {
        d.ctx.request_repaint_after(Duration::from_millis(40));
        let pulse = 0.5 + 0.5 * (d.ctx.input(|i| i.time) as f32 * 3.0).sin();
        let fill = anim::mix(t.control_bg, t.control_hover, 0.12 + 0.10 * pulse);
        for x in &chip_xs {
            let chip = Rect::from_min_size(
                egui::pos2(row.left() + x, row.top()),
                egui::vec2(DISK_CHIP_W, DISK_CHIP_H));
            clipped.rect_filled(chip, CornerRadius::same(6), anim::dim(fill, a));
            clipped.rect_stroke(chip, CornerRadius::same(6),
                                Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                                egui::StrokeKind::Inside);
        }
        return;
    };

    let specs = disk_chip_specs(&info);
    let overflow = content_w > row.width() + 0.5;
    if overflow { d.ctx.request_repaint_after(Duration::from_millis(40)); }
    let off = if overflow {
        disk_marquee_offset(d.ctx.input(|i| i.time), content_w, row.width())
    } else {
        0.0
    };
    // 首尾各画一份：偏移走到一个循环时第二份正好接上第一份，没有跳帧。
    let copies = if overflow { 2 } else { 1 };
    for copy in 0..copies {
        let base = row.left() - off + copy as f32 * (content_w + DISK_CHIP_GAP);
        for (spec, x) in specs.iter().zip(chip_xs.iter()) {
            let chip = Rect::from_min_size(
                egui::pos2(base + x, row.top()),
                egui::vec2(DISK_CHIP_W, DISK_CHIP_H));
            if chip.right() < row.left() || chip.left() > row.right() { continue; }
            let color = disk_chip_color(spec.kind);
            clipped.rect_filled(chip, CornerRadius::same(6),
                                anim::mix(anim::dim(t.control_bg, a), color, 0.16 * a));
            clipped.rect_stroke(chip, CornerRadius::same(6),
                                Stroke::new(1.0_f32,
                                            anim::mix(anim::dim(t.control_border, a), color, 0.42 * a)),
                                egui::StrokeKind::Inside);
            text(&clipped, egui::pos2(chip.left() + 9.0, chip.top() + 7.0),
                 Align2::LEFT_CENTER, spec.label, 9.0,
                 anim::dim(anim::mix(t.text_sub, color, 0.45), a));
            text(&clipped, egui::pos2(chip.left() + 9.0, chip.top() + 17.0),
                 Align2::LEFT_CENTER,
                 &fit(&clipped, &spec.value, 10.5, chip.width() - 18.0), 10.5,
                 anim::dim(t.text, a));
        }
    }

    // 行尾 `?`：悬停展示每项判定依据。
    // 翻页动画期间「路上那一页」是 inert 的：那里不注册交互，否则指针
    // 划过飞过的页面也会弹出浮层。
    let qr = Rect::from_min_size(
        egui::pos2(cr.right() - 30.0, cr.top() + 11.0), egui::vec2(16.0, 16.0));
    let hovered = if d.inert {
        false
    } else {
        ui.interact(qr, key.with("q"), Sense::hover()).hovered()
    };
    let hov = anim::fade(d.ctx, key.with("q-h"), hovered, anim::HOVER);
    mono_icon(d, p, MonoIcon::Question, qr,
              anim::mix(anim::dim(t.text_faint, a), t.accent, hov));
    let ta = anim::fade(d.ctx, key.with("tip-a"), hovered, anim::NORMAL);
    if ta > 0.001 {
        disk_evidence_tip(d, p, key.with("tip"), qr, &info, ta);
    }
}

/// `?` 悬停浮层：逐条列出 `evidence`，每行「项 | 依据」。
///
/// 锚在 `?` 图标上（悬停时指针就在图标上），不做跟手：淡出那 200 ms 里
/// 指针已经移开，跟手会让浮层在消失途中跳位。下方放不下就翻到上方。
fn disk_evidence_tip(
    d: &mut Draw, p: &Painter, id: Id, anchor: Rect,
    info: &crate::diskinfo::DiskInfo, a: f32,
) {
    let t = d.theme;
    let screen = d.ctx.screen_rect();
    let pad = 12.0;
    let gap = 7.0;
    let w = 380.0_f32.min((screen.width() - 24.0).max(180.0));
    let font = FontId::new(9.5, FontFamily::Proportional);
    // 用真实字形度量折行：依据串里有长英文标识符，按字宽估算会溢出。
    let galleys: Vec<_> = info.evidence.iter()
        .map(|(k, v)| p.layout(format!("{k} | {v}"), font.clone(),
                               Color32::PLACEHOLDER, w - pad * 2.0))
        .collect();
    let body_h: f32 = galleys.iter().map(|g| g.size().y + gap).sum::<f32>() - gap;
    let h = (pad * 2.0 + body_h).max(pad * 2.0 + 14.0);
    let mut pos = egui::pos2(anchor.left() - 4.0, anchor.bottom() + 8.0);
    if pos.y + h > screen.bottom() - 8.0 { pos.y = anchor.top() - 8.0 - h; }
    pos.x = pos.x.clamp(screen.left() + 8.0,
                        (screen.right() - 8.0 - w).max(screen.left() + 8.0));
    pos.y = pos.y.clamp(screen.top() + 8.0,
                        (screen.bottom() - 8.0 - h).max(screen.top() + 8.0));
    egui::Area::new(id)
        .order(egui::Order::Tooltip)
        .fixed_pos(pos)
        .interactable(false)
        .constrain(false)
        .show(d.ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
            let ap = ui.painter().with_clip_rect(rect);
            ap.rect_filled(rect.translate(egui::vec2(0.0, 3.0)), CornerRadius::same(8),
                           Color32::from_rgba_unmultiplied(0, 0, 0, (90.0 * a) as u8));
            ap.rect_filled(rect, CornerRadius::same(8), anim::dim(t.popup, a));
            ap.rect_stroke(rect, CornerRadius::same(8),
                           Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                           egui::StrokeKind::Inside);
            let mut y = rect.top() + pad;
            for g in galleys {
                let gh = g.size().y;
                ap.galley(egui::pos2(rect.left() + pad, y), g, anim::dim(t.text, a));
                y += gh + gap;
            }
        });
}

/// Truncate using the MONOSPACE face. `fit()` measures with the proportional
/// body font, which is a few pixels wider per glyph and would clip a 40-char
/// SHA-1 digest for no reason.
fn mono_fit(p: &Painter, s: &str, size: f32, max_w: f32) -> String {
    let font = egui::FontId::new(size, egui::FontFamily::Monospace);
    let w = |v: &str| p.layout_no_wrap(v.to_owned(), font.clone(), Color32::WHITE).size().x;
    if w(s) <= max_w { return s.to_owned(); }
    let chars: Vec<char> = s.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand = format!("{}…", chars[..mid].iter().collect::<String>());
        if w(&cand) <= max_w { lo = mid; } else { hi = mid - 1; }
    }
    format!("{}…", chars[..lo].iter().collect::<String>())
}

fn mono_text(p: &Painter, pos: Pos2, s: &str, size: f32, color: Color32, max_w: f32) {
    p.text(pos, Align2::LEFT_CENTER, mono_fit(p, s, size, max_w),
           egui::FontId::new(size, egui::FontFamily::Monospace), color);
}

/// 常规 tab > 文件校验. MD5 / SHA-1 / SHA-256 are computed in ONE worker
/// pass over the file. 「检验文件…」 opens the modal safety-verification popup
/// and starts hashing automatically, so a downloaded file can be checked
/// against its .sha256 manifest in a single click.
fn draw_hash_card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    use crate::app::HashView;
    let t = d.theme;
    let mut actions = Vec::new();
    dcard_head(d, p, r, "文件校验", MonoIcon::NumberRow);
    let now = d.ctx.input(|i| i.time);
    let unsupported = view.is_dir;

    // Right-hand header controls: [未更新] [检验文件…] [计算 / 重新计算].
    let stale = view.hash_stale && matches!(view.hash, HashView::Idle);
    let (label, primary, enabled) = match &view.hash {
        HashView::Idle => ("计算校验值", true, !unsupported),
        HashView::Done { .. } => ("重新计算", false, !unsupported),
        HashView::Error(_) => ("重试", false, !unsupported),
        HashView::Running { .. } => ("取消", false, true),
    };
    let bw = if primary { 96.0 } else { 76.0 };
    let btn_x = r.right() - 12.0 - bw;
    let verify_w = 96.0;
    let verify_x = btn_x - 8.0 - verify_w;
    if stale {
        let sw = 60.0;
        let sx = verify_x - 8.0 - sw;
        let sr = Rect::from_min_size(egui::pos2(sx, r.top() + 6.0), egui::vec2(sw, 24.0));
        let amber = Color32::from_rgb(242, 164, 72);
        p.rect_filled(sr, CornerRadius::same(5), anim::dim(amber, 0.16));
        p.rect_stroke(sr, CornerRadius::same(5), Stroke::new(1.0_f32, anim::dim(amber, 0.6)),
                      egui::StrokeKind::Inside);
        text(p, sr.center(), Align2::CENTER_CENTER, "未更新", 10.0, amber);
    }
    let vr = Rect::from_min_size(egui::pos2(verify_x, r.top() + 7.0),
                                 egui::vec2(verify_w, 24.0));
    if dbutton(d, ui, p, vr, "检验文件…", false, !unsupported, "hash", "verify") {
        actions.push(Action::OpenHashVerify { path: view.path.clone() });
    }
    let btn = Rect::from_min_size(egui::pos2(btn_x, r.top() + 7.0), egui::vec2(bw, 24.0));
    if dbutton(d, ui, p, btn, label, primary, enabled, "hash", "action") {
        actions.push(match &view.hash {
            HashView::Running { .. } => Action::CancelFileHashes,
            _ => Action::ComputeFileHashes,
        });
    }

    // Three digest rows; labels pinned so all hex strings start at the same x.
    let value_x = r.left() + 66.0;
    let copy_w = 24.0;
    let copy_x = r.right() - 12.0 - copy_w;
    let value_w = (copy_x - 8.0 - value_x).max(40.0);
    let row_top = r.top() + 42.0;

    let (v0, v1, v2, err): (String, String, String, bool) = match &view.hash {
        HashView::Done { md5, sha1, sha256 } =>
            (md5.clone(), sha1.clone(), sha256.clone(), false),
        HashView::Error(e) => (e.clone(), "—".into(), "—".into(), true),
        HashView::Running { read, total } => {
            let pct = if *total > 0 {
                (*read * 100).checked_div(*total).unwrap_or(0).min(99)
            } else { 0 };
            (format!("计算中… {pct}%"), "—".into(), "—".into(), false)
        }
        HashView::Idle => (
            if unsupported { "仅支持对文件计算校验值".into() } else { "未计算".into() },
            if unsupported { String::new() } else { "未计算".into() },
            if unsupported { String::new() } else { "未计算".into() }, false,
        ),
    };

    let vals = [v0.as_str(), v1.as_str(), v2.as_str()];
    for (i, tag) in ["MD5", "SHA-1", "SHA-256"].iter().enumerate() {
        let y = row_top + i as f32 * 26.0;
        let cy = y + 12.0;
        if i > 0 {
            hline(p, r.left() + 12.0, r.right() - 12.0, y, anim::dim(t.divider, 0.7));
        }
        text(p, egui::pos2(r.left() + 14.0, cy), Align2::LEFT_CENTER,
             tag, 10.5, t.text_sub);
        let copied_at = d.ctx.data(|m| m.get_temp::<f64>(
            Id::new(("zf-hash-copied", view.page_gen, i))).unwrap_or(-1e9));
        let fresh = now - copied_at < 1.6;
        let colour = if err && i == 0 { t.danger }
                      else if fresh { t.accent }
                      else if matches!(view.hash, HashView::Idle | HashView::Running { .. }) { t.text_faint }
                      else { t.text };
        let shown = if fresh { "已复制到剪贴板".to_string() } else { vals[i].to_string() };
        // SHA-256 is 64 hex chars; a slightly smaller mono face keeps the
        // whole digest visible next to its copy button.
        let size = if i == 2 { 9.5 } else { 10.5 };
        mono_text(p, egui::pos2(value_x, cy), &shown, size, colour, value_w);

        if let HashView::Done { md5, sha1, sha256 } = &view.hash {
            let cr = Rect::from_min_size(egui::pos2(copy_x, y + 2.0),
                                         egui::vec2(copy_w, 20.0));
            let resp = ui.interact(cr, did("hash", &format!("copy{i}")), Sense::click());
            let hv = anim::fade(d.ctx, ("hash", "copy-hov", i), resp.hovered(), anim::HOVER);
            p.rect_filled(cr, CornerRadius::same(4), anim::dim(t.control_hover, hv));
            p.rect_stroke(cr, CornerRadius::same(4), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            mono_icon(d, p, MonoIcon::Copy,
                      Rect::from_min_size(egui::pos2(cr.center().x - 6.0, cr.center().y - 6.0),
                                         egui::vec2(12.0, 12.0)),
                      anim::mix(t.text_sub, t.accent, hv));
            if dclick(d.ctx, &resp) {
                let v = match i { 0 => md5, 1 => sha1, _ => sha256 };
                d.ctx.copy_text(v.clone());
                d.ctx.data_mut(|m| m.insert_temp(
                    Id::new(("zf-hash-copied", view.page_gen, i)), now));
                d.ctx.request_repaint_after(Duration::from_millis(1700));
            }
        }
    }

    // Live progress track while the worker is reading.
    if let HashView::Running { read, total } = &view.hash {
        let bar = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.bottom() - 7.0),
                                      egui::vec2(r.width() - 28.0, 2.0));
        p.rect_filled(bar, CornerRadius::same(1), t.divider);
        let frac = if *total > 0 { (*read as f32 / *total as f32).clamp(0.0, 1.0) } else { 0.0 };
        if frac > 0.0 {
            p.rect_filled(Rect::from_min_size(bar.min, egui::vec2(bar.width() * frac, bar.height())),
                          CornerRadius::same(1), t.accent);
        }
        d.ctx.request_repaint_after(Duration::from_millis(60));
    }
    actions
}

/// Small button used only by the verification popup. Uses `dclick` so it is
/// not affected by `clicks_blocked` (which is set while any modal is open).
fn verify_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, primary: bool, enabled: bool, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did("zfverify", key), Sense::click());
    let hov = anim::fade(d.ctx, ("zfverify", "hov", key),
                         enabled && resp.hovered(), anim::HOVER);
    let bg = if primary {
        anim::mix(t.accent, Color32::WHITE, hov * 0.14)
    } else {
        anim::mix(t.control_bg, t.control_hover, hov)
    };
    p.rect_filled(r, CornerRadius::same(6),
                  if enabled { bg } else { anim::dim(bg, 0.45) });
    p.rect_stroke(r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if primary { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    let fg = if primary { t.on_accent } else { t.text };
    text(p, r.center(), Align2::CENTER_CENTER, label, 11.0,
         if enabled { fg } else { anim::dim(fg, 0.45) });
    enabled && dclick(d.ctx, &resp)
}

fn short_hash(s: &str) -> String {
    if s.len() <= 18 { return s.to_owned(); }
    format!("{}…{}", &s[..10], &s[s.len() - 6..])
}

fn verdict_mark(p: &Painter, c: Pos2, colour: Color32, bad: bool, unknown: bool) {
    p.circle_filled(c, 20.0, anim::dim(colour, 0.18));
    p.circle_stroke(c, 20.0, Stroke::new(1.5_f32, colour));
    if bad {
        p.line_segment([egui::pos2(c.x - 7.0, c.y - 7.0), egui::pos2(c.x + 7.0, c.y + 7.0)],
                       Stroke::new(2.2_f32, colour));
        p.line_segment([egui::pos2(c.x + 7.0, c.y - 7.0), egui::pos2(c.x - 7.0, c.y + 7.0)],
                       Stroke::new(2.2_f32, colour));
    } else if unknown {
        p.line_segment([egui::pos2(c.x, c.y - 8.0), egui::pos2(c.x, c.y + 1.0)],
                       Stroke::new(2.2_f32, colour));
        p.circle_filled(egui::pos2(c.x, c.y + 7.0), 1.4, colour);
    } else {
        p.line_segment([egui::pos2(c.x - 8.0, c.y), egui::pos2(c.x - 2.0, c.y + 6.0)],
                       Stroke::new(2.2_f32, colour));
        p.line_segment([egui::pos2(c.x - 2.0, c.y + 6.0), egui::pos2(c.x + 9.0, c.y - 7.0)],
                       Stroke::new(2.2_f32, colour));
    }
}

/// Click resolution inside the child viewport. `Response::clicked()` is
/// primary; a raw pointer-release fallback covers the occasional re-entrant
/// viewport frame that reports no click.
fn picker_click(ctx: &Context, r: Rect, resp: &Response) -> bool {
    if resp.clicked() { return true; }
    ctx.input(|i| i.pointer.primary_released()
        && i.pointer.latest_pos().is_some_and(|q| r.contains(q)))
}

/// Time-threshold double click, independent of egui's child-viewport
/// `double_clicked` (which is not always delivered for immediate viewports).
fn picker_double(ctx: &Context, key: Id, path: &std::path::Path) -> bool {
    let now = ctx.input(|i| i.time);
    let s = path.to_string_lossy().into_owned();
    let prev: Option<(f64, String)> = ctx.data(|m| m.get_temp(key));
    let dbl = prev.as_ref().is_some_and(|(t, p)| *p == s && now - *t < 0.45);
    ctx.data_mut(|m| m.insert_temp(key, Some((now, s))));
    dbl
}

/// Self-drawn replacement for the OS "Open" dialog when choosing a checksum
/// manifest. Painted INSIDE the properties viewport, so it stays above the
/// 文件安全检验 popup instead of appearing behind a separate OS window.
fn draw_file_picker(
    d: &mut Draw, ui: &mut Ui, rect: Rect, view: &PropertiesView,
) -> Vec<Action> {
    let Some(snap) = d.picker.clone() else { return Vec::new(); };
    if snap.owner != view.path { return Vec::new(); }
    let t = d.theme;
    let mut actions = Vec::new();
    let p = ui.painter().clone();
    let p = &p;
    let ctx = ui.ctx().clone();
    ctx.data_mut(|m| m.insert_temp(dlg_esc_key(), true));

    let w = 520.0_f32.min(rect.width() - 24.0).max(340.0);
    let h = 600.0_f32.min(rect.height() - 40.0).max(380.0);
    let card0 = Rect::from_center_size(rect.center(), egui::vec2(w, h));
    let a = anim::fade(&ctx, ("zf-picker-in", snap.gen), true, 0.20);
    let card = anim::rise(card0, a, 12.0);
    let blocker = ui.interact(rect, Id::new(("zf-picker-block", view.instance_id)),
                              Sense::click());
    p.rect_filled(rect, CornerRadius::ZERO,
                  Color32::from_black_alpha((104.0 * a) as u8));
    for i in (1..=3).rev() {
        let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
            .translate(egui::vec2(0.0, i as f32 * 2.0));
        p.rect_filled(sh, CornerRadius::same(14),
                      Color32::from_black_alpha((10.0 * a) as u8));
    }
    p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(12),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)), egui::StrokeKind::Inside);
    let inner = card.shrink(18.0);
    let top_y = inner.top();
    let bot_y = inner.bottom();

    text(p, egui::pos2(inner.left(), top_y + 12.0), Align2::LEFT_CENTER,
         "选择校验文件", 14.5, anim::dim(t.text, a));
    text(p, egui::pos2(inner.left(), top_y + 34.0), Align2::LEFT_CENTER,
         &fit(p, "从本机选择 .sha256 / .md5 等校验清单，双击或点「打开」即可比对",
              10.0, inner.width() - 130.0), 10.0, anim::dim(t.text_sub, a));
    let filter_r = Rect::from_min_size(
        egui::pos2(inner.right() - 116.0, top_y + 2.0), egui::vec2(116.0, 24.0));
    let filter_label = if snap.show_all { "全部文件" } else { "仅校验文件" };
    if dbutton(d, ui, p, filter_r, filter_label, false, true, "zfpicker", "filter") {
        actions.push(Action::FilePickerToggleFilter);
    }
    hline(p, inner.left(), inner.right(), top_y + 50.0, t.divider);

    // --- breadcrumbs -------------------------------------------------------
    let mut cx = inner.left();
    let crumb_y = top_y + 58.0;
    for (i, (label, path)) in snap.crumbs.iter().enumerate() {
        let label_w = width(p, label, 10.0).min(112.0) + 18.0;
        if cx + label_w > inner.right() - 60.0 { break; }
        let cr = Rect::from_min_size(egui::pos2(cx, crumb_y),
                                     egui::vec2(label_w, 22.0));
        let resp = ui.interact(cr, did("zfpicker", &format!("crumb{i}")), Sense::click());
        let hov = picker_click(&ctx, cr, &resp) || resp.hovered();
        let ch = anim::fade(&ctx, ("zfpicker-crumb-h", i), hov, anim::HOVER);
        p.rect_filled(cr, CornerRadius::same(5),
                      anim::dim(anim::mix(t.control_bg, t.accent, 0.20 * ch), a));
        text(p, cr.center(), Align2::CENTER_CENTER,
             &fit(p, label, 10.0, label_w - 12.0), 10.0,
             anim::dim(if i == snap.crumbs.len() - 1 { t.accent } else { t.text_sub }, a));
        if picker_click(&ctx, cr, &resp) {
            actions.push(Action::FilePickerNavigate { path: path.clone() });
        }
        cx += label_w + 4.0;
        text(p, egui::pos2(cx, crumb_y + 11.0), Align2::LEFT_CENTER,
             "›", 10.0, anim::dim(t.text_faint, a));
        cx += 12.0;
    }

    // --- toolbar -----------------------------------------------------------
    let tb_y = top_y + 88.0;
    let up_r = Rect::from_min_size(egui::pos2(inner.left(), tb_y),
                                   egui::vec2(88.0, 24.0));
    let home_r = Rect::from_min_size(egui::pos2(up_r.right() + 8.0, tb_y),
                                     egui::vec2(76.0, 24.0));
    let re_r = Rect::from_min_size(egui::pos2(home_r.right() + 8.0, tb_y),
                                   egui::vec2(64.0, 24.0));
    if dbutton(d, ui, p, up_r, "向上一级", false, !snap.at_root(), "zfpicker", "up") {
        actions.push(Action::FilePickerUp);
    }
    if dbutton(d, ui, p, home_r, "此电脑", false, true, "zfpicker", "home") {
        actions.push(Action::FilePickerNavigate { path: PathBuf::new() });
    }
    if dbutton(d, ui, p, re_r, "刷新", false, true, "zfpicker", "refresh") {
        actions.push(Action::FilePickerRefresh);
    }
    text(p, egui::pos2(inner.right(), tb_y + 12.0), Align2::RIGHT_CENTER,
         &format!("{} 项", snap.entries.len()), 10.0, anim::dim(t.text_faint, a));

    // --- file list ---------------------------------------------------------
    let list_r = Rect::from_min_max(
        egui::pos2(inner.left(), top_y + 120.0),
        egui::pos2(inner.right(), bot_y - 96.0));
    p.rect_filled(list_r, CornerRadius::same(6), anim::dim(t.control_bg, a));
    p.rect_stroke(list_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    const ROW_H: f32 = 28.0;
    let max_off = (snap.entries.len() as f32 * ROW_H - list_r.height()).max(0.0);
    let scroll_key = Id::new(("zf-picker-scroll", view.instance_id, snap.gen));
    let mut off: f32 = ctx.data(|m| m.get_temp(scroll_key).unwrap_or(0.0));
    if ui.rect_contains_pointer(list_r) {
        let delta = ctx.input(|i| i.smooth_scroll_delta.y);
        if delta.abs() > 0.001 { off -= delta; }
    }
    off = off.clamp(0.0, max_off);
    ctx.data_mut(|m| m.insert_temp(scroll_key, off));
    let cp = p.with_clip_rect(list_r);
    let dbl_key = Id::new(("zf-picker-dbl", view.instance_id));
    if let Some(err) = &snap.error {
        text(&cp, list_r.center(), Align2::CENTER_CENTER,
             &fit(&cp, err, 11.0, list_r.width() - 20.0), 11.0,
             anim::dim(t.danger, a));
    } else if snap.entries.is_empty() {
        text(&cp, list_r.center(), Align2::CENTER_CENTER,
             "此文件夹中没有匹配的校验文件", 11.0, anim::dim(t.text_faint, a));
    }
    for (i, e) in snap.entries.iter().enumerate() {
        let y = list_r.top() + i as f32 * ROW_H - off;
        if y + ROW_H < list_r.top() - 1.0 || y > list_r.bottom() + 1.0 { continue; }
        let rr = Rect::from_min_max(
            egui::pos2(list_r.left() + 3.0, y + 1.0),
            egui::pos2(list_r.right() - 3.0, y + ROW_H - 1.0));
        let resp = ui.interact(rr, did("zfpicker", &format!("row{i}")), Sense::click());
        let selected = snap.selected.as_ref() == Some(&e.path);
        let rh = anim::fade(&ctx, ("zfpicker-row-h", &e.path),
                            resp.hovered() && !selected, anim::HOVER);
        if selected || rh > 0.001 {
            cp.rect_filled(rr, CornerRadius::same(4),
                           anim::dim(if selected { t.row_selected }
                                     else { t.row_hover }, if selected { a } else { a * rh }));
        }
        let icon_r = Rect::from_min_size(
            egui::pos2(rr.left() + 8.0, rr.center().y - 9.0),
            egui::vec2(18.0, 18.0));
        let icon = if e.is_dir {
            if e.is_drive { ColorIcon::Drive } else { ColorIcon::Folder }
        } else { ColorIcon::for_path(&e.path) };
        paint_icon(d, &cp, icon, icon_r);
        text(&cp, egui::pos2(rr.left() + 34.0, rr.center().y), Align2::LEFT_CENTER,
             &fit(&cp, &e.name, 11.0, rr.width() - 130.0), 11.0,
             anim::dim(t.text, a));
        let meta = if e.is_dir { "文件夹".to_owned() }
                   else { crate::loader::format_size(e.size) };
        text(&cp, egui::pos2(rr.right() - 10.0, rr.center().y), Align2::RIGHT_CENTER,
             &meta, 10.0, anim::dim(t.text_faint, a));
        if picker_click(&ctx, rr, &resp) {
            let dbl = resp.double_clicked() || picker_double(&ctx, dbl_key, &e.path);
            if dbl {
                actions.push(if e.is_dir {
                    Action::FilePickerNavigate { path: e.path.clone() }
                } else {
                    Action::FilePickerConfirm { path: e.path.clone() }
                });
            } else {
                actions.push(Action::FilePickerSelect { path: e.path.clone() });
            }
        }
    }
    // Scrollbar thumb, purely visual (wheel above drives the offset).
    if max_off > 0.0 {
        let track = Rect::from_min_size(
            egui::pos2(list_r.right() - 6.0, list_r.top() + 3.0),
            egui::vec2(3.0, list_r.height() - 6.0));
        p.rect_filled(track, CornerRadius::same(1), anim::dim(t.divider, a));
        let frac = (list_r.height() / (snap.entries.len() as f32 * ROW_H)).min(1.0);
        let thumb_h = (track.height() * frac).max(18.0);
        let top = track.top() + (track.height() - thumb_h) * (off / max_off);
        p.rect_filled(Rect::from_min_size(egui::pos2(track.left(), top),
                                          egui::vec2(3.0, thumb_h)),
                      CornerRadius::same(1), anim::dim(t.accent, 0.75 * a));
    }

    // --- current path + footer buttons -------------------------------------
    text(p, egui::pos2(inner.left(), bot_y - 84.0), Align2::LEFT_CENTER,
         &fit(p, &format!("当前位置：{}", if snap.at_root() { "此电脑".into() }
                         else { snap.cwd.to_string_lossy().into_owned() }),
              10.0, inner.width()), 10.0, anim::dim(t.text_sub, a));
    if let Some(sel) = &snap.selected {
        text(p, egui::pos2(inner.left(), bot_y - 66.0), Align2::LEFT_CENTER,
             &fit(p, &format!("已选：{}", sel.file_name()
                   .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()),
                  10.0, inner.width()), 10.0, anim::dim(t.accent, a));
    }
    let foot = Rect::from_min_size(egui::pos2(inner.left(), bot_y - 30.0),
                                   egui::vec2(inner.width(), 30.0));
    let cancel_r = Rect::from_min_size(
        egui::pos2(foot.right() - 76.0, foot.top()), egui::vec2(76.0, 30.0));
    let open_r = Rect::from_min_size(
        egui::pos2(cancel_r.left() - 8.0 - 76.0, foot.top()), egui::vec2(76.0, 30.0));
    if dbutton(d, ui, p, cancel_r, "取消", false, true, "zfpicker", "cancel") {
        actions.push(Action::CloseFilePicker);
    }
    let chosen = snap.selected.clone();
    if dbutton(d, ui, p, open_r, "打开", true, chosen.is_some(), "zfpicker", "open") {
        if let Some(path) = chosen {
            actions.push(if path.is_dir() {
                Action::FilePickerNavigate { path }
            } else {
                Action::FilePickerConfirm { path }
            });
        }
    }
    if blocker.clicked() {
        let outside = ctx.input(|i| i.pointer.latest_pos()
            .is_some_and(|q| !card.contains(q)));
        if outside { actions.push(Action::CloseFilePicker); }
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseFilePicker);
    }
    actions
}

/// Modal 文件安全检验 popup, painted INSIDE the properties viewport so the
/// verdict always sits next to the file it describes. One click on
/// 「检验文件…」 auto-starts hashing; picking a manifest or pasting a digest
/// produces an immediate Safe / Weak / Unsafe / Unknown verdict.
fn draw_hash_verify(
    d: &mut Draw, ui: &mut Ui, rect: Rect, view: &PropertiesView,
) -> Vec<Action> {
    if d.verify.as_ref().map(|v| v.path != view.path).unwrap_or(true) {
        return Vec::new();
    }
    let t = d.theme;
    let mut actions = Vec::new();
    let snap = d.verify.as_ref().unwrap().clone();
    let p = ui.painter().clone();
    let p = &p;
    // Clone the Context instead of holding `&ui` borrowed for the whole
    // function: the text field and buttons below need `&mut Ui`.
    let ctx = ui.ctx().clone();

    // Escape closes this popup, not the whole properties window.
    ctx.data_mut(|m| m.insert_temp(dlg_esc_key(), true));
    let w = 500.0_f32.min(rect.width() - 32.0).max(340.0);
    let h = 452.0_f32.min(rect.height() - 32.0).max(360.0);
    let card0 = Rect::from_center_size(rect.center(), egui::vec2(w, h));
    let a = anim::fade(&ctx, ("zf-verify-in", snap.gen), true, 0.22);
    let card = anim::rise(card0, a, 14.0);

    // Full-viewport hit blocker: the underlying switches/footer must not
    // receive the same release that dismisses this popup.
    let blocker = ui.interact(rect, Id::new(("zf-verify-block", view.instance_id)),
                              Sense::click());
    p.rect_filled(rect, CornerRadius::ZERO,
                  Color32::from_black_alpha((96.0 * a) as u8));
    for i in (1..=3).rev() {
        let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
            .translate(egui::vec2(0.0, i as f32 * 2.0));
        p.rect_filled(sh, CornerRadius::same(14),
                      Color32::from_black_alpha((10.0 * a) as u8));
    }
    p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(12),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)), egui::StrokeKind::Inside);
    let inner = card.shrink(20.0);

    text(p, egui::pos2(inner.left(), inner.top() + 12.0), Align2::LEFT_CENTER,
         "文件安全检验", 15.0, anim::dim(t.text, a));
    text(p, egui::pos2(inner.right(), inner.top() + 12.0), Align2::RIGHT_CENTER,
         &fit(p, &snap.name, 10.5, inner.width() * 0.5), 10.5,
         anim::dim(t.text_faint, a));
    hline(p, inner.left(), inner.right(), inner.top() + 34.0, t.divider);

    // --- verdict ----------------------------------------------------------
    let digests = match &view.hash {
        crate::app::HashView::Done { md5, sha1, sha256 } => Some(crate::hash::Digests {
            md5: md5.clone(), sha1: sha1.clone(), sha256: sha256.clone() }),
        _ => None,
    };
    let cmp = digests.as_ref().map(|dg| crate::hash::compare(dg, &snap.expected));
    let (title, sub, colour, bad, unknown) = match &view.hash {
        crate::app::HashView::Running { .. } =>
            ("正在计算校验值…", "读完后会自动与基准比对，无需再次点击",
             t.accent, false, true),
        crate::app::HashView::Error(e) =>
            ("无法读取文件", e.as_str(), t.danger, true, false),
        crate::app::HashView::Idle if view.is_dir =>
            ("文件夹不支持校验", "请选择一个文件后再进行安全检验",
             t.text_sub, false, true),
        _ => match cmp.as_ref().map(|c| c.verdict) {
            Some(crate::hash::Verdict::Safe) =>
                ("校验通过 · 文件安全", "SHA-256 与基准完全一致，文件字节未被改动",
                 Color32::from_rgb(0x2E, 0xA0, 0x6A), false, false),
            Some(crate::hash::Verdict::Weak) =>
                ("校验值一致（建议复核）", "仅 MD5 / SHA-1 一致，建议改用 SHA-256 基准",
                 Color32::from_rgb(0xE2, 0xA0, 0x3F), false, false),
            Some(crate::hash::Verdict::Unsafe) =>
                ("校验值不匹配 · 存在风险", "文件可能被篡改、替换，或下载不完整",
                 t.danger, true, false),
            _ => ("尚未提供校验基准", "选择校验清单文件，或粘贴官方公布的校验值",
                  t.text_sub, false, true),
        },
    };
    let badge_c = egui::pos2(inner.left() + 22.0, inner.top() + 68.0);
    verdict_mark(p, badge_c, anim::dim(colour, a), bad, unknown);
    text(p, egui::pos2(inner.left() + 54.0, inner.top() + 60.0), Align2::LEFT_CENTER,
         &fit(p, title, 14.0, inner.width() - 60.0), 14.0, anim::dim(colour, a));
    text(p, egui::pos2(inner.left() + 54.0, inner.top() + 82.0), Align2::LEFT_CENTER,
         &fit(p, sub, 10.5, inner.width() - 60.0), 10.5, anim::dim(t.text_sub, a));

    let source = if snap.expected.source.is_empty() {
        "基准：未选择".to_owned()
    } else {
        let extra = if snap.expected.matched_name { " · 已匹配同名条目" } else { "" };
        format!("基准：{}{}", snap.expected.source, extra)
    };
    text(p, egui::pos2(inner.left(), inner.top() + 110.0), Align2::LEFT_CENTER,
         &fit(p, &source, 10.0, inner.width() - 110.0), 10.0,
         anim::dim(t.text_faint, a));
    if let Some(dg) = &digests {
        let cr = Rect::from_min_size(
            egui::pos2(inner.right() - 100.0, inner.top() + 98.0),
            egui::vec2(100.0, 24.0));
        if verify_button(d, ui, p, cr, "复制 SHA-256", false, true, "copy256") {
            d.ctx.copy_text(dg.sha256.clone());
        }
    } else {
        let cr = Rect::from_min_size(
            egui::pos2(inner.right() - 84.0, inner.top() + 98.0),
            egui::vec2(84.0, 24.0));
        if verify_button(d, ui, p, cr, "立即计算", false, true, "compute") {
            actions.push(Action::ComputeFileHashes);
        }
    }

    // --- per-algorithm rows ------------------------------------------------
    let rows: [(&str, crate::hash::Row, Option<&String>, Option<&String>); 3] = [
        ("MD5", cmp.as_ref().map(|c| c.md5).unwrap_or(crate::hash::Row::Missing),
         snap.expected.md5.as_ref(), digests.as_ref().map(|d| &d.md5)),
        ("SHA-1", cmp.as_ref().map(|c| c.sha1).unwrap_or(crate::hash::Row::Missing),
         snap.expected.sha1.as_ref(), digests.as_ref().map(|d| &d.sha1)),
        ("SHA-256", cmp.as_ref().map(|c| c.sha256).unwrap_or(crate::hash::Row::Missing),
         snap.expected.sha256.as_ref(), digests.as_ref().map(|d| &d.sha256)),
    ];
    for (i, (tag, row, exp, actual)) in rows.iter().enumerate() {
        let y = inner.top() + 128.0 + i as f32 * 30.0;
        let cy = y + 14.0;
        p.rect_filled(Rect::from_min_size(egui::pos2(inner.left(), y),
                                          egui::vec2(inner.width(), 28.0)),
                      CornerRadius::same(5), anim::dim(t.control_bg, a));
        text(p, egui::pos2(inner.left() + 10.0, cy), Align2::LEFT_CENTER,
             tag, 10.5, anim::dim(t.text, a));
        let (chip, chip_col) = match row {
            crate::hash::Row::Match => ("√ 一致", Color32::from_rgb(0x2E, 0xA0, 0x6A)),
            crate::hash::Row::Mismatch => ("× 不一致", t.danger),
            crate::hash::Row::Missing => ("— 未提供", t.text_faint),
        };
        let cr = Rect::from_min_size(egui::pos2(inner.left() + 76.0, y + 4.0),
                                     egui::vec2(62.0, 20.0));
        p.rect_filled(cr, CornerRadius::same(4), anim::dim(chip_col, 0.14 * a));
        text(p, cr.center(), Align2::CENTER_CENTER, chip, 9.5,
             anim::dim(chip_col, a));
        let detail = match row {
            crate::hash::Row::Missing => "没有该算法的基准值".to_owned(),
            crate::hash::Row::Match => format!("实测 {}", short_hash(actual.unwrap().as_str())),
            crate::hash::Row::Mismatch => format!("基准 {}  ≠  实测 {}",
                short_hash(exp.unwrap().as_str()), short_hash(actual.unwrap().as_str())),
        };
        text(p, egui::pos2(inner.left() + 148.0, cy), Align2::LEFT_CENTER,
             &fit(p, &detail, 9.5, inner.width() - 158.0), 9.5,
             anim::dim(if *row == crate::hash::Row::Mismatch { t.danger }
                       else { t.text_sub }, a));
    }

    // --- quick compare: paste / type one digest ---------------------------
    text(p, egui::pos2(inner.left(), inner.top() + 228.0), Align2::LEFT_CENTER,
         "粘贴校验值快速比对", 10.5, anim::dim(t.text_sub, a));
    let field_r = Rect::from_min_size(
        egui::pos2(inner.left(), inner.top() + 240.0),
        egui::vec2(inner.width() - 158.0, 28.0));
    let te = {
        let buf = &mut d.verify.as_mut().unwrap().manual;
        ui.put(field_r, egui::TextEdit::singleline(buf)
            .font(egui::FontId::new(10.5, egui::FontFamily::Monospace))
            .hint_text("SHA-256 / SHA-1 / MD5 校验值"))
    };
    let paste_r = Rect::from_min_size(
        egui::pos2(field_r.right() + 6.0, field_r.top()), egui::vec2(66.0, 28.0));
    let cmp_r = Rect::from_min_size(
        egui::pos2(paste_r.right() + 6.0, field_r.top()), egui::vec2(80.0, 28.0));
    if verify_button(d, ui, p, paste_r, "粘贴", false, true, "paste") {
        actions.push(Action::HashVerifyPaste);
    }
    let manual_now = d.verify.as_ref().unwrap().manual.clone();
    if verify_button(d, ui, p, cmp_r, "比对", true, !manual_now.trim().is_empty(), "compare") {
        actions.push(Action::HashVerifyManual { value: manual_now.clone() });
    }
    if te.has_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter))
        && !manual_now.trim().is_empty() {
        actions.push(Action::HashVerifyManual { value: manual_now });
    }
    if let Some(note) = &snap.note {
        text(p, egui::pos2(inner.left(), inner.top() + 282.0), Align2::LEFT_CENTER,
             &fit(p, note, 10.0, inner.width()), 10.0, anim::dim(t.danger, a));
    }
    if matches!(view.hash, crate::app::HashView::Running { .. }) {
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    // --- footnote + footer buttons ----------------------------------------
    let note_y = inner.bottom() - 58.0;
    text(p, egui::pos2(inner.left(), note_y), Align2::LEFT_CENTER,
         &fit(p, "哈希一致只说明文件与基准字节相同，不代表不含恶意代码或来源可信；",
              9.5, inner.width()), 9.5, anim::dim(t.text_faint, a));
    text(p, egui::pos2(inner.left(), note_y + 16.0), Align2::LEFT_CENTER,
         &fit(p, "请优先使用官方公布的 SHA-256 校验值。", 9.5, inner.width()),
         9.5, anim::dim(t.text_faint, a));
    let foot = Rect::from_min_size(
        egui::pos2(inner.left(), inner.bottom() - 28.0),
        egui::vec2(inner.width(), 28.0));
    let close_r = Rect::from_min_size(
        egui::pos2(foot.right() - 76.0, foot.top()), egui::vec2(76.0, 28.0));
    let pick_r = Rect::from_min_size(
        egui::pos2(close_r.left() - 8.0 - 118.0, foot.top()), egui::vec2(118.0, 28.0));
    if verify_button(d, ui, p, pick_r, "选择检验文件…", false, true, "pick") {
        actions.push(Action::PickVerifyFile);
    }
    if verify_button(d, ui, p, close_r, "关闭", false, true, "close") {
        actions.push(Action::CloseHashVerify);
    }
    if blocker.clicked() {
        let outside = ctx.input(|i| i.pointer.latest_pos()
            .is_some_and(|q| !card.contains(q)));
        if outside { actions.push(Action::CloseHashVerify); }
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseHashVerify);
    }
    actions
}

// ---------------------------------------------------------------------------
// 格式化 / 磁盘清理 cards (drives only)
// ---------------------------------------------------------------------------

