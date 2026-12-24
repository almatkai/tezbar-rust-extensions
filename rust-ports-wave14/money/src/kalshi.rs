//! Kalshi: search prediction markets, read their prices and rules, keep favorites.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use std::cmp::Ordering;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SEARCH: &str = "https://api.elections.kalshi.com/v1/search/series";
const API: &str = "https://api.elections.kalshi.com/trade-api/v2";
const STORE: &str = "favorites";
/// 50 events with all their markets can take two megabytes.
const SEARCH_LIMIT: usize = 8 * 1024 * 1024;
const MARKETS: usize = 100;

/// Filters that choose a state or a view: value, title, market status.
const STATES: [(&str, &str, &str); 5] = [
    ("All", "Active", "open"),
    ("Stats", "Stats", "open"),
    ("Inactive", "Inactive", "closed"),
    ("Resolved", "Resolved", "settled"),
    ("Favorites", "Favorites", "open"),
];
/// Subjects and the words that find them.
const SUBJECTS: [(&str, &str); 6] = [
    ("Sports", "sports nba nfl mlb nhl soccer tennis"),
    ("Politics", "politics"),
    ("Crypto", "crypto bitcoin ethereum"),
    ("Finance", "finance financials stocks rates inflation fed treasury ipo companies"),
    ("Entertainment", "entertainment movies music tv oscars grammys box office"),
    ("Climate", "climate weather temperature hurricane"),
];

struct Kalshi;

// ---- Data ----

/// A price in cents. Settled and very cheap markets have fractions of a cent.
fn cents(market: &Value, name: &str) -> Option<f64> {
    num(&market[format!("{name}_dollars")]).map(|d| d * 100.0).or_else(|| num(&market[name])).map(|c| (c * 100.0).round() / 100.0)
}

fn price(value: Option<f64>) -> String {
    match value {
        Some(c) if c.fract() == 0.0 => format!("{c:.0}¢"),
        Some(c) => format!("{c:.1}¢"),
        None => "-".into(),
    }
}

/// What "Yes" costs. Zero is no offer; then the best bid or the last trade says most.
fn yes(market: &Value) -> Option<f64> {
    ["yes", "bid", "last"].iter().find_map(|key| num(&market[*key]).filter(|c| *c > 0.0))
}

/// What the screens need of one event. The rest of the answer is mostly artwork and settings.
fn event(raw: &Value, status: &str) -> Option<Value> {
    let ticker = kit::first([kit::show(&raw["event_ticker"]), kit::show(&raw["series_ticker"])]);
    if ticker.is_empty() {
        return None;
    }
    let mut markets: Vec<Value> = kit::array(&raw["markets"])
        .iter()
        .filter(|m| !text(m, "ticker").is_empty())
        .map(|m| {
            let ticker = kit::show(&m["ticker"]);
            json!({
                "name": kit::first([kit::show(&m["yes_subtitle"]), kit::show(&m["yes_sub_title"]), kit::show(&m["title"]), ticker.clone()]),
                "ticker": ticker, "yes": cents(m, "yes_ask"), "bid": cents(m, "yes_bid"),
                "last": cents(m, "last_price"), "before": cents(m, "previous_price"),
                "volume": num(&m["volume"]).unwrap_or(0.0), "result": kit::show(&m["result"]),
                "closes": kit::first([kit::show(&m["close_ts"]), kit::show(&m["close_time"])]),
                "expires": kit::first([kit::show(&m["expected_expiration_ts"]), kit::show(&m["expected_expiration_time"])]),
                "image": kit::first([kit::show(&m["image_url_dark_mode"]), kit::show(&m["image_url_light_mode"]), kit::show(&m["image_url"])]),
            })
        })
        .collect();
    let by = |a: &Value, b: &Value, key: &str| num(&b[key]).partial_cmp(&num(&a[key])).unwrap_or(Ordering::Equal);
    markets.sort_by(|a, b| by(a, b, "volume").then_with(|| by(a, b, "last")));
    let count = raw["total_market_count"].as_u64().unwrap_or(0).max(markets.len() as u64);
    markets.truncate(MARKETS);
    let meta = &raw["product_metadata"];
    let mut tags: Vec<String> = kit::array(&raw["tags"]).iter().chain(kit::array(&meta["categories"])).map(kit::show).collect();
    tags.extend([&meta["competition"], &raw["product_metadata_derived"]["competition"]].map(kit::show));
    tags.retain(|t| !t.is_empty());
    let first_image = markets.first().map_or_else(String::new, |m| text(m, "image").to_owned());
    Some(json!({
        "title": kit::first([kit::show(&raw["event_title"]), kit::show(&raw["series_title"]), ticker.clone()]),
        "subtitle": kit::show(&raw["event_subtitle"]), "ticker": ticker,
        "series": kit::show(&raw["series_ticker"]), "series_title": kit::show(&raw["series_title"]),
        "category": kit::first([kit::show(&raw["category"]), "Other".into()]), "tags": tags,
        "volume": num(&raw["total_volume"]).or_else(|| num(&raw["total_series_volume"])).unwrap_or(0.0),
        "image": kit::first([kit::show(&meta["custom_image_url"]), first_image]),
        "status": status, "count": count, "markets": markets,
    }))
}

