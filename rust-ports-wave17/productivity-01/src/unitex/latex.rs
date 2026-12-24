//! A small LaTeX reader that writes Unicode. What has no Unicode form stays readable: `x^{q}`
//! becomes `x^q`, and an unknown command stays as it was typed.

/// Deeper groups are read as plain characters, which keeps the recursion bounded.
const MAX_DEPTH: usize = 40;

pub fn convert(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let dollars = chars.iter().enumerate().filter(|(i, c)| **c == '$' && (*i == 0 || chars[i - 1] != '\\')).count();
    let mut reader = Reader { chars, at: 0, math_marks: dollars % 2 == 0 };
    let mut out = String::new();
    while reader.at < reader.chars.len() {
        out.push_str(&reader.group(0));
        // A closing brace without an opening one.
        if reader.take('}') {
            out.push('}');
        }
    }
    out
}

struct Reader {
    chars: Vec<char>,
    at: usize,
    /// `$` comes in pairs, so it marks math and is not shown.
    math_marks: bool,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn take(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    fn spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    /// Everything up to the brace that closes this group, or to the end.
    fn group(&mut self, depth: usize) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == '}' {
                break;
            }
            self.at += 1;
            match c {
                '\\' => {
                    let made = self.command(depth);
                    out.push_str(&made);
                }
                '{' if depth < MAX_DEPTH => {
                    out.push_str(&self.group(depth + 1));
                    self.take('}');
                }
                '^' | '_' => match self.argument(depth) {
                    Some(text) => out.push_str(&script(c, &text)),
                    None => out.push(c),
                },
                '$' if self.math_marks => {}
                '~' => out.push(' '),
                _ => out.push(c),
            }
        }
        out
    }

    /// The next group, command or character. `None` when there is none.
    fn argument(&mut self, depth: usize) -> Option<String> {
        let start = self.at;
        self.spaces();
        match self.peek() {
            Some('{') if depth < MAX_DEPTH => {
                self.at += 1;
                let text = self.group(depth + 1);
                self.take('}');
                Some(text)
            }
            Some('\\') if depth < MAX_DEPTH => {
                self.at += 1;
                Some(self.command(depth + 1))
            }
            Some(c) if c != '}' => {
                self.at += 1;
                Some(c.to_string())
            }
            _ => {
                self.at = start;
                None
            }
        }
    }

    /// The text of a group without reading commands in it.
    fn literal(&mut self) -> Option<String> {
        self.spaces();
        if !self.take('{') {
            return None;
        }
        let (mut open, mut out) = (1, String::new());
        while let Some(c) = self.next() {
            match c {
                '{' => open += 1,
                '}' => open -= 1,
                _ => {}
            }
            if open == 0 {
                break;
            }
            out.push(c);
        }
        Some(out)
    }

    /// A command; the backslash is read already.
    fn command(&mut self, depth: usize) -> String {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.at += 1;
        }
        let name: String = self.chars[start..self.at].iter().collect();
        if name.is_empty() {
            return self.sign(depth);
        }
        if let Some(symbol) = symbol(&name) {
            return symbol.to_owned();
        }
        if let Some(font) = Font::named(&name) {
            return self.argument(depth).map_or(format!("\\{name}"), |text| text.chars().map(|c| font.letter(c)).collect());
        }
        if let Some((mark, every)) = accent(&name) {
            return self.argument(depth).map_or(format!("\\{name}"), |text| marked(&text, mark, every));
        }
        let whole = || format!("\\{name}");
        match name.as_str() {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let Some(top) = self.argument(depth) else { return whole() };
                let bottom = self.argument(depth).unwrap_or_default();
                fraction(&top, &bottom)
            }
            "sqrt" => {
                let mut degree = String::new();
                if self.take('[') {
                    while let Some(c) = self.next().filter(|c| *c != ']') {
                        degree.push(c);
                    }
                }
                let Some(inner) = self.argument(depth) else { return "√".into() };
                let root = match degree.trim() {
                    "" | "2" => "√".to_owned(),
                    "3" => "∛".to_owned(),
                    "4" => "∜".to_owned(),
                    other => format!("{}√", script('^', other).trim_start_matches('^')),
                };
                format!("{root}{}", wrapped(&inner))
            }
            "not" => match self.argument(depth).as_deref() {
                Some("=") => "≠".into(),
                Some("∈") => "∉".into(),
                Some("∋") => "∌".into(),
                Some("∃") => "∄".into(),
                Some("≡") => "≢".into(),
                Some("⊂") => "⊄".into(),
                Some("⊆") => "⊈".into(),
                Some(other) => marked(other, '\u{338}', false),
                None => whole(),
            },
            "text" | "textrm" | "textnormal" | "mathrm" | "mbox" | "operatorname" => self.literal().unwrap_or_else(whole),
            "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" => {
                // "\left." is a side without a bracket.
                self.take('.');
                String::new()
            }
            "displaystyle" | "textstyle" | "limits" | "nolimits" => String::new(),
            _ => whole(),
        }
    }

    /// A command that is one sign, such as `\{` or `\,`.
    fn sign(&mut self, depth: usize) -> String {
        let Some(c) = self.next() else { return "\\".into() };
        let mark = match c {
            '\'' => '\u{301}',
            '`' => '\u{300}',
            '^' => '\u{302}',
            '"' => '\u{308}',
            '~' => '\u{303}',
            '=' => '\u{304}',
            '.' => '\u{307}',
            '{' | '}' | '$' | '%' | '&' | '#' | '_' => return c.into(),
            '\\' => return "\n".into(),
            ',' => return "\u{2009}".into(),
            ':' | ';' | ' ' => return " ".into(),
            '!' | '(' | ')' | '[' | ']' => return String::new(),
            '|' => return "‖".into(),
            _ => return format!("\\{c}"),
        };
        self.argument(depth).map_or(format!("\\{c}"), |text| marked(&text, mark, false))
    }
}

