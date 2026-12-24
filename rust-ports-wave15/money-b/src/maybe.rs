//! Maybe: accounts and transactions of a self-hosted Maybe server.
use crate::kit::{self, ACT, MORE, RUN};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const PAGE: u64 = 25;
const MOST_ROWS: usize = 1000;
const FIELDS: [&str; 6] = ["description", "account", "amount", "currency", "date", "notes"];
/// The usual ones first; an empty code means the account's own currency.
const CURRENCIES: [&str; 40] = [
    "USD", "EUR", "GBP", "AUD", "CAD", "JPY", "AED", "ARS", "BRL", "CHF", "CLP", "CNY", "COP", "CZK", "DKK", "EGP",
    "HKD", "HUF", "IDR", "ILS", "INR", "KRW", "KZT", "MXN", "MYR", "NOK", "NZD", "PHP", "PLN", "RON", "RUB", "SAR",
    "SEK", "SGD", "THB", "TRY", "TWD", "UAH", "VND", "ZAR",
];

struct Server<'a> {
    base: String,
    key: &'a str,
}

impl<'a> Server<'a> {
    fn from(payload: &'a Value) -> Option<Self> {
        let (raw, key) = (kit::preference(payload, "maybe_url"), kit::preference(payload, "api_key"));
        let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
        let link = web::safe_link(&full).filter(|_| !raw.is_empty() && !key.is_empty())?;
        let base = link.split(['?', '#']).next()?.trim_end_matches('/').to_owned();
        Some(Self { base, key })
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let mut request = web::Request::new(method, format!("{}/api/v1/{path}", self.base))
            .header("X-Api-Key", self.key)
            .allow_http();
        if let Some(body) = body {
            request = request.body(web::Body::Json(body));
        }
        let reply = request.send().await?;
        if reply.ok() {
            // Deleting may answer with nothing at all.
            return if reply.body.is_empty() { Ok(Value::Null) } else { reply.json() };
        }
        let said = reply.json().map(|body| explanation(&body)).unwrap_or_default();
        match reply.status {
            400 | 409 | 422 if !said.is_empty() => Err(format!("Maybe refused this: {said}")),
            _ => Err(reply.success().err().unwrap_or_default()),
        }
    }
}

fn explanation(body: &Value) -> String {
    let text = body["errors"][0].as_str().or_else(|| body["message"].as_str()).or_else(|| body["error"].as_str());
    ui::clean_line(text.unwrap_or_default(), 300)
}

fn is_date(text: &str) -> bool {
    text.len() == 10 && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

fn is_amount(text: &str) -> bool {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |part: &str| (1..=15).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && digits(fraction) && text.bytes().any(|b| matches!(b, b'1'..=b'9'))
}

/// Loads one page and says whether more follow. `page` 1 replaces the rows.
async fn load(state: &mut Value, server: &Server<'_>, kind: &str, page: u64) -> Result<(), String> {
    let account = ui::text(state, "account");
    let only = if account.is_empty() || kind == "accounts" {
        String::new()
    } else {
        format!("&account_id={}", sdk::encode_component(account))
    };
    let reply = server.call(Method::GET, &format!("{kind}?page={page}&per_page={PAGE}{only}"), None).await?;
    let fresh = reply[kind].as_array().ok_or("Maybe has changed its answer format")?;
    let mut rows = if page == 1 { vec![] } else { kit::list(&state["rows"]).to_vec() };
    for row in fresh.iter().filter(|row| !identifier(row).is_empty()) {
        // A new transaction moves the pages, so a row can come twice.
        if !rows.iter().any(|known| known["id"] == row["id"]) {
            rows.push(row.clone());
        }
    }
    rows.truncate(MOST_ROWS);
    let pages = reply["pagination"]["total_pages"].as_u64().unwrap_or(1);
    state["more"] = json!(page < pages && !fresh.is_empty() && rows.len() < MOST_ROWS);
    state["page"] = json!(page);
    state["rows"] = json!(rows);
    Ok(())
}

/// Ids go into addresses, so only plain ones are used.
fn identifier(row: &Value) -> &str {
    let id = ui::text(row, "id");
    let plain = id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if plain { id } else { "" }
}

fn list_root(state: &Value, placeholder: &str, sections: Vec<Value>) -> Value {
    let paging = json!({"hasMore": state["more"] == true, "pageSize": PAGE});
    ui::node("List", json!({"searchBarPlaceholder": placeholder, "pagination": paging}), sections)
}

/// Rows under headings, in the order in which the headings first appear.
fn grouped(rows: Vec<(String, Value)>) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for (heading, row) in rows {
        match groups.iter_mut().find(|(known, _)| *known == heading) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((heading, vec![row])),
        }
    }
    groups.into_iter().map(|(heading, rows)| ui::section(&heading, rows)).collect()
}

