//! The form that creates, changes or schedules a transaction.
use super::{api::{self, Ynab}, payments};
use crate::{
    kit::{self, text, After, Fault, Page, View},
    money::{self, Style},
};
use chrono::{Days, NaiveDate};
use reqwest::Method;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const FREQUENCIES: [(&str, &str); 5] = [("never", "Never"), ("daily", "Daily"), ("weekly", "Weekly"), ("monthly", "Monthly"), ("yearly", "Yearly")];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Create,
    Edit,
    Schedule,
}

fn mode(screen: &Value) -> Mode {
    match text(screen, "mode") {
        "edit" => Mode::Edit,
        "schedule" => Mode::Schedule,
        _ => Mode::Create,
    }
}

/// Categories by a readable name that is unique: the app shows the values of a tag field.
fn categories(groups: &[Value]) -> Vec<Value> {
    let mut all: Vec<(String, String, String)> = vec![];
    for group in groups.iter().filter(|group| group["hidden"] != true && group["deleted"] != true) {
        // YNAB ignores the categories of credit card payments.
        if text(group, "name") == "Credit Card Payments" {
            continue;
        }
        for category in kit::array(&group["categories"]).iter().filter(|category| category["hidden"] != true && category["deleted"] != true) {
            all.push((kit::id(&category["id"]), label(category), ui::clean_line(text(group, "name"), 200)));
        }
    }
    let mut named: Vec<Value> = vec![];
    for (id, name, group) in &all {
        let twice = all.iter().filter(|(_, other, _)| other == name).count() > 1;
        let mut shown = if twice { format!("{name} ({group})") } else { name.clone() };
        while named.iter().any(|known| known[1] == shown.as_str()) {
            shown.push('\'');
        }
        named.push(json!([id, shown]));
    }
    named
}

/// A name without the comma that separates the values of a tag field.
fn label(category: &Value) -> String {
    ui::clean_line(&text(category, "name").replace(',', " "), 200)
}

/// The names a tag field holds.
fn names(value: &Value) -> Vec<String> {
    match value {
        Value::Array(names) => names.iter().filter_map(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned).collect(),
        Value::String(names) => names.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect(),
        _ => vec![],
    }
}

fn find<'a>(options: &'a Value, column: usize, value: &str) -> Option<&'a Value> {
    kit::array(options).iter().find(|option| !value.is_empty() && option[column] == value)
}

/// Fetches the choices and starts the form afresh.
pub async fn load(ynab: &Ynab, screen: &mut Value) -> Result<(), Fault> {
    let budget = screen["budget"].clone();
    let (accounts, payees, groups) = (api::path(&budget, "/accounts"), api::path(&budget, "/payees"), api::path(&budget, "/categories"));
    let (accounts, payees, groups) = tokio::try_join!(ynab.list(&accounts, "accounts"), ynab.list(&payees, "payees"), ynab.list(&groups, "category_groups"))?;
    let mode = mode(screen);
    let accounts: Vec<Value> = accounts
        .iter()
        .filter(|account| account["closed"] != true && (mode == Mode::Schedule || account["on_budget"] == true))
        .map(|account| json!([kit::id(&account["id"]), ui::clean_line(text(account, "name"), 200), kit::id(&account["transfer_payee_id"]), account["on_budget"] != true]))
        .collect();
    let mut payees: Vec<Value> = payees.iter().map(|payee| json!([kit::id(&payee["id"]), ui::clean_line(text(payee, "name"), 200)])).collect();
    if mode != Mode::Edit {
        // A transfer has its own field.
        payees.retain(|payee| !accounts.iter().any(|account| account[2] == payee[0]));
    }
    let mut categories = categories(&groups);
    let source = screen["source"].clone();
    let style = api::bare(&api::style(&budget));
    let values = if mode == Mode::Edit {
        for (list, id, name) in [(&mut categories, "category_id", "category_name"), (&mut payees, "payee_id", "payee_name")] {
            let known = kit::id(&source[id]);
            if !known.is_empty() && !payments::is_split(&source) && !list.iter().any(|entry| entry[0] == known.as_str()) {
                list.push(json!([known, ui::clean_line(&text(&source, name).replace(',', " "), 200)]));
            }
        }
        let category = categories.iter().find(|entry| entry[0] == source["category_id"]).map(|entry| entry[1].clone());
        json!({
            "date": text(&source, "date").get(..10), "amount": money::write(payments::milli(&source), &style),
            "payee": kit::id(&source["payee_id"]), "category": category.into_iter().collect::<Vec<_>>(),
            "memo": text(&source, "memo"), "flag": text(&source, "flag_color"),
        })
    } else {
        let day = if mode == Mode::Schedule { api::today().succ_opt() } else { Some(api::today()) };
        let preset = categories.iter().find(|entry| !text(screen, "category").is_empty() && entry[0] == screen["category"]).map(|entry| entry[1].clone());
        json!({
            "date": day.map(|day| day.to_string()), "amount": "", "transfer": false, "from": "", "payee": "", "payee_name": "",
            "account": find(&json!(accounts), 0, text(screen, "account")).map(|account| account[0].clone()).unwrap_or(json!("")),
            "category": preset.into_iter().collect::<Vec<_>>(), "memo": "", "flag": "", "cleared": false, "frequency": "never",
        })
    };
    // After a finished transaction the app still holds the old input; the new one replaces it once.
    let set: Vec<&String> = values.as_object().map(|values| values.keys().collect()).unwrap_or_default();
    kit::set(screen, "computed", json!(set));
    kit::set(screen, "values", values);
    kit::set(screen, "errors", Value::Null);
    kit::set(screen, "own", json!(false));
    kit::set(screen, "unsure", json!(false));
    kit::set(screen, "accounts", Value::Array(accounts));
    kit::set(screen, "payees", Value::Array(payees));
    kit::set(screen, "categories", Value::Array(categories));
    Ok(())
}

