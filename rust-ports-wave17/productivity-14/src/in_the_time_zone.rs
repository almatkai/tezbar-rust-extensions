//! In the Timezone: the clocks of several cities on one timeline whose cursor moves through the day.
mod timeline;
mod zones;

use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::net::Service;
use chrono::{DateTime, Duration, SecondsFormat, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use timeline::{minute, Timeline};
use zones::{City, Hours};

/// The city list that the original package was built with (city-timezones, MIT).
const CITIES: &str = "https://cdn.jsdelivr.net/npm/city-timezones@1.3.4/data/cityMap.json";
const STORE: &str = "zones";
const LIST: &str = "cities";

static KNOWN: OnceLock<Vec<City>> = OnceLock::new();

/// The cities, or none as long as they are not loaded.
fn cities() -> &'static [City] {
    KNOWN.get().map(Vec::as_slice).unwrap_or_default()
}

async fn load_cities(ctx: &ExtensionContext) -> Result<(), Fault> {
    if !cities().is_empty() {
        return Ok(());
    }
    // A damaged file is simply loaded again.
    let mut list = sdk::read_store(ctx, LIST).await.unwrap_or_default()["cities"].take();
    let mut found = zones::cities(&list);
    if found.is_empty() {
        let service = Service { name: "The city list", reason: |_| None, secret: String::new() };
        let answer = service.read(|| Request::get(CITIES).limit(8 * 1024 * 1024)).await?;
        list = kit::array(&answer).iter().map(zones::pack).collect();
        found = zones::cities(&list);
        if found.is_empty() {
            return Err(Fault::titled("Unexpected Answer", "The city list could not be read."));
        }
        let edit = move |store: &mut Value| {
            *store = json!({"cities": list});
            Ok(())
        };
        // Without a kept copy the list is loaded again next time.
        let _ = sdk::update_store(ctx, LIST, edit).await;
    }
    let _ = KNOWN.set(found);
    Ok(())
}

/// What both views are drawn from.
struct Desk {
    now: DateTime<Utc>,
    cursor: DateTime<Utc>,
    /// In the order of the settings.
    ids: Vec<String>,
    /// The user pinned the base; otherwise it is the place of this computer.
    pinned: bool,
    base: String,
    zone: Tz,
    /// A listed city in the zone of this computer, or that zone.
    local: String,
    whole_day: bool,
}

fn local_id(ids: &[String], system: Tz) -> String {
    ids.iter().find(|id| zones::zone(id).is_some_and(|zone| zones::same(zone, system))).cloned().unwrap_or_else(|| system.name().to_owned())
}

impl Desk {
    fn of(screen: &Value, now: DateTime<Utc>) -> Self {
        let cursor = screen["cursor"].as_i64().and_then(DateTime::from_timestamp_millis).unwrap_or(now);
        let (mut ids, base) = zones::kept(screen);
        let system: Tz = text(screen, "system").parse().unwrap_or(Tz::UTC);
        let local = local_id(&ids, system);
        zones::sort(cities(), &mut ids, cursor, text(screen, "order"));
        let pinned = base.is_some();
        let base = base.unwrap_or_else(|| local.clone());
        let zone = zones::zone(&base).unwrap_or(system);
        Self { now, cursor, ids, pinned, base, zone, local, whole_day: screen["wholeDay"] == true }
    }

    /// The rows of the timeline: the base, then the others, with the own place if that is asked for.
    fn rows(&self, screen: &Value) -> Vec<String> {
        let mut ids = self.ids.clone();
        let elsewhere = zones::zone(&self.local).is_some_and(|local| !zones::same(local, self.zone));
        if screen["showLocal"] == true && self.pinned && elsewhere && !ids.contains(&self.local) {
            ids.insert(0, self.local.clone());
            zones::sort(cities(), &mut ids, self.cursor, text(screen, "order"));
        }
        ids.retain(|id| *id != self.base);
        ids.insert(0, self.base.clone());
        ids
    }

