//! Turns the query language of Live tail into SQL. The old interface of Logtail understood the
//! language itself; the one that is left takes SQL only.
//! The language: https://betterstack.com/docs/logs/using-logtail/live-tail-query-language/

/// A text inside SQL. Nothing in it can end the text or start one of the `{{names}}` that Better
/// Stack fills in.
fn literal(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '{' => out.push_str("\\x7B"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out + "'"
}

/// The value of a field. `a.b` is a key of that name or the field b inside a.
fn column(name: &str) -> String {
    let mut parts = vec![String::new()];
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' => parts.push(String::new()),
            c => {
                let c = if c == '\\' { chars.next_if_eq(&'.').unwrap_or(c) } else { c };
                if let Some(last) = parts.last_mut() {
                    last.push(c);
                }
            }
        }
    }
    let single = format!("JSONExtract(raw, {}, 'Nullable(String)')", literal(&parts.join(".")));
    if parts.len() == 1 {
        return single;
    }
    let path: Vec<String> = parts.iter().map(|part| literal(part)).collect();
    format!("coalesce({single}, JSONExtract(raw, {}, 'Nullable(String)'))", path.join(", "))
}

/// Whether the log has the text anywhere. In a log, which is JSON, some characters are escaped.
fn anywhere(text: &str) -> String {
    let find = |text: &str| format!("positionCaseInsensitiveUTF8(raw, {}) > 0", literal(text));
    let escaped = serde_json::to_string(text).unwrap_or_default();
    match escaped.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).filter(|escaped| *escaped != text) {
        Some(escaped) => format!("({} OR {})", find(text), find(escaped)),
        None => find(text),
    }
}

struct Reader<'a> {
    rest: &'a str,
}

const OPERATORS: [&str; 10] = ["!=", "!:", "!~", "=~", ">=", "<=", "=", ":", ">", "<"];

impl Reader<'_> {
    fn take(&mut self, token: &str) -> bool {
        self.rest.strip_prefix(token).map(|rest| self.rest = rest).is_some()
    }

    fn space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    /// Whether AND or OR comes next, as a word of its own.
    fn next_is(&self, word: &str) -> bool {
        self.rest.strip_prefix(word).is_some_and(|rest| rest.starts_with(|c: char| c.is_whitespace() || c == '('))
    }

    fn until(&mut self, end: impl Fn(char) -> bool) -> Option<String> {
        let (found, rest) = self.rest.split_at(self.rest.find(end).unwrap_or(self.rest.len()));
        self.rest = rest;
        (!found.is_empty()).then(|| found.to_owned())
    }

    /// A text up to `end`, which has been opened already. A backslash protects the ending sign.
    fn closed_by(&mut self, end: char) -> Option<String> {
        let mut out = String::new();
        let mut chars = self.rest.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c == end {
                self.rest = &self.rest[at + c.len_utf8()..];
                return Some(out);
            }
            match chars.next_if(|(_, next)| c == '\\' && *next == end) {
                Some((_, protected)) => out.push(protected),
                None => out.push(c),
            }
        }
        None
    }

    /// `/pattern/` or `/pattern/i`.
    fn regex(&mut self) -> Option<String> {
        if !self.take("/") {
            return None;
        }
        let pattern = self.closed_by('/')?;
        Some(if self.take("i") { format!("(?i){pattern}") } else { pattern })
    }

    fn any(&mut self, depth: usize) -> Option<String> {
        let mut parts = vec![self.all(depth)?];
        while self.next_is("OR") {
            self.take("OR");
            parts.push(self.all(depth)?);
        }
        Some(parts.join(" OR "))
    }

    fn all(&mut self, depth: usize) -> Option<String> {
        let mut parts = vec![self.one(depth)?];
        loop {
            self.space();
            if self.rest.is_empty() || self.rest.starts_with(')') || self.next_is("OR") {
                return Some(parts.join(" AND "));
            }
            if self.next_is("AND") {
                self.take("AND");
            }
            parts.push(self.one(depth)?);
        }
    }

    fn one(&mut self, depth: usize) -> Option<String> {
        self.space();
        if self.take("(") {
            let inner = if depth < 20 { self.any(depth + 1)? } else { return None };
            return self.take(")").then(|| format!("({inner})"));
        }
        let name = if self.take("\"") {
            self.closed_by('"')?
        } else {
            self.rest.starts_with(|c: char| c.is_alphabetic() || "_@$".contains(c)).then_some(())?;
            self.until(|c| !(c.is_alphanumeric() || "_@$.-".contains(c)))?
        };
        let operator = OPERATORS.into_iter().find(|operator| self.take(operator))?;
        let value = if operator.ends_with('~') && self.rest.starts_with('/') {
            self.regex()?
        } else if self.take("\"") {
            self.closed_by('"')?
        } else {
            self.until(|c| c.is_whitespace() || c == ')')?
        };
        // The address of a website looks like the field "https", but nobody means that.
        if operator == ":" && value.starts_with("//") {
            return None;
        }
        clause(&name, operator, &value)
    }
}

