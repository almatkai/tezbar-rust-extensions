//! Botpress: the bots of a workspace, opened in the Studio or the dashboard.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const BOTS: &str = "https://api.botpress.cloud/v1/admin/bots";
const TITLE: &str = "List Bots";
const MAX_BOTS: usize = 1000;
const MAX_PAGES: usize = 50;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_else(|| ("refresh".to_owned(), Value::Null)),
        _ => return Ok(sdk::unchanged()),
    };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Bot ID copied").await,
        _ => {}
    }
    let hint = "Create a personal access token in your Botpress profile settings. The workspace ID is in the address of your dashboard, after /workspaces/.";
    let wanted = [("pat", "personal access token"), ("workspaceId", "workspace ID")];
    if let Some(screen) = kit::missing(payload, state, "Botpress", &wanted, hint) {
        return Ok(screen);
    }
    let workspace = kit::preference(payload, "workspaceId");
    Ok(match bots(&kit::preference(payload, "pat"), &workspace).await {
        Ok(found) => bots_view(state, &found, &workspace),
        Err(reason) => kit::trouble(state, TITLE, "Could not load your bots", &reason, false),
    })
}

async fn bots(token: &str, workspace: &str) -> Result<Vec<Value>, String> {
    let (mut all, mut next) = (vec![], String::new());
    for _ in 0..MAX_PAGES {
        let url = if next.is_empty() { BOTS.to_owned() } else { format!("{BOTS}?nextToken={}", sdk::encode_component(&next)) };
        let reply = kit::call(Request::get(url).bearer(token).header("x-workspace-id", workspace), &[token]).await?;
        let page = reply["bots"].as_array().ok_or("Botpress sent an answer Tezbar could not read")?;
        all.extend(page.iter().filter(|b| !ui::text(b, "id").is_empty()).cloned());
        let token = ui::text(&reply["meta"], "nextToken");
        if token.is_empty() || token == next || all.len() >= MAX_BOTS {
            break;
        }
        next = token.to_owned();
    }
    all.truncate(MAX_BOTS);
    Ok(all)
}

fn bots_view(state: &mut Value, bots: &[Value], workspace: &str) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let mut rows: Vec<Value> = bots
        .iter()
        .map(|bot| {
            let id = ui::text(bot, "id");
            let path = sdk::encode_component(id);
            let name = ui::clean_line(ui::text(bot, "name"), 200);
            let dashboard = format!("https://app.botpress.cloud/workspaces/{}/chatbots/{path}", sdk::encode_component(workspace));
            let actions = vec![
                view.act("Open in Studio", "open", format!("https://studio.botpress.cloud/{path}")),
                view.act("Open in Dashboard", "open", dashboard),
                view.act("Copy Bot ID", "copy", id),
                refresh.clone(),
            ];
            let updated = kit::local_time(&bot["updatedAt"]);
            let mut row = ui::list_item(id, if name.is_empty() { "Unnamed Bot" } else { &name }, "", updated.as_deref(), actions);
            row["props"]["keywords"] = json!([id]);
            row
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No bots yet", "This workspace has no bots.", std::slice::from_ref(&refresh)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your bots", "actionIds": [refresh]}), rows);
    kit::show(view, state, TITLE, root)
}
