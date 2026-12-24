//! Coinbase Pro: balances of a Coinbase Exchange account and what they are worth.
//!
//! Coinbase Pro itself closed, and its web addresses lead to Coinbase Advanced. The API it used
//! goes on as Coinbase Exchange with the same three credentials. Requests here only read.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use ring::hmac;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const EXCHANGE: &str = "https://api.exchange.coinbase.com";
const PRICES: &str = "https://api.coinbase.com/v2/prices";
const KEY_PAGE: (&str, &str) = ("Get an API Key", "https://exchange.coinbase.com/apikeys");
const BASES: [&str; 3] = ["USD", "EUR", "GBP"];
/// More than this many different currencies are listed without a price.
const PRICED: usize = 60;

struct Portfolio;

/// The signature over time, method, path and body; there is no body.
fn sign(secret: &str, time: &str, path: &str) -> Result<String, Fault> {
    let key = STANDARD
        .decode(secret)
        .ok()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| Fault::setup("The Coinbase secret is not complete. Copy it again into the extension settings.", Some(KEY_PAGE)))?;
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), format!("{time}GET{path}").as_bytes());
    Ok(STANDARD.encode(tag.as_ref()))
}

/// What is not empty, largest amount first for one currency.
fn balances(body: &Value) -> Result<Vec<(String, f64)>, String> {
    let rows = body.as_array().ok_or("Coinbase sent an unexpected answer. Try again later.")?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let currency = ui::clean_line(text(row, "currency"), 20);
            let available = num(&row["available"]).filter(|a| *a > 0.0)?;
            let usable = !currency.is_empty() && currency.chars().all(|c| c.is_ascii_alphanumeric());
            usable.then_some((currency, available))
        })
        .collect())
}

async fn accounts(prefs: &Value) -> Result<Vec<(String, f64)>, Fault> {
    let [passphrase, secret, key] = ["coinbasePassphrase", "coinbaseSecret", "coinbaseApiKey"].map(|name| pref(prefs, name));
    if [passphrase, secret, key].contains(&"") {
        return Err(Fault::setup("Add the API key, secret and passphrase of your Coinbase Exchange account in the extension settings. A key that can only view is enough.", Some(KEY_PAGE)));
    }
    let (path, time) = ("/accounts", Utc::now().timestamp().to_string());
    let signature = sign(secret, &time, path)?;
    let reply = web::Request::get(format!("{EXCHANGE}{path}"))
        .header("Accept", "application/json")
        .header("cb-access-key", key)
        .header("cb-access-passphrase", passphrase)
        .header("cb-access-sign", signature)
        .header("cb-access-timestamp", time)
        .send()
        .await?;
    if matches!(reply.status, 400 | 401 | 403) {
        let mut said = kit::show(&reply.json().unwrap_or_default()["message"]);
        for secret in [passphrase, secret, key] {
            said = said.replace(secret, "***");
        }
        let said = if said.is_empty() { format!("HTTP {}", reply.status) } else { ui::clean_line(&said, 200) };
        return Err(Fault::setup(&format!("Coinbase does not accept these credentials: {said}. Keys of the closed Coinbase Pro and of coinbase.com do not work here."), Some(KEY_PAGE)));
    }
    Ok(balances(&reply.success()?.json()?)?)
}

/// What one coin sells for, or the last trade on the exchange when that service has no answer.
async fn price(currency: String, base: String) -> Option<f64> {
    if currency == base {
        return Some(1.0);
    }
    let real = |value: &Value| num(value).filter(|p| *p > 0.0);
    let quoted = web::Request::get(format!("{PRICES}/{currency}-{base}/sell")).timeout(4).json().await.ok();
    if let Some(price) = quoted.and_then(|body| real(&body["data"]["amount"])) {
        return Some(price);
    }
    let ticker = web::Request::get(format!("{EXCHANGE}/products/{currency}-{base}/ticker")).timeout(6).json().await.ok()?;
    real(&ticker["price"])
}

