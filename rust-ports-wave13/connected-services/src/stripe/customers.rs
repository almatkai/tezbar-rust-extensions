//! Customers with their payments and subscriptions, refunds and cancellations.
use super::{amount, colour, date, lists, money, pair, problem, readable, reference, search_problem, show_rows, Frame, Row, Session};
use crate::shared::{confirm, first, list as items, notify};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PAGE: u64 = 25;
pub const MOST: u64 = 100;

/// Stripe's search language. Plain words look in the email and the name; a query with a colon
/// is passed on as it is.
fn search(text: &str) -> Option<String> {
    let text = ui::clean_line(text, 300);
    if text.contains(':') {
        return Some(text);
    }
    (text.chars().count() >= 3).then(|| {
        let text = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!("email~\"{text}\" OR name~\"{text}\"")
    })
}

fn customer_name(customer: &Value) -> String {
    let options = [ui::text(customer, "name"), ui::text(customer, "email"), ui::text(customer, "description")];
    ui::clean_line(first(&options, "Unnamed customer"), 120)
}

pub async fn list(session: &Session, state: &mut Value) -> Value {
    let limit = state["limit"].as_u64().unwrap_or(PAGE).min(MOST);
    let expand = "expand%5B%5D=data.subscriptions";
    let query = search(ui::text(state, "query"));
    let path = match &query {
        Some(query) => format!("/customers/search?query={}&limit={limit}&{expand}", sdk::encode_component(query)),
        None => format!("/customers?limit={limit}&{expand}"),
    };
    let customers = match session.api.list(&path).await {
        Ok(customers) => customers,
        Err(reason) if !ui::text(state, "query").trim().is_empty() => return search_problem(session, state, &reason),
        Err(reason) => return problem(session, state, &reason, false),
    };
    let more = customers.len() as u64 >= limit && limit < MOST;
    state["more"] = json!(more);
    let rows = customers.iter().filter(|c| c["deleted"] != true).map(|customer| row(session, customer)).collect();
    let short = query.is_none() && !ui::text(state, "query").trim().is_empty();
    let heading = match (&query, short) {
        (Some(_), _) => "Results",
        (None, true) => "Type at least 3 letters to search",
        (None, false) => "Newest customers",
    };
    let frame = Frame {
        title: "Customers".into(),
        placeholder: "Search by name or email",
        server_search: true,
        more,
        empty: ("No customers found", "New customers can take a minute to appear in the search."),
        ..Frame::default()
    };
    show_rows(session, state, frame, vec![(heading.into(), rows)])
}

fn row(session: &Session, customer: &Value) -> Row {
    let (id, email, name) = (ui::text(customer, "id"), ui::text(customer, "email"), customer_name(customer));
    let active = items(&customer["subscriptions"]["data"])
        .iter()
        .filter(|s| matches!(ui::text(s, "status"), "active" | "trialing" | "past_due"))
        .count();
    let mut row = Row {
        id: id.into(),
        title: name.clone(),
        subtitle: if email == name { String::new() } else { ui::clean_line(email, 120) },
        note: match active {
            0 => String::new(),
            1 => "1 subscription".into(),
            n => format!("{n} subscriptions"),
        },
        ..Row::default()
    };
    let data = json!({"id": id, "name": name});
    row.actions.push(("View Payments", "payments", data.clone()));
    row.actions.push(("View Subscriptions", "subscriptions", data));
    row.open("View in Stripe Dashboard", &format!("{}/customers/{id}", session.dashboard));
    row.copy("Copy Email", email);
    row.copy("Copy Customer ID", id);
    row
}

/// What is left to refund of a charge.
fn refundable(charge: &Value) -> i64 {
    if charge["status"] != "succeeded" || charge["refunded"] == true {
        return 0;
    }
    let paid = charge["amount_captured"].as_i64().or_else(|| charge["amount"].as_i64()).unwrap_or(0);
    paid.saturating_sub(charge["amount_refunded"].as_i64().unwrap_or(0)).max(0)
}

