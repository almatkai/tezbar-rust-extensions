//! Stripe: balances, payments, events and customers, plus coupons, refunds and payment links.
//! Everything that changes an account asks first and carries an idempotency key.
mod cards;
mod create;
mod customers;
mod lists;
mod money;
mod profiles;
mod typing;

use crate::shared::{self, dot, finish, message, open_settings, panel, random_hex, search_failed};
use chrono::{DateTime, Local};
use profiles::Session;
use reqwest::Method;
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.stripe.com/v1";
/// The last version in which an invoice names its charge, which refunds rely on.
const API_VERSION: &str = "2025-02-24.acacia";
pub const KEYS_PAGE: &str = "https://dashboard.stripe.com/apikeys";

pub struct Api {
    key: String,
    pub live: bool,
}

impl Api {
    fn request(&self, method: Method, path: &str) -> web::Request {
        web::Request::new(method, format!("{API}{path}"))
            .bearer(&self.key)
            .header("Stripe-Version", API_VERSION)
            .timeout(30)
    }

    fn explain(&self, reply: &web::Reply) -> String {
        let body = reply.json().unwrap_or_default();
        let said = ui::clean_line(&ui::text(&body["error"], "message").replace(&self.key, "[key]"), 400);
        let known = match reply.status {
            // Stripe's text for a wrong key repeats part of it.
            401 => return "Stripe rejected the API key. Check it in Manage Stripe Accounts or in the settings.".into(),
            403 => "The API key is not allowed to do this. A restricted key needs more permissions.",
            404 => "Stripe could not find that object in this account and mode.",
            429 => return "Stripe is limiting requests. Try again in a moment.".into(),
            500..=599 => return format!("Stripe is having problems (HTTP {}). Try again later.", reply.status),
            _ if said.is_empty() => return format!("Stripe answered with HTTP {}.", reply.status),
            _ => return said,
        };
        if said.is_empty() { known.into() } else { format!("{known} {said}") }
    }

    pub async fn get(&self, path: &str) -> Result<Value, String> {
        let reply = self.request(Method::GET, path).send().await?;
        if reply.ok() { reply.json() } else { Err(self.explain(&reply)) }
    }

    /// The rows of a list endpoint.
    pub async fn list(&self, path: &str) -> Result<Vec<Value>, String> {
        match self.get(path).await?["data"].clone() {
            Value::Array(rows) => Ok(rows),
            _ => Err("Stripe answered in an unexpected format.".into()),
        }
    }

    /// Changes something, once. Repeating the same change after a lost answer sends the same
    /// key, so Stripe does not do it twice; after a definite answer the next change is new.
    pub async fn change(
        &self,
        method: Method,
        path: &str,
        form: &[(String, String)],
        state: &mut Value,
    ) -> Result<Value, String> {
        if ui::text(state, "nonce").is_empty() {
            state["nonce"] = json!(random_hex()?);
        }
        let mut hash = DefaultHasher::new();
        (&self.key, method.as_str(), path, form).hash(&mut hash);
        let key = format!("tezbar-{}-{:016x}", ui::text(state, "nonce"), hash.finish());
        let request = self.request(method, path).header("Idempotency-Key", key).body(web::Body::Form(form.to_vec()));
        const UNSURE: &str = "It is not known whether Stripe did it. Try the same again, which is safe, or look in the dashboard.";
        let reply = request.send().await.map_err(|reason| format!("{reason} {UNSURE}"))?;
        if reply.status >= 500 {
            return Err(format!("{} {UNSURE}", self.explain(&reply)));
        }
        state["nonce"] = Value::Null;
        if reply.ok() { reply.json() } else { Err(self.explain(&reply)) }
    }
}

pub fn pair(name: &str, value: impl ToString) -> (String, String) {
    (name.to_owned(), value.to_string())
}

/// "requires_payment_method" is "Requires payment method".
pub fn readable(raw: &str) -> String {
    let text = ui::clean_line(&raw.replace(['_', '.'], " "), 100);
    let mut letters = text.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

pub fn date(seconds: &Value) -> String {
    seconds
        .as_i64()
        .and_then(|s| DateTime::from_timestamp(s, 0))
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "Unknown".into())
}

/// The amount in `object[field]` with the object's currency.
pub fn amount(object: &Value, field: &str) -> Option<String> {
    let currency = ui::text(object, "currency");
    object[field].as_i64().filter(|_| money::is_currency(currency)).map(|n| money::format(n, currency))
}

/// Stripe returns a reference as an id, or as the object when it was expanded.
pub fn reference(value: &Value) -> &str {
    value.as_str().or_else(|| value["id"].as_str()).unwrap_or_default()
}

pub fn colour(status: &str) -> &'static str {
    match status {
        "succeeded" | "paid" | "active" | "available" | "complete" | "enabled" => "#2e9e5b",
        "pending" | "processing" | "trialing" | "open" | "requires_capture" => "#3b82f6",
        "requires_action" | "requires_confirmation" | "requires_payment_method" | "past_due" | "incomplete" => "#e0a100",
        "failed" | "canceled" | "unpaid" | "incomplete_expired" | "disputed" | "disabled" => "#d64545",
        _ => "#808080",
    }
}

