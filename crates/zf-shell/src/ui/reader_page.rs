//! 内置文档阅读器页面：Office 风格功能区 + 两个可直接编辑的预览模式。
//!
//! 数据来自 `zenfile_plugins.dll`（解码、Markdown 结构、编码回写、导出）。
//! 本模块负责：功能区、排版渲染（原生 LaTeX / 本地图片 / 稳定表格）、
//! 源码编辑（语法着色 / 补全 / 配对 / 实时保存）、排版视图原地编辑、
//! txt / md 分离的右键菜单。

#![allow(clippy::too_many_arguments)]

use std::path::{Path, PathBuf};

use egui::{Align2, Color32, ColorImage, CornerRadius, Id, Order, Rect, RichText,
           Sense, Stroke, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2};
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::widgets::text_edit::TextEditState;
use serde_json::Value;
use zenfile_core::model::Action;

use super::reader_completion;
use super::reader_highlight::{self, Syntax};
use super::reader_latex;
use super::*;

const IMG_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp", "tga", "ico"];
const TAB_H: f32 = 28.0;
const RIBBON_H: f32 = 48.0;

#[derive(Clone, Copy)]
struct Flags {
    math: bool, wrap: bool, auto_save: bool,
    highlight: bool, pair: bool, completion: bool,
}

fn setting(d: &Draw, key: &str, fallback: &str) -> String {
    d.plugins.all_manifests().iter()
        .find(|m| m.id == "zenfile.reader")
        .and_then(|m| m.setting(key))
        .map(|s| s.value.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn flags(d: &Draw) -> Flags {
    Flags {
        math: setting(d, "math_enabled", "1") != "0",
        wrap: setting(d, "word_wrap", "1") != "0",
        auto_save: setting(d, "auto_save", "1") != "0",
        highlight: setting(d, "syntax_highlight", "1") != "0",
        pair: setting(d, "auto_pair", "1") != "0",
        completion: setting(d, "completion", "1") != "0",
    }
}

fn span_text(v: &[Value]) -> String {
    v.iter().map(|s| match s["t"].as_str().unwrap_or("") {
        "t" | "c" | "l" | "img" | "m" => s["v"].as_str().unwrap_or("").to_owned(),
        "b" | "i" => span_text(s["s"].as_array().map(Vec::as_slice).unwrap_or(&[])),
        _ => String::new(),
    }).collect()
}

fn byte_at(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(i, _)| i).unwrap_or(s.len())
}

fn pair_for(c: char) -> Option<char> {
    match c {
        '(' => Some(')'), '[' => Some(']'), '{' => Some('}'),
        '"' => Some('"'), '\'' => Some('\''), '`' => Some('`'),
        '*' => Some('*'), '$' => Some('$'), _ => None,
    }
}
fn is_closer(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '"' | '\'' | '`' | '*' | '$')
}

// ---------------------------------------------------------------------------
// 图片：纹理缓存在 App 中，避免 egui temp 数据被清理造成逐帧重解码闪烁
// ---------------------------------------------------------------------------

