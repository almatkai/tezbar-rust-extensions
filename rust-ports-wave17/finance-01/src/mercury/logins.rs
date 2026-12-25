//! The organizations added in Manage Accounts and the last balances of each, kept encrypted.
use super::api::{self, Login, Mercury, Refusal};
use crate::{kit::{self, text, Fault}, secrets, tray};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Mutex, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const LOGINS: &str = "logins";
const BALANCES: &str = "balances";

fn parse(saved: &Value) -> Vec<Login> {
    kit::array(&saved["list"])
        .iter()
        .map(|login| Login { id: text(login, "id").into(), token: text(login, "token").into(), org: text(login, "org").into(), name: text(login, "name").into(), kind: text(login, "kind").into() })
        .filter(|login| !login.id.is_empty() && !login.token.is_empty())
        .collect()
}

/// The saved logins, without asking Mercury.
pub async fn saved(ctx: &ExtensionContext) -> Result<Vec<Login>, String> {
    Ok(parse(&secrets::load(ctx, LOGINS).await?))
}

fn fingerprint(token: &str) -> String {
    Sha256::digest(token.trim().as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The saved logins. A token in the old setting is added once, so it does not come back after its
/// login was removed.
pub async fn all(ctx: &ExtensionContext, mercury: Mercury, old: &str) -> Result<Vec<Login>, String> {
    let kept = secrets::load(ctx, LOGINS).await?;
    let print = fingerprint(old);
    if old.trim().is_empty() || kept["imported"] == print.as_str() {
        return Ok(parse(&kept));
    }
    // A refused token never works again. After other trouble the next start tries once more.
    let done = match add(ctx, mercury, old, None).await {
        Ok(_) => true,
        Err(refusal) => refusal.status == 401,
    };
    if done {
        secrets::update(ctx, LOGINS, move |saved| {
            kit::set(saved, "imported", json!(print));
            Ok(())
        })
        .await?;
    }
    saved(ctx).await
}

/// Checks a token with Mercury and saves it. A token of a known organization replaces the old one.
pub async fn add(ctx: &ExtensionContext, mercury: Mercury, token: &str, replacing: Option<&Login>) -> Result<(String, bool), Refusal> {
    let token = token.trim().to_owned();
    let answer = mercury.get(&token, "/organization").await?;
    let organization = &answer["organization"];
    let (org, name) = (kit::id(&organization["id"]), api::organization(organization));
    if org.is_empty() {
        return Err(Refusal::new(0, "Mercury did not say which organization this token belongs to."));
    }
    if let Some(login) = replacing.filter(|login| login.org != org) {
        return Err(Refusal::new(0, format!("That token belongs to {name}, not to {}.", login.name)));
    }
    let id = kit::random_hex(12).map_err(|error| Refusal::new(0, error))?;
    let mut entry = json!({"id": id, "token": token, "org": org, "name": name, "kind": text(organization, "kind")});
    let known = secrets::update(ctx, LOGINS, move |saved| {
        let mut list = kit::array(&saved["list"]).to_vec();
        let known = list.iter().position(|login| login["org"] == entry["org"]);
        match known.and_then(|place| list.get_mut(place)) {
            Some(old) => {
                kit::set(&mut entry, "id", old["id"].clone());
                *old = entry;
            }
            None => list.push(entry),
        }
        kit::set(saved, "list", Value::Array(list));
        Ok(known.is_some())
    })
    .await
    .map_err(|error| Refusal::new(0, error))?;
    tray::wake();
    Ok((name, known))
}

pub async fn remove(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let gone = id.to_owned();
    secrets::update(ctx, LOGINS, move |saved| {
        let list = kit::array(&saved["list"]).iter().filter(|login| login["id"] != gone.as_str()).cloned().collect();
        kit::set(saved, "list", Value::Array(list));
        Ok(())
    })
    .await?;
    let gone = id.to_owned();
    secrets::update(ctx, BALANCES, move |saved| {
        if let Some(all) = saved.as_object_mut() {
            all.remove(&gone);
        }
        Ok(())
    })
    .await?;
    tray::wake();
    Ok(())
}

/// The login of a screen. It may have been removed meanwhile.
pub async fn one(ctx: &ExtensionContext, id: &str) -> Result<Login, Fault> {
    saved(ctx).await?.into_iter().find(|login| login.id == id).ok_or_else(|| Fault::titled("Account Removed", "This Mercury account was removed from Tezbar."))
}

/// What is kept of an account: no account numbers, no payments.
pub fn slim(account: &Value) -> Value {
    json!({
        "id": account["id"], "status": account["status"], "title": api::label(account), "kind": account["kind"],
        "balance": api::cents(&account["currentBalance"]), "available": api::cents(&account["availableBalance"]),
    })
}

/// Treasury, with the names of its funds by their number.
fn treasury_entry(account: &Value) -> Value {
    let mut entry = slim(account);
    let months = kit::array(&account["netReturns"]);
    let last = months.iter().max_by_key(|month| text(month, "month"));
    let dividends = months.iter().flat_map(|month| kit::array(&month["dividends"]));
    let funds = dividends.map(|dividend| (api::fund(text(dividend, "id")), json!(ui::clean_line(text(dividend, "securityName"), 200)))).collect();
    kit::set(&mut entry, "title", json!("Treasury"));
    kit::set(&mut entry, "funds", Value::Object(funds));
    if let Some(last) = last {
        kit::set(&mut entry, "return", json!({"month": text(last, "month"), "amount": api::cents(&last["netAmount"])}));
    }
    entry
}

/// The balances of a login. `treasury` is null until Treasury has answered once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Balances {
    /// All details of the bank accounts; empty when only saved balances are known.
    pub full: Vec<Value>,
    pub accounts: Vec<Value>,
    pub credit: Vec<Value>,
    pub treasury: Option<Vec<Value>>,
    pub at: String,
}

impl Balances {
    fn parse(saved: &Value) -> Option<Self> {
        saved.is_object().then(|| Self {
            full: vec![],
            accounts: kit::array(&saved["accounts"]).to_vec(),
            credit: kit::array(&saved["credit"]).to_vec(),
            treasury: saved["treasury"].as_array().cloned(),
            at: text(saved, "at").into(),
        })
    }

    fn json(&self) -> Value {
        json!({"accounts": self.accounts, "credit": self.credit, "treasury": self.treasury, "at": self.at})
    }

    fn age(&self) -> Option<Duration> {
        let at = self.at.parse::<DateTime<Utc>>().ok()?;
        Utc::now().signed_duration_since(at).to_std().ok()
    }

    /// Whether the bank accounts are known. Treasury can have answered before them.
    pub fn known(&self) -> bool {
        !self.at.is_empty()
    }

    /// Whether everything is known and younger than `limit`.
    pub fn fresh(&self, limit: Duration) -> bool {
        self.treasury.is_some() && self.age().is_some_and(|age| age < limit)
    }
}

pub async fn kept(ctx: &ExtensionContext) -> BTreeMap<String, Balances> {
    // Damaged saved balances are only a missing shortcut.
    let all = secrets::load(ctx, BALANCES).await.unwrap_or_default();
    all.as_object().into_iter().flatten().filter_map(|(id, saved)| Some((id.clone(), Balances::parse(saved)?))).collect()
}

/// Saves part of the balances of a login, unless the login was removed meanwhile.
async fn keep(ctx: &ExtensionContext, id: &str, change: impl FnOnce(&mut Balances) + Send + 'static) -> Result<Balances, String> {
    let known = saved(ctx).await?.iter().any(|login| login.id == id);
    if secrets::load(ctx, BALANCES).await.is_err() {
        secrets::remove(ctx, BALANCES).await?;
    }
    let id = id.to_owned();
    secrets::update(ctx, BALANCES, move |all| {
        let mut balances = Balances::parse(&all[id.as_str()]).unwrap_or_default();
        change(&mut balances);
        if known {
            kit::set(all, &id, balances.json());
        }
        Ok(balances)
    })
    .await
}

/// Logins whose Treasury is being asked right now.
static ASKING: Mutex<Vec<String>> = Mutex::new(vec![]);

fn asking() -> std::sync::MutexGuard<'static, Vec<String>> {
    ASKING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Fetches Treasury and saves its balance.
async fn fetch_treasury(ctx: ExtensionContext, mercury: Mercury, login: Login) -> Result<Balances, Refusal> {
    let answer = mercury.treasury(&login.token).await;
    asking().retain(|id| *id != login.id);
    let rows: Vec<Value> = answer?.iter().map(treasury_entry).collect();
    let kept = keep(&ctx, &login.id, move |balances| balances.treasury = Some(rows)).await.map_err(|error| Refusal::new(0, error));
    tray::wake();
    kept
}

/// Fetches the balances of a login. Treasury is slow: after `patience` the rest is shown, and the
/// answer of Treasury is saved when it comes.
pub async fn refresh(ctx: &ExtensionContext, mercury: Mercury, login: &Login, patience: Duration) -> Result<Balances, Refusal> {
    let at = Utc::now().to_rfc3339();
    let started = {
        let mut asking = asking();
        let first = !asking.contains(&login.id);
        if first {
            asking.push(login.id.clone());
        }
        first
    };
    let treasury = started.then(|| tokio::spawn(fetch_treasury(ctx.clone(), mercury, login.clone())));
    let (accounts, credit) = tokio::try_join!(mercury.accounts(&login.token), mercury.credit(&login.token))?;
    let (slim_accounts, slim_credit) = (accounts.iter().map(slim).collect(), credit.iter().map(slim).collect());
    let mut balances = keep(ctx, &login.id, move |balances| {
        balances.accounts = slim_accounts;
        balances.credit = slim_credit;
        balances.at = at;
    })
    .await
    .map_err(|error| Refusal::new(0, error))?;
    if let Some(treasury) = treasury {
        if let Ok(Ok(Ok(answer))) = tokio::time::timeout(patience, treasury).await {
            balances.treasury = answer.treasury;
        }
    }
    balances.full = accounts;
    Ok(balances)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_balances_are_kept() {
        let entry = slim(&json!({"id": "a", "status": "active", "name": "Счёт", "accountNumber": "123456", "currentBalance": 10.1, "availableBalance": 9}));
        assert_eq!(entry, json!({"id": "a", "status": "active", "title": "Счёт", "kind": null, "balance": 1010, "available": 900}));
        let treasury = treasury_entry(&json!({"id": "t", "status": "active", "currentBalance": 5, "netReturns": [{"month": "2026-01-01", "netAmount": 1.5}, {"month": "2026-02-01", "netAmount": -2, "dividends": [{"id": "cusip:12A", "securityName": "Fund"}]}]}));
        assert_eq!(treasury["funds"], json!({"12A": "Fund"}));
        assert_eq!((&treasury["title"], &treasury["return"]), (&json!("Treasury"), &json!({"month": "2026-02-01", "amount": -200})));
    }

    #[test]
    fn saved_data_may_be_anything() {
        assert!(parse(&json!({"list": [1, {"id": "a"}, {"id": "b", "token": "t"}]})).len() == 1 && parse(&json!(null)).is_empty());
        assert!(Balances::parse(&json!(5)).is_none());
        let mut balances = Balances::parse(&json!({"at": "x", "treasury": []})).unwrap();
        assert!(!balances.fresh(Duration::from_secs(60)));
        balances.at = Utc::now().to_rfc3339();
        assert!(balances.fresh(Duration::from_secs(60)) && !balances.fresh(Duration::ZERO));
        balances.treasury = None;
        assert!(!balances.fresh(Duration::from_secs(60)));
        assert_eq!(fingerprint(" a ").len(), 64);
        assert_eq!(fingerprint(" a "), fingerprint("a"));
    }
}
