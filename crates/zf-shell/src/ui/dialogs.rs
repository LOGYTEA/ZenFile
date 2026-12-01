//! Fixed-size independent dialogs: Properties (常规 / 共享 / 安全) and the
//! file-operation progress window. Both are real OS viewports painted with the
//! shell's own primitives - semantic palette, Fluent icons, cards, hover fades.

#![allow(clippy::too_many_arguments)]

use super::*;
use crate::ops::OpUnit;
use crate::theme::{OP_W, OP_H_BAR, RENAME_FAIL_H, RENAME_FAIL_W};
use crate::app::RenameFailure;
use crate::{anim, opchart, sysinfo};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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

/// 常规 tab > 格式化. 完整的文件系统 / 分配单位 / 卷标 / 快速格式化选项都
/// 收进独立向导窗口，属性页这里只呈现当前卷状态与一个入口，避免把破坏性
/// 操作和常规属性挤在同一屏。
fn draw_format_card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    dcard_head(d, p, r, "格式化", MonoIcon::HardDrive);
    let class = crate::devices::classify(&view.path);
    let fss = crate::devices::format_fs_options(class);
    if fss.is_empty() {
        text(p, egui::pos2(r.left() + 14.0, r.top() + 54.0), Align2::LEFT_CENTER,
             &fit(p, crate::devices::unsupported_reason(class), 11.0, r.width() - 28.0),
             11.0, t.text_sub);
        return actions;
    }
    let fs = view.stat.as_ref().and_then(|s| s.fs_type.clone())
        .filter(|f| fss.iter().any(|(n, _)| *n == f.as_str()))
        .unwrap_or_else(|| crate::devices::default_fs(class));
    let unit = crate::devices::current_allocation_unit(&view.path)
        .map(crate::devices::unit_label).unwrap_or_else(|| "未知".to_owned());
    text(p, egui::pos2(r.left() + 14.0, r.top() + 50.0), Align2::LEFT_CENTER,
         &format!("文件系统 {fs}  ·  分配单位 {unit}"), 11.0, t.text);
    text(p, egui::pos2(r.left() + 14.0, r.top() + 65.0), Align2::LEFT_CENTER,
         "可指定簇大小、卷标与快速格式化；需二次确认", 9.5, t.text_sub);
    let bw = 128.0;
    let br = Rect::from_min_size(
        egui::pos2(r.right() - 14.0 - bw, r.bottom() - 30.0), egui::vec2(bw, 26.0));
    if dbutton(d, ui, p, br, "格式化…", true, true, "fmt", "wizard") {
        actions.push(Action::OpenFormat { path: view.path.clone() });
    }
    actions
}

/// 常规 tab > 磁盘清理. Non-destructive: launches Windows 磁盘清理 for the
/// drive so the user can reclaim temp / recycle-bin space.
fn draw_disk_cleanup_card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    dcard_head(d, p, r, "磁盘清理", MonoIcon::Puzzle);
    let desc = "清理系统垃圾 / 回收站，或用 TreeMap 分析各目录实际占用";
    text(p, egui::pos2(r.left() + 14.0, r.top() + 50.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.0, r.width() - 28.0), 10.0, t.text_sub);
    let bw = 110.0;
    let by = r.bottom() - 28.0;
    let bx = r.right() - 14.0 - bw;
    let br = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(bw, 26.0));
    let al = br.translate(egui::vec2(-(bw + 8.0), 0.0));
    if dbutton(d, ui, p, al, "空间分析", false, true, "clean", "analyse") {
        actions.push(Action::OpenSpaceAnalysis { path: view.path.clone() });
    }
    if dbutton(d, ui, p, br, "磁盘清理", true, true, "clean", "go") {
        actions.push(Action::OpenDiskCleanup { path: view.path.clone() });
    }
    actions
}

// ---------------------------------------------------------------------------
// Per-item drafts for the editable tabs. Stored in egui's temp map, keyed by
// path, so switching tabs never loses what the user typed and a different
// item always starts from its own real values.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PropDraft {
    icon_file: String,
    icon_index: i32,
    share_on: bool,
    share_name: String,
    share_remark: String,
    share_all: bool,
    share_max: u32,
    acl_principal: String,
    acl_right: String,
    acl_allow: bool,
    /// Two-step destructive-action confirmation, scoped to this dialog.
    confirm_delete_share: bool,
    acl_confirm: Option<String>,
    /// Selected target filesystem for the 格式化 card (NTFS / FAT32 / exFAT / ReFS).
    format_fs: String,
}

fn draft_id(view: &PropertiesView) -> Id {
    Id::new(("zf-prop-draft", view.path.to_string_lossy().to_string()))
}

fn seed_draft(view: &PropertiesView) -> PropDraft {
    let st = view.stat.as_ref();
    let own_name = st.and_then(|s| s.own_share.clone());
    let own_entry = st.and_then(|s| s.share.shares.iter().find(|s| s.name == own_name.as_deref().unwrap_or("")));
    PropDraft {
        // Before the async stat arrives the icon file is empty; applying the
        // default draft then wrote "IconResource=,3" into desktop.ini. Always
        // seed a real, valid icon resource.
        icon_file: st.map(|s| s.icon.file.clone()).filter(|f| !f.is_empty())
            .unwrap_or_else(|| crate::foldericon::presets()[0].1.clone()),
        icon_index: st.map(|s| s.icon.index).unwrap_or(3),
        share_on: own_name.is_some(),
        share_name: own_name.unwrap_or_else(|| folder_name(&view.path)),
        share_remark: own_entry.map(|s| s.remark.clone()).unwrap_or_default(),
        share_all: own_entry.map(|s| s.perm.contains("完全") || s.perm.contains("ALL")).unwrap_or(false),
        share_max: own_entry.map(|s| s.max_uses).unwrap_or(0),
        acl_principal: String::new(),
        acl_right: "RX".to_string(),
        acl_allow: true,
        confirm_delete_share: false,
        acl_confirm: None,
        format_fs: {
            // Only drive roots need a device classification; classifying a
            // regular file would issue a storage IOCTL on every dialog open.
            if zenfile_core::model::is_drive_root(&view.path) {
                let class = crate::devices::classify(&view.path);
                let opts = crate::devices::format_fs_options(class);
                let current = st.and_then(|s| s.fs_type.clone());
                match current.filter(|f| opts.iter().any(|(n, _)| *n == f.as_str())) {
                    Some(f) => f,
                    None => crate::devices::default_fs(class),
                }
            } else { "NTFS".to_owned() }
        },
    }
}

fn read_draft(d: &Draw, view: &PropertiesView) -> PropDraft {
    d.ctx.data(|m| m.get_temp::<PropDraft>(draft_id(view))
        .unwrap_or_else(|| seed_draft(view)))
}

fn write_draft(d: &Draw, view: &PropertiesView, dr: &PropDraft) {
    d.ctx.data_mut(|m| m.insert_temp(draft_id(view), dr.clone()));
}

/// Single-line labelled input drawn inside a card.
fn dinput(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
          label: &str, value: &mut String) {
    let t = d.theme;
    text(p, egui::pos2(r.left(), r.center().y), Align2::LEFT_CENTER,
         label, 10.5, t.text_sub);
    let fr = Rect::from_min_size(
        egui::pos2(r.left() + 66.0, r.top() + 1.0),
        egui::vec2((r.width() - 66.0).max(40.0), r.height() - 2.0));
    let _ = ui.put(fr, egui::TextEdit::singleline(value));
}

fn draw_prop_status(d: &mut Draw, p: &Painter, body: Rect,
                    status: &Option<(String, bool)>) {
    let Some((msg, err)) = status else { return; };
    let t = d.theme;
    let c = if *err { t.danger } else { t.accent };
    p.circle_filled(egui::pos2(body.left() + PAD + 4.0, body.bottom() - 15.0), 3.0, c);
    text(p, egui::pos2(body.left() + PAD + 14.0, body.bottom() - 15.0),
         Align2::LEFT_CENTER,
         &fit(p, msg, 10.0, body.width() - PAD * 2.0 - 14.0), 10.0, c);
}

fn draw_general_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let st = view.stat.as_ref();
    // Resolved from the real path at open time. Comparing a translated
    // `kind` string (and defaulting to true before the async stat arrived)
    // made a plain file look like a folder and drew the wrong icon.
    let is_dir = view.is_dir;
    let dash = if st.is_none() { "…" } else { "未知" };

    // --- identity ----------------------------------------------------------
    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 80.0));
    dcard(p, c1, t);
    // Use the EXACT same thumbnail pipeline as the file list. A custom
    // desktop.ini folder icon, a real .exe/.url game icon or an image
    // thumbnail must look identical here and in the list.
    let icon_r = Rect::from_min_size(
        egui::pos2(c1.left() + 16.0, c1.center().y - 22.0), egui::vec2(44.0, 44.0));
    // Drives use a disk icon, never the folder thumbnail the thumbnail
    // pipeline would otherwise fall back to for a drive root.
    // 属性窗口是独立视窗，和文件列表共用一份 ThumbCache 会让 96 px 的请求
    // 与列表 32 px 的请求互相把对方的条目判为过期并丢弃纹理，两个地方都
    // 永远拿不到缩略图，最终一起回退成默认彩色图标。这里用专用缓存，并把
    // 重绘请求发给「本视窗」的 Context，保证异步完成后这个窗口会刷新。
    let shown = if view.is_drive {
        false
    } else {
        d.prop_thumbs.get_path(ui.ctx(), &view.path, is_dir, 96)
            .map(|tex| {
                p.image(tex.id(), icon_r,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE);
            }).is_some()
    };
    if !shown && !view.is_drive {
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }
    if !shown {
        let icon = if view.is_drive {
            crate::devices::classify(&view.path).icon()
        } else {
            ColorIcon::for_entry(&view.path, is_dir, classify(&view.path, false))
        };
        paint_icon(d, p, icon, icon_r);
    }
    let kind = st.map(|s| s.kind.clone()).unwrap_or_else(|| "正在统计".into());
    let chip_w = (width(p, &kind, 10.0) + 20.0).clamp(54.0, 116.0);
    let chip = Rect::from_min_size(
        egui::pos2(c1.right() - 14.0 - chip_w, c1.center().y - 10.0),
        egui::vec2(chip_w, 20.0));
    dtype_chip(p, chip, &kind, t, kind_color(&view.path, is_dir, t));
    let tw = (chip.left() - c1.left() - 80.0).max(50.0);
    text(p, egui::pos2(c1.left() + 72.0, c1.center().y - 10.0), Align2::LEFT_CENTER,
         &fit(p, name, 14.5, tw), 14.5, t.text);
    let path_s = view.path.to_string_lossy().into_owned();
    text(p, egui::pos2(c1.left() + 72.0, c1.center().y + 11.0), Align2::LEFT_CENTER,
         &fit(p, &path_s, 10.0, tw), 10.0, t.text_sub);

    // --- two-column aligned information grid --------------------------------
    let c2 = Rect::from_min_size(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                 egui::vec2(cw, 38.0 + 4.0 * 30.0 + 8.0));
    dcard_head(d, p, c2, "常规信息", MonoIcon::Info);
    let location = view.path.parent()
        .map(|q| q.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path_s.clone());
    let ext = view.path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_uppercase()))
        .unwrap_or_else(|| "无".into());
    let contain = if is_dir {
        st.map(|s| format!("{} 个文件 · {} 个文件夹", s.files, s.dirs))
          .unwrap_or_else(|| dash.into())
    } else { ext };
    // FIXED layout: 类型 is gone, the whole first row belongs to 位置 (a
    // path needs the width), then three rows of left = size/count and
    // right = the three timestamps. No index-based alternation, so the
    // columns never swap when a value is added or removed.
    let left_cells: Vec<(MonoIcon, &str, String)> = vec![
        (MonoIcon::HardDrive, "大小",
            st.map(|s| crate::loader::format_size(s.size)).unwrap_or_else(|| dash.into())),
        (MonoIcon::HardDrive, "占用空间",
            st.map(|s| crate::loader::format_size(s.disk_size)).unwrap_or_else(|| dash.into())),
        (MonoIcon::Apps, if is_dir { "包含" } else { "扩展名" }, contain),
    ];
    let right_cells: Vec<(MonoIcon, &str, String)> = vec![
        (MonoIcon::Clock, "创建时间",
            st.map(|s| fmt_sys_time(s.created)).unwrap_or_else(|| dash.into())),
        (MonoIcon::Clock, "修改时间",
            st.map(|s| fmt_sys_time(s.modified)).unwrap_or_else(|| dash.into())),
        (MonoIcon::Clock, "访问时间",
            st.map(|s| fmt_sys_time(s.accessed)).unwrap_or_else(|| dash.into())),
    ];
    let half = (c2.width() - 16.0) * 0.5;
    let top = c2.top() + 42.0;
    let full = Rect::from_min_size(
        egui::pos2(c2.left() + 8.0, top), egui::vec2(c2.width() - 16.0, 30.0));
    dinfo_cell(d, p, full, MonoIcon::FolderOpen, "位置", &location, t);
    hline(p, c2.left() + 12.0, c2.right() - 12.0, top + 30.0,
          anim::dim(t.divider, 0.85));
    let vx = c2.left() + 8.0 + half;
    p.line_segment([egui::pos2(vx, top + 33.0), egui::pos2(vx, c2.bottom() - 6.0)],
                   Stroke::new(1.0_f32, t.divider));
    for i in 0..3 {
        let y = top + 30.0 + i as f32 * 30.0;
        let lc = Rect::from_min_size(
            egui::pos2(c2.left() + 8.0, y), egui::vec2(half - 4.0, 30.0));
        let rc = Rect::from_min_size(
            egui::pos2(c2.left() + 8.0 + half, y), egui::vec2(half - 4.0, 30.0));
        if i > 0 {
            hline(p, c2.left() + 12.0, c2.right() - 12.0, y,
                  anim::dim(t.divider, 0.85));
        }
        let (li, ll, lv) = &left_cells[i];
        let (ri, rl, rv) = &right_cells[i];
        dinfo_cell(d, p, lc, *li, ll, lv, t);
        dinfo_cell(d, p, rc, *ri, rl, rv, t);
    }
    if st.is_none() {
        d.ctx.request_repaint_after(Duration::from_millis(40));
        let bar = Rect::from_min_size(egui::pos2(c2.left() + 14.0, c2.bottom() - 5.0),
                                     egui::vec2(c2.width() - 28.0, 2.0));
        p.rect_filled(bar, CornerRadius::same(1), t.divider);
        let now = d.ctx.input(|i| i.time) as f32;
        let sw = bar.width() * 0.28;
        let sx = bar.left() + (bar.width() - sw) * (now * 0.45).fract();
        p.rect_filled(Rect::from_min_size(egui::pos2(sx, bar.top()), egui::vec2(sw, 2.0)),
                      CornerRadius::same(1), t.accent);
    }

    // --- attribute switches / 格式化 + 磁盘清理 -------------------------------
    let mut prev_bottom = c2.bottom() + if view.is_drive { 6.0 } else { 10.0 };
    if view.is_drive {
        // 「硬盘信息」卡：介质 / 通道·协议 / 形态 / 连接方式 / 实测顺序读 / 容量。
        // 只读 `diskinfo::cached()`，未命中先画骨架（后台采集完成会 request_repaint）。
        // 属性页内容区不可滚动，这张卡的位置由 `theme::PROP_H` 同步 +26 pt 腾出。
        let cd = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                     egui::vec2(cw, DISK_CARD_H));
        draw_disk_info_card(d, ui, p, cd, view);
        prev_bottom = cd.bottom() + 6.0;
        // Drives replace the file-only 属性 / 文件检验 cards with 格式化
        // (choose a filesystem, then confirm) and 磁盘清理. Both are gated by
        // the device class: optical / floppy / network volumes get a short
        // explanatory card instead of hard-disk-only controls.
        let class = crate::devices::classify(&view.path);
        let cf = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                     egui::vec2(cw, 98.0));
        actions.extend(draw_format_card(d, ui, p, cf, view));
        prev_bottom = cf.bottom() + 6.0;
        if crate::devices::can_cleanup(class) {
            let cc = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                         egui::vec2(cw, 72.0));
            actions.extend(draw_disk_cleanup_card(d, ui, p, cc, view));
            prev_bottom = cc.bottom() + 6.0;
        }
    } else {
    // --- attribute switches: two aligned columns on one COMPACT row ---------
    // The hint now lives IN the header row (right-aligned), so there is no
    // bottom note line. The card shrinks from 140 to 84 pt; that space is
    // what makes room for the process table in 磁盘占用 below.
    let c3 = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                 egui::vec2(cw, 84.0));
    dcard_head(d, p, c3, "属性", MonoIcon::Shield);
    let system = st.map(|s| s.system).unwrap_or(false);
    let nc = if system { t.danger } else { t.text_faint };
    let note = if system { "系统文件 · 部分属性由系统管理" }
               else { "更改需点击应用或确定才会写入磁盘" };
    let nw = width(p, note, 9.5);
    let note_end = c3.right() - 14.0;
    text(p, egui::pos2(note_end, c3.top() + 19.0), Align2::RIGHT_CENTER,
         note, 9.5, nc);
    mono_icon(d, p, if system { MonoIcon::Shield } else { MonoIcon::Info },
              Rect::from_min_size(egui::pos2(note_end - nw - 17.0, c3.top() + 13.0),
                                 egui::vec2(12.0, 12.0)), nc);
    let ro = view.draft_readonly;
    let hi = view.draft_hidden;
    let sw_r = Rect::from_min_size(egui::pos2(c3.left() + 8.0, c3.top() + 39.0),
                                   egui::vec2((c3.width() - 20.0) * 0.5, 38.0));
    let sw2 = sw_r.translate(egui::vec2(sw_r.width() + 4.0, 0.0));
    p.line_segment([egui::pos2(sw_r.right() + 2.0, sw_r.top() + 4.0),
                    egui::pos2(sw_r.right() + 2.0, sw_r.bottom() - 4.0)],
                   Stroke::new(1.0_f32, t.divider));
    if dswitch(d, ui, p, sw_r, MonoIcon::Shield, "只读", "防止修改或删除", ro,
               "prop", "sw-ro") {
        actions.push(Action::SetPropertyDraft { readonly: !ro, hidden: hi });
    }
    if dswitch(d, ui, p, sw2, MonoIcon::EyeOff, "隐藏", "列表中默认不显示", hi,
               "prop", "sw-hi") {
        actions.push(Action::SetPropertyDraft { readonly: ro, hidden: !hi });
    }

    // --- MD5 / SHA-1 / SHA-256, computed on demand -------------------------
    // A fixed 132 pt card between 属性 and 磁盘占用. PROP_H grew 760 -> 800
    // when SHA-256 was added, so 磁盘占用 keeps its original room and never
    // falls below the 86 pt needed to render its two columns.
    let c_hash = Rect::from_min_size(
        egui::pos2(body.left() + PAD, prev_bottom),
        egui::vec2(cw, 132.0));
    actions.extend(draw_hash_card(d, ui, p, c_hash, view));
    prev_bottom = c_hash.bottom() + 10.0;
    }

    // --- cluster footprint + file holders (two compact columns) -------------
    let c4 = Rect::from_min_max(
        egui::pos2(body.left() + PAD, prev_bottom),
        egui::pos2(body.right() - PAD, body.bottom() - 12.0));
    // 驱动器根已经有「容量 / 占用空间」，不再画一份会顶到底部按钮的「磁盘占用」。
    if !view.is_drive && c4.height() > 86.0 {
        dcard_head(d, p, c4, "磁盘占用", MonoIcon::HardDrive);
        let rf = Rect::from_min_size(
            egui::pos2(c4.right() - 82.0, c4.top() + 7.0), egui::vec2(74.0, 24.0));
        let cp = rf.translate(egui::vec2(-(74.0 + 6.0), 0.0));
        if dmini(d, ui, p, cp, "压缩", MonoIcon::Puzzle, "disk", "compact") {
            actions.push(Action::OpenCompactPanel);
        }
        if dmini(d, ui, p, rf, "刷新", MonoIcon::Refresh, "disk", "refresh") {
            actions.push(Action::RefreshFileHolders);
        }
        let inner_top = c4.top() + 40.0;
        let inner_bottom = c4.bottom() - 8.0;
        let mid = c4.center().x;
        p.line_segment([egui::pos2(mid, inner_top), egui::pos2(mid, inner_bottom)],
                       Stroke::new(1.0_f32, t.divider));
        let left = Rect::from_min_max(
            egui::pos2(c4.left() + 14.0, inner_top), egui::pos2(mid - 12.0, inner_bottom));
        let right = Rect::from_min_max(
            egui::pos2(mid + 12.0, inner_top), egui::pos2(c4.right() - 14.0, inner_bottom));

        // Left column: the original cluster-size information, condensed.
        let size = st.map(|s| s.size).unwrap_or(0);
        let disk = st.map(|s| s.disk_size).unwrap_or(0);
        let slack = disk.saturating_sub(size);
        let frac = if disk > 0 { size as f32 / disk as f32 } else { 0.0 };
        text(p, egui::pos2(left.left(), inner_top + 6.0), Align2::LEFT_CENTER,
             "簇空间", 10.0, t.text_sub);
        dbar(p, Rect::from_min_size(egui::pos2(left.left(), inner_top + 18.0),
                                    egui::vec2(left.width(), 5.0)), frac, t);
        text(p, egui::pos2(left.left(), inner_top + 35.0), Align2::LEFT_CENTER,
             &fit(p, &format!("实际数据 {}", crate::loader::format_size(size)),
                  9.5, left.width()), 9.5, t.text);
        text(p, egui::pos2(left.left(), inner_top + 52.0), Align2::LEFT_CENTER,
             &fit(p, &format!("簇占用 {} · 开销 {}",
                              crate::loader::format_size(disk),
                              crate::loader::format_size(slack)), 9.5, left.width()),
             9.5, t.text_sub);
        // Inline feedback for 终止 / 解除占用. The general tab otherwise has
        // no status strip, so a successful termination looked like a no-op.
        if let Some((msg, err)) = &view.status {
            text(p, egui::pos2(left.left(), inner_top + 68.0), Align2::LEFT_CENTER,
                 &fit(p, msg, 9.0, left.width()), 9.0,
                 if *err { t.danger } else { t.accent });
        }

        // Right column: Restart Manager holders with name, PID and 终止.
        let hs = view.holders.as_ref();
        let n = hs.map(|v| v.len()).unwrap_or(0);
        text(p, egui::pos2(right.left(), inner_top + 6.0), Align2::LEFT_CENTER,
             "文件占用", 10.0, t.text_sub);
        if n > 0 {
            text(p, egui::pos2(right.right(), inner_top + 6.0), Align2::RIGHT_CENTER,
                 &format!("{n} 个进程"), 9.5, t.accent);
        }
        match hs {
            None => {
                text(p, egui::pos2(right.left(), inner_top + 34.0), Align2::LEFT_CENTER,
                     "正在检测占用进程…", 9.5, t.text_faint);
                d.ctx.request_repaint_after(Duration::from_millis(60));
            }
            Some(v) if v.is_empty() => {
                // A tiny hand-drawn accent disc with a tick: the mono icon
                // set has no check glyph, and adding one would require a new
                // shipped SVG asset.
                let cc = egui::pos2(right.left() + 7.0, inner_top + 31.0);
                p.circle_filled(cc, 7.0, anim::dim(t.accent, 0.22));
                p.line_segment([egui::pos2(cc.x - 3.2, cc.y + 0.2),
                                egui::pos2(cc.x - 0.8, cc.y + 2.6)],
                               Stroke::new(1.6_f32, t.accent));
                p.line_segment([egui::pos2(cc.x - 0.8, cc.y + 2.6),
                                egui::pos2(cc.x + 3.4, cc.y - 2.6)],
                               Stroke::new(1.6_f32, t.accent));
                text(p, egui::pos2(right.left() + 20.0, inner_top + 31.0),
                     Align2::LEFT_CENTER, "未被占用", 10.0, t.accent);
                text(p, egui::pos2(right.left(), inner_top + 52.0), Align2::LEFT_CENTER,
                     "可正常重命名、移动或删除", 9.0, t.text_faint);
            }
            Some(v) => {
                for (i, h) in v.iter().take(3).enumerate() {
                    let row = Rect::from_min_size(
                        egui::pos2(right.left(), inner_top + 18.0 + i as f32 * 18.0),
                        egui::vec2(right.width(), 16.0));
                    let btn_w = 44.0;
                    let pid_w = 52.0;
                    let name_w = (row.width() - btn_w - pid_w - 8.0).max(30.0);
                    text(p, egui::pos2(row.left(), row.center().y), Align2::LEFT_CENTER,
                         &fit(p, &h.name, 9.5, name_w), 9.5,
                         if h.safe_to_end { t.text } else { t.danger });
                    text(p, egui::pos2(row.right() - btn_w - 6.0, row.center().y),
                         Align2::RIGHT_CENTER, &format!("PID {}", h.pid), 9.0, t.text_faint);
                    let br = Rect::from_min_size(
                        egui::pos2(row.right() - btn_w, row.top() - 1.0),
                        egui::vec2(btn_w, 18.0));
                    if dholder_button(d, ui, p, br, h.safe_to_end, "disk",
                                      &format!("end-{i}")) {
                        actions.push(Action::TerminateHolder { pid: h.pid });
                    }
                }
                if v.len() > 3 {
                    text(p, egui::pos2(right.left(), inner_top + 72.0), Align2::LEFT_CENTER,
                         &format!("另有 {} 个进程", v.len() - 3), 9.0, t.text_faint);
                }
            }
        }
    }
    actions
}

