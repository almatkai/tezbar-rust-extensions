use crate::{
    array, clipped,
    http::{self, Api},
    numeric_id, text,
    ui::{self, Screen},
    REFRESH, RUN, SEARCH,
};
use reqwest::Method;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use url::Url;

const TITLE: &str = "GitHub Gist";
const FILTERS: &[(&str, &str)] = &[
    ("mine", "My Gists"),
    ("starred", "Starred Gists"),
    ("public", "Public Gists"),
];
const MAX_CONTENT: usize = 100_000;

fn gist_id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| (5..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn browser(raw: &str) -> Option<Url> {
    ui::safe_url(raw).filter(|url| url.host_str() == Some("gist.github.com"))
}

async fn account(api: &Api<'_>) -> Result<Value, String> {
    let user = api.json(Method::GET, "/user", "", &[], None).await?;
    if numeric_id(&user["id"]).is_none() || !crate::slug(text(&user, "login")) {
        return Err("GitHub did not verify an account".into());
    }
    Ok(json!({"id":user["id"],"login":user["login"]}))
}

async fn load(api: &Api<'_>, state: &mut Value, prefs: &Value) -> Result<(), String> {
    state["account"] = account(api).await?;
    let scope = text(state, "scope");
    let path = match scope {
        "public" => "/gists/public",
        "starred" => "/gists/starred",
        _ => "/gists",
    };
    let count = match text(prefs, "perPage") {
        size @ ("50" | "80" | "100") => size,
        _ => "30",
    };
    let page = state["page"].as_u64().unwrap_or(1).to_string();
    let entries = api
        .json(
            Method::GET,
            path,
            "",
            &[("page", &page), ("per_page", count)],
            None,
        )
        .await?;
    let entries = entries
        .as_array()
        .ok_or("GitHub returned an invalid gist list")?;
    state["more"] = json!(entries.len() == count.parse::<usize>().unwrap_or(30));
    state["entries"] = json!(entries);
    Ok(())
}

fn list(state: &mut Value, prefs: &Value, message: &str) -> Value {
    let mut screen = Screen::default();
    let query = text(state, "search").to_owned();
    let lower = query.to_lowercase();
    let scope = text(state, "scope").to_owned();
    let page = state["page"].as_u64().unwrap_or(1);
    let detail = prefs["detail"] != false;
    let mut rows = vec![];
    if !message.is_empty() {
        rows.push(ui::row("message", message, "", vec![], None));
    }
    for entry in array(&state["entries"]) {
        let Some(id) = gist_id(&entry["id"]) else {
            continue;
        };
        let Some(files) = entry["files"].as_object() else {
            continue;
        };
        let desc = text(entry, "description");
        let owner = text(&entry["owner"], "login");
        for (name, file) in files.iter().take(25) {
            if rows.len() >= 200 {
                break;
            }
            if !format!("{name} {desc} {owner}")
                .to_lowercase()
                .contains(&lower)
            {
                continue;
            }
            let preview = screen.button("View File", "file", json!({"id":id,"name":name}));
            let visibility = if entry["public"] == true {
                "Public"
            } else {
                "Secret"
            };
            let subtitle = format!("{desc} · {owner} · {visibility}");
            let markdown = detail.then(|| {
                ui::plain(&format!(
                    "{desc}\n\n{owner} · {visibility}\n\n{} · {} bytes",
                    text(file, "language"),
                    file["size"].as_u64().unwrap_or_default()
                ))
            });
            rows.push(ui::row(
                &format!("{id}/{name}"),
                name,
                &subtitle,
                vec![preview],
                markdown,
            ));
        }
    }
    let select = screen.add("Filter Gists", "Action", "scope", Value::Null);
    let dropdown = ui::options(
        "List.Dropdown",
        json!({"value":scope,"actionId":select}),
        FILTERS,
    );
    let mut actions = vec![screen.button("Reload", "reload", Value::Null)];
    if page > 1 {
        actions.push(screen.button("Previous Page", "page", json!(page - 1)));
    }
    if state["more"] == true && page < 1000 {
        actions.push(screen.button("Next Page", "page", json!(page + 1)));
    }
    screen.list(
        state,
        &format!("Search Gists · Page {page}"),
        &query,
        detail,
        rows,
        actions,
        Some(dropdown),
    )
}

fn filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !matches!(name, "." | "..")
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

fn content(file: &Value) -> Option<&str> {
    (file["truncated"] == false)
        .then(|| file["content"].as_str())
        .flatten()
        .filter(|s| s.len() <= MAX_CONTENT)
}

async fn fetch_gist(api: &Api<'_>, id: &str) -> Result<Value, String> {
    let gist = api
        .json(Method::GET, &format!("/gists/{id}"), "", &[], None)
        .await?;
    if gist_id(&gist["id"]) != Some(id) || numeric_id(&gist["owner"]["id"]).is_none() {
        return Err("GitHub did not verify the requested gist and owner".into());
    }
    Ok(gist)
}

fn snapshot(gist: &Value) -> Value {
    json!({
        "id":gist["id"], "owner":gist["owner"]["id"], "updated":gist["updated_at"],
        "revision":gist["history"][0_usize]["version"], "files":gist["files"],
        "description":gist["description"], "public":gist["public"],
    })
}

fn file_view(state: &mut Value, gist: &Value, name: &str, prefs: &Value) -> Result<Value, String> {
    let file = gist["files"]
        .get(name)
        .ok_or("GitHub did not return the selected file")?;
    let id = gist["id"].clone();
    let text_content = content(file);
    let mut screen = Screen::default();
    let mut actions = vec![];
    if let Some(value) = text_content {
        let copy = screen.button("Copy File", "copy", json!(value));
        let paste = screen.button("Paste File", "paste", json!(value));
        if prefs["primaryAction"] == "copy" {
            actions.extend([copy, paste]);
        } else {
            actions.extend([paste, copy]);
        }
        actions.push(screen.button(
            "Clone File As New Gist",
            "clone",
            json!({"name":name,"content":value}),
        ));
    }
    if let Some(url) = browser(text(gist, "html_url")) {
        actions.push(screen.button("Open Gist in Browser", "open", json!(url.as_str())));
        actions.push(screen.button("Copy Gist Link", "copy", json!(url.as_str())));
    }
    actions.push(screen.button("Copy Gist ID", "copy", id.clone()));
    if let Some(raw) = ui::safe_url(text(file, "raw_url"))
        .filter(|url| url.host_str() == Some("gist.githubusercontent.com"))
    {
        actions.push(screen.button("Copy Raw Link", "copy", json!(raw.as_str())));
    }
    let target = json!({"id":id,"name":name});
    if gist["owner"]["id"] == state["account"]["id"] {
        if text_content.is_some() {
            actions.push(screen.button("Edit File", "edit", target));
        }
        actions.push(screen.button("Delete Gist", "delete", json!(null)));
    }
    let star_label = if state["scope"] == "starred" {
        "Unstar Gist"
    } else {
        "Star Gist"
    };
    actions.push(screen.button(star_label, "star", json!(null)));
    actions.push(screen.button("Back to Gists", "back", Value::Null));
    let preview = text_content.map_or_else(
        || "This file could not be previewed inline. Open the gist to see its contents.".into(),
        |value| ui::plain(&clipped(value, 16000)),
    );
    state["selected"] = gist.clone();
    Ok(screen.detail(state, name, &preview, actions))
}

fn form(state: &mut Value, draft: &Value, edit: Option<&str>, error: &str) -> Value {
    let mut screen = Screen::default();
    let mut fields = vec![ui::field(
        "Form.TextField",
        "description",
        "Description",
        text(draft, "description"),
    )];
    let title = if edit.is_some() {
        "Edit Gist File"
    } else {
        "Create Gist"
    };
    if edit.is_none() {
        fields.push(ui::options(
            "Form.Dropdown",
            json!({"id":"visibility","title":"Visibility",
            "value":draft["visibility"].as_str().unwrap_or("secret")}),
            &[("secret", "Secret"), ("public", "Public")],
        ));
    }
    let file_slots = if edit.is_some() { 1 } else { 3 };
    for index in 1..=file_slots {
        let file_name = format!("filename{index}");
        let file_content = format!("content{index}");
        fields.push(ui::field(
            "Form.TextField",
            &file_name,
            &format!("File {index} Name"),
            text(draft, &file_name),
        ));
        fields.push(ui::field(
            "Form.TextArea",
            &file_content,
            "Content",
            text(draft, &file_content),
        ));
    }
    if !error.is_empty() {
        fields.push(ui::node("Form.Description", json!({"text":error}), vec![]));
    }
    let submit = screen.submit("Review Gist", "review-form", json!(edit));
    let actions = if text(state, "command") == "search-gists" {
        vec![submit, screen.button("Back to Gists", "back", Value::Null)]
    } else {
        vec![submit]
    };
    screen.form(state, title, fields, actions)
}

fn submission(
    values: &Value,
    old_name: Option<&str>,
    gist: &Value,
) -> Result<(Value, String), String> {
    let desc = text(values, "description");
    if desc.len() > 1000 || desc.chars().any(char::is_control) {
        return Err("Enter a single-line description of up to 1,000 bytes.".into());
    }
    let mut files = Map::new();
    let mut names = Vec::new();
    let mut size = 0;
    for index in 1..=if old_name.is_some() { 1 } else { 3 } {
        let name = text(values, &format!("filename{index}")).trim();
        let body = text(values, &format!("content{index}"));
        if index > 1 && name.is_empty() && body.is_empty() {
            continue;
        }
        if !filename(name) || body.trim().is_empty() || body.contains('\0') {
            return Err("Each file needs a valid filename and non-empty text content.".into());
        }
        size += body.len();
        if size > MAX_CONTENT {
            return Err("Gist content must be at most 100,000 bytes.".into());
        }
        let key = old_name.unwrap_or(name);
        if old_name.is_some_and(|old| old != name) && gist["files"].get(name).is_some() {
            return Err("Another file already has that name.".into());
        }
        if files
            .insert(key.into(), json!({"filename":name,"content":body}))
            .is_some()
        {
            return Err("Filenames must be unique.".into());
        }
        names.push(name);
    }
    let mut data = json!({"description":desc,"files":files});
    let visibility = if old_name.is_some() {
        if gist["public"] == true {
            "Public"
        } else {
            "Secret"
        }
    } else {
        let public = match text(values, "visibility") {
            "" | "secret" => false,
            "public" => true,
            _ => return Err("Choose Secret or Public visibility.".into()),
        };
        data["public"] = json!(public);
        if public {
            "Public"
        } else {
            "Secret"
        }
    };
    Ok((
        data,
        format!(
            "{visibility} gist\nDescription: {desc}\nFiles: {}",
            names.join(", ")
        ),
    ))
}

async fn input(ctx: &ExtensionContext) -> String {
    for (method, params) in [
        ("host.selection.read", json!({"kind":"text"})),
        ("host.clipboard.read", json!({"format":"text"})),
    ] {
        if let Ok(reply) = ctx.host(method, params).await {
            if let Some(value) = reply
                .as_str()
                .or_else(|| reply["text"].as_str())
                .or_else(|| reply["content"].as_str())
            {
                if !value.trim().is_empty() && value.len() <= MAX_CONTENT {
                    return value.into();
                }
            }
        }
    }
    String::new()
}

async fn write(api: &Api<'_>, expected: &Value, operation: &Value) -> Result<Value, String> {
    let current = account(api).await?;
    if &current != expected {
        return Err("The GitHub account changed. Reload before trying again.".into());
    }
    let verb = text(operation, "verb");
    if verb == "create" {
        let result = api
            .json(Method::POST, "/gists", "", &[], Some(&operation["data"]))
            .await?;
        if gist_id(&result["id"]).is_none() || result["owner"]["id"] != current["id"] {
            return Err(
                "GitHub did not verify the created gist. Check your Gists before retrying.".into(),
            );
        }
        return Ok(result);
    }
    let snap = &operation["snapshot"];
    let id = gist_id(&snap["id"]).ok_or("Invalid gist target")?;
    let fresh = fetch_gist(api, id).await?;
    if &snapshot(&fresh) != snap {
        return Err("The gist changed. Reload it before trying again.".into());
    }
    if matches!(verb, "edit" | "delete") && fresh["owner"]["id"] != current["id"] {
        return Err("The gist does not belong to this GitHub account.".into());
    }
    let base = format!("/gists/{id}");
    match verb {
        "edit" => {
            api.json(Method::PATCH, &base, "", &[], Some(&operation["data"]))
                .await
        }
        "delete" => api.json(Method::DELETE, &base, "", &[], None).await,
        "star" => {
            api.json(Method::PUT, &format!("{base}/star"), "", &[], None)
                .await
        }
        "unstar" => {
            api.json(Method::DELETE, &format!("{base}/star"), "", &[], None)
                .await
        }
        _ => Err("Unknown gist action".into()),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let token = text(prefs, "token");
    if token.is_empty() {
        return Ok(ui::settings(state, TITLE, "GitHub Personal Access Token"));
    }
    let api = Api::new(http::GITHUB, token)?;
    let op = text(route, "op");
    let target = &route["target"];
    let create = command == "create-gist";
    if operation == RUN {
        state["command"] = json!(command);
        state["scope"] = json!(match text(prefs, "defaultGistTag") {
            "Starred Gists" => "starred",
            "Public Gists" => "public",
            _ => "mine",
        });
        state["page"] = json!(1);
    }
    if create && (matches!(operation, RUN | REFRESH) || op == "reload") {
        return match account(&api).await {
            Ok(user) => {
                state["account"] = user;
                let draft = json!({"content1":input(ctx).await});
                state["draft"] = draft.clone();
                Ok(form(state, &draft, None, ""))
            }
            Err(error) => Ok(ui::message(state, TITLE, &error)),
        };
    }
    match op {
        "open" => return ui::open(ctx, target.as_str().unwrap_or("")).await,
        "copy" => return ui::copy(ctx, target.as_str().unwrap_or("")).await,
        "paste" => {
            return ui::effect(ctx, "host.clipboard.pasteText", json!({"text":target})).await
        }
        "file" => {
            let id = gist_id(&target["id"]).ok_or("Invalid gist target")?;
            return match fetch_gist(&api, id).await {
                Ok(gist) => file_view(state, &gist, text(target, "name"), prefs),
                Err(error) => Ok(ui::message(state, TITLE, &error)),
            };
        }
        "clone" => {
            let draft = json!({"filename1":target["name"],"content1":target["content"]});
            return Ok(form(state, &draft, None, ""));
        }
        "edit" => {
            let gist = &state["selected"];
            let name = text(target, "name");
            let file = gist["files"]
                .get(name)
                .and_then(content)
                .ok_or("This file cannot be edited inline")?;
            let draft = json!({"description":gist["description"],"filename1":name,"content1":file});
            return Ok(form(state, &draft, Some(name), ""));
        }
        "review-form" => {
            let values = &payload["formValues"];
            let old = target.as_str();
            let gist = &state["selected"];
            let (data, summary) = match submission(values, old, gist) {
                Ok(result) => result,
                Err(error) => return Ok(form(state, values, old, &error)),
            };
            let (title, verb) = if old.is_some() {
                ("Update Gist", "edit")
            } else {
                ("Create Gist", "create")
            };
            let summary = format!(
                "GitHub account: {}\n{summary}",
                text(&state["account"], "login")
            );
            let write = json!({"verb":verb,"data":data,"snapshot":snapshot(gist),"account":state["account"]});
            state["draft"] = values.clone();
            state["edit-name"] = json!(old);
            return Ok(ui::review(state, title, &summary, write));
        }
        "delete" | "star" => {
            let gist = &state["selected"];
            let (title, verb) = match (op, text(state, "scope")) {
                ("delete", _) => ("Delete Gist", "delete"),
                (_, "starred") => ("Unstar Gist", "unstar"),
                _ => ("Star Gist", "star"),
            };
            let summary = format!(
                "GitHub account: {}\nGist: {} — {}\nOwner: {}",
                text(&state["account"], "login"),
                text(gist, "id"),
                text(gist, "description"),
                text(&gist["owner"], "login")
            );
            let write = json!({"verb":verb,"snapshot":snapshot(gist),"account":state["account"]});
            return Ok(ui::review(state, title, &summary, write));
        }
        "dispatch" => {
            if !ui::authorize(ctx, payload, route).await? {
                let draft = state["draft"].clone();
                let name = state["edit-name"].as_str().map(str::to_owned);
                if create
                    || text(&target["write"], "verb") == "edit"
                    || text(&target["write"], "verb") == "create"
                {
                    return Ok(form(state, &draft, name.as_deref(), "Canceled."));
                }
                return Ok(list(state, prefs, "Canceled."));
            }
            let result = write(&api, &target["write"]["account"], &target["write"]).await;
            return match result {
                Ok(gist) if text(&target["write"], "verb") == "create" => {
                    let mut screen = Screen::default();
                    let mut actions = vec![screen.button("Back", "reload", Value::Null)];
                    if let Some(url) = browser(text(&gist, "html_url")) {
                        actions.insert(
                            0,
                            screen.button("Open Gist in Browser", "open", json!(url.as_str())),
                        );
                        actions.push(screen.button("Copy Gist Link", "copy", json!(url.as_str())));
                    }
                    state["draft"] = Value::Null;
                    Ok(screen.detail(state, TITLE, "Gist created.", actions))
                }
                Ok(_) => match load(&api, state, prefs).await {
                    Ok(()) => Ok(list(state, prefs, "Gist updated.")),
                    Err(error) => Ok(ui::message(
                        state,
                        TITLE,
                        &format!("Gist updated. Refresh failed. {error}"),
                    )),
                },
                Err(error) => Ok(ui::message(state, TITLE, &error)),
            };
        }
        "back" if create => {
            let draft = state["draft"].clone();
            return Ok(form(state, &draft, None, ""));
        }
        "back" => return Ok(list(state, prefs, "")),
        "scope" => {
            let scope = ui::dropdown_value(payload);
            if FILTERS.iter().any(|(value, _)| *value == scope) {
                state["scope"] = json!(scope);
                state["page"] = json!(1);
            }
        }
        "page" => state["page"] = target.clone(),
        _ => {}
    }
    if operation == SEARCH {
        state["search"] = json!(clipped(text(payload, "searchText"), 200));
        return Ok(list(state, prefs, ""));
    }
    match load(&api, state, prefs).await {
        Ok(()) => Ok(list(state, prefs, "")),
        Err(error) => Ok(ui::message(state, TITLE, &error)),
    }
}