/// Draws fields with the values of the screen. Only values computed here are forced on the app, so
/// nothing overwrites what is being typed.
struct Fields<'a> {
    screen: &'a Value,
    nodes: Vec<Value>,
}

impl Fields<'_> {
    fn add(&mut self, kind: &str, id: &str, title: &str, mut extra: Value) {
        let value = &self.screen["values"][id];
        if names(&self.screen["computed"]).iter().any(|name| name == id) {
            extra["value"] = value.clone();
        }
        self.nodes.push(kit::field(kind, id, title, self.screen, value.clone(), extra));
    }

    fn choices(options: &Value, first: Option<&str>) -> Value {
        let first = first.map(|title| json!(["", title]));
        first.into_iter().chain(kit::array(options).iter().map(|option| json!([option[0], option[1]]))).collect()
    }
}

/// The names of the categories when they are shares of a split.
fn parts(screen: &Value) -> Vec<String> {
    if screen["values"]["transfer"] == true || mode(screen) == Mode::Schedule {
        return vec![];
    }
    let names = names(&screen["values"]["category"]);
    if names.len() > 1 { names } else { vec![] }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (mode, values, source) = (mode(screen), &screen["values"], &screen["source"]);
    let style = api::style(&screen["budget"]);
    let (title, intro) = match mode {
        Mode::Create => ("Create Transaction", "An amount above zero is income, one below zero is spending."),
        Mode::Edit => ("Edit Transaction", "An amount above zero is income, one below zero is spending. Saving also marks the transaction as reviewed."),
        Mode::Schedule => ("Schedule Transaction", "YNAB enters the transaction on the chosen day. An amount above zero is income, one below zero is spending."),
    };
    if mode == Mode::Edit && source["cleared"] == "reconciled" {
        let link = api::site(&screen["budget"], &kit::id(&source["account_id"]));
        let actions = vec![view.action("Open in YNAB", "open", link)];
        return Page::new(title, kit::detail("# Reconciled Transaction\n\nThis transaction was already reconciled with the bank, so it is not changed here.", vec![], actions));
    }
    let mut fields = Fields { screen, nodes: vec![kit::describe("", intro)] };
    let old_split = mode == Mode::Edit && payments::is_split(source);
    let amount_title = if style.symbol.is_empty() { "Amount".to_owned() } else { format!("Amount ({})", style.symbol.trim()) };
    if old_split {
        fields.nodes.push(kit::describe("Split", &format!("{} on {}. YNAB lets only its own apps change the amounts, categories and date of a split.", money::write(payments::milli(source), &style), api::long(text(source, "date")))));
    } else {
        fields.add("DatePicker", "date", "Date", json!({"type": "date", "required": true}));
        fields.add("TextField", "amount", &amount_title, json!({"placeholder": money::write(-12_500, &api::bare(&style)), "required": true, "actionId": kit::live(view, "amount")}));
    }
    if mode == Mode::Schedule {
        fields.add("Dropdown", "frequency", "Repeats", json!({"options": FREQUENCIES.map(|(value, title)| json!([value, title]))}));
    }
    let transfer = values["transfer"] == true;
    if mode != Mode::Edit {
        fields.add("Checkbox", "transfer", "", json!({"label": "This is a transfer between accounts", "value": transfer, "actionId": kit::live(view, "transfer")}));
    }
    let own = screen["own"] == true;
    if transfer {
        fields.add("Dropdown", "from", "Transfer From", json!({"options": Fields::choices(&screen["accounts"], Some("Choose…"))}));
    } else if own {
        fields.add("TextField", "payee_name", "Payee", json!({"placeholder": "Optional"}));
    } else {
        fields.add("Dropdown", "payee", "Payee", json!({"options": Fields::choices(&screen["payees"], Some("No Payee"))}));
    }
    if mode != Mode::Edit {
        fields.add("Dropdown", "account", if transfer { "Transfer To" } else { "Account" }, json!({"options": Fields::choices(&screen["accounts"], Some("Choose…"))}));
    }
    let splits = parts(screen);
    if !transfer && !old_split && !(payments::is_transfer(source) && source["category_id"].is_null()) {
        let options: Vec<Value> = kit::array(&screen["categories"]).iter().map(|category| json!([category[1], category[1]])).collect();
        fields.add("TagPicker", "category", "Category", json!({"options": options, "value": values["category"], "actionId": kit::live(view, "category")}));
        for (index, name) in splits.iter().enumerate() {
            let id = format!("split-{index}");
            let action = kit::live(view, &id);
            fields.add("TextField", &id, &format!("Share of {name}"), json!({"actionId": action}));
        }
    }
    fields.add("TextArea", "memo", "Memo", json!({"placeholder": "Optional"}));
    let flags: Vec<Value> = std::iter::once(json!(["", "No Flag"])).chain(api::FLAGS.map(|flag| json!([flag, kit::title_case(flag)]))).collect();
    fields.add("Dropdown", "flag", "Flag", json!({"options": flags}));
    if mode == Mode::Create {
        fields.add("Checkbox", "cleared", "", json!({"label": "Already cleared by the bank"}));
    }
    let submit = match mode {
        Mode::Create => "Create Transaction…",
        Mode::Edit => "Save Changes…",
        Mode::Schedule => "Schedule Transaction…",
    };
    let mut actions = vec![view.submit(submit, "submit", Value::Null)];
    if !splits.is_empty() {
        actions.push(view.action("Share Out Equally", "distribute", Value::Null));
    }
    if !transfer {
        actions.push(view.action(if own { "Choose a Known Payee" } else { "Type a New Payee" }, "own", Value::Null));
        kit::key(view, "p");
    }
    Page::new(title, kit::form(fields.nodes, actions))
}

