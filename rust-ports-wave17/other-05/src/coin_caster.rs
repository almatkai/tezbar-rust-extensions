//! Coin Caster: prices of the largest coins, from the same open service as the original.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const API: &str = "https://coin-caster-api.daniel-191.workers.dev";
const SERVICE: &str = "The Coin Caster service";
const STORE: &str = "watchlist";
const DAY: i64 = 86_400_000;

fn price(value: &Value) -> String {
    kit::number(value).filter(|price| *price > 0.0).map_or("N/A".into(), |price| format!("${}", kit::grouped(price)))
}

/// How many letters have to change to turn one word into the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = i;
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let best = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = row[j + 1];
            row[j + 1] = best;
        }
    }
    row[b.len()]
}

/// The first coin of every symbol; the service sends the largest first.
fn coins(pages: &[Value]) -> Vec<Value> {
    let mut seen = HashSet::new();
    let coin = |coin: &Value| {
        let (id, symbol) = (kit::show(&coin["id"]), kit::show(&coin["symbol"]).to_lowercase());
        let keep = !id.is_empty() && !symbol.is_empty() && seen.insert(symbol.clone());
        let number = |name: &str| kit::number(&coin[name]);
        keep.then(|| {
            json!({
                "id": id, "symbol": symbol, "name": kit::show(&coin["name"]), "image": kit::text(coin, "image"), "price": number("current_price"),
                "change": number("price_change_percentage_24h"), "cap": number("market_cap"), "volume": number("total_volume"),
            })
        })
    };
    pages.iter().flat_map(kit::array).take(2000).filter_map(coin).collect()
}

/// The coins whose symbol contains the query: the closest symbol first, then the largest.
fn matching<'a>(coins: impl Iterator<Item = &'a Value>, query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<(usize, f64, &Value)> = coins
        .filter(|coin| kit::text(coin, "symbol").contains(&query))
        .map(|coin| (if query.is_empty() { 0 } else { distance(kit::text(coin, "symbol"), &query) }, coin["cap"].as_f64().unwrap_or(0.0), coin))
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    found.into_iter().map(|(.., coin)| coin).collect()
}

fn facts(coin: &Value) -> Vec<Fact> {
    let change = coin["change"].as_f64().map(|change| format!("{change:+.2}%")).unwrap_or_default();
    vec![
        Fact::Label("Name", kit::text(coin, "name").into()),
        Fact::Label("Price", price(&coin["price"])),
        Fact::Label("Price Change (24h)", change),
        Fact::Label("Market Cap", price(&coin["cap"])),
        Fact::Label("Volume", price(&coin["volume"])),
    ]
}

fn page(id: &str) -> String {
    format!("https://www.coingecko.com/en/coins/{}", sdk::encode_component(id))
}

async fn fetch(path: String) -> Result<Value, Fault> {
    let answer = kit::judge(&web::Request::get(format!("{API}/{path}")).timeout(20).send().await?, SERVICE)?;
    if answer.is_array() { Ok(answer) } else { Err(kit::unreadable(SERVICE)) }
}

struct CoinCaster;

impl CoinCaster {
    fn row(coin: &Value, watched: bool, again: &str, view: &mut View) -> Value {
        let (id, symbol) = (kit::text(coin, "id"), kit::text(coin, "symbol").to_uppercase());
        let watch = if watched { "Remove from Watchlist" } else { "Add to Watchlist" };
        let actions = vec![
            kit::open(view, "View on CoinGecko", &page(id)),
            view.action(watch, "watch", json!({"id": id, "add": !watched})),
            view.action("Show Chart", "push", json!({"kind": "chart", "coin": coin})),
            again.to_owned(),
        ];
        let icon = kit::picture_or(kit::text(coin, "image"), kit::icon("🪙", "yellow"));
        let mut row = Row { id, title: &symbol, icon, extras: vec![price(&coin["price"])], actions, ..Row::default() }.build();
        kit::aside(&mut row, "", facts(coin));
        row
    }
}

