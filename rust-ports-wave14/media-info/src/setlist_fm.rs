//! setlist.fm: artists, their concerts, and the songs that were played.
use crate::shared::{self, Step};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.setlist.fm/rest/1.0";
const KEY_PAGE: &str = "https://www.setlist.fm/settings/apps";
/// Marks the one failure that needs the settings instead of another try.
const BAD_KEY: &str = "setlist.fm rejected the API key. Check it in the extension settings.";

async fn load(key: &str, path: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{API}{path}");
    shared::cached(&url, fresh, async {
        let reply = web::Request::get(&url).header("x-api-key", key).header("Accept", "application/json").send().await?;
        match reply.status {
            // This is how setlist.fm says that nothing matches.
            404 => Ok(json!({"total": 0})),
            401 | 403 => Err(BAD_KEY.into()),
            _ => reply.success()?.json(),
        }
    })
    .await
}

fn more(page: &Value, number: i64) -> bool {
    shared::int(&page["total"]).unwrap_or(0) > number * shared::int(&page["itemsPerPage"]).unwrap_or(0).max(1)
}

fn failure(state: &mut Value, title: &str, reason: &str) -> Value {
    if reason == BAD_KEY {
        return shared::needs_key(state, title, reason, KEY_PAGE);
    }
    shared::failed(state, title, reason, "https://www.setlist.fm")
}

fn flag(code: &str) -> String {
    let letters = code.to_ascii_uppercase();
    if letters.len() != 2 || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return String::new();
    }
    letters.bytes().filter_map(|b| char::from_u32(0x1F1E6 + u32::from(b - b'A'))).collect()
}

fn date(raw: &str) -> String {
    NaiveDate::parse_from_str(raw, "%d-%m-%Y").map(|d| d.format("%-d %b %Y").to_string()).unwrap_or_else(|_| ui::clean_line(raw, 40))
}

/// "🇬🇧 London / Roundhouse"
fn place(setlist: &Value) -> String {
    let venue = &setlist["venue"];
    let (city, name) = (shared::show(&venue["city"]["name"]), shared::show(&venue["name"]));
    let flag = flag(ui::text(&venue["city"]["country"], "code"));
    let place = match (city.is_empty(), name.is_empty()) {
        (false, false) => format!("{city} / {name}"),
        (true, true) => "Unknown venue".into(),
        _ => format!("{city}{name}"),
    };
    format!("{flag} {place}").trim().to_owned()
}

fn sets(setlist: &Value) -> &[Value] {
    shared::list(&setlist["sets"]["set"])
}

fn set_title(set: &Value) -> String {
    let name = shared::show(&set["name"]);
    match shared::int(&set["encore"]) {
        _ if !name.is_empty() => name,
        Some(n) if n > 1 => format!("Encore {n}"),
        Some(_) => "Encore".into(),
        None => "Set".into(),
    }
}

fn song_title(song: &Value) -> String {
    let name = shared::show(&song["name"]);
    if name.is_empty() { "Unknown song".into() } else { name }
}

fn song_notes(song: &Value) -> Vec<String> {
    let mut notes = vec![];
    let cover = shared::show(&song["cover"]["name"]);
    if !cover.is_empty() {
        notes.push(format!("Originally by {cover}"));
    }
    if song["tape"] == true {
        notes.push("From tape".into());
    }
    notes
}

fn as_text(setlist: &Value) -> String {
    let mut out = format!("{} - {}, {}\n", shared::show(&setlist["artist"]["name"]), place(setlist), date(ui::text(setlist, "eventDate")));
    for set in sets(setlist) {
        out.push_str(&format!("\n{}\n", set_title(set)));
        for song in shared::list(&set["song"]) {
            let notes = song_notes(song).join(", ");
            let notes = if notes.is_empty() { notes } else { format!(" ({notes})") };
            out.push_str(&format!("{}{notes}\n", song_title(song)));
        }
    }
    out.trim().to_owned()
}

