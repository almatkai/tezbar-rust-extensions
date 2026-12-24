//! Zacks Stock Ranking: find a stock, read its Zacks Rank and key figures, return to recent ones.
use crate::kit::{self, num, text, Act, After, App, Fault, Meta, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SEARCH: &str = "https://query1.finance.yahoo.com/v1/finance/search";
const QUOTES: &str = "https://quote-feed.zacks.com/index";
const STORE: &str = "recents";
const KEEP: usize = 10;

struct Zacks;

/// `brk-b` as Zacks writes it, `BRK.B`. `None` for something that cannot be a ticker.
fn ticker(raw: &str) -> Option<String> {
    let symbol = raw.trim().trim_start_matches('$').to_uppercase().replace('-', ".");
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '^' | '=');
    ((1..=16).contains(&symbol.len()) && symbol.chars().all(valid)).then_some(symbol)
}

fn page(symbol: &str) -> String {
    format!("https://www.zacks.com/stock/quote/{symbol}")
}

fn logo(symbol: &str) -> Value {
    kit::picture(&format!("https://assets.parqet.com/logos/symbol/{symbol}"), "\u{1f3e2}")
}

/// Trading in shares below a dollar needs more digits.
fn price(value: Option<f64>) -> String {
    match value {
        Some(v) if v != 0.0 && v.abs() < 1.0 => format!("${}", kit::grouped(v, 4)),
        Some(v) => kit::dollars(v),
        None => "-".into(),
    }
}

fn rank_color(rank: &str) -> Option<&'static str> {
    Some(match rank {
        "1" | "2" => "Green",
        "3" => "Yellow",
        "4" => "Orange",
        "5" => "Red",
        _ => return None,
    })
}

fn rank(quote: &Value) -> String {
    let number = text(quote, "rank");
    if rank_color(number).is_none() { String::new() } else { format!("{number} - {}", text(quote, "rank_text")) }
}

fn change(quote: &Value) -> String {
    let (Some(change), Some(percent)) = (num(&quote["change"]), num(&quote["percent"])) else { return String::new() };
    let plus = if change > 0.0 { "+" } else { "" };
    format!("{plus}{} ({})", kit::dollars(change), kit::percent(percent, 2))
}

/// The top level of the feed also has SUNGARD_* fields, but those stopped in 2014 and sit under
/// wrong names. The current ones are in `source.sungard`.
fn shape(body: &Value, symbol: &str) -> Option<Value> {
    let raw = &body[symbol];
    let now = &raw["source"]["sungard"];
    let name = kit::first([kit::show(&raw["name"]), kit::show(&now["name"])]);
    let last = num(&raw["last"]).or_else(|| num(&now["close"]));
    if name.is_empty() && last.is_none() {
        return None;
    }
    Some(json!({
        "name": if name.is_empty() { symbol } else { &name }, "last": last,
        "change": num(&raw["net_change"]), "percent": num(&raw["percent_net_change"]),
        "previous": num(&raw["previous_close"]), "updated": kit::show(&raw["updated"]),
        "rank": kit::show(&raw["zacks_rank"]), "rank_text": kit::show(&raw["zacks_rank_text"]),
        "open": num(&now["open"]), "bid": num(&now["bid"]), "ask": num(&now["ask"]),
        "low": num(&now["yrlow"]), "high": num(&now["yrhigh"]), "volume": num(&now["volume"]),
        "pe": num(&now["pe_ratio"]), "eps": num(&now["earnings"]), "cap": num(&now["market_cap"]),
        "dividend": num(&now["dividend"]), "yield": num(&raw["dividend_yield"]).or_else(|| num(&now["yield"])),
    }))
}

async fn quote(symbol: String) -> Result<Value, String> {
    let url = format!("{QUOTES}?{}", kit::query(&[("t", &symbol)]));
    let body = web::Request::get(url).json().await?;
    shape(&body, &symbol).ok_or_else(|| format!("Zacks has no data for {symbol}. Check the ticker."))
}