fn draw_share_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let st = view.stat.as_ref();
    let is_shared = st.and_then(|s| s.own_share.as_ref()).is_some();
    let mut dr = read_draft(d, view);

    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 244.0));
    dcard_head(d, p, c1, "共享此文件夹", MonoIcon::Share);
    let refresh = Rect::from_min_size(egui::pos2(c1.right() - 90.0, c1.top() + 7.0),
                                     egui::vec2(76.0, 24.0));
    if dmini(d, ui, p, refresh, "刷新", MonoIcon::Refresh, "share", "refresh") {
        actions.push(Action::RefreshProperties);
    }
    let sw = Rect::from_min_size(egui::pos2(c1.left() + 8.0, c1.top() + 40.0),
                                 egui::vec2(c1.width() - 16.0, 34.0));
    if dswitch(d, ui, p, sw, MonoIcon::Share, "在网络上共享此文件夹",
               "其他计算机可通过网络路径访问", dr.share_on, "share", "sw-on") {
        dr.share_on = !dr.share_on;
    }
    let row = |top: f32| Rect::from_min_size(egui::pos2(c1.left() + 16.0, c1.top() + top),
                                            egui::vec2(c1.width() - 32.0, 27.0));
    if is_shared {
        let rr = row(78.0);
        p.rect_filled(rr, CornerRadius::same(5), t.control_bg);
        text(p, egui::pos2(rr.left() + 10.0, rr.center().y), Align2::LEFT_CENTER,
             &fit(p, &dr.share_name, 10.5, rr.width() - 20.0), 10.5, t.text);
        text(p, egui::pos2(rr.right() - 10.0, rr.center().y), Align2::RIGHT_CENTER,
             "共享名创建后不可修改", 9.0, t.text_faint);
    } else {
        dinput(d, ui, p, row(78.0), "共享名", &mut dr.share_name);
    }
    dinput(d, ui, p, row(110.0), "备注", &mut dr.share_remark);
    text(p, egui::pos2(row(142.0).left(), row(142.0).center().y),
         Align2::LEFT_CENTER, "共享权限", 10.5, t.text_sub);
    for (i, (label, all)) in [("读取", false), ("完全控制", true)].iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(c1.left() + 82.0 + i as f32 * 96.0, c1.top() + 143.0),
            egui::vec2(88.0, 25.0));
        let on = dr.share_all == *all;
        let resp = ui.interact(r, did("share", &format!("perm{i}")), Sense::click());
        p.rect_filled(r, CornerRadius::same(6),
                      if on { anim::dim(t.accent, 0.22) } else { t.control_bg });
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, r.center(), Align2::CENTER_CENTER, label, 10.5,
             if on { t.accent } else { t.text_sub });
        if dclick(d.ctx, &resp) { dr.share_all = *all; }
    }
    let maxr = row(174.0);
    text(p, egui::pos2(maxr.left(), maxr.center().y), Align2::LEFT_CENTER,
         "最大连接数", 10.5, t.text_sub);
    for (i, (label, delta)) in [("-", -1i32), ("+", 1i32)].iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(c1.left() + 82.0 + i as f32 * 34.0, c1.top() + 175.0),
            egui::vec2(30.0, 25.0));
        let resp = ui.interact(r, did("share", &format!("max{i}")), Sense::click());
        p.rect_filled(r, CornerRadius::same(5), t.control_bg);
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, r.center(), Align2::CENTER_CENTER, label, 12.0, t.text);
        if dclick(d.ctx, &resp) {
            dr.share_max = (dr.share_max as i32 + delta).clamp(0, 100) as u32;
        }
    }
    text(p, egui::pos2(c1.left() + 154.0, maxr.center().y), Align2::LEFT_CENTER,
         &format!("{}（0 表示不限制）", dr.share_max), 10.0, t.text_sub);
    let bw = 108.0;
    let apply_r = Rect::from_min_size(egui::pos2(c1.right() - 16.0 - bw * 2.0 - 8.0,
                                                c1.bottom() - 34.0),
                                     egui::vec2(bw, 28.0));
    let del_r = apply_r.translate(egui::vec2(bw + 8.0, 0.0));
    if dbutton(d, ui, p, apply_r, if is_shared { "保存更改" } else { "创建共享" }, true, dr.share_on, "share", "apply") {
        actions.push(Action::CreateShare {
            path: view.path.clone(), name: dr.share_name.clone(),
            remark: dr.share_remark.clone(), all_access: dr.share_all,
            max_uses: dr.share_max,
        });
    }
    if dbutton(d, ui, p, del_r, if dr.confirm_delete_share { "确认删除" } else { "删除共享" }, false, is_shared, "share", "delete") {
        if dr.confirm_delete_share {
            actions.push(Action::DeleteShare { path: view.path.clone(), name: dr.share_name.clone() });
            dr.confirm_delete_share = false;
        } else {
            dr.confirm_delete_share = true;
        }
    }

    let share_count = st.map(|s| s.share.shares.len()).unwrap_or(0);
    let c2h = (54.0 + share_count as f32 * 36.0).clamp(96.0, 420.0);
    let c2 = Rect::from_min_size(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                 egui::vec2(cw, c2h));
    dcard_head(d, p, c2, "本机共享", MonoIcon::Apps);
    if let Some(si) = st.map(|s| &s.share) {
        let list: Vec<&sysinfo::ShareEntry> = si.shares.iter().collect();
        if let Some(err) = &si.error {
            text(p, egui::pos2(c2.left() + 16.0, c2.top() + 56.0), Align2::LEFT_CENTER,
                 &fit(p, err, 10.0, c2.width() - 32.0), 10.0, t.danger);
        }
        for (i, sh) in list.iter().enumerate() {
            let rr = Rect::from_min_size(
                egui::pos2(c2.left() + 8.0, c2.top() + 42.0 + i as f32 * 36.0),
                egui::vec2(c2.width() - 16.0, 36.0));
            if i > 0 {
                hline(p, rr.left() + 6.0, rr.right() - 6.0, rr.top(),
                      anim::dim(t.divider, 0.85));
            }
            text(p, egui::pos2(rr.left() + 10.0, rr.center().y - 7.0), Align2::LEFT_CENTER,
                 &fit(p, &sh.name, 11.0, rr.width() * 0.45), 11.0, t.text);
            text(p, egui::pos2(rr.left() + 10.0, rr.center().y + 8.0), Align2::LEFT_CENTER,
                 &fit(p, &sh.path, 9.5, rr.width() * 0.6), 9.5, t.text_faint);
            let tag = if sh.special { "管理共享" } else { sh.perm.as_str() };
            let tw = (width(p, tag, 9.5) + 16.0).min(rr.width() * 0.35);
            dchip(p, Rect::from_min_size(
                     egui::pos2(rr.right() - 8.0 - tw, rr.center().y - 9.0),
                     egui::vec2(tw, 18.0)), tag, t, false);
        }
        if list.is_empty() && si.error.is_none() {
            text(p, egui::pos2(c2.left() + 16.0, c2.top() + 56.0), Align2::LEFT_CENTER,
                 "本机当前没有共享", 10.5, t.text_faint);
        }
    } else {
        text(p, egui::pos2(c2.left() + 16.0, c2.top() + 56.0), Align2::LEFT_CENTER,
             "正在读取共享信息…", 10.5, t.text_sub);
    }

    let c3 = Rect::from_min_size(egui::pos2(body.left() + PAD, c2.bottom() + 10.0),
                                 egui::vec2(cw, 78.0));
    if c3.height() > 30.0 {
        dcard(p, c3, t);
        let own = st.and_then(|s| s.own_share.as_ref());
        let net = own.map(|n| {
            let host = st.map(|s| s.share.host.clone()).unwrap_or_default();
            format!("\\\\{host}\\{n}")
        }).unwrap_or_else(|| "无".to_string());
        text(p, egui::pos2(c3.left() + 14.0, c3.center().y - 8.0), Align2::LEFT_CENTER,
             &fit(p, &format!("网络路径  {}", net), 10.0, c3.width() - 130.0),
             10.0, t.text_sub);
        text(p, egui::pos2(c3.left() + 14.0, c3.center().y + 9.0), Align2::LEFT_CENTER,
             &fit(p, "启用密码保护共享后，访问者需使用本机账户", 9.5, c3.width() - 28.0),
             9.5, t.text_faint);
        if own.is_some() {
            let cr = Rect::from_min_size(egui::pos2(c3.right() - 96.0, c3.center().y - 12.0),
                                        egui::vec2(82.0, 24.0));
            let ck = "share-netpath";
            let label = if just_copied(d, ck) { "已复制" } else { "复制路径" };
            if dmini(d, ui, p, cr, label, MonoIcon::Copy, "share", ck) {
                d.ctx.copy_text(net.clone());
                mark_copied(d, ck);
            }
        }
    }
    let _ = name;
    write_draft(d, view, &dr);
    draw_prop_status(d, p, body, &view.status);
    actions
}

/// ONE palette for the four editable rights, shared by the ACL table chips and
/// the permission cards below them. A row and the block that selects it must
/// read as the same thing.
const PERM_PALETTE: [(&str, &str, (u8, u8, u8)); 4] = [
    ("读取和执行", "RX", (92, 156, 255)),
    ("写入",       "W",  (242, 164, 72)),
    ("修改",       "M",  (108, 204, 130)),
    ("完全控制",   "F",  (146, 142, 248)),
];

/// Resolve either an `icacls` Chinese summary or a card code to its colour.
fn perm_color(rights_or_code: &str) -> Color32 {
    let s = rights_or_code.trim();
    for (label, code, rgb) in PERM_PALETTE.iter() {
        if s == *label || s.eq_ignore_ascii_case(code) {
            return Color32::from_rgb(rgb.0, rgb.1, rgb.2);
        }
    }
    match s {
        "读取" | "常规读取/执行" | "删除" => Color32::from_rgb(92, 156, 255),
        _ => Color32::from_rgb(150, 150, 158), // 特殊权限 / 无访问权限
    }
}

/// `icacls` writes Chinese summaries while the editor works with codes; map
/// back so the selected trustee highlights the matching permission block.
fn perm_code(rights: &str) -> &'static str {
    let s = rights.trim();
    for (label, code, _) in PERM_PALETTE.iter() {
        if s == *label { return code; }
    }
    match s {
        "读取" | "常规读取/执行" => "RX",
        _ => "",
    }
}

fn draw_security_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let st = view.stat.as_ref();
    let mut dr = read_draft(d, view);
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "当前用户".into());
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let who = if domain.is_empty() { user } else { format!("{domain}\\{user}") };
    let kind = st.map(|s| s.kind.clone()).unwrap_or_else(|| "正在统计".into());

    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 100.0));
    dcard_head(d, p, c1, "对象信息", MonoIcon::Apps);
    let half = (c1.width() - 16.0) * 0.5;
    let rows: [(MonoIcon, &str, String); 4] = [
        (MonoIcon::Info, "名称", name.to_string()),
        (MonoIcon::FolderOpen, "类型", kind),
        (MonoIcon::Apps, "进程账户", who.clone()),
        (MonoIcon::Shield, "权限来源", "对象安全描述符".into()),
    ];
    for (i, (ic, label, value)) in rows.iter().enumerate() {
        let cell = Rect::from_min_size(
            egui::pos2(c1.left() + 8.0 + (i % 2) as f32 * half,
                       c1.top() + 42.0 + (i / 2) as f32 * 26.0),
            egui::vec2(half - 4.0, 26.0));
        if i / 2 > 0 {
            hline(p, cell.left() + 4.0, cell.right() - 4.0, cell.top(),
                  anim::dim(t.divider, 0.7));
        }
        dinfo_cell(d, p, cell, *ic, label, value, t);
    }

    let acl_count = st.map(|s| s.acl.entries.len()).unwrap_or(0);
    let c2 = Rect::from_min_size(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                 egui::vec2(cw, (60.0 + acl_count as f32 * 28.0).max(112.0)));
    dcard_head(d, p, c2, "组或用户权限", MonoIcon::Shield);
    let refresh = Rect::from_min_size(egui::pos2(c2.right() - 88.0, c2.top() + 7.0),
                                     egui::vec2(74.0, 24.0));
    if let Some(ai) = st.map(|s| &s.acl) {
        text(p, egui::pos2(refresh.left() - 12.0, c2.top() + 19.0), Align2::RIGHT_CENTER,
             &format!("{} 个主体", ai.entries.len()), 10.0, t.text_sub);
    }
    if dmini(d, ui, p, refresh, "刷新", MonoIcon::Refresh, "sec", "refresh") {
        actions.push(Action::RefreshProperties);
    }
    let Some(ai) = st.map(|s| &s.acl) else {
        text(p, egui::pos2(c2.left() + 16.0, c2.top() + 60.0), Align2::LEFT_CENTER,
             "正在读取权限信息…", 10.5, t.text_sub);
        write_draft(d, view, &dr);
        draw_prop_status(d, p, body, &view.status);
        return actions;
    };
    if let Some(err) = &ai.error {
        text(p, egui::pos2(c2.left() + 16.0, c2.top() + 52.0), Align2::LEFT_CENTER,
             &fit(p, err, 9.5, c2.width() - 32.0), 9.5, t.danger);
    }
    let list_r = Rect::from_min_max(egui::pos2(c2.left() + 8.0, c2.top() + 42.0),
                                    egui::pos2(c2.right() - 8.0, c2.bottom() - 6.0));
    let mut picked: Option<String> = None;
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(list_r), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("zf-dlg-acl-scroll")
            .max_height(list_r.height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (ri, e) in ai.entries.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(
                        egui::vec2(list_r.width(), 28.0), Sense::click());
                    let q = ui.painter();
                    let resp = ui.interact(r, Id::new(("zf-dlg-ace", &e.name)), Sense::click());
                    let sel = dr.acl_principal == e.name;
                    let ah = anim::fade(d.ctx, ("sec-ace-h", &e.name),
                                        resp.hovered() && !sel, anim::HOVER);
                    let press = anim::pressed_scale(d.ctx, ("sec-ace-prs", &e.name),
                                                    resp.is_pointer_button_down_on());
                    let rr = anim::scale(r, press);
                    if sel {
                        q.rect_filled(rr, CornerRadius::same(5),
                                      anim::dim(t.accent, 0.16));
                    } else if ah > 0.001 {
                        q.rect_filled(rr, CornerRadius::same(5),
                                      anim::dim(t.popup_hover, 0.6 * ah));
                    }
                    if ri > 0 {
                        hline(q, r.left() + 4.0, r.right() - 4.0, r.top(),
                              anim::dim(t.divider, 0.55));
                    }
                    mono_icon(d, q, if sel { MonoIcon::Shield } else { MonoIcon::Apps },
                              Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 7.0),
                                                 egui::vec2(14.0, 14.0)),
                              if sel { t.accent } else { t.text_faint });
                    text(q, egui::pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER,
                         &fit(q, &e.name, 10.0, r.width() * 0.58), 10.0, t.text);
                    let tag = if e.allow { e.rights.clone() } else { format!("拒绝 {}", e.rights) };
                    let tagw = (width(q, &tag, 9.0) + 14.0).min(r.width() * 0.35);
                    let tr = Rect::from_min_size(
                        egui::pos2(r.right() - 8.0 - tagw, r.center().y - 8.0),
                        egui::vec2(tagw, 16.0));
                    if e.allow {
                        // Same colour as the permission card for this right,
                        // so the table and the editor are visually linked.
                        let col = perm_color(&e.rights);
                        q.rect_filled(tr, CornerRadius::same(8), anim::dim(col, 0.18));
                        q.rect_stroke(tr, CornerRadius::same(8),
                                      Stroke::new(1.0_f32, anim::dim(col, 0.70)),
                                      egui::StrokeKind::Inside);
                        text(q, tr.center(), Align2::CENTER_CENTER, &tag, 9.0, col);
                    } else {
                        q.rect_filled(tr, CornerRadius::same(8), anim::dim(t.danger, 0.16));
                        text(q, tr.center(), Align2::CENTER_CENTER, &tag, 9.0, t.danger);
                    }
                    if dclick(d.ctx, &resp) { picked = Some(e.name.clone()); }
                }
            });
    });
    if let Some(n) = picked {
        dr.acl_principal = n.clone();
        // Selecting a trustee must also bring its ACTUAL rights into the
        // editor, otherwise the four blocks never reflect that user.
        if let Some(e) = ai.entries.iter().find(|q| q.name == n) {
            dr.acl_right = perm_code(&e.rights).to_string();
            dr.acl_allow = e.allow;
        }
    }
    // First open (or no prior pick) auto-selects the first principal so the
    // edit cards always act on someone; a later change is kept in the draft.
    if dr.acl_principal.is_empty() {
        dr.acl_principal = ai.entries.first().map(|e| e.name.clone())
            .unwrap_or_else(|| who.clone());
        if let Some(e) = ai.entries.first() {
            dr.acl_right = perm_code(&e.rights).to_string();
            dr.acl_allow = e.allow;
        }
    }

    let c3 = Rect::from_min_size(egui::pos2(body.left() + PAD, c2.bottom() + 10.0),
                                 egui::vec2(cw, 236.0));
    dcard_head(d, p, c3, "编辑权限", MonoIcon::Shield);
    // Which trustee the cards act on: picked in the list above, or typed here
    // for a new one. A live lookup of that trustee's actual rights drives the
    // "已应用" highlight so the cards reflect disk state, not just the draft.
    dinput(d, ui, p, Rect::from_min_size(
        egui::pos2(c3.left() + 16.0, c3.top() + 42.0),
        egui::vec2(c3.width() - 32.0, 26.0)), "用户或组", &mut dr.acl_principal);
    // `icacls` stores Chinese summaries, the cards use codes. Compare in code
    // space, otherwise the selected trustee never highlights anything.
    let active_right = ai.entries.iter()
        .find(|e| e.name == dr.acl_principal)
        .filter(|e| e.allow)
        .map(|e| perm_code(&e.rights).to_string())
        .unwrap_or_default();

    // Four large permission cards (2x2). Clicking a card applies that right
    // immediately; each card is tinted by its permission family.
    let grid_top = c3.top() + 78.0;
    let grid_w = c3.width() - 32.0;
    let card_w = (grid_w - 8.0) * 0.5;
    let card_h = 50.0;
    for (i, (label, code, rgb)) in PERM_PALETTE.iter().enumerate() {
        let col = Color32::from_rgb(rgb.0, rgb.1, rgb.2);
        let r = Rect::from_min_size(
            egui::pos2(c3.left() + 16.0 + (i % 2) as f32 * (card_w + 8.0),
                       grid_top + (i / 2) as f32 * (card_h + 8.0)),
            egui::vec2(card_w, card_h));
        let on = active_right == *code;
        let resp = ui.interact(r, did("sec", &format!("pcard{code}")), Sense::click());
        let act = anim::fade(d.ctx, ("sec-pcard-on", i), on, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("sec-pcard-hov", i), resp.hovered() && act < 0.5, anim::HOVER);
        let press = anim::pressed_scale(d.ctx, ("sec-pcard-prs", i), resp.is_pointer_button_down_on());
        let rr = anim::scale(r, press);
        // Animated selection: the accent fill / stroke / label ease in and out
        // instead of snapping on click.
        p.rect_filled(rr, CornerRadius::same(8), anim::mix(t.control_bg, col, 0.22 * act));
        p.rect_stroke(rr, CornerRadius::same(8),
                      Stroke::new(1.0_f32 + 0.5_f32 * act,
                                  anim::mix(t.control_border, col, act)),
                      egui::StrokeKind::Inside);
        if hov > 0.001 {
            p.rect_filled(rr, CornerRadius::same(8), anim::dim(col, 0.10));
        }
        let cy = rr.center().y;
        p.circle_filled(egui::pos2(rr.left() + 16.0, cy), 5.0, anim::mix(t.text_faint, col, act));
        text(p, egui::pos2(rr.left() + 30.0, cy - 8.0), Align2::LEFT_CENTER,
             label, 12.0, anim::mix(t.text, col, act));
        text(p, egui::pos2(rr.left() + 30.0, cy + 9.0), Align2::LEFT_CENTER,
             if on { "已应用" } else { "点击应用" }, 9.0, t.text_faint);
        if dclick(d.ctx, &resp) {
            dr.acl_right = (*code).to_string();
            dr.acl_allow = true;
            if dr.acl_confirm.as_deref() == Some(dr.acl_principal.as_str()) {
                actions.push(Action::SetAccessRight {
                    path: view.path.clone(), principal: dr.acl_principal.clone(),
                    right: dr.acl_right.clone(), allow: true,
                });
                dr.acl_confirm = None;
            } else {
                dr.acl_confirm = Some(dr.acl_principal.clone());
            }
        }
    }
    // Clicking a permission block above already applies it directly as
    // "allow" (the card's dclick pushes SetAccessRight{allow:true} and sets
    // dr.acl_allow = true), so the separate 允许 / 拒绝 toggle row is
    // intentionally removed — there is no longer a deny path in the editor.
    // 移除此用户: full-width danger card.
    let rem_top = grid_top + 2.0 * (card_h + 8.0) + 8.0;
    let rem_r = Rect::from_min_size(
        egui::pos2(c3.left() + 16.0, rem_top), egui::vec2(c3.width() - 32.0, 30.0));
    let resp = ui.interact(rem_r, did("sec", "rem"), Sense::click());
    let hov = anim::fade(d.ctx, ("sec-rem-hov", 0), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("sec-rem-prs", 0), resp.is_pointer_button_down_on());
    let rr = anim::scale(rem_r, press);
    p.rect_filled(rr, CornerRadius::same(8), anim::mix(anim::dim(t.danger, 0.12), t.control_hover, hov));
    p.rect_stroke(rr, CornerRadius::same(8), Stroke::new(1.0_f32, anim::dim(t.danger, 0.55)), egui::StrokeKind::Inside);
    let confirming = dr.acl_confirm.as_deref() == Some(dr.acl_principal.as_str());
    text(p, rr.center(), Align2::CENTER_CENTER,
         if confirming { "再次点击确认移除" } else { "移除此用户" }, 12.0, t.danger);
    if dclick(d.ctx, &resp) {
        if confirming {
            actions.push(Action::RemoveAccessPrincipal {
                path: view.path.clone(), principal: dr.acl_principal.clone(),
            });
            dr.acl_confirm = None;
        } else {
            dr.acl_confirm = Some(dr.acl_principal.clone());
        }
    }
    write_draft(d, view, &dr);
    draw_prop_status(d, p, body, &view.status);
    actions
}

fn draw_personalize_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let bottom = body.bottom() - 30.0;
    // Resolved from the real path at open time. Deriving this from a
    // translated `kind` string (and defaulting to true before async stat
    // arrived) made a plain file look like a customizable folder.
    let is_dir = view.is_dir;
    let mut dr = read_draft(d, view);

    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 286.0));
    dcard_head(d, p, c1, "文件夹图标", MonoIcon::Color);
    // Large preview: the SAME thumbnail the file list uses, so a custom
    // desktop.ini icon shows up here too (and refreshes after 应用/还原).
    let preview = Rect::from_min_size(
        egui::pos2(c1.left() + 18.0, c1.top() + 48.0), egui::vec2(48.0, 48.0));
    let shown = d.thumbs.get_path(d.ctx, &view.path, view.is_dir, 96)
        .map(|tex| {
            p.image(tex.id(), preview,
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE);
        }).is_some();
    if !shown {
        let icon = ColorIcon::for_entry(
            &view.path, view.is_dir,
            zenfile_core::model::classify(&view.path, false));
        paint_icon(d, p, icon, preview);
    }
    let cur = view.stat.as_ref().map(|s| &s.icon);
    text(p, egui::pos2(c1.left() + 80.0, c1.top() + 60.0), Align2::LEFT_CENTER,
         &fit(p, name, 13.0, c1.width() - 100.0), 13.0, t.text);
    let cur_line = cur.map(|i| format!("{} , {}", i.file, i.index))
        .unwrap_or_else(|| "正在读取…".to_string());
    text(p, egui::pos2(c1.left() + 80.0, c1.top() + 80.0), Align2::LEFT_CENTER,
         &fit(p, &format!("当前配置  {}", cur_line), 10.0, c1.width() - 100.0),
         10.0, if cur.map(|i| i.custom).unwrap_or(false) { t.accent } else { t.text_sub });

    if is_dir {
        let presets = crate::foldericon::presets();
        let cols = 3usize;
        let gap = 6.0;
        let pw = (c1.width() - 32.0 - gap * 2.0) / cols as f32;
        for (i, (label, file, index)) in presets.iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(c1.left() + 16.0 + (i % cols) as f32 * (pw + gap),
                           c1.top() + 106.0 + (i / cols) as f32 * 34.0),
                egui::vec2(pw, 30.0));
            let on = dr.icon_file == *file && dr.icon_index == *index;
            let resp = ui.interact(r, did("pers", &format!("preset{i}")), Sense::click());
            let hv = anim::fade(d.ctx, ("pers-hov", i), resp.hovered(), anim::HOVER);
            p.rect_filled(r, CornerRadius::same(6),
                          anim::mix(if on { anim::dim(t.accent, 0.22) } else { t.control_bg },
                                    t.control_hover, hv * 0.5));
            p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            text(p, r.center(), Align2::CENTER_CENTER,
                 &fit(p, label, 10.0, r.width() - 10.0), 10.0,
                 if on { t.accent } else { t.text });
            if dclick(d.ctx, &resp) {
                dr.icon_file = file.clone();
                dr.icon_index = *index;
            }
        }
        dinput(d, ui, p, Rect::from_min_size(
            egui::pos2(c1.left() + 16.0, c1.top() + 214.0),
            egui::vec2(c1.width() - 32.0, 26.0)), "图标文件", &mut dr.icon_file);
        let idx_r = Rect::from_min_size(egui::pos2(c1.left() + 16.0, c1.top() + 246.0),
                                        egui::vec2(c1.width() - 32.0, 26.0));
        text(p, egui::pos2(idx_r.left(), idx_r.center().y), Align2::LEFT_CENTER,
             "图标序号", 10.5, t.text_sub);
        for (k, (lab, delta)) in [("-", -1i32), ("+", 1i32)].iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(c1.left() + 66.0 + k as f32 * 34.0, idx_r.top() + 1.0),
                egui::vec2(30.0, 24.0));
            let resp = ui.interact(r, did("pers", &format!("idx{k}")), Sense::click());
            p.rect_filled(r, CornerRadius::same(5), t.control_bg);
            p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            text(p, r.center(), Align2::CENTER_CENTER, lab, 12.0, t.text);
            if dclick(d.ctx, &resp) {
                dr.icon_index = (dr.icon_index + delta).clamp(0, 999);
            }
        }
        text(p, egui::pos2(c1.left() + 140.0, idx_r.center().y), Align2::LEFT_CENTER,
             &dr.icon_index.to_string(), 11.0, t.text);
    } else {
        // A regular FILE has no desktop.ini of its own. Showing the
        // folder editor here was the "文件被判定成文件夹" bug.
        p.rect_filled(
            Rect::from_min_size(
                egui::pos2(c1.left() + 16.0, c1.top() + 108.0),
                egui::vec2(c1.width() - 32.0, 158.0)),
            CornerRadius::same(6), t.control_bg);
        text(p, egui::pos2(c1.left() + 28.0, c1.top() + 150.0), Align2::LEFT_CENTER,
             "此项目是文件，不是文件夹", 12.0, t.text);
        text(p, egui::pos2(c1.left() + 28.0, c1.top() + 174.0), Align2::LEFT_CENTER,
             "Windows 只允许文件夹通过 desktop.ini 自定义图标。", 10.5, t.text_sub);
        text(p, egui::pos2(c1.left() + 28.0, c1.top() + 196.0), Align2::LEFT_CENTER,
             "请在列表中选择一个文件夹后再打开属性。", 10.5, t.text_sub);
    }

    let c2 = Rect::from_min_max(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                egui::pos2(body.right() - PAD, bottom));
    dcard_head(d, p, c2, "应用个性化", MonoIcon::Color);
    let note = if is_dir {
        "选择预设或填写图标资源后，点击窗口底部的 应用 / 确定 才会写入 desktop.ini。"
    } else {
        "仅文件夹支持自定义图标；文件类型图标由系统关联决定。"
    };
    text(p, egui::pos2(c2.left() + 16.0, c2.top() + 52.0), Align2::LEFT_CENTER,
         &fit(p, note, 10.0, c2.width() - 32.0), 10.0, t.text_sub);
    // "应用图标" is gone: applying the icon is the job of the shared footer
    // 应用 / 确定 buttons, so there is exactly one write path and picking a
    // preset can NEVER touch the folder before the user confirms.
    let bw = 128.0;
    let gap = 8.0;
    let by = c2.bottom() - 38.0;
    let cache_r = Rect::from_min_size(
        egui::pos2(c2.right() - 16.0 - bw, by), egui::vec2(bw, 28.0));
    let reset_r = cache_r.translate(egui::vec2(-(bw + gap), 0.0));
    if dbutton(d, ui, p, reset_r, "还原默认", false, is_dir, "pers", "reset") {
        actions.push(Action::ResetFolderIcon { path: view.path.clone() });
    }
    // Always available: clears thumbnail / glyph / preview caches and forces
    // the Shell icon to be re-read on the next frame.
    if dbutton(d, ui, p, cache_r, "更新缓存", false, true, "pers", "cache") {
        actions.push(Action::RefreshIconCache { path: view.path.clone() });
    }
    write_draft(d, view, &dr);
    draw_prop_status(d, p, body, &view.status);
    actions
}