/// Text above or below the line. Without a Unicode form for all of it, the mark stays.
fn script(mark: char, text: &str) -> String {
    let form = |c: char| if mark == '^' { raised(c) } else { lowered(c) };
    if let Some(made) = text.chars().map(form).collect::<Option<String>>() {
        return made;
    }
    if text.chars().count() == 1 { format!("{mark}{text}") } else { format!("{mark}({text})") }
}

fn fraction(top: &str, bottom: &str) -> String {
    let whole = match (top, bottom) {
        ("1", "2") => "½",
        ("1", "3") => "⅓",
        ("2", "3") => "⅔",
        ("1", "4") => "¼",
        ("3", "4") => "¾",
        ("1", "5") => "⅕",
        ("2", "5") => "⅖",
        ("3", "5") => "⅗",
        ("4", "5") => "⅘",
        ("1", "6") => "⅙",
        ("5", "6") => "⅚",
        ("1", "7") => "⅐",
        ("1", "8") => "⅛",
        ("3", "8") => "⅜",
        ("5", "8") => "⅝",
        ("7", "8") => "⅞",
        ("1", "9") => "⅑",
        ("1", "10") => "⅒",
        _ => return format!("{}/{}", wrapped(top), wrapped(bottom)),
    };
    whole.into()
}

/// Brackets around everything but a number or one letter, with its marks and indexes.
fn wrapped(text: &str) -> String {
    let number = !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let letters = text.chars().filter(|c| !is_mark(*c)).count();
    if number || letters <= 1 { text.to_owned() } else { format!("({text})") }
}

/// Characters that belong to the one before them: combining marks, raised and lowered signs.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{20d0}'..='\u{20ff}' | '²' | '³' | '¹' | '\u{2070}'..='\u{209c}' | '′')
}

/// Puts a combining mark on the first character, or on every one.
fn marked(text: &str, mark: char, every: bool) -> String {
    let mut out = String::new();
    let mut open = true;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if open && !chars.peek().is_some_and(|next| is_mark(*next) && !matches!(next, '\u{2070}'..='\u{209c}')) {
            out.push(mark);
            open = every;
        }
    }
    out
}

/// The combining character of an accent, and whether it goes on every character.
fn accent(name: &str) -> Option<(char, bool)> {
    Some(match name {
        "hat" | "widehat" => ('\u{302}', false),
        "bar" => ('\u{304}', false),
        "tilde" | "widetilde" => ('\u{303}', false),
        "vec" | "overrightarrow" => ('\u{20d7}', false),
        "dot" => ('\u{307}', false),
        "ddot" => ('\u{308}', false),
        "acute" => ('\u{301}', false),
        "grave" => ('\u{300}', false),
        "check" => ('\u{30c}', false),
        "breve" => ('\u{306}', false),
        "mathring" => ('\u{30a}', false),
        "overline" => ('\u{305}', true),
        "underline" => ('\u{332}', true),
        _ => return None,
    })
}

