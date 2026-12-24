//! Lays SQL tokens out: each clause on its own line, its content indented below it.
use super::tokens::{Kind, Lexer, Token};
use std::{collections::HashSet, sync::OnceLock};

const DEEPEST: usize = 200;
/// The longest list in brackets that stays on one line.
const SHORT: usize = 50;

const RESERVED: &str = "\
ADD AFTER ALL ALTER ALWAYS ANALYZE AND ANTI ANY APPLY AS ASC ASOF AUTO_INCREMENT BEFORE BEGIN BETWEEN BY CASCADE CASE CHECK \
CLUSTER COLLATE COLUMN COMMENT COMMIT CONFLICT CONNECT CONSTRAINT CREATE CROSS CURRENT DATABASE DECLARE DEFAULT DELETE DESC \
DESCRIBE DISTINCT DISTRIBUTE DO DROP DUPLICATE EACH ELSE ELSEIF ELSIF END ESCAPE EXCEPT EXCLUDE EXEC EXECUTE EXISTS EXPLAIN \
FALSE FETCH FILTER FIRST FOLLOWING FOR FOREIGN FROM FULL FUNCTION GENERATED GLOBAL GO GRANT GROUP HAVING IF IGNORE ILIKE IN \
INDEX INNER INSERT INTERSECT INTERVAL INTO IS ISNULL JOIN KEY LAST LATERAL LEFT LIKE LIMIT LOOP MATCHED MATERIALIZED MERGE \
MINUS MODIFY NATURAL NEXT NO NOCYCLE NOT NOTHING NOTNULL NULL NULLS OF OFFSET ON ONLY OR ORDER OUTER OVER OVERWRITE PARTITION \
PRECEDING PREWHERE PRIMARY PRIOR PROCEDURE QUALIFY RANGE RECURSIVE REFERENCES REGEXP RENAME REPLACE RETURNING RETURNS REVOKE \
RIGHT RLIKE ROLLBACK ROWS SELECT SEMI SET SIBLINGS SIMILAR SORT START STRAIGHT_JOIN TABLE TEMP TEMPORARY THEN TIES TO TOP \
TRIGGER TRUE TRUNCATE UNBOUNDED UNION UNIQUE UPDATE USING VALUES VIEW WHEN WHERE WHILE WINDOW WITH WITHIN WITHOUT XOR";
/// Reserved words that are functions when a bracket touches them.
const FUNCTIONS: &[&str] = &["LEFT", "RIGHT", "REPLACE", "INSERT", "TRUNCATE", "IF", "VALUES", "DATABASE", "ANY", "ALL", "FIRST", "LAST"];
const JOINS: &[&str] = &["NATURAL", "LEFT", "RIGHT", "FULL", "INNER", "OUTER", "CROSS", "SEMI", "ANTI", "ASOF", "GLOBAL", "ANY", "ALL", "POSITIONAL"];
/// Statements that stay on one line.
const PLAIN: &[&str] = &["GRANT", "REVOKE", "DENY", "COMMENT", "FETCH", "OPEN", "CLOSE", "DEALLOCATE", "SHOW", "DESCRIBE", "USE", "CALL", "COPY"];

/// Longer phrases come before their beginnings.
const CLAUSES: &[&str] = &[
    "SELECT DISTINCT", "SELECT ALL", "SELECT", "WITH RECURSIVE", "WITH", "FROM", "WHERE", "PREWHERE", "GROUP BY", "HAVING",
    "ORDER SIBLINGS BY", "ORDER BY", "WINDOW", "QUALIFY", "LIMIT", "OFFSET", "FETCH FIRST", "FETCH NEXT", "SET", "VALUES",
    "RETURNING", "PARTITION BY", "CLUSTER BY", "DISTRIBUTE BY", "SORT BY", "INSERT INTO", "INSERT IGNORE INTO",
    "INSERT OVERWRITE TABLE", "INSERT OVERWRITE INTO", "INSERT OVERWRITE", "INSERT OR REPLACE INTO", "INSERT OR IGNORE INTO",
    "REPLACE INTO", "INTO", "ON DUPLICATE KEY UPDATE", "CONNECT BY NOCYCLE", "CONNECT BY", "START WITH",
];
const LINES: &[&str] = &[
    "UPDATE", "DELETE FROM", "DELETE", "INSERT", "CREATE", "ALTER", "DROP", "TRUNCATE", "MERGE", "ON CONFLICT",
    "FOR UPDATE", "FOR SHARE", "FOR NO KEY UPDATE", "EXPLAIN", "DECLARE", "GO", "BEGIN", "END", "USING", "WHEN", "ADD", "RENAME", "MODIFY",
];

