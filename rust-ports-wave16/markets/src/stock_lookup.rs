//! Stock Lookup: find a stock and see its last quote from Alpha Vantage.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Meta, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://www.alphavantage.co/query";
const KEY_PAGE: (&str, &str) = ("Get a Free API Key", "https://www.alphavantage.co/support/#api-key");
const RECENT: &str = "recent";

struct Lookup;

/// How Yahoo names the exchanges that Alpha Vantage writes behind the point.
const YAHOO: [(&str, &str); 10] =
    [("LON", "L"), ("DEX", "DE"), ("PAR", "PA"), ("TRT", "TO"), ("TRV", "V"), ("SAO", "SA"), ("BSE", "BO"), ("AMS", "AS"), ("SHH", "SS"), ("SHZ", "SZ")];

fn yahoo(symbol: &str) -> String {
    match symbol.rsplit_once('.') {
        Some((name, exchange)) => match YAHOO.iter().find(|(from, _)| *from == exchange) {
            Some((_, to)) => format!("{name}.{to}"),
            None => symbol.to_owned(),
        },
        None => symbol.to_owned(),
    }
}

/// The pages about a stock: name of the site and address.
fn links(symbol: &str) -> [(&'static str, &'static str, String); 4] {
    let plain = symbol.rsplit_once('.').map_or(symbol, |(name, _)| name);
    let encoded = sdk::encode_component(plain);
    [
        ("Google", "View on Google Finance", format!("https://www.google.com/search?q=%24{encoded}+stock")),
        ("Yahoo Finance", "View on Yahoo Finance", format!("https://finance.yahoo.com/quote/{}", sdk::encode_component(&yahoo(symbol)))),
        ("TradingView", "View on TradingView", format!("https://www.tradingview.com/symbols/{encoded}/")),
        ("X", "View on X", format!("https://x.com/search?q=%24{encoded}")),
    ]
}

/// The service answers with status 200 to everything and explains itself in a text that can
/// contain the key, so that text is never shown.
fn refusal(body: &Value) -> Option<Fault> {
    let said = ["Information", "Note", "Error Message"].iter().find_map(|name| body[*name].as_str())?.to_lowercase();
    Some(if said.contains("rate limit") || said.contains("requests per") || said.contains("call frequency") || said.contains("sparingly") {
        "Alpha Vantage allows only a few requests a minute and a day with a free key, and yours are used up. Try again later.".into()
    } else if said.contains("apikey") || said.contains("api key") {
        Fault::setup("Alpha Vantage did not accept the API key. Check it in the extension settings.", Some(KEY_PAGE))
    } else {
        "Alpha Vantage refused this request. Try another symbol.".into()
    })
}

async fn ask(function: &str, (name, value): (&str, &str), prefs: &Value) -> Result<Value, Fault> {
    let key = pref(prefs, "apiKey");
    if key.is_empty() {
        return Err(Fault::setup("Stock Lookup needs a free Alpha Vantage API key. Get one, then add it in the extension settings.", Some(KEY_PAGE)));
    }
    let query = kit::query(&[("function", function), (name, value), ("apikey", key)]);
    let body = web::Request::get(format!("{API}?{query}")).json().await?;
    match refusal(&body) {
        Some(fault) => Err(fault),
        None => Ok(body),
    }
}

fn found(body: &Value) -> Result<Vec<Value>, Fault> {
    let matches = body["bestMatches"].as_array().ok_or("Alpha Vantage sent an unexpected answer. Try again later.")?;
    Ok(matches
        .iter()
        .filter(|m| !text(m, "1. symbol").is_empty())
        .map(|m| json!({"symbol": kit::show(&m["1. symbol"]), "name": kit::show(&m["2. name"]), "region": kit::show(&m["4. region"]), "currency": kit::show(&m["8. currency"])}))
        .collect())
}

fn quote(body: &Value) -> Result<Value, Fault> {
    let quote = &body["Global Quote"];
    let price = num(&quote["05. price"]).ok_or("Alpha Vantage has no quote for this symbol")?;
    Ok(json!({"price": price, "open": num(&quote["02. open"]), "high": num(&quote["03. high"]), "low": num(&quote["04. low"]),
        "volume": num(&quote["06. volume"]), "day": kit::show(&quote["07. latest trading day"]), "before": num(&quote["08. previous close"]),
        "change": num(&quote["09. change"]), "percent": num(&json!(text(quote, "10. change percent").trim_end_matches('%')))}))
}

async fn recent(ctx: &ExtensionContext) -> Value {
    let store = sdk::read_store(ctx, RECENT).await.unwrap_or_default();
    json!(kit::array(&store["stocks"]))
}

fn rows(stocks: &Value, group: &str, view: &mut View) -> Vec<Value> {
    let row = |(index, stock): (usize, &Value)| {
        let symbol = text(stock, "symbol");
        let actions = vec![view.action(&format!("View {symbol}"), "view", stock.clone()), kit::refresh(view)];
        let notes = vec![text(stock, "currency").to_owned(), text(stock, "region").to_owned()];
        Row { id: &format!("{group}-{index}"), title: symbol, subtitle: text(stock, "name"), icon: json!("\u{1f4c8}"), notes, actions, ..Row::default() }.build()
    };
    kit::array(stocks).iter().enumerate().map(row).collect()
}

