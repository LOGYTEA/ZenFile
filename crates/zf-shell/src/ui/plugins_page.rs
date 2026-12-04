//! 设置 > 插件：VSCode 风格的插件目录。
//!
//! 两个子页共用一个卡片渲染器：已安装页展示真实清单，市场页展示在线目录。
//! 数据全部来自 `zenfile_core::plugins`；在线仓库接入前目录为空，页面走空态。

#![allow(clippy::too_many_arguments)]

use egui::{Align2, Color32, Context, CornerRadius, Id, Painter, Rect, Sense, Stroke, Ui, Vec2};
use std::time::Duration;
use zenfile_core::plugins::{
    marketplace, featured, market_categories, ExtensionPoint, MarketPlugin,
    SettingKind,
};

use super::*;
use crate::anim;

const GAP: f32 = 12.0;
const CARD_H: f32 = 176.0;
const PLUG_ROW_H: f32 = 54.0;

fn tint(c: (u8, u8, u8)) -> Color32 { Color32::from_rgb(c.0, c.1, c.2) }

fn icon_of(s: &str) -> MonoIcon {
    match s {
        "eye" => MonoIcon::Eye,
        "tag" => MonoIcon::Tag,
        "text" => MonoIcon::Text,
        "copy" => MonoIcon::Copy,
        "rename" => MonoIcon::Rename,
        "hard_drive" => MonoIcon::HardDrive,
        "color" => MonoIcon::Color,
        "shield" => MonoIcon::Shield,
        "pin" => MonoIcon::Pin,
        "link" => MonoIcon::Link,
        "folder" => MonoIcon::FolderOpen,
        // 插件类别：图标名与插件自身用途对上，未登记的仍退回拼图。
        "archive" => MonoIcon::HardDrive,
        "reader" => MonoIcon::Document,
        "office" => MonoIcon::Document,
        "index" => MonoIcon::Search,
        "export" => MonoIcon::Share,
        "recovery" => MonoIcon::History,
        "openwith" => MonoIcon::Open,
        "video" => MonoIcon::Video,
        _ => MonoIcon::Puzzle,
    }
}

fn temp<T: Clone + Default + 'static>(ctx: &Context, id: Id) -> T {
    ctx.data(|m| m.get_temp(id).unwrap_or_default())
}
fn set_temp<T: Clone + 'static + Send + Sync>(ctx: &Context, id: Id, v: T) {
    ctx.data_mut(|m| m.insert_temp(id, v));
}

// egui 0.31 的 Id::new 不是 const fn，故用轻量工厂生成稳定的临时键。
fn query_id() -> Id { Id::new("zf-plugins-query") }
fn category_id() -> Id { Id::new("zf-plugins-category") }
fn slide_id() -> Id { Id::new("zf-plugins-slide-offset") }
fn toast_id() -> Id { Id::new("zf-plugins-toast") }

fn toast(d: &Draw, msg: &str) {
    let now = d.ctx.input(|i| i.time);
    set_temp(d.ctx, toast_id(), (msg.to_owned(), now));
}

/// 半透明按钮。返回本帧是否被点击。
fn button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, label: &str,
    key: impl std::hash::Hash + Copy, primary: bool, clip: Rect,
) -> bool {
    if !r.intersects(clip) { return false; }
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("plug-btn", key)), Sense::click());
    let hv = anim::fade(d.ctx, ("plug-btn-h", key), resp.hovered(), anim::HOVER);
    let bg = if primary {
        anim::mix(t.accent, Color32::WHITE, hv * 0.14)
    } else {
        anim::mix(t.control_bg, t.control_hover, hv)
    };
    p.rect_filled(r, CornerRadius::same(6), bg);
    if !primary {
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
    }
    text(p, r.center(), Align2::CENTER_CENTER, &fit(p, label, 11.0, r.width() - 10.0),
         11.0, if primary { t.on_accent } else { t.text });
    released_r(d, &resp)
}

#[derive(Clone)]
struct Card {
    id: String,
    name: String,
    version: String,
    publisher: String,
    summary: String,
    tint: (u8, u8, u8),
    icon: MonoIcon,
    badge: String,
    tags: Vec<String>,
    meta: String,
    button: String,
    installed: bool,
}

impl Card {
    fn from_market(m: &MarketPlugin) -> Self {
        Card {
            id: m.id.into(), name: m.name.into(), version: m.version.into(),
            publisher: m.publisher.into(), summary: m.summary.into(), tint: m.tint,
            icon: icon_of(m.icon), badge: if m.publisher.contains("ZenFile") { "官方" } else { "社区" }.into(),
            tags: m.tags.iter().map(|s| (*s).to_owned()).collect(),
            meta: format!("{} 次安装   ★ {:.1}", m.downloads, m.rating),
            button: "查看详情".into(), installed: false,
        }
    }
}

/// 一张中等高度的插件卡片。返回 true 表示请求展开详情 / 设置。
fn card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, c: &Card,
    idx: usize, tag: &str, clip: Rect,
) -> bool {
    let t = d.theme;
    let enter = anim::enter(d.ctx, ("plug-card", tag, &c.id), idx as f32 * 0.045, 0.30);
    let hover_resp = ui.interact(r, ui.id().with(("plug-card", tag, &c.id)), Sense::hover());
    let hv = anim::fade(d.ctx, ("plug-card-h", tag, &c.id),
                        hover_resp.hovered(), anim::HOVER);
    let r = anim::rise(r, enter, 16.0).translate(Vec2::new(0.0, -3.0 * hv));
    if !r.intersects(clip) { return false; }
    let a = enter;

    // 阴影与抬升
    if hv > 0.002 {
        let sh = r.translate(Vec2::new(0.0, 3.0));
        p.rect_filled(sh, CornerRadius::same(10), anim::dim(t.shadow, hv * 0.30));
    }
    let bg = anim::mix(t.control_bg, t.control_hover, hv * 0.55);
    p.rect_filled(r, CornerRadius::same(10), anim::dim(bg, a));
    p.rect_stroke(r, CornerRadius::same(10),
                  Stroke::new(1.0 + hv * 0.6,
                              anim::dim(anim::mix(t.control_border, t.accent, hv * 0.8), a)),
                  egui::StrokeKind::Inside);
    // 顶部一条极细的识别色
    p.rect_filled(Rect::from_min_size(r.min + Vec2::new(10.0, 0.0),
                                      Vec2::new((r.width() - 20.0).max(0.0), 2.0)),
                  CornerRadius::same(1), anim::dim(tint(c.tint), a * 0.9));

    let pad = 14.0;
    let icon_r = Rect::from_min_size(r.min + Vec2::new(pad, pad), Vec2::new(40.0, 40.0));
    p.rect_filled(icon_r, CornerRadius::same(9), anim::dim(tint(c.tint), a * 0.92));
    mono_icon(d, p, c.icon,
              Rect::from_min_size(icon_r.min + Vec2::new(9.0, 9.0), Vec2::new(22.0, 22.0)),
              anim::dim(Color32::WHITE, a));

    let tx = icon_r.right() + 12.0;
    let tw = (r.right() - pad - tx).max(40.0);
    let title_r = Rect::from_min_size(egui::pos2(tx, r.top() + 14.0), Vec2::new(tw, 22.0));
    let tr = ui.interact(title_r, ui.id().with(("plug-title", tag, &c.id)), Sense::click());
    text(p, egui::pos2(tx, r.top() + 22.0), Align2::LEFT_CENTER,
         &fit(p, &c.name, 14.0, tw - 62.0), 14.0, anim::dim(t.text, a));
    text(p, egui::pos2(tx, r.top() + 40.0), Align2::LEFT_CENTER,
         &fit(p, &format!("v{}  ·  {}", c.version, c.publisher), 10.0, tw - 62.0),
         10.0, anim::dim(t.text_faint, a));

    // 右上角徽标
    let bw = 46.0;
    let badge_r = Rect::from_min_size(
        egui::pos2(r.right() - pad - bw, r.top() + 15.0), Vec2::new(bw, 20.0));
    let badge_bg = if c.installed {
        anim::mix(t.accent, Color32::TRANSPARENT, 0.78)
    } else {
        anim::mix(t.control_bg, Color32::TRANSPARENT, 0.30)
    };
    p.rect_filled(badge_r, CornerRadius::same(5), anim::dim(badge_bg, a));
    text(p, badge_r.center(), Align2::CENTER_CENTER, &c.badge, 9.5,
         anim::dim(if c.installed { t.accent } else { t.text_sub }, a));

    // 两行摘要
    let sum_w = r.width() - pad * 2.0;
    let lines = fit_lines(p, &c.summary, 10.5, sum_w);
    for (i, line) in lines.iter().take(2).enumerate() {
        text(p, egui::pos2(r.left() + pad, r.top() + 72.0 + i as f32 * 16.0),
             Align2::LEFT_CENTER, line, 10.5, anim::dim(t.text_sub, a));
    }

    // 标签（最多两个）
    let mut chip_x = r.left() + pad;
    for tg in c.tags.iter().take(2) {
        let cw = (tg.chars().count() as f32 * 10.5 + 14.0).min(96.0);
        if chip_x + cw > r.right() - pad { break; }
        let cr = Rect::from_min_size(egui::pos2(chip_x, r.top() + 108.0), Vec2::new(cw, 20.0));
        p.rect_filled(cr, CornerRadius::same(5),
                      anim::dim(anim::mix(t.control_bg, tint(c.tint), 0.12), a));
        text(p, cr.center(), Align2::CENTER_CENTER, &fit(p, tg, 9.5, cw - 6.0), 9.5,
             anim::dim(t.text_sub, a));
        chip_x += cw + 6.0;
    }

    p.line_segment(
        [egui::pos2(r.left() + pad, r.bottom() - 40.0),
         egui::pos2(r.right() - pad, r.bottom() - 40.0)],
        Stroke::new(1.0_f32, anim::dim(t.divider, a)),
    );
    text(p, egui::pos2(r.left() + pad, r.bottom() - 20.0), Align2::LEFT_CENTER,
         &fit(p, &c.meta, 10.0, (r.width() * 0.52).max(60.0)), 10.0,
         anim::dim(t.text_faint, a));
    let br = Rect::from_min_size(
        egui::pos2(r.right() - pad - 84.0, r.bottom() - 34.0), Vec2::new(84.0, 27.0));
    let clicked = button(d, ui, p, br, &c.button, (&c.id, "main"), !c.installed, clip);
    clicked || released_r(d, &tr)
}

