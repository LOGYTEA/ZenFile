//! 阅读器编辑器的关键词补全。
//!
//! Markdown 结构片段 / LaTeX 命令 / 各语言关键字共用一套候选表；按「精确 >
//! 前缀 > 子串」排序，空词不弹窗（Ctrl+Space 可强制唤出）。`insert` 中的 `|`
//! 是插入后的光标位置。

use super::reader_highlight::Syntax;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    pub detail: String,
    pub insert: String,
}

fn c(label: &str, detail: &str, insert: &str) -> Candidate {
    Candidate { label: label.into(), detail: detail.into(), insert: insert.into() }
}

const MD: &[(&str, &str, &str)] = &[
    ("#", "一级标题", "# |"),
    ("##", "二级标题", "## |"),
    ("###", "三级标题", "### |"),
    ("####", "四级标题", "#### |"),
    ("-", "无序列表项", "- |"),
    ("- [ ]", "待办项", "- [ ] |"),
    ("1.", "有序列表项", "1. |"),
    (">", "引用", "> |"),
    (">>", "嵌套引用", ">> |"),
    ("**", "粗体", "**|**"),
    ("*", "斜体", "*|*"),
    ("~~", "删除线", "~~|~~"),
    ("`", "行内代码", "`|`"),
    ("```", "围栏代码块", "```rust\n|\n```"),
    ("!", "插入图片", "![|](图片.png)"),
    ("[", "插入链接", "[|](https://)"),
    ("[^", "脚注", "[^|]: 脚注内容"),
    ("|", "两列表格", "| 列 1 | 列 2 |\n| --- | --- |\n| 值 | 值 |\n|"),
    ("$", "行内公式", "$|$"),
    ("$$", "块级公式", "$$\n|\n$$"),
    ("---", "分隔线", "---\n|"),
    ("<!--", "HTML 注释", "<!-- | -->"),
    ("::", "定义列表", "术语\n: |"),
];

const LATEX: &[(&str, &str, &str)] = &[
    ("\\frac", "分式", "\\frac{|}{ }"),
    ("\\dfrac", "显示分式", "\\dfrac{|}{ }"),
    ("\\sqrt", "根号", "\\sqrt{|}"),
    ("\\sum", "求和", "\\sum_{i=1}^{n} |"),
    ("\\prod", "连乘", "\\prod_{i=1}^{n} |"),
    ("\\int", "积分", "\\int_{0}^{1} | \\, dx"),
    ("\\lim", "极限", "\\lim_{x \\to 0} |"),
    ("\\alpha", "α", "\\alpha "),
    ("\\beta", "β", "\\beta "),
    ("\\gamma", "γ", "\\gamma "),
    ("\\delta", "δ", "\\delta "),
    ("\\theta", "θ", "\\theta "),
    ("\\lambda", "λ", "\\lambda "),
    ("\\mu", "μ", "\\mu "),
    ("\\pi", "π", "\\pi "),
    ("\\sigma", "σ", "\\sigma "),
    ("\\phi", "φ", "\\phi "),
    ("\\omega", "ω", "\\omega "),
    ("\\infty", "∞", "\\infty "),
    ("\\times", "×", "\\times "),
    ("\\cdot", "·", "\\cdot "),
    ("\\div", "÷", "\\div "),
    ("\\pm", "±", "\\pm "),
    ("\\leq", "≤", "\\leq "),
    ("\\geq", "≥", "\\geq "),
    ("\\neq", "≠", "\\neq "),
    ("\\approx", "≈", "\\approx "),
    ("\\rightarrow", "→", "\\rightarrow "),
    ("\\leftarrow", "←", "\\leftarrow "),
    ("\\Rightarrow", "⇒", "\\Rightarrow "),
    ("\\partial", "∂", "\\partial "),
    ("\\nabla", "∇", "\\nabla "),
    ("\\text", "公式内文字", "\\text{|}"),
    ("\\mathbf", "粗体", "\\mathbf{|}"),
    ("\\begin", "矩阵环境", "\\begin{bmatrix}\n|\\end{bmatrix}"),
];

