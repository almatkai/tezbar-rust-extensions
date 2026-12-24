//! Chords and Tabs: finds guitar tabs on Guitaretab (its search page) and Songsterr (its public
//! search API). Only titles and links are shown; the tabs themselves open in the browser.
use crate::shared::{self, between, plain, Pages, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const GUITARETAB: &str = "https://www.guitaretab.com";
const SONGSTERR: &str = "https://www.songsterr.com";
const PAGE: i64 = 50;

/// The rows of a Guitaretab search page, and whether another page follows.
fn tabs(html: &str, page: i64) -> Value {
    let rows: Vec<Value> = html
        .split("<div class=\"gt-list__row\"")
        .skip(1)
        .filter_map(|piece| {
            let artist = between(piece, "gt-list__cell-subtitle", "</div>").map(|(cell, _)| plain(&format!("<{cell}"))).unwrap_or_default();
            let (cell, rest) = between(piece, "gt-list__cell-title", "</div>")?;
            let (path, _) = between(cell, "href=\"", "\"")?;
            let title = plain(&format!("<{cell}"));
            let hits = between(rest, "gt-list__cell-meta", "</div>").map(|(cell, _)| plain(&format!("<{cell}"))).unwrap_or_default();
            let link = web::safe_link(&format!("{GUITARETAB}{}", shared::unescape(path))).filter(|_| path.starts_with('/') && !path.starts_with("//"))?;
            (!title.is_empty()).then(|| json!({"title": title, "artist": artist, "note": hits, "link": link}))
        })
        .take(100)
        .collect();
    let more = html.contains(&format!("p={}\"", page + 1)) && !rows.is_empty();
    json!({"rows": rows, "more": more})
}

/// The readable part of a Songsterr address. The number after it decides which song opens.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        match c {
            'a'..='z' | '0'..='9' | '_' => out.push(c),
            ' ' | '/' | '-' if !out.is_empty() && !out.ends_with('-') => out.push('-'),
            _ => {}
        }
    }
    let out = out.trim_matches('-');
    out.strip_prefix("the-").unwrap_or(out).to_owned()
}

/// Songsterr's levels run from 1 to 8.
fn level(number: i64) -> &'static str {
    match number {
        1..=2 => "Easy",
        3..=5 => "Intermediate",
        6.. => "Hard",
        _ => "",
    }
}

fn songs(answer: &Value) -> Result<Value, String> {
    let records = answer["records"].as_array().ok_or("Songsterr's answer could not be read")?;
    let rows: Vec<Value> = records
        .iter()
        .filter_map(|song| {
            let number = shared::int(&song["songId"]).filter(|n| *n > 0)?;
            let (title, artist) = (shared::show(&song["title"]), shared::show(&song["artist"]));
            let name = slug(&format!("{artist} {title}"));
            let name = if name.is_empty() { "song".to_owned() } else { name };
            let track = shared::int(&song["popularTrack"]).and_then(|at| shared::list(&song["tracks"]).get(usize::try_from(at).ok()?));
            let chords = (song["hasChords"] == true).then(|| format!("{SONGSTERR}/a/wsa/{name}-chords-s{number}"));
            let note = track.and_then(|t| shared::int(&t["difficulty"])).map(level).unwrap_or_default();
            (!title.is_empty()).then(|| {
                json!({"title": title, "artist": artist, "note": note, "chords": chords, "link": format!("{SONGSTERR}/a/wsa/{name}-tab-s{number}"),
                    "instrument": track.map(|t| shared::show(&t["instrument"])).unwrap_or_default()})
            })
        })
        .collect();
    Ok(json!({"more": records.len() as i64 >= PAGE, "rows": rows}))
}

async fn load(songsterr: bool, query: &str, wanted: i64, fresh: bool) -> Result<Pages, String> {
    let text = sdk::encode_component(&shared::clip(query, 200));
    let page = |number: i64, _| {
        let url = if songsterr {
            format!("{SONGSTERR}/api/search?pattern={text}&size={PAGE}&from={}", (number - 1) * PAGE)
        } else {
            format!("{GUITARETAB}/fetch/?type=tab&query={text}&p={number}")
        };
        async move {
            let request = web::Request::get(&url);
            shared::cached(&url, fresh, async {
                let service = if songsterr { "Songsterr" } else { "Guitaretab" };
                let reply = shared::open_access(service, request.send().await?)?;
                if songsterr {
                    return songs(&reply.json()?);
                }
                let html = reply.text();
                // Without the page's own heading this is an error page, not an empty result.
                if html.contains("gt-hero") { Ok(tabs(&html, number)) } else { Err("Guitaretab's search page has changed and cannot be read".into()) }
            })
            .await
        }
    };
    shared::pages(wanted, page, |page, _| page["more"] == true).await
}