// ---------------------------------------------------------------------------
// Compression sub-panel. Rendered INSIDE the Properties window (no second OS
// viewport), so it inherits the parent's title strip, tabs and footer.
// ---------------------------------------------------------------------------

fn compact_skip_id(view: &PropertiesView) -> Id {
    Id::new(("zf-compact-skip", view.path.to_string_lossy().into_owned()))
}

fn read_compact_skip(d: &Draw, view: &PropertiesView) -> String {
    d.ctx.data(|m| m.get_temp::<String>(compact_skip_id(view))
        .unwrap_or_else(|| view.compact.skip.clone()))
}

fn write_compact_skip(d: &Draw, view: &PropertiesView, s: &str) {
    d.ctx.data_mut(|m| m.insert_temp(compact_skip_id(view), s.to_owned()));
}

/// One square toggle block: the WHOLE block is the button and highlights
/// when active. No checkbox glyph, and the three blocks share a single row.
fn dcmp_block(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    icon: MonoIcon, label: &str, desc: &str, on: bool,
    ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let act = anim::fade(d.ctx, (ns, "blk-on", key), on, anim::NORMAL);
    let hov = anim::fade(d.ctx, (ns, "blk-hov", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "blk-prs", key),
                                    resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = anim::mix(anim::mix(t.control_bg, t.accent, 0.20 * act),
                       t.control_hover, hov * 0.7);
    p.rect_filled(rr, CornerRadius::same(7), bg);
    p.rect_stroke(rr, CornerRadius::same(7),
                  Stroke::new(1.0_f32 + 0.5 * act,
                              anim::mix(t.control_border, anim::dim(t.accent, 0.75), act)),
                  egui::StrokeKind::Inside);
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(
            egui::pos2(rr.left() + 10.0, rr.bottom() - 4.0),
            egui::vec2(rr.width() - 20.0, 2.0)),
            CornerRadius::same(1), anim::dim(t.accent, act));
    }
    let iw = 15.0;
    let gap = 6.0;
    let lw = width(p, label, 10.5);
    let gx = rr.center().x - (iw + gap + lw) * 0.5;
    let fg = anim::mix(t.text, t.accent, act);
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(gx, rr.top() + 8.0), egui::vec2(iw, 15.0)),
              anim::mix(t.text_sub, t.accent, act));
    text(p, egui::pos2(gx + iw + gap, rr.top() + 15.5), Align2::LEFT_CENTER,
         label, 10.5, fg);
    text(p, egui::pos2(rr.center().x, rr.top() + 34.0), Align2::CENTER_CENTER,
         &fit(p, desc, 8.5, rr.width() - 12.0), 8.5,
         anim::mix(t.text_faint, t.text_sub, act));
    dclick(d.ctx, &resp)
}

/// Button with a hover lift, a press shrink and an accent primary state.
fn dcmp_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, primary: bool, enabled: bool, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "btn-hov", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "btn-prs", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let base = if primary { anim::mix(t.accent, Color32::WHITE, hov * 0.16) }
               else { anim::mix(t.control_bg, t.control_hover, hov) };
    p.rect_filled(rr, CornerRadius::same(6),
                  if enabled { base } else { anim::dim(base, 0.5) });
    p.rect_stroke(rr, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if primary { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    let fg = if primary { t.on_accent } else { t.text };
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if enabled { fg } else { anim::dim(fg, 0.5) });
    enabled && dclick(d.ctx, &resp)
}

fn draw_compact_panel(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let x0 = body.left() + PAD;
    let w = body.width() - PAD * 2.0;
    let top = body.top() + 10.0;
    let cv = &view.compact;
    let pr = &cv.progress;
    let snap = cv.snapshot.as_ref();
    let fmt = crate::compact::Format::from_u8(cv.fmt);
    let second = Color32::from_rgb(96, 206, 168);
    let fmt_size = |v: u64| crate::loader::format_size(v);

    // --- header ------------------------------------------------------------
    let back = Rect::from_min_size(egui::pos2(x0, top), egui::vec2(76.0, 26.0));
    if dmini(d, ui, p, back, "返回", MonoIcon::ArrowLeft, "cmp", "back") {
        actions.push(Action::CloseCompactPanel);
    }
    text(p, egui::pos2(x0 + 88.0, top + 13.0), Align2::LEFT_CENTER,
         "压缩", 13.5, t.text);
    let all_compressed = snap.map(|s| !s.entries.is_empty()
        && s.compressed_count == s.entries.len()).unwrap_or(false);
    let some_compressed = snap.map(|s| s.compressed_count > 0).unwrap_or(false);
    let state = if snap.is_none() { "正在扫描…" }
        else if all_compressed { "已压缩" }
        else if some_compressed { "部分已压缩" }
        else { "未压缩" };
    let state_col = if some_compressed {
        Color32::from_rgb(232, 178, 74)
    } else { t.text_sub };
    let st_w = 86.0;
    let st_r = Rect::from_min_size(egui::pos2(x0 + w - st_w, top + 2.0),
                                   egui::vec2(st_w, 22.0));
    dtype_chip(p, st_r, state, t, state_col);
    text(p, egui::pos2(x0 + w - st_w - 10.0, top + 13.0), Align2::RIGHT_CENTER,
         "NTFS / WOF 透明压缩", 9.5, t.text_faint);

    // --- summary: original vs selected-mode size ---------------------------
    let card_a = Rect::from_min_size(egui::pos2(x0, top + 38.0), egui::vec2(w, 104.0));
    dcard(p, card_a, t);
    let orig = snap.map(|s| s.total_disk).unwrap_or(0);
    let predicted = if pr.finished && pr.after > 0 { pr.after }
        else { snap.map(|s| crate::compact::estimate(s, fmt)).unwrap_or(0) };
    let n_files = snap.map(|s| s.entries.len()).unwrap_or(0);
    text(p, egui::pos2(card_a.left() + 14.0, card_a.top() + 18.0), Align2::LEFT_CENTER,
         "当前占用", 10.0, t.text_sub);
    text(p, egui::pos2(card_a.left() + 14.0, card_a.top() + 36.0), Align2::LEFT_CENTER,
         &fmt_size(orig), 15.0, t.accent);
    text(p, egui::pos2(card_a.left() + 150.0, card_a.top() + 18.0), Align2::LEFT_CENTER,
         "压缩后", 10.0, t.text_sub);
    text(p, egui::pos2(card_a.left() + 150.0, card_a.top() + 36.0), Align2::LEFT_CENTER,
         &fmt_size(predicted), 15.0, second);
    text(p, egui::pos2(card_a.right() - 14.0, card_a.top() + 18.0), Align2::RIGHT_CENTER,
         &format!("{n_files} 个文件"), 10.0, t.text_sub);
    let saved_pct = if orig > 0 {
        (100.0 * (orig.saturating_sub(predicted)) as f32 / orig as f32).clamp(0.0, 100.0)
    } else { 0.0 };
    text(p, egui::pos2(card_a.right() - 14.0, card_a.top() + 36.0), Align2::RIGHT_CENTER,
         &format!("可节省 {saved_pct:.0}%"), 10.0, t.text_sub);
    // Primary colour = original size; secondary = the selected mode's result.
    let bar = Rect::from_min_size(egui::pos2(card_a.left() + 14.0, card_a.top() + 54.0),
                                  egui::vec2(card_a.width() - 28.0, 12.0));
    p.rect_filled(bar, CornerRadius::same(6), anim::dim(t.accent, 0.78));
    // The green segment eases to its new width when a different mode is
    // selected instead of jumping.
    let fill = anim::number(d.ctx, "cmp-bar-fill",
        if orig > 0 { (predicted as f32 / orig as f32).clamp(0.0, 1.0) } else { 0.0 },
        anim::NORMAL);
    if fill > 0.001 {
        p.rect_filled(Rect::from_min_size(bar.min,
                          egui::vec2((bar.width() * fill).max(2.0), bar.height())),
                      CornerRadius::same(6), second);
    }
    p.rect_stroke(bar, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    // Real job progress bar. The track is always drawn at a fixed height, so
    // the panel never changes size when compression starts, runs, or finishes
    // (the bug where a progress element pushed the layout around).
    let pbar = Rect::from_min_size(egui::pos2(card_a.left() + 14.0, card_a.top() + 72.0),
                                  egui::vec2(card_a.width() - 28.0, 10.0));
    p.rect_filled(pbar, CornerRadius::same(5), t.control_border);
    let prog = if pr.total > 0 { (pr.done as f32 / pr.total as f32).clamp(0.0, 1.0) } else { 0.0 };
    let pf = anim::number(d.ctx, ("cmp-prog-fill", cv.gen), prog, anim::NORMAL);
    if pf > 0.001 {
        let pcol = if pr.error.is_some() { t.danger }
            else if pr.monitoring { second } else { t.accent };
        p.rect_filled(Rect::from_min_size(pbar.min,
                          egui::vec2((pbar.width() * pf).max(2.0), pbar.height())),
                      CornerRadius::same(5), pcol);
    }
    p.rect_stroke(pbar, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let legend = if pr.running {
        format!("正在处理 {}/{} · {}", pr.done, pr.total, pr.last)
    } else if pr.monitoring {
        "自动压缩已启用 · 正在监控文件更新".to_owned()
    } else if pr.finished {
        format!("已完成 · {} 个文件 · 当前占用 {}", pr.done, fmt_size(pr.after))
    } else {
        "主色：原始占用    辅色：所选模式的压缩后大小（预计）".to_owned()
    };
    let legend_col = if pr.error.is_some() { t.danger }
        else if pr.monitoring || pr.finished { second } else { t.text_faint };
    text(p, egui::pos2(card_a.left() + 14.0, card_a.top() + 88.0), Align2::LEFT_CENTER,
         &fit(p, &legend, 9.5, card_a.width() - 28.0), 9.5, legend_col);
    if pr.running || pr.monitoring || snap.is_none() {
        d.ctx.request_repaint_after(Duration::from_millis(90));
    }

    // --- already-compressed notice -----------------------------------------
    let mut y = top + 148.0;
    if let Some(s) = snap {
        if s.compressed_count > 0 {
            let note = Rect::from_min_size(egui::pos2(x0, y), egui::vec2(w, 26.0));
            p.rect_filled(note, CornerRadius::same(6),
                          anim::dim(Color32::from_rgb(232, 178, 74), 0.13));
            p.rect_stroke(note, CornerRadius::same(6),
                          Stroke::new(1.0_f32, anim::dim(Color32::from_rgb(232, 178, 74), 0.5)),
                          egui::StrokeKind::Inside);
            mono_icon(d, p, MonoIcon::Info,
                      Rect::from_min_size(egui::pos2(note.left() + 8.0, note.center().y - 7.0),
                                         egui::vec2(14.0, 14.0)), t.text_sub);
            let prefix = if all_compressed { "全部文件均已压缩".to_owned() }
                else { format!("已有 {} 个文件处于压缩状态", s.compressed_count) };
            text(p, egui::pos2(note.left() + 28.0, note.center().y), Align2::LEFT_CENTER,
                 &fit(p, &format!("{prefix}，重新压缩可切换算法；也可用「解除压缩」还原。"),
                      9.5, note.width() - 36.0),
                 9.5, t.text);
            y += 32.0;
        }
        if let Some(err) = &s.error {
            text(p, egui::pos2(x0, y + 8.0), Align2::LEFT_CENTER,
                 &fit(p, err, 9.5, w), 9.5, t.danger);
            y += 22.0;
        }
    }

    // --- mode cards ---------------------------------------------------------
    text(p, egui::pos2(x0, y + 8.0), Align2::LEFT_CENTER,
         "压缩模式", 10.5, t.text);
    let card_y = y + 18.0;
    let gap = 8.0;
    let cw = (w - gap * 3.0) / 4.0;
    for (i, f) in crate::compact::Format::ALL.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (cw + gap), card_y), egui::vec2(cw, 68.0));
        let on = cv.fmt == f.as_u8();
        let resp = ui.interact(r, did("cmp", &format!("fmt{i}")), Sense::click());
        let act = anim::fade(d.ctx, ("cmp-fmt-on", i), on, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("cmp-fmt-hov", i), resp.hovered() && !on, anim::HOVER);
        let press = anim::pressed_scale(d.ctx, ("cmp-fmt-prs", i),
                                        resp.is_pointer_button_down_on());
        let rr = anim::scale(r, press);
        p.rect_filled(rr, CornerRadius::same(6),
                      anim::mix(anim::mix(t.control_bg, t.accent, 0.14 * act),
                                t.control_hover, hov * 0.6));
        p.rect_stroke(rr, CornerRadius::same(6),
                      Stroke::new(1.0_f32 + 0.4 * act,
                          anim::mix(t.control_border, anim::dim(t.accent, 0.7), act)),
                      egui::StrokeKind::Inside);
        text(p, egui::pos2(rr.left() + 10.0, rr.top() + 16.0), Align2::LEFT_CENTER,
             f.label(), 11.0, anim::mix(t.text, t.accent, act));
        text(p, egui::pos2(rr.left() + 10.0, rr.top() + 33.0), Align2::LEFT_CENTER,
             f.hint(), 8.5, t.text_faint);
        let est = snap.map(|s| crate::compact::estimate(s, *f)).unwrap_or(0);
        text(p, egui::pos2(rr.left() + 10.0, rr.top() + 50.0), Align2::LEFT_CENTER,
             &format!("预计 {}", if snap.is_some() { fmt_size(est) } else { "…".into() }),
             9.5, anim::mix(t.text_sub, second, act));
        let mb = Rect::from_min_size(egui::pos2(rr.left() + 10.0, rr.top() + 60.0),
                                     egui::vec2(rr.width() - 20.0, 3.0));
        p.rect_filled(mb, CornerRadius::same(2), t.control_border);
        let ratio = if orig > 0 {
            anim::number(d.ctx, ("cmp-mode-ratio", i),
                         (est as f32 / orig as f32).clamp(0.0, 1.0), anim::NORMAL)
        } else { 0.0 };
        if ratio > 0.001 {
            p.rect_filled(Rect::from_min_size(mb.min, egui::vec2(mb.width() * ratio, 3.0)),
                          CornerRadius::same(2), anim::mix(t.accent, second, act));
        }
        if dclick(d.ctx, &resp) {
            actions.push(Action::SetCompactOption {
                fmt: Some(f.as_u8()), auto: None, efficient: None,
                skip_on: None, skip: None,
            });
        }
    }

    // --- configuration: ONE row of whole-block toggles ----------------------
    let cfg_y = card_y + 78.0;
    text(p, egui::pos2(x0, cfg_y + 8.0), Align2::LEFT_CENTER,
         "配置", 10.5, t.text);
    let block_y = cfg_y + 18.0;
    let bgap = 8.0;
    let bw2 = (w - bgap * 2.0) / 3.0;
    let blocks: [(MonoIcon, &str, String, bool); 3] = [
        (MonoIcon::Refresh, "自动压缩", "更新后自动重压".into(), cv.auto),
        (MonoIcon::Filter, "高效率压缩",
         format!("跳过低效 · {} 个", snap.map(|s| s.skipped_count).unwrap_or(0)), cv.efficient),
        (MonoIcon::Tag, "跳过指定格式", "自定义扩展名".into(), cv.skip_on),
    ];
    for (i, (ic, label, desc, on)) in blocks.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (bw2 + bgap), block_y), egui::vec2(bw2, 50.0));
        if dcmp_block(d, ui, p, r, *ic, label, desc, *on, "cmp", &format!("blk{i}")) {
            let v = !*on;
            actions.push(match i {
                0 => Action::SetCompactOption {
                    fmt: None, auto: Some(v), efficient: None, skip_on: None, skip: None },
                1 => Action::SetCompactOption {
                    fmt: None, auto: None, efficient: Some(v), skip_on: None, skip: None },
                _ => Action::SetCompactOption {
                    fmt: None, auto: None, efficient: None, skip_on: Some(v), skip: None },
            });
        }
    }
    // Extension list slides in only while the third block is active, so the
    // collapsed layout is genuinely one row tall.
    let show = anim::fade(d.ctx, ("cmp-skip-show", cv.gen), cv.skip_on, anim::NORMAL);
    let inp_y = block_y + 54.0;
    let mut skip = read_compact_skip(d, view);
    let before = skip.clone();
    if show > 0.01 {
        let inp = Rect::from_min_size(egui::pos2(x0, inp_y), egui::vec2(w, 26.0));
        p.rect_filled(inp, CornerRadius::same(5), t.control_bg);
        p.rect_stroke(inp, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, egui::pos2(inp.left() + 8.0, inp.center().y), Align2::LEFT_CENTER,
             "扩展名", 9.5, t.text_sub);
        let fr = Rect::from_min_size(egui::pos2(inp.left() + 52.0, inp.top() + 2.0),
                                     egui::vec2(inp.width() - 58.0, 22.0));
        if cv.skip_on {
            // Live widget only while active; during the fade-out we draw a
            // static copy so no invisible TextEdit keeps swallowing clicks.
            let resp = ui.put(fr, egui::TextEdit::singleline(&mut skip)
                .font(body_font(10.0))
                .frame(false)
                .hint_text("留空表示不跳过任何格式"));
            write_compact_skip(d, view, &skip);
            if (resp.lost_focus()
                || (resp.has_focus() && d.ctx.input(|i| i.key_pressed(egui::Key::Enter))))
                && (skip != before || skip != cv.skip) {
                    actions.push(Action::SetCompactOption {
                        fmt: None, auto: None, efficient: None,
                        skip_on: None, skip: Some(skip.clone()),
                    });
                }
        } else {
            text(p, egui::pos2(fr.left(), fr.center().y), Align2::LEFT_CENTER,
                 &fit(p, &skip, 10.0, fr.width()), 10.0, t.text_sub);
        }
        if show < 0.999 {
            p.rect_filled(inp, CornerRadius::same(5), anim::dim(t.surface, 1.0 - show));
        }
    }
    if show < 0.999 {
        d.ctx.request_repaint_after(Duration::from_millis(40));
    }

    // --- file detail (scrollable) ------------------------------------------
    let list_top = inp_y + 30.0 * show + 4.0;
    let btn_y = body.bottom() - 40.0;
    let list_h = (btn_y - 10.0 - list_top).max(0.0);
    if list_h > 22.0 {
        let lr = Rect::from_min_size(egui::pos2(x0, list_top), egui::vec2(w, list_h));
        dcard(p, lr, t);
        if let Some(s) = snap {
            let row_h = 22.0;
            let gutter = 14.0; // reserve space for the scrollbar on the right
            let visible = (((list_h - 12.0) / row_h).floor() as usize).max(1);
            let total = s.entries.len();
            let max_off = total.saturating_sub(visible);
            let sid = Id::new(("zf-cmp-scroll", view.path.to_string_lossy().into_owned()));
            let sb_id = Id::new(("zf-cmp-sb", view.path.to_string_lossy().into_owned()));
            let mut off = d.ctx.data(|m| m.get_temp::<f32>(sid)).unwrap_or(0.0);
            // Wheel scrolling, only while the pointer hovers the list.
            if ui.rect_contains_pointer(lr) {
                let wheel = ui.input(|i| i.raw_scroll_delta.y);
                if wheel != 0.0 {
                    off = (off + wheel / row_h).clamp(0.0, max_off as f32);
                    d.ctx.data_mut(|m| m.insert_temp(sid, off));
                }
            }
            // Vertical scrollbar: a track plus a draggable thumb.
            let track_w = 6.0;
            let track = Rect::from_min_size(
                egui::pos2(lr.right() - track_w - 5.0, lr.top() + 6.0),
                egui::vec2(track_w, list_h - 12.0));
            let mut dragging = d.ctx.data(|m| m.get_temp::<bool>(sb_id)).unwrap_or(false);
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                let down = ui.input(|i| i.pointer.primary_down());
                if down && (dragging || track.contains(pos)) {
                    dragging = true;
                    let ratio = ((pos.y - track.top()) / track.height()).clamp(0.0, 1.0);
                    off = (ratio * max_off as f32).clamp(0.0, max_off as f32);
                    d.ctx.data_mut(|m| m.insert_temp(sid, off));
                } else if !down {
                    dragging = false;
                }
            }
            d.ctx.data_mut(|m| m.insert_temp(sb_id, dragging));
            if total > visible {
                p.rect_filled(track, CornerRadius::same(3), anim::dim(t.divider, 0.6));
                let thumb_h = (track.height() * visible as f32 / total as f32)
                    .clamp(16.0, track.height().max(16.0));
                let thumb_y = if max_off > 0 {
                    track.top() + (track.height() - thumb_h) * (off / max_off as f32)
                } else { track.top() };
                p.rect_filled(Rect::from_min_size(egui::pos2(track.left(), thumb_y),
                                 egui::vec2(track_w, thumb_h)),
                              CornerRadius::same(3), t.control_border);
            }
            // Clip every row to the card and offset them by the scroll position.
            let cp = p.with_clip_rect(lr.shrink2(egui::vec2(0.0, 6.0)));
            let start = off.floor() as usize;
            let frac = off - off.floor();
            for (k, e) in s.entries.iter().enumerate().skip(start).take(visible + 1) {
                let yy = lr.top() + 6.0 - frac * row_h + k as f32 * row_h;
                let rr = Rect::from_min_size(
                    egui::pos2(lr.left() + 10.0, yy),
                    egui::vec2(lr.width() - 20.0 - gutter, row_h));
                if k > start {
                    hline(&cp, rr.left(), rr.right(), rr.top(), anim::dim(t.divider, 0.5));
                }
                let nm = e.path.file_name()
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                text(&cp, egui::pos2(rr.left(), rr.center().y), Align2::LEFT_CENTER,
                     &fit(&cp, &nm, 9.5, rr.width() * 0.55), 9.5, t.text);
                text(&cp, egui::pos2(rr.right() - 96.0, rr.center().y), Align2::RIGHT_CENTER,
                     &fmt_size(e.logical), 9.0, t.text_sub);
                let tag = if e.skip { "跳过" } else if e.compressed { "已压缩" } else { "待压缩" };
                let col = if e.skip { t.text_faint }
                    else if e.compressed { second } else { t.accent };
                text(&cp, egui::pos2(rr.right(), rr.center().y), Align2::RIGHT_CENTER,
                     tag, 9.0, col);
            }
            if s.entries.is_empty() {
                text(p, egui::pos2(lr.left() + 10.0, lr.center().y), Align2::LEFT_CENTER,
                     "没有可压缩的文件", 10.0, t.text_faint);
            }
        } else {
            text(p, egui::pos2(lr.left() + 10.0, lr.center().y), Align2::LEFT_CENTER,
                 "正在扫描文件…", 10.0, t.text_faint);
        }
    }

    // --- actions ------------------------------------------------------------
    let bw = 96.0;
    let gap_b = 8.0;
    let right = x0 + w;
    let start_r = Rect::from_min_size(egui::pos2(right - bw, btn_y), egui::vec2(bw, 30.0));
    let reset_r = start_r.translate(egui::vec2(-(bw + gap_b), 0.0));
    let scan_r = reset_r.translate(egui::vec2(-(bw + gap_b), 0.0));
    let stop_r = scan_r.translate(egui::vec2(-(bw + gap_b), 0.0));
    if dcmp_button(d, ui, p, scan_r, "重新扫描", false, true, "cmp", "scan") {
        actions.push(Action::CompactRescan);
    }
    if dcmp_button(d, ui, p, reset_r, "解除压缩", false,
                   snap.map(|s| s.compressed_count > 0).unwrap_or(false), "cmp", "uncomp") {
        actions.push(Action::CompactDecompress);
    }
    if (pr.running || pr.monitoring)
        && dcmp_button(d, ui, p, stop_r, "停止", false, true, "cmp", "stop") {
            actions.push(Action::CompactStop);
        }
    let pending = snap.map(|s| s.entries.iter()
        .filter(|e| !e.skip && !e.compressed).count()).unwrap_or(0);
    let can_start = !pr.running && pending > 0;
    let label = if pr.running { "压缩中…" } else { "开始压缩" };
    if dcmp_button(d, ui, p, start_r, label, !pr.running, can_start, "cmp", "start") {
        actions.push(Action::SetCompactOption {
            fmt: None, auto: None, efficient: None, skip_on: None,
            skip: Some(skip.clone()),
        });
        actions.push(Action::CompactStart);
    }
    if let Some(err) = &pr.error {
        text(p, egui::pos2(x0, btn_y + 15.0), Align2::LEFT_CENTER,
             &fit(p, err, 9.0, w - bw * 4.0 - gap_b * 4.0), 9.0, t.danger);
    }
    // Staggered entrance: four bands fade out slightly one after another.
    // `gen` changes on every open, so the effect replays each time the panel
    // is entered rather than only on the first visit.
    let bands = [
        Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x0 + w, card_a.bottom())),
        Rect::from_min_max(egui::pos2(x0, card_y - 14.0), egui::pos2(x0 + w, card_y + 68.0)),
        Rect::from_min_max(egui::pos2(x0, cfg_y - 14.0), egui::pos2(x0 + w, list_top)),
        Rect::from_min_max(egui::pos2(x0, list_top), egui::pos2(x0 + w, btn_y + 30.0)),
    ];
    for (i, band) in bands.iter().enumerate() {
        if band.width() <= 0.0 || band.height() <= 0.0 { continue; }
        // 同样按窗口实例隔离，避免多开时压缩面板的入场遮罩互相干扰。
        let a = anim::since_change(d.ctx, ("cmp-sec", i, view.page_gen), cv.gen,
                                   0.22 + i as f32 * 0.09);
        if a < 0.999 {
            p.rect_filled(*band, CornerRadius::ZERO,
                          anim::dim(t.surface, (1.0 - a) * 0.94));
            d.ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
    actions
}

fn draw_prop_footer(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let ro = view.draft_readonly;
    let hi = view.draft_hidden;
    let dirty = ro != view.readonly || hi != view.hidden;
    // 个性化: the icon draft is applied by THESE buttons, never by the
    // preset grid. An independent "应用图标" button used to duplicate this.
    let icon_draft = read_draft(d, view);
    let icon_dirty = view.is_dir && view.stat.as_ref()
        .map(|s| icon_draft.icon_file != s.icon.file || icon_draft.icon_index != s.icon.index)
        .unwrap_or(false);
    let enabled = dirty || icon_dirty;
    let bw = 84.0;
    let bh = 32.0;
    let gap = 8.0;
    let ok_r = Rect::from_min_size(
        egui::pos2(r.right() - PAD - bw, r.center().y - bh * 0.5), egui::vec2(bw, bh));
    let apply_r = Rect::from_min_size(
        egui::pos2(ok_r.left() - gap - bw, ok_r.top()), egui::vec2(bw, bh));
    let cancel_r = Rect::from_min_size(
        egui::pos2(apply_r.left() - gap - bw, ok_r.top()), egui::vec2(bw, bh));
    if dbutton(d, ui, p, cancel_r, "取消", false, true, "prop", "cancel") {
        actions.push(Action::CloseProperties);
    }
    let commit = |close: bool| Action::CommitProperties {
        path: view.path.clone(), readonly: ro, hidden: hi,
        write_attributes: dirty,
        icon: if icon_dirty { Some((icon_draft.icon_file.clone(), icon_draft.icon_index)) } else { None },
        close,
    };
    if dbutton(d, ui, p, apply_r, "应用", false, enabled, "prop", "apply") {
        actions.push(commit(false));
    }
    if dbutton(d, ui, p, ok_r, "确定", true, true, "prop", "ok") {
        actions.push(commit(true));
    }
    let note_w = (cancel_r.left() - r.left() - PAD - 12.0).max(40.0);
    text(p, egui::pos2(r.left() + PAD, r.center().y - 9.0), Align2::LEFT_CENTER,
         &fit(p, "统计上限 20000 项 · 大文件夹在后台统计", 9.5, note_w), 9.5, t.text_faint);
    let (status, c) = if icon_dirty {
        ("图标待应用 · 点击 应用 或 确定", t.accent)
    } else if dirty {
        ("有未应用的更改", t.accent)
    } else if view.tab == 1 || view.tab == 2 {
        ("此页使用独立的应用按钮生效", t.text_faint)
    } else {
        ("所有更改均已保存", t.text_faint)
    };
    p.circle_filled(egui::pos2(r.left() + PAD + 3.0, r.center().y + 9.0), 3.0, c);
    text(p, egui::pos2(r.left() + PAD + 12.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, status, 9.5, note_w), 9.5, c);
    actions
}

/// Remembers which page the tab strip is travelling FROM so a 0→2 jump can
/// be drawn as a real slide through the skipped page 1.
#[derive(Clone, Copy, Debug)]
struct FlipState {
    from: u8,
    to: u8,
    start: f64,
    compact: bool,
}

/// One tab page, with its painter taken from the Ui it is actually drawn in
/// (the flip draws several pages in separate scoped Uis).
fn draw_prop_page(
    d: &mut Draw, ui: &mut Ui, body: Rect,
    view: &PropertiesView, name: &str, page: u8,
) -> Vec<Action> {
    let p = ui.painter().clone();
    let p = &p;
    let share_count = view.stat.as_ref().map(|s| s.share.shares.len()).unwrap_or(0);
    let acl_count = view.stat.as_ref().map(|s| s.acl.entries.len()).unwrap_or(0);
    let content_h = match page {
        0 => if view.is_drive { 1180.0 } else if view.is_dir { 840.0 } else { 660.0 },
        1 => 14.0 + 244.0 + 10.0 + (54.0 + share_count as f32 * 36.0).clamp(96.0, 420.0) + 10.0 + 78.0 + 14.0,
        2 => 14.0 + 100.0 + 10.0 + (60.0 + acl_count as f32 * 28.0).max(112.0) + 10.0 + 236.0 + 14.0,
        _ => body.height(),
    };
    egui::ScrollArea::vertical()
        .id_salt(("zf-prop-scroll", view.page_gen, page))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let content = Rect::from_min_size(body.min,
                egui::vec2(body.width(), content_h.max(body.height())));
            match page {
                1 => draw_share_tab(d, ui, p, content, view, name),
                2 => draw_security_tab(d, ui, p, content, view, name),
                3 => draw_personalize_tab(d, ui, p, content, view, name),
                _ => draw_general_tab(d, ui, p, content, view, name),
            }
        }).inner
}

