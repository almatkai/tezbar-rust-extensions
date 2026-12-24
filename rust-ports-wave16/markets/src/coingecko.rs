//! CoinGecko: find a coin, read its price, history and facts, and convert amounts.
//!
//! The list of all coins (about twenty thousand) is kept on disk for a day and in memory while
//! the extension runs, so a search costs no request. The public API allows only a few a minute.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Meta, Row, View, ROWS};
use chrono::DateTime;
use serde_json::{json, Value};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://api.coingecko.com/api/v3";
const FAVORITES: &str = "favorites";
const DAY: i64 = 24 * 60;
/// Well-known coins offered in the calculator next to the favorites.
const OFFERED: usize = 20;

struct Gecko;

#[derive(Debug, Clone, PartialEq)]
struct Coin {
    id: String,
    symbol: String,
    name: String,
    /// Place by market value, for the 250 largest.
    rank: Option<usize>,
}

struct Catalog {
    coins: Vec<Coin>,
    /// Why the list could not be updated.
    failed: Option<String>,
}

/// The currencies are the choices of the "Currency" setting.
fn currencies() -> &'static [(String, String)] {
    static ALL: OnceLock<Vec<(String, String)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let manifest: Value = serde_json::from_str(include_str!("../coingecko/extension.json")).unwrap_or_default();
        let data = &manifest["preferences"][0]["data"];
        kit::array(data).iter().map(|c| (text(c, "value").to_owned(), text(c, "title").to_owned())).collect()
    })
}

fn currency(prefs: &Value) -> &str {
    let chosen = pref(prefs, "currency");
    if currencies().iter().any(|(id, _)| id == chosen) { chosen } else { "usd" }
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && !id.chars().any(|c| c.is_control() || matches!(c, '/' | '?' | '#' | '\\')) && !matches!(id, "." | "..")
}

fn list_shape(raw: &Value) -> Result<Value, String> {
    let coins: Vec<Value> = kit::array(raw)
        .iter()
        .filter(|c| is_id(text(c, "id")) && !text(c, "name").trim().is_empty())
        .map(|c| json!([c["id"], ui::clean_line(text(c, "symbol"), 60), ui::clean_line(text(c, "name"), 120)]))
        .collect();
    if coins.is_empty() { Err("CoinGecko sent no coins. Try again later.".into()) } else { Ok(json!({"coins": coins})) }
}

fn top_shape(raw: &Value) -> Result<Value, String> {
    let ids: Vec<&Value> = kit::array(raw).iter().map(|c| &c["id"]).filter(|id| id.is_string()).collect();
    if ids.is_empty() { Err("CoinGecko sent no ranking".into()) } else { Ok(json!({"ids": ids})) }
}

fn build(coins: &Value, top: &Value) -> Vec<Coin> {
    let places: std::collections::HashMap<&str, usize> =
        kit::array(&top["ids"]).iter().filter_map(Value::as_str).enumerate().map(|(index, id)| (id, index + 1)).collect();
    kit::array(&coins["coins"])
        .iter()
        .map(|row| {
            let id = kit::show(&row[0]);
            Coin { rank: places.get(id.as_str()).copied(), id, symbol: kit::show(&row[1]), name: kit::show(&row[2]) }
        })
        .collect()
}

async fn catalog(ctx: &ExtensionContext, force: bool) -> Result<Arc<Catalog>, String> {
    static KEPT: Mutex<Option<(Instant, Arc<Catalog>)>> = Mutex::const_new(None);
    let mut kept = KEPT.lock().await;
    if let Some((at, catalog)) = kept.as_ref().filter(|(at, _)| !force && at.elapsed() < Duration::from_secs(3600)) {
        // A list that could not be updated is tried again sooner.
        if catalog.failed.is_none() || at.elapsed() < Duration::from_secs(60) {
            return Ok(catalog.clone());
        }
    }
    let ranking = format!("{API}/coins/markets?vs_currency=usd&order=market_cap_desc&per_page=250&page=1&sparkline=false");
    let list = format!("{API}/coins/list");
    let (coins, top) = tokio::join!(
        kit::feed(ctx, ("coins", &list), DAY, force, list_shape),
        kit::feed(ctx, ("ranking", &ranking), DAY, force, top_shape),
    );
    let coins = coins?;
    // Without the ranking a search still works; its order is just less helpful.
    let top = top.map(|t| t.data).unwrap_or_default();
    let fresh = Arc::new(Catalog { coins: build(&coins.data, &top), failed: coins.failed });
    *kept = Some((Instant::now(), fresh.clone()));
    Ok(fresh)
}

