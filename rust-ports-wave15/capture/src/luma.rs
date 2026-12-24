//! Public events from Luma: by place, or by a search word. No account is needed.
use crate::shared::{self, ACTION, REFRESH, RUN, SEARCH};
use chrono_tz::Tz;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{safe_link, Request};

const API: &str = "https://api2.luma.com";
const SITE: &str = "https://luma.com";
const STORE: &str = "discover";
const AREAS: [(&str, &str); 5] = [
    ("apac", "Asia & Pacific"),
    ("europe", "Europe"),
    ("africa", "Africa"),
    ("na", "North America"),
    ("sa", "South America"),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            if command == "search-events" {
                *state = json!({"screen": "search", "query": "", "events": []});
                return Ok(draw(state));
            }
            let area = sdk::read_store(ctx, STORE).await.unwrap_or_default()["area"].take();
            *state = json!({"screen": "places", "area": area.as_str().unwrap_or("all")});
            load(state).await;
            Ok(draw(state))
        }
        // An open event does not change while it is read.
        REFRESH if state["open"].is_null() => {
            load(state).await;
            Ok(draw(state))
        }
        SEARCH => {
            let text = ui::bounded(ui::text(payload, "searchText").trim(), 300);
            match ui::text(state, "screen") {
                "search" => {
                    state["query"] = json!(text);
                    state["open"] = Value::Null;
                    if !text.is_empty() {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    load(state).await;
                }
                "events" => {
                    state["filter"] = json!(text);
                    state["open"] = Value::Null;
                }
                _ => return Ok(sdk::unchanged()),
            }
            Ok(draw(state))
        }
        ACTION => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(sdk::unchanged());
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "area" => {
            let area = shared::changed(payload).to_owned();
            state["area"] = json!(area);
            // Only remembers the choice for next time.
            let _ = sdk::update_store(ctx, STORE, move |saved| {
                saved["area"] = json!(area);
                Ok(())
            })
            .await;
        }
        "place" => {
            state["screen"] = json!("events");
            state["place"] = data;
            state["events"] = json!([]);
            state["filter"] = json!("");
            load(state).await;
        }
        "event" => state["open"] = data,
        "back" if !state["open"].is_null() => state["open"] = Value::Null,
        "back" => {
            state["screen"] = json!("places");
            state["error"] = Value::Null;
            if state["places"].is_null() {
                load(state).await;
            }
        }
        _ => load(state).await,
    }
    Ok(draw(state))
}

// ---------------------------------------------------------------- service

/// Reads what the current screen shows into the state, or the reason why that failed.
async fn load(state: &mut Value) {
    let result = match ui::text(state, "screen") {
        "places" => places().await.map(|found| ("places", found)),
        "events" => {
            let slug = ui::text(&state["place"], "slug").to_owned();
            events(format!("{API}/url?url={}", sdk::encode_component(&slug)), "/data/events").await
        }
        _ => {
            let query = ui::text(state, "query").to_owned();
            if query.is_empty() {
                Ok(("events", json!([])))
            } else {
                let path = format!("{API}/discover/get-paginated-events?query={}", sdk::encode_component(&query));
                events(path, "/entries").await
            }
        }
    };
    match result {
        Ok((name, found)) => {
            state[name] = found;
            state["error"] = Value::Null;
        }
        Err(reason) => state["error"] = json!(reason),
    }
}

const ODD_ANSWER: &str = "Luma sent an answer that could not be read. Try again later.";

async fn places() -> Result<Value, String> {
    let answer = shared::fetch(Request::get(format!("{API}/discover/bootstrap-page")), "Luma", &[]).await?;
    let found = answer["places"].as_array().ok_or(ODD_ANSWER)?;
    let slim = |entry: &Value| {
        let place = &entry["place"];
        let slug = ui::text(place, "slug");
        (!slug.is_empty()).then(|| {
            json!({
                "slug": slug,
                "name": ui::clean_line(ui::text(place, "name"), 200),
                "area": ui::text(place, "geo_continent"),
                "icon": https(ui::text(place, "icon_url")),
                "tint": ui::text(place, "tint_color"),
                "count": entry["event_count"].as_u64().or(place["event_count"].as_u64()).unwrap_or_default(),
            })
        })
    };
    Ok(found.iter().filter_map(slim).collect())
}