pub async fn payments(session: &Session, state: &mut Value, customer: &Value) -> Value {
    let path = format!("/charges?customer={}&limit=100", sdk::encode_component(ui::text(customer, "id")));
    let charges = match session.api.list(&path).await {
        Ok(charges) => charges,
        Err(reason) => return problem(session, state, &reason, true),
    };
    let rows = charges
        .iter()
        .map(|charge| {
            let mut row = lists::charge(session, charge);
            if refundable(charge) > 0 {
                row.actions.push(("Refund Payment", "refund", charge["id"].clone()));
            }
            row
        })
        .collect();
    let frame = Frame {
        title: format!("Payments of {}", ui::text(customer, "name")),
        placeholder: "Search payments",
        back: true,
        empty: ("No payments", "This customer has not paid anything yet."),
        ..Frame::default()
    };
    show_rows(session, state, frame, vec![("Payments".into(), rows)])
}

/// "12.00 USD every 3 months", for each item of a subscription.
fn plan(item: &Value) -> String {
    let price = &item["price"];
    let cost = amount(price, "unit_amount").unwrap_or_else(|| "Variable price".into());
    let quantity = item["quantity"].as_u64().unwrap_or(1);
    let (interval, count) = (ui::text(&price["recurring"], "interval"), price["recurring"]["interval_count"].as_u64().unwrap_or(1));
    let every = match (interval, count) {
        ("", _) => String::new(),
        (interval, 1) => format!(" every {interval}"),
        (interval, n) => format!(" every {n} {interval}s"),
    };
    let times = if quantity == 1 { String::new() } else { format!("{quantity} x ") };
    format!("{times}{cost}{every}")
}

fn ended(subscription: &Value) -> bool {
    matches!(ui::text(subscription, "status"), "canceled" | "incomplete_expired")
}

fn subscription_row(session: &Session, subscription: &Value, customer: &Value) -> Row {
    let (id, status) = (ui::text(subscription, "id"), ui::text(subscription, "status"));
    let plans: Vec<String> = items(&subscription["items"]["data"]).iter().map(plan).collect();
    let mut row = Row {
        id: id.into(),
        title: if plans.is_empty() { "Subscription".into() } else { plans.join(", ") },
        note: readable(status),
        colour: colour(status),
        ..Row::default()
    };
    row.fact("Status", readable(status));
    for plan in &plans {
        row.fact("Price", plan);
    }
    row.fact("Started", date(&subscription["start_date"]));
    if !ended(subscription) {
        let label = if subscription["cancel_at_period_end"] == true { "Ends" } else { "Renews" };
        row.fact(label, date(&subscription["current_period_end"]));
    }
    if subscription["canceled_at"].is_i64() {
        row.fact("Canceled", date(&subscription["canceled_at"]));
    }
    let invoice = &subscription["latest_invoice"];
    if invoice.is_object() {
        row.gap();
        row.fact("Last invoice", readable(ui::text(invoice, "status")));
        row.fact("Last amount", amount(invoice, "amount_paid").unwrap_or_default());
    }
    row.gap();
    row.fact("Subscription ID", id);
    let data = json!({"id": id, "title": row.title, "invoice": reference(invoice), "customer": customer, "subscription": subscription});
    row.actions.push(("View Details", "details", data.clone()));
    if !ended(subscription) {
        row.actions.push(("Cancel Subscription", "cancel", json!({"id": id, "title": row.title})));
    }
    if invoice["amount_paid"].as_i64().unwrap_or(0) > 0 {
        row.actions.push(("Refund Last Payment", "refund-last", data["invoice"].clone()));
    }
    row.open("View in Stripe Dashboard", &format!("{}/subscriptions/{id}", session.dashboard));
    row.copy("Copy Email", ui::text(&subscription["customer"], "email"));
    row.copy("Copy Subscription ID", id);
    row
}