/// Best first: exact symbol or name, then a name or symbol that starts so, then the rest. Larger
/// coins come first among equals, because many small ones copy the name of a large one.
fn find<'a>(coins: &'a [Coin], query: &str, most: usize) -> Vec<&'a Coin> {
    let query = query.trim().to_lowercase();
    let mut hits: Vec<(usize, usize, usize, &Coin)> = coins
        .iter()
        .filter_map(|coin| {
            let (symbol, name) = (coin.symbol.to_lowercase(), coin.name.to_lowercase());
            let tier = if query.is_empty() {
                coin.rank.map(|_| 0)?
            } else if symbol == query || name == query || coin.id == query {
                0
            } else if name.starts_with(&query) || symbol.starts_with(&query) {
                1
            } else if kit::matches(&query, &[&name, &symbol]) {
                2
            } else {
                return None;
            };
            Some((tier, coin.rank.unwrap_or(usize::MAX), name.len(), coin))
        })
        .collect();
    hits.sort_by_key(|(tier, rank, length, _)| (*tier, *rank, *length));
    hits.into_iter().take(most).map(|hit| hit.3).collect()
}

fn value_of(coin: &Coin) -> Value {
    json!({"id": coin.id, "symbol": coin.symbol, "name": coin.name, "rank": coin.rank})
}

async fn favorites(ctx: &ExtensionContext) -> Vec<String> {
    let store = sdk::read_store(ctx, FAVORITES).await.unwrap_or_default();
    kit::array(&store["ids"]).iter().filter_map(|id| id.as_str().map(str::to_owned)).collect()
}

async fn toggle_favorite(ctx: &ExtensionContext, id: String) -> Result<bool, String> {
    let wanted = id.clone();
    let store = sdk::update_store(ctx, FAVORITES, move |store| {
        let mut ids = kit::array(&store["ids"]).to_vec();
        let before = ids.len();
        ids.retain(|known| *known != id);
        if ids.len() == before {
            ids.push(json!(id));
        }
        store["ids"] = json!(ids);
        Ok(())
    })
    .await?;
    Ok(kit::array(&store["ids"]).contains(&json!(wanted)))
}

async fn price(id: &str, currency: &str) -> Result<f64, String> {
    let url = format!("{API}/simple/price?{}", kit::query(&[("ids", id), ("vs_currencies", currency), ("precision", "full")]));
    let body = web::Request::get(url).json().await?;
    num(&body[id][currency])
        .filter(|p| *p > 0.0)
        .ok_or_else(|| format!("CoinGecko has no price in {} for this coin", currency.to_uppercase()))
}

fn page(id: &str) -> String {
    format!("https://www.coingecko.com/en/coins/{}", sdk::encode_component(id))
}

fn shown(value: f64, currency: &str) -> String {
    kit::with_currency(&kit::fine(value), currency)
}

async fn history(id: &str, currency: &str) -> Result<Value, String> {
    let query = kit::query(&[("vs_currency", currency), ("days", "30"), ("interval", "daily")]);
    let body = web::Request::get(format!("{API}/coins/{}/market_chart?{query}", sdk::encode_component(id))).json().await?;
    let prices: Vec<Value> = kit::array(&body["prices"])
        .iter()
        .filter_map(|point| Some(json!([point[0].as_i64()?, num(&point[1])?])))
        .collect();
    if prices.is_empty() { Err("CoinGecko has no price history for this coin".into()) } else { Ok(json!(prices)) }
}

