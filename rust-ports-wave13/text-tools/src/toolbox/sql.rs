//! SQL formatter and minifier. Only whitespace and the case of reserved words change: every
//! string, quoted name and comment is one opaque token.
use super::json::pad;

/// Words that no common dialect accepts as a plain name.
const KEYWORDS: &[&str] = &[
    "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "BETWEEN", "BY", "CASE", "CAST", "CHECK", "CONSTRAINT", "CREATE",
    "CROSS", "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP", "ELSE", "END", "EXCEPT", "EXISTS", "FALSE", "FETCH",
    "FOREIGN", "FROM", "FULL", "GROUP", "HAVING", "ILIKE", "IN", "INNER", "INSERT", "INTERSECT", "INTO", "IS",
    "JOIN", "LATERAL", "LEFT", "LIKE", "LIMIT", "NATURAL", "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "OUTER",
    "OVER", "PARTITION", "PRIMARY", "RECURSIVE", "REFERENCES", "RETURNING", "RIGHT", "SELECT", "SET", "TABLE",
    "THEN", "TRUE", "UNION", "UNIQUE", "UPDATE", "USING", "VALUES", "WHEN", "WHERE", "WINDOW", "WITH",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    /// A string or a quoted name.
    Literal,
    Operator,
    Mark,
    LineComment,
    BlockComment,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    at: usize,
    /// Whitespace, or a line break, came before it.
    space: bool,
    fresh: bool,
}

impl Token<'_> {
    fn is(&self, word: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(word)
    }

    fn mark(&self, text: &str) -> bool {
        self.kind == Kind::Mark && self.text == text
    }

    fn comment(&self) -> bool {
        matches!(self.kind, Kind::LineComment | Kind::BlockComment)
    }

    fn even(&self) -> bool {
        self.kind == Kind::Operator && matches!(self.text, "=" | "<>" | "!=" | "<=" | ">=" | "||" | "<=>" | "==" | ":=")
    }
}

fn fail<T>(input: &str, at: usize, message: &str) -> Result<T, String> {
    let line = 1 + input[..at].matches('\n').count();
    Err(format!("Invalid SQL, line {line}: {message}"))
}

/// Length of a quoted token; the quote is escaped by doubling it and, in some dialects, with
/// a backslash.
fn closed(rest: &str, quote: char, backslash: bool) -> Option<usize> {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' && backslash {
            chars.next();
        } else if c == quote && chars.next_if(|(_, c)| *c == quote).is_none() {
            return Some(i + c.len_utf8());
        }
    }
    None
}