    fn row(&self, id: &str) -> Option<timeline::Row> {
        let zone = zones::zone(id)?;
        let noon = self.cursor.with_timezone(&zone).date_naive().and_hms_opt(12, 0, 0)?.and_local_timezone(zone).earliest()?;
        let place = zones::city(cities(), id).filter(|city| city.lat != 0.0 && city.lng != 0.0);
        let sun = place.and_then(|city| zones::sun(city.lat, city.lng, noon.with_timezone(&Utc)));
        let shown = |at: DateTime<Utc>| zones::clock(&at.with_timezone(&zone), self.whole_day);
        Some(timeline::Row { name: zones::name(cities(), id), zone, base: id == self.base, local: id == self.local, sun: sun.map(|(rise, set)| (shown(rise), shown(set))) })
    }

    fn picture(&self, screen: &Value) -> String {
        let rows = self.rows(screen).iter().filter_map(|id| self.row(id)).collect();
        let svg = Timeline { rows, zone: self.zone, now: self.now, cursor: self.cursor, whole_day: self.whole_day }.svg();
        format!("![Timeline]({})", kit::data_uri("image/svg+xml", svg.as_bytes()))
    }
}

fn step(payload: &Value, name: &str, usual: i64) -> i64 {
    kit::pref(payload, name).parse().ok().filter(|minutes| (1..=1440).contains(minutes)).unwrap_or(usual)
}

/// Changes the kept cities and base and shows them.
async fn edit(ctx: &ExtensionContext, screen: &mut Value, change: impl FnOnce(&mut Vec<String>, &mut Option<String>) + Send + 'static) -> Result<After, Fault> {
    let apply = move |store: &mut Value| {
        let (mut ids, mut base) = zones::kept(store);
        change(&mut ids, &mut base);
        *store = json!({"ids": ids, "base": base});
        Ok(())
    };
    let kept = sdk::update_store(ctx, STORE, apply).await?;
    screen["ids"] = kept["ids"].clone();
    screen["base"] = kept["base"].clone();
    Ok(After::Redraw)
}

struct Clocks;

