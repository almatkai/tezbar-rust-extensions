//! Stock Tracker: prices from Yahoo Finance, a list of favorites and prices in the menu bar.
use crate::{
    kit::{self, num, text, Act, After, App, Fault, Meta, Row, View},
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://query1.finance.yahoo.com";
/// The service refuses clients that do not name a browser.
const AGENT: &str = "Mozilla/5.0 (compatible; stock-tracker)";
const LISTS: &str = "lists";
const QUOTES: &str = "menubar-quotes";
/// Yahoo answers for at most this many symbols at once.
const MOST: usize = 100;

struct Tracker;
pub struct StockMenu;

// ---- Yahoo Finance ----

#[derive(Clone)]
struct Session {
    cookie: String,
    crumb: String,
}

/// An anonymous visit: a cookie and the code that goes with it. It lives in memory only.
static SESSION: Mutex<Option<Session>> = Mutex::const_new(None);

fn cookie(reply: &web::Reply) -> String {
    let pairs = reply.headers.get_all("set-cookie").iter().filter_map(|h| h.to_str().ok()?.split(';').next());
    pairs.map(str::trim).filter(|p| p.contains('=') && p.len() < 4096).collect::<Vec<_>>().join("; ")
}

async fn session(renew: bool) -> Result<Session, String> {
    let mut kept = SESSION.lock().await;
    if let Some(session) = kept.as_ref().filter(|_| !renew) {
        return Ok(session.clone());
    }
    *kept = None;
    // This page has no content (404); only its cookie matters.
    let cookie = cookie(&web::Request::get("https://fc.yahoo.com/").header("User-Agent", AGENT).send().await?);
    if cookie.is_empty() {
        return Err("Yahoo Finance did not open a session. Try again later.".into());
    }
    let reply = web::Request::get(format!("{API}/v1/test/getcrumb")).header("User-Agent", AGENT).header("Cookie", cookie.as_str()).send().await?;
    let crumb = reply.success()?.text().trim().to_owned();
    if crumb.is_empty() || crumb.len() > 64 || crumb.contains(['<', '{', ' ']) {
        return Err("Yahoo Finance did not open a session. Try again later.".into());
    }
    let session = Session { cookie, crumb };
    *kept = Some(session.clone());
    Ok(session)
}

fn keep(quote: &Value) -> Option<Value> {
    let symbol = text(quote, "symbol");
    if symbol.is_empty() {
        return None;
    }
    // Outside the opening hours the last trade counts, if there was one.
    let extra = match text(quote, "marketState") {
        "PRE" | "PREPRE" if num(&quote["preMarketPrice"]).is_some() => "preMarket",
        "PRE" | "PREPRE" | "POST" | "POSTPOST" | "CLOSED" if num(&quote["postMarketPrice"]).is_some() => "postMarket",
        _ => "regularMarket",
    };
    let now = |name: &str| num(&quote[format!("{extra}{name}")]);
    Some(json!({
        "symbol": kit::show(&quote["symbol"]), "name": kit::first([kit::show(&quote["shortName"]), kit::show(&quote["longName"]), kit::show(&quote["displayName"])]),
        "type": kit::show(&quote["typeDisp"]), "exchange": kit::show(&quote["fullExchangeName"]), "state": kit::show(&quote["marketState"]),
        "currency": kit::show(&quote["currency"]), "price": now("Price"), "change": now("Change"), "percent": now("ChangePercent"),
        "before": num(&quote["regularMarketPreviousClose"]), "open": num(&quote["regularMarketOpen"]), "cap": num(&quote["marketCap"]),
    }))
}

/// Quotes in the order of `symbols`; unknown symbols are missing.
async fn quotes(symbols: &[String]) -> Result<Vec<Value>, String> {
    if symbols.is_empty() {
        return Ok(vec![]);
    }
    let list = symbols.iter().take(MOST).cloned().collect::<Vec<_>>().join(",");
    let mut renew = false;
    loop {
        let session = session(renew).await?;
        let url = format!("{API}/v7/finance/quote?{}", kit::query(&[("symbols", &list), ("crumb", &session.crumb)]));
        let reply = web::Request::get(url).header("User-Agent", AGENT).header("Cookie", session.cookie).send().await?;
        if matches!(reply.status, 401 | 403) && !renew {
            renew = true;
            continue;
        }
        if matches!(reply.status, 401 | 403) {
            return Err("Yahoo Finance refused the request. Try again later.".into());
        }
        let body = reply.success()?.json()?;
        let found = body["quoteResponse"]["result"].as_array().ok_or("Yahoo Finance sent an unexpected answer. Try again later.")?;
        let found: Vec<Value> = found.iter().filter_map(keep).collect();
        return Ok(symbols.iter().filter_map(|symbol| found.iter().find(|q| q["symbol"] == **symbol).cloned()).collect());
    }
}

async fn search(query: &str) -> Result<Vec<String>, String> {
    let url = format!("{API}/v1/finance/search?{}", kit::query(&[("q", query), ("quotesCount", "20"), ("newsCount", "0")]));
    let body = web::Request::get(url).header("User-Agent", AGENT).json().await?;
    let found = body["quotes"].as_array().ok_or("Yahoo Finance sent an unexpected answer. Try again later.")?;
    let mut symbols: Vec<String> = vec![];
    for symbol in found.iter().filter(|q| q["isYahooFinance"] != false).map(|q| kit::show(&q["symbol"])) {
        if !symbol.is_empty() && !symbols.contains(&symbol) {
            symbols.push(symbol);
        }
    }
    Ok(symbols)
}

// ---- Lists ----

async fn lists(ctx: &ExtensionContext) -> (Vec<String>, Vec<String>) {
    let store = sdk::read_store(ctx, LISTS).await.unwrap_or_default();
    let list = |name: &str| kit::array(&store[name]).iter().filter_map(|s| s.as_str().map(str::to_owned)).collect();
    (list("favorites"), list("menubar"))
}

fn change_list(list: &mut Vec<Value>, symbol: &Value, what: &str) -> Result<(), String> {
    let place = list.iter().position(|s| s == symbol);
    match (what, place) {
        ("toggle", Some(place)) => {
            list.remove(place);
        }
        ("toggle", None) if list.len() >= MOST => return Err(format!("The list is full: it holds {MOST} stocks")),
        ("toggle", None) => list.push(symbol.clone()),
        ("up", Some(place)) if place > 0 => list.swap(place, place - 1),
        ("down", Some(place)) if place + 1 < list.len() => list.swap(place, place + 1),
        _ => {}
    }
    Ok(())
}

// ---- Texts ----

/// Shares in London are quoted in pence, but the value of the company in pounds.
fn money(value: Option<f64>, currency: &str) -> String {
    match (value, currency) {
        (None, _) => "-".into(),
        (Some(value), "GBp" | "GBX") => format!("{}p", kit::grouped(value, 2)),
        // Small coins and currencies have prices below a cent.
        (Some(value), _) if value != 0.0 && value.abs() < 1.0 => kit::with_currency(&kit::fine(value), currency),
        (Some(value), _) => kit::cash(value, currency),
    }
}

fn cap(value: Option<f64>, currency: &str) -> String {
    let currency = if matches!(currency, "GBp" | "GBX") { "GBP" } else { currency };
    value.map_or_else(|| "-".into(), |v| kit::with_currency(&kit::short(v), currency))
}

fn arrow(quote: &Value) -> &'static str {
    match num(&quote["change"]) {
        Some(change) if change > 0.0 => "\u{1f7e2}",
        Some(change) if change < 0.0 => "\u{1f534}",
        _ => "\u{26aa}",
    }
}

