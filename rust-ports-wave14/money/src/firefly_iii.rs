//! Firefly III: accounts, their transactions, and forms for new ones, on the user's own server.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Row, View};
use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const HELP: (&str, &str) = ("How to Get a Token", "https://docs.firefly-iii.org/how-to/firefly-iii/features/api/");
/// Accounts come 50 to a page.
const ACCOUNT_PAGES: u64 = 10;
const NO_ANSWER: &str = "Firefly III did not answer, so it is not known whether this was saved. Look there before you try again.";

const TYPES: [(&str, &str); 3] = [("withdrawal", "Withdrawal"), ("deposit", "Deposit"), ("transfer", "Transfer")];
const ACCOUNT_TYPES: [(&str, &str); 5] =
    [("asset", "Asset"), ("expense", "Expense"), ("revenue", "Revenue"), ("cash", "Cash"), ("liabilities", "Liability")];
const ROLES: [(&str, &str); 5] = [
    ("defaultAsset", "Default asset account"),
    ("sharedAsset", "Shared asset account"),
    ("savingAsset", "Savings account"),
    ("ccAsset", "Credit card"),
    ("cashWalletAsset", "Cash wallet"),
];
const DEBTS: [(&str, &str); 3] = [("loan", "Loan"), ("debt", "Debt"), ("mortgage", "Mortgage")];
const DIRECTIONS: [(&str, &str); 2] = [("debit", "I owe this"), ("credit", "Someone owes this to me")];
const INTERVALS: [(&str, &str); 3] = [("monthly", "Per month"), ("yearly", "Per year"), ("daily", "Per day")];

struct Firefly;

fn owned(options: &[(&str, &str)]) -> Vec<(String, String)> {
    options.iter().map(|(value, title)| (value.to_string(), title.to_string())).collect()
}

fn title_of(options: &[(&'static str, &'static str)], value: &str) -> &'static str {
    options.iter().find(|(key, _)| *key == value).map_or("", |(_, title)| title)
}

/// The address of the server without a slash at the end. It may be in a folder.
fn server(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.as_str().trim_end_matches('/').to_owned())
}

fn access(prefs: &Value) -> Result<(String, &str), Fault> {
    let (address, token) = (pref(prefs, "firefly_url"), pref(prefs, "firefly_pat"));
    if address.is_empty() || token.is_empty() {
        return Err(Fault::setup("Add the address of your Firefly III server and a personal access token in the extension settings.", Some(HELP)));
    }
    let server = server(address).ok_or_else(|| Fault::setup("The Firefly III address is not valid. It looks like https://firefly.example.com.", None))?;
    Ok((server, token))
}

/// What the server says about refused values: its message, or the first error of each field.
fn refusal(body: &Value) -> String {
    let errors: Vec<String> = body["errors"].as_object().into_iter().flatten().filter_map(|(_, e)| Some(kit::show(e.get(0)?))).take(4).collect();
    let reason = if errors.is_empty() { kit::show(&body["message"]) } else { errors.join(" ") };
    if reason.is_empty() { "Firefly III refused these values".into() } else { ui::clean_line(&format!("Firefly III says: {reason}"), 500) }
}

async fn call(prefs: &Value, path: &str, send: Option<Value>) -> Result<Value, Fault> {
    let (server, token) = access(prefs)?;
    let url = format!("{server}/api/v1/{path}");
    let change = send.is_some();
    let request = match send {
        Some(body) => web::Request::post(url, body),
        None => web::Request::get(url),
    };
    let answer = request.allow_http().bearer(token).header("Accept", "application/vnd.api+json").timeout(20).send().await;
    let reply = match answer {
        Err(error) if change && error.starts_with("The ") => return Err(NO_ANSWER.into()),
        other => other?,
    };
    match reply.status {
        301 | 302 | 303 | 307 | 308 => {
            return Err(Fault::setup("The server sent a redirect instead of data. Check the address, with https and without /login, and the token.", None));
        }
        401 | 403 => return Err(Fault::setup("Firefly III does not accept this token. Check it in the extension settings.", Some(HELP))),
        404 => return Err(Fault::setup("Firefly III was not found at this address, or the item is gone. Check the address in the settings.", None)),
        400 | 422 => return Err(refusal(&reply.json().unwrap_or_default()).replace(token, "***").into()),
        500..=599 if change => return Err(format!("Firefly III had a problem (HTTP {}). Look there before you try again.", reply.status).into()),
        _ => {}
    }
    let body = reply.success()?.json().map_err(|_| Fault::setup("The answer is not from the Firefly III API. Check the address in the settings.", None))?;
    Ok(body)
}