/// Shares `amount` out among the categories of a split.
fn distribute(screen: &mut Value, style: &Style) {
    let parts = parts(screen);
    let amount = money::typed(text(&screen["values"], "amount"), style).ok();
    let shares = amount.map(|amount| money::share(amount, parts.len(), style)).unwrap_or_default();
    let mut values = screen["values"].clone();
    let mut computed = vec![];
    for index in 0..parts.len() {
        let id = format!("split-{index}");
        kit::set(&mut values, &id, json!(shares.get(index).map(|share| money::write(*share, style)).unwrap_or_default()));
        computed.push(id);
    }
    kit::set(screen, "values", values);
    kit::set(screen, "computed", json!(computed));
}

/// A field that calls back was changed.
pub fn changed(ynab: &Ynab, verb: &str, payload: &Value, screen: &mut Value) -> After {
    let style = api::bare(&api::style(&screen["budget"]));
    let value = &payload["formValues"]["value"];
    let mut values = screen["values"].clone();
    kit::set(screen, "computed", Value::Null);
    match verb {
        "own" => {
            let own = screen["own"] == true;
            kit::set(screen, "own", json!(!own));
        }
        "distribute" => distribute(screen, &style),
        "amount" => {
            kit::set(&mut values, "amount", json!(value.as_str().unwrap_or_default()));
            kit::set(screen, "values", values);
            return After::Stay;
        }
        "transfer" => {
            kit::set(&mut values, "transfer", json!(value == true || value == "true"));
            kit::set(screen, "values", values);
        }
        "category" => {
            kit::set(&mut values, "category", json!(names(value)));
            kit::set(screen, "values", values);
            distribute(screen, &style);
        }
        _ => {
            kit::set(&mut values, verb, json!(value.as_str().unwrap_or_default()));
            // Of two shares, the other one is what is left.
            let other = if verb == "split-0" { "split-1" } else { "split-0" };
            let rest = money::typed(text(&values, "amount"), &style).ok().zip(money::typed(text(&values, verb), &style).ok()).and_then(|(all, one)| all.checked_sub(one));
            match rest {
                Some(rest) if ynab.live && parts(screen).len() == 2 => {
                    kit::set(&mut values, other, json!(money::write(rest, &style)));
                    kit::set(screen, "computed", json!([other]));
                    kit::set(screen, "values", values);
                }
                _ => {
                    kit::set(screen, "values", values);
                    return After::Stay;
                }
            }
        }
    }
    After::Redraw
}

type Errors = Vec<(String, String)>;

fn check_date(raw: &str, mode: Mode, today: NaiveDate) -> Result<NaiveDate, String> {
    let day = api::date(raw).ok_or("Write the date like 2026-01-31")?;
    match mode {
        Mode::Schedule if day <= today => Err("Choose tomorrow or a later day".into()),
        Mode::Schedule if today.checked_add_days(Days::new(5 * 365)).is_some_and(|last| day > last) => Err("YNAB takes at most 5 years ahead".into()),
        Mode::Create | Mode::Edit if day > today => Err("YNAB does not take a day in the future. Use “Schedule Transaction” for that.".into()),
        _ => Ok(day),
    }
}