pub fn reserved(key: &str) -> bool {
    static WORDS: OnceLock<HashSet<&str>> = OnceLock::new();
    WORDS.get_or_init(|| RESERVED.split_whitespace().collect()).contains(key)
}

enum Node {
    One(Token),
    Group { open: Token, inside: Vec<Node>, close: Token },
    /// From `case` to `end`.
    Case(Vec<Node>),
}

impl Node {
    fn first(&self) -> &Token {
        match self {
            Node::One(token) | Node::Group { open: token, .. } => token,
            Node::Case(inside) => inside[0].first(),
        }
    }
}

fn token(nodes: &[Node], at: usize) -> Option<&Token> {
    match nodes.get(at)? {
        Node::One(token) => Some(token),
        _ => None,
    }
}

fn key(nodes: &[Node], at: usize) -> &str {
    token(nodes, at).map_or("", |token| &token.key)
}

fn before(at: usize, nodes: &[Node]) -> &str {
    at.checked_sub(1).map_or("", |at| key(nodes, at))
}

fn tree(tokens: Vec<Token>) -> Result<Vec<Node>, String> {
    // Open brackets and cases with their content; the first entry is the whole text.
    let mut open: Vec<(Option<Token>, Vec<Node>)> = vec![(None, vec![])];
    // A `case` without an `end` is only a word.
    fn give_up(open: &mut Vec<(Option<Token>, Vec<Node>)>) {
        while open.len() > 1 && open.last().is_some_and(|(token, _)| token.is_none()) {
            let inside = open.pop().map(|(_, inside)| inside).unwrap_or_default();
            if let Some((_, outer)) = open.last_mut() {
                outer.extend(inside);
            }
        }
    }
    for token in tokens {
        if open.len() > DEEPEST {
            return Err("This SQL has too many brackets inside each other".into());
        }
        let last = open.last().and_then(|(_, inside)| inside.last());
        let last = last.map(Node::first).map_or((Kind::Semi, ""), |last| (last.kind, last.key.as_str()));
        let named = last.0 == Kind::Dot || last.1 == "AS";
        let in_case = open.len() > 1 && open.last().is_some_and(|(token, _)| token.is_none());
        match token.kind {
            Kind::Open => open.push((Some(token), vec![])),
            Kind::Close => {
                give_up(&mut open);
                let wanted = match token.text.as_str() {
                    ")" => "(",
                    "]" => "[",
                    "}" => "{",
                    _ => "<",
                };
                match open.pop() {
                    Some((Some(start), inside)) if start.text == wanted => {
                        if let Some((_, outer)) = open.last_mut() {
                            outer.push(Node::Group { open: start, inside, close: token });
                        }
                    }
                    _ => return Err(format!("The bracket {} on line {} has no beginning", token.text, token.at)),
                }
            }
            _ if token.key == "CASE" && !named && last.1 != "END" => open.push((None, vec![Node::One(token)])),
            _ => {
                let ends = in_case && token.key == "END" && !named;
                if let Some((_, inside)) = open.last_mut() {
                    inside.push(Node::One(token));
                }
                if ends {
                    let inside = open.pop().map(|(_, inside)| inside).unwrap_or_default();
                    if let Some((_, outer)) = open.last_mut() {
                        outer.push(Node::Case(inside));
                    }
                }
            }
        }
    }
    give_up(&mut open);
    match open.pop() {
        Some((Some(start), _)) => Err(format!("The bracket {} on line {} is not closed", start.text, start.at)),
        whole => Ok(whole.map(|(_, nodes)| nodes).unwrap_or_default()),
    }
}

/// The nodes hold a query of their own.
fn is_query(nodes: &[Node]) -> bool {
    let Some(at) = nodes.iter().position(|node| !node.first().comment()) else { return false };
    if let Node::Group { open, inside, .. } = &nodes[at] {
        return open.text == "(" && is_query(inside);
    }
    match key(nodes, at) {
        "SELECT" | "WITH" => nodes.len() > at + 1,
        "VALUES" => matches!(nodes.get(at + 1), Some(Node::Group { .. })),
        "FROM" => (at..nodes.len()).any(|at| key(nodes, at) == "SELECT"),
        "INSERT" | "UPDATE" | "DELETE" => nodes.len() > at + 2,
        _ => false,
    }
}

