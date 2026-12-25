//! The menu bar item: balances of all logins, also without a connection.
use super::{api::{self, Login, Mercury}, logins::{self, Balances as Known}, CHOICES};
use crate::{kit::{self, text}, money, tray::{Menu, Source}};
use serde_json::{json, Value};
use std::{sync::atomic::{AtomicBool, Ordering}, time::Duration};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

pub struct Balances;

/// Set by "Refresh Now": the saved balances do not count for the next drawing.
static FORCE: AtomicBool = AtomicBool::new(false);

/// Counts an account in the total, or leaves it out. Answers with what is so now and all choices.
pub async fn count(ctx: &ExtensionContext, id: &str) -> Result<(bool, Value), String> {
    let id = json!(id);
    kit::change(ctx, CHOICES, move |saved| {
        let mut out = kit::array(&saved["excluded"]).to_vec();
        let counted = out.contains(&id);
        if counted {
            out.retain(|known| *known != id);
        } else {
            out.push(id);
        }
        kit::set(saved, "excluded", Value::Array(out));
        Ok((counted, saved.clone()))
    })
    .await
}

struct State {
    login: Login,
    balances: Option<Known>,
    /// Whether the token was rejected, and why the refresh failed.
    failure: Option<(bool, String)>,
}

fn cents(account: &Value) -> i64 {
    account["balance"].as_i64().unwrap_or(0)
}

impl State {
    /// Active accounts that hold money. Credit is owed, so it is never among them.
    fn cash(&self) -> Vec<(&Value, bool)> {
        let Some(balances) = &self.balances else { return vec![] };
        let active = |account: &&Value| text(account, "status") == "active";
        let bank = balances.accounts.iter().filter(active).map(|account| (account, true));
        bank.chain(balances.treasury.iter().flatten().filter(active).map(|account| (account, false))).collect()
    }

    /// A total without Treasury would look like the whole balance, so there is none.
    fn total(&self, left_out: &[Value]) -> Option<i64> {
        self.balances.as_ref()?.treasury.as_ref()?;
        money::sum(self.cash().into_iter().filter(|(account, _)| !left_out.contains(&account["id"])).map(|(account, _)| cents(account)))
    }
}

/// The account without the "Mercury" that starts most names.
fn short(title: &str) -> &str {
    title.strip_prefix("Mercury ").map(str::trim).filter(|rest| !rest.is_empty()).unwrap_or(title)
}

fn build(states: &[State], choices: &Value) -> Menu {
    let left_out = kit::array(&choices["excluded"]);
    let shows = choices["showBalance"] == true;
    let mut menu = Menu::named("Mercury balances");
    if states.is_empty() {
        menu.action("Add a Mercury Account…", json!({"manage": true}));
        return menu;
    }
    let total = states.iter().map(|state| state.total(left_out)).collect::<Option<Vec<_>>>().and_then(money::sum);
    if let Some(total) = total.filter(|_| shows) {
        menu.title = api::whole(total);
        // The notification area of Windows shows no text, only this.
        menu.tooltip = format!("Mercury balances · {}", api::whole(total));
    }
    for state in states {
        if let Some((true, message)) = &state.failure {
            menu.label(&format!("Mercury rejected the token for {}", state.login.name));
            menu.label(message);
            menu.action("Update Token in Manage Accounts…", json!({"manage": true}));
            menu.separator();
        }
    }
    if states.iter().any(|state| matches!(state.failure, Some((false, _)))) {
        menu.label("Mercury could not be reached. These balances may be old.");
    }
    for state in states {
        let Some(balances) = &state.balances else { continue };
        let name = &state.login.name;
        menu.label(&state.total(left_out).map_or_else(|| name.clone(), |total| format!("{name} · {}", api::dollars(total))));
        for (account, bank) in state.cash() {
            let click = if bank { json!({"filter": format!("{}:{}", state.login.id, text(account, "id"))}) } else { json!({"manage": true}) };
            menu.action(&format!("{} · {}", short(text(account, "title")), api::dollars(cents(account))), click);
        }
        if balances.treasury.is_none() {
            menu.label("Treasury is not loaded yet");
        }
        for account in balances.credit.iter().filter(|account| text(account, "status") == "active") {
            menu.action(&format!("Credit · {} owed", api::dollars(cents(account).saturating_abs())), json!({"manage": true}));
        }
        menu.separator();
    }
    let several = states.len() > 1;
    let accounts: Vec<_> = states.iter().flat_map(|state| state.cash().into_iter().map(move |(account, _)| (&state.login.name, account))).collect();
    if !accounts.is_empty() {
        menu.label("Count in the Total");
        for (login, account) in accounts {
            let title = short(text(account, "title"));
            menu.choice(&if several { format!("{title} · {login}") } else { title.to_owned() }, !left_out.contains(&account["id"]), json!({"count": account["id"]}));
        }
        menu.separator();
    }
    menu.choice("Show the Total in the Menu Bar", shows, json!({"show": !shows}));
    menu.action("Search Transactions…", json!({"filter": ""}));
    let oldest = states.iter().filter_map(|state| state.balances.as_ref()).map(|balances| balances.at.as_str()).min();
    if let Some(at) = oldest {
        menu.label(&format!("Updated {}", api::date_time(at)));
    }
    menu
}

