//! 阅读器源码 / 编辑器的语法着色。
//!
//! 输出 `LayoutJob`，同一份着色器同时驱动只读源码视图与可编辑 TextEdit 的
//! layouter，保证「看到的颜色」和「打字时的颜色」完全一致。注释、关键字、
//! 字符串、数字、Markdown 标记、链接与公式各用一组语义色。

use std::path::Path;
use egui::{Color32, FontFamily, FontId};
use egui::text::{LayoutJob, TextFormat};
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Markdown, Rust, Python, CLike, Js, Shell, Json, Html, Css, Sql, Plain,
}

/// 代码围栏的语言标注 -> 扩展名（rust / python / c++ / shell …）。
pub fn lang_to_ext(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "python" | "py" => "py",
        "javascript" | "js" | "jsx" => "js",
        "typescript" | "ts" | "tsx" => "ts",
        "c++" | "cpp" | "cxx" | "cc" | "c" | "h" | "hpp" => "cpp",
        "java" => "java", "go" | "golang" => "go",
        "csharp" | "c#" | "cs" => "cs", "swift" => "swift", "kotlin" | "kt" => "kt",
        "bash" | "sh" | "shell" | "zsh" => "sh",
        "powershell" | "ps1" => "ps1", "bat" | "cmd" | "batch" => "bat",
        "json" => "json", "toml" | "yaml" | "yml" | "ini" | "conf" => "toml",
        "html" | "xml" | "htm" => "html", "css" | "scss" => "css", "sql" => "sql",
        "lua" => "lua", "ruby" | "rb" => "rb", "php" => "php",
        "text" | "plain" | "txt" | "" => "txt",
        _ => "txt",
    }
}

pub fn syntax_for_lang(lang: &str) -> Syntax {
    syntax_for(Path::new(&format!("x.{}", lang_to_ext(lang))), "text")
}

pub fn syntax_for(path: &Path, kind: &str) -> Syntax {
    if kind == "markdown" { return Syntax::Markdown; }
    let ext = path.extension()
        .map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "rs" => Syntax::Rust,
        "py" | "pyw" => Syntax::Python,
        "c" | "h" | "cpp" | "hpp" | "java" | "go" | "swift" | "kt" | "dart" | "cs" => Syntax::CLike,
        "js" | "jsx" | "ts" | "tsx" => Syntax::Js,
        "sh" | "bat" | "ps1" | "cmd" => Syntax::Shell,
        "json" | "jsonl" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" => Syntax::Json,
        "html" | "htm" | "xml" => Syntax::Html,
        "css" | "scss" => Syntax::Css,
        "sql" => Syntax::Sql,
        _ => Syntax::Plain,
    }
}

#[derive(Clone, Copy)]
struct Palette {
    plain: Color32, comment: Color32, keyword: Color32, string: Color32,
    number: Color32, marker: Color32, link: Color32, math: Color32,
    faint: Color32,
}

fn palette(t: &Theme) -> Palette {
    if t.dark {
        Palette {
            plain: t.text,
            comment: Color32::from_rgb(0x7E, 0xA6, 0x86),
            keyword: Color32::from_rgb(0xC7, 0x9B, 0xEA),
            string: Color32::from_rgb(0xB8, 0xD8, 0x8B),
            number: Color32::from_rgb(0xF2, 0xA8, 0x72),
            marker: Color32::from_rgb(0x82, 0xB4, 0xF5),
            link: Color32::from_rgb(0x69, 0xC7, 0xC0),
            math: Color32::from_rgb(0xF0, 0xC4, 0x74),
            faint: t.text_faint,
        }
    } else {
        Palette {
            plain: t.text,
            comment: Color32::from_rgb(0x4E, 0x7A, 0x57),
            keyword: Color32::from_rgb(0x82, 0x3C, 0xA8),
            string: Color32::from_rgb(0x3F, 0x70, 0x2A),
            number: Color32::from_rgb(0xA5, 0x55, 0x14),
            marker: Color32::from_rgb(0x2C, 0x5C, 0xA8),
            link: Color32::from_rgb(0x0E, 0x6F, 0x6A),
            math: Color32::from_rgb(0x96, 0x62, 0x0A),
            faint: t.text_faint,
        }
    }
}

