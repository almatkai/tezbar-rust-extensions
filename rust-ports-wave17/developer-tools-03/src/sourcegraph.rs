//! Code search, Deep Search, batch changes and notifications of a Sourcegraph server.
mod batch;
mod client;
mod deep;
mod history;
mod notifications;
mod search;
mod stream;

use crate::{
    kit::{self, Panel},
    tray::Menu,
};
use client::{Fault, Source};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

pub const MENU: &str = "notificationsMenuBarInstance";
/// Settings that only the menu-bar command has.
pub const MENU_SETTINGS: &[&str] = &["notificationSource"];

/// What to do now: "start", "type" (the search text changed), "poll", or the verb of an action.
pub struct Step<'a> {
    command: &'a str,
    verb: &'a str,
    data: &'a Value,
    payload: &'a Value,
}

fn when(time: &Value) -> String {
    chrono::DateTime::parse_from_rfc3339(time.as_str().unwrap_or_default()).map(|at| kit::ago(at.timestamp_millis(), kit::now_ms())).unwrap_or_default()
}

/// The new screen after something was done. If only that screen is missing, the notice still says
/// that the work itself succeeded.
fn with_result(state: &mut Value, screen: Result<Value, Fault>, notice: &str) -> Result<Value, Fault> {
    match screen {
        result if notice.is_empty() => result,
        Ok(reply) => Ok(kit::with_notice(reply, notice, true)),
        Err(fault) => Ok(kit::with_notice(kit::trouble(state, "The new list cannot be shown", &fault.text()), notice, true)),
    }
}

/// The way to an access token, which is how this extension signs in.
fn sign_in(state: &mut Value, source: &Source) -> Value {
    let (title, body) = if source.signed_in() {
        ("Sourcegraph did not accept your access token", "It may have expired, or it may not allow this.")
    } else {
        ("Add an access token", "This command needs an access token of your Sourcegraph account.")
    };
    let mut view = View::default();
    let actions = vec![
        view.act("Create Token in Browser", "open", source.link("/user/settings/tokens/new")),
        view.act("Open Settings", "settings", Value::Null),
        view.act("Refresh", "refresh", Value::Null),
    ];
    let body = format!("{body} Create one on {} and enter it in the extension settings.", source.name());
    kit::message(view, state, title, &body, actions)
}

pub async fn menu(_ctx: &ExtensionContext, preferences: &Value) -> Menu {
    notifications::menu(Source::new(preferences, false), ui::text(preferences, "notificationSource")).await
}

pub async fn clicked(_ctx: &ExtensionContext, preferences: &Value, data: &Value) -> CoreResult {
    let source = Source::new(preferences, false)?;
    let id = data["dismiss"].as_str().ok_or("That menu entry is no longer available")?;
    notifications::dismiss(&source, id).await.map_err(Fault::text)?;
    Ok(json!(true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({"preferences": payload["preferences"], "launch": payload["launchContext"]});
            ("start".to_owned(), Value::Null)
        }
        "extension:search-text-changed" => ("type".to_owned(), Value::Null),
        "extension:refresh-session" => ("poll".to_owned(), Value::Null),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
            if let Some(result) = kit::common(ctx, &verb, &data).await {
                return result;
            }
            (verb, data)
        }
        _ => return Ok(sdk::unchanged()),
    };
    let public = command.ends_with("DotCom");
    let source = match Source::new(&state["preferences"], public) {
        Ok(source) => source,
        Err(reason) => return Ok(kit::setup(state, "Set up Sourcegraph", &reason)),
    };
    let step = Step { command, verb: &verb, data: &data, payload };
    let history = command.starts_with("searchHistory");
    if !public && !history && !source.signed_in() {
        return Ok(if matches!(verb.as_str(), "start" | "refresh") { sign_in(state, &source) } else { sdk::unchanged() });
    }
    let result = match command {
        _ if history => history::handle(ctx, &source, &step, state).await,
        "searchInstance" | "searchDotCom" => {
            let source = source.clone().with_visitor(ctx).await?;
            search::handle(ctx, &source, &step, state).await
        }
        "deepSearchInstance" | "deepSearchConversationsInstance" => deep::handle(ctx, &source, &step, state).await,
        "manageBatchChangesInstance" => batch::handle(ctx, &source, &step, state).await,
        "notificationsInstance" => notifications::handle(ctx, &source, &step, state).await,
        _ => return Err("Unknown command".into()),
    };
    match result {
        Ok(reply) => Ok(reply),
        Err(Fault::Token) => Ok(sign_in(state, &source)),
        // Without anything on screen the reason takes its place. Otherwise the screen stays.
        Err(Fault::Other(reason)) if matches!(step.verb, "start" | "refresh") => Ok(kit::trouble(state, "Sourcegraph did not answer as expected", &reason)),
        Err(Fault::Other(reason)) => Err(reason),
    }
}