fn resolve_image(doc: &Path, url: &str) -> Option<PathBuf> {
    let u = url.trim();
    if u.starts_with("http://") || u.starts_with("https://") || u.starts_with("data:") {
        return None;
    }
    let raw = u.strip_prefix("file://").unwrap_or(u);
    let p = PathBuf::from(raw);
    let full = if p.is_absolute() { p }
               else { doc.parent().unwrap_or_else(|| Path::new(".")).join(&p) };
    let ext = full.extension().map(|x| x.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !IMG_EXT.contains(&ext.as_str()) { return None; }
    Some(full)
}

fn load_image(d: &mut Draw<'_>, path: &Path, max_w: f32)
    -> Option<(TextureHandle, u32, u32)> {
    if let Some(v) = d.reader_images.get(path) { return v.clone(); }
    // 媒体层 thumbnail 会把小图放大到上限；原始宽高单独留着用于显示尺寸，
    // 保证小图按自然比例呈现、不被拉伸或撑出可视区。
    let loaded = crate::loader::image_preview(
        path, (max_w as u32).clamp(64, 1600), 1200)
        .and_then(|(rgba, w, h, ow, oh)| {
            if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
                return None;
            }
            let img = ColorImage::from_rgba_unmultiplied(
                [w as usize, h as usize], &rgba);
            let tex = d.ctx.load_texture(
                path.to_string_lossy(), img, TextureOptions::LINEAR);
            Some((tex, ow.max(1), oh.max(1)))
        });
    d.reader_images.insert(path.to_path_buf(), loaded.clone());
    loaded
}

fn paint_image(ui: &mut Ui, d: &mut Draw<'_>, doc: &Path, url: &str, alt: &str,
               size: f32, max_w: f32) {
    let t = d.theme;
    let Some(path) = resolve_image(doc, url) else {
        let label = format!("外部图片：{}", if alt.is_empty() { url } else { alt });
        ui.label(RichText::new(fit(ui.painter(), &label, size * 0.9, max_w))
            .size(size * 0.9).color(t.text_faint));
        return;
    };
    let Some((tex, ow, oh)) = load_image(d, &path, max_w) else {
        let (r, _) = ui.allocate_exact_size(
            Vec2::new((max_w * 0.35).clamp(120.0, 320.0), size * 3.0), Sense::hover());
        ui.painter().rect_filled(r, CornerRadius::same(6), t.control_bg);
        ui.painter().rect_stroke(r, CornerRadius::same(6),
            Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        return;
    };
    // 按原始宽高等比缩放，永不放大；宽、高上限使用同一个系数，避免变形。
    let mut w = (ow as f32).min(max_w);
    let mut h = w * oh as f32 / ow as f32;
    let cap_h = (size * 22.0).max(300.0);
    let k = (max_w / w).min(cap_h / h).min(1.0);
    w *= k;
    h *= k;
    // 图片按块级元素独占一行绘制，不参与 horizontal_wrapped 的行盒计算。
    // 强制使用自己算出的尺寸：allocate_exact_size 在 Justified 布局下会把
    // 返回的矩形横向拉满，导致图片被拉伸变形。
    let (slot, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let r = Rect::from_min_size(slot.min, Vec2::new(w, h));
    ui.painter().rect_filled(r, CornerRadius::same(6), t.control_bg);
    ui.painter().image(tex.id(), r,
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE);
    if !alt.is_empty() {
        let (cr, _) = ui.allocate_exact_size(Vec2::new(w, size * 1.3), Sense::hover());
        let cap = Rect::from_min_size(cr.min, Vec2::new(w, size * 1.3));
        text(ui.painter(), cap.center(), Align2::CENTER_CENTER,
             &fit(ui.painter(), alt, size * 0.8, w), size * 0.8, t.text_faint);
    }
}

// ---------------------------------------------------------------------------
// 排版渲染
// ---------------------------------------------------------------------------

fn paint_spans(ui: &mut Ui, spans: &[Value], size: f32, d: &mut Draw<'_>,
               f: Flags) {
    let t = d.theme;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for s in spans {
            match s["t"].as_str().unwrap_or("") {
                "t" => {
                    ui.label(RichText::new(s["v"].as_str().unwrap_or(""))
                        .size(size).color(t.text));
                }
                "b" => {
                    let v = span_text(s["s"].as_array().map(Vec::as_slice).unwrap_or(&[]));
                    ui.label(RichText::new(v).strong().size(size).color(t.text));
                }
                "i" => {
                    let v = span_text(s["s"].as_array().map(Vec::as_slice).unwrap_or(&[]));
                    ui.label(RichText::new(v).italics().size(size).color(t.text));
                }
                "c" => {
                    let v = s["v"].as_str().unwrap_or("");
                    let job = LayoutJob::simple_singleline(
                        v.to_owned(), egui::FontId::monospace(size * 0.92), t.accent);
                    let galley = ui.painter().layout_job(job);
                    let (r, _) = ui.allocate_exact_size(
                        Vec2::new(galley.size().x + 10.0, size * 1.6), Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::same(4), t.control_bg);
                    ui.painter().galley(
                        egui::pos2(r.left() + 5.0, r.center().y - galley.size().y / 2.0),
                        galley, t.accent);
                }
                "l" => {
                    let v = s["v"].as_str().unwrap_or("");
                    let url = s["u"].as_str().unwrap_or("").to_owned();
                    let resp = ui.label(RichText::new(v).size(size).color(t.accent).underline());
                    if resp.clicked() && !url.is_empty() {
                        let _ = std::thread::Builder::new()
                            .name("zf-reader-link".into()).stack_size(256 * 1024)
                            .spawn(move || { let _ = open::that(&url); });
                    }
                }
                "img" => {
                    // 图片由 paint_blocks 统一按块级绘制；这里不输出任何占位文字。
                }
                "m" => {
                    let tex = s["v"].as_str().unwrap_or("");
                    if !f.math || tex.is_empty() {
                        ui.label(RichText::new(format!("${tex}$")).monospace()
                            .size(size * 0.92).color(t.text_sub));
                        continue;
                    }
                    let z = size * 1.08;
                    let (w, h) = reader_latex::measure(ui.painter(), tex, z);
                    let bl = reader_latex::baseline(ui.painter(), tex, z);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                    // 公式盒与正文共用行基线，分子/分母/上下标不再上下漂移。
                    let base_y = r.top() + bl.max(h * 0.5);
                    reader_latex::paint(ui.painter(), tex, r.left(), base_y, z, t.text);
                }
                _ => {}
            }
        }
    });
}

/// 稳定绘制的表格：不用 egui::Grid（其 id 随克隆的 Vec 指针每帧变化，
/// 会导致状态重置与闪烁）。手工计算列宽、绘制表头/行底/网格线。
fn paint_table(ui: &mut Ui, head: &[Value], rows: &[Value], size: f32,
               d: &mut Draw<'_>, doc: &Path, f: Flags, max_w: f32) {
    let t = d.theme;
    let cols = head.len().max(1);
    let col_w = (max_w / cols as f32).max(56.0);
    let row_h = size * 1.9;
    let total_h = (rows.len() + 1) as f32 * row_h + 2.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(max_w, total_h), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), t.control_bg);
    // 表头
    let hr = Rect::from_min_size(r.left_top(), Vec2::new(max_w, row_h));
    p.rect_filled(hr, CornerRadius::same(6), anim::dim(t.accent, 0.16));
    for (i, c) in head.iter().enumerate() {
        let x = r.left() + i as f32 * col_w;
        let label = span_text(c.as_array().map(Vec::as_slice).unwrap_or(&[]));
        text(p, egui::pos2(x + 9.0, hr.center().y), Align2::LEFT_CENTER,
             &fit(p, &label, size * 0.96, col_w - 14.0), size * 0.96, t.text);
        if i > 0 {
            p.line_segment([egui::pos2(x, hr.top()), egui::pos2(x, hr.bottom())],
                Stroke::new(1.0_f32, t.control_border));
        }
    }
    p.line_segment([hr.left_bottom(), hr.right_bottom()],
        Stroke::new(1.0_f32, t.control_border));
    // 数据行
    for (ri, row) in rows.iter().enumerate() {
        let top = hr.bottom() + ri as f32 * row_h;
        let rr = Rect::from_min_size(egui::pos2(r.left(), top), Vec2::new(max_w, row_h));
        if ri % 2 == 1 { p.rect_filled(rr, CornerRadius::ZERO,
            anim::dim(t.row_hover, 0.45)); }
        let cells = row.as_array().cloned().unwrap_or_default();
        for i in 0..cols {
            let x = r.left() + i as f32 * col_w;
            let label = cells.get(i).map(|c| span_text(
                c.as_array().map(Vec::as_slice).unwrap_or(&[])))
                .unwrap_or_default();
            text(p, egui::pos2(x + 9.0, rr.center().y), Align2::LEFT_CENTER,
                 &fit(p, &label, size, col_w - 14.0), size, t.text_sub);
            if i > 0 {
                p.line_segment([egui::pos2(x, rr.top()), egui::pos2(x, rr.bottom())],
                    Stroke::new(1.0_f32, t.control_border));
            }
        }
        p.line_segment([rr.left_bottom(), rr.right_bottom()],
            Stroke::new(1.0_f32, t.control_border));
    }
    let _ = (doc, f);
}