/// Only what the details show, so that `state` stays small.
fn slim(subscription: &Value) -> Value {
    let keys = ["id", "status", "start_date", "cancel_at_period_end", "current_period_end", "canceled_at", "metadata"];
    let mut slim: Value = keys.iter().map(|key| ((*key).to_owned(), subscription[*key].clone())).collect::<serde_json::Map<_, _>>().into();
    let prices: Vec<Value> = items(&subscription["items"]["data"])
        .iter()
        .take(20)
        .map(|item| {
            let price = &item["price"];
            json!({"quantity": item["quantity"], "price": {
                "unit_amount": price["unit_amount"], "currency": price["currency"], "recurring": price["recurring"]}})
        })
        .collect();
    slim["items"] = json!({"data": prices});
    slim["customer"] = json!({"email": subscription["customer"]["email"]});
    let invoice = &subscription["latest_invoice"];
    slim["latest_invoice"] = match invoice.is_object() {
        true => json!({"id": invoice["id"], "status": invoice["status"], "amount_paid": invoice["amount_paid"], "currency": invoice["currency"]}),
        false => invoice.clone(),
    };
    slim
}

pub async fn subscriptions(session: &Session, state: &mut Value, customer: &Value) -> Value {
    let path = format!(
        "/subscriptions?customer={}&status=all&limit=100&expand%5B%5D=data.customer&expand%5B%5D=data.latest_invoice",
        sdk::encode_component(ui::text(customer, "id"))
    );
    let all = match session.api.list(&path).await {
        Ok(all) => all,
        Err(reason) => return problem(session, state, &reason, true),
    };
    let (mut current, mut past) = (vec![], vec![]);
    for subscription in &all {
        let row = subscription_row(session, &slim(subscription), customer);
        if ended(subscription) { past.push(row) } else { current.push(row) }
    }
    let frame = Frame {
        title: format!("Subscriptions of {}", ui::text(customer, "name")),
        placeholder: "Search subscriptions",
        back: true,
        empty: ("No subscriptions", "This customer has never subscribed."),
        ..Frame::default()
    };
    show_rows(session, state, frame, vec![("Current".into(), current), ("Ended".into(), past)])
}

pub fn details(session: &Session, state: &mut Value, data: &Value) -> Value {
    let mut row = subscription_row(session, &data["subscription"], &data["customer"]);
    row.metadata(&data["subscription"]);
    row.actions.retain(|a| a.1 != "details");
    let frame = Frame { title: "Subscription".into(), placeholder: "Search", back: true, ..Frame::default() };
    let name = ui::text(&data["customer"], "name").to_owned();
    show_rows(session, state, frame, vec![(name, vec![row])])
}

/// Shows the current screen again, with fresh data and a message.
async fn done(session: &Session, state: &mut Value, title: &str, text: &str) -> Value {
    if state["screen"]["verb"] == "details" {
        state["screen"] = json!({"verb": "subscriptions", "data": state["screen"]["data"]["customer"]});
    }
    let data = state["screen"]["data"].clone();
    let view = match ui::text(&state["screen"], "verb") {
        "payments" => payments(session, state, &data).await,
        _ => subscriptions(session, state, &data).await,
    };
    notify(view, title, text, true)
}

pub async fn cancel(ctx: &ExtensionContext, session: &Session, state: &mut Value, data: &Value) -> CoreResult {
    let text = format!("{} ends right away and is not billed again. This cannot be undone. {}", ui::text(data, "title"), session.place());
    if !confirm(ctx, "Cancel this subscription now?", &text, "Cancel Subscription").await? {
        return Ok(sdk::unchanged());
    }
    let path = format!("/subscriptions/{}", sdk::encode_component(ui::text(data, "id")));
    Ok(match session.api.change(Method::DELETE, &path, &[], state).await {
        Ok(_) => done(session, state, "Subscription canceled", "").await,
        Err(reason) => ui::toast("Subscription not canceled", &reason, false),
    })
}