async fn search(words: &str) -> Result<Value, String> {
    let query = kit::query(&[("q", words), ("quotesCount", "10"), ("newsCount", "0"), ("listsCount", "0")]);
    let body = web::Request::get(format!("{SEARCH}?{query}")).json().await?;
    Ok(found(&body))
}

fn found(body: &Value) -> Value {
    kit::array(&body["quotes"])
        .iter()
        .filter(|q| matches!(q["quoteType"].as_str(), Some("EQUITY" | "ETF")))
        .filter_map(|q| {
            let name = kit::first([kit::show(&q["longname"]), kit::show(&q["shortname"])]);
            Some(json!({"symbol": ticker(text(q, "symbol"))?, "name": name, "exchange": kit::show(&q["exchDisp"])}))
        })
        .collect()
}

fn ago(at: i64, now: i64) -> String {
    match (now - at).max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

async fn change_recents(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let mut stocks = kit::array(&store["stocks"]).to_vec();
        change(&mut stocks);
        stocks.truncate(KEEP);
        store["stocks"] = json!(stocks);
        Ok(())
    })
    .await
    .map(|_| ())
}

fn stock_actions(view: &mut View, symbol: &str) -> Vec<String> {
    vec![
        view.action("View Stock Details", "push", json!({"kind": "stock", "symbol": symbol})),
        view.action("Open on Zacks.com", "open", page(symbol)),
        kit::copy(view, "Copy Ticker", symbol, "Ticker copied"),
    ]
}

impl Zacks {
    fn results(screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for stock in kit::array(&screen["results"]) {
            let symbol = text(stock, "symbol");
            let (subtitle, notes) = (text(stock, "name"), vec![text(stock, "exchange").to_owned()]);
            let actions = stock_actions(view, symbol);
            rows.push(Row { id: symbol, title: symbol, subtitle, icon: logo(symbol), notes, actions, ..Row::default() }.build());
        }
        let query = text(screen, "query");
        let child = if !rows.is_empty() {
            ui::section("Search Results", rows)
        } else if query.is_empty() {
            ui::empty("List.EmptyView", "Search for a Stock", "Type a ticker or a company name", &[])
        } else {
            let refresh = kit::refresh(view);
            ui::empty("List.EmptyView", "No Results", &format!("No stock matches \"{query}\""), &[refresh])
        };
        ("Zacks Search".into(), kit::list(vec![child], kit::own_search("Search by ticker or company", false)))
    }

    fn recents(screen: &Value, view: &mut View) -> (String, Value) {
        let stocks = kit::array(&screen["stocks"]);
        let props = json!({"searchBarPlaceholder": "Filter recent stocks"});
        if stocks.is_empty() {
            let empty = ui::empty("List.EmptyView", "No Recent Stocks", "Stocks you look at appear here", &[]);
            return ("Recent Stocks".into(), kit::list(vec![empty], props));
        }
        let (refresh, now) = (kit::refresh(view), Utc::now().timestamp());
        let mut rows = vec![];
        for stock in stocks {
            let (symbol, quote) = (text(stock, "symbol"), &stock["quote"]);
            let mut notes = vec![];
            if quote.is_object() {
                notes = vec![price(num(&quote["last"])), num(&quote["percent"]).map_or_else(String::new, |p| kit::percent(p, 2))];
                let rank = rank(quote);
                notes.push(if rank.is_empty() { rank } else { format!("Rank {rank}") });
            }
            notes.push(ago(stock["at"].as_i64().unwrap_or(now), now));
            let mut actions = stock_actions(view, symbol);
            actions.push(refresh.clone());
            actions.push(kit::danger(view, "Remove from Recents", "remove", json!(symbol)));
            actions.push(kit::danger(view, "Clear All Recents", "clear", Value::Null));
            let subtitle = kit::first([kit::show(&quote["name"]), kit::show(&stock["name"])]);
            rows.push(Row { id: symbol, title: symbol, subtitle: &subtitle, icon: logo(symbol), notes, actions, ..Row::default() }.build());
        }
        let title = match screen["trouble"].as_str() {
            Some(reason) => format!("Recent Stocks. Some quotes are missing: {reason}"),
            None => "Recent Stocks".into(),
        };
        ("Recent Stocks".into(), kit::list(vec![ui::section(&title, rows)], props))
    }