async fn events(address: String, path: &str) -> Result<(&'static str, Value), String> {
    let answer = shared::fetch(Request::get(address), "Luma", &[]).await?;
    let found = answer.pointer(path).and_then(Value::as_array).ok_or(ODD_ANSWER)?;
    Ok(("events", found.iter().filter_map(slim).collect()))
}

fn https(address: &str) -> String {
    safe_link(address).filter(|url| url.starts_with("https://")).unwrap_or_default()
}

/// Only what the list and the detail screen show.
fn slim(entry: &Value) -> Option<Value> {
    let event = &entry["event"];
    let (name, page) = (ui::clean_line(ui::text(event, "name"), 300), ui::text(event, "url"));
    if name.is_empty() || page.is_empty() {
        return None;
    }
    let calendar = &entry["calendar"];
    let organizer = match (ui::text(calendar, "slug"), ui::text(calendar, "api_id")) {
        ("", "") => String::new(),
        ("", id) => format!("{SITE}/calendar/{}", sdk::encode_component(id)),
        (slug, _) => format!("{SITE}/{}", sdk::encode_component(slug)),
    };
    let hosts: Vec<String> = shared::list(&entry["hosts"])
        .iter()
        .map(|host| ui::clean_line(ui::text(host, "name"), 100))
        .filter(|name| !name.is_empty())
        .take(10)
        .collect();
    let ticket = &entry["ticket_info"];
    Some(json!({
        "name": name,
        "page": format!("{SITE}/{}", sdk::encode_component(page)),
        "cover": https(ui::text(event, "cover_url")),
        "when": when(ui::text(event, "start_at"), ui::text(event, "timezone")),
        "until": when(ui::text(event, "end_at"), ui::text(event, "timezone")),
        "where": location(event),
        "organizer": ui::clean_line(ui::text(calendar, "name"), 200),
        "organizerPage": organizer,
        "hosts": hosts.join(", "),
        "status": status(ticket).0,
        "color": status(ticket).1,
        "price": price(&ticket["price"]),
        "guests": entry["guest_count"].as_u64().unwrap_or_default(),
        "spots": ticket["spots_remaining"],
    }))
}

/// The time at the event's own place, because that is what a visitor's watch will show.
fn when(raw: &str, zone: &str) -> String {
    let Some(at) = shared::instant(raw) else { return String::new() };
    at.with_timezone(&zone.parse().unwrap_or(Tz::UTC)).format("%a, %b %-d, %H:%M %Z").to_string()
}

fn location(event: &Value) -> String {
    let place = &event["geo_address_info"];
    let named = ["city_state", "city", "short_address"].iter().map(|key| ui::text(place, key)).find(|text| !text.is_empty());
    match named {
        Some(name) => ui::clean_line(name, 200),
        None if ui::text(event, "location_type") == "offline" => "Location not announced".into(),
        None if ui::text(event, "location_type").is_empty() => "Location not announced".into(),
        None => "Online".into(),
    }
}

fn status(ticket: &Value) -> (&'static str, &'static str) {
    if ticket["is_sold_out"] == true {
        ("Sold out", "#e5484d")
    } else if ticket["is_near_capacity"] == true {
        ("Almost full", "#f76b15")
    } else if ticket["require_approval"] == true {
        ("Approval required", "#3e63dd")
    } else if ticket["is_free"] == true {
        ("Free", "#30a46c")
    } else {
        ("Available", "#30a46c")
    }
}

/// Luma counts prices in the smallest unit of the currency.
fn price(price: &Value) -> String {
    let (Some(units), currency) = (price["cents"].as_f64(), ui::text(price, "currency").to_uppercase()) else {
        return String::new();
    };
    if units <= 0.0 || currency.len() != 3 {
        return String::new();
    }
    if ["JPY", "KRW", "VND", "CLP", "ISK", "UGX", "XAF", "XOF"].contains(&currency.as_str()) {
        format!("from {units:.0} {currency}")
    } else {
        format!("from {:.2} {currency}", units / 100.0)
    }
}

// ---------------------------------------------------------------- screens