/// 逐段追加，避免每个调用点重复构造 TextFormat。
struct Builder {
    job: LayoutJob,
    p: Palette,
    size: f32,
}

impl Builder {
    fn put(&mut self, s: impl AsRef<str>, c: Color32) {
        let f = TextFormat {
            font_id: FontId::new(self.size, FontFamily::Monospace),
            color: c, ..Default::default()
        };
        self.job.append(s.as_ref(), 0.0, f);
    }
    fn faint(&mut self, s: impl AsRef<str>) { let p = self.p; self.put(s, p.faint); }
    fn plain(&mut self, s: impl AsRef<str>) { let p = self.p; self.put(s, p.plain); }
}

fn keywords(syn: Syntax) -> &'static [&'static str] {
    match syn {
        Syntax::Rust => &["as", "async", "await", "break", "const", "continue", "crate",
            "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in",
            "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
            "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
            "where", "while", "Some", "None", "Ok", "Err", "Vec", "String", "Option", "Result"],
        Syntax::Python => &["and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "False", "finally", "for",
            "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal",
            "not", "or", "pass", "raise", "return", "True", "try", "while", "with", "yield",
            "print", "len", "range", "self"],
        Syntax::CLike | Syntax::Js | Syntax::Css => &["if", "else", "for", "while", "do",
            "switch", "case", "break", "continue", "return", "class", "struct", "public",
            "private", "protected", "static", "const", "let", "var", "function", "new",
            "this", "true", "false", "null", "void", "int", "float", "double", "bool",
            "char", "import", "export", "from", "default", "async", "await", "try",
            "catch", "throw", "interface", "type", "enum", "package", "final"],
        Syntax::Shell => &["if", "then", "else", "elif", "fi", "for", "in", "do", "done",
            "while", "case", "esac", "function", "echo", "cd", "set", "export", "local",
            "return", "exit", "param", "Write-Host"],
        Syntax::Sql => &["select", "from", "where", "insert", "into", "values", "update",
            "set", "delete", "create", "table", "drop", "alter", "join", "left", "right",
            "inner", "on", "group", "by", "order", "having", "limit", "as", "and", "or",
            "not", "null", "distinct", "count", "sum", "avg"],
        Syntax::Json => &["true", "false", "null"],
        _ => &[],
    }
}

fn is_word(c: char) -> bool { c.is_alphanumeric() || c == '_' }

/// 行内 Markdown：代码 / 强调 / 链接 / 图片 / 公式 / LaTeX 命令。
fn inline_md(b: &mut Builder, s: &str) {
    let p = b.p;
    let ch: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    let mut plain = String::new();
    while i < ch.len() {
        if ch[i] == '\\' && i + 1 < ch.len() && ch[i + 1].is_alphabetic() {
            if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
            let mut j = i + 1;
            while j < ch.len() && ch[j].is_alphabetic() { j += 1; }
            b.put(ch[i..j].iter().collect::<String>(), p.math);
            i = j;
            continue;
        }
        if ch[i] == '`' {
            if let Some(rel) = ch[i + 1..].iter().position(|&c| c == '`') {
                if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
                let j = i + 1 + rel;
                b.put(ch[i..=j].iter().collect::<String>(), p.string);
                i = j + 1;
                continue;
            }
        }
        if ch[i] == '$' {
            if let Some(rel) = ch[i + 1..].iter().position(|&c| c == '$') {
                if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
                let j = i + 1 + rel;
                b.put(ch[i..=j].iter().collect::<String>(), p.math);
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
                    if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
                    let end = j + 2 + rel;
                    b.put(ch[i..=end].iter().collect::<String>(),
                          if image { p.marker } else { p.link });
                    i = end + 1;
                    continue;
                }
            }
        }
        if ch[i] == '*' && i + 1 < ch.len() {
            let dbl = ch[i + 1] == '*';
            let mark = if dbl { "**" } else { "*" };
            let rest: String = ch[i + mark.len()..].iter().collect();
            if let Some(pos) = rest.find(mark) {
                if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
                let inner = &rest[..pos];
                b.put(mark, p.marker);
                b.put(inner, p.keyword);
                b.put(mark, p.marker);
                i += mark.len() + inner.chars().count() + mark.len();
                continue;
            }
        }
        plain.push(ch[i]);
        i += 1;
    }
    if !plain.is_empty() { b.plain(plain); }
}

