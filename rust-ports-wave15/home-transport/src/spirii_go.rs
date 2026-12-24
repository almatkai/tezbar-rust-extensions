//! Spirii charging stations nearby, and the status and price schedule of one chargepoint.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://app.spirii.dk/api";
const SERVICE: &str = "Spirii";

struct Spirii {
    mine: bool,
    favorite: String,
    raw: bool,
    lat: String,
    lon: String,
}

async fn get(url: &str) -> Result<Value, Fault> {
    kit::judge(kit::read(|| Request::get(url)).await?, SERVICE)
}

// ---------------------------------------------------------------- where the user is

fn degrees(raw: &str, most: f64) -> Option<f64> {
    raw.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && n.abs() <= most)
}

fn place(lat: &str, lon: &str) -> Option<(f64, f64)> {
    Some((degrees(lat, 90.0)?, degrees(lon, 180.0)?))
}

#[cfg(target_os = "macos")]
async fn locate() -> Option<(f64, f64)> {
    let program = ["/opt/homebrew/bin/CoreLocationCLI", "/usr/local/bin/CoreLocationCLI"]
        .into_iter()
        .map(tezbar_port_kit::tool::system)
        .find(|path| path.is_file())?;
    // Without arguments every version prints the latitude and the longitude once.
    let run = tokio::process::Command::new(program)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(8), run).await.ok()?.ok()?;
    let line = String::from_utf8_lossy(&output.stdout).into_owned();
    let (lat, lon) = line.trim().split_once(char::is_whitespace)?;
    place(lat, lon)
}

#[cfg(not(target_os = "macos"))]
async fn locate() -> Option<(f64, f64)> {
    None
}

const NO_PLACE: &str = if cfg!(target_os = "macos") {
    "Enter Latitude and Longitude in the extension settings, or install CoreLocationCLI and allow it to use your location."
} else {
    "Enter Latitude and Longitude in the extension settings. This extension cannot read the location of a Windows computer."
};

/// Kilometres between two points on the globe.
fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat, lon) = ((b.0 - a.0).to_radians() / 2.0, (b.1 - a.1).to_radians() / 2.0);
    let part = lat.sin().powi(2) + a.0.to_radians().cos() * b.0.to_radians().cos() * lon.sin().powi(2);
    12_742.0 * part.clamp(0.0, 1.0).sqrt().asin()
}

fn far(km: f64) -> String {
    if km < 1.0 { format!("{:.0} m", km * 1000.0) } else { format!("{km:.1} km") }
}

