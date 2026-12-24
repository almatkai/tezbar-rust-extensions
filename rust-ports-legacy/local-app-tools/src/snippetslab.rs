use crate::*;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

pub const COMMANDS: &[&str] = &["index"];
const TITLE: &str = "Search SnippetsLab Library";
const FILTERS: &[(&str, &str)] = &[
    ("folder", "folders"),
    ("tag", "tags"),
    ("language", "languages"),
];

async fn resolve_cli(ctx: &ExtensionContext, state: &Value) -> Result<PathBuf, String> {
    if !pref(state, "cliPath").is_empty() {
        return absolute(pref(state, "cliPath"));
    }
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let app = array(&apps)
        .iter()
        .find(|app| {
            ["com.renfei.SnippetsLab", "com.renfei.snippetslab-setapp"]
                .iter()
                .any(|id| id.eq_ignore_ascii_case(text(app, "bundleId")))
        })
        .ok_or("Install SnippetsLab 2.5 or later, or set the lab CLI path")?;
    Ok(absolute(text(app, "path"))?.join("Contents/Helpers/lab"))
}

async fn lab(state: &Value, subcommand: &str, args: &[&str]) -> CoreResult {
    let mut child = Command::new(absolute(text(state, "cli"))?)
        .arg(subcommand)
        .arg("--launch")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Could not start the SnippetsLab lab helper")?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("lab output unavailable")?
        .take(8 * 1024 * 1024 + 1);
    let output = tokio::time::timeout(Duration::from_secs(8), async {
        let mut output = Vec::new();
        stdout
            .read_to_end(&mut output)
            .await
            .map_err(|error| error.to_string())?;
        if output.len() > 8 * 1024 * 1024 {
            return Err("SnippetsLab returned too much data. Narrow the search.".into());
        }
        if !child
            .wait()
            .await
            .map_err(|error| error.to_string())?
            .success()
        {
            return Err("SnippetsLab lab request failed. Check the app and CLI version.".into());
        }
        Ok::<_, String>(output)
    })
    .await
    .map_err(|_| "SnippetsLab did not respond")??;
    serde_json::from_slice(&output).map_err(|_| "SnippetsLab returned invalid JSON".into())
}

fn fragment_actions(
    view: &mut View,
    row: &str,
    snippet: &str,
    fragment: &Value,
) -> Vec<(&'static str, String)> {
    let content = text(fragment, "content");
    let uuid = text(fragment, "uuid");
    let target = format!(
        "snippetslab://snippet/{}/{}/",
        sdk::encode_component(snippet),
        sdk::encode_component(uuid)
    );
    vec![
        (
            "copy",
            view.action(row, "Copy to Clipboard", "copy", content),
        ),
        (
            "open",
            view.action(row, "Open in SnippetsLab", "open", &target),
        ),
        (
            "paste",
            view.action(row, "Paste to Active App", "paste", content),
        ),
    ]
}