/// The nodes fit on one line; `room` is what is left of it.
fn fits(nodes: &[Node], room: &mut usize) -> bool {
    let mut between = false;
    nodes.iter().all(|node| {
        let token = node.first();
        let logic = matches!(token.key.as_str(), "AND" | "OR" | "XOR") && !std::mem::take(&mut between);
        between = between || token.key == "BETWEEN";
        let size = token.text.chars().count() + usize::from(!matches!(token.kind, Kind::Comma | Kind::Dot | Kind::Open));
        let ok = !logic && token.kind != Kind::LineComment && !token.text.contains('\n') && size <= *room;
        *room = room.saturating_sub(size);
        ok && match node {
            Node::One(_) => true,
            Node::Case(_) => false,
            Node::Group { inside, .. } => !is_query(inside) && fits(inside, room),
        }
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Clause,
    Line,
    Join,
    Set,
}

/// What a clause depends on besides its own words.
struct Scope<'t> {
    query: bool,
    /// The first word of the statement.
    head: &'t str,
    first: usize,
    updating: bool,
    tsql: bool,
}

fn phrase(nodes: &[Node], at: usize, words: &str) -> Option<usize> {
    let mut length = 0;
    for word in words.split(' ') {
        if key(nodes, at + length) != word {
            return None;
        }
        length += 1;
    }
    Some(length)
}

impl Scope<'_> {
    /// The length and class of the phrase at `at`, if a new line begins there.
    fn class(&self, nodes: &[Node], at: usize) -> Option<(usize, Class)> {
        let word = token(nodes, at).filter(|token| token.kind == Kind::Word && reserved(&token.key))?;
        let kind = |at: Option<usize>| at.and_then(|at| nodes.get(at)).map(|node| node.first().kind);
        if kind(at.checked_sub(1)) == Some(Kind::Dot) || kind(Some(at + 1)) == Some(Kind::Dot) {
            return None;
        }
        if !self.query {
            let frame = matches!(word.key.as_str(), "ROWS" | "RANGE") && matches!(key(nodes, at + 1), "BETWEEN" | "UNBOUNDED" | "CURRENT");
            if frame {
                return Some((1, Class::Line));
            }
            return ["PARTITION BY", "ORDER BY"].iter().find_map(|words| Some((phrase(nodes, at, words)?, Class::Clause)));
        }
        let alias = before(at, nodes) == "AS" && !matches!(word.key.as_str(), "SELECT" | "WITH" | "BEGIN" | "VALUES" | "INSERT" | "UPDATE" | "DELETE");
        if PLAIN.contains(&self.head) || alias {
            return None;
        }
        if let Some(length) = join(nodes, at) {
            return Some((length, Class::Join));
        }
        if matches!(word.key.as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS") {
            let length = 1 + usize::from(matches!(key(nodes, at + 1), "ALL" | "DISTINCT"));
            let query = match nodes.get(at + length) {
                Some(Node::Group { inside, .. }) => is_query(inside),
                Some(Node::One(next)) => next.comment() || matches!(next.key.as_str(), "SELECT" | "WITH" | "VALUES" | "FROM" | "TABLE"),
                _ => false,
            };
            return query.then_some((length, Class::Set));
        }
        let find = |list: &[&str], class| {
            let found = list.iter().find_map(|words| Some((phrase(nodes, at, words)?, *words)))?;
            self.allowed(nodes, at, found.0, found.1).then_some((found.0, class))
        };
        find(CLAUSES, Class::Clause).or_else(|| find(LINES, Class::Line))
    }

    /// Many of these words also have other meanings.
    fn allowed(&self, nodes: &[Node], at: usize, length: usize, words: &str) -> bool {
        let start = at == self.first;
        let begins = start || nodes[at].first().line || matches!(before(at, nodes), "AS" | "BEGIN");
        let previous = at.checked_sub(1).map(|at| nodes[at].first());
        let next = nodes.get(at + length).map(Node::first);
        let next_key = key(nodes, at + length);
        let is_op = |token: &Token| token.kind == Kind::Op && !matches!(token.text.as_str(), "*" | "-" | "+" | "@" | ":");
        let column = previous.is_some_and(|token| token.kind == Kind::Comma || is_op(token))
            || next.is_none_or(|token| matches!(token.kind, Kind::Comma | Kind::Semi) || is_op(token));
        match words {
            "WITH" | "WITH RECURSIVE" => {
                let name = at + length;
                let columns = usize::from(matches!(nodes.get(name + 1), Some(Node::Group { .. })));
                token(nodes, name).is_some() && key(nodes, name + 1 + columns) == "AS"
            }
            "FROM" => !(before(at, nodes) == "DISTINCT" && at > 1 && matches!(before(at - 1, nodes), "IS" | "NOT")),
            "SET" => !column && !start && (self.updating || matches!(self.head, "UPDATE" | "MERGE" | "INSERT" | "REPLACE")),
            "INTO" => !column && matches!(self.head, "SELECT" | "WITH"),
            "OFFSET" => !column && next.is_some_and(|token| token.kind != Kind::Open),
            "WINDOW" => key(nodes, at + 2) == "AS",
            "LIMIT" | "QUALIFY" | "VALUES" | "RETURNING" | "PREWHERE" => !column,
            "START WITH" | "CONNECT BY" | "CONNECT BY NOCYCLE" => !matches!(self.head, "CREATE" | "ALTER"),
            "UPDATE" => {
                let other = ["OR", "AFTER", "BEFORE", "ON", "OF", "FOR", "DO", "KEY", "THEN"];
                !other.contains(&before(at, nodes)) && previous.is_none_or(|token| token.kind != Kind::Comma)
            }
            "DELETE" | "INSERT" => start,
            "GO" => self.tsql && begins,
            "BEGIN" | "END" | "CREATE" | "TRUNCATE" | "EXPLAIN" | "DECLARE" | "MERGE" => begins,
            "USING" | "WHEN" => self.head == "MERGE",
            "ALTER" | "DROP" | "ADD" | "RENAME" | "MODIFY" => {
                let table = self.head == "ALTER" && key(nodes, self.first + 1) == "TABLE" && at > self.first + 2;
                start || (table && !matches!(next_key, "NOT" | "DEFAULT" | "IDENTITY"))
            }
            _ => true,
        }
    }
}

