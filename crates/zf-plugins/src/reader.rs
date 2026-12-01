//! 内置「文档阅读器」插件的数据层。
//!
//! 只做纯数据处理：编码探测/转码、Markdown 结构解析（含 LaTeX 公式抽取），
//! 输出 JSON 经 C ABI 交给宿主用 egui 绘制。本模块不依赖任何 UI 框架，
//! 因此插件可以被禁用或卸载而不影响主程序其它功能。

use std::path::Path;

// ---------------------------------------------------------------------------
// 编码
// ---------------------------------------------------------------------------

/// (ABI key, 显示名)。`auto` 由探测决定。
pub const ENCODINGS: &[(&str, &str)] = &[
    ("auto", "自动检测"),
    ("utf-8", "UTF-8"),
    ("gbk", "GBK / GB2312"),
    ("gb18030", "GB18030"),
    ("big5", "Big5 繁体"),
    ("shift_jis", "Shift-JIS 日文"),
    ("euc-kr", "EUC-KR 韩文"),
    ("utf-16le", "UTF-16 LE"),
    ("utf-16be", "UTF-16 BE"),
    ("windows-1252", "Windows-1252"),
    ("iso-8859-1", "ISO-8859-1"),
];

pub fn encodings_json() -> String {
    let parts: Vec<String> = ENCODINGS.iter()
        .map(|(k, n)| format!("{{\"k\":\"{}\",\"n\":\"{}\"}}", esc(k), esc(n)))
        .collect();
    format!("[{}]", parts.join(","))
}

/// 返回编码 key。先按 BOM，再按 UTF-8 合法性、UTF-16 的 NUL 分布，
/// 最后回退到 GBK（中文 Windows 上最常见的非 UTF-8 文本）。
pub fn detect(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { return "utf-8"; }
    if bytes.starts_with(&[0xFF, 0xFE]) { return "utf-16le"; }
    if bytes.starts_with(&[0xFE, 0xFF]) { return "utf-16be"; }
    if std::str::from_utf8(bytes).is_ok() { return "utf-8"; }
    let head = &bytes[..bytes.len().min(256)];
    if head.len() >= 4 {
        let even_nul = head.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        let odd_nul = head.iter().step_by(2).filter(|&&b| b == 0).count();
        if even_nul > head.len() / 8 { return "utf-16le"; }
        if odd_nul > head.len() / 8 { return "utf-16be"; }
    }
    "gbk"
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { return &bytes[3..]; }
    bytes
}

fn decode_utf16(bytes: &[u8], le: bool) -> String {
    // UTF-16 BOM 必须在这里剥掉：strip_bom 只处理 UTF-8 的 EF BB BF，
    // 否则 U+FEFF 会变成正文里第一个不可见字符。
    let mut b = bytes;
    if (le && b.starts_with(&[0xFF, 0xFE]))
        || (!le && b.starts_with(&[0xFE, 0xFF]))
    {
        b = &b[2..];
    }
    let mut v = Vec::with_capacity(b.len() / 2);
    for pair in b.as_chunks::<2>().0 {
        v.push(if le { u16::from_le_bytes([pair[0], pair[1]]) }
               else { u16::from_be_bytes([pair[0], pair[1]]) });
    }
    String::from_utf16_lossy(&v)
}

/// 返回 (文本, 实际使用的编码 key)。
pub fn decode(bytes: &[u8], requested: &str) -> (String, String) {
    let key = if requested.is_empty() || requested == "auto" {
        detect(bytes).to_owned()
    } else {
        requested.to_owned()
    };
    let text = match key.as_str() {
        "utf-16le" => decode_utf16(bytes, true),
        "utf-16be" => decode_utf16(bytes, false),
        "utf-8" => String::from_utf8_lossy(strip_bom(bytes)).into_owned(),
        _ => {
            let enc = encoding_rs::Encoding::for_label(key.as_bytes())
                .unwrap_or(encoding_rs::GBK);
            let (s, _) = enc.decode_without_bom_handling(strip_bom(bytes));
            s.into_owned()
        }
    };
    // 归一化 CRLF / CR，宿主按 \n 分行。
    (text.replace("\r\n", "\n").replace('\r', "\n"), key)
}

