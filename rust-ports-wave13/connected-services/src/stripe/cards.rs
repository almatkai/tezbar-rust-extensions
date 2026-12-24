//! Stripe's public test cards. Stripe documents them at https://docs.stripe.com/testing; they
//! only work with test keys. Fill Checkout types one into the form that was in front.
use super::typing::{self, Step};
use crate::shared::finish;
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const DOCS: &str = "https://docs.stripe.com/testing";
const STORE: &str = "card-usage";

type Group = (&'static str, &'static [(&'static str, &'static str)]);

#[rustfmt::skip]
const CARDS: [Group; 10] = [
    ("Card brands", &[
        ("Visa", "4242424242424242"),
        ("Visa (debit)", "4000056655665556"),
        ("Mastercard", "5555555555554444"),
        ("Mastercard (2-series)", "2223003122003222"),
        ("Mastercard (debit)", "5200828282828210"),
        ("Mastercard (prepaid)", "5105105105105100"),
        ("American Express", "378282246310005"),
        ("American Express (2)", "371449635398431"),
        ("Discover", "6011111111111117"),
        ("Discover (2)", "6011000990139424"),
        ("Discover (debit)", "6011981111111113"),
        ("Diners Club", "3056930009020004"),
        ("Diners Club (14-digit card)", "36227206271667"),
        ("BCcard and DinaCard", "6555900000604105"),
        ("JCB", "3566002020360505"),
        ("UnionPay", "6200000000000005"),
        ("UnionPay (debit)", "6200000000000047"),
        ("UnionPay (19-digit card)", "6205500000000000004"),
        ("Cartes Bancaires/Visa", "4000002500001001"),
        ("Cartes Bancaires/Mastercard", "5555552500001001"),
        ("eftpos Australia/Visa", "4000050360000001"),
        ("eftpos Australia/Mastercard", "5555050360000080"),
    ]),
    ("Countries", &[
        ("United States", "4242424242424242"),
        ("Argentina", "4000000320000021"),
        ("Brazil", "4000000760000002"),
        ("Canada", "4000001240000000"),
        ("Chile", "4000001520000001"),
        ("Colombia", "4000001700000003"),
        ("Costa Rica", "4000001880000005"),
        ("Ecuador", "4000002180000000"),
        ("Mexico, Visa", "4000004840008001"),
        ("Mexico, Carnet", "5062210000000009"),
        ("Panama", "4000005910000000"),
        ("Paraguay", "4000006000000066"),
        ("Peru", "4000006040000068"),
        ("Uruguay", "4000008580000003"),
        ("United Arab Emirates, Visa", "4000007840000001"),
        ("United Arab Emirates, Mastercard", "5200007840000022"),
        ("Austria", "4000000400000008"),
        ("Belgium", "4000000560000004"),
        ("Bulgaria", "4000001000000000"),
        ("Belarus", "4000001120000005"),
        ("Croatia", "4000001910000009"),
        ("Cyprus", "4000001960000008"),
        ("Czechia", "4000002030000002"),
        ("Denmark", "4000002080000001"),
        ("Estonia", "4000002330000009"),
        ("Finland", "4000002460000001"),
        ("France", "4000002500000003"),
        ("Germany", "4000002760000016"),
        ("Gibraltar", "4000002920000005"),
        ("Greece", "4000003000000030"),
        ("Hungary", "4000003480000005"),
        ("Ireland", "4000003720000005"),
        ("Italy", "4000003800000008"),
        ("Latvia", "4000004280000005"),
        ("Liechtenstein", "4000004380000004"),
        ("Lithuania", "4000004400000000"),
        ("Luxembourg", "4000004420000006"),
        ("Malta", "4000004700000007"),
        ("Netherlands", "4000005280000002"),
        ("Norway", "4000005780000007"),
        ("Poland", "4000006160000005"),
        ("Portugal", "4000006200000007"),
        ("Romania", "4000006420000001"),
        ("Saudi Arabia", "4000006820000007"),
        ("Slovenia", "4000007050000006"),
        ("Slovakia", "4000007030000001"),
        ("Spain", "4000007240000007"),
        ("Sweden", "4000007520000008"),
        ("Switzerland", "4000007560000009"),
        ("United Kingdom, Visa", "4000008260000000"),
        ("United Kingdom, Visa (debit)", "4000058260000005"),
        ("United Kingdom, Mastercard", "5555558265554449"),
        ("Australia", "4000000360000006"),
        ("China", "4000001560000002"),
        ("Hong Kong", "4000003440000004"),
        ("India", "4000003560000008"),
        ("Japan, Visa", "4000003920000003"),
        ("Japan, JCB", "3530111333300000"),
        ("Malaysia", "4000004580000002"),
        ("New Zealand", "4000005540000008"),
        ("Singapore", "4000007020000003"),
        ("Taiwan", "4000001580000008"),
        ("Thailand, Visa (credit)", "4000007640000003"),
        ("Thailand, Visa (debit)", "4000057640000008"),
    ]),
    ("Declined", &[
        ("Declined without a reason", "4000000000000002"),
        ("Not enough money", "4000000000009995"),
        ("Card reported lost", "4000000000009987"),
        ("Card reported stolen", "4000000000009979"),
        ("Card expired", "4000000000000069"),
        ("Wrong security code", "4000000000000127"),
        ("Bank processing error", "4000000000000119"),
        ("Number with a typing error", "4242424242424241"),
        ("Used too often", "4000000000006975"),
        ("Saves, then fails when charged", "4000000000000341"),
    ]),
    ("Fraud checks", &[
        ("Blocked by Radar", "4100000000000019"),
        ("Very risky", "4000000000004954"),
        ("Somewhat risky", "4000000000009235"),
        ("Security code check fails", "4000000000000101"),
        ("Postal code check fails", "4000000000000036"),
        ("Street check fails", "4000000000000028"),
        ("Street and postal code checks fail", "4000000000000010"),
        ("Address cannot be checked", "4000000000000044"),
    ]),
    ("Disputes", &[
        ("Disputed as fraud", "4000000000000259"),
        ("Disputed as not received", "4000000000002685"),
        ("Inquiry instead of a dispute", "4000000000001976"),
        ("Early fraud warning", "4000000000005423"),
        ("Disputed several times", "4000000404000079"),
        ("Visa Compelling Evidence 3.0", "4000000404000038"),
    ]),
    ("Refunds", &[
        ("Refund succeeds later", "4000000000007726"),
        ("Refund fails later", "4000000000005126"),
    ]),
    ("Balance", &[
        ("Money available at once (US)", "4000000000000077"),
        ("Money available at once (other countries)", "4000003720000278"),
    ]),
    ("3D Secure", &[
        ("Asks unless saved before", "4000002500003155"),
        ("Always asks", "4000002760003184"),
        ("Already saved, asks for some payments", "4000003800000446"),
        ("Asks, then not enough money", "4000008260003178"),
        ("Required, succeeds", "4000000000003220"),
        ("Required, then declined", "4000008400001629"),
        ("Required, lookup fails", "4000008400001280"),
        ("Optional, succeeds", "4000000000003055"),
        ("Optional, lookup fails", "4000000000003097"),
        ("Optional, card not enrolled", "4242424242424242"),
        ("Not supported", "378282246310005"),
        ("App: confirm elsewhere", "4000000000003220"),
        ("App: one-time code", "4000000000003238"),
        ("App: one choice", "4000000000003246"),
        ("App: several choices", "4000000000003253"),
    ]),
    ("Captcha", &[
        ("Captcha", "4000000000001208"),
        ("Captcha, second kind", "4000000000003725"),
    ]),
    ("PIN at a terminal", &[
        ("PIN checked by the card", "4001007020000002"),
        ("PIN checked by the card, asked again", "4000008260000075"),
        ("PIN checked by the bank", "4001000360000005"),
        ("PIN checked by the bank, asked again", "4000002760000008"),
    ]),
];