fn join(nodes: &[Node], at: usize) -> Option<usize> {
    let extra = (0..5).take_while(|more| JOINS.contains(&key(nodes, at + more))).count();
    match key(nodes, at + extra) {
        "JOIN" | "STRAIGHT_JOIN" => Some(extra + 1),
        "APPLY" if extra > 0 => Some(extra + 1),
        _ => phrase(nodes, at, "LATERAL VIEW OUTER").or_else(|| phrase(nodes, at, "LATERAL VIEW")),
    }
}

struct Printer<'t> {
    out: String,
    unit: &'t str,
    case: &'t str,
    tsql: bool,
    indent: usize,
    /// Line breaks to write before the next token, and the indent after them.
    pending: Option<(usize, usize)>,
    /// A line comment is open, so the line break cannot be dropped.
    must: bool,
    /// No space before the next token.
    tight: bool,
    /// Inside a list that stays on one line.
    flat: usize,
    previous: Option<&'t Token>,
    previous_reserved: bool,
}

impl<'t> Printer<'t> {
    fn put(&mut self, text: &str, glue: bool) {
        if let Some((lines, indent)) = self.pending.take() {
            if !self.out.is_empty() {
                self.out.push_str(&"\n".repeat(lines));
                self.out.push_str(&self.unit.repeat(indent));
            }
        } else if !glue && !self.tight && !self.out.is_empty() {
            self.out.push(' ');
        }
        self.out.push_str(text);
        self.tight = false;
        self.must = false;
    }

    /// Writes a sign that belongs to what stands before it.
    fn put_tight(&mut self, text: &str) {
        if !self.must {
            self.pending = None;
        }
        self.put(text, true);
    }

    fn newline(&mut self) {
        if self.flat == 0 {
            let lines = self.pending.map_or(1, |(lines, _)| lines);
            self.pending = Some((lines, self.indent));
        }
    }