fn markdown_line(b: &mut Builder, line: &str, fence: &mut bool) {
    let p = b.p;
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        *fence = !*fence;
        b.put(line, p.marker);
        b.plain("\n");
        return;
    }
    if *fence {
        b.put(line, p.string);
        b.plain("\n");
        return;
    }
    if let Some(pos) = line.find("<!--") {
        let (head, tail) = line.split_at(pos);
        inline_md(b, head);
        let cut = tail.find("-->").map(|i| i + 3).unwrap_or(tail.len());
        b.put(&tail[..cut], p.comment);
        if cut < tail.len() { inline_md(b, &tail[cut..]); }
        b.plain("\n");
        return;
    }
    let lead = line.len() - trimmed.len();
    if lead > 0 { b.faint(&line[..lead]); }
    let head = trimmed.chars().take_while(|&c| c == '#').count();
    if head > 0 && trimmed[head..].starts_with(' ') {
        b.put(&trimmed[..head], p.marker);
        inline_md(b, &trimmed[head..]);
        b.plain("\n");
        return;
    }
    if trimmed.starts_with("$$") {
        b.put(trimmed, p.math);
        b.plain("\n");
        return;
    }
    if let Some(rest) = trimmed.strip_prefix('>') {
        b.put(">", p.marker);
        inline_md(b, rest);
        b.plain("\n");
        return;
    }
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    let list = trimmed.starts_with("- ") || trimmed.starts_with("* ")
        || trimmed.starts_with("+ ") || (digits > 0
            && (trimmed[digits..].starts_with(". ") || trimmed[digits..].starts_with(") ")));
    if list {
        let n = if digits > 0 { (digits + 2).min(trimmed.len()) } else { 2 };
        b.put(&trimmed[..n], p.marker);
        inline_md(b, &trimmed[n..]);
        b.plain("\n");
        return;
    }
    if trimmed.starts_with('|') {
        let sep = trimmed.chars().all(|c| matches!(c, '-' | ':' | '|' | ' '));
        b.put(trimmed, if sep { p.faint } else { p.marker });
        b.plain("\n");
        return;
    }
    if trimmed.len() >= 3 && trimmed.chars().all(|c| matches!(c, '-' | '*' | '_' | ' ')) {
        b.put(trimmed, p.faint);
        b.plain("\n");
        return;
    }
    inline_md(b, trimmed);
    b.plain("\n");
}

/// 代码行着色：注释 / 字符串 / 数字 / 关键字。
fn code_line(b: &mut Builder, line: &str, syn: Syntax) {
    let p = b.p;
    let hash_comment = matches!(syn, Syntax::Python | Syntax::Shell | Syntax::Json);
    let ch: Vec<char> = line.chars().collect();
    let mut i = 0usize;
    let mut plain = String::new();
    while i < ch.len() {
        let comment = (!hash_comment && ch[i] == '/' && i + 1 < ch.len() && ch[i + 1] == '/')
            || (hash_comment && ch[i] == '#')
            || (syn == Syntax::Sql && ch[i] == '-' && i + 1 < ch.len() && ch[i + 1] == '-')
            || (syn == Syntax::Html && ch[i..].iter().take(4).collect::<String>() == "<!--");
        if comment {
            if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
            b.put(ch[i..].iter().collect::<String>(), p.comment);
            return;
        }
        if matches!(ch[i], '"' | '\'' | '`') {
            let q = ch[i];
            if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
            let mut j = i + 1;
            while j < ch.len() {
                if ch[j] == '\\' { j = (j + 2).min(ch.len()); continue; }
                if ch[j] == q { j += 1; break; }
                j += 1;
            }
            let j = j.min(ch.len());
            b.put(ch[i..j].iter().collect::<String>(), p.string);
            i = j;
            continue;
        }
        if ch[i].is_ascii_digit() {
            if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
            let mut j = i;
            while j < ch.len() && (ch[j].is_ascii_digit() || ch[j] == '.' || ch[j] == '_') { j += 1; }
            b.put(ch[i..j].iter().collect::<String>(), p.number);
            i = j;
            continue;
        }
        if is_word(ch[i]) {
            let mut j = i;
            while j < ch.len() && is_word(ch[j]) { j += 1; }
            let word: String = ch[i..j].iter().collect();
            let lower = word.to_ascii_lowercase();
            let is_kw = keywords(syn).iter().any(|k| *k == word || *k == lower);
            if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
            b.put(word, if is_kw { p.keyword } else { p.plain });
            i = j;
            continue;
        }
        if matches!(ch[i], '{' | '}' | '[' | ']') {
            if !plain.is_empty() { b.plain(std::mem::take(&mut plain)); }
            b.put(ch[i].to_string(), p.marker);
            i += 1;
            continue;
        }
        plain.push(ch[i]);
        i += 1;
    }
    if !plain.is_empty() { b.plain(plain); }
}

