//! 阅读器导出：PDF / HTML / Markdown / 纯文本。
//!
//! 纯标准库实现，不引入 PDF 或 HTML 引擎依赖。PDF 使用 Helvetica 与 Adobe
//! 中文字体（UniGB-UCS2-H）双字体流，Latin 与 CJK 均可正常显示；HTML 把本地
//! 图片以内联 base64 嵌入，单文件即可分发。

use std::path::Path;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(B64[(n >> 6) as usize & 63] as char);
        out.push(B64[n as usize & 63] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem > 0 {
        let n = ((data[i] as u32) << 16)
            | (if rem > 1 { (data[i + 1] as u32) << 8 } else { 0 });
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if rem > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push('=');
    }
    out
}

fn esc_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"), '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"), '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// 行内标记 -> HTML（粗体 / 斜体 / 行内代码 / 链接 / 图片 / 公式）。
fn inline_html(s: &str, doc_dir: &Path) -> String {
    let mut out = String::new();
    let ch: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    let mut plain = String::new();
    let flush = |out: &mut String, plain: &mut String| {
        if !plain.is_empty() {
            let taken = std::mem::take(plain);
            out.push_str(&esc_html(&taken));
        }
    };
    while i < ch.len() {
        if ch[i] == '`' {
            if let Some(rel) = ch[i + 1..].iter().position(|&c| c == '`') {
                flush(&mut out, &mut plain);
                let j = i + 1 + rel;
                out.push_str("<code>");
                out.push_str(&esc_html(&ch[i + 1..j].iter().collect::<String>()));
                out.push_str("</code>");
                i = j + 1;
                continue;
            }
        }
        if ch[i] == '$' {
            if let Some(rel) = ch[i + 1..].iter().position(|&c| c == '$') {
                flush(&mut out, &mut plain);
                let j = i + 1 + rel;
                out.push_str("<code class=\"math\">");
                out.push_str(&esc_html(&ch[i + 1..j].iter().collect::<String>()));
                out.push_str("</code>");
                i = j + 1;
                continue;
            }
        }
        if (ch[i] == '!' && i + 1 < ch.len() && ch[i + 1] == '[') || ch[i] == '[' {
            let image = ch[i] == '!';
            let open = i + if image { 1 } else { 0 };
            let mut j = open + 1;
            while j < ch.len() && ch[j] != ']' { j += 1; }
            if j + 1 < ch.len() && ch[j + 1] == '(' {
                if let Some(rel) = ch[j + 2..].iter().position(|&c| c == ')') {
                    flush(&mut out, &mut plain);
                    let end = j + 2 + rel;
                    let label: String = ch[open + 1..j].iter().collect();
                    let url: String = ch[j + 2..end].iter().collect();
                    if image {
                        let src = embed_image(&url, doc_dir);
                        out.push_str(&format!("<img src=\"{}\" alt=\"{}\">",
                            esc_html(&src), esc_html(&label)));
                    } else {
                        out.push_str(&format!("<a href=\"{}\">{}</a>",
                            esc_html(&url), esc_html(&label)));
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        if ch[i] == '*' && i + 1 < ch.len() {
            let dbl = ch[i + 1] == '*';
            let mark = if dbl { 2 } else { 1 };
            let needle: String = ch[i..i + mark].iter().collect();
            let rest: String = ch[i + mark..].iter().collect();
            if let Some(pos) = rest.find(&needle) {
                flush(&mut out, &mut plain);
                let inner = &rest[..pos];
                let tag = if dbl { "strong" } else { "em" };
                out.push_str(&format!("<{tag}>{}</{tag}>", esc_html(inner)));
                i += mark + inner.chars().count() + mark;
                continue;
            }
        }
        plain.push(ch[i]);
        i += 1;
    }
    flush(&mut out, &mut plain);
    out
}

fn mime_of(url: &str) -> &'static str {
    let low = url.to_ascii_lowercase();
    if low.ends_with(".png") { "image/png" }
    else if low.ends_with(".gif") { "image/gif" }
    else if low.ends_with(".webp") { "image/webp" }
    else if low.ends_with(".bmp") { "image/bmp" }
    else { "image/jpeg" }
}

fn embed_image(url: &str, doc_dir: &Path) -> String {
    let u = url.trim();
    if u.starts_with("http://") || u.starts_with("https://") || u.starts_with("data:") {
        return u.to_owned();
    }
    let raw = u.strip_prefix("file://").unwrap_or(u);
    let p = Path::new(raw);
    let full = if p.is_absolute() { p.to_path_buf() } else { doc_dir.join(p) };
    match std::fs::read(&full) {
        Ok(bytes) => format!("data:{};base64,{}", mime_of(u), base64(&bytes)),
        Err(_) => u.to_owned(),
    }
}

/// Markdown -> 单文件 HTML。
pub fn html(text: &str, doc_dir: &Path, title: &str) -> String {
    let mut out = String::new();
    out.push_str("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    out.push_str(&format!("<title>{}</title>", esc_html(title)));
    out.push_str("<style>\
body{max-width:860px;margin:48px auto;padding:0 24px;background:#fff;color:#202124;\
font:15px/1.75 -apple-system,'Segoe UI','Microsoft YaHei',sans-serif}\
h1,h2,h3,h4,h5,h6{line-height:1.35;margin:28px 0 12px;color:#111}h1{font-size:2em}\
h2{font-size:1.55em;border-bottom:1px solid #e3e5e8;padding-bottom:6px}\
h3{font-size:1.28em}code{background:#f3f4f6;border-radius:4px;padding:2px 5px;\
font-family:Consolas,Monaco,monospace;font-size:.92em}pre{background:#1f2430;color:#e6e8ee;\
padding:16px 18px;border-radius:8px;overflow:auto}pre code{background:none;color:inherit;padding:0}\
blockquote{border-left:3px solid #4a86e8;margin:14px 0;padding:2px 16px;color:#555}\
table{border-collapse:collapse;width:100%;margin:16px 0}\
th,td{border:1px solid #d8dbe0;padding:7px 12px;text-align:left}\
th{background:#f2f5fa}tr:nth-child(even) td{background:#fafbfd}\
img{max-width:100%;border-radius:6px;margin:8px 0}\
.math{color:#8a5a00;background:#fff6e5}\
a{color:#2c5ca8}hr{border:0;border-top:1px solid #e3e5e8;margin:24px 0}\
footer{margin-top:48px;color:#888;font-size:12px;border-top:1px solid #eee;padding-top:12px}\
</style></head><body>");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut i = 0usize;
    let mut in_ul = false;
    let mut in_ol = false;
    let close_lists = |out: &mut String, ul: &mut bool, ol: &mut bool| {
        if *ul { out.push_str("</ul>"); *ul = false; }
        if *ol { out.push_str("</ol>"); *ol = false; }
    };
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() { close_lists(&mut out, &mut in_ul, &mut in_ol); i += 1; continue; }
        if t.starts_with("```") || t.starts_with("~~~") {
            close_lists(&mut out, &mut in_ul, &mut in_ol);
            let fence = &t[..3];
            let lang = &t[3..];
            i += 1;
            let mut body = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with(fence) {
                body.push(lines[i]); i += 1;
            }
            if i < lines.len() { i += 1; }
            out.push_str(&format!("<pre><code data-lang=\"{}\">{}</code></pre>",
                esc_html(lang), esc_html(&body.join("\n"))));
            continue;
        }
        if t.starts_with("$$") {
            close_lists(&mut out, &mut in_ul, &mut in_ol);
            let mut tex = t.trim_start_matches('$').to_owned();
            i += 1;
            while i < lines.len() && !lines[i].trim().ends_with("$$") {
                tex.push('\n'); tex.push_str(lines[i].trim()); i += 1;
            }
            if i < lines.len() { i += 1; }
            out.push_str(&format!("<pre><code class=\"math\">{}</code></pre>", esc_html(&tex)));
            continue;
        }
        let head = t.chars().take_while(|&c| c == '#').count();
        if head > 0 && head <= 6 && t[head..].starts_with(' ') {
            close_lists(&mut out, &mut in_ul, &mut in_ol);
            out.push_str(&format!("<h{head}>{}</h{head}>",
                inline_html(t[head..].trim(), doc_dir)));
            i += 1; continue;
        }
        if t.starts_with('|') && i + 1 < lines.len()
            && lines[i + 1].trim().chars().all(|c| matches!(c, '-' | ':' | '|' | ' '))
            && lines[i + 1].contains('-') {
            close_lists(&mut out, &mut in_ul, &mut in_ol);
            let cells = |s: &str| -> Vec<String> {
                s.trim().trim_matches('|').split('|')
                    .map(|x| x.trim().to_owned()).collect()
            };
            let head = cells(t);
            i += 2;
            out.push_str("<table><thead><tr>");
            for c in &head { out.push_str(&format!("<th>{}</th>", inline_html(c, doc_dir))); }
            out.push_str("</tr></thead><tbody>");
            while i < lines.len() && lines[i].trim().starts_with('|') {
                out.push_str("<tr>");
                for c in cells(lines[i].trim()) {
                    out.push_str(&format!("<td>{}</td>", inline_html(&c, doc_dir)));
                }
                out.push_str("</tr>"); i += 1;
            }
            out.push_str("</tbody></table>");
            continue;
        }
        if t.starts_with('>') {
            close_lists(&mut out, &mut in_ul, &mut in_ol);
            out.push_str(&format!("<blockquote>{}</blockquote>",
                inline_html(t.trim_start_matches('>').trim(), doc_dir)));
            i += 1; continue;
        }
        let ordered = t.chars().take_while(|c| c.is_ascii_digit()).count() > 0
            && (t.contains(". ") || t.contains(") "));
        let unordered = t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ");
        if ordered || unordered {
            if unordered && !in_ul { close_lists(&mut out, &mut in_ul, &mut in_ol); out.push_str("<ul>"); in_ul = true; }
            if ordered && !in_ol { close_lists(&mut out, &mut in_ul, &mut in_ol); out.push_str("<ol>"); in_ol = true; }
            let body = if unordered { &t[2..] } else {
                let cut = t.find(". ").or_else(|| t.find(") ")).unwrap_or(0);
                &t[(cut + 2).min(t.len())..]
            };
            out.push_str(&format!("<li>{}</li>", inline_html(body, doc_dir)));
            i += 1; continue;
        }
        if t.len() >= 3 && t.chars().all(|c| matches!(c, '-' | '*' | '_' | ' ')) {
            close_lists(&mut out, &mut in_ul, &mut in_ol);
            out.push_str("<hr>"); i += 1; continue;
        }
        close_lists(&mut out, &mut in_ul, &mut in_ol);
        out.push_str(&format!("<p>{}</p>", inline_html(t, doc_dir)));
        i += 1;
    }
    close_lists(&mut out, &mut in_ul, &mut in_ol);
    out.push_str("<footer>由 ZenFile 文档阅读器导出</footer></body></html>");
    out
}

/// Markdown 标记剥离，用于 .txt 导出。
pub fn plain(text: &str) -> String {
    let mut out = String::new();
    for line in text.split('\n') {
        let t = line.trim();
        let mut s = t.to_owned();
        let head = s.chars().take_while(|&c| c == '#').count();
        if head > 0 { s = s[head..].trim().to_owned(); }
        if s.starts_with('>') { s = s.trim_start_matches('>').trim().to_owned(); }
        if s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ") {
            s = s[2..].to_owned();
        }
        if s.starts_with('|') { s = s.trim_matches('|').replace('|', "  \t"); }
        s = s.replace("**", "").replace('`', "").replace("![", "[");
        out.push_str(s.trim());
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// PDF（PDF 1.4，无压缩流）
// ---------------------------------------------------------------------------

const PAGE_W: f32 = 595.28;
const PAGE_H: f32 = 841.89;
const MARGIN: f32 = 48.0;

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"), '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if (c as u32) < 128 => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

fn utf16be_hex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 4 + 8);
    for u in s.encode_utf16() {
        out.push_str(&format!("{:04X}", u));
    }
    out
}

fn needs_cjk(s: &str) -> bool { s.chars().any(|c| (c as u32) > 0x2E7F) }

/// 按显示宽度做简易折行（CJK 计 2，Latin 计 1）。
fn wrap_line(s: &str, max_units: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut units = 0usize;
    for c in s.chars() {
        let w = if (c as u32) > 0x2E7F { 2 } else { 1 };
        if units + w > max_units && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            units = 0;
        }
        cur.push(c);
        units += w;
    }
    if !cur.is_empty() || out.is_empty() { out.push(cur); }
    out
}

struct PdfLine { text: String, size: f32, bold: bool, mono: bool, gap: f32 }

fn pdf_lines(text: &str) -> Vec<PdfLine> {
    let raw: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let t = raw[i].trim();
        if t.is_empty() { out.push(PdfLine { text: String::new(), size: 11.0,
            bold: false, mono: false, gap: 7.0 }); i += 1; continue; }
        if t.starts_with("```") || t.starts_with("~~~") {
            let fence = &t[..3];
            i += 1;
            while i < raw.len() && !raw[i].trim().starts_with(fence) {
                for w in wrap_line(raw[i].trim_end(), 92) {
                    out.push(PdfLine { text: w, size: 9.0, bold: false, mono: true, gap: 1.0 });
                }
                i += 1;
            }
            if i < raw.len() { i += 1; }
            out.push(PdfLine { text: String::new(), size: 9.0, bold: false, mono: false, gap: 6.0 });
            continue;
        }
        if t.starts_with("$$") {
            let mut tex = t.trim_matches('$').to_owned();
            i += 1;
            while i < raw.len() && !raw[i].trim().ends_with("$$") {
                tex.push(' '); tex.push_str(raw[i].trim()); i += 1;
            }
            if i < raw.len() { i += 1; }
            for w in wrap_line(&tex, 88) {
                out.push(PdfLine { text: w, size: 11.0, bold: false, mono: true, gap: 2.0 });
            }
            continue;
        }
        let head = t.chars().take_while(|&c| c == '#').count();
        if head > 0 && head <= 6 {
            let (size, bold) = match head { 1 => (21.0, true), 2 => (16.5, true),
                3 => (13.5, true), _ => (12.0, true) };
            for w in wrap_line(t[head..].trim(), 60) {
                out.push(PdfLine { text: w, size, bold, mono: false, gap: 4.0 });
            }
            i += 1; continue;
        }
        if t.starts_with('|') && t.contains('|') {
            let cells: Vec<&str> = t.trim().trim_matches('|').split('|')
                .map(|x| x.trim()).collect();
            if !cells.iter().all(|c| c.chars().all(|x| matches!(x, '-' | ':' | ' '))) {
                out.push(PdfLine { text: cells.join("   |   "), size: 10.0,
                    bold: false, mono: false, gap: 2.0 });
            }
            i += 1; continue;
        }
        let mut body = t.to_owned();
        let head_cut = body.chars().take_while(|&c| c == '>').count();
        if head_cut > 0 { body = body[head_cut..].trim().to_owned(); }
        if body.starts_with("- ") || body.starts_with("* ") || body.starts_with("+ ") {
            body = format!("•  {}", &body[2..]);
        }
        body = body.replace("**", "").replace('`', "").replace("![", "[");
        for w in wrap_line(&body, 92) {
            out.push(PdfLine { text: w, size: 11.0, bold: false, mono: false, gap: 2.0 });
        }
        i += 1;
    }
    out
}