fn line(row: &Value, key: &str) -> String {
    ui::clean_line(ui::text(row, key), 300)
}

fn accounts_view(state: &mut Value, server: &Server<'_>) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<(String, Value)> = kit::list(&state["rows"])
        .iter()
        .map(|row| {
            let id = identifier(row);
            let open = view.action("Open in Browser", "open", format!("{}/accounts/{id}", server.base));
            let copy = view.action("Copy Balance", "copy", line(row, "balance"));
            let item = ui::list_item(
                id,
                &line(row, "name"),
                &kit::readable(ui::text(row, "classification")),
                Some(&line(row, "balance")),
                vec![open, copy, refresh.clone()],
            );
            (kit::readable(ui::text(row, "account_type")), item)
        })
        .collect();
    let sections = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No accounts", "Add an account in Maybe first", &[refresh])]
    } else {
        grouped(rows)
    };
    let root = list_root(state, "Search accounts", sections);
    kit::finish(view, state, "Search Accounts", root)
}

fn transaction_row(view: &mut View, server: &Server<'_>, row: &Value, shared: &[String]) -> Value {
    let id = identifier(row);
    let (name, amount) = (line(row, "name"), line(row, "amount"));
    let mut actions = vec![view.action("Open in Browser", "open", format!("{}/transactions/{id}", server.base))];
    actions.extend_from_slice(shared);
    actions.push(view.action("Delete Transaction", "delete", json!({"id": id, "name": name, "amount": amount})));
    let subtitle = [line(&row["account"], "name"), line(row, "notes")]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut item = ui::list_item(id, &name, &subtitle, None, actions);
    let category = line(&row["category"], "name");
    let texts = [category, amount].into_iter().filter(|text| !text.is_empty());
    item["props"]["accessories"] = texts.map(|text| json!({"text": text})).collect();
    item
}

fn transactions_view(state: &mut Value, server: &Server<'_>) -> Value {
    state["screen"] = json!("list");
    let mut view = View::default();
    let shared = [
        view.action("New Transaction", "new", Value::Null),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut data = kit::list(&state["rows"]).to_vec();
    data.sort_by(|a, b| ui::text(b, "date").cmp(ui::text(a, "date")));
    let rows: Vec<(String, Value)> =
        data.iter().map(|row| (line(row, "date"), transaction_row(&mut view, server, row, &shared))).collect();
    let sections = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No transactions", "Add one here or choose another account", &shared)]
    } else {
        grouped(rows)
    };
    let mut root = list_root(state, "Search transactions", sections);
    let names: Vec<(String, String)> = kit::list(&state["accounts"])
        .iter()
        .map(|account| (identifier(account).to_owned(), line(account, "name")))
        .collect();
    let options = std::iter::once(("", "All Accounts")).chain(names.iter().map(|(id, name)| (id.as_str(), name.as_str())));
    root["props"]["searchBarAccessory"] = view.dropdown("Account", ui::text(state, "account"), "account", options);
    kit::finish(view, state, "Search Transactions", root)
}