async fn info(id: &str) -> Result<Value, String> {
    let without = ["localization", "tickers", "market_data", "community_data", "developer_data", "sparkline"].map(|name| (name, "false"));
    let body = web::Request::get(format!("{API}/coins/{}?{}", sdk::encode_component(id), kit::query(&without))).json().await?;
    if text(&body, "name").is_empty() {
        return Err("CoinGecko sent no facts about this coin".into());
    }
    let homepage = kit::array(&body["links"]["homepage"]).iter().filter_map(Value::as_str).find_map(web::safe_link);
    let categories: Vec<String> = kit::array(&body["categories"]).iter().map(kit::show).filter(|c| !c.is_empty()).take(6).collect();
    Ok(json!({"name": kit::show(&body["name"]), "symbol": kit::show(&body["symbol"]), "rank": body["market_cap_rank"].as_u64(),
        "homepage": homepage, "categories": categories, "since": kit::show(&body["genesis_date"])}))
}

impl Gecko {
    fn coins(screen: &Value, view: &mut View) -> (String, Value) {
        let picking = screen["pick"] == true;
        let favorites = kit::array(&screen["favorites"]);
        let refresh = kit::refresh(view);
        let row = |coin: &Value, view: &mut View, group: &str| {
            let (id, name, symbol) = (text(coin, "id"), text(coin, "name"), text(coin, "symbol").to_uppercase());
            let favorite = favorites.contains(&coin["id"]);
            let mut actions = vec![];
            if picking {
                actions.push(view.action("Use This Coin", "use", coin.clone()));
            } else {
                actions.push(view.action("Open in Browser", "open", page(id)));
                actions.push(view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", coin.clone()));
                actions.push(view.action("Get Price", "price", coin.clone()));
                actions.push(view.action("Get Historical Price", "push", json!({"kind": "history", "coin": coin})));
                actions.push(view.action("Get Info", "push", json!({"kind": "info", "coin": coin})));
            }
            actions.push(refresh.clone());
            let rank = coin["rank"].as_u64().map_or_else(String::new, |rank| format!("#{rank}"));
            let star = if favorite { "\u{2605}".to_owned() } else { String::new() };
            Row { id: &format!("{group}-{id}"), title: name, subtitle: &symbol, notes: vec![star, rank], actions, ..Row::default() }.build()
        };
        let starred: Vec<Value> = kit::array(&screen["starred"]).iter().map(|coin| row(coin, view, "favorite")).collect();
        let found: Vec<Value> = kit::array(&screen["found"]).iter().map(|coin| row(coin, view, "coin")).collect();
        let query = text(screen, "query");
        let mut title = if query.is_empty() { "Largest Coins".to_owned() } else { "Coins".to_owned() };
        if let Some(reason) = screen["failed"].as_str() {
            title += &format!(" (saved list; no update: {reason})");
        }
        let mut children = vec![];
        if !starred.is_empty() {
            children.push(ui::section("Favorites", starred));
        }
        if !found.is_empty() {
            children.push(ui::section(&title, found));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Coins", &format!("No coin matches \"{query}\""), &[refresh]));
        }
        let heading = if picking { "Choose a Coin" } else { "Search Coins" };
        (heading.into(), kit::list(children, kit::own_search("Search by coin name or symbol", false)))
    }

    fn history(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let (coin, currency) = (&screen["coin"], currency(prefs));
        let points: Vec<(i64, f64)> = kit::array(&screen["prices"]).iter().filter_map(|p| Some((p[0].as_i64()?, num(&p[1])?))).collect();
        let line: Vec<f64> = points.iter().map(|p| p.1).collect();
        let mut markdown = format!("# {}\n\n{}\n\n| Day | Price |\n| --- | --- |\n", ui::escape_markdown(text(coin, "name")), kit::chart("Price over 30 days", std::slice::from_ref(&line)));
        for (at, price) in points.iter().rev() {
            let day = DateTime::from_timestamp_millis(*at).map_or_else(String::new, |t| t.format("%B %-d, %Y").to_string());
            markdown += &format!("| {day} | {} |\n", ui::escape_markdown(&shown(*price, currency)));
        }
        let (first, last) = (line.first().copied().unwrap_or(0.0), line.last().copied().unwrap_or(0.0));
        let (low, high) = line.iter().fold((f64::MAX, f64::MIN), |(low, high), p| (low.min(*p), high.max(*p)));
        let change = if first > 0.0 { kit::percent((last / first - 1.0) * 100.0, 2) } else { String::new() };
        let facts = [
            Meta::Label("Now", shown(last, currency)),
            Meta::Label("Change", change),
            Meta::Label("Lowest", shown(low, currency)),
            Meta::Label("Highest", shown(high, currency)),
        ];
        let actions = vec![view.action("Open in Browser", "open", page(text(coin, "id"))), kit::refresh(view)];
        (format!("{}: 30 Days", text(coin, "name")), kit::detail(&markdown, &facts, actions))
    }

    fn info(screen: &Value, view: &mut View) -> (String, Value) {
        let facts = &screen["info"];
        let name = text(facts, "name");
        let homepage = text(facts, "homepage");
        let categories: Vec<String> = kit::array(&facts["categories"]).iter().map(kit::show).collect();
        let rank = facts["rank"].as_u64().map_or_else(|| "Not ranked".into(), |rank| format!("#{rank}"));
        let mut rows = vec![
            Meta::Label("Name", name.into()),
            Meta::Label("Symbol", text(facts, "symbol").to_uppercase()),
            Meta::Label("Market Cap Rank", rank),
            Meta::Label("Since", kit::day(text(facts, "since"))),
            Meta::Tags("Categories", categories.into_iter().map(|c| (c, "SecondaryText")).collect()),
        ];
        let mut actions = vec![view.action("Open in Browser", "open", page(text(&screen["coin"], "id")))];
        if !homepage.is_empty() {
            rows.push(Meta::Link("Homepage", homepage.into(), homepage.into()));
            actions.push(view.action("Open Homepage", "open", homepage));
        }
        actions.push(kit::refresh(view));
        (name.into(), kit::detail(&format!("# {}", ui::escape_markdown(name)), &rows, actions))
    }

    fn calculator(screen: &Value, view: &mut View) -> (String, Value) {
        let turn = screen["turn"].as_u64().unwrap_or(0);
        let coins: Vec<(String, String)> = kit::array(&screen["offers"])
            .iter()
            .map(|c| (text(c, "id").to_owned(), format!("{} ({})", text(c, "name"), text(c, "symbol").to_uppercase())))
            .collect();
        let coin = kit::select(&format!("coin{turn}"), "", text(&screen["coin"], "id"), &coins);
        let money = kit::select(&format!("currency{turn}"), "", text(screen, "currency"), currencies());
        let mut sides = if screen["flipped"] == true { [money, coin] } else { [coin, money] };
        for (side, title) in sides.iter_mut().zip(["From", "To"]) {
            side["props"]["title"] = json!(title);
        }
        let [from, to] = sides;
        let mut children = vec![kit::field("TextField", &format!("amount{turn}"), "Amount", screen["amount"].clone(), json!({"required": true})), from, to];
        let mut actions = vec![view.submit("Calculate", "calculate", Value::Null)];
        let result = &screen["result"];
        if result.is_object() {
            children.push(ui::node("Form.Description", json!({"title": "Result", "text": result["line"]}), vec![]));
            actions.push(kit::copy(view, "Copy Result", text(result, "shown"), "Copied"));
            actions.push(kit::copy(view, "Copy Result Without Formatting", text(result, "plain"), "Copied without formatting"));
        }
        actions.push(view.submit("Swap Field Order", "swap", Value::Null));
        actions.push(view.submit("Choose Another Coin", "find", Value::Null));
        ("Calculate".into(), kit::form(children, actions))
    }

    /// Takes over what is typed in the form.
    fn keep(screen: &mut Value, values: &Value) {
        let turn = screen["turn"].as_u64().unwrap_or(0);
        if let Some(amount) = values[format!("amount{turn}")].as_str() {
            screen["amount"] = json!(ui::clean_line(amount, 60));
        }
        let currency = text(values, &format!("currency{turn}"));
        if currencies().iter().any(|(id, _)| id == currency) {
            screen["currency"] = json!(currency);
        }
        let chosen = &values[format!("coin{turn}")];
        if let Some(coin) = kit::array(&screen["offers"]).iter().find(|c| c["id"] == *chosen).cloned() {
            screen["coin"] = coin;
        }
    }

    /// New field ids make the app show the values of the screen instead of what was typed.
    fn turn(screen: &mut Value) {
        screen["turn"] = json!(screen["turn"].as_u64().unwrap_or(0) + 1);
    }

    async fn calculate(screen: &mut Value) -> Result<After, Fault> {
        screen["result"] = Value::Null;
        let amount: f64 = kit::amount(text(screen, "amount"))
            .and_then(|a| a.parse().ok())
            .ok_or("Enter an amount above zero, for example 0.25.")?;
        let currency = text(screen, "currency").to_owned();
        let symbol = text(&screen["coin"], "symbol").to_uppercase();
        let price = price(text(&screen["coin"], "id"), &currency).await?;
        let (total, unit, given) = if screen["flipped"] == true { (amount / price, symbol.as_str(), currency.as_str()) } else { (amount * price, currency.as_str(), symbol.as_str()) };
        if !total.is_finite() {
            return Err("This amount is too large.".into());
        }
        // A coin's symbol can be the same as a currency's sign, so coins always show their symbol.
        let shown = if screen["flipped"] == true { format!("{} {unit}", kit::fine(total)) } else { shown(total, unit) };
        let line = format!("{} {} = {shown}", kit::fine(amount), given.to_uppercase());
        screen["result"] = json!({"shown": shown, "plain": total.to_string(), "line": line});
        Ok(After::Said(line))
    }
}