fn card_grid(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    x: f32, w: f32, y: f32, cards: &[Card], tag: &str, empty: &str, clip: Rect,
) -> (f32, Option<String>) {
    if cards.is_empty() {
        let r = Rect::from_min_size(egui::pos2(x, y), Vec2::new(w, 96.0));
        if r.intersects(clip) {
            let t = d.theme;
            p.rect_filled(r, CornerRadius::same(10), t.control_bg);
            p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            text(p, r.center(), Align2::CENTER_CENTER, empty, 12.0, t.text_sub);
        }
        return (96.0, None);
    }
    let cols = ((w + GAP) / 288.0).floor().clamp(1.0, 3.0) as usize;
    let cw = (w - (cols - 1) as f32 * GAP) / cols as f32;
    let rows = cards.len().div_ceil(cols);
    let mut picked = None;
    for (i, c) in cards.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x + (i % cols) as f32 * (cw + GAP),
                       y + (i / cols) as f32 * (CARD_H + GAP)),
            Vec2::new(cw, CARD_H));
        if card(d, ui, p, r, c, i, tag, clip) { picked = Some(c.id.clone()); }
    }
    (rows as f32 * (CARD_H + GAP) - GAP, picked)
}

// 子页切换

pub(super) fn draw(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    x: f32, w: f32, y: f32, clip: Rect,
) -> f32 {
    let t = d.theme;
    let installed_n = d.plugins.all_manifests().len();
    // 子页由 App 持有，地址栏面包屑可以直接读/切换同一份状态。
    let sub = d.plugin_subpage.min(1);
    // 插件设置是独立整页，不再有嵌入列表的滚动抽屉。
    d.press.plugin_detail_rect = None;
    // 先克隆 id，避免把 `d` 的不可变借用带进需要 `&mut Draw` 的绘制函数。
    let detail = d.plugin_detail.clone();
    if let Some(id) = detail.as_deref() {
        if d.plugins.all_manifests().iter().any(|m| m.id == id) {
            return detail_page(d, ui, p, x, w, y, id, clip);
        }
        if let Some(m) = marketplace().iter().find(|m| m.id == id) {
            return market_detail_page(d, ui, p, x, w, y, m, clip);
        }
    }
    let labels = [format!("已安装  {}", installed_n), "插件市场".to_owned()];

    // 顶部大标签 + 滑动指示条
    let tab_w = 132.0;
    let tab_y = y;
    for (i, label) in labels.iter().enumerate() {
        let r = Rect::from_min_size(egui::pos2(x + i as f32 * tab_w, tab_y),
                                    Vec2::new(tab_w - 8.0, 34.0));
        if !r.intersects(clip) { continue; }
        let resp = ui.interact(r, ui.id().with(("plug-sub", i)), Sense::click());
        let hv = anim::fade(d.ctx, ("plug-sub-h", i), resp.hovered() && sub != i, anim::HOVER);
        if hv > 0.002 {
            p.rect_filled(r, CornerRadius::same(7), anim::dim(t.control_hover, hv));
        }
        text(p, r.center(), Align2::CENTER_CENTER, label, 12.5,
             if sub == i { t.text } else { t.text_sub });
        if released_r(d, &resp) {
            anim::snap(d.ctx, "zf-plugins-indicator", i as f32 * tab_w);
            emit(d, Action::SetPluginSubPage(i));
        }
    }
    let ind_x = x + anim::number(d.ctx, "zf-plugins-indicator", sub as f32 * tab_w, anim::NORMAL);
    p.rect_filled(Rect::from_min_size(egui::pos2(ind_x, tab_y + 36.0), Vec2::new(64.0, 3.0)),
                  CornerRadius::same(2), t.accent);
    p.line_segment(
        [egui::pos2(x, tab_y + 39.0), egui::pos2(x + w, tab_y + 39.0)],
        Stroke::new(1.0_f32, t.divider),
    );
    // 右上角状态
    text(p, egui::pos2(x + w, tab_y + 17.0), Align2::RIGHT_CENTER,
         &format!("{} 类扩展点  ·  插件 API v3", ExtensionPoint::ALL.len()),
         10.5, t.text_faint);

    let body_y = y + 54.0;
    let h = if sub == 0 {
        installed_page(d, ui, p, x, w, body_y, clip)
    } else {
        market_page(d, ui, p, x, w, body_y, clip)
    };
    draw_toast(d, p, x, w, clip);
    54.0 + h
}

fn draw_toast(d: &Draw, p: &Painter, x: f32, w: f32, clip: Rect) {
    let (msg, at): (String, f64) = temp(d.ctx, toast_id());
    if msg.is_empty() { return; }
    let t = d.theme;
    let now = d.ctx.input(|i| i.time);
    let age = now - at;
    if age > 3.2 { return; }
    d.ctx.request_repaint_after(Duration::from_millis(120));
    let a = (age / 0.22).min(1.0) as f32 * ((3.2 - age) / 0.45).min(1.0) as f32;
    // 悬浮在可视区顶部，不随内容一起滚走。
    let r = Rect::from_min_size(egui::pos2(x, clip.top() + 12.0),
                                Vec2::new(w.min(440.0), 34.0));
    if !r.intersects(clip) { return; }
    p.rect_filled(r, CornerRadius::same(8), anim::dim(t.popup, a));
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, anim::dim(t.accent, a * 0.6)),
                  egui::StrokeKind::Inside);
    text(p, r.center(), Align2::CENTER_CENTER, &fit(p, &msg, 11.0, r.width() - 20.0),
         11.0, anim::dim(t.text, a));
}