    fn comment(&mut self, token: &Token, next: Option<&Token>) {
        let ends_line = token.kind == Kind::LineComment;
        self.tight = false;
        if token.line {
            self.newline();
            self.put(&token.text, false);
            if next.is_some_and(|next| next.line) {
                self.newline();
            }
        } else if ends_line || next.is_none_or(|next| next.line) {
            // It speaks about what stands before it on the line.
            let held = if self.must { None } else { self.pending.take() };
            self.put(&token.text, false);
            self.pending = held;
        } else {
            self.put(&token.text, false);
        }
        if ends_line {
            self.pending = self.pending.or(Some((1, self.indent)));
            self.must = true;
        }
    }

    fn is_reserved(&self, token: &Token, next: Option<&Token>) -> bool {
        let dot = |token: Option<&Token>| token.is_some_and(|token| token.kind == Kind::Dot);
        let called = next.is_some_and(|next| next.text == "(" && !next.gap) && FUNCTIONS.contains(&token.key.as_str());
        let alias = self.previous.is_some_and(|previous| previous.key == "AS")
            && !matches!(token.key.as_str(), "SELECT" | "WITH" | "NOT" | "MATERIALIZED" | "BEGIN");
        reserved(&token.key) && !dot(self.previous) && !dot(next) && !called && !alias
    }

    fn one(&mut self, token: &'t Token, next: Option<&Token>) {
        use Kind::{Close, Number, Op, Quoted, Word};
        if token.comment() {
            return self.comment(token, next);
        }
        let reserved = self.is_reserved(token, next);
        let previous = self.previous.map(|token| token.kind);
        let value_word = |token: &Token| matches!(token.key.as_str(), "NULL" | "TRUE" | "FALSE" | "END");
        let after_value = match previous {
            Some(Word) => !self.previous_reserved || self.previous.is_some_and(value_word),
            Some(Quoted | Number | Close) => true,
            _ => false,
        };
        let touches_next = next.is_some_and(|next| !next.gap);
        let mut tight = false;
        match token.kind {
            Kind::Comma | Kind::Semi => self.put_tight(&token.text),
            Kind::Dot => {
                self.put(&token.text, !(token.gap && previous == Some(Number)));
                tight = true;
            }
            Op => {
                let sign = token.text.as_str();
                let keeps = matches!(sign, ":" | "@" | ".." | "\\");
                let prefix = matches!(sign, "-" | "+" | "~" | "!" | "@") && !after_value && next.is_some_and(|next| next.kind != Op && !next.comment());
                let glue = sign == "::" || (keeps && !token.gap) || (previous == Some(Op) && !token.gap && !prefix);
                self.put(sign, glue);
                tight = sign == "::" || prefix || (keeps && touches_next);
            }
            _ => {
                let glue = !token.gap && !reserved && !self.previous_reserved && matches!(previous, Some(Word | Quoted | Number));
                match self.case {
                    "upper" if reserved => self.put(&token.key, glue),
                    "lower" if reserved => self.put(&token.key.to_ascii_lowercase(), glue),
                    _ => self.put(&token.text, glue),
                }
            }
        }
        self.tight = tight;
        self.previous = Some(token);
        self.previous_reserved = reserved;
    }

    /// `columns` is the list of a new table.
    fn group(&mut self, node: &'t Node, columns: bool) {
        let Node::Group { open, inside, close } = node else { return };
        let glue = match open.text.as_str() {
            "<" => true,
            "(" if columns => false,
            _ => !open.gap && !self.previous_reserved && self.previous.is_some_and(|previous| !matches!(previous.kind, Kind::Op | Kind::Comma)),
        };
        self.put(&open.text, glue);
        self.previous = Some(open);
        self.previous_reserved = false;
        let query = is_query(inside);
        let comma = inside.iter().any(|node| node.first().kind == Kind::Comma);
        let comment = inside.iter().any(|node| node.first().comment());
        let short = !query && !(columns && comma) && fits(inside, &mut SHORT.clone());
        if short || (open.text == "<" && !comment) {
            self.tight = true;
            self.flat += 1;
            self.body(inside, false);
            self.flat -= 1;
            self.put_tight(&close.text);
        } else {
            self.indent += 1;
            self.newline();
            self.body(inside, query);
            self.indent -= 1;
            self.newline();
            self.put(&close.text, false);
        }
        self.previous = Some(close);
        self.previous_reserved = false;
    }