fn age(preferences: &Value) -> Duration {
    Duration::from_secs(60 * match text(preferences, "refreshInterval") {
        "10m" => 10,
        "12h" => 12 * 60,
        "24h" => 24 * 60,
        _ => 60,
    })
}

impl Source for Balances {
    const KEY: &'static str = "menu-bar-balance";
    const NAME: &'static str = "Mercury";

    /// Often enough for every interval. Mercury is only asked when the saved balances are too old.
    fn every(_preferences: &Value) -> Duration {
        Duration::from_secs(600)
    }

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let (force, limit) = (FORCE.swap(false, Ordering::Relaxed), age(preferences));
        let mercury = Mercury::new(preferences);
        let logins = logins::saved(ctx).await?;
        let mut kept = logins::kept(ctx).await;
        let jobs: Vec<_> = logins.into_iter().map(|login| (kept.remove(&login.id).filter(Known::known), login)).collect();
        let states = kit::fan_out(jobs, 4, |(kept, login)| {
            let ctx = ctx.clone();
            async move {
                if !force && kept.as_ref().is_some_and(|kept| kept.fresh(limit)) {
                    return State { login, balances: kept, failure: None };
                }
                match logins::refresh(&ctx, mercury, &login, Duration::from_secs(4)).await {
                    Ok(balances) => State { login, balances: Some(balances), failure: None },
                    Err(refusal) => State { login, balances: kept, failure: Some((refusal.status == 401, refusal.message)) },
                }
            }
        })
        .await;
        // Read after the slow part, so a choice made meanwhile is not undone in the menu.
        Ok(build(&states, &sdk::read_store(ctx, CHOICES).await?))
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        if data["manage"] == true {
            return kit::launch(ctx, "view-transactions", json!({})).await;
        }
        if let Some(id) = data["count"].as_str() {
            return count(ctx, id).await.map(|_| ());
        }
        if data["show"].is_boolean() {
            return kit::remember(ctx, CHOICES, "showBalance", data["show"].clone()).await;
        }
        kit::launch(ctx, "search-transactions", json!({"filter": data["filter"]})).await
    }

    fn forget() {
        FORCE.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str, treasury: Option<Vec<Value>>) -> State {
        let account = |id: &str, status: &str, balance: i64| json!({"id": id, "status": status, "title": "Mercury Checking", "balance": balance});
        let balances = Known { accounts: vec![account("a", "active", 100_050), account("b", "archived", 7)], credit: vec![account("c", "active", -500)], treasury, at: "2026-01-05T12:00:00Z".into(), full: vec![] };
        State { login: Login { id: name.into(), token: "secret".into(), org: String::new(), name: name.into(), kind: String::new() }, balances: Some(balances), failure: None }
    }

    #[test]
    fn a_total_is_only_shown_when_everything_is_known() {
        let treasury = Some(vec![json!({"id": "t", "status": "active", "title": "Treasury", "balance": 1_000_000})]);
        let on = json!({"showBalance": true});
        assert_eq!(build(&[state("Дом", treasury.clone())], &on).title, "$11,001");
        assert_eq!(build(&[state("A", treasury.clone())], &json!({"showBalance": true, "excluded": ["t"]})).title, "$1,001");
        assert_eq!(build(&[state("A", treasury.clone()), state("B", None)], &on).title, "");
        assert_eq!(build(&[state("A", treasury)], &json!({})).title, "");
        assert_eq!(build(&[], &on).tooltip, "Mercury balances");
    }

    #[test]
    fn names_and_intervals() {
        assert_eq!([short("Mercury Checking"), short("Mercury "), short("Мост")], ["Checking", "Mercury ", "Мост"]);
        assert_eq!([age(&json!({"refreshInterval": "24h"})), age(&json!(null))].map(|time| time.as_secs()), [86_400, 3_600]);
    }
}
