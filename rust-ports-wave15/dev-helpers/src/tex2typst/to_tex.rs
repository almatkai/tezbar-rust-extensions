//! Writes a Typst tree as LaTeX math.
use super::{names, typst::Typst};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Open,
    Close,
    Comma,
    Sign,
    /// Stands directly before a bracket: `f(x)`, `\sin(x)`.
    Name,
    Other,
}

struct Piece {
    text: String,
    kind: Kind,
}

pub struct Writer {
    /// Names and code without a counterpart in LaTeX.
    pub unknown: Vec<String>,
}

/// Upright names Typst knows and LaTeX does not.
const MORE_OPERATORS: [&str; 13] = ["csch", "ctg", "id", "im", "lcm", "sech", "sinc", "tg", "tr", "ch", "sh", "th", "cth"];
const LARGE: [&str; 18] = [
    "sum", "prod", "coprod", "int", "iint", "iiint", "iiiint", "oint", "oiint", "oiiint", "bigcup", "bigcap", "bigvee", "bigwedge",
    "bigoplus", "bigotimes", "bigodot", "biguplus",
];

fn other(text: impl Into<String>) -> Piece {
    Piece { text: text.into(), kind: Kind::Other }
}

fn joined(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for (index, piece) in pieces.iter().enumerate() {
        if let Some(left) = index.checked_sub(1).map(|i| &pieces[i]) {
            let before = index.checked_sub(2).map(|i| pieces[i].kind);
            let leading = matches!(left.text.as_str(), "-" | "+") && before.is_none_or(|k| matches!(k, Kind::Open | Kind::Sign | Kind::Comma));
            // Letters after `\alpha` would become part of the name.
            let bound = left.text.starts_with('\\')
                && left.text.ends_with(|c: char| c.is_ascii_alphabetic())
                && piece.text.starts_with(|c: char| c.is_ascii_alphabetic());
            let glued = left.kind == Kind::Open
                || matches!(piece.kind, Kind::Close | Kind::Comma)
                || (left.kind == Kind::Name && piece.kind == Kind::Open)
                || leading;
            if bound || !glued {
                out.push(' ');
            }
        }
        out.push_str(&piece.text);
    }
    out
}