fn draw_properties_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    view: &PropertiesView, name: &str, close_action: Action,
) -> Vec<Action> {
    let t = d.theme;
    let p = ui.painter().clone();
    let p = &p;
    let w = rect.width();
    let title_r = Rect::from_min_size(rect.min, egui::vec2(w, PROP_TITLE_H));
    let tabs_r = Rect::from_min_size(egui::pos2(rect.left(), title_r.bottom()),
                                    egui::vec2(w, PROP_TAB_H));
    let foot_r = Rect::from_min_size(
        egui::pos2(rect.left(), rect.bottom() - PROP_FOOT_H), egui::vec2(w, PROP_FOOT_H));
    let body_r = Rect::from_min_max(
        egui::pos2(rect.left(), tabs_r.bottom()), egui::pos2(rect.right(), foot_r.top()));
    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_filled(foot_r, CornerRadius::ZERO, t.chrome);
    hline(p, rect.left(), rect.right(), foot_r.top() + 0.5, t.border);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);

    // --- horizontal page-flip state ----------------------------------------
    // Duration grows with the index gap: 0→1 = 0.30 s, 0→2 = 0.44 s,
    // 0→3 = 0.58 s. The strip slides continuously, so every skipped page is
    // actually painted while it passes the viewport ("越过隔开那几页的画面").
    let now = d.ctx.input(|i| i.time);
    // Scoped per window instance, so reopening Properties never replays a
    // stale flip left over from the previous window.
    let flip_id = Id::new(("zf-prop-flip", view.page_gen));
    let mut fs: FlipState = d.ctx.data(|m| m.get_temp::<FlipState>(flip_id)
        .unwrap_or(FlipState {
            from: view.tab, to: view.tab, start: now - 10.0,
            compact: view.compact.open,
        }));
    if fs.compact != view.compact.open {
        // Entering / leaving the compression sub-panel uses the vertical
        // reveal below; it is not one of the four tab pages.
        fs = FlipState {
            from: view.tab, to: view.tab, start: now - 10.0,
            compact: view.compact.open,
        };
    } else if fs.to != view.tab {
        fs.from = fs.to;
        fs.to = view.tab;
        fs.start = now;
    }
    d.ctx.data_mut(|m| m.insert_temp(flip_id, fs));
    let dist = (fs.from as i32 - fs.to as i32).unsigned_abs() as usize;
    let flip_secs = 0.18 + dist.saturating_sub(1) as f32 * 0.05;
    let fp = ((now - fs.start) as f32 / flip_secs.max(0.001)).clamp(0.0, 1.0);
    let flipping = dist > 0 && fp < 1.0 && !view.compact.open;

    let mut actions = dtitlebar(d, ui, p, title_r, "prop", MonoIcon::Info,
                                "属性", name, None, close_action);
    actions.extend(draw_prop_tabs(d, ui, p, tabs_r, view.tab, flip_secs));

    // Compression-panel transitions keep the shorter vertical slide + veil.
    // 按窗口实例隔离：旧代码用固定 key 在根 ctx 上共享 since_change 状态，
    // 多开属性窗口时一个窗口切页就会让另一个窗口也蒙上半透明遮罩（整体变灰）。
    // 用 page_gen 把动画状态限定到本窗口。
    let reveal = anim::since_change(d.ctx, ("prop-page-reveal", view.page_gen),
                                    (view.tab, view.compact.open), anim::SLOW);
    let vertical = if flipping { 1.0 } else { reveal };

    if flipping {
        let e = anim::ease_in_out(fp);
        let pw = body_r.width();
        // At p=0 page `from` sits at x=0; at p=1 page `to` sits at x=0.
        let translate = -(fs.from as f32) * pw
            + (fs.from as f32 - fs.to as f32) * pw * e;
        let lo = fs.from.min(fs.to) as usize;
        let hi = fs.from.max(fs.to) as usize;
        for i in lo..=hi {
            let shifted = body_r.translate(egui::vec2(i as f32 * pw + translate, 0.0));
            if shifted.right() <= body_r.left() + 0.5
                || shifted.left() >= body_r.right() - 0.5 { continue; }
            let active = i == fs.to as usize;
            let saved_inert = d.inert;
            if !active { d.inert = true; }
            let inner = ui.allocate_new_ui(
                egui::UiBuilder::new().max_rect(shifted)
                    .id_salt(("zf-prop-page", i)),
                |child| {
                    child.set_clip_rect(body_r);
                    draw_prop_page(d, child, shifted, view, name, i as u8)
                });
            d.inert = saved_inert;
            // A travelling page is a picture, not a control: only the
            // destination page may emit actions.
            if active { actions.extend(inner.inner); }
        }
        // Seam shading makes the passing page edges readable as separate
        // sheets rather than one smeared canvas.
        for k in (lo + 1)..=hi {
            let x = body_r.left() + (k as f32 * pw + translate);
            if x > body_r.left() + 2.0 && x < body_r.right() - 2.0 {
                p.rect_filled(
                    Rect::from_min_size(egui::pos2(x - 2.0, body_r.top()),
                                        egui::vec2(4.0, body_r.height())),
                    CornerRadius::ZERO, anim::dim(t.shadow, 0.55));
            }
        }
        d.ctx.request_repaint_after(Duration::from_millis(16));
    } else {
        let slide = (1.0 - vertical) * 12.0;
        let animated_body = body_r.translate(egui::vec2(0.0, slide));
        if view.compact.open {
            actions.extend(draw_compact_panel(d, ui, p, animated_body, view));
        } else {
            actions.extend(draw_prop_page(d, ui, animated_body, view, name, view.tab));
        }
    }
    if vertical < 0.999 {
        p.rect_filled(body_r, CornerRadius::ZERO,
                      anim::dim(t.surface, (1.0 - vertical) * 0.92));
    }
    actions.extend(draw_prop_footer(d, ui, p, foot_r, view));
    // --- 插件 PropertyPage 扩展点：属性窗口中的可见入口 ---
    {
        use zenfile_core::plugins::ExtensionPoint;
        let pages = d.plugins.active_contributions(ExtensionPoint::PropertyPage).len();
        if pages > 0 {
            let br = Rect::from_min_size(
                egui::pos2(tabs_r.right() - 104.0, tabs_r.top() + 5.0),
                egui::vec2(96.0, PROP_TAB_H - 10.0));
            let resp = ui.interact(br, ui.id().with("prop-ext"), Sense::click());
            p.rect_filled(br, CornerRadius::same(5), anim::dim(t.accent, 0.16));
            text(p, br.center(), Align2::CENTER_CENTER,
                 &format!("扩展 {pages} 页"), 10.5, t.accent);
            if released_r(d, &resp) { actions.push(Action::OpenExtensions); }
        }
    }
    // Modal layer: the self-drawn file picker replaces the OS "Open" dialog.
    // Only ONE of the two modals is interactive at a time, so their raw input
    // fallbacks can never both consume the same pointer release.
    if d.picker.as_ref().map(|p| p.owner == view.path).unwrap_or(false) {
        actions.extend(draw_file_picker(d, ui, rect, view));
    } else {
        actions.extend(draw_hash_verify(d, ui, rect, view));
    }
    actions
}

pub(super) fn draw_properties_window(d: &mut Draw, ctx: &Context) {
    // Several Properties windows can be open at once; each gets its own
    // viewport keyed by instance id and routes its controls to itself via
    // `FocusProperty`, so opening a second never overwrites the first.
    let views = std::mem::take(&mut d.properties);
    // 防御：同一帧里相同 key 只画一个视口。若 instance_id 重复导致两窗口
    // 共用同一 ViewportId，eframe 会把两次 show_viewport_immediate 的内容
    // 渲染进同一个 OS 窗口，表现为互相叠加、整体变灰/半透明、控件互相 inert。
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for view in views.iter() {
        let name = folder_name(&view.path);
        let title = format!("{name} 属性");
        let pos = view.pos;
        let close = Action::CloseProperties;
        let key = format!("zf-properties-viewport-{}", view.instance_id);
        if !seen.insert(key.clone()) { continue; }
        let actions = show_dialog(
            d, ctx, &key, &title, [PROP_W, PROP_H], pos, close.clone(), true,
            |d, ui, rect| draw_properties_content(d, ui, rect, view, &name, close.clone()),
        );
        // Focus THIS window first so every subsequent control below targets it.
        emit(d, Action::FocusProperty { path: view.path.clone() });
        for a in actions { emit(d, a); }
    }
    d.properties = views;
}

// ---------------------------------------------------------------------------
// File-operation progress
// ---------------------------------------------------------------------------

struct OpSnap {
    id: u64,
    kind: OpKind,
    label: String,
    detail: String,
    frac: f32,
    done: u64,
    total: u64,
    counting: bool,
    unit: OpUnit,
    files_done: usize,
    files_total: usize,
    paused: bool,
    cancelled: bool,
    secs: f32,
    finished: bool,
    error: Option<String>,
    policy: zenfile_core::model::CopyPolicy,
    effective: zenfile_core::model::CopyPolicy,
    thread_limit: usize,
}

fn op_verb(kind: OpKind) -> (&'static str, MonoIcon) {
    match kind {
        OpKind::Copy => ("复制", MonoIcon::Copy),
        OpKind::Move => ("移动", MonoIcon::Cut),
        OpKind::Delete => ("删除", MonoIcon::Delete),
        OpKind::NewFolder => ("新建", MonoIcon::FolderAdd),
        OpKind::Download => ("下载", MonoIcon::Cloud),
        OpKind::RecycleRestore => ("还原", MonoIcon::Refresh),
        OpKind::RecyclePurge | OpKind::RecycleEmpty => ("删除", MonoIcon::Delete),
    }
}

fn op_failed(error: Option<&str>, cancelled: bool) -> bool {
    error.is_some() && !cancelled
}

fn op_heading(verb: &str, cancelled: bool, finished: bool, error: Option<&str>) -> String {
    if cancelled {
        if finished { "已取消".into() } else { "正在停止".into() }
    } else if error.is_some() { format!("{verb}失败") }
    else if finished { format!("{verb}完成") }
    else { format!("正在{verb}") }
}

fn op_status(error: Option<&str>, cancelled: bool, paused: bool,
             finished: bool, counting: bool) -> &'static str {
    if cancelled {
        if finished { "已取消，已处理的部分不会回滚" } else { "正在停止…" }
    } else if error.is_some() { "操作失败" }
    else if finished { "已完成" }
    else if paused { "已暂停" }
    else if counting { "正在统计…" }
    else { "正在处理" }
}

/// 剩余时间的人话写法。
fn fmt_eta(secs: f32) -> String {
    if !secs.is_finite() || secs < 0.0 { return "正在计算".to_owned(); }
    if secs < 1.0 { return "即将完成".to_owned(); }
    if secs < 60.0 { return format!("剩余 {:.0} 秒", secs); }
    if secs < 3600.0 { return format!("剩余 {:.0} 分钟", secs / 60.0); }
    format!("剩余 {:.1} 小时", secs / 3600.0)
}

/// 统计卡片里的短写法，避免把「剩余 XX 秒」塞进窄卡片。
fn fmt_eta_short(secs: f32) -> String {
    if !secs.is_finite() || secs < 0.0 { return "—".to_owned(); }
    if secs < 1.0 { return "< 1 秒".to_owned(); }
    if secs < 60.0 { return format!("{:.0} 秒", secs); }
    if secs < 3600.0 { return format!("{:.0} 分钟", secs / 60.0); }
    format!("{:.1} 小时", secs / 3600.0)
}

/// 进度数值按计量单位格式化：复制/移动是字节，回收站任务是条目。
fn fmt_amount(v: u64, unit: OpUnit) -> String {
    match unit {
        OpUnit::Bytes => crate::loader::format_size(v),
        OpUnit::Items => format!("{v} 项"),
    }
}

/// 速率与图例共用 `opchart::fmt_value`，同一个数字在窗口里只允许有一种写法：
/// 自己再搓一份 `/s` 格式化，迟早会出现统计卡「4.0 KB/s」、图例「3.9 KB/s」。
fn fmt_rate(v: f32, unit: OpUnit) -> String {
    match unit {
        OpUnit::Bytes => opchart::fmt_value(opchart::Unit::Bytes, v),
        OpUnit::Items => opchart::fmt_value(opchart::Unit::Count, v),
    }
}

/// 单一 ETA 决策点。速度为零时只在最初 1.5 秒显示「正在计算」，之后明确
/// 给出「等待中」，不再让文案永久停在「正在计算」。
fn op_eta(secs: f32, remaining: f32, speed: f32,
          finished: bool, paused: bool, cancelled: bool) -> String {
    if cancelled {
        return if finished { "已取消".to_owned() } else { "正在停止".to_owned() };
    }
    if finished { return "已完成".to_owned(); }
    if paused { return "已暂停".to_owned(); }
    if speed <= 0.0001 {
        return if secs < 1.5 { "正在计算".to_owned() } else { "等待中".to_owned() };
    }
    fmt_eta(remaining / speed)
}

/// 每帧送给 `opchart::record` 的系统侧数据，同时承载连续进度模型。
///
/// 旧实现用 50ms 窗口对 u64 计数器做差分求速率：计数器只在「完成一项」时
/// 才动，窗口内的增量因此是一串 0 / 1 / 3 / 12 的整数跳变，算出来的速率
/// 天然是方块波，再经过 EMA 也只是方块波的低频版本——这就是「一帧一帧
/// 更新」的来源。现在改由 `opchart::ProgressView`（临界阻尼二阶跟随）
/// 每帧推进：位置与速率都是时间上连续的，即使这一帧真值没变，曲线也在
/// 按当前速率继续前进，视觉上等同于垂直同步下的连续更新。
#[derive(Clone, Default)]
struct OpSampleState {
    view: opchart::ProgressView,
    /// 文件计数单独一套连续模型。「操作数」序列量的是每秒文件数，和
    /// 「速度」序列（字节/秒或条目/秒）量纲不同，共用一条速率会在字节型
    /// 任务里把「项/s」写成几十万。
    files: opchart::ProgressView,
    /// 上一帧推进得到的连续速率（单位/秒），直接喂给速度曲线。
    speed: f32,
    ops: f32,
}

impl OpSampleState {
    /// 推进一帧，返回 (连续速率, 每秒文件数, 连续进度比例)。
    ///
    /// `total` 为 0（字节任务还在统计目录大小）时比例返回 0，由调用方把
    /// 文案切成「统计中」；速率仍然有效，曲线照常走。
    fn advance(&mut self, now: f64, done: u64, total: u64, files: u64,
               sampling: bool) -> (f32, f32, f32) {
        let (_, rate) = self.view.advance(now, done, sampling);
        let (_, file_rate) = self.files.advance(now, files, sampling);
        self.speed = if sampling { rate.max(0.0) } else { 0.0 };
        self.ops = if sampling { file_rate.max(0.0) } else { 0.0 };
        (self.speed, self.ops, self.view.fraction(total as f32))
    }
}

/// 一帧的系统侧采样：全盘吞吐求和、整机 CPU、文件操作个数/秒。
/// `sysmon::refresh(false)` 自带 800ms 节流，多窗口重复调用不会变成热点；
/// 没有快照时记 0，曲线会贴着下沿走一段而不是直接断线。
/// 系统侧指标的采样间隔（秒）。曲线靠连续模型逐帧插值，采样本身不需要
/// 跟帧率；250ms 足以让 CPU / 磁盘曲线跟上趋势，又不会和 worker 抢 CPU。
const SYS_SAMPLE_SECS: f64 = 0.25;

fn op_sample(d: &Draw, o: &OpSnap, sampling: bool) -> (opchart::Sample, f32) {
    let now = d.ctx.input(|i| i.time);
    let key = Id::new(("zf-op-sample", o.id));
    let (speed, ops, frac) = d.ctx.data_mut(|m| {
        m.get_temp_mut_or_default::<OpSampleState>(key)
            .advance(now, o.done, o.total, o.files_done as u64, sampling)
    });
    // 系统侧指标只在真正采样时驱动，而且**不再每帧驱动**。
    //
    // 旧代码每帧都调一次 `procman::refresh`：它每次都会新建线程、拍一遍全系统
    // 进程快照、给每个进程开句柄读 CPU / IO / 内存，还要做最多 32 次 Shell
    // 图标提取。那是整帧里最重的调用，每秒 60 次地在文件操作期间和 worker
    // 抢 CPU——用户感受到的「清空回收站卡一会儿」就是这么来的。
    //
    // 曲线本身已经由 `ProgressView` 逐帧插值，系统指标的原始采样频率根本
    // 不需要跟帧率走：两者各自 800ms 内部节流，这里再加一道 250ms 的调用
    // 间隔，把「每秒 60 次判断」压到「每秒 4 次」。
    if sampling {
        let tick = Id::new(("zf-op-sysmon-tick", o.id));
        let due = d.ctx.data_mut(|m| {
            let last = m.get_temp_mut_or_insert_with::<f64>(tick, || 0.0);
            if now - *last >= SYS_SAMPLE_SECS {
                *last = now;
                true
            } else {
                false
            }
        });
        if due {
            crate::sysmon::refresh(false);
            crate::procman::refresh(false);
        }
    }
    let (disk_read, disk_write) = crate::sysmon::disk_throughput();
    let (disk_read, disk_write) = (disk_read as f32, disk_write as f32);
    let cpu = crate::procman::total_cpu();
    (opchart::Sample { speed, ops, disk_read, disk_write, cpu }, frac)
}

/// 图例与曲线的序列集合：只有窗口配置里勾选的序列才出现，
/// 顺序固定按 `Series::ALL`，避免同一条曲线因勾选顺序不同而换色。
fn op_legend(cfg: &opchart::OpChartCfg) -> Vec<opchart::Series> {
    opchart::Series::ALL.iter().filter(|s| cfg.on(**s)).cloned().collect()
}

/// 单条序列的数值文本。`Speed` 量的是任务自己的计数单位（复制/移动是字节，
/// 删除/新建/回收站是条目），不能一律按 opchart 固定的 `Bytes` 写，否则条目型
/// 任务的图例会显示成「150 B/s」而统计卡写着「150 项/s」；其余五条量纲由
/// opchart 定义，直接照搬。图例与悬停浮层共用这一个入口。
fn op_value_text(s: opchart::Series, unit: OpUnit, v: f32) -> String {
    if s == opchart::Series::Speed {
        fmt_rate(v, unit)
    } else {
        opchart::fmt_value(s.unit(), v)
    }
}

/// 曲线的纵向满量程：各序列独立按自身峰值归一化（磁盘 B/s 与 CPU 百分比
/// 差好几个数量级，共用一把尺子会把后三条压成贴底的直线）。加 10% 余量
/// 让峰顶不贴边，峰值为 0 或异常时按 1.0 兜底，避免除零抖动。
fn op_norm_max(peak: f32) -> f32 {
    if peak > 0.0 && peak.is_finite() { peak * 1.1 } else { 1.0 }
}

/// 曲线颜色。设置页改配色时对话框可能还开着，颜色瞬变会闪一下：用 0.18s
/// 过渡（与设置页色块同款时长），旧槽位记在临时槽里，收敛后再更新。
fn op_series_color(ctx: &Context, cfg: &opchart::OpChartCfg, id: u64,
                   s: opchart::Series) -> Color32 {
    let to = cfg.color(s);
    let slot = cfg.slot(s);
    let memo = Id::new(("zf-op-curve-slot", id, s.index()));
    let prev: Option<u8> = ctx.data(|m| m.get_temp(memo));
    // 首帧没有「上一色」可插值，直接落目标色：入场擦出已经把这层交代清楚了。
    let Some(prev) = prev else {
        ctx.data_mut(|m| m.insert_temp(memo, slot));
        return to;
    };
    if prev == slot { return to; }
    let p = anim::since_change(ctx, ("zf-op-curve-mix", id, s.index()), slot, 0.18);
    if p >= 1.0 {
        ctx.data_mut(|m| m.insert_temp(memo, slot));
        return to;
    }
    let from = opchart::PALETTE[(prev as usize).min(opchart::PALETTE.len() - 1)];
    anim::mix(from, to, p)
}

/// 图例退化的三个级别：名称+峰值 → 仅峰值 → 仅色点。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OpLegendMode { Named, Value, Dots }

/// 图例条目间距与「只留色点」时的固定条目宽度。
const OP_LEGEND_DOT_W: f32 = 16.0;
/// 尾部折叠标记「⋯N」的预留宽度。
const OP_LEGEND_FOLD_W: f32 = 22.0;

/// 图例的一帧排布：每个可见条目的绝对起始 x、退化级别、被折掉的条目数。
struct OpLegendLayout {
    xs: Vec<f32>,
    mode: OpLegendMode,
    folded: usize,
    /// 图例块左端的硬下界（标题右边界 + 8），绘制与单测都按它判合规。
    left_lim: f32,
}

fn op_offsets(ws: &[f32], start: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(ws.len());
    let mut x = start;
    for w in ws { out.push(x); x += w; }
    out
}

/// 图例排布：右对齐、三级退化、最后用 clamp 兜底。宽度全部来自实测文字，
/// 不靠「大概够」——6 条全开 + `999.9 GB/s` 级读数时即使丢掉名称也放不下，
/// 这一级就必须再退到只画色点，否则图例左端会越过标题「全程曲线」并被窗口裁掉。
fn op_legend_layout(card_r: Rect, title_w: f32, rows: &[(&str, &str)],
                    measure: impl Fn(&str, f32) -> f32) -> OpLegendLayout {
    let left_lim = card_r.left() + 12.0 + title_w + 8.0;
    let room = (card_r.right() - 12.0 - left_lim).max(0.0);
    let item_w = |name: &str, val: &str, named: bool| {
        let nm = if named { measure(name, 8.5) + 4.0 } else { 0.0 };
        6.0 + 4.0 + nm + measure(val, 9.0) + 12.0
    };
    let widths = |named: bool| -> Vec<f32> {
        rows.iter().map(|(n, v)| item_w(n, v, named)).collect()
    };
    for (mode, named) in [(OpLegendMode::Named, true), (OpLegendMode::Value, false)] {
        let w = widths(named);
        let total: f32 = w.iter().sum();
        if total <= room + 0.01 {
            let start = (card_r.right() - 12.0 - total).max(left_lim);
            let xs = op_offsets(&w, start);
            return OpLegendLayout { xs, mode, folded: 0, left_lim };
        }
    }
    // 只留色点。宽度固定，先看能否全部放下；再不行就把尾部折进「⋯N」，
    // 宁可少画几个也不侵入标题。
    let n = rows.len();
    let all = n as f32 * OP_LEGEND_DOT_W;
    if all <= room + 0.01 {
        let start = (card_r.right() - 12.0 - all).max(left_lim);
        let xs = op_offsets(&vec![OP_LEGEND_DOT_W; n], start);
        return OpLegendLayout { xs, mode: OpLegendMode::Dots, folded: 0, left_lim };
    }
    let keep = (((room - OP_LEGEND_FOLD_W).max(0.0)) / OP_LEGEND_DOT_W).floor() as usize;
    let keep = keep.min(n);
    let block = keep as f32 * OP_LEGEND_DOT_W
                + if keep < n { OP_LEGEND_FOLD_W } else { 0.0 };
    let start = (card_r.right() - 12.0 - block).max(left_lim);
    let xs = op_offsets(&vec![OP_LEGEND_DOT_W; keep], start);
    OpLegendLayout { xs, mode: OpLegendMode::Dots, folded: n - keep, left_lim }
}

