//! MemRadar: tracked RAM and SSD prices with their history, and the state of each market segment.
use crate::kit::{self, num, text, Act, After, App, Fault, Meta, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://memradar.com";
const PRODUCTS: (&str, &str) = ("products", "https://memradar.com/data/raycast-v1-products.json");
const MARKET: (&str, &str) = ("market", "https://memradar.com/data/raycast-v1-market.json");
/// The files change once a day and are cached by the site for four hours.
const MINUTES: i64 = 240;
const OLD_DAYS: i64 = 3;
const CATEGORIES: [(&str, &str); 3] = [("all", "All"), ("ram", "RAM"), ("ssd", "SSDs")];
const PERIODS: [(&str, &str); 4] = [("1m", "1 Month"), ("3m", "3 Months"), ("6m", "6 Months"), ("1y", "1 Year")];

struct MemRadar;

// ---- Data ----

/// The texts that must accompany the numbers. The credit is a condition of the data's license,
/// so an answer without it is not used.
fn credits(raw: &Value, names: &[&str]) -> Result<Value, String> {
    let mut kept = json!({});
    for name in names {
        let value = ui::bounded(text(raw, name).trim(), 4000);
        if value.is_empty() {
            return Err("MemRadar sent incomplete data. Try again later.".into());
        }
        kept[*name] = json!(value);
    }
    Ok(kept)
}

fn point(raw: &Value) -> Value {
    match (num(&raw["price_usd"]), kit::date(text(raw, "date"))) {
        (Some(price), Some(date)) => json!([price, date.to_string()]),
        _ => Value::Null,
    }
}

fn products(raw: &Value) -> Result<Value, String> {
    let mut data = credits(raw, &["generated", "notice", "attribution"])?;
    let products: Vec<Value> = kit::array(&raw["products"])
        .iter()
        .filter_map(|p| {
            let (sku, name, url) = (kit::show(&p["sku"]), kit::show(&p["name"]), kit::show(&p["url"]));
            let category = CATEGORIES[1..].iter().find(|(key, _)| p["category"] == *key)?.0;
            if sku.is_empty() || name.is_empty() {
                return None;
            }
            let months = kit::array(&p["history_monthly"]).iter();
            let history: Vec<(String, f64)> = months.filter_map(|m| Some((month(m[0].as_str()?)?, num(&m[1])?))).collect();
            Some(json!({
                "sku": sku, "name": name, "url": url, "category": category, "price": num(&p["price_usd"])?,
                "brand": kit::show(&p["brand"]), "days": num(&p["tracked_days"]), "average": num(&p["avg_90d_usd"]),
                "low": point(&p["all_time_low"]), "high": point(&p["all_time_high"]), "state": kit::show(&p["buy_state"]),
                "history": history,
            }))
        })
        .collect();
    if products.is_empty() {
        return Err("MemRadar sent no products. Try again later.".into());
    }
    data["products"] = json!(products);
    Ok(data)
}

fn market(raw: &Value) -> Result<Value, String> {
    let mut data = credits(raw, &["generated", "computed_at", "source", "method", "notice", "attribution"])?;
    let segments: Vec<Value> = kit::array(&raw["segments"])
        .iter()
        .filter(|s| !text(s, "segment").is_empty() && !text(s, "label").is_empty())
        .map(|s| {
            let periods: Vec<Value> = PERIODS
                .iter()
                .filter_map(|(key, _)| Some(json!([key, num(&s["periods"][key]["pct_change"])?, num(&s["periods"][key]["product_count"])?])))
                .collect();
            json!({"id": kit::show(&s["segment"]), "label": kit::show(&s["label"]), "periods": periods,
                "median": num(&s["median_price_usd"]), "per_gb": num(&s["median_usd_per_gb"])})
        })
        .collect();
    if segments.is_empty() {
        return Err("MemRadar sent no market data. Try again later.".into());
    }
    data["segments"] = json!(segments);
    Ok(data)
}

/// `2026-09`, checked.
fn month(raw: &str) -> Option<String> {
    kit::date(&format!("{raw}-01")).map(|d| d.format("%Y-%m").to_string())
}

fn month_name(month: &str) -> String {
    kit::date(&format!("{month}-01")).map_or_else(|| month.to_owned(), |d| d.format("%b %Y").to_string())
}

fn age(generated: &str) -> i64 {
    kit::date(generated).map_or(0, |d| (Utc::now().date_naive() - d).num_days())
}

fn history(product: &Value) -> Vec<(&str, f64)> {
    kit::array(&product["history"]).iter().filter_map(|m| Some((m[0].as_str()?, num(&m[1])?))).collect()
}

fn state(product: &Value) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match text(product, "state") {
        "good" => ("Good time to buy", "Green", "\u{1f7e2}"),
        "typical" => ("Close to its 90-day average", "SecondaryText", "\u{26aa}"),
        "elevated" => ("More expensive than usual", "Orange", "\u{1f7e0}"),
        _ => return None,
    })
}

