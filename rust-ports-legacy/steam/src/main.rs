mod service;

use reqwest::Url;
use serde_json::{json, Map, Value};
use service::{app_id, profile_url, rows, text, Steam, COMMUNITY, STORE};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const COMMANDS: &[&str] = &["steam", "my-games", "most-played", "search-users"];
const TITLES: &[&str] = &[
    "Search Games",
    "My Games",
    "Most Played Games",
    "Search Users",
];
const STORAGE: &str = "steam";

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn game_url(id: u64) -> String {
    format!("{STORE}app/{id}/")
}

fn community_search_url(query: &str) -> String {
    let mut url =
        Url::parse(&format!("{COMMUNITY}search/users/")).expect("fixed Steam search page");
    url.set_fragment(Some(&sdk::encode_component(query)));
    url.into()
}

fn game_name(row: &Value) -> String {
    let name = text(row, "name");
    if name.is_empty() {
        format!("App {}", row["id"])
    } else {
        name.to_owned()
    }
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn route(&mut self, kind: &str, data: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes.insert(id.clone(), json!([kind, data]));
        id
    }

    fn action(&mut self, title: &str, kind: &str, data: Value) -> String {
        let id = self.route(kind, data);
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    fn game_actions(
        &mut self,
        id: u64,
        owned: bool,
        pinned: bool,
        launch_first: bool,
    ) -> Vec<String> {
        let mut actions = Vec::new();
        if owned && launch_first {
            actions.push(self.action("Launch in Steam", "launch", json!(id)));
        }
        actions.push(self.action("View Game Details", "detail", json!(id)));
        if owned && !launch_first {
            actions.push(self.action("Launch in Steam", "launch", json!(id)));
        }
        actions.push(self.action("Open Store Page", "store", json!(id)));
        actions.push(self.action("Copy Store Link", "copy-store", json!(id)));
        if owned {
            actions.push(self.action(
                if pinned { "Unpin Game" } else { "Pin Game" },
                "pin",
                json!(id),
            ));
        }
        actions
    }
}

async fn render(
    ctx: &ExtensionContext,
    index: usize,
    state: &mut Value,
    prefs: &Value,
) -> CoreResult {
    let store = sdk::read_store(ctx, STORAGE).await?;
    let mut games: Vec<_> = rows(&state["rows"]).collect();
    let query = text(state, "query");
    let lower = query.to_lowercase();
    let pinned = |id| rows(&store["pinned"]).any(|row| row == id);
    if index == 1 {
        games.sort_by_cached_key(|row| (!pinned(&row["id"]), game_name(row).to_lowercase()));
    }
    let mut view = View::default();
    let mut children = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in games
        .into_iter()
        .filter(|row| !matches!(index, 1 | 2) || game_name(row).to_lowercase().contains(&lower))
        .take(150)
    {
        if index == 3 {
            let candidate = text(row, "profile");
            let Some(url) = profile_url(candidate) else {
                continue;
            };
            if !seen.insert(url.clone()) {
                continue;
            }
            let actions = vec![
                view.action("Open Steam Profile", "open-profile", json!(url)),
                view.action("Copy Profile Link", "copy-profile", json!(url)),
            ];
            children.push(node("List.Item",json!({"id":url,"title":text(row,"name"),"subtitle":text(row,"summary"),"actionIds":actions}),vec![]));
            continue;
        }
        let Some(id) = app_id(&row["id"]) else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let name = game_name(row);
        let title = row["rank"]
            .as_u64()
            .map_or(name.clone(), |rank| format!("{rank}. {name}"));
        let subtitle = if let Some(players) = row["players"].as_u64() {
            format!("{players} playing now")
        } else if let Some(peak) = row["peak"].as_u64() {
            format!("{peak} peak players")
        } else if let Some(minutes) = row["minutes"].as_u64() {
            format!("{} h {} m played", minutes / 60, minutes % 60)
        } else if let Some(score) = row["summary"].as_str().filter(|value| !value.is_empty()) {
            format!("Metascore {score}")
        } else {
            String::new()
        };
        let actions = view.game_actions(
            id,
            index == 1,
            pinned(&row["id"]),
            prefs["launchOnEnter"] == true,
        );
        children.push(node(
            "List.Item",
            json!({"id":id.to_string(),"title":title,"subtitle":subtitle,"actionIds":actions}),
            vec![],
        ));
    }
    let issue = text(state, "issue");
    if children.is_empty() {
        let title = if !issue.is_empty() {
            issue
        } else if query.is_empty() && matches!(index, 0 | 3) {
            TITLES[index]
        } else {
            "No matches"
        };
        let description = if state["needsKey"] == true {
            "Set a Steam Web API key in extension settings."
        } else if index == 3 && query.is_empty() {
            "Enter a name, Steam ID, or Steam Community profile URL."
        } else {
            ""
        };
        children.push(node(
            "List.EmptyView",
            json!({"title":title,"description":description}),
            vec![],
        ));
    }
    let mut global_actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if state["needsKey"] == true {
        global_actions.push(view.action("Get Steam Web API Key", "key-setup", Value::Null));
    }
    if index == 3 && !query.is_empty() {
        global_actions.push(view.action(
            "Search in Steam Community",
            "search-browser",
            json!(query),
        ));
    }
    let mut props = json!({"searchText":query,"searchBarPlaceholder":TITLES[index],"filtering":false,
        "__hasServerSearch":true,"actionIds":global_actions});
    if index == 2 {
        let picker = [("now", "Playing Now"), ("weekly", "Weekly Top")]
            .iter()
            .map(|(id, title)| {
                node(
                    "List.Dropdown.Item",
                    json!({"value":id,"title":title}),
                    vec![],
                )
            })
            .collect();
        props["searchBarAccessory"] = node(
            "List.Dropdown",
            json!({"tooltip":"Chart","value":if state["weekly"]==true {"weekly"} else {"now"},
            "actionId":view.route("chart",Value::Null)}),
            picker,
        );
    }
    Ok(view.finish(state, TITLES[index], node("List", props, children)))
}

fn detail(state: &mut Value, game: &Value, id: u64, owned: bool) -> Value {
    let mut view = View::default();
    let title = if text(game, "name").is_empty() {
        format!("App {id}")
    } else {
        text(game, "name").to_owned()
    };
    let mut markdown = format!("    {title}\n\n");
    if let Some(count) = game["players"].as_u64() {
        markdown.push_str(&format!("**Playing now** {count}\n\n"));
    }
    let price = if game["free"] == true {
        "Free to play"
    } else {
        text(game, "price")
    };
    for line in [price, text(game, "released"), text(game, "description")]
        .into_iter()
        .filter(|line| !line.is_empty())
    {
        markdown.push_str(&format!("    {line}\n\n"));
    }
    let mut actions = vec![
        view.action("Back to Results", "back", Value::Null),
        view.action("Open Store Page", "store", json!(id)),
        view.action("Copy Store Link", "copy-store", json!(id)),
    ];
    if owned {
        actions.push(view.action("Launch in Steam", "launch", json!(id)));
    }
    view.finish(
        state,
        &title,
        node(
            "Detail",
            json!({"markdown":markdown,"actionIds":actions}),
            vec![],
        ),
    )
}

async fn toggle_pin(ctx: &ExtensionContext, id: u64) -> Result<(), String> {
    sdk::update_store(ctx, STORAGE, move |store| {
        let mut ids: Vec<_> = rows(&store["pinned"]).filter_map(app_id).collect();
        if let Some(position) = ids.iter().position(|entry| *entry == id) {
            ids.remove(position);
        } else {
            ids.insert(0, id);
        }
        ids.truncate(1000);
        store["pinned"] = json!(ids);
        Ok(())
    })
    .await
    .map(|_| ())
}

impl Steam {
    async fn load(&self, index: usize, state: &mut Value, prefs: &Value) {
        let query = text(state, "query").to_owned();
        let key = text(prefs, "token").trim();
        state["needsKey"] = json!(index == 1 && key.is_empty());
        let result = match index {
            0 if query.chars().count() >= 2 => self.games(&query, prefs).await,
            1 if key.is_empty() => Err("Steam Web API Key Required".into()),
            1 => self.owned(text(prefs, "steamid"), key).await,
            2 => self.charts(state["weekly"] == true).await,
            3 if query.chars().count() >= 2 => self.users(&query, key).await,
            _ => Ok(vec![]),
        };
        match result {
            Ok(rows) => {
                state["rows"] = json!(rows);
                state["issue"] = Value::Null;
            }
            Err(error) => {
                state["rows"] = json!([]);
                state["issue"] = json!(error);
            }
        }
    }
}

impl Extension for Steam {
    fn id(&self) -> &'static str {
        "com.tezbar.native.steam"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let index = COMMANDS
                .iter()
                .position(|name| *name == command)
                .ok_or("Unknown Steam command")?;
            let prefs = &payload["preferences"];
            match operation {
                "extension:run-command" => {
                    state["query"] = json!("");
                    if index == 2 {
                        state["weekly"] = sdk::read_store(ctx, STORAGE).await?["weekly"].clone();
                    }
                    self.load(index, state, prefs).await;
                }
                "extension:search-text-changed" => {
                    state["query"] = json!(text(payload, "searchText")
                        .trim()
                        .chars()
                        .take(160)
                        .collect::<String>());
                    if matches!(index, 0 | 3) {
                        self.load(index, state, prefs).await;
                    }
                }
                "extension:invoke-action" => {
                    let route = state["actions"]
                        .get(text(payload, "actionId"))
                        .cloned()
                        .ok_or("This Steam action is no longer available")?;
                    let kind = route[0].as_str().unwrap_or_default();
                    let data = &route[1];
                    match kind {
                        "back" => {}
                        "refresh" => self.load(index, state, prefs).await,
                        "chart" => {
                            let chart = text(&payload["formValues"], "value");
                            if !matches!(chart, "now" | "weekly") {
                                return Err("Unknown Steam chart".into());
                            }
                            let weekly = chart == "weekly";
                            sdk::update_store(ctx, STORAGE, move |store| {
                                store["weekly"] = json!(weekly);
                                Ok(())
                            })
                            .await?;
                            state["weekly"] = json!(weekly);
                            self.load(index, state, prefs).await;
                        }
                        "pin" => {
                            toggle_pin(ctx, app_id(data).ok_or("Invalid Steam app ID")?).await?
                        }
                        "detail" => {
                            let id = app_id(data).ok_or("Invalid Steam app ID")?;
                            let game = self.detail(id).await?;
                            return Ok(detail(state, &game, id, index == 1));
                        }
                        "key-setup" | "search-browser" | "open-profile" | "copy-profile"
                        | "store" | "copy-store" | "launch" => {
                            let target = match kind {
                                "key-setup" => format!("{COMMUNITY}dev/apikey"),
                                "search-browser" => {
                                    community_search_url(data.as_str().unwrap_or_default())
                                }
                                "open-profile" | "copy-profile" => {
                                    profile_url(data.as_str().unwrap_or_default())
                                        .ok_or("Invalid Steam profile")?
                                }
                                "launch" => format!(
                                    "steam://rungameid/{}",
                                    app_id(data).ok_or("Invalid Steam app ID")?
                                ),
                                _ => game_url(app_id(data).ok_or("Invalid Steam app ID")?),
                            };
                            let result = if kind.starts_with("copy-") {
                                sdk::copy(ctx, &target).await?
                            } else {
                                sdk::open(ctx, &target).await?
                            };
                            if result == false
                                || result["ok"] == false
                                || result["success"] == false
                            {
                                return Err("Steam action could not be delivered".into());
                            }
                            return Ok(sdk::unchanged());
                        }
                        _ => return Err("Unknown Steam action".into()),
                    }
                }
                "extension:refresh-session" => self.load(index, state, prefs).await,
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported Steam operation".into()),
            }
            render(ctx, index, state, prefs).await
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Steam::new()?).await
}