fn clause(name: &str, operator: &str, value: &str) -> Option<String> {
    let text = literal(value);
    if name == "fulltext" {
        return Some(match operator {
            "=" | ":" => anywhere(value),
            "!=" | "!:" => format!("NOT ({})", anywhere(value)),
            "=~" => format!("match(raw, {text})"),
            "!~" => format!("NOT match(raw, {text})"),
            _ => return None,
        });
    }
    let field = column(name);
    let known = format!("ifNull({field}, '')");
    Some(match operator {
        "=" if value == "*" => format!("isNotNull({field})"),
        "!=" if value == "*" => format!("isNull({field})"),
        "=" => format!("{known} = {text}"),
        "!=" => format!("{known} != {text}"),
        ":" => format!("positionCaseInsensitiveUTF8({known}, {text}) > 0"),
        "!:" => format!("positionCaseInsensitiveUTF8({known}, {text}) = 0"),
        "=~" => format!("match({known}, {text})"),
        "!~" => format!("NOT match({known}, {text})"),
        _ => match value.parse::<f64>().ok().filter(|number| number.is_finite()) {
            Some(number) => format!("toFloat64OrNull({field}) {operator} {number}"),
            None => format!("{field} {operator} {text}"),
        },
    })
}

/// The condition of a query, or nothing for an empty one. What is not made of clauses is searched
/// as it is.
fn condition(query: &str) -> Option<String> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let mut reader = Reader { rest: query };
    if let Some(pattern) = reader.regex().filter(|_| reader.rest.is_empty()) {
        return Some(format!("match(raw, {})", literal(&pattern)));
    }
    let mut reader = Reader { rest: query };
    if let Some(found) = reader.any(0).filter(|_| reader.rest.is_empty()) {
        return Some(format!("({found})"));
    }
    let inner = query.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).filter(|inner| !inner.is_empty() && !inner.contains('"'));
    Some(anywhere(inner.unwrap_or(query)))
}

pub fn select(query: &str) -> String {
    let filter = condition(query).map(|condition| format!(" AND {condition}")).unwrap_or_default();
    format!("SELECT dt, raw FROM {{{{source}}}} WHERE dt >= {{{{start_time}}}} AND dt < {{{{end_time}}}}{filter} ORDER BY dt DESC LIMIT 200")
}