/// One line of a list with its side panel.
#[derive(Default)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub note: String,
    pub colour: &'static str,
    pub facts: Vec<(String, String)>,
    /// Title, verb and data, the main action first.
    pub actions: Vec<(&'static str, &'static str, Value)>,
}

impl Row {
    pub fn fact(&mut self, label: &str, value: impl AsRef<str>) {
        let value = ui::clean_line(value.as_ref(), 500);
        if !value.is_empty() {
            self.facts.push((label.to_owned(), value));
        }
    }

    pub fn gap(&mut self) {
        if self.facts.last().is_some_and(|f| !f.0.is_empty()) {
            self.facts.push((String::new(), String::new()));
        }
    }

    pub fn open(&mut self, title: &'static str, url: &str) {
        if let Some(url) = web::safe_link(url) {
            self.actions.push((title, "open", json!(url)));
        }
    }

    pub fn copy(&mut self, title: &'static str, text: &str) {
        if !text.is_empty() {
            self.actions.push((title, "copy", json!(text)));
        }
    }

    /// The custom key and value pairs people attach to Stripe objects.
    pub fn metadata(&mut self, object: &Value) {
        let Some(pairs) = object["metadata"].as_object().filter(|m| !m.is_empty()) else { return };
        self.gap();
        for (key, value) in pairs.iter().take(20) {
            self.fact(&ui::clean_line(key, 60), value.as_str().unwrap_or_default());
        }
    }
}

/// The frame around rows.
#[derive(Default)]
pub struct Frame {
    pub title: String,
    pub placeholder: &'static str,
    pub back: bool,
    pub server_search: bool,
    pub more: bool,
    pub empty: (&'static str, &'static str),
    pub empty_action: Option<(&'static str, &'static str, Value)>,
}

pub fn show_rows(session: &Session, state: &mut Value, frame: Frame, sections: Vec<(String, Vec<Row>)>) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut children = vec![];
    let mut detailed = false;
    for (title, rows) in sections.into_iter().filter(|s| !s.1.is_empty()) {
        let rows = rows
            .into_iter()
            .map(|row| {
                let mut ids: Vec<String> =
                    row.actions.into_iter().map(|(title, verb, data)| view.action(title, verb, data)).collect();
                ids.push(refresh.clone());
                let mut item = ui::list_item(&row.id, &row.title, &row.subtitle, Some(&row.note), ids);
                if !row.facts.is_empty() {
                    detailed = true;
                    item["children"] = json!([panel(None, &row.facts)]);
                }
                if row.colour.is_empty() { item } else { dot(item, row.colour) }
            })
            .collect();
        children.push(ui::section(&title, rows));
    }
    if children.is_empty() {
        let mut ids: Vec<String> =
            frame.empty_action.into_iter().map(|(title, verb, data)| view.action(title, verb, data)).collect();
        ids.push(refresh);
        children.push(ui::empty("List.EmptyView", frame.empty.0, frame.empty.1, &ids));
    }
    let mut props = json!({
        "searchBarPlaceholder": frame.placeholder,
        "isShowingDetail": detailed,
        "searchBarAccessory": session.dropdown(&mut view),
    });
    if frame.back {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    if frame.server_search {
        props["__hasServerSearch"] = json!(true);
        props["filtering"] = json!(false);
        props["pagination"] = json!({"hasMore": frame.more});
    }
    finish(view, state, &frame.title, ui::node("List", props, children))
}

pub fn problem(session: &Session, state: &mut Value, reason: &str, back: bool) -> Value {
    let mut view = ui::View::default();
    view.action("Refresh", "refresh", Value::Null);
    session.switches(&mut view);
    view.action("Open Settings", "settings", Value::Null);
    let text = format!(
        "# Could not load this from Stripe\n\n{}\n\nAccount: {}\n\nPress Refresh to try again.",
        ui::escape_markdown(reason),
        ui::escape_markdown(&session.label)
    );
    let back = back.then(|| view.callback("back", Value::Null));
    message(view, state, "Stripe", &text, back)
}

/// The same for a failed search, which can be corrected.
pub fn search_problem(session: &Session, state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    view.action("Refresh", "refresh", Value::Null);
    session.switches(&mut view);
    view.action("Open Settings", "settings", Value::Null);
    search_failed(view, state, "Could not load this from Stripe", reason)
}

/// Opens one of Stripe's short links for creating something in the dashboard.
fn shortcut(command: &str) -> Option<&'static str> {
    Some(match command {
        "create-a-new-invoice" => "https://invoice.new",
        "create-a-new-payment" => "https://payment.new",
        "create-a-new-product" => "https://product.new",
        "create-a-new-subscription" => "https://subscription.new",
        _ => return None,
    })
}

