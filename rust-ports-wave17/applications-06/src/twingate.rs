//! Twingate: the resources of a network, over the GraphQL interface of its admin console.
use crate::kit::{self, array, text, After, App, Call, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Mutex, MutexGuard},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "twingate";
const PAGE: usize = 100;
const MOST: usize = 2_000;
const SHOWN: usize = 200;
const QUERY: &str = "query Resources($first: Int, $after: String) { resources(first: $first, after: $after) { \
    edges { node { id name alias address { value } remoteNetwork { name } } } pageInfo { hasNextPage endCursor } } }";

/// What happened, for "Export Debug Logs". It lives as long as the open command and never holds the key.
fn log() -> MutexGuard<'static, VecDeque<String>> {
    static LINES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
    LINES.lock().unwrap_or_else(|e| e.into_inner())
}

fn note(level: &str, message: &str, data: Value) {
    let time = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let data = if data.is_null() { String::new() } else { format!(" | {data}") };
    let mut lines = log();
    lines.push_back(format!("[{time}] [{level}] {message}{data}"));
    while lines.len() > 500 {
        lines.pop_front();
    }
}

fn resource(node: &Value) -> Option<Value> {
    let id = Some(text(node, "id")).filter(|id| !id.is_empty())?;
    let line = |value: &Value| ui::clean_line(value.as_str().unwrap_or_default(), 500);
    let (address, alias) = (line(&node["address"]["value"]), line(&node["alias"]));
    let target = if alias.is_empty() { &address } else { &alias };
    let url = if target.contains("://") { target.clone() } else { format!("http://{target}") };
    Some(json!({"id": id, "name": line(&node["name"]), "address": address, "alias": alias, "network": line(&node["remoteNetwork"]["name"]), "url": url}))
}

async fn resources(call: Call<'_>) -> Result<Vec<Value>, Fault> {
    let key = kit::key(call.preferences(), "apiKey", "Twingate API key")?;
    let url = format!("{}/api/graphql/", kit::server(call.preferences(), "networkUrl", "network URL", "", false)?);
    let (mut all, mut after) = (vec![], Value::Null);
    while all.len() < MOST {
        let body = json!({"query": QUERY, "variables": {"first": PAGE, "after": after}});
        let reply = kit::judge(kit::read(|| Request::post(&url, body.clone()).header("X-API-KEY", &key)).await?, "Twingate")?;
        if let Some(error) = array(&reply["errors"]).first() {
            let said = ui::clean_line(&text(error, "message").replace(&key, "[hidden]"), 300);
            return Err(Fault::titled("Twingate Refused", format!("Twingate says: {said}")));
        }
        let page = &reply["data"]["resources"];
        let edges = page["edges"].as_array().ok_or_else(|| kit::unreadable("Twingate"))?;
        all.extend(edges.iter().filter_map(|edge| resource(&edge["node"])));
        let next = &page["pageInfo"]["endCursor"];
        // The same place again would never end.
        if page["pageInfo"]["hasNextPage"] != true || !next.is_string() || *next == after || edges.is_empty() {
            break;
        }
        after = next.clone();
    }
    all.truncate(MOST);
    Ok(all)
}

/// Whether every word of the search is somewhere in the resource.
fn matches(resource: &Value, query: &str) -> bool {
    let all = ["name", "address", "network", "alias"].map(|name| text(resource, name)).join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

fn names(value: &Value) -> HashSet<&str> {
    array(value).iter().map(|favorite| text(favorite, "id")).collect()
}

/// An entry of the store as a list that can be changed.
fn rows<'a>(store: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>, String> {
    let store = store.as_object_mut().ok_or("The saved favorites are damaged")?;
    let entry = store.entry(name).or_insert_with(|| json!([]));
    entry.as_array_mut().ok_or_else(|| "The saved favorites are damaged".into())
}

struct Twingate<'a>(&'a str);

impl Twingate<'_> {
    fn recent(&self) -> bool {
        self.0 == "recent-resources"
    }

    async fn saved(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let store = sdk::read_store(call.ctx, STORE).await?;
        screen["favorites"] = json!(array(&store["favorites"]));
        if self.recent() {
            screen["resources"] = json!(array(&store["recents"]));
        }
        Ok(())
    }
}

