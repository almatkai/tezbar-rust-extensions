//! Binance Portfolio: the balances of a spot account and what they are worth in USDT.
//!
//! It only reads. The secret signs requests on this computer and is never sent.
use crate::kit::{self, array, copy, refresh, text, After, App, Fault, View};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.binance.com/api/v3";
const MISSING: &str = "Add your Binance API key and secret in the extension settings. Binance creates them under API Management; this extension only needs permission to read.";
const REJECTED: &str = "Binance does not accept this API key and secret. Check both in the extension settings, and that the key may read your account from this address.";
/// The clock of this computer is wrong.
const CLOCK: i64 = -1021;

struct Access {
    key: String,
    secret: String,
}

struct Binance {
    access: Result<Access, Fault>,
}

fn sign(secret: &str, query: &str) -> Result<String, Fault> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| Fault::setup(MISSING))?;
    mac.update(query.as_bytes());
    Ok(mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect())
}

fn explain(reply: &web::Reply, access: &Access) -> Fault {
    let body = reply.json().unwrap_or_default();
    let said = ui::clean_line(text(&body, "msg"), 1000).replace(&access.secret, "***").replace(&access.key, "***");
    match (reply.status, body["code"].as_i64()) {
        (_, Some(-2015 | -2014 | -2008 | -1022)) | (401 | 403, _) => Fault::setup(REJECTED),
        (418 | 429, _) => "Binance is rate limiting requests. Try again in a few minutes.".into(),
        (451, _) => "Binance does not offer its service at your location.".into(),
        (400..=499, _) if !said.is_empty() => format!("Binance says: {}", ui::bounded(&said, 300)).into(),
        (500..=599, _) => format!("Binance is having problems (HTTP {}). Try again later.", reply.status).into(),
        (status, _) => format!("Binance returned HTTP {status}").into(),
    }
}

impl Access {
    /// Asks for the account as of `now`, in milliseconds.
    async fn ask(&self, now: i64) -> Result<web::Reply, Fault> {
        let query = format!("recvWindow=10000&timestamp={now}");
        let url = format!("{API}/account?{query}&signature={}", sign(&self.secret, &query)?);
        Ok(web::Request::get(url).header("X-MBX-APIKEY", self.key.as_str()).send().await?)
    }

    async fn account(&self) -> Result<Value, Fault> {
        let mut reply = self.ask(chrono::Utc::now().timestamp_millis()).await?;
        if reply.status == 400 && reply.json().is_ok_and(|body| body["code"] == CLOCK) {
            let time = web::Request::get(format!("{API}/time")).json().await?;
            reply = self.ask(time["serverTime"].as_i64().ok_or("Binance did not tell its time")?).await?;
        }
        if !reply.ok() {
            return Err(explain(&reply, self));
        }
        Ok(reply.json()?)
    }

    async fn prices(&self) -> Result<HashMap<String, f64>, Fault> {
        let reply = web::Request::get(format!("{API}/ticker/price")).send().await?;
        if !reply.ok() {
            return Err(explain(&reply, self));
        }
        let rows = kit::rows(&reply.json()?)?;
        Ok(rows.iter().filter_map(|row| Some((text(row, "symbol").to_owned(), number(&row["price"])?))).collect())
    }
}

fn number(value: &Value) -> Option<f64> {
    let number = value.as_str().and_then(|raw| raw.parse().ok()).or_else(|| value.as_f64())?;
    f64::is_finite(number).then_some(number)
}

/// What one coin is worth in USDT, and the coin it is traded against.
fn price(coin: &str, prices: &HashMap<String, f64>) -> Option<(f64, &'static str)> {
    if coin == "USDT" {
        return Some((1.0, ""));
    }
    let against = |other: &str| prices.get(&format!("{coin}{other}")).copied().filter(|price| *price > 0.0);
    let direct = against("USDT").map(|price| (price, "USDT"));
    direct.or_else(|| Some((against("BTC")? * prices.get("BTCUSDT")?, "BTC")))
}

/// Every coin of the account, the most valuable first.
fn portfolio(account: &Value, prices: &HashMap<String, f64>) -> Vec<Value> {
    let mut rows: Vec<(f64, bool, Value)> = array(&account["balances"])
        .iter()
        .filter_map(|balance| {
            let coin = ui::clean_line(text(balance, "asset"), 40);
            let (free, locked) = (number(&balance["free"])?, number(&balance["locked"])?);
            let amount = free + locked;
            let known = price(&coin, prices);
            let value = known.map_or(0.0, |(price, _)| price * amount);
            let row = json!({"coin": coin, "amount": amount, "free": free, "locked": locked, "value": known.map(|_| value),
                             "price": known.map(|(price, _)| price), "against": known.map(|(_, against)| against)});
            (!coin.is_empty()).then_some((value, amount > 0.0, row))
        })
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| text(&a.2, "coin").cmp(text(&b.2, "coin"))));
    rows.into_iter().map(|(_, _, row)| row).collect()
}

/// `1234567.5` as `1,234,567.50`, with more digits for small numbers.
fn shown(value: f64) -> String {
    let digits = match value.abs() {
        v if v == 0.0 || v >= 1.0 => 2,
        v if v >= 0.01 => 4,
        _ => 8,
    };
    let plain = format!("{value:.digits$}");
    let (whole, rest) = plain.split_once('.').unwrap_or((&plain, ""));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) && !grouped.ends_with('-') {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped}.{rest}")
}