async fn artists(state: &mut Value, key: &str, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    if query.is_empty() {
        return Ok(shared::notice(state, ui::View::default(), "Search setlist.fm", "Type the name of an artist or a band", &[], None));
    }
    let base = format!("/search/artists?artistName={}&sort=relevance", sdk::encode_component(&query));
    let load = |page: i64, _| {
        let path = format!("{base}&p={page}");
        async move { load(key, &path, fresh).await }
    };
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(failure(state, "Could not search setlist.fm", &reason)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = found
        .rows("artist")
        .iter()
        .filter(|artist| !shared::id(&artist["mbid"]).is_empty())
        .map(|artist| {
            let (mbid, name) = (shared::id(&artist["mbid"]), shared::show(&artist["name"]));
            let actions = [
                view.action("View Setlists", "push", json!({"mbid": mbid, "name": name, "q": "", "filter": "none"})),
                view.action("View Artist on setlist.fm", "open", ui::text(artist, "url")),
            ];
            shared::row(&mbid, &name, &shared::show(&artist["disambiguation"]), "", &[], &actions)
        })
        .collect();
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No artists found", "Try another spelling", &[refresh], None));
    }
    let title = format!("Results for “{query}”");
    let root = ui::node("List", json!({"searchBarPlaceholder": "Artist or band"}), vec![ui::section(&title, rows)]);
    let mut reply = shared::finish(state, view, "setlist.fm", root);
    found.attach(state, &mut reply);
    Ok(reply)
}

const FILTERS: [(&str, &str); 4] =
    [("none", "Search loaded concerts"), ("year", "Filter by year"), ("city", "Filter by city"), ("tour", "Filter by tour")];

/// The part of the request that narrows the concerts, or what is still missing for it.
fn narrowed(filter: &str, text: &str) -> Result<String, &'static str> {
    let value = sdk::encode_component(text);
    match filter {
        "year" if text.is_empty() => Ok(String::new()),
        "year" if text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()) => Ok(format!("&year={value}")),
        "year" => Err("Type a year with four digits, for example 2019"),
        "city" if !text.is_empty() => Ok(format!("&cityName={value}")),
        "tour" if !text.is_empty() => Ok(format!("&tourName={value}")),
        _ => Ok(String::new()),
    }
}