/// 一帧的曲线数据。先一次性取出快照再绘制，避免绘制过程中长期持有 egui
/// 临时存储的借用（那段区间里还要画网格、悬停浮层）。
struct OpCurves {
    legend: Vec<opchart::Series>,
    /// 连续时间序列快照；横轴是实际运行秒数，不是完成百分比分箱。
    trace: opchart::Trace,
    peaks: Vec<f32>,
    /// 任务的计量单位：`Speed` 曲线画的就是它，图例文本要靠它选量词。
    unit: OpUnit,
    /// 当前完成比例（连续值），给大号百分比用。
    frac: f32,
    /// 速度序列的末端平滑读数，统计卡的「即时速度」也用它。
    speed: f32,
}

impl OpCurves {
    /// 图例读数恒为峰值。峰值是单调统计量，任务停下依然有效，而且这里是它唯一
    /// 的展示位置（统计卡的「即时速度」一停就变「—」）——所以只有「瞬时读数」
    /// 那类文案才该随 `live` 失效，不能把整条读数一起门控掉，否则任务一结束
    /// 用户反而看不到全程峰值。停止后加「（峰值）」标注，说明曲线已经冻结、
    /// 这个数是终值而不是当前速率。
    fn legend_text(&self, i: usize, live: bool) -> String {
        let peak = op_value_text(self.legend[i], self.unit, self.peaks[i]);
        if live { peak } else { format!("{peak}（峰值）") }
    }
}

fn op_curves(d: &Draw, o: &OpSnap, sampling: bool) -> OpCurves {
    let now = d.ctx.input(|i| i.time);
    let legend = op_legend(&d.cfg.op_chart);
    let (sample, frac) = op_sample(d, o, sampling);
    let key = Id::new(("zf-op-trace", o.id));
    let (trace, peaks, speed) = d.ctx.data_mut(|m| {
        let h = m.get_temp_mut_or_default::<opchart::Trace>(key);
        opchart::record(h, now, o.done, o.total, sample, sampling);
        let peaks: Vec<f32> = legend.iter().map(|s| h.stats(*s).0).collect();
        (h.clone(), peaks, h.speed())
    });
    // 统计期（分母未知）把比例压到 99% 以下：worker 已经在复制，不能让进度
    // 钉死在 0；但目录还没走完，真实比值此刻没有意义。
    let frac = if o.finished { 1.0 }
               else if o.counting { frac.min(0.99) }
               else { frac };
    OpCurves { legend, trace, peaks, unit: o.unit, frac, speed }
}

/// 唯一的可视化：全程曲线卡。横轴恒为 0%→100%，每条启用序列按自身峰值
/// 归一化后过单调三次样条，所以曲线处处平滑、过点且不过冲。
fn op_chart_card(d: &Draw, ui: &mut Ui, p: &Painter, card_r: Rect,
                 id: u64, cur: &OpCurves, live: bool) {
    use egui::{Shape, StrokeKind};
    let t = d.theme;
    let cfg = &d.cfg.op_chart;
    p.rect_filled(card_r, CornerRadius::same(8), t.chrome);
    p.rect_stroke(card_r, CornerRadius::same(8),
                  Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);

    // 入场动画：窗口首次出现时把曲线从左向右擦出、图例同时淡入。用 one-shot
    // 的 enter()（按任务 id 建键）而不是每帧重算的值，暂停 / 取消 / 完成后
    // 曲线静止但不会反复重放这段动画。
    let reveal = anim::enter(d.ctx, ("zf-op-curve-in", id), 0.0, 0.45);
    let head_y = card_r.top() + 16.0;
    text(p, egui::pos2(card_r.left() + 12.0, head_y), Align2::LEFT_CENTER,
         "全程曲线", 10.5, anim::dim(t.text, reveal.max(0.35)));

    // --- 图例：色点 + 名称 + 峰值 -----------------------------------------
    // 读数取该序列的峰值（瞬时值由统计卡的「即时速度」承担），任务停下后峰值
    // 依旧有效并带「（峰值）」标注。排布按三级退化算，几何见 op_legend_layout。
    let rows: Vec<(&'static str, String)> = cur.legend.iter().enumerate()
        .map(|(i, s)| (s.label(), cur.legend_text(i, live)))
        .collect();
    let row_refs: Vec<(&str, &str)> =
        rows.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let lay = op_legend_layout(card_r, width(p, "全程曲线", 10.5), &row_refs,
                               |s, size| width(p, s, size));
    for (i, &x) in lay.xs.iter().enumerate() {
        p.circle_filled(egui::pos2(x + 3.0, head_y), 3.0,
                        anim::dim(op_series_color(d.ctx, cfg, id, cur.legend[i]),
                                  reveal));
        match lay.mode {
            OpLegendMode::Named => {
                let (name, val) = row_refs[i];
                text(p, egui::pos2(x + 10.0, head_y), Align2::LEFT_CENTER, name, 8.5,
                     anim::dim(t.text_sub, reveal));
                text(p, egui::pos2(x + 14.0 + width(p, name, 8.5), head_y),
                     Align2::LEFT_CENTER, val, 9.0, anim::dim(t.text, reveal));
            }
            OpLegendMode::Value => {
                text(p, egui::pos2(x + 10.0, head_y), Align2::LEFT_CENTER,
                     row_refs[i].1, 9.0, anim::dim(t.text, reveal));
            }
            OpLegendMode::Dots => {}
        }
    }
    if lay.folded > 0 {
        if let Some(&last) = lay.xs.last() {
            text(p, egui::pos2(last + OP_LEGEND_DOT_W, head_y), Align2::LEFT_CENTER,
                 &format!("⋯{}", lay.folded), 8.5, anim::dim(t.text_faint, reveal));
        }
    }

    // --- 绘图区：横轴是实际运行时间。起步 domain=8s，曲线只占左侧一小块；
    // 之后 domain 随 elapsed 逐帧增长，旧点被连续压向左侧，新点从右端进入。
    let plot_r = Rect::from_min_max(
        egui::pos2(card_r.left() + 12.0, card_r.top() + 34.0),
        egui::pos2(card_r.right() - 12.0, card_r.bottom() - 18.0));
    for i in 1..3 {
        let gy = plot_r.top() + plot_r.height() * i as f32 / 3.0;
        p.line_segment([egui::pos2(plot_r.left(), gy), egui::pos2(plot_r.right(), gy)],
                       Stroke::new(1.0_f32, anim::dim(t.border, 0.6)));
    }
    let domain = cur.trace.domain();
    let x_at = |sec: f32| plot_r.left()
               + plot_r.width() * (sec / domain).clamp(0.0, 1.0);
    let labels = ["0s".to_owned(), format!("{:.0}s", domain * 0.5),
                  format!("{:.0}s", domain)];
    for (i, label) in labels.iter().enumerate() {
        let x = plot_r.left() + plot_r.width() * i as f32 / 2.0;
        text(p, egui::pos2(x, card_r.bottom() - 9.0), Align2::CENTER_CENTER,
             label, 9.0, t.text_faint);
    }
    // 擦出只夹曲线本身，网格与刻度始终在位，避免整张卡一起闪。
    let wipe = Rect::from_min_max(
        plot_r.min,
        egui::pos2(plot_r.left() + plot_r.width() * reveal, plot_r.bottom()));
    let cp = p.with_clip_rect(p.clip_rect().intersect(wipe));
    let mut ends: Vec<(Pos2, Color32)> = Vec::new();
    for (i, s) in cur.legend.iter().enumerate() {
        let col = op_series_color(d.ctx, cfg, id, *s);
        let maxv = op_norm_max(cur.peaks[i]);
        let pts = cur.trace.get(*s);
        if pts.len() >= 2 {
            // 先低通去帧级噪声，再用 C² 自然三次样条逐像素取值：
            // 曲线处处连续可导、没有台阶，也不再依赖 56 格完成度分箱。
            let raw: Vec<f32> = pts.iter().map(|p| p.1).collect();
            let vals = opchart::smooth_values(&raw);
            let smooth: Vec<(f32, f32)> = pts.iter().zip(vals)
                .map(|(p, v)| (p.0, v)).collect();
            let sp = opchart::Spline::new(&smooth);
            let end_t = pts.last().map(|p| p.0.min(domain)).unwrap_or(0.0);
            if end_t > 0.0 {
                let steps = ((end_t / domain) * plot_r.width() * 1.5)
                            .max(2.0) as usize;
                let line: Vec<Pos2> = (0..=steps).map(|k| {
                    let sec = end_t * k as f32 / steps as f32;
                    let y = plot_r.bottom()
                            - (sp.at(sec) / maxv).clamp(0.0, 1.0)
                              * (plot_r.height() - 3.0);
                    egui::pos2(x_at(sec), y)
                }).collect();
                cp.add(Shape::line(line, Stroke::new(1.6_f32, col)));
                // 末端点必须落在**样条**上，不能取原始采样值：平滑之后两者
                // 会有差值，取原始值会让末端圆点偏离曲线，看起来像断了一截。
                let y = plot_r.bottom()
                        - (sp.at(end_t) / maxv).clamp(0.0, 1.0)
                          * (plot_r.height() - 3.0);
                ends.push((egui::pos2(x_at(end_t), y), col));
            }
        } else if let Some(last) = pts.last() {
            let y = plot_r.bottom()
                    - (last.1 / maxv).clamp(0.0, 1.0) * (plot_r.height() - 3.0);
            ends.push((egui::pos2(x_at(last.0.min(domain)), y), col));
        }
    }
    // 光晕先画、实心点后画，否则末端的点会被自己的光晕盖住。
    for (e, col) in &ends {
        cp.circle_filled(*e, 4.0, anim::dim(*col, 0.28));
        cp.circle_filled(*e, 2.2, *col);
    }

    // --- 悬停：竖线 + 自绘浮层 --------------------------------------------
    // 不用 egui 默认 tooltip：它的底色 / 圆角 / 字体与这个窗口的材质不同。
    let resp = ui.interact(plot_r, Id::new(("zf-op-plot", id)), Sense::hover());
    let Some(cursor) = resp.hover_pos() else { return; };
    let rel = ((cursor.x - plot_r.left()) / plot_r.width().max(1.0)).clamp(0.0, 1.0);
    let hover_sec = rel * domain;
    let vx = x_at(hover_sec);
    p.line_segment([egui::pos2(vx, plot_r.top()), egui::pos2(vx, plot_r.bottom())],
                   Stroke::new(1.0_f32, anim::dim(t.accent, 0.5)));
    let near = cur.trace.points.iter().min_by(|a, b| {
        (a.t - hover_sec).abs().partial_cmp(&(b.t - hover_sec).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut lines: Vec<(Color32, String)> =
        vec![(t.accent, format!("{hover_sec:.1}s"))];
    lines.extend(cur.legend.iter().map(|s| {
        let txt = match near {
            Some(pt) => format!("{} {}", s.label(),
                                op_value_text(*s, cur.unit, pt.vals[s.index()])),
            None => format!("{} —", s.label()),
        };
        (op_series_color(d.ctx, cfg, id, *s), txt)
    }));
    let box_w = lines.iter().map(|(_, s)| width(p, s, 8.5))
                    .fold(0.0_f32, f32::max) + 23.0;
    let box_h = lines.len() as f32 * 12.0 + 8.0;
    // 浮层跟着指针走：右侧放不下就翻到左边，最后再整体夹进卡片（靠左时翻到
    // 左边会顶出左边界，只夹一侧不够）。
    let left_lim = card_r.left() + 6.0;
    let right_lim = (card_r.right() - 6.0 - box_w).max(left_lim);
    let want = if vx + 8.0 + box_w > card_r.right() - 6.0 { vx - 8.0 - box_w }
               else { vx + 8.0 };
    let bx = want.clamp(left_lim, right_lim);
    let top_lim = card_r.top() + 4.0;
    let low_lim = (card_r.bottom() - box_h - 4.0).max(top_lim);
    let box_r = Rect::from_min_size(
        egui::pos2(bx, (cursor.y - box_h / 2.0).clamp(top_lim, low_lim)),
        egui::vec2(box_w, box_h));
    p.rect_filled(box_r, CornerRadius::same(6), t.surface);
    p.rect_stroke(box_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
    for (i, (col, s)) in lines.iter().enumerate() {
        let ly = box_r.top() + 10.0 + i as f32 * 12.0;
        p.circle_filled(egui::pos2(box_r.left() + 8.0, ly), 2.5, *col);
        text(p, egui::pos2(box_r.left() + 15.0, ly), Align2::LEFT_CENTER,
             s, 8.5, t.text);
    }
}

/// 操作窗口的固定纵向节奏（逻辑像素）。`op_content_bottom()` 是唯一真源：
/// 单测据此保证内容区既不与页脚重叠、也没有一处多余留白。
const OP_TITLE_H: f32 = 40.0;
const OP_FOOT_H: f32 = 58.0;
const OP_PAD_TOP: f32 = 14.0;
/// 概要 / 状态+百分比 / 三项统计卡 / 曲线卡（含与页脚之间的间隙）。
/// 进度条一块已删除：全程进度只由曲线横轴与顶部大号百分比表达，
/// 窗口里不允许出现第二套进度控件。
const OP_BLOCKS: [f32; 4] = [48.0, 34.0, 60.0, 122.0];
/// 曲线卡与页脚之间留的呼吸间隙，从最后一个块里扣除。
const OP_CHART_GAP: f32 = 8.0;

fn op_content_bottom() -> f32 {
    OP_TITLE_H + OP_PAD_TOP + OP_BLOCKS.iter().sum::<f32>()
}

/// 曲线卡的实际高度（块高扣掉与页脚之间的间隙）。
fn op_chart_height() -> f32 { OP_BLOCKS[3] - OP_CHART_GAP }

/// 单个任务的操作窗口内容。按纵向游标顺序排布：标题 / 概要 / 状态+百分比 /
/// 三项统计 / 全程曲线 / 按钮，所有区块对齐同一左右边距。
fn draw_op_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    o: &OpSnap, close_action: Action,
) -> Vec<Action> {
    use egui::StrokeKind;
    let t = d.theme;
    let p = ui.painter().clone();
    let p = &p;
    let mut actions = Vec::new();
    let ns = format!("op-{}", o.id);
    let w = rect.width();
    let (verb, ic) = op_verb(o.kind);
    let done_col = Color32::from_rgb(0x4C, 0xC2, 0x6D);
    let warn_col = Color32::from_rgb(0xE0, 0xA0, 0x50);

    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  StrokeKind::Inside);

    let title_r = Rect::from_min_size(rect.min, egui::vec2(w, OP_TITLE_H));
    let failed = op_failed(o.error.as_deref(), o.cancelled);
    let head = op_heading(verb, o.cancelled, o.finished, o.error.as_deref());
    actions.extend(dtitlebar(d, ui, p, title_r, &ns, ic, &head, "", None, close_action));

    let pad = 22.0;
    let x0 = rect.left() + pad;
    let inner_w = w - pad * 2.0;
    let foot_h = OP_FOOT_H;
    let foot_r = Rect::from_min_size(
        egui::pos2(rect.left(), rect.bottom() - foot_h), egui::vec2(w, foot_h));
    p.rect_filled(foot_r, CornerRadius::ZERO, t.chrome);
    hline(p, rect.left(), rect.right(), foot_r.top() + 0.5, t.border);

    // 暂停/取消按钮在点击当帧直接写原子标志，这里读实时状态而不是帧首
    // 快照，保证按下的那一帧就不再产生新采样点。
    let frozen = d.ops.active().iter().find(|p| p.id == o.id)
        .map(|p| p.paused.load(Ordering::Relaxed)
                || p.cancelled.load(Ordering::Relaxed))
        .unwrap_or(o.paused || o.cancelled);
    let counting_bytes = o.counting;
    // 暂停/取消/完成才冻结曲线；「正在统计」期间 worker 已经在复制，必须继续
    // 采样，否则文件在写而图一动不动。统计中仍由徽标 / 状态文案标明分母未定。
    let sampling = !frozen && !o.finished;
    // 每帧一次系统侧采样 + 一次落格；暂停/取消/完成时 record 不再产生新点。
    let cur = op_curves(d, o, sampling);
    let speed = if sampling { cur.speed } else { 0.0 };
    let remaining = o.total.saturating_sub(o.done) as f32;
    let eta = if failed { "—".to_owned() }
              else { op_eta(o.secs, remaining, speed, o.finished, o.paused, o.cancelled) };

    let mut y = title_r.bottom() + OP_PAD_TOP;

    // --- 概要：任务名 / 说明 + 右上角数据总量徽标 -------------------------
    // 条目型任务只显示确切的条目数，不再展示提交时快照里的字节合计：
    // 回收站内容会随操作变化，那个静态 MB 数与当前状态对不上。
    let badge = match o.unit {
        OpUnit::Items => format!("共 {} 项", o.total),
        OpUnit::Bytes if counting_bytes => "正在统计".to_owned(),
        OpUnit::Bytes => format!("共 {}", crate::loader::format_size(o.total)),
    };
    let badge_w = width(p, &badge, 10.0) + 22.0;
    let badge_r = Rect::from_min_size(
        egui::pos2(x0 + inner_w - badge_w, y + 5.0),
        egui::vec2(badge_w, 24.0));
    p.rect_filled(badge_r, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(badge_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
    text(p, badge_r.center(), Align2::CENTER_CENTER, &badge, 10.0, t.text_sub);
    let label_w = (inner_w - badge_w - 16.0).max(80.0);
    text(p, egui::pos2(x0, y + 12.0), Align2::LEFT_CENTER,
         &fit(p, &o.label, 14.0, label_w), 14.0, t.text);
    // 失败原因占用说明行（此时任务已停，说明行原本要显示的细节不再重要），
    // 这样删掉旧的「已处理 / ETA」信息行也不会丢掉错误信息。
    let sub = if failed {
        o.error.clone().unwrap_or_default()
    } else if o.detail.is_empty() {
        format!("{}/{} 个文件", o.files_done, o.files_total)
    } else { o.detail.clone() };
    text(p, egui::pos2(x0, y + 34.0), Align2::LEFT_CENTER,
         &fit(p, &sub, 10.0, label_w), 10.0,
         if failed { t.danger } else { t.text_faint });
    y += OP_BLOCKS[0];

    // --- 状态 + 大号百分比 -------------------------------------------------
    let status = op_status(o.error.as_deref(), o.cancelled, o.paused, o.finished, counting_bytes);
    let status_col = if o.cancelled || o.paused { warn_col }
                     else if failed { t.danger }
                     else if o.finished { done_col }
                     else { t.text_sub };
    text(p, egui::pos2(x0, y + 14.0), Align2::LEFT_CENTER,
         status, 11.0, status_col);
    // 大号百分比直接取连续进度值，不再套第二层缓动。
    // 旧代码在连续值外面又走了一遍 `anim::number`：它的目标每帧都在变，
    // 于是每帧都重置起点、`p` 永远接近 0，输出被钉在上一帧的值上，看起来
    // 就是「百分比不动、只偶尔跳一格」。连续模型本身已经是 C¹ 的，再缓动
    // 一次只会引入滞后，两处读数（百分比与曲线末端）也就对不上了。
    let pct_raw = cur.frac.clamp(0.0, 1.0);
    let pct = format!("{:.1}%", pct_raw * 100.0);
    let pct_col = if o.cancelled { warn_col }
                  else if failed { t.danger }
                  else if o.finished { done_col }
                  else if o.paused { t.text_sub }
                  else { t.accent };
    text(p, egui::pos2(x0 + inner_w, y + 14.0), Align2::RIGHT_CENTER,
         &pct, 26.0, pct_col);
    y += OP_BLOCKS[1];

    // --- 三项统计卡 --------------------------------------------------------
    let gap = 8.0;
    let cw = (inner_w - gap * 2.0) / 3.0;
    let processed = if counting_bytes { "统计中".to_owned() }
                   else { format!("{} / {}", fmt_amount(o.done, o.unit),
                                  fmt_amount(o.total, o.unit)) };
    let short_eta = if speed > 0.0001 && !o.finished && !o.paused && !o.cancelled {
        fmt_eta_short(remaining / speed)
    } else { eta.clone() };
    let rate_text = if o.paused { "已暂停".to_owned() }
                    else if o.cancelled || o.finished { "—".to_owned() }
                    else { fmt_rate(speed, o.unit) };
    let stats = [
        ("已处理", processed.as_str()),
        ("即时速度", rate_text.as_str()),
        ("剩余时间", short_eta.as_str()),
    ];
    for (i, (k, v)) in stats.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (cw + gap), y), egui::vec2(cw, 52.0));
        p.rect_filled(r, CornerRadius::same(7), t.chrome);
        p.rect_stroke(r, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
        text(p, egui::pos2(r.left() + 12.0, r.top() + 16.0),
             Align2::LEFT_CENTER, k, 9.5, t.text_faint);
        text(p, egui::pos2(r.left() + 12.0, r.top() + 36.0),
             Align2::LEFT_CENTER, &fit(p, v, 12.0, cw - 22.0), 12.0, t.text);
    }
    y += OP_BLOCKS[2];

    // --- 全程曲线：唯一可视化，横轴固定 0% → 100%，点只追加不滚动 ------
    let card_r = Rect::from_min_size(egui::pos2(x0, y),
                                    egui::vec2(inner_w, op_chart_height()));
    op_chart_card(d, ui, p, card_r, o.id, &cur, sampling);

    // --- 底部按钮：点击当帧直接写原子标志，不经动作回传 -------------------
    let bw = 92.0;
    let bh = 32.0;
    let cancel_r = Rect::from_min_size(
        egui::pos2(foot_r.right() - pad - bw, foot_r.center().y - bh / 2.0),
        egui::vec2(bw, bh));
    let pause_r = cancel_r.translate(egui::vec2(-(bw + 10.0), 0.0));
    let policy_r = cancel_r.translate(egui::vec2(-2.0 * (bw + 10.0), 0.0));
    let active = !o.finished && !o.cancelled;
    // 策略切换当帧写入任务的原子锁，下一文件边界即生效；Action 只做状态同步。
    // 云盘下载没有本地复制策略，隐藏该按钮但保留暂停/取消。
    if o.kind != OpKind::Download
        && dbutton(d, ui, p, policy_r, &o.effective.label(), false, active, &ns, "policy") {
        let next = o.policy.next(o.thread_limit);
        if let Some(task) = d.ops.active().iter().find(|task| task.id == o.id) {
            if let Ok(mut g) = task.policy.lock() { *g = next; }
            if let Ok(mut g) = task.auto_candidate.lock() { *g = None; }
        }
        actions.push(Action::SetOperationPolicy { id: o.id, policy: next });
    }
    if dbutton(d, ui, p, pause_r,
               if o.paused { "继续" } else { "暂停" }, false, active,
               &ns, "pause") {
        d.ops.set_paused(o.id, !o.paused);
        actions.push(Action::PauseOperation { id: o.id, paused: !o.paused });
    }
    if dbutton(d, ui, p, cancel_r, "取消", false, active, &ns, "cancel") {
        d.ops.cancel(o.id);
        actions.push(Action::CancelOperation { id: o.id });
    }
    text(p, egui::pos2(foot_r.left() + pad, foot_r.center().y),
         Align2::LEFT_CENTER, "关闭窗口不会中断后台任务", 9.5, t.text_faint);
    actions
}

/// 每个进行中的任务一个独立 OS 窗口：紧凑、互不遮挡（按序右下偏移），
/// 视图状态按任务 id 保存在 App 里。
pub(super) fn draw_operations_window(d: &mut Draw, ctx: &Context) {
    // 旧的单窗口 key：不再使用，清掉可能残留的预热状态。
    crate::popup::reset(ctx, "zf-operations-viewport");
    if !d.operations_open { return; }

    let snaps: Vec<OpSnap> = d.ops.active().iter().map(|p| OpSnap {
        id: p.id,
        kind: p.kind,
        label: p.label.clone(),
        detail: p.detail.clone(),
        frac: p.fraction(),
        done: p.done.load(Ordering::Relaxed),
        total: p.effective_total(),
        counting: p.counting.load(Ordering::Relaxed),
        unit: p.unit,
        files_done: p.files_done.load(Ordering::Relaxed),
        files_total: p.files_total,
        paused: p.paused.load(Ordering::Relaxed),
        cancelled: p.cancelled.load(Ordering::Relaxed),
        secs: p.started.elapsed().as_secs_f32(),
        finished: p.finished.load(Ordering::Relaxed),
        error: p.error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        policy: *p.policy.lock().unwrap_or_else(|e| e.into_inner()),
        effective: *p.effective_policy.lock().unwrap_or_else(|e| e.into_inner()),
        thread_limit: p.thread_limit,
    }).collect();

    let base = d.ops_pos;
    let mut slot = 0usize;
    for o in &snaps {
        let key = format!("zf-op-viewport-{}", o.id);
        if d.hidden_op_windows.contains(&o.id) {
            crate::popup::reset(ctx, &key);
            continue;
        }
        // 只有一个视图：窗口尺寸不再随切换而跳变。
        let size = [OP_W, OP_H_BAR];
        let pos = base.map(|[x, y]| {
            let off = (slot.min(5) * 26) as f32;
            [x + off, y + off]
        });
        slot += 1;
        let close = Action::HideOperationWindow { id: o.id };
        let (verb, _) = op_verb(o.kind);
        let title = format!("{verb} - ZenFile");
        let actions = show_dialog(
            d, ctx, &key, &title, size, pos, close.clone(), true,
            |d, ui, rect| draw_op_content(d, ui, rect, o, close.clone()),
        );
        for a in actions { emit(d, a); }
    }
}

// ---------------------------------------------------------------------------
// 格式化向导：独立 OS 视窗
// ---------------------------------------------------------------------------

/// 下拉选项：value 为写回 App 的值，label 为主标题，desc 为完整说明。
/// 说明单独占一行，菜单宽度按卡片铺满，不再用省略号截断。
#[derive(Clone)]
struct FmtOpt {
    value: String,
    label: String,
    desc: String,
}

const FMT_DD_ITEM_H: f32 = 30.0;
const FMT_DD_PAD: f32 = 4.0;
const FMT_DD_SECS: f32 = 0.12;

/// Esc 被下拉框消费时打标记，阻止 show_dialog 把整个向导一起关掉。
fn dlg_esc_key() -> Id { Id::new("zf-dlg-esc-eaten") }

fn fmt_dd_key(ns: &str, id: u64) -> Id { Id::new(("zf-fmt-dd-open", ns, id)) }
fn fmt_dd_last_key(id: u64) -> Id { Id::new(("zf-fmt-dd-last", id)) }

fn fmt_dd_is_open(ctx: &Context, ns: &str, id: u64) -> bool {
    ctx.data(|m| m.get_temp(fmt_dd_key(ns, id)).unwrap_or(false))
}

/// 同一时刻只允许一个下拉展开，避免两个菜单叠在一起。
fn fmt_dd_active(ctx: &Context, id: u64) -> Option<&'static str> {
    if fmt_dd_is_open(ctx, "fs", id) { Some("fs") }
    else if fmt_dd_is_open(ctx, "unit", id) { Some("unit") }
    else { None }
}

fn fmt_dd_set(ctx: &Context, id: u64, ns: Option<&str>) {
    ctx.data_mut(|m| {
        for k in ["fs", "unit"] { m.insert_temp(fmt_dd_key(k, id), Some(k) == ns); }
        if let Some(k) = ns { m.insert_temp(fmt_dd_last_key(id), k.to_owned()); }
    });
}

fn fmt_dd_last(ctx: &Context, id: u64) -> Option<String> {
    ctx.data(|m| m.get_temp(fmt_dd_last_key(id)))
}

/// 展开与收起共用同一条插值。收起时仍然绘制到 a 归零为止，因此有真实的
/// 关闭动画，而不是 `if !open { return; }` 那样瞬间消失。
fn fmt_dd_anim(ctx: &Context, ns: &str, id: u64) -> f32 {
    anim::fade(ctx, ("zf-fmt-dd-anim", ns, id), fmt_dd_is_open(ctx, ns, id), FMT_DD_SECS)
}

/// 一行式下拉选择器：左侧图标 + 双行说明，右侧占位框 + chevron。
/// `locked` 为真时（另一个下拉正展开）本行不接受点击，防止交互区重叠。
#[allow(clippy::too_many_arguments)]
fn fmt_dd_row(
    d: &mut Draw, ui: &mut Ui, p: &Painter, card: Rect,
    view: &crate::app::FormatView, ns: &str, icon: MonoIcon,
    title: &str, subtitle: &str, current: &str, locked: bool,
) {
    let t = d.theme;
    let open = fmt_dd_is_open(ui.ctx(), ns, view.instance_id);
    let r = Rect::from_min_size(
        egui::pos2(card.left() + 8.0, card.top() + 44.0),
        egui::vec2(card.width() - 16.0, 50.0));
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    mono_icon(d, p, icon,
        Rect::from_min_size(egui::pos2(r.left() + 12.0, r.center().y - 10.0),
                            egui::vec2(20.0, 20.0)), t.text);
    let ph_w = (r.width() * 0.50).clamp(176.0, 248.0);
    let ph = Rect::from_min_size(
        egui::pos2(r.right() - 10.0 - ph_w, r.center().y - 15.0),
        egui::vec2(ph_w, 30.0));
    let label_w = (ph.left() - (r.left() + 44.0) - 10.0).max(28.0);
    text(p, egui::pos2(r.left() + 44.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, title, 12.0, label_w), 12.0, t.text);
    text(p, egui::pos2(r.left() + 44.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, subtitle, 10.0, label_w), 10.0, t.text_sub);

    let resp = ui.interact(ph, ui.id().with(("zf-fmt-dd-ph", ns, view.instance_id)),
                           Sense::click());
    let hov = anim::fade(d.ctx, ("fmt-dd-hov", ns, view.instance_id),
                         resp.hovered(), anim::HOVER);
    let bg = anim::mix(t.control_bg, t.control_hover,
                       (hov * 0.7).max(if open { 0.55 } else { 0.0 }));
    p.rect_filled(ph, CornerRadius::same(6), bg);
    p.rect_stroke(ph, CornerRadius::same(6),
        Stroke::new(1.0_f32, if open { t.accent } else { t.control_border }),
        egui::StrokeKind::Inside);
    text(p, egui::pos2(ph.left() + 10.0, ph.center().y), Align2::LEFT_CENTER,
         &fit(p, current, 11.0, ph.width() - 30.0), 11.0, t.text);
    mono_icon(d, p, if open { MonoIcon::ChevronUp } else { MonoIcon::ChevronDown },
        Rect::from_min_size(egui::pos2(ph.right() - 20.0, ph.center().y - 7.0),
                            egui::vec2(14.0, 14.0)),
        if open { t.accent } else { t.text_sub });
    if !locked && dclick(d.ctx, &resp) {
        fmt_dd_set(ui.ctx(), view.instance_id, if open { None } else { Some(ns) });
    }
}

/// 悬浮菜单：锚定在卡片下方、铺满卡片宽度，带遮罩与轻微上浮。
/// 选项多的分配单位自动分两列，保证完整说明不被截断。
#[allow(clippy::too_many_arguments)]
fn fmt_dd_menu(
    d: &mut Draw, ui: &mut Ui, body: Rect, card: Rect,
    view: &crate::app::FormatView, ns: &str, opts: &[FmtOpt], current: &str,
    action_key: &str, a: f32, interactive: bool,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    if a <= 0.001 || opts.is_empty() { return actions; }
    let cols = if opts.len() > 6 { 2 } else { 1 };
    let rows = opts.len().div_ceil(cols);
    let full_h = rows as f32 * FMT_DD_ITEM_H + FMT_DD_PAD * 2.0;
    let top = (card.bottom() + 6.0)
        .min(body.bottom() - full_h - 8.0)
        .max(body.top() + 4.0);
    let menu = Rect::from_min_size(
        egui::pos2(card.left() + 8.0, top - 6.0 * (1.0 - a)),
        egui::vec2(card.width() - 16.0, full_h * a.max(0.02)));
    let lp = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground, Id::new(("zf-fmt-dd-layer", view.instance_id))));

    // 遮罩把下方卡片压暗：下拉期间它们不再绘制，彻底消除「选项重叠」和
    // dclick 的physical-cursor 兜底误触底层按钮的问题。
    let scrim = Rect::from_min_max(egui::pos2(body.left(), menu.top()), body.max);
    lp.rect_filled(scrim, CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(6, 8, 12, (150.0 * a) as u8));
    lp.rect_filled(menu.translate(egui::vec2(0.0, 3.0)), CornerRadius::same(8),
        Color32::from_rgba_unmultiplied(0, 0, 0, (100.0 * a) as u8));
    lp.rect_filled(menu, CornerRadius::same(8), t.popup);
    lp.rect_stroke(menu, CornerRadius::same(8),
        Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, a)),
        egui::StrokeKind::Inside);

    let ip = lp.with_clip_rect(menu);
    let inner = Rect::from_min_max(
        egui::pos2(menu.left() + FMT_DD_PAD, menu.top() + FMT_DD_PAD),
        egui::pos2(menu.right() - FMT_DD_PAD, menu.bottom() - FMT_DD_PAD));
    let col_w = inner.width() / cols as f32;
    let mut picked: Option<String> = None;
    for (i, o) in opts.iter().enumerate() {
        let ir = Rect::from_min_size(
            egui::pos2(inner.left() + (i % cols) as f32 * col_w,
                       inner.top() + (i / cols) as f32 * FMT_DD_ITEM_H),
            egui::vec2(col_w, FMT_DD_ITEM_H));
        if !menu.contains(ir.center()) { continue; }
        let resp = ui.interact(ir, ui.id().with(("zf-fmt-dd-item", ns, i)), Sense::click());
        let active = o.value == current;
        let hov = anim::fade(d.ctx, ("zf-fmt-dd-item-h", ns, i),
                             interactive && resp.hovered(), anim::HOVER);
        if active {
            ip.rect_filled(ir.shrink(1.0), CornerRadius::same(4),
                anim::dim(switch_on(t), 0.32 + 0.10 * hov));
        } else if hov > 0.001 {
            ip.rect_filled(ir.shrink(1.0), CornerRadius::same(4),
                anim::dim(t.popup_hover, hov));
        }
        text(&ip, egui::pos2(ir.left() + 9.0, ir.top() + 10.0), Align2::LEFT_CENTER,
             &fit(&ip, &o.label, 10.5, col_w - 18.0), 10.5,
             if active { t.accent } else { t.text });
        text(&ip, egui::pos2(ir.left() + 9.0, ir.top() + 22.0), Align2::LEFT_CENTER,
             &fit(&ip, &o.desc, 9.0, col_w - 18.0), 9.0, t.text_sub);
        if interactive && dclick(d.ctx, &resp) { picked = Some(o.value.clone()); }
    }

    if interactive {
        // 捕获整块遮罩的点击，点菜单外任意处都只收起下拉。
        let catch = ui.interact(scrim,
            ui.id().with(("zf-fmt-dd-catch", ns, view.instance_id)), Sense::click());
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        let outside = ui.ctx().input(|i| {
            if !i.pointer.primary_released() { return false; }
            i.pointer.latest_pos().is_some_and(|q| !menu.contains(q))
        });
        if dclick(d.ctx, &catch) || outside || esc {
            if esc { ui.ctx().data_mut(|m| m.insert_temp(dlg_esc_key(), true)); }
            fmt_dd_set(ui.ctx(), view.instance_id, None);
        }
        if let Some(v) = picked {
            fmt_dd_set(ui.ctx(), view.instance_id, None);
            actions.push(Action::SetFormatOption { key: action_key.into(), value: v });
        }
    }
    ui.ctx().request_repaint_after(Duration::from_millis(16));
    actions
}