impl App for Clocks {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "timeline"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (ids, base) = zones::kept(&sdk::read_store(ctx, STORE).await?);
        screen["ids"] = json!(ids);
        screen["base"] = json!(base);
        screen["order"] = json!(kit::pref(payload, "cityOrder"));
        screen["showLocal"] = json!(payload["preferences"]["showLocalTimezone"] != false);
        screen["wholeDay"] = json!(match kit::pref(payload, "timeFormat").as_str() {
            "12-hour" => false,
            "24-hour" => true,
            _ => zones::whole_day(),
        });
        screen["steps"] = json!([step(payload, "defaultScrubMinutes", 60), step(payload, "optionScrubMinutes", 30)]);
        screen["system"] = json!(zones::system().name());
        // The clocks work without the list; only the search and the sun need it.
        screen["missing"] = load_cities(ctx).await.err().map_or(Value::Null, |fault| json!(fault.message));
        Ok(())
    }

    fn tick(&self, _: &Value, _: &Value) -> bool {
        true
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let desk = Desk::of(screen, minute());
        if screen["kind"] == "list" { list(&desk, screen, view) } else { picture(&desk, screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let desk = Desk::of(screen, minute());
        let id = text(&data, "id").to_owned();
        match verb {
            "show" => {
                screen["kind"] = data["kind"].clone();
                screen["local"] = json!(data["kind"] == "list");
                screen["query"] = Value::Null;
            }
            "now" => screen["cursor"] = Value::Null,
            "shift" | "snap" => {
                let minutes = data["minutes"].as_i64().unwrap_or(0);
                let to = if verb == "shift" { desk.cursor.checked_add_signed(Duration::minutes(minutes)) } else { Some(zones::snap(desk.cursor.with_timezone(&desk.zone), minutes.abs(), minutes > 0).with_timezone(&Utc)) };
                screen["cursor"] = to.map_or(Value::Null, |at| json!(at.timestamp_millis()));
            }
            "system" => return edit(ctx, screen, |_, base| *base = None).await,
            "base" => {
                screen["query"] = Value::Null;
                let pin = move |ids: &mut Vec<String>, base: &mut Option<String>| {
                    if !ids.contains(&id) {
                        ids.push(id.clone());
                    }
                    *base = Some(id);
                };
                return edit(ctx, screen, pin).await;
            }
            "remove" => {
                let drop = move |ids: &mut Vec<String>, base: &mut Option<String>| {
                    ids.retain(|known| *known != id);
                    base.take_if(|base| *base == id);
                };
                return edit(ctx, screen, drop).await;
            }
            "move" => {
                let (down, base) = (data["down"] == true, desk.base);
                return edit(ctx, screen, move |ids, _| shift(ids, &id, &base, down)).await;
            }
            _ => return Err(Fault::unknown()),
        }
        Ok(After::Redraw)
    }
}

/// Moves a city by one place. The base has a place of its own and is passed over.
fn shift(ids: &mut Vec<String>, id: &str, base: &str, down: bool) {
    let Some(from) = ids.iter().position(|known| known == id) else { return };
    let other = |known: &(usize, &String)| known.1 != base;
    let to = if down { ids.iter().enumerate().skip(from + 1).find(other) } else { ids.iter().enumerate().take(from).rfind(other) };
    if let Some((to, _)) = to {
        let moved = ids.remove(from);
        ids.insert(to, moved);
    }
}

fn keyed(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

/// The app keeps the arrow keys for itself, so B and F go back and forward.
fn steps(screen: &Value, view: &mut View) -> Vec<String> {
    let (large, small) = (screen["steps"][0].as_i64().unwrap_or(60), screen["steps"][1].as_i64().unwrap_or(30));
    let both = [(large, "cmd"), (small, "opt")];
    let both = if large == small { &both[..1] } else { &both[..] };
    let mut ids = vec![];
    for snap in [false, true] {
        for (minutes, modifier) in both {
            for (sign, key) in [(-1, "b"), (1, "f")] {
                let named = if *minutes == 60 { "1 Hour".to_owned() } else { format!("{minutes} Minutes") };
                let title = match (snap, sign) {
                    (false, 1) => format!("+{named}"),
                    (false, _) => format!("-{named}"),
                    (true, sign) => format!("Snap to {} {}", if sign > 0 { "Next" } else { "Previous" }, named.trim_start_matches("1 ")),
                };
                ids.push(view.action(&title, if snap { "snap" } else { "shift" }, json!({"minutes": sign * minutes})));
                if snap { keyed(view, &[modifier, "shift"], key) } else { keyed(view, &[modifier], key) }
            }
        }
    }
    ids
}

/// The actions that both views end with.
fn common(desk: &Desk, screen: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![view.action("Reset to Now", "now", Value::Null)];
    kit::key(view, "r");
    ids.extend(steps(screen, view));
    if desk.pinned {
        ids.push(view.action("Use System Timezone", "system", Value::Null));
        kit::key(view, "0");
    }
    let iso = desk.cursor.with_timezone(&desk.zone).to_rfc3339_opts(SecondsFormat::Millis, false);
    ids.push(kit::copy(view, "Copy Base ISO", &iso, "Copied the base time"));
    keyed(view, &["cmd", "shift"], "c");
    if !screen["missing"].is_null() {
        ids.push(view.action("Load the City List Again", "refresh", Value::Null));
    }
    ids
}

fn picture(desk: &Desk, screen: &Value, view: &mut View) -> Page {
    let mut actions = vec![view.action("Edit Timezones", "show", json!({"kind": "list"}))];
    kit::key(view, "e");
    actions.extend(common(desk, screen, view));
    let mut markdown = desk.picture(screen);
    if let Some(why) = screen["missing"].as_str() {
        markdown.push_str(&format!("\n\nSunrise and sunset are missing. {}", kit::prose(why)));
    }
    Page::new("In the Timezone", ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

fn color(hour: u32) -> &'static str {
    match zones::hours(hour) {
        Hours::Sleep => "raycast-blue",
        Hours::Work => "raycast-yellow",
        Hours::Between => "raycast-orange",
    }
}

fn list(desk: &Desk, screen: &Value, view: &mut View) -> Page {
    let query = text(screen, "query").trim();
    let back = view.action("Timeline View", "show", json!({"kind": "timeline"}));
    kit::key(view, "l");
    let sections = if query.is_empty() {
        let common = common(desk, screen, view);
        vec![ui::section("Base Time", vec![base_row(desk, view, &back, &common)]), ui::section("Cities", city_rows(desk, screen, view, &back, &common))]
    } else {
        let found: Vec<Value> = zones::search(cities(), query, 10)
            .into_iter()
            .filter(|(id, _)| !desk.ids.contains(id))
            .map(|(id, label)| {
                let actions = vec![view.action("Set as Base", "base", json!({"id": id})), back.clone()];
                Row { id: &id, title: &label, subtitle: &id, icon: kit::glyph("🌐"), actions, ..Row::default() }.build()
            })
            .collect();
        if found.is_empty() { vec![] } else { vec![ui::section("Search Results", found)] }
    };
    let mut actions = vec![back];
    let message = match screen["missing"].as_str() {
        Some(why) => {
            actions.insert(0, view.action("Load the City List Again", "refresh", Value::Null));
            format!("The city list is not loaded. {why}")
        }
        None => format!("No other city fits \"{query}\"."),
    };
    let rows = kit::rows_or(sections, "No Results", &message, &actions);
    Page::new("In the Timezone", kit::list(rows, kit::searched("Search cities to add", screen, false)))
}

fn base_row(desk: &Desk, view: &mut View, back: &str, common: &[String]) -> Value {
    let at = desk.cursor.with_timezone(&desk.zone);
    let mut actions = vec![back.to_owned()];
    if !desk.pinned && desk.ids.contains(&desk.local) {
        actions.push(remove(view, &desk.local));
    }
    actions.extend_from_slice(common);
    let title = format!("{}  {}", zones::clock(&at, desk.whole_day), zones::name(cities(), &desk.base));
    let subtitle = format!("{}{}", zones::gmt(zones::offset(&at)), if desk.pinned { "" } else { " • System timezone" });
    let icon = json!({"source": "●", "tintColor": color(at.hour())});
    Row { id: "base", title: &title, subtitle: &subtitle, icon, accessories: vec![kit::note(at.format("%a, %b %-d").to_string())], actions }.build()
}

fn remove(view: &mut View, id: &str) -> String {
    let action = kit::danger(view, "Remove City", "remove", json!({"id": id}));
    kit::key(view, "backspace");
    action
}

fn city_rows(desk: &Desk, screen: &Value, view: &mut View, back: &str, common: &[String]) -> Vec<Value> {
    let here = zones::offset(&desk.cursor.with_timezone(&desk.zone));
    let mut rows = vec![];
    for id in desk.ids.iter().filter(|id| **id != desk.base) {
        let Some(zone) = zones::zone(id) else { continue };
        let at = desk.cursor.with_timezone(&zone);
        let mut actions = vec![view.action("Set as Base", "base", json!({"id": id})), remove(view, id), back.to_owned()];
        if screen["order"] == "custom" {
            for (title, key, down) in [("Move Up", "u", false), ("Move Down", "d", true)] {
                actions.push(view.action(title, "move", json!({"id": id, "down": down})));
                keyed(view, &["cmd", "shift"], key);
            }
        }
        actions.extend_from_slice(common);
        let title = format!("{}  {}", zones::clock(&at, desk.whole_day), zones::name(cities(), id));
        let accessories = vec![kit::note(zones::delta(zones::offset(&at) - here, true)), kit::note(at.format("%a, %b %-d").to_string())];
        rows.push(Row { id, title: &title, subtitle: &zones::gmt(zones::offset(&at)), icon: json!({"source": "○", "tintColor": color(at.hour())}), accessories, actions }.build());
    }
    if rows.is_empty() {
        rows.push(Row { id: "none", title: "No cities yet", subtitle: "Search for a city to add it", icon: kit::glyph("＋"), actions: vec![back.to_owned()], ..Row::default() }.build());
    }
    rows
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let now = minute().timestamp();
    // The app asks every few seconds, and the clocks change once a minute.
    if op == "extension:refresh-session" && state["minute"] == now {
        return Ok(sdk::unchanged());
    }
    let reply = kit::serve(&Clocks, ctx, command, op, payload, state).await?;
    if reply["root"].is_object() && state.is_object() {
        state["minute"] = json!(now);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(more: Value) -> Value {
        let mut screen = json!({"ids": ["Asia/Tokyo|Tokyo", "Europe/London|London", "America/New_York|New York"], "order": "offset-asc", "system": "Asia/Almaty", "showLocal": true, "wholeDay": true, "cursor": 1_798_110_000_000_i64});
        for (name, value) in more.as_object().unwrap() {
            screen[name.as_str()] = value.clone();
        }
        screen
    }

    fn rows(more: Value) -> Vec<String> {
        let screen = screen(more);
        Desk::of(&screen, "2026-12-24T11:00:00Z".parse().unwrap()).rows(&screen)
    }

    #[test]
    fn the_base_comes_first_and_the_own_place_only_when_needed() {
        assert_eq!(rows(json!({})), ["Asia/Almaty", "America/New_York|New York", "Europe/London|London", "Asia/Tokyo|Tokyo"]);
        assert_eq!(rows(json!({"base": "Europe/London|London"})), ["Europe/London|London", "America/New_York|New York", "Asia/Almaty", "Asia/Tokyo|Tokyo"]);
        assert_eq!(rows(json!({"base": "Europe/London|London", "showLocal": false})), ["Europe/London|London", "America/New_York|New York", "Asia/Tokyo|Tokyo"]);
        assert_eq!(rows(json!({"base": "Europe/London|London", "order": "custom"})), ["Europe/London|London", "Asia/Almaty", "Asia/Tokyo|Tokyo", "America/New_York|New York"]);
        // A listed city stands for the own place.
        assert_eq!(rows(json!({"system": "Asia/Tokyo"})), ["Asia/Tokyo|Tokyo", "America/New_York|New York", "Europe/London|London"]);
    }

    #[test]
    fn moving_passes_over_the_base() {
        let moved = |id: &str, down: bool| {
            let mut ids = ["a", "b", "c", "d"].map(str::to_owned).to_vec();
            shift(&mut ids, id, "b", down);
            ids.concat()
        };
        assert_eq!([moved("a", true), moved("c", false), moved("a", false), moved("d", true), moved("c", true), moved("x", true)], ["bcad", "cabd", "abcd", "abcd", "abdc", "abcd"]);
    }

    #[test]
    fn the_steps_are_named_like_their_settings() {
        let mut view = View::default();
        assert_eq!(steps(&json!({"steps": [60, 15]}), &mut view).len(), 8);
        let titles: Vec<&str> = view.actions.iter().map(|action| text(action, "title")).collect();
        assert_eq!(titles, ["-1 Hour", "+1 Hour", "-15 Minutes", "+15 Minutes", "Snap to Previous Hour", "Snap to Next Hour", "Snap to Previous 15 Minutes", "Snap to Next 15 Minutes"]);
        assert_eq!(steps(&json!({"steps": [30, 30]}), &mut View::default()).len(), 4);
    }
}
