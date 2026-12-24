use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const STORE: &str = "applications-by-extension";
const PAGE_SIZE: usize = 100;

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn files(result: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|path| Path::new(path).is_absolute() && !path.contains('\0') && seen.insert(*path))
        .take(128)
        .map(str::to_owned)
        .collect()
}

fn scope(paths: &[String]) -> String {
    paths
        .iter()
        .map(|path| {
            Path::new(path)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_lowercase()
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(",")
}

fn applications(result: &Value) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut apps: Vec<_> = result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = string(row, "name").trim();
            let path = string(row, "path");
            if name.is_empty()
                || path.trim().is_empty()
                || path.contains('\0')
                || !seen.insert(path)
            {
                return None;
            }
            let bundle = string(row, "bundleId");
            let key = if bundle.is_empty() { path } else { bundle };
            Some(json!({"name":name,"path":path,"id":key}))
        })
        .take(4000)
        .collect();
    apps.sort_by_cached_key(|app| string(app, "name").to_lowercase());
    apps
}

fn render(state: &mut Value) -> Value {
    let query = string(state, "query");
    let search = query.to_lowercase();
    let paths = state["files"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut actions = vec![json!({"id":"refresh","kind":"Action","title":"Refresh Selection"})];
    let mut visible = Map::new();
    let mut children = Vec::new();
    let revision = state["revision"].as_u64().unwrap_or(0) + 1;
    let mut has_next = false;
    let mut placeholder = "Search installed applications".to_owned();
    if paths.len() == 1 {
        let basename = Path::new(paths[0].as_str().unwrap_or_default())
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("item");
        placeholder = format!("Open {basename} with…");
    } else if paths.len() > 1 {
        placeholder = format!("Open {} items with…", paths.len());
    }
    if let Some(message) = state["issue"].as_str() {
        children.push(json!({"type":"List.Section","props":{"title":message},"children":[]}));
    }
    if paths.is_empty() {
        children.push(json!({"type":"List.EmptyView","props":{"title":"Select an item in your file manager"}}));
    } else {
        let recent = state["recent"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut apps = state["apps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|app| string(app, "name").to_lowercase().contains(&search))
            .collect::<Vec<_>>();
        apps.sort_by_key(|app| {
            recent
                .iter()
                .position(|id| id == &app["id"])
                .unwrap_or(usize::MAX)
        });
        let page = state["page"].as_u64().unwrap_or(0) as usize;
        let remaining = apps.len();
        let mut groups = [Vec::new(), Vec::new()];
        for (i, app) in apps
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .enumerate()
        {
            let name = string(app, "name");
            let action = format!("open:{revision}:{i}");
            actions.push(json!({"id":action,"kind":"Action","title":format!("Open with {name}")}));
            let section = if recent.contains(&app["id"]) { 0 } else { 1 };
            groups[section].push(json!({"type":"List.Item","props":{
                "id":app["path"],"title":name,"actionIds":[action,"refresh"]
            }}));
            visible.insert(action, app.clone());
        }
        for (title, items) in ["Recent for this file type", "Installed Applications"]
            .into_iter()
            .zip(groups)
        {
            if !items.is_empty() {
                children
                    .push(json!({"type":"List.Section","props":{"title":title},"children":items}));
            }
        }
        let mut navigate = Vec::new();
        if page > 0 {
            navigate.push(("previous", "Previous Page"));
        }
        has_next = (page + 1) * PAGE_SIZE < remaining;
        if has_next {
            navigate.push(("next", "Next Page"));
        }
        for (action, title) in navigate {
            actions.push(json!({"id":action,"kind":"Action","title":title}));
            children.push(json!({"type":"List.Item","props":{"id":action,"title":title,"actionIds":[action]}}));
        }
        if remaining == 0 {
            children.push(
                json!({"type":"List.EmptyView","props":{"title":"No matching applications"}}),
            );
        }
    }
    let root = json!({"type":"List","props":{
        "searchBarPlaceholder":placeholder,"searchText":query,"filtering":false,"__hasServerSearch":true
    },"children":children});
    state["revision"] = json!(revision);
    state["actions"] = Value::Object(visible);
    state["hasNext"] = json!(has_next);
    sdk::view("Open With App", root, actions)
}

async fn refresh(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let chosen = ctx
        .host(
            "host.selection.read",
            json!({"kind":"files","includeDirectories":true}),
        )
        .await?;
    let paths = files(&chosen);
    let group = scope(&paths);
    let apps = if paths.is_empty() {
        Vec::new()
    } else {
        applications(&ctx.host("host.apps.list", json!({})).await?)
    };
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    *state = json!({"files":paths,"query":"","apps":apps,"scope":group,"recent":saved[&group],
                    "revision":state["revision"]});
    Ok(render(state))
}

async fn open(ctx: &ExtensionContext, state: &mut Value, action: &str) -> CoreResult {
    let app = state["actions"]
        .get(action)
        .ok_or("Application action is no longer available")?;
    let paths = state["files"]
        .as_array()
        .ok_or("Select a file before opening an app")?;
    let total = paths.len();
    let mut opened = 0;
    for file in paths {
        let result = ctx
            .host(
                "host.shell.openWithApp",
                json!({"path":file,"appPath":app["path"]}),
            )
            .await;
        if let Ok(reply) = result {
            if reply != false && reply["ok"] != false && reply["success"] != false {
                opened += 1;
            }
        }
    }
    if opened == 0 {
        return Err(format!(
            "{} could not open the selected items",
            string(app, "name")
        ));
    }
    let group = string(state, "scope").to_owned();
    let id = string(app, "id").to_owned();
    let saved = sdk::update_store(ctx, STORE, {
        let group = group.clone();
        move |store| {
            let mut recent = store[&group].as_array().cloned().unwrap_or_default();
            recent.retain(|item| item != &id);
            recent.insert(0, json!(id));
            recent.truncate(10);
            if store
                .as_object()
                .is_some_and(|groups| groups.len() >= 128 && !groups.contains_key(&group))
            {
                if let Some(old) = store
                    .as_object()
                    .and_then(|groups| groups.keys().next())
                    .cloned()
                {
                    store.as_object_mut().unwrap().remove(&old);
                }
            }
            store[&group] = json!(recent);
            Ok(())
        }
    })
    .await;
    if let Ok(saved) = saved {
        state["recent"] = saved[&group].clone();
    }
    state["issue"] = if opened == total {
        Value::Null
    } else {
        json!(format!("Opened {opened} of {total} selected items"))
    };
    Ok(render(state))
}

struct OpenWithApp;

impl Extension for OpenWithApp {
    fn id(&self) -> &'static str {
        "com.tezbar.native.open-with-app"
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
            match operation {
                "extension:run-command" => refresh(ctx, state).await,
                "extension:search-text-changed" => {
                    state["query"] = json!(string(payload, "searchText")
                        .chars()
                        .take(512)
                        .collect::<String>());
                    state["page"] = json!(0);
                    Ok(render(state))
                }
                "extension:invoke-action" => {
                    let page = state["page"].as_u64().unwrap_or(0);
                    match string(payload, "actionId") {
                        "refresh" => refresh(ctx, state).await,
                        "previous" if page > 0 => {
                            state["page"] = json!(page - 1);
                            Ok(render(state))
                        }
                        "next" if state["hasNext"] == true => {
                            state["page"] = json!(page + 1);
                            Ok(render(state))
                        }
                        action => open(ctx, state, action).await,
                    }
                }
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported Open With App operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(OpenWithApp).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_prefers_recent_app_and_discards_old_actions() {
        let mut state = json!({"files":["/fixture/report.TXT"],"apps":[
            {"name":"Editor","path":"/editor.app","id":"editor"},
            {"name":"Viewer","path":"/viewer.app","id":"viewer"}
        ],"recent":["viewer"]});
        let initial = render(&mut state);
        let recent = &initial["root"]["children"][0]["children"][0]["props"];
        assert_eq!(recent["title"], "Viewer");
        let old = recent["actionIds"][0].as_str().unwrap();
        state["query"] = json!("editor");
        let new = render(&mut state);
        assert_eq!(
            new["root"]["children"][0]["children"][0]["props"]["title"],
            "Editor"
        );
        assert!(state["actions"].get(old).is_none());
        assert_eq!(
            scope(&["/fixture/report.TXT".into(), "/fixture/another.txt".into()]),
            "txt"
        );
    }
}