async fn search(words: String, status: &'static str, size: &'static str) -> Result<Vec<Value>, String> {
    let mut params = vec![("status", status), ("page_size", size), ("with_milestones", "true")];
    if words.is_empty() {
        params.push(("order_by", "event-volume"));
    } else {
        params.extend([("query", words.as_str()), ("order_by", "querymatch"), ("fuzzy_threshold", "4")]);
    }
    let url = format!("{SEARCH}?{}", kit::query(&params));
    let body = web::Request::get(url).limit(SEARCH_LIMIT).timeout(20).json().await?;
    let page = body["current_page"].as_array().ok_or("Kalshi sent an answer this version does not understand")?;
    let mut events: Vec<Value> = vec![];
    for found in page.iter().filter_map(|raw| event(raw, status)) {
        if !events.iter().any(|e| e["ticker"] == found["ticker"]) {
            events.push(found);
        }
    }
    Ok(events)
}

fn status(filter: &str) -> &'static str {
    STATES.iter().find(|(value, ..)| *value == filter).map_or("open", |(_, _, status)| status)
}

fn is_state(filter: &str) -> bool {
    STATES.iter().any(|(value, ..)| *value == filter)
}

/// The words to search for with a filter: none for a state, those of the subject, or the topic.
fn filter_words(filter: &str) -> &str {
    if is_state(filter) {
        return "";
    }
    SUBJECTS.iter().find(|(name, _)| *name == filter).map_or(filter, |(_, words)| words)
}

fn topics(prefs: &Value) -> Vec<String> {
    let topics = pref(prefs, "favoriteTopics").split(',').map(|t| ui::clean_line(t, 100));
    topics.filter(|t| !t.is_empty()).take(20).collect()
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// A topic is a ticker, a category, a tag, or words that follow each other in the title.
fn is_about(event: &Value, topic: &str) -> bool {
    let same = |value: &Value| value.as_str().is_some_and(|v| v.to_lowercase() == topic.to_lowercase());
    let topic_words = words(topic);
    ["ticker", "series", "category"].iter().any(|key| same(&event[key]))
        || kit::array(&event["tags"]).iter().any(same)
        || !topic_words.is_empty() && words(text(event, "title")).windows(topic_words.len()).any(|w| w == topic_words)
}

/// Favorites are pairs: an event with its title, and a market with its event.
fn has(pairs: &Value, ticker: &str) -> bool {
    kit::array(pairs).iter().any(|pair| pair[0] == ticker)
}

fn is_pinned(event: &Value, saved: &Value, topics: &[String]) -> bool {
    has(&saved["events"], text(event, "ticker"))
        || kit::array(&event["markets"]).iter().any(|m| has(&saved["markets"], text(m, "ticker")))
        || topics.iter().any(|topic| is_about(event, topic))
}

fn toggle(list: &mut Value, entry: Value) {
    let mut entries = kit::array(list).to_vec();
    let key = |e: &Value| if e.is_array() { e[0].clone() } else { e.clone() };
    let count = entries.len();
    entries.retain(|e| key(e) != key(&entry));
    if entries.len() == count {
        entries.push(entry);
    }
    *list = json!(entries);
}

fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if (c.is_whitespace() || c == '-') && !out.ends_with('-') {
            out.push('-');
        }
    }
    out
}