fn paint_math_block(ui: &mut Ui, tex: &str, size: f32, d: &Draw<'_>, f: Flags) {
    let t = d.theme;
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, size * 2.6), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(8), anim::dim(t.control_bg, 0.7));
    ui.painter().rect_stroke(r, CornerRadius::same(8),
        Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    if !f.math {
        text(ui.painter(), r.center(), Align2::CENTER_CENTER,
             &format!("$$ {tex} $$"), size * 0.9, t.text_sub);
        return;
    }
    let z = size * 1.3;
    let (fw, fh) = reader_latex::measure(ui.painter(), tex, z);
    let bl = reader_latex::baseline(ui.painter(), tex, z);
    let x = r.left() + ((r.width() - fw) / 2.0).max(0.0);
    let top = r.center().y - fh * 0.5;
    reader_latex::paint(ui.painter(), tex, x, top + bl, z, t.text);
}

fn paint_blocks(ui: &mut Ui, blocks: &[Value], size: f32, d: &mut Draw<'_>,
                doc: &Path, doc_text: &str, f: Flags,
                rects: &mut Vec<(usize, usize, Rect)>, interactive: bool) {
    let t = d.theme;
    let max_w = ui.available_width().max(200.0);
    for (idx, b) in blocks.iter().enumerate() {
        let before = ui.cursor().min;
        let ln = b.get("ln").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        // 正在编辑的块：直接在该块位置显示输入框，输入即实时写回。
        let inline = d.reader_inline.as_ref().filter(|x| x.0 == idx)
            .map(|x| (x.2.clone(), x.3));
        if let Some((mut draft, focus)) = inline {
            let id = ui.id().with(("zf-reader-inline", doc, idx));
            if focus {
                ui.ctx().memory_mut(|m| m.request_focus(id));
                if let Some(x) = d.reader_inline.as_mut() { x.3 = false; }
            }
            let w = max_w.max(200.0);
            let rows = (draft.split('\n').count() + 1).clamp(2, 14);
            let r = Rect::from_min_size(ui.cursor().min,
                Vec2::new(w, (rows as f32 * size * 1.5 + 16.0).max(54.0)));
            ui.painter().rect_filled(r, CornerRadius::same(6), d.theme.control_bg);
            ui.painter().rect_stroke(r, CornerRadius::same(6),
                Stroke::new(1.0_f32, d.theme.accent), egui::StrokeKind::Inside);
            let resp = ui.add_sized(Vec2::new(w - 16.0, r.height() - 10.0),
                egui::TextEdit::multiline(&mut draft)
                    .id(id)
                    .code_editor()
                    .desired_rows(rows)
                    .hint_text("直接编辑本段 Markdown 源码…"));
            if resp.changed() {
                emit(d, Action::ReaderInlineChange(draft.clone()));
            }
            let keys = d.ctx.input(|i| (
                i.key_pressed(egui::Key::Escape),
                i.modifiers.ctrl && i.key_pressed(egui::Key::Enter),
            ));
            if keys.0 { emit(d, Action::CancelReaderInline); }
            if keys.1 { emit(d, Action::ApplyReaderInline(draft.clone())); }
            rects.push((idx, ln, r));
            ui.add_space(6.0);
            continue;
        }
        match b["k"].as_str().unwrap_or("") {
            "h" => {
                let n = b["n"].as_u64().unwrap_or(1) as f32;
                let z = (size * (1.95 - n * 0.13)).max(size * 1.08);
                let v = span_text(b["s"].as_array().map(Vec::as_slice).unwrap_or(&[]));
                ui.add_space(12.0);
                ui.label(RichText::new(v).size(z).strong().color(t.text));
                if n <= 2.0 {
                    let (r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().line_segment([r.left_top(), r.right_top()],
                        Stroke::new(1.0_f32, anim::dim(t.accent, 0.5)));
                }
                ui.add_space(4.0);
            }
            "p" => {
                let spans = b["s"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let images: Vec<&Value> = spans.iter()
                    .filter(|s| s["t"].as_str() == Some("img")).collect();
                let texts: Vec<&Value> = spans.iter()
                    .filter(|s| s["t"].as_str() != Some("img")
                        && !s["v"].as_str().unwrap_or("").trim().is_empty()).collect();
                ui.add_space(5.0);
                // 文字部分先按行盒绘制，图片一律按块级元素单独绘制。
                if !texts.is_empty() {
                    let text_only: Vec<Value> = texts.iter().map(|v| (*v).clone()).collect();
                    paint_spans(ui, &text_only, size, d, f);
                }
                for s in images {
                    paint_image(ui, d, doc,
                        s["u"].as_str().unwrap_or(""),
                        s["v"].as_str().unwrap_or(""), size, max_w);
                }
                ui.add_space(2.0);
            }
            "code" => {
                let lang = b["lang"].as_str().unwrap_or("");
                let code = b["v"].as_str().unwrap_or("");
                ui.add_space(9.0);
                let w = ui.available_width();
                let lines = code.split('\n').count().max(1);
                let h = lines as f32 * size * 1.5 + 26.0;
                let (r, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(8), t.chrome);
                ui.painter().rect_stroke(r, CornerRadius::same(8),
                    Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
                if !lang.is_empty() {
                    text(ui.painter(), egui::pos2(r.left() + 12.0, r.top() + 11.0),
                         Align2::LEFT_CENTER, lang, size * 0.72, t.accent);
                }
                let syn = if lang.is_empty() { Syntax::Plain }
                          else { reader_highlight::syntax_for_lang(lang) };
                let job = reader_highlight::job(code, syn, &t, size * 0.88, false);
                let galley = ui.painter().layout_job(job);
                ui.painter().galley(
                    egui::pos2(r.left() + 12.0,
                               r.top() + if lang.is_empty() { 10.0 } else { 26.0 }),
                    galley, t.text);
                ui.add_space(9.0);
            }
            "q" => {
                let inner = b["b"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let start = ui.cursor().min;
                ui.indent("zf-reader-quote", |ui| {
                    paint_blocks(ui, inner, size * 0.98, d, doc, doc_text, f,
                                 rects, false);
                });
                let end = ui.cursor().min;
                ui.painter().line_segment(
                    [egui::pos2(start.x + 3.0, start.y + 3.0),
                     egui::pos2(start.x + 3.0, end.y - 3.0)],
                    Stroke::new(3.0_f32, anim::dim(t.accent, 0.8)));
            }
            "li" => {
                let ordered = b["o"].as_u64().unwrap_or(0) != 0;
                let items = b["i"].as_array().cloned().unwrap_or_default();
                ui.add_space(4.0);
                for (i, item) in items.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let bullet = if ordered { format!("{}. ", i + 1) } else { "•  ".into() };
                        ui.label(RichText::new(bullet).size(size).color(t.accent));
                        paint_spans(ui, item.as_array().map(Vec::as_slice).unwrap_or(&[]),
                                    size, d, f);
                    });
                }
                ui.add_space(4.0);
            }
            "hr" => { ui.add_space(8.0); ui.separator(); ui.add_space(4.0); }
            "tb" => {
                ui.add_space(8.0);
                paint_table(ui,
                    b["h"].as_array().map(Vec::as_slice).unwrap_or(&[]),
                    b["r"].as_array().map(Vec::as_slice).unwrap_or(&[]),
                    size, d, doc, f, max_w);
                ui.add_space(8.0);
            }
            "math" => {
                ui.add_space(8.0);
                paint_math_block(ui, b["v"].as_str().unwrap_or(""), size, d, f);
                ui.add_space(8.0);
            }
            _ => {}
        }
        let after = ui.cursor().min;
        let hit = Rect::from_min_max(
            before, egui::pos2(ui.max_rect().right(), after.y.max(before.y + 8.0)));
        rects.push((idx, ln, hit));
        // 关键：交互矩形与绘制矩形在同一 Ui 坐标系，滚动后也依然命中。
        // 之前在外部用 pointer.latest_pos() 与内容矩形比对，滚动时永远失败，
        // 这就是「排版视图压根不能编辑」的根因。
        if interactive {
            let resp = ui.interact(hit,
                ui.id().with(("zf-reader-block", doc, idx)), Sense::click());
            let bh = anim::fade(d.ctx, ("zf-reader-block-h", doc, idx), resp.hovered(), anim::HOVER);
            if bh > 0.001 {
                ui.painter().rect_stroke(hit.shrink(1.0), CornerRadius::same(4),
                    Stroke::new(1.0_f32, anim::dim(d.theme.accent, 0.45 * bh)),
                    egui::StrokeKind::Inside);
            }
            if resp.clicked() {
                let lines: Vec<&str> = doc_text.split('\n').collect();
                let end = blocks.get(idx + 1)
                    .and_then(|q| q.get("ln")).and_then(|v| v.as_u64())
                    .map(|n| (n as usize).min(lines.len()))
                    .unwrap_or(lines.len());
                let lo = ln.min(lines.len());
                let hi = end.max(lo).min(lines.len());
                emit(d, Action::StartReaderInline {
                    block: idx, ln, text: lines[lo..hi].join("\n"),
                });
            }
        }
    }
}

fn source_text(text: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i >= 4000 { out.push_str("\n（仅显示前 4000 行）"); break; }
        if i > 0 { out.push('\n'); }
        out.push_str(line);
    }
    out
}