impl App for Lookup {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        if screen["kind"] == "quote" {
            screen["quote"] = quote(&ask("GLOBAL_QUOTE", ("symbol", text(&screen["stock"], "symbol")), prefs).await?)?;
            return Ok(());
        }
        let query = text(screen, "query").to_owned();
        screen["recent"] = recent(ctx).await;
        screen["found"] = json!([]);
        if !query.is_empty() {
            screen["found"] = json!(found(&ask("SYMBOL_SEARCH", ("keywords", &query), prefs).await?)?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "quote" {
            return draw_quote(screen, view);
        }
        let query = text(screen, "query");
        let (stocks, title) = if query.is_empty() { (&screen["recent"], "Recently Viewed") } else { (&screen["found"], "Stocks") };
        let rows = rows(stocks, "stock", view);
        let child = if !rows.is_empty() {
            ui::section(title, rows)
        } else if query.is_empty() {
            ui::empty("List.EmptyView", "Search for a Stock", "Type a symbol or a company name", &[])
        } else {
            let refresh = kit::refresh(view);
            ui::empty("List.EmptyView", "No Stocks", &format!("Nothing matches \"{query}\""), &[refresh])
        };
        ("Stock Lookup".into(), kit::list(vec![child], kit::own_search("Symbol or company name", false)))
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let stock = act.data.clone();
        // The stock can still be viewed when it cannot be remembered.
        let _ = sdk::update_store(ctx, RECENT, move |store| {
            let mut stocks = kit::array(&store["stocks"]).to_vec();
            stocks.retain(|known| known["symbol"] != stock["symbol"]);
            stocks.insert(0, stock);
            stocks.truncate(10);
            store["stocks"] = json!(stocks);
            Ok(())
        })
        .await;
        screen["recent"] = recent(ctx).await;
        Ok(After::Push(json!({"kind": "quote", "stock": act.data})))
    }
}

fn draw_quote(screen: &Value, view: &mut View) -> (String, Value) {
    let (stock, quote) = (&screen["stock"], &screen["quote"]);
    let (symbol, currency) = (text(stock, "symbol"), text(stock, "currency"));
    let money = |name: &str| {
        num(&quote[name]).map_or_else(|| "-".into(), |value| match currency {
            // Prices in London are in pence.
            "GBX" | "GBp" => format!("{}p", kit::grouped(value, 2)),
            _ => kit::with_currency(&kit::fine(value), currency),
        })
    };
    let title = format!("{symbol}: {}", text(stock, "name"));
    let markdown = format!(
        "# {}\n\n## {}\n\n{}",
        ui::escape_markdown(&title),
        ui::escape_markdown(&money("price")),
        ui::escape_markdown(&format!("Last trading day: {}", kit::day(text(quote, "day")))),
    );
    let mut facts = vec![
        Meta::Label("Open", money("open")),
        Meta::Label("High", money("high")),
        Meta::Label("Low", money("low")),
        Meta::Label("Volume", num(&quote["volume"]).map_or_else(|| "-".into(), |v| kit::grouped(v, 0))),
        Meta::Label("Previous Close", money("before")),
        Meta::Label("Change", money("change")),
        Meta::Label("Change in Percent", num(&quote["percent"]).map_or_else(|| "-".into(), |p| kit::percent(p, 2))),
        Meta::Rule,
    ];
    let mut actions = vec![];
    for (site, label, url) in links(symbol) {
        actions.push(view.action(label, "open", url.as_str()));
        facts.push(Meta::Link(site, symbol.to_owned(), url));
    }
    actions.push(kit::refresh(view));
    (title, kit::detail(&markdown, &facts, actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Lookup, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_site_gets_its_own_symbol() {
        assert_eq!((yahoo("TSCO.LON"), yahoo("AAPL"), yahoo("BRK.B")), ("TSCO.L".into(), "AAPL".into(), "BRK.B".into()));
        let urls = links("TSCO.LON").map(|l| l.2);
        assert_eq!(urls[1], "https://finance.yahoo.com/quote/TSCO.L");
        assert_eq!(urls[2], "https://www.tradingview.com/symbols/TSCO/");
        assert!(links("Ё/../&").iter().all(|(_, _, url)| web::safe_link(url).is_some() && !url.contains("/..") && !url.contains('&')));
    }

    #[test]
    fn a_refusal_never_repeats_the_key() {
        let limit = refusal(&json!({"Information": "We have detected your API key as SECRETKEY and our standard API rate limit is 25 requests per day."})).unwrap();
        assert!(!limit.settings && limit.message.contains("Try again later") && !limit.message.contains("SECRET"));
        assert!(refusal(&json!({"Error Message": "the parameter apikey is invalid or missing."})).unwrap().settings);
        assert!(!refusal(&json!({"Error Message": "Invalid API call. Please retry"})).unwrap().settings);
        assert!(refusal(&json!({"bestMatches": []})).is_none());
    }

    #[test]
    fn quotes_need_a_price() {
        assert!(quote(&json!({"Global Quote": {}})).is_err() && quote(&json!([])).is_err() && found(&json!({})).is_err());
        let q = quote(&json!({"Global Quote": {"05. price": "342.43", "10. change percent": "-0.2606%"}})).unwrap();
        assert_eq!((num(&q["price"]), num(&q["percent"]), num(&q["open"])), (Some(342.43), Some(-0.2606), None));
    }
}