/// 生成完整 PDF 字节流。返回 Err 时宿主显示错误提示。
pub fn pdf(text: &str) -> Result<Vec<u8>, String> {
    let lines = pdf_lines(text);
    // 分页：先算出每页容纳的行索引区间。
    let mut pages: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut y = PAGE_H - MARGIN;
    for (i, l) in lines.iter().enumerate() {
        let h = l.size * 1.55 + l.gap;
        if y - h < MARGIN + 24.0 {
            pages.push(std::mem::take(&mut cur));
            y = PAGE_H - MARGIN;
        }
        y -= h;
        cur.push(i);
    }
    if !cur.is_empty() || pages.is_empty() { pages.push(cur); }

    let n_pages = pages.len();
    // 对象编号：1 catalog, 2 pages, 3..=2+n page, 之后每页一个 stream，
    // 再之后 F1 Helvetica / F2 Helvetica-Bold / F3 Courier / F4 Type0 CJK
    let first_stream = 3 + n_pages;
    let first_font = first_stream + n_pages;
    let f_helv = first_font;
    let f_bold = first_font + 1;
    let f_mono = first_font + 2;
    let f_cjk = first_font + 3;
    let f_desc = first_font + 4;
    let n_obj = f_desc;

    let mut objects: Vec<Vec<u8>> = vec![Vec::new(); n_obj + 1];
    objects[1] = "<< /Type /Catalog /Pages 2 0 R >>".to_string().into_bytes();
    let kids = (0..n_pages).map(|i| format!("{} 0 R", 3 + i))
        .collect::<Vec<_>>().join(" ");
    objects[2] = format!("<< /Type /Pages /Count {} /Kids [{}] >>", n_pages, kids)
        .into_bytes();
    for (p, idxs) in pages.iter().enumerate() {
        let page_obj = 3 + p;
        let stream_obj = first_stream + p;
        objects[page_obj] = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] \
             /Resources << /Font << /F1 {} 0 R /F2 {} 0 R /F3 {} 0 R /F4 {} 0 R >> >> \
             /Contents {} 0 R >>",
            PAGE_W, PAGE_H, f_helv, f_bold, f_mono, f_cjk, stream_obj).into_bytes();

        let mut content = String::new();
        content.push_str("0.10 0.11 0.13 rg\n");
        let mut y = PAGE_H - MARGIN;
        for &i in idxs {
            let l = &lines[i];
            if l.text.is_empty() { y -= l.size * 1.55 + l.gap; continue; }
            let font = if needs_cjk(&l.text) { "F4" }
                       else if l.mono { "F3" }
                       else if l.bold { "F2" } else { "F1" };
            content.push_str(&format!("BT /{} {:.1} Tf 1 0 0 1 {:.2} {:.2} Tm ",
                font, l.size, MARGIN, y));
            if font == "F4" {
                content.push_str(&format!("<FEFF{}> Tj", utf16be_hex(&l.text)));
            } else {
                content.push_str(&format!("({}) Tj", pdf_escape(&l.text)));
            }
            content.push_str(" ET\n");
            y -= l.size * 1.55 + l.gap;
        }
        let bytes = content.into_bytes();
        objects[stream_obj] = format!(
            "<< /Length {} >>\nstream\n", bytes.len()).into_bytes()
            .into_iter().chain(bytes).chain(b"\nendstream".iter().copied()).collect();
    }
    objects[f_helv] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec();
    objects[f_bold] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_vec();
    objects[f_mono] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_vec();
    objects[f_cjk] = format!(
        "<< /Type /Font /Subtype /Type0 /BaseFont /STSong-Light \
         /Encoding /UniGB-UCS2-H /DescendantFonts [{} 0 R] >>", f_desc).into_bytes();
    objects[f_desc] = "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /STSong-Light \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 4 >> \
         /FontDescriptor << /Type /FontDescriptor /FontName /STSong-Light \
         /Flags 6 /FontBBox [0 -200 1000 900] /ItalicAngle 0 /Ascent 880 \
         /Descent -120 /CapHeight 880 /StemV 80 >> /DW 1000 >>".to_string().into_bytes();

    let mut doc: Vec<u8> = Vec::new();
    doc.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0; n_obj + 1];
    for i in 1..=n_obj {
        offsets[i] = doc.len();
        doc.extend_from_slice(format!("{} 0 obj\n", i).as_bytes());
        doc.extend_from_slice(&objects[i]);
        doc.extend_from_slice(b"\nendobj\n");
    }
    let xref = doc.len();
    doc.extend_from_slice(format!("xref\n0 {}\n", n_obj + 1).as_bytes());
    doc.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().take(n_obj + 1).skip(1) {
        doc.extend_from_slice(format!("{:010} 00000 n \n", offset).as_bytes());
    }
    doc.extend_from_slice(format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        n_obj + 1, xref).as_bytes());
    Ok(doc)
}

