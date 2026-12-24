use crate::*;
use reqwest::{Client, StatusCode};
use std::{sync::OnceLock, time::Duration};
use url::Url;

pub const COMMANDS: &[&str] = &[
    "search",
    "quickSave",
    "saveCurrentTab",
    "saveCurrentTabWithTags",
    "saveCurrentTabWithFolder",
    "paste",
    "pasteWithTags",
    "pasteWithFolder",
    "saveNote",
    "toggleAnydock",
    "toggleStashbox",
    "toggleLinkDetection",
    "switchAnydock",
    "openAnydock",
    "showList",
];

const TITLE: &str = "Anybox";
const BASE: &str = "http://127.0.0.1:6391/";
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
static HTTP: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();

async fn request(path: &str, key: Option<&str>, data: Option<Value>) -> CoreResult {
    let client = HTTP
        .get_or_init(|| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(4))
                .build()
        })
        .as_ref()
        .map_err(|_| "Could not initialize the Anybox client")?;
    let endpoint = format!("{BASE}{path}");
    let mut call = if let Some(body) = data {
        client.post(endpoint).json(&body)
    } else {
        client.get(endpoint)
    };
    if let Some(key) = key {
        call = call.header("x-api-key", key);
    }
    let mut response = call
        .send()
        .await
        .map_err(|_| "Could not reach Anybox on this Mac. Open Anybox and try again.")?;
    if response.status() == StatusCode::UNAUTHORIZED {
        return Err("Anybox rejected the API key. Check Anybox Settings → General.".into());
    }
    if response.status() != StatusCode::OK {
        return Err(format!(
            "Anybox rejected the request (HTTP {})",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the Anybox response")?
    {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err("Anybox returned too much data".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Anybox returned an invalid JSON response".into())
}

async fn dispatch(
    ctx: &ExtensionContext,
    path: &str,
    data: Option<Value>,
    open_saved: bool,
) -> CoreResult {
    let answer = request(path, None, data).await?;
    let code = answer.get("code");
    if !answer.is_object()
        || answer["ok"] == false
        || answer["success"] == false
        || code.is_some_and(|code| !matches!(code.as_u64(), Some(0 | 200)))
    {
        return Err("Anybox did not acknowledge the operation".into());
    }
    if open_saved {
        let target = Url::parse(text(&answer, "url"))
            .map_err(|_| "Anybox saved the note but returned no valid link")?;
        if target.scheme() != "anybox" {
            return Err("Anybox saved the note but returned an unexpected link".into());
        }
        open(ctx, target.as_str()).await?;
    }
    hide(ctx).await?;
    Ok(sdk::no_view("Anybox acknowledged the request"))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

async fn options(path: &str) -> Result<Vec<(String, String)>, String> {
    let data = request(path, None, None).await?;
    let items = data.as_array().ok_or("Anybox did not return a list")?;
    Ok(items
        .iter()
        .filter_map(|value| {
            let id = text(value, "id");
            let name = text(value, "name");
            (valid_id(id) && !name.is_empty())
                .then(|| (id.to_owned(), name.chars().take(200).collect()))
        })
        .take(250)
        .collect())
}

async fn load_save_fields(
    ctx: &ExtensionContext,
    command: &str,
    state: &mut Value,
) -> Result<(), String> {
    let note = command == "saveNote";
    let mut fields = Vec::new();
    let mut tags = Vec::new();
    let mut folders = Vec::new();
    if note {
        let default = if flag(&state["preferences"], "autoFill", true) {
            let content = ctx
                .host("host.clipboard.read", json!({"format":"text"}))
                .await?;
            let value = content
                .as_str()
                .or_else(|| content["text"].as_str())
                .ok_or("Invalid clipboard text reply")?;
            input(value).unwrap_or_default().to_owned()
        } else {
            String::new()
        };
        fields.push(field("Form.TextArea", "note", "Note", &default));
    }
    if note || command.ends_with("WithTags") {
        tags = options("tags").await?;
        fields.push(node(
            "Form.TagPicker",
            json!({"id":"tags","title":"Tags","defaultValue":[]}),
            tags.iter()
                .map(|(id, title)| {
                    node(
                        "Form.TagPicker.Item",
                        json!({"value":id,"title":title}),
                        vec![],
                    )
                })
                .collect(),
        ));
    }
    if note || command.ends_with("WithFolder") {
        folders = options("folders").await?;
        let mut choices = vec![(String::new(), "No folder".into())];
        choices.extend(folders.iter().cloned());
        fields.push(dropdown("folder", "Folder", &choices, ""));
    }
    fields.push(field("Form.TextField", "comment", "Comment", ""));
    fields.push(node(
        "Form.Checkbox",
        json!({"id":"starred","label":"Starred","defaultValue":false}),
        vec![],
    ));
    state["tags"] = json!(tags.into_iter().map(|(id, _)| id).collect::<Vec<_>>());
    state["folders"] = json!(folders.into_iter().map(|(id, _)| id).collect::<Vec<_>>());
    state["saveFields"] = json!(fields);
    Ok(())
}

const CHECK_SAVE: &str =
    "The previous save may have completed. Check Anybox before submitting again.";

fn saved_form(
    command: &str,
    state: &mut Value,
    fence: &CommitFence,
    message: Option<&str>,
) -> Value {
    let mut fields = array(&state["saveFields"]).to_vec();
    if let Some(message) = message {
        if command == "saveNote" {
            fields[0]["props"]["defaultValue"] = json!("");
        }
        fields.insert(0, description(message));
    }
    let mut view = View::default();
    let nonce = fence.next();
    let mut actions = vec![view.submit_once("Save to Anybox", "save", command, nonce)];
    if command == "saveNote" {
        actions.push(view.submit_once("Save and Open in Anybox", "save-open", command, nonce));
    }
    view.form(TITLE, fields, actions, state)
}

fn save_request(
    command: &str,
    values: &Value,
    state: &Value,
) -> Result<(&'static str, Value), String> {
    let path = match command {
        "saveNote" => "save",
        "saveCurrentTabWithTags" | "saveCurrentTabWithFolder" => "save-current-tab",
        "pasteWithTags" | "pasteWithFolder" => "paste",
        _ => return Err("Unknown save action".into()),
    };
    let mut data =
        json!({"comment":input(text(values,"comment"))?, "starred":flag(values,"starred",false)});
    if command == "saveNote" {
        let note = input(text(values, "note"))?;
        if note.trim().is_empty() {
            return Err("Enter a note to save".into());
        }
        data["note"] = json!(note);
    }
    if let Some(tags) = values["tags"].as_array() {
        if tags.len() > 50 || tags.iter().any(|id| !array(&state["tags"]).contains(id)) {
            return Err("Choose tags returned by Anybox".into());
        }
        data["tags"] = json!(tags);
    }
    let folder = text(values, "folder");
    if !folder.is_empty() {
        if !array(&state["folders"]).contains(&json!(folder)) {
            return Err("Choose a folder returned by Anybox".into());
        }
        data["folder"] = json!(folder);
    }
    Ok((path, data))
}

fn http_target(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

async fn search(state: &mut Value) -> CoreResult {
    let key = pref(state, "api_key");
    if key.trim().is_empty() {
        return Ok(View::default().finish(TITLE, list("Search Anybox links", state, vec![
            empty("Anybox API key required", "Copy it from Anybox Settings → General and enter it in the Search Links preferences."),
        ]), state));
    }
    let query = text(state, "query");
    let scope = text(state, "scope");
    let path = {
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        params.append_pair("q", query).append_pair("limit", "50");
        if let Some((kind @ ("tag" | "folder"), id)) = scope.split_once(':') {
            params.append_pair(kind, id);
        }
        format!("search?{}", params.finish())
    };
    let data = request(&path, Some(key), None).await?;
    let links = data
        .as_array()
        .ok_or("Anybox did not return search results")?;
    let mut view = View::default();
    let mut rows = Vec::new();
    for link in links.iter().take(50) {
        let bookmark = text(link, "id");
        let target = text(link, "url");
        let id = row_id((bookmark, target));
        let mut actions = Vec::new();
        if let Some(url) = http_target(target) {
            actions.push(view.action(&id, "Open Link", "open", url.as_str()));
            actions.push(view.action(&id, "Copy Link", "copy", url.as_str()));
        }
        if valid_id(bookmark) {
            actions.push(view.action(
                &id,
                "Show in Anybox",
                "get",
                &format!("document/{bookmark}"),
            ));
        }
        if actions.is_empty() {
            continue;
        }
        let mut description = vec![target];
        if flag(&state["preferences"], "showFolders", true) {
            description.push(text(&link["folder"], "name"));
        }
        if flag(&state["preferences"], "showTags", true) {
            description.extend(array(&link["tags"]).iter().map(|tag| {
                tag["originalName"]
                    .as_str()
                    .unwrap_or_else(|| text(tag, "name"))
            }));
        }
        let subtitle = description
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
            .chars()
            .take(400)
            .collect::<String>();
        let title = text(link, "title");
        let title = if title.is_empty() { target } else { title };
        let title: String = title.chars().take(240).collect();
        rows.push(item(&id, &title, &subtitle, actions));
    }

    if scope.is_empty() {
        for (pref_key, kind, endpoint) in [
            ("searchTags", "tag", "tags"),
            ("searchFolders", "folder", "folders"),
        ] {
            if !flag(&state["preferences"], pref_key, kind == "tag") {
                continue;
            }
            // Missing optional scopes must not hide otherwise valid bookmark results.
            for (id, name) in options(endpoint)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, name)| matches_query(query, name))
                .take(12)
            {
                let scope_id = format!("{kind}:{id}");
                let action = view.action(&scope_id, "Search This Scope", "scope", &scope_id);
                rows.push(item(&scope_id, &name, kind, vec![action]));
            }
        }
    } else {
        let action = view.action("clear", "Clear Scope", "scope", "");
        rows.push(item("clear", "Search All Bookmarks", "", vec![action]));
    }
    if rows.is_empty() {
        rows.push(empty(
            "No Anybox matches",
            "Try a different bookmark search",
        ));
    }
    let root = list("Search Anybox links", state, rows);
    Ok(view.finish(TITLE, root, state))
}

async fn show_choices(command: &str, state: &mut Value, fence: &CommitFence) -> CoreResult {
    let mut view = View::default();
    let mut rows = Vec::new();
    let nonce = fence.next();
    let descriptors: &[(&str, &str)] = if command == "showList" {
        &[
            ("presets", ""),
            ("filters", "filter/"),
            ("tags", "tag/"),
            ("folders", "folder/"),
        ]
    } else {
        &[("anydock-profiles", "")]
    };
    let query = text(state, "query");
    for (endpoint, prefix) in descriptors {
        for (id, name) in options(endpoint)
            .await?
            .into_iter()
            .filter(|(_, name)| matches_query(query, name))
        {
            let (title, verb, path) = match command {
                "showList" => ("Show List in Anybox", "get", format!("show/{prefix}{id}")),
                "switchAnydock" => ("Switch to Profile", "post", format!("switch-profile/{id}")),
                _ => (
                    "Open All Items",
                    "post",
                    format!("open-all-in-profile/{id}"),
                ),
            };
            let row = format!("{endpoint}:{id}");
            let action = if verb == "post" {
                view.bind_once(&row, title, "Action", verb, &path, nonce)
            } else {
                view.action(&row, title, verb, &path)
            };
            rows.push(item(&row, &name, endpoint, vec![action]));
        }
    }
    if rows.is_empty() {
        rows.push(empty("No matches", "Try a different search"));
    }
    let root = list(
        if command == "showList" {
            "Find an Anybox list"
        } else {
            "Find an Anydock profile"
        },
        state,
        rows,
    );
    Ok(view.finish(TITLE, root, state))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    fence: &CommitFence,
) -> CoreResult {
    let immediate = match command {
        "quickSave" => Some("show-quick-save"),
        "saveCurrentTab" => Some("save-current-tab"),
        "paste" => Some("paste"),
        "toggleAnydock" => Some("toggle-anydock"),
        "toggleStashbox" => Some("toggle-stashbox"),
        "toggleLinkDetection" => Some("toggle-link-detection"),
        _ => None,
    };
    if let Some(path) = immediate {
        return if operation == RUN {
            dispatch(ctx, path, Some(json!({})), false).await
        } else {
            Ok(sdk::unchanged())
        };
    }

    if operation == ACTION {
        let value = text(route, "value");
        match text(route, "verb") {
            "open" => return open(ctx, value).await,
            "copy" => return transfer(ctx, "copy", value).await,
            "get" => return dispatch(ctx, value, None, false).await,
            "post" => {
                let lease = WriteLease::from_route(state, route)?;
                let error = if fence.consume(lease) {
                    match dispatch(ctx, value, Some(json!({})), false).await {
                        Ok(result) => return Ok(result),
                        Err(error) => Some(error),
                    }
                } else {
                    None
                };
                let mut view = show_choices(command, state, fence).await?;
                view["effects"] = json!([{"kind":"toast","style":"failure","title":"Check Anybox before trying again",
                    "message":error.unwrap_or_else(|| "The previous request may have completed.".into())}]);
                return Ok(view);
            }
            verb @ ("save" | "save-open") => {
                let lease = WriteLease::from_route(state, route)?;
                if fence.used(lease) {
                    return Ok(saved_form(command, state, fence, Some(CHECK_SAVE)));
                }
                let (path, data) = save_request(command, &payload["formValues"], state)?;
                if !fence.consume(lease) {
                    return Ok(saved_form(command, state, fence, Some(CHECK_SAVE)));
                }
                return match dispatch(ctx, path, Some(data), verb == "save-open").await {
                    Ok(result) => Ok(result),
                    Err(error) => Ok(saved_form(
                        command,
                        state,
                        fence,
                        Some(&format!("{error}. {CHECK_SAVE}")),
                    )),
                };
            }
            "scope" => {
                state["scope"] = json!(value);
                state["query"] = json!("");
            }
            _ => return Err("Unknown Anybox action".into()),
        }
    }
    match command {
        "search" => search(state).await,
        "showList" | "switchAnydock" | "openAnydock" => show_choices(command, state, fence).await,
        _ if operation == RUN || operation == REFRESH => {
            load_save_fields(ctx, command, state).await?;
            Ok(saved_form(command, state, fence, None))
        }
        _ => Ok(sdk::unchanged()),
    }
}