const KW_RUST: &[(&str, &str, &str)] = &[
    ("fn", "函数", "fn |() {\n    \n}"),
    ("let", "绑定", "let | = "),
    ("pub", "可见性", "pub "),
    ("struct", "结构体", "struct | {\n    \n}"),
    ("impl", "实现", "impl | {\n    \n}"),
    ("match", "匹配", "match | {\n    _ => {}\n}"),
    ("if", "条件", "if | {\n    \n}"),
    ("for", "循环", "for | in  {\n    \n}"),
    ("while", "循环", "while | {\n    \n}"),
    ("use", "引入", "use |;"),
    ("mod", "模块", "mod |;"),
    ("enum", "枚举", "enum | {\n    \n}"),
    ("trait", "特征", "trait | {\n    \n}"),
    ("async", "异步", "async |"),
    ("println!", "打印", "println!(\"|\");"),
];

const KW_PY: &[(&str, &str, &str)] = &[
    ("def", "函数", "def |():\n    "),
    ("class", "类", "class |:\n    "),
    ("if", "条件", "if |:\n    "),
    ("for", "循环", "for | in :\n    "),
    ("while", "循环", "while |:\n    "),
    ("with", "上下文", "with | as :\n    "),
    ("try", "异常", "try:\n    |\nexcept Exception as e:\n    pass"),
    ("import", "引入", "import |"),
    ("from", "来源", "from | import "),
    ("lambda", "匿名函数", "lambda |: "),
    ("return", "返回", "return |"),
    ("print", "打印", "print(|)"),
];

const KW_JS: &[(&str, &str, &str)] = &[
    ("function", "函数", "function |() {\n    \n}"),
    ("const", "常量", "const | = "),
    ("let", "变量", "let | = "),
    ("if", "条件", "if (|) {\n    \n}"),
    ("for", "循环", "for (let i = 0; i < |; i++) {\n    \n}"),
    ("class", "类", "class | {\n    \n}"),
    ("async", "异步", "async |"),
    ("return", "返回", "return |"),
    ("console.log", "打印", "console.log(|);"),
    ("import", "引入", "import | from '';"),
    ("export", "导出", "export |"),
];

const KW_SQL: &[(&str, &str, &str)] = &[
    ("select", "查询", "SELECT | FROM "),
    ("insert", "插入", "INSERT INTO | VALUES ()"),
    ("update", "更新", "UPDATE | SET "),
    ("delete", "删除", "DELETE FROM | WHERE "),
    ("where", "条件", "WHERE |"),
    ("join", "连接", "JOIN | ON "),
    ("group", "分组", "GROUP BY |"),
    ("order", "排序", "ORDER BY |"),
];

const KW_COMMON: &[(&str, &str, &str)] = &[
    ("if", "条件", "if |"),
    ("else", "否则", "else |"),
    ("for", "循环", "for |"),
    ("while", "循环", "while |"),
    ("return", "返回", "return |"),
    ("class", "类", "class |"),
    ("import", "引入", "import |"),
    ("true", "真", "true"),
    ("false", "假", "false"),
    ("null", "空", "null"),
];

fn snippets_for(syn: Syntax) -> &'static [(&'static str, &'static str, &'static str)] {
    match syn {
        Syntax::Rust => KW_RUST,
        Syntax::Python => KW_PY,
        Syntax::Js | Syntax::CLike => KW_JS,
        Syntax::Sql => KW_SQL,
        _ => KW_COMMON,
    }
}

/// 取光标前的当前词；最长 24 个字符，遇到空白或括号类分隔符即停。
pub fn word_before(text: &str, caret: usize) -> (usize, String) {
    let chars: Vec<char> = text.chars().collect();
    let end = caret.min(chars.len());
    let mut i = end;
    let allowed = |c: char| c.is_alphanumeric() || c == '_'
        || matches!(c, '#' | '-' | '$' | '\\' | '*' | '`' | '!' | '[' | '^'
                       | '>' | '.' | '/' | '<' | '~' | ':');
    while i > 0 && end - i < 24 && allowed(chars[i - 1]) && !chars[i - 1].is_whitespace() {
        i -= 1;
    }
    (i, chars[i..end].iter().collect())
}

