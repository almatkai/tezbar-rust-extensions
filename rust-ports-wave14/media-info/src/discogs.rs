//! Discogs: searches releases by text, catalog number or barcode, and shows their details.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.discogs.com";
const SITE: &str = "https://www.discogs.com";
const TOKEN_PAGE: &str = "https://www.discogs.com/settings/developers";
const BAD_TOKEN: &str = "Discogs rejected the personal access token. Check it in the extension settings.";

async fn load(token: &str, url: &str, fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(&shared::account_key(token, url), fresh, async {
        let reply = web::Request::get(url).header("Authorization", format!("Discogs token={token}")).send().await?;
        if reply.status == 401 {
            return Err(BAD_TOKEN.into());
        }
        reply.success()?.json()
    })
    .await
}

fn failure(state: &mut Value, title: &str, reason: &str, page: &str) -> Value {
    if reason == BAD_TOKEN {
        return shared::needs_key(state, title, reason, TOKEN_PAGE);
    }
    shared::failed(state, title, reason, page)
}

struct Search {
    title: &'static str,
    hint: &'static str,
    parameter: &'static str,
    limit: &'static str,
}

fn kind(command: &str) -> Search {
    let (title, hint, parameter) = match command {
        "search-text" => ("Search Discogs", "Artist, album or label", "q"),
        "search-catno" => ("Search by Catalog Number", "Catalog number, for example SHVL 804", "catno"),
        "search-barcode" => ("Search by Barcode", "Digits under the barcode", "barcode"),
        _ => ("Search Vinyl", "Artist, album or label", "q"),
    };
    Search { title, hint, parameter, limit: if command == "index" { "format=Vinyl" } else { "type=release" } }
}

/// The page of a release, master, artist or label on the website.
fn page(item: &Value) -> String {
    let uri = ui::text(item, "uri");
    if let Some(link) = web::safe_link(uri).filter(|link| link.starts_with("https://www.discogs.com/")) {
        return link;
    }
    if uri.starts_with('/') && !uri.starts_with("//") {
        return format!("{SITE}{uri}");
    }
    format!("{SITE}/release/{}", shared::id(&item["id"]))
}

async fn search(command: &str, token: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let kind = kind(command);
    let query = shared::query(state);
    if query.is_empty() {
        return Ok(shared::notice(state, ui::View::default(), kind.title, kind.hint, &[], None));
    }
    let base = format!("{API}/database/search?{}={}&{}&per_page=50", kind.parameter, sdk::encode_component(&query), kind.limit);
    let load = |page: i64, _| {
        let url = format!("{base}&page={page}");
        async move { load(token, &url, fresh).await }
    };
    let more = |data: &Value, page: i64| shared::int(&data["pagination"]["pages"]).unwrap_or(1) > page;
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(failure(state, "Could not search Discogs", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, item) in found.rows("results").iter().enumerate() {
        let (number, title, link) = (shared::id(&item["id"]), shared::show(&item["title"]), page(item));
        if title.is_empty() {
            continue;
        }
        let sort = if item["type"] == "master" { "masters" } else { "releases" };
        let known = json!({
            "title": title, "link": link, "path": format!("{sort}/{number}"), "catno": shared::show(&item["catno"]),
            "format": shared::joined(&item["format"]), "country": shared::show(&item["country"]), "label": shared::show(&item["label"][0]),
        });
        let actions = [
            view.action("Show Details", "push", json!({"release": known})),
            view.action("Open in Browser", "open", link.as_str()),
            view.action("Copy Link", "copy", link.as_str()),
            view.action("Copy Release ID", "copy", number),
        ];
        let subtitle = [shared::show(&item["year"]), shared::show(&item["catno"]), shared::joined(&item["format"])];
        let subtitle = subtitle.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        let owned = match (&item["user_data"]["in_collection"], &item["user_data"]["in_wantlist"]) {
            (Value::Bool(true), _) => "In collection",
            (_, Value::Bool(true)) => "In wantlist",
            _ => "",
        };
        rows.push(shared::row(&format!("release-{index}"), &title, &subtitle, &shared::picture(&item["thumb"]), &[owned.to_owned()], &actions));
    }
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "No releases found", "Try other words", &[refresh], None)
    } else {
        let heading = format!("Results for “{query}”");
        let root = ui::node("List", json!({"searchBarPlaceholder": kind.hint}), vec![ui::section(&heading, rows)]);
        shared::finish(state, view, kind.title, root)
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

/// The facts about a release: what the details say, and otherwise what the search said.
fn facts(data: &Value, known: &Value) -> Vec<(&'static str, String)> {
    let either = |a: String, key: &str| if a.is_empty() { shared::show(&known[key]) } else { a };
    let mut barcodes: Vec<String> = vec![];
    for code in shared::list(&data["identifiers"]).iter().filter(|i| ui::text(i, "type").eq_ignore_ascii_case("barcode")) {
        let digits: String = shared::show(&code["value"]).split_whitespace().collect();
        if !digits.is_empty() && !barcodes.contains(&digits) {
            barcodes.push(digits);
        }
    }
    let year = shared::int(&data["year"]).filter(|year| *year > 0).map(|year| year.to_string()).unwrap_or_default();
    let all = vec![
        ("Title", either(shared::show(&data["title"]), "title")),
        ("Artists", shared::joined(&data["artists"])),
        ("Genres", shared::joined(&data["genres"])),
        ("Styles", shared::joined(&data["styles"])),
        ("Year", year),
        ("Formats", shared::show(&known["format"])),
        ("Label", either(shared::show(&data["labels"][0]["name"]), "label")),
        ("Catalog Number", either(shared::show(&data["labels"][0]["catno"]), "catno")),
        ("Country", either(shared::show(&data["country"]), "country")),
        ("Released", shared::show(&data["released"])),
        ("Barcodes", barcodes.join(", ")),
    ];
    all.into_iter().filter(|(_, value)| !value.is_empty()).collect()
}

async fn details(token: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let known = shared::top(state)["release"].clone();
    let link = shared::show(&known["link"]);
    let url = format!("{API}/{}", shared::show(&known["path"]));
    let data = match load(token, &url, fresh).await {
        Ok(data) => data,
        Err(reason) => return Ok(failure(state, "Could not load the release", &reason, &link)),
    };
    let mut view = ui::View::default();
    let open = view.action("Open in Browser", "open", link.as_str());
    let mut rows = vec![];
    for (label, value) in facts(&data, &known) {
        let copy = view.action(&format!("Copy {label}"), "copy", value.as_str());
        rows.push(shared::row(label, label, &value, "", &[], &[copy, open.clone()]));
    }
    let copy = view.action("Copy Link", "copy", link.as_str());
    rows.push(shared::row("page", "Discogs page", &link, "", &[], &[open.clone(), copy]));
    let mut tracks = vec![];
    for (index, track) in shared::list(&data["tracklist"]).iter().enumerate().take(200) {
        let title = shared::show(&track["title"]);
        if title.is_empty() {
            continue;
        }
        let copy = view.action("Copy Track Title", "copy", title.as_str());
        let name = format!("{} {title}", shared::show(&track["position"]));
        tracks.push(shared::row(&format!("track-{index}"), name.trim(), "", "", &[shared::show(&track["duration"])], &[copy, open.clone()]));
    }
    let mut sections = vec![ui::section("Release", rows)];
    if !tracks.is_empty() {
        sections.push(ui::section("Tracks", tracks));
    }
    let title = shared::show(&known["title"]);
    Ok(shared::finish(state, view, &title, ui::node("List", json!({"navigationTitle": title}), sections)))
}

// ---- The track in Apple Music ----

#[cfg(target_os = "macos")]
async fn playing() -> Result<(String, String), String> {
    // Asking a closed app would start it, so that is checked first.
    const SCRIPT: &str = r#"if application "Music" is not running then return ""
tell application "Music"
  if player state is stopped then return ""
  return (artist of current track) & linefeed & (name of current track)
end tell"#;
    let run = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"))
        .args(["-e", SCRIPT])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), run)
        .await
        .map_err(|_| "Music did not answer. macOS may be asking whether Tezbar may control it.")?
        .map_err(|_| "Could not ask Music for the current track")?;
    if !output.status.success() {
        return Err("Could not read the current track. Allow Tezbar to control Music in System Settings, Privacy & Security, Automation.".into());
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (artist, name) = text.trim_end().split_once('\n').unwrap_or_default();
    if name.trim().is_empty() { Err("Nothing is playing in Music".into()) } else { Ok((artist.trim().into(), name.trim().into())) }
}