/// Spirii's own stations, nearest first.
fn nearest(found: &Value, here: (f64, f64)) -> Vec<Value> {
    let mut rows: Vec<(f64, Value)> = kit::array(found)
        .iter()
        .filter(|place| text(place, "platform") == "spirii")
        .filter_map(|place| {
            let spot = &place["coordinates"];
            let at = (kit::number(&spot["latitude"])?, kit::number(&spot["longitude"])?);
            let km = distance(here, at);
            let row = json!({
                "id": kit::id(&place["id"]), "name": kit::show(&place["name"]), "distance": far(km), "lat": at.0, "lon": at.1,
                "address": address(place), "power": power(&place["power"]),
                "free": place["available"], "all": place["evseCount"],
            });
            (!text(&row, "id").is_empty()).then_some((km, row))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().take(kit::ROWS).map(|(_, row)| row).collect()
}

fn address(place: &Value) -> String {
    let town = format!("{} {}", kit::id(&place["zipCode"]), kit::show(&place["city"]));
    [kit::show(&place["address"]), town.trim().to_owned()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

fn power(range: &Value) -> String {
    match (kit::number(&range["min"]), kit::number(&range["max"])) {
        (Some(low), Some(high)) if low < high => format!("{low}–{high} kW"),
        (_, Some(high)) => format!("{high} kW"),
        _ => String::new(),
    }
}

fn maps(row: &Value) -> String {
    kit::address("https://maps.apple.com/", &[("q", text(row, "name")), ("ll", &format!("{},{}", row["lat"], row["lon"]))])
}

fn connector(raw: &str) -> String {
    let name = match raw {
        "" => return String::new(),
        "sType1" | "cType1" => "Type 1",
        "sType2" | "cType2" => "Type 2",
        "sType3" => "Type 3",
        "sCCS" | "cCCS1" | "cCCS2" => "CCS",
        other => match other.to_lowercase() {
            lower if lower.contains("chademo") => "CHAdeMO",
            lower if lower.contains("tesla") => "Tesla",
            lower if lower.contains("schuko") || lower.contains("domestic") => "Household socket",
            _ => return other.to_owned(),
        },
    };
    name.to_owned()
}

fn status(raw: &str) -> (String, &'static str) {
    match raw.to_lowercase().replace([' ', '_', '-'], "").as_str() {
        "available" => ("Available".into(), "green"),
        "occupied" | "charging" | "inuse" => ("In Use".into(), "orange"),
        "reserved" => ("Reserved".into(), "yellow"),
        "outofservice" | "outoforder" | "faulted" | "inoperative" => ("Out of Service".into(), "red"),
        "" | "unknown" => ("Unknown".into(), "gray"),
        _ => (kit::title_case(raw), "gray"),
    }
}

// ---------------------------------------------------------------- prices

#[derive(Clone, Debug, PartialEq)]
struct Slot {
    from: NaiveDateTime,
    until: NaiveDateTime,
    price: f64,
}

fn price_of(element: &Value) -> Option<f64> {
    kit::array(&element["price_components"]).iter().find_map(|part| kit::number(&part["price"]))
}

/// The schedule, in order. An element without times has no slot.
fn slots(price: &Value) -> Vec<Slot> {
    let mut found: Vec<Slot> = kit::array(&price["elements"])
        .iter()
        .filter_map(|element| {
            let limits = &element["restrictions"];
            let day = NaiveDate::parse_from_str(text(limits, "start_date"), "%Y-%m-%d").ok()?;
            let time = |name: &str| NaiveTime::parse_from_str(text(limits, name), "%H:%M").ok();
            let (start, end) = (time("start_time")?, time("end_time")?);
            // "00:00" as an end means midnight after this day.
            let last = if end <= start { day.succ_opt()? } else { day };
            Some(Slot { from: day.and_time(start), until: last.and_time(end), price: price_of(element)? })
        })
        .collect();
    found.sort_by_key(|slot| slot.from);
    found
}

/// The price that holds now: from the schedule, else the fixed one.
fn current(price: &Value, now: NaiveDateTime) -> Option<f64> {
    let planned = slots(price).into_iter().find(|slot| slot.from <= now && now < slot.until).map(|slot| slot.price);
    let open = || {
        kit::array(&price["elements"]).iter().filter(|e| text(&e["restrictions"], "start_time").is_empty()).find_map(price_of)
    };
    planned.or_else(|| kit::number(&price["perKwh"])).or_else(open)
}

/// Quarters of an hour as they come, or averages of the clock hours. Past ones are left out.
fn upcoming(price: &Value, now: NaiveDateTime, raw: bool) -> Vec<Slot> {
    let future = slots(price).into_iter().filter(|slot| slot.until > now);
    if raw {
        return future.collect();
    }
    let mut hours: Vec<(Slot, u32)> = vec![];
    for slot in future {
        let from = slot.from.date().and_hms_opt(chrono::Timelike::hour(&slot.from), 0, 0).unwrap_or(slot.from);
        match hours.last_mut().filter(|(hour, _)| hour.from == from) {
            Some((hour, parts)) => {
                hour.price += slot.price;
                *parts += 1;
            }
            None => hours.push((Slot { from, until: from + Duration::hours(1), price: slot.price }, 1)),
        }
    }
    hours.into_iter().map(|(hour, parts)| Slot { price: hour.price / f64::from(parts), ..hour }).collect()
}

/// The prices below which a slot is cheap and above which it is expensive.
fn limits(slots: &[Slot]) -> Option<(f64, f64)> {
    if slots.len() < 6 {
        return None;
    }
    let mut prices: Vec<f64> = slots.iter().map(|slot| slot.price).collect();
    prices.sort_by(f64::total_cmp);
    let at = |share: usize| prices.get((prices.len() - 1) * share / 4).copied();
    at(1).zip(at(3)).filter(|(low, high)| low < high)
}

fn level(price: f64, limits: Option<(f64, f64)>) -> Value {
    match limits {
        Some((low, _)) if price <= low => kit::tag("Low", "green"),
        Some((_, high)) if price >= high => kit::tag("High", "red"),
        _ => Value::Null,
    }
}

fn day_name(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => day.format("%a %-d %b").to_string(),
    }
}

fn money(amount: f64, currency: &str) -> String {
    format!("{amount:.2} {}/kWh", if currency.is_empty() { "DKK" } else { currency })
}

// ---------------------------------------------------------------- screens

impl Spirii {
    fn chargepoint(&self, screen: &Value, now: DateTime<Local>, view: &mut View) -> Page {
        let (id, price) = (text(screen, "id"), &screen["evse"]["price"]);
        let (now, today, refresh) = (now.naive_local(), now.date_naive(), kit::refresh(view));
        let copy_id = kit::copy(view, "Copy Chargepoint ID", id, "ID Copied");
        let currency = ui::clean_line(text(price, "currency"), 10);
        // The list of the location knows about reservations and faults earlier.
        let parent = text(screen, "parent");
        let shown = if ["Out of Service", "Reserved"].contains(&status(parent).0.as_str()) { parent } else { text(&screen["evse"], "status") };
        let (state, tint) = status(shown);
        let priced = current(price, now);
        let mut about = vec![Row {
            id: "status", title: &state, subtitle: id, icon: kit::icon("circle", tint),
            accessories: vec![
                kit::note(connector(text(&screen["evse"], "type"))),
                kit::note(kit::number(&screen["evse"]["maxPower"]).map_or_else(String::new, |kw| format!("{kw} kW"))),
            ],
            actions: vec![copy_id.clone(), refresh.clone()],
            ..Row::default()
        }
        .build()];
        let line = |id: &str, title: &str, price: f64, tag: Value, view: &mut View| {
            let cost = money(price, &currency);
            let copy = kit::copy(view, "Copy Price", &cost, "Price Copied");
            Row { id, title, subtitle: &cost, icon: kit::icon("clock", "blue"), accessories: vec![tag], actions: vec![copy, copy_id.clone(), refresh.clone()], ..Row::default() }.build()
        };
        let slots = upcoming(price, now, self.raw);
        let limits = limits(&slots);
        match priced {
            Some(price) => about.push(line("now", "Price Now", price, level(price, limits), view)),
            None => about.push(Row { id: "now", title: "Price Now", subtitle: "Spirii gives no price", icon: kit::icon("clock", "gray"), actions: vec![refresh.clone()], ..Row::default() }.build()),
        }
        let name = |slot: &Slot| format!("{} {}–{}", day_name(slot.from.date(), today), slot.from.format("%H:%M"), slot.until.format("%H:%M"));
        let mut sections = vec![ui::section("Chargepoint", about)];
        if slots.len() > 3 {
            let mut cheap: Vec<&Slot> = slots.iter().collect();
            cheap.sort_by(|a, b| a.price.total_cmp(&b.price).then(a.from.cmp(&b.from)));
            let rows = cheap.iter().take(3).enumerate().map(|(index, slot)| line(&format!("cheap-{index}"), &name(slot), slot.price, Value::Null, view)).collect();
            sections.push(ui::section("Cheapest", rows));
        }
        if !slots.is_empty() {
            let rows = slots.iter().take(kit::ROWS).enumerate().map(|(index, slot)| line(&format!("slot-{index}"), &name(slot), slot.price, level(slot.price, limits), view)).collect();
            sections.push(ui::section(if self.raw { "Upcoming, per 15 Minutes" } else { "Upcoming, Average per Hour" }, rows));
        }
        Page::new("Chargepoint", kit::list(sections, json!({"searchBarPlaceholder": "Filter times"})))
    }

    fn location(&self, screen: &Value, view: &mut View) -> Page {
        let (row, info) = (&screen["row"], &screen["location"]);
        let refresh = kit::refresh(view);
        let map = view.action("Open in Maps", "open", maps(row));
        let rows: Vec<Value> = kit::array(&info["evse"])
            .iter()
            .take(kit::ROWS)
            .map(|point| {
                let (id, (state, tint)) = (kit::id(&point["id"]), status(text(point, "status")));
                let cost = kit::number(&point["pricing"]["amount"]).map_or_else(String::new, |amount| money(amount, text(&point["pricing"], "currency")));
                let actions = vec![
                    view.action("Show Prices", "push", json!({"kind": "evse", "id": id, "parent": text(point, "status")})),
                    kit::copy(view, "Copy Chargepoint ID", &id, "ID Copied"),
                    map.clone(),
                    refresh.clone(),
                ];
                Row {
                    id: &id, title: &id, subtitle: &connector(text(point, "type")), icon: kit::icon("circle", tint),
                    accessories: vec![
                        kit::note(cost),
                        kit::note(kit::number(&point["maxPower"]).map_or_else(String::new, |kw| format!("{kw} kW"))),
                        kit::tag(state, tint),
                    ],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let title = text(row, "name");
        if rows.is_empty() {
            return Page::new(title, kit::list(vec![ui::empty("List.EmptyView", "No Chargepoints", "Spirii lists no chargepoint here.", &[refresh, map])], json!({})));
        }
        Page::new(title, kit::list(vec![ui::section(text(row, "address"), rows)], json!({"searchBarPlaceholder": "Filter chargepoints"})))
    }
}

impl App for Spirii {
    fn home(&self, _payload: &Value) -> Value {
        if self.mine { json!({"kind": "evse", "id": self.favorite}) } else { json!({"kind": "nearby"}) }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "evse" => {
                let id = text(screen, "id").to_owned();
                if id.is_empty() {
                    return Err(Fault::setup("No Chargepoint Chosen", "Enter the ID of your chargepoint in the extension settings. Nearby Chargers can copy one.", None));
                }
                let url = format!("{API}/evse/{}?platform=spirii", encode_component(&id));
                let reply = kit::read(|| Request::get(url.as_str())).await?;
                if reply.status == 404 {
                    return Err(Fault::setup("Unknown Chargepoint", format!("Spirii has no chargepoint with the ID {id}."), None));
                }
                screen["evse"] = kit::judge(reply, SERVICE)?;
            }
            "location" => {
                let id = text(&screen["row"], "id").to_owned();
                screen["location"] = get(&format!("{API}/v2/location/{}", encode_component(&id))).await?;
            }
            _ => {
                let here = if self.lat.is_empty() && self.lon.is_empty() {
                    locate().await.ok_or_else(|| Fault::setup("Location Needed", NO_PLACE, None))?
                } else {
                    place(&self.lat, &self.lon).ok_or_else(|| {
                        Fault::setup("Check the Location", "Latitude must be a number from -90 to 90 and Longitude one from -180 to 180. Fill in both.", None)
                    })?
                };
                let found = get(&format!("{API}/v2/locations?lat={}&lon={}", here.0, here.1)).await?;
                screen["rows"] = json!(nearest(&found, here));
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "evse" => return self.chargepoint(screen, Local::now(), view),
            "location" => return self.location(screen, view),
            _ => {}
        }
        let refresh = kit::refresh(view);
        let rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let (free, all) = (kit::number(&row["free"]).unwrap_or(0.0), kit::number(&row["all"]).unwrap_or(0.0));
                let actions = vec![
                    view.action("Show Chargepoints", "push", json!({"kind": "location", "row": row})),
                    view.action("Open in Maps", "open", maps(row)),
                    kit::copy(view, "Copy Address", text(row, "address"), "Address Copied"),
                    kit::copy(view, "Copy Location ID", text(row, "id"), "ID Copied"),
                    refresh.clone(),
                ];
                Row {
                    id: text(row, "id"), title: text(row, "name"), subtitle: text(row, "address"),
                    icon: kit::icon("circle", if free > 0.0 { "green" } else { "red" }),
                    accessories: vec![kit::note(text(row, "power")), kit::tag(format!("{free}/{all} free"), if free > 0.0 { "green" } else { "red" }), kit::note(text(row, "distance"))],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = if rows.is_empty() {
            vec![ui::empty("List.EmptyView", "No Chargers Nearby", "Spirii has no station around this place.", &[refresh])]
        } else {
            rows
        };
        Page::new("Nearby Chargers", kit::list(children, json!({"searchBarPlaceholder": "Filter by name or address"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preference = |name: &str| ui::clean_line(text(&payload["preferences"], name), 200);
    let app = Spirii {
        mine: command == "my-chargepoint",
        favorite: preference("favoriteEvseId"),
        raw: preference("priceGranularity") == "15min",
        lat: preference("lat"),
        lon: preference("lon"),
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M").unwrap()
    }

    fn quarter(day: &str, from: &str, until: &str, price: f64) -> Value {
        json!({"price_components": [{"type": "ENERGY", "price": price}],
               "restrictions": {"start_time": from, "end_time": until, "start_date": day, "end_date": "2026-12-25"}})
    }

    #[test]
    fn places_are_checked_and_measured() {
        assert_eq!(place(" 55,6761 ", "12.5683"), Some((55.6761, 12.5683)));
        for (lat, lon) in [("91", "0"), ("", "1"), ("NaN", "1"), ("север", "1"), ("1", "181")] {
            assert_eq!(place(lat, lon), None);
        }
        let km = distance((55.6761, 12.5683), (56.1629, 10.2039));
        assert!((150.0..160.0).contains(&km), "{km}");
        assert_eq!((far(0.25), far(12.34)), ("250 m".into(), "12.3 km".into()));
    }

    #[test]
    fn only_spirii_stations_are_listed_nearest_first() {
        let station = |id: u32, lat: f64, platform: &str| json!({"id": id, "name": "x", "platform": platform, "coordinates": {"latitude": lat, "longitude": 12.0}});
        let rows = nearest(&json!([station(1, 56.0, "spirii"), station(2, 55.1, "spirii"), station(3, 55.0, "hubject"), {"platform": "spirii"}]), (55.0, 12.0));
        assert_eq!(rows.iter().map(|r| text(r, "id")).collect::<Vec<_>>(), ["2", "1"]);
        assert!(nearest(&json!({"error": 1}), (0.0, 0.0)).is_empty());
    }

    #[test]
    fn prices_follow_the_schedule() {
        let price = json!({"perKwh": 9.0, "elements": [
            quarter("2026-12-24", "06:00", "06:15", 2.0), quarter("2026-12-24", "05:45", "06:00", 1.0),
            quarter("2026-12-24", "06:15", "06:30", 4.0), quarter("2026-12-24", "23:45", "00:00", 8.0)]});
        assert_eq!(current(&price, at("2026-12-24 05:50")), Some(1.0));
        assert_eq!(current(&price, at("2026-12-24 23:59")), Some(8.0));
        assert_eq!(current(&price, at("2026-12-24 12:00")), Some(9.0));
        let hours = upcoming(&price, at("2026-12-24 06:05"), false);
        assert_eq!(hours.iter().map(|h| h.price).collect::<Vec<_>>(), [3.0, 8.0]);
        assert_eq!(upcoming(&price, at("2026-12-24 06:05"), true).len(), 3);
        assert_eq!(current(&json!({"elements": [{"price_components": [{"price": 3}]}]}), at("2026-12-24 06:00")), Some(3.0));
        assert_eq!(current(&json!(null), at("2026-12-24 06:00")), None);
    }

    #[test]
    fn levels_need_enough_different_prices() {
        let slot = |price: f64| Slot { from: at("2026-12-24 06:00"), until: at("2026-12-24 07:00"), price };
        assert_eq!(limits(&[slot(1.0), slot(2.0)]), None);
        assert_eq!(limits(&vec![slot(1.0); 10]), None);
        let range = limits(&(1..=9).map(|n| slot(f64::from(n))).collect::<Vec<_>>());
        assert_eq!(range, Some((3.0, 7.0)));
        assert_eq!(level(2.0, range)["tag"]["value"], "Low");
        assert_eq!(level(5.0, range), Value::Null);
    }

    #[test]
    fn names_are_readable() {
        assert_eq!((connector("sType2"), connector("cCCS2"), connector("Новый")), ("Type 2".into(), "CCS".into(), "Новый".into()));
        assert_eq!((status("OutOfService").0, status("Charging").0, status("").0), ("Out of Service".into(), "In Use".into(), "Unknown".into()));
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        assert_eq!(day_name(today.succ_opt().unwrap(), today), "Tomorrow");
    }
}
