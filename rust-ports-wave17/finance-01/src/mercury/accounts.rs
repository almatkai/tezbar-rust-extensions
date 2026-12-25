//! Manage Accounts: every login with its accounts, Treasury and credit, and the wire details.
use super::{api::{self, Login, Mercury}, export, form, logins::{self, Balances}};
use crate::{kit::{self, text, Page, Row, View}, money, tray};
use chrono::Local;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// What the screen needs of a bank account.
fn details(account: &Value) -> Value {
    let mut row = logins::slim(account);
    for (name, from) in [("number", "accountNumber"), ("routing", "routingNumber"), ("owner", "legalBusinessName"), ("link", "dashboardLink")] {
        kit::set(&mut row, name, json!(ui::clean_line(text(account, from), 1000)));
    }
    row
}

fn group(login: &Login, balances: Option<Balances>, failure: Value) -> Value {
    let balances = balances.filter(Balances::known);
    let known = balances.is_some();
    let balances = balances.unwrap_or_default();
    let accounts: Vec<Value> = if balances.full.is_empty() { balances.accounts } else { balances.full.iter().map(details).collect() };
    json!({
        "id": login.id, "name": login.name, "kind": login.kind, "known": known, "at": balances.at,
        "accounts": accounts, "credit": balances.credit, "treasury": balances.treasury, "failure": failure,
    })
}

pub async fn load(ctx: &ExtensionContext, mercury: Mercury, logins: Vec<Login>, screen: &mut Value) {
    let mut kept = logins::kept(ctx).await;
    let jobs: Vec<_> = logins.into_iter().map(|login| (kept.remove(&login.id), login)).collect();
    let groups = kit::fan_out(jobs, 4, |(kept, login)| {
        let ctx = ctx.clone();
        async move {
            // With a saved value there is something to show meanwhile.
            let known = kept.as_ref().is_some_and(|kept| kept.treasury.is_some());
            match logins::refresh(&ctx, mercury, &login, Duration::from_secs(if known { 2 } else { 4 })).await {
                Ok(balances) => group(&login, Some(balances), Value::Null),
                Err(refusal) => group(&login, kept, refusal.json(&login, "the balances")),
            }
        }
    })
    .await;
    kit::set(screen, "groups", Value::Array(groups));
    tray::wake();
}

fn balance(account: &Value) -> i64 {
    account["balance"].as_i64().unwrap_or(0)
}

fn owed(account: &Value) -> i64 {
    balance(account).checked_abs().unwrap_or(i64::MAX)
}

fn total(amounts: impl Iterator<Item = i64>) -> String {
    money::sum(amounts).map_or_else(|| "?".into(), api::dollars)
}

fn wire_fields(account: &Value) -> Vec<(&'static str, String)> {
    vec![
        ("Beneficiary", text(account, "owner").into()),
        ("Account number", text(account, "number").into()),
        ("Routing (ABA)", text(account, "routing").into()),
        ("Account type", api::words(text(account, "kind"))),
    ]
}

fn wire_text(account: &Value, login: &str) -> String {
    let today = Local::now().format("%b %-d, %Y").to_string();
    api::aligned(&format!("Mercury wire details\n{} · {login}", text(account, "title")), &[wire_fields(account), vec![("Saved", today)]])
}

fn copies(account: &Value, view: &mut View) -> Vec<String> {
    vec![kit::copy(view, "Copy Account Number", text(account, "number"), "Copied Account Number"), kit::copy(view, "Copy Routing Number", text(account, "routing"), "Copied Routing Number")]
}

pub fn wire(screen: &Value, view: &mut View) -> Page {
    let (account, name) = (&screen["account"], text(screen, "name"));
    let title = text(account, "title");
    let words = wire_text(account, name);
    let mut actions = vec![kit::copy(view, "Copy Wire Details", &words, "Copied Wire Details")];
    actions.push(view.action("Save Wire Details", "save", json!({"base": format!("wire-details-{title}"), "ending": ".txt", "text": words, "noun": "Wire Details"})));
    kit::key(view, "s");
    actions.extend(copies(account, view));
    actions.extend(export::reveal(screen, view));
    let rows: Vec<String> = wire_fields(account).iter().map(|(label, value)| format!("| {label} | {} |", export::cell(value))).collect();
    let markdown = format!("# Wire Details\n\n**{}** · {}\n\n| | |\n|---|---|\n{}\n", ui::escape_markdown(title), ui::escape_markdown(name), rows.join("\n"));
    Page::new(format!("Wire Details · {title}"), kit::detail(&markdown, vec![], actions))
}

