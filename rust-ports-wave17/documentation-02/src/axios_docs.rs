//! The pages of the Axios documentation.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Section, title and the last part of the address.
const PAGES: [(&str, &str, &str); 14] = [
    ("Getting Started", "Introduction", "intro"),
    ("Getting Started", "Example", "example"),
    ("Getting Started", "POST Requests", "post_example"),
    ("Axios API", "Axios API", "api_intro"),
    ("Axios API", "The Axios Instance", "instance"),
    ("Axios API", "Request Config", "req_config"),
    ("Axios API", "Response Schema", "res_schema"),
    ("Axios API", "Config Defaults", "config_defaults"),
    ("Axios API", "Interceptors", "interceptors"),
    ("Axios API", "Handling Errors", "handling_errors"),
    ("Axios API", "Cancellation", "cancellation"),
    ("Axios API", "URL-Encoding Bodies", "urlencoded"),
    ("Axios API", "Multipart Bodies", "multipart"),
    ("Other", "Notes", "notes"),
];

struct Axios;

impl App for Axios {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (section, title, page) in PAGES {
            if !kit::matches(kit::text(screen, "query"), title) {
                continue;
            }
            let url = format!("https://axios-http.com/docs/{page}");
            let actions = vec![kit::open(view, "Open in Browser", &url), kit::copy(view, "Copy URL", &url, "URL copied")];
            rows.push((section.to_owned(), Row { id: page, title, icon: kit::icon("document", "purple"), actions, ..Row::default() }.build()));
        }
        let mut parts = kit::sections(rows);
        if parts.is_empty() {
            parts.push(kit::nothing("Nothing Found", "Try another word.", &[]));
        }
        ("Axios Docs".into(), kit::list(parts, kit::props(screen, "Search the documentation...", false)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Axios, ctx, command, op, payload, state).await
}
