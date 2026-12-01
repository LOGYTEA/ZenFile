//! 原生 LaTeX 公式排版（不依赖浏览器 / WebView / 外部进程）。
//!
//! 支持常用子集：分数、根号、上下标、括号、希腊字母与运算符、\text、
//! \left...\right。解析成盒模型后用 egui Painter 直接画字形与分数线，
//! 因此行内公式也能嵌进 Markdown 段落里。

use egui::{Align2, Color32, FontId, Painter, Pos2, Stroke};

#[derive(Clone, Debug)]
enum Node {
    T(String),
    Frac(Box<Node>, Box<Node>),
    Sqrt(Box<Node>, Option<Box<Node>>),
    Script { base: Box<Node>, sup: Option<Box<Node>>, sub: Option<Box<Node>> },
    Group(Vec<Node>),
}

#[derive(Clone, Debug)]
enum Op {
    Text { x: f32, y: f32, s: String, z: f32 },
    Line { x1: f32, y1: f32, x2: f32, y2: f32 },
}

#[derive(Clone, Debug)]
/// `bl` = 文字基线距盒顶的距离。所有盒按基线对齐，而不是按盒顶对齐，
/// 否则上标会飘到行顶、分数分母会沉到行底。
struct LBox {
    ops: Vec<Op>,
    w: f32,
    h: f32,
    bl: f32,
}

impl LBox {
    fn shifted(&self, dx: f32, dy: f32) -> Self {
        let mut ops = self.ops.clone();
        for op in &mut ops {
            match op {
                Op::Text { x, y, .. } => { *x += dx; *y += dy; }
                Op::Line { x1, y1, x2, y2 } => {
                    *x1 += dx; *x2 += dx; *y1 += dy; *y2 += dy;
                }
            }
        }
        LBox { ops, w: self.w, h: self.h, bl: self.bl }
    }
    fn empty() -> Self { LBox { ops: Vec::new(), w: 0.0, h: 0.0, bl: 0.0 } }
    /// 把盒内所有图形移到 y >= 0，并同步修正基线。
    fn normalized(mut self) -> Self {
        let mut lo = 0.0_f32;
        for op in &self.ops {
            match op {
                Op::Text { y, .. } => lo = lo.min(*y),
                Op::Line { y1, y2, .. } => lo = lo.min(*y1).min(*y2),
            }
        }
        if lo < 0.0 {
            for op in &mut self.ops {
                match op {
                    Op::Text { y, .. } => *y -= lo,
                    Op::Line { y1, y2, .. } => { *y1 -= lo; *y2 -= lo; }
                }
            }
            self.bl -= lo;
        }
        self
    }
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α", "beta" => "β", "gamma" => "γ", "delta" => "δ",
        "epsilon" | "varepsilon" => "ε", "zeta" => "ζ", "eta" => "η",
        "theta" => "θ", "iota" => "ι", "kappa" => "κ", "lambda" => "λ",
        "mu" => "μ", "nu" => "ν", "xi" => "ξ", "pi" => "π",
        "rho" => "ρ", "sigma" => "σ", "tau" => "τ", "upsilon" => "υ",
        "phi" => "φ", "chi" => "χ", "psi" => "ψ", "omega" => "ω",
        "Gamma" => "Γ", "Delta" => "Δ", "Theta" => "Θ", "Lambda" => "Λ",
        "Xi" => "Ξ", "Pi" => "Π", "Sigma" => "Σ", "Phi" => "Φ",
        "Psi" => "Ψ", "Omega" => "Ω",
        "sum" => "∑", "prod" => "∏", "int" => "∫", "oint" => "∮",
        "infty" => "∞", "partial" => "∂", "nabla" => "∇",
        "times" => "×", "div" => "÷", "pm" => "±", "mp" => "∓",
        "cdot" => "·", "ast" => "∗", "star" => "⋆", "circ" => "∘",
        "leq" | "le" => "≤", "geq" | "ge" => "≥", "neq" | "ne" => "≠",
        "approx" => "≈", "equiv" => "≡", "sim" => "∼", "propto" => "∝",
        "to" | "rightarrow" => "→", "leftarrow" => "←",
        "Rightarrow" => "⇒", "Leftrightarrow" => "⇔",
        "in" => "∈", "notin" => "∉", "subset" => "⊂", "supset" => "⊃",
        "subseteq" => "⊆", "supseteq" => "⊇", "cup" => "∪", "cap" => "∩",
        "emptyset" => "∅", "forall" => "∀", "exists" => "∃",
        "angle" => "∠", "perp" => "⊥", "parallel" => "∥",
        "ldots" | "dots" | "cdots" => "…", "quad" => "  ", "qquad" => "    ",
        "lfloor" => "⌊", "rfloor" => "⌋", "lceil" => "⌈", "rceil" => "⌉",
        "langle" => "⟨", "rangle" => "⟩",
        "hbar" => "ℏ", "ell" => "ℓ", "Re" => "ℜ", "Im" => "ℑ",
        "prime" => "′", "degree" => "°", "percent" => "%",
        _ => return None,
    })
}

