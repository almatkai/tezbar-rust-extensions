//! Splitwise: add, view, change and delete expenses.
//!
//! Every change is seen by other people, so each one is confirmed first and sent exactly once.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Meta, Row, View};
use chrono::Local;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://secure.splitwise.com/api/v3.0";
const SITE: &str = "https://secure.splitwise.com/#";
const KEY_PAGE: (&str, &str) = ("Create a Key on Splitwise", "https://secure.splitwise.com/apps");
const LIMITS: [&str; 5] = ["100", "250", "500", "750", "1000"];

struct Splitwise;

// ---- Requests ----

fn token(prefs: &Value) -> Result<&str, Fault> {
    let token = pref(prefs, "personalAccessToken");
    if token.is_empty() {
        return Err(Fault::setup("Add your Splitwise API key in the extension settings. Register an application on Splitwise to get one.", Some(KEY_PAGE)));
    }
    Ok(token)
}

fn refused() -> Fault {
    Fault::setup("Splitwise does not accept this API key. Check it in the extension settings.", Some(KEY_PAGE))
}

/// The list called `name` from an answer.
async fn get(path: &str, name: &str, prefs: &Value) -> Result<Value, Fault> {
    let request = web::Request::get(format!("{API}/{path}")).bearer(token(prefs)?).limit(24 * 1024 * 1024).timeout(25);
    let reply = request.send().await?;
    if reply.status == 401 {
        return Err(refused());
    }
    let body = reply.success()?.json()?;
    if body[name].is_null() {
        return Err("Splitwise sent an unexpected answer. Try again later.".into());
    }
    Ok(body[name].clone())
}

/// The texts in an `errors` value, which is an object, a list or a text.
fn complaints(errors: &Value) -> Vec<String> {
    match errors {
        Value::Object(map) => map.values().flat_map(complaints).collect(),
        Value::Array(list) => list.iter().flat_map(complaints).collect(),
        other => Some(kit::show(other)).filter(|s| !s.is_empty()).into_iter().collect(),
    }
}

/// Sends a change once. When it is unclear whether it arrived, the message says so.
async fn post(path: &str, body: Value, prefs: &Value) -> Result<(), Fault> {
    let unclear = |reason: String| Fault::from(format!("{reason} The change may have been made anyway, so check your expenses before you try again."));
    let request = web::Request::post(format!("{API}/{path}"), body).bearer(token(prefs)?).timeout(30);
    let reply = request.send().await.map_err(unclear)?;
    if reply.status == 401 {
        return Err(refused());
    }
    if reply.status >= 500 {
        return Err(unclear(format!("Splitwise is having problems (HTTP {}).", reply.status)));
    }
    let answer = reply.json().unwrap_or_default();
    let said = [complaints(&answer["errors"]), complaints(&answer["error"])].concat();
    if !said.is_empty() {
        return Err(format!("Splitwise did not accept this: {}", ui::clean_line(&said.join("; "), 400)).into());
    }
    let reply = reply.success()?;
    if answer["success"] == false {
        return Err("Splitwise did not accept this change".into());
    }
    if !answer.is_object() {
        return Err(unclear(format!("Splitwise sent an unexpected answer (HTTP {}).", reply.status)));
    }
    Ok(())
}

// ---- Money ----

/// An amount as typed, in hundredths.
fn cents(raw: &str) -> Result<i64, Fault> {
    let wrong = "Enter the cost as an amount above zero with at most two decimals, for example 12.50.";
    let plain = kit::amount(raw).ok_or(wrong)?;
    let (whole, fraction) = plain.split_once('.').unwrap_or((&plain, ""));
    if fraction.len() > 2 || whole.len() > 12 {
        return Err(wrong.into());
    }
    format!("{whole}{fraction:0<2}").parse().map_err(|_| wrong.into())
}

