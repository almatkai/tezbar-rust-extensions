//! Reads a formula and lays it out over several lines.
use super::functions::{canonical, takes_nothing};

/// Excel itself stops at 8192 characters and 64 levels.
const MAX_LENGTH: usize = 20_000;
const MAX_DEPTH: usize = 100;

const INDENT: usize = 4;
const INLINE_PARAMETERS: usize = 3;
const INLINE_LENGTH: usize = 40;
const SINGLE_LENGTH: usize = 30;
const BRACKET_LENGTH: usize = 50;

#[derive(Debug, PartialEq)]
enum Node {
    Text(String),
    /// A cell or a range: as it was typed, and as it is shown.
    Cell(String, String),
    Operator(&'static str),
    Bracket(Vec<Node>),
    Function(&'static str, Vec<Node>),
    /// A parameter of several parts, with the text it came from.
    Parts(String, Vec<Node>),
}

#[derive(Debug)]
pub struct Formula {
    equals: bool,
    nodes: Vec<Node>,
}

/// The longer ones first.
const OPERATORS: [&str; 14] = ["<=", ">=", "<>", "!=", "==", "+", "-", "*", "/", "^", "&", "=", "<", ">"];

struct Reader<'a> {
    text: &'a [char],
    at: usize,
    separator: char,
    depth: usize,
}

/// The end of a piece that starts with a quote or a brace: nothing in it belongs to the formula itself.
/// Doubled quotes inside a text simply start the next piece.
fn sealed(text: &[char], at: usize) -> Option<Result<usize, String>> {
    let (end, name) = match text[at] {
        '"' => ('"', "text in double quotes"),
        '\'' => ('\'', "sheet name in single quotes"),
        '{' => ('}', "list in braces"),
        '[' => (']', "reference in square brackets"),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut quoted = false;
    for (i, &c) in text.iter().enumerate().skip(at) {
        match (end, c) {
            ('"' | '\'', c) if i > at && c == end => return Some(Ok(i + 1)),
            // Texts in a list may contain braces.
            ('}', '"') => quoted = !quoted,
            ('}', _) if quoted => {}
            ('}', '{') | (']', '[') => depth += 1,
            ('}' | ']', c) if c == end => {
                depth -= 1;
                if depth == 0 {
                    return Some(Ok(i + 1));
                }
            }
            _ => {}
        }
    }
    Some(Err(format!("A {name} is not closed")))
}

/// Commas separate parameters, except in the countries that use a semicolon.
fn separator(text: &[char]) -> Result<char, String> {
    let mut at = 0;
    while at < text.len() {
        if text[at] == ';' {
            return Ok(';');
        }
        at = sealed(text, at).unwrap_or(Ok(at + 1))?;
    }
    Ok(',')
}

/// `$ab$12` with the column in capitals, or `None` when it is no cell.
fn cell(text: &str) -> Option<String> {
    let rest = text.strip_prefix('$').unwrap_or(text);
    let letters = rest.find(|c: char| !c.is_ascii_alphabetic()).filter(|n| *n > 0)?;
    let row = rest[letters..].strip_prefix('$').unwrap_or(&rest[letters..]);
    (!row.is_empty() && row.bytes().all(|b| b.is_ascii_digit())).then(|| text.to_ascii_uppercase())
}

/// A cell or a range, with its sheet if there is one. The end of a range does not repeat the sheet.
fn reference(text: &str) -> Option<String> {
    let with_sheet = |part: &str| -> Option<(String, String)> {
        match part.rsplit_once('!') {
            Some((sheet, name)) if !sheet.is_empty() => Some((format!("{sheet}!"), cell(name)?)),
            Some(_) => None,
            None => Some((String::new(), cell(part)?)),
        }
    };
    // A colon inside a quoted sheet name does not make a range.
    let colon = text.rfind(':').filter(|at| !text[*at..].contains('\''));
    let Some(colon) = colon else {
        return with_sheet(text).map(|(sheet, cell)| sheet + &cell);
    };
    let ((sheet, first), (_, last)) = (with_sheet(&text[..colon])?, with_sheet(&text[colon + 1..])?);
    Some(format!("{sheet}{first}:{last}"))
}

impl Reader<'_> {
    fn operator(&self) -> Option<&'static str> {
        OPERATORS.into_iter().find(|operator| {
            let end = self.at + operator.len();
            self.text.get(self.at..end).is_some_and(|part| part.iter().copied().eq(operator.chars()))
        })
    }

