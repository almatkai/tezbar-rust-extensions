//! RAM Prices: DDR4 and DDR5 per GB from RAM Radar, as a list and in the menu bar.
use crate::{
    kit::{self, num, text, Act, After, App, Fault, Feed, Meta, Row, View},
    tray::{self, Menu, Source},
};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FEED: (&str, &str) = ("trends", "https://ramradar.app/api/market-trends");
const SITE: &str = "https://ramradar.app";
const KINDS: [&str; 2] = ["DDR5", "DDR4"];

struct Ram;
pub struct RamMenu;

/// Per kind the daily points `[date, price per GB, products]`, oldest first.
fn shape(raw: &Value) -> Result<Value, String> {
    let mut kinds = json!({});
    for kind in KINDS {
        let mut points: Vec<(String, f64, u64)> = kit::array(&raw[kind.to_lowercase()])
            .iter()
            .filter_map(|p| Some((kit::date(text(p, "date"))?.to_string(), num(&p["avgPricePerGb"]).filter(|n| *n >= 0.0)?, num(&p["productCount"])? as u64)))
            .collect();
        points.sort_by(|a, b| a.0.cmp(&b.0));
        if !points.is_empty() {
            kinds[kind] = json!(points);
        }
    }
    if kinds == json!({}) { Err("RAM Radar sent no prices. Try again later.".into()) } else { Ok(kinds) }
}

async fn trends(ctx: &ExtensionContext, force: bool) -> Result<Feed, String> {
    kit::feed(ctx, FEED, 60, force, shape).await
}

struct Latest<'a> {
    kind: &'static str,
    date: &'a str,
    price: String,
    change: String,
    products: u64,
    points: &'a [Value],
}

fn latest(data: &Value) -> Vec<Latest<'_>> {
    KINDS
        .into_iter()
        .filter_map(|kind| {
            let points = kit::array(&data[kind]);
            let (last, now) = (points.last()?, num(&points.last()?[1])?);
            let before = points.iter().rev().nth(1).and_then(|p| num(&p[1])).filter(|b| *b > 0.0);
            Some(Latest {
                kind,
                date: last[0].as_str()?,
                price: format!("{}/GB", kit::dollars(now)),
                change: before.map_or_else(|| "-".into(), |b| kit::percent((now - b) / b * 100.0, 2)),
                products: last[2].as_u64().unwrap_or(0),
                points,
            })
        })
        .collect()
}

fn markdown(entry: &Latest<'_>) -> String {
    let line: Vec<f64> = entry.points.iter().filter_map(|p| num(&p[1])).collect();
    let (low, high) = line.iter().fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    let mut out = format!("# {} {}\n\n{}\n\n", entry.kind, ui::escape_markdown(&entry.price), kit::chart(entry.kind, &[line]));
    let since = entry.points.first().map_or_else(String::new, |p| kit::day(text(&json!({"d": p[0]}), "d")));
    out += &format!("Between {} and {} since {since}\n\n| Date | Per GB | Products |\n| --- | --- | --- |\n", kit::dollars(low), kit::dollars(high));
    for point in entry.points.iter().rev().take(10) {
        let (date, price) = (kit::show(&point[0]), num(&point[1]).unwrap_or(0.0));
        out += &format!("| {} | {} | {} |\n", kit::day(&date), kit::dollars(price), kit::show(&point[2]));
    }
    out
}