pub(super) fn draw_format_window(d: &mut Draw, ctx: &Context) {
    let Some(view) = d.format_view.clone() else {
        crate::popup::reset(ctx, "zf-format-viewport");
        return;
    };
    let name = crate::devices::display_name(&view.path);
    let title = format!("{name} 格式化");
    let close = Action::CloseFormat;
    let actions = show_dialog(
        d, ctx, "zf-format-viewport", &title,
        [crate::theme::FORMAT_W, crate::theme::FORMAT_H], view.pos,
        close.clone(), true,
        |d, ui, rect| draw_format_content(d, ui, rect, &view, &name, close.clone()),
    );
    for a in actions { emit(d, a); }
}

fn draw_format_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    view: &crate::app::FormatView, name: &str, close: Action,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let p = ui.painter().clone();
    let p = &p;
    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);
    let title_r = Rect::from_min_size(rect.min,
        egui::vec2(rect.width(), crate::theme::PROP_TITLE_H));
    actions.extend(dtitlebar(d, ui, p, title_r, "fmtwiz", MonoIcon::HardDrive,
                             "格式化", name, None, close));
    let body = Rect::from_min_max(egui::pos2(rect.left(), title_r.bottom()), rect.max);
    let cw = body.width() - 32.0;
    let x = body.left() + 16.0;
    let class = crate::devices::classify(&view.path);
    let id = view.instance_id;

    // 两个下拉共用一套状态：同时只允许一个展开，展开/收起都走同一条插值。
    let active = fmt_dd_active(ui.ctx(), id);
    let fs_a = fmt_dd_anim(ui.ctx(), "fs", id);
    let unit_a = fmt_dd_anim(ui.ctx(), "unit", id);
    let modal = fs_a.max(unit_a);
    // 下拉可见期间下半部分卡片不绘制：既避免视觉重叠，也避免 dclick 的
    // 物理光标兜底把点击送到底层按钮上。
    let show_lower = modal <= 0.001;

    // --- 1. 目标磁盘 -------------------------------------------------------
    let c1 = Rect::from_min_size(egui::pos2(x, body.top() + 12.0), egui::vec2(cw, 76.0));
    dcard(p, c1, t);
    let icon = class.icon();
    paint_icon(d, p, icon, Rect::from_min_size(
        egui::pos2(c1.left() + 14.0, c1.center().y - 22.0), egui::vec2(44.0, 44.0)));
    text(p, egui::pos2(c1.left() + 70.0, c1.center().y - 13.0), Align2::LEFT_CENTER,
         &fit(p, name, 14.0, cw - 190.0), 14.0, t.text);
    text(p, egui::pos2(c1.left() + 70.0, c1.center().y + 8.0), Align2::LEFT_CENTER,
         &fit(p, &format!("{} · {}", crate::devices::format_profile_label(class),
                          class.label()), 10.0, cw - 190.0),
         10.0, t.text_sub);
    let unit = view.current_unit.map(crate::devices::unit_label)
        .unwrap_or_else(|| "未知".to_owned());
    let chip = Rect::from_min_size(
        egui::pos2(c1.right() - 106.0, c1.center().y - 13.0), egui::vec2(94.0, 26.0));
    p.rect_filled(chip, CornerRadius::same(6), anim::dim(t.accent, 0.14));
    text(p, chip.center(), Align2::CENTER_CENTER,
         &format!("簇 {}", unit), 10.0, t.accent);
    text(p, egui::pos2(c1.right() - 14.0, c1.center().y + 17.0), Align2::RIGHT_CENTER,
         "当前分配单位", 8.5, t.text_faint);
    // 说明文字只占左侧，避免与右侧「当前分配单位」挤在同一行。
    text(p, egui::pos2(c1.left() + 14.0, c1.bottom() - 8.0), Align2::LEFT_CENTER,
         &fit(p, crate::devices::format_profile_note(class), 8.5, cw - 150.0),
         8.5, t.text_faint);

    // --- 2. 文件系统（下拉）-----------------------------------------------
    let c2 = Rect::from_min_size(egui::pos2(x, c1.bottom() + 10.0), egui::vec2(cw, 104.0));
    dcard_head(d, p, c2, "文件系统 · 全部格式", MonoIcon::HardDrive);
    fmt_dd_row(d, ui, p, c2, view, "fs", MonoIcon::HardDrive,
               "文件系统", "可选择全部支持的格式", &view.fs, active.is_some());

    // --- 3. 分配单位大小（与文件系统同款下拉）-----------------------------
    let c3 = Rect::from_min_size(egui::pos2(x, c2.bottom() + 10.0), egui::vec2(cw, 104.0));
    dcard_head(d, p, c3, "分配单位大小", MonoIcon::Grid);
    let units = crate::devices::format_unit_options(class, &view.fs);
    let unit_label = units.iter().find(|(v, _)| *v == view.unit)
        .map(|(_, l)| l.clone()).unwrap_or_else(|| "默认值".to_owned());
    fmt_dd_row(d, ui, p, c3, view, "unit", MonoIcon::Grid,
               "分配单位大小", "簇越小越省空间，越大顺序读写越快",
               &unit_label, active.is_some());

    // --- 4. 卷标 / 快速格式化 / 操作按钮 ----------------------------------
    if show_lower {
        let c4 = Rect::from_min_size(egui::pos2(x, c3.bottom() + 10.0), egui::vec2(cw, 104.0));
        dcard_head(d, p, c4, "选项", MonoIcon::Settings);
        let mut label = view.label.clone();
        let before = label.clone();
        dinput(d, ui, p, Rect::from_min_size(
            egui::pos2(c4.left() + 10.0, c4.top() + 42.0), egui::vec2(cw - 20.0, 26.0)),
            "卷标", &mut label);
        if label != before {
            actions.push(Action::SetFormatOption { key: "label".into(), value: label });
        }
        let sw = Rect::from_min_size(
            egui::pos2(c4.left() + 8.0, c4.top() + 70.0), egui::vec2(cw - 16.0, 30.0));
        if dswitch(d, ui, p, sw, MonoIcon::Refresh, "快速格式化", "仅重建文件系统结构，不扫描坏扇区",
                   view.quick, "fmtwiz", "quick") {
            actions.push(Action::SetFormatOption {
                key: "quick".into(), value: if view.quick { "0" } else { "1" }.into() });
        }

        let warn_y = c4.bottom() + 16.0;
        text(p, egui::pos2(x + 2.0, warn_y), Align2::LEFT_CENTER,
             "注意：格式化会清除该磁盘上的全部数据，请提前备份", 10.0, t.danger);
        let bw = 118.0;
        let by = warn_y + 16.0;
        let right_r = Rect::from_min_size(
            egui::pos2(body.right() - 16.0 - bw, by), egui::vec2(bw, 32.0));
        let left_r = right_r.translate(egui::vec2(-(bw + 8.0), 0.0));
        let go = if view.confirming {
            dbutton_danger(d, ui, p, right_r, "确认格式化", "fmtwiz", "go")
        } else {
            dbutton_danger(d, ui, p, right_r, "格式化", "fmtwiz", "go")
        };
        if go {
            if view.running {
                actions.push(Action::SetFormatOption {
                    key: "reset".into(), value: String::new() });
            } else if view.confirming {
                actions.push(Action::FormatDrive {
                    path: view.path.clone(), fs: view.fs.clone(), unit: view.unit.clone(),
                    quick: view.quick, label: view.label.clone(), confirm: true });
            } else {
                actions.push(Action::SetFormatOption {
                    key: "confirm".into(), value: "1".into() });
            }
        }
        if view.confirming {
            if dbutton(d, ui, p, left_r, "取消", false, true, "fmtwiz", "cancel") {
                actions.push(Action::SetFormatOption {
                    key: "confirm".into(), value: "0".into() });
            }
        // 底部「关闭」与标题栏右上角关闭按钮必须拥有不同的交互 Id，
        // 否则悬停任一处会让两处同时亮起，且点击可能重复派发。
        } else if dbutton(d, ui, p, left_r, "关闭", false, true, "fmtwiz", "close-text") {
            actions.push(Action::CloseFormat);
        }
        if let Some((ok, msg)) = &view.status {
            let c = if *ok { t.accent } else { t.danger };
            p.circle_filled(egui::pos2(x + 6.0, by + 48.0), 3.0, c);
            text(p, egui::pos2(x + 14.0, by + 48.0), Align2::LEFT_CENTER,
                 &fit(p, msg, 9.5, cw - 16.0), 9.5, c);
        }
    }

    // --- 5. 悬浮菜单最后绘制，盖在所有卡片之上 -----------------------------
    let last = fmt_dd_last(ui.ctx(), id);
    let menu_ns: Option<&'static str> = active.or(match last.as_deref() {
        Some("fs") => Some("fs"),
        Some("unit") => Some("unit"),
        _ => None,
    });
    if let Some(ns) = menu_ns {
        let a = if ns == "fs" { fs_a } else { unit_a };
        let card = if ns == "fs" { c2 } else { c3 };
        let opts: Vec<FmtOpt> = if ns == "fs" {
            crate::devices::all_format_fs_options().iter().map(|(v, d)| FmtOpt {
                value: (*v).into(), label: (*v).into(), desc: (*d).into(),
            }).collect()
        } else {
            crate::devices::format_unit_options(class, &view.fs).into_iter()
                .map(|(v, l)| {
                    let desc = if v.is_empty() { "由 Windows 按卷容量自动选择".to_owned() }
                               else { format!("每簇 {v} 字节") };
                    FmtOpt { value: v, label: l, desc }
                }).collect()
        };
        let current = if ns == "fs" { &view.fs } else { &view.unit };
        actions.extend(fmt_dd_menu(d, ui, body, card, view, ns, &opts, current,
                                   ns, a, active == Some(ns)));
    }

    if view.running {
        let bar = Rect::from_min_size(
            egui::pos2(x + 2.0, body.bottom() - 8.0), egui::vec2(cw - 4.0, 3.0));
        p.rect_filled(bar, CornerRadius::same(1), t.divider);
        let now = d.ctx.input(|i| i.time) as f32;
        let sw = bar.width() * 0.24;
        let sx = bar.left() + (bar.width() - sw) * (now * 0.55).fract();
        p.rect_filled(Rect::from_min_size(egui::pos2(sx, bar.top()),
                                          egui::vec2(sw, 3.0)),
                      CornerRadius::same(1), t.accent);
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }
    actions
}

// ---------------------------------------------------------------------------
// 空间占用分析：SpaceSniffer 风格独立视窗
// ---------------------------------------------------------------------------

const SPACE_BAR_H: f32 = 56.0;
const SPACE_ZOOM_SECS: f64 = 0.40;
/// 色块小于这个尺寸时无法在窗格内展开子层级，才退化为整窗格替换。
const SPACE_MIN_ZOOM_W: f32 = 150.0;
const SPACE_MIN_ZOOM_H: f32 = 96.0;
const TILE_TEXT: Color32 = Color32::from_rgb(24, 26, 30);

/// 「空间构成」卡片的数据源。始终来自当前悬停 / 选中的色块、当前层级或
/// 实时扫描进度，绝不写死。
#[derive(Clone)]
struct SpaceDetail {
    name: String,
    path: PathBuf,
    size: u64,
    disk_size: u64,
    children: u64,
    files: u64,
    dirs: u64,
    frac: f64,
    is_dir: bool,
    /// 相对主窗格左上角的矩形，供 Enter / 双击下钻做原地展开。
    rect: Option<Rect>,
}