/// 反向编码：编辑后的文本按「打开时实际使用的编码」写回，避免 GBK / Big5
/// 文件被悄悄改成 UTF-8。返回 (字节, 实际编码 key)。
pub fn encode(text: &str, key: &str) -> (Vec<u8>, String) {
    match key {
        "utf-16le" | "utf-16be" => {
            let le = key == "utf-16le";
            let mut v = Vec::with_capacity(text.len() * 2 + 2);
            v.extend_from_slice(if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
            for u in text.encode_utf16() {
                let b = if le { u.to_le_bytes() } else { u.to_be_bytes() };
                v.extend_from_slice(&b);
            }
            (v, key.to_owned())
        }
        "utf-8" | "auto" => (text.as_bytes().to_vec(), "utf-8".to_owned()),
        _ => {
            let enc = encoding_rs::Encoding::for_label(key.as_bytes())
                .unwrap_or(encoding_rs::UTF_8);
            if enc == encoding_rs::UTF_8 {
                return (text.as_bytes().to_vec(), "utf-8".to_owned());
            }
            let (cow, _, unmappable) = enc.encode(text);
            if unmappable {
                // 目标编码无法表达新输入的字符时，绝不静默替换成 &#NNNN;。
                // 整份文件改存带 BOM 的 UTF-8，并把实际编码回报给宿主。
                let mut v = vec![0xEF, 0xBB, 0xBF];
                v.extend_from_slice(text.as_bytes());
                (v, "utf-8".to_owned())
            } else {
                (cow.into_owned(), key.to_owned())
            }
        }
    }
}

/// 实时保存：直接截断写回。返回实际落盘编码，供状态栏显示。
pub fn save(path: &Path, text: &str, key: &str) -> Result<String, String> {
    let (bytes, used) = encode(text, key);
    std::fs::write(path, &bytes)
        .map(|_| used)
        .map_err(|e| e.to_string())
}

/// 按扩展名给出阅读器适配的视图类型：markdown / text / 二进制不可读。
pub fn kind(path: &Path) -> &'static str {
    let ext = path.extension()
        .map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" | "mdown" | "mkd" => "markdown",
        "txt" | "text" | "log" | "ini" | "cfg" | "conf" | "csv" | "tsv"
        | "json" | "jsonl" | "xml" | "yaml" | "yml" | "toml" | "rst"
        | "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp"
        | "hpp" | "java" | "go" | "sh" | "ps1" | "bat" | "css" | "html"
        | "htm" | "sql" | "lua" | "rb" | "php" | "swift" | "kt" | "dart"
        | "tex" | "gitignore" | "env" | "properties" => "text",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// Markdown -> JSON blocks
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Span {
    Text(String),
    Strong(Vec<Span>),
    Em(Vec<Span>),
    Code(String),
    Link { text: String, url: String },
    Image { alt: String, url: String },
    Math(String),
}

#[derive(Clone, Debug)]
enum Block {
    Heading { level: u8, spans: Vec<Span> },
    Para { spans: Vec<Span> },
    Code { lang: String, lines: Vec<String> },
    Quote { blocks: Vec<Block> },
    List { ordered: bool, items: Vec<Vec<Span>> },
    Rule,
    Table { head: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>> },
    Math { tex: String },
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 行内解析：公式、代码、粗体、斜体、链接、图片。
/// 公式优先，避免 `$` 里的 `*` 被当成强调符号。
fn inline(src: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut plain = String::new();

    let flush = |plain: &mut String, out: &mut Vec<Span>| {
        if !plain.is_empty() {
            out.push(Span::Text(std::mem::take(plain)));
        }
    };

    while i < chars.len() {
        // $$ ... $$ 与 $ ... $ 行内公式
        if chars[i] == '$' {
            let double = i + 1 < chars.len() && chars[i + 1] == '$';
            let mark = if double { "$$" } else { "$" };
            let start = i + mark.len();
            let mut j = start;
            while j < chars.len() {
                if chars[j] == '$' {
                    if double {
                        if j + 1 < chars.len() && chars[j + 1] == '$' { break; }
                    } else { break; }
                }
                j += 1;
            }
            if j < chars.len() {
                let tex: String = chars[start..j].iter().collect();
                flush(&mut plain, &mut out);
                out.push(Span::Math(tex.trim().to_owned()));
                i = j + mark.len();
                continue;
            }
        }
        // `code`
        if chars[i] == '`' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '`') {
                let j = i + 1 + rel;
                flush(&mut plain, &mut out);
                out.push(Span::Code(chars[i + 1..j].iter().collect()));
                i = j + 1;
                continue;
            }
        }
        // ![alt](url) 与 [text](url)
        if chars[i] == '[' || (chars[i] == '!' && i + 1 < chars.len() && chars[i + 1] == '[') {
            let image = chars[i] == '!';
            let open = i + if image { 1 } else { 0 };
            let mut j = open + 1;
            while j < chars.len() && chars[j] != ']' { j += 1; }
            if j + 1 < chars.len() && chars[j] == ']' && chars[j + 1] == '(' {
                if let Some(rel) = chars[j + 2..].iter().position(|&c| c == ')') {
                    let end = j + 2 + rel;
                    let label: String = chars[open + 1..j].iter().collect();
                    let url: String = chars[j + 2..end].iter().collect();
                    flush(&mut plain, &mut out);
                    if image { out.push(Span::Image { alt: label, url }); }
                    else { out.push(Span::Link { text: label, url }); }
                    i = end + 1;
                    continue;
                }
            }
        }
        // **strong** 与 *em*
        if chars[i] == '*' {
            let double = i + 1 < chars.len() && chars[i + 1] == '*';
            let mark = if double { 2 } else { 1 };
            let needle: String = chars[i..i + mark].iter().collect();
            let rest: String = chars[i + mark..].iter().collect();
            if let Some(pos) = rest.find(&needle) {
                let inner: String = rest[..pos].to_owned();
                if !inner.is_empty() && !inner.starts_with(' ') {
                    let kids = inline(&inner);
                    flush(&mut plain, &mut out);
                    if double { out.push(Span::Strong(kids)); }
                    else { out.push(Span::Em(kids)); }
                    let consumed = inner.chars().count() + mark * 2;
                    i += consumed;
                    continue;
                }
            }
        }
        plain.push(chars[i]);
        i += 1;
    }
    flush(&mut plain, &mut out);
    out
}

