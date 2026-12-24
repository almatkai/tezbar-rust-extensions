//! Reads a constant out of a TypeScript file: objects, arrays, strings, numbers and booleans.
use serde_json::{Map, Value};

const MAX_DEPTH: usize = 40;

/// The value of the constant that `name` declares, for example `const routes: Route[] = [...]`.
/// Parts that are not plain data, such as a call, become null.
pub fn constant(source: &str, name: &str) -> Option<Value> {
    let declared = source.find(&format!("const {name}"))?;
    let rest = &source[declared..];
    let mut reader = Reader { text: &rest[rest.find("= ")? + 1..] };
    reader.value(0)
}

struct Reader<'a> {
    text: &'a str,
}

impl Reader<'_> {
    /// Skips white space and comments, then answers the next character.
    fn peek(&mut self) -> Option<char> {
        loop {
            self.text = self.text.trim_start();
            if let Some(rest) = self.text.strip_prefix("//") {
                self.text = &rest[rest.find('\n').unwrap_or(rest.len())..];
            } else if let Some(rest) = self.text.strip_prefix("/*") {
                self.text = &rest[rest.find("*/").map_or(rest.len(), |end| end + 2)..];
            } else {
                return self.text.chars().next();
            }
        }
    }

    fn eat(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        if found {
            self.text = &self.text[wanted.len_utf8()..];
        }
        found
    }

    fn string(&mut self) -> Option<String> {
        let quote = self.peek().filter(|c| matches!(c, '"' | '\'' | '`'))?;
        let mut out = String::new();
        let mut escaped = false;
        for (at, c) in self.text.char_indices().skip(1) {
            if escaped {
                escaped = false;
                out.push(if c == 'n' { '\n' } else { c });
            } else if c == '\\' {
                escaped = true;
            } else if c == quote {
                self.text = &self.text[at + c.len_utf8()..];
                return Some(out);
            } else {
                out.push(c);
            }
        }
        None
    }

    fn word(&mut self) -> &str {
        self.peek();
        let end = self.text.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$' | '.' | '-')).unwrap_or(self.text.len());
        let (word, rest) = self.text.split_at(end);
        self.text = rest;
        word
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        match self.peek()? {
            '{' => {
                self.eat('{');
                let mut found = Map::new();
                while !self.eat('}') {
                    let key = match self.peek()? {
                        '"' | '\'' => self.string()?,
                        _ => self.word().to_owned(),
                    };
                    if key.is_empty() || !self.eat(':') {
                        return None;
                    }
                    let value = self.value(depth + 1)?;
                    found.insert(key, value);
                    if !self.eat(',') && self.peek()? != '}' {
                        return None;
                    }
                }
                Some(Value::Object(found))
            }
            '[' => {
                self.eat('[');
                let mut found = vec![];
                while !self.eat(']') {
                    found.push(self.value(depth + 1)?);
                    if !self.eat(',') && self.peek()? != ']' {
                        return None;
                    }
                }
                Some(Value::Array(found))
            }
            '"' | '\'' | '`' => self.string().map(Value::String),
            _ => {
                let word = self.word();
                if word.is_empty() {
                    return None;
                }
                Some(serde_json::from_str(word).unwrap_or(Value::Null))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_typescript_constant_is_read() {
        let source = "import x from 'y'\nexport const other = [1]\nconst routes: Route[] = [\n\t// first\n\t{ label: \"A \\\"b\\\"\", 'k-1': 'it', draft: false, /* c */ n: 3, items: [{ t: x.y },], },\n];\nrest(";
        assert_eq!(
            constant(source, "routes"),
            Some(json!([{"label": "A \"b\"", "k-1": "it", "draft": false, "n": 3, "items": [{"t": null}]}]))
        );
        assert_eq!(constant(source, "missing"), None);
    }

    #[test]
    fn other_code_is_refused() {
        for bad in ["", "= ", "= {", "= {a", "= {a:", "= {a: 1 b", "= [1 2]", "= [", "= \"open", "= (x)", "= {get a() {}}", "= {...a}", "= /* open"] {
            assert_eq!(constant(&format!("const \u{44f} {bad}"), "\u{44f}"), None, "{bad}");
        }
        assert_eq!(constant(&format!("const a = {}", "[".repeat(100_000)), "a"), None);
    }
}
