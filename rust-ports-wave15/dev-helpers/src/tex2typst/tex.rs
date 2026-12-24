//! Reads LaTeX math into a tree.

/// Groups within groups. Nobody writes more by hand.
const DEEPEST: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub enum Tex {
    /// One character that stands for itself.
    Char(char),
    /// `\name` with what it was given.
    Command { name: String, option: Option<Vec<Tex>>, args: Vec<Vec<Tex>> },
    /// Text such as `\text{…}` or the name of a colour.
    Text(String),
    Group(Vec<Tex>),
    Script { base: Vec<Tex>, primes: usize, sub: Option<Vec<Tex>>, sup: Option<Vec<Tex>> },
    /// `\left( … \right)`. An empty delimiter is `.`.
    Fence { left: String, right: String, body: Vec<Tex> },
    /// `lines` counts the rows above each `\hline`.
    Table { name: String, columns: String, rows: Vec<Vec<Vec<Tex>>>, lines: Vec<usize> },
    /// `&` and `\\`.
    Cell,
    Break,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Char(char),
    Command(String),
    Space,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut found = vec![];
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '\\' => {
                let mut name = String::new();
                while let Some(letter) = rest.next_if(char::is_ascii_alphabetic) {
                    name.push(letter);
                }
                if name.is_empty() {
                    let sign = rest.next().unwrap_or(' ');
                    name.push(if sign.is_whitespace() { ' ' } else { sign });
                }
                found.push(Token::Command(name));
            }
            '%' => while rest.next_if(|c| *c != '\n').is_some() {},
            c if c.is_whitespace() => {
                if found.last() != Some(&Token::Space) {
                    found.push(Token::Space);
                }
            }
            c => found.push(Token::Char(c)),
        }
    }
    found
}

/// How many arguments in braces a command takes.
fn arguments(name: &str) -> usize {
    match name {
        "frac" | "dfrac" | "tfrac" | "cfrac" | "binom" | "dbinom" | "tbinom" | "overset" | "underset" | "stackrel" => 2,
        "pmod" | "pod" | "not" | "phantom" | "hphantom" | "vphantom" | "boxed" | "fbox" | "xrightarrow" | "xleftarrow" | "substack"
        | "mathbf" | "mathop" | "mathbin" | "mathrel" | "mathord" | "mathopen" | "mathclose" | "mathpunct" | "ensuremath"
        | "smash" | "set" | "abs" | "norm" => 1,
        _ if super::names::typst_function(name).is_some() => 1,
        _ => 0,
    }
}

/// Commands whose argument is text, not math.
fn takes_text(name: &str) -> bool {
    matches!(
        name,
        "text" | "textrm" | "textnormal" | "textup" | "textbf" | "textit" | "textsf" | "texttt" | "mbox" | "hbox" | "operatorname"
            | "hspace" | "mspace" | "hskip" | "label" | "tag" | "color" | "textcolor" | "colorbox"
    )
}

struct Reader {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

/// Where a run of math ends.
#[derive(Clone, Copy, PartialEq)]
enum End {
    Input,
    Brace,
    Bracket,
    Right,
    Environment,
}

impl Reader {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }

    fn spaces(&mut self) {
        while self.peek() == Some(&Token::Space) {
            self.at += 1;
        }
    }

    fn take(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        self.at += usize::from(found);
        found
    }