impl App for CoinCaster {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"kind": "coins", "search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "chart" {
            let points = fetch(format!("chart/{}", sdk::encode_component(kit::text(&screen["coin"], "id")))).await?;
            let since = kit::now().saturating_sub(DAY);
            let prices: Vec<f64> = kit::array(&points).iter().filter(|point| point["timestamp"].as_i64().is_some_and(|at| at > since)).filter_map(|point| kit::number(&point["price"])).collect();
            screen["prices"] = json!(prices);
            return Ok(());
        }
        let watched = sdk::read_store(ctx, STORE).await?["coins"].clone();
        let (first, second) = tokio::join!(fetch("coins?page=1".into()), fetch("coins?page=2".into()));
        // One of the two pages is better than none.
        let pages = match (first, second) {
            (Err(fault), Err(_)) => return Err(fault),
            (first, second) => [first.unwrap_or_default(), second.unwrap_or_default()],
        };
        let coins = coins(&pages);
        if coins.is_empty() {
            return Err(kit::unreadable(SERVICE));
        }
        screen["coins"] = json!(coins);
        screen["watched"] = watched;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = kit::refresh(view);
        if screen["kind"] == "chart" {
            let coin = &screen["coin"];
            let prices: Vec<f64> = kit::array(&screen["prices"]).iter().filter_map(Value::as_f64).collect();
            let picture = kit::chart(&prices);
            let picture = if picture.is_empty() { "The service has no prices of the last 24 hours for this coin." } else { &picture };
            let name = kit::text(coin, "name");
            let actions = vec![kit::open(view, "View on CoinGecko", &page(kit::text(coin, "id"))), again];
            return (name.into(), kit::detail(&format!("# {}\n\n{picture}\n\nLast 24 hours", kit::md(&coin["name"])), facts(coin), actions));
        }
        let ids: HashSet<&str> = kit::array(&screen["watched"]).iter().filter_map(Value::as_str).collect();
        let (query, limit) = (kit::text(screen, "query"), kit::shown(screen));
        let coins = kit::array(&screen["coins"]);
        let is_watched = |coin: &&Value| ids.contains(kit::text(coin, "id"));
        let own = matching(coins.iter().filter(is_watched), query);
        let others = matching(coins.iter().filter(|coin| !is_watched(coin)), query);
        let more = own.len() + others.len() > limit;
        let all = own.into_iter().map(|coin| ("Watchlist", coin)).chain(others.into_iter().map(|coin| ("All Tokens", coin)));
        let rows: Vec<(String, Value)> = all.take(limit).map(|(section, coin)| (section.to_owned(), Self::row(coin, section == "Watchlist", &again, view))).collect();
        let hint = "Search for a token...";
        if rows.is_empty() {
            let empty = kit::nothing("No Token Found", "The search looks at the symbols of the largest coins, for example BTC.", &[again]);
            return ("Token Prices".into(), kit::list(vec![empty], kit::props(screen, hint, false)));
        }
        ("Token Prices".into(), kit::list(kit::sections(rows), kit::with_panel(kit::props(screen, hint, more))))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "watch" {
            return Ok(After::Redraw);
        }
        let add = data["add"] == true;
        screen["watched"] = kit::change(ctx, STORE, "coins", move |old| {
            let mut ids: Vec<Value> = kit::array(&old).iter().filter(|id| **id != data["id"]).cloned().collect();
            if add {
                ids.push(data["id"].clone());
            }
            json!(ids)
        })
        .await?;
        Ok(After::Said(if add { "Added to the watchlist" } else { "Removed from the watchlist" }.into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&CoinCaster, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances() {
        for (a, b, wanted) in [("btc", "btc", 0), ("btc", "", 3), ("", "btc", 3), ("wbtc", "btc", 1), ("eth", "btc", 2), ("жук", "лук", 1)] {
            assert_eq!(distance(a, b), wanted, "{a} {b}");
        }
    }

    #[test]
    fn the_closest_symbol_comes_first() {
        let all = coins(&[json!([{"id": "wrapped", "symbol": "WBTC", "market_cap": 50}, {"id": "bitcoin", "symbol": "btc", "market_cap": 100}, {"id": "fake", "symbol": "btc"}]), json!([{"id": "cb", "symbol": "cbbtc", "market_cap": 900}, {"symbol": "x"}, 7])]);
        let ids = |query: &str| matching(all.iter(), query).iter().map(|coin| kit::text(coin, "id").to_owned()).collect::<Vec<_>>();
        assert_eq!(ids("BTC"), ["bitcoin", "wrapped", "cb"]);
        assert_eq!(ids(""), ["cb", "bitcoin", "wrapped"]);
        assert!(ids("нет").is_empty() && coins(&[json!({"error": 1})]).is_empty());
    }

    #[test]
    fn prices() {
        assert_eq!((price(&json!(46867.4549)), price(&json!(0)), price(&json!(-1)), price(&Value::Null)), ("$46,867.45".into(), "N/A".into(), "N/A".into(), "N/A".into()));
    }
}
