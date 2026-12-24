//! Cuts SQL into tokens. No character but white space is lost.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Word,
    /// Strings, quoted names and templates.
    Quoted,
    Number,
    Op,
    Dot,
    Comma,
    Semi,
    Open,
    Close,
    LineComment,
    BlockComment,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
    /// A word in upper case; empty for everything else.
    pub key: String,
    /// White space stands before it.
    pub gap: bool,
    /// A line break stands before it.
    pub line: bool,
    /// The number of its line, from 1.
    pub at: usize,
}

impl Token {
    pub fn comment(&self) -> bool {
        matches!(self.kind, Kind::LineComment | Kind::BlockComment)
    }
}

const COMMON: &[&str] = &[
    "->>", "<=>", "->", "<>", "<=", ">=", "!=", "^=", "~=", "||", "&&", "::", ":=", "=>", "==", "**", "<<", ">>", "+=", "-=", "*=",
    "/=", "%=", "|=", "&=", "..", "|>", "!<", "!>",
];
const POSTGRES: &[&str] = &[
    "!~~*", "#>>", "||/", "!~~", "!~*", "~~*", "-|-", "@@@", "<->", "<#>", "<+>", "<<=", ">>=", "&<|", "|&>", "<<|", "|>>", "#>",
    "#-", "@>", "<@", "|/", "!~", "~~", "~*", "&<", "&>", "?|", "?&", "@@", "@?", "!!", "^@", "//",
];

/// What the 20 dialects read differently.
pub struct Dialect<'a>(pub &'a str);

impl Dialect<'_> {
    fn any(&self, names: &[&str]) -> bool {
        names.contains(&self.0)
    }
    fn mysql(&self) -> bool {
        self.any(&["mysql", "mariadb", "tidb", "singlestoredb"])
    }
    fn postgres(&self) -> bool {
        self.any(&["postgresql", "redshift", "duckdb"])
    }
    fn hash_comment(&self) -> bool {
        self.mysql() || self.0 == "bigquery"
    }
    fn hash_word(&self) -> bool {
        self.any(&["sql", "transactsql", "plsql", "db2", "db2i"])
    }
    fn backslash(&self) -> bool {
        self.mysql() || self.any(&["bigquery", "hive", "spark", "clickhouse", "snowflake", "n1ql"])
    }
    fn bracket_names(&self) -> bool {
        self.any(&["transactsql", "sqlite"])
    }
    fn nested_comments(&self) -> bool {
        self.postgres() || self.any(&["transactsql", "clickhouse", "db2"])
    }
    fn dollar(&self) -> bool {
        self.postgres() || self.any(&["sql", "snowflake"])
    }
    fn typed(&self) -> bool {
        self.any(&["bigquery", "hive", "spark"])
    }
}

/// The length of a quoted text at the start of `rest`; a doubled quote does not end it.
fn quoted(rest: &str, close: char, backslash: bool) -> Option<usize> {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if backslash && c == '\\' {
            chars.next();
        } else if c == close && chars.next_if(|(_, next)| *next == close).is_none() {
            return Some(at + c.len_utf8());
        }
    }
    None
}

fn block_comment(rest: &str, nested: bool) -> Option<usize> {
    let (mut depth, mut at) = (0, 0);
    let bytes = rest.as_bytes();
    while at + 1 < bytes.len() {
        match &bytes[at..at + 2] {
            b"/*" if depth == 0 || nested => {
                depth += 1;
                at += 2;
            }
            b"*/" => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => at += 1,
        }
    }
    None
}

/// The length of a `$tag$ … $tag$` text.
fn dollar_quoted(rest: &str) -> Option<usize> {
    let end = 1 + rest[1..].find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    let digit = rest[1..].starts_with(|c: char| c.is_ascii_digit());
    if digit || !rest[end..].starts_with('$') {
        return None;
    }
    let tag = &rest[..=end];
    rest[end + 1..].find(tag).map(|at| end + 1 + at + tag.len())
}

/// Oracle's `q'[ … ]'`.
fn alternative_quoted(rest: &str) -> Option<usize> {
    let open = rest.chars().nth(1)?;
    let close = match open {
        '[' => ']',
        '(' => ')',
        '{' => '}',
        '<' => '>',
        other => other,
    };
    let start = 1 + open.len_utf8();
    rest[start..].find(&format!("{close}'")).map(|at| start + at + close.len_utf8() + 1)
}

