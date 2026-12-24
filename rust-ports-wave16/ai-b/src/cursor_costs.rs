//! What Cursor costs: a list with every model, and a summary in the menu bar or tray.
mod data;
mod tray;

pub use tray::{background_activate, background_event, start};

use crate::{
    kit::{self, Panel},
    task::{self, Fault},
};
use data::{dollars, full, share, short, Usage};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const BILLING: &str = "https://cursor.com/dashboard?tab=billing";
const USAGE: &str = "https://cursor.com/dashboard?tab=usage";
const OVERVIEW: &str = "https://cursor.com/dashboard?tab=overview";
const SITE: &str = "https://cursor.com/dashboard";
const TITLE: &str = "Cursor Costs";
const TOKEN_HELP: &str = "Sign in at cursor.com, open the developer tools of the browser (F12), go to Application, Cookies, \
and copy the whole value of WorkosCursorSessionToken into the extension settings.";

/// Lines for the panel beside a row. An empty title is a gap.
type Facts = Vec<(&'static str, String)>;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "cursor-costs-menu" {
        return if op == "extension:run-command" { tray::show(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or(SITE)).await,
        "copy-text" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        "search" | "more" => return Ok(sdk::unchanged()),
        "details" => state["details"] = json!(state["details"] != true),
        _ => {}
    }
    let settings = &payload["preferences"];
    let token = match data::token(ui::text(settings, "workosSessionToken")) {
        Ok(token) => token,
        Err(reason) => return Ok(no_token(state, &reason)),
    };
    // The app asks for an update every minute; the setting may want it less often.
    let timer = op == "extension:refresh-session";
    let now = chrono::Utc::now().timestamp();
    let next = state["loaded"].as_i64().unwrap_or(0) + 60 * data::minutes(settings) as i64;
    if timer && (now < next || !state["data"].is_object()) {
        return Ok(sdk::unchanged());
    }
    if timer || !state["data"].is_object() || verb == "refresh" {
        match data::fetch(&token, settings["dateRangeSource"] != "month").await {
            Ok(data) => {
                state["data"] = data;
                state["loaded"] = json!(now);
            }
            // The numbers on screen are still true; the next try is a minute away.
            Err(_) if timer => return Ok(sdk::unchanged()),
            Err(fault) => {
                state["data"] = Value::Null;
                return Ok(failed(state, &fault));
            }
        }
    }
    Ok(costs(state))
}

fn no_token(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = vec![
        view.act("Open Settings", "settings", Value::Null),
        view.act("Open Cursor Dashboard", "open", SITE),
        view.act("Try Again", "start", Value::Null),
    ];
    kit::message(view, state, reason, TOKEN_HELP, actions)
}

fn failed(state: &mut Value, fault: &Fault) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.act("Refresh", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    let mut body = fault.text.clone();
    if fault.key {
        actions.reverse();
        body = format!("{body}\n\n{TOKEN_HELP}");
    }
    actions.push(view.act("Open Cursor Dashboard", "open", SITE));
    kit::message(view, state, "Cursor costs could not be loaded", &body, actions)
}

fn row(id: &str, title: &str, subtitle: &str, texts: &[&str], facts: Facts) -> Value {
    let mut row = ui::list_item(id, title, subtitle, None, vec![]);
    kit::accessories(&mut row, texts);
    let line = |(title, text): (&str, String)| match title {
        "" => kit::separator("List.Item.Detail"),
        _ => kit::label("List.Item.Detail", title, &text),
    };
    kit::panel(&mut row, "", facts.into_iter().map(line).collect());
    row
}

fn gap() -> (&'static str, String) {
    ("", String::new())
}