// 已安装

fn installed_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    x: f32, w: f32, y: f32, clip: Rect,
) -> f32 {
    let t = d.theme;
    let manifests = d.plugins.all_manifests();
    let total_contrib: usize = d.plugins.all_contributions().len();
    let active: usize = ExtensionPoint::ALL.iter()
        .map(|p| d.plugins.active_contributions(*p).len()).sum();

    // 概览胶囊
    let stats = [
        ("已安装", manifests.len().to_string()),
        ("已启用", manifests.iter().filter(|m| m.enabled).count().to_string()),
        ("活跃贡献", format!("{} / {}", active, total_contrib)),
        ("扩展点", ExtensionPoint::ALL.len().to_string()),
    ];
    let sw = (w - 3.0 * GAP) / 4.0;
    for (i, (label, value)) in stats.iter().enumerate() {
        let r = Rect::from_min_size(egui::pos2(x + i as f32 * (sw + GAP), y),
                                    Vec2::new(sw, 58.0));
        if !r.intersects(clip) { continue; }
        let e = anim::enter(d.ctx, ("plug-stat", i), i as f32 * 0.05, 0.28);
        let r = anim::rise(r, e, 10.0);
        p.rect_filled(r, CornerRadius::same(9), anim::dim(t.control_bg, e));
        text(p, egui::pos2(r.left() + 14.0, r.top() + 21.0), Align2::LEFT_CENTER,
             value, 17.0, anim::dim(t.accent, e));
        text(p, egui::pos2(r.left() + 14.0, r.top() + 42.0), Align2::LEFT_CENTER,
             label, 10.5, anim::dim(t.text_sub, e));
    }

    let mut cy = y + 58.0 + 20.0;
    text(p, egui::pos2(x, cy), Align2::LEFT_CENTER, "已安装的插件", 13.0, t.text);
    text(p, egui::pos2(x + w, cy), Align2::RIGHT_CENTER,
         "内置插件随主程序提供，不可卸载", 10.5, t.text_faint);
    cy += 22.0;

    let mut cards: Vec<Card> = Vec::new();
    for m in manifests.iter() {
        let n = d.plugins.all_contributions().iter()
            .filter(|c| c.plugin_id == m.id).count();
        cards.push(Card {
            id: m.id.clone(), name: m.name.clone(), version: m.version.clone(),
            publisher: if m.builtin { "ZenFile 内置" } else { "第三方" }.into(),
            summary: m.description.clone(), tint: (0x3E, 0x7C, 0xC8),
            icon: MonoIcon::Puzzle,
            badge: if !m.enabled { "已禁用".into() }
                   else if m.removable { "可卸载".into() } else { "内置".into() },
            tags: if m.id == "zenfile.reader" {
                vec!["文档".into(), "阅读器".into()]
            } else { vec!["压缩包".into(), "格式".into()] },
            meta: format!("v{}   ·   {} 项设置   ·   {} 条贡献",
                         m.version, m.settings.len(), n),
            button: "设置".into(), installed: true,
        });
    }
    let (gh, picked) = card_grid(d, ui, p, x, w, cy, &cards, "installed",
                                 "没有可显示的插件", clip);
    cy += gh + 16.0;
    // 内置插件卸载后仍可一键恢复，不需要重装主程序。
    for id in d.plugin_uninstalled.iter() {
        let rr = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(w, 34.0));
        if rr.intersects(clip) {
            p.rect_filled(rr, CornerRadius::same(6), t.control_bg);
            text(p, egui::pos2(rr.left() + 12.0, rr.center().y),
                 Align2::LEFT_CENTER,
                 &format!("已卸载：{id}（插件不是必需品，可随时恢复）"),
                 10.5, t.text_sub);
            let br = Rect::from_min_size(
                egui::pos2(rr.right() - 76.0, rr.center().y - 12.0),
                Vec2::new(66.0, 24.0));
            let resp = ui.interact(br, Id::new(("zf-plugin-restore", id)),
                                 Sense::click());
            p.rect_filled(br, CornerRadius::same(5), t.accent);
            text(p, br.center(), Align2::CENTER_CENTER, "恢复", 10.5, t.on_accent);
            if released_r(d, &resp) {
                d.actions.push(Action::RestorePlugin(id.clone()));
            }
        }
        cy += 40.0;
    }

    // 每张卡片的「设置」打开一整页，而不是在卡片下方动态展开抽屉。
    if let Some(id) = picked {
        emit(d, Action::SetPluginDetail(Some(id)));
    }
    cy - y
}

/// 某个插件的独立整页设置视图：不再有嵌入卡片的动态抽屉。
/// 整页由外层设置区统一裁剪 / 滚动，返回内容总高度即可。
fn recovery_setting(d: &Draw, key: &str) -> String {
    d.plugins.all_manifests().iter()
        .find(|m| m.id == "zenfile.recovery")
        .and_then(|m| m.setting(key))
        .map(|s| s.value.clone()).unwrap_or_default()
}