fn is_rule(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 3 { return false; }
    t.chars().all(|c| c == '-' || c == '*' || c == '_' || c == ' ')
        && t.chars().any(|c| c == '-' || c == '*' || c == '_')
}

fn table_cells(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !t.starts_with('|') || !t.ends_with('|') { return None; }
    let cells: Vec<String> = t[1..t.len() - 1].split('|')
        .map(|c| c.trim().to_owned()).collect();
    if cells.is_empty() { None } else { Some(cells) }
}

fn is_table_sep(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') { return false; }
    t.chars().all(|c| c == '-' || c == ':' || c == '|' || c == ' ')
}

fn parse(lines: &[&str], starts: &mut Vec<usize>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        // 记录块起始行号，供宿主在排版视图里做原地编辑时精确定位源码。
        let start = i;
        let line = lines[i];
        let t = line.trim();

        if t.is_empty() { i += 1; continue; }

        // 块级公式 $$...$$（可跨行）
        if t.starts_with("$$") {
            let mut tex = String::new();
            if t.len() > 2 && t.ends_with("$$") {
                tex.push_str(t[2..t.len() - 2].trim());
                i += 1;
            } else {
                tex.push_str(t.trim_start_matches('$'));
                i += 1;
                while i < lines.len() && !lines[i].trim().ends_with("$$") {
                    tex.push('\n');
                    tex.push_str(lines[i].trim());
                    i += 1;
                }
                if i < lines.len() {
                    let last = lines[i].trim();
                    let cut = last.trim_end_matches('$').trim_end().to_owned();
                    if !cut.is_empty() { tex.push('\n'); tex.push_str(&cut); }
                    i += 1;
                }
            }
            out.push(Block::Math { tex });
            starts.push(start);
            continue;
        }

        // 围栏代码块
        if t.starts_with("```") || t.starts_with("~~~") {
            let fence = &t[..3];
            let lang = t[3..].trim().to_owned();
            i += 1;
            let mut body = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with(fence) {
                body.push(lines[i].to_owned());
                i += 1;
            }
            if i < lines.len() { i += 1; }
            out.push(Block::Code { lang, lines: body });
            starts.push(start);
            continue;
        }

        // 标题
        if t.starts_with('#') {
            let level = t.chars().take_while(|&c| c == '#').count().min(6) as u8;
            let body = t.trim_start_matches('#').trim();
            out.push(Block::Heading { level, spans: inline(body) });
            starts.push(start);
            i += 1;
            continue;
        }

        if is_rule(t) {
            out.push(Block::Rule);
            starts.push(start);
            i += 1;
            continue;
        }

        // 表格
        if let Some(head) = table_cells(t) {
            if i + 1 < lines.len() && is_table_sep(lines[i + 1]) {
                let head_spans: Vec<Vec<Span>> = head.iter().map(|c| inline(c)).collect();
                i += 2;
                let mut rows = Vec::new();
                while i < lines.len() {
                    let Some(cells) = table_cells(lines[i]) else { break; };
                    rows.push(cells.iter().map(|c| inline(c)).collect());
                    i += 1;
                }
                out.push(Block::Table { head: head_spans, rows });
                starts.push(start);
                continue;
            }
        }

        // 引用
        if t.starts_with('>') {
            let mut inner: Vec<&str> = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let s = lines[i].trim_start();
                inner.push(s.strip_prefix('>').unwrap_or(s).trim_start());
                i += 1;
            }
            out.push(Block::Quote { blocks: parse(&inner, &mut Vec::new()) });
            starts.push(start);
            continue;
        }

        // 列表（连续同类型项，支持一段缩进的简单嵌套）
        let list_marker = |s: &str| -> Option<(bool, usize)> {
            let tr = s.trim_start();
            if let Some(rest) = tr.strip_prefix("- ").or_else(|| tr.strip_prefix("* "))
                .or_else(|| tr.strip_prefix("+ ")) {
                return Some((false, rest.len()));
            }
            let digits = tr.chars().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 {
                let rest = &tr[digits..];
                if rest.starts_with(". ") || rest.starts_with(") ") {
                    return Some((true, rest.len()));
                }
            }
            None
        };
        if let Some((ordered, _)) = list_marker(line) {
            let mut items: Vec<Vec<Span>> = Vec::new();
            while i < lines.len() {
                let Some((o, _)) = list_marker(lines[i]) else { break; };
                if o != ordered { break; }
                let tr = lines[i].trim_start();
                let body = if let Some(r) = tr.strip_prefix("- ")
                    .or_else(|| tr.strip_prefix("* ")).or_else(|| tr.strip_prefix("+ ")) {
                    r.to_owned()
                } else {
                    let cut = tr.find(". ").or_else(|| tr.find(") ")).unwrap_or(0);
                    tr[cut + 2..].to_owned()
                };
                items.push(inline(&body));
                i += 1;
                // 跳过属于该项的续行
                while i < lines.len() && lines[i].starts_with("  ")
                    && !lines[i].trim().is_empty() && list_marker(lines[i]).is_none() {
                    items.last_mut().unwrap().push(Span::Text(
                        format!(" {}", lines[i].trim())));
                    i += 1;
                }
            }
            out.push(Block::List { ordered, items });
            starts.push(start);
            continue;
        }

        // 普通段落：合并到空行或下一个块起始
        let mut para = t.to_owned();
        i += 1;
        while i < lines.len() {
            let n = lines[i].trim();
            if n.is_empty() || n.starts_with('#') || n.starts_with('>')
                || n.starts_with("```") || n.starts_with("~~~")
                || n.starts_with("$$") || is_rule(n) || list_marker(n).is_some() {
                break;
            }
            para.push('\n');
            para.push_str(n);
            i += 1;
        }
        out.push(Block::Para { spans: inline(&para) });
        starts.push(start);
    }
    out
}