struct Parser {
    c: Vec<char>,
    i: usize,
}

impl Parser {
    fn new(s: &str) -> Self { Self { c: s.chars().collect(), i: 0 } }
    fn peek(&self) -> Option<char> { self.c.get(self.i).copied() }
    fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() { self.i += 1; }
        ch
    }
    fn skip_ws(&mut self) { while matches!(self.peek(), Some(' ') | Some('\n') | Some('\t')) { self.i += 1; } }

    fn command_name(&mut self) -> String {
        self.bump(); // backslash
        let mut s = String::new();
        match self.peek() {
            Some(c) if c.is_ascii_alphabetic() => {
                while let Some(c) = self.peek() {
                    if c.is_ascii_alphabetic() { s.push(c); self.i += 1; } else { break; }
                }
            }
            Some(c) => { s.push(c); self.i += 1; }
            None => {}
        }
        s
    }

    /// 读一个参数：{...} 或单个字符/命令。
    fn arg(&mut self) -> Node {
        self.skip_ws();
        if self.peek() == Some('{') {
            self.i += 1;
            return self.seq(true);
        }
        match self.peek() {
            Some('\\') => {
                let save = self.i;
                let name = self.command_name();
                self.i = save;
                if let Some(g) = symbol(&name) {
                    self.command_name();
                    return Node::T(g.to_owned());
                }
                self.atom().unwrap_or_else(|| Node::T(String::new()))
            }
            _ => self.atom().unwrap_or_else(|| Node::T(String::new())),
        }
    }

    fn atom(&mut self) -> Option<Node> {
        let ch = self.peek()?;
        if ch == '{' {
            self.i += 1;
            return Some(self.seq(true));
        }
        if ch == '\\' {
            let name = self.command_name();
            return Some(match name.as_str() {
                "frac" | "dfrac" | "tfrac" => {
                    let a = self.arg();
                    let b = self.arg();
                    Node::Frac(Box::new(a), Box::new(b))
                }
                "sqrt" => {
                    self.skip_ws();
                    let idx = if self.peek() == Some('[') {
                        self.i += 1;
                        let mut s = String::new();
                        while let Some(c) = self.bump() {
                            if c == ']' { break; }
                            s.push(c);
                        }
                        Some(Box::new(Node::T(s)))
                    } else { None };
                    let body = self.arg();
                    Node::Sqrt(Box::new(body), idx)
                }
                "text" | "mathrm" | "operatorname" | "mathbf" | "mathit" => {
                    let inner = self.arg();
                    Node::T(plain(&inner))
                }
                "left" => {
                    let open = self.bump().unwrap_or('(');
                    let inner = self.seq_until_right();
                    let close = if self.peek() == Some('\\') {
                        let save = self.i;
                        let n = self.command_name();
                        if n == "right" { self.bump().unwrap_or(')') }
                        else { self.i = save; ')' }
                    } else { ')' };
                    let mut v = vec![Node::T(open.to_string()), inner];
                    v.push(Node::T(close.to_string()));
                    Node::Group(v)
                }
                "right" => {
                    self.bump();
                    Node::T(String::new())
                }
                "," | ";" | ":" | "!" | " " => Node::T(" ".into()),
                "{" => Node::T("{".into()),
                "}" => Node::T("}".into()),
                "\\" => Node::T("\n".into()),
                other => Node::T(symbol(other).unwrap_or(other).to_owned()),
            });
        }
        self.i += 1;
        Some(Node::T(ch.to_string()))
    }

    fn seq_until_right(&mut self) -> Node {
        let mut out = Vec::new();
        loop {
            if self.i >= self.c.len() { break; }
            if self.peek() == Some('\\') {
                let save = self.i;
                let n = {
                    self.i += 1;
                    let mut s = String::new();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_alphabetic() { s.push(c); self.i += 1; } else { break; }
                    }
                    s
                };
                self.i = save;
                if n == "right" { break; }
            }
            self.push_atom(&mut out);
        }
        Node::Group(out)
    }

    fn push_atom(&mut self, out: &mut Vec<Node>) {
        if self.peek() == Some('}') { self.i += 1; return; }
        let Some(node) = self.atom() else { return; };
        // 上标 / 下标附加到前一个原子
        let mut node = node;
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else { break; };
            if c != '^' && c != '_' { break; }
            self.i += 1;
            let script = self.arg();
            match &mut node {
                Node::Script { sup, sub, .. } => {
                    if c == '^' { *sup = Some(Box::new(script)); }
                    else { *sub = Some(Box::new(script)); }
                }
                _ => {
                    let base = std::mem::replace(&mut node, Node::T(String::new()));
                    node = Node::Script {
                        base: Box::new(base),
                        sup: if c == '^' { Some(Box::new(script.clone())) } else { None },
                        sub: if c == '_' { Some(Box::new(script)) } else { None },
                    };
                }
            }
        }
        out.push(node);
    }

    fn seq(&mut self, until_brace: bool) -> Node {
        let mut out = Vec::new();
        loop {
            if self.i >= self.c.len() { break; }
            if until_brace && self.peek() == Some('}') { self.i += 1; break; }
            if self.i >= self.c.len() { break; }
            self.push_atom(&mut out);
        }
        Node::Group(out)
    }
}

