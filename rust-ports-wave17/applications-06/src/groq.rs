//! A formatter for GROQ, the query language of Sanity.
//!
//! It changes white space, quotes and the way numbers are written, and it leaves out comments and
//! parentheses that mean nothing. The order of everything else stays, so a query keeps its meaning.
use serde_json::Value;

/// How deep brackets may be nested.
const DEEPEST: usize = 64;

/// Where a query cannot be read. The positions count characters from 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub begin: usize,
    pub end: Option<usize>,
    pub message: String,
}

type Parsed<T> = Result<T, Problem>;

fn problem<T>(begin: usize, end: Option<usize>, message: impl Into<String>) -> Parsed<T> {
    Err(Problem { begin, end, message: message.into() })
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// A number or a parameter, as it will be printed.
    Atom(String),
    Text(String),
    Word(String),
    Sign(&'static str),
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    begin: usize,
    end: usize,
}

/// The longer ones first.
const SIGNS: [&str; 35] = [
    "...", "**", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "..", "(", ")", "[", "]", "{", "}", ",", ".", ":", "|", "<", ">", "!", "+", "-", "*", "/", "%", "@", "^", "=", "&", ";", "?",
];

fn is_word(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn number(raw: &str) -> String {
    if raw.contains(['e', 'E']) {
        // Written out when that is exact and short, else as it was.
        let value: f64 = raw.parse().unwrap_or(f64::INFINITY);
        return if value.abs() < 1e15 && (value == 0.0 || value.abs() >= 1e-6) { value.to_string() } else { raw.to_owned() };
    }
    if raw.contains('.') { raw.trim_end_matches('0').trim_end_matches('.').to_owned() } else { raw.to_owned() }
}

fn string(chars: &[char], start: usize) -> Parsed<(String, usize)> {
    let quote = chars[start];
    let mut at = start + 1;
    let mut out = String::new();
    // JavaScript writes characters outside the first 65,536 as two halves.
    let mut units: Vec<u16> = vec![];
    loop {
        let Some(&c) = chars.get(at) else { return problem(start, Some(chars.len()), "This text has no closing quote") };
        at += 1;
        let escaped = c == '\\' && chars.get(at) == Some(&'u') && chars.get(at + 1) != Some(&'{');
        if !escaped && !units.is_empty() {
            out.push_str(&String::from_utf16_lossy(&std::mem::take(&mut units)));
        }
        if c == quote {
            return Ok((out, at));
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let begin = at - 1;
        let wrong = || Problem { begin, end: Some(begin + 2), message: "This escape sequence is not known in GROQ".into() };
        let next = *chars.get(at).ok_or_else(wrong)?;
        at += 1;
        match next {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            '\\' | '/' | '"' | '\'' => out.push(next),
            'u' => {
                let braces = chars.get(at) == Some(&'{');
                let rest = &chars[at + usize::from(braces)..];
                let length = if braces { rest.iter().take(7).position(|c| *c == '}').ok_or_else(wrong)? } else { 4 };
                let digits: String = rest.get(..length).ok_or_else(wrong)?.iter().collect();
                let code = u32::from_str_radix(&digits, 16).ok().filter(|_| digits.chars().all(|c| c.is_ascii_hexdigit())).ok_or_else(wrong)?;
                at += length + 2 * usize::from(braces);
                if braces {
                    out.push(char::from_u32(code).ok_or_else(wrong)?);
                } else {
                    units.push(code as u16);
                }
            }
            _ => return Err(wrong()),
        }
    }
}

fn tokens(chars: &[char]) -> Parsed<Vec<Token>> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        let begin = at;
        let run = |from: usize, good: fn(char) -> bool| from + chars[from..].iter().take_while(|c| good(**c)).count();
        let digit = |at: usize| chars.get(at).is_some_and(char::is_ascii_digit);
        let kind = if c.is_whitespace() || c == '\u{feff}' {
            at += 1;
            continue;
        } else if c == '/' && chars.get(at + 1) == Some(&'/') {
            at = run(at, |c| c != '\n');
            continue;
        } else if c == '"' || c == '\'' {
            let (text, end) = string(chars, at)?;
            at = end;
            Kind::Text(text)
        } else if c.is_ascii_digit() {
            at = run(at, |c| c.is_ascii_digit());
            if chars.get(at) == Some(&'.') && digit(at + 1) {
                at = run(at + 1, |c| c.is_ascii_digit());
            }
            if matches!(chars.get(at), Some('e' | 'E')) {
                let signed = at + 1 + usize::from(matches!(chars.get(at + 1), Some('+' | '-')));
                if digit(signed) {
                    at = run(signed, |c| c.is_ascii_digit());
                }
            }
            Kind::Atom(number(&chars[begin..at].iter().collect::<String>()))
        } else if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            at = run(at + 1, word);
            if c == '$' && at == begin + 1 {
                return problem(begin, Some(at), "Expected the name of a parameter after $");
            }
            // The name of a function can start with the name of its group.
            while c != '$' && chars.get(at) == Some(&':') && chars.get(at + 1) == Some(&':') && chars.get(at + 2).is_some_and(|c| word(*c)) {
                at = run(at + 2, word);
            }
            let text: String = chars[begin..at].iter().collect();
            if c == '$' { Kind::Atom(text) } else { Kind::Word(text) }
        } else {
            let sign = SIGNS.iter().find(|sign| sign.chars().enumerate().all(|(i, s)| chars.get(at + i) == Some(&s)));
            let Some(sign) = sign else { return problem(begin, Some(begin + 1), format!("Unexpected character “{c}”")) };
            at += sign.len();
            Kind::Sign(sign)
        };
        out.push(Token { kind, begin, end: at });
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    /// Printed as it is.
    Atom(String),
    Call(String, Vec<Expr>),
    Array(Vec<Expr>),
    Object(Vec<Expr>),
    Spread(Option<Box<Expr>>),
    Entry(Box<Expr>, Box<Expr>),
    Unary(&'static str, Box<Expr>),
    /// Operators of one level, side by side.
    Chain(usize, Box<Expr>, Vec<(&'static str, Expr)>),
    Order(Box<Expr>, &'static str),
    Path(Box<Expr>, Vec<Op>),
    Group(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
enum Op {
    Field(Expr),
    Name(String),
    Index(Expr),
    Each,
    Follow,
    Pick(Vec<Expr>),
    Pipe(String, Vec<Expr>),
    PipePick(Vec<Expr>),
}

/// The operators, the weakest first.
const LEVELS: [&[&str]; 8] = [&["=>"], &["||"], &["&&"], &["==", "!=", "<", "<=", ">", ">=", "in", "match"], &["..", "..."], &["+", "-"], &["*", "/", "%"], &["**"]];
const PAIR: usize = 0;
const OR: usize = 1;
const AND: usize = 2;
const RANGE: usize = 4;
const POWER: usize = 7;
const UNARY: usize = 8;
const PATH: usize = 9;

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    length: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn sees(&self, sign: &str) -> bool {
        matches!(self.peek(), Some(Token { kind: Kind::Sign(found), .. }) if *found == sign)
    }

    fn take(&mut self, sign: &str) -> bool {
        let found = self.sees(sign);
        self.at += usize::from(found);
        found
    }

    fn unexpected<T>(&self, wanted: &str) -> Parsed<T> {
        let Some(token) = self.peek() else { return problem(self.length, None, format!("The query ends too early. Expected {wanted}")) };
        let shown = match &token.kind {
            Kind::Atom(text) | Kind::Word(text) => text.clone(),
            Kind::Text(text) => Value::from(text.as_str()).to_string(),
            Kind::Sign(sign) => (*sign).to_owned(),
        };
        problem(token.begin, Some(token.end), format!("Unexpected “{shown}”. Expected {wanted}"))
    }

    fn need(&mut self, sign: &str) -> Parsed<()> {
        if self.take(sign) { Ok(()) } else { self.unexpected(&format!("“{sign}”")) }
    }

    fn operator(&self, level: usize) -> Option<&'static str> {
        let found = match &self.peek()?.kind {
            Kind::Sign(sign) => sign,
            Kind::Word(word) => word.as_str(),
            _ => return None,
        };
        LEVELS[level].iter().find(|known| **known == found).copied()
    }

    /// A whole expression, with what stands behind pipes. `sorted` allows "asc" and "desc".
    fn expression(&mut self, sorted: bool) -> Parsed<Expr> {
        self.depth += 1;
        if self.depth > DEEPEST {
            let begin = self.peek().map_or(self.length, |token| token.begin);
            return problem(begin, None, "This query is nested too deeply");
        }
        let mut left = self.chain(PAIR)?;
        while self.take("|") {
            let op = if self.take("{") {
                Op::PipePick(self.list("}", true)?)
            } else {
                let Some(Token { kind: Kind::Word(name), end, .. }) = self.peek().cloned() else { return self.unexpected("a function or an object") };
                self.at += 1;
                self.call(end)?;
                Op::Pipe(name, self.list(")", false)?)
            };
            let mut ops = vec![op];
            self.path(&mut ops)?;
            left = match left {
                Expr::Path(base, mut known) => {
                    known.extend(ops);
                    Expr::Path(base, known)
                }
                other => Expr::Path(Box::new(other), ops),
            };
        }
        for word in ["asc", "desc"] {
            if sorted && matches!(self.peek(), Some(Token { kind: Kind::Word(found), .. }) if found == word) {
                self.at += 1;
                left = Expr::Order(Box::new(left), word);
            }
        }
        self.depth -= 1;
        Ok(left)
    }

    /// The parenthesis of a call, which directly follows the name that ends at `end`.
    fn call(&mut self, end: usize) -> Parsed<()> {
        if self.sees("(") && self.peek().is_some_and(|token| token.begin == end) {
            self.at += 1;
            return Ok(());
        }
        self.unexpected("“(” directly after the name of the function")
    }

    fn chain(&mut self, level: usize) -> Parsed<Expr> {
        if level > POWER {
            return self.unary();
        }
        let first = self.chain(level + 1)?;
        let mut rest = vec![];
        while let Some(operator) = self.operator(level) {
            self.at += 1;
            rest.push((operator, self.chain(level + 1)?));
            if level == PAIR || level == RANGE {
                break;
            }
        }
        Ok(if rest.is_empty() { first } else { Expr::Chain(level, Box::new(first), rest) })
    }

    fn unary(&mut self) -> Parsed<Expr> {
        let mut signs = vec![];
        while let Some(sign) = ["!", "-", "+"].into_iter().find(|sign| self.sees(sign)) {
            self.at += 1;
            signs.push(sign);
            if signs.len() > DEEPEST {
                return problem(self.length, None, "This query is nested too deeply");
            }
        }
        let base = self.primary()?;
        let mut ops = vec![];
        self.path(&mut ops)?;
        let path = if ops.is_empty() { base } else { Expr::Path(Box::new(base), ops) };
        Ok(signs.into_iter().rev().fold(path, |inner, sign| Expr::Unary(sign, Box::new(inner))))
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let Some(token) = self.peek().cloned() else { return self.unexpected("an expression") };
        self.at += 1;
        Ok(match token.kind {
            Kind::Atom(text) => Expr::Atom(text),
            Kind::Text(text) => Expr::Atom(Value::from(text).to_string()),
            Kind::Word(name) if self.sees("(") && self.peek().is_some_and(|next| next.begin == token.end) => {
                self.at += 1;
                Expr::Call(name, self.list(")", false)?)
            }
            Kind::Word(name) => Expr::Atom(name),
            Kind::Sign(sign @ ("*" | "@" | "^")) => Expr::Atom(sign.into()),
            Kind::Sign("(") => {
                let inner = self.expression(false)?;
                self.need(")")?;
                Expr::Group(Box::new(inner))
            }
            Kind::Sign("[") => Expr::Array(self.list("]", false)?),
            Kind::Sign("{") => Expr::Object(self.list("}", true)?),
            Kind::Sign(_) => {
                self.at -= 1;
                return self.unexpected("an expression");
            }
        })
    }

    /// Entries up to the closing bracket, with commas between them.
    fn list(&mut self, close: &str, object: bool) -> Parsed<Vec<Expr>> {
        let mut entries = vec![];
        while !self.take(close) {
            if self.take("...") {
                let alone = self.sees(",") || self.sees(close);
                entries.push(Expr::Spread(if alone { None } else { Some(Box::new(self.expression(false)?)) }));
            } else {
                let entry = self.expression(close == ")")?;
                entries.push(if object && self.take(":") { Expr::Entry(Box::new(entry), Box::new(self.expression(false)?)) } else { entry });
            }
            if !self.take(",") && !self.sees(close) {
                return self.unexpected(&format!("“,” or “{close}”"));
            }
        }
        Ok(entries)
    }

    /// Everything that can follow a value: fields, filters, references, projections.
    fn path(&mut self, ops: &mut Vec<Op>) -> Parsed<()> {
        loop {
            if self.take(".") {
                ops.push(match self.peek().cloned() {
                    Some(Token { kind: Kind::Word(name), .. }) => {
                        self.at += 1;
                        Op::Name(name)
                    }
                    Some(Token { kind: Kind::Sign("^" | "@" | "("), .. }) => Op::Field(self.primary()?),
                    _ => return self.unexpected("the name of a field"),
                });
            } else if self.take("->") {
                ops.push(Op::Follow);
                if let Some(Token { kind: Kind::Word(name), .. }) = self.peek().cloned() {
                    // After a reference these words are operators.
                    if !["in", "match", "asc", "desc"].contains(&name.as_str()) {
                        self.at += 1;
                        ops.push(Op::Name(name));
                    }
                }
            } else if self.take("[") {
                if self.take("]") {
                    ops.push(Op::Each);
                    continue;
                }
                ops.push(Op::Index(self.expression(false)?));
                self.need("]")?;
            } else if self.take("{") {
                ops.push(Op::Pick(self.list("}", true)?));
            } else {
                return Ok(());
            }
        }
    }
}

impl Expr {
    fn level(&self) -> usize {
        match self {
            Self::Chain(level, ..) => *level,
            Self::Unary(..) => UNARY,
            Self::Order(..) | Self::Spread(_) | Self::Entry(..) => 0,
            Self::Path(base, ops) if ops.iter().any(|op| matches!(op, Op::Pipe(..))) || base.level() < PATH => 0,
            _ => PATH,
        }
    }

    /// Without the parentheses around it.
    fn bare(&self) -> &Self {
        match self {
            Self::Group(inner) => inner.bare(),
            other => other,
        }
    }

    /// Whether a path means the same when it goes on without parentheses around this part. After
    /// "[]" or a field of many elements, "[0]" is about every element and not about the whole.
    fn goes_on(&self) -> bool {
        let Self::Path(base, ops) = self.bare() else { return self.bare().level() >= PATH };
        let mut many = false;
        for op in ops {
            match op {
                Op::Each | Op::Pipe(..) | Op::PipePick(_) => return false,
                Op::Index(index) if matches!(index.bare(), Self::Atom(text) if !text.starts_with('$')) => many = false,
                Op::Index(_) => many = true,
                _ if many => return false,
                _ => {}
            }
        }
        base.goes_on()
    }
}

/// Prints an operand. Parentheses of the query stay where leaving them out could change something.
fn operand(expr: &Expr, needed: usize, indent: usize, out: &mut String) {
    match expr {
        Expr::Group(_) if expr.bare().level() < needed => grouped(expr.bare(), indent, out),
        other => print(other.bare(), indent, out),
    }
}

fn grouped(expr: &Expr, indent: usize, out: &mut String) {
    out.push('(');
    print(expr, indent, out);
    out.push(')');
}

fn listed(entries: &[Expr], indent: usize, out: &mut String) {
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        print(entry, indent, out);
    }
}

fn object(entries: &[Expr], indent: usize, out: &mut String) {
    if entries.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push('{');
    for (index, entry) in entries.iter().enumerate() {
        out.push_str(if index > 0 { ",\n" } else { "\n" });
        out.push_str(&"  ".repeat(indent + 1));
        print(entry, indent + 1, out);
    }
    out.push('\n');
    out.push_str(&"  ".repeat(indent));
    out.push('}');
}

fn print(expr: &Expr, indent: usize, out: &mut String) {
    match expr {
        Expr::Atom(text) => out.push_str(text),
        Expr::Call(name, arguments) => {
            out.push_str(name);
            out.push('(');
            listed(arguments, indent, out);
            out.push(')');
        }
        Expr::Array(entries) => {
            out.push('[');
            listed(entries, indent, out);
            out.push(']');
        }
        Expr::Object(entries) => object(entries, indent, out),
        Expr::Spread(inner) => {
            out.push_str("...");
            if let Some(inner) = inner {
                print(inner, indent, out);
            }
        }
        Expr::Entry(name, value) => {
            print(name, indent, out);
            out.push_str(": ");
            print(value, indent, out);
        }
        Expr::Unary(sign, inner) => {
            out.push_str(sign);
            operand(inner, PATH, indent, out);
        }
        Expr::Chain(level, first, rest) => {
            // How a sign in front of a number and a power bind is easy to get wrong: nothing is left out there.
            let needed = if *level == POWER { PATH } else { *level };
            operand(first, needed.max(usize::from(*level == PAIR || *level == RANGE) * (level + 1)), indent, out);
            for (operator, right) in rest {
                if *level == RANGE {
                    out.push_str(operator);
                } else {
                    out.push_str(&format!(" {operator} "));
                }
                let same = matches!(right.bare(), Expr::Chain(inner, ..) if inner == level && (*level == AND || *level == OR));
                operand(right, if same { needed } else { needed.max(level + 1) }, indent, out);
            }
        }
        Expr::Order(inner, word) => {
            print(inner, indent, out);
            out.push(' ');
            out.push_str(word);
        }
        Expr::Group(_) => print(expr.bare(), indent, out),
        Expr::Path(base, ops) => path(base, ops, indent, out),
    }
}

fn path(base: &Expr, ops: &[Op], indent: usize, out: &mut String) {
    let piped = matches!(ops.first(), Some(Op::Pipe(..) | Op::PipePick(_)));
    match base {
        Expr::Group(_) if !base.goes_on() => grouped(base.bare(), indent, out),
        _ => print(base, indent, out),
    }
    for (index, op) in ops.iter().enumerate() {
        match op {
            Op::Name(name) => {
                out.push('.');
                out.push_str(name);
            }
            Op::Field(expr) => {
                out.push('.');
                match expr.bare() {
                    Expr::Atom(name) if is_word(name) || name == "^" || name == "@" => out.push_str(name),
                    other => grouped(other, indent, out),
                }
            }
            Op::Index(expr) => {
                let name = match expr.bare() {
                    Expr::Atom(text) => serde_json::from_str::<String>(text).ok(),
                    _ => None,
                };
                let known = ["true", "false", "null", "in", "match", "asc", "desc"];
                if let Some(name) = name.filter(|name| is_word(name) && !known.contains(&name.as_str())) {
                    out.push('.');
                    out.push_str(&name);
                } else {
                    out.push('[');
                    print(expr, indent, out);
                    out.push(']');
                }
            }
            Op::Each => out.push_str("[]"),
            Op::Follow => out.push_str("->"),
            Op::Pick(entries) | Op::PipePick(entries) => {
                // The pipe before an object says nothing, unless a calculation stands before it.
                let pipe = matches!(op, Op::PipePick(_)) && index == 0 && piped && base.level() < PATH;
                out.push_str(if pipe { " | " } else { " " });
                object(entries, indent, out);
            }
            Op::Pipe(name, arguments) => {
                out.push_str(" | ");
                out.push_str(name);
                out.push('(');
                listed(arguments, indent, out);
                out.push(')');
            }
        }
    }
}

/// Formats a query. The result ends with a line break.
pub fn format(query: &str) -> Result<String, Problem> {
    let chars: Vec<char> = query.chars().collect();
    let tokens = tokens(&chars)?;
    if tokens.is_empty() {
        return problem(0, None, "There is no query");
    }
    let mut parser = Parser { tokens, at: 0, length: chars.len(), depth: 0 };
    let expr = parser.expression(false)?;
    if let Some(token) = parser.peek() {
        return problem(token.begin, None, "The query is complete before this point. Expected an operator, or the end");
    }
    let mut out = String::with_capacity(query.len() * 2);
    print(&expr, 0, &mut out);
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(query: &str) -> String {
        format(query).unwrap_or_else(|error| panic!("{query}: {error:?}")).trim_end().to_owned()
    }

    #[test]
    fn a_whole_query() {
        let query = r#"*[_type=='post'&&defined(slug.current)&&!(_id in path("drafts.**"))]|order(date desc,title asc)[0...10]{_id,title,'slug':slug.current, // the address
            author->{name,"image":image.asset->url},...,...meta,featured=>{badge},"n":count(*[_type=="comment"&&post._ref==^._id])}"#;
        let wanted = r#"*[_type == "post" && defined(slug.current) && !(_id in path("drafts.**"))] | order(date desc, title asc)[0...10] {
  _id,
  title,
  "slug": slug.current,
  author-> {
    name,
    "image": image.asset->.url
  },
  ...,
  ...meta,
  featured => {
    badge
  },
  "n": count(*[_type == "comment" && post._ref == ^._id])
}
"#;
        assert_eq!(format(query).unwrap(), wanted);
        assert_eq!(format(wanted).unwrap(), wanted);
    }

    #[test]
    fn small_things() {
        for (query, wanted) in [
            ("*[a==1]|{}", "*[a == 1] {}"),
            ("a+b|{c}", "a + b | {\n  c\n}"),
            ("[1,[2],{a}]", "[1, [2], {\n  a\n}]"),
            ("a in[1..3]", "a in [1..3]"),
            ("select(b=>{c},{})", "select(b => {\n  c\n}, {})"),
            ("-c", "-c"),
            ("-(a+b)", "-(a + b)"),
            ("!(a==b)", "!(a == b)"),
            ("!(a)", "!a"),
            ("a**b**c", "a ** b ** c"),
            ("now()-60*60", "now() - 60 * 60"),
            ("3.50 + 2.0 + 1e3 + 1.5 + 12345678901234567890", "3.5 + 2 + 1000 + 1.5 + 12345678901234567890"),
            ("1e400", "1e400"),
            ("'it\\'s \"x\"\\n\\u00e9\\ud83d\\udc4b\\u{1F44B}'", r#""it's \"x\"\né👋👋""#),
            ("^.^.a", "^.^.a"),
            ("@->{a}", "@-> {\n  a\n}"),
            ("a->name", "a->.name"),
            ("a->[b==1]", "a->[b == 1]"),
            ("a->[]", "a->[]"),
            ("a[\"title\"]", "a.title"),
            ("a[\"c-d\"]", "a[\"c-d\"]"),
            ("a[\"true\"]", "a[\"true\"]"),
            ("geo::distance(a,b)", "geo::distance(a, b)"),
            ("$x.y{$x}", "$x.y {\n  $x\n}"),
            ("{a:b}", "{\n  a: b\n}"),
            ("*|order(a)|{b}", "* | order(a) {\n  b\n}"),
            ("{\"in\":in}", "{\n  \"in\": in\n}"),
        ] {
            assert_eq!(one(query), wanted, "{query}");
            assert_eq!(one(wanted), wanted, "{wanted}");
        }
    }

    #[test]
    fn parentheses_stay_where_they_matter() {
        for same in ["a - (b - c)", "a / (b * c)", "(a || b) && c", "(a[]).b[0]", "(a[].b)[0]", "(*[a == 1].b)[0]", "(a + b)[0]", "(-a) ** b", "a ** (-b)", "a == (b == c)", "(* | order(a))[0]", "(a => b) => c", "a.(b + c)", "(a..b)..c", "(a + b).c"] {
            assert_eq!(one(same), same);
        }
        for (query, wanted) in [("(a)", "a"), ("((a.b)).c", "a.b.c"), ("a.(b)", "a.b"), ("(*[a==1]){b}", "*[a == 1] {\n  b\n}"), ("a||(b&&c)", "a || b && c"), ("(a*b)+c", "a * b + c"), ("(*[a==1][0]).b", "*[a == 1][0].b"), ("a && (b && c)", "a && b && c"), ("f((a + b))", "f(a + b)")] {
            assert_eq!(one(query), wanted, "{query}");
        }
    }

    #[test]
    fn problems_say_where() {
        for (query, begin, end) in [
            ("", 0, None),
            (" // note", 0, None),
            ("*[", 2, None),
            ("*[_type == \"é\" && ]", 18, Some(19)),
            ("a b", 2, None),
            ("a ? b", 2, None),
            ("a &&", 4, None),
            ("order (a)", 6, None),
            ("defined a", 8, None),
            ("*|order(a asc)|[0]", 15, Some(16)),
            ("x asc, y", 2, None),
            ("a[1...]", 6, Some(7)),
            ("a[..1]", 2, Some(4)),
            ("a == \"b", 5, Some(7)),
            ("'\\q'", 1, Some(3)),
            ("'\\u12", 1, Some(3)),
            ("{a b}", 3, Some(4)),
            ("$", 0, Some(1)),
            ("#", 0, Some(1)),
            ("https://a.example/?query=*", 5, None),
        ] {
            let error = format(query).unwrap_err();
            assert_eq!((error.begin, error.end), (begin, end), "{query}: {error:?}");
        }
    }

    #[test]
    fn long_and_deep_queries_are_safe() {
        for deep in ["(", "[", "{", "a[", "f(", "-", "a.(", "a=>(", "a|f("] {
            assert!(format(&deep.repeat(50_000)).is_err(), "{deep}");
        }
        let nested = |depth: usize| format!("{}a{}", "[".repeat(depth), "]".repeat(depth));
        assert!(format(&nested(DEEPEST - 1)).is_ok() && format(&nested(DEEPEST)).is_err());
        for long in ["a+", "a.b[0]->c||", "a[1]."] {
            let query = format!("{}a", long.repeat(20_000));
            assert!(format(&query).is_ok(), "{long}");
        }
    }
}
