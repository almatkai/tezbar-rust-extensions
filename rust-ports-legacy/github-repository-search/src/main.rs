mod api;

use api::Api;
use reqwest::Client;
use serde_json::{json, Map, Value};
use std::{collections::HashSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const HISTORY: &str = "visited-repositories";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

struct View {
    revision: u64,
    buttons: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn new(state: &Value) -> Self {
        Self {
            revision: state["revision"].as_u64().unwrap_or(0) + 1,
            buttons: Vec::new(),
            routes: Map::new(),
        }
    }
    fn action(&mut self, title: &str, kind: &str, data: Value) -> String {
        let id = format!("a{}:{}", self.revision, self.buttons.len());
        self.buttons
            .push(json!({"id":id,"kind":"Action","title":title}));
        self.routes
            .insert(id.clone(), json!({"kind":kind,"data":data}));
        id
    }
    fn finish(self, title: &str, state: &mut Value, root: Value) -> Value {
        state["routes"] = Value::Object(self.routes);
        state["revision"] = json!(self.revision);
        sdk::view(title, root, self.buttons)
    }
}

fn item(key: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    json!({"type":"List.Item","props":{"id":key,"title":title,"subtitle":subtitle,"actionIds":actions}})
}

fn repo_item(view: &mut View, repo: &Value) -> Value {
    let url = text(repo, "url");
    let name = text(repo, "name");
    let open = |view: &mut View, title: &str, url: &str| {
        view.action(title, "visit", json!({"url":url,"repo":repo}))
    };
    let mut actions = vec![
        open(view, "Open in Browser", url),
        open(view, "Open Pull Requests", &format!("{url}/pulls")),
        view.action("Browse Releases", "releases", repo.clone()),
    ];
    for (key, label, path) in [
        ("hasIssues", "Open Issues", "issues"),
        ("hasWiki", "Open Wiki", "wiki"),
        ("hasProjects", "Open Projects", "projects"),
    ] {
        if repo[key] == true {
            actions.push(open(view, label, &format!("{url}/{path}")));
        }
    }
    if url.starts_with("https://github.com/") {
        actions.push(open(
            view,
            "Open in Web IDE",
            &format!("https://github.dev/{name}"),
        ));
    }
    actions.extend([
        view.action(
            "Clone in VS Code",
            "open",
            json!(format!(
                "vscode://vscode.git/clone?url={}",
                sdk::encode_component(url)
            )),
        ),
        view.action("Copy Repository URL", "copy", json!(url)),
        view.action("Copy Name with Owner", "copy", json!(name)),
        view.action(
            "Copy Clone Command",
            "copy",
            json!(format!("git clone {url}")),
        ),
    ]);
    let language = text(repo, "language");
    let title = if language.is_empty() {
        text(repo, "description").to_owned()
    } else {
        format!("{language} · {}", text(repo, "description"))
    };
    item(url, name, &title, actions)
}

fn repositories(state: &mut Value) -> Value {
    let query = text(state, "query");
    let search = query.to_lowercase();
    let mut view = View::new(state);
    let mut children = Vec::new();
    let mut seen = HashSet::new();
    for (key, section) in [
        ("visited", "Visited Repositories"),
        ("found", "Found Repositories"),
    ] {
        let rows: Vec<_> = state[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|repo| {
                let matches =
                    key != "visited" || text(repo, "name").to_lowercase().contains(&search);
                matches && seen.insert(text(repo, "name"))
            })
            .map(|repo| repo_item(&mut view, repo))
            .collect();
        if !rows.is_empty() {
            children.push(json!({"type":"List.Section","props":{"title":section},"children":rows}));
        }
    }
    if let Some(message) = state["error"].as_str() {
        let retry = view.action("Retry Search", "retry", Value::Null);
        children.push(item("error", message, "", vec![retry]));
    } else if children.is_empty() {
        let title = if query.trim().is_empty() {
            "Search GitHub repositories"
        } else {
            "No matching repositories"
        };
        children.push(json!({"type":"List.EmptyView","props":{"title":title}}));
    }
    let root = json!({"type":"List","props":{
        "searchBarPlaceholder":"Search GitHub repositories","searchText":query,
        "filtering":false,"__hasServerSearch":true
    },"children":children});
    view.finish("GitHub Repository Search", state, root)
}

fn release_list(state: &mut Value) -> Value {
    let mut view = View::new(state);
    let back = view.action("Back to Repositories", "back", Value::Null);
    let mut rows: Vec<_> = state["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|release| {
            let url = text(release, "url");
            let actions = vec![
                view.action("View Release Detail", "release-detail", release.clone()),
                view.action("Open Release in Browser", "open", json!(url)),
                back.clone(),
            ];
            item(url, text(release, "tag"), text(release, "name"), actions)
        })
        .collect();
    if rows.is_empty() {
        rows.push(json!({"type":"List.EmptyView","props":{"title":"No published releases"}}));
    }
    let title = format!("{} releases", text(&state["repository"], "name"));
    view.finish(
        &title,
        state,
        json!({"type":"List","props":{"backActionId":back},"children":rows}),
    )
}

fn release_detail(state: &mut Value, release: &Value) -> Value {
    let mut view = View::new(state);
    view.action("Open Release in Browser", "open", release["url"].clone());
    let back = view.action("Back to Releases", "releases-back", Value::Null);
    let title = text(release, "tag");
    view.finish(
        title,
        state,
        json!({"type":"Detail","props":{
            "backActionId":back,"markdown":release["body"],
        }}),
    )
}