fn rank(label: &str, word: &str) -> Option<u8> {
    let l = label.to_ascii_lowercase();
    let w = word.to_ascii_lowercase();
    if l == w { Some(0) }
    else if l.starts_with(&w) { Some(1) }
    else if l.contains(&w) { Some(2) }
    else if w.starts_with('\\') && l.contains(&w) { Some(1) }
    else { None }
}

/// `explicit` 为 Ctrl+Space 强制唤出：此时即使当前词为空也列出常用片段。
pub fn candidates(word: &str, syn: Syntax, line_prefix: &str, explicit: bool)
    -> Vec<Candidate> {
    let w = word.trim();
    if w.is_empty() && !explicit { return Vec::new(); }
    let mut ranked: Vec<(u8, usize, Candidate)> = Vec::new();
    let mut seq = 0usize;
    let mut push = |label: &str, detail: &str, insert: &str,
                    out: &mut Vec<(u8, usize, Candidate)>| {
        let r = if w.is_empty() { Some(3u8) } else { rank(label, w) };
        if let Some(r) = r {
            out.push((r, seq, c(label, detail, insert)));
            seq += 1;
        }
    };
    if syn == Syntax::Markdown {
        for (label, detail, insert) in MD { push(label, detail, insert, &mut ranked); }
        for (label, detail, insert) in LATEX { push(label, detail, insert, &mut ranked); }
    } else {
        for (label, detail, insert) in snippets_for(syn) {
            push(label, detail, insert, &mut ranked);
        }
    }
    // 行首时优先块级片段（标题 / 列表 / 引用）。
    if syn == Syntax::Markdown && line_prefix.trim().is_empty() {
        for (r, _, cand) in ranked.iter_mut() {
            if cand.label.starts_with('#') || cand.label == "-" || cand.label == ">" {
                *r = 0;
            }
        }
    }
    ranked.sort_by_key(|(r, i, _)| (*r, *i));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, _, cand) in ranked {
        if seen.insert(cand.label.clone()) { out.push(cand); }
        if out.len() >= 8 { break; }
    }
    out
}

/// 把候选插入文本：`insert` 里的 `|` 是光标位置。
pub fn apply(insert: &str) -> (String, usize) {
    if let Some(i) = insert.find('|') {
        let mut s = String::with_capacity(insert.len() - 1);
        s.push_str(&insert[..i]);
        s.push_str(&insert[i + 1..]);
        (s, insert[..i].chars().count())
    } else {
        (insert.to_owned(), insert.chars().count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_before_stops_at_whitespace() {
        let (at, w) = word_before("hello \\fra", 10);
        assert_eq!(w, "\\fra");
        assert_eq!(at, 6);
    }

    #[test]
    fn markdown_triggers_are_filtered_and_ranked() {
        let v = candidates("\\fra", Syntax::Markdown, "", false);
        assert_eq!(v.first().map(|c| c.label.as_str()), Some("\\frac"));
        let h = candidates("#", Syntax::Markdown, "", false);
        assert!(h.iter().any(|c| c.label == "##"));
    }

    #[test]
    fn empty_word_does_not_pop_up_unless_explicit() {
        assert!(candidates("", Syntax::Markdown, "", false).is_empty());
        assert!(!candidates("", Syntax::Markdown, "", true).is_empty());
    }

    #[test]
    fn language_specific_snippets_are_returned() {
        let r = candidates("f", Syntax::Rust, "", false);
        assert!(r.iter().any(|c| c.label == "fn"));
        let p = candidates("de", Syntax::Python, "", false);
        assert!(p.iter().any(|c| c.label == "def"));
        let j = candidates("co", Syntax::Js, "", false);
        assert!(j.iter().any(|c| c.label == "const"));
    }

    #[test]
    fn caret_marker_is_removed_and_positioned() {
        assert_eq!(apply("**|**"), ("****".to_owned(), 2));
        assert_eq!(apply("fn "), ("fn ".to_owned(), 3));
    }
}
