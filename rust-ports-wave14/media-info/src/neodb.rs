//! NeoDB: searches its catalog, and lists the user's own collections and reviews.
use crate::shared::{self, Step};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://neodb.social";
const TOKEN_PAGE: &str = "https://neodb.social/developer/";
const BAD_TOKEN: &str = "NeoDB rejected the access token. Check it in the extension settings.";

const CATEGORIES: [(&str, &str, &str); 8] = [
    ("book", "Books", "📚"),
    ("movie", "Movies", "🎬"),
    ("tv", "TV", "📺"),
    ("music", "Music", "🎵"),
    ("game", "Games", "🎮"),
    ("podcast", "Podcasts", "🎙"),
    ("performance", "Performances", "🎭"),
    // Kinds that NeoDB may add later.
    ("", "Other", "📦"),
];

fn section_of(item: &Value) -> &'static str {
    CATEGORIES.iter().map(|(category, ..)| *category).find(|category| item["category"] == *category).unwrap_or_default()
}

/// The title in the chosen language, if NeoDB has one.
fn title(item: &Value, language: &str) -> String {
    let wanted = |t: &&Value| ui::text(t, "lang").eq_ignore_ascii_case(language);
    let local = shared::list(&item["localized_title"]).iter().find(wanted).map(|t| shared::show(&t["text"])).unwrap_or_default();
    [local, shared::show(&item["display_title"]), shared::show(&item["title"])].into_iter().find(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into())
}

/// An address on NeoDB from a path in its answers; empty for anything that is not a path.
fn on_site(path: &str) -> String {
    let plain = path.starts_with('/') && !path.starts_with("//") && !path.contains("..");
    let link = if plain { format!("{SITE}{path}") } else { path.to_owned() };
    web::safe_link(&link).filter(|link| link.starts_with("https://neodb.social/")).unwrap_or_default()
}

fn more(data: &Value, page: i64) -> bool {
    shared::int(&data["pages"]).unwrap_or(1) > page
}

