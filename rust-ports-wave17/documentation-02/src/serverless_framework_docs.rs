//! The pages of the Serverless Framework documentation.
use crate::{
    kit::{self, text, App, Fault, Row, View},
    public::{self, Table},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const TABLE: Table = Table { path: "serverless-framework-docs/src/documentation/latest.json", read };

/// The file is one object with a list of pages for every section; it becomes one list, with the
/// sections in the order of the file.
fn read(source: &str) -> Option<Value> {
    let file: Value = serde_json::from_str(source).ok()?;
    let mut sections: Vec<(&String, &Value)> = file.as_object()?.iter().collect();
    sections.sort_by_key(|(name, _)| source.find(&format!("{}: [", json!(name))));
    let mut out = vec![];
    for (section, pages) in sections {
        for page in pages.as_array()? {
            out.push(json!({"section": section, "title": page["title"].as_str()?, "subtitle": text(page, "subtitle"), "url": page["url"].as_str()?}));
        }
    }
    (!out.is_empty()).then_some(Value::Array(out))
}

struct Serverless;

impl App for Serverless {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["rows"] = public::table(ctx, &TABLE).await?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let words = |row: &Value| ["title", "subtitle", "section"].map(|name| text(row, name)).join(" ");
        let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), words);
        let mut rows = vec![];
        for (index, row) in found.into_iter().enumerate() {
            let url = text(row, "url");
            let actions = vec![kit::open(view, "Open in Browser", url), kit::copy(view, "Copy URL", url, "URL copied")];
            let line = Row { id: &format!("{index} {url}"), title: text(row, "title"), subtitle: text(row, "subtitle"), icon: kit::icon("document", "red"), actions, ..Row::default() };
            rows.push((text(row, "section").to_owned(), line.build()));
        }
        let mut parts = kit::sections(rows);
        if parts.is_empty() {
            parts.push(kit::nothing("Nothing Found", "Try another word.", &[]));
        }
        ("Serverless Framework Docs".into(), kit::list(parts, kit::props(screen, "Search the documentation...", more)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Serverless, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keep_the_order_of_the_file() {
        let rows = read("{\n  \"Б\": [{\"title\": \"One\", \"subtitle\": \"x\", \"url\": \"https://e.org/1\"}],\n  \"A\": [\n    {\"title\": \"Two\", \"url\": \"https://e.org/2\"}]\n}").unwrap();
        let sections: Vec<&str> = kit::array(&rows).iter().map(|row| text(row, "section")).collect();
        assert_eq!(sections, ["Б", "A"]);
        for bad in ["", "[]", "{}", "{\"a\": 1}", "{\"a\": [{\"title\": 1}]}", "{\"a\": [5]}"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
