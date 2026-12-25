//! Transactions of all accounts, of one account or of one card. Mercury does the searching.
use super::{api::{self, Login, Mercury, Refusal}, export};
use crate::kit::{self, text, After, Fact, Fault, Page, Row, View};
use chrono::Local;
use serde_json::{json, Value};
use std::{cmp::Reverse, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// How many transactions Mercury sends for one login or account.
const NEWEST: usize = 500;

const IN: &[&str] = &["interest earned", "income", "refund", "refunds", "dividend", "dividends", "deposit", "deposits", "reimbursement", "reimbursements", "payroll", "salary", "revenue", "cashback", "cash back", "rebate", "rebates"];
const OUT: &[&str] = &["fee", "fees", "tax", "taxes", "payment", "payments", "penalty", "penalties", "interest charged", "interest paid", "interest expense"];
const PALETTE: [&str; 5] = ["orange", "blue", "purple", "yellow", "magenta"];

/// Mercury's own categories that say nothing about a direction, one line per colour above.
const KNOWN: [&[&str]; 5] = [
    &["Restaurants", "FoodDelivery", "Grocery", "AlcoholAndBars"],
    &["Airlines", "Lodging", "CarRental", "GroundTransportation", "RideshareAndTaxis", "Parking", "FuelAndGas", "OtherTravel", "VehicleExpenses"],
    &["Software", "InternetAndTelephone", "Electronics", "OfficeSupplies", "Shipping", "ProfessionalServices"],
    &["Utilities", "FacilitiesExpenses", "Insurance", "Legal", "GovernmentServices", "Political"],
    &["Retail", "Clothing", "Entertainment", "Gambling", "Charity", "Medical", "Education", "Advertising", "Conferences", "Memberships", "BooksAndNewspaper"],
];

fn ends_with_word(name: &str, words: &[&str]) -> bool {
    words.iter().any(|word| name.strip_suffix(word).is_some_and(|before| !before.ends_with(char::is_alphanumeric)))
}

/// Red and green only where the name says that money goes out or comes in. Other names always get
/// the same colour.
fn colour(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if ends_with_word(&lower, IN) {
        return "green";
    }
    if ends_with_word(&lower, OUT) {
        return "red";
    }
    if ends_with_word(&lower, &["transfer", "transfers", "other"]) {
        return "secondaryText";
    }
    let mark = name.bytes().fold(0usize, |mark, byte| mark.wrapping_mul(31).wrapping_add(usize::from(byte)));
    PALETTE.get(mark % PALETTE.len()).copied().unwrap_or("blue")
}

/// The category the user chose, or else the one Mercury guessed.
fn category(row: &Value) -> Value {
    let own = &row["categoryData"];
    if own.is_object() {
        let name = ui::clean_line(text(own, "name"), 200);
        return json!({"key": format!("own:{}", kit::id(&own["id"])), "color": colour(&name), "label": name});
    }
    let raw = text(row, "mercuryCategory");
    if raw.is_empty() {
        return Value::Null;
    }
    let label = api::words(raw).replace(" And ", " & ");
    let known = KNOWN.iter().zip(PALETTE).find(|(names, _)| names.contains(&raw)).map(|(_, colour)| colour);
    json!({"key": raw, "color": known.unwrap_or_else(|| colour(&label)), "label": label})
}

/// What the screens need of a transaction.
fn slim(row: &Value, login: &str) -> Value {
    let name = [text(row, "counterpartyNickname"), text(row, "counterpartyName")].into_iter().find(|name| !name.trim().is_empty()).unwrap_or("Unknown");
    let receipt = kit::array(&row["attachments"]).iter().find(|file| file["attachmentType"] == "receipt");
    json!({
        "id": kit::id(&row["id"]), "login": login, "account": row["accountId"], "amount": api::cents(&row["amount"]), "name": ui::clean_line(name, 300),
        "created": row["createdAt"], "posted": row["postedAt"], "expected": row["estimatedDeliveryDate"], "status": row["status"], "reason": row["reasonForFailure"],
        "kind": row["kind"], "category": category(row), "note": row["note"], "memo": row["externalMemo"], "bank": row["bankDescription"],
        "link": row["dashboardLink"], "card": row["cardId"], "receipt": receipt.map(|file| json!({"name": file["fileName"], "url": file["url"]})),
    })
}

/// `base` with the values that are not empty.
fn ask(base: &str, pairs: &[(&str, &str)]) -> String {
    let filled: Vec<(&str, &str)> = pairs.iter().filter(|(_, value)| !value.is_empty()).copied().collect();
    kit::address(base, &filled)
}

/// What to ask of a login, or nothing when the filter names another one.
fn path(screen: &Value, login: &str) -> Option<String> {
    let (filter, search, target) = (text(screen, "filter"), text(screen, "query"), text(screen, "target"));
    let whole = [("limit", "500"), ("order", "desc"), ("search", search)];
    // Without a start Mercury only gives the last 30 days of an account.
    let of_account = |id: &str, more: &[(&str, &str)]| {
        let mut pairs = whole.to_vec();
        pairs.push(("start", "2000-01-01"));
        pairs.extend(more);
        ask(&format!("/account/{}/transactions", api::segment(id)), &pairs)
    };
    Some(match text(screen, "scope") {
        "account" => {
            let (kind, value) = filter.split_once(':').unwrap_or_default();
            let own = value.strip_prefix("own:");
            of_account(target, &match (kind, own) {
                ("status", _) => vec![("status", value)],
                ("category", Some(own)) => vec![("categoryId", own)],
                ("category", None) => vec![("mercuryCategory", value)],
                _ => vec![],
            })
        }
        "card" => ask("/transactions", &[whole.as_slice(), &[("cardId", target)]].concat()),
        _ => match filter.split_once(':') {
            Some((owner, account)) if owner == login => of_account(account, &[]),
            Some(_) => return None,
            None => ask("/transactions", &whole),
        },
    })
}

/// The names of accounts and cards, asked once for a screen. `whole` is false when some are missing.
async fn directory(mercury: Mercury, logins: &[Login]) -> Value {
    let found = kit::fan_out(logins.to_vec(), 4, |login| async move {
        let (accounts, cards) = tokio::join!(mercury.accounts(&login.token), mercury.cards(&login.token));
        (login, accounts, cards)
    })
    .await;
    let (mut accounts, mut cards, mut whole) = (vec![], serde_json::Map::new(), true);
    for (login, own_accounts, own_cards) in found {
        whole &= own_accounts.is_ok() && own_cards.is_ok();
        accounts.extend(own_accounts.unwrap_or_default().iter().map(|account| json!({"id": account["id"], "login": login.id, "owner": login.name, "title": api::label(account)})));
        cards.extend(own_cards.unwrap_or_default().iter().map(|card| (kit::id(&card["id"]), json!(api::card_label(card)))));
    }
    json!({"accounts": accounts, "cards": cards, "whole": whole})
}

pub async fn load(mercury: Mercury, logins: Vec<Login>, screen: &mut Value) {
    if screen["searching"] == true {
        // Typing goes on: only the last text is worth a request.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if screen["directory"]["whole"] != true {
        let found = directory(mercury, &logins).await;
        kit::set(screen, "directory", found);
    }
    if text(screen, "scope") == "all" {
        // The menu can name an account that is gone by now.
        let (owner, account) = text(screen, "filter").split_once(':').unwrap_or_default();
        let gone = !logins.iter().any(|login| login.id == owner) || (screen["directory"]["whole"] == true && !kit::array(&screen["directory"]["accounts"]).iter().any(|known| known["id"] == account));
        if gone {
            kit::set(screen, "filter", json!(""));
        }
    }
    let jobs: Vec<(Login, String)> = logins.into_iter().filter_map(|login| path(screen, &login.id).map(|path| (login, path))).collect();
    let answers = kit::fan_out(jobs, 4, |(login, path)| async move {
        let answer = mercury.get(&login.token, &path).await.and_then(|mut answer| match kit::take(&mut answer, "transactions") {
            Value::Array(rows) => Ok(rows),
            _ => Err(Refusal::new(0, "Mercury sent something unexpected. Try again later.")),
        });
        (login, answer)
    })
    .await;
    let (mut rows, mut failures, mut capped) = (vec![], vec![], false);
    for (login, answer) in answers {
        match answer {
            Ok(found) => {
                capped |= found.len() >= NEWEST;
                rows.extend(found.iter().map(|row| slim(row, &login.id)));
            }
            Err(refusal) => failures.push(refusal.json(&login, "the transactions")),
        }
    }
    if text(screen, "scope") == "card" {
        rows.retain(|row| row["card"] == screen["target"]);
    }
    rows.sort_by_cached_key(|row| Reverse(text(row, "created").to_owned()));
    if text(screen, "filter").is_empty() {
        // The menu keeps the categories seen before, or choosing one would shrink it to that one.
        let mut seen = kit::take(screen, "categories");
        for kind in rows.iter().map(|row| &row["category"]).filter(|kind| kind.is_object()) {
            kit::set(&mut seen, text(kind, "key"), kind["label"].clone());
        }
        kit::set(screen, "categories", seen);
    }
    kit::set(screen, "rows", Value::Array(rows));
    kit::set(screen, "failures", Value::Array(failures));
    kit::set(screen, "capped", json!(capped));
}

fn amount(row: &Value) -> i64 {
    row["amount"].as_i64().unwrap_or(0)
}

/// Who the other side is.
fn role(row: &Value) -> &'static str {
    match text(row, "kind") {
        "debitCardTransaction" | "creditCardTransaction" => "Merchant",
        _ if amount(row) < 0 => "Recipient",
        _ => "Sender",
    }
}