/// Refunds what is left of a charge. The amount is read again right before asking.
async fn refund_charge(ctx: &ExtensionContext, session: &Session, state: &mut Value, charge: &Value) -> CoreResult {
    let left = refundable(charge);
    let currency = ui::text(charge, "currency");
    if left == 0 || !money::is_currency(currency) {
        return Ok(ui::toast("Nothing to refund", "This payment was already refunded or never completed.", false));
    }
    let total = money::format(left, currency);
    let text = format!("{total} goes back to the customer. Stripe keeps its fees. This cannot be undone. {}", session.place());
    if !confirm(ctx, &format!("Refund {total}?"), &text, "Refund").await? {
        return Ok(sdk::unchanged());
    }
    let form = [pair("charge", ui::text(charge, "id")), pair("amount", left)];
    Ok(match session.api.change(Method::POST, "/refunds", &form, state).await {
        Ok(refund) if refund["status"] == "failed" => {
            ui::toast("The refund failed", &readable(ui::text(&refund, "failure_reason")), false)
        }
        Ok(_) => done(session, state, "Refund sent", &total).await,
        Err(reason) => ui::toast("Payment not refunded", &reason, false),
    })
}

pub async fn refund(ctx: &ExtensionContext, session: &Session, state: &mut Value, id: &Value) -> CoreResult {
    let path = format!("/charges/{}", sdk::encode_component(id.as_str().unwrap_or_default()));
    match session.api.get(&path).await {
        Ok(charge) => refund_charge(ctx, session, state, &charge).await,
        Err(reason) => Ok(ui::toast("Payment not refunded", &reason, false)),
    }
}

pub async fn refund_last(ctx: &ExtensionContext, session: &Session, state: &mut Value, invoice: &Value) -> CoreResult {
    let path = format!("/invoices/{}?expand%5B%5D=charge", sdk::encode_component(invoice.as_str().unwrap_or_default()));
    match session.api.get(&path).await {
        Ok(invoice) if invoice["charge"].is_object() => refund_charge(ctx, session, state, &invoice["charge"]).await,
        Ok(_) => Ok(ui::toast("Nothing to refund", "The last invoice was not paid by card or bank.", false)),
        Err(reason) => Ok(ui::toast("Payment not refunded", &reason, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_are_quoted() {
        assert_eq!(search("ann").as_deref(), Some("email~\"ann\" OR name~\"ann\""));
        assert_eq!(search("a\"b\\c").as_deref(), Some("email~\"a\\\"b\\\\c\" OR name~\"a\\\"b\\\\c\""));
        assert_eq!(search(" metadata['x']:'1' ").as_deref(), Some("metadata['x']:'1'"));
        assert_eq!(search("ab"), None);
        assert!(search("\u{410}\u{43d}\u{43d}\u{430}").is_some());
    }

    #[test]
    fn only_the_rest_is_refunded() {
        let charge = |extra: Value| {
            let mut charge = json!({"status": "succeeded", "amount": 1000, "amount_captured": 800, "amount_refunded": 300});
            charge.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            refundable(&charge)
        };
        assert_eq!(charge(json!({})), 500);
        assert_eq!(charge(json!({"refunded": true})), 0);
        assert_eq!(charge(json!({"status": "failed"})), 0);
        assert_eq!(charge(json!({"amount_refunded": 900})), 0);
        assert_eq!(charge(json!({"amount_captured": null})), 700);
    }

    #[test]
    fn plans_read_well() {
        let price = json!({"unit_amount": 1200, "currency": "usd", "recurring": {"interval": "month", "interval_count": 3}});
        assert_eq!(plan(&json!({"price": price, "quantity": 2})), "2 x 12.00 USD every 3 months");
        assert_eq!(plan(&json!({"price": {}})), "Variable price");
    }
}