impl SpaceDetail {
    fn from_node(n: &crate::space::SpaceNode, total: u64) -> Self {
        SpaceDetail {
            name: n.name.clone(), path: n.path.clone(),
            size: n.size, disk_size: n.disk_size,
            children: n.children.len() as u64, files: n.files, dirs: n.dirs,
            frac: (n.size as f64 / total.max(1) as f64).min(1.0),
            is_dir: n.is_dir, rect: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZoomKind { Enter, Exit, Replace }

#[derive(Clone)]
struct SpaceAnim {
    /// 单调时钟，避免依赖子视口的帧时间推进。
    start: Instant,
    from: PathBuf,
    to: PathBuf,
    /// 相对主窗格的矩形。Enter 是要展开的色块，Exit 是要缩回去的色块。
    rect: Rect,
    kind: ZoomKind,
}

#[derive(Clone, Default)]
struct SpaceNav {
    focus: Option<PathBuf>,
    /// 每次下钻记录的 (目标, 色块矩形)，返回时用于反向动画。
    rects: Vec<(PathBuf, Rect)>,
    pending: Option<(PathBuf, Rect, ZoomKind)>,
    anim: Option<SpaceAnim>,
}

fn space_nav_key(id: u64) -> Id { Id::new(("zf-space-nav", id)) }
fn space_select_key(id: u64) -> Id { Id::new(("zf-space-sel", id)) }
fn space_depth_key(id: u64) -> Id { Id::new(("zf-space-depth", id)) }
fn space_scroll_key(id: u64) -> Id { Id::new(("zf-space-scroll", id)) }

fn space_nav(ctx: &Context, id: u64) -> SpaceNav {
    ctx.data(|m| m.get_temp(space_nav_key(id)).unwrap_or_default())
}
fn space_set_nav(ctx: &Context, id: u64, n: SpaceNav) {
    ctx.data_mut(|m| m.insert_temp(space_nav_key(id), n));
}
fn space_abs_rect(local: Rect, min: Pos2) -> Rect {
    Rect::from_min_size(egui::pos2(min.x + local.min.x, min.y + local.min.y), local.size())
}

/// 退出一层：从栈里取出当初展开该层的色块矩形，播放连贯的缩小动画。
fn space_prepare_back(nav: &mut SpaceNav, view: &crate::app::SpaceView) {
    let rect = nav.rects.iter().rposition(|(p, _)| p == &view.focus)
        .map(|i| { let r = nav.rects[i].1; nav.rects.truncate(i); r })
        .unwrap_or(Rect::ZERO);
    nav.pending = Some((PathBuf::new(), rect, ZoomKind::Exit));
}

/// 由排行 / 键盘等非色块入口下钻：没有可用的色块矩形，退化为整窗格淡入。
fn space_focus_replace(nav: &mut SpaceNav, view: &crate::app::SpaceView,
                       focus: PathBuf) -> Action {
    nav.pending = Some((focus.clone(), Rect::ZERO, ZoomKind::Replace));
    Action::SpaceFocus { path: view.path.clone(), focus }
}

pub(super) fn draw_space_window(d: &mut Draw, ctx: &Context) {
    let views = std::mem::take(&mut d.space);
    for view in views.iter() {
        let key = format!("zf-space-viewport-{}", view.instance_id);
        let name = folder_name(&view.path);
        let title = format!("{name} · 空间占用分析");
        let close = Action::CloseSpaceAnalysis { path: view.path.clone() };
        let actions = show_dialog(
            d, ctx, &key, &title,
            [crate::theme::SPACE_W, crate::theme::SPACE_H], view.pos,
            close.clone(), true,
            |d, ui, rect| draw_space_content(d, ui, rect, view, close.clone()),
        );
        for a in actions { emit(d, a); }
    }
    d.space = views;
}

/// 按文件类别配色的扁平色块（对齐 SpaceSniffer 的可读性）：文件夹是暖沙色，
/// 文件按扩展名分色，同级之间有稳定的微弱明暗差，深层略压暗。
fn tile_base(name: &str, is_dir: bool, depth: usize, dark: bool) -> Color32 {
    let ext = if is_dir { String::new() } else {
        name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
    };
    let (r, g, b): (u8, u8, u8) = if is_dir {
        (199, 152, 94)
    } else {
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" => (168, 137, 216),
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" => (216, 122, 140),
            "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" => (104, 186, 178),
            "zip" | "rar" | "7z" | "tar" | "gz" | "iso" | "cab" => (226, 170, 96),
            "doc" | "docx" | "pdf" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md"
                => (116, 166, 224),
            "rs" | "py" | "js" | "ts" | "c" | "cpp" | "h" | "java" | "go" | "json"
            | "toml" | "yml" | "yaml" | "html" | "css" => (126, 196, 140),
            "exe" | "dll" | "msi" | "sys" | "bat" | "ps1" => (146, 146, 220),
            _ => (144, 160, 184),
        }
    };
    let h = name.bytes().fold(2166136261u32, |a, b| (a ^ b as u32).wrapping_mul(16777619));
    let jitter = ((h % 15) as i32 - 7) as f32;
    let k = 1.0 - (depth as f32 * 0.055).min(0.26);
    let theme_k = if dark { 0.96 } else { 1.02 };
    let f = |c: u8| ((c as f32 + jitter) * k * theme_k).clamp(20.0, 245.0) as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

fn space_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, icon: MonoIcon, active: bool, enabled: bool,
    id: u64, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("space-btn", id, key)), Sense::click());
    let hov = anim::fade(d.ctx, ("space-btn-h", id, key),
                         resp.hovered() && enabled, anim::HOVER);
    p.rect_filled(r, CornerRadius::same(5),
                  anim::mix(t.control_bg, t.accent, if active { 0.20 } else { 0.0 }));
    p.rect_stroke(r, CornerRadius::same(5),
                  Stroke::new(1.0_f32, if active { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    if hov > 0.001 { p.rect_filled(r, CornerRadius::same(5), anim::dim(t.control_hover, hov)); }
    if label.is_empty() {
        mono_icon(d, p, icon, Rect::from_min_size(
            egui::pos2(r.center().x - 7.0, r.center().y - 7.0), egui::vec2(14.0, 14.0)),
            if enabled { t.text } else { t.text_faint });
    } else {
        mono_icon(d, p, icon, Rect::from_min_size(
            egui::pos2(r.left() + 7.0, r.center().y - 7.0), egui::vec2(14.0, 14.0)),
            if enabled { t.text_sub } else { t.text_faint });
        text(p, egui::pos2(r.left() + 25.0, r.center().y), Align2::LEFT_CENTER,
             label, 10.0, if enabled { t.text } else { t.text_faint });
    }
    enabled && dclick(d.ctx, &resp)
}

/// 输入映射：鼠标侧键、Alt+←/→、Backspace、Home、F5、1/2/3、+/-、Enter。
struct SpaceKeys {
    back: bool, forward: bool, rescan: bool, home: bool, enter: bool,
    depth: Option<usize>, depth_delta: i32,
}

fn space_keys(ctx: &Context) -> SpaceKeys {
    ctx.input(|i| {
        let alt = i.modifiers.alt;
        let ctrl = i.modifiers.ctrl;
        let kp = |k: egui::Key| i.key_pressed(k);
        let back = i.pointer.button_released(egui::PointerButton::Extra1)
            || kp(egui::Key::Backspace)
            || (alt && kp(egui::Key::ArrowLeft));
        let forward = i.pointer.button_released(egui::PointerButton::Extra2)
            || (alt && kp(egui::Key::ArrowRight));
        let depth = if kp(egui::Key::Num1) { Some(1usize) }
            else if kp(egui::Key::Num2) { Some(2usize) }
            else if kp(egui::Key::Num3) { Some(3usize) }
            else { None };
        let delta = if kp(egui::Key::Plus) || kp(egui::Key::Equals)
            || kp(egui::Key::ArrowUp) { 1 }
            else if kp(egui::Key::Minus) || kp(egui::Key::ArrowDown) { -1 }
            else { 0 };
        SpaceKeys {
            back, forward,
            rescan: kp(egui::Key::F5) || (ctrl && kp(egui::Key::R)),
            home: kp(egui::Key::Home),
            enter: kp(egui::Key::Enter),
            depth, depth_delta: delta,
        }
    })
}

/// 子视口的 Response.clicked() 未必可靠，用物理光标相对「光标所在那个 OS
/// 窗口」的局部坐标兜底。这里刻意不使用主窗口的 pointer.latest_pos()：
/// 那是主窗口坐标系，同一帧会落进另一个色块，导致多个色块同时被判定为点击。
fn space_click(ctx: &Context, r: &Response) -> bool {
    if r.clicked() { return true; }
    let phys = crate::native_drag::window_local_cursor(ctx);
    ctx.input(|i| {
        if !i.pointer.primary_released() { return false; }
        phys.is_some_and(|q| r.rect.contains(q))
    })
}

#[derive(Default)]
struct TileHits {
    hover: Option<SpaceDetail>,
    select: Option<SpaceDetail>,
    /// (下钻目标, 相对主窗格的色块矩形)
    drill: Option<(PathBuf, Rect)>,
}

/// 绘制一层 TreeMap。父色块先画、子色块嵌套在上，带页眉条与居中的
/// 名称/大小两行标签；`alpha` 供进入/退出动画做交叉淡入淡出。
#[allow(clippy::too_many_arguments)]
fn paint_tiles(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    node: &crate::space::SpaceNode, bounds: Rect, levels: usize,
    alpha: f32, interactive: bool, view: &crate::app::SpaceView,
    clip: Rect, map_min: Pos2, selected: Option<&SpaceDetail>,
) -> TileHits {
    let t = d.theme;
    let mut hits = TileHits::default();
    if alpha <= 0.001 || bounds.width() < 4.0 || bounds.height() < 4.0 { return hits; }
    let tiles = crate::space::build_tiles(node, bounds, levels + 1);
    let ip = p.with_clip_rect(clip);
    for (i, tl) in tiles.iter().enumerate() {
        let r = tl.rect;
        if r.width() < 2.0 || r.height() < 2.0 { continue; }
        let base = tile_base(&tl.name, tl.is_dir, tl.depth, t.dark);
        let resp = if interactive {
            Some(ui.interact(r, Id::new(("space-tile", view.instance_id, i)), Sense::click()))
        } else { None };
        let hovered = resp.as_ref().is_some_and(|x| x.hovered());
        let hv = anim::fade(d.ctx, ("space-tile-h", view.instance_id, i), hovered, anim::HOVER);
        let is_sel = selected.is_some_and(|s| s.path == tl.path);
        let fill = anim::mix(base, Color32::WHITE, 0.14 * hv);
        ip.rect_filled(r, CornerRadius::same(2), anim::dim(fill, alpha));
        let loud = hv.max(if is_sel { 1.0 } else { 0.0 });
        let edge = if loud > 0.001 { t.accent } else { Color32::from_rgb(28, 30, 34) };
        ip.rect_stroke(r, CornerRadius::same(2),
            Stroke::new(1.0_f32 + loud,
                anim::dim(edge, alpha * (0.72 + 0.28 * loud))),
            egui::StrokeKind::Inside);

        // 文件夹页眉条：像 SpaceSniffer 那样给嵌套层级留一条可辨认的边。
        let has_header = tl.is_dir && r.width() > 74.0 && r.height() > 44.0;
        if has_header {
            let hdr = Rect::from_min_size(r.min, egui::vec2(r.width(), 15.0));
            ip.rect_filled(hdr, CornerRadius::same(2),
                anim::dim(anim::mix(base, Color32::WHITE, 0.22), alpha));
            text(&ip, egui::pos2(hdr.left() + 5.0, hdr.center().y), Align2::LEFT_CENTER,
                 &fit(&ip, &tl.name, 9.0, r.width() - 10.0), 9.0,
                 anim::dim(TILE_TEXT, alpha));
        }
        if r.width() > 58.0 && r.height() > 30.0 {
            let cy = r.center().y + if has_header { 5.0 } else { 0.0 };
            if !has_header {
                text(&ip, egui::pos2(r.center().x, cy - 7.0), Align2::CENTER_CENTER,
                     &fit(&ip, &tl.name, 10.0, r.width() - 8.0), 10.0,
                     anim::dim(TILE_TEXT, alpha));
            }
            text(&ip, egui::pos2(r.center().x, cy + 7.0), Align2::CENTER_CENTER,
                 &fit(&ip, &crate::loader::format_size(tl.size), 9.0, r.width() - 8.0), 9.0,
                 anim::dim(anim::mix(TILE_TEXT, Color32::WHITE, 0.10), alpha));
        }
        let detail = SpaceDetail {
            name: tl.name.clone(), path: tl.path.clone(),
            size: tl.size, disk_size: tl.disk_size,
            children: tl.dirs, files: tl.files, dirs: tl.dirs,
            frac: tl.frac, is_dir: tl.is_dir,
            rect: Some(Rect::from_min_size(
                egui::pos2(r.min.x - map_min.x, r.min.y - map_min.y), r.size())),
        };
        if let Some(resp) = &resp {
            if hovered { hits.hover = Some(detail.clone()); }
            if space_click(d.ctx, resp) {
                // 子视口常常既不上报 clicked() 也不上报 double_clicked()，
                // 所以用「两次点击同一色块」作为与节奏无关的可靠判定：
                // 第一次单击选中并刷新空间构成，第二次（或系统双击）下钻。
                let dbl = resp.double_clicked()
                    || selected.is_some_and(|s| s.path == tl.path);
                if dbl && tl.is_dir && !tl.name.starts_with("其他") {
                    if let Some(lr) = detail.rect { hits.drill = Some((tl.path.clone(), lr)); }
                } else {
                    hits.select = Some(detail.clone());
                }
            }
        }
    }
    hits
}

fn draw_space_tooltip(d: &Draw, p: &Painter, main: Rect, dt: &SpaceDetail) {
    let t = d.theme;
    let pos = d.ctx.input(|q| q.pointer.hover_pos()).unwrap_or_else(|| main.center());
    let (bw, bh) = (238.0, 100.0);
    let bx = (pos.x + 14.0).min(main.right() - bw - 6.0).max(main.left() + 4.0);
    let by = (pos.y + 14.0).min(main.bottom() - bh - 6.0).max(main.top() + 4.0);
    let tr = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(bw, bh));
    p.rect_filled(tr, CornerRadius::same(7), t.chrome);
    p.rect_stroke(tr, CornerRadius::same(7), Stroke::new(1.0_f32, t.accent),
                  egui::StrokeKind::Inside);
    text(p, egui::pos2(tr.left() + 10.0, tr.top() + 15.0), Align2::LEFT_CENTER,
         &fit(p, &dt.name, 11.5, bw - 20.0), 11.5, t.text);
    hline(p, tr.left() + 10.0, tr.right() - 10.0, tr.top() + 30.0, t.divider);
    let rows = [
        ("逻辑大小", crate::loader::format_size(dt.size)),
        ("磁盘占用", crate::loader::format_size(dt.disk_size)),
        ("占比", format!("{:.1}%", dt.frac * 100.0)),
        ("文件", format!("{}", dt.files)),
    ];
    for (k, (k1, v1)) in rows.iter().enumerate() {
        let y = tr.top() + 46.0 + k as f32 * 15.0;
        text(p, egui::pos2(tr.left() + 10.0, y), Align2::LEFT_CENTER,
             k1, 9.5, t.text_sub);
        text(p, egui::pos2(tr.right() - 10.0, y), Align2::RIGHT_CENTER,
             v1, 9.5, t.text);
    }
}

fn draw_space_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    view: &crate::app::SpaceView, close: Action,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let p = ui.painter().clone();
    let p = &p;
    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);
    let title_r = Rect::from_min_size(rect.min,
        egui::vec2(rect.width(), crate::theme::PROP_TITLE_H));
    let name = folder_name(&view.path);
    actions.extend(dtitlebar(d, ui, p, title_r, "space", MonoIcon::HardDrive,
                             "空间占用分析", &name, None, close));

    let id = view.instance_id;
    let now = ui.ctx().input(|i| i.time);
    let keys = space_keys(ui.ctx());
    let depth_key = space_depth_key(id);
    let mut depth: usize = ui.ctx().data(|m| m.get_temp(depth_key).unwrap_or(2usize));
    if let Some(v) = keys.depth { depth = v; }
    else if keys.depth_delta != 0 {
        depth = (depth as i32 + keys.depth_delta).clamp(1, 3) as usize;
    }

    // --- 下钻 / 返回动画状态机 --------------------------------------------
    let mut nav = space_nav(ui.ctx(), id);
    if nav.focus.as_deref() != Some(view.focus.as_path()) {
        let from = nav.focus.clone().unwrap_or_else(|| view.focus.clone());
        let (zr, kind) = match nav.pending.take() {
            Some((_, r, ZoomKind::Enter)) if r.width() >= SPACE_MIN_ZOOM_W
                && r.height() >= SPACE_MIN_ZOOM_H => (r, ZoomKind::Enter),
            Some((_, r, ZoomKind::Exit)) if r.width() >= SPACE_MIN_ZOOM_W
                && r.height() >= SPACE_MIN_ZOOM_H => (r, ZoomKind::Exit),
            _ => (Rect::ZERO, ZoomKind::Replace),
        };
        if kind == ZoomKind::Replace { nav.rects.clear(); }
        nav.anim = Some(SpaceAnim {
            start: Instant::now(), from, to: view.focus.clone(), rect: zr, kind,
        });
        nav.focus = Some(view.focus.clone());
        ui.ctx().data_mut(|m| m.insert_temp(space_select_key(id), None::<SpaceDetail>));
    }
    let raw_p = nav.anim.as_ref()
        .map(|a| (a.start.elapsed().as_secs_f64() / SPACE_ZOOM_SECS).clamp(0.0, 1.0) as f32)
        .unwrap_or(1.0);
    let eased = anim::ease_in_out(raw_p);
    let anim_snapshot = nav.anim.clone();
    if raw_p >= 1.0 { nav.anim = None; }

