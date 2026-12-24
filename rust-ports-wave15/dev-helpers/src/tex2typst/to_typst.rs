//! Writes a LaTeX tree as Typst math.
use super::{names, tex::Tex};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// A name with several letters, such as `alpha`.
    Word,
    /// A name such as `sin`, which stands directly before its argument.
    Operator,
    Letter,
    Number,
    /// `=`, `+`, `<=` and other signs.
    Sign,
    Open,
    Close,
    Comma,
    /// `sqrt(x)` or `"text"`: safe to stand anywhere.
    Whole,
    Fraction,
    Scripted,
    Cell,
    Break,
}

#[derive(Debug, Clone)]
struct Piece {
    text: String,
    kind: Kind,
}

impl Piece {
    fn new(kind: Kind, text: impl Into<String>) -> Self {
        Self { text: text.into(), kind }
    }
}

pub struct Writer {
    /// Commands that have no counterpart here. They are kept by name.
    pub unknown: Vec<String>,
}

/// Text in quotes.
fn string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn glued(before: Option<&Piece>, left: &Piece, right: &Piece) -> bool {
    use Kind::*;
    // A sign that belongs to what follows: `-x`, `(-1)`, `= -1`.
    let leading = matches!(left.text.as_str(), "-" | "+")
        && before.is_none_or(|b| matches!(b.kind, Open | Sign | Comma | Cell | Break | Operator));
    match (left.kind, right.kind) {
        (Open, _) | (_, Close | Comma) => true,
        (Cell, Sign) => true,
        (_, Open) => matches!(left.kind, Letter | Operator),
        (Number, Number) => true,
        (Number, Scripted) => right.text.starts_with(|c: char| c.is_ascii_digit()),
        (_, Sign) if right.text == "!" => true,
        _ => leading,
    }
}

fn joined(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for (index, piece) in pieces.iter().enumerate() {
        if let Some(left) = index.checked_sub(1).and_then(|i| pieces.get(i)) {
            let before = index.checked_sub(2).and_then(|i| pieces.get(i));
            if !glued(before, left, piece) {
                out.push(' ');
            }
        }
        out.push_str(&piece.text);
    }
    out
}

/// Escapes brackets without a partner, which would end the function call around them.
fn balanced(mut pieces: Vec<Piece>) -> Vec<Piece> {
    let mut open: Vec<usize> = vec![];
    let mut alone: Vec<usize> = vec![];
    for (index, piece) in pieces.iter().enumerate() {
        match piece.kind {
            Kind::Open => open.push(index),
            Kind::Close if open.pop().is_none() => alone.push(index),
            _ => {}
        }
    }
    for index in alone.into_iter().chain(open) {
        let piece = &mut pieces[index];
        piece.text = format!("\\{}", piece.text);
        piece.kind = Kind::Whole;
    }
    pieces
}

/// Pieces as one argument of a call: a comma, semicolon or colon has to be escaped there.
fn argument(pieces: Vec<Piece>) -> String {
    let mut pieces = balanced(pieces);
    let mut depth = 0i32;
    for index in 0..pieces.len() {
        let after_name = index == 1 && matches!(pieces[0].kind, Kind::Word | Kind::Letter | Kind::Operator);
        let piece = &mut pieces[index];
        match piece.kind {
            Kind::Open => depth += 1,
            Kind::Close => depth -= 1,
            Kind::Comma if depth == 0 => piece.text = format!("\\{}", piece.text),
            Kind::Sign if after_name && piece.text == ":" => piece.text = "\\:".into(),
            _ => {}
        }
    }
    joined(&pieces)
}

fn is_plain(pieces: &[Piece]) -> bool {
    matches!(pieces, [only] if matches!(only.kind, Kind::Word | Kind::Letter | Kind::Number | Kind::Whole | Kind::Operator))
}

/// What stands after `_` or `^`.
fn script(pieces: Vec<Piece>) -> String {
    match pieces.as_slice() {
        [] => "\"\"".into(),
        [sign] if matches!(sign.kind, Kind::Sign) && sign.text.chars().count() == 1 && sign.text != ":" => sign.text.clone(),
        _ if is_plain(&pieces) => joined(&pieces),
        _ => format!("({})", joined(&balanced(pieces))),
    }
}