fn page(event: &Value, market: Option<&str>) -> String {
    let title = kit::first([text(event, "series_title").into(), text(event, "title").into()]);
    let (series, ticker) = (text(event, "series").to_lowercase(), text(event, "ticker").to_lowercase());
    let url = format!("https://kalshi.com/markets/{series}/{}/{ticker}", slug(&title));
    match market {
        Some(market) => format!("{url}?{}", kit::query(&[("op_market_ticker", market)])),
        None => url,
    }
}

/// The daily price of "Yes" in cents: between bid and ask, or the last trade.
fn closes(body: &Value) -> Vec<f64> {
    let candles = kit::array(&body["candlesticks"]).iter();
    candles
        .filter_map(|c| {
            let side = |name: &str| num(&c[name]["close_dollars"]).filter(|p| *p > 0.0);
            let middle = side("yes_bid").zip(side("yes_ask")).map(|(bid, ask)| (bid + ask) / 2.0);
            middle.or_else(|| side("price")).or_else(|| side("yes_bid")).map(|p| p * 100.0)
        })
        .collect()
}

async fn history((series, ticker): (String, String)) -> Result<Vec<f64>, String> {
    let now = Utc::now().timestamp();
    let (start, end) = ((now - 90 * 86400).to_string(), now.to_string());
    let query = kit::query(&[("period_interval", "1440"), ("start_ts", &start), ("end_ts", &end)]);
    let encode = sdk::encode_component;
    let url = format!("{API}/series/{}/markets/{}/candlesticks?{query}", encode(&series), encode(&ticker));
    Ok(closes(&web::Request::get(url).json().await?))
}

async fn rules(ticker: &str) -> Result<Value, String> {
    let body = web::Request::get(format!("{API}/markets/{}", sdk::encode_component(ticker))).json().await?;
    let market = &body["market"];
    let texts = [&market["rules_primary"], &market["rules_secondary"]].map(|t| ui::bounded(t.as_str().unwrap_or_default().trim(), 20_000));
    Ok(json!(texts.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>()))
}

// ---- Views ----

fn category_icon(category: &str) -> &'static str {
    let category = category.to_lowercase();
    let icons = [
        ("sport", "\u{1f3c6}"), ("politic", "\u{1f3db}"), ("election", "\u{1f5f3}"), ("crypto", "\u{1fa99}"), ("financ", "\u{1f4b5}"),
        ("econom", "\u{1f4b5}"), ("compan", "\u{1f3e2}"), ("climate", "\u{26c5}"), ("weather", "\u{26c5}"), ("entertain", "\u{1f3ac}"),
    ];
    icons.iter().find(|(word, _)| category.contains(word)).map_or("\u{1f4c8}", |(_, icon)| icon)
}

fn cell(text: &str) -> String {
    ui::escape_markdown(&ui::clean_line(text, 300))
}

/// Volume per category, largest first.
fn buckets(events: &[Value]) -> Vec<(String, f64, u64)> {
    let mut buckets: Vec<(String, f64, u64)> = vec![];
    for event in events {
        let (category, volume) = (text(event, "category"), num(&event["volume"]).unwrap_or(0.0));
        let count = event["count"].as_u64().unwrap_or(0);
        match buckets.iter_mut().find(|b| b.0 == category) {
            Some(bucket) => (bucket.1, bucket.2) = (bucket.1 + volume, bucket.2 + count),
            None => buckets.push((category.into(), volume, count)),
        }
    }
    buckets.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    buckets
}

fn heatmap(events: &[Value]) -> String {
    let buckets = buckets(events);
    let most = buckets.first().map_or(1.0, |b| b.1.max(1.0));
    let mut out = format!("# Volume by Category\n\nThe {} events with the most trading.\n\n| Category | Share | Volume | Markets |\n| --- | --- | --- | --- |\n", events.len());
    for (category, volume, count) in buckets.iter().take(12) {
        let bar = "\u{2588}".repeat(((volume / most * 18.0).round() as usize).clamp(1, 18));
        out += &format!("| {} | {bar} | {} | {count} |\n", cell(category), kit::short(*volume));
    }
    out
}