fn text(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    for c in content.chars() {
        match c {
            '\\' => out.push_str("\\textbackslash{}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '{' | '}' | '%' | '$' | '#' | '&' | '_' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

fn character(c: char) -> Piece {
    let kind = match c {
        '(' | '[' | '{' => Kind::Open,
        ')' | ']' | '}' => Kind::Close,
        ',' | ';' => Kind::Comma,
        c if c.is_alphanumeric() => Kind::Name,
        c if c.is_ascii_punctuation() => Kind::Sign,
        _ => Kind::Other,
    };
    let text = match c {
        '{' | '}' | '%' | '#' | '$' | '&' | '_' => format!("\\{c}"),
        '\\' => "\\backslash".into(),
        '^' => "\\wedge".into(),
        c => names::tex_letter(c).map_or_else(|| c.to_string(), |name| format!("\\{name}")),
    };
    Piece { text, kind }
}

/// What to write after `\left`, `\middle` or `\right`.
fn delimiter(node: &Typst) -> Option<String> {
    match node {
        Typst::Char(c @ ('(' | ')' | '[' | ']' | '|' | '/')) => Some(c.to_string()),
        Typst::Char(c @ ('{' | '}')) => Some(format!("\\{c}")),
        Typst::Char(c) => names::tex_letter(*c).filter(|name| is_delimiter(name)).map(|name| format!("\\{name}")),
        Typst::Name(name) if name == "bar.v" || name == "bar" => Some("|".into()),
        Typst::Name(name) => names::tex_symbol(name).filter(|name| is_delimiter(name)).map(|name| format!("\\{name}")),
        _ => None,
    }
}

fn is_delimiter(tex: &str) -> bool {
    matches!(
        tex,
        "langle" | "rangle" | "lfloor" | "rfloor" | "lceil" | "rceil" | "Vert" | "vert" | "|" | "uparrow" | "downarrow" | "llbracket" | "rrbracket"
    )
}

/// Whether something is taller than a line, so that brackets around it have to grow.
fn tall(nodes: &[Typst]) -> bool {
    nodes.iter().any(|node| match node {
        Typst::Fraction(..) => true,
        Typst::Name(name) => names::tex_symbol(name).is_some_and(|tex| LARGE.contains(&tex)),
        Typst::Call { name, .. } => matches!(name.as_str(), "frac" | "mat" | "vec" | "cases" | "binom" | "display"),
        Typst::Script { base, .. } => tall(std::slice::from_ref(base)),
        Typst::Brackets { body, .. } | Typst::Row(body) => tall(body),
        _ => false,
    })
}

/// The word of an option such as `delim: "["`, `delim: #none` or `limits: #true`.
fn setting<'a>(named: &'a [(String, Vec<Typst>)], key: &str) -> Option<&'a str> {
    let (_, value) = named.iter().find(|(name, _)| name == key)?;
    match value.as_slice() {
        [Typst::Text(text) | Typst::Code(text) | Typst::Name(text) | Typst::Number(text)] => Some(text),
        _ => None,
    }
}

/// The numbers of `key: 1` or `key: (1, 2)` in the code of an `augment` option.
fn places(code: &str, key: &str) -> Vec<usize> {
    let Some((_, rest)) = code.split_once(key) else { return vec![] };
    let rest = rest.trim_start_matches([':', ' ']);
    let end = if rest.starts_with('(') { rest.find(')') } else { rest.find([',', ')']) };
    let numbers = &rest[..end.unwrap_or(rest.len())];
    numbers.trim_start_matches('(').split(',').filter_map(|n| n.trim().parse().ok()).collect()
}

/// Several arguments as the text they were, for calls that take all of it.
fn listed(rows: &[Vec<Vec<Typst>>]) -> Vec<Typst> {
    let mut body = vec![];
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            body.push(Typst::Char(';'));
        }
        for (index, arg) in row.iter().enumerate() {
            if index > 0 {
                body.push(Typst::Char(','));
            }
            body.extend(arg.iter().cloned());
        }
    }
    body
}

/// `$…$` inside of code.
fn inner_math(code: &str) -> Option<&str> {
    let (_, rest) = code.split_once('$')?;
    rest.rsplit_once('$').map(|(math, _)| math)
}

impl Writer {
    pub fn text(&mut self, nodes: &[Typst]) -> String {
        let inside = self.line(nodes);
        if nodes.iter().any(|n| matches!(n, Typst::Cell | Typst::Break)) {
            return format!("\\begin{{aligned}} {inside} \\end{{aligned}}");
        }
        inside
    }

    fn line(&mut self, nodes: &[Typst]) -> String {
        let pieces: Vec<Piece> = nodes.iter().flat_map(|node| self.pieces(node)).collect();
        joined(&pieces)
    }

    fn pieces(&mut self, node: &Typst) -> Vec<Piece> {
        vec![match node {
            Typst::Char(c) => character(*c),
            Typst::Number(number) => other(number.as_str()),
            Typst::Text(content) => other(format!("\\text{{{}}}", text(content))),
            Typst::Cell => other("&"),
            Typst::Break => other("\\\\"),
            Typst::Row(nodes) => return nodes.iter().flat_map(|node| self.pieces(node)).collect(),
            Typst::Name(name) => return self.name(name),
            Typst::Code(code) => return self.code(code),
            Typst::Fraction(top, bottom) => other(format!("\\frac{{{}}}{{{}}}", self.line(top), self.line(bottom))),
            Typst::Brackets { open, close, body } => return self.brackets(*open, *close, body),
            Typst::Script { base, primes, sub, sup } => return self.script(base, *primes, sub.as_deref(), sup.as_deref()),
            Typst::Call { name, named, rows } => return self.call(name, named, rows),
        }]
    }

