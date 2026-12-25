//! How a Monzo transaction looks in the list.
use crate::{kit::{self, text, Fact, Row}, money};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

/// An amount in the smallest unit of its currency.
pub fn amount(value: &Value, currency: &str) -> String {
    value.as_i64().map_or_else(String::new, |minor| money::write(minor, &money::currency(currency)))
}

pub fn sort_code(raw: &str) -> String {
    let parts = (raw.get(0..2), raw.get(2..4), raw.get(4..6));
    match parts {
        (Some(a), Some(b), Some(c)) if raw.len() == 6 && raw.is_ascii() => format!("{a}-{b}-{c}"),
        _ => ui::clean_line(raw, 40),
    }
}

fn moment(raw: &str) -> String {
    raw.parse::<DateTime<Utc>>().map_or_else(|_| ui::clean_line(raw, 40), |time| time.with_timezone(&Local).format("%B %-d, %Y at %H:%M").to_string())
}

fn category(raw: &str) -> String {
    let words = raw.replace('_', " ");
    let mut chars = words.chars();
    ui::clean_line(&chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect()), 100)
}

/// The colours Monzo uses for its categories.
fn colour(category: &str) -> &'static str {
    match category {
        "bills" => "#00A4DA",
        "charity" => "#13233D",
        "eating_out" => "#7DD324",
        "entertainment" => "#A660FF",
        "expenses" => "#942B01",
        "family" => "#0040C8",
        "finances" | "income" | "cash" => "#00BB4F",
        "gifts" => "#A50250",
        "groceries" => "#F5A622",
        "holidays" => "#FF7845",
        "personal_care" => "#F33851",
        "savings" => "#85C1E9",
        "shopping" => "#F40084",
        "transfers" => "#174574",
        "transport" => "#02738D",
        _ => "#6F7A89",
    }
}

/// Moves of a round-up are part of the payment they belong to.
pub fn hidden(payment: &Value) -> bool {
    payment["metadata"]["trigger"] == "coin_jar"
}

/// What one kind of payment adds to the common facts.
struct Shape {
    title: String,
    icon: Value,
    facts: Vec<Fact>,
    markdown: String,
    words: Vec<String>,
}

fn shape(payment: &Value) -> Shape {
    let (metadata, other, merchant) = (&payment["metadata"], &payment["counterparty"], &payment["merchant"]);
    let clean = |value: &Value, name: &str| ui::clean_line(text(value, name), 300);
    let incoming = payment["amount"].as_i64().is_some_and(|n| n > 0);
    let tint = if incoming { "green" } else { "yellow" };
    let markdown = String::new();
    if merchant.is_object() {
        let place = &merchant["address"];
        let address: Vec<String> = ["address", "city", "postcode"].iter().map(|name| clean(place, name)).filter(|s| !s.is_empty()).collect();
        let (name, emoji) = (clean(merchant, "name"), clean(merchant, "emoji"));
        return Shape {
            icon: tezbar_port_kit::web::safe_link(text(merchant, "logo")).filter(|url| url.starts_with("https://")).map_or_else(|| if emoji.is_empty() { kit::glyph("●", "blue") } else { json!(emoji.clone()) }, |url| json!({"source": url, "mask": "circle"})),
            facts: vec![Fact::Label("Merchant", format!("{emoji} {name}")), Fact::Label("Address", address.join(", "))],
            words: address.into_iter().chain([clean(place, "country")]).collect(),
            title: name,
            markdown,
        };
    }
    if payment["scheme"] == "uk_retail_pot" {
        let title = match text(payment, "category") {
            "savings" => "Savings",
            "transfers" if incoming => "Pot Withdrawal",
            _ => "Pot Transfer",
        };
        let started = metadata["trigger"] == "ifttt";
        return Shape {
            title: title.into(),
            icon: kit::glyph("¤", "yellow"),
            facts: if started { vec![Fact::Label("Started By", "IFTTT".into())] } else { vec![] },
            words: vec!["pot".into(), if started { "ifttt" } else { "" }.into()],
            markdown,
        };
    }
    if metadata["faster_payment"].is_string() || metadata["faster_payment"] == true {
        let name = clean(other, "name");
        return Shape {
            icon: kit::glyph("↗", tint),
            facts: vec![
                Fact::Label("Name", name.clone()),
                Fact::Label("Account Number", clean(other, "account_number")),
                Fact::Label("Sort Code", sort_code(text(other, "sort_code"))),
            ],
            words: vec![name.clone()],
            title: name,
            markdown,
        };
    }
    if payment["scheme"] == "p2p_payment" {
        let (name, notes, reaction) = (clean(other, "name"), clean(metadata, "notes"), clean(metadata, "reaction"));
        // A short note says more than the name.
        let title = if !notes.is_empty() && notes.chars().count() < 10 { notes.clone() } else { name.clone() };
        return Shape {
            title,
            icon: kit::glyph("♙", tint),
            facts: vec![Fact::Label("Name", name.clone()), Fact::Label("Notes", notes.clone()), Fact::Label("Reaction", reaction.clone())],
            words: vec![name, clean(other, "preferred_name"), notes, reaction],
            markdown,
        };
    }
    let raw = serde_json::to_string_pretty(payment).unwrap_or_default().replace('`', "'");
    Shape {
        title: "Unknown".into(),
        icon: kit::glyph("×", "red"),
        facts: vec![],
        markdown: format!("### A Kind of Payment Not Known Here\n\nYour account is fine. This is what Monzo says about it:\n\n```\n{}\n```", ui::bounded(&raw, 6000)),
        words: vec![],
    }
}

