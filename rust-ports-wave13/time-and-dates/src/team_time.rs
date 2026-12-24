//! Team Time: saved cities, grouped by the time they share right now.
use crate::{
    clock::{self, Now},
    kit,
    tray::{Menu, MAX_ROWS},
};
use chrono::NaiveDateTime;
use chrono_tz::{Tz, TZ_VARIANTS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const STORE: &str = "team-time";
const KEY: &str = "cities";
const PLACES: &str = "places";
const ZONES_URL: &str = "https://data.iana.org/time-zones/tzdb/zone.tab";
const COUNTRIES_URL: &str = "https://data.iana.org/time-zones/tzdb/iso3166.tab";
const SEARCH_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";
const PLACES_AGE: i64 = 60 * 24 * 60 * 60;
const MAX_CITIES: usize = 100;
const MAX_AVAILABLE: usize = 100;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct City {
    #[serde(default)]
    id: String,
    city: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    iso_code: String,
    time_zone: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    state: String,
    /// Fields this version does not know are kept.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl City {
    fn zone(&self) -> Option<Tz> {
        self.time_zone.parse().ok()
    }

    fn place(&self) -> String {
        let parts = [self.city.as_str(), &self.state, &self.country];
        parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
    }

    fn matches(&self, query: &str) -> bool {
        format!("{} {}", self.place(), self.time_zone.replace('_', " ")).to_lowercase().contains(query)
    }

    fn same_as(&self, other: &Self) -> bool {
        self.city == other.city && self.time_zone == other.time_zone
    }
}

/// Cities that show the same date and time at this moment.
struct Group {
    time: String,
    /// The zones in the group. It names the group in saved labels, so it must not depend on
    /// the time or on how many cities a zone has.
    signature: String,
    cities: Vec<String>,
    flags: String,
}

fn unique(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    values.filter(|value| !value.is_empty() && seen.insert(value.clone())).collect()
}

fn groups(cities: &[City], now: Now, twelve_hours: bool) -> Vec<Group> {
    // Offsets are whole minutes today, so equal local times mean equal minutes.
    let mut groups: Vec<(NaiveDateTime, Tz, Vec<&City>)> = vec![];
    for city in cities {
        let Some(zone) = city.zone() else { continue };
        let time = now.utc.with_timezone(&zone).naive_local();
        match groups.iter_mut().find(|group| group.0 == time) {
            Some(group) => group.2.push(city),
            None => groups.push((time, zone, vec![city])),
        }
    }
    groups
        .into_iter()
        .map(|(_, zone, cities)| {
            let zones: BTreeSet<&str> = cities.iter().map(|city| city.time_zone.as_str()).collect();
            Group {
                time: clock::show_with_day(now.utc.with_timezone(&zone), now.today(), twelve_hours),
                signature: json!(zones).to_string(),
                cities: unique(cities.iter().map(|city| city.city.clone())),
                flags: unique(cities.iter().map(|city| kit::flag(&city.iso_code))).join(" "),
            }
        })
        .collect()
}

fn label(group: &Group, labels: &Value) -> String {
    let name = labels[&group.signature].as_str().unwrap_or(&group.flags);
    format!("{name} {}", group.time).trim().to_owned()
}

fn twelve_hours(preferences: &Value) -> bool {
    ui::text(preferences, "timeFormat") != "24h"
}

fn zone_city(zone: Tz) -> City {
    let name = zone.name().rsplit('/').next().unwrap_or_default().replace('_', " ");
    City { city: name, time_zone: zone.name().into(), ..City::default() }
}

/// The IANA lists: "code, coordinates, zone, comment" and "code, country".
fn parse_places(zones: &str, countries: &str) -> Vec<City> {
    let names: BTreeMap<&str, &str> = countries
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let mut cities: Vec<City> = zones
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut columns = line.split('\t');
            let code = columns.next()?;
            let zone: Tz = columns.nth(1)?.trim().parse().ok()?;
            let country = names.get(code).copied().unwrap_or_default().trim();
            Some(City { iso_code: code.into(), country: country.into(), ..zone_city(zone) })
        })
        .collect();
    cities.sort_by_key(City::place);
    cities
}