fn plain(n: &Node) -> String {
    match n {
        Node::T(s) => s.clone(),
        Node::Group(v) => v.iter().map(plain).collect(),
        Node::Frac(a, b) => format!("{}/{}", plain(a), plain(b)),
        Node::Sqrt(a, _) => plain(a),
        Node::Script { base, .. } => plain(base),
    }
}

fn text_width(p: &Painter, s: &str, z: f32) -> f32 {
    p.layout_no_wrap(s.to_owned(), FontId::proportional(z), Color32::WHITE)
        .size().x
}

fn text_box(s: &str, z: f32, p: &Painter) -> LBox {
    let w = text_width(p, s, z);
    let h = z * 1.25;
    // 文字以 LEFT_TOP 绘制，基线约在 0.95 倍字号处。
    LBox {
        ops: vec![Op::Text { x: 0.0, y: 0.0, s: s.to_owned(), z }],
        w, h, bl: z * 0.95,
    }
}

fn layout(n: &Node, z: f32, p: &Painter) -> LBox {
    match n {
        Node::T(s) => text_box(s, z, p),
        Node::Group(v) => {
            // 先量出所有子盒，再按统一基线对齐。
            let boxes: Vec<LBox> = v.iter().map(|it| layout(it, z, p)).collect();
            let bl = boxes.iter().map(|b| b.bl).fold(0.0_f32, f32::max);
            let mut out = LBox::empty();
            for bx in &boxes {
                let dy = bl - bx.bl;
                out.ops.extend(bx.shifted(out.w, dy).ops);
                out.w += bx.w;
                out.h = out.h.max(bx.h + dy);
            }
            out.h = out.h.max(bl + z * 0.3);
            out.bl = bl;
            out
        }
        Node::Frac(a, b) => {
            let top = layout(a, z * 0.92, p);
            let bot = layout(b, z * 0.92, p);
            let w = top.w.max(bot.w) + z * 0.24;
            // 关键：分数的基线仍是普通文字基线；分子向上、分母向下排布，
            // 而不是把整个盒的基线抬高（那会压低同组所有文字）。
            let bl = z * 0.95;
            let top_y = bl - z * 0.48 - top.bl;
            let bot_y = bl + z * 0.52 - bot.bl;
            let bar_y = bl - z * 0.08;
            let mut ops = Vec::new();
            ops.extend(top.shifted((w - top.w) / 2.0, top_y).ops);
            ops.extend(bot.shifted((w - bot.w) / 2.0, bot_y).ops);
            ops.push(Op::Line { x1: 0.0, y1: bar_y, x2: w, y2: bar_y });
            LBox { ops, w, h: bl + z * 0.52 + bot.h * 0.25, bl }.normalized()
        }
        Node::Sqrt(body, _idx) => {
            let rad = text_box("√", z * 1.15, p);
            let inner = layout(body, z, p);
            let w = rad.w + inner.w + z * 0.12;
            let h = inner.h.max(rad.h) + z * 0.14;
            let mut ops = Vec::new();
            ops.extend(rad.shifted(0.0, 0.0).ops);
            ops.extend(inner.shifted(rad.w, 0.0).ops);
            ops.push(Op::Line {
                x1: rad.w, y1: z * 0.06, x2: w, y2: z * 0.06,
            });
            // 根号内文字与普通文字共用基线。
            LBox { ops, w, h, bl: inner.bl }
        }
        Node::Script { base, sup, sub } => {
            let b = layout(base, z, p);
            let sz = z * 0.72;
            let up = sup.as_ref().map(|q| layout(q, sz, p));
            let dn = sub.as_ref().map(|q| layout(q, sz, p));
            let sw = up.as_ref().map(|x| x.w).unwrap_or(0.0)
                .max(dn.as_ref().map(|x| x.w).unwrap_or(0.0));
            // 主字符的基线就是整个脚本盒的基线，上标/下标只是相对偏移。
            let bl = b.bl;
            let mut ops = Vec::new();
            ops.extend(b.shifted(0.0, 0.0).ops);
            if let Some(u) = up {
                ops.extend(u.shifted(b.w, bl - z * 0.72 - u.bl).ops);
            }
            if let Some(q) = dn {
                ops.extend(q.shifted(b.w, bl + z * 0.30 - q.bl).ops);
            }
            LBox { ops, w: b.w + sw, h: (bl + z * 0.62).max(b.h), bl }
                .normalized()
        }
    }
}

