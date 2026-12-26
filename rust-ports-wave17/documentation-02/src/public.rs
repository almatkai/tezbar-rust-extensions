//! Tables that the originals carry in their own source. They are read from the public repository
//! at a fixed revision and kept in the extension's folder after the first download.
use crate::kit::{self, Fault};
use serde_json::{Map, Value};
use std::{iter::Peekable, path::Path, str::Chars};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::Request;

/// One revision of the original extensions, so its files never change.
const UPSTREAM: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions";
const LIMIT: usize = 1024 * 1024;
const DEPTH: usize = 40;

/// A file that never changes, and how to read it. `None` means it is not what it should be; such
/// a file is neither used nor kept.
pub struct Table {
    /// Its path in the repository of the originals.
    pub path: &'static str,
    pub read: fn(&str) -> Option<Value>,
}

/// The table, from the extension's folder or the network.
pub async fn table(ctx: &ExtensionContext, table: &Table) -> Result<Value, Fault> {
    let name = table.path.rsplit('/').next().unwrap_or(table.path);
    let file = ctx.paths.data_dir.join("tables").join(name);
    let (kept, read) = (file.clone(), table.read);
    if let Some(value) = kit::blocking(move || std::fs::read_to_string(kept).ok().and_then(|text| read(&text))).await? {
        return Ok(value);
    }
    let url = format!("{UPSTREAM}/{}", table.path);
    let reply = kit::read(|| Request::get(&url).follow().limit(LIMIT)).await.map_err(|error| Fault::titled("No Connection", error))?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, "GitHub"));
    }
    kit::blocking(move || {
        let text = reply.text();
        let value = read(&text).ok_or_else(|| kit::unreadable("GitHub"))?;
        // Without a place to keep it, the file is simply read again the next time.
        let _ = keep(&file, &text);
        Ok(value)
    })
    .await?
}

fn keep(file: &Path, text: &str) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(file);
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    std::io::Write::write_all(&mut temp, text.as_bytes())?;
    temp.persist(file)?;
    Ok(())
}

/// The first list in a TypeScript file, for example of `export const rows = [ … ] satisfies Row[];`.
/// Only data is read; nothing is ever run.
pub fn list_in(source: &str) -> Option<Value> {
    let start = source.find("= [")? + 2;
    Reader(source.get(start..)?.chars().peekable()).value(0)
}

struct Reader<'a>(Peekable<Chars<'a>>);

impl Reader<'_> {
    /// Skips spaces and comments.
    fn space(&mut self) -> Option<()> {
        loop {
            if self.0.next_if(|c| c.is_whitespace()).is_some() {
                continue;
            }
            if self.0.peek() != Some(&'/') {
                return Some(());
            }
            self.0.next();
            match self.0.next()? {
                '/' => while self.0.next().is_some_and(|c| c != '\n') {},
                '*' => {
                    let mut star = false;
                    loop {
                        let c = self.0.next()?;
                        if star && c == '/' {
                            break;
                        }
                        star = c == '*';
                    }
                }
                _ => return None,
            }
        }
    }

    fn eat(&mut self, wanted: char) -> bool {
        self.0.next_if_eq(&wanted).is_some()
    }

    fn string(&mut self) -> Option<String> {
        let quote = self.0.next().filter(|c| matches!(c, '"' | '\''))?;
        let mut out = String::new();
        loop {
            match self.0.next()? {
                c if c == quote => return Some(out),
                '\n' => return None,
                '\\' => match self.0.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    c @ ('"' | '\'' | '\\' | '/') => out.push(c),
                    _ => return None,
                },
                c => out.push(c),
            }
        }
    }

    fn word(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.0.next_if(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '-')) {
            out.push(c);
        }
        out
    }

    /// After an entry: true at the end, false when another may follow.
    fn ends(&mut self, end: char) -> Option<bool> {
        self.space()?;
        let comma = self.eat(',');
        self.space()?;
        if self.eat(end) {
            return Some(true);
        }
        comma.then_some(false)
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > DEPTH {
            return None;
        }
        self.space()?;
        match self.0.peek()? {
            '[' => {
                self.0.next();
                let mut out = vec![];
                self.space()?;
                if self.eat(']') {
                    return Some(Value::Array(out));
                }
                loop {
                    out.push(self.value(depth + 1)?);
                    if self.ends(']')? {
                        return Some(Value::Array(out));
                    }
                }
            }
            '{' => {
                self.0.next();
                let mut out = Map::new();
                self.space()?;
                if self.eat('}') {
                    return Some(Value::Object(out));
                }
                loop {
                    let name = if matches!(self.0.peek()?, '"' | '\'') { self.string()? } else { self.word() };
                    self.space()?;
                    if name.is_empty() || !self.eat(':') {
                        return None;
                    }
                    out.insert(name, self.value(depth + 1)?);
                    if self.ends('}')? {
                        return Some(Value::Object(out));
                    }
                }
            }
            '"' | '\'' => self.string().map(Value::String),
            _ => serde_json::from_str(&self.word()).ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lists_in_source_files_are_read() {
        let source = "import x from \"./x\";\nexport const rows: Row[] = [\n  // first\n  { a: 'it\\'s', \"b\": [\"п 👋\", '\"q\"',], n: 1 }, /* * */\n  [],\n  {},\n] satisfies Row[];\nmore(";
        assert_eq!(list_in(source), Some(json!([{"a": "it's", "b": ["п 👋", "\"q\""], "n": 1}, [], {}])));
    }

    #[test]
    fn code_and_broken_lists_are_refused() {
        for bad in ["", "const a = 1", "x = [", "x = [a()]", "x = [1 2]", "x = [{a}]", "x = [{: 1}]", "x = ['a", "x = [\"a\nb\"]", "x = [/* ]", "x = [`a`]", "x = [\"\\x41\"]", "x = [,]"] {
            assert_eq!(list_in(bad), None, "{bad}");
        }
        assert_eq!(list_in(&format!("x = {}", "[".repeat(100_000))), None);
    }
}