fn market_table(market: &Value) -> String {
    let (last, before) = (num(&market["last"]), num(&market["before"]));
    let mut rows = vec![];
    if text(market, "result").is_empty() {
        rows.push(("Yes", price(yes(market))));
        rows.push(("No", price(num(&market["bid"]).map(|bid| 100.0 - bid))));
    } else {
        rows.push(("Result", text(market, "result").to_uppercase()));
    }
    rows.push(("Last Trade", price(last)));
    if let Some(change) = last.zip(before).map(|(l, b)| l - b) {
        rows.push(("Change", format!("{}{}", if change > 0.0 { "+" } else { "" }, price(Some((change * 100.0).round() / 100.0)))));
    }
    rows.push(("Volume", kit::short(num(&market["volume"]).unwrap_or(0.0))));
    for (label, key) in [("Closes", "closes"), ("Expected Result", "expires")] {
        if !text(market, key).is_empty() {
            rows.push((label, kit::moment(text(market, key))));
        }
    }
    rows.push(("Ticker", text(market, "ticker").into()));
    table(&rows)
}

fn table(rows: &[(&str, String)]) -> String {
    let rows: String = rows.iter().map(|(label, value)| format!("| {label} | {} |\n", cell(value))).collect();
    format!("| Field | Value |\n| --- | --- |\n{rows}")
}

fn rules_text(rules: &Value) -> String {
    let texts: Vec<String> = kit::array(rules).iter().filter_map(Value::as_str).map(ui::escape_markdown).collect();
    if texts.is_empty() { String::new() } else { format!("\n## Rules\n\n{}\n", texts.join("\n\n")) }
}