fn amount(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

/// Equal parts that add up exactly; the first ones carry the odd hundredths.
fn split(cents: i64, people: usize) -> Vec<i64> {
    let count = people.max(1) as i64;
    (0..count).map(|index| cents / count + i64::from(index < cents % count)).collect()
}

fn money(value: f64, code: &str) -> String {
    format!("{} {code}", kit::grouped(value, 2))
}

/// `users__0__user_id` and so on: who paid what and who owes what.
fn shares(cost: i64, payer: u64, owing: &[u64]) -> Map<String, Value> {
    let parts = split(cost, owing.len());
    let owes = |id: u64| owing.iter().position(|o| *o == id).map_or(0, |index| parts[index]);
    let mut people = vec![payer];
    people.extend(owing.iter().filter(|id| **id != payer));
    let mut fields = Map::new();
    for (index, id) in people.into_iter().enumerate() {
        fields.insert(format!("users__{index}__user_id"), json!(id));
        fields.insert(format!("users__{index}__paid_share"), json!(amount(if id == payer { cost } else { 0 })));
        fields.insert(format!("users__{index}__owed_share"), json!(amount(owes(id))));
    }
    fields
}

// ---- Data ----

fn full_name(person: &Value) -> String {
    let name = kit::show(&json!(format!("{} {}", text(person, "first_name"), text(person, "last_name"))));
    if name.is_empty() { "Someone".into() } else { name }
}

fn who(kind: &str, entry: &Value) -> Option<Value> {
    // Group 0 collects the expenses outside of groups.
    let id = entry["id"].as_u64().filter(|id| *id > 0)?;
    let friend = kind == "friend";
    let name = if friend { full_name(entry) } else { kit::show(&entry["name"]) };
    let balance: Vec<Value> = kit::array(&entry["balance"]).iter().filter_map(|b| Some(json!([num(&b["amount"]).filter(|a| *a != 0.0)?, kit::show(&b["currency_code"])]))).collect();
    let picture = kit::show(&entry[if friend { "picture" } else { "avatar" }]["small"]);
    Some(json!({"kind": kind, "id": id, "name": name, "picture": picture, "balance": if friend { json!(balance) } else { json!([]) }, "at": kit::show(&entry["updated_at"])}))
}

fn slim(expense: &Value) -> Option<Value> {
    let id = expense["id"].as_u64()?;
    if !expense["deleted_at"].is_null() {
        return None;
    }
    let user = |u: &Value| {
        json!({"id": u["user"]["id"].as_u64().or_else(|| u["user_id"].as_u64()), "name": full_name(&u["user"]),
            "paid": num(&u["paid_share"]).unwrap_or(0.0), "owed": num(&u["owed_share"]).unwrap_or(0.0), "net": num(&u["net_balance"]).unwrap_or(0.0)})
    };
    let by = &expense["updated_by"];
    Some(json!({
        "id": id, "what": kit::show(&expense["description"]), "cost": num(&expense["cost"]).unwrap_or(0.0), "currency": kit::show(&expense["currency_code"]),
        "date": kit::show(&expense["date"]), "payment": expense["payment"] == true, "group": expense["group_id"].as_u64().filter(|g| *g > 0),
        "by": by["id"].as_u64(), "by_name": if by.is_object() { full_name(by) } else { String::new() }, "changed": kit::show(&expense["updated_at"]),
        "repeats": if expense["repeats"] == true { kit::show(&expense["repeat_interval"]) } else { String::new() },
        "category": kit::show(&expense["category"]["name"]), "receipt": kit::show(&expense["receipt"]["original"]),
        "users": kit::array(&expense["users"]).iter().map(user).collect::<Vec<_>>(),
    }))
}

fn payers(expense: &Value) -> Vec<&Value> {
    kit::array(&expense["users"]).iter().filter(|u| num(&u["paid"]).unwrap_or(0.0) > 0.0).collect()
}

fn owing(expense: &Value) -> Vec<&Value> {
    kit::array(&expense["users"]).iter().filter(|u| num(&u["owed"]).unwrap_or(0.0) > 0.0).collect()
}

/// The form knows one payer and equal shares; anything else would be lost by saving it.
fn can_change(expense: &Value) -> bool {
    let shares: Vec<f64> = owing(expense).iter().filter_map(|u| num(&u["owed"])).collect();
    let known = kit::array(&expense["users"]).iter().all(|u| u["id"].is_u64());
    known && payers(expense).len() == 1 && !shares.is_empty() && shares.iter().all(|s| (s - shares[0]).abs() < 0.0301)
}

/// Categories without parts of their own, as `Food: Groceries`.
fn categories(tree: &Value) -> Vec<(String, String)> {
    let mut out = vec![(String::new(), "General".to_owned())];
    for parent in kit::array(tree) {
        let parts = kit::array(&parent["subcategories"]);
        for part in parts {
            out.push((kit::show(&part["id"]), format!("{}: {}", kit::show(&parent["name"]), kit::show(&part["name"]))));
        }
        if parts.is_empty() {
            out.push((kit::show(&parent["id"]), kit::show(&parent["name"])));
        }
    }
    out
}

/// People with names that can be told apart. The app shows the values of chosen tags, so the
/// names themselves are the values.
fn people(me: &Value, friends: &Value, expense: &Value) -> Vec<Value> {
    let mut out: Vec<(u64, String)> = vec![];
    let mut add = |id: Option<u64>, name: String| {
        if let Some(id) = id.filter(|id| !out.iter().any(|(known, _)| known == id)) {
            let same = |name: &str| out.iter().any(|(_, known)| known == name);
            let unique = (2..).map(|n| format!("{name} ({n})")).find(|n| !same(n));
            let name = if same(&name) { unique.unwrap_or(name) } else { name };
            out.push((id, name));
        }
    };
    add(me["id"].as_u64(), full_name(me));
    for user in kit::array(&expense["users"]) {
        add(user["id"].as_u64(), kit::show(&user["name"]));
    }
    for friend in kit::array(friends) {
        add(friend["id"].as_u64(), full_name(friend));
    }
    out.into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect()
}

fn id_of(screen: &Value, name: &Value) -> Option<u64> {
    kit::array(&screen["people"]).iter().find(|p| p["name"] == *name)?["id"].as_u64()
}

fn name_of(screen: &Value, id: &Value) -> String {
    kit::array(&screen["people"]).iter().find(|p| p["id"] == *id).map_or_else(String::new, |p| kit::show(&p["name"]))
}

/// What both forms ask for: description, cost in hundredths and the date.
fn typed(values: &Value) -> Result<(String, i64, String), Fault> {
    let what = ui::clean_line(text(values, "description"), 500);
    if what.is_empty() {
        return Err("Enter a description.".into());
    }
    let date = kit::date(text(values, "date")).ok_or("Choose the date of the expense.")?;
    Ok((what, cents(text(values, "cost"))?, date.to_string()))
}

/// Midday, so that the day is the same in nearly every time zone.
fn midday(date: &str) -> String {
    format!("{date}T12:00:00Z")
}

impl Splitwise {
    fn people(screen: &Value, view: &mut View) -> (String, Value) {
        let refresh = kit::refresh(view);
        let mut row = |who: &Value| {
            let group = who["kind"] == "group";
            let id = kit::show(&who["id"]);
            let actions = vec![
                view.action("Add Expense", "push", json!({"kind": "add", "who": who})),
                view.action("Open in Browser", "open", format!("{SITE}/{}/{id}", if group { "groups" } else { "friends" })),
                refresh.clone(),
            ];
            let balance = |entry: &Value| {
                let value = num(&entry[0]).unwrap_or(0.0);
                format!("{} {}", if value > 0.0 { "owes you" } else { "you owe" }, money(value.abs(), &kit::show(&entry[1])))
            };
            let mut notes: Vec<String> = kit::array(&who["balance"]).iter().take(2).map(balance).collect();
            notes.push(kit::day(text(who, "at")));
            let icon = kit::picture(text(who, "picture"), if group { "\u{1f465}" } else { "\u{1f464}" });
            Row { id: &format!("{}-{id}", text(who, "kind")), title: text(who, "name"), icon, notes, actions, ..Row::default() }.build()
        };
        let all = kit::array(&screen["who"]);
        let (recent, rest) = all.split_at(all.len().min(3));
        let mut children = vec![];
        for (kind, title, part) in [("", "Recent", recent), ("friend", "Friends", rest), ("group", "Groups", rest)] {
            let rows: Vec<Value> = part.iter().filter(|w| kind.is_empty() || w["kind"] == kind).map(&mut row).collect();
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Friends or Groups", "Add friends or groups on Splitwise first", &[refresh]));
        }
        ("Add Expense".into(), kit::list(children, json!({"searchBarPlaceholder": "Search friends and groups"})))
    }

    fn add(screen: &Value, view: &mut View) -> (String, Value) {
        let who = &screen["who"];
        let group = who["kind"] == "group";
        let categories: Vec<(String, String)> = kit::array(&screen["categories"]).iter().map(|c| (kit::show(&c[0]), kit::show(&c[1]))).collect();
        let today = Local::now().date_naive().to_string();
        let split = if group { "You pay. The cost is split equally among the members of the group." } else { "You pay. The cost is split equally between the two of you." };
        let children = vec![
            ui::node("Form.Description", json!({"title": if group { "Group" } else { "Friend" }, "text": text(who, "name")}), vec![]),
            kit::field("TextField", "description", "Description", json!(""), json!({"required": true})),
            kit::select("category", "Category", "", &categories),
            kit::field("DatePicker", "date", "Date", json!(today), json!({"required": true})),
            kit::field("TextField", "currency", "Currency Code", screen["currency"].clone(), json!({"required": true, "placeholder": "EUR"})),
            kit::field("TextField", "cost", "Cost", json!(""), json!({"required": true, "placeholder": "10.00"})),
            ui::node("Form.Description", json!({"title": "Split", "text": split}), vec![]),
        ];
        let actions = vec![view.submit("Add Expense", "create", Value::Null)];
        ("Add Expense".into(), kit::form(children, actions))
    }

    fn edit(screen: &Value, view: &mut View) -> (String, Value) {
        let expense = &screen["expense"];
        let people = kit::array(&screen["people"]);
        let names: Vec<(String, String)> = people.iter().map(|p| (kit::show(&p["name"]), kit::show(&p["name"]))).collect();
        let payer = payers(expense).first().map_or_else(String::new, |u| name_of(screen, &u["id"]));
        let owes: Vec<String> = owing(expense).iter().map(|u| name_of(screen, &u["id"])).collect();
        let mut picker = kit::field("TagPicker", "owes", "Who Owes", json!(owes), json!({"required": true}));
        picker["children"] = names.iter().map(|(value, title)| ui::node("Form.TagPicker.Item", json!({"value": value, "title": title}), vec![])).collect();
        let children = vec![
            kit::field("TextField", "description", "Description", expense["what"].clone(), json!({"required": true})),
            kit::field("DatePicker", "date", "Date", json!(text(expense, "date").get(..10)), json!({"required": true})),
            kit::field("TextField", "cost", &format!("Cost in {}", text(expense, "currency")), json!(format!("{:.2}", num(&expense["cost"]).unwrap_or(0.0))), json!({"required": true})),
            kit::select("paid", "Who Paid", &payer, &names),
            picker,
            ui::node("Form.Description", json!({"title": "Split", "text": "The cost is split equally among the people who owe."}), vec![]),
        ];
        let actions = vec![view.submit("Save Changes", "save", Value::Null)];
        (format!("Change {}", text(expense, "what")), kit::form(children, actions))
    }

    fn expenses(screen: &Value, view: &mut View) -> (String, Value) {
        let (query, limit) = (text(screen, "query"), kit::limit(screen));
        let names = |e: &Value| kit::array(&e["users"]).iter().map(|u| kit::show(&u["name"])).collect::<Vec<_>>().join(" ");
        let found: Vec<&Value> = kit::array(&screen["expenses"]).iter().filter(|e| kit::matches(query, &[text(e, "what"), &names(e), text(e, "category")])).collect();
        let refresh = kit::refresh(view);
        let mut rows = vec![];
        for expense in found.iter().take(limit) {
            let (id, what, currency) = (kit::show(&expense["id"]), text(expense, "what"), text(expense, "currency"));
            let mut actions = vec![view.action("Open Expense in Splitwise", "open", format!("{SITE}/all/expenses/{id}"))];
            if can_change(expense) {
                actions.push(view.action("Change Values", "push", json!({"kind": "edit", "expense": expense})));
            }
            if web::safe_link(text(expense, "receipt")).is_some() {
                actions.push(view.action("View Receipt", "push", json!({"kind": "receipt", "url": expense["receipt"], "what": what})));
            }
            actions.push(refresh.clone());
            actions.push(kit::danger(view, "Delete Expense", "delete", json!([id, what])));
            let net = kit::array(&expense["users"]).iter().find(|u| u["id"] == screen["me"]).and_then(|u| num(&u["net"])).unwrap_or(0.0);
            let note = match net {
                n if n > 0.0 => format!("you lent {}", money(n, currency)),
                n if n < 0.0 => format!("you owe {}", money(-n, currency)),
                _ => money(num(&expense["cost"]).unwrap_or(0.0), currency),
            };
            let icon = json!(if expense["payment"] == true { "\u{1f4b5}" } else if expense["group"].is_u64() { "\u{1f465}" } else { "\u{1f9fe}" });
            let mut item = Row { id: &id, title: what, icon, notes: vec![note], actions, ..Row::default() }.build();
            kit::aside(&mut item, "", &facts(screen, expense));
            rows.push(item);
        }
        let mut props = kit::own_search("Search by description, person or category", found.len() > limit);
        props["isShowingDetail"] = json!(!rows.is_empty());
        let child = if rows.is_empty() {
            let text = if query.is_empty() { "There are no expenses yet".into() } else { format!("No expense matches \"{query}\"") };
            ui::empty("List.EmptyView", "No Expenses", &text, &[refresh])
        } else {
            ui::section("Expenses", rows)
        };
        ("Splitwise Expenses".into(), kit::list(vec![child], props))
    }

    async fn create(ctx: &ExtensionContext, act: &Act<'_>, screen: &Value) -> Result<After, Fault> {
        let (what, cost, date) = typed(act.values)?;
        let currency = text(act.values, "currency").trim().to_uppercase();
        if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err("The currency must be a code of three letters, for example EUR.".into());
        }
        let (who, me) = (&screen["who"], screen["me"].as_u64().ok_or("Splitwise did not say who you are. Press Refresh.")?);
        let (id, name) = (who["id"].as_u64().unwrap_or(0), text(who, "name"));
        let mut body = json!({"description": what, "cost": amount(cost), "currency_code": currency, "date": midday(&date)});
        if let Ok(category) = text(act.values, "category").parse::<u64>() {
            body["category_id"] = json!(category);
        }
        let effect = if who["kind"] == "group" {
            body["group_id"] = json!(id);
            body["split_equally"] = json!(true);
            format!("It is split equally in the group {name}.")
        } else {
            for (field, value) in shares(cost, me, &[me, id]) {
                body[field] = value;
            }
            format!("{name} will owe you {} {currency}.", amount(split(cost, 2)[1]))
        };
        let question = format!("{what}, {} {currency}, {}. {effect}", amount(cost), kit::day(&date));
        if !kit::confirm(ctx, "Add this expense?", &question, "Add Expense").await? {
            return Ok(After::Redraw);
        }
        post("create_expense", body, act.prefs).await?;
        Ok(After::Done(Some(format!("Added \"{what}\""))))
    }

    async fn save(ctx: &ExtensionContext, act: &Act<'_>, screen: &Value) -> Result<After, Fault> {
        let (what, cost, date) = typed(act.values)?;
        let expense = &screen["expense"];
        let payer = id_of(screen, &act.values["paid"]).ok_or("Choose who paid.")?;
        let names = kit::array(&act.values["owes"]);
        let owing: Vec<u64> = names.iter().filter_map(|name| id_of(screen, name)).collect();
        if owing.len() != names.len() || !owing.iter().any(|id| *id != payer) {
            return Err("Choose at least one person who owes something to the one who paid.".into());
        }
        let mut body = json!({"description": what, "cost": amount(cost), "group_id": expense["group"].as_u64().unwrap_or(0)});
        if text(expense, "date").get(..10) != Some(date.as_str()) {
            body["date"] = json!(midday(&date));
        }
        for (field, value) in shares(cost, payer, &owing) {
            body[field] = value;
        }
        let list = names.iter().map(kit::show).collect::<Vec<_>>().join(", ");
        let question = format!("{what}, {} {}, {}. Paid by {}, split equally among {list}.", amount(cost), text(expense, "currency"), kit::day(&date), kit::show(&act.values["paid"]));
        if !kit::confirm(ctx, "Save these changes?", &question, "Save").await? {
            return Ok(After::Redraw);
        }
        post(&format!("update_expense/{}", kit::show(&expense["id"])), body, act.prefs).await?;
        Ok(After::Done(Some(format!("Saved \"{what}\""))))
    }
}

