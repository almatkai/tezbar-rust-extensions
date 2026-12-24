use reqwest::{Client, Url};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const ORIGIN: &str = "https://api.figma.com/";
const STORAGE: &str = "figma-files";
const COMMANDS: &[&str] = &["index", "menu-bar", "open-file-url-from-clipboard"];

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}
fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn identifier(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn file_url(input: &str) -> Option<String> {
    let url = Url::parse(input.trim()).ok()?;
    if url.scheme() != "https"
        || !matches!(url.host_str(), Some("figma.com" | "www.figma.com"))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut path = url.path_segments()?;
    if !matches!(
        path.next()?,
        "design" | "file" | "board" | "slides" | "proto" | "make" | "buzz"
    ) || !identifier(path.next()?)
    {
        return None;
    }
    Some(url.into())
}

fn file_link(key: &str, editor: &str) -> String {
    let path = match editor {
        "figjam" => "board",
        "slides" => "slides",
        "buzz" => "buzz",
        "make" => "make",
        _ => "design",
    };
    format!("https://www.figma.com/{path}/{key}")
}

fn title(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .take(180)
        .collect()
}

fn directory(row: &Value, team: &str, parent: &str) -> Option<Value> {
    let id = text(row, "id");
    if !identifier(id) {
        return None;
    }
    let name = title(text(row, "name"));
    let name = if name.is_empty() { id.to_owned() } else { name };
    let path = if parent.is_empty() {
        name
    } else {
        format!("{parent} / {name}")
    };
    Some(json!({"id":id,"team":team,"path":path.chars().take(320).collect::<String>()}))
}

fn document(row: &Value, folder: &Value, branch: &str) -> Option<Value> {
    let key = text(row, "key");
    if !identifier(key) {
        return None;
    }
    let name = title(text(row, "name"));
    let name = if name.is_empty() {
        "Untitled file".to_owned()
    } else {
        name
    };
    let name = if branch.is_empty() {
        name
    } else {
        format!("{branch} / {name}")
    };
    Some(
        json!({"key":key,"name":name,"folder":folder["path"],"team":folder["team"],
        "link":file_link(key,text(row,"editor_type"))}),
    )
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

#[derive(Default)]
struct View {
    routes: Map<String, Value>,
    actions: Vec<Value>,
}

impl View {
    fn action(&mut self, kind: &str, title: &str, entry: &Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes.insert(id.clone(), json!([kind, entry]));
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    fn row(&mut self, entry: &Value, starred: bool, kind: &str) -> Value {
        let name = text(entry, "name");
        let mut ids = vec![
            self.action("open", "Open in Figma", entry),
            self.action("copy", "Copy Figma Link", entry),
        ];
        if kind == "List.Item" {
            ids.push(self.action(
                "star",
                if starred { "Unstar File" } else { "Star File" },
                entry,
            ));
        }
        node(
            kind,
            json!({"id":text(entry,"key"),"title":name,"subtitle":entry["folder"],"actionId":ids[0],"actionIds":ids}),
            vec![],
        )
    }
}

async fn view(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORAGE).await?;
    let mut view = View::default();
    let star = |key: &str| items(&store["starred"]).any(|entry| entry["key"] == key);
    if command == "menu-bar" {
        let recent = items(&store["recent"])
            .take(12)
            .map(|row| view.row(row, false, "MenuBarExtra.Item"))
            .collect();
        let starred = items(&store["starred"])
            .take(12)
            .map(|row| view.row(row, true, "MenuBarExtra.Item"))
            .collect();
        let rows = vec![
            node("MenuBarExtra.Section", json!({"title":"Starred"}), starred),
            node(
                "MenuBarExtra.Section",
                json!({"title":"Recently Opened"}),
                recent,
            ),
        ];
        return Ok(view.finish(
            state,
            "Figma Files",
            node(
                "MenuBarExtra",
                json!({"title":"Figma","tooltip":"Figma files","icon":"resources/icon.png"}),
                rows,
            ),
        ));
    }
    let query = text(state, "query").to_owned();
    let words = query.to_lowercase();
    let mut local = Vec::new();
    let mut remote = Vec::new();
    let mut seen = HashSet::new();
    for row in items(&store["starred"]).chain(items(&state["files"])) {
        let name = text(row, "name");
        let folder = text(row, "folder");
        let team = text(row, "team");
        if !(format!("{name} {folder} {team}")
            .to_lowercase()
            .contains(&words))
            || !seen.insert(text(row, "key"))
        {
            continue;
        }
        let starred = star(text(row, "key"));
        let group = if starred { &mut local } else { &mut remote };
        if group.len() < 120 {
            group.push(view.row(row, starred, "List.Item"));
        }
    }
    let mut children = Vec::new();
    if !local.is_empty() {
        children.push(node("List.Section", json!({"title":"Starred"}), local));
    }
    if !remote.is_empty() {
        children.push(node("List.Section", json!({"title":"Files"}), remote));
    }
    let error = text(state, "error");
    if children.is_empty() || !error.is_empty() {
        children.push(node(
            "List.EmptyView",
            json!({"title":if error.is_empty(){"No matching files"}else{error}}),
            vec![],
        ));
    }
    let mut actions = vec![view.action("reload", "Reload Files", &Value::Null)];
    if state["setup"] == true {
        actions.push(view.action("setup", "Open Figma Token Settings", &Value::Null));
    }
    if items(&state["pending"]).next().is_some() {
        actions.push(view.action("more", "Scan More Folders", &Value::Null));
    }
    let props = json!({"searchText":query,"searchBarPlaceholder":"Find a file, folder or team ID","__hasServerSearch":true,
        "filtering":false,"actionIds":actions});
    Ok(view.finish(state, "Search Figma Files", node("List", props, children)))
}

async fn remember(ctx: &ExtensionContext, kind: &'static str, entry: Value) -> Result<(), String> {
    sdk::update_store(ctx, STORAGE, move |store| {
        let mut rows = store[kind].as_array().cloned().unwrap_or_default();
        let already = rows.iter().any(|row| row["key"] == entry["key"]);
        rows.retain(|row| row["key"] != entry["key"]);
        if kind != "starred" || !already {
            rows.insert(0, entry);
        }
        rows.truncate(if kind == "starred" { 60 } else { 30 });
        store[kind] = json!(rows);
        Ok(())
    })
    .await
    .map(|_| ())
}

struct Figma {
    origin: Url,
    client: Client,
}

impl Figma {
    fn new() -> Result<Self, String> {
        let origin = Url::parse(ORIGIN).expect("fixed Figma origin");
        #[cfg(feature = "fixture-network")]
        let origin = if let Ok(input) = std::env::var("TEZBAR_FIGMA_FIXTURE") {
            let url = Url::parse(&input).map_err(|_| "Invalid Figma fixture origin")?;
            if url.scheme() != "http"
                || url.host_str() != Some("127.0.0.1")
                || url.port().is_none()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Figma fixture requires a numeric loopback origin".into());
            }
            url
        } else {
            origin
        };
        let client = Client::builder()
            .https_only(origin.scheme() == "https")
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Tezbar Figma File Search")
            .build()
            .map_err(|_| "Could not initialize Figma networking")?;
        Ok(Self { origin, client })
    }

    async fn get(&self, path: &str, key: &str) -> CoreResult {
        let url = self
            .origin
            .join(path)
            .map_err(|_| "Invalid Figma API path")?;
        let mut response = self
            .client
            .get(url)
            .header("X-Figma-Token", key)
            .send()
            .await
            .map_err(|_| "Could not reach Figma")?;
        let status = response.status();
        if !status.is_success() {
            return Err(match status.as_u16() {
                401 | 403 => {
                    "Figma denied access. Check the token scopes and team permissions.".into()
                }
                429 => "Figma rate limit reached. Try again after the limit resets.".into(),
                status => format!("Figma returned HTTP {status}"),
            });
        }
        let mut payload = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read Figma response")?
        {
            if payload.len() + chunk.len() > 3 * 1024 * 1024 {
                return Err("Figma response exceeds the size limit".into());
            }
            payload.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&payload).map_err(|_| "Figma returned invalid JSON".into())
    }

    async fn scan(&self, state: &mut Value, preferences: &Value, reset: bool) {
        let key = text(preferences, "PERSONAL_ACCESS_TOKEN").trim();
        let input = text(preferences, "TEAM_ID");
        let teams: Vec<_> = input
            .split(',')
            .map(str::trim)
            .filter(|team| !team.is_empty())
            .collect();
        state["setup"] = json!(key.is_empty() || teams.is_empty());
        state["error"] = Value::Null;
        if key.is_empty()
            || teams.is_empty()
            || teams.len() > 5
            || teams
                .iter()
                .any(|team| team.len() > 22 || !team.bytes().all(|byte| byte.is_ascii_digit()))
        {
            state["error"]=json!("Enter a personal access token and up to five numeric Figma team IDs in extension settings");
            return;
        }
        let mut queue: Vec<_> = if reset {
            vec![]
        } else {
            items(&state["pending"]).cloned().collect()
        };
        let mut files: Vec<_> = if reset {
            vec![]
        } else {
            items(&state["files"]).cloned().collect()
        };
        let mut seen: HashSet<String> = if reset {
            HashSet::new()
        } else {
            items(&state["seen"])
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        if reset {
            for team in teams {
                match self.get(&format!("v2/teams/{team}/folders"), key).await {
                    Ok(reply) => queue.extend(
                        items(&reply["folders"]).filter_map(|row| directory(row, team, "")),
                    ),
                    Err(error) => {
                        state["error"] = json!(error);
                        break;
                    }
                }
            }
        }
        let mut done = 0;
        while !queue.is_empty() && done < 6 && files.len() < 2500 {
            let folder = queue.remove(0);
            let id = text(&folder, "id");
            let team = text(&folder, "team");
            let marker = format!("{team}:{id}");
            if seen.contains(&marker) {
                continue;
            }
            let file_path = format!("v2/folders/{id}/files?branch_data=true");
            let child_path = format!("v2/folders/{id}/folders");
            let (documents, children) =
                tokio::join!(self.get(&file_path, key), self.get(&child_path, key));
            let (documents, children) = match (documents, children) {
                (Ok(documents), Ok(children)) => (documents, children),
                (Ok(documents), Err(error)) if error == "Figma returned HTTP 404" => {
                    (documents, Value::Null)
                }
                (Err(error), _) | (_, Err(error)) => {
                    queue.insert(0, folder);
                    state["error"] = json!(error);
                    break;
                }
            };
            seen.insert(marker);
            for file in items(&documents["files"]) {
                if let Some(entry) = document(file, &folder, "") {
                    let name = text(&entry, "name");
                    files.extend(
                        items(&file["branches"])
                            .filter_map(|branch| document(branch, &folder, name)),
                    );
                    files.push(entry);
                }
                if files.len() >= 2500 {
                    break;
                }
            }
            queue.extend(
                items(&children["folders"])
                    .filter_map(|child| directory(child, team, text(&folder, "path"))),
            );
            done += 1;
        }
        files.truncate(2500);
        queue.truncate(600);
        state["files"] = json!(files);
        state["pending"] = json!(queue);
        state["seen"] = json!(seen);
    }
}

impl Extension for Figma {
    fn id(&self) -> &'static str {
        "com.tezbar.native.figma-files"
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
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let preferences = &payload["preferences"];
            match op {
                "extension:run-command" if command == "open-file-url-from-clipboard" => {
                    let reply = ctx
                        .host("host.clipboard.read", json!({"format":"text"}))
                        .await?;
                    let url = file_url(reply.as_str().unwrap_or_else(|| text(&reply, "text")))
                        .ok_or("The clipboard does not contain a Figma file URL")?;
                    let result = sdk::open(ctx, &url).await?;
                    if result == false || result["ok"] == false {
                        return Err("Could not open the Figma file".into());
                    }
                    return Ok(sdk::no_view("Opened Figma file"));
                }
                "extension:run-command" => {
                    *state = json!({});
                    if command == "index" {
                        self.scan(state, preferences, true).await;
                    }
                }
                "extension:search-text-changed" => {
                    state["query"] = json!(text(payload, "searchText")
                        .chars()
                        .take(256)
                        .collect::<String>())
                }
                "extension:invoke-action" => {
                    let route = state["actions"]
                        .get(text(payload, "actionId"))
                        .cloned()
                        .ok_or("This Figma action is no longer available")?;
                    let entry = &route[1];
                    match route[0].as_str() {
                        Some("more") => self.scan(state, preferences, false).await,
                        Some("reload") => self.scan(state, preferences, true).await,
                        Some("setup") => {
                            sdk::open(ctx, "https://www.figma.com/settings").await?;
                            return Ok(sdk::unchanged());
                        }
                        Some("star") => remember(ctx, "starred", entry.clone()).await?,
                        Some("copy" | "open") => {
                            let url = file_url(text(entry, "link")).ok_or("Invalid Figma link")?;
                            let reply = if route[0] == "open" {
                                sdk::open(ctx, &url).await?
                            } else {
                                sdk::copy(ctx, &url).await?
                            };
                            if reply == false || reply["ok"] == false {
                                return Err("Tezbar could not open or copy the file link".into());
                            }
                            if route[0] == "open" {
                                remember(ctx, "recent", entry.clone()).await?;
                            }
                            return Ok(sdk::unchanged());
                        }
                        _ => return Err("Unsupported Figma action".into()),
                    }
                }
                "extension:refresh-session" if command == "menu-bar" => {}
                "extension:refresh-session" | "extension:dispose-session" => {
                    return Ok(sdk::unchanged())
                }
                _ => return Err("Unsupported Figma File Search operation".into()),
            }
            view(ctx, command, state).await
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Figma::new()?).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_figma_file_links_and_rejects_other_domains() {
        let url = "https://www.figma.com/design/TestKey/design?node-id=10-2";
        assert_eq!(file_url(url).as_deref(), Some(url));
        assert!(file_url("https://www.figma.com.example.com/design/TestKey").is_none());
        assert!(file_url("https://www.figma.com/team/123").is_none());
    }
    #[test]
    fn builds_nested_folder_labels_and_file_links() {
        let child = directory(&json!({"id":"44","name":"Current"}), "123", "Top").unwrap();
        assert_eq!(child["path"], "Top / Current");
        assert_eq!(
            document(
                &json!({"name":"Board","key":"Copy","editor_type":"figjam"}),
                &child,
                ""
            )
            .unwrap()["link"],
            "https://www.figma.com/board/Copy"
        );
    }
}