fn percent(quote: &Value) -> String {
    num(&quote["percent"]).map_or_else(|| "-".into(), |p| kit::percent(p, 2))
}

fn market(state: &str) -> &str {
    match state {
        "PRE" | "PREPRE" => "Pre-Market",
        "REGULAR" => "Open",
        "POST" | "POSTPOST" => "After Hours",
        "CLOSED" => "Closed",
        "" => "Unknown",
        other => other,
    }
}

fn page(symbol: &str) -> String {
    format!("https://finance.yahoo.com/quote/{}", sdk::encode_component(symbol))
}

fn time(at: &Value) -> String {
    let at = at.as_i64().and_then(|s| DateTime::from_timestamp(s, 0));
    at.map_or_else(String::new, |t| t.with_timezone(&Local).format("%H:%M:%S").to_string())
}

fn facts(quote: &Value) -> Vec<Meta> {
    let currency = text(quote, "currency");
    vec![
        Meta::Label("Name", text(quote, "name").into()),
        Meta::Label("Symbol", text(quote, "symbol").into()),
        Meta::Label("Type", text(quote, "type").into()),
        Meta::Rule,
        Meta::Label("Exchange", text(quote, "exchange").into()),
        Meta::Label("Market", market(text(quote, "state")).into()),
        Meta::Rule,
        Meta::Label("Price", money(num(&quote["price"]), currency)),
        Meta::Label("Previous Close", money(num(&quote["before"]), currency)),
        Meta::Label("Open", money(num(&quote["open"]), currency)),
        Meta::Label("Change", format!("{} ({})", money(num(&quote["change"]), currency), percent(quote))),
        Meta::Label("Market Cap", cap(num(&quote["cap"]), currency)),
    ]
}