// ---------------------------------------------------------------------------
// Office 风格功能区
// ---------------------------------------------------------------------------

fn rbtn(d: &Draw, ui: &mut Ui, p: &egui::Painter, x: &mut f32, y: f32,
        w: f32, label: &str, active: bool, action: Action,
        actions: &mut Vec<Action>) {
    let t = d.theme;
    let r = Rect::from_min_size(egui::pos2(*x, y), Vec2::new(w, 28.0));
    let resp = ui.interact(r, ui.id().with(("zf-ribbon", label)), Sense::click());
    let hv = anim::fade(d.ctx, ("zf-ribbon-h", label), resp.hovered(), anim::HOVER);
    let bg = if active { t.accent }
             else { anim::mix(t.control_bg, t.control_hover, hv) };
    p.rect_filled(r, CornerRadius::same(5), bg);
    p.rect_stroke(r, CornerRadius::same(5),
        Stroke::new(1.0_f32, if active { t.accent } else { t.control_border }),
        egui::StrokeKind::Inside);
    text(p, r.center(), Align2::CENTER_CENTER, label, 11.0,
         if active { t.on_accent } else { t.text_sub });
    if released_r(d, &resp) { actions.push(action); }
    *x += w + 4.0;
}

fn rsep(p: &egui::Painter, x: &mut f32, y: f32, t: Theme) {
    p.line_segment([egui::pos2(*x + 5.0, y + 5.0), egui::pos2(*x + 5.0, y + 38.0)],
        Stroke::new(1.0_f32, t.control_border));
    *x += 14.0;
}

/// 兼容保留：功能区已不再绘制分组标题。
#[allow(dead_code)]
fn group_caption(p: &egui::Painter, x0: f32, x1: f32, y: f32, label: &str, t: Theme) {
    if x1 > x0 + 12.0 {
        text(p, egui::pos2(x0 + 2.0, y), Align2::LEFT_CENTER,
             label, 9.0, t.text_faint);
    }
}

