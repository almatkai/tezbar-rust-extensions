//! Reads Typst math into a tree.

const DEEPEST: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub enum Typst {
    /// A name such as `alpha.alt`, or a sign with a short form such as `<=`.
    Name(String),
    Char(char),
    Number(String),
    Text(String),
    /// Code after `#`, as it is written.
    Code(String),
    Call { name: String, named: Vec<(String, Vec<Typst>)>, rows: Vec<Vec<Vec<Typst>>> },
    Brackets { open: char, close: char, body: Vec<Typst> },
    Script { base: Box<Typst>, primes: usize, sub: Option<Vec<Typst>>, sup: Option<Vec<Typst>> },
    Fraction(Vec<Typst>, Vec<Typst>),
    /// Several things that belong together without brackets.
    Row(Vec<Typst>),
    Cell,
    Break,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Name(String),
    Char(char),
    /// A character after a backslash.
    Escaped(char),
    Number(String),
    Text(String),
    Code(String),
    Space,
    Break,
}

/// Signs written with several characters. Longer ones come first.
const SHORT: [&str; 29] = [
    "<==>", "<-->", "...", "==>", "<==", "-->", "<--", "|->", "<=>", "<->", "<<<", ">>>", "->>", ">->", "=>", "->", "<-", "<=",
    ">=", "!=", ":=", "=:", "<<", ">>", "~>", "[|", "|]", "||", "~",
];

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let mut found = vec![];
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if c.is_whitespace() {
            if found.last() != Some(&Token::Space) {
                found.push(Token::Space);
            }
            rest = after;
        } else if rest.starts_with("//") {
            rest = rest.split_once('\n').map_or("", |(_, next)| next);
        } else if rest.starts_with("/*") {
            rest = rest.split_once("*/").map_or("", |(_, next)| next);
        } else if c == '\\' {
            match after.chars().next() {
                Some(sign) if !sign.is_whitespace() => {
                    found.push(Token::Escaped(sign));
                    rest = &after[sign.len_utf8()..];
                }
                _ => {
                    found.push(Token::Break);
                    rest = after;
                }
            }
        } else if c == '"' {
            let (text, next) = quoted(after)?;
            found.push(Token::Text(text));
            rest = next;
        } else if c == '#' {
            let (code, next) = code(after);
            found.push(Token::Code(code.to_owned()));
            rest = next;
        } else if c.is_ascii_digit() {
            let whole = rest.bytes().take_while(u8::is_ascii_digit).count();
            let decimals = rest[whole..].strip_prefix('.').map_or(0, |d| d.bytes().take_while(u8::is_ascii_digit).count());
            let end = if decimals > 0 { whole + 1 + decimals } else { whole };
            found.push(Token::Number(rest[..end].to_owned()));
            rest = &rest[end..];
        } else if c.is_alphabetic() {
            let end = name_length(rest);
            let (name, next) = rest.split_at(end);
            found.push(if name.chars().nth(1).is_some() { Token::Name(name.to_owned()) } else { Token::Char(c) });
            rest = next;
        } else if let Some(sign) = SHORT.iter().find(|sign| rest.starts_with(**sign)) {
            found.push(Token::Name((*sign).to_owned()));
            rest = &rest[sign.len()..];
        } else {
            found.push(Token::Char(c));
            rest = after;
        }
    }
    Ok(found)
}

/// The length of `abc2.def`. A single letter is no name, so it takes no dots.
fn name_length(text: &str) -> usize {
    let part = |text: &str| text.find(|c: char| !c.is_alphanumeric()).unwrap_or(text.len());
    let mut end = part(text);
    if text[..end].chars().nth(1).is_none() {
        return end;
    }
    while let Some(next) = text[end..].strip_prefix('.').filter(|next| next.starts_with(char::is_alphabetic)) {
        end += 1 + part(next);
    }
    end
}

/// The text up to the closing quote, and what follows.
fn quoted(text: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &text[at + 1..])),
            '\\' => match chars.next() {
                Some((_, 'n')) => out.push(' '),
                Some((_, sign)) => out.push(sign),
                None => break,
            },
            c => out.push(c),
        }
    }
    Err("A quotation mark is not closed".into())
}