fn against_low(price: f64, low: f64) -> String {
    match ((price - low) / low * 100.0).round() {
        above if above > 0.0 => format!("{above:.0}% above"),
        _ => "At its lowest".into(),
    }
}

// ---- Views ----

fn dated(point: &Value) -> String {
    num(&point[0]).map_or_else(String::new, |p| format!("{} on {}", kit::dollars(p), kit::day(text(&json!({"d": point[1]}), "d"))))
}

/// When the numbers were computed, with a warning when that was long ago.
fn freshness(data: &Value, rows: &mut Vec<Meta>) {
    let generated = text(data, "generated");
    rows.push(Meta::Label("Data From", kit::day(generated)));
    if age(generated) > OLD_DAYS {
        rows.push(Meta::Label("Warning", format!("{} days old; the site may have newer numbers", age(generated))));
    }
}

fn facts(product: &Value, data: &Value) -> Vec<Meta> {
    let price = num(&product["price"]).unwrap_or(0.0);
    let mut rows = vec![Meta::Label("Price", kit::dollars(price))];
    if let Some((label, color, _)) = state(product) {
        rows.push(Meta::Tags("Buy State", vec![(label.into(), color)]));
    }
    rows.push(Meta::Label("90-Day Average", num(&product["average"]).map_or_else(String::new, kit::dollars)));
    rows.push(Meta::Rule);
    rows.push(Meta::Label("All-Time Low", dated(&product["low"])));
    let low = num(&product["low"][0]).filter(|low| *low > 0.0);
    rows.push(Meta::Label("Compared to the Low", low.map_or_else(String::new, |low| against_low(price, low))));
    rows.push(Meta::Label("All-Time High", dated(&product["high"])));
    rows.push(Meta::Label("Tracked", num(&product["days"]).map_or_else(String::new, |d| format!("{d:.0} days"))));
    rows.push(Meta::Rule);
    freshness(data, &mut rows);
    rows.push(Meta::Link("Product Page", "memradar.com".into(), text(product, "url").into()));
    rows
}

fn credit_text(data: &Value) -> String {
    format!("\n---\n\n{}\n\n{}\n", ui::escape_markdown(text(data, "notice")), ui::escape_markdown(text(data, "attribution")))
}

fn months_table(months: &[(&str, f64)]) -> String {
    let rows: String = months.iter().rev().map(|(m, price)| format!("| {} | {} |\n", month_name(m), kit::dollars(*price))).collect();
    format!("| Month | Price |\n| --- | --- |\n{rows}")
}

/// The last two years by month and everything before by year. Months without a price are left
/// out by the source; they are not filled in here either.
fn full_history(product: &Value) -> String {
    let months = history(product);
    if months.is_empty() {
        return "No price history yet.\n".into();
    }
    let (early, recent) = months.split_at(months.len().saturating_sub(24));
    let line: Vec<f64> = months.iter().map(|(_, price)| *price).collect();
    let mut out = format!("{}\n\n### Recent Months\n\n{}", kit::chart("Price history", &[line]), months_table(recent));
    let mut years: Vec<(&str, Vec<f64>)> = vec![];
    for (month, price) in early {
        let year = month.get(..4).unwrap_or(month);
        match years.last_mut().filter(|(last, _)| *last == year) {
            Some((_, prices)) => prices.push(*price),
            None => years.push((year, vec![*price])),
        }
    }
    if !years.is_empty() {
        out += "\n### Earlier Years\n\n| Year | Low | High | Last |\n| --- | --- | --- | --- |\n";
        for (year, prices) in years.iter().rev() {
            let (low, high) = prices.iter().fold((f64::MAX, f64::MIN), |(l, h), p| (l.min(*p), h.max(*p)));
            let last = prices.last().copied().unwrap_or(low);
            out += &format!("| {year} | {} | {} | {} |\n", kit::dollars(low), kit::dollars(high), kit::dollars(last));
        }
    }
    out
}

fn price_actions(view: &mut View, product: &Value) -> Vec<String> {
    let mut actions = vec![
        view.action("Open on MemRadar", "open", text(product, "url")),
        kit::copy(view, "Copy Price", &kit::dollars(num(&product["price"]).unwrap_or(0.0)), "Price copied"),
    ];
    if let Some(low) = num(&product["low"][0]) {
        actions.push(kit::copy(view, "Copy All-Time Low", &kit::dollars(low), "Price copied"));
    }
    actions
}

