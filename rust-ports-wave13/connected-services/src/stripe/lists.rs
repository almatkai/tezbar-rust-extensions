//! The read-only screens: balance, balance transactions, charges, payment intents, events and
//! connected accounts.
use super::{amount, colour, date, money, problem, readable, reference, show_rows, Frame, Row, Session};
use crate::shared::{first, list};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

const LATEST: &str = "limit=100";

type Sections = Vec<(String, Vec<Row>)>;

pub async fn show(command: &str, session: &Session, state: &mut Value) -> Value {
    let (path, title, make): (_, _, fn(&Session, &Value) -> Row) = match command {
        "balance" => return balance(session, state).await,
        "balance-transactions" => ("balance_transactions", "Balance Transactions", transaction),
        "charges" => ("charges", "Charges", charge),
        "payment-intents" => ("payment_intents", "Payment Intents", intent),
        "events" => ("events", "Events", event),
        "connected-accounts" => ("accounts", "Connected Accounts", account),
        _ => return problem(session, state, &super::unknown(), false),
    };
    let rows = match session.api.list(&format!("/{path}?{LATEST}")).await {
        Ok(rows) => rows,
        Err(reason) => return problem(session, state, &reason, false),
    };
    let heading = if rows.len() >= 100 { "Latest 100" } else { "All" };
    let rows = rows.iter().map(|object| make(session, object)).collect();
    let frame = Frame {
        title: title.into(),
        placeholder: "Search",
        empty: ("Nothing here yet", "This account and mode has no entries. Another one may have."),
        ..Frame::default()
    };
    show_rows(session, state, frame, vec![(heading.into(), rows)])
}

async fn balance(session: &Session, state: &mut Value) -> Value {
    let balance = match session.api.get("/balance").await {
        Ok(balance) => balance,
        Err(reason) => return problem(session, state, &reason, false),
    };
    let mut sections: Sections = vec![];
    for (key, title) in [
        ("available", "Available"),
        ("pending", "Pending"),
        ("instant_available", "Available for instant payout"),
        ("connect_reserved", "Reserved for connected accounts"),
    ] {
        let rows = list(&balance[key])
            .iter()
            .enumerate()
            .filter_map(|(index, part)| {
                let total = amount(part, "amount")?;
                let currency = ui::text(part, "currency").to_uppercase();
                let mut row = Row {
                    id: format!("{key}-{index}"),
                    title: total.clone(),
                    colour: colour(if key == "available" { "available" } else { "pending" }),
                    ..Row::default()
                };
                row.fact(title, &total);
                for (kind, value) in part["source_types"].as_object().into_iter().flatten() {
                    if let Some(value) = value.as_i64() {
                        row.fact(&format!("From {}", readable(kind).to_lowercase()), money::format(value, &currency));
                    }
                }
                row.open("Open in Stripe Dashboard", &format!("{}/balance/overview", session.dashboard));
                row.open("View Transactions", &format!("{}/balance/transactions", session.dashboard));
                row.copy("Copy Amount", &total);
                row.copy("Copy Currency", &currency);
                Some(row)
            })
            .collect();
        sections.push((title.into(), rows));
    }
    let frame = Frame {
        title: "Balance".into(),
        placeholder: "Search",
        empty: ("No balance", "Stripe reports no balance for this account and mode."),
        ..Frame::default()
    };
    show_rows(session, state, frame, sections)
}