/// Without the IANA lists: the zone names this program knows, which have no countries.
fn offline_places() -> Vec<City> {
    const AREAS: [&str; 8] =
        ["Africa/", "America/", "Antarctica/", "Asia/", "Atlantic/", "Australia/", "Europe/", "Pacific/"];
    let mut cities: Vec<City> = TZ_VARIANTS
        .iter()
        .filter(|zone| AREAS.iter().any(|area| zone.name().starts_with(area)))
        .map(|zone| zone_city(*zone))
        .collect();
    cities.sort_by_key(City::place);
    cities
}

async fn download(url: &str) -> Result<String, String> {
    Ok(web::Request::get(url).timeout(8).send().await?.success()?.text())
}

async fn places(ctx: &ExtensionContext, now: Now) -> Vec<City> {
    let saved = sdk::read_store(ctx, PLACES).await.unwrap_or_default();
    let list: Vec<City> = serde_json::from_value(saved["list"].clone()).unwrap_or_default();
    let age = now.utc.timestamp() - saved["fetchedAt"].as_i64().unwrap_or(0);
    if !list.is_empty() && (0..PLACES_AGE).contains(&age) {
        return list;
    }
    let fresh = match tokio::join!(download(ZONES_URL), download(COUNTRIES_URL)) {
        (Ok(zones), Ok(countries)) => parse_places(&zones, &countries),
        _ => vec![],
    };
    if fresh.is_empty() {
        return if list.is_empty() { offline_places() } else { list };
    }
    let entry = json!({"list": fresh, "fetchedAt": now.utc.timestamp()});
    // Only a copy of public data: if it cannot be saved it is fetched again.
    let _ = sdk::update_store(ctx, PLACES, move |store| {
        *store = entry;
        Ok(())
    })
    .await;
    fresh
}

fn parse_search(data: &Value) -> Vec<City> {
    let results = data["results"].as_array().map(Vec::as_slice).unwrap_or_default();
    let line = |row: &Value, key: &str| ui::clean_line(ui::text(row, key), 200);
    results
        .iter()
        // Places where people live; the service also knows countries, rivers and airports.
        .filter(|row| ui::text(row, "feature_code").starts_with("PPL"))
        .filter_map(|row| {
            let zone: Tz = ui::text(row, "timezone").parse().ok()?;
            let city = line(row, "name");
            (!city.is_empty()).then(|| City {
                city,
                state: line(row, "admin1"),
                country: line(row, "country"),
                iso_code: line(row, "country_code"),
                time_zone: zone.name().into(),
                ..City::default()
            })
        })
        .collect()
}

/// Looks for cities outside the zone list. The result stays in the session for redrawing.
async fn search(state: &mut Value) {
    let query = ui::text(state, "query").trim().to_owned();
    state["found"] = Value::Null;
    state["searchError"] = Value::Null;
    if query.chars().count() < 2 {
        return;
    }
    let url = format!("{SEARCH_URL}?name={}&count=50&language=en&format=json", sdk::encode_component(&query));
    match web::Request::get(url).json().await {
        Ok(data) => state["found"] = json!(parse_search(&data)),
        Err(error) => state["searchError"] = json!(error),
    }
}

fn city_row(id: &str, city: &City, now: Now, twelve_hours: bool, actions: Vec<String>) -> Value {
    let time = city.zone().map_or("unknown time zone".into(), |zone| {
        clock::show_with_day(now.utc.with_timezone(&zone), now.today(), twelve_hours)
    });
    let zone = city.time_zone.replace('_', " ");
    let mut item = ui::list_item(id, &city.place(), &time, Some(&zone), actions);
    let flag = kit::flag(&city.iso_code);
    item["props"]["icon"] = json!(if flag.is_empty() { "Globe" } else { &flag });
    item
}