fn ribbon_checkbox(d: &Draw, ui: &mut Ui, x: &mut f32, y: f32, label: &str,
                   on: bool, action: Action, actions: &mut Vec<Action>) {
    let t = d.theme;
    let r = Rect::from_min_size(egui::pos2(*x, y + 3.0), Vec2::new(112.0, 22.0));
    let resp = ui.interact(r, ui.id().with(("zf-ribbon-chk", label)), Sense::click());
    let box_r = Rect::from_min_size(egui::pos2(r.left(), r.center().y - 8.0),
                                    Vec2::new(16.0, 16.0));
    let on_col = anim::mix(t.accent, t.chrome, 0.18);
    ui.painter().rect_filled(box_r, CornerRadius::same(3),
        if on { on_col } else { t.control_bg });
    ui.painter().rect_stroke(box_r, CornerRadius::same(3),
        Stroke::new(1.0_f32, if on { on_col } else { t.control_border }),
        egui::StrokeKind::Inside);
    if on {
        // 自绘对勾：字体里没有可靠的勾选字形（微软雅黑缺 U+2713）。
        let c = box_r.center();
        let s = 5.0;
        ui.painter().add(egui::Shape::line(vec![
            egui::pos2(c.x - s, c.y),
            egui::pos2(c.x - s * 0.25, c.y + s * 0.6),
            egui::pos2(c.x + s, c.y - s * 0.6),
        ], Stroke::new(1.4_f32, t.on_accent)));
    }
    text(ui.painter(), egui::pos2(box_r.right() + 6.0, r.center().y),
         Align2::LEFT_CENTER, label, 11.0, t.text_sub);
    if released_r(d, &resp) { actions.push(action); }
    *x += 116.0;
}

