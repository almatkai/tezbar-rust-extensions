//! Polymarket: prediction markets with their price history, and the results of traders.
//!
//! Read-only. Events and profiles come from the Gamma API, traders and prices from the second
//! version of the Data API (the first one and the old price history were switched off).
use crate::kit::{self, num, text, Act, After, App, Fault, Meta, Row, View, LINES};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const EVENTS: &str = "https://gamma-api.polymarket.com";
const DATA: &str = "https://data-api.polymarket.com/v2";
const PAGE: usize = 10;
const PERIODS: [(&str, &str); 4] = [("all", "All-Time Profit"), ("month", "Monthly Profit"), ("week", "Weekly Profit"), ("day", "Daily Profit")];
const CATEGORIES: [(&str, &str); 9] = [
    ("politics", "Politics"), ("crypto", "Crypto"), ("sports", "Sports"), ("finance", "Finance"), ("culture", "Culture"),
    ("mentions", "Mentions"), ("weather", "Weather"), ("economics", "Economics"), ("tech", "Tech"),
];

struct Poly;

/// One event can hold hundreds of markets, so lists of events are large.
async fn gamma(path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    web::Request::get(format!("{EVENTS}/{path}?{}", kit::query(query))).limit(32 * 1024 * 1024).timeout(25).json().await
}

async fn data(path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    web::Request::get(format!("{DATA}/{path}?{}", kit::query(query))).json().await
}

const ODD: &str = "Polymarket sent an unexpected answer. Try again later.";

// ---- Markets ----

async fn events(query: &str) -> Result<Vec<Value>, String> {
    let body = if query.is_empty() {
        let order = [("limit", "25"), ("active", "true"), ("archived", "false"), ("closed", "false"), ("order", "volume24hr"), ("ascending", "false"), ("offset", "0")];
        gamma("events", &order).await?
    } else {
        let order = [("q", query), ("page", "1"), ("limit_per_type", "25"), ("type", "events"), ("events_status", "active"), ("sort", "volume_24hr")];
        let body = gamma("public-search", &order).await?;
        // Without a match the list is missing.
        if body.is_object() && body["events"].is_null() { json!([]) } else { body["events"].clone() }
    };
    let list = body.as_array().ok_or(ODD)?;
    Ok(list
        .iter()
        .filter(|e| !text(e, "slug").is_empty() && !text(e, "title").is_empty())
        .map(|e| json!({"slug": e["slug"], "title": kit::show(&e["title"]), "volume": num(&e["volume24hr"]), "markets": kit::array(&e["markets"]).len()}))
        .collect())
}

/// A list that the service sends as JSON inside a text.
fn inner(market: &Value, name: &str) -> Vec<String> {
    let list: Value = serde_json::from_str(text(market, name)).unwrap_or_default();
    kit::array(&list).iter().map(kit::show).collect()
}

fn slim(market: &Value) -> Option<Value> {
    let (names, prices, tokens) = (inner(market, "outcomes"), inner(market, "outcomePrices"), inner(market, "clobTokenIds"));
    let title = kit::first([kit::show(&market["groupItemTitle"]), kit::show(&market["question"])]);
    if names.is_empty() || names.len() != prices.len() || title.is_empty() {
        return None;
    }
    let outcomes: Vec<Value> = names.iter().zip(&prices).enumerate().map(|(i, (name, price))| json!([name, price.parse::<f64>().unwrap_or(0.0), tokens.get(i)])).collect();
    let flags = [("active", "Active"), ("closed", "Closed"), ("featured", "Featured"), ("new", "New"), ("archived", "Archived"), ("restricted", "Restricted")];
    let flags: Vec<&str> = flags.iter().filter(|(name, _)| market[*name] == true).map(|f| f.1).collect();
    Some(json!({"id": kit::show(&market["conditionId"]), "title": title, "question": kit::show(&market["question"]), "slug": kit::show(&market["slug"]),
        "outcomes": outcomes, "flags": flags, "volume": num(&market["volume24hr"]), "spread": num(&market["spread"]),
        "tick": num(&market["orderPriceMinTickSize"]), "least": num(&market["orderMinSize"])}))
}