async fn manage(ctx: &ExtensionContext, preferences: &Value, state: &mut Value) -> Value {
    let saved = match kit::load::<City>(ctx, STORE, KEY).await {
        Ok(saved) => saved,
        Err(error) => return kit::problem(View::default(), state, "Your cities could not be loaded", &error, false),
    };
    let (now, twelve_hours) = (Now::read(), twelve_hours(preferences));
    let query = ui::text(state, "query").trim().to_lowercase();
    let choice = state["view"].as_str().unwrap_or("all").to_owned();
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut sections = vec![];
    if choice != "available" {
        let last = saved.len().saturating_sub(1);
        let mut rows = vec![];
        for (index, city) in saved.iter().enumerate().filter(|(_, city)| city.matches(&query)) {
            let id = city.id.as_str();
            let mut actions = vec![view.action("Remove City", "remove", id)];
            if index > 0 {
                actions.push(view.action("Move Up", "up", id));
            }
            if index < last {
                actions.push(view.action("Move Down", "down", id));
            }
            actions.push(refresh.clone());
            rows.push(city_row(id, city, now, twelve_hours, actions));
        }
        if !rows.is_empty() {
            sections.push(ui::section("My Team's Times", rows));
        }
    }
    if choice != "saved" {
        let mut available: Vec<City> = serde_json::from_value(state["found"].clone()).unwrap_or_default();
        for place in places(ctx, now).await {
            if place.matches(&query) && !available.iter().any(|city| city.same_as(&place)) {
                available.push(place);
            }
        }
        let mut rows = vec![];
        for (index, city) in available.iter().take(MAX_AVAILABLE).enumerate() {
            let add = view.action(&format!("Add {}", city.city), "add", json!(city));
            let id = format!("available-{index}");
            rows.push(city_row(&id, city, now, twelve_hours, vec![add, refresh.clone()]));
        }
        if !rows.is_empty() {
            let more = available.len() > MAX_AVAILABLE;
            let title = if more { "Available Cities (type to see others)" } else { "Available Cities" };
            sections.push(ui::section(title, rows));
        }
        if let Some(error) = state["searchError"].as_str() {
            let title = "Searching for more cities failed";
            let row = ui::list_item("search-error", title, error, None, vec![refresh.clone()]);
            sections.push(ui::section("Search", vec![row]));
        }
    }
    if sections.is_empty() {
        let text = if choice == "saved" { "Choose Show All to add a city." } else { "Try another spelling." };
        sections.push(ui::empty("List.EmptyView", "No cities found", text, std::slice::from_ref(&refresh)));
    }
    let options = [("all", "Show All"), ("saved", "Saved Cities"), ("available", "Available Cities")];
    let dropdown = view.dropdown("Cities to show", &choice, "view", options.into_iter());
    let root = json!({
        "searchBarPlaceholder": "Search by city, state or country",
        "__hasServerSearch": true,
        "filtering": false,
        "searchBarAccessory": dropdown,
        "actionIds": [refresh],
    });
    state["minute"] = json!(now.minute());
    view.finish(state, "Manage Time Zones", ui::node("List", root, sections))
}

async fn edit<F>(ctx: &ExtensionContext, change: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<City>) -> Result<(), String> + Send + 'static,
{
    kit::edit(ctx, STORE, KEY, change).await
}

async fn manage_action(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (mut text, mut good) = ("", true);
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "add" => {
            let mut city: City = serde_json::from_value(data).map_err(|_| "That city can no longer be added")?;
            city.id = kit::new_id();
            let saved = kit::load::<City>(ctx, STORE, KEY).await?;
            if saved.iter().any(|old| old.same_as(&city)) {
                (text, good) = ("That city is already in your list", false);
            } else {
                edit(ctx, move |list| {
                    if list.len() >= MAX_CITIES {
                        return Err(format!("The list can hold {MAX_CITIES} cities"));
                    }
                    list.push(city);
                    Ok(())
                })
                .await?;
                text = "City added";
            }
        }
        "remove" => {
            let saved = kit::load::<City>(ctx, STORE, KEY).await?;
            if let Some(city) = saved.iter().find(|city| city.id == id) {
                let question = format!("Remove {}?", city.place());
                if !kit::confirm(ctx, &question, "You can add it again later.", "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                edit(ctx, move |list| {
                    list.retain(|city| city.id != id);
                    Ok(())
                })
                .await?;
                text = "City removed";
            }
        }
        "up" | "down" => {
            edit(ctx, move |list| {
                let index = list.iter().position(|city| city.id == id);
                kit::shift(list, index, verb == "up");
                Ok(())
            })
            .await?;
        }
        "view" => state["view"] = payload["formValues"]["value"].clone(),
        "refresh" => search(state).await,
        _ => {}
    }
    Ok(kit::notice(manage(ctx, &payload["preferences"], state).await, text, good))
}