fn facts(screen: &Value, expense: &Value) -> Vec<Meta> {
    let currency = text(expense, "currency");
    let mut facts = vec![
        Meta::Label("Cost", money(num(&expense["cost"]).unwrap_or(0.0), currency)),
        Meta::Label("Category", text(expense, "category").into()),
        Meta::Label("Date", kit::moment(text(expense, "date"))),
    ];
    if let Some(group) = expense["group"].as_u64() {
        let name = kit::first([kit::show(&screen["groups"][group.to_string()]), "Open Group".into()]);
        facts.push(Meta::Link("Group", name, format!("{SITE}/groups/{group}")));
    }
    if !text(expense, "by_name").is_empty() {
        let by = if expense["by"] == screen["me"] { "you" } else { text(expense, "by_name") };
        facts.push(Meta::Label("Last Changed", format!("{} by {by}", kit::moment(text(expense, "changed")))));
    }
    facts.push(Meta::Label("Repeats", text(expense, "repeats").into()));
    facts.push(Meta::Rule);
    let share = |user: &&Value, name: &str| format!("{} {}", kit::show(&user["name"]), money(num(&user[name]).unwrap_or(0.0).abs(), currency));
    let debtors: Vec<&Value> = kit::array(&expense["users"]).iter().filter(|u| num(&u["net"]).unwrap_or(0.0) < 0.0).collect();
    facts.push(Meta::Tags("Paid By", payers(expense).iter().map(|u| (share(u, "paid"), "green")).collect()));
    facts.push(Meta::Tags(if expense["payment"] == true { "Received By" } else { "Owed By" }, debtors.iter().map(|u| (share(u, "net"), "red")).collect()));
    facts
}