/// zenfile.recovery 专属面板：卷选择、只读扫描、结果列表与逐项恢复。
fn recovery_section(
    d: &mut Draw, ui: &mut Ui, p: &Painter, x: f32, w: f32, y: f32, clip: Rect,
) -> f32 {
    let t = d.theme;
    let probe = crate::loader::recovery_probe().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let available = crate::loader::recovery_available()
        && probe.as_ref().and_then(|v| v.get("available")).and_then(|v| v.as_bool()).unwrap_or(false);
    let dest = recovery_setting(d, "default_dest");
    section_title(d, p, x, y, w, MonoIcon::History, "已删除文件恢复",
                  "只读扫描 NTFS 空闲 MFT 记录 · 需管理员权限", t, clip);
    let mut cy = y + 26.0;

    // 扫描中的横向扫光：插件在后台线程跑，UI 用这段落明确表示「正在读卷」。
    if d.recovery.scanning {
        let now = d.ctx.input(|i| i.time);
        let phase = ((now * 0.8) % 1.0) as f32;
        let band = Rect::from_min_size(
            egui::pos2(x + phase * (w - 140.0), cy - 4.0), egui::vec2(140.0, 3.0));
        p.rect_filled(band, CornerRadius::same(1), anim::dim(t.accent, 0.75));
    }

    let third = (w - 16.0) / 3.0;
    let cards = [
        Rect::from_min_size(egui::pos2(x, cy), Vec2::new(third, PLUG_ROW_H)),
        Rect::from_min_size(egui::pos2(x + third + 8.0, cy), Vec2::new(third, PLUG_ROW_H)),
        Rect::from_min_size(egui::pos2(x + (third + 8.0) * 2.0, cy), Vec2::new(third, PLUG_ROW_H)),
    ];
    if cards[0].intersects(clip) {
        set_info(d, p, cards[0], MonoIcon::Shield, "扫描权限",
                 "无管理员权限时 Windows 拒绝直接读卷",
                 if available { "插件已就绪" } else { "需要管理员权限" });
    }
    if cards[1].intersects(clip) {
        set_info(d, p, cards[1], MonoIcon::Search, "最近一次扫描",
                 "只统计仍能从空闲 MFT 记录里读出数据运行表的文件",
                 &format!("{} 条 / {}", d.recovery.rows.len(), d.recovery.scanned));
    }
    if cards[2].intersects(clip) {
        set_info(d, p, cards[2], MonoIcon::FolderOpen, "恢复目标",
                 &fit(p, &dest, 10.0, third - 30.0),
                 if dest.is_empty() { "未设置" } else { "独立目录" });
    }
    cy += PLUG_ROW_H + 14.0;

    // 本地固定盘按钮：点击即开始只读扫描；不做全盘后台常驻。
    let drives: Vec<char> = ('A'..='Z')
        .filter(|c| std::path::Path::new(&format!("{c}:\\")).is_dir())
        .collect();
    let bw = 52.0;
    let mut bx = x;
    for c in &drives {
        let r = Rect::from_min_size(egui::pos2(bx, cy), Vec2::new(bw, 30.0));
        bx += bw + 6.0;
        if !r.intersects(clip) { continue; }
        if button(d, ui, p, r, &format!("{c}:", ), ("rec-drive", *c), *c == d.recovery.drive, clip) {
            emit(d, Action::RecoveryScan { drive: *c });
        }
    }
    if !d.recovery.error.is_empty() {
        text(p, egui::pos2(bx + 6.0, cy + 15.0), Align2::LEFT_CENTER,
             &fit(p, &d.recovery.error, 10.5, (x + w - bx - 8.0).max(60.0)),
             10.5, t.danger);
    }
    cy += 44.0;

    if !d.recovery.notice.is_empty() {
        text(p, egui::pos2(x, cy), Align2::LEFT_CENTER,
             &fit(p, &d.recovery.notice, 10.5, w), 10.5,
             if d.recovery.notice.starts_with("恢复失败") { t.danger } else { t.accent });
        // 恢复完成的小动画：一个亮点从结果区飞向恢复目标方向。
        let fly = anim::pulse(d.ctx, "rec-restore-fly", d.recovery.notice.clone(), 0.9);
        if fly > 0.01 && d.recovery.notice.starts_with("已恢复") {
            let px = x + w * (1.0 - fly);
            p.circle_filled(egui::pos2(px, cy + 14.0), 4.0 * fly + 1.0,
                            anim::dim(t.accent, fly));
        }
        cy += 22.0;
    }

    let row_h = 46.0;
    for (i, r) in d.recovery.rows.iter().take(16).enumerate() {
        let rr = Rect::from_min_size(egui::pos2(x, cy + i as f32 * row_h),
                                     Vec2::new(w, row_h - 4.0));
        if !rr.intersects(clip) { continue; }
        let enter = anim::enter(d.ctx, ("rec-row", d.recovery.scanned, i),
                                i as f32 * 0.018, 0.20);
        p.rect_filled(anim::rise(rr, enter, 10.0), CornerRadius::same(6),
                      anim::mix(t.control_bg, t.chrome, 0.25));
        let label = if r.recoverable { &r.name } else { &r.reason };
        text(p, egui::pos2(rr.left() + 12.0, rr.top() + 12.0), Align2::LEFT_CENTER,
             &fit(p, label, 12.0, w * 0.52), 12.0,
             if r.recoverable { t.text } else { t.danger });
        text(p, egui::pos2(rr.left() + 12.0, rr.top() + 30.0), Align2::LEFT_CENTER,
             &fit(p, &format!("{} · {} · 删除于 {}", r.path,
                              crate::loader::format_size(r.size),
                              crate::loader::format_time(r.deleted)), 10.0, w * 0.68),
             10.0, t.text_sub);
        let br = Rect::from_min_size(
            egui::pos2(rr.right() - 86.0, rr.center().y - 13.0), Vec2::new(76.0, 26.0));
        if r.recoverable && !dest.is_empty() && !d.recovery.scanning
            && button(d, ui, p, br, "恢复到目录", ("rec-restore", &r.id), true, clip)
        {
            emit(d, Action::RecoveryRestore { id: r.id.clone(), dest: dest.clone() });
        }
    }
    if d.recovery.rows.len() > 16 {
        text(p, egui::pos2(x, cy + 16.0 * row_h + 6.0), Align2::LEFT_CENTER,
             &format!("还有 {} 条未显示；缩小扫描范围或导出后再筛选",
                      d.recovery.rows.len() - 16), 10.0, t.text_faint);
        cy += 22.0;
    }
    cy + (d.recovery.rows.len().min(16) as f32) * row_h
}