fn spans_json(v: &[Span]) -> String {
    let parts: Vec<String> = v.iter().map(|s| match s {
        Span::Text(t) => format!("{{\"t\":\"t\",\"v\":\"{}\"}}", esc(t)),
        Span::Strong(k) => format!("{{\"t\":\"b\",\"s\":{}}}", spans_json(k)),
        Span::Em(k) => format!("{{\"t\":\"i\",\"s\":{}}}", spans_json(k)),
        Span::Code(t) => format!("{{\"t\":\"c\",\"v\":\"{}\"}}", esc(t)),
        Span::Link { text, url } => format!(
            "{{\"t\":\"l\",\"v\":\"{}\",\"u\":\"{}\"}}", esc(text), esc(url)),
        Span::Image { alt, url } => format!(
            "{{\"t\":\"img\",\"v\":\"{}\",\"u\":\"{}\"}}", esc(alt), esc(url)),
        Span::Math(t) => format!("{{\"t\":\"m\",\"v\":\"{}\"}}", esc(t)),
    }).collect();
    format!("[{}]", parts.join(","))
}

fn blocks_json(v: &[Block], starts: &[usize]) -> String {
    let parts: Vec<String> = v.iter().enumerate().map(|(i, b)| {
        let ln = starts.get(i).copied().unwrap_or(0);
        let raw: String = match b {
        Block::Heading { level, spans } => format!(
            "{{\"k\":\"h\",\"n\":{},\"s\":{}}}", level, spans_json(spans)),
        Block::Para { spans } => format!("{{\"k\":\"p\",\"s\":{}}}", spans_json(spans)),
        Block::Code { lang, lines } => format!(
            "{{\"k\":\"code\",\"lang\":\"{}\",\"v\":\"{}\"}}",
            esc(lang), esc(&lines.join("\n"))),
        Block::Quote { blocks } => format!(
            "{{\"k\":\"q\",\"b\":{}}}", blocks_json(blocks, &[])),
        Block::List { ordered, items } => {
            let it: Vec<String> = items.iter().map(|s| spans_json(s)).collect();
            format!("{{\"k\":\"li\",\"o\":{},\"i\":[{}]}}",
                    if *ordered { 1 } else { 0 }, it.join(","))
        }
        Block::Rule => "{\"k\":\"hr\"}".to_owned(),
        Block::Table { head, rows } => {
            let h: Vec<String> = head.iter().map(|c| spans_json(c)).collect();
            let r: Vec<String> = rows.iter().map(|row| {
                let cells: Vec<String> = row.iter().map(|c| spans_json(c)).collect();
                format!("[{}]", cells.join(","))
            }).collect();
            format!("{{\"k\":\"tb\",\"h\":[{}],\"r\":[{}]}}", h.join(","), r.join(","))
        }
        Block::Math { tex } => format!("{{\"k\":\"math\",\"v\":\"{}\"}}", esc(tex)),
        };
        // 每个块带上源码起始行号，排版视图的原地编辑据此替换原文。
        format!("{{\"ln\":{},{}", ln, &raw[1..])
    }).collect();
    format!("[{}]", parts.join(","))
}

