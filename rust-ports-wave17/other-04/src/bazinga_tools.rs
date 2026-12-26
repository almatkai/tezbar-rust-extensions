//! Bazinga Tools: opens a tool of bazinga.tools by its name.
//!
//! The list the original downloaded, `tools.json`, is gone. The home page of the site names the
//! same tools under the same categories, so it is read from there.
use crate::kit::{self, After, App, Fault, Row, View};
use crate::markup::{self, Piece};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://bazinga.tools";

/// Every category is a headline, and every tool a name, a sentence and a link below it.
fn tools(page: &str) -> Vec<Value> {
    let (mut found, mut category, mut words) = (vec![], String::new(), Vec::<String>::new());
    let mut in_headline = false;
    for piece in markup::pieces(page) {
        match piece {
            Piece::Open("h2", _) => {
                in_headline = true;
                category.clear();
            }
            Piece::Close("h2") => {
                in_headline = false;
                words.clear();
            }
            Piece::Text(text) if in_headline => category.push_str(&markup::decode(text)),
            Piece::Text(text) => words.push(ui::clean_line(&markup::decode(text), 300)),
            Piece::Open("a", raw) => {
                let path = markup::attribute(raw, "href").filter(|path| is_tool(path));
                words.retain(|word| !word.is_empty());
                if let (Some(path), Some(title)) = (path, words.first()) {
                    let about = words.get(1).cloned().unwrap_or_default();
                    found.push(json!({"path": path, "title": title, "about": about, "category": ui::clean_line(&category, 100)}));
                }
            }
            // The words on the button of a tool are not the name of the next one.
            Piece::Close("a") => words.clear(),
            _ => {}
        }
    }
    found.truncate(500);
    found
}

fn is_tool(path: &str) -> bool {
    let name = path.strip_prefix("/tools/").unwrap_or_default();
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b))
}

struct Bazinga;

impl App for Bazinga {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let reply = web::Request::get(format!("{SITE}/")).follow().send().await?;
        if !reply.ok() {
            return Err(kit::refused(reply.status, "Bazinga.tools"));
        }
        let found = tools(&reply.text());
        if found.is_empty() {
            return Err(kit::unreadable("Bazinga.tools").link("Open Bazinga.tools", SITE));
        }
        screen["tools"] = json!(found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for tool in kit::array(&screen["tools"]) {
            let url = format!("{SITE}{}", kit::text(tool, "path"));
            let actions = vec![kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy URL", &url, "URL copied"), kit::refresh(view)];
            let row = Row { id: &url, title: kit::text(tool, "title"), subtitle: kit::text(tool, "about"), icon: kit::icon("globe", "blue"), actions, ..Row::default() };
            rows.push((kit::text(tool, "category").to_owned(), row.build()));
        }
        ("Bazinga Tools".into(), kit::list(kit::sections(rows), json!({"searchBarPlaceholder": "Filter tools by name"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Bazinga, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_page_names_the_tools() {
        let page = "<nav><a href='/'>Home</a></nav><h1>Hi</h1><section><h2 class=x>Format&amp;ters</h2><div><div>SQL &lt;3</div><div>Tidy</div></div>\
            <a href=\"/tools/sql\"><button>Open Tool</button></a><div>Только имя</div><a href='/tools/b-2'>Open</a><a href='https://evil.org'>x</a></section>\
            <h2>Other</h2><div>Bad</div><a href='/tools/../x?y'>Open</a>";
        let found = tools(page);
        assert_eq!(found, [
            json!({"path": "/tools/sql", "title": "SQL <3", "about": "Tidy", "category": "Format&ters"}),
            json!({"path": "/tools/b-2", "title": "Только имя", "about": "", "category": "Format&ters"}),
        ]);
        assert!(tools("").is_empty() && tools("<h2><a href='/tools/x'>").is_empty());
    }
}