    fn brackets(&mut self, open: char, close: char, body: &[Typst]) -> Vec<Piece> {
        let (left, right) = (Typst::Char(open), Typst::Char(close));
        if let (true, Some(left), Some(right)) = (tall(body), delimiter(&left), delimiter(&right)) {
            return vec![self.fence(&left, &right, body)];
        }
        let mut pieces = vec![Piece { kind: Kind::Open, ..character(open) }];
        pieces.extend(body.iter().flat_map(|node| self.pieces(node)));
        pieces.push(Piece { kind: Kind::Close, ..character(close) });
        pieces
    }

    fn fence(&mut self, left: &str, right: &str, body: &[Typst]) -> Piece {
        // `\left\langle x` needs its space, `\left(x` does not.
        other(format!("\\left{left} {} \\right{right}", self.line(body)))
    }

    fn name(&mut self, name: &str) -> Vec<Piece> {
        let name = name.strip_prefix("sym.").or_else(|| name.strip_prefix("math.")).unwrap_or(name);
        let sign = |tex: &str| {
            let relation = name.starts_with(|c: char| !c.is_alphabetic());
            Piece { text: format!("\\{tex}"), kind: if relation { Kind::Sign } else { Kind::Name } }
        };
        if let Some(tex) = names::tex_symbol(name) {
            return vec![sign(tex)];
        }
        if names::is_operator(name) {
            return vec![sign(name)];
        }
        let letters: Vec<char> = name.chars().collect();
        match (name, letters.as_slice()) {
            ("dif", _) => return vec![other("\\mathrm{d}")],
            ("Dif", _) => return vec![other("\\mathrm{D}")],
            ("mod", _) => return vec![other("\\bmod")],
            ("zws" | "zwj" | "none", _) => return vec![],
            (_, [a, b]) if a == b && a.is_ascii_uppercase() => return vec![other(format!("\\mathbb{{{a}}}"))],
            _ => {}
        }
        if MORE_OPERATORS.contains(&name) {
            return vec![Piece { text: format!("\\operatorname{{{name}}}"), kind: Kind::Name }];
        }
        if matches!(name, "Alpha" | "Beta" | "Epsilon" | "Zeta" | "Eta" | "Iota" | "Kappa" | "Mu" | "Nu" | "Omicron" | "Rho" | "Tau" | "Chi") {
            return vec![sign(name)];
        }
        if let Some(tex) = name.strip_suffix(".not").and_then(names::tex_symbol) {
            return vec![other(format!("\\not\\{tex}"))];
        }
        if !name.starts_with(|c: char| c.is_ascii()) {
            return letters.into_iter().map(character).collect();
        }
        self.unknown.push(name.to_owned());
        vec![Piece { text: format!("\\operatorname{{{}}}", text(name)), kind: Kind::Name }]
    }

    fn code(&mut self, code: &str) -> Vec<Piece> {
        let compact: String = code.split_whitespace().collect();
        if let Some(length) = compact.strip_prefix("h(").and_then(|rest| rest.strip_suffix(')')) {
            return vec![other(if length == "-1em/6" { "\\!".into() } else { format!("\\hspace{{{length}}}") })];
        }
        let math = inner_math(code).and_then(|math| super::typst::read(math).ok());
        if let Some(nodes) = math {
            let inside = self.line(&nodes);
            if code.starts_with("hide") {
                return vec![other(format!("\\phantom{{{inside}}}"))];
            }
            if code.starts_with("box") || code.starts_with("rect") {
                return vec![other(format!("\\boxed{{{inside}}}"))];
            }
            let colour = compact.split_once("fill:").map(|(_, rest)| rest.split([',', ')']).next().unwrap_or_default());
            if let Some(colour) = colour.filter(|c| code.starts_with("text") && c.bytes().all(|b| b.is_ascii_alphabetic())) {
                return vec![other(format!("\\textcolor{{{colour}}}{{{inside}}}"))];
            }
        }
        if !matches!(code, "none" | "true" | "false") {
            let name = code.split(['(', '[']).next().unwrap_or_default();
            self.unknown.push(format!("#{name}"));
        }
        vec![]
    }