/// An amount with all eight digits that Binance keeps, but without zeros at the end.
fn amount(value: f64) -> String {
    let plain = format!("{value:.8}");
    plain.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn trade_link(coin: &str, against: &str) -> Option<String> {
    let fine = !against.is_empty() && !coin.is_empty();
    fine.then(|| format!("https://www.binance.com/en/trade/{}_{against}?layout=basic", sdk::encode_component(coin)))
}

impl App for Binance {
    fn home(&self, _command: &str) -> Value {
        json!({"server": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !kit::only_searching(screen) {
            let access = self.access.as_ref().map_err(Clone::clone)?;
            let (account, prices) = tokio::join!(access.account(), access.prices());
            let account = account?;
            if !account["balances"].is_array() {
                return Err("Binance answered in a format this extension does not know".into());
            }
            let rows = portfolio(&account, &prices?);
            screen["total"] = json!(rows.iter().filter_map(|row| row["value"].as_f64()).sum::<f64>());
            screen["all"] = json!(rows);
        }
        // Without a search only what the user has; Binance lists every coin it knows.
        kit::narrow(screen, |row, query| match query.trim() {
            "" => row["amount"].as_f64().is_some_and(|amount| amount > 0.0),
            query => kit::contains(query, &[text(row, "coin")]),
        });
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let coin = text(row, "coin");
            let mut actions = vec![];
            if let Some(link) = trade_link(coin, text(row, "against")) {
                actions.push(view.action("Open on Binance", "open", link));
            }
            let held = amount(row["amount"].as_f64().unwrap_or_default());
            actions.push(copy(view, "Copy Amount", &held, "Amount copied"));
            let mut notes = vec![];
            if let Some(locked) = row["locked"].as_f64().filter(|locked| *locked > 0.0) {
                notes.push(kit::tag(format!("{} in orders", amount(locked)), "orange"));
            }
            if let Some(price) = row["price"].as_f64().filter(|_| coin != "USDT") {
                notes.push(kit::note(format!("1 {coin} = {} USDT", shown(price))));
            }
            match row["value"].as_f64() {
                Some(value) => {
                    actions.push(copy(view, "Copy Value in USDT", &format!("{value:.2}"), "Value copied"));
                    notes.push(kit::tag(format!("{} USDT", shown(value)), "green"));
                }
                None => notes.push(kit::note("No price")),
            }
            actions.push(again.clone());
            rows.push(kit::row(coin, coin, &held, notes, actions));
        }
        let children = if rows.is_empty() {
            let (title, body) = match text(screen, "query").trim() {
                "" => ("No Coins", "Your spot account is empty. Type a name to look up any coin."),
                _ => ("No Coin Found", "Binance has no coin with this name."),
            };
            vec![ui::empty("List.EmptyView", title, body, &[again])]
        } else {
            let total = format!("Total: {} USDT", shown(screen["total"].as_f64().unwrap_or_default()));
            vec![ui::section(&total, rows)]
        };
        ("My Portfolio".into(), kit::list(children, kit::searched("Search coins", screen["more"] == true)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let access = || Ok(Access { key: kit::key(payload, "binance_api_key", MISSING)?, secret: kit::key(payload, "binance_api_secret", MISSING)? });
    kit::serve(&Binance { access: access() }, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231, test case 2.
    #[test]
    fn signatures_are_hmac_sha256() {
        let expected = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        assert_eq!(sign("Jefe", "what do ya want for nothing?").unwrap(), expected);
    }

    fn prices() -> HashMap<String, f64> {
        [("BTCUSDT", 100_000.0), ("ETHBTC", 0.04), ("ETHUSDT", 0.0), ("BNBUSDT", 600.0)].map(|(k, v)| (k.to_owned(), v)).into()
    }

    #[test]
    fn a_coin_without_a_dollar_price_goes_through_bitcoin() {
        assert_eq!(price("USDT", &prices()), Some((1.0, "")));
        assert_eq!(price("BNB", &prices()), Some((600.0, "USDT")));
        assert_eq!(price("ETH", &prices()), Some((4000.0, "BTC")));
        assert_eq!(price("NOPE", &prices()), None);
        assert_eq!(price("ETH", &HashMap::new()), None);
    }

    #[test]
    fn the_most_valuable_coin_comes_first() {
        let balance = |coin: &str, free: &str, locked: &str| json!({"asset": coin, "free": free, "locked": locked});
        let account = json!({"balances": [balance("ZZZ", "0", "0"), balance("OLD", "5", "0"), balance("BNB", "1", "1.5"), balance("BTC", "1", "0"), balance("BAD", "x", "0"), 7]});
        let rows = portfolio(&account, &prices());
        assert_eq!(rows.iter().map(|row| text(row, "coin")).collect::<Vec<_>>(), ["BTC", "BNB", "OLD", "ZZZ"]);
        assert_eq!((&rows[1]["amount"], &rows[1]["value"], &rows[2]["value"]), (&json!(2.5), &json!(1500.0), &Value::Null));
    }

    #[test]
    fn numbers_are_readable() {
        assert_eq!([1_234_567.5, 999.0, 0.0, 0.05, 0.00001234].map(shown), ["1,234,567.50", "999.00", "0.00", "0.0500", "0.00001234"]);
        assert_eq!([2.5, 10.0, 0.00000001, 0.0].map(amount), ["2.5", "10", "0.00000001", "0"]);
        assert_eq!(number(&json!("NaN")), None);
    }

    #[test]
    fn failures_are_explained_without_the_keys() {
        let access = Access { key: "KEY1".into(), secret: "SECRET1".into() };
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() };
        assert!(explain(&reply(401, r#"{"code":-2015,"msg":"Invalid API-key"}"#), &access).settings);
        let odd = explain(&reply(400, r#"{"code":-1102,"msg":"Bad KEY1 SECRET1"}"#), &access);
        assert_eq!(odd.message, "Binance says: Bad *** ***");
        assert!(explain(&reply(451, ""), &access).message.contains("location"));
        assert!(explain(&reply(503, "<html>"), &access).message.contains("503"));
    }
}