impl Kalshi {
    fn events(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let (filter, saved) = (text(screen, "filter"), &screen["saved"]);
        let topics = topics(prefs);
        let events = kit::array(&screen["events"]);
        let refresh = kit::refresh(view);
        let settings = view.action("Change Detail View", "settings", Value::Null);
        let star = if is_state(filter) {
            None
        } else {
            let known = kit::array(&saved["filters"]).iter().any(|f| f == filter);
            Some(view.action(if known { "Remove Favorite Filter" } else { "Favorite Filter" }, "star-filter", filter))
        };
        let mut children = vec![];
        if filter == "Stats" && !events.is_empty() {
            let open = view.action("View Heatmap", "heatmap", Value::Null);
            let total: f64 = events.iter().filter_map(|e| num(&e["volume"])).sum();
            let rows = buckets(events).into_iter().map(|(category, volume, count)| {
                let notes = vec![kit::short(volume), format!("{count} markets")];
                let subtitle = format!("{:.1}% of the volume", volume / total.max(1.0) * 100.0);
                let actions = vec![open.clone(), refresh.clone()];
                Row { id: &category, title: &category, subtitle: &subtitle, icon: json!(category_icon(&category)), notes, actions, ..Row::default() }.build()
            });
            children.push(ui::section("Volume by Category", rows.collect()));
        } else {
            let (mut pinned, mut others) = (vec![], vec![]);
            for event in events {
                let ticker = text(event, "ticker");
                let mine = is_pinned(event, saved, &topics);
                if filter == "Favorites" && !(mine && kit::matches(text(screen, "query"), &[text(event, "title"), ticker])) {
                    continue;
                }
                let known = has(&saved["events"], ticker);
                let mut actions = vec![
                    view.action("View Markets", "markets", ticker),
                    view.action("Open in Kalshi", "open", page(event, None)),
                    view.action(if known { "Remove Favorite Event" } else { "Favorite Event" }, "star-event", json!([ticker, event["title"]])),
                ];
                actions.extend(star.clone());
                actions.push(kit::copy(view, "Copy Event Ticker", ticker, "Ticker copied"));
                actions.extend([settings.clone(), refresh.clone()]);
                let volume = num(&event["volume"]).filter(|v| *v > 0.0).map_or_else(String::new, |v| format!("{} vol", kit::short(v)));
                let notes = vec![if known { "★".into() } else { String::new() }, volume];
                let icon = kit::picture(text(event, "image"), category_icon(text(event, "category")));
                let row = Row { id: ticker, title: text(event, "title"), subtitle: text(event, "subtitle"), icon, notes, actions, ..Row::default() }.build();
                if mine { pinned.push(row) } else { others.push(row) }
            }
            let title = match filter {
                _ if !text(screen, "query").is_empty() => "Markets".to_owned(),
                "Inactive" | "Resolved" => format!("{filter} Markets by Volume"),
                _ => "Active Markets by Volume".into(),
            };
            if pinned.is_empty() && others.is_empty() {
                let (title, hint) = match filter {
                    "Favorites" => ("No favorites", "Mark an event or an option as favorite to see it here while it is open for trading."),
                    _ => ("No markets found", "Try other words or another filter."),
                };
                let ids: Vec<String> = [refresh.clone()].into_iter().chain(star.clone()).collect();
                children.push(ui::empty("List.EmptyView", title, hint, &ids));
            }
            for (title, rows) in [("Favorites", pinned), (&title, others)] {
                if !rows.is_empty() {
                    children.push(ui::section(title, rows));
                }
            }
            if let Some(reason) = screen["trouble"].as_str() {
                let actions = vec![refresh];
                children.push(Row { id: "trouble", title: "Some favorites could not be loaded", subtitle: reason, icon: json!("⚠"), actions, ..Row::default() }.build());
            }
        }

        // Favorite filters and topics first, each once.
        let mut options: Vec<(String, String)> = kit::array(&saved["filters"]).iter().map(|f| (kit::show(f), kit::show(f))).collect();
        options.extend(topics.into_iter().map(|t| (t.clone(), t)));
        options.extend(kit::array(&saved["events"]).iter().map(|e| (kit::show(&e[0]), kit::show(&e[1]))));
        options.extend(STATES.iter().map(|(value, title, _)| (value.to_string(), title.to_string())));
        options.extend(SUBJECTS.iter().map(|(name, _)| (name.to_string(), name.to_string())));
        options.push((filter.into(), filter.into()));
        let mut seen: Vec<String> = vec![];
        options.retain(|(value, _)| {
            let key = value.to_lowercase();
            let new = !seen.contains(&key);
            seen.push(key);
            new
        });
        let menu = view.dropdown("Filter Markets", filter, "filter", options.iter().map(|(v, t)| (v.as_str(), t.as_str())));
        let mut props = kit::own_search("Search events and markets", false);
        props["searchBarAccessory"] = menu;
        ("Search Markets".into(), kit::list(children, props))
    }