/// What will be sent, and the same in words.
#[derive(Debug)]
struct Plan {
    body: Map<String, Value>,
    lines: Vec<String>,
}

impl Plan {
    fn add(&mut self, field: &str, value: Value, line: String) {
        self.body.insert(field.into(), value);
        if !line.is_empty() {
            self.lines.push(line);
        }
    }
}

struct Categories {
    ids: Vec<String>,
    names: Vec<String>,
    shares: Vec<i64>,
}

/// The chosen categories and, for more than one, their shares.
fn check_categories(screen: &Value, values: &Value, style: &Style, errors: &mut Errors) -> Categories {
    let mut found = Categories { ids: vec![], names: vec![], shares: vec![] };
    let mut fail = |field: &str, error: &str| errors.push((field.to_owned(), error.to_owned()));
    for name in names(&values["category"]) {
        match find(&screen["categories"], 1, &name) {
            Some(category) if !found.names.contains(&name) => {
                found.ids.push(kit::id(&category[0]));
                found.names.push(name);
            }
            Some(_) => {}
            None => fail("category", "Choose the category again"),
        }
    }
    if found.ids.len() > 1 {
        if mode(screen) == Mode::Schedule {
            fail("category", "YNAB cannot schedule a split. Choose one category.");
            return found;
        }
        for index in 0..found.ids.len() {
            let id = format!("split-{index}");
            match money::typed(text(values, &id), &api::bare(style)) {
                Ok(share) => found.shares.push(share),
                Err(error) => fail(&id, &error),
            }
        }
    }
    found
}

/// The payee: its id or a new name, and how it reads.
fn check_payee(screen: &Value, values: &Value) -> Result<(Value, Value, String), String> {
    if screen["own"] == true {
        let name = ui::clean_line(text(values, "payee_name"), 2000);
        if name.chars().count() > 200 {
            return Err("Use at most 200 characters".into());
        }
        return Ok(if name.is_empty() { (Value::Null, Value::Null, String::new()) } else { (Value::Null, json!(name), name.clone()) });
    }
    let id = text(values, "payee");
    if id.is_empty() {
        return Ok((Value::Null, Value::Null, String::new()));
    }
    let payee = find(&screen["payees"], 0, id).ok_or("Choose the payee again")?;
    Ok((payee[0].clone(), Value::Null, kit::id(&payee[1])))
}

fn payee_field(screen: &Value) -> &'static str {
    if screen["own"] == true { "payee_name" } else { "payee" }
}

fn split_lines(found: &Categories, style: &Style) -> String {
    match found.names.as_slice() {
        [] => String::new(),
        [one] => format!("Category: {one}"),
        many => {
            let shares: Vec<String> = many.iter().zip(&found.shares).map(|(name, share)| format!("{name} {}", money::write(*share, style))).collect();
            format!("Split: {}", shares.join(", "))
        }
    }
}

fn split_body(found: &Categories) -> Value {
    found.ids.iter().zip(&found.shares).map(|(id, share)| json!({"category_id": id, "amount": share})).collect()
}

fn check_memo(values: &Value, errors: &mut Errors) -> String {
    let memo = ui::bounded(text(values, "memo").trim(), 4000);
    if memo.chars().count() > 500 {
        errors.push(("memo".into(), "Use at most 500 characters".into()));
    }
    memo
}