async fn saved(ctx: &ExtensionContext) -> Result<(Vec<City>, Value), String> {
    let cities = kit::load::<City>(ctx, STORE, KEY).await?;
    Ok((cities, kit::store(ctx, STORE).await?))
}

async fn labels_form(ctx: &ExtensionContext, preferences: &Value, state: &mut Value) -> Value {
    let (cities, store) = match saved(ctx).await {
        Ok(saved) => saved,
        Err(error) => return kit::problem(View::default(), state, "Your cities could not be loaded", &error, false),
    };
    let groups = groups(&cities, Now::read(), twelve_hours(preferences));
    let mut view = View::default();
    if groups.is_empty() {
        let open = view.action("Manage Time Zones", "manage", Value::Null);
        let text = "Press Enter to open Manage Time Zones and add some.";
        let empty = ui::empty("List.EmptyView", "No cities yet", text, std::slice::from_ref(&open));
        return view.finish(state, "Edit Label", ui::node("List", json!({"actionIds": [open]}), vec![empty]));
    }
    let mut fields = vec![];
    // The groups are kept with the button: they can change while the form is open.
    let mut shown = vec![];
    for (index, group) in groups.iter().enumerate() {
        let title = ui::clean_line(&format!("{} {}", group.time, group.cities.join(" / ")), 200);
        let text = store["labels"][&group.signature].as_str().unwrap_or(&group.flags);
        fields.push(kit::field("Form.TextField", &format!("label-{index}"), &title, text, "Flag or short name"));
        shown.push([group.signature.as_str(), group.flags.as_str()]);
    }
    let actions =
        [view.submit("Save Labels", "save", json!(shown)), view.action("Reset to Default", "reset", Value::Null)];
    view.finish(state, "Edit Label", ui::node("Form", json!({"actionIds": actions}), fields))
}