fn code(number: &str) -> &'static str {
    // American Express prints four digits, everyone else three.
    if number.starts_with("34") || number.starts_with("37") { "1234" } else { "123" }
}

fn spaced(number: &str) -> String {
    let groups: &[usize] = match number.len() {
        14 | 15 => &[4, 6, 5],
        _ => &[4, 4, 4, 4, 3],
    };
    let mut rest = number;
    let mut parts = vec![];
    for size in groups {
        let (part, after) = rest.split_at((*size).min(rest.len()));
        parts.push(part);
        rest = after;
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" ")
}

/// This month next year, the way checkout forms want it.
fn expiry(today: NaiveDate) -> String {
    format!("{:02}/{:02}", today.month(), (today.year() + 1).rem_euclid(100))
}

/// Number, expiry and security code, then over the country field to the postal code.
fn steps(number: &str, today: NaiveDate) -> Vec<Step> {
    let text = |text: &str| Step::Text(text.to_owned());
    vec![
        text(number), Step::Tab, text(&expiry(today)), Step::Tab, text(code(number)), Step::Tab, Step::Tab, text("12345"),
    ]
}

/// Often and recently used cards come first: a use counts half after ten days.
fn score(usage: &Value, now: i64) -> f64 {
    let days = (now - usage["last"].as_i64().unwrap_or(0)).max(0) as f64 / 86_400.0;
    usage["count"].as_f64().unwrap_or(0.0) * 0.5_f64.powf(days / 10.0)
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let usage = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let now = Local::now().timestamp();
    let mut view = ui::View::default();
    let docs = view.action("View Documentation", "open", DOCS);
    let mut row = |prefix: &str, group: &str, label: &str, number: &str, used: bool| {
        let key = format!("{group}:{label}");
        let data = json!({"key": key, "number": number});
        let mut ids = vec![
            view.action("Fill Checkout", "fill", data.clone()),
            view.action("Copy Card Number", "copy-card", data),
            docs.clone(),
        ];
        if used {
            ids.push(view.action("Reset Ranking", "forget", &*key));
        }
        let note = format!("CVC {}", code(number));
        ui::list_item(&format!("{prefix}{key}"), label, &spaced(number), Some(&note), ids)
    };
    let mut best: Vec<(f64, &str, &str, &str)> = CARDS
        .iter()
        .flat_map(|(group, cards)| cards.iter().map(move |(label, number)| (*group, *label, *number)))
        .map(|(group, label, number)| (score(&usage[format!("{group}:{label}")], now), group, label, number))
        .filter(|card| card.0 > 0.0)
        .collect();
    best.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut sections = vec![];
    if !best.is_empty() {
        let rows = best.iter().take(3).map(|(_, group, label, number)| row("top:", group, label, number, true)).collect();
        sections.push(ui::section("Used most", rows));
    }
    for (group, cards) in &CARDS {
        let rows = cards
            .iter()
            .map(|(label, number)| row("", group, label, number, usage[format!("{group}:{label}")].is_object()))
            .collect();
        sections.push(ui::section(group, rows));
    }
    finish(view, state, "Fill Checkout", ui::node("List", json!({"searchBarPlaceholder": "Search test cards"}), sections))
}

