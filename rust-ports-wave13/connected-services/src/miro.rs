//! Miro: create boards, find and open them, and manage who can see them.
//! Uses an access token from the settings; the original sign-in service only serves Raycast.
use crate::shared::{choice, confirm, field, finish, first, form_clean, form_text, list, message, note, notify, open_settings, preference, search_failed};
use chrono::{DateTime, Local};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.miro.com";
const PAGE: usize = 50;
const MOST: usize = 200;
const NAME_LIMIT: usize = 60;
const DESCRIPTION_LIMIT: usize = 300;
const ROLES: [(&str, &str); 5] = [
    ("viewer", "Viewer"),
    ("commenter", "Commenter"),
    ("editor", "Editor"),
    ("coowner", "Co-owner"),
    ("owner", "Owner"),
];

fn role_name(role: &str) -> &'static str {
    ROLES.iter().find(|r| r.0 == role).map_or("No role", |r| r.1)
}

fn failure(status: u16) -> String {
    match status {
        400 => "Miro did not accept the request.".into(),
        401 => "Miro rejected the access token. Create a new one and put it in the settings.".into(),
        403 => "The access token is not allowed to do this. It needs the boards:read and boards:write scopes.".into(),
        404 => "Miro could not find that board or member.".into(),
        409 => "Miro refused the change, because it conflicts with the current state of the board.".into(),
        429 => "Miro is limiting requests. Try again in a minute.".into(),
        500..=599 => format!("Miro is having problems (HTTP {status}). Try again later."),
        _ => format!("Miro answered with HTTP {status}."),
    }
}

async fn call(token: &str, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    let changes = method != Method::GET;
    let mut request = web::Request::new(method, format!("{API}{path}")).bearer(token);
    if let Some(body) = body {
        request = request.body(web::Body::Json(body));
    }
    let reply = request.send().await.map_err(|reason| match changes {
        true => format!("{reason} It is not known whether Miro made the change; refresh to see."),
        false => reason,
    })?;
    if !reply.ok() {
        return Err(failure(reply.status));
    }
    match reply.body.iter().all(u8::is_ascii_whitespace) {
        true => Ok(Value::Null),
        false => reply.json(),
    }
}

/// The team the token belongs to: new boards go there, and My Boards lists only it.
async fn team(token: &str) -> Result<String, String> {
    let info = call(token, Method::GET, "/v1/oauth-token", None).await?;
    let id = info["team"]["id"].as_str().map(str::to_owned).or_else(|| info["team"]["id"].as_u64().map(|n| n.to_string()));
    id.filter(|id| !id.is_empty()).ok_or_else(|| "Miro did not say which team the token belongs to.".into())
}

fn slim(board: &Value) -> Option<Value> {
    let id = board["id"].as_str().filter(|id| !id.is_empty())?;
    Some(json!({
        "id": id,
        "name": ui::clean_line(first(&[ui::text(board, "name")], "Untitled board"), 200),
        "description": ui::clean_line(ui::text(board, "description"), 400),
        "link": web::safe_link(ui::text(board, "viewLink")),
        "owner": ui::clean_line(ui::text(&board["owner"], "name"), 100),
        "modified": ui::text(board, "modifiedAt"),
    }))
}