fn transaction(session: &Session, object: &Value) -> Row {
    let (id, source) = (ui::text(object, "id"), reference(&object["source"]));
    let mut row = Row {
        id: id.into(),
        title: amount(object, "amount").unwrap_or_else(|| "Unknown amount".into()),
        subtitle: readable(ui::text(object, "type")),
        note: date(&object["created"]),
        colour: colour(ui::text(object, "status")),
        ..Row::default()
    };
    row.fact("Type", readable(ui::text(object, "type")));
    row.fact("Status", readable(ui::text(object, "status")));
    row.fact("Description", ui::text(object, "description"));
    row.gap();
    for (label, key) in [("Amount", "amount"), ("Fee", "fee"), ("Net", "net")] {
        row.fact(label, amount(object, key).unwrap_or_default());
    }
    row.gap();
    row.fact("Created", date(&object["created"]));
    row.fact("Available on", date(&object["available_on"]));
    row.gap();
    row.fact("Transaction ID", id);
    row.fact("Source ID", source);
    let page = match source.split('_').next() {
        Some("ch" | "py") => format!("payments/{source}"),
        Some("po") => format!("payouts/{source}"),
        _ => "balance/transactions".into(),
    };
    row.open("View in Stripe Dashboard", &format!("{}/{page}", session.dashboard));
    row.copy("Copy Transaction ID", id);
    row.copy("Copy Source ID", source);
    row
}