async fn search(state: &mut Value, language: &str, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    if query.is_empty() {
        return Ok(shared::notice(state, ui::View::default(), "Search NeoDB", "Books, movies, TV, music, games, podcasts and performances", &[], None));
    }
    let base = format!("{SITE}/api/catalog/search?query={}", sdk::encode_component(&query));
    let load = |page: i64, _| {
        let url = format!("{base}&page={page}");
        async move { shared::get("NeoDB", &url, fresh).await }
    };
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search NeoDB", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let items = found.rows("data");
    let mut sections = vec![];
    for (category, heading, glyph) in CATEGORIES {
        let mut tiles = vec![];
        for (index, item) in items.iter().enumerate().filter(|(_, item)| section_of(item) == category) {
            let (name, link) = (title(item, language), on_site(ui::text(item, "url")));
            // Only what the details screen needs; a search answer can hold very long texts.
            let kept = json!({
                "title": name, "link": link, "category": category, "api": ui::text(item, "api_url"), "rating": item["rating"],
                "votes": item["rating_count"], "cover": item["cover_image_url"], "about": shared::prose(&item["brief"], 1500),
            });
            let actions = [
                view.action("Show Details", "push", json!({"item": kept})),
                view.action("Open in NeoDB", "open", link.as_str()),
                view.action("Copy Link", "copy", link.as_str()),
            ];
            let rating = shared::num(&item["rating"]).map(|n| format!("★ {n:.1}")).unwrap_or_default();
            tiles.push(shared::tile(&format!("item-{index}"), &name, &rating, &shared::picture(&item["cover_image_url"]), glyph, &actions));
        }
        if !tiles.is_empty() {
            sections.push(ui::node("Grid.Section", json!({"title": heading}), tiles));
        }
    }
    let mut reply = if sections.is_empty() {
        shared::notice(state, view, "Nothing found", "Try another title", &[refresh], None)
    } else {
        let props = json!({"columns": 6, "searchBarPlaceholder": "Title"});
        shared::finish(state, view, "NeoDB", ui::node("Grid", props, sections))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

/// The rows of the details panel, in order. A field that an item does not have is left out.
const FIELDS: [(&str, &[&str]); 32] = [
    ("Subtitle", &["subtitle"]),
    ("Original title", &["orig_title"]),
    ("Other titles", &["other_title"]),
    ("Author", &["author"]),
    ("Translator", &["translator"]),
    ("Artist", &["artist"]),
    ("Host", &["hosts", "host"]),
    ("Director", &["director"]),
    ("Writer", &["playwright"]),
    ("Original creator", &["orig_creator"]),
    ("Composer", &["composer"]),
    ("Choreographer", &["choreographer"]),
    ("Performer", &["performer"]),
    ("Cast", &["actor"]),
    ("Crew", &["crew"]),
    ("Developer", &["developer"]),
    ("Publisher", &["pub_house", "publisher"]),
    ("Label", &["company"]),
    ("Platform", &["platform"]),
    ("Published", &["pub_year"]),
    ("Released", &["release_date"]),
    ("Opened", &["opening_date"]),
    ("Closed", &["closing_date"]),
    ("Year", &["year"]),
    ("Season", &["season_number"]),
    ("Episodes", &["episode_count"]),
    ("Pages", &["pages"]),
    ("Price", &["price"]),
    ("Language", &["language"]),
    ("Area", &["area"]),
    ("ISBN", &["isbn"]),
    ("Barcode", &["barcode"]),
];

/// Album lengths come in milliseconds, others as text.
fn duration(value: &Value) -> String {
    match value.as_i64() {
        Some(ms) if ms >= 60_000 => format!("{} min", ms / 60_000),
        Some(_) => String::new(),
        None => shared::show(value),
    }
}

fn page(known: &Value, data: &Value) -> (String, Vec<Value>) {
    let mut text = format!("# {}\n\n{}", ui::escape_markdown(ui::text(known, "title")), shared::figure(&shared::picture(&known["cover"])));
    let about = shared::prose(&data["description"], 4000);
    let about = if about.is_empty() { ui::text(known, "about").to_owned() } else { about };
    text.push_str(&ui::escape_markdown(&about));
    let tracks: Vec<String> = data["track_list"].as_str().unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).take(200).map(ui::escape_markdown).collect();
    if !tracks.is_empty() {
        text.push_str(&format!("\n\n## Tracks\n\n{}\n", tracks.iter().map(|t| format!("- {}", shared::clip(t, 300))).collect::<Vec<_>>().join("\n")));
    }
    let votes = shared::int(&known["votes"]).unwrap_or(0);
    let rating = shared::num(&known["rating"]).map(|n| format!("★ {n:.1} ({} ratings)", shared::thousands(votes))).unwrap_or_default();
    let mut rows = shared::labels("Detail", &[("Rating", rating)]);
    rows.extend(shared::tags("Genre", &shared::names(&data["genre"])));
    for (label, keys) in FIELDS {
        let value = keys.iter().map(|key| shared::joined(&data[*key])).find(|t| !t.is_empty()).unwrap_or_default();
        rows.extend(shared::labels("Detail", &[(label, value)]));
    }
    rows.extend(shared::labels("Detail", &[("Duration", duration(&data["duration"]))]));
    let imdb = shared::id(&data["imdb"]);
    if !imdb.is_empty() {
        rows.extend(shared::link_row("IMDb", &imdb, &format!("https://www.imdb.com/title/{imdb}/")));
    }
    let site = [&data["official_site"], &data["site"]].iter().filter_map(|v| v.as_str()).find(|s| !s.is_empty()).unwrap_or_default().to_owned();
    rows.extend(shared::link_row("Website", "", &site));
    (text, rows)
}

async fn details(state: &mut Value, fresh: bool) -> CoreResult {
    let known = shared::top(state)["item"].clone();
    let link = ui::text(&known, "link").to_owned();
    let api = on_site(ui::text(&known, "api"));
    let result = if api.starts_with("https://neodb.social/api/") { shared::get("NeoDB", &api, fresh).await } else { Err("NeoDB has no details for this item".into()) };
    let data = match result {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not load the details", &reason, &link)),
    };
    let mut view = ui::View::default();
    let actions = [
        view.action("Open in NeoDB", "open", link.as_str()),
        view.action("Copy Link", "copy", link.as_str()),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let (text, metadata) = page(&known, &data);
    Ok(shared::finish(state, view, ui::text(&known, "title"), shared::detail(&text, metadata, &actions)))
}

async fn mine(token: &str, resource: &str, page: i64, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{SITE}/api/me/{resource}/?page={page}");
    shared::cached(&shared::account_key(token, &url), fresh, async {
        let reply = web::Request::get(&url).bearer(token).header("Accept", "application/json").send().await?;
        if matches!(reply.status, 401 | 403) {
            return Err(BAD_TOKEN.into());
        }
        reply.success()?.json()
    })
    .await
}

fn visibility(value: &Value) -> &'static str {
    match value.as_i64() {
        Some(0) => "Public",
        Some(1) => "Followers only",
        Some(2) => "Mentioned only",
        _ => "",
    }
}

fn day(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw).map(|t| t.with_timezone(&Local).format("%-d %b %Y").to_string()).unwrap_or_default()
}

