//! Mercury bank accounts: balances, transactions, cards, statements and Treasury. Read only.
mod accounts;
mod api;
mod cards;
mod export;
mod logins;
mod menu;
mod payments;
mod statements;
mod treasury;

use crate::{
    files,
    kit::{self, text, After, App, Fault, Page, Row, View},
    tray::{self, Source},
};
use api::Mercury;
pub use menu::Balances;
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Filters and other choices that are remembered. Nothing in there is private.
const CHOICES: &str = "choices";

struct Bank {
    mercury: Mercury,
    /// The token older versions kept in the settings.
    old: String,
    command: String,
}

/// Remembers a choice, and shows it on this screen at once.
async fn choose(ctx: &ExtensionContext, screen: &mut Value, name: &'static str, value: Value) -> Result<(), String> {
    kit::remember(ctx, CHOICES, name, value.clone()).await?;
    let mut choices = kit::take(screen, "choices");
    kit::set(&mut choices, name, value);
    kit::set(screen, "choices", choices);
    Ok(())
}

fn form(login: &str, name: &str) -> Value {
    json!({"kind": "login", "login": login, "name": name})
}

/// The first screen while no account is connected.
fn setup(view: &mut View) -> Page {
    let actions = vec![view.action("Add Account", "push", form("", "")), view.action("Open Mercury Token Settings", "open", api::TOKENS), kit::refresh(view)];
    let empty = ui::empty("List.EmptyView", "Add a Mercury Account", "Create a Read Only token in Mercury and paste it here. Personal and business accounts each need their own.", &actions);
    Page::new("Mercury", kit::list(vec![empty], json!({})))
}

/// One row for everything that could not be loaded.
fn failures(failures: &[Value], view: &mut View) -> Vec<Value> {
    let row = |(index, failure): (usize, &Value)| {
        let (name, auth) = (text(failure, "name"), failure["auth"] == true);
        let first = if auth { view.action("Update Token", "push", form(text(failure, "login"), name)) } else { view.action("Try Again", "refresh", Value::Null) };
        let title = if auth { format!("Mercury rejected the token for {name}") } else { format!("Could not load {} of {name}", text(failure, "what")) };
        let actions = vec![first, view.action("Open Mercury Token Settings", "open", api::TOKENS)];
        Row { id: &format!("failure-{index}"), title: &title, subtitle: text(failure, "message"), icon: kit::glyph("⚠", "red"), actions, ..Row::default() }.build()
    };
    failures.iter().take(50).enumerate().map(row).collect()
}

fn login_page(screen: &Value, view: &mut View) -> Page {
    let name = text(screen, "name");
    let new = name.is_empty();
    let actions = vec![view.submit(if new { "Add Account" } else { "Update Token" }, "login", Value::Null), view.action("Open Mercury Token Settings", "open", api::TOKENS)];
    let hint = if new { "Paste a Read Only token to add an account.".to_owned() } else { format!("Paste a new Read Only token for {name}.") };
    let field = kit::field("PasswordField", "token", "API Token", screen, Value::Null, json!({"placeholder": "secret-token:mercury_production_…"}));
    let title = if new { "Add Mercury Account".to_owned() } else { format!("Update Token for {name}") };
    Page::new(title, kit::form(vec![field, kit::describe("", &hint)], actions))
}

impl Bank {
    async fn sign_in(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let token = text(&payload["formValues"], "token").trim();
        if token.is_empty() {
            return Err(kit::invalid(screen, payload, &[("token".into(), "Paste an API token first".into())]));
        }
        kit::typed(screen, payload);
        let replacing = match text(screen, "login") {
            "" => None,
            id => Some(logins::one(ctx, id).await?),
        };
        let (name, known) = logins::add(ctx, self.mercury, token, replacing.as_ref()).await.map_err(|refusal| Fault::titled("Token Not Accepted", refusal.message))?;
        Ok(After::Done(if known { "Account Updated" } else { "Account Added" }.into(), name))
    }

    async fn sign_out(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let name = text(data, "name");
        let question = "Its token and saved balances are deleted from Tezbar. The token stays valid in Mercury until you revoke it there.";
        if !kit::confirm(ctx, &format!("Remove {name}?"), question, "Remove").await? {
            return Ok(After::Redraw);
        }
        logins::remove(ctx, text(data, "id")).await?;
        Ok(After::Changed("Account Removed".into(), name.into()))
    }
}