    /// Reads up to the end, a closing bracket or, between parameters, a separator.
    fn nodes(&mut self, parameters: bool) -> Result<Vec<Node>, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("The formula is nested too deeply".into());
        }
        let mut nodes = vec![];
        let mut token = String::new();
        while let Some(&c) = self.text.get(self.at) {
            if let Some(end) = sealed(self.text, self.at) {
                let end = end?;
                token.extend(&self.text[self.at..end]);
                self.at = end;
            } else if c == ')' || parameters && c == self.separator {
                break;
            } else if c == '(' {
                self.at += 1;
                let node = self.bracket(&mut token, &mut nodes)?;
                nodes.push(node);
            } else if let Some(operator) = self.operator().filter(|operator| !exponent(&token, operator)) {
                flush(&mut token, &mut nodes);
                nodes.push(Node::Operator(operator));
                self.at += operator.len();
            } else {
                token.push(c);
                self.at += 1;
            }
        }
        flush(&mut token, &mut nodes);
        self.depth -= 1;
        Ok(nodes)
    }

    /// What follows an opening bracket: the parameters when a known name stands in front of it.
    fn bracket(&mut self, token: &mut String, nodes: &mut Vec<Node>) -> Result<Node, String> {
        let Some(name) = canonical(token.trim()) else {
            flush(token, nodes);
            let inner = self.nodes(false)?;
            self.close()?;
            return Ok(Node::Bracket(inner));
        };
        token.clear();
        let mut parameters = vec![];
        loop {
            let start = self.at;
            let mut parts = self.nodes(true)?;
            parameters.push(match parts.len() {
                0 => Node::Text(String::new()),
                1 => parts.remove(0),
                _ => Node::Parts(self.text[start..self.at].iter().collect::<String>().trim().into(), parts),
            });
            if self.text.get(self.at) != Some(&self.separator) {
                break;
            }
            self.at += 1;
        }
        self.close()?;
        if parameters == [Node::Text(String::new())] {
            if !takes_nothing(name) {
                return Err(format!("{name} needs something between its brackets"));
            }
            parameters.clear();
        }
        Ok(Node::Function(name, parameters))
    }

    fn close(&mut self) -> Result<(), String> {
        if self.text.get(self.at) != Some(&')') {
            return Err("A closing bracket is missing".into());
        }
        self.at += 1;
        Ok(())
    }
}

/// The sign in a number such as 1.5E+10 is no operator.
fn exponent(token: &str, operator: &str) -> bool {
    let Some(digits) = token.trim_start().strip_suffix(['e', 'E']) else { return false };
    matches!(operator, "+" | "-") && digits.starts_with(|c: char| c.is_ascii_digit()) && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn flush(token: &mut String, nodes: &mut Vec<Node>) {
    let text = token.trim();
    if !text.is_empty() {
        nodes.push(match reference(text) {
            Some(shown) => Node::Cell(text.into(), shown),
            None => Node::Text(text.into()),
        });
    }
    token.clear();
}

/// Lengths count like in the original, so that the same formulas stay on one line.
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn calls(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match node {
        Node::Function(..) => true,
        Node::Bracket(inner) | Node::Parts(_, inner) => calls(inner),
        _ => false,
    })
}

/// The width of a parameter, or `None` when it is too involved for a shared line.
fn width(parameter: &Node) -> Option<usize> {
    match parameter {
        Node::Function(..) => None,
        Node::Bracket(inner) if calls(inner) => None,
        Node::Bracket(inner) => Some(length(&join(inner, 0))),
        Node::Text(text) | Node::Cell(text, _) | Node::Parts(text, _) => Some(length(text)),
        Node::Operator(operator) => Some(operator.len()),
    }
}