fn account_name<'a>(screen: &'a Value, row: &Value) -> &'a str {
    kit::array(&screen["directory"]["accounts"]).iter().find(|account| account["id"] == row["account"]).map_or("Mercury", |account| text(account, "title"))
}

fn card_name<'a>(screen: &'a Value, row: &Value) -> &'a str {
    row["card"].as_str().map_or("", |id| text(&screen["directory"]["cards"], id))
}

fn amount_colour(row: &Value) -> &'static str {
    match text(row, "status") {
        "failed" | "cancelled" | "blocked" | "reversed" => "secondaryText",
        _ if amount(row) < 0 => "red",
        _ => "green",
    }
}

fn status_colour(status: &str) -> &'static str {
    match status {
        "sent" => "green",
        "pending" => "blue",
        "failed" | "blocked" => "red",
        _ => "secondaryText",
    }
}

fn when(raw: &str) -> String {
    if raw.is_empty() { String::new() } else { api::date(raw) }
}

fn expected(row: &Value) -> String {
    if text(row, "posted").is_empty() && text(row, "status") == "pending" { when(text(row, "expected")) } else { String::new() }
}

/// Everything about a transaction, in groups. Values may be empty.
fn fields(row: &Value, account: &str, card: &str) -> [Vec<(&'static str, String)>; 4] {
    let line = |name: &str| ui::clean_line(text(row, name), 1000);
    [
        vec![(role(row), line("name")), ("Status", api::words(text(row, "status"))), ("Reason", line("reason"))],
        vec![("Account", account.into()), ("Card", card.into()), ("Category", text(&row["category"], "label").into()), ("Type", api::words(text(row, "kind")))],
        vec![("Created", api::date_time(text(row, "created"))), ("Posted", when(text(row, "posted"))), ("Expected", expected(row))],
        vec![("Note", line("note")), ("Memo", line("memo")), ("Bank description", line("bank")), ("Receipt", ui::clean_line(text(&row["receipt"], "name"), 300)), ("Transaction ID", line("id"))],
    ]
}

fn as_text(row: &Value, account: &str, card: &str) -> String {
    let heading = format!("{}\n{} · {}", text(row, "name"), api::signed(amount(row)), api::words(text(row, "status")));
    api::aligned(&heading, &fields(row, account, card))
}

fn table_row(row: &Value, account: &str) -> Vec<String> {
    vec![
        api::date_time(text(row, "created")), text(row, "name").into(), export::number(amount(row)), text(row, "status").into(), account.into(),
        text(&row["category"], "label").into(), text(row, "kind").into(), text(row, "note").into(), text(row, "memo").into(), text(row, "id").into(),
    ]
}

fn facts(row: &Value, account: &str, card: &str) -> Vec<Fact> {
    let mut facts = vec![Fact::Tags("Amount", vec![(api::signed(amount(row)), amount_colour(row))])];
    let receipt = &row["receipt"];
    for (index, group) in fields(row, account, card).into_iter().enumerate() {
        if index > 0 {
            facts.push(Fact::Line);
        }
        for (label, value) in group {
            match label {
                "Status" => facts.push(Fact::Tags(label, vec![(value, status_colour(text(row, "status")))])),
                "Category" if !value.is_empty() => facts.push(Fact::Tags(label, vec![(value, tint(row))])),
                "Receipt" => facts.push(Fact::Link(label, value, text(receipt, "url").into())),
                "Bank description" | "Transaction ID" => {}
                _ => facts.push(Fact::Label(label, value)),
            }
        }
    }
    facts
}

/// The colour of the category, as one of the names this file uses.
fn tint(row: &Value) -> &'static str {
    let name = text(&row["category"], "color");
    ["red", "green", "secondaryText"].into_iter().chain(PALETTE).find(|known| *known == name).unwrap_or("blue")
}