fn detail_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    x: f32, w: f32, y: f32, id: &str, clip: Rect,
) -> f32 {
    let t = d.theme;
    let Some(man) = d.plugins.all_manifests().iter()
        .find(|m| m.id == id).cloned() else { return 0.0 };
    let settings = man.settings.clone();
    // 只列出该插件真正声明过的扩展点；未用到的接口不显示开关。
    let points: Vec<ExtensionPoint> = ExtensionPoint::ALL.iter().copied()
        .filter(|pt| d.plugins.declares(id, *pt)).collect();
    let cols = if w >= 940.0 { 3 } else if w >= 620.0 { 2 } else { 1 };
    let tw = (w - 8.0 - (cols - 1) as f32 * 8.0) / cols as f32;
    // 进入整页的淡入 + 上浮动画。
    let enter = anim::since_change(d.ctx, "zf-plugin-detail-enter", id.to_owned(), 0.26);
    let cell = |i: usize, top: f32, h: f32| Rect::from_min_size(
        egui::pos2(x + (i % cols) as f32 * (tw + 8.0),
                   top + (i / cols) as f32 * (h + 8.0)),
        Vec2::new(tw, h));
    let mut cy = y + (1.0 - enter) * 16.0;

    // 返回 + 身份卡
    let back = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(136.0, 30.0));
    if back.intersects(clip) && button(d, ui, p, back, "← 返回插件列表",
                                       "detail-back", false, clip) {
        emit(d, Action::SetPluginDetail(None));
    }
    cy += 42.0;
    let head = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(w, 88.0));
    if head.intersects(clip) {
        p.rect_filled(head, CornerRadius::same(10), t.control_bg);
        p.rect_stroke(head, CornerRadius::same(10), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(head.min + Vec2::new(16.0, 16.0), Vec2::new(48.0, 48.0));
        p.rect_filled(ir, CornerRadius::same(10), tint((0x3E, 0x7C, 0xC8)));
        mono_icon(d, p, MonoIcon::Puzzle,
                  Rect::from_min_size(ir.min + Vec2::new(11.0, 11.0), Vec2::new(26.0, 26.0)),
                  Color32::WHITE);
        let tx = ir.right() + 16.0;
        text(p, egui::pos2(tx, head.top() + 26.0), Align2::LEFT_CENTER,
             &fit(p, &man.name, 16.0, w - 190.0), 16.0, t.text);
        text(p, egui::pos2(tx, head.top() + 48.0), Align2::LEFT_CENTER,
             &format!("v{}  ·  {}  ·  {}", man.version,
                      if man.builtin { "ZenFile 内置" } else { "第三方" },
                      if man.enabled { "已启用" } else { "已禁用" }),
             10.5, t.text_sub);
        text(p, egui::pos2(tx, head.top() + 69.0), Align2::LEFT_CENTER,
             &fit(p, &man.description, 10.5, w - 190.0), 10.5, t.text_sub);
    }
    cy += 100.0;

    // 设置项
    section_title(d, p, x, cy, w, MonoIcon::Puzzle, "插件设置",
                  &format!("{} 项", settings.len()), t, clip);
    cy += 26.0;
    let sy = cy;
    for (i, s) in settings.iter().enumerate() {
        let rr = cell(i, sy, PLUG_ROW_H);
        if !rr.intersects(clip) { continue; }
        let ico = plugin_setting_icon(&s.key, s.kind);
        match s.kind {
            SettingKind::Bool => set_toggle(d, ui, p, rr, ico,
                &s.label, &s.hint, s.bool_value(),
                Action::SetPluginSetting {
                    plugin: id.to_owned(), key: s.key.clone(),
                    value: if s.bool_value() { "0".into() } else { "1".into() },
                }),
            SettingKind::Choice => set_plugin_choice(d, ui, p, rr, ico,
                &s.label, &s.hint, id, &s.key, &s.options, &s.value),
            _ => set_plugin_text(d, ui, p, rr, ico, &s.label, &s.hint, id, &s.key, &s.value),
        }
    }
    cy += settings.len().div_ceil(cols) as f32 * (PLUG_ROW_H + 8.0) + 14.0;

    // 本插件声明的扩展点
    section_title(d, p, x, cy, w, MonoIcon::Link, "扩展点贡献",
                  &if points.is_empty() { "本插件未注册任何贡献".into() }
                   else { format!("{} 类 · 关闭后宿主不再消费", points.len()) },
                  t, clip);
    cy += 26.0;
    let py = cy;
    for (i, point) in points.iter().enumerate() {
        let rr = cell(i, py, PLUG_ROW_H);
        if !rr.intersects(clip) { continue; }
        let own: Vec<(String, String)> = d.plugins.contributions_for(id).into_iter()
            .filter(|c| c.point == *point)
            .map(|c| (c.plugin_id.clone(), c.id.clone())).collect();
        let total = own.len();
        let act = d.plugins.active_contributions(*point).into_iter()
            .filter(|c| c.plugin_id == id && c.enabled).count();
        let on = total > 0 && act == total;
        let resp = ui.interact(rr, ui.id().with(("plug-detail-point", id, i)), Sense::click());
        let base_row = anim::mix(t.control_bg, t.chrome, 0.35);
        p.rect_filled(rr, CornerRadius::same(7), base_row);
        p.rect_stroke(rr, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let bh = anim::fade(d.ctx, ("plug-detail-h", id, i), resp.hovered(), anim::HOVER);
        if bh > 0.001 {
            p.rect_filled(rr, CornerRadius::same(7),
                          anim::mix(base_row, t.accent, 0.20 * bh));
            p.rect_stroke(rr, CornerRadius::same(7),
                          Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        }
        let ir = Rect::from_min_size(
            egui::pos2(rr.left() + 14.0, rr.center().y - 10.0), Vec2::new(20.0, 20.0));
        mono_icon(d, p, extension_point_icon(*point), ir, t.text);
        let sw = Rect::from_min_size(
            egui::pos2(rr.right() - 46.0, rr.center().y - 10.0), Vec2::new(36.0, 20.0));
        let label_w = (sw.left() - (rr.left() + 46.0) - 6.0).max(28.0);
        text(p, egui::pos2(rr.left() + 46.0, rr.center().y - 8.0), Align2::LEFT_CENTER,
             &fit(p, point.label(), 12.5, label_w), 12.5, t.text);
        text(p, egui::pos2(rr.left() + 46.0, rr.center().y + 9.0), Align2::LEFT_CENTER,
             &fit(p, &format!("{act} / {total} 条贡献生效 · {}", point.key()), 10.5, label_w),
             10.5, t.text_sub);
        p.rect_filled(sw, CornerRadius::same(10),
                      if on { switch_on(t) } else { t.control_border });
        p.circle_filled(egui::pos2(if on { sw.right() - 11.0 } else { sw.left() + 11.0 },
                                   sw.center().y), 7.0, t.on_accent);
        if released_r(d, &resp) {
            let target = if on { "0" } else { "1" };
            // 只改本插件自己声明的贡献，绝不连带修改其它插件。
            for (plugin, cid) in &own {
                d.actions.push(Action::SetPluginSetting {
                    plugin: plugin.clone(), key: format!("__contrib/{cid}"),
                    value: target.to_owned(),
                });
            }
        }
    }
    cy += points.len().div_ceil(cols).max(1) as f32 * (PLUG_ROW_H + 8.0) + 14.0;

    // 运行环境（压缩包后端）
    if id == "zenfile.archive" {
        section_title(d, p, x, cy, w, MonoIcon::Settings, "运行环境",
                      "由组件 DLL 报告", t, clip);
        cy += 26.0;
        let caps = crate::loader::archive_capabilities_json().unwrap_or_default();
        let v = serde_json::from_str::<serde_json::Value>(&caps)
            .unwrap_or(serde_json::Value::Null);
        let backend = v.get("backend").and_then(|x| x.as_str()).unwrap_or("builtin");
        let seven = v.get("sevenzip").and_then(|x| x.as_str()).unwrap_or("");
        let bz = v.get("bandizip").and_then(|x| x.as_str()).unwrap_or("");
        let (desc, value) = match backend {
            "sevenzip" => ("全格式与分卷卷组",
                           if seven.is_empty() { "7-Zip 已就绪".to_owned() } else { seven.to_owned() }),
            "bandizip" => ("7z / RAR / ALZ / EGG / ACE / ISO 等 LZMA 格式",
                           if bz.is_empty() { "Bandizip 已就绪".to_owned() } else { bz.to_owned() }),
            "bsdtar" => ("zip / 7z 读取、tar 全系、iso、cab", "系统 bsdtar（libarchive）".to_owned()),
            _ => ("需要 7-Zip、Bandizip 或 bsdtar", "仅内置 ZIP / GZ".to_owned()),
        };
        let fmts = v.get("formats").and_then(|x| x.as_u64()).unwrap_or(0);
        let half = (w - 8.0) / 2.0;
        let ir1 = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(half, PLUG_ROW_H));
        let ir2 = Rect::from_min_size(egui::pos2(x + half + 8.0, cy), Vec2::new(half, PLUG_ROW_H));
        if ir1.intersects(clip) {
            set_info(d, p, ir1, MonoIcon::HardDrive, "当前压缩后端", desc, &value);
        }
        if ir2.intersects(clip) {
            set_info(d, p, ir2, MonoIcon::Document, "已登记格式",
                     "含 tar 组合扩展与分卷卷组", &format!("{fmts} 种"));
        }
        cy += PLUG_ROW_H + 22.0;
    }

    // 索引状态（zenfile.index 专属）
    if id == "zenfile.index" {
        section_title(d, p, x, cy, w, MonoIcon::Search, "索引状态",
                      "由组件 DLL 实时报告", t, clip);
        cy += 26.0;
        let v = serde_json::from_str::<serde_json::Value>(&d.index_status)
            .unwrap_or(serde_json::Value::Null);
        let entries = v.get("entries").and_then(|x| x.as_u64()).unwrap_or(0);
        let dirs = v.get("dirs").and_then(|x| x.as_u64()).unwrap_or(0);
        let state = v.get("state").and_then(|x| x.as_str()).unwrap_or("idle");
        let running = v.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
        let elapsed = v.get("elapsed_ms").and_then(|x| x.as_u64()).unwrap_or(0);
        let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
        let dbp = v.get("db_path").and_then(|x| x.as_str()).unwrap_or("");
        let built = v.get("built_ms").and_then(|x| x.as_u64()).unwrap_or(0);
        let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
        let state_word = if !enabled { "已停用" }
            else if running { "正在建立索引" }
            else { match state { "ready" => "就绪", "error" => "出错", _ => "未建立" } };
        let detail = if !err.is_empty() { err.to_owned() }
            else if running { format!("已扫描 {dirs} 个目录 · 后台进行中") }
            else if elapsed > 0 { format!("上次重建耗时 {elapsed} ms · 扫描 {dirs} 个目录") }
            else { "修改索引范围会自动触发重建".to_owned() };
        let third = (w - 16.0) / 3.0;
        let cells = [
            Rect::from_min_size(egui::pos2(x, cy), Vec2::new(third, PLUG_ROW_H)),
            Rect::from_min_size(egui::pos2(x + third + 8.0, cy), Vec2::new(third, PLUG_ROW_H)),
            Rect::from_min_size(egui::pos2(x + (third + 8.0) * 2.0, cy), Vec2::new(third, PLUG_ROW_H)),
        ];
        if cells[0].intersects(clip) {
            set_info(d, p, cells[0], MonoIcon::Apps, "索引条目",
                     "内存中可直接检索的文件与文件夹",
                     &format!("{} 项", grouped_count(entries)));
        }
        if cells[1].intersects(clip) {
            set_info(d, p, cells[1], MonoIcon::Info, "当前状态", &detail, state_word);
        }
        if cells[2].intersects(clip) {
            set_info(d, p, cells[2], MonoIcon::HardDrive, "快照",
                     &fit(p, dbp, 10.0, third - 30.0),
                     if built > 0 { "已落盘" } else { "未生成" });
        }
        cy += PLUG_ROW_H + 12.0;
        let bw = 116.0;
        let rb = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(bw, 30.0));
        let cb = rb.translate(Vec2::new(bw + 10.0, 0.0));
        if rb.intersects(clip)
            && button(d, ui, p, rb, if running { "重建中…" } else { "立即重建" },
                      ("index-rebuild", id), true, clip)
        {
            emit(d, Action::RebuildIndex);
        }
        if cb.intersects(clip)
            && button(d, ui, p, cb, "清空索引", ("index-clear", id), false, clip)
        {
            emit(d, Action::ClearIndex);
        }
        text(p, egui::pos2(x + bw * 2.0 + 24.0, cy + 15.0), Align2::LEFT_CENTER,
             "搜索框右侧「全盘」开启后，输入即在索引中秒搜；结果可直接双击打开",
             10.0, t.text_faint);
        cy += 44.0;
    }

    // 已删除文件恢复（zenfile.recovery 专属）
    if id == "zenfile.recovery" {
        cy = recovery_section(d, ui, p, x, w, cy, clip);
    }

    // 插件生命周期
    section_title(d, p, x, cy, w, MonoIcon::Power, "插件生命周期",
                  "禁用 / 卸载后可随时恢复", t, clip);
    cy += 26.0;
    let bw = 116.0;
    let b1 = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(bw, 30.0));
    let b2 = b1.translate(Vec2::new(bw + 10.0, 0.0));
    for (br, label, act, primary) in [
        (b1, if man.enabled { "禁用插件" } else { "启用插件" },
         Action::TogglePluginEnabled(id.to_owned()), false),
        (b2, "卸载插件", Action::UninstallPlugin(id.to_owned()), true),
    ] {
        if !br.intersects(clip) || (!man.removable && primary) { continue; }
        if button(d, ui, p, br, label, ("detail-life", label), primary, clip) {
            emit(d, act);
        }
    }
    let life_note: &str = if id == "zenfile.index" {
        "禁用或卸载后全盘模式自动关闭；磁盘快照保留，重新启用即可恢复"
    } else if man.removable {
        "禁用或卸载后，文档文件回退到系统默认程序打开"
    } else {
        "该插件随主程序分发，禁用后功能关闭"
    };
    text(p, egui::pos2(x, cy + 44.0), Align2::LEFT_CENTER,
         life_note, 10.0, t.text_faint);
    cy += 70.0;
    if let Some((ok, msg)) = &d.archive_status {
        if id == "zenfile.archive" {
            text(p, egui::pos2(x, cy), Align2::LEFT_CENTER,
                 &fit(p, msg, 10.5, w), 10.5, if *ok { t.accent } else { t.danger });
            cy += 20.0;
        }
    }
    let total = cy - y;
    if enter < 1.0 {
        let cover = Rect::from_min_size(egui::pos2(x, y), Vec2::new(w, total.max(1.0)));
        p.rect_filled(cover, CornerRadius::ZERO, anim::dim(t.list_bg, 1.0 - enter));
        d.ctx.request_repaint_after(Duration::from_millis(16));
    }
    total
}

