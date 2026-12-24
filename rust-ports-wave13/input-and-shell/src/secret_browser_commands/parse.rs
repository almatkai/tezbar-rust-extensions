//! Reads the published list. It is a TypeScript file with one array of plain objects, so a small
//! reader of literals is enough; anything it does not know is skipped, never run.
use super::catalog::Page;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Sign(char),
}

fn tokens(source: &str) -> Vec<Token> {
    let mut found = vec![];
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.next_if_eq(&'*').is_some() => {
                let mut star = false;
                for c in chars.by_ref() {
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            '"' | '\'' | '`' => {
                let mut text = String::new();
                while let Some(next) = chars.next() {
                    match next {
                        end if end == c => break,
                        '\\' => match chars.next() {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some('\n') | None => {}
                            Some(other) => text.push(other),
                        },
                        // The only thing inserted into these texts is the name of the browser.
                        '$' if c == '`' && chars.next_if_eq(&'{').is_some() => {
                            while chars.next().is_some_and(|c| c != '}') {}
                            text.push_str("{browser}");
                        }
                        other => text.push(other),
                    }
                }
                found.push(Token::Text(text));
            }
            c if c.is_alphanumeric() || c == '_' || c == '$' => {
                let mut word = String::from(c);
                while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_' || *c == '$') {
                    word.push(c);
                }
                found.push(Token::Word(word));
            }
            c if c.is_whitespace() => {}
            c => found.push(Token::Sign(c)),
        }
    }
    found
}

struct Reader {
    tokens: Vec<Token>,
    at: usize,
    lists: HashMap<String, Value>,
}

impl Reader {
    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }

    fn is(&self, sign: char) -> bool {
        self.tokens.get(self.at) == Some(&Token::Sign(sign))
    }

    /// Moves past the bracket that closes the one just read.
    fn skip_brackets(&mut self) {
        let mut depth = 1;
        while depth > 0 {
            match self.next() {
                Some(Token::Sign('(' | '[' | '{')) => depth += 1,
                Some(Token::Sign(')' | ']' | '}')) => depth -= 1,
                None => return,
                _ => {}
            }
        }
    }

    fn list(&mut self) -> Value {
        let mut items = vec![];
        while let Some(token) = self.next() {
            match token {
                Token::Text(text) => items.push(json!(text)),
                Token::Sign(']') => break,
                Token::Sign('(' | '[' | '{') => self.skip_brackets(),
                _ => {}
            }
        }
        Value::Array(items)
    }

    /// A literal, a named list, or a function that returns a text.
    fn value(&mut self) -> Value {
        let mut token = self.next();
        if token == Some(Token::Sign('(')) {
            self.skip_brackets();
            if self.is('=') {
                self.at += 2;
                token = self.next();
            }
        }
        let value = match token {
            Some(Token::Text(mut text)) => {
                while self.is('+') {
                    self.at += 1;
                    if let Some(Token::Text(more)) = self.next() {
                        text.push_str(&more);
                    }
                }
                json!(text)
            }
            Some(Token::Word(word)) if word == "true" || word == "false" => json!(word == "true"),
            Some(Token::Word(word)) => self.lists.get(&word).cloned().unwrap_or_default(),
            Some(Token::Sign('[')) => self.list(),
            Some(Token::Sign('(' | '{')) => {
                self.skip_brackets();
                Value::Null
            }
            _ => Value::Null,
        };
        // Whatever follows a value that is not understood belongs to it.
        while self.at < self.tokens.len() && !self.is(',') && !self.is('}') {
            if let Some(Token::Sign('(' | '[' | '{')) = self.next() {
                self.skip_brackets();
            }
        }
        value
    }

    fn object(&mut self) -> Value {
        let mut fields = Map::new();
        while let Some(token) = self.next() {
            match token {
                Token::Word(name) | Token::Text(name) if self.is(':') => {
                    self.at += 1;
                    let value = self.value();
                    if !value.is_null() {
                        fields.insert(name, value);
                    }
                }
                Token::Sign('}') => break,
                Token::Sign('(' | '[' | '{') => self.skip_brackets(),
                _ => {}
            }
        }
        Value::Object(fields)
    }
}

pub fn pages(source: &str) -> Vec<Page> {
    let mut reader = Reader { tokens: tokens(source), at: 0, lists: HashMap::new() };
    let mut pages = vec![];
    while let Some(token) = reader.next() {
        if token != Token::Word("const".into()) {
            continue;
        }
        let Some(Token::Word(name)) = reader.next() else {
            continue;
        };
        // Past a type annotation, up to the value.
        while reader.at < reader.tokens.len() && !reader.is('=') {
            reader.at += 1;
        }
        reader.at += 1;
        if !reader.is('[') {
            continue;
        }
        reader.at += 1;
        if !reader.is('{') {
            let list = reader.list();
            reader.lists.insert(name, list);
            continue;
        }
        while let Some(token) = reader.next() {
            match token {
                Token::Sign('{') => {
                    let object = reader.object();
                    pages.extend(serde_json::from_value::<Page>(object).ok());
                }
                Token::Sign(']') => break,
                _ => {}
            }
        }
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
        import { X } from "../x"; // "not a value"
        /* const Y = ["y"]; */
        const BOTH = ["one", 'two'];
        export const entries: Entry[] = [
          { id: "a", name: "A \"quoted\"", path: "a", description: "Plain", supportedBrowsers: BOTH, },
          {
            id: "b", name: "B", path: "b",
            description: (preferredBrowser: { title: string }) =>
              `Made for ${preferredBrowser.title}, {really}.`,
            isDebugCommand: true, later: { nested: [1, { x: 2 }] }, count: 1 + 2,
            platforms: ["windows"],
            supportedBrowsers: ["two"],
          },
          { id: "c", name: "C", path: "c", isDeprecated: "maybe" },
          { id: "d", name: "D", path: "d", description: "Привет " + "🙂", supportedBrowsers: UNKNOWN },
        ];
    "#;

    #[test]
    fn the_published_format_is_read() {
        let pages = pages(SAMPLE);
        let ids: Vec<_> = pages.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "d"], "an entry with a wrong type is left out");
        assert_eq!(pages[0].name, "A \"quoted\"");
        assert_eq!(pages[0].supported_browsers, ["one", "two"]);
        assert_eq!(pages[1].description, "Made for {browser}, {really}.");
        assert!(pages[1].is_debug_command && !pages[0].is_debug_command);
        assert_eq!(pages[1].platforms, ["windows"]);
        assert_eq!(pages[2].description, "Привет 🙂");
    }

    #[test]
    fn broken_input_ends() {
        for (end, _) in SAMPLE.char_indices() {
            pages(&SAMPLE[..end]);
        }
        assert!(pages("<html>404</html>").is_empty());
    }
}