    /// A script with braces where LaTeX needs them.
    fn small(&mut self, nodes: &[Typst]) -> String {
        let text = self.line(nodes);
        if text.chars().count() == 1 { text } else { format!("{{{text}}}") }
    }

    fn script(&mut self, base: &Typst, primes: usize, sub: Option<&[Typst]>, sup: Option<&[Typst]>) -> Vec<Piece> {
        if let Typst::Call { name, rows, .. } = base {
            let inner: &[Typst] = rows.first().and_then(|row| row.first()).map(Vec::as_slice).unwrap_or_default();
            if name == "stretch" && matches!(inner, [Typst::Name(arrow)] if matches!(arrow.as_str(), "->" | "<-" | "arrow.r" | "arrow.l")) {
                let left = matches!(inner, [Typst::Name(arrow)] if matches!(arrow.as_str(), "<-" | "arrow.l"));
                let below = sub.map(|s| format!("[{}]", self.line(s))).unwrap_or_default();
                let above = sup.map(|s| self.line(s)).unwrap_or_default();
                return vec![other(format!("\\x{}arrow{below}{{{above}}}", if left { "left" } else { "right" }))];
            }
            if name == "limits" {
                return vec![self.limits(inner, sub, sup)];
            }
        }
        let mut pieces = self.pieces(base);
        let group = matches!(base, Typst::Fraction(..) | Typst::Row(_) | Typst::Script { .. });
        if group || pieces.is_empty() {
            pieces = vec![other(format!("{{{}}}", joined(&pieces)))];
        }
        if let Some(last) = pieces.last_mut() {
            last.text.push_str(&"'".repeat(primes));
            for (mark, value) in [('_', sub), ('^', sup)] {
                if let Some(value) = value {
                    let value = self.small(value);
                    last.text.push(mark);
                    last.text.push_str(&value);
                    if last.kind == Kind::Name {
                        last.kind = Kind::Other;
                    }
                }
            }
        }
        pieces
    }

    fn limits(&mut self, inner: &[Typst], sub: Option<&[Typst]>, sup: Option<&[Typst]>) -> Piece {
        let base = self.line(inner);
        let own = base.strip_prefix('\\').is_some_and(|name| LARGE.contains(&name) || names::is_operator(name)) || base.starts_with("\\operatorname");
        if own {
            let mut text = format!("{base}\\limits");
            for (mark, value) in [('_', sub), ('^', sup)] {
                if let Some(value) = value {
                    text.push(mark);
                    text.push_str(&self.small(value));
                }
            }
            return other(text);
        }
        let mut text = base;
        if let Some(above) = sup {
            text = format!("\\overset{{{}}}{{{text}}}", self.line(above));
        }
        if let Some(below) = sub {
            text = format!("\\underset{{{}}}{{{text}}}", self.line(below));
        }
        other(text)
    }

    fn matrix(&mut self, named: &[(String, Vec<Typst>)], rows: &[Vec<Vec<Typst>>]) -> Piece {
        let environment = match setting(named, "delim") {
            None | Some("(" | ")" | "paren.l" | "paren.r") => "pmatrix",
            Some("[" | "]" | "bracket.l" | "bracket.r") => "bmatrix",
            Some("{" | "}" | "brace.l" | "brace.r") => "Bmatrix",
            Some("|" | "bar.v") => "vmatrix",
            Some("||" | "‖" | "bar.v.double") => "Vmatrix",
            Some(_) => "matrix",
        };
        let body: Vec<String> = rows.iter().map(|row| row.iter().map(|cell| self.line(cell)).collect::<Vec<_>>().join(" & ")).collect();
        let augment = setting(named, "augment").unwrap_or_default();
        let across = places(augment, "hline");
        let down = augment.parse().map_or_else(|_| places(augment, "vline"), |line| vec![line]);
        let mut joined = String::new();
        for (index, row) in body.iter().enumerate() {
            if index > 0 {
                joined.push_str(if across.contains(&index) { " \\\\ \\hline " } else { " \\\\ " });
            }
            joined.push_str(row);
        }
        let body = joined;
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        let inside = |lines: &[usize], size: usize| lines.iter().any(|line| (1..size).contains(line));
        if inside(&across, rows.len()) || inside(&down, width) {
            let columns: String = (0..width).map(|at| if at > 0 && down.contains(&at) { "|c" } else { "c" }).collect();
            let array = format!("\\begin{{array}}{{{columns}}} {body} \\end{{array}}");
            let (left, right) = match environment {
                "pmatrix" => ("(", ")"),
                "bmatrix" => ("[", "]"),
                "Bmatrix" => ("\\{", "\\}"),
                "vmatrix" => ("|", "|"),
                "Vmatrix" => ("\\|", "\\|"),
                _ => return other(array),
            };
            return other(format!("\\left{left} {array} \\right{right}"));
        }
        other(format!("\\begin{{{environment}}} {body} \\end{{{environment}}}"))
    }