async fn event(slug: &str) -> Result<Value, String> {
    let mut found = gamma("events", &[("slug", slug)]).await?;
    match found.as_array_mut() {
        Some(list) if !list.is_empty() => Ok(list.swap_remove(0)),
        Some(_) => Err("Polymarket no longer has this event".into()),
        None => Err(ODD.into()),
    }
}

async fn market(slug: &str, id: &str) -> Result<(Value, Value), String> {
    let event = event(slug).await?;
    let market = kit::array(&event["markets"]).iter().find(|m| m["conditionId"] == *id).cloned().ok_or("Polymarket no longer has this market")?;
    Ok((event, market))
}

async fn history(token: String) -> Result<Vec<f64>, String> {
    let body = data("prices-history", &[("token_id", &token), ("interval", "max")]).await?;
    Ok(body["data"].as_array().ok_or(ODD)?.iter().filter_map(|p| num(&p["price"])).collect())
}

fn chance(market: &Value) -> f64 {
    num(&market["outcomes"][0][1]).unwrap_or(0.0)
}

fn chance_text(price: f64) -> String {
    format!("{}%", kit::grouped(price * 100.0, 1))
}

fn volume(value: &Value) -> String {
    format!("24h ${}", kit::short(num(value).unwrap_or(0.0)))
}

fn event_page(slug: &str) -> String {
    format!("https://polymarket.com/event/{}/", sdk::encode_component(slug))
}

// ---- Traders ----

/// `0x84cfffc3...` as `0x84c...d2f63`; other names stay. A name can start with the address.
fn shorten(name: &str) -> String {
    match name.strip_prefix("0x") {
        Some(rest) if name.is_ascii() && rest.len() > 38 => format!("{}...{}", &name[..5], &name[name.len() - 5..]),
        _ => name.to_owned(),
    }
}