fn form(state: &mut Value, errors: &Value) -> Value {
    state["screen"] = json!("form");
    let values = state["draft"].clone();
    let mut view = View::default();
    let field = |kind: &str, id: &str, title: &str, hint: &str, options: Vec<Value>| {
        let props = json!({"id": id, "title": title, "placeholder": hint, "value": ui::text(&values, id)});
        ui::node(kind, kit::with_error(props, errors[id].as_str()), options)
    };
    let accounts =
        kit::list(&state["accounts"]).iter().map(|row| kit::option(identifier(row), &line(row, "name"))).collect();
    let currencies = std::iter::once(kit::option("", "Account currency"))
        .chain(CURRENCIES.iter().map(|code| kit::option(code, code)))
        .collect();
    let text = "Form.TextField";
    let fields = vec![
        field(text, "description", "Description", "Groceries", vec![]),
        field("Form.Dropdown", "account", "Account", "", accounts),
        field(text, "amount", "Amount", "12.50", vec![]),
        field("Form.Dropdown", "currency", "Currency", "", currencies),
        field(text, "date", "Date", "2026-01-31", vec![]),
        field("Form.TextArea", "notes", "Notes", "Optional", vec![]),
    ];
    let submit = view.submit("Create Transaction", "create", Value::Null);
    let back = view.callback("back", Value::Null);
    let props = json!({"navigationTitle": "New Transaction", "actionIds": [submit], "backActionId": back});
    kit::finish(view, state, "New Transaction", ui::node("Form", props, fields))
}

fn problems(draft: &Value) -> Value {
    let mut errors = json!({});
    if ui::text(draft, "description").is_empty() {
        errors["description"] = json!("Describe the transaction");
    }
    if ui::text(draft, "account").is_empty() {
        errors["account"] = json!("Choose an account");
    }
    if !is_amount(ui::text(draft, "amount")) {
        errors["amount"] = json!("Use digits and one point, such as 12.50");
    }
    if !is_date(ui::text(draft, "date")) {
        errors["date"] = json!("Use year, month and day, such as 2026-01-31");
    }
    errors
}

async fn create(state: &mut Value, server: &Server<'_>, payload: &Value) -> CoreResult {
    for id in FIELDS {
        state["draft"][id] = json!(ui::bounded(kit::field(payload, id).trim(), 4000));
    }
    let draft = state["draft"].clone();
    let errors = problems(&draft);
    if errors != json!({}) {
        return Ok(form(state, &errors));
    }
    let mut transaction = json!({
        "description": draft["description"],
        "account_id": draft["account"],
        "amount": draft["amount"],
        "date": draft["date"],
    });
    for (field, name) in [("currency", "currency"), ("notes", "notes")] {
        if draft[field] != "" {
            transaction[name] = draft[field].clone();
        }
    }
    if let Err(reason) = server.call(Method::POST, "transactions", Some(json!({"transaction": transaction}))).await {
        return Ok(kit::noticed(form(state, &json!({})), &reason, false));
    }
    state["draft"] = json!({});
    // The transaction exists now. A list that does not reload must not look like a failure.
    let _ = load(state, server, "transactions", 1).await;
    Ok(kit::noticed(transactions_view(state, server), "Transaction created", true))
}

async fn delete(ctx: &ExtensionContext, state: &mut Value, server: &Server<'_>, data: &Value) -> CoreResult {
    let message = format!("{} ({}) will be deleted from Maybe for good.", ui::text(data, "name"), ui::text(data, "amount"));
    if !kit::confirm(ctx, &message, "Delete Transaction").await? {
        return Ok(sdk::unchanged());
    }
    server.call(Method::DELETE, &format!("transactions/{}", identifier(data)), None).await?;
    let mut rows = kit::list(&state["rows"]).to_vec();
    rows.retain(|row| row["id"] != data["id"]);
    state["rows"] = json!(rows);
    Ok(kit::noticed(transactions_view(state, server), "Transaction deleted", true))
}

async fn reload(state: &mut Value, server: &Server<'_>, command: &str) -> Value {
    if command == "search-accounts" {
        return match load(state, server, "accounts", 1).await {
            Ok(()) => accounts_view(state, server),
            Err(reason) => kit::trouble(state, "Search Accounts", "Could not load your accounts", &reason, kit::Also::Settings),
        };
    }
    if kit::list(&state["accounts"]).is_empty() {
        // Only the filter and the form need the accounts; the list works without them.
        if let Ok(reply) = server.call(Method::GET, "accounts?page=1&per_page=100", None).await {
            let accounts = kit::list(&reply["accounts"]).iter().filter(|row| !identifier(row).is_empty());
            let short = accounts.map(|row| json!({"id": row["id"], "name": row["name"]})).collect::<Vec<_>>();
            state["accounts"] = json!(short);
        }
    }
    match load(state, server, "transactions", 1).await {
        Ok(()) => transactions_view(state, server),
        Err(reason) => {
            kit::trouble(state, "Search Transactions", "Could not load your transactions", &reason, kit::Also::Settings)
        }
    }
}