/// A mathematical alphabet: where its capitals, small letters and digits begin.
struct Font {
    capitals: u32,
    small: u32,
    digits: u32,
    /// Letters that Unicode had before, at another place.
    moved: &'static [(char, char)],
}

impl Font {
    fn named(name: &str) -> Option<Self> {
        let (capitals, small, digits, moved): (_, _, _, &[(char, char)]) = match name {
            "mathbf" | "textbf" | "bf" => (0x1d400, 0x1d41a, 0x1d7ce, &[]),
            "mathit" | "textit" | "emph" => (0x1d434, 0x1d44e, 0, &[('h', 'ℎ')]),
            "boldsymbol" | "bm" => (0x1d468, 0x1d482, 0x1d7ce, &[]),
            "mathcal" | "mathscr" => (
                0x1d49c,
                0x1d4b6,
                0,
                &[('B', 'ℬ'), ('E', 'ℰ'), ('F', 'ℱ'), ('H', 'ℋ'), ('I', 'ℐ'), ('L', 'ℒ'), ('M', 'ℳ'), ('R', 'ℛ'), ('e', 'ℯ'), ('g', 'ℊ'), ('o', 'ℴ')],
            ),
            "mathfrak" => (0x1d504, 0x1d51e, 0, &[('C', 'ℭ'), ('H', 'ℌ'), ('I', 'ℑ'), ('R', 'ℜ'), ('Z', 'ℨ')]),
            "mathbb" => (0x1d538, 0x1d552, 0x1d7d8, &[('C', 'ℂ'), ('H', 'ℍ'), ('N', 'ℕ'), ('P', 'ℙ'), ('Q', 'ℚ'), ('R', 'ℝ'), ('Z', 'ℤ')]),
            "mathsf" | "textsf" => (0x1d5a0, 0x1d5ba, 0x1d7e2, &[]),
            "mathtt" | "texttt" => (0x1d670, 0x1d68a, 0x1d7f6, &[]),
            _ => return None,
        };
        Some(Self { capitals, small, digits, moved })
    }

    fn letter(&self, c: char) -> char {
        if let Some((_, there)) = self.moved.iter().find(|(from, _)| *from == c) {
            return *there;
        }
        let (start, first) = match c {
            'A'..='Z' => (self.capitals, 'A'),
            'a'..='z' => (self.small, 'a'),
            '0'..='9' if self.digits > 0 => (self.digits, '0'),
            _ => return c,
        };
        char::from_u32(start + (u32::from(c) - u32::from(first))).unwrap_or(c)
    }
}

fn paired(c: char, from: &str, to: &str) -> Option<char> {
    from.chars().zip(to.chars()).find(|(a, _)| *a == c).map(|(_, b)| b)
}

fn raised(c: char) -> Option<char> {
    const FROM: &str = "0123456789+-−=()abcdefghijklmnoprstuvwxyzABDEGHIJKLMNOPRTUVWβγδθφχ′∘*†∗ ";
    const TO: &str = "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂᵝᵞᵟᶿᵠᵡ′°*†* ";
    paired(c, FROM, TO)
}

fn lowered(c: char) -> Option<char> {
    const FROM: &str = "0123456789+-−=()aehijklmnoprstuvxβγρφχ ";
    const TO: &str = "₀₁₂₃₄₅₆₇₈₉₊₋₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓᵦᵧᵨᵩᵪ ";
    paired(c, FROM, TO)
}