    fn markets(screen: &Value, view: &mut View) -> (String, Value) {
        let (event, saved) = (&screen["event"], &screen["saved"]);
        let markets = kit::array(&event["markets"]);
        let title = text(event, "title");
        let refresh = kit::refresh(view);
        let settings = view.action("Change Detail View", "settings", Value::Null);
        let trouble = screen["trouble"].as_str().map_or_else(String::new, |why| format!("> {}\n\n", cell(why)));
        let icon = || kit::picture(text(event, "image"), category_icon(text(event, "category")));

        let facts = [
            ("Volume", kit::short(num(&event["volume"]).unwrap_or(0.0))),
            ("Markets", event["count"].to_string()),
            ("Event Ticker", text(event, "ticker").to_owned()),
            ("Series Ticker", text(event, "series").to_owned()),
        ];
        let subtitle = text(event, "subtitle");
        let about = format!(
            "# {}\n\n{}\n\n{trouble}{}\n{}{}",
            cell(title), cell(subtitle), screen["chart"].as_str().unwrap_or_default(), table(&facts), rules_text(&screen["rules"]),
        );
        let query = text(screen, "query");
        let mut children = vec![];
        if query.is_empty() {
            let actions = vec![view.action("Open in Kalshi", "open", page(event, None)), settings.clone(), refresh.clone()];
            let mut row = Row { id: "event", title, subtitle, icon: icon(), actions, ..Row::default() }.build();
            kit::aside(&mut row, &about, &[]);
            children.push(ui::section("Event", vec![row]));
        }
        let mut rows = vec![];
        for (index, market) in markets.iter().enumerate() {
            let (ticker, name) = (text(market, "ticker"), text(market, "name"));
            if !kit::matches(query, &[name, ticker]) {
                continue;
            }
            let known = has(&saved["markets"], ticker);
            let shown = match text(market, "result") {
                "" => price(yes(market)),
                result => result.to_uppercase(),
            };
            let notes = vec![if known { "★".into() } else { String::new() }, shown, kit::short(num(&market["volume"]).unwrap_or(0.0))];
            let actions = vec![
                view.action("Open in Kalshi", "open", page(event, Some(ticker))),
                view.action("View Rules", "push", json!({"kind": "rules", "ticker": ticker, "name": name, "url": page(event, Some(ticker))})),
                view.action(if known { "Remove Favorite" } else { "Favorite Option" }, "star-market", json!([ticker, event["ticker"]])),
                kit::copy(view, "Copy Ticker", ticker, "Ticker copied"),
                settings.clone(),
                refresh.clone(),
            ];
            let mut row = Row { id: ticker, title: name, icon: kit::picture(text(market, "image"), "\u{1f4c8}"), notes, actions, ..Row::default() }.build();
            let rules = if index == 0 { rules_text(&screen["rules"]) } else { String::new() };
            kit::aside(&mut row, &format!("# {}\n\n{}\n\n{trouble}{}{rules}", cell(name), cell(title), market_table(market)), &[]);
            rows.push(row);
        }
        if rows.is_empty() {
            children.push(ui::empty("List.EmptyView", "No options found", "Try other words.", &[refresh]));
        } else {
            let count = event["count"].as_u64().unwrap_or(0);
            let title = match count > markets.len() as u64 {
                true => format!("Options: the {} most traded of {count}", markets.len()),
                false => "Options: price of Yes, volume".into(),
            };
            children.push(ui::section(&title, rows));
        }
        let mut props = kit::own_search("Filter options", false);
        props["isShowingDetail"] = json!(true);
        (title.into(), kit::list(children, props))
    }

    fn rules(screen: &Value, view: &mut View) -> (String, Value) {
        let (name, rules) = (text(screen, "name"), rules_text(&screen["rules"]));
        let rules = if rules.is_empty() { "Kalshi has no rules text for this market.".into() } else { rules };
        let actions = vec![view.action("Open in Kalshi", "open", text(screen, "url")), kit::refresh(view)];
        ("Rules".into(), kit::detail(&format!("# {}\n\n{rules}", cell(name)), &[], actions))
    }

    /// Favorites that the most traded events do not include are looked up one by one.
    async fn missing(events: &mut Vec<Value>, saved: &Value, topics: &[String]) -> Option<String> {
        let pairs = |name: &str, index: usize| kit::array(&saved[name]).iter().map(move |p| kit::show(&p[index])).collect::<Vec<_>>();
        let mut wanted = pairs("events", 0);
        wanted.extend(pairs("markets", 1));
        wanted.retain(|ticker| !ticker.is_empty() && !events.iter().any(|e| e["ticker"] == ticker.as_str()));
        wanted.extend(topics.iter().take(5).cloned());
        wanted.sort();
        wanted.dedup();
        wanted.truncate(20);
        let mut trouble = None;
        for answer in kit::fan_out(wanted, |words| search(words, "open", "10")).await {
            match answer.unwrap_or_else(|| Err("A search failed".into())) {
                Ok(found) => {
                    for event in found {
                        if !events.iter().any(|e| e["ticker"] == event["ticker"]) {
                            events.push(event);
                        }
                    }
                }
                Err(reason) => trouble = Some(reason),
            }
        }
        trouble
    }
}