/// Actions for the login itself, at the end of every row.
fn login_actions(group: &Value, view: &mut View) -> Vec<String> {
    let (id, name) = (text(group, "id"), text(group, "name"));
    let mut actions = vec![kit::refresh(view), view.action("Add Account", "push", form("", ""))];
    kit::key(view, "n");
    actions.push(view.action(&format!("Update Token for {name}"), "push", form(id, name)));
    actions.push(kit::danger(view, &format!("Remove {name}"), "logout", json!({"id": id, "name": name})));
    actions
}

struct Drawing<'a> {
    group: &'a Value,
    left_out: &'a Value,
    shared: Vec<String>,
}

impl Drawing<'_> {
    fn count(&self, account: &Value, title: &str, view: &mut View) -> Vec<String> {
        if text(account, "status") != "active" {
            return vec![];
        }
        let out = kit::array(self.left_out).contains(&account["id"]);
        vec![view.action(if out { "Count in the Total" } else { "Leave Out of the Total" }, "count", json!({"id": account["id"], "title": title}))]
    }

    fn marks(&self, account: &Value, kind: &str, colour: &str) -> Vec<Value> {
        let status = text(account, "status");
        let mut marks = vec![];
        if status != "active" {
            marks.push(kit::tag(api::words(status), "secondaryText"));
        } else if kit::array(self.left_out).contains(&account["id"]) {
            marks.push(kit::note("Not in the total"));
        }
        marks.push(kit::tag(kind, colour));
        marks
    }

    fn account(&self, account: &Value, view: &mut View) -> Value {
        let (id, title, login) = (text(account, "id"), text(account, "title"), text(self.group, "id"));
        let (number, name) = (text(account, "number"), text(self.group, "name"));
        let mut actions = vec![view.action("View Transactions", "push", json!({"kind": "transactions", "server": true, "scope": "account", "login": login, "target": id, "name": title}))];
        if !number.is_empty() {
            actions.push(view.action("View Wire Details", "push", json!({"kind": "wire", "account": account, "name": name})));
        }
        actions.push(view.action("View Statements", "push", json!({"kind": "statements", "filter": id})));
        actions.push(view.action("View Cards", "push", json!({"kind": "cards", "login": login, "account": id, "name": title})));
        actions.extend(self.count(account, title, view));
        if !text(account, "link").is_empty() {
            actions.push(view.action("Open in Browser", "open", text(account, "link")));
            kit::key(view, "o");
        }
        if !number.is_empty() {
            actions.extend(copies(account, view));
            actions.push(kit::copy(view, "Copy Wire Details", &wire_text(account, name), "Copied Wire Details"));
        }
        actions.extend(self.shared.iter().cloned());
        let kind = api::words(text(account, "kind"));
        let last: String = number.chars().skip(number.chars().count().saturating_sub(4)).collect();
        let colour = if kind == "Checking" { "blue" } else { "green" };
        Row { id, title, subtitle: &api::dollars(balance(account)), icon: kit::glyph("$", colour), accessories: self.marks(account, &kind, colour), keywords: vec![last, name.into(), kind.clone()], actions }.build()
    }

    fn treasury(&self, account: &Value, view: &mut View) -> Value {
        let (id, login, amount) = (text(account, "id"), text(self.group, "id"), api::dollars(balance(account)));
        let mut actions = vec![];
        for (title, kind) in [("View Treasury", "treasury"), ("View Activity", "activity")] {
            actions.push(view.action(title, "push", json!({"kind": kind, "server": kind == "activity", "login": login, "account": account, "name": self.group["name"]})));
        }
        actions.push(view.action("View Statements", "push", json!({"kind": "statements", "filter": format!("treasury:{login}")})));
        actions.extend(self.count(account, "Treasury", view));
        actions.push(kit::copy(view, "Copy Balance", &amount, "Copied Balance"));
        actions.extend(self.shared.iter().cloned());
        let last = &account["return"];
        let gain = match (last["amount"].as_i64(), api::day(text(last, "month"))) {
            (Some(gain), Some(month)) => format!(" · {} in {}", api::signed(gain), month.format("%B")),
            _ => String::new(),
        };
        Row { id, title: "Treasury", subtitle: &format!("{amount}{gain}"), icon: kit::glyph("↗", "purple"), accessories: self.marks(account, "Treasury", "purple"), actions, ..Row::default() }.build()
    }

    fn credit(&self, account: &Value, view: &mut View) -> Value {
        let amount = api::dollars(owed(account));
        let mut actions = vec![kit::copy(view, "Copy Balance Owed", &amount, "Copied Balance Owed")];
        actions.extend(self.shared.iter().cloned());
        let subtitle = format!("{amount} owed · {} available", api::dollars(account["available"].as_i64().unwrap_or(0)));
        Row { id: text(account, "id"), title: "Mercury Credit", subtitle: &subtitle, icon: kit::glyph("▭", "orange"), accessories: self.marks(account, "Credit", "orange"), actions, ..Row::default() }.build()
    }
}