/// 统一入口；返回写入字节数。
pub fn write_export(text: &str, fmt: &str, out: &Path, doc_dir: &Path)
    -> Result<usize, String> {
    let bytes: Vec<u8> = match fmt {
        "pdf" => pdf(text)?,
        "html" => html(text, doc_dir,
            out.file_stem().map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_else(|| "文档".into()).as_str()).into_bytes(),
        "md" | "markdown" => text.as_bytes().to_vec(),
        "txt" => plain(text).into_bytes(),
        other => return Err(format!("不支持的导出格式: {other}")),
    };
    let n = bytes.len();
    std::fs::write(out, &bytes).map_err(|e| e.to_string())?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vector() {
        assert_eq!(base64(b"ZenFile"), "WmVuRmlsZQ==");
        assert_eq!(base64(b"a"), "YQ==");
    }

    #[test]
    fn html_contains_structure_and_inline_image() {
        let dir = std::env::temp_dir();
        let img = dir.join("zf_export_test.png");
        std::fs::write(&img, b"\x89PNG\r\n").unwrap();
        let h = html("# 标题\n\n| 列 | 值 |\n| --- | --- |\n| A | 1 |\n\n![图](zf_export_test.png)\n",
                     &dir, "t");
        assert!(h.contains("<h1>标题</h1>"));
        assert!(h.contains("<table>") && h.contains("<th>列</th>"));
        assert!(h.contains("data:image/png;base64"));
        let _ = std::fs::remove_file(&img);
    }

    #[test]
    fn pdf_is_a_valid_document_with_pages_and_cjk_font() {
        let d = pdf("# 标题\n\n中文正文 Chinese text\n\n```rust\nfn main(){}\n```").unwrap();
        let s = String::from_utf8_lossy(&d);
        assert!(s.starts_with("%PDF-1.4"));
        assert!(s.contains("/Type /Catalog") && s.contains("startxref"));
        assert!(s.contains("/UniGB-UCS2-H"));
        assert!(s.contains("%EOF"));
        assert!(d.iter().filter(|&&b| b == b'\n').count() > 10);
    }

    #[test]
    fn plain_strips_markdown_markers() {
        assert_eq!(plain("## 标题\n- 项目\n**粗**\n").trim(),
                   "标题\n项目\n粗");
    }
}