fn costs(state: &mut Value) -> Value {
    let usage = Usage::read(&state["data"]);
    let details = state["details"] == true;
    let mut view = View::default();
    let toggle = view.act(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let dashboard = view.act("Open Usage Dashboard", "open", USAGE);
    let billing = view.act("Open Billing", "open", BILLING);
    let with = |mut rows: Vec<Value>, link: &String| {
        for row in &mut rows {
            row["props"]["actionIds"] = json!([toggle, link, refresh, settings]);
        }
        rows
    };
    let mut sections = vec![];
    let subscription = subscription(&usage);
    if !subscription.is_empty() {
        sections.push(ui::section("Subscription", with(subscription, &billing)));
    }
    let title = if usage.month { "Cost Summary, This Month" } else { "Cost Summary" };
    sections.push(ui::section(title, with(totals(&usage), &dashboard)));
    let mut models = vec![];
    for (i, model) in usage.models.iter().take(100).enumerate() {
        let (part, cost) = (share(model.cents, usage.cents), dollars(model.cents));
        let mut facts = vec![("Model", model.name.clone()), ("Cost", cost.clone()), ("Share", format!("{part:.2}%")), gap()];
        facts.extend(model.tokens.facts(full));
        let mut row = row(&format!("model-{i}"), &model.name, &cost, &[&format!("{part:.1}%"), &short(model.tokens.sum())], facts);
        let copy = [view.act("Copy Model Name", "copy-text", model.name.as_str()), view.act("Copy Cost", "copy-text", cost)];
        row["props"]["actionIds"] = json!([toggle, copy[0], copy[1], dashboard, refresh]);
        models.push(row);
    }
    if !models.is_empty() {
        sections.push(ui::section(&format!("Models ({})", usage.models.len()), models));
    }
    let props = json!({"navigationTitle": TITLE, "searchBarPlaceholder": "Search models", "isShowingDetail": details});
    let mut reply = kit::show(view, state, TITLE, ui::node("List", props, sections));
    // Said once each time the costs were loaded, not at every redraw.
    if usage.warning && state["warned"] != state["loaded"] {
        state["warned"] = state["loaded"].clone();
        let text = "The billing period could not be loaded. These are the costs of this month.";
        reply["effects"] = json!([{"kind": "toast", "style": "failure", "title": text, "message": ""}]);
    }
    reply
}

fn subscription(usage: &Usage) -> Vec<Value> {
    let Some(summary) = &usage.summary else { return vec![] };
    let mut facts = vec![("Plan", summary.plan.clone()), ("Period", summary.period())];
    let mut rows = vec![];
    if let Some(plan) = &summary.usage {
        let mut own = vec![("Used", dollars(plan.used)), ("Limit", dollars(plan.limit)), ("Remaining", dollars(plan.remaining)), ("Usage", plan.percent())];
        own.extend(plan.percents());
        facts.push(gap());
        facts.extend(own.clone());
        own.extend([gap(), ("Included", dollars(plan.included)), ("Bonus", dollars(plan.bonus)), ("Total Available", dollars(plan.total))]);
        let left = format!("{} left", dollars(plan.remaining));
        rows.push(row("limit", "Usage Limit", &plan.fraction(), &[&plan.percent(), &left], own));
    }
    rows.insert(0, row("period", "Billing Period", &summary.plan, &[&summary.period()], facts));
    rows
}

fn totals(usage: &Usage) -> Vec<Value> {
    let mut facts = vec![("Total Cost", dollars(usage.cents)), gap()];
    facts.extend(usage.tokens.facts(full));
    let tokens = format!("{} tokens", short(usage.tokens.sum()));
    let mut rows = vec![row("total", "Total Cost", &dollars(usage.cents), &[&tokens], facts)];
    let Some(plan) = usage.summary.as_ref().and_then(|s| s.usage.as_ref()) else { return rows };
    if plan.bonus > 0.0 {
        let facts = vec![("Bonus", dollars(plan.bonus)), gap(), ("Included", dollars(plan.included)), ("Total Available", dollars(plan.total))];
        rows.push(row("bonus", "Bonus", &dollars(plan.bonus), &["Added to limit"], facts));
    }
    let free = usage.free();
    if free > 0.0 {
        let facts = vec![("Free Usage", dollars(free)), gap(), ("Total Cost", dollars(usage.cents)), ("Plan Total", dollars(plan.total))];
        rows.push(row("free", "Free Usage", &dollars(free), &["Free models"], facts));
    }
    rows
}