/// A new transaction, now or scheduled.
fn plan_new(screen: &Value, values: &Value, today: NaiveDate) -> Result<Plan, Errors> {
    let (mode, style, mut errors) = (mode(screen), api::style(&screen["budget"]), vec![]);
    let mut fail = |field: &str, error: String| errors.push((field.to_owned(), error));
    let day = check_date(text(values, "date"), mode, today).map_err(|error| fail("date", error)).ok();
    let amount = money::typed(text(values, "amount"), &style).and_then(|amount| if amount == 0 { Err("The amount cannot be zero".into()) } else { Ok(amount) }).map_err(|error| fail("amount", error)).ok();
    let transfer = values["transfer"] == true || values["transfer"] == "true";
    let account = find(&screen["accounts"], 0, text(values, "account"));
    if account.is_none() {
        fail("account", "Choose an account".into());
    }
    let from = find(&screen["accounts"], 0, text(values, "from")).filter(|_| transfer);
    let payee = check_payee(screen, values).map_err(|error| if !transfer { fail(payee_field(screen), error) }).ok();
    if transfer {
        match (from, account) {
            (None, _) => fail("from", "Choose the account to transfer from".into()),
            (Some(from), Some(to)) if from[0] == to[0] => fail("from", "Choose two different accounts".into()),
            (Some(from), _) if from[2] == "" => fail("from", "YNAB offers no transfer from this account".into()),
            _ => {}
        }
    }
    let tracking = account.is_some_and(|account| account[3] == true);
    let categories = if transfer { Categories { ids: vec![], names: vec![], shares: vec![] } } else { check_categories(screen, values, &style, &mut errors) };
    if categories.ids.is_empty() && !transfer && !tracking && !errors.iter().any(|(field, _)| field == "category") {
        errors.push(("category".into(), "Choose at least one category".into()));
    }
    let memo = check_memo(values, &mut errors);
    let (Some(day), Some(amount), Some(account), true) = (day, amount, account, errors.is_empty()) else { return Err(errors) };

    let mut plan = Plan { body: Map::new(), lines: vec![] };
    let shown = |amount: i64| money::write(amount, &style);
    let name = kit::id(&account[1]);
    let size = shown(i64::try_from(amount.unsigned_abs()).unwrap_or(i64::MAX));
    let first = match from {
        Some(from) if amount > 0 => format!("{size} moves from {} to {name}", kit::id(&from[1])),
        Some(from) => format!("{size} moves from {name} to {}", kit::id(&from[1])),
        None if amount > 0 => format!("Income of {} into {name}", shown(amount)),
        None => format!("Spending of {size} from {name}"),
    };
    let date = api::long(&day.to_string());
    let when = match FREQUENCIES.iter().find(|(value, _)| *value == text(values, "frequency")) {
        Some((value, title)) if mode == Mode::Schedule => {
            plan.add("frequency", json!(value), String::new());
            if *value == "never" { format!("once on {date}") } else { format!("{} from {date}", title.to_lowercase()) }
        }
        _ => format!("on {date}"),
    };
    plan.lines.push(format!("{first}, {when}."));
    plan.add("account_id", account[0].clone(), String::new());
    plan.add("date", json!(day.to_string()), String::new());
    plan.add("amount", json!(amount), String::new());
    match (from, payee) {
        (Some(from), _) => plan.add("payee_id", from[2].clone(), String::new()),
        (None, Some((id, name, title))) => {
            plan.add("payee_id", id, String::new());
            let line = if title.is_empty() { String::new() } else { format!("Payee: {title}") };
            plan.add("payee_name", name, line);
        }
        _ => {}
    }
    let line = split_lines(&categories, &style);
    if categories.ids.len() > 1 {
        plan.add("category_id", Value::Null, String::new());
        plan.add("subtransactions", split_body(&categories), line);
    } else {
        plan.add("category_id", json!(categories.ids.first()), line);
    }
    if !memo.is_empty() {
        plan.add("memo", json!(memo), format!("Memo: {memo}"));
    }
    if let Some(flag) = api::flag(text(values, "flag")) {
        plan.add("flag_color", json!(flag), format!("Flag: {}", kit::title_case(flag)));
    }
    if mode == Mode::Create {
        let cleared = values["cleared"] == true || values["cleared"] == "true";
        plan.add("cleared", json!(if cleared { "cleared" } else { "uncleared" }), if cleared { "Cleared by the bank".into() } else { String::new() });
        plan.add("approved", json!(true), String::new());
    }
    Ok(plan)
}