fn rows(body: &Value) -> Result<&[Value], Fault> {
    body["data"].as_array().map(Vec::as_slice).ok_or_else(|| "Firefly III sent an answer this version does not understand".into())
}

fn has_more(body: &Value) -> bool {
    let page = |key: &str| body["meta"]["pagination"][key].as_u64().unwrap_or(1);
    page("current_page") < page("total_pages")
}

fn account(raw: &Value) -> Option<Value> {
    let (id, a) = (kit::show(&raw["id"]), &raw["attributes"]);
    let show = |key: &str| kit::show(&a[key]);
    (!id.is_empty()).then(|| {
        json!({"id": id, "name": show("name"), "type": show("type"), "role": show("account_role"), "number": show("account_number"),
            "iban": show("iban"), "symbol": show("currency_symbol"), "balance": show("current_balance"),
            "places": a["currency_decimal_places"].as_u64().unwrap_or(2), "active": a["active"] != false})
    })
}

/// All accounts, and whether there are more than fit.
async fn accounts(prefs: &Value) -> Result<(Vec<Value>, bool), Fault> {
    let mut all = vec![];
    for page in 1..=ACCOUNT_PAGES {
        let body = call(prefs, &format!("accounts?page={page}"), None).await?;
        all.extend(rows(&body)?.iter().filter_map(account));
        if !has_more(&body) {
            return Ok((all, false));
        }
    }
    Ok((all, true))
}

fn money(symbol: &str, amount: &str, places: u64) -> String {
    let Some(value) = num(&json!(amount)) else { return amount.into() };
    let number = kit::grouped(value, places.min(12) as usize);
    match number.strip_prefix('-') {
        Some(rest) => format!("-{symbol}{rest}"),
        None => format!("{symbol}{number}"),
    }
}

/// One row for each part of a transaction, seen from `account`.
fn splits(raw: &Value, account: &str) -> Vec<Value> {
    let id = kit::show(&raw["id"]);
    let parts = kit::array(&raw["attributes"]["transactions"]);
    let row = |(index, t): (usize, &Value)| {
        let leaves = kit::show(&t["source_id"]) == account;
        let amount = money(&kit::show(&t["currency_symbol"]), kit::show(&t["amount"]).trim_start_matches('-'), t["currency_decimal_places"].as_u64().unwrap_or(2));
        let other = kit::show(&t[if leaves { "destination_name" } else { "source_name" }]);
        json!({"id": id, "key": format!("{id}-{index}"), "type": kit::show(&t["type"]), "title": kit::show(&t["description"]), "date": kit::show(&t["date"]),
            "amount": format!("{}{amount}", if leaves { "-" } else { "+" }), "other": other, "category": kit::show(&t["category_name"])})
    };
    parts.iter().enumerate().map(row).collect()
}