fn block_comment(rest: &str) -> Option<usize> {
    // PostgreSQL and SQL Server nest comments, the others do not.
    let (mut depth, mut at) = (0usize, 0);
    while at < rest.len() {
        if rest[at..].starts_with("/*") {
            depth += 1;
            at += 2;
        } else if rest[at..].starts_with("*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return Some(at);
            }
        } else {
            at += rest[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    rest[2..].find("*/").map(|end| end + 4)
}

fn word(rest: &str) -> usize {
    rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(rest.len())
}

fn operator(rest: &str) -> usize {
    let mut end = 0;
    for (i, c) in rest.char_indices() {
        if !"<>=!|&+-*/%^~:@?#\\".contains(c) || rest[i..].starts_with("--") || rest[i..].starts_with("/*") {
            break;
        }
        end = i + 1;
    }
    let run = &rest[..end];
    // PostgreSQL reads `=-1` as `=` and `-1` unless the run has one of these.
    if !run.contains(['~', '!', '@', '#', '%', '^', '&', '|', '?']) || run.starts_with("!=") {
        let kept = run.trim_end_matches(['+', '-']).len();
        end = if kept > 0 { kept } else { 1 };
    }
    for sign in ["<=", ">=", "<>", "!=", "="] {
        if run.strip_prefix(sign).is_some_and(|after| after.starts_with(['@', ':', '?'])) {
            return sign.len();
        }
    }
    end.max(1)
}

fn tokens(input: &str, backslash: bool) -> Result<Vec<Token<'_>>, String> {
    let mut out: Vec<Token> = vec![];
    let (mut at, mut space, mut fresh) = (0, false, true);
    while let Some(c) = input[at..].chars().next() {
        let rest = &input[at..];
        if c.is_whitespace() || c == '\u{feff}' {
            space = true;
            fresh |= c == '\n';
            at += c.len_utf8();
            continue;
        }
        let to_line_end = || rest.find('\n').unwrap_or(rest.len());
        let quoted = |quote, backslash, skip: usize, what: &str| match closed(&rest[skip..], quote, backslash) {
            Some(end) => Ok((Kind::Literal, skip + end)),
            None => fail(input, at, &format!("this {what} is not closed")),
        };
        let (kind, len) = match c {
            '\'' => quoted('\'', backslash, 0, "string")?,
            '"' => quoted('"', backslash, 0, "quote")?,
            '`' => quoted('`', false, 0, "name")?,
            '(' | ')' | ',' | ';' | '.' | ']' | '{' | '}' => (Kind::Mark, 1),
            '[' => {
                // `[Order Details]` is a name in SQL Server, but `list[1]` is an index.
                let name = rest[1..].starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && (space || out.last().is_none_or(|t| t.mark(".") || t.mark(",") || t.mark("(") || t.kind == Kind::Operator));
                match rest[..if name { to_line_end() } else { 0 }].find(']') {
                    Some(end) => (Kind::Literal, end + 1),
                    None => (Kind::Mark, 1),
                }
            }
            '-' if rest.starts_with("--") => (Kind::LineComment, to_line_end()),
            '/' if rest.starts_with("/*") => match block_comment(rest) {
                Some(end) => (Kind::BlockComment, end),
                None => return fail(input, at, "this comment is not closed"),
            },
            '#' if !rest[1..].starts_with(['>', '-']) => {
                // A temporary table in SQL Server, or a MySQL comment. A comment keeps its
                // whole line, so taking an unclear one as a comment cannot change the query.
                let hashes = rest.len() - rest.trim_start_matches('#').len();
                let end = hashes + word(&rest[hashes..]);
                let table = end > hashes
                    && (rest[end..].starts_with('.')
                        || out.last().is_some_and(|t| ["FROM", "JOIN", "INTO", "TABLE", "UPDATE", "EXISTS"].iter().any(|w| t.is(w))));
                if table { (Kind::Word, end) } else { (Kind::LineComment, to_line_end()) }
            }
            '$' => {
                let tag = 1 + rest[1..].find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len() - 1);
                if rest[tag..].starts_with('$') && !rest[1..].starts_with(|c: char| c.is_ascii_digit()) {
                    let tag = &rest[..=tag];
                    match rest[tag.len()..].find(tag) {
                        Some(end) => (Kind::Literal, end + 2 * tag.len()),
                        None => return fail(input, at, "this dollar-quoted text is not closed"),
                    }
                } else {
                    (Kind::Word, 1 + word(&rest[1..]))
                }
            }
            c if c.is_alphanumeric() || c == '_' => {
                let len = word(rest);
                let prefix = rest[..len].to_ascii_lowercase();
                match (prefix.as_str(), rest[len..].starts_with('\'')) {
                    ("e", true) => quoted('\'', true, len, "string")?,
                    ("n" | "b" | "x" | "r", true) => quoted('\'', backslash, len, "string")?,
                    ("q" | "nq", true) => {
                        let Some(open) = rest[len + 1..].chars().next() else {
                            return fail(input, at, "this string is not closed");
                        };
                        let close = match open { '[' => ']', '(' => ')', '{' => '}', '<' => '>', c => c };
                        let start = len + 1 + open.len_utf8();
                        match rest[start..].find(&format!("{close}'")) {
                            Some(end) => (Kind::Literal, start + end + close.len_utf8() + 1),
                            None => return fail(input, at, "this string is not closed"),
                        }
                    }
                    (name, true) if name.starts_with('_') => quoted('\'', backslash, len, "string")?,
                    _ => (Kind::Word, len),
                }
            }
            c if c.is_ascii() => (Kind::Operator, if c.is_ascii_control() { 1 } else { operator(rest) }),
            c => (Kind::Word, c.len_utf8()),
        };
        let text = rest[..len].trim_end_matches('\r');
        out.push(Token { kind, text, at, space, fresh });
        (space, fresh) = (false, false);
        at += len;
    }
    Ok(out)
}