impl App for Kalshi {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"kind": "events", "server": true, "filter": "All"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "heatmap" => {}
            "rules" => screen["rules"] = rules(text(screen, "ticker")).await?,
            "markets" => {
                screen["trouble"] = Value::Null;
                if screen["force"] == true {
                    let ticker = text(&screen["event"], "ticker").to_owned();
                    let state = STATES.iter().find(|s| screen["event"]["status"] == s.2).map_or("open", |s| s.2);
                    match search(ticker.clone(), state, "10").await {
                        Ok(found) => match found.into_iter().find(|e| e["ticker"] == ticker.as_str()) {
                            Some(event) => screen["event"] = event,
                            None => screen["trouble"] = json!("These prices are old: the event has left this list."),
                        },
                        Err(reason) => screen["trouble"] = json!(reason),
                    }
                }
                let event = &screen["event"];
                let markets = kit::array(&event["markets"]);
                let series = kit::first([text(event, "series").into(), text(event, "ticker").into()]);
                let wanted: Vec<_> = match pref(prefs, "detailView") {
                    "advanced" => markets.iter().take(6).map(|m| (series.clone(), text(m, "ticker").to_owned())).collect(),
                    _ => vec![],
                };
                let advanced = !wanted.is_empty();
                let first = markets.first().map_or_else(String::new, |m| text(m, "ticker").to_owned());
                let (rules, lines) = tokio::join!(rules(&first), kit::fan_out(wanted, history));
                let lines: Vec<Vec<f64>> = lines.into_iter().map(|l| l.and_then(Result::ok).unwrap_or_default()).collect();
                let mut chart = kit::chart(text(event, "title"), &lines);
                if chart.is_empty() && advanced {
                    chart = "No price history for this event.\n\n".into();
                } else if advanced {
                    chart += "\n\nPrice of Yes, last 90 days\n\n";
                    for ((line, market), (_, mark)) in lines.iter().zip(markets).zip(kit::LINES) {
                        if let (Some(last), true) = (line.last(), line.len() > 1) {
                            chart += &format!("- {mark} {}: {last:.0}¢\n", cell(text(market, "name")));
                        }
                    }
                    chart.push('\n');
                }
                screen["chart"] = json!(chart);
                match rules {
                    Ok(rules) => screen["rules"] = rules,
                    Err(reason) if screen["trouble"].is_null() => screen["trouble"] = json!(format!("Rules not loaded: {reason}")),
                    Err(_) => {}
                }
                screen["saved"] = sdk::read_store(ctx, STORE).await?;
            }
            _ => {
                let filter = text(screen, "filter").to_owned();
                let saved = sdk::read_store(ctx, STORE).await?;
                let query = if matches!(filter.as_str(), "Favorites" | "Stats") { "" } else { text(screen, "query") };
                let words = format!("{query} {}", filter_words(&filter)).trim().to_owned();
                let mut events = search(words, status(&filter), "50").await?;
                screen["trouble"] = match filter.as_str() {
                    "Favorites" => json!(Self::missing(&mut events, &saved, &topics(prefs)).await),
                    _ => Value::Null,
                };
                events.sort_by(|a, b| num(&b["volume"]).partial_cmp(&num(&a["volume"])).unwrap_or(Ordering::Equal));
                screen["events"] = json!(events);
                screen["saved"] = saved;
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "markets" => Self::markets(screen, view),
            "rules" => Self::rules(screen, view),
            "heatmap" => ("Volume by Category".into(), kit::detail(text(screen, "markdown"), &[], vec![])),
            _ => Self::events(screen, prefs, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let list = match act.verb {
            "filter" => {
                screen["filter"] = json!(ui::clean_line(text(act.values, "value"), 200));
                return Ok(After::Reload);
            }
            "markets" => {
                let event = kit::array(&screen["events"]).iter().find(|e| e["ticker"] == act.data).ok_or("This event is gone. Refresh the list.")?;
                return Ok(After::Push(json!({"kind": "markets", "local": true, "event": event})));
            }
            "heatmap" => {
                let markdown = heatmap(kit::array(&screen["events"]));
                return Ok(After::Push(json!({"kind": "heatmap", "markdown": markdown})));
            }
            "star-event" => "events",
            "star-market" => "markets",
            "star-filter" => "filters",
            _ => return Ok(After::Redraw),
        };
        let entry = act.data;
        let saved = sdk::update_store(ctx, STORE, move |store| {
            toggle(&mut store[list], entry);
            Ok(())
        })
        .await?;
        let added = kit::array(&saved[list]).len() > kit::array(&screen["saved"][list]).len();
        screen["saved"] = saved;
        Ok(After::Said(if added { "Added to favorites" } else { "Removed from favorites" }.into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let reply = kit::serve(&Kalshi, ctx, command, op, payload, state).await;
    // Going back from the options: the list below may show favorites that changed there.
    if let (Some(stack), Ok(saved)) = (state["stack"].as_array_mut(), sdk::read_store(ctx, STORE).await) {
        for screen in stack.iter_mut().rev().skip(1) {
            screen["saved"] = saved.clone();
        }
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        event(
            &json!({"event_ticker": "KXNBA-26", "series_ticker": "KXNBA", "series_title": "NBA Finals: who wins?", "event_title": "Los Angeles Lakers win",
                "category": "Sports", "total_volume": 10, "tags": ["Basketball"], "total_market_count": 3, "markets": [
                {"ticker": "KXNBA-26-A", "yes_subtitle": "A", "yes_ask_dollars": "0.0050", "yes_bid": 1, "volume": 5},
                {"ticker": "KXNBA-26-B", "yes_ask": 1, "volume": 9}, {"yes_ask": 5}, null]}),
            "open",
        )
        .unwrap()
    }

    #[test]
    fn prices_are_cents_in_either_notation() {
        let found = sample();
        let markets = kit::array(&found["markets"]);
        assert_eq!((markets.len(), found["count"].as_u64()), (2, Some(3)));
        assert_eq!((text(&markets[0], "name"), price(num(&markets[0]["yes"]))), ("KXNBA-26-B", "1¢".into()));
        assert_eq!((price(yes(&markets[1])), price(yes(&json!({"yes": 0, "bid": 0})))), ("0.5¢".into(), "-".into()));
        assert_eq!(yes(&json!({"yes": 0.0, "bid": 0.0, "last": 1.0})), Some(1.0));
        assert!(market_table(&markets[1]).contains("| No | 99¢ |"));
        assert_eq!(event(&json!({"event_title": "x"}), "open"), None);
    }

    #[test]
    fn a_topic_matches_whole_words() {
        let event = sample();
        for topic in ["lakers", "LOS ANGELES", "kxnba-26", "sports", "basketball"] {
            assert!(is_about(&event, topic), "{topic}");
        }
        for topic in ["laker", "los lakers", "", "!", "хоккей", "tennis"] {
            assert!(!is_about(&event, topic), "{topic}");
        }
    }

    #[test]
    fn favorites_toggle_by_ticker() {
        let mut list = Value::Null;
        toggle(&mut list, json!(["A", "old title"]));
        toggle(&mut list, json!(["B", "b"]));
        toggle(&mut list, json!(["A", "new title"]));
        assert_eq!(list, json!([["B", "b"]]));
        let saved = json!({"markets": [["KXNBA-26-A", "KXNBA-26"]]});
        assert!(is_pinned(&sample(), &saved, &[]) && !is_pinned(&sample(), &json!({}), &[]));
    }

    #[test]
    fn links_are_plain() {
        assert_eq!(page(&sample(), Some("KXNBA-26-A")), "https://kalshi.com/markets/kxnba/nba-finals-who-wins/kxnba-26?op_market_ticker=KXNBA-26-A");
        assert_eq!(slug("  Выборы -- 2028 🗳 end"), "-2028-end");
    }

    #[test]
    fn history_uses_what_a_day_has() {
        let body = json!({"candlesticks": [
            {"yes_bid": {"close_dollars": "0.20"}, "yes_ask": {"close_dollars": "0.30"}}, {"price": {"close_dollars": "0.5"}},
            {"yes_bid": {"close_dollars": "0.00"}, "yes_ask": {"close_dollars": "1.0"}}, 7]});
        assert_eq!(closes(&body), [25.0, 50.0]);
    }

    #[test]
    fn categories_are_summed() {
        let events = [json!({"category": "A", "volume": 1.0, "count": 2}), json!({"category": "B", "volume": 5.0, "count": 1}), json!({"category": "A", "volume": 1.0, "count": 1})];
        assert_eq!(buckets(&events), [("B".into(), 5.0, 1), ("A".into(), 2.0, 3)]);
        assert!(heatmap(&events).contains("| A | ███████ | 2 | 3 |"));
    }
}