impl App for Bank {
    fn home(&self, payload: &Value) -> Value {
        let context = &payload["launchContext"];
        match self.command.as_str() {
            "search-transactions" => json!({"kind": "transactions", "server": true, "scope": "all", "filter": ui::clean_line(text(context, "filter"), 300)}),
            "view-cards" => json!({"kind": "cards"}),
            "view-statements" => json!({"kind": "statements", "filter": ui::clean_line(text(context, "accountId"), 300)}),
            _ => json!({"kind": "accounts"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if matches!(kind.as_str(), "login" | "payment" | "wire") {
            return Ok(());
        }
        kit::set(screen, "choices", sdk::read_store(ctx, CHOICES).await?);
        let mut logins = logins::all(ctx, self.mercury, &self.old).await?;
        kit::set(screen, "setup", json!(logins.is_empty()));
        if logins.is_empty() {
            return Ok(());
        }
        let own = text(screen, "login");
        if !own.is_empty() {
            logins.retain(|login| login.id == own);
            if logins.is_empty() {
                return Err(Fault::titled("Account Removed", "This Mercury account was removed from Tezbar."));
            }
        }
        match kind.as_str() {
            "transactions" => payments::load(self.mercury, logins, screen).await,
            "cards" => cards::load(self.mercury, logins, screen).await,
            "statements" => return statements::load(ctx, self.mercury, logins, screen).await,
            "treasury" | "activity" => return treasury::load(self.mercury, &logins, screen).await,
            _ => accounts::load(ctx, self.mercury, logins, screen).await,
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["setup"] == true {
            return setup(view);
        }
        match text(screen, "kind") {
            "login" => login_page(screen, view),
            "payment" => payments::details(screen, view),
            "wire" => accounts::wire(screen, view),
            "transactions" => payments::page(screen, view),
            "cards" => cards::page(screen, view),
            "statements" => statements::page(screen, view),
            "treasury" => treasury::page(screen, view),
            "activity" => treasury::activity(screen, view),
            _ => accounts::page(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = payload["formValues"]["value"].clone();
        match verb {
            "login" => return self.sign_in(ctx, payload, screen).await,
            "logout" => return self.sign_out(ctx, &data).await,
            "reveal" => {
                files::reveal(ctx, Path::new(data.as_str().unwrap_or_default())).await?;
                return Ok(After::Stay);
            }
            "status" => kit::set(screen, "status", value),
            "filter" => {
                kit::set(screen, "filter", if data.is_string() { data } else { value });
                kit::set(screen, "limit", Value::Null);
                // A filter of transactions is asked of Mercury, and so are documents of Treasury.
                let asks = text(screen, "kind") == "transactions" || statements::missing(screen);
                return Ok(if asks { After::Reload } else { After::Redraw });
            }
            "card-status" => choose(ctx, screen, "cardStatus", value).await?,
            "activity-filter" => choose(ctx, screen, "activity", value).await?,
            "range" => choose(ctx, screen, "range", data).await?,
            "sidebar" => {
                let on = screen["choices"]["sidebar"] == true;
                choose(ctx, screen, "sidebar", json!(!on)).await?;
            }
            "treasury-sidebar" => {
                let hidden = screen["choices"]["treasurySidebar"] == false;
                choose(ctx, screen, "treasurySidebar", json!(hidden)).await?;
            }
            "count" => {
                let (counted, saved) = menu::count(ctx, text(&data, "id")).await?;
                kit::set(screen, "choices", saved);
                tray::wake();
                let title = if counted { "Counts in the Total" } else { "Left Out of the Total" };
                return Ok(After::Said(title.into(), text(&data, "title").into()));
            }
            "download" | "read" | "year" => return statements::act(ctx, self.mercury, verb, &data, screen).await,
            _ => return payments::act(ctx, verb, &data, screen).await,
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let bank = Bank { mercury: Mercury::new(preferences), old: text(preferences, "apiKey").into(), command: command.into() };
    if command != Balances::KEY {
        return kit::serve(&bank, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    logins::all(ctx, bank.mercury, &bank.old).await?;
    let kept = ["refreshInterval", "verboseLogging", "strictRedaction"].map(|name| (name.to_owned(), preferences[name].clone()));
    tray::enable::<Balances>(ctx, Value::Object(kept.into_iter().collect())).await
}