/// A section title that says how current the list is.
fn heading(count: String, screen: &Value) -> String {
    let generated = text(&screen["data"], "generated");
    let mut title = format!("{count} · {}", kit::day(generated));
    if age(generated) > OLD_DAYS {
        title = format!("⚠ {} days old · {title}", age(generated));
    }
    match screen["old"].as_str() {
        Some(reason) => format!("Saved data · {title} · {reason}"),
        None => title,
    }
}

impl MemRadar {
    fn products(screen: &Value, view: &mut View) -> (String, Value) {
        let (data, side, query) = (&screen["data"], screen["side"] == true, text(screen, "query"));
        let category = CATEGORIES.iter().find(|(key, _)| screen["category"] == *key).unwrap_or(&CATEGORIES[0]);
        let found: Vec<&Value> = kit::array(&data["products"])
            .iter()
            .filter(|p| category.0 == "all" || p["category"] == category.0)
            .filter(|p| kit::matches(query, &[text(p, "name"), text(p, "brand"), text(p, "sku")]))
            .collect();
        let refresh = kit::refresh(view);
        let limit = kit::limit(screen);
        let mut props = kit::own_search("Search by name, brand or ASIN", found.len() > limit);
        props["searchBarAccessory"] = view.dropdown("Category", category.0, "category", CATEGORIES.into_iter());
        props["isShowingDetail"] = json!(side && !found.is_empty());
        if found.is_empty() {
            let site = view.action("Open MemRadar", "open", SITE);
            let place = if category.0 == "all" { String::new() } else { format!(" in {}", category.1) };
            let hint = format!("Nothing matches \"{query}\"{place}. Try fewer words, a brand or an ASIN.");
            let empty = ui::empty("List.EmptyView", "No products match", &hint, &[site, refresh]);
            return ("Memory Prices".into(), kit::list(vec![empty], props));
        }
        let toggle = view.action(if side { "Hide Side Pane" } else { "Show Side Pane" }, "side", Value::Null);
        let mut rows = vec![];
        for product in found.iter().take(limit) {
            let sku = text(product, "sku");
            let mut actions = vec![view.action("Show Price History", "history", sku)];
            actions.extend(price_actions(view, product));
            actions.extend([toggle.clone(), refresh.clone()]);
            let price = kit::dollars(num(&product["price"]).unwrap_or(0.0));
            let mark = state(product).map_or("", |s| s.2);
            let notes = if side { vec![] } else { vec![format!("{mark} {price}")] };
            let icon = json!(if product["category"] == "ram" { "\u{1f4be}" } else { "\u{1f4bd}" });
            let mut row = Row { id: sku, title: text(product, "name"), icon, notes, actions, ..Row::default() }.build();
            if side {
                let months = history(product);
                let recent = &months[months.len().saturating_sub(12)..];
                let table = if recent.is_empty() { "No price history yet.\n".into() } else { months_table(recent) };
                kit::aside(&mut row, &format!("## Price by Month\n\n{table}{}", credit_text(data)), &facts(product, data));
            }
            rows.push(row);
        }
        let count = if found.len() == 1 { "1 product".into() } else { format!("{} products", found.len()) };
        ("Memory Prices".into(), kit::list(vec![ui::section(&heading(count, screen), rows)], props))
    }

    fn history(screen: &Value, view: &mut View) -> (String, Value) {
        let (data, product) = (&screen["data"], &screen["product"]);
        let name = text(product, "name");
        let markdown = format!("# {}\n\n{}{}", ui::escape_markdown(name), full_history(product), credit_text(data));
        let actions = price_actions(view, product);
        (name.into(), kit::detail(&markdown, &facts(product, data), actions))
    }