/// One side of a fraction.
fn side(pieces: Vec<Piece>) -> String {
    let scripted = matches!(pieces.as_slice(), [only] if only.kind == Kind::Scripted);
    if pieces.is_empty() {
        "\"\"".into()
    } else if scripted || is_plain(&pieces) {
        joined(&pieces)
    } else {
        format!("({})", joined(&balanced(pieces)))
    }
}

fn character(c: char) -> Piece {
    let kind = match c {
        '(' | '[' => Kind::Open,
        ')' | ']' => Kind::Close,
        ',' | ';' => Kind::Comma,
        '0'..='9' => Kind::Number,
        c if c.is_alphabetic() => Kind::Letter,
        c if c.is_ascii() => Kind::Sign,
        _ => Kind::Whole,
    };
    let text = match c {
        '/' | '"' | '#' | '$' | '@' | '`' => format!("\\{c}"),
        '~' => "space.nobreak".into(),
        c => c.to_string(),
    };
    Piece::new(if c == '~' { Kind::Word } else { kind }, text)
}

/// The pair of brackets a fence makes, as a function: `abs(…)`, `norm(…)`.
fn enclosing(left: &str, right: &str) -> Option<&'static str> {
    Some(match (left, right) {
        ("|" | "vert" | "lvert", "|" | "vert" | "rvert") => "abs",
        ("Vert" | "lVert", "Vert" | "rVert") => "norm",
        ("lfloor", "rfloor") => "floor",
        ("lceil", "rceil") => "ceil",
        _ => return None,
    })
}

fn delimiter(name: &str) -> Option<Piece> {
    let kind = |c: &str| match c {
        "(" | "[" | "{" | "lbrace" | "lbrack" => Kind::Open,
        ")" | "]" | "}" | "rbrace" | "rbrack" => Kind::Close,
        _ => Kind::Word,
    };
    let text = match name {
        "." => return None,
        "lbrace" => "{",
        "rbrace" => "}",
        "lbrack" => "[",
        "rbrack" => "]",
        "/" => "\\/",
        "|" | "vert" | "lvert" | "rvert" => "|",
        other => names::typst_symbol(other).unwrap_or(other),
    };
    Some(Piece::new(kind(name), text))
}

/// The delimiter argument of `mat`.
fn matrix_delimiter(name: &str) -> Option<&'static str> {
    Some(match name.trim_end_matches('*') {
        "matrix" | "smallmatrix" | "array" | "tabular" | "subarray" => "#none",
        "pmatrix" => "",
        "bmatrix" => "\"[\"",
        "Bmatrix" => "\"{\"",
        "vmatrix" => "\"|\"",
        "Vmatrix" => "\"||\"",
        _ => return None,
    })
}

fn plain_text(nodes: &[Tex]) -> &str {
    match nodes {
        [Tex::Text(text)] => text,
        _ => "",
    }
}

/// Letters only, such as `argmax` or `d`.
fn letters(nodes: &[Tex]) -> Option<String> {
    let letter = |node: &Tex| match node {
        Tex::Char(c) if c.is_alphanumeric() => Some(*c),
        _ => None,
    };
    nodes.iter().map(letter).collect::<Option<String>>().filter(|s| !s.is_empty())
}

/// Commands that change everything after them in the same group.
fn switch(name: &str) -> Option<&'static str> {
    Some(match name {
        "displaystyle" => "display",
        "textstyle" => "inline",
        "scriptstyle" => "script",
        "scriptscriptstyle" => "sscript",
        "rm" => "upright",
        "it" => "italic",
        "cal" => "cal",
        "sf" => "sans",
        "tt" => "mono",
        _ => return None,
    })
}

fn length(text: &str) -> Option<String> {
    let text: String = text.split_whitespace().collect();
    let end = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(end);
    let number: f64 = number.parse().ok()?;
    Some(match unit {
        "em" | "pt" | "cm" | "mm" | "in" => format!("{number}{unit}"),
        // An "ex" is about half an em, and 18 "mu" are one.
        "ex" => format!("{}em", number / 2.0),
        "mu" => format!("{}em", (number / 18.0 * 1000.0).round() / 1000.0),
        _ => return None,
    })
}