    // --- 工具条 ------------------------------------------------------------
    let bar = Rect::from_min_size(egui::pos2(rect.left(), title_r.bottom()),
                                  egui::vec2(rect.width(), SPACE_BAR_H));
    p.rect_filled(bar, CornerRadius::ZERO, t.chrome);
    hline(p, bar.left(), bar.right(), bar.bottom() - 0.5, t.border);
    // 工具条空白处也能拖动窗口（标题栏之外给一个更大的抓取区）。
    let drag_key = egui::util::hash(ui.ctx().viewport_id()) ^ 0x5A5A_5A5A;
    let chrome_drag = ui.interact(
        Rect::from_min_max(egui::pos2(bar.left(), bar.top()),
                           egui::pos2(bar.right() - WINBTN_W, bar.bottom())),
        Id::new(("space-chrome-drag", id)), Sense::click_and_drag());
    // 注册在按钮之前，避免抢走按钮的点击。
    let by = bar.top() + 8.0;
    let mut x = bar.left() + 14.0;
    let next_btn = |x: &mut f32, w: f32| -> Rect {
        let r = Rect::from_min_size(egui::pos2(*x, by), egui::vec2(w, 30.0));
        *x += w + 8.0;
        r
    };
    // 同一帧里按钮与快捷键可能同时命中，用标志位保证每种动作只派发一次。
    let mut fired = [false; 4];       // back / forward / home / rescan
    if space_button(d, ui, p, next_btn(&mut x, 88.0), "返回上级",
                    MonoIcon::ArrowLeft, false, view.can_back, id, "back") {
        space_prepare_back(&mut nav, view);
        actions.push(Action::SpaceBack { path: view.path.clone() });
        fired[0] = true;
    }
    if space_button(d, ui, p, next_btn(&mut x, 34.0), "",
                    MonoIcon::ArrowRight, false, view.can_forward, id, "fwd") {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceForward { path: view.path.clone() });
        fired[1] = true;
    }
    if space_button(d, ui, p, next_btn(&mut x, 34.0), "",
                    MonoIcon::Navigation, false, view.focus != view.path, id, "home") {
        actions.push(space_focus_replace(&mut nav, view, view.path.clone()));
        fired[2] = true;
    }
    if space_button(d, ui, p, next_btn(&mut x, 94.0), "重新扫描",
                    MonoIcon::Refresh, false, true, id, "rescan") {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceRescan { path: view.path.clone() });
        fired[3] = true;
    }
    x += 4.0;
    for i in 1..=3usize {
        if space_button(d, ui, p, next_btn(&mut x, 44.0), &format!("{i} 层"),
                        MonoIcon::Grid, depth == i, true, id, &format!("depth{i}")) {
            depth = i;
        }
    }
    ui.ctx().data_mut(|m| m.insert_temp(depth_key, depth));
    // 工具条空白区也是抓取区；按钮只响应 click，拖动手势归这个区域。
    if chrome_drag.dragged() {
        crate::native_drag::dialog_drag_step(drag_key);
    } else {
        crate::native_drag::dialog_drag_end(drag_key);
    }

    let crumb_l = x + 8.0;
    let crumb_r = bar.right() - 166.0;
    if crumb_r > crumb_l + 56.0 {
        let cr = Rect::from_min_size(egui::pos2(crumb_l, by + 1.0),
                                     egui::vec2(crumb_r - crumb_l, 28.0));
        p.rect_filled(cr, CornerRadius::same(6), t.control_bg);
        p.rect_stroke(cr, CornerRadius::same(6),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        text(p, egui::pos2(cr.left() + 9.0, cr.center().y), Align2::LEFT_CENTER,
             &fit(p, &crate::app::display_path(&view.focus), 10.5, cr.width() - 18.0),
             10.5, t.text);
    }
    let total_s = view.root.as_ref()
        .map(|r| crate::loader::format_size(r.size)).unwrap_or_else(|| "扫描中".into());
    text(p, egui::pos2(bar.right() - 14.0, by + 9.0), Align2::RIGHT_CENTER,
         &format!("合计 {total_s}"), 10.5, t.accent);
    text(p, egui::pos2(bar.right() - 14.0, by + 23.0), Align2::RIGHT_CENTER,
         if view.progress.done { "扫描完成" } else { "扫描中" }, 9.0, t.text_sub);
    // 刚扫完那一瞬不显示「缓存于 0 秒前」；只有真正复用旧结果时才提示。
    let cached = view.cached_secs.filter(|s| *s > 2.0 && view.progress.done);
    let hint_w = bar.width() - 28.0 - if cached.is_some() { 210.0 } else { 0.0 };
    text(p, egui::pos2(bar.left() + 14.0, bar.bottom() - 8.0), Align2::LEFT_CENTER,
         &fit(p, "单击看构成 · 双击/再点下钻 · X1/X2 · Alt+←/→ · Home 回根 · F5 重扫 · 1/2/3 层级 · ± 层级 · Enter 下钻",
              9.0, hint_w), 9.0, t.text_faint);
    if let Some(secs) = cached {
        let age = if secs < 60.0 { format!("{secs:.0} 秒前") }
                  else { format!("{:.0} 分钟前", secs / 60.0) };
        text(p, egui::pos2(bar.right() - 14.0, bar.bottom() - 8.0), Align2::RIGHT_CENTER,
             &format!("缓存于 {age} · 重新扫描可刷新"), 9.0, t.text_faint);
    }

    // 键盘 / 鼠标侧键：与工具条等价，但只在窗口内容绘制时消费一次。
    if keys.back && view.can_back && !fired[0] {
        space_prepare_back(&mut nav, view);
        actions.push(Action::SpaceBack { path: view.path.clone() });
    }
    if keys.forward && view.can_forward && !fired[1] {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceForward { path: view.path.clone() });
    }
    if keys.home && view.focus != view.path && !fired[2] {
        actions.push(space_focus_replace(&mut nav, view, view.path.clone()));
    }
    if keys.rescan && !fired[3] {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceRescan { path: view.path.clone() });
    }

    // --- 主区 / 侧栏 -------------------------------------------------------
    let pad = 14.0;
    let side_w = 292.0;
    let foot = Rect::from_min_size(
        egui::pos2(rect.left(), rect.bottom() - 32.0), egui::vec2(rect.width(), 32.0));
    let main = Rect::from_min_max(
        egui::pos2(rect.left() + pad, bar.bottom() + pad),
        egui::pos2(rect.right() - pad - side_w - 10.0, foot.top() - 10.0));
    let side = Rect::from_min_max(
        egui::pos2(rect.right() - pad - side_w, bar.bottom() + pad),
        egui::pos2(rect.right() - pad, foot.top() - 10.0));
    p.rect_filled(main, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(main, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let map_r = main.shrink(5.0);
    let map_min = map_r.min;

    if view.root.is_none() {
        // 扫描中：环形指示 + 实时计数，右侧栏同时展示实时统计而不是空白。
        let c = main.center();
        let radius = 30.0_f32;
        for k in 0..28 {
            let a = (k as f32 / 28.0) * std::f32::consts::TAU;
            let phase = ((now as f32 * 0.9) + k as f32 / 28.0).fract();
            let col = anim::dim(t.accent, 0.18 + 0.82 * (1.0 - phase));
            p.circle_filled(egui::pos2(c.x + a.cos() * radius, c.y - 16.0 + a.sin() * radius),
                            2.4, col);
        }
        mono_icon(d, p, MonoIcon::HardDrive,
            Rect::from_min_size(egui::pos2(c.x - 11.0, c.y - 27.0), egui::vec2(22.0, 22.0)),
            t.accent);
        text(p, egui::pos2(c.x, c.y + 44.0), Align2::CENTER_CENTER,
             if view.error.is_some() { "扫描未完成" } else { "正在扫描磁盘占用…" },
             13.0, t.text);
        text(p, egui::pos2(c.x, c.y + 66.0), Align2::CENTER_CENTER,
             &format!("已读取 {} 项 · {}", view.progress.entries,
                      crate::loader::format_size(view.progress.bytes)),
             10.5, t.text_sub);
        let pr = Rect::from_min_size(egui::pos2(c.x - 150.0, c.y + 84.0),
                                     egui::vec2(300.0, 5.0));
        p.rect_filled(pr, CornerRadius::same(2), t.divider);
        let sweep = (now as f32 * 0.4).fract();
        p.rect_filled(Rect::from_min_size(
            egui::pos2(pr.left() + (pr.width() - 90.0) * sweep, pr.top()),
            egui::vec2(90.0, 5.0)), CornerRadius::same(2), t.accent);
        text(p, egui::pos2(c.x, c.y + 104.0), Align2::CENTER_CENTER,
             &fit(p, &view.progress.current, 9.0, main.width() - 60.0),
             9.0, t.text_faint);
        if let Some(e) = &view.error {
            text(p, egui::pos2(c.x, c.y + 126.0), Align2::CENTER_CENTER, e, 10.5, t.danger);
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        draw_space_sidebar(d, ui, p, side, view, None, None, t, &mut nav, &mut actions);
    } else if let Some(root) = &view.root {
        let focus_node = root.find(&view.focus).unwrap_or(&**root);
        let selected: Option<SpaceDetail> =
            ui.ctx().data(|m| m.get_temp(space_select_key(id)));
        let mut hits = TileHits::default();
        match &anim_snapshot {
            Some(a) => {
                let old = root.find(&a.from);
                match a.kind {
                    ZoomKind::Enter => {
                        if let Some(on) = old {
                            paint_tiles(d, ui, p, on, map_r, depth, 1.0 - eased,
                                        false, view, map_r, map_min, None);
                        }
                        // 色块在窗格内部放大，子层级随矩形一起展开；
                        // 只有矩形太小时才会在状态机里退化成 Replace。
                        let target = anim::lerp_rect(
                            space_abs_rect(a.rect, map_min), map_r, eased);
                        paint_tiles(d, ui, p, focus_node, target, depth, eased,
                                    false, view, target, map_min, None);
                        p.rect_stroke(target, CornerRadius::ZERO,
                            Stroke::new(1.4_f32, anim::dim(t.accent, eased * 0.85)),
                            egui::StrokeKind::Inside);
                    }
                    ZoomKind::Exit => {
                        paint_tiles(d, ui, p, focus_node, map_r, depth, eased,
                                    false, view, map_r, map_min, None);
                        let child = anim::lerp_rect(
                            map_r, space_abs_rect(a.rect, map_min), eased);
                        if let Some(on) = old {
                            paint_tiles(d, ui, p, on, child, depth, 1.0 - eased,
                                        false, view, child, map_min, None);
                        }
                        p.rect_stroke(child, CornerRadius::ZERO,
                            Stroke::new(1.4_f32, anim::dim(t.accent, (1.0 - eased) * 0.85)),
                            egui::StrokeKind::Inside);
                    }
                    ZoomKind::Replace => {
                        if let Some(on) = old {
                            paint_tiles(d, ui, p, on, map_r, depth, 1.0 - eased,
                                        false, view, map_r, map_min, None);
                        }
                        paint_tiles(d, ui, p, focus_node, map_r, depth, eased,
                                    false, view, map_r, map_min, None);
                    }
                }
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
            None => {
                hits = paint_tiles(d, ui, p, focus_node, map_r, depth, 1.0,
                                   true, view, map_r, map_min, selected.as_ref());
            }
        }
        if let Some(dt) = &hits.hover { draw_space_tooltip(d, p, main, dt); }
        if let Some(dt) = &hits.select {
            ui.ctx().data_mut(|m| m.insert_temp(space_select_key(id), dt.clone()));
        }
        if let Some((focus, lr)) = hits.drill {
            nav.pending = Some((focus.clone(), lr, ZoomKind::Enter));
            nav.rects.push((focus.clone(), lr));
            if nav.rects.len() > 64 { nav.rects.remove(0); }
            actions.push(Action::SpaceFocus { path: view.path.clone(), focus });
        }
        if keys.enter {
            let target = hits.hover.as_ref().or(selected.as_ref())
                .filter(|dt| dt.is_dir && !dt.name.starts_with("其他")).cloned();
            if let Some(dt) = target {
                let lr = dt.rect.filter(|r| r.width() >= SPACE_MIN_ZOOM_W
                    && r.height() >= SPACE_MIN_ZOOM_H);
                nav.pending = Some((dt.path.clone(), lr.unwrap_or(Rect::ZERO),
                    if lr.is_some() { ZoomKind::Enter } else { ZoomKind::Replace }));
                if let Some(r) = lr { nav.rects.push((dt.path.clone(), r)); }
                actions.push(Action::SpaceFocus { path: view.path.clone(), focus: dt.path });
            }
        }
        let fallback = SpaceDetail::from_node(focus_node, root.size.max(1));
        let shown = hits.hover.clone().or_else(|| selected.clone()).unwrap_or(fallback);
        draw_space_sidebar(d, ui, p, side, view, Some(focus_node),
                           Some(&shown), t, &mut nav, &mut actions);
    }

    // --- 状态栏 ------------------------------------------------------------
    p.rect_filled(foot, CornerRadius::ZERO, t.chrome);
    hline(p, foot.left(), foot.right(), foot.top() + 0.5, t.border);
    let (files, dirs, disk, size) = view.root.as_ref()
        .map(|r| (r.files, r.dirs, r.disk_size, r.size))
        .unwrap_or((0, 0, 0, 0));
    let slack = disk.saturating_sub(size);
    text(p, egui::pos2(foot.left() + 16.0, foot.center().y), Align2::LEFT_CENTER,
         &format!("{} 个文件 · {} 个文件夹 · 簇开销 {}", files, dirs,
                  crate::loader::format_size(slack)), 9.5, t.text_sub);
    let note = if view.progress.truncated { " · 已达扫描上限，结果按已读取部分统计" } else { "" };
    text(p, egui::pos2(foot.right() - 16.0, foot.center().y), Align2::RIGHT_CENTER,
         &format!("{}{note}", if view.progress.done { "扫描完成" } else { "扫描中" }),
         9.5, if view.progress.done { t.accent } else { t.text_faint });

    space_set_nav(ui.ctx(), id, nav);
    actions
}

fn draw_space_sidebar(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &crate::app::SpaceView, focus: Option<&crate::space::SpaceNode>,
    detail: Option<&SpaceDetail>, t: Theme,
    nav: &mut SpaceNav, actions: &mut Vec<Action>,
) {
    let head = Rect::from_min_size(r.min, egui::vec2(r.width(), 34.0));
    p.rect_filled(head, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(head, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    text(p, egui::pos2(head.left() + 12.0, head.center().y), Align2::LEFT_CENTER,
         if focus.is_some() { "占用排行 · 清理参考" } else { "扫描进度" }, 11.5, t.text);
    // 表头始终是当前层级的合计，不随悬停色块跳动；实时数据放在下方卡片。
    let head_val = focus.map(|f| crate::loader::format_size(f.size))
        .unwrap_or_else(|| format!("{} 项", view.progress.entries));
    text(p, egui::pos2(head.right() - 12.0, head.center().y), Align2::RIGHT_CENTER,
         &head_val, 10.0, t.accent);

    let list = Rect::from_min_max(
        egui::pos2(r.left(), head.bottom() + 8.0),
        egui::pos2(r.right(), r.top() + 306.0));
    p.rect_filled(list, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(list, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let ip = p.with_clip_rect(list);
    let row_h = 34.0;
    let max_rows = ((list.height() - 16.0) / row_h).floor() as usize;
    let ranks = focus.map(|f| crate::space::largest(f, 24)).unwrap_or_default();
    let scroll_key = space_scroll_key(view.instance_id);
    let wheel = ui.ctx().input(|i| {
        let over = i.pointer.hover_pos().is_some_and(|q| list.contains(q));
        if over { i.smooth_scroll_delta.y } else { 0.0 }
    });
    let mut scroll: f32 = ui.ctx().data(|m| m.get_temp(scroll_key).unwrap_or(0.0));
    if wheel.abs() > 0.1 { scroll = (scroll + wheel / row_h * 0.35).max(0.0); }
    let max_scroll = ranks.len().saturating_sub(max_rows) as f32;
    scroll = scroll.min(max_scroll);
    ui.ctx().data_mut(|m| m.insert_temp(scroll_key, scroll));
    let start = scroll.floor() as usize;
    let max = ranks.first().map(|e| e.size).unwrap_or(1).max(1);
    for (k, e) in ranks.iter().skip(start).take(max_rows).enumerate() {
        let row = Rect::from_min_size(
            egui::pos2(list.left() + 8.0, list.top() + 8.0 + k as f32 * row_h),
            egui::vec2(list.width() - 16.0, row_h - 2.0));
        let resp = ui.interact(row, Id::new(("space-rank", view.instance_id, k)),
                               Sense::click());
        let hov = anim::fade(d.ctx, ("space-rank-h", view.instance_id, k),
                             resp.hovered(), anim::HOVER);
        if hov > 0.001 {
            ip.rect_filled(row, CornerRadius::same(4), anim::dim(t.control_hover, hov));
        }
        mono_icon(d, &ip, if e.is_dir { MonoIcon::FolderOpen } else { MonoIcon::Document },
            Rect::from_min_size(egui::pos2(row.left() + 4.0, row.top() + 5.0),
                                egui::vec2(14.0, 14.0)), t.accent);
        text(&ip, egui::pos2(row.left() + 24.0, row.top() + 10.0), Align2::LEFT_CENTER,
             &fit(&ip, &e.name, 10.0, row.width() - 100.0), 10.0, t.text);
        text(&ip, egui::pos2(row.right() - 4.0, row.top() + 10.0), Align2::RIGHT_CENTER,
             &crate::loader::format_size(e.size), 9.5, t.text_sub);
        let bar = Rect::from_min_size(
            egui::pos2(row.left() + 24.0, row.top() + 24.0),
            egui::vec2(row.width() - 28.0, 3.0));
        ip.rect_filled(bar, CornerRadius::same(1), t.divider);
        let w = bar.width() * (e.size as f32 / max as f32).clamp(0.02, 1.0);
        let bar_col = tile_base(&e.name, e.is_dir, 0, t.dark);
        ip.rect_filled(Rect::from_min_size(bar.min, egui::vec2(w, 3.0)),
                       CornerRadius::same(1), bar_col);
        if dclick(d.ctx, &resp) {
            if e.is_dir {
                actions.push(space_focus_replace(nav, view, e.path.clone()));
            } else {
                actions.push(Action::SpaceReveal { path: e.path.clone() });
            }
        }
    }
    if ranks.is_empty() {
        text(&ip, list.center(), Align2::CENTER_CENTER,
             if focus.is_some() { "该目录下没有可统计的文件" } else { "正在建立大小树…" },
             10.0, t.text_faint);
    }
    if max_scroll > 0.0 {
        let track = Rect::from_min_size(
            egui::pos2(list.right() - 5.0, list.top() + 4.0),
            egui::vec2(3.0, list.height() - 8.0));
        ip.rect_filled(track, CornerRadius::same(1), t.divider);
        let thumb_h = (track.height() * max_rows as f32 / ranks.len() as f32).max(20.0);
        let ty = track.top() + (track.height() - thumb_h) * (scroll / max_scroll);
        ip.rect_filled(Rect::from_min_size(egui::pos2(track.left(), ty),
                                           egui::vec2(3.0, thumb_h)),
                       CornerRadius::same(1), anim::dim(t.accent, 0.55));
    }

    // 详情卡片：数据来自悬停 / 选中色块，扫描中则来自实时进度。
    let card = Rect::from_min_max(
        egui::pos2(r.left(), list.bottom() + 10.0), egui::pos2(r.right(), r.bottom()));
    p.rect_filled(card, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(card, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let title = detail.map(|x| x.name.clone()).unwrap_or_else(|| "实时统计".into());
    text(p, egui::pos2(card.left() + 12.0, card.top() + 18.0), Align2::LEFT_CENTER,
         "空间构成", 11.5, t.text);
    text(p, egui::pos2(card.right() - 12.0, card.top() + 18.0), Align2::RIGHT_CENTER,
         &fit(p, &title, 10.0, card.width() * 0.56), 10.0, t.accent);
    hline(p, card.left() + 12.0, card.right() - 12.0, card.top() + 34.0, t.divider);
    let entries: Vec<(String, String)> = if let Some(dt) = detail {
        vec![
            ("逻辑数据".into(), crate::loader::format_size(dt.size)),
            ("实际占用".into(), crate::loader::format_size(dt.disk_size)),
            ("簇开销（可整理）".into(),
                crate::loader::format_size(dt.disk_size.saturating_sub(dt.size))),
            ("子项 / 文件".into(), format!("{} / {}", dt.children, dt.files)),
            ("占当前层".into(), format!("{:.1}%", dt.frac * 100.0)),
            ("类型".into(), if dt.is_dir { "文件夹".into() } else { "文件".into() }),
        ]
    } else {
        vec![
            ("已读取项目".into(), format!("{} 项", view.progress.entries)),
            ("逻辑数据".into(), crate::loader::format_size(view.progress.bytes)),
            ("当前位置".into(), view.progress.current.clone()),
            ("状态".into(), if view.progress.done { "扫描完成".into() } else { "正在扫描".into() }),
        ]
    };
    for (i, (k, v)) in entries.iter().enumerate() {
        let y = card.top() + 52.0 + i as f32 * 22.0;
        text(p, egui::pos2(card.left() + 12.0, y), Align2::LEFT_CENTER,
             k, 10.0, t.text_sub);
        text(p, egui::pos2(card.right() - 12.0, y), Align2::RIGHT_CENTER,
             &fit(p, v, 10.0, card.width() * 0.55), 10.0,
             if i == 2 { t.accent } else { t.text });
    }
    let open = Rect::from_min_size(
        egui::pos2(card.left() + 12.0, card.bottom() - 42.0),
        egui::vec2(card.width() - 24.0, 30.0));
    let reveal_path = detail.map(|x| x.path.clone()).unwrap_or_else(|| view.focus.clone());
    if space_button(d, ui, p, open, "在资源管理器中显示", MonoIcon::FolderOpen,
                    false, true, view.instance_id, "reveal") {
        actions.push(Action::SpaceReveal { path: reveal_path });
    }
}


#[cfg(test)]
mod permission_palette_tests {
    use super::*;

    #[test]
    fn every_icacls_label_maps_to_its_card_code() {
        assert_eq!(perm_code("完全控制"), "F");
        assert_eq!(perm_code("修改"), "M");
        assert_eq!(perm_code("读取和执行"), "RX");
        assert_eq!(perm_code("写入"), "W");
        assert_eq!(perm_code("常规读取/执行"), "RX");
        assert_eq!(perm_code("特殊权限"), "");
    }

    #[test]
    fn table_chip_matches_card_colour_for_both_label_and_code() {
        for (label, code, rgb) in PERM_PALETTE.iter() {
            let want = Color32::from_rgb(rgb.0, rgb.1, rgb.2);
            assert_eq!(perm_color(label), want);
            assert_eq!(perm_color(code), want);
            assert_eq!(perm_color(perm_code(label)), want);
        }
    }
}

#[cfg(test)]
mod ops_window_tests {
    use super::*;

    /// 真实字体度量：裸 Painter 的文字宽度恒为 0，布局断言就失去意义了。
    /// 与 `settings_layout_tests` 走同一条路径（先装项目字体、再跑一帧）。
    fn legend_painter() -> Painter {
        let ctx = Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        Painter::new(ctx, egui::LayerId::background(),
                     Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(2000.0, 1000.0)))
    }

    #[test]
    fn eta_is_human_readable() {
        assert_eq!(fmt_eta(0.4), "即将完成");
        assert_eq!(fmt_eta(12.0), "剩余 12 秒");
        assert_eq!(fmt_eta(150.0), "剩余 2 分钟");
        assert_eq!(fmt_eta(7200.0), "剩余 2.0 小时");
        assert_eq!(fmt_eta(f32::NAN), "正在计算");
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn one_compact_window_size_pinned_to_the_block_rhythm() {
        // 只剩一个视图，两个高度常量必须一致，且总高比旧的 408 更紧凑。
        assert_eq!(OP_H_BAR, crate::theme::OP_H_SPEED);
        assert!(crate::theme::OP_H_SPEED >= 348.0, "紧凑但不能挤掉统计卡与曲线卡");
        assert!(OP_H_BAR < 408.0, "新窗口必须比旧窗口矮");
        // 固定节奏零冗余：内容区下端正好落在页脚上沿，不多不少。
        assert_eq!(OP_TITLE_H + OP_PAD_TOP + OP_BLOCKS.iter().sum::<f32>() + OP_FOOT_H,
                   OP_H_BAR);
        assert_eq!(op_content_bottom(), OP_H_BAR - OP_FOOT_H);
        assert_eq!(OP_BLOCKS.len(), 4, "概要/状态/统计/曲线，进度条块已删除");
        assert_eq!(OP_BLOCKS[3], op_chart_height() + OP_CHART_GAP);
        assert!(op_chart_height() > 96.0, "曲线卡要放得下图例与悬停浮层");
        assert!(OP_W < crate::theme::OPS_W, "新窗口必须比旧窗口窄");
    }

    #[test]
    fn legend_follows_the_configured_series_not_a_hard_coded_list() {
        let cfg = opchart::OpChartCfg::default();
        let legend = op_legend(&cfg);
        // 默认只看三条：图例集合就是配置里启用的那些序列，顺序按 Series::ALL。
        assert_eq!(legend.len(), cfg.active_count());
        assert_eq!(legend.len(), 3);
        for (i, s) in legend.iter().enumerate() {
            assert!(cfg.on(*s));
            assert_eq!(*s, opchart::Series::ALL[s.index()]);
            assert!(legend[..i].iter().all(|p| *p != *s), "图例不允许重复序列");
        }
        // 关掉全部 / 打开全部的极值也要跟着走，图例不能写死一份清单。
        let none = opchart::OpChartCfg { active: 0, colors: cfg.colors };
        assert!(op_legend(&none).is_empty());
        let all = opchart::OpChartCfg { active: 0xFF, colors: cfg.colors };
        assert_eq!(op_legend(&all).len(), opchart::Series::ALL.len());
    }

    #[test]
    fn curve_scale_gives_headroom_and_never_divides_by_zero() {
        assert!((op_norm_max(100.0) - 110.0).abs() < 0.001);
        assert_eq!(op_norm_max(0.0), 1.0, "峰值为 0 时按 1.0 兜底");
        assert_eq!(op_norm_max(f32::NAN), 1.0);
        assert_eq!(op_norm_max(-5.0), 1.0);
    }

    #[test]
    fn speed_series_reads_in_the_task_unit() {
        // 条目型任务（删除 / 新建 / 回收站）的速度是「项/s」，不能写成 B/s。
        assert_eq!(op_value_text(opchart::Series::Speed, OpUnit::Items, 150.0),
                   "150 项/s");
        assert_eq!(op_value_text(opchart::Series::Speed, OpUnit::Bytes, 4096.0),
                   opchart::fmt_value(opchart::Unit::Bytes, 4096.0));
        // 其余序列的量纲由 opchart 定义，不跟着任务单位走。
        assert_eq!(op_value_text(opchart::Series::Cpu, OpUnit::Items, 42.0),
                   opchart::fmt_value(opchart::Unit::Percent, 42.0));
        assert!(op_value_text(opchart::Series::DiskRead, OpUnit::Items, 1024.0)
                    .ends_with("/s"));
        assert!(op_value_text(opchart::Series::Ops, OpUnit::Bytes, 12.0)
                    .ends_with("项/s"));
    }

    #[test]
    fn legend_shows_the_peak_not_the_live_reading() {
        // 末端读数（20）与峰值（150）不同：图例必须报峰值，瞬时值留给统计卡。
        let cur = OpCurves {
            legend: vec![opchart::Series::Speed],
            trace: opchart::Trace::default(),
            peaks: vec![150.0],
            unit: OpUnit::Items,
            frac: 0.5,
            speed: 20.0,
        };
        assert_eq!(cur.speed, 20.0);
        assert_eq!(cur.legend_text(0, true), "150 项/s", "图例读峰值而不是瞬时值");
        // 暂停 / 取消 / 完成：峰值是单调统计量，停下依然有效，不能跟着瞬时
        // 读数一起消失——否则任务一结束全程峰值就再也看不到了。
        assert_eq!(cur.legend_text(0, false), "150 项/s（峰值）");
    }

    #[test]
    fn legend_never_creeps_into_the_title_at_worst_case_widths() {
        // 用真实字体度量（与 settings_layout_tests 同一条路径），不是估值。
        let p = legend_painter();
        let card = Rect::from_min_size(egui::pos2(0.0, 0.0),
                                       egui::vec2(OP_W, op_chart_height()));
        let title_w = width(&p, "全程曲线", 10.5);
        let title_right = card.left() + 12.0 + title_w;
        // 6 条全开 + 各种量纲下的最大宽度读数。
        let rows: Vec<(&str, String)> = opchart::Series::ALL.iter().map(|s| {
            (s.label(), match s.unit() {
                opchart::Unit::Bytes => "999.9 GB/s".to_owned(),
                opchart::Unit::Count => "999.9 万项/s".to_owned(),
                opchart::Unit::Percent => "100%（峰值）".to_owned(),
            })
        }).collect();
        let refs: Vec<(&str, &str)> = rows.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let lay = op_legend_layout(card, title_w, &refs, |s, size| width(&p, s, size));
        // 名称级、色点+读数级都装不下 6 条最宽的读数，必须再退到只画色点。
        assert_eq!(lay.mode, OpLegendMode::Dots,
                   "最宽读数下必须退化到色点级");
        assert_eq!(lay.xs.len(), 6, "色点级能放下 6 条，不该折叠");
        assert_eq!(lay.folded, 0);
        let left = lay.xs.first().copied().unwrap_or(f32::MAX);
        assert!(left >= lay.left_lim - 0.01,
                "图例左端 {left} 侵入了标题右边界 {}", lay.left_lim);
        assert!(left >= title_right, "图例必须整体落在标题右侧");
        assert_eq!(lay.left_lim, title_right + 8.0);

        // 极窄卡片：连色点都放不下时折叠出「⋯N」，但仍不越过硬下界。
        let narrow = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(150.0, 114.0));
        let lay2 = op_legend_layout(narrow, title_w, &refs, |s, size| width(&p, s, size));
        assert_eq!(lay2.mode, OpLegendMode::Dots);
        assert!(lay2.folded > 0, "放不下的尾部要折叠");
        assert_eq!(lay2.xs.len() + lay2.folded, 6);
        assert!(lay2.xs.first().copied().unwrap_or(f32::MAX) >= lay2.left_lim - 0.01);
        let tail = lay2.xs.last().copied().unwrap_or(0.0) + OP_LEGEND_DOT_W
                   + OP_LEGEND_FOLD_W;
        assert!(tail <= narrow.right() - 12.0 + 0.01, "折叠标记不能越出卡片");
    }

    #[test]
    fn curve_colour_never_snaps_when_the_palette_changes() {
        let ctx = Context::default();
        let mut cfg = opchart::OpChartCfg::default();
        let speed = opchart::Series::Speed;
        let before = op_series_color(&ctx, &cfg, 11, speed);
        assert_eq!(before, cfg.color(speed), "首帧直接落目标色");
        // 设置页换了一个槽位：换色的那一帧必须还是旧色（过渡起点），不能瞬变。
        cfg.colors[speed.index()] = 5;
        assert_ne!(cfg.color(speed), before);
        assert_eq!(op_series_color(&ctx, &cfg, 11, speed), before,
                   "配色改变的首帧必须仍返回旧色");
    }

    #[test]
    fn sample_rates_are_continuous_and_reset_on_pause() {
        let mut st = OpSampleState::default();
        // 首帧只对齐真值，没有速率。
        let (rate, ops, frac) = st.advance(1.0, 100, 200, 0, true);
        assert_eq!(rate, 0.0);
        assert_eq!(ops, 0.0);
        assert!((frac - 0.5).abs() < 1e-6);
        // 比例是连续量：真值不动时不会瞬间跳到别处，且始终在 0..1 内。
        let (_, _, frac) = st.advance(1.1, 100, 200, 0, true);
        assert!(frac >= 0.5 && frac <= 1.0);
        // 真值前进：位置跟着走，比例增加。
        let (_, _, frac2) = st.advance(1.6, 150, 200, 3, true);
        assert!(frac2 > 0.5, "真值前进后比例必须增加，实际 {frac2}");
        // 暂停：速率清零，位置直接对齐真值。
        let (rate, ops, frac) = st.advance(1.7, 150, 200, 3, false);
        assert_eq!(rate, 0.0);
        assert_eq!(ops, 0.0);
        assert!((frac - 0.75).abs() < 1e-6);
    }

    #[test]
    fn item_jobs_are_formatted_as_items_not_bytes() {
        assert_eq!(fmt_amount(120, OpUnit::Items), "120 项");
        assert_eq!(fmt_amount(352, OpUnit::Items), "352 项");
        assert_eq!(fmt_rate(66.0, OpUnit::Items), "66 项/s");
        // 字节型任务仍走文件大小格式，不能把两者混用。
        assert!(fmt_amount(4096, OpUnit::Bytes).contains("K"));
        assert!(fmt_rate(4096.0, OpUnit::Bytes).ends_with("/s"));
        // 统计卡与曲线图例必须用同一套数字写法，不能各写一份阈值。
        assert_eq!(fmt_rate(4096.0, OpUnit::Bytes),
                   opchart::fmt_value(opchart::Unit::Bytes, 4096.0));
        assert_eq!(fmt_rate(9000.0, OpUnit::Items),
                   opchart::fmt_value(opchart::Unit::Count, 9000.0));
    }

    #[test]
    fn eta_text_stops_saying_calculating() {
        assert_eq!(op_eta(0.5, 232.0, 0.0, false, false, false), "正在计算");
        assert_eq!(op_eta(3.0, 232.0, 0.0, false, false, false), "等待中");
        assert_eq!(op_eta(3.0, 232.0, 12.0, false, false, false), "剩余 19 秒");
        assert_eq!(op_eta(3.0, 0.0, 12.0, false, true, false), "已暂停");
        assert_eq!(op_eta(3.0, 0.0, 12.0, false, false, true), "正在停止");
        assert_eq!(op_eta(3.0, 0.0, 12.0, true, false, true), "已取消");
        assert_eq!(op_eta(3.0, 0.0, 12.0, true, false, false), "已完成");
        assert_eq!(fmt_eta_short(19.3), "19 秒");
    }

    #[test]
    fn failed_operations_never_claim_completion() {
        assert!(op_failed(Some("拒绝访问"), false));
        assert!(!op_failed(Some("__ZENFILE_CANCELLED__"), true));
        assert!(!op_failed(None, false));
        assert_eq!(op_heading("新建", false, true, Some("拒绝访问")), "新建失败");
        assert_eq!(op_status(Some("拒绝访问"), false, false, true, false), "操作失败");
        assert_eq!(op_heading("复制", true, true, Some("拒绝访问")), "已取消");
        assert_eq!(op_status(Some("拒绝访问"), true, false, true, false), "已取消，已处理的部分不会回滚");
        assert_eq!(op_heading("复制", false, true, None), "复制完成");
        assert_eq!(op_status(None, false, false, true, false), "已完成");
    }

    // 「暂停不产点 / 无进度不推进」的采样语义已由 opchart::record 自身的
    // 单测覆盖，这里不再复制一份实现细节。

    #[test]
    fn content_blocks_never_overlap_the_footer() {
        let footer_top = OP_H_BAR - OP_FOOT_H;
        assert!(op_content_bottom() <= footer_top,
                "content ends at {}, footer starts at {}", op_content_bottom(), footer_top);
        assert!(crate::theme::OP_H_SPEED - OP_FOOT_H >= op_content_bottom());
        // 最后一个块不含进度条：曲线卡吃掉「去掉页脚后」的全部剩余高度。
        assert_eq!(OP_BLOCKS.len(), 4);
    }

    /// 回收站操作复用复制/移动那张进度卡片，动词必须正确映射。
    #[test]
    fn recycle_jobs_share_the_transfer_window_verbs() {
        assert_eq!(op_verb(OpKind::RecyclePurge).0, "删除");
        assert_eq!(op_verb(OpKind::RecycleEmpty).0, "删除");
        assert_eq!(op_verb(OpKind::RecycleRestore).0, "还原");
        assert_eq!(op_verb(OpKind::Copy).0, "复制");
        assert_eq!(op_verb(OpKind::Download).0, "下载");
    }
}

#[cfg(test)]
mod format_dropdown_tests {
    use super::*;

    #[test]
    fn opening_one_dropdown_closes_the_other_and_closing_clears_both() {
        let ctx = Context::default();
        fmt_dd_set(&ctx, 7, Some("fs"));
        assert_eq!(fmt_dd_active(&ctx, 7), Some("fs"));
        fmt_dd_set(&ctx, 7, Some("unit"));
        assert_eq!(fmt_dd_active(&ctx, 7), Some("unit"));
        assert!(!fmt_dd_is_open(&ctx, "fs", 7));
        fmt_dd_set(&ctx, 7, None);
        assert_eq!(fmt_dd_active(&ctx, 7), None);
        assert_eq!(fmt_dd_last(&ctx, 7).as_deref(), Some("unit"));
    }

    #[test]
    fn bottom_close_button_no_longer_shares_the_titlebar_close_id() {
        assert_ne!(did("fmtwiz", "close"), did("fmtwiz", "close-text"));
    }
}

#[cfg(test)]
mod space_zoom_tests {
    use super::*;

    #[test]
    fn zoom_rect_is_pane_local_and_round_trips() {
        let min = egui::pos2(100.0, 200.0);
        let local = Rect::from_min_size(egui::pos2(30.0, 40.0), egui::vec2(120.0, 80.0));
        let abs = space_abs_rect(local, min);
        assert_eq!(abs.min, egui::pos2(130.0, 240.0));
        let back = Rect::from_min_size(
            egui::pos2(abs.min.x - min.x, abs.min.y - min.y), abs.size());
        assert_eq!(back, local);
    }

    #[test]
    fn only_small_tiles_fall_back_to_a_whole_pane_replace() {
        let small = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 60.0));
        assert!(small.width() < SPACE_MIN_ZOOM_W || small.height() < SPACE_MIN_ZOOM_H);
        let big = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 200.0));
        assert!(big.width() >= SPACE_MIN_ZOOM_W && big.height() >= SPACE_MIN_ZOOM_H);
    }

    #[test]
    fn tile_palette_is_stable_and_separates_categories() {
        assert_eq!(tile_base("a", true, 0, true), tile_base("a", true, 0, true));
        assert_ne!(tile_base("x.png", false, 0, true), tile_base("x.mp4", false, 0, true));
        assert_ne!(tile_base("a", true, 0, true), tile_base("a", false, 0, true));
    }
}

#[cfg(test)]
mod disk_info_card_tests {
    use super::*;

    fn info(form: Option<&str>, speed: Option<u32>) -> crate::diskinfo::DiskInfo {
        crate::diskinfo::DiskInfo {
            media: "SSD",
            channel: "PCIe 4.0 ×4 · NVMe".into(),
            form: form.map(|s| s.to_owned()),
            link: "直连".into(),
            seq_read_mbps: speed,
            capacity: 954 * 1024 * 1024 * 1024,
            evidence: vec![],
        }
    }

    #[test]
    fn disk_chip_specs_cover_all_six_categories() {
        let specs = disk_chip_specs(&info(None, Some(3120)));
        assert_eq!(specs.len(), DISK_CHIP_COUNT);
        let kinds: Vec<_> = specs.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [
            DiskChipKind::Media,
            DiskChipKind::Channel,
            DiskChipKind::Form,
            DiskChipKind::Link,
            DiskChipKind::Speed,
            DiskChipKind::Capacity,
        ]);
        assert_eq!(specs[0].value, "SSD");
        assert_eq!(specs[1].value, "PCIe 4.0 ×4 · NVMe");
        assert_eq!(specs[2].value, "无法自动识别");
        assert_eq!(specs[3].value, "直连");
        assert_eq!(specs[4].value, "3120 MB/s");
        assert_eq!(specs[5].value, crate::loader::format_size(954 * 1024 * 1024 * 1024));
    }

    #[test]
    fn disk_chip_colors_are_stable_and_unique_per_category() {
        let kinds = [
            DiskChipKind::Media,
            DiskChipKind::Channel,
            DiskChipKind::Form,
            DiskChipKind::Link,
            DiskChipKind::Speed,
            DiskChipKind::Capacity,
        ];
        let mut seen = std::collections::HashSet::new();
        for kind in kinds {
            assert_eq!(disk_chip_rgb(kind), disk_chip_rgb(kind));
            assert!(seen.insert(disk_chip_rgb(kind)), "{kind:?} must own one colour");
        }
    }

    #[test]
    fn disk_chip_layout_is_single_row() {
        let card = Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(520.0, DISK_CARD_H));
        let row = disk_chip_row(card);
        let (xs, content_w) = disk_chip_xs(DISK_CHIP_COUNT);
        assert!(card.contains_rect(row));
        assert_eq!(row.height(), DISK_CHIP_H);
        assert_eq!(xs.len(), DISK_CHIP_COUNT);
        assert!(xs.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(content_w,
                   DISK_CHIP_COUNT as f32 * DISK_CHIP_W
                   + (DISK_CHIP_COUNT - 1) as f32 * DISK_CHIP_GAP);
    }

    #[test]
    fn marquee_scrolls_slowly_only_when_content_overflows() {
        let (_, content_w) = disk_chip_xs(DISK_CHIP_COUNT);
        assert_eq!(disk_marquee_offset(10.0, 200.0, 480.0), 0.0);
        let off = disk_marquee_offset(5.0, content_w, 480.0);
        assert_eq!(off, 5.0 * DISK_SCROLL_SPEED);
        // 首尾副本必须无缝：多走一个循环长度后偏移应回到同一点。
        let cycle_s = (content_w + DISK_CHIP_GAP) as f64 / DISK_SCROLL_SPEED as f64;
        let wrapped = disk_marquee_offset(100.0 + cycle_s, content_w, 480.0);
        assert!((wrapped - disk_marquee_offset(100.0, content_w, 480.0)).abs() < 0.01);
    }
}