/// 插件设置项的小图标：按语义分配，不再全部用拼图。
fn plugin_setting_icon(key: &str, kind: SettingKind) -> MonoIcon {
    match kind {
        SettingKind::Bool => match key {
            "word_wrap" => MonoIcon::Text, "syntax_highlight" => MonoIcon::Color,
            "auto_pair" => MonoIcon::Link, "completion" => MonoIcon::Keyboard,
            "math_enabled" => MonoIcon::NumberRow, "auto_save" => MonoIcon::Clock,
            "extract_to_subfolder" | "index_dirs" => MonoIcon::FolderOpen,
            "show_in_context_menu" => MonoIcon::AppsList,
            "delete_after_extract" | "delete_after_compress" => MonoIcon::Delete,
            "overwrite" => MonoIcon::Copy,
            "include_hidden" => MonoIcon::Eye,
            "skip_system" | "allow_ops" => MonoIcon::Shield,
            "auto_rebuild" => MonoIcon::Refresh,
            "auto_schedule" => MonoIcon::Calendar,
            "default_global" | "search_path" => MonoIcon::Search,
            "show_charts" => MonoIcon::Spark,
            "enabled" => MonoIcon::Checkmark,
            "auto_idle" => MonoIcon::Moon,
            "include_removable" => MonoIcon::HardDrive,
            "include_optical" => MonoIcon::Document,
            "include_network" => MonoIcon::Globe,
            // 通用开关：勾选表示已启用。
            _ => MonoIcon::Checkmark,
        },
        SettingKind::Choice => match key {
            "default_encoding" => MonoIcon::Text, "font_size" => MonoIcon::ZoomIn,
            "default_view" => MonoIcon::AppsListDetail,
            "compression_level" | "max_depth" | "max_results" | "max_records" =>
                MonoIcon::NumberRow,
            "max_entries" | "max_file_mb" => MonoIcon::HardDrive,
            "default_format" => MonoIcon::Document,
            "match_mode" => MonoIcon::Filter,
            "rebuild_interval_min" | "idle_minutes" => MonoIcon::Clock,
            _ => MonoIcon::Settings,
        },
        SettingKind::Path => match key {
            "plugin_background" => MonoIcon::Image,
            _ => MonoIcon::FolderOpen,
        },
        SettingKind::Text => match key {
            "roots" => MonoIcon::FolderOpen,
            "exclude_dirs" => MonoIcon::EyeOff,
            "schedule_start" | "schedule_end" => MonoIcon::Clock,
            "password" => MonoIcon::LockClosed,
            "plugin_accent" => MonoIcon::Color,
            "endpoint" => MonoIcon::Link,
            "api_key" => MonoIcon::Key,
            "model" => MonoIcon::Spark,
            "models" => MonoIcon::AppsList,
            "providers" => MonoIcon::People,
            "active" => MonoIcon::Checkmark,
            "temperature" => MonoIcon::Options,
            _ => MonoIcon::Document,
        },
        SettingKind::Number => MonoIcon::NumberRow,
    }
}

/// 整页分区标题：图标 + 左侧粗体 + 细分隔线 + 右侧说明。
fn section_title(d: &mut Draw, p: &Painter, x: f32, y: f32, w: f32, icon: MonoIcon,
                 title: &str, note: &str, t: Theme, clip: Rect) {
    let r = Rect::from_min_size(egui::pos2(x, y), Vec2::new(w, 22.0));
    if !r.intersects(clip) { return; }
    // 14×14 与标题文字中线对齐，行高不变。
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(x, y + 4.0), Vec2::new(14.0, 14.0)),
              t.text_sub);
    text(p, egui::pos2(x + 20.0, y + 11.0), Align2::LEFT_CENTER, title, 13.0, t.text);
    text(p, egui::pos2(x + w, y + 11.0), Align2::RIGHT_CENTER,
         &fit(p, note, 10.0, w * 0.5), 10.0, t.text_faint);
    p.line_segment([egui::pos2(x, y + 23.0), egui::pos2(x + w, y + 23.0)],
                   Stroke::new(1.0_f32, t.divider));
}