/// Loads the first page, or the page after what `state` holds, and keeps the result in `state`.
async fn load(token: &str, state: &mut Value, more: bool) -> Result<(), String> {
    let recent = state["recent"] == true;
    let mut path = format!("/v2/boards?limit={PAGE}&sort={}", if recent { "last_opened" } else { "default" });
    if !recent {
        if ui::text(state, "team").is_empty() {
            state["team"] = json!(team(token).await?);
        }
        path += &format!("&team_id={}", sdk::encode_component(ui::text(state, "team")));
    }
    let query = ui::clean_line(ui::text(state, "query"), 500);
    if !query.is_empty() {
        path += &format!("&query={}", sdk::encode_component(&query));
    }
    let offset = if more { state["offset"].as_u64().unwrap_or(0) as usize } else { 0 };
    path += &format!("&offset={offset}");
    let page = call(token, Method::GET, &path, None).await?;
    let rows = page["data"].as_array().ok_or("Miro answered in an unexpected format.")?;
    let mut boards = if more { list(&state["boards"]).to_vec() } else { vec![] };
    let known = boards.len();
    for board in rows.iter().filter_map(slim) {
        if !boards.iter().any(|b| b["id"] == board["id"]) {
            boards.push(board);
        }
    }
    let next = offset + rows.len();
    let total = page["total"].as_u64().unwrap_or(0) as usize;
    state["more"] = json!(next < total && !rows.is_empty() && boards.len() > known && boards.len() < MOST);
    state["offset"] = json!(next);
    state["boards"] = json!(boards);
    Ok(())
}

fn no_token(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    view.action("Open Settings", "settings", Value::Null);
    view.action("Create an App in Miro", "open", "https://miro.com/app/settings/user-profile/apps");
    view.action("Try Again", "refresh", Value::Null);
    let text = "# Add a Miro access token\n\n\
        1. In Miro, open your profile settings, then **Your apps**, and create an app.\n\
        2. Give it the scopes `boards:read` and `boards:write`.\n\
        3. Install it to your team and copy the access token.\n\
        4. Paste the token into this extension's settings in Tezbar.";
    message(view, state, "Miro", text, None)
}

fn problem(state: &mut Value, title: &str, reason: &str, retry: &str, data: Value, back: bool) -> Value {
    let mut view = ui::View::default();
    view.action("Refresh", retry, data);
    view.action("Open Settings", "settings", Value::Null);
    let back = back.then(|| view.callback("back", Value::Null));
    message(view, state, title, &format!("# {title}\n\n{}\n\nPress Refresh to try again.", ui::escape_markdown(reason)), back)
}

fn when(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn show_boards(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let boards = list(&state["boards"]).to_vec();
    let rows = if boards.is_empty() {
        let text = if ui::text(state, "query").is_empty() { "Create one with the Create Board command." } else { "Try another search." };
        vec![ui::empty("List.EmptyView", "No boards found", text, &[refresh])]
    } else {
        boards
            .iter()
            .map(|board| {
                let data = json!({"id": board["id"], "name": board["name"]});
                let mut ids = vec![];
                if let Some(link) = board["link"].as_str() {
                    ids = view.link_actions("Open in Browser", "Copy Board Link", link);
                }
                ids.push(view.action("Show Board Members", "members", data.clone()));
                ids.push(view.action("Invite to Board", "invite", data.clone()));
                ids.push(refresh.clone());
                ids.push(view.action("Delete Board", "delete", data));
                let mut row = ui::list_item(ui::text(board, "id"), ui::text(board, "name"), ui::text(board, "description"), None, ids);
                row["props"]["accessories"] = json!([{"text": ui::text(board, "owner")}, {"text": when(ui::text(board, "modified"))}]);
                row
            })
            .collect()
    };
    let title = if state["recent"] == true { "Recent Boards" } else { "My Boards" };
    let more = state["more"] == true;
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search boards", "__hasServerSearch": true, "filtering": false,
               "pagination": {"hasMore": more}}),
        rows,
    );
    finish(view, state, title, root)
}

async fn boards(token: &str, state: &mut Value, more: bool) -> Value {
    match load(token, state, more).await {
        Ok(()) => show_boards(state),
        Err(reason) if more => notify(show_boards(state), "Could not load more boards", &reason, false),
        Err(reason) if !ui::text(state, "query").trim().is_empty() => {
            let mut view = ui::View::default();
            view.action("Refresh", "refresh", Value::Null);
            view.action("Open Settings", "settings", Value::Null);
            search_failed(view, state, "Could not load your boards", &reason)
        }
        Err(reason) => problem(state, "Could not load your boards", &reason, "refresh", Value::Null, false),
    }
}