impl App for Splitwise {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        if command == "list-expenses" { json!({"kind": "expenses", "local": true}) } else { json!({"kind": "people"}) }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "people" => {
                let (friends, groups) = tokio::join!(get("get_friends", "friends", prefs), get("get_groups", "groups", prefs));
                let (friends, groups) = (friends?, groups?);
                let friends = kit::array(&friends).iter().filter_map(|f| who("friend", f));
                let mut all: Vec<Value> = friends.chain(kit::array(&groups).iter().filter_map(|g| who("group", g))).collect();
                all.sort_by(|a, b| text(b, "at").cmp(text(a, "at")));
                screen["who"] = json!(all);
            }
            "add" => {
                let (me, tree) = tokio::join!(get("get_current_user", "user", prefs), get("get_categories", "categories", prefs));
                let me = me?;
                screen["me"] = me["id"].clone();
                screen["currency"] = json!(kit::first([kit::show(&me["default_currency"]), "USD".into()]));
                screen["categories"] = json!(categories(&tree?));
            }
            "edit" => {
                let (me, friends) = tokio::join!(get("get_current_user", "user", prefs), get("get_friends", "friends", prefs));
                screen["people"] = json!(people(&me?, &friends?, &screen["expense"]));
            }
            "expenses" => {
                let limit = LIMITS.iter().find(|l| **l == pref(prefs, "loadingLimit")).unwrap_or(&"250");
                let path = format!("get_expenses?limit={limit}");
                let (expenses, me, groups) = tokio::join!(get(&path, "expenses", prefs), get("get_current_user", "user", prefs), get("get_groups", "groups", prefs));
                screen["expenses"] = json!(kit::array(&expenses?).iter().filter_map(slim).collect::<Vec<_>>());
                screen["me"] = me?["id"].clone();
                let names: Map<String, Value> = kit::array(&groups?).iter().map(|g| (kit::show(&g["id"]), json!(kit::show(&g["name"])))).collect();
                screen["groups"] = json!(names);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "add" => Self::add(screen, view),
            "edit" => Self::edit(screen, view),
            "expenses" => Self::expenses(screen, view),
            "receipt" => {
                let url = web::safe_link(text(screen, "url")).unwrap_or_default().replace('(', "%28").replace(')', "%29");
                let actions = vec![view.action("Open Receipt in Browser", "open", url.as_str())];
                (format!("Receipt: {}", text(screen, "what")), kit::detail(&format!("![Receipt]({url})"), &[], actions))
            }
            _ => Self::people(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        match act.verb {
            "create" => Self::create(ctx, &act, screen).await,
            "save" => Self::save(ctx, &act, screen).await,
            "delete" => {
                let (id, what) = (kit::show(&act.data[0]), kit::show(&act.data[1]));
                let question = format!("\"{what}\" is deleted for everyone who shares it.");
                if !kit::confirm(ctx, "Delete this expense?", &question, "Delete").await? {
                    return Ok(After::Redraw);
                }
                post(&format!("delete_expense/{id}"), json!({}), act.prefs).await?;
                Ok(After::Done(Some(format!("Deleted \"{what}\""))))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Splitwise, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs_are_exact() {
        assert_eq!((cents("10").unwrap(), cents("1 234,5").unwrap(), cents("0.07").unwrap()), (1000, 123_450, 7));
        for bad in ["", "0", "-5", "1.234,567", "1.005", "abc", "💰", "9999999999999"] {
            assert!(cents(bad).is_err(), "{bad}");
        }
        assert_eq!((amount(7), amount(123_450)), ("0.07".into(), "1234.50".into()));
        for (cost, people) in [(1000, 3), (1, 2), (99_999, 7), (5, 5), (100, 1)] {
            let parts = split(cost, people);
            assert_eq!((parts.iter().sum::<i64>(), parts.len()), (cost, people));
            assert!(parts[0] - parts[people - 1] <= 1);
        }
    }

    #[test]
    fn the_payer_is_named_once() {
        let fields = shares(1001, 1, &[1, 2]);
        assert_eq!(fields.len(), 6);
        assert_eq!((&fields["users__0__paid_share"], &fields["users__0__owed_share"], &fields["users__1__owed_share"]), (&json!("10.01"), &json!("5.01"), &json!("5.00")));
        let other = shares(1000, 1, &[2]);
        assert_eq!((&other["users__0__owed_share"], &other["users__1__owed_share"], &other["users__1__paid_share"]), (&json!("0.00"), &json!("10.00"), &json!("0.00")));
    }

    #[test]
    fn only_simple_expenses_can_be_changed() {
        let expense = |users: Value| slim(&json!({"id": 1, "users": users})).unwrap();
        let user = |id: u64, paid: &str, owed: &str| json!({"user_id": id, "paid_share": paid, "owed_share": owed});
        assert!(can_change(&expense(json!([user(1, "10", "3.34"), user(2, "0", "3.33"), user(3, "0", "3.33")]))));
        assert!(can_change(&expense(json!([user(1, "10", "0"), user(2, "0", "10")]))));
        assert!(!can_change(&expense(json!([user(1, "5", "5"), user(2, "5", "5")]))));
        assert!(!can_change(&expense(json!([user(1, "10", "2"), user(2, "0", "8")]))));
        assert!(!can_change(&expense(json!([]))));
        assert!(slim(&json!({"id": 1, "deleted_at": "2026-01-01"})).is_none() && slim(&json!({})).is_none());
    }

    #[test]
    fn people_with_the_same_name_can_be_told_apart() {
        let anna = |id: u64| json!({"id": id, "first_name": "Анна", "last_name": null});
        let found = people(&anna(1), &json!([anna(2), anna(1), anna(3)]), &json!({"users": [{"id": 9, "name": "Bob"}]}));
        let names: Vec<String> = found.iter().map(|p| kit::show(&p["name"])).collect();
        assert_eq!(names, ["Анна", "Bob", "Анна (2)", "Анна (3)"]);
    }

    #[test]
    fn errors_of_any_shape_are_found() {
        assert_eq!(complaints(&json!({"base": ["Cost is wrong", {"x": "No"}]})), ["Cost is wrong", "No"]);
        assert!(complaints(&json!({})).is_empty() && complaints(&json!([])).is_empty() && complaints(&Value::Null).is_empty());
    }
}