async fn search(songsterr: bool, state: &mut Value, fresh: bool) -> CoreResult {
    let (name, site) = if songsterr { ("Songsterr", SONGSTERR) } else { ("Guitaretab", GUITARETAB) };
    let query = shared::query(state);
    let mut view = ui::View::default();
    // Songsterr answers an empty search with its popular songs.
    if query.is_empty() && !songsterr {
        return Ok(shared::notice(state, view, "Search Guitaretab", "Type a song or an artist", &[], None));
    }
    let found = match load(songsterr, &query, shared::wanted(state), fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, &format!("Could not search {name}"), &reason, site)),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, song) in found.rows("rows").iter().enumerate() {
        let (title, artist, link) = (ui::text(song, "title"), ui::text(song, "artist"), ui::text(song, "link"));
        let mut actions = vec![view.action("Open Tab", "open", link)];
        if let Some(chords) = song["chords"].as_str() {
            actions.push(view.action("Open Chords", "open", chords));
        }
        actions.push(view.action("Copy Link", "copy", link));
        actions.push(view.action("Copy Title", "copy", title));
        let notes = [ui::text(song, "instrument").to_owned(), ui::text(song, "note").to_owned()];
        rows.push(shared::row(&format!("song-{index}"), title, artist, "", &notes, &actions));
    }
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "No tabs found", "Try another spelling, or only the artist", &[refresh], None)
    } else {
        let title = if query.is_empty() { "Popular".to_owned() } else { format!("Results for “{query}”") };
        shared::finish(state, view, name, ui::node("List", json!({"searchBarPlaceholder": "Song or artist"}), vec![ui::section(&title, rows)]))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
        Step::Done(reply) => return Ok(reply),
    };
    search(command == "songsterr", state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_page_becomes_rows() {
        let row = |href: &str, title: &str| {
            format!("<div class=\"gt-list__row\">\n<div class=\"gt-list__cell gt-list__cell-subtitle\"><a href=\"/k/\">Кино</a></div>\
                <div class=\"gt-list__cell gt-list__cell-title\"><a href=\"{href}\">{title}</a></div>\
                <div class=\"gt-list__cell gt-list__cell-meta\"> 1,703 hits </div></div>")
        };
        let html = format!("{}{}{}<a href=\"/fetch/?type=tab&p=2\">2</a>", row("/k/1.html", "Rock &amp; Roll 🎸"), row("//evil.example/x", "Bad"), row("/k/2.html", ""));
        let page = tabs(&html, 1);
        assert_eq!(page["rows"], json!([{"title": "Rock & Roll 🎸", "artist": "Кино", "note": "1,703 hits", "link": "https://www.guitaretab.com/k/1.html"}]));
        assert_eq!((&page["more"], &tabs(&html, 2)["more"]), (&json!(true), &json!(false)));
        for broken in ["", "<div class=\"gt-list__row\"", "<div class=\"gt-list__row\">gt-list__cell-title href=\""] {
            assert_eq!(tabs(broken, 1), json!({"rows": [], "more": false}));
        }
    }

    #[test]
    fn songsterr_addresses_are_readable_and_safe() {
        assert_eq!(slug("The Beatles Let It Be"), "beatles-let-it-be");
        assert_eq!(slug("AC/DC  T.N.T."), "ac-dc-tnt");
        assert_eq!(slug("Кино — Группа крови"), "");
        let found = songs(&json!({"records": [
            {"songId": 27, "title": "Группа крови", "artist": "Кино", "hasChords": true, "popularTrack": 1, "tracks": [{}, {"instrument": "Bass", "difficulty": 2}]},
            {"songId": 0, "title": "x"}, {"title": "y"}, 5]}))
        .unwrap();
        assert_eq!(found["rows"].as_array().map(Vec::len), Some(1));
        let song = &found["rows"][0];
        assert_eq!((song["link"].as_str(), song["note"].as_str()), (Some("https://www.songsterr.com/a/wsa/song-tab-s27"), Some("Easy")));
        assert_eq!(song["chords"], "https://www.songsterr.com/a/wsa/song-chords-s27");
        assert!(songs(&json!([])).is_err() && songs(&json!({"records": []})).unwrap()["more"] == false);
        assert_eq!([level(0), level(4), level(8)], ["", "Intermediate", "Hard"]);
    }
}