    fn stock(screen: &Value, view: &mut View) -> (String, Value) {
        let (symbol, quote) = (text(screen, "symbol"), &screen["quote"]);
        let value = |name: &str| num(&quote[name]);
        let plain = |name: &str| value(name).map_or_else(|| "-".into(), |v| kit::grouped(v, 2));
        let short = |name: &str| value(name).map_or_else(|| "-".into(), kit::short);
        let name = text(quote, "name");
        let last = price(value("last"));
        let mark = match value("change") {
            Some(c) if c > 0.0 => "\u{1f7e2}",
            Some(c) if c < 0.0 => "\u{1f534}",
            _ => "",
        };
        let table = [
            ("P/E Ratio", plain("pe")),
            ("Earnings per Share", price(value("eps"))),
            ("Market Cap", format!("${}", short("cap")).replace("$-", "-")),
            ("Previous Close", price(value("previous"))),
            ("Open", price(value("open"))),
            ("Bid / Ask", format!("{} / {}", price(value("bid")), price(value("ask")))),
            ("52 Weeks", format!("{} to {}", price(value("low")), price(value("high")))),
            ("Volume", short("volume")),
        ];
        let mut markdown = format!(
            "# {} ({})\n\n## {last} {mark} {}\n\n| Figure | Value |\n| --- | --- |\n",
            ui::escape_markdown(name), ui::escape_markdown(symbol), ui::escape_markdown(&change(quote)),
        );
        for (label, value) in table {
            markdown += &format!("| {label} | {value} |\n");
        }
        let rank = rank(quote);
        let tag = match rank_color(text(quote, "rank")) {
            Some(color) => (rank, color),
            None => ("Not ranked".into(), "SecondaryText"),
        };
        let facts = [
            Meta::Tags("Zacks Rank", vec![tag]),
            Meta::Rule,
            Meta::Label("Dividend", price(value("dividend"))),
            Meta::Label("Yield", value("yield").map_or_else(|| "-".into(), |y| format!("{y}%"))),
            Meta::Rule,
            Meta::Label("Last Updated", kit::show(&quote["updated"])),
            Meta::Link("Source", "zacks.com".into(), page(symbol)),
        ];
        let actions = vec![
            view.action("Open on Zacks.com", "open", page(symbol)),
            kit::copy(view, "Copy Ticker", symbol, "Ticker copied"),
            kit::copy(view, "Copy Price", &last, "Price copied"),
            kit::refresh(view),
        ];
        (name.into(), kit::detail(&markdown, &facts, actions))
    }
}

