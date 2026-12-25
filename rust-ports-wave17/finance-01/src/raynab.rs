//! Budgets of YNAB: transactions, accounts, categories and what is still to be reviewed.
mod api;
mod entry;
mod payments;
mod plan;

use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    money, secrets,
    tray::{self, Menu, Source},
};
use api::Ynab;
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Raynab {
    ynab: Ynab,
    command: String,
}

fn budgets(screen: &Value, view: &mut View) -> Page {
    let active = text(&screen["budget"], "id");
    let mut rows = vec![];
    for budget in kit::array(&screen["budgets"]).iter().take(kit::ROWS) {
        let id = kit::id(&budget["id"]);
        let actions = vec![view.action("Select Budget", "select", api::choice(budget)), view.action("Open in YNAB", "open", api::site(&json!({"id": id}), "")), kit::refresh(view)];
        let accessories = if id == active { vec![kit::tag("Active", "green")] } else { vec![] };
        rows.push(Row { id: &id, title: text(budget, "name"), subtitle: text(&budget["currency_format"], "iso_code"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = vec![kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Budgets", "Create a budget in YNAB, then refresh.", &actions));
    }
    Page::new(if active.is_empty() { "Choose a Budget First" } else { "Budgets" }, kit::list(rows, json!({"searchBarPlaceholder": "Search budgets"})))
}

fn accounts(screen: &Value, view: &mut View) -> Page {
    let budget = &screen["budget"];
    let style = api::style(budget);
    let mut rows = vec![];
    for account in kit::array(&screen["rows"]).iter().take(500) {
        let (id, name) = (kit::id(&account["id"]), ui::clean_line(text(account, "name"), 200));
        let mut actions = vec![view.action("Show Related Transactions", "push", json!({"kind": "transactions", "server": true, "query": format!("account:{}", name.to_lowercase())}))];
        actions.push(view.action("Create New Transaction", "push", json!({"kind": "entry", "mode": "create", "account": id})));
        kit::key(view, "n");
        actions.push(view.action("Open in YNAB", "open", api::site(budget, &id)));
        actions.push(kit::refresh(view));
        let link = match (account["direct_import_linked"] == true, account["direct_import_in_error"] == true) {
            (true, true) => vec![kit::tag("Import Error", "red")],
            (true, false) => vec![kit::tag("Linked", "green")],
            _ => vec![],
        };
        let mut accessories = if account["closed"] == true { vec![kit::note("Closed")] } else { vec![] };
        accessories.push(kit::note(money::write(account["balance"].as_i64().unwrap_or(0), &style)));
        accessories.extend(link);
        let on = account["on_budget"] == true;
        rows.push(Row { id: &id, title: &name, subtitle: if on { "" } else { "Tracking" }, icon: kit::glyph("●", if on { "green" } else { "red" }), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let actions = vec![view.action("Open in YNAB", "open", api::site(budget, "")), kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Accounts", "Add an account to this budget in YNAB, then refresh.", &actions));
    }
    Page::new(format!("Accounts of {}", text(budget, "name")), kit::list(rows, json!({"searchBarPlaceholder": "Search accounts"})))
}

impl Raynab {
    /// Fetches the transactions of a period. When there are none, longer periods are tried.
    async fn transactions(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let budget = screen["budget"].clone();
        if text(screen, "type") == "scheduled" {
            let mut rows = self.ynab.list(&api::path(&budget, "/scheduled_transactions"), "scheduled_transactions").await?;
            rows.sort_by_key(|row| text(row, "date_next").to_owned());
            kit::set(screen, "scheduled", Value::Array(rows));
            return Ok(());
        }
        let patch = kit::take(screen, "patch");
        if patch.is_object() && !self.ynab.quick && screen["rows"].is_array() {
            if let Some(rows) = screen.get_mut("rows").and_then(Value::as_array_mut) {
                payments::patch(rows, patch);
            }
            return Ok(());
        }
        let wish = Some(text(&budget, "period")).filter(|period| api::PERIODS.contains(period)).unwrap_or("month");
        kit::set(screen, "empty-period", Value::Null);
        for period in api::PERIODS.into_iter().skip_while(|period| *period != wish) {
            let since = api::since(period, api::today()).to_string();
            let rows = self.ynab.list(&api::path(&budget, &format!("/transactions?since_date={since}")), "transactions").await?;
            let last = !rows.is_empty() || period == "year";
            kit::set(screen, "rows", Value::Array(rows));
            kit::set(screen, "period", json!(period));
            if last {
                break;
            }
            kit::set(screen, "empty-period", json!(wish));
        }
        let found = text(screen, "period").to_owned();
        if found != wish {
            kit::remember(ctx, api::STORE, "period", json!(found)).await?;
        }
        Ok(())
    }

    /// Marks a transaction as reviewed. One without a category goes to the form first.
    async fn approve(&self, ctx: &ExtensionContext, row: Value, screen: &mut Value) -> Result<After, Fault> {
        if row["category_id"].is_null() && !payments::is_split(&row) && !payments::is_transfer(&row) {
            return Ok(edit(row));
        }
        let budget = &screen["budget"];
        if !kit::confirm(ctx, "Approve This Transaction?", &format!("{} is marked as reviewed.", sentence(&row, budget)), "Approve").await? {
            return Ok(After::Redraw);
        }
        let path = api::path(budget, &format!("/transactions/{}", api::segment(text(&row, "id"))));
        let mut answer = self.ynab.change(Method::PUT, &path, Some(json!({"transaction": {"approved": true}}))).await?;
        kit::set(screen, "patch", kit::take(&mut answer, "transaction"));
        tray::wake();
        Ok(After::Changed("Transaction Approved".into(), String::new()))
    }

    async fn delete(&self, ctx: &ExtensionContext, row: Value, screen: &mut Value) -> Result<After, Fault> {
        let budget = &screen["budget"];
        let other = if payments::is_transfer(&row) { " The other side of this transfer goes too." } else { "" };
        if !kit::confirm(ctx, "Delete This Transaction?", &format!("{} is deleted from YNAB.{other}", sentence(&row, budget)), "Delete").await? {
            return Ok(After::Redraw);
        }
        let id = kit::id(&row["id"]);
        self.ynab.change(Method::DELETE, &api::path(budget, &format!("/transactions/{}", api::segment(&id))), None).await?;
        kit::set(screen, "patch", json!({"id": id, "deleted": true}));
        tray::wake();
        Ok(After::Changed("Transaction Deleted".into(), String::new()))
    }

    /// Changes the amount assigned to a category this month.
    async fn assign(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (budget, category) = (screen["budget"].clone(), screen["category"].clone());
        let style = api::style(&budget);
        let amount = money::typed(text(&payload["formValues"], "budgeted"), &style).map_err(|error| kit::invalid(screen, payload, &[("budgeted".into(), error)]))?;
        kit::typed(screen, payload);
        let old = money::write(category["budgeted"].as_i64().unwrap_or(0), &style);
        let (new, name) = (money::write(amount, &style), ui::clean_line(text(&category, "name"), 200));
        if new == old {
            return Err(Fault::titled("Same Amount", format!("{name} already has {old}.")));
        }
        // YNAB counts months in UTC.
        let today = Utc::now().date_naive();
        let question = format!("The budget of {name} for {} changes from {old} to {new}.", today.format("%B %Y"));
        if !kit::confirm(ctx, "Change the Budget?", &question, "Change").await? {
            return Ok(After::Redraw);
        }
        let path = api::path(&budget, &format!("/months/{}/categories/{}", api::month(today), api::segment(text(&category, "id"))));
        self.ynab.change(Method::PATCH, &path, Some(json!({"category": {"budgeted": amount}}))).await?;
        Ok(After::Done("Budget Changed".into(), format!("{name}: {new}")))
    }
}

fn edit(row: Value) -> After {
    After::Push(json!({"kind": "entry", "mode": "edit", "source": row}))
}

/// "-$5.00 · Shop · Checking · January 5, 2026".
fn sentence(row: &Value, budget: &Value) -> String {
    let amount = money::write(payments::milli(row), &api::style(budget));
    format!("{amount} · {} · {} · {}", payments::payee(row), ui::clean_line(text(row, "account_name"), 200), api::long(text(row, "date")))
}

impl App for Raynab {
    fn home(&self, payload: &Value) -> Value {
        let context = &payload["launchContext"];
        match self.command.as_str() {
            "activeBudget" => json!({"kind": "budgets"}),
            "accounts" => json!({"kind": "accounts"}),
            "budget" => json!({"kind": "budget"}),
            "transaction" => json!({"kind": "entry", "mode": "create"}),
            "scheduleTransaction" => json!({"kind": "entry", "mode": "schedule"}),
            _ => json!({
                "kind": "transactions", "server": true, "query": ui::clean_line(text(context, "search"), 300),
                "type": if context["filter"]["key"] == "unreviewed" { "unreviewed" } else { "" },
            }),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if kit::still_there(screen) {
            return Ok(());
        }
        tray::follow(ctx, json!({"token": self.ynab.token}), json!({})).await?;
        let budget = api::active(ctx).await?;
        kit::set(screen, "budget", budget.clone());
        let kind = text(screen, "kind").to_owned();
        // Everything else needs a budget, so without one the choice comes first.
        kit::set(screen, "choose", json!(kind == "budgets" || budget.is_null()));
        if screen["choose"] == true {
            let found = self.ynab.list("/budgets", "budgets").await?;
            kit::set(screen, "budgets", Value::Array(found));
            return Ok(());
        }
        match kind.as_str() {
            "transactions" => return self.transactions(ctx, screen).await,
            "entry" => return entry::load(&self.ynab, screen).await,
            "month" => {
                let mut answer = self.ynab.get(&api::path(&budget, "/months/current")).await?;
                kit::set(screen, "data", kit::take(&mut answer, "month"));
            }
            "budget" => {
                let rows = self.ynab.list(&api::path(&budget, "/categories"), "category_groups").await?;
                kit::set(screen, "rows", Value::Array(rows));
                kit::set(screen, "month", json!(api::month(Utc::now().date_naive())));
            }
            "accounts" => {
                let rows = self.ynab.list(&api::path(&budget, "/accounts"), "accounts").await?;
                kit::set(screen, "rows", Value::Array(rows));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["choose"] == true {
            return budgets(screen, view);
        }
        match text(screen, "kind") {
            "entry" => entry::draw(screen, view),
            "month" => plan::month(screen, view),
            "category" => plan::form(screen, view),
            "budget" => plan::page(screen, view),
            "accounts" => accounts(screen, view),
            _ => payments::page(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let find = |screen: &Value| kit::array(&screen["rows"]).iter().find(|row| row["id"] == data).cloned().ok_or(Fault::titled("Not Found", "This transaction is no longer in the list. Refresh."));
        match verb {
            "select" => {
                let (name, same) = (text(&data, "name").to_owned(), data["id"] == screen["budget"]["id"]);
                let period = screen["budget"]["period"].clone();
                let mut choice = data;
                kit::set(&mut choice, "period", period);
                kit::change(ctx, api::STORE, move |saved| {
                    *saved = choice;
                    Ok(())
                })
                .await?;
                tray::wake();
                let title = if same { "Already the Active Budget" } else { "Active Budget Changed" };
                Ok(After::Changed(title.into(), name))
            }
            "detail" | "flags" | "progress" => {
                let on = screen[verb] == true;
                kit::set(screen, verb, json!(!on));
                Ok(After::Redraw)
            }
            "type" => {
                let kind = text(&payload["formValues"], "value").to_owned();
                kit::set(screen, "type", json!(if kind == "all" { "" } else { &kind }));
                kit::set(screen, "limit", Value::Null);
                Ok(if kind == "scheduled" { After::Reload } else if screen["rows"].is_array() { After::Redraw } else { After::Reload })
            }
            "arrange" => {
                let (field, value) = (data[0].as_str().unwrap_or_default(), &data[1]);
                if field == "period" {
                    let period = value.as_str().unwrap_or("month").to_owned();
                    kit::remember(ctx, api::STORE, "period", json!(period)).await?;
                    return Ok(After::Reload);
                }
                // The same choice again takes it back.
                let new = if screen[field] == *value { Value::Null } else { value.clone() };
                kit::set(screen, field, new);
                Ok(After::Redraw)
            }
            "edit" => find(screen).map(edit),
            "approve" => {
                let row = find(screen)?;
                self.approve(ctx, row, screen).await
            }
            "delete" => {
                let row = find(screen)?;
                self.delete(ctx, row, screen).await
            }
            "assign" => self.assign(ctx, payload, screen).await,
            "submit" => entry::submit(&self.ynab, ctx, payload, screen).await,
            _ => Ok(entry::changed(&self.ynab, verb, payload, screen)),
        }
    }
}

/// The menu bar item with the transactions that wait for a review.
pub struct Unreviewed;

fn menu(rows: &[Value]) -> Menu {
    let waiting: Vec<&Value> = rows.iter().filter(|row| row["approved"] != true).collect();
    let mut menu = Menu::named(&format!("{} to review", kit::count(waiting.len(), "transaction")));
    if waiting.is_empty() {
        menu.action("View All Transactions", json!({"context": {}}));
        return menu;
    }
    menu.action("Review All Transactions", json!({"context": {"filter": {"key": "unreviewed"}}}));
    let mut accounts: Vec<(String, usize)> = vec![];
    for row in waiting {
        let name = ui::clean_line(text(row, "account_name"), 200);
        match accounts.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => accounts.push((name, 1)),
        }
    }
    for (name, count) in accounts {
        menu.label(&name);
        menu.action(&format!("Review {}", kit::count(count, "transaction")), json!({"context": {"search": format!("account:{}", name.to_lowercase()), "filter": {"key": "unreviewed"}}}));
    }
    menu
}

impl Source for Unreviewed {
    const KEY: &'static str = "unreviewed";
    const NAME: &'static str = "Unreviewed Transactions";

    fn every(_preferences: &Value) -> Duration {
        Duration::from_secs(2 * 3600)
    }

    async fn build(ctx: &ExtensionContext, _preferences: &Value) -> Result<Menu, String> {
        let access = secrets::load(ctx, tray::VAULT).await?;
        let ynab = Ynab::new(&json!({"apiToken": access["token"]}));
        let budget = api::active(ctx).await?;
        if !ynab.token.is_empty() && budget.is_null() {
            return Err("Choose a budget with “Select Active Budget” first".into());
        }
        let since = api::since("month", api::today());
        Ok(menu(&ynab.list(&api::path(&budget, &format!("/transactions?since_date={since}")), "transactions").await?))
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        kit::launch(ctx, "transactions", data["context"].clone()).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Raynab { ynab: Ynab::new(&payload["preferences"]), command: command.into() };
    if command != Unreviewed::KEY {
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    tray::keep(ctx, json!({"token": app.ynab.token})).await?;
    tray::enable::<Unreviewed>(ctx, json!({})).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_counts_by_account() {
        let row = |account: &str, approved: bool| json!({"account_name": account, "approved": approved});
        let menu = menu(&[row("Дом", false), row("Дом", false), row("Bank", false), row("Bank", true)]);
        assert_eq!(menu.tooltip, "3 transactions to review");
        assert_eq!(super::menu(&[row("Bank", true)]).tooltip, "0 transactions to review");
        assert!(super::menu(&[]) == super::menu(&[row("x", true)]));
    }

    #[test]
    fn a_transaction_in_one_line() {
        let row = json!({"amount": -5_000, "payee_name": "Кафе", "account_name": "Bank", "date": "2026-01-05"});
        assert_eq!(sentence(&row, &api::dollars()), "-$5.00 · Кафе · Bank · January 5, 2026");
    }
}