/// Markdown 文本 -> 块结构 JSON。
pub fn markdown_json(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut starts = Vec::new();
    let blocks = parse(&lines, &mut starts);
    blocks_json(&blocks, &starts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_detection_handles_bom_and_utf8() {
        assert_eq!(detect(&[0xEF, 0xBB, 0xBF, b'a']), "utf-8");
        assert_eq!(detect(&[0xFF, 0xFE, b'a', 0]), "utf-16le");
        assert_eq!(detect("hello 世界".as_bytes()), "utf-8");
    }

    #[test]
    fn gbk_and_utf16_round_trip() {
        let (gbk, _, _) = encoding_rs::GBK.encode("中文测试");
        let (text, key) = decode(&gbk, "gbk");
        assert_eq!(key, "gbk");
        assert_eq!(text, "中文测试");
        let u16le: Vec<u8> = "ABC".encode_utf16()
            .flat_map(|u| u.to_le_bytes()).collect();
        let (text2, key2) = decode(&u16le, "utf-16le");
        assert_eq!((text2.as_str(), key2.as_str()), ("ABC", "utf-16le"));
    }

    #[test]
    fn markdown_blocks_cover_common_syntax() {
        let j = markdown_json("# 标题\n\n段落 **粗** 与 `码`\n\n- 一\n- 二\n\n```rust\nfn main(){}\n```");
        assert!(j.contains("\"k\":\"h\""));
        assert!(j.contains("\"t\":\"b\""));
        assert!(j.contains("\"t\":\"c\""));
        assert!(j.contains("\"k\":\"li\""));
        assert!(j.contains("\"k\":\"code\""));
        assert!(j.contains("rust"));
    }

    #[test]
    fn every_block_reports_its_source_line() {
        let j = markdown_json("# 标题\n\n第一段\n\n- 一\n- 二\n\n```rust\nfn main(){}\n```\n");
        // 4 个块：标题 / 段落 / 列表 / 代码，每个都必须带 ln。
        assert_eq!(j.matches("\"ln\":").count(), 4, "{j}");
        assert!(j.starts_with("[{\"ln\":0,"), "{j}");
        assert!(j.contains("\"ln\":2,"), "{j}");
        assert!(j.contains("\"ln\":4,"), "{j}");
        assert!(j.contains("\"ln\":7,"), "{j}");
    }

    #[test]
    fn latex_inline_and_block_are_extracted() {
        let j = markdown_json("行内 $E=mc^2$ 公式\n\n$$\\frac{a}{b}$$");
        assert!(j.contains("\"t\":\"m\""), "{j}");
        assert!(j.contains("\"k\":\"math\""), "{j}");
        assert!(j.contains("frac"));
    }

    #[test]
    fn kind_adapts_to_extension() {
        assert_eq!(kind(Path::new("a.md")), "markdown");
        assert_eq!(kind(Path::new("a.MARKDOWN")), "markdown");
        assert_eq!(kind(Path::new("a.txt")), "text");
        assert_eq!(kind(Path::new("a.png")), "");
    }

    #[test]
    fn save_keeps_the_original_encoding() {
        let dir = std::env::temp_dir().join(format!("zf_reader_save_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("gbk.txt");
        let (gbk, _, _) = encoding_rs::GBK.encode("中文测试");
        std::fs::write(&p, &gbk).unwrap();
        let used = save(&p, "中文测试 · 已编辑", "gbk").unwrap();
        assert_eq!(used, "gbk");
        let (text, key) = decode(&std::fs::read(&p).unwrap(), "auto");
        assert_eq!(text, "中文测试 · 已编辑");
        assert!(key != "utf-8");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmappable_characters_escalate_to_utf8() {
        let (bytes, used) = encode("😀 表情", "windows-1252");
        assert_eq!(used, "utf-8");
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(decode(&bytes, "auto").0, "😀 表情");
    }

    #[test]
    fn utf16_save_writes_a_bom() {
        let dir = std::env::temp_dir().join(format!("zf_reader_u16_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("u16.txt");
        save(&p, "ABC", "utf-16le").unwrap();
        let raw = std::fs::read(&p).unwrap();
        assert_eq!(&raw[..2], &[0xFF, 0xFE]);
        assert_eq!(decode(&raw, "auto").0, "ABC");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