/// Code after `#`: a name with its arguments, or a value such as `-1em`.
fn code(text: &str) -> (&str, &str) {
    let mut end = text.find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '%'))).unwrap_or(text.len());
    while let Some(open) = text[end..].chars().next().filter(|c| matches!(c, '(' | '[')) {
        let close = if open == '(' { ')' } else { ']' };
        let (mut depth, mut quote, mut stop) = (0, false, None);
        for (at, c) in text[end..].char_indices() {
            match c {
                '"' => quote = !quote,
                c if !quote && c == open => depth += 1,
                c if !quote && c == close => {
                    depth -= 1;
                    if depth == 0 {
                        stop = Some(at + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        match stop {
            Some(stop) => end += stop,
            None => return (text, ""),
        }
    }
    text.split_at(end)
}

const ENDS: &[char] = &[')', ']', '}', '\u{27e9}', '\u{230b}', '\u{2309}'];

fn closing(open: char) -> Option<&'static [char]> {
    matches!(open, '(' | '[' | '{' | '\u{27e8}' | '\u{230a}' | '\u{2308}').then_some(ENDS)
}

/// Which opening brackets have a closing one of any kind after them, as in `[0, 1)`.
fn closed(tokens: &[Token]) -> Vec<bool> {
    let mut closed = vec![false; tokens.len()];
    let mut open = vec![];
    for (index, token) in tokens.iter().enumerate() {
        let Token::Char(c) = token else { continue };
        if closing(*c).is_some() {
            open.push(index);
        } else if ENDS.contains(c) {
            if let Some(begun) = open.pop() {
                closed[begun] = true;
            }
        }
    }
    closed
}

struct Reader {
    tokens: Vec<Token>,
    closed: Vec<bool>,
    at: usize,
    depth: usize,
}

impl Reader {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    /// The next token that is not a space.
    fn upcoming(&self) -> Option<&Token> {
        self.tokens[self.at.min(self.tokens.len())..].iter().find(|t| **t != Token::Space)
    }

    fn spaces(&mut self) {
        while self.peek() == Some(&Token::Space) {
            self.at += 1;
        }
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > DEEPEST { Err("The formula is nested too deeply".into()) } else { Ok(()) }
    }

    /// Reads until one of the characters in `stop`, which stays.
    fn run(&mut self, stop: &[char]) -> Result<Vec<Typst>, String> {
        self.deeper()?;
        let mut nodes = vec![];
        loop {
            self.spaces();
            match self.peek() {
                None => break,
                Some(Token::Char(c)) if stop.contains(c) => break,
                Some(_) => nodes.push(self.fraction(stop)?),
            }
        }
        self.depth -= 1;
        Ok(nodes)
    }

    fn fraction(&mut self, stop: &[char]) -> Result<Typst, String> {
        let mut left = self.scripted(stop)?;
        while self.upcoming() == Some(&Token::Char('/')) {
            self.spaces();
            self.at += 1;
            self.spaces();
            let right = self.operand(stop, "/")?;
            left = Typst::Fraction(unwrapped(left), unwrapped(right));
        }
        Ok(left)
    }

    fn operand(&mut self, stop: &[char], after: &str) -> Result<Typst, String> {
        match self.peek() {
            None | Some(Token::Break) => Err(format!("Something is missing after \u{201c}{after}\u{201d}")),
            Some(Token::Char(c)) if stop.contains(c) || *c == '&' => Err(format!("Something is missing after \u{201c}{after}\u{201d}")),
            Some(_) if after == "/" => self.scripted(stop),
            Some(_) => self.primary(),
        }
    }

    fn scripted(&mut self, stop: &[char]) -> Result<Typst, String> {
        let base = self.primary()?;
        let (mut primes, mut sub, mut sup) = (0, None, None);
        while self.peek() == Some(&Token::Char('\'')) {
            primes += 1;
            self.at += 1;
        }
        while let Some(Token::Char(mark @ ('_' | '^'))) = self.upcoming().cloned() {
            let place = if mark == '_' { &mut sub } else { &mut sup };
            if place.is_some() {
                break;
            }
            self.spaces();
            self.at += 1;
            self.spaces();
            self.deeper()?;
            let mut value = self.operand(stop, &mark.to_string())?;
            // `x^2^3` reads as `x^(2^3)`.
            if self.upcoming() == Some(&Token::Char(mark)) {
                self.spaces();
                self.at += 1;
                self.spaces();
                let upper = self.operand(stop, &mark.to_string())?;
                let upper = Some(unwrapped(upper));
                let (sub, sup) = if mark == '_' { (upper, None) } else { (None, upper) };
                value = Typst::Script { base: Box::new(value), primes: 0, sub, sup };
            }
            self.depth -= 1;
            *place = Some(unwrapped(value));
        }
        if primes == 0 && sub.is_none() && sup.is_none() {
            return Ok(base);
        }
        Ok(Typst::Script { base: Box::new(base), primes, sub, sup })
    }

    fn primary(&mut self) -> Result<Typst, String> {
        let Some(token) = self.tokens.get(self.at).cloned() else { return Ok(Typst::Row(vec![])) };
        self.at += 1;
        Ok(match token {
            Token::Name(name) => {
                let called = name.starts_with(char::is_alphabetic) && self.peek() == Some(&Token::Char('('));
                if called { self.call(name)? } else { Typst::Name(name) }
            }
            Token::Number(number) => Typst::Number(number),
            Token::Text(text) => Typst::Text(text),
            Token::Code(code) => Typst::Code(code),
            Token::Escaped(c) => Typst::Char(c),
            Token::Break => Typst::Break,
            Token::Space => Typst::Row(vec![]),
            Token::Char('&') => Typst::Cell,
            Token::Char(open) => match closing(open) {
                Some(ends) if self.closed.get(self.at - 1) == Some(&true) => self.brackets(open, ends)?,
                _ => Typst::Char(open),
            },
        })
    }

    fn brackets(&mut self, open: char, ends: &[char]) -> Result<Typst, String> {
        let body = self.run(ends)?;
        let close = match self.peek() {
            Some(Token::Char(close)) => *close,
            _ => return Err("A bracket is not closed".into()),
        };
        self.at += 1;
        Ok(Typst::Brackets { open, close, body })
    }
    /// `name(a, b; c, key: value)`, standing at the bracket.
    fn call(&mut self, name: String) -> Result<Typst, String> {
        self.at += 1;
        let mut named = vec![];
        let mut rows: Vec<Vec<Vec<Typst>>> = vec![vec![]];
        loop {
            self.spaces();
            let key = match (self.peek(), self.tokens.get(self.at + 1)) {
                (Some(Token::Name(key)), Some(Token::Char(':'))) => Some(key.clone()),
                (Some(Token::Char(key)), Some(Token::Char(':'))) if key.is_alphabetic() => Some(key.to_string()),
                _ => None,
            };
            if key.is_some() {
                self.at += 2;
            }
            let value = self.run(&[',', ';', ')'])?;
            let end = self.peek().cloned();
            self.at += 1;
            let last = !matches!(end, Some(Token::Char(',' | ';')));
            match key {
                Some(key) => named.push((key, value)),
                // A comma at the very end does not start another argument.
                None if value.is_empty() && end != Some(Token::Char(',')) && rows.last().is_none_or(Vec::is_empty) => {}
                None if value.is_empty() && last => {}
                None => rows.last_mut().into_iter().for_each(|row| row.push(value.clone())),
            }
            match end {
                Some(Token::Char(';')) => rows.push(vec![]),
                Some(Token::Char(',')) => {}
                Some(_) => break,
                None => return Err(format!("The bracket after \u{201c}{name}\u{201d} is not closed")),
            }
        }
        if rows.len() > 1 && rows.last().is_some_and(Vec::is_empty) {
            rows.pop();
        }
        Ok(Typst::Call { name, named, rows })
    }
}

/// Round brackets around one side of a fraction or a script only group it.
fn unwrapped(node: Typst) -> Vec<Typst> {
    match node {
        Typst::Brackets { open: '(', close: ')', body } => body,
        Typst::Row(nodes) => nodes,
        other => vec![other],
    }
}

pub fn read(text: &str) -> Result<Vec<Typst>, String> {
    let tokens = tokens(text)?;
    let closed = closed(&tokens);
    Reader { tokens, closed, at: 0, depth: 0 }.run(&[])
}