/// The pennies up to the next whole pound that went to a pot.
fn rounding(amount: i64) -> i64 {
    match amount.unsigned_abs() % 100 {
        0 => 0,
        rest => 100 - i64::try_from(rest).unwrap_or(0),
    }
}

/// The row, or `None` when the query does not fit.
pub fn row(payment: &Value, query: &str) -> Option<Value> {
    let shape = shape(payment);
    let (currency, local) = (text(payment, "currency"), text(payment, "local_currency"));
    let (kind, description) = (text(payment, "category"), ui::clean_line(text(payment, "description"), 300));
    let mut words = shape.words;
    words.extend([shape.title.clone(), currency.into(), category(kind), description.clone()]);
    if !kit::matches(query, &words.iter().map(String::as_str).collect::<Vec<_>>()) {
        return None;
    }
    let minor = payment["amount"].as_i64().unwrap_or(0);
    let plain = json!(minor.checked_abs());
    let (created, settled) = (moment(text(payment, "created")), text(payment, "settled"));
    let mut facts = vec![Fact::Label("Amount", amount(&payment["amount"], currency))];
    if currency != local && !local.is_empty() {
        facts.push(Fact::Label("Local Amount", amount(&payment["local_amount"], local)));
    }
    if !payment["metadata"]["coin_jar_transaction"].is_null() {
        facts.push(Fact::Label("Rounded Up", amount(&json!(rounding(minor)), currency)));
    }
    facts.extend([
        Fact::Label("Date", created.clone()),
        Fact::Label("Settled", if settled.is_empty() { "Not yet".into() } else { Some(moment(settled)).filter(|s| *s != created).unwrap_or_default() }),
        Fact::Tags("Category", vec![(category(kind), colour(kind))]),
        Fact::Line,
    ]);
    facts.extend(shape.facts);
    let mut item = Row {
        id: text(payment, "id"),
        title: &shape.title,
        subtitle: if shape.title == "Unknown" { &description } else { "" },
        icon: shape.icon,
        accessories: vec![if minor > 0 { kit::tag(format!("+{}", amount(&plain, currency)), "green") } else { kit::note(amount(&plain, currency)) }],
        ..Row::default()
    }
    .build();
    kit::aside(&mut item, &shape.markdown, facts);
    Some(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payment(extra: Value) -> Value {
        let mut base = json!({"id": "tx_1", "amount": -350, "currency": "GBP", "local_amount": -350, "local_currency": "GBP", "created": "2026-03-01T10:00:00Z", "settled": "", "category": "eating_out", "metadata": {}});
        for (name, value) in extra.as_object().into_iter().flatten() {
            base[name] = value.clone();
        }
        base
    }

    #[test]
    fn each_kind_has_its_name() {
        for (extra, title) in [
            (json!({"merchant": {"name": "Кафе", "emoji": "🍰", "address": {"city": "London"}}}), "Кафе"),
            (json!({"scheme": "uk_retail_pot", "category": "savings"}), "Savings"),
            (json!({"scheme": "uk_retail_pot", "category": "transfers", "amount": 100}), "Pot Withdrawal"),
            (json!({"scheme": "uk_retail_pot", "category": "transfers"}), "Pot Transfer"),
            (json!({"metadata": {"faster_payment": "true"}, "counterparty": {"name": "Bob", "sort_code": "112233"}}), "Bob"),
            (json!({"scheme": "p2p_payment", "metadata": {"notes": "Pizza 🍕"}, "counterparty": {"name": "Ann"}}), "Pizza 🍕"),
            (json!({"scheme": "p2p_payment", "metadata": {"notes": "Something longer"}, "counterparty": {"name": "Ann"}}), "Ann"),
            (json!({"scheme": "new", "description": "x ``` y"}), "Unknown"),
        ] {
            let item = row(&payment(extra), "").unwrap();
            assert_eq!(item["props"]["title"], title);
            assert_eq!(item["children"][0]["props"]["markdown"].as_str().unwrap().matches("```").count() % 2, 0);
        }
        assert!(hidden(&json!({"metadata": {"trigger": "coin_jar"}})) && !hidden(&json!({"metadata": null})));
    }

    #[test]
    fn money_and_texts() {
        assert_eq!((amount(&json!(-123_456), "GBP"), amount(&json!(500), "JPY"), amount(&json!(null), "GBP")), ("-£1,234.56".into(), "¥500".into(), String::new()));
        assert_eq!([-350, -300, -101, 0].map(rounding), [50, 0, 99, 0]);
        assert_eq!((sort_code("112233"), sort_code("11"), sort_code("ёёё")), ("11-22-33".into(), "11".into(), "ёёё".into()));
        assert_eq!((category("eating_out"), category("")), ("Eating out".into(), String::new()));
        assert!(row(&payment(json!({"merchant": {"name": "Tesco"}})), "tes EATING").is_some());
        assert!(row(&payment(json!({"merchant": {"name": "Tesco"}})), "aldi").is_none());
        assert!(row(&json!(null), "").is_some());
    }
}
