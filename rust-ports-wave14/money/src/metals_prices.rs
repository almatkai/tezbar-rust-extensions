//! Metals Prices: per-gram prices by purity, the day's change and period averages.
//!
//! metals.dev gives 100 free requests a month, so everything is kept on disk: spot prices per
//! currency for 12 hours, and one shared series of daily closes in US dollars. A normal opening
//! costs at most two requests. Older closes are fetched only when the user asks for them.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Row, View};
use chrono::{Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.metals.dev/v1";
const KEY_PAGE: (&str, &str) = ("Get an API Key", "https://metals.dev/pricing");
const STORE: &str = "metals";
const GRAMS_PER_OUNCE: f64 = 31.1034768;
const FRESH_SECONDS: i64 = 12 * 60 * 60;
/// The longest range of one history request.
const CHUNK: i64 = 30;
const KEEP_DAYS: i64 = 370;
const PERIODS: [(i64, &str); 4] = [(30, "1 Month"), (90, "3 Months"), (180, "6 Months"), (365, "1 Year")];

struct Metal {
    key: &'static str,
    name: &'static str,
    icon: &'static str,
    /// Id, note and share of pure metal, purest first.
    grades: &'static [(&'static str, &'static str, f64)],
}

const METALS: [Metal; 4] = [
    Metal {
        key: "gold",
        name: "Gold",
        icon: "🟡",
        grades: &[("24K", "Pure gold", 1.0), ("22K", "22 of 24 parts", 22.0 / 24.0), ("21K", "21 of 24 parts", 21.0 / 24.0), ("18K", "18 of 24 parts", 18.0 / 24.0)],
    },
    Metal {
        key: "silver",
        name: "Silver",
        icon: "⚪",
        grades: &[("999", "Fine", 0.999), ("958", "Britannia", 0.958), ("925", "Sterling", 0.925), ("900", "Coin", 0.9)],
    },
    Metal {
        key: "platinum",
        name: "Platinum",
        icon: "🔵",
        grades: &[("999", "Fine", 0.999), ("950", "Jewelry", 0.95), ("900", "90% platinum", 0.9), ("850", "85% platinum", 0.85)],
    },
    Metal {
        key: "palladium",
        name: "Palladium",
        icon: "🟣",
        grades: &[("999", "Fine", 0.999), ("950", "Jewelry", 0.95), ("500", "50% palladium", 0.5)],
    },
];

struct Metals;

/// The metal and grade behind `silver:925`; pure gold for anything unknown.
fn chosen(id: &str) -> (&'static Metal, usize) {
    let (key, grade) = id.split_once(':').unwrap_or_default();
    let metal = METALS.iter().find(|m| m.key == key).unwrap_or(&METALS[0]);
    let index = metal.grades.iter().position(|(name, ..)| name.eq_ignore_ascii_case(grade)).unwrap_or(0);
    (metal, index)
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn first_day(days: i64) -> NaiveDate {
    today() - Duration::days(days - 1)
}

/// More digits for small prices, so that silver and its daily change stay readable.
fn digits(value: f64) -> usize {
    match value.abs() {
        n if n >= 10.0 => 2,
        n if n >= 1.0 => 3,
        n if n >= 0.1 => 4,
        _ => 5,
    }
}

fn money(value: f64, currency: &str, digits: usize) -> String {
    let number = kit::grouped(value, digits);
    let (sign, number) = number.strip_prefix('-').map_or(("", number.as_str()), |rest| ("-", rest));
    match currency {
        "USD" => format!("{sign}${number}"),
        "EUR" => format!("{sign}€{number}"),
        "GBP" => format!("{sign}£{number}"),
        _ => format!("{sign}{currency} {number}"),
    }
}

async fn call(key: &str, path: &str, params: &[(&str, &str)]) -> Result<Value, Fault> {
    let mut all = vec![("api_key", key)];
    all.extend(params);
    let reply = web::Request::get(format!("{API}{path}?{}", kit::query(&all))).send().await?;
    let refused = || Fault::setup("metals.dev does not accept this API key. Check it in the extension settings.", Some(KEY_PAGE));
    match reply.status {
        401 | 403 => return Err(refused()),
        429 => return Err("The monthly requests of your metals.dev key are used up, or they came too fast. Try again later.".into()),
        _ => {}
    }
    let body = reply.success()?.json()?;
    if body["status"].as_str().is_some_and(|s| s != "success") {
        let reason = kit::show(&body["error_message"]).replace(key, "***");
        return Err(format!("metals.dev says: {}", if reason.is_empty() { "the request failed" } else { &reason }).into());
    }
    Ok(body)
}

/// The four metals of a price table, without anything that is not a price.
fn prices(raw: &Value) -> Map<String, Value> {
    METALS.iter().filter_map(|m| Some((m.key.into(), json!(num(&raw[m.key]).filter(|p| *p > 0.0)?)))).collect()
}

async fn latest(ctx: &ExtensionContext, key: &str, currency: &str, force: bool) -> Result<Value, Fault> {
    let saved = sdk::read_store(ctx, STORE).await?["latest"][currency].take();
    let age = Utc::now().timestamp() - saved["at"].as_i64().unwrap_or(0);
    if !force && saved["prices"].is_object() && (0..FRESH_SECONDS).contains(&age) {
        return Ok(saved);
    }
    let body = call(key, "/latest", &[("currency", currency), ("unit", "toz")]).await?;
    let found = prices(&body["metals"]);
    if found.is_empty() {
        return Err("metals.dev sent no metal prices. Try again later.".into());
    }
    // One dollar in the display currency, to convert the closes. The riyal is pegged.
    let rate = num(&body["currencies"]["USD"]).filter(|r| *r > 0.0).or(match currency {
        "USD" => Some(1.0),
        "SAR" => Some(3.75),
        _ => None,
    });
    let stamp = kit::show(&body["timestamp"]);
    let fresh = json!({"prices": found, "rate": rate, "stamp": stamp, "at": Utc::now().timestamp()});
    let (copy, currency) = (fresh.clone(), currency.to_owned());
    sdk::update_store(ctx, STORE, move |store| {
        store["latest"][currency] = copy;
        Ok(())
    })
    .await?;
    Ok(fresh)
}

/// Fetches closes from `start` to `end` and adds them to the stored series. The metals they
/// contain, and `asked`, then count as loaded back to `from`.
async fn add_closes(ctx: &ExtensionContext, key: &str, (start, end): (NaiveDate, NaiveDate), asked: Option<&str>, synced: bool) -> Result<(), Fault> {
    let (start, end) = (start.to_string(), end.to_string());
    let body = call(key, "/timeseries", &[("start_date", &start), ("end_date", &end)]).await?;
    let days: Vec<(String, Map<String, Value>)> = body["rates"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(day, _)| kit::date(day).is_some_and(|d| d.to_string() == **day))
        .map(|(day, row)| (day.clone(), prices(&row["metals"])))
        .filter(|(_, found)| !found.is_empty())
        .collect();
    let asked = asked.map(str::to_owned);
    sdk::update_store(ctx, STORE, move |store| {
        let from = if synced { first_day(CHUNK).to_string() } else { start };
        let mut loaded: Vec<String> = days.iter().flat_map(|(_, found)| found.keys().cloned()).chain(asked).collect();
        loaded.sort();
        loaded.dedup();
        for (day, found) in days {
            for (metal, price) in found {
                store["series"][&day][metal] = price;
            }
        }
        for metal in loaded {
            if store["from"][&metal].as_str().is_none_or(|known| from.as_str() < known) {
                store["from"][metal] = json!(from);
            }
        }
        let oldest = (today() - Duration::days(KEEP_DAYS)).to_string();
        if let Some(series) = store["series"].as_object_mut() {
            series.retain(|day, _| *day >= oldest);
        }
        if synced {
            store["synced"] = json!(Utc::now().timestamp());
        }
        Ok(())
    })
    .await?;
    Ok(())
}

/// Keeps the last month of closes current with at most one request.
async fn sync(ctx: &ExtensionContext, key: &str, force: bool) -> Result<(), Fault> {
    let store = sdk::read_store(ctx, STORE).await?;
    let age = Utc::now().timestamp() - store["synced"].as_i64().unwrap_or(0);
    let newest = store["series"].as_object().and_then(|s| s.keys().max()).and_then(|day| kit::date(day));
    if (!force && (0..FRESH_SECONDS).contains(&age)) || newest.is_some_and(|day| day >= today()) {
        return Ok(());
    }
    let month = first_day(CHUNK);
    if newest.is_some_and(|day| day < month) {
        // Not opened for over a month. Older periods now have a hole and must be offered again.
        sdk::update_store(ctx, STORE, |store| {
            store["from"] = json!({});
            Ok(())
        })
        .await?;
    }
    // A few days again, in case their closes were corrected.
    let start = newest.map_or(month, |day| (day - Duration::days(3)).max(month));
    add_closes(ctx, key, (start, today()), None, true).await
}

/// The ranges that are still missing for a period, newest first.
fn missing(from: Option<NaiveDate>, days: i64) -> Vec<(NaiveDate, NaiveDate)> {
    let start = first_day(days);
    let mut end = from.unwrap_or(today() + Duration::days(1)) - Duration::days(1);
    let mut ranges = vec![];
    while end >= start {
        let begin = (end - Duration::days(CHUNK - 1)).max(start);
        ranges.push((begin, end));
        end = begin - Duration::days(1);
    }
    ranges
}

/// The closes of one metal in dollars per ounce, oldest first.
fn closes(store: &Value, metal: &str) -> Vec<(NaiveDate, f64)> {
    let days = store["series"].as_object().into_iter().flatten();
    let mut closes: Vec<_> = days.filter_map(|(day, row)| Some((kit::date(day)?, num(&row[metal])?))).collect();
    closes.sort_by_key(|(day, _)| *day);
    closes
}

fn loaded_from(store: &Value, metal: &str) -> Option<NaiveDate> {
    kit::date(text(&store["from"], metal))
}

fn requests(count: usize) -> String {
    format!("{count} request{}", if count == 1 { "" } else { "s" })
}

fn change_text(now: f64, before: f64, currency: &str, digits: usize) -> String {
    let change = money(now - before, currency, digits);
    let up = now > before && change.bytes().any(|b| (b'1'..=b'9').contains(&b));
    format!("{}{change} ({})", if up { "+" } else { "" }, kit::percent((now - before) / before * 100.0, 2))
}

impl App for Metals {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let key = pref(prefs, "apiKey");
        if key.is_empty() {
            return Err(Fault::setup("Add your metals.dev API key in the extension settings. The free plan has 100 requests a month.", Some(KEY_PAGE)));
        }
        let currency = Some(pref(prefs, "currency")).filter(|c| c.len() == 3).unwrap_or("SAR");
        let force = screen["force"] == true;
        let (latest, history) = tokio::join!(latest(ctx, key, currency, force), sync(ctx, key, force));
        // Prices are worth showing without their history, but not the other way round.
        screen["latest"] = latest?;
        screen["trouble"] = json!(history.err().map(|fault| fault.message));
        screen["currency"] = json!(currency);
        let store = sdk::read_store(ctx, STORE).await?;
        screen["series"] = store["series"].clone();
        screen["from"] = store["from"].clone();
        if screen["selected"].is_null() {
            screen["selected"] = kit::choices(ctx).await["selected"].take();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let (metal, grade) = chosen(text(screen, "selected"));
        let currency = text(screen, "currency");
        let (latest, rate) = (&screen["latest"], num(&screen["latest"]["rate"]));
        let spot = num(&latest["prices"][metal.key]).map(|ounce| ounce / GRAMS_PER_OUNCE);
        let (grade_name, _, share) = metal.grades[grade];
        let places = spot.map_or(2, |gram| digits(gram * metal.grades[0].2));
        let common = [
            kit::refresh(view),
            view.action("Open Settings", "settings", Value::Null),
            view.action(KEY_PAGE.0, "open", KEY_PAGE.1),
        ];
        let with = |own: Vec<String>| own.into_iter().chain(common.iter().cloned()).collect::<Vec<_>>();

        let history = closes(screen, metal.key);
        let before = history.iter().rev().find(|(day, _)| *day < today()).and_then(|(_, usd)| Some(usd * rate? / GRAMS_PER_OUNCE));
        let mut now = vec![];
        for (index, (name, note, share)) in metal.grades.iter().enumerate() {
            let Some(gram) = spot.map(|s| s * share) else { break };
            let price = money(gram, currency, places);
            let mut notes = vec![price];
            if let (0, Some(before)) = (index, before) {
                notes.insert(0, change_text(gram, before * share, currency, places));
            }
            let line = format!("{} today ({name}): {gram:.places$} {currency} per gram", metal.name);
            let actions = with(vec![kit::copy(view, "Copy Price", &line, "Price copied")]);
            now.push(Row { id: name, title: name, subtitle: note, icon: json!(metal.icon), notes, actions, ..Row::default() }.build());
        }
        if now.is_empty() {
            let title = format!("No {} price", metal.name.to_lowercase());
            let subtitle = "metals.dev did not send one. Refresh to try again.";
            now.push(Row { id: "none", title: &title, subtitle, actions: common.to_vec(), ..Row::default() }.build());
        }

        let from = loaded_from(screen, metal.key);
        let mut averages = vec![];
        for (days, name) in PERIODS {
            let cost = missing(from, days).len();
            let id = format!("average-{days}");
            if cost > 0 {
                let load = view.action(&format!("Load {name} ({})", requests(cost)), "history", json!({"metal": metal.key, "days": days}));
                averages.push(Row { id: &id, title: name, subtitle: "Not loaded yet", icon: json!("📊"), actions: with(vec![load]), ..Row::default() }.build());
                continue;
            }
            let start = first_day(days);
            let sample: Vec<f64> = history.iter().filter(|(day, _)| *day >= start).map(|(_, usd)| *usd).collect();
            let mean = rate.filter(|_| !sample.is_empty()).map(|r| sample.iter().sum::<f64>() / sample.len() as f64 * r / GRAMS_PER_OUNCE * share);
            let mut actions = vec![];
            if let Some(mean) = mean {
                let line = format!("{} {name} average ({grade_name}): {mean:.places$} {currency} per gram", metal.name);
                actions.push(kit::copy(view, "Copy Average", &line, "Average copied"));
            }
            let subtitle = match (sample.len(), mean) {
                (0, _) => "No closes in this period".to_owned(),
                (_, None) => format!("No exchange rate for {currency}"),
                (1, _) => "From 1 daily close".to_owned(),
                (n, _) => format!("From {n} daily closes"),
            };
            let notes = vec![mean.map_or_else(String::new, |m| money(m, currency, places))];
            averages.push(Row { id: &id, title: name, subtitle: &subtitle, icon: json!("📊"), notes, actions: with(actions), ..Row::default() }.build());
        }

        let menu = view.callback("select", Value::Null);
        let sections = METALS.iter().map(|m| {
            let options = m.grades.iter().map(|(name, ..)| {
                let props = json!({"value": format!("{}:{name}", m.key), "title": format!("{} {name}", m.name)});
                ui::node("List.Dropdown.Item", props, vec![])
            });
            ui::node("List.Dropdown.Section", json!({"title": m.name}), options.collect())
        });
        let selected = format!("{}:{grade_name}", metal.key);
        let menu = ui::node("List.Dropdown", json!({"tooltip": "Metal and Purity", "value": selected, "actionId": menu}), sections.collect());
        let stamp = match text(latest, "stamp") {
            "" => String::new(),
            stamp => format!(" · {}", kit::moment(stamp)),
        };
        let trouble = screen["trouble"].as_str().map_or_else(String::new, |why| format!(" · History not updated: {why}"));
        let sections = vec![
            ui::section(&format!("{} per gram{stamp}", metal.name), now),
            ui::section(&format!("Average of {} {grade_name}{trouble}", metal.name), averages),
        ];
        let props = json!({"searchBarPlaceholder": "Filter by purity or period", "searchBarAccessory": menu});
        ("Metals Prices".into(), kit::list(sections, props))
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        match act.verb {
            "select" => {
                screen["selected"] = act.values["value"].clone();
                let _ = kit::remember(ctx, "selected", screen["selected"].clone()).await;
                Ok(After::Redraw)
            }
            "history" => {
                let (metal, days) = (text(&act.data, "metal"), act.data["days"].as_i64().unwrap_or(30));
                let store = sdk::read_store(ctx, STORE).await?;
                let ranges = missing(loaded_from(&store, metal), days);
                let mut done = 0;
                let mut problem = None;
                for range in &ranges {
                    // Each answer is saved at once, so a failure later does not waste it.
                    match add_closes(ctx, pref(act.prefs, "apiKey"), *range, Some(metal), false).await {
                        Ok(()) => done += 1,
                        Err(fault) => {
                            problem = Some(fault);
                            break;
                        }
                    }
                }
                let store = sdk::read_store(ctx, STORE).await?;
                screen["series"] = store["series"].clone();
                screen["from"] = store["from"].clone();
                match problem {
                    Some(fault) => Err(format!("Loaded {done} of {} parts. {}", ranges.len(), fault.message).into()),
                    None => Ok(After::Said(format!("History loaded for all metals with {}", requests(done)))),
                }
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Metals, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_always_exists() {
        for (id, metal, grade) in [("silver:925", "Silver", "925"), ("gold:22k", "Gold", "22K"), ("gold:9k", "Gold", "24K"), ("свинец", "Gold", "24K"), ("", "Gold", "24K")] {
            let (found, index) = chosen(id);
            assert_eq!((found.name, found.grades[index].0), (metal, grade), "{id}");
        }
    }

    #[test]
    fn the_cost_of_a_period_is_exact() {
        assert_eq!(missing(None, 30).len(), 1);
        assert_eq!(missing(None, 365).len(), 13);
        let month = Some(first_day(30));
        assert_eq!([30, 90, 180, 365].map(|days| missing(month, days).len()), [0, 2, 5, 12]);
        let ranges = missing(month, 90);
        assert_eq!((ranges[0].1, ranges[1].0), (first_day(31), first_day(90)));
        assert_eq!(ranges[1].1 + Duration::days(1), ranges[0].0);
    }

    #[test]
    fn small_prices_keep_their_digits() {
        assert_eq!(money(483.537, "SAR", digits(483.5)), "SAR 483.54");
        assert_eq!(money(-0.39123, "KWD", digits(0.39)), "-KWD 0.3912");
        assert_eq!(money(1234.5, "USD", 2), "$1,234.50");
        assert_eq!(change_text(110.0, 100.0, "EUR", 2), "+€10.00 (+10.00%)");
        assert_eq!(change_text(100.0, 100.0, "EUR", 2), "€0.00 (0.00%)");
    }

    #[test]
    fn only_real_prices_are_kept() {
        let kept = prices(&json!({"gold": 4000.5, "silver": -1, "platinum": null, "palladium": "980", "copper": 9}));
        assert_eq!(Value::Object(kept), json!({"gold": 4000.5, "palladium": 980.0}));
    }
}