fn section(group: &Value, screen: &Value, view: &mut View) -> Value {
    let all = text(screen, "status") == "all";
    let visible = |name: &str| -> Vec<&Value> { kit::array(&group[name]).iter().filter(|account| all || text(account, "status") == "active").take(200).collect() };
    let (accounts, treasury, credit) = (visible("accounts"), visible("treasury"), visible("credit"));
    let mut heading = vec![ui::clean_line(text(group, "name"), 200), api::words(text(group, "kind"))];
    if group["known"] == true {
        heading.push(total(accounts.iter().chain(&treasury).map(|account| balance(account))));
        if credit.iter().any(|account| owed(account) > 0) {
            heading.push(format!("{} owed", total(credit.iter().map(|account| owed(account)))));
        }
    }
    let drawing = Drawing { group, left_out: &screen["choices"]["excluded"], shared: login_actions(group, view) };
    let mut rows = vec![];
    let failure = &group["failure"];
    if failure.is_object() {
        let mut row = super::failures(std::slice::from_ref(failure), view).pop().unwrap_or_default();
        row["props"]["id"] = json!(format!("failure-{}", text(group, "id")));
        if group["known"] == true {
            row["props"]["subtitle"] = json!(format!("{} · Balances from {}", text(failure, "message"), api::date_time(text(group, "at"))));
        }
        let mut actions = kit::array(&row["props"]["actionIds"]).to_vec();
        actions.extend(drawing.shared.iter().map(|id| json!(id)));
        row["props"]["actionIds"] = Value::Array(actions);
        rows.push(row);
    }
    rows.extend(accounts.into_iter().map(|account| drawing.account(account, view)));
    if group["known"] == true && group["treasury"].is_null() && failure.is_null() {
        let id = format!("treasury-{}", text(group, "id"));
        rows.push(Row { id: &id, title: "Treasury", subtitle: "Mercury is still fetching the balance. Refresh in a moment.", icon: kit::glyph("↗", "purple"), actions: drawing.shared.clone(), ..Row::default() }.build());
    }
    rows.extend(treasury.into_iter().map(|account| drawing.treasury(account, view)));
    rows.extend(credit.into_iter().map(|account| drawing.credit(account, view)));
    if rows.is_empty() {
        let id = format!("none-{}", text(group, "id"));
        rows.push(Row { id: &id, title: "No Active Accounts", subtitle: "Switch the filter to All Accounts to see the rest.", actions: drawing.shared, ..Row::default() }.build());
    }
    heading.retain(|part| !part.is_empty());
    ui::section(&heading.join(" · "), rows)
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let status = if text(screen, "status") == "all" { "all" } else { "active" };
    let menu = view.dropdown("Filter by Status", status, "status", [("active", "Active Accounts"), ("all", "All Accounts")].into_iter());
    let sections = kit::array(&screen["groups"]).iter().take(50).map(|group| section(group, screen, view)).collect();
    Page::new("Mercury Accounts", kit::list(sections, json!({"searchBarPlaceholder": "Search accounts", "searchBarAccessory": menu})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_details_are_ready_to_paste() {
        let account = details(&json!({"id": "a", "name": "Mercury Checking", "kind": "checking", "status": "active", "accountNumber": "00123", "routingNumber": "091", "legalBusinessName": "Мост | LLC"}));
        let words = wire_text(&account, "Shop");
        assert!(words.starts_with("Mercury wire details\nMercury Checking · Shop\n\nBeneficiary      Мост | LLC\nAccount number   00123\n"), "{words}");
        assert_eq!(total([i64::MAX, 1].into_iter()), "?");
    }

    #[test]
    fn unknown_balances_are_no_zero() {
        let login = Login { id: "l".into(), token: "secret".into(), org: "o".into(), name: "Shop".into(), kind: "business".into() };
        let group = group(&login, Some(Balances { treasury: Some(vec![]), ..Balances::default() }), Value::Null);
        assert!(group["known"] == false && !group.to_string().contains("secret"));
        let heading = section(&group, &json!({}), &mut View::default())["props"]["title"].clone();
        assert_eq!(heading, "Shop · Business");
    }
}