fn address(value: &Value) -> String {
    let parts = ["line1", "line2", "postal_code", "city", "state", "country"].map(|key| ui::text(value, key).trim());
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Also used for the payments of one customer.
pub fn charge(session: &Session, object: &Value) -> Row {
    let id = ui::text(object, "id");
    let (billing, card) = (&object["billing_details"], &object["payment_method_details"]["card"]);
    let refunded = object["amount_refunded"].as_i64().unwrap_or(0);
    let status = match () {
        _ if object["disputed"] == true => "disputed",
        _ if object["refunded"] == true => "refunded",
        _ if refunded > 0 => "partially_refunded",
        _ => ui::text(object, "status"),
    };
    let email = first(&[ui::text(billing, "email"), ui::text(object, "receipt_email")], "");
    let mut row = Row {
        id: id.into(),
        title: amount(object, "amount").unwrap_or_else(|| "Unknown amount".into()),
        subtitle: ui::clean_line(first(&[ui::text(object, "description"), email, ui::text(billing, "name")], ""), 120),
        note: readable(status),
        colour: colour(status),
        ..Row::default()
    };
    row.fact("Status", readable(status));
    row.fact("Problem", ui::text(object, "failure_message"));
    row.fact("Description", ui::text(object, "description"));
    row.gap();
    row.fact("Amount", amount(object, "amount").unwrap_or_default());
    if refunded > 0 {
        row.fact("Refunded", amount(object, "amount_refunded").unwrap_or_default());
    }
    row.fact("Captured", if object["captured"] == true { "Yes" } else { "No" });
    row.fact("Created", date(&object["created"]));
    row.gap();
    if card.is_object() {
        row.fact("Card", format!("{} ending in {}", readable(ui::text(card, "brand")), ui::text(card, "last4")));
        if let Some((month, year)) = card["exp_month"].as_u64().zip(card["exp_year"].as_u64()) {
            row.fact("Expires", format!("{month:02}/{year}"));
        }
        row.fact("Card country", ui::text(card, "country"));
    } else {
        row.fact("Paid with", readable(ui::text(&object["payment_method_details"], "type")));
    }
    row.gap();
    row.fact("Name", ui::text(billing, "name"));
    row.fact("Email", email);
    row.fact("Address", address(&billing["address"]));
    row.gap();
    let (intent, customer) = (reference(&object["payment_intent"]), reference(&object["customer"]));
    row.fact("Charge ID", id);
    row.fact("Payment intent ID", intent);
    row.fact("Customer ID", customer);
    row.metadata(object);
    row.open("View in Stripe Dashboard", &format!("{}/payments/{id}", session.dashboard));
    row.open("View Receipt", ui::text(object, "receipt_url"));
    if !customer.is_empty() {
        row.open("View Customer", &format!("{}/customers/{customer}", session.dashboard));
    }
    row.copy("Copy Charge ID", id);
    row.copy("Copy Payment Intent ID", intent);
    row.copy("Copy Customer Email", email);
    row.copy("Copy Amount", &amount(object, "amount").unwrap_or_default());
    row
}

fn intent(session: &Session, object: &Value) -> Row {
    let (id, status) = (ui::text(object, "id"), ui::text(object, "status"));
    let customer = reference(&object["customer"]);
    let mut row = Row {
        id: id.into(),
        title: amount(object, "amount").unwrap_or_else(|| "Unknown amount".into()),
        subtitle: ui::clean_line(ui::text(object, "description"), 120),
        note: readable(status),
        colour: colour(status),
        ..Row::default()
    };
    row.fact("Status", readable(status));
    row.fact("Problem", ui::text(&object["last_payment_error"], "message"));
    row.fact("Description", ui::text(object, "description"));
    row.gap();
    for (label, key) in [("Amount", "amount"), ("Received", "amount_received"), ("Can be captured", "amount_capturable")] {
        if key == "amount" || object[key].as_i64().unwrap_or(0) != 0 {
            row.fact(label, amount(object, key).unwrap_or_default());
        }
    }
    row.fact("Created", date(&object["created"]));
    if object["canceled_at"].is_i64() {
        row.fact("Canceled", date(&object["canceled_at"]));
        row.fact("Reason", readable(ui::text(object, "cancellation_reason")));
    }
    row.gap();
    let kinds: Vec<String> = list(&object["payment_method_types"]).iter().filter_map(Value::as_str).map(readable).collect();
    row.fact("Payment methods", kinds.join(", "));
    row.fact("Payment method ID", reference(&object["payment_method"]));
    row.fact("Customer ID", customer);
    row.fact("Receipt email", ui::text(object, "receipt_email"));
    row.gap();
    row.fact("Payment intent ID", id);
    row.metadata(object);
    row.open("View in Stripe Dashboard", &format!("{}/payments/{id}", session.dashboard));
    if !customer.is_empty() {
        row.open("View Customer", &format!("{}/customers/{customer}", session.dashboard));
    }
    row.copy("Copy Payment Intent ID", id);
    row.copy("Copy Amount", &amount(object, "amount").unwrap_or_default());
    row.copy("Copy Customer ID", customer);
    row
}

fn account(session: &Session, object: &Value) -> Row {
    let (id, email) = (ui::text(object, "id"), ui::text(object, "email"));
    let person = &object["individual"];
    let full_name = format!("{} {}", ui::text(person, "first_name"), ui::text(person, "last_name"));
    let names = [ui::text(&object["business_profile"], "name"), ui::text(&object["company"], "name"), &full_name, email];
    let (charges, payouts) = (object["charges_enabled"] == true, object["payouts_enabled"] == true);
    let status = match (charges, payouts) {
        (true, true) => ("Active", "active"),
        (false, false) => ("Not active", "disabled"),
        _ => ("Restricted", "past_due"),
    };
    let mut row = Row {
        id: id.into(),
        title: ui::clean_line(first(&names, id), 120),
        subtitle: readable(first(&[ui::text(object, "type")], "standard")),
        note: status.0.into(),
        colour: colour(status.1),
        ..Row::default()
    };
    row.fact("Status", status.0);
    row.fact("Type", readable(first(&[ui::text(object, "type")], "standard")));
    row.fact("Charges", if charges { "Enabled" } else { "Disabled" });
    row.fact("Payouts", if payouts { "Enabled" } else { "Disabled" });
    let abilities: Vec<String> = object["capabilities"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, state)| format!("{} ({})", readable(name), state.as_str().unwrap_or("unknown")))
        .collect();
    row.fact("Capabilities", abilities.join(", "));
    let due = list(&object["requirements"]["currently_due"]).len();
    if due > 0 {
        row.fact("Information missing", due.to_string());
    }
    row.gap();
    row.fact("Name", full_name.trim());
    row.fact("Company", ui::text(&object["company"], "name"));
    row.fact("Email", email);
    row.fact("Address", address(first_object(&object["company"]["address"], &person["address"])));
    row.gap();
    row.fact("Default currency", ui::text(object, "default_currency").to_uppercase());
    row.fact("Country", ui::text(object, "country"));
    row.fact("Created", date(&object["created"]));
    row.fact("Account ID", id);
    row.open("View in Stripe Dashboard", &format!("{}/connect/accounts/{id}", session.dashboard));
    row.copy("Copy Account ID", id);
    row.copy("Copy Email", email);
    row
}