fn ordered(state: &Value, available: Vec<(&str, String)>) -> Vec<String> {
    let mut ids = Vec::new();
    for choice in [
        pref(state, "primaryAction"),
        pref(state, "secondaryAction"),
        "push",
        "copy",
        "open",
        "paste",
    ] {
        if let Some((_, id)) = available.iter().find(|(kind, _)| *kind == choice) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    ids
}

fn labels(values: &Value) -> String {
    array(values)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

async fn search(state: &mut Value) -> CoreResult {
    let query = text(state, "query");
    let selected = state["filter"].as_str().unwrap_or_default();
    let response = if let Some((kind, id)) = selected.split_once(':') {
        let key = FILTERS
            .iter()
            .find(|(value, _)| *value == kind)
            .ok_or("Unknown filter")?;
        lab(state, "search", &[&format!("--{}", key.0), id, "--", query]).await?
    } else {
        lab(state, "search", &["--", query]).await?
    };
    let results = response["snippets"]
        .as_array()
        .ok_or("SnippetsLab did not return a snippet list")?;
    let mut view = View::default();
    let filter_action = view.action("filters", "Choose Search Filter", "filters", "");
    let mut rows = Vec::new();
    let mut cached = Map::new();
    let preferences = &state["preferences"];
    for snippet in results.iter().take(150) {
        let uuid = text(snippet, "uuid");
        let fragments = array(&snippet["fragments"]);
        let index = snippet["suggestedIndex"].as_u64().unwrap_or_default() as usize;
        let Some(fragment) = fragments.get(index).or_else(|| fragments.first()) else {
            continue;
        };
        if uuid.is_empty() || text(fragment, "uuid").is_empty() || cached.contains_key(uuid) {
            continue;
        }
        let tags = labels(&snippet["tags"]);
        let languages = fragments
            .iter()
            .map(|f| text(f, "languageName"))
            .filter(|s| !s.is_empty())
            .collect::<std::collections::BTreeSet<_>>();
        let languages = languages.into_iter().collect::<Vec<_>>().join(", ");
        let subtitle = [
            (
                flag(preferences, "showFolder", true),
                text(snippet, "folder"),
            ),
            (flag(preferences, "showTags", true), tags.as_str()),
            (flag(preferences, "showLanguages", true), languages.as_str()),
            (
                flag(preferences, "showSearchContext", false),
                text(snippet, "context"),
            ),
        ]
        .into_iter()
        .filter_map(|(show, s)| (show && !s.is_empty()).then_some(s))
        .collect::<Vec<_>>()
        .join(" В· ")
        .chars()
        .take(500)
        .collect::<String>();
        let mut actions = fragment_actions(&mut view, uuid, uuid, fragment);
        actions.push((
            "push",
            view.action(uuid, "Show Snippet Details", "details", uuid),
        ));
        let mut actions = ordered(state, actions);
        actions.push(filter_action.clone());
        rows.push(item(uuid, text(snippet, "title"), &subtitle, actions));
        cached.insert(uuid.into(), snippet.clone());
    }
    if rows.is_empty() {
        rows.push(empty(
            "No snippets found",
            "Try a different search or filter",
        ));
    }
    rows.push(item(
        "filters",
        "Search Filters",
        text(state, "filterLabel"),
        vec![filter_action],
    ));
    state["results"] = Value::Object(cached);
    let root = list("Search in SnippetsLab", state, rows);
    Ok(view.finish(TITLE, root, state))
}

fn detail(state: &mut Value, uuid: &str) -> CoreResult {
    let snippet = state["results"]
        .get(uuid)
        .cloned()
        .ok_or("Snippet is no longer available")?;
    let mut view = View::default();
    let back = view.action(uuid, "Back to Snippets", "back", "");
    let mut rows = Vec::new();
    for fragment in array(&snippet["fragments"]).iter().take(80) {
        let fragment_id = text(fragment, "uuid");
        if fragment_id.is_empty() {
            continue;
        }
        let actions = fragment_actions(&mut view, fragment_id, uuid, fragment);
        let mut actions = ordered(state, actions);
        actions.push(back.clone());
        let content = text(fragment, "content")
            .chars()
            .take(4000)
            .collect::<String>();
        let note = text(fragment, "note").chars().take(500).collect::<String>();
        let mut row = item(
            fragment_id,
            text(fragment, "title"),
            text(fragment, "languageName"),
            actions,
        );
        row["children"] = json!([node(
            "List.Item.Detail",
            json!({"markdown":literal_markdown(&format!("{content}\n\n{note}"))}),
            vec![]
        )]);
        rows.push(row);
    }
    rows.push(item("back", "Back to Snippets", "", vec![back]));
    state["detail"] = json!(uuid);
    let root = node(
        "List",
        json!({"isShowingDetail":true,"searchBarPlaceholder":"Filter fragments"}),
        rows,
    );
    Ok(view.finish(text(&snippet, "title"), root, state))
}

async fn filters(state: &mut Value) -> CoreResult {
    let values = lab(state, "list", &["filters"]).await?;
    let mut view = View::default();
    let all = view.action("all", "Show All Snippets", "filter", "");
    let mut rows = vec![item("all", "All Snippets", "", vec![all])];
    let mut labels = Map::new();
    for (kind, collection) in FILTERS {
        for filter in array(&values[*collection]).iter().take(100) {
            let id = text(filter, "id");
            if id.is_empty() || id.starts_with('-') || input(id).is_err() {
                continue;
            }
            let key = format!("{kind}:{id}");
            let title = text(filter, "name").chars().take(160).collect::<String>();
            let action = view.action(&key, "Apply Filter", "filter", &key);
            rows.push(item(&key, &title, kind, vec![action]));
            labels.insert(key, json!(title));
        }
    }
    state["filterLabels"] = Value::Object(labels);
    state["filtersOpen"] = json!(true);
    Ok(view.finish(
        "SnippetsLab Search Filters",
        node(
            "List",
            json!({"searchBarPlaceholder":"Find a folder, tag, or language"}),
            rows,
        ),
        state,
    ))
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if operation == RUN {
        state["cli"] = json!(resolve_cli(ctx, state).await?);
        if flag(&state["preferences"], "persistSearchFilter", false) {
            let stored = sdk::read_store(ctx, "search-filter").await?;
            state["filter"] = stored["filter"].clone();
            state["filterLabel"] = stored["label"].clone();
            if let Some((kind, id)) = text(state, "filter").split_once(':') {
                if !FILTERS.iter().any(|(key, _)| kind == *key)
                    || id.is_empty()
                    || id.starts_with('-')
                    || input(id).is_err()
                {
                    state["filter"] = Value::Null;
                    state["filterLabel"] = Value::Null;
                }
            }
        }
    }
    if operation == ACTION {
        let value = text(route, "value");
        match text(route, "verb") {
            "copy" | "paste" => return transfer(ctx, text(route, "verb"), value).await,
            "open" => return open(ctx, value).await,
            "details" => return detail(state, value),
            "filters" => return filters(state).await,
            "filter" => {
                state["filtersOpen"] = json!(false);
                state["detail"] = Value::Null;
                let label = state["filterLabels"]
                    .get(value)
                    .cloned()
                    .unwrap_or(Value::Null);
                if flag(&state["preferences"], "persistSearchFilter", false) {
                    let saved = json!({"filter":value,"label":label});
                    sdk::update_store(ctx, "search-filter", move |stored| {
                        *stored = saved;
                        Ok(())
                    })
                    .await?;
                }
                state["filter"] = json!(value);
                state["filterLabel"] = label;
            }
            "back" => state["detail"] = Value::Null,
            _ => return Err("Unknown SnippetsLab action".into()),
        }
    }
    if state["filtersOpen"] == true {
        return filters(state).await;
    }
    if let Some(uuid) = state["detail"].as_str().map(str::to_owned) {
        return detail(state, &uuid);
    }
    search(state).await
}