    /// Reads until `end`, and past it.
    fn run(&mut self, end: End) -> Result<Vec<Tex>, String> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err("The formula is nested too deeply".into());
        }
        let mut nodes: Vec<Tex> = vec![];
        loop {
            self.spaces();
            let Some(token) = self.peek().cloned() else {
                return match end {
                    End::Input => Ok(self.close(nodes)),
                    End::Brace => Err("A \u{201c}{\u{201d} is not closed".into()),
                    End::Bracket => Err("A \u{201c}[\u{201d} is not closed".into()),
                    End::Right => Err("\\left has no matching \\right".into()),
                    End::Environment => Err("\\begin has no matching \\end".into()),
                };
            };
            match token {
                Token::Char('}') if end == End::Brace => {
                    self.at += 1;
                    return Ok(self.close(nodes));
                }
                Token::Char('}') => return Err("There is a \u{201c}}\u{201d} too many".into()),
                Token::Char(']') if end == End::Bracket => {
                    self.at += 1;
                    return Ok(self.close(nodes));
                }
                Token::Command(name) if name == "right" => {
                    if end != End::Right {
                        return Err("\\right has no matching \\left".into());
                    }
                    self.at += 1;
                    return Ok(self.close(nodes));
                }
                Token::Command(name) if name == "end" => {
                    if end != End::Environment {
                        return Err("\\end has no matching \\begin".into());
                    }
                    self.at += 1;
                    return Ok(self.close(nodes));
                }
                Token::Command(name) if matches!(name.as_str(), "over" | "atop" | "choose") => {
                    self.at += 1;
                    let top = std::mem::take(&mut nodes);
                    let bottom = self.run(end)?;
                    let name = if name == "over" { "frac" } else { "binom" };
                    self.depth -= 1;
                    return Ok(vec![Tex::Command { name: name.into(), option: None, args: vec![top, bottom] }]);
                }
                Token::Char(c @ ('_' | '^' | '\'')) => {
                    self.at += 1;
                    self.script(c, &mut nodes)?;
                }
                _ => {
                    let node = self.one()?;
                    nodes.extend(node);
                }
            }
        }
    }

    fn close(&mut self, nodes: Vec<Tex>) -> Vec<Tex> {
        self.depth -= 1;
        nodes
    }

    fn script(&mut self, mark: char, nodes: &mut Vec<Tex>) -> Result<(), String> {
        let value = if mark == '\'' { None } else { Some(self.argument()?) };
        if !matches!(nodes.last(), Some(Tex::Script { .. })) {
            let base = match nodes.last() {
                None | Some(Tex::Cell | Tex::Break) => vec![],
                Some(_) => nodes.pop().into_iter().collect(),
            };
            nodes.push(Tex::Script { base, primes: 0, sub: None, sup: None });
        }
        let Some(Tex::Script { primes, sub, sup, .. }) = nodes.last_mut() else { return Ok(()) };
        let place = match mark {
            '\'' => {
                *primes += 1;
                return Ok(());
            }
            '_' => sub,
            _ => sup,
        };
        if place.is_some() {
            return Err(format!("There are two \u{201c}{mark}\u{201d} in a row. Use braces to say which belongs where."));
        }
        *place = value;
        Ok(())
    }

    /// What a command or `^` applies to: a group, or the next thing.
    fn argument(&mut self) -> Result<Vec<Tex>, String> {
        self.spaces();
        if self.take(&Token::Char('{')) {
            return self.run(End::Brace);
        }
        match self.peek() {
            None | Some(Token::Char('}' | '&')) => Err("Something is missing after a command, \u{201c}_\u{201d} or \u{201c}^\u{201d}".into()),
            Some(Token::Command(c)) if matches!(c.as_str(), "right" | "end" | "\\") => Err("Something is missing at the end of a part".into()),
            Some(_) => {
                self.depth += 1;
                let node = if self.depth > DEEPEST { Err("The formula is nested too deeply".into()) } else { self.one() };
                self.depth -= 1;
                node
            }
        }
    }

    /// `{…}` as it is written.
    fn raw(&mut self) -> Result<String, String> {
        self.spaces();
        if !self.take(&Token::Char('{')) {
            return Ok(match self.next() {
                Some(Token::Char(c)) => c.to_string(),
                Some(Token::Command(name)) => format!("\\{name}"),
                _ => String::new(),
            });
        }
        let mut text = String::new();
        let mut open = 0;
        while let Some(token) = self.next() {
            match token {
                Token::Char('}') if open == 0 => return Ok(text),
                Token::Char(c) => {
                    open += i32::from(c == '{') - i32::from(c == '}');
                    if !matches!(c, '{' | '}') {
                        text.push(if c == '~' { ' ' } else { c });
                    }
                }
                Token::Space => text.push(' '),
                Token::Command(name) => match name.as_str() {
                    " " | "%" | "$" | "&" | "#" | "_" | "{" | "}" => text.push_str(&name),
                    _ => {
                        text.push('\\');
                        text.push_str(&name);
                    }
                },
            }
        }
        Err("A \u{201c}{\u{201d} is not closed".into())
    }

    fn option(&mut self) -> Result<Option<Vec<Tex>>, String> {
        self.spaces();
        if self.take(&Token::Char('[')) { self.run(End::Bracket).map(Some) } else { Ok(None) }
    }

    fn delimiter(&mut self) -> Result<String, String> {
        self.spaces();
        match self.next() {
            Some(Token::Char(c)) => Ok(match c {
                '<' => "langle".into(),
                '>' => "rangle".into(),
                c => c.to_string(),
            }),
            Some(Token::Command(name)) => Ok(if name == "|" { "Vert".into() } else { name }),
            _ => Err("A delimiter is missing after \\left, \\right or \\middle".into()),
        }
    }

    /// One thing with all of its arguments. Usually this is one node.
    fn one(&mut self) -> Result<Vec<Tex>, String> {
        let Some(token) = self.next() else { return Ok(vec![]) };
        let name = match token {
            Token::Space => return Ok(vec![]),
            Token::Char('{') => return Ok(vec![Tex::Group(self.run(End::Brace)?)]),
            Token::Char('&') => return Ok(vec![Tex::Cell]),
            Token::Char('$') => return Ok(vec![]),
            Token::Char(c) => return Ok(vec![Tex::Char(c)]),
            Token::Command(name) => name,
        };
        let plain = |name: &str, args: Vec<Vec<Tex>>| vec![Tex::Command { name: name.into(), option: None, args }];
        Ok(match name.as_str() {
            "\\" | "cr" | "newline" => {
                self.take(&Token::Char('*'));
                // The extra space of `\\[2pt]`.
                if self.peek() == Some(&Token::Char('[')) {
                    self.at += 1;
                    while self.next().is_some_and(|t| t != Token::Char(']')) {}
                }
                vec![Tex::Break]
            }
            "left" => {
                let left = self.delimiter()?;
                let body = self.run(End::Right)?;
                vec![Tex::Fence { left, right: self.delimiter()?, body }]
            }
            "middle" => plain("middle", vec![vec![Tex::Text(self.delimiter()?)]]),
            "begin" => vec![self.table()?],
            "sqrt" => {
                let option = self.option()?;
                vec![Tex::Command { name, option, args: vec![self.argument()?] }]
            }
            "xrightarrow" | "xleftarrow" | "smash" => {
                let option = self.option()?;
                vec![Tex::Command { name, option, args: vec![self.argument()?] }]
            }
            // The rest of the group is set in another style or colour.
            "color" => plain("color", vec![vec![Tex::Text(self.raw()?)]]),
            "textcolor" => {
                let colour = self.raw()?;
                plain("textcolor", vec![vec![Tex::Text(colour)], self.argument()?])
            }
            "operatorname" => {
                let star = self.take(&Token::Char('*'));
                plain(if star { "operatorname*" } else { "operatorname" }, vec![vec![Tex::Text(self.raw()?)]])
            }
            "hskip" | "kern" | "mkern" => {
                let mut length = String::new();
                let mut letters = 0;
                self.spaces();
                while let Some(Token::Char(c)) = self.peek() {
                    let letter = c.is_ascii_alphabetic();
                    if letters == 2 || !(letter || (letters == 0 && (c.is_ascii_digit() || "-.".contains(*c)))) {
                        break;
                    }
                    letters += usize::from(letter);
                    length.push(*c);
                    self.at += 1;
                }
                plain("hspace", vec![vec![Tex::Text(length)]])
            }
            "tag" | "hspace" => {
                self.take(&Token::Char('*'));
                plain(&name, vec![vec![Tex::Text(self.raw()?)]])
            }
            _ if takes_text(&name) => plain(&name, vec![vec![Tex::Text(self.raw()?)]]),
            _ => {
                let mut args = vec![];
                for _ in 0..arguments(&name) {
                    args.push(self.argument()?);
                }
                plain(&name, args)
            }
        })
    }

    fn table(&mut self) -> Result<Tex, String> {
        let name = self.raw()?.trim().to_owned();
        let columns = if matches!(name.trim_end_matches('*'), "array" | "tabular" | "alignat" | "alignedat" | "subarray") {
            self.raw()?
        } else {
            // `[t]` and the like place the block on the page.
            if self.peek() == Some(&Token::Char('[')) && !name.contains("matrix") && !name.contains("cases") {
                while self.next().is_some_and(|t| t != Token::Char(']')) {}
            }
            String::new()
        };
        let body = self.run(End::Environment)?;
        let closed = self.raw()?;
        if closed.trim() != name {
            return Err(format!("\\begin{{{name}}} is closed by \\end{{{}}}", closed.trim()));
        }
        let mut rows: Vec<Vec<Vec<Tex>>> = vec![vec![vec![]]];
        let mut lines = vec![];
        for node in body {
            match node {
                Tex::Break => rows.push(vec![vec![]]),
                Tex::Command { name, .. } if matches!(name.as_str(), "hline" | "toprule" | "midrule" | "bottomrule") => lines.push(rows.len() - 1),
                Tex::Command { name, .. } if matches!(name.as_str(), "nonumber" | "notag") => {}
                node => {
                    let Some(row) = rows.last_mut() else { continue };
                    match (node, row.last_mut()) {
                        (Tex::Cell, _) => row.push(vec![]),
                        (node, Some(cell)) => cell.push(node),
                        _ => {}
                    }
                }
            }
        }
        // `\\` after the last row does not start another one.
        if rows.len() > 1 && rows.last().is_some_and(|row| row.iter().all(Vec::is_empty)) {
            rows.pop();
        }
        // Only lines between rows; `\hline\hline` is one.
        lines.retain(|line| (1..rows.len()).contains(line));
        lines.dedup();
        Ok(Tex::Table { name, columns, rows, lines })
    }
}

pub fn read(text: &str) -> Result<Vec<Tex>, String> {
    let mut reader = Reader { tokens: tokens(text), at: 0, depth: 0 };
    // `\limits` only says where scripts go; the writer decides that by itself.
    reader.tokens.retain(|t| !matches!(t, Token::Command(c) if matches!(c.as_str(), "limits" | "nolimits" | "displaylimits" | "relax")));
    reader.run(End::Input)
}