    fn call(&mut self, name: &str, named: &[(String, Vec<Typst>)], rows: &[Vec<Vec<Typst>>]) -> Vec<Piece> {
        let name = name.strip_prefix("math.").unwrap_or(name);
        let args: Vec<&[Typst]> = rows.first().map(|row| row.iter().map(Vec::as_slice).collect()).unwrap_or_default();
        let first: &[Typst] = args.first().copied().unwrap_or_default();
        let second: &[Typst] = args.get(1).copied().unwrap_or_default();
        let piece = match (name, args.len()) {
            ("frac", 2) => format!("\\frac{{{}}}{{{}}}", self.line(first), self.line(second)),
            ("binom", 2..) => {
                let below: Vec<String> = args[1..].iter().map(|arg| self.line(arg)).collect();
                format!("\\binom{{{}}}{{{}}}", self.line(first), below.join(", "))
            }
            ("root", 2) => format!("\\sqrt[{}]{{{}}}", self.line(first), self.line(second)),
            ("overbrace" | "underbrace" | "overbracket" | "underbracket", 2) => {
                let mark = if name.starts_with("over") { '^' } else { '_' };
                format!("\\{name}{{{}}}{mark}{{{}}}", self.line(first), self.line(second))
            }
            ("mat", _) => return vec![self.matrix(named, rows)],
            ("vec", _) => {
                let column: Vec<Vec<Vec<Typst>>> = args.iter().map(|arg| vec![arg.to_vec()]).collect();
                return vec![self.matrix(named, &column)];
            }
            ("cases", _) => {
                let lines: Vec<String> = args.iter().map(|arg| self.line(arg)).collect();
                let environment = if setting(named, "reverse") == Some("true") { "rcases" } else { "cases" };
                format!("\\begin{{{environment}}} {} \\end{{{environment}}}", lines.join(" \\\\ "))
            }
            ("abs", 1) => return vec![self.fence("|", "|", first)],
            ("norm", 1) => return vec![self.fence("\\|", "\\|", first)],
            ("floor", 1) => return vec![self.fence("\\lfloor", "\\rfloor", first)],
            ("ceil", 1) => return vec![self.fence("\\lceil", "\\rceil", first)],
            ("round", 1) => return vec![self.fence("\\lfloor", "\\rceil", first)],
            ("lr", 1..) => return vec![self.stretched(&listed(rows))],
            ("mid", 1) => match first {
                [only] => format!("\\middle{}", delimiter(only).unwrap_or_else(|| "|".into())),
                _ => self.line(first),
            },
            ("op", 1) => {
                let star = if setting(named, "limits") == Some("true") { "*" } else { "" };
                match first {
                    [Typst::Text(word)] if names::is_operator(word) => format!("\\{word}"),
                    [Typst::Text(word)] => format!("\\operatorname{star}{{{}}}", text(word)),
                    _ => format!("\\operatorname{star}{{{}}}", self.line(first)),
                }
            }
            ("limits", 1) => return vec![self.limits(first, None, None)],
            ("scripts" | "class", _) => self.line(args.last().copied().unwrap_or_default()),
            ("stretch", 1) => self.line(first),
            ("attach", 1) => self.attached(first, named),
            ("display" | "inline" | "script" | "sscript", 1) => {
                let style = match name {
                    "display" => "displaystyle",
                    "inline" => "textstyle",
                    "script" => "scriptstyle",
                    _ => "scriptscriptstyle",
                };
                format!("{{\\{style} {}}}", self.line(first))
            }
            ("accent", 2) => {
                let mark = match second {
                    [Typst::Name(mark)] => names::tex_function(match mark.as_str() {
                        "->" | "arrow.r" => "arrow",
                        "<-" => "arrow.l",
                        "<->" => "arrow.l.r",
                        mark => mark,
                    }),
                    _ => None,
                };
                let Some(mark) = mark else { return self.applied(name, rows) };
                format!("\\{mark}{{{}}}", self.line(first))
            }
            ("upright", 1) => match first {
                [Typst::Call { name, rows, .. }] if name == "bold" => {
                    format!("\\mathbf{{{}}}", rows.iter().flatten().map(|arg| self.line(arg)).collect::<Vec<_>>().join(", "))
                }
                [Typst::Text(word)] => format!("\\mathrm{{{}}}", text(word)),
                _ => format!("\\mathrm{{{}}}", self.line(first)),
            },
            ("serif", 1) => format!("\\mathrm{{{}}}", self.line(first)),
            ("bold" | "italic" | "sans" | "mono", 1) if matches!(first, [Typst::Text(_)]) => {
                let command = match name {
                    "bold" => "textbf",
                    "italic" => "textit",
                    "sans" => "textsf",
                    _ => "texttt",
                };
                let [Typst::Text(word)] = first else { return vec![] };
                format!("\\{command}{{{}}}", text(word))
            }
            (_, 1) if names::tex_function(name).is_some() => {
                format!("\\{}{{{}}}", names::tex_function(name).unwrap_or_default(), self.line(first))
            }
            // Not a function: a symbol with brackets after it.
            _ => return self.applied(name, rows),
        };
        vec![other(piece)]
    }