    fn case(&mut self, inside: &'t [Node]) {
        let base = self.indent;
        for (at, node) in inside.iter().enumerate() {
            if at + 1 == inside.len() {
                self.indent = base;
                self.newline();
            } else if at > 0 && matches!(key(inside, at), "WHEN" | "ELSE") {
                self.indent = base + 1;
                self.newline();
            }
            self.node(node, inside.get(at + 1).map(Node::first));
        }
    }

    fn node(&mut self, node: &'t Node, next: Option<&Token>) {
        match node {
            Node::One(token) => self.one(token, next),
            Node::Group { .. } => self.group(node, false),
            Node::Case(inside) => self.case(inside),
        }
    }

    /// A statement, a query in brackets or a list in brackets.
    fn body(&mut self, nodes: &'t [Node], query: bool) {
        let base = self.indent;
        let first = nodes.iter().position(|node| !node.first().comment()).unwrap_or(0);
        let mut scope = Scope { query, head: key(nodes, first), first, updating: false, tsql: self.tsql };
        let table = |words: &[&str]| scope.query && (first + 1..first + 4).any(|at| key(nodes, at) == "TABLE") && words.contains(&scope.head);
        let (mut creates, alters) = (table(&["CREATE"]), table(&["ALTER"]));
        let (mut commas, mut logic, mut between) = (!query, !query, false);
        let mut at = 0;
        while at < nodes.len() {
            let next = nodes.get(at + 1).map(Node::first);
            if let Some((length, class)) = scope.class(nodes, at) {
                let word = key(nodes, at);
                if class != Class::Join {
                    self.indent = base;
                    logic = class == Class::Clause;
                    commas = class == Class::Clause && word != "LIMIT";
                }
                logic |= class == Class::Join;
                scope.updating |= word == "UPDATE";
                self.newline();
                for at in at..at + length {
                    self.node(&nodes[at], nodes.get(at + 1).map(Node::first));
                }
                if class == Class::Clause {
                    self.indent = base + 1;
                }
                if matches!(class, Class::Clause | Class::Set) || matches!(word, "GO" | "BEGIN") {
                    self.newline();
                }
                at += length;
                continue;
            }
            let word = key(nodes, at);
            if matches!(word, "AND" | "OR" | "XOR") {
                let range = word == "AND" && std::mem::take(&mut between);
                if logic && !range {
                    self.newline();
                }
            }
            between |= word == "BETWEEN";
            match &nodes[at] {
                node @ Node::Group { open, .. } => {
                    let columns = open.text == "(" && std::mem::take(&mut creates);
                    self.group(node, columns);
                }
                node => self.node(node, next),
            }
            if nodes[at].first().kind == Kind::Comma && (commas || alters) {
                self.newline();
            }
            at += 1;
        }
        self.indent = base;
    }
}

/// The same tokens in the same order; only the case of reserved words may differ.
fn same(one: &[Token], other: &[Token]) -> bool {
    let equal = |(one, other): (&Token, &Token)| {
        one.kind == other.kind && (one.text == other.text || (reserved(&one.key) && one.key == other.key))
    };
    one.len() == other.len() && one.iter().zip(other).all(equal)
}

pub fn format(text: &str, dialect: &str, unit: &str, case: &str) -> Result<String, String> {
    let tokens = Lexer::new(dialect).run(text)?;
    let nodes = tree(tokens.clone())?;
    let mut printer = Printer {
        out: String::with_capacity(text.len() * 2),
        unit,
        case,
        tsql: dialect == "transactsql",
        indent: 0,
        pending: None,
        must: false,
        tight: false,
        flat: 0,
        previous: None,
        previous_reserved: false,
    };
    let is_end = |node: &Node| matches!(node, Node::One(token) if token.kind == Kind::Semi);
    for statement in nodes.split_inclusive(is_end) {
        let (body, end) = match statement.split_last() {
            Some((last, body)) if is_end(last) => (body, Some(last)),
            _ => (statement, None),
        };
        printer.body(body, true);
        if let Some(end) = end {
            if body.is_empty() {
                printer.put(";", true);
            } else {
                printer.node(end, None);
            }
            printer.pending = Some((2, 0));
        }
        printer.previous = None;
        printer.previous_reserved = false;
    }
    let out = printer.out;
    // Better no result than SQL that means something else.
    match Lexer::new(dialect).run(&out) {
        Ok(again) if same(&tokens, &again) => Ok(out),
        _ => Err("This SQL could not be formatted safely. Try another SQL dialect in the extension settings.".into()),
    }
}