fn read(input: &str) -> Result<Vec<Token<'_>>, String> {
    // `'\'` is a whole string in standard SQL and the start of one in MySQL. The standard
    // reading is right unless it leaves a backslash or a word stuck to a string.
    let standard = tokens(input, false);
    let odd = |list: &[Token]| {
        list.windows(2).any(|pair| {
            pair[0].kind == Kind::Literal && pair[0].text.ends_with("\\'") && pair[1].kind == Kind::Word && !pair[1].space
        }) || list.iter().any(|t| t.kind == Kind::Operator && t.text.contains('\\'))
    };
    let list = match standard {
        Ok(list) if !odd(&list) => list,
        standard => tokens(input, true).or(standard)?,
    };
    if list.is_empty() {
        return Err("There is no SQL to read".into());
    }
    let mut open = vec![];
    for token in &list {
        if token.mark("(") {
            open.push(token.at);
            if open.len() > 500 {
                return fail(input, token.at, "it is nested too deeply");
            }
        } else if token.mark(")") && open.pop().is_none() {
            return fail(input, token.at, "this ')' closes nothing");
        }
    }
    match open.pop() {
        Some(at) => fail(input, at, "this '(' is not closed"),
        None => Ok(list),
    }
}

pub fn minify(input: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut previous: Option<Token> = None;
    for token in read(input)? {
        if let Some(before) = previous {
            if before.kind == Kind::LineComment {
                out.push('\n');
            } else if token.space
                && !["(", ",", ";"].iter().any(|m| before.mark(m))
                && ![")", ",", ";"].iter().any(|m| token.mark(m))
            {
                out.push(' ');
            }
        }
        out.push_str(token.text);
        previous = Some(token);
    }
    Ok(out)
}

struct Frame {
    /// A statement or a subquery, which is laid out over lines. Other brackets stay inline.
    block: bool,
    base: usize,
    body: usize,
    close: usize,
    between: bool,
    cases: usize,
    joined: bool,
    limit: bool,
}

impl Frame {
    fn new(block: bool, base: usize, body: usize, close: usize) -> Self {
        Self { block, base, body, close, between: false, cases: 0, joined: false, limit: false }
    }
}

struct Printer {
    out: String,
    /// The indent of the line break that the next token must start with.
    pending: Option<usize>,
    indent: usize,
}

impl Printer {
    fn put(&mut self, text: &str, space: bool) {
        if let Some(indent) = self.pending.take() {
            if !self.out.is_empty() {
                self.out.push('\n');
                pad(&mut self.out, indent * 2);
            }
            self.indent = indent;
        } else if space {
            self.out.push(' ');
        }
        self.out.push_str(text);
    }
}