#[cfg(not(target_os = "macos"))]
async fn playing() -> Result<(String, String), String> {
    Err("This command reads the current track from Apple Music on a Mac. Use Search for Any Release here.".into())
}

/// Discogs treats these characters as part of its search language.
fn search_page(artist: &str, name: &str) -> String {
    let words = format!("{artist} {name}").replace(" & ", " ").replace(';', "");
    format!("{SITE}/search/?q={}", sdk::encode_component(&ui::clean_line(&words, 500)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "search-current-track" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        let (artist, name) = playing().await?;
        ui::open_url(ctx, &search_page(&artist, &name)).await?;
        return Ok(sdk::no_view(&format!("Searching Discogs for {}", ui::clean_line(&format!("{artist} - {name}"), 200))));
    }
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
    };
    let token = shared::preference(payload, "token");
    if token.is_empty() {
        let text = "Discogs needs a free personal access token. Generate one on its developer page, then enter it in the extension settings.";
        return Ok(shared::needs_key(state, "Add your Discogs token", text, TOKEN_PAGE));
    }
    if shared::top(state)["release"].is_object() {
        details(&token, state, fresh).await
    } else {
        search(command, &token, state, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_win_over_the_search_and_repeats_are_dropped() {
        let data = json!({"title": "T", "year": 0, "artists": [{"name": "A"}, {"name": "A"}], "labels": [{"name": "L"}],
            "identifiers": [{"type": "Barcode", "value": "5 099"}, {"type": "barcode", "value": "5099"}, {"type": "Matrix", "value": "x"}]});
        let facts = facts(&data, &json!({"title": "old", "catno": "C1"}));
        assert_eq!(facts, [("Title", "T".into()), ("Artists", "A".into()), ("Label", "L".into()), ("Catalog Number", "C1".into()), ("Barcodes", "5099".into())]
            .map(|(k, v): (&str, String)| (k, v)));
    }

    #[test]
    fn pages_stay_on_discogs() {
        assert_eq!(page(&json!({"uri": "/release/1-X"})), "https://www.discogs.com/release/1-X");
        assert_eq!(page(&json!({"uri": "//evil.example/", "id": 7})), "https://www.discogs.com/release/7");
        assert_eq!(page(&json!({"uri": "https://evil.example/", "id": 7})), "https://www.discogs.com/release/7");
    }

    #[test]
    fn a_track_becomes_a_search_page() {
        assert_eq!(search_page("Simon & Garfunkel", "Кино; 1"), "https://www.discogs.com/search/?q=Simon%20Garfunkel%20%D0%9A%D0%B8%D0%BD%D0%BE%201");
    }
}