impl App for Tracker {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let query = text(screen, "query").to_owned();
        let (favorites, menubar) = lists(ctx).await;
        let symbols = if query.is_empty() { favorites.clone() } else { search(&query).await? };
        screen["quotes"] = json!(quotes(&symbols).await?);
        screen["favorites"] = json!(favorites);
        screen["menubar"] = json!(menubar);
        screen["at"] = json!(Utc::now().timestamp());
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let (favorites, menubar) = (kit::array(&screen["favorites"]), kit::array(&screen["menubar"]));
        // The list follows the order of the favorites, also right after a move.
        let all = kit::array(&screen["quotes"]);
        let listed: Vec<&Value> = if query.is_empty() { favorites.iter().filter_map(|s| all.iter().find(|q| q["symbol"] == *s)).collect() } else { all.iter().collect() };
        let refresh = kit::refresh(view);
        let row = |quote: &&Value| {
            let symbol = text(quote, "symbol");
            let (favorite, pinned) = (favorites.contains(&quote["symbol"]), menubar.contains(&quote["symbol"]));
            let mut actions = vec![view.action("Open in Yahoo Finance", "open", page(symbol))];
            if query.is_empty() {
                actions.push(view.action("Move Up in Favorites", "up", symbol));
                actions.push(view.action("Move Down in Favorites", "down", symbol));
            }
            actions.push(view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", symbol));
            actions.push(view.action(if pinned { "Remove from Menu Bar" } else { "Add to Menu Bar" }, "menubar", symbol));
            actions.push(refresh.clone());
            let extra = match market(text(quote, "state")) {
                state @ ("Pre-Market" | "After Hours") => state.to_owned(),
                _ => String::new(),
            };
            let pin = if pinned { "\u{1f4cc}".to_owned() } else { String::new() };
            let notes = vec![pin, extra, money(num(&quote["price"]), text(quote, "currency"))];
            let subtitle = if favorite && !query.is_empty() { format!("\u{2605} {}", text(quote, "name")) } else { text(quote, "name").to_owned() };
            let mut item = Row { id: &format!("stock-{symbol}"), title: symbol, subtitle: &subtitle, icon: json!(arrow(quote)), notes, actions, ..Row::default() }.build();
            kit::aside(&mut item, "", &facts(quote));
            item
        };
        let rows: Vec<Value> = listed.iter().map(row).collect();
        let mut props = kit::own_search("Search by symbol or company name", false);
        props["isShowingDetail"] = json!(!rows.is_empty());
        let child = if !rows.is_empty() {
            ui::section(&format!("{}, updated {}", if query.is_empty() { "Favorites" } else { "Search Results" }, time(&screen["at"])), rows)
        } else if query.is_empty() && favorites.is_empty() {
            ui::empty("List.EmptyView", "No Favorites Yet", "Search for a stock and add it to the favorites", &[])
        } else if query.is_empty() {
            ui::empty("List.EmptyView", "No Quotes", "Yahoo Finance has no quotes for your favorites right now", &[refresh])
        } else {
            ui::empty("List.EmptyView", "No Stocks", &format!("Nothing matches \"{query}\""), &[refresh])
        };
        ("Stock Tracker".into(), kit::list(vec![child], props))
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let (list, what) = match act.verb {
            "menubar" => ("menubar", "toggle"),
            "favorite" => ("favorites", "toggle"),
            "up" | "down" => ("favorites", act.verb),
            _ => return Ok(After::Redraw),
        };
        let (symbol, what) = (act.data.clone(), what.to_owned());
        sdk::update_store(ctx, LISTS, move |store| {
            let mut entries = kit::array(&store[list]).to_vec();
            change_list(&mut entries, &symbol, &what)?;
            store[list] = json!(entries);
            Ok(())
        })
        .await?;
        let (favorites, menubar) = lists(ctx).await;
        let name = kit::show(&act.data);
        let said = match act.verb {
            "menubar" if !menubar.contains(&name) => format!("{name} removed from the menu bar"),
            "menubar" => format!("{name} added to the menu bar"),
            "favorite" if favorites.contains(&name) => format!("{name} added to favorites"),
            "favorite" => format!("{name} removed from favorites"),
            _ => String::new(),
        };
        (screen["favorites"], screen["menubar"]) = (json!(favorites), json!(menubar));
        if act.verb == "menubar" && !tray::changed().await && menubar.contains(&name) {
            return Ok(After::Said(format!("{said}. Run \"Menu Bar Stocks\" to show it.")));
        }
        Ok(if said.is_empty() { After::Redraw } else { After::Said(said) })
    }
}