impl App for Ram {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"side": false})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let feed = trends(ctx, screen["force"] == true).await?;
        screen["data"] = feed.data;
        screen["old"] = json!(feed.failed);
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let side = screen["side"] == true;
        let entries = latest(&screen["data"]);
        let common = [
            view.action(if side { "Hide Details" } else { "Show Details" }, "side", Value::Null),
            view.action("Open RAM Radar", "open", SITE),
            kit::refresh(view),
        ];
        let rows = entries
            .iter()
            .map(|entry| {
                let mut actions = common.to_vec();
                actions.push(kit::copy(view, "Copy Price", &entry.price, "Price copied"));
                let notes = if side { vec![] } else { vec![entry.change.clone(), format!("{} products", entry.products), kit::day(entry.date)] };
                let mut row = Row { id: entry.kind, title: entry.kind, subtitle: &entry.price, icon: json!("💾"), notes, actions, ..Row::default() }.build();
                if side {
                    let facts = [
                        Meta::Label("Average per GB", entry.price.clone()),
                        Meta::Label("Change to the Day Before", entry.change.clone()),
                        Meta::Label("Products", entry.products.to_string()),
                        Meta::Label("Date", kit::day(entry.date)),
                    ];
                    kit::aside(&mut row, &markdown(entry), &facts);
                }
                row
            })
            .collect();
        let title = match screen["old"].as_str() {
            Some(reason) => format!("Saved prices. {reason}"),
            None => "Average price per GB".into(),
        };
        let props = json!({"isShowingDetail": side, "searchBarPlaceholder": "Search memory types"});
        ("RAM Market Trends".into(), kit::list(vec![ui::section(&title, rows)], props))
    }

    async fn act(&self, _ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        if act.verb == "side" {
            screen["side"] = json!(screen["side"] != true);
        }
        Ok(After::Redraw)
    }
}

impl Source for RamMenu {
    const KEY: &'static str = "market-trends-menu-bar";
    const EVERY: Duration = if cfg!(feature = "fixture-network") { Duration::from_millis(400) } else { Duration::from_secs(3600) };
    const REFRESH: &'static str = "Refresh Now";
    const REMOVE: &'static str = "Remove This Item";

    async fn build(ctx: &ExtensionContext, fresh: bool) -> Menu {
        let mut menu = Menu::default();
        match trends(ctx, fresh).await {
            Ok(feed) => {
                let entries = latest(&feed.data);
                menu.title = entries.iter().map(|e| format!("{} {}", e.kind, e.price)).collect::<Vec<_>>().join(" · ");
                menu.tooltip = menu.title.clone();
                for entry in &entries {
                    menu.command(&format!("{} {} ({})", entry.kind, entry.price, entry.change), "show-market-trends");
                }
                menu.separator();
                let date = entries.iter().map(|e| e.date).max().unwrap_or_default();
                menu.label(&format!("Prices of {}", kit::day(date)));
                if let Some(reason) = feed.failed {
                    menu.label(&format!("Not updated: {reason}"));
                }
            }
            Err(error) => {
                menu.title = "RAM Prices".into();
                menu.tooltip = format!("RAM Prices: {error}");
                menu.label(&error);
            }
        }
        menu
    }

    async fn clicked(_ctx: &ExtensionContext, _data: &Value) -> Result<(), String> {
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != RamMenu::KEY {
        return kit::serve(&Ram, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    tray::enable::<RamMenu>(ctx).await?;
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(sdk::no_view(&format!("RAM prices are now in the {place}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_are_sorted_and_broken_ones_dropped() {
        let raw = json!({"ddr5": [
            {"date": "2026-01-03", "avgPricePerGb": 11.0, "productCount": 5},
            {"date": "2026-01-02", "avgPricePerGb": 10.0, "productCount": 4},
            {"date": "вчера", "avgPricePerGb": 1.0, "productCount": 4}, {"date": "2026-01-04"}, null], "ddr4": "x"});
        let data = shape(&raw).unwrap();
        let found = latest(&data);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].price.as_str(), found[0].change.as_str(), found[0].date), ("$11.00/GB", "+10.00%", "2026-01-03"));
        assert!(markdown(&found[0]).contains("| Jan 2, 2026 | $10.00 | 4 |"));
        assert!(shape(&json!({"ddr5": []})).is_err() && shape(&Value::Null).is_err());
    }

    #[test]
    fn a_single_or_free_point_has_no_change() {
        let one = json!({"DDR4": [["2026-01-02", 10.0, 4]]});
        assert_eq!(latest(&one)[0].change, "-");
        let free = json!({"DDR4": [["2026-01-01", 0.0, 4], ["2026-01-02", 10.0, 4]]});
        assert_eq!(latest(&free)[0].change, "-");
    }
}