fn draw(state: &mut Value) -> Value {
    let open = state["open"].as_u64().and_then(|index| state["events"].get(index as usize)).cloned();
    if let Some(event) = open {
        return draw_event(state, &event);
    }
    match ui::text(state, "screen") {
        "places" => draw_places(state),
        _ => draw_events(state),
    }
}

fn draw_places(state: &mut Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let area = ui::text(state, "area").to_owned();
    let mut groups = vec![];
    let found = shared::list(&state["places"]);
    for (id, name) in AREAS {
        if area != id && AREAS.iter().any(|(known, _)| *known == area) {
            continue;
        }
        let rows: Vec<Value> =
            found.iter().filter(|place| place["area"] == id).map(|place| place_row(&mut view, place, &refresh)).collect();
        if !rows.is_empty() {
            let mut group = ui::section(name, rows);
            group["props"]["subtitle"] = json!(shared::list(&group["children"]).len().to_string());
            groups.push(group);
        }
    }
    let known = |place: &&Value| AREAS.iter().any(|(id, _)| place["area"] == *id);
    if area == "all" {
        let rest: Vec<Value> =
            found.iter().filter(|place| !known(place)).map(|place| place_row(&mut view, place, &refresh)).collect();
        if !rest.is_empty() {
            groups.push(ui::section("Other Places", rest));
        }
    }
    if groups.is_empty() {
        let problem = state["error"].as_str();
        let title = if problem.is_some() { "Could not load places" } else { "No places here" };
        groups.push(ui::empty("List.EmptyView", title, problem.unwrap_or("Luma lists no places for this area."), &[refresh]));
    }
    let mut root = node("List", json!({"searchBarPlaceholder": "Search places"}), groups);
    let choices = std::iter::once(("all", "All Areas")).chain(AREAS);
    root["props"]["searchBarAccessory"] = view.dropdown("Area", &area, "area", choices);
    view.finish(state, "Discover Events", root)
}

fn place_row(view: &mut View, place: &Value, refresh: &str) -> Value {
    let slug = ui::text(place, "slug");
    let page = format!("{SITE}/{}", sdk::encode_component(slug));
    let ids = vec![
        view.action("View Events", "place", json!({"slug": slug, "name": place["name"]})),
        view.action("Open in Browser", "open", page),
        refresh.to_owned(),
    ];
    let count = match place["count"].as_u64().unwrap_or_default() {
        1 => "1 event".to_owned(),
        count => format!("{count} events"),
    };
    let mut row = ui::list_item(slug, ui::text(place, "name"), &count, None, ids);
    row["props"]["icon"] = match (ui::text(place, "icon"), ui::text(place, "tint")) {
        ("", _) => json!("pin"),
        (icon, "") => json!({"source": icon}),
        (icon, tint) => json!({"source": icon, "tintColor": tint}),
    };
    row
}