async fn edit_labels<F>(ctx: &ExtensionContext, change: F) -> Result<(), String>
where
    F: FnOnce(&mut Map<String, Value>) + Send + 'static,
{
    kit::store(ctx, STORE).await?;
    sdk::update_store(ctx, STORE, move |store| {
        if store["labels"].is_null() {
            store["labels"] = json!({});
        }
        change(store["labels"].as_object_mut().ok_or("The saved labels could not be read")?);
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn labels_action(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    match verb.as_str() {
        "manage" => {
            ctx.host("host.window.launchCommand", json!({"commandName": "manageTimeZones"})).await?;
            return Ok(sdk::unchanged());
        }
        "save" => {
            let shown: Vec<[String; 2]> = serde_json::from_value(data).map_err(|_| "Open this form again")?;
            let typed: Vec<_> = (0..shown.len()).map(|i| kit::typed(payload, &format!("label-{i}"))).collect();
            edit_labels(ctx, move |labels| {
                for ([signature, flags], text) in shown.into_iter().zip(typed) {
                    if text == flags {
                        labels.remove(&signature);
                    } else {
                        labels.insert(signature, json!(ui::clean_line(&text, 80)));
                    }
                }
            })
            .await?;
            let view = labels_form(ctx, &payload["preferences"], state).await;
            return Ok(kit::notice(view, "Labels saved", true));
        }
        "reset" => {
            if !kit::confirm(ctx, "Reset all labels?", "Your own labels are replaced by flags.", "Reset").await? {
                return Ok(sdk::unchanged());
            }
            edit_labels(ctx, |labels| labels.clear()).await?;
            // A form would keep what was typed into it, so another screen comes in between.
            let mut view = View::default();
            let again = view.action("Edit Labels", "edit", Value::Null);
            let root = json!({"markdown": "# Labels reset\n\nEvery group shows its flags again.", "actionIds": [again]});
            return Ok(view.finish(state, "Edit Label", ui::node("Detail", root, vec![])));
        }
        _ => {}
    }
    Ok(labels_form(ctx, &payload["preferences"], state).await)
}

async fn overview(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let (cities, store) = saved(ctx).await?;
    let groups = groups(&cities, Now::read(), twelve_hours(preferences));
    if groups.is_empty() {
        return Ok(sdk::no_view("No cities yet. Add some with Manage Time Zones."));
    }
    let parts: Vec<String> = groups.iter().map(|group| label(group, &store["labels"])).collect();
    Ok(sdk::no_view(&parts.join("   ")))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    match (command, op) {
        ("teamTimeOverview", "extension:run-command") => overview(ctx, preferences).await,
        ("editTimeZoneLabel", "extension:run-command") => Ok(labels_form(ctx, preferences, state).await),
        ("editTimeZoneLabel", "extension:invoke-action") => labels_action(ctx, payload, state).await,
        ("manageTimeZones", "extension:run-command") => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
            search(state).await;
            Ok(manage(ctx, preferences, state).await)
        }
        ("manageTimeZones", "extension:invoke-action") => manage_action(ctx, payload, state).await,
        ("manageTimeZones", "extension:search-text-changed") => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
            // A newer key press cancels this wait, so only the last text is looked up.
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            search(state).await;
            Ok(manage(ctx, preferences, state).await)
        }
        ("manageTimeZones", "extension:refresh-session") if state["minute"] != Now::read().minute() => {
            Ok(manage(ctx, preferences, state).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn set_primary(ctx: &ExtensionContext, signature: &str) -> Result<(), String> {
    let signature = json!(signature);
    kit::store(ctx, STORE).await?;
    sdk::update_store(ctx, STORE, move |store| {
        store["primary"] = signature;
        Ok(())
    })
    .await
    .map(|_| ())
}

fn title_count(preferences: &Value) -> usize {
    ui::text(preferences, "menuBarTitleGroupCount").trim().parse::<usize>().unwrap_or(1).clamp(1, 20)
}

/// The groups named in the menu-bar title: the chosen one first, then those after it.
fn in_title(groups: &[Group], primary: &str, count: usize) -> Vec<usize> {
    let start = groups.iter().position(|group| group.signature == primary).unwrap_or(0);
    (0..groups.len().min(count)).map(|step| (start + step) % groups.len()).collect()
}

pub async fn menu(ctx: &ExtensionContext, preferences: &Value) -> Menu {
    let mut menu = Menu::new("Team Time");
    match saved(ctx).await {
        Err(_) => menu.label("Your cities could not be loaded"),
        Ok((cities, store)) => {
            let groups = groups(&cities, Now::read(), twelve_hours(preferences));
            let chosen = in_title(&groups, ui::text(&store, "primary"), title_count(preferences));
            let texts: Vec<String> = groups.iter().map(|group| label(group, &store["labels"])).collect();
            menu.title = chosen.iter().map(|index| texts[*index].as_str()).collect::<Vec<_>>().join("  ");
            if groups.is_empty() {
                menu.label("No cities yet");
            } else {
                // Windows shows no text next to a tray icon, so the tooltip repeats it.
                menu.tooltip = format!("Team Time  {}", menu.title);
            }
            for (index, group) in groups.iter().take(MAX_ROWS).enumerate() {
                let text = format!("{}   {}", texts[index], group.cities.join(", "));
                menu.checked(&text, json!({"primary": group.signature}), chosen.contains(&index));
            }
        }
    }
    menu.separator();
    menu.command("Manage Time Zones", "manageTimeZones");
    menu.command("Edit Label", "editTimeZoneLabel");
    menu.settings();
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    fn city(name: &str, code: &str, zone: &str) -> City {
        City { id: name.into(), city: name.into(), iso_code: code.into(), time_zone: zone.into(), ..City::default() }
    }

    fn summary(team: &[City], at: Now, twelve_hours: bool) -> String {
        let parts: Vec<String> =
            groups(team, at, twelve_hours).iter().map(|g| format!("{} {}", g.time, g.cities.join("+"))).collect();
        parts.join(", ")
    }

    #[test]
    fn groups_split_and_join_with_daylight_saving() {
        let team = [city("London", "GB", "Europe/London"), city("Accra", "GH", "Africa/Accra")];
        let at = |utc| summary(&team, now(utc, "UTC"), false);
        assert_eq!(at("2026-03-29T00:59:00Z"), "00:59 London+Accra");
        assert_eq!(at("2026-03-29T01:00:00Z"), "02:00 London, 01:00 Accra");
        assert_eq!(at("2026-10-25T00:59:00Z"), "01:59 London, 00:59 Accra");
        assert_eq!(at("2026-10-25T01:00:00Z"), "01:00 London+Accra");
    }

    #[test]
    fn half_hour_zones_and_formats() {
        let team = [city("Mumbai", "IN", "Asia/Kolkata"), city("Kathmandu", "NP", "Asia/Kathmandu")];
        let at = now("2026-06-01T07:00:00Z", "UTC");
        assert_eq!(summary(&team, at, true), "12:30 PM Mumbai, 12:45 PM Kathmandu");
        assert_eq!(summary(&team, now("2026-06-01T18:30:00Z", "UTC"), true), "12:00 AM Tue Mumbai, 12:15 AM Tue Kathmandu");
    }

    #[test]
    fn the_same_clock_time_on_another_day_is_another_group() {
        let team = [city("Honolulu", "US", "Pacific/Honolulu"), city("Kiritimati", "KI", "Pacific/Kiritimati")];
        let at = now("2026-12-31T22:30:00Z", "Pacific/Honolulu");
        assert_eq!(summary(&team, at, false), "12:30 Honolulu, 12:30 Fri Kiritimati");
    }

    #[test]
    fn labels_survive_another_city_in_the_same_zone() {
        let mut team = vec![city("Berlin", "DE", "Europe/Berlin")];
        let at = now("2026-01-01T12:00:00Z", "UTC");
        let before = groups(&team, at, false).remove(0);
        team.push(city("Hamburg", "DE", "Europe/Berlin"));
        let after = groups(&team, at, false).remove(0);
        assert_eq!(before.signature, after.signature);
        assert_eq!(label(&after, &json!({})), "\u{1F1E9}\u{1F1EA} 13:00");
        assert_eq!(label(&after, &json!({before.signature.clone(): "HQ"})), "HQ 13:00");
        assert_eq!(label(&after, &json!({before.signature: ""})), "13:00");
    }

    #[test]
    fn the_title_starts_at_the_chosen_group_and_wraps() {
        let team = [city("A", "", "Asia/Tokyo"), city("B", "", "Asia/Dubai"), city("C", "", "Europe/Paris")];
        let list = groups(&team, now("2026-01-01T00:00:00Z", "UTC"), false);
        assert_eq!(in_title(&list, &list[2].signature, 2), [2, 0]);
        assert_eq!(in_title(&list, "gone", 9), [0, 1, 2]);
        assert!(in_title(&[], "", 1).is_empty());
        for (text, count) in [("2", 2), ("0", 1), ("-4", 1), ("many", 1), ("", 1)] {
            assert_eq!(title_count(&json!({"menuBarTitleGroupCount": text})), count, "{text}");
        }
    }

    #[test]
    fn zone_table_and_search_results_are_read() {
        let zones = "# comment\nKZ\t+4315+07657\tAsia/Almaty\tmost of Kazakhstan\nXX\t+0\tMars/Base\nbroken";
        let list = parse_places(zones, "#c\nKZ\tKazakhstan\n");
        assert_eq!(list.iter().map(City::place).collect::<Vec<_>>(), ["Almaty, Kazakhstan"]);
        assert!(list[0].matches("kazakh") && list[0].matches("asia/alm") && !list[0].matches("uzbek"));
        let found = parse_search(&json!({"results": [
            {"name": "Алматы", "country": "Kazakhstan", "country_code": "KZ", "admin1": "Almaty",
             "timezone": "Asia/Almaty", "feature_code": "PPLA"},
            {"name": "Almaty River", "timezone": "Asia/Almaty", "feature_code": "STM"},
            {"name": "Nowhere", "feature_code": "PPL"},
            7,
        ]}));
        assert_eq!(found.iter().map(City::place).collect::<Vec<_>>(), ["Алматы, Almaty, Kazakhstan"]);
        assert!(parse_search(&json!({"generationtime_ms": 1})).is_empty());
        assert!(offline_places().len() > 300);
    }
}