// ---- Menu bar ----

/// The quotes for the menu, and why they are old if they are.
async fn menu_quotes(ctx: &ExtensionContext, symbols: &[String], fresh: bool) -> (Value, Option<String>) {
    let saved = sdk::read_store(ctx, QUOTES).await.unwrap_or_default();
    let known = |symbol: &String| kit::array(&saved["quotes"]).iter().any(|q| q["symbol"] == **symbol);
    let age = Utc::now().timestamp() - saved["at"].as_i64().unwrap_or(0);
    if !fresh && (0..60).contains(&age) && symbols.iter().all(known) {
        return (saved, None);
    }
    match quotes(symbols).await {
        Ok(quotes) => {
            let now = json!({"at": Utc::now().timestamp(), "quotes": quotes});
            let copy = now.clone();
            // The copy only bridges a failure, so a failure to write it can wait.
            let _ = sdk::update_store(ctx, QUOTES, move |store| {
                *store = copy;
                Ok(())
            })
            .await;
            (now, None)
        }
        Err(error) => (saved, Some(error)),
    }
}

impl Source for StockMenu {
    const KEY: &'static str = "menubar";
    const EVERY: Duration = if cfg!(feature = "fixture-network") { Duration::from_millis(400) } else { Duration::from_secs(60) };
    const REFRESH: &'static str = "Refresh Now";
    const REMOVE: &'static str = "Remove This Item";