/// 扩展点行图标：按扩展点语义取字形，同一页内互不同形。
fn extension_point_icon(point: ExtensionPoint) -> MonoIcon {
    match point {
        ExtensionPoint::ContextMenu => MonoIcon::AppsList,
        ExtensionPoint::UiOverlay => MonoIcon::PanelRight,
        ExtensionPoint::ThemeColor => MonoIcon::Color,
        ExtensionPoint::BackgroundImage => MonoIcon::Image,
        ExtensionPoint::DesktopDock => MonoIcon::Desktop,
        ExtensionPoint::FileOperation => MonoIcon::Copy,
        ExtensionPoint::PropertyPage => MonoIcon::Info,
        ExtensionPoint::MenuPatch => MonoIcon::AppsListDetail,
        ExtensionPoint::SettingsPage => MonoIcon::Grid,
        ExtensionPoint::HostChrome => MonoIcon::Maximize,
        ExtensionPoint::UiInject => MonoIcon::PlugConnected,
        ExtensionPoint::UiCustomize => MonoIcon::Options,
        ExtensionPoint::PreviewProvider => MonoIcon::Eye,
        ExtensionPoint::CommandBarButton => MonoIcon::Add,
    }
}

// 插件市场（未安装）

fn market_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    x: f32, w: f32, y: f32, clip: Rect,
) -> f32 {
    let t = d.theme;
    let mut cy = y;
    let market_empty = marketplace().is_empty();

    // 轮播宣传位：无宣传位时高度为 0，不占版面。
    let ch = carousel(d, ui, p, Rect::from_min_size(egui::pos2(x, cy), Vec2::new(w, 196.0)), clip);
    if ch > 0.0 { cy += ch + 18.0; }

    // 仓库状态条
    let sr = Rect::from_min_size(egui::pos2(x, cy), Vec2::new(w, 34.0));
    if sr.intersects(clip) {
        p.rect_filled(sr, CornerRadius::same(7),
                      anim::mix(t.control_bg, t.accent, 0.06));
        let pulse = 0.55 + 0.45 * (d.ctx.input(|i| i.time * 2.2).sin() as f32);
        p.circle_filled(egui::pos2(sr.left() + 16.0, sr.center().y), 4.0,
                        anim::dim(Color32::from_rgb(0xE0, 0xA8, 0x3C), pulse));
        text(p, egui::pos2(sr.left() + 28.0, sr.center().y), Align2::LEFT_CENTER,
             "在线插件仓库 · 尚未接入，市场目录为空", 10.5, t.text_sub);
        text(p, egui::pos2(sr.right() - 14.0, sr.center().y), Align2::RIGHT_CENTER,
             "仓库接口已预留", 10.0, t.text_faint);
    }
    cy += 34.0 + 16.0;

    // 搜索 + 分类
    let search_w = 210.0;
    let search_r = Rect::from_min_size(
        egui::pos2(x + w - search_w, cy), Vec2::new(search_w, 30.0));
    let mut query: String = temp(d.ctx, query_id());
    if search_r.intersects(clip) {
        p.rect_filled(search_r, CornerRadius::same(6), t.control_bg);
        p.rect_stroke(search_r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        let resp = ui.put(search_r,
            egui::TextEdit::singleline(&mut query).font(body_font(11.0))
                .hint_text("搜索插件…").margin(Vec2::new(8.0, 5.0)).frame(false));
        let _ = resp;
    }
    set_temp(d.ctx, query_id(), query.clone());
    let cats = market_categories();
    let mut cat: usize = temp(d.ctx, category_id());
    let mut cx = x;
    for (i, c) in cats.iter().enumerate() {
        let cw = (c.chars().count() as f32 * 11.0 + 22.0).max(50.0);
        let r = Rect::from_min_size(egui::pos2(cx, cy), Vec2::new(cw, 30.0));
        if !r.intersects(clip) { cx += cw + 6.0; continue; }
        let resp = ui.interact(r, ui.id().with(("plug-cat", i)), Sense::click());
        let on = cat == i;
        let hv = anim::fade(d.ctx, ("plug-cat-h", i), resp.hovered() && !on, anim::HOVER);
        let bg = anim::mix(anim::mix(t.control_bg, t.control_hover, hv), t.accent,
                           if on { 1.0 } else { 0.0 });
        p.rect_filled(r, CornerRadius::same(6), bg);
        text(p, r.center(), Align2::CENTER_CENTER, c, 10.5,
             if on { t.on_accent } else { t.text_sub });
        if released_r(d, &resp) { cat = i; }
        cx += cw + 6.0;
    }
    set_temp(d.ctx, category_id(), cat);
    cy += 44.0;

    // 过滤
    let q = query.trim().to_lowercase();
    let mut cards: Vec<Card> = marketplace().iter()
        .filter(|m| {
            let cat_ok = cat == 0 || m.category == cats[cat.min(cats.len() - 1)];
            let q_ok = q.is_empty() || m.name.to_lowercase().contains(&q)
                || m.summary.to_lowercase().contains(&q)
                || m.tags.iter().any(|s| s.to_lowercase().contains(&q));
            cat_ok && q_ok
        })
        .map(Card::from_market).collect();
    // 已安装的插件不重复出现在市场里
    let installed: Vec<String> = d.plugins.all_manifests().iter()
        .map(|m| m.id.clone()).collect();
    cards.retain(|c| !installed.contains(&c.id));

    text(p, egui::pos2(x, cy), Align2::LEFT_CENTER,
         &format!("未安装  {}", cards.len()), 13.0, t.text);
    cy += 22.0;

    let empty_note = if market_empty {
        "市场暂未接入，内置插件见上方"
    } else {
        "没有匹配的插件"
    };
    let (gh, picked) = card_grid(d, ui, p, x, w, cy, &cards, "market", empty_note, clip);
    cy += gh + 16.0;

    // 市场卡片同样打开独立整页详情，保留列表滚动位置由外层页面处理。
    if let Some(id) = picked {
        toast(d, "该插件尚未安装 · 在线仓库接入后可一键获取");
        emit(d, Action::SetPluginDetail(Some(id)));
    }
    // 轮播自动切换需要持续的时间驱动
    if !featured().is_empty() {
        d.ctx.request_repaint_after(Duration::from_millis(100));
    }
    cy - y
}

/// 市场插件的独立整页详情（无动态展开）。
fn market_detail_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    x: f32, w: f32, y: f32, m: &MarketPlugin, clip: Rect,
) -> f32 {
    let t = d.theme;
    let back = Rect::from_min_size(egui::pos2(x, y), Vec2::new(136.0, 30.0));
    if back.intersects(clip) && button(d, ui, p, back, "← 返回插件列表",
                                       "market-back", false, clip) {
        emit(d, Action::SetPluginDetail(None));
    }
    let r = Rect::from_min_size(egui::pos2(x, y + 42.0), Vec2::new(w, 188.0));
    if r.intersects(clip) {
        p.rect_filled(r, CornerRadius::same(10), t.control_bg);
        p.rect_stroke(r, CornerRadius::same(10),
                      Stroke::new(1.0_f32, anim::mix(t.control_border, tint(m.tint), 0.55)),
                      egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(r.min + Vec2::new(16.0, 16.0), Vec2::new(48.0, 48.0));
        p.rect_filled(ir, CornerRadius::same(9), tint(m.tint));
        mono_icon(d, p, icon_of(m.icon),
                  Rect::from_min_size(ir.min + Vec2::new(11.0, 11.0), Vec2::new(26.0, 26.0)),
                  Color32::WHITE);
        let tx = ir.right() + 16.0;
        text(p, egui::pos2(tx, r.top() + 30.0), Align2::LEFT_CENTER,
             &format!("{}  v{}", m.name, m.version), 15.0, t.text);
        text(p, egui::pos2(tx, r.top() + 54.0), Align2::LEFT_CENTER,
             &format!("{}  ·  {}  ·  {} 次安装  ·  ★ {:.1}", m.publisher, m.category,
                      m.downloads, m.rating), 10.5, t.text_sub);
        let mut tag_x = tx;
        for tag in m.tags.iter() {
            let cw = (tag.chars().count() as f32 * 10.0 + 14.0).min(100.0);
            let cr = Rect::from_min_size(egui::pos2(tag_x, r.top() + 70.0), Vec2::new(cw, 20.0));
            p.rect_filled(cr, CornerRadius::same(5),
                          anim::mix(t.control_bg, tint(m.tint), 0.16));
            text(p, cr.center(), Align2::CENTER_CENTER, &fit(p, tag, 9.5, cw - 6.0),
                 9.5, t.text_sub);
            tag_x += cw + 6.0;
        }
        text(p, egui::pos2(r.left() + 16.0, r.top() + 112.0), Align2::LEFT_CENTER,
             &fit(p, m.summary, 11.5, w - 32.0), 11.5, t.text_sub);
        let b1 = Rect::from_min_size(
            egui::pos2(r.right() - 268.0, r.bottom() - 42.0), Vec2::new(116.0, 28.0));
        let b2 = b1.translate(Vec2::new(126.0, 0.0));
        if button(d, ui, p, b1, "复制插件 ID", "copy-id", false, clip) {
            d.ctx.copy_text(m.id.to_owned());
            toast(d, "插件 ID 已复制到剪贴板");
        }
        if button(d, ui, p, b2, "获取插件", "get-plugin", true, clip) {
            toast(d, "在线插件仓库正在接入，敬请期待");
        }
    }
    42.0 + 188.0 + 16.0
}

// 轮播

/// 轮播宣传位。返回实际占用高度：无宣传位时为 0，不绘制任何内容。
fn carousel(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, clip: Rect) -> f32 {
    let slides = featured();
    if slides.is_empty() || !r.intersects(clip) { return 0.0; }
    let t = d.theme;
    let n = slides.len();
    let now = d.ctx.input(|i| i.time);
    let auto = (now / 5.5) as i64;
    let off: i64 = temp(d.ctx, slide_id());
    let idx = (auto + off).rem_euclid(n as i64) as usize;

    p.rect_filled(r, CornerRadius::same(12), t.control_bg);
    // 每一帧把所有 slide 按 fade 值叠画，形成交叉淡入
    for (i, s) in slides.iter().enumerate() {
        let a = anim::fade(d.ctx, ("zf-carousel", i), i == idx, 0.55);
        if a < 0.003 { continue; }
        let base = anim::mix(t.control_bg, tint(s.tint), 0.86);
        p.rect_filled(r, CornerRadius::same(12), anim::dim(base, a));
        // 装饰圆
        p.circle_filled(egui::pos2(r.right() - 78.0, r.top() + 32.0), 108.0,
                        anim::dim(Color32::WHITE, 0.055 * a));
        p.circle_filled(egui::pos2(r.right() - 152.0, r.bottom() - 12.0), 66.0,
                        anim::dim(Color32::WHITE, 0.04 * a));
        let icon_r = Rect::from_min_size(
            egui::pos2(r.right() - 208.0, r.center().y - 44.0), Vec2::new(88.0, 88.0));
        p.rect_filled(icon_r, CornerRadius::same(20),
                      anim::dim(Color32::WHITE, 0.10 * a));
        let mi = marketplace().iter().find(|m| m.id == s.plugin_id)
            .map(|m| icon_of(m.icon)).unwrap_or(MonoIcon::Puzzle);
        mono_icon(d, p, mi,
                  Rect::from_min_size(icon_r.min + Vec2::new(22.0, 22.0), Vec2::new(44.0, 44.0)),
                  anim::dim(Color32::WHITE, 0.92 * a));
        let tx = r.left() + 30.0;
        let tw = (r.width() - 280.0).max(160.0);
        text(p, egui::pos2(tx, r.top() + 40.0), Align2::LEFT_CENTER,
             &fit(p, s.eyebrow, 11.0, tw), 11.0,
             anim::dim(Color32::from_rgb(0xFF, 0xD9, 0x8A), a));
        text(p, egui::pos2(tx, r.top() + 76.0), Align2::LEFT_CENTER,
             &fit(p, s.title, 20.0, tw), 20.0, anim::dim(Color32::WHITE, a));
        text(p, egui::pos2(tx, r.top() + 108.0), Align2::LEFT_CENTER,
             &fit(p, s.subtitle, 11.5, tw), 11.5,
             anim::dim(Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0xCC), a));
        let badge_r = Rect::from_min_size(
            egui::pos2(tx, r.top() + 132.0), Vec2::new(s.badge.chars().count() as f32 * 11.0 + 20.0, 24.0));
        p.rect_filled(badge_r, CornerRadius::same(6),
                      anim::dim(Color32::WHITE, 0.16 * a));
        text(p, badge_r.center(), Align2::CENTER_CENTER, s.badge, 10.5,
             anim::dim(Color32::WHITE, a));
    }
    p.rect_stroke(r, CornerRadius::same(12),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);

    // 左右箭头
    for dir in [true, false] {
        let ar = Rect::from_center_size(
            egui::pos2(if dir { r.left() + 14.0 } else { r.right() - 14.0 }, r.center().y),
            Vec2::new(26.0, 40.0));
        let resp = ui.interact(ar, ui.id().with(("carousel-arrow", dir)), Sense::click());
        let hv = anim::fade(d.ctx, ("carousel-arrow-h", dir), resp.hovered(), anim::HOVER);
        p.rect_filled(ar, CornerRadius::same(6),
                      anim::dim(Color32::from_rgb(0x10, 0x10, 0x14), 0.18 + hv * 0.32));
        mono_icon(d, p, if dir { MonoIcon::ArrowLeft } else { MonoIcon::ArrowRight },
                  Rect::from_center_size(ar.center(), Vec2::new(16.0, 16.0)),
                  anim::dim(Color32::WHITE, 0.75 + hv * 0.25));
        if released_r(d, &resp) {
            let delta = if dir { n as i64 - 1 } else { 1 };
            set_temp(d.ctx, slide_id(), off.wrapping_add(delta));
        }
    }

    // 指示点
    let dots_w = n as f32 * 22.0;
    let dx = r.center().x - dots_w * 0.5;
    for i in 0..n {
        let dr = Rect::from_min_size(
            egui::pos2(dx + i as f32 * 22.0, r.bottom() - 16.0), Vec2::new(16.0, 4.0));
        let resp = ui.interact(dr, ui.id().with(("carousel-dot", i)), Sense::click());
        let on = i == idx;
        p.rect_filled(dr, CornerRadius::same(2),
                      if on { Color32::WHITE } else {
                          Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x55)
                      });
        if released_r(d, &resp) {
            let delta = i as i64 - idx as i64;
            set_temp(d.ctx, slide_id(), off.wrapping_add(delta));
        }
    }
    r.height()
}
#[cfg(test)]
mod extension_point_icon_tests {
    use super::*;

    /// 同一详情页里不同扩展点不得同形，也不得与分区标题字形重复。
    #[test]
    fn extension_points_use_distinct_glyphs() {
        let mut seen: Vec<&'static str> = Vec::new();
        for point in ExtensionPoint::ALL {
            let glyph = extension_point_icon(point);
            assert!(!matches!(glyph, MonoIcon::Puzzle | MonoIcon::Link | MonoIcon::Settings),
                    "{} 与分区标题同形", point.key());
            assert!(!seen.contains(&glyph.key()), "扩展点同形：{} → {}",
                    point.key(), glyph.key());
            seen.push(glyph.key());
        }
        assert_eq!(seen.len(), ExtensionPoint::ALL.len());
    }
}