    fn market(screen: &Value, view: &mut View) -> (String, Value) {
        let data = &screen["data"];
        let source = text(data, "source");
        let common = [view.action("Open Price Index", "open", source), kit::refresh(view)];
        let markdown = format!("## How to Read This\n\n{}\n{}", ui::escape_markdown(text(data, "method")), credit_text(data));
        let segments = kit::array(&data["segments"]);
        let mut rows = vec![];
        for segment in segments {
            let label = text(segment, "label");
            let period = |key: &str| kit::array(&segment["periods"]).iter().find(|p| p[0] == key).and_then(|p| Some((num(&p[1])?, num(&p[2])?)));
            let money = |key: &str| num(&segment[key]).map(kit::dollars);
            let mut figure = vec![label.to_owned()];
            figure.extend(period("1y").map(|(change, count)| format!("{} in a year ({count:.0} products)", kit::percent(change, 1))));
            figure.extend(money("median").map(|m| format!("median {m}")));
            figure.extend(money("per_gb").map(|m| format!("{m}/GB")));
            figure.push(format!("MemRadar, {}", kit::day(text(data, "generated"))));
            let mut facts = vec![
                Meta::Label("Median Price", money("median").unwrap_or_default()),
                Meta::Label("Median per GB", money("per_gb").unwrap_or_default()),
                Meta::Rule,
            ];
            for (key, name) in PERIODS {
                let line = |(change, count)| {
                    let arrow = if change > 0.0 { "↑" } else if change < 0.0 { "↓" } else { "" };
                    format!("{arrow} {} · {count:.0} products", kit::percent(change, 1))
                };
                facts.push(Meta::Label(name, period(key).map_or_else(String::new, line)));
            }
            facts.push(Meta::Rule);
            freshness(data, &mut facts);
            facts.push(Meta::Label("Computed", kit::moment(text(data, "computed_at"))));
            facts.push(Meta::Link("Price Index", "memradar.com".into(), source.into()));
            let mut actions = common.to_vec();
            actions.insert(1, kit::copy(view, "Copy Figure", &figure.join(" · "), "Figure copied"));
            let notes = vec![period("1y").map_or_else(String::new, |(change, _)| kit::percent(change, 1))];
            let icon = json!(if text(segment, "id").starts_with("ddr") { "\u{1f4be}" } else { "\u{1f4bd}" });
            let mut row = Row { id: text(segment, "id"), title: label, icon, notes, actions, ..Row::default() }.build();
            kit::aside(&mut row, &markdown, &facts);
            rows.push(row);
        }
        let title = heading(format!("{} segments", segments.len()), screen);
        let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter segments"});
        ("Market Overview".into(), kit::list(vec![ui::section(&title, rows)], props))
    }
}

impl App for MemRadar {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "show-market-overview" => json!({"kind": "market"}),
            _ => json!({"kind": "products", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let force = screen["force"] == true;
        let feed = match text(screen, "kind") {
            "history" => return Ok(()),
            "market" => kit::feed(ctx, MARKET, MINUTES, force, market).await?,
            _ => kit::feed(ctx, PRODUCTS, MINUTES, force, products).await?,
        };
        screen["data"] = feed.data;
        screen["old"] = json!(feed.failed);
        if screen["category"].is_null() {
            screen["category"] = kit::choices(ctx).await["category"].take();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "market" => Self::market(screen, view),
            "history" => Self::history(screen, view),
            _ => Self::products(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        match act.verb {
            "category" => {
                screen["category"] = act.values["value"].clone();
                screen["limit"] = json!(kit::ROWS);
                let _ = kit::remember(ctx, "category", screen["category"].clone()).await;
            }
            "side" => screen["side"] = json!(screen["side"] != true),
            "history" => {
                let data = &screen["data"];
                let product = kit::array(&data["products"]).iter().find(|p| p["sku"] == act.data).ok_or("This product is gone. Refresh the list.")?;
                let credits = json!({"generated": data["generated"], "notice": data["notice"], "attribution": data["attribution"]});
                return Ok(After::Push(json!({"kind": "history", "product": product, "data": credits})));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&MemRadar, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_without_its_credit_is_refused() {
        let product = json!({"sku": "A", "name": "Память 32GB", "category": "ram", "price_usd": 5, "history_monthly": [["2025-13", 1], ["2025-01", 2], ["x", "y"], 4]});
        let mut raw = json!({"generated": "2026-12-23", "notice": "n", "attribution": "Keepa", "products": [product, {"sku": "B", "category": "gpu"}, null]});
        let data = products(&raw).unwrap();
        assert_eq!(kit::array(&data["products"]).len(), 1);
        assert_eq!(data["products"][0]["history"], json!([["2025-01", 2.0]]));
        raw["attribution"] = json!(" ");
        assert!(products(&raw).is_err());
        assert!(market(&json!({"generated": "2026-12-23"})).is_err() && products(&Value::Null).is_err());
    }

    #[test]
    fn long_histories_are_grouped_by_year() {
        let months: Vec<Value> = (0..40).map(|i| json!([format!("{}-{:02}", 2023 + i / 12, i % 12 + 1), 100.0 + f64::from(i)])).collect();
        let text = full_history(&json!({"history": months}));
        assert!(text.contains("| 2023 | $100.00 | $111.00 | $111.00 |") && text.contains("| 2024 | $112.00 | $115.00 | $115.00 |"));
        assert!(text.contains("| Apr 2026 | $139.00 |") && !text.contains("| 2025 |"));
        assert_eq!(full_history(&json!({})), "No price history yet.\n");
    }

    #[test]
    fn the_low_is_put_in_words() {
        assert_eq!((against_low(150.0, 100.0), against_low(99.0, 100.0)), ("50% above".into(), "At its lowest".into()));
        assert_eq!(dated(&point(&json!({"price_usd": 92.99, "date": "2024-11-23"}))), "$92.99 on Nov 23, 2024");
        assert_eq!(dated(&point(&json!({"price_usd": 92.99}))), "");
    }
}