/// A query that finds logs with the same message.
pub fn for_message(message: &str) -> String {
    let short: String = message.chars().take(1000).collect();
    format!("message:\"{}\"", short.replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(name: &str) -> String {
        format!("JSONExtract(raw, '{name}', 'Nullable(String)')")
    }

    #[test]
    fn simple_queries_search_everywhere() {
        for (query, sql) in [
            ("404", "positionCaseInsensitiveUTF8(raw, '404') > 0"),
            ("\"hello world\"", "positionCaseInsensitiveUTF8(raw, 'hello world') > 0"),
            ("https://example.com/abcd", "positionCaseInsensitiveUTF8(raw, 'https://example.com/abcd') > 0"),
            ("error: Мир 😀", "positionCaseInsensitiveUTF8(raw, 'error: Мир 😀') > 0"),
            ("/Started (GET|POST)/", "match(raw, 'Started (GET|POST)')"),
            ("/a\\/b \\d{2}/i", "match(raw, '(?i)a/b \\\\d\\x7B2}')"),
            ("a\"b", "(positionCaseInsensitiveUTF8(raw, 'a\"b') > 0 OR positionCaseInsensitiveUTF8(raw, 'a\\\\\"b') > 0)"),
            // Clauses and simple words together are a simple query.
            ("status>=400 AND \"Hello\"", "(positionCaseInsensitiveUTF8(raw, 'status>=400 AND \"Hello\"') > 0 OR positionCaseInsensitiveUTF8(raw, 'status>=400 AND \\\\\"Hello\\\\\"') > 0)"),
        ] {
            assert_eq!(condition(query).unwrap(), sql, "{query}");
        }
        assert_eq!(condition("  "), None);
    }

    #[test]
    fn clauses_compare_fields() {
        let one = |query: &str| condition(query).unwrap();
        let level = all("level");
        assert_eq!(one("level=error"), format!("(ifNull({level}, '') = 'error')"));
        assert_eq!(one("level!=\"a b\""), format!("(ifNull({level}, '') != 'a b')"));
        assert_eq!(one("level:Err"), format!("(positionCaseInsensitiveUTF8(ifNull({level}, ''), 'Err') > 0)"));
        assert_eq!(one("level!:Err"), format!("(positionCaseInsensitiveUTF8(ifNull({level}, ''), 'Err') = 0)"));
        assert_eq!(one("level=*"), format!("(isNotNull({level}))"));
        assert_eq!(one("level!=*"), format!("(isNull({level}))"));
        assert_eq!(one("level=~/Failed (GET|POST)/i"), format!("(match(ifNull({level}, ''), '(?i)Failed (GET|POST)'))"));
        assert_eq!(one("level!~x.y"), format!("(NOT match(ifNull({level}, ''), 'x.y'))"));
        assert_eq!(one("fulltext!=x"), "(NOT (positionCaseInsensitiveUTF8(raw, 'x') > 0))");
        let status = "coalesce(JSONExtract(raw, 'a.status', 'Nullable(String)'), JSONExtract(raw, 'a', 'status', 'Nullable(String)'))";
        let range = format!("(toFloat64OrNull({status}) >= 400 AND toFloat64OrNull({status}) < 500)");
        assert_eq!((one("a.status>=400 AND a.status<500"), one("a.status>=400 a.status<500")), (range.clone(), range));
        assert!(one("\"resource.service\\.name\"=mysql").contains("JSONExtract(raw, 'resource', 'service.name', "));
    }

    #[test]
    fn parentheses_keep_their_meaning() {
        let (a, b, c) = (all("a"), all("b"), all("c"));
        assert_eq!(condition("(a=1 OR b=2) c=3").unwrap(), format!("((ifNull({a}, '') = '1' OR ifNull({b}, '') = '2') AND ifNull({c}, '') = '3')"));
        assert_eq!(condition("a=1 OR b=2 AND c=3").unwrap(), format!("(ifNull({a}, '') = '1' OR ifNull({b}, '') = '2' AND ifNull({c}, '') = '3')"));
        for broken in ["(a=1", "a=1)", "a=", "=1", "a=1 OR", "a=\"1", &"(".repeat(5000)] {
            assert!(condition(broken).unwrap().contains("positionCaseInsensitiveUTF8(raw, "), "{broken}");
        }
    }

    #[test]
    fn no_text_leaves_its_quotation_marks() {
        let sql = select("a='; DROP -- {{source:1}}\\");
        assert!(sql.contains(r"'a=\'; DROP -- \x7B\x7Bsource:1}}\\'"), "{sql}");
        assert_eq!(sql.matches("{{").count(), 3);
        assert_eq!(select(""), "SELECT dt, raw FROM {{source}} WHERE dt >= {{start_time}} AND dt < {{end_time}} ORDER BY dt DESC LIMIT 200");
        let same = condition(&for_message("say \"hi\" \\ 'x'\nбаг")).unwrap();
        assert_eq!(same, format!("(positionCaseInsensitiveUTF8(ifNull({}, ''), 'say \"hi\" \\\\ \\'x\\'\\nбаг') > 0)", all("message")));
    }
}