/// How many words from `at` start a clause, and whether its content belongs on the next line
/// at the body indent.
fn clause(list: &[Token], at: usize, start: usize) -> Option<(usize, bool)> {
    let is = |i: usize, word: &str| list.get(i).is_some_and(|t| t.is(word));
    let first = |word: &str| is(start, word);
    let previous = at.checked_sub(1).and_then(|i| list.get(i));
    if first("GRANT") || first("REVOKE") {
        return None;
    }
    let both = |second: &str| is(at + 1, second).then_some((2, true));
    let word = list[at].text.to_ascii_uppercase();
    match word.as_str() {
        "SELECT" => Some((1 + usize::from(is(at + 1, "DISTINCT")), true)),
        "FROM" if !previous.is_some_and(|t| t.is("DISTINCT")) => Some((1, true)),
        "WHERE" | "HAVING" | "LIMIT" | "RETURNING" => Some((1, true)),
        "OFFSET" if !list.get(at + 1).is_some_and(|t| t.mark("(")) => Some((1, true)),
        "VALUES" if !previous.is_some_and(Token::even) => Some((1, true)),
        "GROUP" | "ORDER" => both("BY"),
        "FETCH" if is(at + 1, "FIRST") || is(at + 1, "NEXT") => Some((1, true)),
        "SET" if ["UPDATE", "INSERT", "WITH", "MERGE"].iter().any(|w| first(w)) && at > start => Some((1, true)),
        "UNION" | "INTERSECT" | "EXCEPT" => {
            Some((1 + usize::from(is(at + 1, "ALL") || is(at + 1, "DISTINCT")), false))
        }
        "INSERT" if at == start => both("INTO"),
        "DELETE" if at == start => both("FROM"),
        "UPDATE" | "WITH" if at == start => Some((1, true)),
        _ => None,
    }
}

fn join(list: &[Token], at: usize) -> Option<usize> {
    let length = list[at..]
        .iter()
        .take_while(|t| ["NATURAL", "LEFT", "RIGHT", "FULL", "INNER", "CROSS", "OUTER"].iter().any(|w| t.is(w)))
        .count();
    list.get(at + length).is_some_and(|t| t.is("JOIN")).then_some(length + 1)
}

/// A reserved word that is not part of a longer name such as `t.order` or `@limit`.
fn keyword(list: &[Token], at: usize) -> bool {
    let token = list[at];
    let glued = at > 0 && !token.space && {
        let before = list[at - 1];
        before.mark(".") || (before.kind == Kind::Operator && before.text != "::" && before.text.ends_with(['@', ':', '#']))
    };
    let dotted = list.get(at + 1).is_some_and(|t| t.mark(".") && !t.space);
    let key = token.is("KEY") && at > 0 && (list[at - 1].is("PRIMARY") || list[at - 1].is("FOREIGN"));
    token.kind == Kind::Word
        && !glued
        && !dotted
        && (key || KEYWORDS.contains(&token.text.to_ascii_uppercase().as_str()))
}