fn on_one_line(parameters: &[Node]) -> bool {
    let limit = if parameters.len() == 1 { SINGLE_LENGTH } else { INLINE_LENGTH };
    let total = parameters.iter().map(width).try_fold(0, |sum, width| Some(sum + width?));
    parameters.len() <= INLINE_PARAMETERS && total.is_some_and(|total| total <= limit)
}

fn show(node: &Node, depth: usize) -> String {
    match node {
        Node::Text(text) => text.clone(),
        Node::Cell(_, shown) => shown.clone(),
        Node::Operator(operator) => (*operator).into(),
        Node::Parts(_, inner) => join(inner, depth),
        Node::Bracket(inner) => bracket(inner, depth),
        Node::Function(name, parameters) => function(name, parameters, depth),
    }
}

fn bracket(inner: &[Node], depth: usize) -> String {
    let content = join(inner, depth);
    if !content.contains('\n') && length(&content) < BRACKET_LENGTH && !calls(inner) {
        return format!("({content})");
    }
    format!("(\n{}{content}\n{})", " ".repeat(INDENT * (depth + 1)), " ".repeat(INDENT * depth))
}

fn function(name: &str, parameters: &[Node], depth: usize) -> String {
    if on_one_line(parameters) {
        let shown: Vec<String> = parameters.iter().map(|parameter| show(parameter, depth)).collect();
        return format!("{name}({})", shown.join("; "));
    }
    let mut out = format!("{name}(\n");
    for (i, parameter) in parameters.iter().enumerate() {
        let last = i + 1 == parameters.len();
        // Four blanks for every level, then two more for every level below the first.
        out.push_str(&" ".repeat(INDENT * (depth + 1) + 2 * depth));
        out.push_str(if last { "└─ " } else { "├─ " });
        out.push_str(&show(parameter, depth + 1));
        out.push_str(if last { ")" } else { ";\n" });
    }
    out
}

/// Puts the parts of an expression side by side, with blanks around the operators.
fn join(nodes: &[Node], depth: usize) -> String {
    let mut out = String::new();
    for (i, node) in nodes.iter().enumerate() {
        let Node::Operator(operator) = node else {
            out.push_str(&show(node, depth));
            continue;
        };
        let before = i.checked_sub(1).and_then(|i| nodes.get(i));
        // A minus that belongs to the number behind it.
        let sign = *operator == "-" && matches!(before, None | Some(Node::Operator(_))) && before != Some(&Node::Operator("&"));
        if !sign {
            out.push(' ');
        }
        out.push_str(operator);
        out.push(' ');
        if matches!(nodes.get(i + 1), Some(Node::Function(_, parameters)) if !on_one_line(parameters)) {
            out.push('\n');
        }
    }
    out
}