impl App for Zacks {
    fn home(&self, command: &str, payload: &Value) -> Value {
        match command {
            "zacks-quick" => json!({"kind": "stock", "symbol": payload["argumentValues"]["ticker"]}),
            "zacks-recents" => json!({"kind": "recents"}),
            _ => json!({"kind": "search", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "stock" => {
                let raw = text(screen, "symbol").trim();
                if raw.is_empty() {
                    return Err("Enter a ticker, for example AAPL.".into());
                }
                let symbol = ticker(raw).ok_or("That is not a ticker. Enter one like AAPL or BRK.B.")?;
                screen["symbol"] = json!(symbol);
                let quote = quote(symbol.clone()).await?;
                let entry = json!({"symbol": symbol, "name": quote["name"], "at": Utc::now().timestamp()});
                screen["quote"] = quote;
                // The quote matters more than the list of recent ones.
                let _ = change_recents(ctx, move |stocks| {
                    stocks.retain(|s| s["symbol"] != entry["symbol"]);
                    stocks.insert(0, entry);
                })
                .await;
            }
            "recents" => {
                let mut stocks = kit::array(&sdk::read_store(ctx, STORE).await?["stocks"]).to_vec();
                let symbols = stocks.iter().map(|s| text(s, "symbol").to_owned()).collect();
                screen["trouble"] = Value::Null;
                for (stock, answer) in stocks.iter_mut().zip(kit::fan_out(symbols, quote).await) {
                    match answer.unwrap_or_else(|| Err("Could not load a quote".into())) {
                        Ok(quote) => stock["quote"] = quote,
                        Err(reason) => screen["trouble"] = json!(reason),
                    }
                }
                screen["stocks"] = json!(stocks);
            }
            _ => {
                let words = text(screen, "query").to_owned();
                screen["results"] = if words.is_empty() { json!([]) } else { search(&words).await? };
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "stock" => Self::stock(screen, view),
            "recents" => Self::recents(screen, view),
            _ => Self::results(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let mut stocks = kit::array(&screen["stocks"]).to_vec();
        let said = match act.verb {
            "remove" => {
                let gone = act.data.clone();
                change_recents(ctx, move |stocks| stocks.retain(|s| s["symbol"] != gone)).await?;
                stocks.retain(|s| s["symbol"] != act.data);
                format!("Removed {}", kit::show(&act.data))
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear all recent stocks?", "The list becomes empty. This cannot be undone.", "Clear").await? {
                    return Ok(After::Redraw);
                }
                change_recents(ctx, Vec::clear).await?;
                stocks.clear();
                "Recent stocks cleared".into()
            }
            _ => return Ok(After::Redraw),
        };
        screen["stocks"] = json!(stocks);
        Ok(After::Said(said))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Zacks, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickers_are_normalized() {
        assert_eq!(ticker(" $brk-b ").as_deref(), Some("BRK.B"));
        for bad in ["", "   ", "два", "A B", "A/../B", "ABCDEFGHIJKLMNOPQ", "\u{1f4c8}"] {
            assert_eq!(ticker(bad), None, "{bad}");
        }
    }

    #[test]
    fn current_figures_win_over_the_old_ones() {
        let body = json!({"X": {"name": "X", "last": "2.5", "net_change": ".89", "SUNGARD_OPEN": "113", "zacks_rank": "3", "zacks_rank_text": "Hold",
            "percent_net_change": "NULL", "source": {"sungard": {"open": "2.4", "market_cap": "4976255082260"}}}});
        let quote = shape(&body, "X").unwrap();
        assert_eq!((num(&quote["open"]), rank(&quote).as_str(), change(&quote).as_str()), (Some(2.4), "3 - Hold", ""));
        assert_eq!(kit::short(num(&quote["cap"]).unwrap()), "5.0T");
        assert_eq!(shape(&json!({"error": "true", "reason": "Invalid ticker"}), "X"), None);
        assert_eq!(shape(&json!([]), "X"), None);
    }

    #[test]
    fn prices_and_ages_are_readable() {
        assert_eq!((price(Some(0.0123)), price(Some(1234.5)), price(None)), ("$0.0123".into(), "$1,234.50".into(), "-".into()));
        assert_eq!([0, 59, 60, 7200, 200_000, -5].map(|s| ago(0, s)), ["just now", "just now", "1m ago", "2h ago", "2d ago", "just now"]);
    }

    #[test]
    fn only_stocks_and_funds_are_found() {
        let body = json!({"quotes": [{"symbol": "BRK-B", "quoteType": "EQUITY", "shortname": "Berkshire"}, {"symbol": "BTC-USD", "quoteType": "CRYPTOCURRENCY"}, {"quoteType": "ETF"}, 5]});
        assert_eq!(found(&body), json!([{"symbol": "BRK.B", "name": "Berkshire", "exchange": ""}]));
    }
}