/// Commands that stand for one symbol, and functions that are written as their name.
fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        // Greek
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "varkappa" => "ϰ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "omicron" => "ο",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "φ",
        "varphi" => "ϕ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // Operators
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" => "⋅",
        "ast" => "∗",
        "star" => "⋆",
        "circ" => "∘",
        "bullet" => "•",
        "oplus" => "⊕",
        "ominus" => "⊖",
        "otimes" => "⊗",
        "oslash" => "⊘",
        "odot" => "⊙",
        "dagger" => "†",
        "ddagger" => "‡",
        "wedge" | "land" => "∧",
        "vee" | "lor" => "∨",
        "neg" | "lnot" => "¬",
        "cap" => "∩",
        "cup" => "∪",
        "uplus" => "⊎",
        "sqcap" => "⊓",
        "sqcup" => "⊔",
        "setminus" => "∖",
        "wr" => "≀",
        "amalg" => "⨿",
        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "bigcup" => "⋃",
        "bigcap" => "⋂",
        "bigvee" => "⋁",
        "bigwedge" => "⋀",
        "bigoplus" => "⨁",
        "bigotimes" => "⨂",
        // Relations
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "leqslant" => "⩽",
        "geqslant" => "⩾",
        "neq" | "ne" => "≠",
        "ll" => "≪",
        "gg" => "≫",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "asymp" => "≍",
        "doteq" => "≐",
        "prec" => "≺",
        "succ" => "≻",
        "preceq" => "⪯",
        "succeq" => "⪰",
        "parallel" => "∥",
        "perp" | "bot" => "⊥",
        "top" => "⊤",
        "mid" => "∣",
        "nmid" => "∤",
        "vdash" => "⊢",
        "dashv" => "⊣",
        "models" | "vDash" => "⊨",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "supset" => "⊃",
        "subseteq" => "⊆",
        "supseteq" => "⊇",
        "subsetneq" => "⊊",
        "supsetneq" => "⊋",
        "coloneqq" => "≔",
        // Arrows
        "to" | "rightarrow" => "→",
        "gets" | "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "uparrow" => "↑",
        "downarrow" => "↓",
        "updownarrow" => "↕",
        "Rightarrow" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" => "⇔",
        "Uparrow" => "⇑",
        "Downarrow" => "⇓",
        "implies" | "Longrightarrow" => "⟹",
        "impliedby" | "Longleftarrow" => "⟸",
        "iff" | "Longleftrightarrow" => "⟺",
        "longrightarrow" => "⟶",
        "longleftarrow" => "⟵",
        "mapsto" => "↦",
        "longmapsto" => "⟼",
        "hookrightarrow" => "↪",
        "hookleftarrow" => "↩",
        "nearrow" => "↗",
        "searrow" => "↘",
        "swarrow" => "↙",
        "nwarrow" => "↖",
        "rightleftharpoons" => "⇌",
        "leadsto" | "rightsquigarrow" => "⇝",
        // Other signs
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "emptyset" | "varnothing" => "∅",
        "aleph" => "ℵ",
        "beth" => "ℶ",
        "hbar" | "hslash" => "ℏ",
        "ell" => "ℓ",
        "imath" => "ı",
        "jmath" => "ȷ",
        "wp" => "℘",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "angle" => "∠",
        "measuredangle" => "∡",
        "triangle" => "△",
        "square" | "Box" => "□",
        "blacksquare" => "■",
        "Diamond" | "diamond" => "◇",
        "therefore" => "∴",
        "because" => "∵",
        "prime" => "′",
        "degree" => "°",
        "ldots" | "dots" | "dotsc" => "…",
        "cdots" | "dotsb" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lbrace" => "{",
        "rbrace" => "}",
        "lbrack" => "[",
        "rbrack" => "]",
        "vert" | "lvert" | "rvert" => "|",
        "Vert" | "lVert" | "rVert" => "‖",
        "backslash" => "\\",
        "clubsuit" => "♣",
        "diamondsuit" => "♢",
        "heartsuit" => "♡",
        "spadesuit" => "♠",
        "flat" => "♭",
        "natural" => "♮",
        "sharp" => "♯",
        "checkmark" => "✓",
        "copyright" => "©",
        "pounds" => "£",
        "euro" => "€",
        "S" => "§",
        "P" => "¶",
        "ss" => "ß",
        "ae" => "æ",
        "AE" => "Æ",
        "oe" => "œ",
        "OE" => "Œ",
        "aa" => "å",
        "AA" => "Å",
        "o" => "ø",
        "O" => "Ø",
        "quad" => "\u{2003}",
        "qquad" => "\u{2003}\u{2003}",
        // Functions
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "arcsin" => "arcsin",
        "arccos" => "arccos",
        "arctan" => "arctan",
        "sinh" => "sinh",
        "cosh" => "cosh",
        "tanh" => "tanh",
        "log" => "log",
        "ln" => "ln",
        "lg" => "lg",
        "exp" => "exp",
        "lim" => "lim",
        "liminf" => "lim inf",
        "limsup" => "lim sup",
        "max" => "max",
        "min" => "min",
        "sup" => "sup",
        "inf" => "inf",
        "det" => "det",
        "dim" => "dim",
        "ker" => "ker",
        "deg" => "deg",
        "gcd" => "gcd",
        "arg" => "arg",
        "Pr" => "Pr",
        "bmod" | "mod" => "mod",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(cases: &[(&str, &str)]) {
        for (from, to) in cases {
            assert_eq!(convert(from), *to, "{from}");
        }
    }

    #[test]
    fn symbols_and_scripts() {
        all(&[
            ("f(x) = \\pi + \\lambda_0", "f(x) = π + λ₀"),
            ("e^{i\\pi} + 1 = 0", "e^(iπ) + 1 = 0"),
            ("x^2 + y^{10} - z_{n+1}", "x² + y¹⁰ - zₙ₊₁"),
            ("x^\\alpha", "x^α"),
            ("x_{ab}", "x_(ab)"),
            ("A^T A^{-1} 90^\\circ", "Aᵀ A⁻¹ 90°"),
            ("a \\leq b \\Rightarrow c \\in \\emptyset", "a ≤ b ⇒ c ∈ ∅"),
            ("$\\alpha$ costs $5\\%$", "α costs 5%"),
            ("it costs $5", "it costs $5"),
        ]);
    }

    #[test]
    fn fonts_have_their_letters() {
        all(&[
            ("\\mathbb{R}^n \\mathbb{A1}", "ℝⁿ 𝔸𝟙"),
            ("\\mathcal{LX} \\mathfrak{gC}", "ℒ𝒳 𝔤ℭ"),
            ("\\mathbf{Ab9} \\mathtt{z}", "𝐀𝐛𝟗 𝚣"),
            ("\\mathit{hi}", "ℎ𝑖"),
            ("\\mathbb Z", "ℤ"),
            ("\\mathbf{привет}", "привет"),
        ]);
    }

    #[test]
    fn structures_stay_readable() {
        all(&[
            ("\\frac{1}{2} \\frac12 \\frac{a+b}{c} \\frac{x}{10}", "½ ½ (a+b)/c x/10"),
            ("\\sqrt{x} \\sqrt{16} \\sqrt{x+1} \\sqrt[3]{x} \\sqrt[n]{x}", "√x √16 √(x+1) ∛x ⁿ√x"),
            ("\\sqrt{x^2}", "√x²"),
            ("\\hat{x} \\vec{v} \\'{e} \\overline{ab}", "x\u{302} v\u{20d7} e\u{301} a\u{305}b\u{305}"),
            ("\\not= \\not\\in \\not<", "≠ ∉ <\u{338}"),
            ("\\left( a \\right. \\{b\\}", "( a  {b}"),
            ("\\text{if \\x} \\sin x", "if \\x sin x"),
        ]);
    }

    #[test]
    fn unfinished_and_odd_input_is_survived() {
        all(&[
            ("", ""),
            ("\\", "\\"),
            ("x^", "x^"),
            ("{a", "a"),
            ("a}b", "a}b"),
            ("\\frac", "\\frac"),
            ("\\frac{a}", "a/"),
            ("\\unknown{x}", "\\unknownx"),
            ("Привет 👋", "Привет 👋"),
        ]);
        for raw in ["{", "\\{", "^", "\\hat", "\\sqrt[", "\\not", "\\text{", "\\left"] {
            convert(&raw.repeat(10_000));
        }
    }

    #[test]
    fn tables_have_a_partner_for_every_character() {
        for c in "0123456789+-=()abxyzTβ".chars() {
            assert!(raised(c).is_some(), "{c}");
        }
        assert_eq!((raised('χ'), raised(' '), lowered('χ'), lowered(' '), lowered('x')), (Some('ᵡ'), Some(' '), Some('ᵪ'), Some(' '), Some('ₓ')));
    }
}