fn count(nodes: &[Node], found: &mut Vec<(&'static str, usize)>) {
    for node in nodes {
        match node {
            Node::Function(name, parameters) => {
                match found.iter_mut().find(|entry| entry.0 == *name) {
                    Some(entry) => entry.1 += 1,
                    None => found.push((*name, 1)),
                }
                count(parameters, found);
            }
            Node::Bracket(inner) | Node::Parts(_, inner) => count(inner, found),
            _ => {}
        }
    }
}

impl Formula {
    pub fn read(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (equals, body) = text.strip_prefix('=').map_or((false, text), |body| (true, body));
        let body: Vec<char> = body.trim().chars().collect();
        if body.is_empty() {
            return Err("There is no formula in the text".into());
        }
        if body.len() > MAX_LENGTH {
            return Err("The text is longer than a formula can be".into());
        }
        let mut reader = Reader { text: &body, at: 0, separator: separator(&body)?, depth: 0 };
        let nodes = reader.nodes(false)?;
        if reader.at < body.len() {
            return Err("There is a closing bracket too many".into());
        }
        if let Some(last) = OPERATORS.iter().find(|operator| matches!(nodes.last(), Some(Node::Operator(last)) if last == *operator)) {
            return Err(format!("Something is missing after the last \"{last}\""));
        }
        Ok(Self { equals, nodes })
    }

    pub fn beautiful(&self) -> String {
        format!("{}{}", if self.equals { "=" } else { "" }, join(&self.nodes, 0))
    }

    /// Every known function with how often it occurs, the most frequent first.
    pub fn functions(&self) -> Vec<(&'static str, usize)> {
        let mut found = vec![];
        count(&self.nodes, &mut found);
        found.sort_by(|(a, times), (b, more)| more.cmp(times).then(a.cmp(b)));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beautiful(text: &str) -> String {
        Formula::read(text).unwrap_or_else(|error| panic!("{text}: {error}")).beautiful()
    }

    /// The expected layouts were made by the parser and formatter of the original.
    #[test]
    fn layouts_are_those_of_the_original() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../tests/excel.json")).unwrap();
        assert!(cases.len() > 40);
        for case in cases {
            let formula = Formula::read(case["formula"].as_str().unwrap()).unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(formula.beautiful(), case["beautiful"].as_str().unwrap());
            let functions: Vec<String> = formula.functions().iter().map(|(name, times)| format!("{name} {times}")).collect();
            assert_eq!(serde_json::json!(functions), case["functions"], "{case}");
        }
    }

    /// Here the original changes what the formula means, or refuses it.
    #[test]
    fn texts_and_names_stay_whole() {
        for (text, expected) in [
            ("=IF(A1=\"a, b (c\",1,2)", "=IF(A1 = \"a, b (c\"; 1; 2)"),
            ("=LEFT(\"don't\",3)", "=LEFT(\"don't\"; 3)"),
            ("=\"C:\\\"&A1", "=\"C:\\\" & A1"),
            ("='My-Sheet (1)'!a1+1", "='My-Sheet (1)'!A1 + 1"),
            ("=SUM('A:B'!a1:b2)", "=SUM('A:B'!A1:B2)"),
            ("=SUM({1,2;3,4},A1)", "=SUM({1,2;3,4}; A1)"),
            ("=SUM(Table1[Net-Sales],1)", "=SUM(Table1[Net-Sales]; 1)"),
            ("=IF(A1,,2)", "=IF(A1; ; 2)"),
            ("=1.5E+10*2", "=1.5E+10 * 2"),
            ("=TODAY()-1", "=TODAY() - 1"),
            ("=sum(b1:$b2,c1)", "=SUM(B1:$B2; C1)"),
            ("=LEN(\"\"\"(\")", "=LEN(\"\"\"(\")"),
            ("=MYTOOL()", "=MYTOOL()"),
            ("=ДОХОД+LEN(\"Привет 👋, да\")", "=ДОХОД + LEN(\"Привет 👋, да\")"),
        ] {
            assert_eq!(beautiful(text), expected);
        }
    }

    #[test]
    fn mistakes_are_named() {
        for (text, part) in [
            ("", "no formula"), ("=", "no formula"), ("=SUM(A1", "closing bracket is missing"), ("=(1", "closing bracket is missing"),
            ("=SUM(A1))", "too many"), (")", "too many"), ("=\"abc", "double quotes"), ("='abc", "single quotes"), ("={1", "braces"),
            ("=A1+", "after the last \"+\""), ("=A1<>", "\"<>\""), ("=SUM( )", "SUM needs"), ("=LEN()", "LEN needs"),
        ] {
            let error = Formula::read(text).map(|formula| formula.beautiful()).expect_err(text);
            assert!(error.contains(part), "{text}: {error}");
        }
    }

    #[test]
    fn extreme_formulas_end_at_once() {
        let start = std::time::Instant::now();
        assert!(Formula::read(&"(".repeat(19_000)).is_err());
        assert!(Formula::read(&"IF(".repeat(5000)).is_err());
        assert!(Formula::read(&"1+".repeat(20_000)).is_err());
        assert!(Formula::read(&"{".repeat(19_000)).is_err());
        let deep = format!("={}1{}", "IF(A1;2;".repeat(90), ")".repeat(90));
        assert_eq!(Formula::read(&deep).unwrap().functions(), [("IF", 90)]);
        assert!(beautiful(&deep).lines().count() > 180);
        let brackets = format!("{}1{}", "(".repeat(90), ")".repeat(90));
        assert!(!beautiful(&brackets).is_empty());
        assert!(!beautiful(&"SUM(1)+".repeat(2500).trim_end_matches('+')).is_empty());
        assert!(start.elapsed().as_secs() < 5);
    }
}