async fn account(payload: &Value, state: &mut Value, language: &str, fresh: bool) -> CoreResult {
    let token = shared::preference(payload, "token");
    if token.is_empty() {
        let text = "Generate an access token on NeoDB's developer page, then enter it in the extension settings.";
        return Ok(shared::needs_key(state, "Add your NeoDB token", text, TOKEN_PAGE));
    }
    let reviews = shared::top(state)["resource"] == "review";
    let resource = if reviews { "review" } else { "collection" };
    let load = |page: i64, _| mine(&token, resource, page, fresh);
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) if reason == BAD_TOKEN => return Ok(shared::needs_key(state, "Could not load your account", &reason, TOKEN_PAGE)),
        Err(reason) => return Ok(shared::failed(state, "Could not load your account", &reason, SITE)),
    };
    let mut view = ui::View::default();
    let options = [("collection", "Collections"), ("review", "Reviews")];
    let menu = shared::menu(&mut view, "Show", resource, "set", json!({"$": "resource", "pages": 1}), &options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, entry) in found.rows("data").iter().enumerate() {
        let link = on_site(ui::text(entry, "url"));
        let actions = [view.action("Open in NeoDB", "open", link.as_str()), view.action("Copy Link", "copy", link.as_str())];
        let notes = [visibility(&entry["visibility"]).to_owned(), day(ui::text(entry, "created_time"))];
        let own = shared::show(&entry["title"]);
        let (name, subtitle, icon) = if reviews {
            (title(&entry["item"], language), own, "📝".to_owned())
        } else {
            let cover = [&entry["cover"], &entry["cover_image_url"]].iter().map(|v| on_site(v.as_str().unwrap_or_default())).find(|c| !c.is_empty());
            (own, shared::clip(&shared::show(&entry["brief"]), 80), cover.unwrap_or_default())
        };
        rows.push(shared::row(&format!("{resource}-{index}"), &name, &subtitle, &shared_icon(&icon), &notes, &actions));
    }
    let mut reply = if rows.is_empty() {
        let title = if reviews { "No reviews yet" } else { "No collections yet" };
        shared::notice(state, view, title, "What you add on NeoDB appears here", &[refresh], Some(menu))
    } else {
        let placeholder = if reviews { "Search reviews" } else { "Search collections" };
        shared::finish(state, view, "NeoDB Account", ui::node("List", json!({"searchBarPlaceholder": placeholder, "searchBarAccessory": menu}), rows))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

fn shared_icon(icon: &str) -> String {
    if icon.starts_with("https://") { shared::picture(&json!(icon)) } else { icon.to_owned() }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "account" { json!({"resource": "collection"}) } else { json!({"q": ""}) };
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
    };
    let language = shared::preference(payload, "lang");
    if command == "account" {
        account(payload, state, &language, fresh).await
    } else if shared::top(state)["item"].is_object() {
        details(state, fresh).await
    } else {
        search(state, &language, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_follow_the_language() {
        let item = json!({"display_title": "Dune", "localized_title": [{"lang": "zh-cn", "text": "沙丘"}, {"lang": "en", "text": ""}]});
        assert_eq!((title(&item, "zh-cn"), title(&item, "en"), title(&item, "default")), ("沙丘".into(), "Dune".into(), "Dune".into()));
        assert_eq!(title(&json!({}), "en"), "Untitled");
    }

    #[test]
    fn addresses_stay_on_neodb() {
        assert_eq!(on_site("/movie/x"), "https://neodb.social/movie/x");
        assert_eq!(on_site("https://neodb.social/m/c.jpg"), "https://neodb.social/m/c.jpg");
        for bad in ["//evil.example", "https://evil.example/", "/../x", "", "https://neodb.social.evil.example/"] {
            assert_eq!(on_site(bad), "", "{bad}");
        }
    }

    #[test]
    fn a_page_reads_every_kind_of_field() {
        let data = json!({"author": ["[美] 弗兰克"], "language": ["zh"], "pages": 632, "actor": [{"name": "A", "role": ""}], "duration": 2_520_000,
            "track_list": "1. One\n\n2. Two", "official_site": "javascript:x"});
        let (text, rows) = page(&json!({"title": "沙丘", "about": "brief", "rating": 7.5, "votes": 1650}), &data);
        assert!(text.contains("brief") && text.contains("- 1\\. One\n- 2\\. Two"), "{text}");
        let facts: Vec<_> = rows.iter().map(|r| (ui::text(&r["props"], "title"), ui::text(&r["props"], "text"))).collect();
        assert_eq!(facts, [("Rating", "★ 7.5 (1,650 ratings)"), ("Author", "[美] 弗兰克"), ("Cast", "A"), ("Pages", "632"), ("Language", "zh"), ("Duration", "42 min")]);
        page(&json!({}), &json!({}));
    }
}