    async fn build(ctx: &ExtensionContext, fresh: bool) -> Menu {
        let (_, symbols) = lists(ctx).await;
        let mut menu = Menu { title: "Stocks".into(), tooltip: "Stock Tracker".into(), ..Menu::default() };
        if symbols.is_empty() {
            menu.label("No stocks yet. Add them with View Stocks.");
        } else {
            let (data, failed) = menu_quotes(ctx, &symbols, fresh).await;
            let line = |symbol: &String| {
                let quote = kit::array(&data["quotes"]).iter().find(|q| q["symbol"] == **symbol)?;
                Some((money(num(&quote["price"]), text(quote, "currency")), quote))
            };
            let first = &symbols[0];
            menu.title = line(first).map_or_else(|| first.clone(), |(price, _)| format!("{first} {price}"));
            menu.tooltip = format!("Stock Tracker: {}", menu.title);
            if data["at"].is_i64() {
                menu.label(&format!("Updated {}", time(&data["at"])));
            }
            for symbol in &symbols {
                let title = match line(symbol) {
                    Some((price, quote)) => format!("{} {symbol}: {price} ({})", arrow(quote), percent(quote)),
                    None => format!("{symbol}: no quote"),
                };
                menu.action(&title, json!({"symbol": symbol}));
            }
            if let Some(reason) = failed {
                menu.label(&format!("Not updated: {reason}"));
            }
        }
        menu.separator();
        menu.command("Open Stock Tracker", "index");
        menu
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, &page(text(data, "symbol"))).await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != StockMenu::KEY {
        return kit::serve(&Tracker, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    tray::enable::<StockMenu>(ctx).await?;
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(sdk::no_view(&format!("Your stocks are now in the {place}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_outside_the_opening_hours_needs_a_trade() {
        let quote = |state: &str| json!({"symbol": "AAPL", "marketState": state, "regularMarketPrice": 10.0, "postMarketPrice": 11.0, "postMarketChange": 1.0});
        let price = |q: Value| num(&keep(&q).unwrap()["price"]);
        assert_eq!((price(quote("REGULAR")), price(quote("POST")), price(quote("PREPRE"))), (Some(10.0), Some(11.0), Some(11.0)));
        let mut early = quote("PRE");
        early["preMarketPrice"] = json!(12.0);
        assert_eq!(price(early), Some(12.0));
        assert_eq!(price(json!({"symbol": "X", "marketState": "POST", "regularMarketPrice": 3})), Some(3.0));
        assert!(keep(&json!({"regularMarketPrice": 3})).is_none() && keep(&json!(null)).is_none());
    }

    #[test]
    fn pence_and_pounds_are_told_apart() {
        assert_eq!((money(Some(534.8), "GBp"), cap(Some(3.4e10), "GBp")), ("534.80p".into(), "\u{a3}34.0B".into()));
        assert_eq!((money(Some(342.43), "USD"), money(Some(0.00012), "USD"), money(None, "USD")), ("$342.43".into(), "$0.00012".into(), "-".into()));
        assert_eq!((money(Some(-1.5), "EUR"), money(Some(5.0), "")), ("-\u{20ac}1.50".into(), "5.00".into()));
    }

    #[test]
    fn moves_stop_at_the_ends() {
        let mut list = vec![json!("A"), json!("B")];
        for (symbol, what, expected) in [("A", "up", "AB"), ("B", "up", "BA"), ("A", "down", "BA"), ("X", "down", "BA"), ("C", "toggle", "BAC"), ("B", "toggle", "AC")] {
            change_list(&mut list, &json!(symbol), what).unwrap();
            assert_eq!(list.iter().map(kit::show).collect::<String>(), expected, "{symbol} {what}");
        }
        let mut full: Vec<Value> = (0..MOST).map(|n| json!(n.to_string())).collect();
        assert!(change_list(&mut full, &json!("Я"), "toggle").is_err() && full.len() == MOST);
    }
}