fn draw_ribbon(d: &Draw, ui: &mut Ui, rect: Rect, markdown: bool,
               f: Flags, doc_name: &str, save: &str, save_color: Color32,
               actions: &mut Vec<Action>) {
    let t = d.theme;
    let p = ui.painter().clone();
    let tab_r = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TAB_H));
    let cmd_r = Rect::from_min_size(
        egui::pos2(rect.left(), tab_r.bottom()), Vec2::new(rect.width(), RIBBON_H));
    p.rect_filled(tab_r, CornerRadius::ZERO, t.chrome);
    p.rect_filled(cmd_r, CornerRadius::ZERO, anim::mix(t.chrome, t.list_bg, 0.45));
    p.line_segment([tab_r.left_bottom(), tab_r.right_bottom()],
        Stroke::new(1.0_f32, t.border));
    p.line_segment([cmd_r.left_bottom(), cmd_r.right_bottom()],
        Stroke::new(1.0_f32, t.border));

    // 标签页
    let tabs = ["开始", "插入", "视图", "文件"];
    let mut tx = rect.left() + 10.0;
    for (i, name) in tabs.iter().enumerate() {
        let w = 58.0;
        let r = Rect::from_min_size(egui::pos2(tx, tab_r.top() + 2.0),
                                    Vec2::new(w, TAB_H - 4.0));
        let resp = ui.interact(r, ui.id().with(("zf-ribbon-tab", i)), Sense::click());
        let on = d.reader_tab as usize == i;
        let hv = anim::fade(d.ctx, ("zf-ribbon-tab-h", i), resp.hovered() && !on, anim::HOVER);
        if on { p.rect_filled(r, CornerRadius::same(4), anim::dim(t.accent, 0.16)); }
        else if hv > 0.001 {
            p.rect_filled(r, CornerRadius::same(4), anim::dim(t.row_hover, hv));
        }
        text(&p, r.center(), Align2::CENTER_CENTER, name, 11.5,
             if on { t.accent } else { t.text_sub });
        if on {
            p.rect_filled(Rect::from_min_size(
                egui::pos2(r.left() + 8.0, r.bottom() - 2.0), Vec2::new(w - 16.0, 2.0)),
                CornerRadius::ZERO, t.accent);
        }
        if released_r(d, &resp) { actions.push(Action::SetReaderTab(i as u8)); }
        tx += w + 2.0;
    }
    // 右侧：文档名 + 保存状态
    let right = format!("{}   {}", fit(&p, doc_name, 10.5, 280.0), save);
    text(&p, egui::pos2(tab_r.right() - 12.0, tab_r.center().y),
         Align2::RIGHT_CENTER, &right, 10.5,
         if save.starts_with('×') { save_color } else { t.text_faint });

    // 命令行
    let y = cmd_r.top() + 5.0;
    let mut x = cmd_r.left() + 12.0;
    match d.reader_tab {
        0 => {
            let view = d.reader_view;
            rbtn(d, ui, &p, &mut x, y, 52.0, "排版", view == 0,
                 Action::SetReaderView(0), actions);
            rbtn(d, ui, &p, &mut x, y, 52.0, "源码", view == 1,
                 Action::SetReaderView(1), actions);
            rsep(&p, &mut x, y, t);
            rbtn(d, ui, &p, &mut x, y, 34.0, "A-", false,
                 Action::SetReaderFont(d.reader_font - 1.0), actions);
            rbtn(d, ui, &p, &mut x, y, 34.0, "A+", false,
                 Action::SetReaderFont(d.reader_font + 1.0), actions);
            rsep(&p, &mut x, y, t);
            ribbon_checkbox(d, ui, &mut x, y, "自动保存", f.auto_save,
                Action::SetReaderAutoSave(!f.auto_save), actions);
            rbtn(d, ui, &p, &mut x, y, 66.0, "立即保存", false,
                 Action::ReaderSaveNow, actions);
        }
        1 => {
            rbtn(d, ui, &p, &mut x, y, 52.0, "标题", false,
                 Action::ReaderInsert("## 新标题\n".into()), actions);
            rbtn(d, ui, &p, &mut x, y, 48.0, "粗体", false,
                 Action::ReaderWrap { before: "**".into(), after: "**".into() }, actions);
            rbtn(d, ui, &p, &mut x, y, 48.0, "斜体", false,
                 Action::ReaderWrap { before: "*".into(), after: "*".into() }, actions);
            rbtn(d, ui, &p, &mut x, y, 52.0, "代码", false,
                 Action::ReaderInsert("\n```rust\n\n```\n".into()), actions);
            rsep(&p, &mut x, y, t);
            rbtn(d, ui, &p, &mut x, y, 48.0, "链接", false,
                 Action::ReaderWrap { before: "[".into(), after: "](https://)".into() }, actions);
            rbtn(d, ui, &p, &mut x, y, 48.0, "表格", false,
                 Action::ReaderInsert("\n| 列 1 | 列 2 |\n| --- | --- |\n| 值 | 值 |\n".into()), actions);
            rbtn(d, ui, &p, &mut x, y, 48.0, "公式", false,
                 Action::ReaderWrap { before: "$".into(), after: "$".into() }, actions);
            rsep(&p, &mut x, y, t);
            if markdown {
                rbtn(d, ui, &p, &mut x, y, 62.0, "本地图片", false,
                     Action::SetReaderImagePicker(true), actions);
            }
        }
        2 => {
            let enc_list = d.reader_enc_list.clone();
            let cur = d.reader_enc.clone();
            let cr = Rect::from_min_size(egui::pos2(x, y), Vec2::new(126.0, 28.0));
            let mut enc_actions = Vec::new();
            ui.allocate_new_ui(UiBuilder::new().max_rect(cr), |ui| {
                egui::ComboBox::from_id_salt("zf-reader-encoding")
                    .width(126.0)
                    .selected_text(enc_list.iter()
                        .find(|e| e.key == if cur.is_empty() { "auto" } else { &cur })
                        .map(|e| e.name.as_str()).unwrap_or("自动检测"))
                    .show_ui(ui, |ui| {
                        for e in &enc_list {
                            let on = cur == e.key || (cur.is_empty() && e.key == "auto");
                            if ui.selectable_label(on, &e.name).clicked() {
                                enc_actions.push(Action::SetReaderEncoding(
                                    if e.key == "auto" { String::new() } else { e.key.clone() }));
                            }
                        }
                    });
            });
            actions.extend(enc_actions);
            x += 132.0;
            rsep(&p, &mut x, y, t);
            for (key, label, on) in [
                ("word_wrap", "自动换行", f.wrap),
                ("syntax_highlight", "语法高亮", f.highlight),
                ("auto_pair", "符号配对", f.pair),
                ("completion", "关键词补全", f.completion),
                ("math_enabled", "公式渲染", f.math),
            ] {
                let w = 66.0;
                rbtn(d, ui, &p, &mut x, y, w, label, on,
                     Action::SetPluginSetting {
                         plugin: "zenfile.reader".into(), key: key.into(),
                         value: if on { "0".into() } else { "1".into() },
                     }, actions);
            }
        }
        _ => {
            for (fmt, label) in [("pdf", "PDF"), ("html", "HTML"),
                                 ("md", "Markdown"), ("txt", "TXT")] {
                rbtn(d, ui, &p, &mut x, y, if fmt == "md" { 78.0 } else { 54.0 },
                     label, false, Action::ReaderExport(fmt.into()), actions);
            }
            rsep(&p, &mut x, y, t);
            rbtn(d, ui, &p, &mut x, y, 92.0, "系统程序打开", false,
                 Action::OpenExternal { path: d.reader_doc.as_ref()
                     .map(|x| x.path.clone()).unwrap_or_default() }, actions);
            if let Some((ok, msg)) = d.reader_export_status.clone() {
                text(&p, egui::pos2(x + 12.0, y + 14.0), Align2::LEFT_CENTER,
                     &fit(&p, &msg, 10.0, 340.0), 10.0,
                     if ok { t.accent } else { t.danger });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 源码视图（直接可编辑）
// ---------------------------------------------------------------------------

fn draw_editor(d: &mut Draw, ui: &mut Ui, body: Rect, src: &Path,
               syn: Syntax, f: Flags, font: f32) {
    let t = d.theme;
    let size = (font * 0.94).clamp(11.0, 26.0);
    let id = Id::new(("zf-reader-editor", src.to_string_lossy().into_owned()));
    let Some(edit) = d.reader_edit.as_mut() else { return; };

    if edit.focus_pending {
        d.ctx.memory_mut(|m| m.request_focus(id));
        edit.focus_pending = false;
    }
    if edit.sync_caret {
        let (a, b) = edit.caret;
        let mut st = TextEditState::load(d.ctx, id).unwrap_or_default();
        st.cursor.set_char_range(Some(
            CCursorRange::two(CCursor::new(a), CCursor::new(b))));
        st.store(d.ctx, id);
        edit.sync_caret = false;
    }

    let highlight = f.highlight;
    let mut layouter = |ui: &Ui, buf: &str, wrap: f32| {
        let mut j = if highlight {
            reader_highlight::job(buf, syn, &t, size, false)
        } else {
            let mut j = LayoutJob::default();
            j.append(buf, 0.0, egui::text::TextFormat {
                font_id: egui::FontId::monospace(size), color: t.text,
                ..Default::default()
            });
            j
        };
        j.wrap.max_width = wrap;
        ui.fonts(|fonts| fonts.layout_job(j))
    };

    let lines = edit.text.split('\n').count().max(2);
    // 短文档也必须让输入框占满整个可视编辑区，否则点击空白处无法聚焦；
    // 长文档按内容行数撑开，由外层 ScrollArea 负责滚动。
    let visible = (body.height() / (size * 1.5)).floor().clamp(4.0, 120.0) as usize;
    let rows = (lines + 2).max(visible).min(4000);
    let before = edit.text.len();
    let out = egui::TextEdit::multiline(&mut edit.text)
        .id(id)
        .code_editor()
        .desired_width(body.width() - 8.0)
        .desired_rows(rows)
        .layouter(&mut layouter)
        .show(ui);
    if out.response.changed() || edit.text.len() != before { edit.mark_dirty(); }
    let caret_range = out.state.cursor.range(&out.galley);
    let caret = caret_range.as_ref().map(|r| r.primary.ccursor.index)
        .unwrap_or(edit.caret.0);
    if let Some(c) = out.state.cursor.char_range() {
        edit.caret = (c.primary.index, c.secondary.index);
    }

    if f.pair && out.response.has_focus() {
        let typed: Option<char> = d.ctx.input(|i| i.events.iter().rev().find_map(|e| {
            match e {
                egui::Event::Text(s) if s.chars().count() == 1 => s.chars().next(),
                _ => None,
            }
        }));
        if let Some(ch) = typed {
            let next = edit.text.chars().nth(caret);
            if is_closer(ch) && next == Some(ch) && caret > 0 {
                let at = byte_at(&edit.text, caret - 1);
                edit.text.remove(at);
                edit.caret = (caret, caret);
                edit.sync_caret = true;
                edit.mark_dirty();
            } else if let Some(close) = pair_for(ch) {
                let prev = if caret >= 2 { edit.text.chars().nth(caret - 2) } else { None };
                let in_word = matches!(ch, '"' | '\'' | '*' | '$' | '`')
                    && prev.is_some_and(|c| c.is_alphanumeric());
                if !in_word {
                    let at = byte_at(&edit.text, caret);
                    edit.text.insert(at, close);
                    edit.caret = (caret, caret);
                    edit.sync_caret = true;
                    edit.mark_dirty();
                }
            }
        }
    }

    if f.completion && out.response.has_focus() && d.menu.is_none() {
        let chars: Vec<char> = edit.text.chars().collect();
        let caret = caret.min(chars.len());
        let line_start = chars[..caret].iter().rposition(|&c| c == '\n')
            .map(|i| i + 1).unwrap_or(0);
        let prefix: String = chars[line_start..caret].iter().collect();
        let (start, word) = reader_completion::word_before(&edit.text, caret);
        let explicit = d.ctx.input(|i| i.modifiers.ctrl
            && i.key_pressed(egui::Key::Space));
        // Esc 只在「当前这个词」上关闭；内容一变就重新允许补全。
        let off_id = Id::new("zf-reader-comp-off");
        let off_word: String = d.ctx.data(|m| m.get_temp(off_id).unwrap_or_default());
        let esc = d.ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if esc {
            d.ctx.data_mut(|m| m.insert_temp(off_id, word.clone()));
        }
        let dismissed = !word.is_empty() && off_word == word;
        let list = if dismissed && !explicit { Vec::new() }
                   else { reader_completion::candidates(&word, syn, &prefix, explicit) };
        if explicit {
            d.ctx.data_mut(|m| m.insert_temp(off_id, String::new()));
        }
        if !list.is_empty() {
            let sel_id = Id::new("zf-reader-comp-sel");
            let selected: usize = d.ctx.data(|m| m.get_temp(sel_id).unwrap_or(0usize))
                .min(list.len() - 1);
            let down = d.ctx.input(|i| i.key_pressed(egui::Key::ArrowDown));
            let up = d.ctx.input(|i| i.key_pressed(egui::Key::ArrowUp));
            let sel = if down { (selected + 1) % list.len() }
                      else if up { (selected + list.len() - 1) % list.len() }
                      else { selected };
            if sel != selected {
                d.ctx.data_mut(|m| m.insert_temp(sel_id, sel));
            }
            let anchor = caret_range.as_ref()
                .map(|r| out.galley.pos_from_cursor(&r.primary))
                .map(|r| r.translate(out.galley_pos.to_vec2()).left_bottom())
                .unwrap_or_else(|| body.left_top() + Vec2::new(24.0, size * 2.0));
            let popup_h = (list.len() as f32 * 26.0 + 24.0).min(230.0);
            let anchor = egui::pos2(
                anchor.x.clamp(body.left(), (body.right() - 230.0).max(body.left())),
                anchor.y.min(body.bottom() - popup_h - 4.0));
            let mut picked: Option<String> = None;
            egui::Area::new(Id::new("zf-reader-completion"))
                .order(Order::Foreground).fixed_pos(anchor)
                .show(d.ctx, |ui| {
                    egui::Frame::popup(&d.ctx.style())
                        .corner_radius(CornerRadius::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(214.0);
                            ui.label(RichText::new("↑↓ 选择  ·  Ctrl+Space / 点击接受  ·  Esc 关闭")
                                .size(9.5).color(t.text_faint));
                            ui.separator();
                            for (i, cand) in list.iter().enumerate() {
                                let r = ui.add(egui::SelectableLabel::new(i == sel,
                                    RichText::new(format!("  {}   {}", cand.label, cand.detail))
                                        .monospace().size(11.5)));
                                if r.clicked() { picked = Some(cand.insert.clone()); }
                            }
                        });
                });
            let accept = picked.is_some() || (!explicit && d.ctx.input(|i| {
                i.key_pressed(egui::Key::Tab) || i.key_pressed(egui::Key::Enter)
            }));
            if accept {
                let insert = picked.unwrap_or_else(|| list[sel].insert.clone());
                let (replacement, off) = reader_completion::apply(&insert);
                let ch: Vec<char> = edit.text.chars().collect();
                let mut s: String = ch[..start.min(ch.len())].iter().collect();
                let pos = s.chars().count() + off;
                s.push_str(&replacement);
                s.extend(ch[caret.min(ch.len())..].iter());
                edit.text = s;
                edit.caret = (pos, pos);
                edit.sync_caret = true;
                edit.mark_dirty();
                d.ctx.data_mut(|m| {
                    m.insert_temp(sel_id, 0usize);
                    m.insert_temp(Id::new("zf-reader-comp-off"), String::new());
                });
            }
            d.ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
    }
}

// ---------------------------------------------------------------------------
// 本地图片选择器
// ---------------------------------------------------------------------------

fn draw_image_picker(d: &Draw, doc: &Path, actions: &mut Vec<Action>) {
    let t = d.theme;
    let screen = d.ctx.screen_rect();
    let w = 420.0_f32;
    let h = 340.0_f32;
    let pos = egui::pos2((screen.width() - w) / 2.0, (screen.height() - h) / 2.0);
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(dir) = doc.parent() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                let ext = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if IMG_EXT.contains(&ext.as_str()) { files.push(p); }
            }
        }
    }
    files.sort();
    files.truncate(24);
    egui::Area::new(Id::new("zf-reader-image-picker"))
        .order(Order::Foreground).fixed_pos(pos)
        .show(d.ctx, |ui| {
            egui::Frame::popup(&d.ctx.style()).corner_radius(CornerRadius::same(10))
                .show(ui, |ui| {
                    ui.set_width(w);
                    ui.set_min_height(h);
                    ui.label(RichText::new("插入本地图片").strong().size(14.0).color(t.text));
                    ui.label(RichText::new("选择文档同目录下的图片，插入相对路径")
                        .size(10.5).color(t.text_faint));
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(230.0).show(ui, |ui| {
                        if files.is_empty() {
                            ui.label(RichText::new("该目录没有可用图片").color(t.text_faint));
                        }
                        for p in &files {
                            let name = p.file_name().map(|x| x.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            if ui.selectable_label(false, &name).clicked() {
                                actions.push(Action::ReaderInsert(
                                    format!("![{name}]({name})\n")));
                                actions.push(Action::SetReaderImagePicker(false));
                            }
                        }
                    });
                    ui.separator();
                    if ui.button("取消").clicked() {
                        actions.push(Action::SetReaderImagePicker(false));
                    }
                });
        });
}

fn save_label(d: &Draw) -> (String, Color32) {
    let t = d.theme;
    match d.reader_edit.as_ref().map(|e| (e.state, e.error.clone())) {
        Some((crate::app::SaveState::Pending, _)) => ("● 待保存".into(), t.accent),
        Some((crate::app::SaveState::Saved, _)) => ("√ 已保存".into(),
            Color32::from_rgb(0x5C, 0xB8, 0x85)),
        Some((crate::app::SaveState::Failed, e)) => {
            let mut s: String = e.chars().take(16).collect();
            s.insert_str(0, "× ");
            if e.chars().count() > 16 { s.push('…'); }
            (s, t.danger)
        }
        Some((crate::app::SaveState::Idle, _)) => ("实时保存".into(), t.text_faint),
        None => (String::new(), t.text_faint),
    }
}

// ---------------------------------------------------------------------------
// 页面入口
// ---------------------------------------------------------------------------

pub(super) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect, src: &Path) {
    let t = d.theme;
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    let f = flags(d);
    let doc = d.reader_doc.clone();
    let font = d.reader_font.clamp(11.0, 28.0);
    let view = d.reader_view;
    let markdown = doc.as_ref().map(|x| x.kind == "markdown").unwrap_or(false);
    let syn = reader_highlight::syntax_for(
        src, doc.as_ref().map(|x| x.kind.as_str()).unwrap_or(""));
    let (save, save_color) = save_label(d);
    let doc_name = src.file_name().map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文档".into());
    let mut actions: Vec<Action> = Vec::new();

    draw_ribbon(d, ui, rect, markdown, f, &doc_name, &save, save_color, &mut actions);

    let bar_h = TAB_H + RIBBON_H;
    let paper = Rect::from_min_max(
        egui::pos2(rect.left() + 14.0, rect.top() + bar_h + 12.0),
        egui::pos2(rect.right() - 14.0, rect.bottom() - 14.0));
    let panel = anim::mix(t.list_bg, t.chrome, 0.55);
    p.rect_filled(paper, CornerRadius::same(10), panel);
    p.rect_stroke(paper, CornerRadius::same(10),
        Stroke::new(1.0_f32, anim::dim(t.control_border, 0.9)),
        egui::StrokeKind::Inside);
    let body = paper.shrink2(egui::vec2(24.0, 18.0));
    let Some(doc) = doc else {
        text(&p, body.center(), Align2::CENTER_CENTER,
             "无法读取该文件（编码不受支持或插件已禁用）", 13.0, t.text_sub);
        for a in actions { emit(d, a); }
        return;
    };

    let mut block_rects: Vec<(usize, usize, Rect)> = Vec::new();
    if view == 1 {
        // 源码视图：独立编辑器外框 + 真正的滚动容器。
        let frame = body.shrink2(egui::vec2(6.0, 6.0));
        p.rect_filled(frame, CornerRadius::same(8), anim::mix(t.list_bg, t.chrome, 0.45));
        p.rect_stroke(frame, CornerRadius::same(8),
            Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let inner = frame.shrink2(egui::vec2(10.0, 8.0));
        ui.allocate_new_ui(UiBuilder::new().max_rect(inner), |ui| {
            ui.set_width(inner.width());
            egui::ScrollArea::vertical()
                .id_salt(("zf-reader-source-scroll", src.to_string_lossy().into_owned()))
                .auto_shrink([false, false])
                .animated(false)
                .show(ui, |ui| {
                    ui.set_width(inner.width());
                    draw_editor(d, ui, inner, src, syn, f, font);
                });
        });
    } else {
        ui.allocate_new_ui(UiBuilder::new().max_rect(body), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("zf-reader-scroll", doc.path.clone()))
                .auto_shrink([false, false]).animated(true)
                .show(ui, |ui| {
                    ui.set_width(body.width().min(920.0));
                    if markdown {
                        paint_blocks(ui, &doc.blocks, font, d, &doc.path,
                                     &doc.text, f, &mut block_rects,
                                     d.reader_inline.is_none());
                    } else {
                        let src_text = source_text(&doc.text);
                        let mut j = if f.highlight {
                            reader_highlight::job(&src_text, syn, &t, font * 0.9, true)
                        } else {
                            LayoutJob::simple(src_text.clone(),
                                egui::FontId::monospace(font * 0.9), t.text,
                                f32::INFINITY)
                        };
                        j.wrap.max_width = if f.wrap { body.width().min(920.0) }
                                           else { f32::INFINITY };
                        let galley = ui.painter().layout_job(j);
                        let (r, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                        ui.painter().galley(r.min, galley, t.text);
                    }
                });
        });
    }

    // 右键菜单：txt / md 完全分离。
    let right = d.ctx.input(|i| i.pointer.secondary_released()
        && i.pointer.latest_pos().is_some_and(|q| body.contains(q)));
    if right {
        let pos = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(body.left_top());
        open_menu(d, if markdown { MenuId::ReaderMarkdown } else { MenuId::ReaderText }, pos);
    }

    if d.reader_image_picker { draw_image_picker(d, &doc.path, &mut actions); }

    // 编辑器快捷键
    if view == 1 {
        let keys = d.ctx.input(|i| {
            let mut v: Vec<Action> = Vec::new();
            if i.modifiers.ctrl && i.key_pressed(egui::Key::S) {
                v.push(Action::ReaderSaveNow);
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::B) {
                v.push(Action::ReaderWrap { before: "**".into(), after: "**".into() });
            }
            v
        });
        for a in keys { emit(d, a); }
    }
    if d.ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::E)) {
        emit(d, Action::SetReaderView(if view == 0 { 1 } else { 0 }));
    }

    for a in actions { emit(d, a); }
}