/// `<` begins the type of an array or struct when only a type follows up to its `>`.
fn type_list(rest: &str) -> bool {
    let mut depth = 0;
    for c in rest.chars().take(5000) {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            c if c.is_alphanumeric() || c.is_whitespace() || "_,():`".contains(c) => {}
            _ => return false,
        }
        if depth == 0 {
            return true;
        }
    }
    false
}

fn number(rest: &str) -> usize {
    let hex = rest.starts_with("0x") || rest.starts_with("0X");
    let (mut end, mut dot, mut last) = (0, false, ' ');
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied().unwrap_or(' ');
        let take = match c {
            '.' if dot || next == '.' || next.is_alphabetic() => false,
            '.' => {
                dot = true;
                true
            }
            '+' | '-' => {
                let digits = rest[..end.max(1) - 1].bytes().all(|b| b.is_ascii_digit() || b == b'.');
                matches!(last, 'e' | 'E') && !hex && digits && next.is_ascii_digit()
            }
            c => c.is_alphanumeric() || c == '_',
        };
        if !take {
            break;
        }
        end += c.len_utf8();
        last = c;
    }
    end
}

pub struct Lexer<'a> {
    pub dialect: Dialect<'a>,
    tokens: Vec<Token>,
    angles: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(dialect: &'a str) -> Self {
        Self { dialect: Dialect(dialect), tokens: vec![], angles: 0 }
    }

    fn word_char(&self, c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '$') || (c == '#' && self.dialect.hash_word()) || (!c.is_ascii() && !c.is_whitespace())
    }

    fn word(&self, rest: &str) -> usize {
        let mut end = 0;
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            // BigQuery project names have dashes.
            let next = chars.peek().copied().unwrap_or(' ');
            let dash = c == '-' && end > 0 && self.dialect.0 == "bigquery" && (next.is_alphabetic() || next == '_');
            if !self.word_char(c) && !dash {
                break;
            }
            end += c.len_utf8();
        }
        end
    }

    /// The previous token is a value that touches this place.
    fn touches(&self, gap: bool) -> bool {
        use Kind::{Close, Number, Quoted, Word};
        !gap && self.tokens.last().is_some_and(|last| matches!(last.kind, Word | Quoted | Number | Close))
    }

    /// The kind and length of the token at the start of `rest`.
    fn next(&mut self, rest: &str, gap: bool) -> Result<(Kind, usize), &'static str> {
        let dialect = &self.dialect;
        let c = rest.chars().next().unwrap_or(' ');
        let after = rest[c.len_utf8()..].chars().next().unwrap_or(' ');
        let line = || Ok((Kind::LineComment, rest.find('\n').unwrap_or(rest.len())));
        // MySQL reads `5--3` as a subtraction.
        let dashes = rest.starts_with("--") && (!dialect.mysql() || rest[2..].chars().next().is_none_or(char::is_whitespace));
        if dashes || (c == '#' && dialect.hash_comment()) || (rest.starts_with("//") && dialect.0 == "snowflake") {
            return line();
        }
        if rest.starts_with("/*") {
            let end = block_comment(rest, dialect.nested_comments()).ok_or("comment")?;
            return Ok((Kind::BlockComment, end));
        }
        for (open, close) in [("{{", "}}"), ("{%", "%}"), ("${", "}")] {
            if let Some(end) = rest.strip_prefix(open).and_then(|inside| inside.find(close)) {
                return Ok((Kind::Quoted, end + open.len() + close.len()));
            }
        }
        if dialect.0 == "bigquery" {
            for quotes in ["'''", "\"\"\""] {
                if let Some(inside) = rest.strip_prefix(quotes) {
                    let end = inside.find(quotes).ok_or("text")?;
                    return Ok((Kind::Quoted, end + 6));
                }
            }
        }
        if c == '$' && dialect.dollar() {
            if let Some(end) = dollar_quoted(rest) {
                return Ok((Kind::Quoted, end));
            }
        }
        match c {
            '\'' | '"' => return quoted(rest, c, dialect.backslash()).map(|end| (Kind::Quoted, end)).ok_or("text"),
            '`' => return quoted(rest, c, false).map(|end| (Kind::Quoted, end)).ok_or("name"),
            '[' if dialect.bracket_names() => return quoted(rest, ']', false).map(|end| (Kind::Quoted, end)).ok_or("name"),
            '(' | '[' | '{' => return Ok((Kind::Open, 1)),
            ')' | ']' | '}' => return Ok((Kind::Close, 1)),
            ',' => return Ok((Kind::Comma, 1)),
            ';' => return Ok((Kind::Semi, 1)),
            _ => {}
        }
        if c == '<' && dialect.typed() {
            let typed = |last: &Token| matches!(last.key.as_str(), "ARRAY" | "STRUCT" | "MAP");
            if self.angles > 0 || (self.tokens.last().is_some_and(typed) && type_list(rest)) {
                self.angles += 1;
                return Ok((Kind::Open, 1));
            }
        }
        if c == '>' && self.angles > 0 {
            self.angles -= 1;
            return Ok((Kind::Close, 1));
        }
        if c.is_ascii_digit() || (c == '.' && after.is_ascii_digit() && !self.touches(gap)) {
            return Ok((Kind::Number, number(rest)));
        }
        if let Some(end) = self.parameter(rest, gap) {
            return Ok((Kind::Word, end));
        }
        if self.word_char(c) {
            let end = self.word(rest);
            let tail = &rest[end..];
            let prefixed = |kind: Option<usize>| kind.map(|more| (Kind::Quoted, end + more)).ok_or("text");
            return match rest[..end].to_ascii_uppercase().as_str() {
                "E" if tail.starts_with('\'') => prefixed(quoted(tail, '\'', true)),
                "Q" | "NQ" if tail.starts_with('\'') && dialect.0 == "plsql" => prefixed(alternative_quoted(tail)),
                "U" if tail.starts_with("&'") || tail.starts_with("&\"") => {
                    let quote = if tail.starts_with("&'") { '\'' } else { '"' };
                    prefixed(quoted(&tail[1..], quote, false).map(|more| more + 1))
                }
                _ => Ok((Kind::Word, end)),
            };
        }
        let own: &[&str] = if dialect.postgres() { POSTGRES } else { &[] };
        let known = own.iter().chain(COMMON).filter(|op| rest.starts_with(**op)).map(|op| op.len()).max();
        match known {
            None if c == '.' => Ok((Kind::Dot, 1)),
            known => Ok((Kind::Op, known.unwrap_or(c.len_utf8()))),
        }
    }

    /// `:name`, `@name`, `?`, `%s` and the like.
    fn parameter(&self, rest: &str, gap: bool) -> Option<usize> {
        let word = |from: usize| Some(self.word(rest.get(from..)?)).filter(|end| *end > 0).map(|end| end + from);
        if rest.starts_with("@@") {
            return word(2);
        }
        match rest.chars().next()? {
            '@' => word(1),
            ':' if !self.touches(gap) => word(1),
            '?' => {
                let digits = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
                let operator = self.dialect.postgres() && matches!(rest.as_bytes().get(1), Some(b'|' | b'&')) && !rest.starts_with("?||");
                (!operator).then_some(digits + 1)
            }
            '%' => {
                let value = self.tokens.last().is_some_and(|last| match last.kind {
                    Kind::Word => !super::layout::reserved(&last.key),
                    Kind::Quoted | Kind::Number | Kind::Close => true,
                    _ => false,
                });
                if value {
                    return None;
                }
                let from = if rest.starts_with("%(") { rest.find(')')? + 1 } else { 1 };
                let named = rest.get(1..from).is_none_or(|name| name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_()".contains(&b)));
                let kind = rest.get(from..)?.starts_with(['s', 'd', 'b']) && self.word(&rest[from..]) == 1;
                (named && kind).then_some(from + 1)
            }
            _ => None,
        }
    }

    pub fn run(mut self, text: &str) -> Result<Vec<Token>, String> {
        let (mut rest, mut at) = (text.trim_start_matches('\u{feff}'), 1);
        loop {
            let start = rest.trim_start();
            let blank = &rest[..rest.len() - start.len()];
            let breaks = blank.matches('\n').count();
            at += breaks;
            if start.is_empty() {
                return Ok(self.tokens);
            }
            let gap = !blank.is_empty() || self.tokens.is_empty();
            let (kind, length) = self.next(start, gap).map_err(|what| format!("The {what} that starts on line {at} has no end"))?;
            let (token, tail) = start.split_at(length);
            let key = if kind == Kind::Word { token.to_ascii_uppercase() } else { String::new() };
            self.tokens.push(Token { kind, text: token.trim_end().into(), key, gap, line: breaks > 0, at });
            at += token.matches('\n').count();
            rest = tail;
        }
    }
}