fn root(tex: &str) -> Node {
    let mut p = Parser::new(tex);
    p.seq(false)
}

/// 公式盒的像素尺寸，供 UI 预留空间。
pub fn measure(p: &Painter, tex: &str, z: f32) -> (f32, f32) {
    let b = layout(&root(tex), z, p);
    (b.w.max(z * 0.5), b.h.max(z * 1.1))
}

/// 公式基线距盒顶的距离，行内公式据此与正文对齐。
pub fn baseline(p: &Painter, tex: &str, z: f32) -> f32 {
    layout(&root(tex), z, p).bl
}

/// 以 `baseline_y` 为文字基线、`left` 为左边界绘制，返回占用宽度。
pub fn paint(p: &Painter, tex: &str, left: f32, baseline_y: f32, z: f32,
             color: Color32) -> f32 {
    let n = root(tex);
    let b = layout(&n, z, p);
    let top = baseline_y - b.bl;
    for op in &b.ops {
        match op {
            Op::Text { x, y, s, z: sz } => {
                if !s.is_empty() {
                    p.text(Pos2::new(left + x, top + y), Align2::LEFT_TOP,
                           s, FontId::proportional(*sz), color);
                }
            }
            Op::Line { x1, y1, x2, y2 } => {
                p.line_segment(
                    [Pos2::new(left + x1, top + y1), Pos2::new(left + x2, top + y2)],
                    Stroke::new(1.0_f32.max(z * 0.055), color));
            }
        }
    }
    b.w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_share_one_baseline() {
        // 普通文字、上下标、分数混排时，所有盒必须共享同一基线，
        // 否则上标会飘到行顶、分母会沉到行底。
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let p = egui::Painter::new(
                ctx.clone(), egui::LayerId::background(),
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 400.0)));
            let b = layout(&root(r"E = mc^2 + rac{1}{3} + x_i"), 16.0, &p);
            assert!(b.bl > 0.0 && b.bl <= b.h, "bl={} h={}", b.bl, b.h);
            let plain = layout(&root("x"), 16.0, &p);
            let group = layout(&root("x^2 + y"), 16.0, &p);
            let frac = layout(&root(r"rac{1}{3}"), 16.0, &p);
            // 任何结构盒的基线都必须落在盒内，且相对普通文字的抬升
            // 不超过半个字号：否则整行文字会被压低，出现「错位」。
            for (name, q) in [("plain", &plain), ("script", &group), ("frac", &frac)] {
                assert!(q.bl > 0.0 && q.bl <= q.h,
                        "{name}: bl={} h={}", q.bl, q.h);
                assert!(q.bl - plain.bl <= 16.0 * 0.6,
                        "{name}: baseline lifted too much {} vs {}", q.bl, plain.bl);
            }
        });
    }

    #[test]
    fn parser_handles_fraction_scripts_and_symbols() {
        let n = root("\\frac{a}{b} + x^2_i + \\alpha");
        let s = format!("{n:?}");
        assert!(s.contains("Frac"));
        assert!(s.contains("Script"));
        assert!(s.contains("α"));
    }

    #[test]
    fn unknown_command_does_not_disappear() {
        let n = root("\\foo");
        assert!(format!("{n:?}").contains("foo"));
    }
}
