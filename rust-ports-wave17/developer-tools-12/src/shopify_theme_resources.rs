//! References for people who build Shopify themes. The entries come from the original's own file at
//! a fixed revision; it is fetched once and kept in the extension's folder.
use crate::{files::{self, Public}, kit::{self, text, After, App, Fault, Page, Row, View}};
use serde_json::{json, Map, Value};
use std::{iter::Peekable, str::Chars};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const SOURCE: Public = Public {
    name: "shopify-docs.ts",
    path: "shopify-theme-resources/src/docs.ts",
    limit: 1024 * 1024,
    good: |raw| entries(raw).is_some_and(|rows| rows.len() >= 20),
};
const DEPTH: usize = 12;

/// Reads the plain values of a script: lists, objects, texts, numbers and words such as `true`.
/// Anything that would have to be run ends the reading.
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
            '"' | '\'' | '`' => self.quoted().map(Value::String),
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
                    '\n' => {}
                    // Numbered characters do not occur in the file.
                    'u' | 'x' | '0'..='9' => return None,
                    other => all.push(other),
                },
                // A text with a calculated part.
                '$' if mark == '`' && self.0.peek() == Some(&'{') => return None,
                c => all.push(c),
            }
        }
    }
}

/// The entries in the script, each with the heading of its section.
fn entries(raw: &str) -> Option<Vec<Value>> {
    let (_, list) = raw.split_once("docList: DocType[] =")?;
    let list = Script(list.chars().peekable()).value(DEPTH)?;
    let mut all = vec![];
    for section in kit::array(&list).iter().map(|entry| &entry["section"]) {
        for item in kit::array(&section["items"]) {
            all.push(json!({
                "section": text(section, "sectionTitle"), "title": text(item, "title"), "url": text(item, "url"),
                "words": kit::strings(&item["keyword"]).join(" "), "about": text(item, "description"), "example": text(item, "example"),
            }));
        }
    }
    Some(all)
}

struct Shopify;

impl App for Shopify {
    fn home(&self, _: &Value) -> Value {
        kit::listing("docs", json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let raw = files::public(&ctx.paths.data_dir, &SOURCE).await?;
        screen["rows"] = entries(&raw).ok_or_else(|| kit::unreadable("The file server"))?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "title"), text(row, "words")));
        let mut rows = vec![];
        for entry in found {
            let (title, example) = (text(entry, "title"), text(entry, "example"));
            let mut actions = vec![];
            kit::link(view, &mut actions, "Open in Browser", text(entry, "url"));
            let mut markdown = text(entry, "about").to_owned();
            if !example.is_empty() {
                actions.push(kit::copy(view, "Copy Setting", example, "Copied"));
                markdown = format!("{markdown}\n\n{}", kit::fenced("json", example.trim_matches('\n')));
            }
            let id = format!("{} {title}", text(entry, "section"));
            let mut row = Row { id: &id, title, icon: kit::icon("raycast-document", "green"), actions, ..Row::default() }.build();
            kit::aside(&mut row, &markdown);
            rows.push((text(entry, "section").to_owned(), row));
        }
        let ids = if rows.is_empty() { vec![kit::refresh(view)] } else { vec![] };
        let children = if rows.is_empty() { vec![kit::nothing(screen, "No Entries", "", &ids)] } else { kit::sections(rows) };
        let mut root = kit::searchable(screen, "Type to filter the search results", hidden, children);
        root["props"]["isShowingDetail"] = json!(true);
        Page::new("Shopify Theme Resources", root)
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Shopify, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Option<Value> {
        Script(raw.chars().peekable()).value(DEPTH)
    }

    #[test]
    fn plain_values_are_read() {
        assert_eq!(read(r#" { a: [1, true, "x\"y",], 'b c': `l\n\`z\` {{ v }} $5`, } ;"#).unwrap(), json!({"a": [1, true, "x\"y"], "b c": "l\n`z` {{ v }} $5"}));
        for bad in ["", "[", "[1 2]", "{a 1}", "{: 1}", "`${run()}`", "run()", "\"x", "[\"\\u0041\"]", "{a: b}", &"[".repeat(100_000)] {
            assert!(read(bad).is_none(), "{:.20}", bad);
        }
    }

    #[test]
    fn sections_become_rows() {
        let raw = "import x;\nexport const docList: DocType[] = [\n { section: { sectionTitle: \"Основы\", items: [{ title: \"A\", url: \"https://a.example\", keyword: [\"k\", \"m n\"], description: \"d\" }, {}] } }, {} ];";
        let rows = entries(raw).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], json!({"section": "Основы", "title": "A", "url": "https://a.example", "words": "k m n", "about": "d", "example": ""}));
        assert!(entries("<html>").is_none());
    }
}