async fn members(token: &str, state: &mut Value, board: &Value) -> Value {
    let path = format!("/v2/boards/{}/members?limit={PAGE}", sdk::encode_component(ui::text(board, "id")));
    let page = match call(token, Method::GET, &path, None).await {
        Ok(page) if page["data"].is_array() => page,
        other => {
            let reason = other.err().unwrap_or_else(|| "Miro answered in an unexpected format.".into());
            return problem(state, "Could not load the members", &reason, "members", board.clone(), true);
        }
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "members", board.clone());
    let back = view.callback("back", Value::Null);
    let rows: Vec<Value> = list(&page["data"])
        .iter()
        .filter_map(|member| {
            let id = member["id"].as_str().map(str::to_owned).or_else(|| member["id"].as_u64().map(|n| n.to_string()))?;
            let name = ui::clean_line(first(&[ui::text(member, "name")], "Unnamed member"), 200);
            let role = ui::text(member, "role");
            let data = json!({"board": board, "id": id, "name": name, "role": role});
            let ids = vec![
                view.action("Change Role", "role", data.clone()),
                refresh.clone(),
                view.action("Remove from Board", "remove", data),
            ];
            Some(ui::list_item(&id, &name, role_name(role), None, ids))
        })
        .collect();
    let total = page["total"].as_u64().unwrap_or(0) as usize;
    let title = match total > rows.len() {
        true => format!("First {} of {total} members", rows.len()),
        false => "Members".into(),
    };
    let children = match rows.is_empty() {
        true => vec![ui::empty("List.EmptyView", "No members", "Invite someone from the board list.", &[refresh])],
        false => vec![ui::section(&title, rows)],
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search members", "backActionId": back}), children);
    finish(view, state, ui::text(board, "name"), root)
}

fn show_invite(state: &mut Value, board: &Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Send Invitation", "send-invite", board.clone())];
    let back = view.callback("back", Value::Null);
    let fields = vec![
        field("TextField", "email", "Email", json!({"placeholder": "Separate several addresses with commas", "required": true})),
        choice("role", "Role", "viewer", ROLES.get(..4).unwrap_or(&ROLES)),
        field("TextArea", "message", "Message", json!({"placeholder": "Optional"})),
    ];
    let title = format!("Invite to {}", ui::text(board, "name"));
    finish(view, state, &title, ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields))
}

fn show_role(state: &mut Value, member: &Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Change Role", "save-role", member.clone())];
    let back = view.callback("members", member["board"].clone());
    let current = first(&[ui::text(member, "role")], "viewer");
    let fields = vec![choice("role", "Role", current, &ROLES), note("Making someone the owner takes ownership away from the current owner.")];
    let root = ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields);
    finish(view, state, ui::text(member, "name"), root)
}