fn first_object<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if a.is_object() { a } else { b }
}

/// What an event is about, from its type: a title, and a hint when somebody should act.
fn meaning(kind: &str) -> (String, &'static str) {
    let hint = match kind {
        "charge.failed" | "payment_intent.payment_failed" => "The customer may need another way to pay",
        "invoice.payment_failed" => "The invoice is still unpaid",
        "charge.dispute.created" => "Answer the dispute before its deadline",
        "charge.dispute.funds_withdrawn" => "The disputed money was taken from your balance",
        "customer.subscription.trial_will_end" => "The trial ends soon",
        "payout.failed" => "Check the bank details",
        _ => "",
    };
    // "customer.subscription.trial_will_end" is about a subscription, and it "trial will end".
    let mut parts: Vec<&str> = kind.split('.').collect();
    let verb = parts.pop().unwrap_or_default().replace('_', " ");
    let subject = parts.last().copied().unwrap_or_default();
    (if subject.is_empty() { readable(&verb) } else { format!("{}: {verb}", readable(subject)) }, hint)
}

fn event(session: &Session, object: &Value) -> Row {
    let (id, kind, about) = (ui::text(object, "id"), ui::text(object, "type"), &object["data"]["object"]);
    let (title, hint) = meaning(kind);
    let money = ["amount", "amount_due", "amount_total"].iter().find_map(|key| amount(about, key)).unwrap_or_default();
    let tone = match () {
        _ if !hint.is_empty() => "past_due",
        _ if kind.ends_with("succeeded") || kind.ends_with("paid") || kind.ends_with("created") => "succeeded",
        _ if kind.ends_with("failed") || kind.ends_with("deleted") || kind.ends_with("canceled") => "failed",
        _ => "",
    };
    let mut row = Row {
        id: id.into(),
        title,
        subtitle: first(&[hint, &money], "").to_owned(),
        note: date(&object["created"]),
        colour: colour(tone),
        ..Row::default()
    };
    row.fact("What to do", hint);
    row.fact("Type", kind);
    row.fact("Created", date(&object["created"]));
    row.fact("Request ID", ui::text(&object["request"], "id"));
    row.gap();
    row.fact("Object", readable(ui::text(about, "object")));
    row.fact("Object ID", ui::text(about, "id"));
    row.fact("Amount", &money);
    row.fact("Status", readable(ui::text(about, "status")));
    row.fact("Customer", reference(&about["customer"]));
    row.metadata(about);
    row.gap();
    row.fact("Event ID", id);
    row.fact("Mode", if object["livemode"] == true { "Live" } else { "Test" });
    row.open("View in Stripe Dashboard", &format!("{}/events/{id}", session.dashboard));
    row.copy("Copy Event ID", id);
    row.copy("Copy Event Type", kind);
    row.copy("Copy Object ID", ui::text(about, "id"));
    row.actions.retain(|a| a.2 != json!(""));
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_named_from_their_type() {
        assert_eq!(meaning("customer.subscription.trial_will_end"), ("Subscription: trial will end".into(), "The trial ends soon"));
        assert_eq!(meaning("payout.paid").0, "Payout: paid");
        assert_eq!(meaning("ping").0, "Ping");
        assert_eq!(meaning("").0, "");
    }

    #[test]
    fn addresses_skip_missing_parts() {
        assert_eq!(address(&json!({"line1": "Main St 1", "city": "Berlin", "line2": null})), "Main St 1, Berlin");
        assert_eq!(address(&Value::Null), "");
    }
}
