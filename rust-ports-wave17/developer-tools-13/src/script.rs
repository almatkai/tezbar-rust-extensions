//! Reads the plain values of a script: lists, objects, texts, numbers and words such as `true`.
//! Anything that would have to be run ends the reading. After the accepted `developer-tools-12` lane.
use serde_json::{Map, Value};
use std::{iter::Peekable, str::Chars};

const DEPTH: usize = 12;

/// The value at the start of `raw`.
pub fn read(raw: &str) -> Option<Value> {
    Script(raw.chars().peekable()).value(DEPTH)
}

struct Script<'a>(Peekable<Chars<'a>>);

impl Script<'_> {
    fn skip(&mut self) -> Option<char> {
        while self.0.next_if(|c| c.is_whitespace()).is_some() {}
        self.0.peek().copied()
    }

    /// The entries up to `end`, separated by commas; one may stand after the last entry.
    fn until(&mut self, end: char, mut entry: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        self.0.next();
        loop {
            if self.skip()? == end {
                self.0.next();
                return Some(());
            }
            entry(self)?;
            if self.skip()? == ',' {
                self.0.next();
            } else if self.skip()? != end {
                return None;
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth == 0 {
            return None;
        }
        match self.skip()? {
            '[' => {
                let mut all = vec![];
                self.until(']', |script| {
                    all.push(script.value(depth - 1)?);
                    Some(())
                })?;
                Some(all.into())
            }
            '{' => {
                let mut all = Map::new();
                self.until('}', |script| {
                    let name = match script.skip()? {
                        '"' | '\'' => script.quoted()?,
                        _ => script.word(),
                    };
                    if name.is_empty() || script.skip()? != ':' {
                        return None;
                    }
                    script.0.next();
                    all.insert(name, script.value(depth - 1)?);
                    Some(())
                })?;
                Some(all.into())
            }
            '"' | '\'' => self.quoted().map(Value::String),
            _ => serde_json::from_str(&self.word()).ok(),
        }
    }

    fn word(&mut self) -> String {
        std::iter::from_fn(|| self.0.next_if(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '-'))).collect()
    }

    fn quoted(&mut self) -> Option<String> {
        let mark = self.0.next()?;
        let mut all = String::new();
        loop {
            match self.0.next()? {
                c if c == mark => return Some(all),
                '\\' => match self.0.next()? {
                    'n' => all.push('\n'),
                    't' => all.push('\t'),
                    // Numbered characters do not occur in the file.
                    'u' | 'x' | '0'..='9' => return None,
                    other => all.push(other),
                },
                c => all.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_values_are_read() {
        assert_eq!(read(r#" [{ a: [1, true, "x\"y",], 'b c': "\\in 🚀", } ];"#).unwrap(), json!([{"a": [1, true, "x\"y"], "b c": "\\in 🚀"}]));
        for bad in ["", "[", "[1 2]", "{a 1}", "{: 1}", "`x`", "run()", "\"x", "[\"\\u0041\"]", "{a: b}", &"[".repeat(100_000)] {
            assert!(read(bad).is_none(), "{:.20}", bad);
        }
    }
}