    fn applied(&mut self, name: &str, rows: &[Vec<Vec<Typst>>]) -> Vec<Piece> {
        let mut pieces = self.name(name);
        pieces.extend(self.brackets('(', ')', &listed(rows)));
        pieces
    }

    /// `lr(…)` with whatever stands at its ends.
    fn stretched(&mut self, nodes: &[Typst]) -> Piece {
        if let [Typst::Brackets { open, close, body }] = nodes {
            if let (Some(left), Some(right)) = (delimiter(&Typst::Char(*open)), delimiter(&Typst::Char(*close))) {
                return self.fence(&left, &right, body);
            }
        }
        let left = nodes.first().and_then(delimiter);
        let rest = if left.is_some() { &nodes[1..] } else { nodes };
        let right = rest.last().and_then(delimiter);
        let rest = if right.is_some() { &rest[..rest.len() - 1] } else { rest };
        if left.is_none() && right.is_none() {
            return other(self.line(nodes));
        }
        self.fence(left.as_deref().unwrap_or("."), right.as_deref().unwrap_or("."), rest)
    }

    fn attached(&mut self, base: &[Typst], named: &[(String, Vec<Typst>)]) -> String {
        let mut place = |keys: [&str; 2]| {
            let (_, value) = named.iter().find(|(name, _)| keys.contains(&name.as_str()))?;
            Some(self.small(value))
        };
        let scripts = |low: Option<String>, high: Option<String>| {
            let low = low.map(|t| format!("_{t}")).unwrap_or_default();
            format!("{low}{}", high.map(|t| format!("^{t}")).unwrap_or_default())
        };
        let before = scripts(place(["bl", "bl"]), place(["tl", "tl"]));
        let after = scripts(place(["b", "br"]), place(["t", "tr"]));
        let before = if before.is_empty() { before } else { format!("{{}}{before}") };
        format!("{before}{{{}}}{after}", self.line(base))
    }
}