/// Only what differs from the transaction in YNAB.
fn plan_edit(screen: &Value, values: &Value, today: NaiveDate) -> Result<Plan, Errors> {
    let (style, source, mut errors) = (api::style(&screen["budget"]), &screen["source"], vec![]);
    let mut plan = Plan { body: Map::new(), lines: vec![] };
    let change = |title: &str, old: &str, new: &str| format!("{title}: {} → {}", if old.is_empty() { "none" } else { old }, if new.is_empty() { "none" } else { new });
    let mut amount = payments::milli(source);
    if !payments::is_split(source) {
        match check_date(text(values, "date"), Mode::Edit, today) {
            Ok(day) if api::date(text(source, "date")) != Some(day) => plan.add("date", json!(day.to_string()), change("Date", &api::long(text(source, "date")), &api::long(&day.to_string()))),
            Ok(_) => {}
            Err(error) => errors.push(("date".into(), error)),
        }
        match money::typed(text(values, "amount"), &style) {
            // The field shows no more digits than the currency has.
            Ok(new) if money::write(new, &style) != money::write(amount, &style) => {
                plan.add("amount", json!(new), change("Amount", &money::write(amount, &style), &money::write(new, &style)));
                amount = new;
            }
            Ok(_) => {}
            Err(error) => errors.push(("amount".into(), error)),
        }
        let found = check_categories(screen, values, &style, &mut errors);
        let old = ui::clean_line(text(source, "category_name"), 200);
        match found.ids.as_slice() {
            [] if !payments::is_transfer(source) => errors.push(("category".into(), "Choose at least one category".into())),
            [] => {}
            [one] if source["category_id"] == one.as_str() => {}
            [one] => plan.add("category_id", json!(one), change("Category", &old, &found.names.concat())),
            _ => {
                plan.add("category_id", Value::Null, String::new());
                plan.add("subtransactions", split_body(&found), split_lines(&found, &style));
                // The shares belong to this amount.
                plan.body.insert("amount".into(), json!(amount));
            }
        }
    }
    match check_payee(screen, values) {
        Ok((id, name, title)) => {
            let same = if name.is_null() { id == source["payee_id"] } else { name == source["payee_name"] };
            if !same && title.is_empty() {
                errors.push((payee_field(screen).into(), "Choose or type a payee".into()));
            } else if !same {
                plan.add("payee_id", id, change("Payee", &ui::clean_line(text(source, "payee_name"), 200), &title));
                plan.add("payee_name", name, String::new());
            }
        }
        Err(error) => errors.push((payee_field(screen).into(), error)),
    }
    let memo = check_memo(values, &mut errors);
    if memo != text(source, "memo").trim() {
        plan.add("memo", json!(memo), change("Memo", text(source, "memo"), &memo));
    }
    let (old, new) = (api::flag(text(source, "flag_color")), api::flag(text(values, "flag")));
    if old != new {
        plan.add("flag_color", json!(new), change("Flag", &kit::title_case(old.unwrap_or_default()), &kit::title_case(new.unwrap_or_default())));
    }
    if source["approved"] != true {
        plan.lines.push("The transaction is marked as reviewed.".into());
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    plan.body.insert("approved".into(), json!(true));
    Ok(plan)
}

/// How much the shares of a split differ from the amount: amount, total of the shares.
fn mismatch(plan: &Plan, source: &Value) -> Option<(i64, i64)> {
    let shares = kit::array(plan.body.get("subtransactions")?);
    let amount = plan.body.get("amount").and_then(Value::as_i64).unwrap_or(payments::milli(source));
    let total = money::sum(shares.iter().map(payments::milli)).unwrap_or(i64::MAX);
    (total != amount).then_some((amount, total))
}

pub async fn submit(ynab: &Ynab, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let before = screen["values"].clone();
    kit::typed(screen, payload);
    // A field that is not on screen keeps its value.
    let mut values = screen["values"].clone();
    for (name, value) in before.as_object().into_iter().flatten() {
        if values[name].is_null() {
            kit::set(&mut values, name, value.clone());
        }
    }
    kit::set(screen, "computed", Value::Null);
    kit::set(screen, "values", values.clone());
    let (mode, budget, style) = (mode(screen), screen["budget"].clone(), api::style(&screen["budget"]));
    if mode == Mode::Edit && screen["source"]["cleared"] == "reconciled" {
        return Ok(After::Redraw);
    }
    let made = if mode == Mode::Edit { plan_edit(screen, &values, api::today()) } else { plan_new(screen, &values, api::today()) };
    let plan = made.map_err(|errors| {
        let fault = kit::invalid(screen, payload, &errors);
        kit::set(screen, "values", values);
        fault
    })?;
    if plan.lines.is_empty() {
        return Err(Fault::titled("Nothing Changed", "Change a field first."));
    }
    if let Some((amount, total)) = mismatch(&plan, &screen["source"]) {
        let message = format!("The amount is {}, but the shares add up to {}. Tezbar can share the amount out equally. Nothing is sent yet.", money::write(amount, &style), money::write(total, &style));
        if kit::confirm(ctx, "The Shares Do Not Add Up", &message, "Share Out Equally").await? {
            distribute(screen, &api::bare(&style));
        }
        return Ok(After::Redraw);
    }
    let (question, button) = match mode {
        Mode::Create => ("Create This Transaction?", "Create"),
        Mode::Edit => ("Change This Transaction?", "Save"),
        Mode::Schedule => ("Schedule This Transaction?", "Schedule"),
    };
    let mut lines = plan.lines;
    if mode == Mode::Edit {
        lines.insert(0, format!("{} · {}", payments::payee(&screen["source"]), money::write(payments::milli(&screen["source"]), &style)));
    }
    if screen["unsure"] == true && mode != Mode::Edit {
        lines.insert(0, "The last attempt got no answer and may have worked. Look in YNAB first: this could make a second one.".into());
    }
    if !kit::confirm(ctx, question, &lines.join("\n"), button).await? {
        return Ok(After::Redraw);
    }
    let body = Value::Object(plan.body);
    let sent = match mode {
        Mode::Create => ynab.change(Method::POST, &api::path(&budget, "/transactions"), Some(json!({"transaction": body}))).await,
        Mode::Edit => {
            let path = api::path(&budget, &format!("/transactions/{}", api::segment(text(&screen["source"], "id"))));
            ynab.change(Method::PUT, &path, Some(json!({"transaction": body}))).await
        }
        Mode::Schedule => ynab.change(Method::POST, &api::path(&budget, "/scheduled_transactions"), Some(json!({"scheduled_transaction": body}))).await,
    };
    let mut answer = sent.map_err(|fault| {
        let lost = fault.title == kit::UNSURE;
        kit::set(screen, "unsure", json!(lost));
        if lost { Fault::titled(kit::UNSURE, "YNAB did not answer. The transaction may still have been saved. Look in YNAB before you try again.") } else { fault }
    })?;
    crate::tray::wake();
    let (title, message) = match mode {
        Mode::Create => ("Transaction Created", text(&budget, "name")),
        Mode::Edit => ("Transaction Changed", ""),
        Mode::Schedule => ("Transaction Scheduled", text(&budget, "name")),
    };
    if mode != Mode::Schedule {
        kit::set(screen, "result", kit::take(&mut answer, "transaction"));
    }
    Ok(After::Done(title.into(), message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(mode: &str) -> Value {
        json!({
            "mode": mode, "budget": api::dollars(),
            "accounts": [["a1", "Checking", "p1", false], ["a2", "Копилка", "p2", false], ["a3", "House", "p3", true]],
            "payees": [["p9", "Кафе 😀"]],
            "categories": [["c1", "Food"], ["c2", "Fun"]],
            "values": {}, "source": {"id": "t1", "date": "2026-03-01", "amount": -10_000, "payee_id": "p9", "payee_name": "Кафе 😀", "category_id": "c1", "category_name": "Food", "memo": null, "approved": true},
        })
    }

    fn day() -> NaiveDate {
        api::date("2026-03-10").unwrap()
    }

    fn fields(result: Result<Plan, Errors>) -> Vec<String> {
        result.unwrap_err().into_iter().map(|(field, _)| field).collect()
    }

    #[test]
    fn a_new_transaction_is_exact() {
        let values = json!({"date": "2026-03-09", "amount": "-1,234.56", "account": "a1", "payee": "p9", "category": ["Food"], "memo": "Обед", "flag": "red", "cleared": true});
        let plan = plan_new(&screen("create"), &values, day()).unwrap();
        assert_eq!(Value::Object(plan.body), json!({"account_id": "a1", "date": "2026-03-09", "amount": -1_234_560, "payee_id": "p9", "payee_name": null, "category_id": "c1", "memo": "Обед", "flag_color": "red", "cleared": "cleared", "approved": true}));
        assert_eq!(plan.lines, ["Spending of $1,234.56 from Checking, on March 9, 2026.", "Payee: Кафе 😀", "Category: Food", "Memo: Обед", "Flag: Red", "Cleared by the bank"]);
    }

    #[test]
    fn a_split_is_sent_only_when_it_adds_up() {
        let mut form = screen("create");
        kit::set(&mut form, "values", json!({"amount": "10", "category": ["Food", "Fun"], "date": "2026-03-10", "account": "a1"}));
        distribute(&mut form, &api::bare(&api::style(&api::dollars())));
        assert_eq!((&form["values"]["split-0"], &form["computed"]), (&json!("5.00"), &json!(["split-0", "split-1"])));
        let plan = plan_new(&form, &form["values"], day()).unwrap();
        assert_eq!(plan.body["subtransactions"], json!([{"category_id": "c1", "amount": 5_000}, {"category_id": "c2", "amount": 5_000}]));
        assert!(mismatch(&plan, &Value::Null).is_none() && plan.lines[1] == "Split: Food $5.00, Fun $5.00");
        form["values"]["split-0"] = json!("5.01");
        let plan = plan_new(&form, &form["values"], day()).unwrap();
        assert_eq!(mismatch(&plan, &Value::Null), Some((10_000, 10_010)));
        form["values"]["split-0"] = json!("x");
        assert_eq!(fields(plan_new(&form, &form["values"], day())), ["split-0"]);
    }

    #[test]
    fn of_two_shares_the_other_follows() {
        let ynab = |live| Ynab::new(&json!({"liveDistribute": live}));
        let start = json!({"amount": "-10", "category": ["Food", "Fun"], "split-0": "-5.00", "split-1": "-5.00"});
        let mut form = screen("create");
        kit::set(&mut form, "values", start.clone());
        assert!(matches!(changed(&ynab(true), "split-1", &json!({"formValues": {"value": "-2.5"}}), &mut form), After::Redraw));
        assert_eq!((&form["values"]["split-0"], &form["values"]["split-1"], &form["computed"]), (&json!("-7.50"), &json!("-2.5"), &json!(["split-0"])));
        for (live, value) in [(false, "-1"), (true, "abc")] {
            kit::set(&mut form, "values", start.clone());
            assert!(matches!(changed(&ynab(live), "split-0", &json!({"formValues": {"value": value}}), &mut form), After::Stay));
            assert_eq!((&form["values"]["split-1"], &form["computed"]), (&json!("-5.00"), &Value::Null));
        }
        changed(&ynab(true), "category", &json!({"formValues": {"value": ["Food"]}}), &mut form);
        assert!(parts(&form).is_empty());
    }

    #[test]
    fn transfers_say_which_way_the_money_goes() {
        let values = |amount: &str, from: &str| json!({"date": "2026-03-10", "amount": amount, "transfer": true, "from": from, "account": "a2"});
        let plan = plan_new(&screen("create"), &values("50", "a1"), day()).unwrap();
        assert_eq!((&plan.body["payee_id"], &plan.body["category_id"], plan.lines[0].as_str()), (&json!("p1"), &Value::Null, "$50.00 moves from Checking to Копилка, on March 10, 2026."));
        assert!(plan_new(&screen("create"), &values("-50", "a1"), day()).unwrap().lines[0].starts_with("$50.00 moves from Копилка to Checking"));
        assert_eq!(fields(plan_new(&screen("create"), &values("50", "a2"), day())), ["from"]);
        assert_eq!(fields(plan_new(&screen("create"), &values("0", ""), day())), ["amount", "from"]);
    }

    #[test]
    fn wrong_forms_are_refused() {
        assert_eq!(fields(plan_new(&screen("create"), &json!(null), day())), ["date", "amount", "account", "category"]);
        let good = json!({"date": "2026-03-11", "amount": "1", "account": "a1", "category": ["Food"], "frequency": "monthly"});
        assert_eq!(fields(plan_new(&screen("create"), &good, day())), ["date"]);
        let plan = plan_new(&screen("schedule"), &good, day()).unwrap();
        assert_eq!((&plan.body["frequency"], plan.lines[0].as_str()), (&json!("monthly"), "Income of $1.00 into Checking, monthly from March 11, 2026."));
        for (field, value) in [("date", json!("2026-03-10")), ("date", json!("2040-01-01")), ("category", json!(["Food", "Fun"])), ("memo", json!("я".repeat(501))), ("payee", json!("gone")), ("category", json!(["Gone"])), ("amount", json!("1.234"))] {
            let mut values = good.clone();
            kit::set(&mut values, field, value);
            assert_eq!(fields(plan_new(&screen("schedule"), &values, day())), [field]);
        }
        let mut house = good.clone();
        kit::set(&mut house, "account", json!("a3"));
        kit::set(&mut house, "category", json!([]));
        assert!(plan_new(&screen("schedule"), &house, day()).is_ok(), "a tracking account has no categories");
    }

    #[test]
    fn an_edit_sends_only_what_changed() {
        let same = json!({"date": "2026-03-01", "amount": "-10.00", "payee": "p9", "category": ["Food"], "memo": "", "flag": ""});
        let plan = plan_edit(&screen("edit"), &same, day()).unwrap();
        assert!(plan.lines.is_empty() && plan.body.len() == 1);
        let mut values = same.clone();
        for (name, value) in [("amount", json!("-12.5")), ("category", json!(["Fun"])), ("flag", json!("blue"))] {
            kit::set(&mut values, name, value);
        }
        let plan = plan_edit(&screen("edit"), &values, day()).unwrap();
        assert_eq!(plan.lines, ["Amount: -$10.00 → -$12.50", "Category: Food → Fun", "Flag: none → Blue"]);
        assert_eq!(Value::Object(plan.body), json!({"amount": -12_500, "category_id": "c2", "flag_color": "blue", "approved": true}));
        kit::set(&mut values, "payee", json!(""));
        assert_eq!(fields(plan_edit(&screen("edit"), &values, day())), ["payee"]);
        let mut own = screen("edit");
        kit::set(&mut own, "own", json!(true));
        let mut values = same;
        kit::set(&mut values, "payee_name", json!("Новый"));
        assert_eq!(plan_edit(&own, &values, day()).unwrap().body["payee_name"], "Новый");
    }

    #[test]
    fn category_names_are_unique() {
        let groups = [
            json!({"name": "Home", "categories": [{"id": "1", "name": "Rent, flat"}, {"id": "2", "name": "Other"}, {"id": "3", "name": "Old", "hidden": true}]}),
            json!({"name": "Work", "categories": [{"id": "4", "name": "Other"}, {"id": "5", "name": "Other"}]}),
            json!({"name": "Credit Card Payments", "categories": [{"id": "6", "name": "Visa"}]}),
        ];
        assert_eq!(json!(categories(&groups)), json!([["1", "Rent flat"], ["2", "Other (Home)"], ["4", "Other (Work)"], ["5", "Other (Work)'"]]));
        assert_eq!((names(&json!("A, B")), names(&json!(["A", "", 5])), names(&json!(5))), (vec!["A".to_owned(), "B".into()], vec!["A".to_owned()], vec![]));
    }
}