async fn concerts(state: &mut Value, key: &str, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (name, filter, text) = (shared::show(&screen["name"]), shared::show(&screen["filter"]), shared::query(state));
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "How to filter", &filter, "set", json!({"$": "filter", "pages": 1}), &FILTERS);
    let narrow = match narrowed(&filter, &text) {
        Ok(narrow) => narrow,
        Err(hint) => return Ok(shared::notice(state, view, "Filter by year", hint, &[], Some(menu))),
    };
    let base = format!("/search/setlists?artistMbid={}{narrow}", shared::id(&screen["mbid"]));
    let load = |page: i64, _| {
        let path = format!("{base}&p={page}");
        async move { load(key, &path, fresh).await }
    };
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(failure(state, "Could not load the setlists", &reason)),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let needle = if filter == "none" { text.to_lowercase() } else { String::new() };
    let mut rows = vec![];
    for setlist in found.rows("setlist").iter().filter(|setlist| !sets(setlist).is_empty()) {
        let (id, place, day) = (shared::id(&setlist["id"]), place(setlist), date(ui::text(setlist, "eventDate")));
        let tour = shared::show(&setlist["tour"]["name"]);
        if !format!("{place} {day} {tour}").to_lowercase().contains(&needle) {
            continue;
        }
        let actions = [
            view.action("View Setlist", "push", json!({"setlist": setlist})),
            view.action("View on setlist.fm", "open", ui::text(setlist, "url")),
        ];
        rows.push(shared::row(&id, &place, &day, "", &[tour], &actions));
    }
    let empty = rows.is_empty();
    let mut reply = if empty {
        let hint = if found.more { "None of the loaded concerts fits. Load more to look further back." } else { "Only concerts with known songs are listed" };
        shared::notice(state, view, "No setlists found", hint, &[refresh], Some(menu))
    } else {
        let props = json!({"searchBarPlaceholder": "Filter concerts", "searchBarAccessory": menu});
        shared::finish(state, view, &name, ui::node("List", props, vec![ui::section(&format!("Concerts by {name}"), rows)]))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

fn songs(state: &mut Value) -> Value {
    let setlist = shared::top(state)["setlist"].clone();
    let artist = shared::show(&setlist["artist"]["name"]);
    let mut view = ui::View::default();
    let page = view.action("View on setlist.fm", "open", ui::text(&setlist, "url"));
    let copy = view.action("Copy Setlist", "copy", as_text(&setlist));
    let mut sections = vec![];
    for (index, set) in sets(&setlist).iter().enumerate().take(20) {
        let mut rows = vec![];
        for (number, song) in shared::list(&set["song"]).iter().enumerate().take(200) {
            let mut actions = vec![page.clone(), copy.clone()];
            let name = shared::show(&song["name"]);
            if !name.is_empty() {
                let cover = shared::show(&song["cover"]["name"]);
                let words = sdk::encode_component(&format!("{} {name}", if cover.is_empty() { &artist } else { &cover }));
                actions.push(view.action("Search on YouTube", "open", format!("https://www.youtube.com/results?search_query={words}")));
                actions.push(view.action("Search on Apple Music", "open", format!("https://music.apple.com/search?term={words}")));
                actions.push(view.action("Search on Spotify", "open", format!("https://open.spotify.com/search/{words}")));
            }
            let title = format!("{}. {}", number + 1, song_title(song));
            rows.push(shared::row(&format!("{index}-{number}"), &title, "", "", &song_notes(song), &actions));
        }
        sections.push(ui::section(&set_title(set), rows));
    }
    let title = format!("{artist} - {}", place(&setlist));
    shared::finish(state, view, &title, ui::node("List", json!({"navigationTitle": title}), sections))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
    };
    let key = shared::preference(payload, "apiKey");
    if key.is_empty() {
        let text = "Request a free key at setlist.fm, then enter it in the extension settings.";
        return Ok(shared::needs_key(state, "Add your setlist.fm API key", text, KEY_PAGE));
    }
    let screen = shared::top(state);
    if screen["setlist"].is_object() {
        Ok(songs(state))
    } else if screen["mbid"].is_string() {
        concerts(state, &key, fresh).await
    } else {
        artists(state, &key, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_dates_and_places() {
        assert_eq!(flag("gb"), "🇬🇧");
        assert_eq!((flag("GBR"), flag("я"), flag("")), (String::new(), String::new(), String::new()));
        assert_eq!((date("23-08-1964").as_str(), date("soon").as_str()), ("23 Aug 1964", "soon"));
        assert_eq!(place(&json!({})), "Unknown venue");
        assert_eq!(place(&json!({"venue": {"name": "Клуб"}})), "Клуб");
    }

    #[test]
    fn a_setlist_copies_as_text() {
        let setlist = json!({"artist": {"name": "A"}, "eventDate": "01-02-2020", "venue": {"name": "Hall", "city": {"name": "Rome", "country": {"code": "IT"}}},
            "sets": {"set": [{"song": [{"name": "One"}, {"name": ""}, {"name": "Two", "tape": true, "cover": {"name": "B"}}]}, {"encore": 1, "song": [{"name": "Three"}]}]}});
        assert_eq!(as_text(&setlist), "A - 🇮🇹 Rome / Hall, 1 Feb 2020\n\nSet\nOne\nUnknown song\nTwo (Originally by B, From tape)\n\nEncore\nThree");
    }

    #[test]
    fn filters_are_encoded_and_checked() {
        assert_eq!(narrowed("city", "São Paulo & x").unwrap(), "&cityName=S%C3%A3o%20Paulo%20%26%20x");
        assert!(narrowed("year", "20").is_err() && narrowed("year", "٢٠").is_err());
        assert_eq!(narrowed("year", "2019").unwrap(), "&year=2019");
        assert_eq!(narrowed("none", "x").unwrap(), "");
    }
}