/// 生成整篇文本的 LayoutJob。`line_numbers` 为 true 时给只读源码视图加行号槽。
pub fn job(text: &str, syn: Syntax, t: &Theme, size: f32, line_numbers: bool) -> LayoutJob {
    let b = &mut Builder { job: LayoutJob::default(), p: palette(t), size };
    let mut fence = false;
    let lines: Vec<&str> = text.split('\n').collect();
    let digits = lines.len().to_string().len().max(4);
    for (i, line) in lines.iter().enumerate() {
        if line_numbers {
            let gutter = format!("{:>width$} │ ", i + 1, width = digits);
            let f = TextFormat {
                font_id: FontId::new(size * 0.82, FontFamily::Monospace),
                color: b.p.faint, ..Default::default()
            };
            b.job.append(&gutter, 0.0, f);
        }
        if syn == Syntax::Markdown {
            markdown_line(b, line, &mut fence);
        } else {
            code_line(b, line, syn);
            b.plain("\n");
        }
    }
    std::mem::take(&mut b.job)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections(j: &LayoutJob) -> Vec<String> {
        j.sections.iter()
            .map(|s| j.text[s.byte_range.clone()].to_owned())
            .collect()
    }

    #[test]
    fn markdown_markers_get_distinct_colors() {
        let j = job("# 标题\n```rust\nfn main(){}\n```\n", Syntax::Markdown,
                    &Theme::dark(), 13.0, false);
        let marker = Color32::from_rgb(0x82, 0xB4, 0xF5);
        assert!(j.sections.iter().any(|s| s.format.color == marker));
        assert!(sections(&j).iter().any(|s| s == "#"));
    }

    #[test]
    fn rust_keywords_comments_and_numbers_are_coloured() {
        let j = job("fn main() { let x = 42; // ok\n}", Syntax::Rust,
                    &Theme::dark(), 13.0, true);
        let texts = sections(&j);
        assert!(texts.iter().any(|s| s == "fn"));
        assert!(texts.iter().any(|s| s == "// ok"));
        assert!(texts.iter().any(|s| s == "42"));
        let comment = Color32::from_rgb(0x7E, 0xA6, 0x86);
        assert!(j.sections.iter().any(|s| s.format.color == comment));
    }

    #[test]
    fn line_number_gutter_appears_only_when_requested() {
        let j = job("a\nb\n", Syntax::Plain, &Theme::dark(), 13.0, true);
        assert!(j.text.contains("│"));
        let k = job("a\nb\n", Syntax::Plain, &Theme::dark(), 13.0, false);
        assert!(!k.text.contains("│"));
    }

    #[test]
    fn syntax_is_chosen_from_extension() {
        assert_eq!(syntax_for(Path::new("a.md"), "markdown"), Syntax::Markdown);
        assert_eq!(syntax_for(Path::new("a.rs"), "text"), Syntax::Rust);
        assert_eq!(syntax_for(Path::new("a.py"), "text"), Syntax::Python);
    }

    #[test]
    fn fenced_language_names_map_to_a_highlighter() {
        assert_eq!(syntax_for_lang("rust"), Syntax::Rust);
        assert_eq!(syntax_for_lang("python"), Syntax::Python);
        assert_eq!(syntax_for_lang("c++"), Syntax::CLike);
        assert_eq!(syntax_for_lang("javascript"), Syntax::Js);
        assert_eq!(syntax_for_lang("bash"), Syntax::Shell);
        assert_eq!(syntax_for_lang("sql"), Syntax::Sql);
    }
}