impl App for Gecko {
    fn home(&self, command: &str, payload: &Value) -> Value {
        match command {
            "calculate" => json!({"kind": "calculate", "amount": "1", "currency": currency(&payload["preferences"])}),
            _ => json!({"kind": "coins", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let force = screen["force"] == true;
        match text(screen, "kind") {
            "history" => screen["prices"] = history(text(&screen["coin"], "id"), currency(prefs)).await?,
            "info" => screen["info"] = info(text(&screen["coin"], "id")).await?,
            "calculate" => {
                let catalog = catalog(ctx, force).await?;
                let favorites = favorites(ctx).await;
                let mut offers: Vec<&Coin> = favorites.iter().filter_map(|id| catalog.coins.iter().find(|c| c.id == *id)).collect();
                offers.extend(find(&catalog.coins, "", OFFERED));
                let bitcoin = catalog.coins.iter().find(|c| c.id == "bitcoin");
                offers.extend(bitcoin);
                let first = bitcoin.or(offers.first().copied()).ok_or("CoinGecko sent no coins. Try again later.")?;
                if screen["coin"].is_null() {
                    screen["coin"] = value_of(first);
                }
                let mut offers: Vec<Value> = offers.into_iter().map(value_of).collect();
                offers.push(screen["coin"].clone());
                let mut seen = std::collections::HashSet::new();
                offers.retain(|c| seen.insert(text(c, "id").to_owned()));
                screen["offers"] = json!(offers);
            }
            _ => {
                let catalog = catalog(ctx, force).await?;
                let favorites = favorites(ctx).await;
                let query = text(screen, "query").to_owned();
                let starred: Vec<Value> = catalog
                    .coins
                    .iter()
                    .filter(|c| favorites.contains(&c.id) && kit::matches(&query, &[&c.name, &c.symbol]))
                    .map(value_of)
                    .collect();
                screen["found"] = find(&catalog.coins, &query, ROWS).into_iter().map(value_of).collect();
                screen["starred"] = json!(starred);
                screen["favorites"] = json!(favorites);
                screen["failed"] = json!(catalog.failed);
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "history" => Self::history(screen, prefs, view),
            "info" => Self::info(screen, view),
            "calculate" => Self::calculator(screen, view),
            _ => Self::coins(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        match act.verb {
            "favorite" => {
                let (id, name) = (text(&act.data, "id"), text(&act.data, "name"));
                let added = toggle_favorite(ctx, id.into()).await?;
                let mut rows = kit::array(&screen["starred"]).to_vec();
                rows.retain(|coin| coin["id"] != act.data["id"]);
                if added {
                    rows.push(act.data.clone());
                }
                screen["starred"] = json!(rows);
                screen["favorites"] = json!(favorites(ctx).await);
                Ok(After::Said(format!("{name} {} favorites", if added { "added to" } else { "removed from" })))
            }
            "price" => {
                let currency = currency(act.prefs);
                let price = price(text(&act.data, "id"), currency).await?;
                Ok(After::Said(format!("{}: {}", text(&act.data, "name"), shown(price, currency))))
            }
            "calculate" => {
                Self::keep(screen, act.values);
                Self::calculate(screen).await
            }
            "swap" => {
                Self::keep(screen, act.values);
                Self::turn(screen);
                screen["flipped"] = json!(screen["flipped"] != true);
                screen["result"] = Value::Null;
                Ok(After::Redraw)
            }
            "find" => {
                Self::keep(screen, act.values);
                Self::turn(screen);
                Ok(After::Push(json!({"kind": "coins", "server": true, "pick": true, "offers": screen["offers"]})))
            }
            "use" => {
                let mut offers = kit::array(&screen["offers"]).to_vec();
                if !offers.iter().any(|c| c["id"] == act.data["id"]) {
                    offers.insert(0, act.data.clone());
                }
                Ok(After::Return(json!({"coin": act.data, "offers": offers, "result": null})))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Gecko, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coins() -> Vec<Coin> {
        let raw = json!([
            {"id": "bitcoin-fake", "symbol": "btc", "name": "BTC"}, {"id": "bitcoin", "symbol": "btc", "name": "Bitcoin"},
            {"id": "wrapped-bitcoin", "symbol": "wbtc", "name": "Wrapped Bitcoin"}, {"id": "мем", "symbol": "мем", "name": "Мемкоин 🚀"},
            {"id": "../x", "symbol": "x", "name": "x"}, {"id": "y", "symbol": "y", "name": " "}, 7,
        ]);
        build(&list_shape(&raw).unwrap(), &top_shape(&json!([{"id": "bitcoin"}, {"id": "wrapped-bitcoin"}])).unwrap())
    }

    #[test]
    fn a_large_coin_comes_before_its_copies() {
        let coins = coins();
        assert_eq!(coins.len(), 4);
        let ids = |query: &str| find(&coins, query, 10).into_iter().map(|c| c.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids("BTC"), ["bitcoin", "bitcoin-fake", "wrapped-bitcoin"]);
        assert_eq!(ids("bitcoin wrapped"), ["wrapped-bitcoin"]);
        assert_eq!(ids("МЕМ"), ["мем"]);
        assert_eq!(ids(""), ["bitcoin", "wrapped-bitcoin"]);
        assert!(ids("нет такой").is_empty());
        assert_eq!(find(&coins, "b", 1).len(), 1);
    }

    #[test]
    fn nonsense_is_not_a_list() {
        for bad in [json!(null), json!({}), json!([1, 2])] {
            assert!(list_shape(&bad).is_err() && top_shape(&bad).is_err());
        }
    }

    #[test]
    fn currencies_come_from_the_settings() {
        assert!(currencies().len() > 50 && currencies().iter().any(|(id, title)| id == "eur" && title.contains("Euro")));
        assert_eq!((currency(&json!({"currency": "eur"})), currency(&json!({"currency": "???"}))), ("eur", "usd"));
    }
}