fn is_address(raw: &str) -> bool {
    raw.len() == 42 && raw.strip_prefix("0x").is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn trader(address: &Value, names: [&Value; 2], picture: &Value, x: &Value) -> Option<Value> {
    let address = address.as_str().filter(|a| is_address(a))?;
    let name = kit::first([kit::show(names[0]), kit::show(names[1]), address.to_owned()]);
    Some(json!({"address": address, "name": name, "picture": kit::show(picture), "x": kit::show(x)}))
}

async fn traders(query: &str) -> Result<Vec<Value>, String> {
    if query.is_empty() {
        let body = data("leaderboard", &[("category", "overall"), ("time_period", "day"), ("limit", "20")]).await?;
        let list = body["data"].as_array().ok_or(ODD)?;
        return Ok(list.iter().filter_map(|t| trader(&t["user_id"], [&t["user_name"], &Value::Null], &t["profile_image"], &t["x_username"])).collect());
    }
    if is_address(query) {
        let url = format!("{EVENTS}/public-profile?{}", kit::query(&[("address", query)]));
        let reply = web::Request::get(url).send().await?;
        if reply.status == 404 {
            return Ok(vec![]);
        }
        let t = reply.success()?.json()?;
        return Ok(trader(&t["proxyWallet"], [&t["name"], &t["pseudonym"]], &t["profileImage"], &t["xUsername"]).into_iter().collect());
    }
    let body = gamma("public-search", &[("q", query), ("search_profiles", "true"), ("limit_per_type", "20")]).await?;
    if !body.is_object() {
        return Err(ODD.into());
    }
    Ok(kit::array(&body["profiles"]).iter().take(20).filter_map(|t| trader(&t["proxyWallet"], [&t["name"], &t["pseudonym"]], &t["profileImage"], &t["xUsername"])).collect())
}

/// Profit and rank of one trader. `null` when they never traded in that category or period.
async fn standing(address: String, period: &'static str, category: &'static str) -> Result<Value, String> {
    let body = data("leaderboard", &[("user", &address), ("time_period", period), ("category", category)]).await?;
    let found = &body["data"];
    if !body.is_object() {
        return Err(ODD.into());
    }
    let rank = found["rank_pnl"].as_u64().filter(|rank| *rank > 0);
    Ok(json!({"profit": num(&found["pnl"]), "rank": rank, "x": kit::show(&found["x_username"])}))
}

/// One page of positions, and the cursor of the next one.
async fn positions(address: &str, status: &str, title: &str, cursor: &str) -> Result<(Vec<Value>, Value), String> {
    let (order, page) = (if status == "OPEN" { "CURRENT_VALUE" } else { "TIMESTAMP" }, PAGE.to_string());
    let mut query = vec![("user", address), ("limit", page.as_str()), ("status", status), ("sort_by", order)];
    query.extend([("title", title), ("cursor", cursor)].into_iter().filter(|(_, value)| !value.is_empty()));
    let body = data("positions", &query).await?;
    let list = body["data"].as_array().ok_or(ODD)?;
    let today = Utc::now().date_naive();
    // A decided position waits only for the payout: it is neither active nor closed.
    let running = |p: &&Value| {
        let price = num(&p["current_price"]).unwrap_or(0.0);
        p["redeemable"] != true && price > 0.0 && price < 1.0 && kit::date(text(p, "end_date")).is_none_or(|end| end >= today)
    };
    let slim = |p: &Value| {
        json!({"title": kit::show(&p["title"]), "slug": kit::first([kit::show(&p["event_slug"]), kit::show(&p["slug"])]), "id": kit::show(&p["condition_id"]),
            "outcome": kit::show(&p["outcome"]), "entry": num(&p["avg_price"]), "value": num(&p["current_value"]), "at": p["last_event_at"].as_i64(),
            "profit": num(&p[if status == "OPEN" { "unrealized_pnl" } else { "realized_pnl" }])})
    };
    let rows = list.iter().filter(|p| status != "OPEN" || running(p)).map(slim).collect();
    let next = if body["pagination"]["has_more"] == true { body["pagination"]["next_cursor"].clone() } else { Value::Null };
    Ok((rows, next))
}

fn profit(value: &Value) -> String {
    num(value).map_or_else(|| "-".into(), |v| format!("{}{}", if v > 0.0 { "+" } else { "" }, kit::dollars(v)))
}

fn mood(value: &Value) -> Value {
    json!(match num(value) {
        Some(v) if v > 0.0 => "\u{1f7e2}",
        Some(v) if v < 0.0 => "\u{1f534}",
        _ => "\u{26aa}",
    })
}

impl Poly {
    fn events(screen: &Value, view: &mut View) -> (String, Value) {
        let refresh = kit::refresh(view);
        let row = |event: &Value| {
            let (slug, title, markets) = (text(event, "slug"), text(event, "title"), event["markets"].as_u64().unwrap_or(0));
            let volume = volume(&event["volume"]);
            let actions = vec![
                view.action("View Markets", "push", json!({"kind": "event", "slug": slug, "title": title, "local": true})),
                view.action("Open in Browser", "open", event_page(slug)),
                kit::copy(view, "Copy Market Summary", &format!("{title}\nVolume in {volume}\nMarkets: {markets}"), "Summary copied"),
                refresh.clone(),
            ];
            let subtitle = format!("{markets} {}", if markets == 1 { "market" } else { "markets" });
            Row { id: slug, title, subtitle: &subtitle, icon: json!("\u{1f5f3}\u{fe0f}"), notes: vec![volume], actions, ..Row::default() }.build()
        };
        let rows: Vec<Value> = kit::array(&screen["events"]).iter().map(row).collect();
        let query = text(screen, "query");
        let child = if rows.is_empty() {
            ui::empty("List.EmptyView", "No Markets", &if query.is_empty() { "Polymarket lists no open events".into() } else { format!("No open event matches \"{query}\"") }, &[refresh])
        } else {
            ui::section(if query.is_empty() { "Most Traded Today" } else { "Search Results" }, rows)
        };
        ("Polymarket Markets".into(), kit::list(vec![child], kit::own_search("Search markets", false)))
    }

    fn event(screen: &Value, view: &mut View) -> (String, Value) {
        let (slug, query, limit) = (text(screen, "slug"), text(screen, "query"), kit::limit(screen));
        let refresh = kit::refresh(view);
        let found: Vec<&Value> = kit::array(&screen["markets"]).iter().filter(|m| kit::matches(query, &[text(m, "title"), text(m, "question")])).collect();
        let row = |market: &&Value| {
            let (title, id) = (text(market, "title"), text(market, "id"));
            let (chance, volume) = (chance_text(chance(market)), volume(&market["volume"]));
            let target = |kind: &str| json!({"kind": kind, "slug": slug, "id": id, "title": title});
            let actions = vec![
                view.action("Open Market", "open", event_page(slug)),
                view.action("View Market Details", "push", target("market")),
                kit::copy(view, "Copy Market Summary", &format!("{title}\n{chance}\nVolume in {volume}"), "Summary copied"),
                view.action("View Raw Data", "push", target("raw")),
                refresh.clone(),
            ];
            let outcome = kit::show(&market["outcomes"][0][0]);
            let icon = json!(if kit::array(&market["flags"]).contains(&json!("Closed")) { "\u{1f512}" } else { "\u{1f4ca}" });
            Row { id, title, subtitle: &outcome, icon, notes: vec![chance, volume], actions, ..Row::default() }.build()
        };
        let rows: Vec<Value> = found.iter().take(limit).map(row).collect();
        let child = if rows.is_empty() { ui::empty("List.EmptyView", "No Markets", "No market of this event matches", &[refresh]) } else { ui::section("Markets", rows) };
        (text(screen, "title").into(), kit::list(vec![child], kit::own_search("Search the markets of this event", found.len() > limit)))
    }

    fn market(screen: &Value, view: &mut View) -> (String, Value) {
        let market = &screen["market"];
        let outcomes = kit::array(&market["outcomes"]);
        let lines: Vec<Vec<f64>> = kit::array(&screen["lines"]).iter().map(|l| kit::array(l).iter().filter_map(num).collect()).collect();
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(text(market, "title")));
        let chart = kit::chart("Price history", &lines);
        if chart.is_empty() {
            let reason = screen["why"].as_str().unwrap_or("There is no price history for this market.");
            markdown += &ui::escape_markdown(reason);
        } else {
            markdown += &chart;
            let legend = outcomes.iter().zip(LINES).zip(&lines).filter(|(_, line)| line.len() > 1).map(|((o, mark), _)| format!("{} {}", mark.1, ui::escape_markdown(&kit::show(&o[0]))));
            markdown += &format!("\n\n{}", legend.collect::<Vec<_>>().join("  "));
        }
        let price = |value: &Value| num(value).map_or_else(String::new, |v| kit::with_currency(&kit::fine(v), "USD"));
        let tags = |list: &Value| kit::array(list).iter().map(|t| (kit::show(t), "SecondaryText")).collect::<Vec<_>>();
        let prices = outcomes.iter().map(|o| (format!("{} {}", kit::show(&o[0]), price(&o[1])), "blue")).collect();
        let facts = [
            Meta::Label("Question", text(market, "question").into()),
            Meta::Rule,
            Meta::Tags("Outcomes", prices),
            Meta::Tags("Status", tags(&market["flags"])),
            Meta::Tags("Tags", tags(&screen["tags"])),
            Meta::Rule,
            Meta::Label("Volume in 24 Hours", price(&json!(num(&market["volume"]).map(f64::round)))),
            Meta::Label("Spread", price(&market["spread"])),
            Meta::Label("Smallest Price Step", price(&market["tick"])),
            Meta::Label("Smallest Order", num(&market["least"]).map_or_else(String::new, |n| format!("{} shares", kit::short(n)))),
            Meta::Label("Slug", text(market, "slug").into()),
        ];
        let actions = vec![view.action("Open Market", "open", event_page(text(screen, "slug"))), kit::refresh(view)];
        (text(market, "title").into(), kit::detail(&markdown, &facts, actions))
    }

    fn raw(screen: &Value, view: &mut View) -> (String, Value) {
        let raw = text(screen, "raw");
        let actions = vec![kit::copy(view, "Copy Raw Data", raw, "Data copied"), kit::refresh(view)];
        ("Raw Data".into(), kit::detail(&format!("```json\n{}\n```", raw.replace("```", "'''")), &[], actions))
    }

    fn traders(screen: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let refresh = kit::refresh(view);
        let row = |trader: &Value| {
            let (address, name, x) = (text(trader, "address"), text(trader, "name"), text(trader, "x"));
            let mut actions = vec![
                view.action("View Details", "push", json!({"kind": "trader", "server": true, "address": address, "name": name, "x": x})),
                kit::copy(view, "Copy Wallet Address", address, "Address copied"),
            ];
            if !x.is_empty() {
                actions.push(view.action("Open X Profile", "open", format!("https://x.com/{}", sdk::encode_component(x))));
            }
            actions.push(refresh.clone());
            let rank = trader["rank"].as_u64().map_or_else(String::new, |rank| format!("#{}", kit::grouped(rank as f64, 0)));
            let profit = if trader["profit"].is_null() { String::new() } else { profit(&trader["profit"]) };
            let handle = if x.is_empty() { String::new() } else { format!("@{x}") };
            let icon = kit::picture(text(trader, "picture"), "\u{1f464}");
            Row { id: address, title: &shorten(name), subtitle: &shorten(address), icon, notes: vec![handle, profit, rank], actions, ..Row::default() }.build()
        };
        let rows: Vec<Value> = kit::array(&screen["traders"]).iter().map(row).collect();
        let child = if !rows.is_empty() {
            ui::section(if query.is_empty() { "Today's Top 20, With All-Time Profit and Rank" } else { "Traders, With All-Time Profit and Rank" }, rows)
        } else if !query.is_empty() && query.chars().count() < 3 {
            ui::empty("List.EmptyView", "Keep Typing", "Type at least three letters of a name, or a whole wallet address", &[])
        } else {
            ui::empty("List.EmptyView", "No Traders", "Try another name or wallet address", &[refresh])
        };
        ("Polymarket Traders".into(), kit::list(vec![child], kit::own_search("Name or wallet address (0x...)", false)))
    }

    fn trader(screen: &Value, view: &mut View) -> (String, Value) {
        let (address, query) = (text(screen, "address"), text(screen, "query"));
        let mut profile = vec![view.action("Open Polymarket Profile", "open", format!("https://polymarket.com/profile/{address}"))];
        let x = kit::first([text(screen, "x").into(), text(&screen["standings"]["all"], "x").into()]);
        if !x.is_empty() {
            profile.push(view.action("Open X Profile", "open", format!("https://x.com/{}", sdk::encode_component(&x))));
        }
        let refresh = kit::refresh(view);
        let mut children = vec![];
        if query.is_empty() {
            let common: Vec<String> = profile.iter().cloned().chain([refresh.clone()]).collect();
            let row = |id: &str, title: &str, icon: Value, note: String| Row { id, title, icon, notes: vec![note], actions: common.clone(), ..Row::default() }.build();
            let standings = &screen["standings"];
            children.push(ui::section("Profit", PERIODS.iter().map(|(id, title)| row(id, title, mood(&standings[*id]["profit"]), if standings[*id].is_null() { "Not loaded".into() } else { profit(&standings[*id]["profit"]) })).collect()));
            let rank = |id: &str| standings[id]["rank"].as_u64().map(|rank| format!("#{}", kit::grouped(rank as f64, 0)));
            let mut ranks: Vec<Value> = rank("all").map(|note| row("overall", "Overall", json!("\u{1f30d}"), note)).into_iter().collect();
            ranks.extend(CATEGORIES.iter().filter_map(|(id, title)| Some(row(id, title, json!("\u{1f3c5}"), rank(id)?))));
            if !ranks.is_empty() {
                children.push(ui::section("All-Time Rank by Profit", ranks));
            }
        }
        for (status, title) in [("OPEN", "Active Positions"), ("CLOSED", "Trade History")] {
            let part = &screen[status];
            let mut rows = vec![];
            for (index, position) in kit::array(&part["rows"]).iter().enumerate() {
                let (slug, name) = (text(position, "slug"), text(position, "title"));
                let mut actions = vec![
                    view.action("Open Market", "open", event_page(slug)),
                    view.action("View Full Market Details", "push", json!({"kind": "market", "slug": slug, "id": position["id"], "title": name})),
                ];
                actions.extend(profile.iter().cloned());
                actions.push(kit::copy(view, "Copy Market URL", &event_page(slug), "Address copied"));
                actions.push(refresh.clone());
                let entry = format!("entry ${}", kit::fine(num(&position["entry"]).unwrap_or(0.0)));
                let subtitle = if status == "OPEN" {
                    format!("Worth {}, {entry}", kit::dollars(num(&position["value"]).unwrap_or(0.0)))
                } else {
                    let day = position["at"].as_i64().and_then(|at| DateTime::from_timestamp(at, 0)).map(|t| t.with_timezone(&Local).format("%b %-d, %Y").to_string());
                    format!("Closed {}, {entry}", day.unwrap_or_default())
                };
                let notes = vec![text(position, "outcome").to_owned(), profit(&position["profit"])];
                rows.push(Row { id: &format!("{status}-{index}"), title: name, subtitle: &subtitle, icon: mood(&position["profit"]), notes, actions, ..Row::default() }.build());
            }
            let count = rows.len();
            if part["next"].is_string() {
                let actions = vec![view.action("Load More", "older", status)];
                rows.push(Row { id: &format!("{status}-more"), title: "Load More", icon: json!("\u{2b07}\u{fe0f}"), actions, ..Row::default() }.build());
            }
            if let Some(reason) = part["failed"].as_str() {
                rows.push(Row { id: &format!("{status}-failed"), title: "Could Not Load These", subtitle: reason, icon: json!("\u{26a0}\u{fe0f}"), actions: vec![refresh.clone()], ..Row::default() }.build());
            }
            if !rows.is_empty() {
                children.push(ui::section(&format!("{title} ({count})"), rows));
            }
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Positions", &format!("No position matches \"{query}\""), &[refresh]));
        }
        (shorten(text(screen, "name")), kit::list(children, kit::own_search("Filter positions by title", false)))
    }

    async fn load_trader(screen: &mut Value) -> Result<(), Fault> {
        let (address, query) = (text(screen, "address").to_owned(), text(screen, "query").to_owned());
        // The results do not depend on the filter, so typing asks only for positions.
        let wanted: Vec<(&str, &str, &str)> = if screen["standings"].is_object() && screen["force"] != true {
            vec![]
        } else {
            PERIODS.iter().map(|(id, _)| (*id, *id, "overall")).chain(CATEGORIES.iter().map(|(id, _)| (*id, "all", *id))).collect()
        };
        let names: Vec<&str> = wanted.iter().map(|w| w.0).collect();
        let standings = kit::fan_out(wanted, move |(_, period, category)| standing(address.clone(), period, category));
        let address = text(screen, "address").to_owned();
        let (standings, open, closed) = tokio::join!(standings, positions(&address, "OPEN", &query, ""), positions(&address, "CLOSED", &query, ""));
        if let (Err(error), Err(_)) = (&open, &closed) {
            return Err(error.clone().into());
        }
        if !names.is_empty() {
            screen["standings"] = json!({});
        }
        for (name, result) in names.into_iter().zip(standings) {
            screen["standings"][name] = result.and_then(Result::ok).unwrap_or_default();
        }
        for (status, part) in [("OPEN", open), ("CLOSED", closed)] {
            screen[status] = match part {
                Ok((rows, next)) => json!({"rows": rows, "next": next}),
                Err(error) => json!({"rows": [], "failed": error}),
            };
        }
        Ok(())
    }
}