fn draw_events(state: &mut Value) -> Value {
    let searching = state["screen"] == "search";
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let filter = ui::text(state, "filter").to_lowercase();
    let words: Vec<&str> = if searching { vec![] } else { filter.split_whitespace().collect() };
    let mut rows = vec![];
    if state["error"].is_null() {
        for (index, event) in shared::list(&state["events"]).iter().enumerate() {
            let text = format!("{} {} {}", ui::text(event, "name"), ui::text(event, "where"), ui::text(event, "organizer")).to_lowercase();
            if words.iter().all(|word| text.contains(word)) {
                rows.push(event_row(&mut view, index, event, &refresh));
            }
        }
    }
    let name = ui::text(&state["place"], "name").to_owned();
    if rows.is_empty() {
        let (title, text) = match state["error"].as_str() {
            Some(problem) => ("Could not load events", problem.to_owned()),
            None if searching && ui::text(state, "query").is_empty() => ("Search for events", "Type a topic, for example design.".into()),
            None if searching || !words.is_empty() => ("No events found", "Try another word.".into()),
            None => ("No upcoming events", format!("Luma lists nothing for {name} right now.")),
        };
        rows.push(ui::empty("List.EmptyView", title, &text, &[refresh]));
    }
    let mut root = node(
        "List",
        json!({"searchBarPlaceholder": "Search events", "__hasServerSearch": true, "filtering": false}),
        rows,
    );
    if !searching {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let title = if searching { "Search Events" } else { name.as_str() };
    view.finish(state, title, root)
}

fn event_row(view: &mut View, index: usize, event: &Value, refresh: &str) -> Value {
    let page = ui::text(event, "page");
    let ids = vec![
        view.action("View Details", "event", index as u64),
        view.action("Open in Browser", "open", page),
        view.action("Copy Event Link", "copy", page),
        refresh.to_owned(),
    ];
    let place = Some(ui::text(event, "where"));
    let mut row = ui::list_item(&format!("e{index}"), ui::text(event, "name"), ui::text(event, "when"), place, ids);
    row["props"]["icon"] = match ui::text(event, "cover") {
        "" => json!("calendar"),
        cover => json!({"source": cover}),
    };
    row
}

fn draw_event(state: &mut Value, event: &Value) -> Value {
    let field = |name: &str| ui::text(event, name);
    let mut view = View::default();
    view.action("Open Event Page", "open", field("page"));
    if !field("organizerPage").is_empty() {
        view.action("Open Organizer Page", "open", field("organizerPage"));
    }
    view.action("Copy Event Link", "copy", field("page"));
    view.action("Copy Event Name", "copy", field("name"));
    let back = view.action("Back to Events", "back", Value::Null);
    let mut markdown = format!("# {}", ui::escape_markdown(field("name")));
    if !field("cover").is_empty() {
        // The address was checked and is percent-encoded, except for brackets.
        let cover = field("cover").replace('(', "%28").replace(')', "%29");
        markdown.push_str(&format!("\n\n![]({cover})"));
    }
    let mut tags = vec![node("Detail.Metadata.TagList.Item", json!({"text": field("status"), "color": field("color")}), vec![])];
    if let Some(guests) = event["guests"].as_u64().filter(|count| *count > 0) {
        tags.push(node("Detail.Metadata.TagList.Item", json!({"text": format!("{guests} going")}), vec![]));
    }
    let spots = event["spots"].as_u64().map(|count| count.to_string()).unwrap_or_default();
    let rows = [
        shared::label("Starts", field("when")),
        shared::label("Ends", field("until")),
        shared::label("Location", field("where")),
        shared::label("Organizer", field("organizer")),
        shared::label("Hosts", field("hosts")),
        Some(node("Detail.Metadata.TagList", json!({"title": "Status"}), tags)),
        shared::label("Price", field("price")),
        shared::label("Spots Left", &spots),
    ];
    let mut root = shared::detail(markdown, rows.into_iter().flatten().collect());
    root["props"]["backActionId"] = json!(back);
    view.finish(state, field("name"), root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_those_of_the_event() {
        assert_eq!(when("2026-01-15T16:30:00.000Z", "Europe/Helsinki"), "Thu, Jan 15, 18:30 EET");
        assert_eq!(when("2026-07-15T16:30:00Z", "Nowhere/City"), "Wed, Jul 15, 16:30 UTC");
        assert_eq!(when("soon", "Europe/Helsinki"), "");
    }

    #[test]
    fn prices_know_currencies_without_cents() {
        assert_eq!(price(&json!({"cents": 2550, "currency": "eur"})), "from 25.50 EUR");
        assert_eq!(price(&json!({"cents": 2000, "currency": "jpy"})), "from 2000 JPY");
        for odd in [json!(null), json!({"cents": 0, "currency": "usd"}), json!({"cents": 5})] {
            assert_eq!(price(&odd), "");
        }
    }

    #[test]
    fn incomplete_events_are_still_shown() {
        let event = slim(&json!({"event": {"name": "Встреча 🎉", "url": "abc"}, "calendar": {"api_id": "cal-1"}})).unwrap();
        assert_eq!(event["page"], "https://luma.com/abc");
        assert_eq!(event["organizerPage"], "https://luma.com/calendar/cal-1");
        assert_eq!((&event["where"], &event["status"]), (&json!("Location not announced"), &json!("Available")));
        assert_eq!(slim(&json!({"event": {"name": "", "url": "x"}})), None);
        assert_eq!(slim(&json!(null)), None);
    }

    #[test]
    fn covers_have_to_be_secure() {
        assert_eq!(https("https://images.example/a.png"), "https://images.example/a.png");
        assert_eq!(https("http://images.example/a.png"), "");
        assert_eq!(https("file:///c"), "");
    }
}