fn emails(raw: &str) -> Result<Vec<String>, String> {
    let all: Vec<String> = raw
        .split([',', ';', ' ', '\n', '\t'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let valid = |address: &String| {
        address.len() <= 254
            && address.split_once('@').is_some_and(|(user, host)| {
                !user.is_empty() && !host.contains('@') && host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
            })
    };
    if all.is_empty() {
        return Err("Enter at least one email address.".into());
    }
    if all.len() > 20 {
        return Err("Miro accepts up to 20 addresses at once.".into());
    }
    match all.iter().find(|a| !valid(a)) {
        Some(bad) => Err(format!("\"{}\" is not an email address.", ui::clean_line(bad, 100))),
        None => Ok(all),
    }
}

async fn invite(ctx: &ExtensionContext, token: &str, state: &mut Value, payload: &Value, board: &Value) -> CoreResult {
    let people = match emails(form_text(payload, "email")) {
        Ok(people) => people,
        Err(reason) => return Ok(ui::toast("Invitation not sent", &reason, false)),
    };
    let chosen = form_text(payload, "role");
    let role = ROLES.iter().take(4).find(|r| r.0 == chosen).unwrap_or(&ROLES[0]);
    let text = format!("Miro emails {} and gives access to \"{}\" as {}.", people.join(", "), ui::text(board, "name"), role.1);
    if !confirm(ctx, "Send this invitation?", &text, "Invite").await? {
        return Ok(sdk::unchanged());
    }
    let mut body = json!({"emails": people, "role": role.0});
    let welcome = form_clean(payload, "message");
    if !welcome.is_empty() {
        body["message"] = json!(welcome);
    }
    let path = format!("/v2/boards/{}/members", sdk::encode_component(ui::text(board, "id")));
    Ok(match call(token, Method::POST, &path, Some(body)).await {
        Err(reason) => ui::toast("Invitation not sent", &reason, false),
        Ok(reply) => match list(&reply["failed"]).len() {
            0 => notify(show_boards(state), "Invitation sent", "", true),
            n => ui::toast(&format!("Miro refused {n} of {} addresses", people.len()), "The others were invited. Check the refused ones in Miro.", false),
        },
    })
}

async fn save_role(ctx: &ExtensionContext, token: &str, state: &mut Value, payload: &Value, member: &Value) -> CoreResult {
    let chosen = form_text(payload, "role");
    let Some(role) = ROLES.iter().find(|r| r.0 == chosen) else {
        return Ok(ui::toast("Choose a role", "", false));
    };
    let name = ui::text(member, "name");
    if role.0 == "owner" && !confirm(ctx, &format!("Make {name} the owner?"), "The current owner loses ownership of the board.", "Change Owner").await? {
        return Ok(sdk::unchanged());
    }
    let board = &member["board"];
    Ok(match call(token, Method::PATCH, &member_path(member), Some(json!({"role": role.0}))).await {
        Ok(_) => notify(members(token, state, board).await, &format!("{name} is now {}", role.1), "", true),
        Err(reason) => ui::toast("Role not changed", &reason, false),
    })
}

fn member_path(member: &Value) -> String {
    let board = sdk::encode_component(ui::text(&member["board"], "id"));
    format!("/v2/boards/{board}/members/{}", sdk::encode_component(ui::text(member, "id")))
}

async fn remove(ctx: &ExtensionContext, token: &str, state: &mut Value, member: &Value) -> CoreResult {
    let (name, board) = (ui::text(member, "name"), &member["board"]);
    let text = format!("{name} loses access to \"{}\".", ui::text(board, "name"));
    if !confirm(ctx, &format!("Remove {name}?"), &text, "Remove").await? {
        return Ok(sdk::unchanged());
    }
    Ok(match call(token, Method::DELETE, &member_path(member), None).await {
        Ok(_) => notify(members(token, state, board).await, "Member removed", "", true),
        Err(reason) => ui::toast("Member not removed", &reason, false),
    })
}

async fn delete(ctx: &ExtensionContext, token: &str, state: &mut Value, board: &Value) -> CoreResult {
    let title = format!("Delete \"{}\"?", ui::text(board, "name"));
    if !confirm(ctx, &title, "The board disappears for everyone who can open it.", "Delete").await? {
        return Ok(sdk::unchanged());
    }
    let path = format!("/v2/boards/{}", sdk::encode_component(ui::text(board, "id")));
    if let Err(reason) = call(token, Method::DELETE, &path, None).await {
        return Ok(ui::toast("Board not deleted", &reason, false));
    }
    let mut boards = list(&state["boards"]).to_vec();
    boards.retain(|b| b["id"] != board["id"]);
    state["boards"] = json!(boards);
    state["offset"] = json!(state["offset"].as_u64().unwrap_or(0).saturating_sub(1));
    Ok(notify(show_boards(state), "Board deleted", "", true))
}

fn show_create(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Create Board", "create", Value::Null)];
    let fields = vec![
        field("TextField", "name", "Board name", json!({"placeholder": "Sprint planning", "required": true})),
        field("TextArea", "description", "Description", json!({"placeholder": "Optional"})),
    ];
    finish(view, state, "Create Board", ui::node("Form", json!({"actionIds": ids}), fields))
}

async fn create(token: &str, state: &mut Value, payload: &Value) -> Value {
    let name = ui::clean_line(form_text(payload, "name"), 4096);
    let description = form_clean(payload, "description");
    for (label, text, limit) in [("The name", &name, NAME_LIMIT), ("The description", &description, DESCRIPTION_LIMIT)] {
        let length = text.chars().count();
        if length > limit {
            return ui::toast("Board not created", &format!("{label} has {length} characters. Miro accepts up to {limit}."), false);
        }
    }
    if name.is_empty() {
        return ui::toast("Give the board a name", "", false);
    }
    let made = async {
        let mut body = json!({"name": name, "teamId": team(token).await?});
        if !description.is_empty() {
            body["description"] = json!(description);
        }
        call(token, Method::POST, "/v2/boards", Some(body)).await
    };
    let board = match made.await {
        Ok(board) => board,
        Err(reason) => return ui::toast("Board not created", &reason, false),
    };
    let mut view = ui::View::default();
    if let Some(link) = web::safe_link(ui::text(&board, "viewLink")) {
        view.link_actions("Open in Browser", "Copy Board Link", &link);
    }
    view.action("Create Another Board", "form", Value::Null);
    let text = format!("# {}\n\nThe board is ready.", ui::escape_markdown(&name));
    notify(message(view, state, "Board Created", &text, None), "Board created", "", true)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let token = preference(payload, "accessToken");
    let creating = command == "create-board";
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_else(|| ("back".into(), Value::Null)),
        "extension:search-text-changed" if !creating && !token.is_empty() => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            state["query"] = json!(ui::text(payload, "searchText"));
            return Ok(boards(token, state, false).await);
        }
        "extension:load-more" if !creating && !token.is_empty() => {
            return Ok(match state["more"] == true {
                true => boards(token, state, true).await,
                false => sdk::unchanged(),
            });
        }
        _ => return Ok(sdk::unchanged()),
    };
    match verb.as_str() {
        "settings" => return open_settings(ctx).await,
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Board link copied").await,
        _ if token.is_empty() => return Ok(no_token(state)),
        _ => {}
    }
    if creating {
        return Ok(match verb.as_str() {
            "create" => create(token, state, payload).await,
            _ => show_create(state),
        });
    }
    state["recent"] = json!(command == "list-recent-boards");
    match verb.as_str() {
        "members" => Ok(members(token, state, &data).await),
        "invite" => Ok(show_invite(state, &data)),
        "send-invite" => invite(ctx, token, state, payload, &data).await,
        "role" => Ok(show_role(state, &data)),
        "save-role" => save_role(ctx, token, state, payload, &data).await,
        "remove" => remove(ctx, token, state, &data).await,
        "delete" => delete(ctx, token, state, &data).await,
        "back" if state["boards"].is_array() => Ok(show_boards(state)),
        _ => Ok(boards(token, state, false).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_split_and_checked() {
        assert_eq!(emails("a@b.co, c@d.org;\n").unwrap(), ["a@b.co", "c@d.org"]);
        for bad in ["", " , ", "nobody", "a@b", "@b.co", "a@@b.co", "a@.co", "a@b."] {
            assert!(emails(bad).is_err(), "{bad}");
        }
        assert!(emails(&"a@b.co,".repeat(21)).is_err());
    }

    #[test]
    fn boards_without_id_or_with_bad_links_are_handled() {
        assert!(slim(&json!({"name": "x"})).is_none());
        let board = slim(&json!({"id": "1", "name": " ", "viewLink": "javascript:x"})).unwrap();
        assert_eq!(board["name"], "Untitled board");
        assert!(board["link"].is_null());
        assert_eq!(when("nonsense"), "");
    }

    #[test]
    fn every_role_has_a_name() {
        assert_eq!(role_name("coowner"), "Co-owner");
        assert_eq!(role_name("guest"), "No role");
    }
}