impl App for Poly {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        json!({"kind": if command == "search-for-trader" { "traders" } else { "events" }, "server": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let (slug, id, query) = (text(screen, "slug").to_owned(), text(screen, "id").to_owned(), text(screen, "query").to_owned());
        match text(screen, "kind") {
            "event" => {
                let event = event(&slug).await?;
                let mut markets: Vec<Value> = kit::array(&event["markets"]).iter().filter_map(slim).collect();
                markets.sort_by(|a, b| chance(b).total_cmp(&chance(a)));
                screen["markets"] = json!(markets);
            }
            "market" => {
                let (event, raw) = market(&slug, &id).await?;
                let market = slim(&raw).ok_or("Polymarket has no prices for this market")?;
                let tokens: Vec<String> = kit::array(&market["outcomes"]).iter().take(LINES.len()).map(|o| kit::show(&o[2])).filter(|t| !t.is_empty()).collect();
                let lines = kit::fan_out(tokens, history).await;
                screen["why"] = json!(lines.iter().flatten().find_map(|l| l.as_ref().err()).map(|e| format!("The price history could not be loaded. {e}")));
                screen["lines"] = json!(lines.into_iter().map(|l| l.and_then(Result::ok).unwrap_or_default()).collect::<Vec<_>>());
                screen["tags"] = kit::array(&event["tags"]).iter().map(|t| kit::show(&t["label"])).filter(|t| !t.is_empty()).take(12).map(Value::from).collect();
                screen["market"] = market;
            }
            "raw" => {
                let (_, market) = market(&slug, &id).await?;
                screen["raw"] = json!(ui::bounded(&serde_json::to_string_pretty(&market).unwrap_or_default(), 200_000));
            }
            "trader" => Self::load_trader(screen).await?,
            "traders" => {
                screen["traders"] = json!([]);
                if (1..3).contains(&query.chars().count()) {
                    return Ok(());
                }
                let mut found = traders(&query).await?;
                let addresses = found.iter().map(|t| text(t, "address").to_owned()).collect();
                let all = kit::fan_out(addresses, |address| standing(address, "all", "overall")).await;
                // A row without its result is still useful.
                for (trader, result) in found.iter_mut().zip(all) {
                    if let Some(Ok(standing)) = result {
                        trader["profit"] = standing["profit"].clone();
                        trader["rank"] = standing["rank"].clone();
                        if text(trader, "x").is_empty() {
                            trader["x"] = standing["x"].clone();
                        }
                    }
                }
                screen["traders"] = json!(found);
            }
            _ => screen["events"] = json!(events(&query).await?),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "event" => Self::event(screen, view),
            "market" => Self::market(screen, view),
            "raw" => Self::raw(screen, view),
            "traders" => Self::traders(screen, view),
            "trader" => Self::trader(screen, view),
            _ => Self::events(screen, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let status = if act.data == "OPEN" { "OPEN" } else { "CLOSED" };
        let cursor = text(&screen[status], "next").to_owned();
        if act.verb == "older" && !cursor.is_empty() {
            let (rows, next) = positions(text(screen, "address"), status, text(screen, "query"), &cursor).await?;
            let mut all = kit::array(&screen[status]["rows"]).to_vec();
            all.extend(rows);
            screen[status] = json!({"rows": all, "next": next});
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Poly, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_market_needs_matching_outcomes_and_prices() {
        let market = |outcomes: &str, prices: &str| slim(&json!({"question": "Will it?", "outcomes": outcomes, "outcomePrices": prices, "clobTokenIds": "[\"1\"]", "active": true}));
        let good = market("[\"Да\", \"No\"]", "[\"0.25\", \"0.75\"]").unwrap();
        assert_eq!((chance(&good), kit::show(&good["outcomes"][0][0])), (0.25, "Да".into()));
        assert_eq!((good["flags"].clone(), good["outcomes"][1][2].clone()), (json!(["Active"]), Value::Null));
        assert!(market("[\"Yes\"]", "[\"0.25\", \"0.75\"]").is_none() && market("nonsense", "").is_none() && slim(&Value::Null).is_none());
    }

    #[test]
    fn only_real_addresses_are_looked_up_and_shortened() {
        let address = "0x84cfffc3f16dcc353094de30d4a45226eccd2f63";
        assert!(is_address(address) && !is_address("0x84cf") && !is_address(&"ж".repeat(21)) && !is_address(&address.replace('4', "z")));
        assert_eq!(shorten(address), "0x84c...d2f63");
        assert_eq!(shorten(&format!("{address}-1759935795465")), "0x84c...95465");
        assert_eq!((shorten("0xмосква"), shorten("0xshort"), shorten("")), ("0xмосква".into(), "0xshort".into(), String::new()));
    }

    #[test]
    fn a_trader_without_a_name_shows_the_address() {
        let address = json!("0x84cfffc3f16dcc353094de30d4a45226eccd2f63");
        assert_eq!(trader(&address, [&json!(""), &Value::Null], &Value::Null, &Value::Null).unwrap()["name"], address);
        assert!(trader(&json!("../x"), [&json!("a"), &json!("b")], &Value::Null, &Value::Null).is_none());
        assert_eq!((profit(&json!(5)), profit(&json!(-5)), profit(&Value::Null)), ("+$5.00".into(), "-$5.00".into(), "-".into()));
    }
}