pub fn format(input: &str) -> Result<String, String> {
    let list = read(input)?;
    let mut print = Printer { out: String::with_capacity(input.len() * 2), pending: None, indent: 0 };
    let mut frames = vec![Frame::new(true, 0, 1, 0)];
    let (mut start, mut at) = (0, 0);
    // The first word of the innermost statement: a subquery starts its own.
    let mut starts = vec![];
    while at < list.len() {
        let token = list[at];
        let Some(frame) = frames.last_mut() else {
            return Err("Invalid SQL".into());
        };
        let word = keyword(&list, at);
        let upper = if word { token.text.to_ascii_uppercase() } else { String::new() };
        if start == at && token.comment() {
            start += 1;
        }
        if token.comment() {
            if token.fresh && at > 0 {
                print.pending = Some(print.pending.unwrap_or(print.indent));
                print.put(token.text, false);
                print.pending = Some(print.indent);
            } else {
                // A comment beside something stays there, ahead of any line break.
                let after = print.pending.take();
                print.put(token.text, at > 0);
                print.pending = after.or((token.kind == Kind::LineComment).then_some(if start > at { frame.base } else { frame.body }));
            }
            at += 1;
            continue;
        }
        if word && frame.block {
            if let Some((length, below)) = clause(&list, at, start) {
                print.pending = Some(frame.base);
                let words: Vec<_> = list[at..at + length].iter().map(|t| t.text.to_ascii_uppercase()).collect();
                print.put(&words.join(" "), false);
                print.pending = Some(if below { frame.body } else { frame.base });
                (frame.joined, frame.between, frame.limit) = (false, false, upper == "LIMIT");
                at += length;
                if !below {
                    start = at;
                }
                continue;
            }
            if let Some(length) = join(&list, at) {
                print.pending = Some(frame.body);
                let words: Vec<_> = list[at..at + length].iter().map(|t| t.text.to_ascii_uppercase()).collect();
                print.put(&words.join(" "), false);
                frame.joined = true;
                at += length;
                continue;
            }
            match upper.as_str() {
                "BETWEEN" => frame.between = true,
                "CASE" => frame.cases += 1,
                "END" => frame.cases = frame.cases.saturating_sub(1),
                "AND" if frame.between => frame.between = false,
                "AND" | "OR" if frame.cases == 0 => {
                    print.pending = Some(frame.body + usize::from(frame.joined));
                }
                _ => {}
            }
        }
        let space = at.checked_sub(1).is_some_and(|i| {
            let before = list[i];
            if before.mark("(") || [")", ",", ";"].iter().any(|m| token.mark(m)) {
                false
            } else {
                token.space
                    || before.mark(",")
                    || before.comment()
                    || before.even()
                    || token.even()
                    || (token.kind == Kind::Word && (before.mark(")") || before.kind == Kind::Literal))
            }
        });
        if token.mark(")") {
            let done = frames.pop();
            if let Some(done) = done.filter(|f| f.block) {
                print.pending = Some(done.close);
                start = starts.pop().unwrap_or(0);
            }
        }
        print.put(if word { &upper } else { token.text }, space);
        if token.mark("(") {
            let next = list[at + 1..].iter().find(|t| !t.comment());
            let table = list.get(start).is_some_and(|t| t.is("CREATE"))
                && frames.len() == 1
                && list[start..at].iter().any(|t| t.is("TABLE"))
                && list[at - 1].kind != Kind::Operator;
            let line = print.indent;
            if next.is_some_and(|t| t.is("SELECT") || t.is("WITH")) {
                frames.push(Frame::new(true, line + 1, line + 2, line));
                starts.push(start);
                start = at + 1;
                print.pending = Some(line + 1);
            } else if table {
                frames.push(Frame::new(true, line + 1, line + 1, line));
                starts.push(start);
                start = at + 1;
                print.pending = Some(line + 1);
            } else {
                frames.push(Frame::new(false, 0, line, 0));
            }
        } else if token.mark(",") {
            if let Some(frame) = frames.last_mut().filter(|f| f.block && f.cases == 0 && !f.limit) {
                frame.joined = false;
                print.pending = Some(frame.body);
            }
        } else if token.mark(";") && frames.len() == 1 {
            frames = vec![Frame::new(true, 0, 1, 0)];
            start = at + 1;
            if start < list.len() && !(list[start].comment() && !list[start].fresh) {
                print.out.push('\n');
            }
            print.pending = Some(0);
        }
        at += 1;
    }
    Ok(print.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tokens without layout; formatting may change nothing else.
    fn meaning(sql: &str) -> Vec<String> {
        read(sql)
            .unwrap()
            .iter()
            .map(|t| if t.kind == Kind::Word { t.text.to_ascii_lowercase() } else { t.text.to_owned() })
            .collect()
    }

    fn same(sql: &str) -> String {
        let out = format(sql).unwrap();
        assert_eq!(meaning(&out), meaning(sql), "{out}");
        assert_eq!(format(&out).unwrap(), out, "not stable: {out}");
        let small = minify(sql).unwrap();
        assert_eq!(meaning(&small), meaning(sql), "{small}");
        out
    }

    #[test]
    fn format_sql_lays_out_clauses() {
        assert_eq!(
            same("select distinct a.id,count(*) as n,'from  x' from a left join b on a.id=b.id and b.x between 1 and 2 where a.order in (1,2) and (b.y>0 or b.z is null) group by a.id order by n desc limit 1,10;select 1"),
            "SELECT DISTINCT\n  a.id,\n  count(*) AS n,\n  'from  x'\nFROM\n  a\n  LEFT JOIN b ON a.id = b.id\n    AND b.x BETWEEN 1 AND 2\nWHERE\n  a.order IN (1, 2)\n  AND (b.y>0 OR b.z IS NULL)\nGROUP BY\n  a.id\nORDER BY\n  n DESC\nLIMIT\n  1, 10;\n\nSELECT\n  1"
        );
        assert_eq!(
            same("with t as (select 1 as x union all select 2) select * from t where x in (select y from u)"),
            "WITH\n  t AS (\n    SELECT\n      1 AS x\n    UNION ALL\n    SELECT\n      2\n  )\nSELECT\n  *\nFROM\n  t\nWHERE\n  x IN (\n    SELECT\n      y\n    FROM\n      u\n  )"
        );
        assert_eq!(
            same("create table t(id int primary key,name varchar(10) default 'a, b')"),
            "CREATE TABLE t(\n  id int PRIMARY KEY,\n  name varchar(10) DEFAULT 'a, b'\n)"
        );
        assert_eq!(same("update t set a=-1,b=case when c then 1 else 2 end where id=@id"), "UPDATE\n  t\nSET\n  a = -1,\n  b = CASE WHEN c THEN 1 ELSE 2 END\nWHERE\n  id = @id");
    }

    #[test]
    fn format_sql_keeps_strings_comments_and_operators() {
        let out = same("SELECT /*+ hint */ a, -- it's from here; (\n  b, /* and\n where */ c # note 'x'\nFROM t -- end");
        assert_eq!(out, "SELECT /*+ hint */\n  a, -- it's from here; (\n  b, /* and\n where */\n  c # note 'x'\nFROM\n  t -- end");
        for sql in [
            "select 'it''s -- not a comment', 'C:\\', \"select\" from `from  x`",
            "select 'it\\'s  from', 'b' from t",
            "select E'a\\'  b', N'я  👋', $$ select ' from $$, $f$ a $$ b $f$",
            "select a->>'x', b#>>'{a}', c::date, d<->e, f @> g, -1 - -2, 1e-5, x=:p, y=? from #tmp t join [Order Details] d on list[1]=2",
            "select q'[it's  a]' from dual /* a /* b */ c */",
            "insert into t(a,b) values(1,2),(3,4) on duplicate key update a=values(a)",
            "select extract(year from d), sum(x) over (partition by a order by b) from t where a is distinct from b",
            "-- first\nselect 1;-- second\n-- third\nselect 2",
            "select 1 -- c\n, 2",
            "GRANT SELECT ON t TO u",
        ] {
            same(sql);
        }
    }

    #[test]
    fn minify_sql_keeps_line_comments_on_their_line() {
        assert_eq!(
            minify("SELECT  a ,\n b -- don't join\n FROM  t\n WHERE x = 'a  ,  b'\n   AND count( * ) > 1 ;").unwrap(),
            "SELECT a,b -- don't join\nFROM t WHERE x = 'a  ,  b' AND count(*) > 1;"
        );
    }

    #[test]
    fn broken_sql_is_reported() {
        for bad in ["", " \n", "select 'a", "select (1", "select 1)", "select /* x", "select \"a", "select $$a", "select `a", "select q'["] {
            assert!(format(bad).is_err() && minify(bad).is_err(), "{bad:?}");
        }
        assert!(format(&"(".repeat(100_000)).is_err());
        assert!(format(&format!("select {}1{}", "(".repeat(400), ")".repeat(400))).is_ok());
        assert_eq!(format("select 'a\n").unwrap_err(), "Invalid SQL, line 1: this string is not closed");
    }
}