fn menu(screen: &Value, view: &mut View) -> Option<Value> {
    let filter = text(screen, "filter");
    let mut options: Vec<(String, String)> = vec![];
    let hint = match text(screen, "scope") {
        "card" => return None,
        "account" => {
            options.extend([("", "All Transactions"), ("status:pending", "Pending"), ("status:failed", "Failed")].map(|(value, title)| (value.into(), title.into())));
            let mut kinds: Vec<(String, String)> = screen["categories"].as_object().into_iter().flatten().filter_map(|(key, label)| Some((format!("category:{key}"), label.as_str()?.to_owned()))).collect();
            kinds.sort_by(|a, b| a.1.cmp(&b.1));
            options.extend(kinds);
            "Filter by Status or Category"
        }
        _ => {
            let accounts = kit::array(&screen["directory"]["accounts"]);
            let several = accounts.first().is_some_and(|first| accounts.iter().any(|account| account["login"] != first["login"]));
            options.push((String::new(), "All Accounts".into()));
            options.extend(accounts.iter().map(|account| {
                let title = text(account, "title");
                (format!("{}:{}", text(account, "login"), text(account, "id")), if several { format!("{title} · {}", text(account, "owner")) } else { title.to_owned() })
            }));
            "Filter by Account"
        }
    };
    Some(view.dropdown(hint, filter, "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str()))))
}

fn empty(screen: &Value, view: &mut View) -> Value {
    let (filter, query) = (text(screen, "filter"), ui::clean_line(text(screen, "query"), 200));
    let mut actions = vec![];
    if !filter.is_empty() {
        actions.push(view.action(if text(screen, "scope") == "all" { "Search All Accounts" } else { "Show All Transactions" }, "filter", ""));
    }
    actions.push(kit::refresh(view));
    let (title, message) = match (query.as_str(), filter) {
        ("", "status:failed") => ("No Failed Transactions".to_owned(), "Every payment of this account went through."),
        ("", "status:pending") => ("Nothing Pending".to_owned(), "No payment of this account is on its way."),
        ("", _) => ("No Transactions Yet".to_owned(), "Payments will appear here."),
        (_, "") => (format!("No Transactions Match “{query}”"), "Try another word."),
        _ => (format!("No Transactions Match “{query}” Here"), "Search without the filter to look everywhere."),
    };
    ui::empty("List.EmptyView", &title, message, &actions)
}

/// Actions for all rows together.
fn shared(screen: &Value, view: &mut View) -> Vec<String> {
    let mut actions = vec![view.action(if screen["choices"]["sidebar"] == true { "Hide Sidebar" } else { "Show Sidebar" }, "sidebar", Value::Null)];
    kit::key(view, "i");
    let noun = kit::count(kit::array(&screen["rows"]).len(), "Transaction");
    for (name, ending) in [("CSV", ".csv"), ("Markdown", ".md"), ("Plain Text", ".txt")] {
        actions.push(view.action(&format!("Export {noun} as {name}"), "export", ending));
    }
    actions.extend(export::reveal(screen, view));
    actions.push(kit::refresh(view));
    actions
}

fn item(row: &Value, screen: &Value, shared: &[String], view: &mut View) -> Value {
    let (id, name) = (text(row, "id"), text(row, "name"));
    let (account, card, sum) = (account_name(screen, row), card_name(screen, row), api::signed(amount(row)));
    let receipt = text(&row["receipt"], "url");
    let mut actions = vec![view.action("Show Details", "details", id), view.action("Open in Mercury", "open", text(row, "link"))];
    if !receipt.is_empty() {
        actions.push(view.action("Open Receipt", "open", receipt));
        kit::key(view, "o");
    }
    actions.push(kit::copy(view, "Copy Amount", &sum, "Copied Amount"));
    actions.push(kit::copy(view, &format!("Copy {}", role(row)), name, &format!("Copied {}", role(row))));
    actions.push(view.action("Copy as Text", "text", id));
    actions.push(kit::copy(view, "Copy Transaction ID", id, "Copied Transaction ID"));
    actions.extend_from_slice(shared);
    let beside = screen["choices"]["sidebar"] == true;
    let mut accessories = vec![];
    if !beside {
        accessories.push(kit::tag(text(&row["category"], "label"), text(&row["category"], "color")));
        if text(row, "status") != "sent" {
            accessories.push(kit::tag(api::words(text(row, "status")), status_colour(text(row, "status"))));
        }
    }
    accessories.push(kit::tag(sum, amount_colour(row)));
    let initial: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    let mut item = Row { id, title: name, subtitle: if beside { "" } else { text(row, "note") }, icon: kit::glyph(&initial, tint(row)), accessories, actions, ..Row::default() }.build();
    if beside {
        kit::aside(&mut item, "", facts(row, account, card));
    }
    item
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let (rows, name) = (kit::array(&screen["rows"]), text(screen, "name"));
    let hint = if name.is_empty() { "Search transactions".to_owned() } else { format!("Search {name}") };
    let mut props = kit::searched(screen, &hint, rows.len());
    if let Some(menu) = menu(screen, view) {
        props["searchBarAccessory"] = menu;
    }
    let mut children = super::failures(kit::array(&screen["failures"]), view);
    if rows.is_empty() && children.is_empty() {
        children.push(empty(screen, view));
    }
    props["isShowingDetail"] = json!(screen["choices"]["sidebar"] == true && !rows.is_empty());
    let shared = if rows.is_empty() { vec![] } else { shared(screen, view) };
    let today = Local::now().date_naive();
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for row in rows.iter().take(kit::limit(screen)) {
        let title = api::heading(api::day(text(row, "created")), today);
        let item = item(row, screen, &shared, view);
        match days.last_mut().filter(|(last, _)| *last == title) {
            Some((_, items)) => items.push(item),
            None => days.push((title, vec![item])),
        }
    }
    children.extend(days.into_iter().map(|(title, items)| ui::section(&title, items)));
    if screen["capped"] == true && rows.len() <= kit::limit(screen) {
        let actions = vec![view.action("Open Transactions in Mercury", "open", "https://app.mercury.com/transactions")];
        let advice = if text(screen, "query").is_empty() { "Search to find older transactions" } else { "Narrow the search to see older matches" };
        let row = Row { id: "older", title: "Only the Newest 500 of Each Account Are Listed", subtitle: advice, icon: kit::glyph("i", "blue"), actions, ..Row::default() }.build();
        children.push(ui::section("Older Transactions", vec![row]));
    }
    Page::new(if name.is_empty() { "Transactions" } else { name }, kit::list(children, props))
}

/// One transaction as a list of its values.
pub fn details(screen: &Value, view: &mut View) -> Page {
    let (row, account, card) = (&screen["row"], text(screen, "account"), text(screen, "card"));
    let (name, sum) = (text(row, "name"), api::signed(amount(row)));
    let csv = export::csv(&[table_row(row, account)]);
    let mut actions = vec![kit::copy(view, "Copy as Text", &as_text(row, account, card), "Copied as Text")];
    let open = view.action("Open in Mercury", "open", text(row, "link"));
    actions.push(kit::copy(view, "Copy as CSV", &csv, "Copied as CSV"));
    actions.push(view.action("Export as CSV", "save", json!({"base": name, "ending": ".csv", "text": csv, "noun": "1 Transaction"})));
    actions.extend(export::reveal(screen, view));
    // Card payments are mostly looked up in Mercury.
    let place = if screen["open"] == true { 0 } else { actions.len() };
    actions.insert(place, open);
    let mut values = vec![("Amount", sum.clone())];
    values.extend(fields(row, account, card).into_iter().flatten());
    let line = |(label, value): (&'static str, String)| {
        let shown = match label {
            "Amount" => kit::tag(value, amount_colour(row)),
            "Status" => kit::tag(value, status_colour(text(row, "status"))),
            "Reason" => kit::tag(value, "red"),
            "Category" => kit::tag(value, tint(row)),
            _ => kit::note(value),
        };
        Row { id: label, title: label, accessories: vec![shown], actions: actions.clone(), ..Row::default() }.build()
    };
    let rows = values.into_iter().filter(|(_, value)| !value.is_empty()).map(line).collect();
    Page::new(format!("{name} · {sum}"), kit::list(rows, json!({"searchBarPlaceholder": "Search details"})))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    if verb == "save" {
        return export::save(screen, text(data, "base"), text(data, "ending"), text(data, "text").into(), text(data, "noun")).await;
    }
    let rows = kit::array(&screen["rows"]);
    if verb == "export" {
        let ending = data.as_str().unwrap_or(".csv");
        let lines: Vec<Vec<String>> = rows.iter().map(|row| table_row(row, account_name(screen, row))).collect();
        let base = if text(screen, "name").is_empty() { "transactions" } else { text(screen, "name") }.to_owned();
        return export::save(screen, &base, ending, export::table(&lines, ending), &kit::count(lines.len(), "Transaction")).await;
    }
    let row = rows.iter().find(|row| row["id"] == *data).ok_or_else(|| Fault::titled("Not Found", "This transaction is no longer in the list. Refresh."))?;
    let (account, card) = (account_name(screen, row), card_name(screen, row));
    if verb == "text" {
        ui::copy_text(ctx, &as_text(row, account, card), "").await?;
        return Ok(After::Said("Copied as Text".into(), text(row, "name").into()));
    }
    Ok(After::Push(json!({"kind": "payment", "row": row, "account": account, "card": card, "open": screen["scope"] == "card"})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_name_a_direction_only_when_the_name_does() {
        assert_eq!(["Tax Refund", "Late Fees", "Credit Card Payment", "Bank Transfer", "Other"].map(colour), ["green", "red", "red", "secondaryText", "secondaryText"]);
        assert!(PALETTE.contains(&colour("Payment Processing")) && PALETTE.contains(&colour("Coffee")) && PALETTE.contains(&colour("Кофе 😀")));
        assert_eq!(colour("Кофе 😀"), colour("Кофе 😀"));
        assert_eq!(category(&json!({"mercuryCategory": "AlcoholAndBars"})), json!({"key": "AlcoholAndBars", "label": "Alcohol & Bars", "color": "orange"}));
        assert_eq!(category(&json!({"mercuryCategory": "Fees", "categoryData": {"id": 7, "name": "Мой refund"}})), json!({"key": "own:7", "label": "Мой refund", "color": "green"}));
        assert_eq!(category(&json!({})), Value::Null);
    }

    #[test]
    fn requests_follow_the_filter() {
        let all = json!({"scope": "all", "query": "кофе & co"});
        assert_eq!(path(&all, "l").as_deref(), Some("/transactions?limit=500&order=desc&search=%D0%BA%D0%BE%D1%84%D0%B5%20%26%20co"));
        let one = json!({"scope": "all", "filter": "l:a/1"});
        assert_eq!((path(&one, "l").as_deref(), path(&one, "m")), (Some("/account/a%2F1/transactions?limit=500&order=desc&start=2000-01-01"), None));
        let account = |filter: &str| path(&json!({"scope": "account", "target": "a", "filter": filter}), "l").unwrap().split_once("01-01").unwrap().1.to_owned();
        assert_eq!([account(""), account("status:failed"), account("category:Software"), account("category:own:7")], ["", "&status=failed", "&mercuryCategory=Software", "&categoryId=7"]);
        assert_eq!(path(&json!({"scope": "card", "target": "c"}), "l").as_deref(), Some("/transactions?limit=500&order=desc&cardId=c"));
    }

    #[test]
    fn a_transaction_is_described() {
        let row = slim(&json!({
            "id": "t", "accountId": "a", "amount": -6.75, "counterpartyName": "Кафе", "createdAt": "2026-01-05T12:00:00Z", "status": "pending",
            "estimatedDeliveryDate": "2026-01-07T12:00:00Z", "kind": "externalTransfer", "attachments": [{"attachmentType": "receipt", "fileName": "r.pdf", "url": "https://x.example/r"}],
        }), "l");
        assert_eq!((amount(&row), role(&row), expected(&row)), (-675, "Recipient", "Jan 7, 2026".into()));
        let words = as_text(&row, "Checking", "");
        assert!(words.starts_with("Кафе\n−$6.75 · Pending\n\nRecipient        Кафе\n") && words.contains("Receipt          r.pdf") && !words.contains("Card "), "{words}");
        assert_eq!(table_row(&row, "Checking").len(), export::COLUMNS.len());
        assert_eq!(role(&json!({"kind": "debitCardTransaction"})), "Merchant");
        assert_eq!(role(&slim(&json!(null), "l")), "Sender");
    }
}