async fn count(ctx: &ExtensionContext, key: &str) {
    let key = key.to_owned();
    // Only the order of the list depends on it.
    let _ = sdk::update_store(ctx, STORE, move |usage| {
        let uses = usage[&key]["count"].as_u64().unwrap_or(0) + 1;
        usage[&key] = json!({"count": uses, "last": Local::now().timestamp()});
        Ok(())
    })
    .await;
}

/// The Fill Checkout command.
pub async fn handle(ctx: &ExtensionContext, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    let (key, wanted) = (ui::text(data, "key"), ui::text(data, "number"));
    let number = CARDS.iter().flat_map(|g| g.1).map(|c| c.1).find(|n| *n == wanted);
    match (verb, number) {
        ("fill", Some(number)) => {
            typing::type_into_front_window(ctx, steps(number, Local::now().date_naive())).await?;
            count(ctx, key).await;
            Ok(ui::hud("Test card typed"))
        }
        ("copy-card", Some(number)) => {
            let reply = ui::copy_text(ctx, number, "Card number copied").await?;
            count(ctx, key).await;
            Ok(reply)
        }
        ("forget", _) => {
            let key = data.as_str().unwrap_or_default().to_owned();
            sdk::update_store(ctx, STORE, move |usage| {
                if let Some(usage) = usage.as_object_mut() {
                    usage.remove(&key);
                }
                Ok(())
            })
            .await?;
            Ok(show(ctx, state).await)
        }
        _ => Ok(show(ctx, state).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luhn(number: &str) -> bool {
        let sum: u32 = number
            .bytes()
            .rev()
            .enumerate()
            .map(|(index, digit)| {
                let digit = u32::from(digit - b'0') * (1 + index as u32 % 2);
                digit / 10 + digit % 10
            })
            .sum();
        sum % 10 == 0
    }

    #[test]
    fn every_number_is_valid_except_the_deliberate_one() {
        let bad: Vec<&str> = CARDS.iter().flat_map(|g| g.1).map(|c| c.1).filter(|n| !luhn(n)).collect();
        assert_eq!(bad, ["4242424242424241"]);
        assert!(CARDS.iter().flat_map(|g| g.1).all(|c| (14..=19).contains(&c.1.len())));
    }

    #[test]
    fn numbers_and_codes_look_like_on_the_card() {
        assert_eq!(spaced("4242424242424242"), "4242 4242 4242 4242");
        assert_eq!(spaced("378282246310005"), "3782 822463 10005");
        assert_eq!(spaced("6205500000000000004"), "6205 5000 0000 0000 004");
        assert_eq!((code("378282246310005"), code("4242424242424242")), ("1234", "123"));
    }

    #[test]
    fn the_form_is_filled_in_order() {
        let day = NaiveDate::from_ymd_opt(2099, 1, 31).unwrap();
        assert_eq!(expiry(day), "01/00");
        let steps = steps("4242424242424242", day);
        assert_eq!(steps.iter().filter(|s| **s == Step::Tab).count(), 4);
        assert_eq!(steps.last(), Some(&Step::Text("12345".into())));
    }

    #[test]
    fn recent_use_counts_more() {
        let now = 100 * 86_400;
        let score = |count: u64, days: i64| score(&json!({"count": count, "last": now - days * 86_400}), now);
        assert_eq!(score(4, 10), 2.0);
        assert!(score(2, 0) > score(3, 10));
        assert_eq!(super::score(&Value::Null, now), 0.0);
    }
}
