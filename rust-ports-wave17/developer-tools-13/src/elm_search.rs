//! Elm packages by name, and the search of klaftertief.github.io by type, author, package or module.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const PACKAGES: &str = "https://package.elm-lang.org/search.json";
const STORE: &str = "strategy";

/// Value, title, example and the word that the search page wants before the query.
const KINDS: [(&str, &str, &str, &str); 4] = [
    ("signature", "Type Signature", "String -> Maybe Int", ""),
    ("author", "Author", "elm", "user:"),
    ("packageName", "Package Name", "core", "package:"),
    ("moduleName", "Module Name", "String", "module:"),
];

fn kind(name: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    KINDS.into_iter().find(|kind| kind.0 == name).unwrap_or(KINDS[0])
}

fn package_url(package: &Value, dark: bool) -> String {
    let host = if dark { "dark.elm.dmy.fr" } else { "package.elm-lang.org" };
    let part = |raw: &str| raw.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/");
    format!("https://{host}/packages/{}/{}/", part(text(package, "name")), sdk::encode_component(text(package, "version")))
}

struct Elm {
    types: bool,
    dark: bool,
}

impl App for Elm {
    fn home(&self, _: &Value) -> Value {
        if self.types { json!({"kind": "form"}) } else { kit::listing("names", json!({})) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.types {
            // Without a readable memory the form starts as it does the first time.
            let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            let same = store["useSameStrategy"] == true;
            screen["same"] = json!(same);
            screen["type"] = json!(kind(if same { text(&store, "searchType") } else { "" }).0);
            return Ok(());
        }
        let reply = kit::read(|| Request::get(PACKAGES).follow().limit(16 * 1024 * 1024)).await?;
        let rows = kit::listed(kit::judge(reply, "The Elm package site")?, "The Elm package site")?;
        let one = |row: &Value| json!({"name": ui::clean_line(text(row, "name"), 300), "summary": ui::clean_line(text(row, "summary"), 300), "version": ui::clean_line(text(row, "version"), 60)});
        screen["rows"] = rows.iter().filter(|row| !text(row, "name").is_empty()).map(one).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if self.types {
            let kind = kind(text(screen, "type"));
            let submit = view.submit("Search", "search", Value::Null);
            let options: Vec<Value> = KINDS.iter().map(|kind| json!([kind.0, kind.1])).collect();
            let fields = vec![
                kit::field("TextField", "query", kind.1, screen, json!(""), json!({"placeholder": kind.2})),
                kit::field("Dropdown", "searchType", "Search by", &Value::Null, json!(kind.0), json!({"value": kind.0, "options": options, "actionId": kit::live(view, "kind")})),
                kit::field("Checkbox", "sameSearchStrategy", "", screen, screen["same"].clone(), json!({"label": "Use same search strategy next time"})),
            ];
            return Page::new("Search Types", kit::form(fields, vec![submit]));
        }
        let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "name"), text(row, "summary")));
        let mut children = vec![];
        for row in rows {
            let mut actions = vec![];
            kit::link(view, &mut actions, "Open in Browser", &package_url(row, self.dark));
            let other = if self.dark { "Open in Browser in Light Mode" } else { "Open in Browser in Dark Mode" };
            kit::link(view, &mut actions, other, &package_url(row, !self.dark));
            let name = text(row, "name");
            children.push(Row { id: name, title: name, subtitle: text(row, "summary"), accessories: vec![kit::note(text(row, "version"))], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children.push(kit::nothing(screen, "No Packages", "The package site listed nothing.", &ids));
        }
        Page::new("Search Package Name", kit::searchable(screen, "Search by name...", hidden, children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "kind" => {
                screen["type"] = json!(kind(kit::given(payload, "value")).0);
                Ok(After::Redraw)
            }
            "search" => {
                let query = kit::given(payload, "query");
                if query.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("query", "Enter something to look for".into())]));
                }
                let (kind, same) = (kind(kit::given(payload, "searchType")), kit::ticked(payload, "sameSearchStrategy"));
                let url = kit::address("https://klaftertief.github.io/elm-search", &[("q", &format!("{}{query}", kind.3))]);
                ui::open_url(ctx, &url).await?;
                let saved = sdk::update_store(ctx, STORE, move |store| {
                    store["useSameStrategy"] = json!(same);
                    if same {
                        store["searchType"] = json!(kind.0);
                    }
                    Ok(())
                });
                saved.await.map_err(|error| Fault::titled("Choice Not Saved", error))?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Elm { types: command == "typeSearch", dark: payload["preferences"]["theme"] == "dark" };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_name_the_version() {
        let package = json!({"name": "elm/core", "version": "1.0.5"});
        assert_eq!(package_url(&package, false), "https://package.elm-lang.org/packages/elm/core/1.0.5/");
        assert_eq!(package_url(&package, true), "https://dark.elm.dmy.fr/packages/elm/core/1.0.5/");
        assert_eq!(package_url(&json!({"name": "a/../b?", "version": "1#"}), false), "https://package.elm-lang.org/packages/a/../b%3F/1%23/");
        assert_eq!((kind("author").3, kind("nonsense").0), ("user:", "signature"));
    }
}
