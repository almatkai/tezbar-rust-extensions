//! The headings of the Zod documentation, for Zod 4 and Zod 3.
use crate::{
    kit::{self, text, After, App, Fault, Row, View},
    public::{self, Table},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const FOUR: Table = Table { path: "zod-documentation/src/docs/zod-4.ts", read: read_four };
const THREE: Table = Table { path: "zod-documentation/src/docs/zod-3.ts", read: read_three };

/// The anchor of a heading, as the documentation makes it.
fn anchor(heading: &str) -> String {
    let words = heading.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-");
    words.chars().filter(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || *c == '-').collect()
}

fn below(parent: &str, title: &str) -> String {
    if parent.is_empty() { title.into() } else { format!("{parent} | {title}") }
}

fn row(title: &str, parent: &str, url: String) -> Value {
    json!({"title": if parent.is_empty() { title.into() } else { format!("{title} | {parent}") }, "url": url})
}

/// Zod 4: pages with headings, which are texts or have headings of their own.
fn headings(slug: &str, list: &Value, parent: &str, out: &mut Vec<Value>) {
    for heading in kit::array(list) {
        let title = heading.as_str().unwrap_or_else(|| text(heading, "title"));
        if title.is_empty() {
            continue;
        }
        out.push(row(title, parent, format!("https://zod.dev/{slug}#{}", anchor(title))));
        headings(slug, &heading["headings"], &below(parent, title), out);
    }
}

fn read_four(source: &str) -> Option<Value> {
    let mut out = vec![];
    for page in public::list_in(source)?.as_array()? {
        let (title, slug) = (page["title"].as_str()?, page["slug"].as_str()?);
        out.push(row(title, "", format!("https://zod.dev/{slug}")));
        headings(slug, &page["headings"], title, &mut out);
    }
    (!out.is_empty()).then_some(Value::Array(out))
}

/// Zod 3: only entries without entries below them are places in the page.
fn entries(list: &Value, parent: &str, out: &mut Vec<Value>) {
    for entry in kit::array(list) {
        let title = text(entry, "title");
        if entry["children"].is_array() {
            entries(&entry["children"], &below(parent, title), out);
        } else if !title.is_empty() {
            out.push(row(title, parent, kit::address("https://v3.zod.dev/", &[("id", text(entry, "id"))])));
        }
    }
}

fn read_three(source: &str) -> Option<Value> {
    let mut out = vec![];
    entries(&public::list_in(source)?, "", &mut out);
    (!out.is_empty()).then_some(Value::Array(out))
}

struct Zod;

impl App for Zod {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["version"].is_null() {
            let last = kit::saved(ctx, "version").await;
            screen["version"] = json!(if last == "3" { "3" } else { "4" });
        }
        screen["rows"] = public::table(ctx, if screen["version"] == "3" { &THREE } else { &FOUR }).await?;
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = [("4", "Zod 4"), ("3", "Zod 3")].map(|(value, title)| (value.to_owned(), title.to_owned()));
        Some(kit::choices(view, "Select Zod Version", text(screen, "version"), options.into()))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let version = kit::chosen(payload);
        if verb != "choose" || !matches!(version.as_str(), "3" | "4") || screen["version"] == version.as_str() {
            return Ok(After::Stay);
        }
        screen["version"] = json!(version);
        screen["shown"] = Value::Null;
        // Without a saved choice, the next start simply shows Zod 4.
        let _ = kit::save(ctx, "version", json!(version)).await;
        Ok(After::Reload)
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |row| text(row, "title").to_owned());
        let mut rows: Vec<Value> = vec![];
        for (index, row) in found.into_iter().enumerate() {
            let (title, url) = (text(row, "title"), text(row, "url"));
            let actions = vec![kit::open(view, "Open in Browser", url), kit::copy(view, "Copy to Clipboard", url, "Link copied")];
            rows.push(Row { id: &format!("{index} {url}"), title, icon: kit::icon("document", "blue"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing("Nothing Found", "Try another word or the other version.", &[]));
        }
        ("Zod Docs".into(), kit::list(rows, kit::props(screen, "Search the Zod documentation...", more)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Zod, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_follow_the_documentation() {
        for (heading, id) in [("Why can't libraries  just", "why-cant-libraries-just"), ("  IP blocks (CIDR) ", "ip-blocks-cidr"), ("`.parse()`", "parse"), ("**Update — July 8th, 2025**", "update--july-8th-2025"), ("Привет", "")] {
            assert_eq!(anchor(heading), id, "{heading}");
        }
    }

    #[test]
    fn four_lists_every_heading() {
        let rows = read_four("x = [{title: 'Intro', slug: '', headings: ['Features', {title: 'Needs', headings: ['\"strict\"']}]}] satisfies A[];").unwrap();
        assert_eq!(
            rows,
            json!([
                {"title": "Intro", "url": "https://zod.dev/"},
                {"title": "Features | Intro", "url": "https://zod.dev/#features"},
                {"title": "Needs | Intro", "url": "https://zod.dev/#needs"},
                {"title": "\"strict\" | Intro | Needs", "url": "https://zod.dev/#strict"},
            ])
        );
        assert_eq!(read_four("x = [{title: 1}]"), None);
        assert_eq!(read_four("x = []"), None);
    }

    #[test]
    fn three_lists_only_the_ends() {
        let rows = read_three("x = [{title: 'A', id: 'a', children: [{title: 'B', id: 'b', children: [{title: 'C', id: 'c d'}]}]}, {id: 'z', title: 'Z'}]").unwrap();
        assert_eq!(rows, json!([{"title": "C | A | B", "url": "https://v3.zod.dev/?id=c%20d"}, {"title": "Z", "url": "https://v3.zod.dev/?id=z"}]));
        assert_eq!(read_three("x = ['a']"), None);
    }
}