impl Writer {
    pub fn text(&mut self, nodes: &[Tex]) -> String {
        joined(&self.pieces(nodes))
    }

    fn call(&mut self, name: &str, nodes: &[Tex]) -> Piece {
        let inside = argument(self.pieces(nodes));
        Piece::new(Kind::Whole, format!("{name}({inside})"))
    }

    fn pieces(&mut self, nodes: &[Tex]) -> Vec<Piece> {
        let mut out: Vec<Piece> = vec![];
        for (index, node) in nodes.iter().enumerate() {
            let rest = &nodes[index + 1..];
            if let Tex::Command { name, args, .. } = node {
                if name == "bf" {
                    let inside = argument(self.pieces(rest));
                    out.push(Piece::new(Kind::Whole, format!("upright(bold({inside}))")));
                    return out;
                }
                if name == "color" {
                    let inside = joined(&self.pieces(rest));
                    out.push(coloured(plain_text(&args[0]), &inside));
                    return out;
                }
                if let Some(function) = switch(name) {
                    let piece = self.call(function, rest);
                    out.push(piece);
                    return out;
                }
            }
            match node {
                Tex::Char(c) => {
                    let next_is_digit = matches!(rest.first(), Some(Tex::Char(d)) if d.is_ascii_digit());
                    match out.last_mut() {
                        Some(last) if last.kind == Kind::Number && (c.is_ascii_digit() || (*c == '.' && next_is_digit)) => last.text.push(*c),
                        // `:=` is one sign.
                        Some(last) if last.text == ":" && *c == '=' => last.text.push('='),
                        _ => out.push(character(*c)),
                    }
                }
                Tex::Cell => out.push(Piece::new(Kind::Cell, "&")),
                Tex::Break => out.push(Piece::new(Kind::Break, "\\")),
                Tex::Text(text) => out.push(Piece::new(Kind::Whole, string(text))),
                Tex::Group(inner) => out.extend(self.pieces(inner)),
                Tex::Command { name, option, args } => {
                    let made = self.command(name, option.as_deref(), args);
                    out.extend(made);
                }
                Tex::Script { base, primes, sub, sup } => {
                    let made = self.scripted(base, *primes, sub.as_deref(), sup.as_deref());
                    out.extend(made);
                }
                Tex::Fence { left, right, body } => {
                    let made = self.fence(left, right, body);
                    out.extend(made);
                }
                Tex::Table { name, columns, rows, lines } => {
                    let made = self.table(name, columns, rows, lines);
                    out.extend(made);
                }
            }
        }
        out
    }

    /// Text that may contain math between dollar signs.
    fn words(&mut self, text: &str) -> Vec<Piece> {
        let parts: Vec<&str> = text.split('$').collect();
        if parts.len() < 3 || parts.len().is_multiple_of(2) {
            return vec![Piece::new(Kind::Whole, string(text))];
        }
        let mut out = vec![];
        for (index, part) in parts.into_iter().enumerate() {
            if index % 2 == 0 {
                out.extend((!part.is_empty()).then(|| Piece::new(Kind::Whole, string(part))));
            } else {
                match super::tex::read(part) {
                    Ok(nodes) => out.extend(self.pieces(&nodes)),
                    Err(_) => out.push(Piece::new(Kind::Whole, string(part))),
                }
            }
        }
        out
    }