/// Shows the screen that `state` is on, or the first one of the command.
async fn show(command: &str, session: &Session, state: &mut Value) -> Value {
    let data = state["screen"]["data"].clone();
    match (command, ui::text(&state["screen"], "verb")) {
        ("manage-customers", "payments") => customers::payments(session, state, &data).await,
        ("manage-customers", "subscriptions") => customers::subscriptions(session, state, &data).await,
        ("manage-customers", "details") => customers::details(session, state, &data),
        ("manage-customers", _) => customers::list(session, state).await,
        ("create-coupon", _) => create::coupon_form(session, state),
        ("create-payment-link", "link") => create::link_form(session, state, &data),
        ("create-payment-link", _) => create::prices(session, state).await,
        _ => lists::show(command, session, state).await,
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if let Some(url) = shortcut(command) {
        if op == "extension:run-command" {
            ui::open_url(ctx, url).await?;
            return Ok(sdk::no_view("Opened Stripe in the browser"));
        }
        return Ok(sdk::unchanged());
    }
    if command == "create-coupon-quick" {
        return match op {
            "extension:run-command" => create::quick_coupon(ctx, payload, state).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_else(|| ("refresh".into(), Value::Null)),
        "extension:search-text-changed" if command == "manage-customers" && state["screen"].is_null() => {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            state["query"] = json!(ui::text(payload, "searchText"));
            state["limit"] = Value::Null;
            ("refresh".into(), Value::Null)
        }
        "extension:load-more" if command == "manage-customers" && state["more"] == true => {
            state["limit"] = json!(customers::MOST);
            ("refresh".into(), Value::Null)
        }
        _ => return Ok(sdk::unchanged()),
    };
    match verb.as_str() {
        "settings" => return open_settings(ctx).await,
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        _ => {}
    }
    if command == "manage-profiles" {
        return profiles::handle(ctx, payload, state, &verb, &data).await;
    }
    if command == "fill-checkout" {
        return cards::handle(ctx, state, &verb, &data).await;
    }
    match verb.as_str() {
        "switch" | "switch-to" => {
            let choice = if verb == "switch" { &payload["formValues"]["value"] } else { &data };
            profiles::choose(ctx, choice.as_str().unwrap_or_default()).await?;
            state["screen"] = Value::Null;
        }
        "back" => {
            state["screen"] = match ui::text(&state["screen"], "verb") {
                "details" => json!({"verb": "subscriptions", "data": state["screen"]["data"]["customer"]}),
                _ => Value::Null,
            };
        }
        "payments" | "subscriptions" | "details" | "link" => state["screen"] = json!({"verb": verb, "data": data}),
        _ => {}
    }
    let session = match Session::open(ctx, payload).await {
        Ok(session) => session,
        Err(missing) => return Ok(missing.show(state)),
    };
    match verb.as_str() {
        "refund" => customers::refund(ctx, &session, state, &data).await,
        "refund-last" => customers::refund_last(ctx, &session, state, &data).await,
        "cancel" => customers::cancel(ctx, &session, state, &data).await,
        "save-coupon" => create::coupon(ctx, &session, state, payload).await,
        "save-link" => create::link(ctx, &session, state, payload, &data).await,
        _ => Ok(show(command, &session, state).await),
    }
}

pub fn unknown() -> String {
    shared::UNKNOWN.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_readable() {
        assert_eq!(readable("requires_payment_method"), "Requires payment method");
        assert_eq!(readable(""), "");
        assert_eq!(readable("\u{44f}_\u{1f600}"), "\u{42f} \u{1f600}");
        assert_eq!(date(&json!(null)), "Unknown");
        assert_eq!(date(&json!(i64::MAX)), "Unknown");
    }

    #[test]
    fn amounts_need_a_currency() {
        assert_eq!(amount(&json!({"amount": 500, "currency": "jpy"}), "amount").as_deref(), Some("500 JPY"));
        assert_eq!(amount(&json!({"amount": 500}), "amount"), None);
        assert_eq!(amount(&json!({"currency": "usd"}), "amount"), None);
    }

    #[test]
    fn references_can_be_expanded() {
        assert_eq!(reference(&json!("cus_1")), "cus_1");
        assert_eq!(reference(&json!({"id": "cus_2"})), "cus_2");
        assert_eq!(reference(&Value::Null), "");
    }

    #[test]
    fn refused_keys_are_never_repeated() {
        let api = Api { key: "sk_test_secretsecret".into(), live: false };
        let reply = |status, text: &str| web::Reply {
            status,
            headers: Default::default(),
            body: json!({"error": {"message": text}}).to_string().into_bytes(),
        };
        assert!(!api.explain(&reply(401, "Invalid API Key provided: sk_test_*****cret")).contains("sk_"));
        assert_eq!(api.explain(&reply(400, "bad sk_test_secretsecret")), "bad [key]");
        assert!(api.explain(&reply(404, "No such charge")).ends_with("No such charge"));
    }
}