/// A date as typed or as the date field sends it.
fn day(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(raw) {
        return Some(time.with_timezone(&Local).date_naive().to_string());
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().map(|d| d.to_string())
}

fn transaction(values: &Value) -> Result<Value, Fault> {
    let get = |key: &str| text(values, key).trim();
    let kind = TYPES.iter().find(|(key, _)| *key == get("type")).ok_or("Choose a type")?.0;
    let description = ui::clean_line(get("description"), 1000);
    if description.is_empty() {
        return Err("Enter a description".into());
    }
    let amount = kit::amount(get("amount")).ok_or("Enter an amount above zero, for example 12.50.")?;
    let date = day(get("date")).ok_or("Enter the date as year-month-day, for example 2026-12-24.")?;
    let (source, destination) = (get("source_id"), get("destination_id"));
    if source.is_empty() || destination.is_empty() {
        return Err("Choose the source and the destination".into());
    }
    if source == destination {
        return Err("Source and destination must be different accounts".into());
    }
    let part = json!({"type": kind, "date": date, "amount": amount, "description": description, "source_id": source, "destination_id": destination});
    Ok(json!({"transactions": [part]}))
}

fn new_account(values: &Value, kind: &str) -> Result<Value, Fault> {
    let get = |key: &str| text(values, key).trim();
    let name = ui::clean_line(get("name"), 1000);
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let mut body = json!({"name": name, "type": kind});
    let notes = ui::bounded(get("notes"), 30_000);
    if !notes.is_empty() {
        body["notes"] = json!(notes);
    }
    if kind == "asset" {
        body["account_role"] = json!(kit::first([get("account_role").into(), ROLES[0].0.into()]));
    }
    if kind == "liabilities" {
        for (key, options) in [("liability_type", &DEBTS[..]), ("liability_direction", &DIRECTIONS[..]), ("interest_period", &INTERVALS[..])] {
            body[key] = json!(kit::first([get(key).into(), options[0].0.into()]));
        }
        let interest = get("interest").trim_end_matches('%').trim();
        let none = num(&json!(interest)) == Some(0.0) || interest.is_empty();
        let interest = if none { "0".into() } else { kit::amount(interest).ok_or("Enter the interest in percent, for example 3.5, or 0.")? };
        body["interest"] = json!(interest);
    }
    Ok(body)
}

impl Firefly {
    fn accounts(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let found: Vec<&Value> = kit::array(&screen["accounts"])
            .iter()
            .filter(|a| kit::matches(query, &[text(a, "name"), text(a, "type"), text(a, "iban"), text(a, "number")]))
            .collect();
        let create = view.action("Create Account", "push", json!({"kind": "account-form", "type": "asset"}));
        let refresh = kit::refresh(view);
        let limit = kit::limit(screen);
        let props = kit::own_search("Search accounts by name, type or number", found.len() > limit);
        if found.is_empty() {
            let empty = ui::empty("List.EmptyView", "No accounts found", "Try other words or create an account.", &[create, refresh]);
            return ("Accounts".into(), kit::list(vec![empty], props));
        }
        let server = server(pref(prefs, "firefly_url")).unwrap_or_default();
        let mut items = vec![];
        for account in found.into_iter().take(limit) {
            let (id, name, kind) = (text(account, "id"), text(account, "name"), text(account, "type"));
            let mut actions = vec![
                view.action("Show Transactions", "push", json!({"kind": "transactions", "local": true, "account": id, "name": name})),
                create.clone(),
                view.action("Create Transaction", "push", json!({"kind": "transaction-form", "pushed": true, "source": id})),
                view.action("Open in Firefly III", "open", format!("{server}/accounts/show/{id}")),
            ];
            for (title, key) in [("Copy IBAN", "iban"), ("Copy Account Number", "number")] {
                if !text(account, key).is_empty() {
                    actions.push(kit::copy(view, title, text(account, key), "Copied"));
                }
            }
            actions.push(refresh.clone());
            let balance = money(text(account, "symbol"), text(account, "balance"), account["places"].as_u64().unwrap_or(2));
            let inactive = if account["active"] == true { "" } else { "Inactive" };
            let notes = [inactive, text(account, "number"), text(account, "iban"), &balance].map(str::to_owned).to_vec();
            let subtitle = match title_of(&ROLES, text(account, "role")) {
                "" => kit::first([title_of(&ACCOUNT_TYPES, kind).into(), kind.into()]),
                role => role.into(),
            };
            let icon = json!(match kind {
                "asset" => "\u{1f3e6}",
                "expense" => "\u{1f6d2}",
                "revenue" => "\u{1f4e5}",
                "cash" => "\u{1f4b5}",
                _ => "\u{1f9fe}",
            });
            items.push(Row { id, title: name, subtitle: &subtitle, icon, notes, actions, ..Row::default() }.build());
        }
        let title = if screen["cut"] == true { "The first 500 accounts" } else { "Accounts" };
        ("Accounts".into(), kit::list(vec![ui::section(title, items)], props))
    }

    fn transactions(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let (query, name) = (text(screen, "query"), text(screen, "name"));
        let found: Vec<&Value> = kit::array(&screen["rows"])
            .iter()
            .filter(|t| kit::matches(query, &[text(t, "title"), text(t, "other"), text(t, "category"), text(t, "amount")]))
            .collect();
        let limit = kit::limit(screen);
        let more = found.len() > limit || screen["more"] == true;
        let mut common = vec![view.action("Create Transaction", "push", json!({"kind": "transaction-form", "pushed": true, "source": screen["account"]}))];
        if more {
            common.push(view.action("Load More", "more", Value::Null));
        }
        common.push(kit::refresh(view));
        let props = kit::own_search("Search the loaded transactions", more);
        if found.is_empty() {
            let empty = ui::empty("List.EmptyView", "No transactions", "Nothing matches in what is loaded.", &common);
            return (name.into(), kit::list(vec![empty], props));
        }
        let server = server(pref(prefs, "firefly_url")).unwrap_or_default();
        let mut items = vec![];
        for part in found.into_iter().take(limit) {
            let mut actions = common.clone();
            actions.insert(1, view.action("Open in Firefly III", "open", format!("{server}/transactions/show/{}", text(part, "id"))));
            let icon = json!(match text(part, "type") {
                "withdrawal" => "\u{1f534}",
                "deposit" => "\u{1f7e2}",
                "transfer" => "\u{1f535}",
                _ => "\u{26aa}",
            });
            let notes = [text(part, "category"), &kit::day(text(part, "date")), text(part, "amount")].map(str::to_owned).to_vec();
            items.push(Row { id: text(part, "key"), title: text(part, "title"), subtitle: text(part, "other"), icon, notes, actions, ..Row::default() }.build());
        }
        (name.into(), kit::list(vec![ui::section("Transactions", items)], props))
    }

    fn transaction_form(screen: &Value, view: &mut View) -> (String, Value) {
        let accounts = kit::array(&screen["accounts"]);
        let options: Vec<_> = accounts.iter().map(|a| (text(a, "id").to_owned(), format!("{} ({})", text(a, "name"), text(a, "type")))).collect();
        let pick = |kind: &str| accounts.iter().find(|a| a["type"] == kind).or(accounts.first()).map_or("", |a| text(a, "id"));
        let source = match text(screen, "source") {
            "" => pick("asset"),
            source => source,
        };
        let fields = vec![
            kit::select("type", "Type", "withdrawal", &owned(&TYPES)),
            kit::select("source_id", "Source", source, &options),
            kit::select("destination_id", "Destination", pick("expense"), &options),
            kit::field("TextField", "description", "Description", json!(""), json!({"placeholder": "Groceries", "required": true})),
            kit::field("DatePicker", "date", "Date", json!(Local::now().format("%Y-%m-%d").to_string()), json!({"placeholder": "2026-12-24", "required": true})),
            kit::field("TextField", "amount", "Amount", json!(""), json!({"placeholder": "12.50", "required": true})),
        ];
        let submit = view.submit("Create", "create-transaction", Value::Null);
        ("Create Transaction".into(), kit::form(fields, vec![submit]))
    }

    fn account_form(screen: &Value, view: &mut View) -> (String, Value) {
        let kind = text(screen, "type");
        let mut types = kit::select("type", "Type", kind, &owned(&ACCOUNT_TYPES));
        types["props"]["actionId"] = json!(view.callback("type", Value::Null));
        let mut fields = vec![kit::field("TextField", "name", "Name", json!(""), json!({"placeholder": "Checking account", "required": true})), types];
        if kind == "asset" {
            fields.push(kit::select("account_role", "Role", ROLES[0].0, &owned(&ROLES)));
        }
        if kind == "liabilities" {
            fields.push(kit::select("liability_type", "Kind", DEBTS[0].0, &owned(&DEBTS)));
            fields.push(kit::select("liability_direction", "Direction", DIRECTIONS[0].0, &owned(&DIRECTIONS)));
            fields.push(kit::field("TextField", "interest", "Interest, %", json!("0"), json!({"placeholder": "3.5"})));
            fields.push(kit::select("interest_period", "Interest Is", INTERVALS[0].0, &owned(&INTERVALS)));
        }
        fields.push(kit::field("TextArea", "notes", "Notes", json!(""), json!({"placeholder": "Notes, Markdown allowed"})));
        let submit = view.submit("Create", "create-account", Value::Null);
        ("Create Account".into(), kit::form(fields, vec![submit]))
    }

    fn created(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let server = server(pref(prefs, "firefly_url")).unwrap_or_default();
        let actions = vec![
            view.action("Create Another", "again", Value::Null),
            view.action("Open in Firefly III", "open", format!("{server}/transactions/show/{}", text(screen, "id"))),
        ];
        let markdown = format!("# Transaction Created\n\n{}\n", ui::escape_markdown(text(screen, "title")));
        ("Transaction Created".into(), kit::detail(&markdown, &[], actions))
    }
}

impl App for Firefly {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "create-transaction" => json!({"kind": "transaction-form"}),
            _ => json!({"kind": "accounts", "local": true}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "accounts" => {
                let (all, cut) = accounts(prefs).await?;
                screen["accounts"] = json!(all);
                screen["cut"] = json!(cut);
            }
            "transaction-form" => {
                let (all, _) = accounts(prefs).await?;
                if all.is_empty() {
                    return Err("There are no accounts yet. Create one with the command Search Accounts.".into());
                }
                screen["accounts"] = json!(all);
            }
            "transactions" => {
                let next = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(0) + 1 } else { 1 };
                let id = text(screen, "account").to_owned();
                let body = call(prefs, &format!("accounts/{id}/transactions?page={next}"), None).await?;
                let mut all = if next == 1 { vec![] } else { kit::array(&screen["rows"]).to_vec() };
                for part in rows(&body)?.iter().flat_map(|raw| splits(raw, &id)) {
                    // A new transaction shifts the pages.
                    if !all.iter().any(|t| t["key"] == part["key"]) {
                        all.push(part);
                    }
                }
                screen["rows"] = json!(all);
                screen["page"] = json!(next);
                screen["more"] = json!(has_more(&body));
            }
            // Nothing to fetch, but better to know about missing settings before typing.
            "account-form" => {
                access(prefs)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "transactions" => Self::transactions(screen, prefs, view),
            "transaction-form" => Self::transaction_form(screen, view),
            "account-form" => Self::account_form(screen, view),
            "created" => Self::created(screen, prefs, view),
            _ => Self::accounts(screen, prefs, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        match act.verb {
            "type" => {
                let chosen = text(act.values, "value");
                screen["type"] = json!(ACCOUNT_TYPES.iter().find(|(key, _)| *key == chosen).unwrap_or(&ACCOUNT_TYPES[0]).0);
                Ok(After::Redraw)
            }
            "create-transaction" => {
                let body = transaction(act.values)?;
                let part = &body["transactions"][0];
                let title = format!("{}: {}", text(part, "description"), text(part, "amount"));
                let reply = call(act.prefs, "transactions", Some(body)).await?;
                if screen["pushed"] == true {
                    return Ok(After::Done(Some("Transaction created".into())));
                }
                Ok(After::Replace(json!({"kind": "created", "id": kit::show(&reply["data"]["id"]), "title": title})))
            }
            "create-account" => {
                let body = new_account(act.values, text(screen, "type"))?;
                let name = text(&body, "name").to_owned();
                call(act.prefs, "accounts", Some(body)).await?;
                Ok(After::Done(Some(format!("Created {name}"))))
            }
            "again" => Ok(After::Replace(json!({"kind": "transaction-form"}))),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Firefly, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_address_is_cleaned() {
        for (raw, expected) in [
            (" https://demo.firefly-iii.org/ ", "https://demo.firefly-iii.org"),
            ("http://10.0.0.5:8080/money/?a=b#c", "http://10.0.0.5:8080/money"),
        ] {
            assert_eq!(server(raw).as_deref(), Some(expected));
        }
        for bad in ["", "firefly.example.com", "ftp://x", "https://user:pass@x.org", "https://"] {
            assert_eq!(server(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_transaction_is_checked_before_it_is_sent() {
        let good = json!({"type": "deposit", "description": " Обед 🍲 ", "amount": "0,50", "date": "2026-12-24", "source_id": "1", "destination_id": "2"});
        let part = &transaction(&good).unwrap()["transactions"][0];
        assert_eq!((text(part, "amount"), text(part, "description"), text(part, "date")), ("0.50", "Обед 🍲", "2026-12-24"));
        for (key, bad) in [("type", "gift"), ("description", " "), ("amount", "0"), ("amount", "-5"), ("date", "24.12.2026"), ("source_id", ""), ("destination_id", "1")] {
            let mut values = good.clone();
            values[key] = json!(bad);
            assert!(transaction(&values).is_err(), "{key}={bad}");
        }
    }

    #[test]
    fn each_account_type_gets_what_it_needs() {
        let asset = new_account(&json!({"name": "A"}), "asset").unwrap();
        assert_eq!(asset, json!({"name": "A", "type": "asset", "account_role": "defaultAsset"}));
        let debt = new_account(&json!({"name": "D", "interest": "3,5 %", "liability_direction": "credit"}), "liabilities").unwrap();
        assert_eq!((text(&debt, "interest"), text(&debt, "liability_direction"), text(&debt, "liability_type")), ("3.5", "credit", "loan"));
        assert_eq!(new_account(&json!({"name": "D"}), "liabilities").unwrap()["interest"], "0");
        assert!(new_account(&json!({"name": " "}), "cash").is_err() && new_account(&json!({"name": "D", "interest": "x"}), "liabilities").is_err());
    }

    #[test]
    fn amounts_are_seen_from_the_account() {
        let raw = json!({"id": "9", "attributes": {"transactions": [
            {"amount": "12.500000", "currency_symbol": "€", "currency_decimal_places": 2, "source_id": "1", "destination_name": "Shop"},
            {"amount": "1000", "currency_symbol": "¥", "currency_decimal_places": 0, "source_id": "2", "source_name": "Job"}]}});
        let parts = splits(&raw, "1");
        assert_eq!((text(&parts[0], "amount"), text(&parts[0], "other")), ("-€12.50", "Shop"));
        assert_eq!((text(&parts[1], "amount"), text(&parts[1], "key")), ("+¥1,000", "9-1"));
        assert_eq!((money("$", "-3", 2), money("$", "n/a", 2)), ("-$3.00".into(), "n/a".into()));
    }

    #[test]
    fn refusals_are_readable() {
        let body = json!({"message": "The given data was invalid.", "errors": {"transactions.0.amount": ["Too much."], "x": []}});
        assert_eq!(refusal(&body), "Firefly III says: Too much.");
        assert_eq!(refusal(&Value::Null), "Firefly III refused these values");
    }
}