    fn command(&mut self, name: &str, option: Option<&[Tex]>, args: &[Vec<Tex>]) -> Vec<Piece> {
        let whole = |text: String| vec![Piece::new(Kind::Whole, text)];
        let first: &[Tex] = args.first().map(Vec::as_slice).unwrap_or_default();
        let second: &[Tex] = args.get(1).map(Vec::as_slice).unwrap_or_default();
        match name {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let (top, bottom) = (side(self.pieces(first)), side(self.pieces(second)));
                vec![Piece::new(Kind::Fraction, format!("{top}/{bottom}"))]
            }
            "binom" | "dbinom" | "tbinom" => {
                let (top, bottom) = (argument(self.pieces(first)), argument(self.pieces(second)));
                whole(format!("binom({top}, {bottom})"))
            }
            "sqrt" => match option {
                Some(root) => {
                    let (root, inside) = (argument(self.pieces(root)), argument(self.pieces(first)));
                    whole(format!("root({root}, {inside})"))
                }
                None => vec![self.call("sqrt", first)],
            },
            "mathrm" if letters(first).as_deref() == Some("d") => vec![Piece::new(Kind::Word, "dif")],
            "mathrm" if letters(first).is_some_and(|l| l.chars().count() > 1) => {
                let name = letters(first).unwrap_or_default();
                if names::is_operator(&name) { vec![Piece::new(Kind::Operator, name)] } else { whole(format!("upright({})", string(&name))) }
            }
            "mathbb" => match first {
                [Tex::Char(c @ 'A'..='Z')] => vec![Piece::new(Kind::Word, format!("{c}{c}"))],
                _ => vec![self.call("bb", first)],
            },
            "mathbf" => {
                let inside = argument(self.pieces(first));
                whole(format!("upright(bold({inside}))"))
            }
            "text" | "textrm" | "textnormal" | "textup" | "mbox" | "hbox" => self.words(plain_text(first)),
            "textbf" => whole(format!("bold({})", string(plain_text(first)))),
            "textit" => whole(format!("italic({})", string(plain_text(first)))),
            "textsf" => whole(format!("sans({})", string(plain_text(first)))),
            "texttt" => whole(format!("mono({})", string(plain_text(first)))),
            "operatorname" | "operatorname*" => {
                let text = plain_text(first).replace("\\,", " ");
                if names::is_operator(&text) {
                    return vec![Piece::new(Kind::Operator, text)];
                }
                let limits = if name.ends_with('*') { ", limits: #true" } else { "" };
                whole(format!("op({}{limits})", string(&text)))
            }
            "mathop" => vec![self.call("limits", first)],
            "mathbin" | "mathrel" | "mathord" | "mathopen" | "mathclose" | "mathpunct" => {
                let class = match name {
                    "mathbin" => "binary",
                    "mathrel" => "relation",
                    "mathopen" => "opening",
                    "mathclose" => "closing",
                    "mathpunct" => "punctuation",
                    _ => "normal",
                };
                let inside = argument(self.pieces(first));
                whole(format!("class(\"{class}\", {inside})"))
            }
            "overset" | "stackrel" | "underset" => {
                let (mark, base) = (script(self.pieces(first)), argument(self.pieces(second)));
                let place = if name == "underset" { '_' } else { '^' };
                vec![Piece::new(Kind::Scripted, format!("limits({base}){place}{mark}"))]
            }
            "xrightarrow" | "xleftarrow" => {
                let arrow = if name == "xrightarrow" { "->" } else { "<-" };
                let mut text = format!("stretch({arrow})");
                if !first.is_empty() {
                    text.push_str(&format!("^{}", script(self.pieces(first))));
                }
                if let Some(below) = option {
                    text.push_str(&format!("_{}", script(self.pieces(below))));
                }
                vec![Piece::new(Kind::Scripted, text)]
            }
            "pmod" => {
                let inside = joined(&balanced(self.pieces(first)));
                whole(format!("(mod {inside})"))
            }
            "pod" => {
                let inside = joined(&balanced(self.pieces(first)));
                whole(format!("({inside})"))
            }
            "bmod" | "mod" => vec![Piece::new(Kind::Word, "mod")],
            "not" => vec![self.negated(first)],
            "substack" => self.pieces(first),
            "set" => {
                let mut pieces = balanced(self.pieces(first));
                pieces.insert(0, Piece::new(Kind::Open, "{"));
                pieces.push(Piece::new(Kind::Close, "}"));
                pieces
            }
            "abs" | "norm" => vec![self.call(name, first)],
            "phantom" | "hphantom" | "vphantom" => {
                let inside = joined(&self.pieces(first));
                whole(format!("#hide(${inside}$)"))
            }
            "boxed" | "fbox" => {
                let inside = joined(&self.pieces(first));
                whole(format!("#box(stroke: 0.5pt, inset: 3pt, ${inside}$)"))
            }
            "textcolor" => {
                let inside = joined(&self.pieces(second));
                vec![coloured(plain_text(first), &inside)]
            }
            "ensuremath" | "smash" => self.pieces(first),
            "hspace" | "mspace" => match length(plain_text(first)) {
                Some(length) => whole(format!("#h({length})")),
                None => vec![],
            },
            "!" => whole("#h(-1em/6)".into()),
            "middle" => match delimiter(plain_text(first)) {
                Some(piece) => whole(format!("mid({})", piece.text)),
                None => vec![],
            },
            "{" | "lbrace" => vec![Piece::new(Kind::Open, "{")],
            "}" | "rbrace" => vec![Piece::new(Kind::Close, "}")],
            "lbrack" => vec![Piece::new(Kind::Open, "[")],
            "rbrack" => vec![Piece::new(Kind::Close, "]")],
            "$" | "#" => whole(format!("\\{name}")),
            "%" | "&" | "_" => whole(format!("\\{name}")),
            "colon" => vec![Piece::new(Kind::Sign, ":")],
            "slash" => vec![Piece::new(Kind::Sign, "\\/")],
            "hfill" | "label" | "tag" | "nonumber" | "notag" | "hline" | "allowbreak" | "nobreak" | "strut" | "mathstrut" | "/" | "-" => vec![],
            _ if name.strip_prefix(['b', 'B']).is_some_and(|n| matches!(n.trim_end_matches(['l', 'r', 'm']), "ig" | "igg")) => vec![],
            _ => {
                if let Some(symbol) = names::typst_symbol(name) {
                    return vec![Piece::new(if symbol.starts_with(char::is_alphabetic) { Kind::Word } else { Kind::Sign }, symbol)];
                }
                if names::is_operator(name) {
                    return vec![Piece::new(Kind::Operator, name)];
                }
                if let Some(function) = names::typst_function(name) {
                    return vec![self.call(function, first)];
                }
                // Capital letters such as `\Alpha` look like Latin ones, and Typst knows them.
                if matches!(name, "Alpha" | "Beta" | "Epsilon" | "Zeta" | "Eta" | "Iota" | "Kappa" | "Mu" | "Nu" | "Omicron" | "Rho" | "Tau" | "Chi") {
                    return vec![Piece::new(Kind::Word, name)];
                }
                self.unknown.push(format!("\\{name}"));
                vec![Piece::new(Kind::Word, name)]
            }
        }
    }

    fn negated(&mut self, nodes: &[Tex]) -> Piece {
        let mut pieces = self.pieces(nodes);
        let known = match pieces.as_slice() {
            [only] => match only.text.as_str() {
                "=" => Some("!="),
                "in" => Some("in.not"),
                "<" => Some("lt.not"),
                ">" => Some("gt.not"),
                "<=" => Some("lt.eq.not"),
                ">=" => Some("gt.eq.not"),
                "equiv" => Some("equiv.not"),
                "subset" => Some("subset.not"),
                "supset" => Some("supset.not"),
                "subset.eq" => Some("subset.eq.not"),
                "supset.eq" => Some("supset.eq.not"),
                "tilde.op" => Some("tilde.not"),
                "tilde.eq" => Some("tilde.eq.not"),
                "approx" => Some("approx.not"),
                "exists" => Some("exists.not"),
                "parallel" => Some("parallel.not"),
                "divides" => Some("divides.not"),
                "->" => Some("arrow.r.not"),
                _ => None,
            },
            _ => None,
        };
        match known {
            Some(known) => Piece::new(if known.starts_with(char::is_alphabetic) { Kind::Word } else { Kind::Sign }, known),
            None => Piece::new(Kind::Whole, format!("cancel({})", argument(std::mem::take(&mut pieces)))),
        }
    }

    fn scripted(&mut self, base: &[Tex], primes: usize, sub: Option<&[Tex]>, sup: Option<&[Tex]>) -> Vec<Piece> {
        // The text above or below a brace is part of the brace in Typst.
        if let [Tex::Command { name, args, .. }] = base {
            let note = match name.as_str() {
                "overbrace" | "overbracket" => sup.filter(|_| sub.is_none()),
                "underbrace" | "underbracket" => sub.filter(|_| sup.is_none()),
                _ => None,
            };
            if let (Some(note), Some(inner)) = (note, args.first()) {
                let (inside, note) = (argument(self.pieces(inner)), argument(self.pieces(note)));
                return vec![Piece::new(Kind::Whole, format!("{name}({inside}, {note})"))];
            }
        }
        let mut pieces = self.pieces(base);
        let last = pieces.pop();
        let single = pieces.is_empty();
        let base = match last {
            None => "\"\"".to_owned(),
            Some(piece) if single && matches!(piece.kind, Kind::Fraction | Kind::Scripted) => {
                let sub = sub.map(|s| argument(self.pieces(s)));
                let sup = sup.map(|s| argument(self.pieces(s)));
                let mut text = format!("attach({}", piece.text);
                for (key, value) in [("b", sub), ("t", sup)] {
                    if let Some(value) = value {
                        text.push_str(&format!(", {key}: {value}"));
                    }
                }
                text.push(')');
                text.push_str(&"'".repeat(primes));
                return vec![Piece::new(Kind::Whole, text)];
            }
            // Scripts of a group sit at its last part, which looks the same.
            Some(piece) => piece.text,
        };
        let mut text = base;
        text.push_str(&"'".repeat(primes));
        for (mark, value) in [('_', sub), ('^', sup)] {
            if let Some(value) = value {
                let value = script(self.pieces(value));
                text.push(mark);
                text.push_str(&value);
            }
        }
        let kind = match (sub, sup) {
            // A closing bracket with a script still closes its bracket.
            _ if text.starts_with([')', ']', '}']) => Kind::Close,
            // `f'(x)` is written like `f(x)`.
            (None, None) if text.chars().nth(1) == Some('\'') => Kind::Letter,
            _ => Kind::Scripted,
        };
        pieces.push(Piece::new(kind, text));
        pieces
    }

    fn fence(&mut self, left: &str, right: &str, body: &[Tex]) -> Vec<Piece> {
        if let [Tex::Table { name, columns, rows, lines }] = body {
            if matrix_delimiter(name) == Some("#none") {
                let delimiter = match (left, right) {
                    ("(", ")") => Some(""),
                    ("[", "]") => Some("\"[\""),
                    ("{" | "lbrace", "}" | "rbrace") => Some("\"{\""),
                    ("|" | "vert" | "lvert", "|" | "vert" | "rvert") => Some("\"|\""),
                    ("Vert" | "lVert", "Vert" | "rVert") => Some("\"||\""),
                    _ => None,
                };
                if let Some(delimiter) = delimiter {
                    return vec![self.matrix(delimiter, columns, rows, lines)];
                }
                if matches!((left, right), ("{" | "lbrace", ".")) {
                    return vec![self.cases(rows, "")];
                }
            }
        }
        if let Some(function) = enclosing(left, right) {
            return vec![self.call(function, body)];
        }
        let mut pieces = balanced(self.pieces(body));
        let (left, right) = (delimiter(left), delimiter(right));
        // Typst stretches a matching pair by itself.
        if let (Some(Piece { kind: Kind::Open, .. }), Some(Piece { kind: Kind::Close, .. })) = (&left, &right) {
            pieces.splice(0..0, left);
            pieces.extend(right);
            return pieces;
        }
        pieces.splice(0..0, left);
        pieces.extend(right);
        vec![Piece::new(Kind::Whole, format!("lr({})", argument(pieces)))]
    }

    fn cells(&mut self, row: &[Vec<Tex>]) -> Vec<String> {
        let cell = |text: String| if text.is_empty() { "zws".to_owned() } else { text };
        row.iter().map(|nodes| cell(argument(self.pieces(nodes)))).collect()
    }

    fn matrix(&mut self, delimiter: &str, columns: &str, rows: &[Vec<Vec<Tex>>], across: &[usize]) -> Piece {
        let mut options = String::new();
        if !delimiter.is_empty() {
            options.push_str(&format!("delim: {delimiter}, "));
        }
        let sides: Vec<char> = columns.chars().filter(|c| matches!(c, 'l' | 'c' | 'r')).collect();
        // Lines between columns: `cc|c` has one after the second.
        let mut lines = vec![];
        let mut seen = 0;
        for c in columns.chars() {
            match c {
                '|' if seen > 0 && seen < sides.len() => lines.push(seen.to_string()),
                'l' | 'c' | 'r' => seen += 1,
                _ => {}
            }
        }
        let across: Vec<String> = across.iter().map(usize::to_string).collect();
        let places = |lines: &[String]| if let [one] = lines { one.clone() } else { format!("({})", lines.join(", ")) };
        match (across.as_slice(), lines.as_slice()) {
            ([], []) => {}
            ([], [one]) => options.push_str(&format!("augment: #{one}, ")),
            ([], down) => options.push_str(&format!("augment: #(vline: {}), ", places(down))),
            (across, []) => options.push_str(&format!("augment: #(hline: {}), ", places(across))),
            (across, down) => options.push_str(&format!("augment: #(hline: {}, vline: {}), ", places(across), places(down))),
        }
        if !sides.is_empty() && sides.iter().all(|s| *s == sides[0]) && sides[0] != 'c' {
            options.push_str(&format!("align: #{}, ", if sides[0] == 'l' { "left" } else { "right" }));
        }
        let rows: Vec<String> = rows.iter().map(|row| self.cells(row).join(", ")).collect();
        Piece::new(Kind::Whole, format!("mat({options}{})", rows.join("; ")))
    }

    fn cases(&mut self, rows: &[Vec<Vec<Tex>>], options: &str) -> Piece {
        let rows: Vec<String> = rows
            .iter()
            .map(|row| row.iter().map(|cell| argument(self.pieces(cell))).collect::<Vec<_>>().join(" & ").trim().to_owned())
            .collect();
        Piece::new(Kind::Whole, format!("cases({options}{})", rows.join(", ")))
    }

    fn table(&mut self, name: &str, columns: &str, rows: &[Vec<Vec<Tex>>], lines: &[usize]) -> Vec<Piece> {
        if let Some(delimiter) = matrix_delimiter(name) {
            return vec![self.matrix(delimiter, columns, rows, lines)];
        }
        match name.trim_end_matches('*') {
            "cases" | "dcases" => return vec![self.cases(rows, "")],
            "rcases" => return vec![self.cases(rows, "reverse: #true, ")],
            "equation" | "math" | "displaymath" | "align" | "aligned" | "alignat" | "alignedat" | "gather" | "gathered" | "split"
            | "multline" | "eqnarray" | "flalign" => {}
            _ => self.unknown.push(format!("\\begin{{{name}}}")),
        }
        let mut out = vec![];
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                out.push(Piece::new(Kind::Break, "\\"));
            }
            for (index, cell) in row.iter().enumerate() {
                if index > 0 {
                    out.push(Piece::new(Kind::Cell, "&"));
                }
                out.extend(self.pieces(cell));
            }
        }
        out
    }
}

fn coloured(colour: &str, inside: &str) -> Piece {
    let known = [
        "black", "gray", "silver", "white", "navy", "blue", "aqua", "teal", "purple", "maroon", "red", "orange", "yellow", "olive",
        "green", "lime", "fuchsia",
    ];
    let colour = colour.trim();
    let fill = if known.contains(&colour) {
        colour.to_owned()
    } else if colour.starts_with('#') && colour[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("rgb({})", string(colour))
    } else {
        match colour {
            "cyan" => "aqua".into(),
            "magenta" | "pink" => "fuchsia".into(),
            "violet" => "purple".into(),
            _ => "black".into(),
        }
    };
    Piece::new(Kind::Whole, format!("#text(fill: {fill}, ${inside}$)"))
}