async fn act(
    ctx: &ExtensionContext,
    command: &str,
    payload: &Value,
    state: &mut Value,
    server: &Server<'_>,
) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Balance copied").await,
        "refresh" => Ok(reload(state, server, command).await),
        "account" => {
            state["account"] = json!(ui::bounded(kit::field(payload, "value"), 100));
            Ok(reload(state, server, command).await)
        }
        "new" if kit::list(&state["accounts"]).is_empty() => {
            Err("Maybe did not send any accounts. Refresh the list and try again.".into())
        }
        "new" => {
            let chosen = ui::text(state, "account");
            let first = ui::text(&state["accounts"][0], "id");
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            state["draft"] = json!({"account": if chosen.is_empty() { first } else { chosen }, "date": today});
            Ok(form(state, &json!({})))
        }
        "create" => create(state, server, payload).await,
        "delete" => delete(ctx, state, server, &data).await,
        _ if command == "search-accounts" => Ok(accounts_view(state, server)),
        "back" => Ok(transactions_view(state, server)),
        _ if state["screen"] == "form" => Ok(form(state, &json!({}))),
        _ => Ok(transactions_view(state, server)),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if op == RUN {
        *state = json!({"rows": [], "accounts": [], "account": "", "draft": {}});
    }
    if op == ACT && ui::route(state, payload).is_some_and(|(verb, _)| verb == "settings") {
        return kit::open_settings(ctx).await;
    }
    let Some(server) = Server::from(payload) else {
        let how = "Enter the address of your Maybe server and an API key in the extension settings";
        return Ok(kit::setup(state, "Maybe", "Connect Maybe", how));
    };
    match op {
        RUN => Ok(reload(state, &server, command).await),
        ACT => act(ctx, command, payload, state, &server).await,
        MORE if state["more"] == true => {
            let page = state["page"].as_u64().unwrap_or(1).saturating_add(1);
            let accounts = command == "search-accounts";
            load(state, &server, if accounts { "accounts" } else { "transactions" }, page).await?;
            Ok(if accounts { accounts_view(state, &server) } else { transactions_view(state, &server) })
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addresses_are_completed() {
        let base = |url: &str, key: &str| {
            let payload = json!({"preferences": {"maybe_url": url, "api_key": key}});
            Server::from(&payload).map(|server| server.base)
        };
        assert_eq!(base("maybe.example.com/", "k").as_deref(), Some("https://maybe.example.com"));
        assert_eq!(base("http://10.0.0.2:3000/x/?a=1", "k").as_deref(), Some("http://10.0.0.2:3000/x"));
        for (url, key) in [("", "k"), ("maybe.example.com", " "), ("ftp://a", "k"), ("https://u:p@a.b", "k")] {
            assert_eq!(base(url, key), None, "{url}");
        }
    }

    #[test]
    fn amounts_and_dates_are_checked() {
        for good in ["1", "12.50", "0.01", "999999999999999"] {
            assert!(is_amount(good), "{good}");
        }
        for bad in ["", "0", "0.00", "-1", "1,5", "1.", ".5", "1.2.3", "1e5", "٣", "9999999999999999"] {
            assert!(!is_amount(bad), "{bad}");
        }
        assert!(is_date("2028-02-29"));
        for bad in ["2027-02-29", "2026-1-1", "", "31.01.2026", "2026-01-31T00:00"] {
            assert!(!is_date(bad), "{bad}");
        }
    }

    #[test]
    fn ids_cannot_leave_their_place() {
        assert_eq!(identifier(&json!({"id": "a1-b_2"})), "a1-b_2");
        for bad in [json!({"id": "../x"}), json!({"id": 5}), json!({"id": "a?b"}), json!(null)] {
            assert_eq!(identifier(&bad), "");
        }
    }

    #[test]
    fn explanations_come_from_any_shape() {
        assert_eq!(explanation(&json!({"errors": ["No date"]})), "No date");
        assert_eq!(explanation(&json!({"error": "x", "message": "Bad\namount"})), "Bad amount");
        assert_eq!(explanation(&json!([1])), "");
    }
}