async fn effect(ctx: &ExtensionContext, value: &str, copy: bool) -> CoreResult {
    let reply = if copy {
        sdk::copy(ctx, value).await?
    } else {
        sdk::open(ctx, value).await?
    };
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(sdk::unchanged())
}

struct GitHub(Client);

impl GitHub {
    async fn search(
        &self,
        ctx: &ExtensionContext,
        prefs: &Value,
        state: &mut Value,
        query: &str,
    ) -> CoreResult {
        let api = Api::new(&self.0, prefs)?;
        let saved = sdk::read_store(ctx, HISTORY).await.unwrap_or_default();
        let recent = saved[api.base.as_str()].clone();
        let result = async {
            if query.trim().is_empty() {
                return Ok(Vec::new());
            }
            let needs_user = text(prefs, "users")
                .split(',')
                .any(|part| part.trim() == "@me");
            let user = if needs_user {
                api.username().await?
            } else {
                String::new()
            };
            let expression = api::make_query(query, prefs, &user)?;
            let response = api
                .get(
                    "search/repositories",
                    &[("q", &expression), ("per_page", "30")],
                )
                .await?;
            Ok::<_, String>(api::repositories(&response, &api.website()))
        }
        .await;
        let revision = state["revision"].clone();
        *state = match result {
            Ok(found) => json!({"query":query,"found":found,"visited":recent,"revision":revision}),
            Err(error) => json!({"query":query,"error":error,"visited":recent,"revision":revision}),
        };
        Ok(repositories(state))
    }

    async fn releases(&self, state: &mut Value, prefs: &Value, repository: Value) -> CoreResult {
        let name = text(&repository, "name");
        if !api::repo_name(name) {
            return Err("Invalid repository name".into());
        }
        let api = Api::new(&self.0, prefs)?;
        let path = format!("repos/{name}/releases");
        let response = api.get(&path, &[("per_page", "30")]).await?;
        let releases: Vec<_> = response
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|release| {
                let tag = text(release, "tag_name");
                if tag.is_empty() || tag.len() > 256 {
                    return None;
                }
                let url = format!(
                    "{}/releases/tag/{}",
                    text(&repository, "url"),
                    sdk::encode_component(tag)
                );
                Some(json!({
                    "tag":tag,"name":text(release,"name"),"url":url,
                    "body":text(release,"body").chars().take(50_000).collect::<String>()
                }))
            })
            .collect();
        state["repository"] = repository;
        state["releases"] = json!(releases);
        state["browsingRelease"] = json!(true);
        Ok(release_list(state))
    }

    async fn visit(
        &self,
        ctx: &ExtensionContext,
        data: &Value,
        prefs: &Value,
        state: &mut Value,
    ) -> CoreResult {
        effect(ctx, text(data, "url"), false).await?;
        let repo = data["repo"].clone();
        let origin = Api::new(&self.0, prefs)?.base.to_string();
        let updated = sdk::update_store(ctx, HISTORY, {
            let origin = origin.clone();
            move |store| {
                let mut previous = store[&origin].as_array().cloned().unwrap_or_default();
                previous.retain(|item| item["url"] != repo["url"]);
                previous.insert(0, repo);
                previous.truncate(20);
                store[&origin] = json!(previous);
                Ok(())
            }
        })
        .await;
        if let Ok(saved) = updated {
            state["visited"] = saved[&origin].clone();
        }
        Ok(repositories(state))
    }
}

impl Extension for GitHub {
    fn id(&self) -> &'static str {
        "com.tezbar.native.github-repository-search"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &payload["preferences"];
            match operation {
                "extension:run-command" => {
                    self.search(ctx, prefs, state, text(payload, "searchText"))
                        .await
                }
                "extension:search-text-changed" if state["browsingRelease"] != true => {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                    self.search(ctx, prefs, state, text(payload, "searchText"))
                        .await
                }
                "extension:invoke-action" => {
                    let route = state["routes"]
                        .get(text(payload, "actionId"))
                        .ok_or("Repository action is no longer available")?
                        .clone();
                    let data = &route["data"];
                    match text(&route, "kind") {
                        "visit" => self.visit(ctx, data, prefs, state).await,
                        "open" | "copy" => {
                            effect(
                                ctx,
                                data.as_str().ok_or("Invalid link")?,
                                route["kind"] == "copy",
                            )
                            .await
                        }
                        "releases" => self.releases(state, prefs, data.clone()).await,
                        "release-detail" => Ok(release_detail(state, data)),
                        "releases-back" => Ok(release_list(state)),
                        "back" => {
                            state["browsingRelease"] = json!(false);
                            Ok(repositories(state))
                        }
                        "retry" => {
                            let query = text(state, "query").to_owned();
                            self.search(ctx, prefs, state, &query).await
                        }
                        _ => Err("Unsupported repository action".into()),
                    }
                }
                "extension:search-text-changed"
                | "extension:refresh-session"
                | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported GitHub Repository Search operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    let tls_only = {
        #[cfg(feature = "fixture-network")]
        {
            api::fixture_origin()?.is_none()
        }
        #[cfg(not(feature = "fixture-network"))]
        {
            true
        }
    };
    let client = Client::builder()
        .https_only(tls_only)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Tezbar GitHub Repository Search")
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| error.to_string())?;
    tezbar_visible_replies::serve(GitHub(client)).await
}