impl App for Twingate<'_> {
    fn home(&self, call: Call) -> Value {
        note("INFO", if self.recent() { "Recent resources opened" } else { "Search opened" }, Value::Null);
        // "Open Main Search" hands over the name of a resource.
        json!({"server": !self.recent(), "query": ui::clean_line(text(&call.payload["launchContext"], "searchText"), 300)})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        self.saved(call, screen).await?;
        if self.recent() {
            return Ok(());
        }
        match resources(call).await {
            Ok(found) => {
                note("INFO", "Resources fetched", json!({"count": found.len()}));
                screen["resources"] = json!(found);
                Ok(())
            }
            Err(fault) => {
                note("ERROR", "Resources could not be fetched", json!({"error": fault.title}));
                Err(fault)
            }
        }
    }

    async fn search(&self, _call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if screen["debug"] == true {
            note("DEBUG", "Searched", json!({"letters": text(screen, "query").chars().count()}));
        }
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        self.page(call.preferences(), screen, view)
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(&data, "id").to_owned();
        if screen["debug"] == true {
            note("DEBUG", "Action", json!({"action": verb}));
        }
        match verb {
            "visit" => {
                ui::open_url(call.ctx, text(&data, "url")).await?;
                note("INFO", "Resource opened", json!({"id": id}));
                let mut entry = data;
                entry["time"] = json!(kit::now());
                let remember = move |store: &mut Value| {
                    let recents = rows(store, "recents")?;
                    recents.retain(|recent| recent["id"] != id.as_str());
                    recents.insert(0, entry);
                    recents.truncate(50);
                    Ok(())
                };
                kit::change(call.ctx, STORE, remember).await?;
                self.saved(call, screen).await?;
                Ok(After::Redraw)
            }
            "favorite" => {
                let name = data["name"].clone();
                let toggle = move |store: &mut Value| {
                    let favorites = rows(store, "favorites")?;
                    let before = favorites.len();
                    favorites.retain(|favorite| favorite["id"] != id.as_str());
                    let added = favorites.len() == before;
                    if added {
                        favorites.push(json!({"id": id, "name": name, "time": kit::now()}));
                    }
                    Ok(added)
                };
                let added = kit::change(call.ctx, STORE, toggle).await?;
                self.saved(call, screen).await?;
                Ok(After::Said(if added { "Added to Favorites" } else { "Removed from Favorites" }.into()))
            }
            "clear" => {
                let question = "This forgets your favorites and the recently opened resources on this computer. Nothing changes in Twingate.";
                if !kit::confirm(call.ctx, "Clear all saved data?", question, "Clear").await? {
                    return Ok(After::Stay);
                }
                let clear = |store: &mut Value| {
                    *store = json!({});
                    Ok(())
                };
                kit::change(call.ctx, STORE, clear).await?;
                self.saved(call, screen).await?;
                Ok(After::Said("Favorites and recent resources cleared".into()))
            }
            "debug" => {
                let on = screen["debug"] != true;
                screen["debug"] = json!(on);
                note("INFO", if on { "Debug mode on" } else { "Debug mode off" }, Value::Null);
                Ok(After::Said(if on { "Debug mode is on" } else { "Debug mode is off" }.into()))
            }
            "logs" => {
                let (count, lines) = {
                    let lines = log();
                    (lines.len(), Vec::from(lines.clone()).join("\n"))
                };
                kit::copy(call.ctx, &lines).await?;
                Ok(After::Said(format!("{} copied to the clipboard", kit::count(count, "log line"))))
            }
            "main" => {
                let launch = json!({"commandName": "search-resources", "launchContext": {"searchText": data["name"]}});
                ui::checked(call.ctx.host("host.window.launchCommand", launch).await?, "Tezbar could not open the search")?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Twingate<'_> {
    fn page(&self, preferences: &Value, screen: &Value, view: &mut View) -> Page {
        let bind = |view: &mut View, name: &str, default: &str| {
            let keys = text(preferences, name).trim();
            kit::shortcut(view, if keys.is_empty() { default } else { keys });
        };
        let mut shared = vec![];
        if !self.recent() {
            shared.push(view.action("Refresh Resources", "refresh", Value::Null));
            bind(view, "shortcutRefreshResources", "cmd+r");
        }
        shared.push(view.action(if self.recent() { "Clear Recent Resources" } else { "Clear All Data" }, "clear", Value::Null));
        kit::danger(view);
        bind(view, "shortcutClearData", "cmd+shift+x");
        shared.push(view.action(if screen["debug"] == true { "Debug Mode: On" } else { "Debug Mode: Off" }, "debug", Value::Null));
        bind(view, "shortcutDebugMode", "cmd+shift+d");
        shared.push(view.action("Export Debug Logs", "logs", Value::Null));
        bind(view, "shortcutExportLogs", "cmd+shift+l");

        let favorites = names(&screen["favorites"]);
        let query = text(screen, "query");
        let mut found: Vec<&Value> = array(&screen["resources"]).iter().filter(|one| self.recent() || matches(one, query)).collect();
        if !self.recent() {
            found.sort_by_cached_key(|one| (!favorites.contains(text(one, "id")), text(one, "name").to_lowercase()));
        }
        let total = found.len();
        let rows: Vec<Value> = found
            .into_iter()
            .take(SHOWN)
            .map(|one| {
                let favorite = favorites.contains(text(one, "id"));
                let (address, alias) = (text(one, "address"), text(one, "alias"));
                let entry = json!({"id": one["id"], "name": one["name"], "address": address, "alias": alias, "network": one["network"], "url": one["url"]});
                let mut actions = vec![view.action("Open in Browser", "visit", entry)];
                if self.recent() {
                    actions.push(view.action("Open Main Search", "main", json!({"name": one["name"]})));
                    bind(view, "shortcutOpenMainSearch", "cmd+o");
                }
                let title = if favorite { "Remove from Favorites" } else { "Add to Favorites" };
                actions.push(view.action(title, "favorite", json!({"id": one["id"], "name": one["name"]})));
                bind(view, "shortcutToggleFavorite", "cmd+f");
                for (title, field, setting, default) in [
                    ("Copy URL", "url", "shortcutCopyUrl", "cmd+c"),
                    ("Copy Address", "address", "shortcutCopyAddress", "cmd+shift+c"),
                    ("Copy Alias", "alias", "shortcutCopyAlias", "cmd+opt+c"),
                    ("Copy Resource Name", "name", "shortcutCopyName", "cmd+shift+opt+c"),
                ] {
                    if !text(one, field).is_empty() {
                        actions.push(view.action(title, "copy", text(one, field)));
                        bind(view, setting, default);
                    }
                }
                actions.extend(shared.iter().cloned());
                let subtitle = if alias.is_empty() { address.to_owned() } else { format!("{address} → {alias}") };
                let mut accessories = vec![kit::note(text(one, "network"))];
                if self.recent() {
                    accessories.push(kit::note(one["time"].as_i64().map(kit::ago).unwrap_or_default()));
                }
                Row {
                    id: text(one, "id"),
                    title: text(one, "name"),
                    subtitle: &subtitle,
                    icon: if favorite { kit::icon("★", "yellow") } else { kit::icon("◎", "blue") },
                    accessories,
                    keywords: [address, alias, text(one, "network")].iter().filter(|word| !word.is_empty()).map(|word| (*word).to_owned()).collect(),
                    actions,
                }
                .build()
            })
            .collect();
        let children = if rows.is_empty() {
            let (title, hint) = match (self.recent(), query.trim().is_empty()) {
                (true, _) => ("No Recent Resources", "Resources you open appear here."),
                (false, true) => ("No Resources Found", "This Twingate network has no resources yet."),
                (false, false) => ("No Resources Found", "Try other words."),
            };
            vec![ui::empty("List.EmptyView", title, hint, &shared)]
        } else if total > SHOWN {
            vec![ui::section(&format!("The First {SHOWN} of {total}. Search to See Others"), rows)]
        } else {
            rows
        };
        if self.recent() {
            return Page::new("Recent Resources", kit::list(children, json!({"searchBarPlaceholder": "Search recent resources"})));
        }
        Page::new("Resources", kit::list(children, kit::searching(query, "Search by name, address, network or alias")))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Twingate(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_opens_at_its_alias() {
        let node = |address: &str, alias: Value| resource(&json!({"id": "1", "name": "Wiki", "address": {"value": address}, "alias": alias, "remoteNetwork": {"name": "Office"}})).unwrap();
        assert_eq!(node("10.0.0.5", Value::Null)["url"], "http://10.0.0.5");
        assert_eq!(node("10.0.0.5", json!("wiki.int"))["url"], "http://wiki.int");
        assert_eq!(node("https://a.int", Value::Null)["url"], "https://a.int");
        assert_eq!(resource(&json!({"name": "x"})), None);
        assert_eq!(resource(&Value::Null), None);
    }

    #[test]
    fn every_word_has_to_match() {
        let one = json!({"name": "Вики", "address": "10.0.0.5", "network": "Office", "alias": "wiki.int"});
        for (query, wanted) in [("", true), ("вики OFFICE", true), ("int 10.0", true), ("вики home", false)] {
            assert_eq!(matches(&one, query), wanted, "{query}");
        }
    }

    #[test]
    fn a_damaged_store_is_an_error() {
        assert!(rows(&mut json!([]), "recents").is_err() && rows(&mut json!({"recents": 1}), "recents").is_err());
        assert!(rows(&mut json!({}), "recents").unwrap().is_empty());
    }
}