impl App for Portfolio {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"base": "USD"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let base = text(screen, "base").to_owned();
        let accounts = accounts(prefs).await?;
        let priced: Vec<String> = accounts.iter().take(PRICED).map(|a| a.0.clone()).collect();
        let prices = kit::fan_out(priced, |currency| price(currency, base.clone())).await;
        let mut rows: Vec<Value> = accounts
            .into_iter()
            .enumerate()
            .map(|(index, (currency, available))| {
                let price = prices.get(index).copied().flatten().flatten();
                json!({"currency": currency, "available": available, "price": price, "worth": price.map(|p| p * available)})
            })
            .collect();
        let worth = |row: &Value| num(&row["worth"]).unwrap_or(-1.0);
        rows.sort_by(|a, b| worth(b).total_cmp(&worth(a)));
        screen["accounts"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let base = text(screen, "base");
        let accounts = kit::array(&screen["accounts"]);
        let props = json!({"searchBarPlaceholder": "Filter accounts by name"});
        let refresh = kit::refresh(view);
        if accounts.is_empty() {
            let empty = ui::empty("List.EmptyView", "No Balances", "Every account of this portfolio is empty", &[refresh]);
            return ("Portfolio".into(), kit::list(vec![empty], props));
        }
        let mut views: Vec<String> = BASES.iter().filter(|b| **b != base).map(|b| view.action(&format!("View in {b}"), "base", *b)).collect();
        views.push(refresh);
        let total: f64 = accounts.iter().filter_map(|a| num(&a["worth"])).sum();
        let missing: Vec<&str> = accounts.iter().filter(|a| a["price"].is_null()).map(|a| text(a, "currency")).collect();
        let without = if missing.is_empty() { String::new() } else { format!("Without {}: no {base} price", missing.join(", ")) };
        let keywords = accounts.iter().map(|a| text(a, "currency").to_owned()).collect();
        let sum = Row { id: "total", title: &kit::cash(total, base), subtitle: &without, icon: json!("\u{1f4b0}"), keywords, actions: views.clone(), ..Row::default() };
        let mut sections = vec![ui::section("Total Balance", vec![sum.build()])];
        let mut rows = vec![];
        for account in accounts {
            let currency = text(account, "currency");
            let available = num(&account["available"]).unwrap_or(0.0);
            let rate = num(&account["price"]).filter(|_| currency != base);
            let link = if rate.is_some() { format!("https://exchange.coinbase.com/trade/{currency}-{base}") } else { "https://exchange.coinbase.com".into() };
            let mut actions = vec![
                view.action("Open in Coinbase Exchange", "open", link),
                kit::copy(view, "Copy Balance", &available.to_string(), "Balance copied"),
            ];
            actions.extend(views.iter().cloned());
            let title = format!("{} {currency}", kit::fine(available));
            let subtitle = num(&account["worth"]).map_or_else(|| "Price not available".into(), |w| kit::cash(w, base));
            let notes = vec![rate.map_or_else(String::new, |r| format!("1 {currency} = {}", kit::with_currency(&kit::fine(r), base)))];
            rows.push(Row { id: currency, title: &title, subtitle: &subtitle, notes, keywords: vec![currency.into()], actions, ..Row::default() }.build());
        }
        sections.push(ui::section("Accounts", rows));
        ("Portfolio".into(), kit::list(sections, props))
    }

    async fn act(&self, _ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        if let Some(base) = act.data.as_str().filter(|b| BASES.contains(b)) {
            screen["base"] = json!(base);
        }
        Ok(After::Reload)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Portfolio, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_covers_time_method_and_path() {
        // Computed independently with Python's hmac module.
        assert_eq!(sign("c2VjcmV0", "1700000000", "/accounts").unwrap(), "p4Xa5K4NJ1AtiEBmUbme6DmXWbRF8pYDmPmpNMdWvvc=");
        for bad in ["", "not base64!", "секрет"] {
            assert!(sign(bad, "1", "/accounts").unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn empty_accounts_are_left_out() {
        let body = json!([{"currency": "BTC", "available": "0.50000000"}, {"currency": "ETH", "available": "0.0"}, {"currency": "../x", "available": "1"},
            {"currency": "USD", "available": 12}, {"available": "3"}, null]);
        assert_eq!(balances(&body).unwrap(), [("BTC".into(), 0.5), ("USD".into(), 12.0)]);
        assert!(balances(&json!({"message": "x"})).is_err());
    }
}
