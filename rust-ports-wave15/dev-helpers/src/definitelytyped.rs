//! DefinitelyTyped: find `@types` packages on npm and keep favourites.
use crate::shared::{self, list};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SEARCH: &str = "https://registry.npmjs.org/-/v1/search";
const STORE: &str = "favorites";
const KEY: &str = "dt-favorites";
const TITLE: &str = "Search @Types Packages";
const MOST_FAVORITES: usize = 500;

/// `babel__core` holds the types of `@babel/core`.
fn typed_package(folder: &str) -> String {
    match folder.split_once("__") {
        Some((scope, name)) => format!("@{scope}/{name}"),
        None => folder.to_owned(),
    }
}

/// The part after `@types/`, if it is a name npm accepts.
fn folder(package: &str) -> Option<&str> {
    let name = package.strip_prefix("@types/")?;
    let fits = !name.is_empty() && name.len() <= 214;
    (fits && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-~".contains(&b))).then_some(name)
}

fn found(reply: &Value) -> Option<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    for entry in reply["objects"].as_array()? {
        if let Some(name) = folder(ui::text(&entry["package"], "name")) {
            if !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        }
    }
    Some(names)
}

async fn search(query: &str) -> Result<Vec<String>, String> {
    let text = sdk::encode_component(&format!("@types/{query}"));
    let reply = web::Request::get(format!("{SEARCH}?text={text}&size=30")).json().await?;
    found(&reply).ok_or_else(|| "npm answered in a new format".into())
}

async fn favorites(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "Your favorites could not be read")?;
    Ok(list(&store[KEY]).iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

/// Adds or removes a favourite and says what it did.
async fn toggle(ctx: &ExtensionContext, name: String) -> Result<&'static str, String> {
    let known = favorites(ctx).await?.contains(&name);
    sdk::update_store(ctx, STORE, move |store| {
        if !store[KEY].is_array() {
            store[KEY] = json!([]);
        }
        let Some(saved) = store[KEY].as_array_mut() else { return Ok(()) };
        saved.retain(|old| old != name.as_str());
        if !known {
            if saved.len() >= MOST_FAVORITES {
                return Err(format!("You can keep up to {MOST_FAVORITES} favorites"));
            }
            saved.push(json!(name));
        }
        Ok(())
    })
    .await?;
    Ok(if known { "Removed from Favorites" } else { "Added to Favorites" })
}

fn row(view: &mut ui::View, name: &str, favorite: bool) -> Value {
    let package = format!("@types/{name}");
    let toggle = if favorite { "Remove from Favorites" } else { "Add to Favorites" };
    let actions = vec![
        view.action("Copy Install Command", "copy", format!("npm install -D {package}")),
        view.action(toggle, "favorite", name),
        view.action("Open on Npmx.dev", "open", format!("https://npmx.dev/package/{package}")),
        view.action("Open on Npmjs.com", "open", format!("https://www.npmjs.com/package/{package}")),
        view.action(
            "Open on GitHub",
            "open",
            format!("https://github.com/DefinitelyTyped/DefinitelyTyped/tree/master/types/{name}"),
        ),
    ];
    ui::list_item(name, &typed_package(name), &package, favorite.then_some("\u{2605}"), actions)
}

/// Draws the screen from the state: the query, and the answer to it.
async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let starred = favorites(ctx).await?;
    let mut view = ui::View::default();
    let mut root_actions = vec![];
    let query = ui::text(state, "query").to_owned();
    let children = if query.chars().count() < 2 {
        let rows: Vec<Value> = starred.iter().map(|name| row(&mut view, name, true)).collect();
        if rows.is_empty() {
            let text = "Type at least two characters. Favorites you add will be listed here.";
            vec![shared::nothing("Search @types packages", text, &[])]
        } else {
            vec![ui::section("Favorites", rows)]
        }
    } else {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        root_actions.push(refresh.clone());
        let names: Vec<&str> = list(&state["found"]).iter().filter_map(Value::as_str).collect();
        if let Some(reason) = state["problem"].as_str() {
            vec![shared::nothing("Search failed", reason, &[refresh])]
        } else if names.is_empty() {
            let text = format!("No @types package matches \u{201c}{}\u{201d}", ui::clean_line(&query, 100));
            vec![shared::nothing("No packages found", &text, &[refresh])]
        } else {
            names.into_iter().map(|name| row(&mut view, name, starred.iter().any(|s| s == name))).collect()
        }
    };
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search TypeScript type packages", "__hasServerSearch": true,
               "filtering": false, "actionIds": root_actions}),
        children,
    );
    Ok(shared::finish(view, state, TITLE, root))
}

async fn load(state: &mut Value) {
    let query: String = ui::text(state, "query").trim().chars().take(200).collect();
    state["found"] = json!([]);
    state["problem"] = Value::Null;
    if query.chars().count() < 2 {
        return;
    }
    match search(&query).await {
        Ok(names) => state["found"] = json!(names),
        Err(reason) => state["problem"] = json!(reason),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN | shared::SEARCH => {
            state["query"] = json!(ui::text(payload, "searchText").trim());
            load(state).await;
            show(ctx, state).await
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(ctx, state).await };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, text, "Copied the install command").await,
                "open" => ui::open_url(ctx, text).await,
                "favorite" => {
                    let done = toggle(ctx, text.to_owned()).await?;
                    Ok(shared::with_toast(show(ctx, state).await?, done, true))
                }
                _ => {
                    load(state).await;
                    show(ctx, state).await
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_packages_get_their_real_name() {
        assert_eq!(typed_package("babel__core"), "@babel/core");
        assert_eq!(typed_package("react"), "react");
    }

    #[test]
    fn only_types_packages_are_listed_once() {
        let entry = |name: &str| json!({"package": {"name": name}});
        let reply = json!({"objects": [entry("@types/node"), entry("node"), entry("@types/node"),
            entry("@types/a/../b"), entry("@types/"), {}]});
        assert_eq!(found(&reply), Some(vec!["node".to_owned()]));
        assert_eq!(found(&json!({"error": "x"})), None);
    }
}
