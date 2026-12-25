//! Drawing. Nothing here asks Trakt for anything.
use super::{changes, marks, media, signin};
use crate::kit::{self, array, text, View, PAGE};
use chrono::{Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

const ALL: [(&str, &str); 3] = [("all", "All"), ("movie", "Movies"), ("show", "Shows")];
const DISCOVER: [(&str, &str); 6] = [
    ("movies/trending", "Trending Movies"),
    ("movies/popular", "Popular Movies"),
    ("movies/anticipated", "Anticipated Movies"),
    ("shows/trending", "Trending Shows"),
    ("shows/popular", "Popular Shows"),
    ("shows/anticipated", "Anticipated Shows"),
];
const PERIODS: [(&str, &str); 4] = [("week", "This Week"), ("7", "Next 7 Days"), ("14", "Next 14 Days"), ("32", "Next 32 Days")];
pub const PRIVACY: [(&str, &str); 4] = [("private", "Private"), ("link", "Anyone with the Link"), ("friends", "Friends"), ("public", "Public")];

/// What a search is for.
fn wanted(screen: &Value) -> &'static str {
    match text(screen, "type") {
        "movie" => "movies",
        "show" => "shows",
        "episode" => "episodes",
        _ => "movies and shows",
    }
}

/// Name, hint of the search field, and title and text of the empty view.
fn words(screen: &Value) -> [String; 4] {
    let of = |name: &str| text(&screen[name], if name == "person" { "name" } else { "title" });
    let fixed = |words: [&str; 4]| words.map(str::to_owned);
    match text(screen, "source") {
        "search" => {
            let what = wanted(screen);
            let asked = !text(screen, "query").trim().is_empty();
            let title = if asked { "No Results".to_owned() } else { format!("Search for {what}") };
            ["Search Trakt".into(), format!("Search for {what}"), title, if asked { "Try another title." } else { "Type a title." }.into()]
        }
        "watchlist" => fixed(["Watchlist", "Search watchlist", "No Watchlist Available", "Titles you add to your watchlist appear here."]),
        "history" => fixed(["History", "Search history", "No History Available", "What you mark as watched appears here."]),
        "up-next" => fixed(["Continue Watching", "Search continue watching", "Nothing to Continue Watching", "Shows and movies you have started appear here."]),
        "recommendations" => fixed(["Recommendations", "Search recommendations", "No Recommendations Available", "Trakt suggests more after you have watched and rated some titles."]),
        "discover" => fixed(["Discover", "Filter titles", "Nothing to Show", "Try another list."]),
        "related" => [format!("Similar to {}", of("title")), "Filter titles".into(), format!("No Titles Similar to {}", of("title")), String::new()],
        "credits" => {
            let what = if screen["type"] == "show" { "Shows" } else { "Movies" };
            [format!("{what} with {}", of("person")), "Filter titles".into(), format!("No {what} for {}", of("person")), String::new()]
        }
        "seasons" => [of("show").into(), "Filter seasons".into(), "No Seasons".into(), String::new()],
        _ => [format!("{} · Season {}", of("show"), screen["season"]), "Filter episodes".into(), "No Episodes".into(), String::new()],
    }
}

pub fn frame(screen: &Value, view: &mut View) -> Value {
    if screen["kind"] == "people" {
        let mut props = kit::searched(screen, "Search actors and crew");
        props["pagination"] = json!({"hasMore": screen["more"] == true});
        return props;
    }
    let (source, chosen) = (text(screen, "source"), text(screen, "type"));
    let hint = &words(screen)[1];
    let mut props = if screen["server"] == true { kit::searched(screen, hint) } else { json!({"searchBarPlaceholder": hint}) };
    let wide = matches!(source, "up-next" | "episodes");
    (props["columns"], props["aspectRatio"], props["fit"]) = if wide { (json!(3), json!("16/9"), json!("fill")) } else { (json!(5), json!("2/3"), json!("fill")) };
    props["pagination"] = json!({"hasMore": screen["more"] == true});
    let options: &[(&str, &str)] = match source {
        "watchlist" | "history" | "up-next" => &ALL,
        "recommendations" => &ALL[1..],
        "discover" => &DISCOVER,
        _ => &[],
    };
    if !options.is_empty() {
        props["searchBarAccessory"] = view.dropdown("Titles", chosen, "type", options.iter().copied());
    }
    props
}

/// Actions that do not belong to an entry.
fn general(screen: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![kit::refresh(view)];
    if screen["root"] == true {
        ids.push(view.action("Sign Out", "sign-out", Value::Null));
    }
    ids
}

fn links(item: &Value, view: &mut View) -> Vec<String> {
    let own = Some(text(item, "imdb")).filter(|id| !id.is_empty()).unwrap_or(text(&item["show"], "imdb"));
    let mut ids = vec![];
    for (title, url, key) in [("Open in Trakt", media::page(item), "o"), ("Open in IMDb", if own.is_empty() { String::new() } else { media::imdb_page(own) }, "i")] {
        if !url.is_empty() {
            ids.push(view.action(title, "open", url));
            kit::key(view, &["cmd"], key);
        }
    }
    ids
}

/// The actions of a title. `source` is the grid it comes from, `detail` says that its page is open.
fn panel(item: &Value, source: &str, detail: bool, view: &mut View) -> Vec<String> {
    let kind = text(item, "kind");
    let of = json!({"of": media::key(item)});
    let mut ids = vec![];
    let mut add = |view: &mut View, title: &str, verb: &str| ids.push(view.action(title, verb, of.clone()));
    if kind == "season" {
        add(view, "Browse Episodes", "season");
        add(view, "Add to History", "watched");
        ids.extend(links(item, view));
        return ids;
    }
    if kind == "show" {
        add(view, "Browse Seasons", "seasons");
    }
    if !detail {
        add(view, "View Details", "detail");
    }
    if kind == "show" {
        add(view, "Mark First Episode as Watched", "first");
    }
    let mark = if kind == "show" { ("Mark Whole Show as Watched", "Mark Whole Show as Watched on…") } else { ("Mark as Watched", "Mark as Watched on…") };
    if source == "up-next" {
        add(view, mark.0, "watched");
    }
    if kind != "episode" {
        let listed = marks::listed(item);
        if listed != Some(true) {
            add(view, "Add to Watchlist", "add");
        }
        if listed != Some(false) {
            add(view, "Remove from Watchlist", "remove");
        }
    }
    if source != "up-next" {
        add(view, mark.0, "watched");
    }
    add(view, mark.1, "when");
    if kind != "show" {
        // A check-in needs one film or one episode.
        if marks::watching(item) {
            add(view, "Stop Check-In", "check-out");
        } else {
            add(view, "Check In", "check-in");
        }
    }
    let rating = marks::rating(item);
    add(view, &rating.flatten().map_or("Rate…".to_owned(), |rating| format!("Rate… ({rating}/10)")), "rate");
    if rating != Some(None) {
        add(view, "Remove Rating", "unrate");
    }
    if kind == "episode" {
        if source != "episodes" && item["show"]["id"].is_u64() {
            add(view, "Browse Seasons", "seasons");
        }
    } else {
        add(view, "Similar Titles", "related");
        add(view, "Add to List…", "pick");
    }
    if marks::watched(item) != Some(false) || source == "history" {
        add(view, "Remove from History", "unwatch");
    }
    match (source, kind) {
        ("up-next", "episode") => add(view, "Drop Show", "drop"),
        ("up-next", _) if item["playback"].is_u64() => add(view, "Drop Movie", "drop"),
        ("recommendations", _) => add(view, "Not Interested", "not-interested"),
        _ => {}
    }
    ids.extend(links(item, view));
    ids
}

/// A plain grey card for titles without a picture.
fn blank() -> String {
    kit::svg_uri(r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="144" viewBox="0 0 96 144"><rect width="96" height="144" rx="6" fill="#8e8e93" fill-opacity=".25"/><path d="M38 56l24 16-24 16z" fill="#8e8e93"/></svg>"##)
}

fn titles(screen: &Value, view: &mut View) -> (String, Value) {
    let source = text(screen, "source");
    let [name, _, empty, hint] = words(screen);
    let general = general(screen, view);
    let picture = if matches!(source, "up-next" | "episodes") { "wide" } else { "poster" };
    let shown = array(&screen["items"]).iter().filter(|item| !marks::gone(source, &media::key(item)));
    let mut children: Vec<Value> = shown
        .enumerate()
        .map(|(index, item)| {
            let mut ids = panel(item, source, false, view);
            ids.extend(general.iter().cloned());
            let (title, note) = media::label(item, source);
            let address = [text(item, picture), text(item, "poster")].into_iter().find(|url| !url.is_empty()).map_or_else(blank, str::to_owned);
            let id = format!("{}-{index}", media::key(item));
            ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": ui::clean_line(&note, 300), "content": {"source": address}, "actionIds": ids}), vec![])
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("Grid.EmptyView", &empty, &hint, &general));
    }
    (name, ui::node("Grid", frame(screen, view), children))
}

fn detail(screen: &Value, view: &mut View) -> (String, Value) {
    let item = &screen["title"];
    let source = if screen["from"] == "episodes" { "search" } else { text(screen, "from") };
    let ids = panel(item, source, true, view);
    let picture = [text(item, "wide"), text(item, "poster")].into_iter().find(|url| !url.is_empty());
    let mut page = picture.map(|url| format!("![]({url})\n\n")).unwrap_or_default();
    let title = Some(text(item, "title")).filter(|title| !title.is_empty()).unwrap_or("Untitled");
    page += &format!("# {}\n\n", ui::escape_markdown(title));
    if item["kind"] == "episode" {
        page += &format!("**{}**\n\n", ui::escape_markdown(&media::name(item)));
    }
    page += &ui::escape_markdown(text(item, "overview"));
    let mut lines: Vec<Value> = array(&item["facts"]).iter().map(|fact| kit::fact(PAGE, fact[0].as_str().unwrap_or_default(), fact[1].as_str().unwrap_or_default())).collect();
    if let Some(Some(rating)) = marks::rating(item) {
        lines.push(kit::fact(PAGE, "Your Rating", &format!("{rating}/10")));
    }
    if marks::watched(item) == Some(true) {
        lines.push(kit::fact(PAGE, "In Your History", "Yes"));
    }
    lines.push(ui::node(&format!("{PAGE}.Separator"), json!({}), vec![]));
    let imdb = text(item, "imdb");
    let own = [("View on Trakt", media::page(item)), ("View on IMDb", if imdb.is_empty() { String::new() } else { media::imdb_page(imdb) })];
    let others = array(&item["links"]).iter().map(|link| (link[0].as_str().unwrap_or_default(), link[1].as_str().unwrap_or_default().to_owned()));
    for (name, url) in own.into_iter().chain(others).filter(|(_, url)| !url.is_empty()) {
        let shown = url.trim_start_matches("https://").trim_start_matches("www.");
        lines.push(ui::node(&format!("{PAGE}.Link"), json!({"title": name, "text": ui::clean_line(shown, 120), "target": url}), vec![]));
    }
    let mut root = ui::node("Detail", json!({"markdown": page, "actionIds": ids}), vec![]);
    root["metadata"] = ui::node(PAGE, json!({}), lines);
    (media::name(item), root)
}

fn rate(screen: &Value, view: &mut View) -> (String, Value) {
    let item = &screen["title"];
    let own = marks::rating(item).flatten();
    let rows = (1..=10u64).rev().map(|score| {
        let id = view.action("Rate", "score", json!({"of": media::key(item), "rating": score}));
        let mut row = kit::row(&score.to_string(), &format!("{score}/10"), "", "", &[if own == Some(score) { "Your rating" } else { "" }], vec![id]);
        row["props"]["icon"] = json!({"source": if own == Some(score) { "raycast-checkmark" } else { "raycast-star" }, "tintColor": if own == Some(score) { "green" } else { "yellow" }});
        row
    });
    let rows = rows.collect();
    (format!("Rate {}", media::name(item)), ui::node("List", json!({"searchBarPlaceholder": "Choose a rating"}), rows))
}

fn when(screen: &Value, view: &mut View) -> (String, Value) {
    let item = &screen["title"];
    let id = view.submit("Mark as Watched", "watched-on", json!({"of": media::key(item)}));
    let mut options = vec![json!(["other", "On This Day"]), json!(["unknown", "Unknown Date"])];
    if item["kind"] == "episode" {
        options.insert(1, json!(["released", "Release Date"]));
    }
    let day = changes::yesterday(Local::now().date_naive());
    let fields = vec![
        kit::describe("Title", &media::name(item)),
        kit::field("Dropdown", "when", "Watched", screen, "other", json!({"options": options})),
        kit::field("DatePicker", "date", "Day", screen, day, json!({})),
        kit::describe("", "The day only counts for “On This Day”."),
    ];
    ("Mark as Watched".into(), ui::node("Form", json!({"actionIds": [id]}), fields))
}

fn lists(screen: &Value, view: &mut View) -> (String, Value) {
    let picking = screen["kind"] == "pick";
    let create = view.action("Create List", "list-form", json!({"list": null}));
    kit::key(view, &["cmd"], "n");
    let general = general(screen, view);
    let shown = array(&screen["lists"]).iter().filter(|list| !marks::gone("lists", &list["id"].to_string()));
    let mut rows: Vec<Value> = shown
        .map(|list| {
            let of = json!({"list": list["id"]});
            let mut ids = if picking { vec![view.action("Add to This List", "list-add", of.clone())] } else { vec![view.action("View Items", "list-open", of.clone())] };
            ids.push(create.clone());
            if !picking {
                ids.push(view.action("Edit List", "list-form", of.clone()));
                kit::key(view, &["cmd"], "e");
                ids.push(view.action("Delete List", "list-delete", of));
                kit::key(view, &["ctrl"], "x");
            }
            ids.extend(general.iter().cloned());
            let privacy = text(list, "privacy");
            let privacy = PRIVACY.iter().find(|(value, _)| *value == privacy).map_or(privacy, |(_, title)| title);
            let count = kit::plural(usize::try_from(list["count"].as_u64().unwrap_or(0)).unwrap_or(0), "title");
            kit::row(&list["id"].to_string(), text(list, "name"), text(list, "description"), "raycast-folder", &[&count, privacy], ids)
        })
        .collect();
    if rows.is_empty() {
        let ids: Vec<String> = [create].into_iter().chain(general).collect();
        rows.push(ui::empty("List.EmptyView", "No Personal Lists", "Create the first one with “Create List”.", &ids));
    }
    let title = if picking { format!("Add {} to a List", media::name(&screen["title"])) } else { "Lists".into() };
    (title, ui::node("List", json!({"searchBarPlaceholder": "Filter your lists"}), rows))
}

/// A title as a row; its first actions differ from list to list.
fn row(item: &Value, id: &str, notes: &[&str], ids: Vec<String>) -> Value {
    let (title, note) = match text(item, "kind") {
        "season" => (media::name(item), media::label(item, "").1),
        _ => media::label(item, ""),
    };
    let mut row = kit::row(id, &title, &note, "", notes, ids);
    let poster = text(item, "poster");
    row["props"]["icon"] = json!({"source": if poster.is_empty() { "raycast-circle" } else { poster }});
    row
}

fn entries(screen: &Value, view: &mut View) -> (String, Value) {
    let (list, general) = (&screen["list"], general(screen, view));
    let place = format!("list {}", list["id"]);
    let shown = array(&screen["items"]).iter().filter(|item| !marks::gone(&place, &media::key(item)));
    let mut rows: Vec<Value> = shown
        .enumerate()
        .map(|(index, item)| {
            let of = json!({"of": media::key(item)});
            let mut ids = if item["kind"] == "season" { vec![] } else { vec![view.action("View Details", "detail", of.clone())] };
            ids.push(view.action("Remove from List", "list-remove", of));
            kit::key(view, &["ctrl"], "x");
            ids.extend(links(item, view));
            ids.extend(general.iter().cloned());
            row(item, &format!("{}-{index}", media::key(item)), &[], ids)
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "This List Is Empty", "Add titles with “Add to List…” from a search.", &general));
    }
    let props = json!({"searchBarPlaceholder": "Filter this list", "pagination": {"hasMore": screen["more"] == true}});
    (text(list, "name").into(), ui::node("List", props, rows))
}

fn list_form(screen: &Value, view: &mut View) -> (String, Value) {
    let list = &screen["list"];
    let id = view.submit(if list.is_object() { "Save List" } else { "Create List" }, "list-save", Value::Null);
    let privacy: Vec<Value> = PRIVACY.iter().map(|(value, title)| json!([value, title])).collect();
    let chosen = Some(text(list, "privacy")).filter(|value| !value.is_empty()).unwrap_or("private");
    let fields = vec![
        kit::field("TextField", "name", "Name", screen, text(list, "name"), json!({"placeholder": "Films for the winter"})),
        kit::field("TextArea", "description", "Description", screen, text(list, "description"), json!({})),
        kit::field("Dropdown", "privacy", "Who Can See It", screen, chosen, json!({"options": privacy})),
    ];
    (if list.is_object() { "Edit List" } else { "Create List" }.into(), ui::node("Form", json!({"actionIds": [id]}), fields))
}

fn dropped(screen: &Value, view: &mut View) -> (String, Value) {
    let general = general(screen, view);
    let shown = array(&screen["items"]).iter().filter(|item| !marks::gone("dropped", &media::key(item)));
    let mut rows: Vec<Value> = shown
        .map(|item| {
            let of = json!({"of": media::key(item)});
            let mut ids = vec![view.action("Restore", "restore", of.clone()), view.action("Browse Seasons", "seasons", of)];
            ids.extend(links(item, view));
            ids.extend(general.iter().cloned());
            row(item, &media::key(item), &[text(item, "hidden")], ids)
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Dropped Shows", "Shows you drop from Continue Watching appear here.", &general));
    }
    ("Dropped Shows".into(), ui::node("List", json!({"searchBarPlaceholder": "Filter dropped shows"}), rows))
}

fn calendar(screen: &Value, view: &mut View) -> (String, Value) {
    let general = general(screen, view);
    let mut sections = vec![];
    if let Some(missing) = screen["missing"].as_str() {
        let mut row = kit::row("missing", "The Calendar Is Incomplete", missing, "", &[], general.clone());
        row["props"]["icon"] = json!({"source": "raycast-warning", "tintColor": "orange"});
        sections.push(ui::section("Notice", vec![row]));
    }
    for day in array(&screen["days"]) {
        let date = NaiveDate::parse_from_str(text(day, "date"), "%Y-%m-%d").map(|date| date.format("%A, %B %-d").to_string());
        let rows = array(&day["entries"]).iter().enumerate().map(|(index, entry)| {
            let item = &entry["item"];
            let mut ids = if item["kind"] == "episode" { vec![view.action("Browse Seasons", "seasons", json!({"of": media::key(item)}))] } else { vec![] };
            ids.extend(links(item, view));
            ids.extend(general.iter().cloned());
            let time = if item["kind"] == "episode" { text(entry, "order") } else { "Release" };
            row(item, &format!("{}-{}-{index}", text(day, "date"), media::key(item)), &[time], ids)
        });
        sections.push(ui::section(&date.unwrap_or_default(), rows.collect()));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "Nothing Coming Up", "Shows you watch and titles on your watchlist appear here.", &general));
    }
    let accessory = view.dropdown("Period", text(screen, "type"), "type", PERIODS.into_iter());
    ("Calendar".into(), ui::node("List", json!({"searchBarPlaceholder": "Filter upcoming episodes and movies", "searchBarAccessory": accessory}), sections))
}

fn people(screen: &Value, view: &mut View) -> (String, Value) {
    let general = general(screen, view);
    let mut rows: Vec<Value> = array(&screen["people"])
        .iter()
        .enumerate()
        .map(|(index, person)| {
            let mut ids = vec![];
            for (title, kind) in [("Movies", "movie"), ("Shows", "show")] {
                ids.push(view.action(title, "list-person", json!({"person": person["id"], "type": kind})));
            }
            let slug = text(person, "slug");
            if !slug.is_empty() && slug.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) {
                ids.push(view.action("Open in Trakt", "open", format!("https://{}/people/{slug}", super::api::HOST)));
            }
            ids.extend(general.iter().cloned());
            kit::row(&format!("{}-{index}", person["id"]), text(person, "name"), "", "raycast-person", &[text(person, "known")], ids)
        })
        .collect();
    if rows.is_empty() {
        let (title, message) = if text(screen, "query").trim().is_empty() { ("Search Actors and Crew", "Type a name.") } else { ("No One Found", "Try another spelling.") };
        rows.push(ui::empty("List.EmptyView", title, message, &general));
    }
    ("People".into(), ui::node("List", frame(screen, view), rows))
}

fn sign_in(screen: &Value, view: &mut View) -> (String, Value) {
    let access = &screen["access"];
    let apps = signin::apps_page();
    match text(access, "state") {
        "setup" => {
            let ids = [view.submit("Continue", "client", Value::Null), view.action("Open Your Trakt Apps", "open", apps.as_str()), kit::copy(view, "Copy Redirect URI", signin::REDIRECT, "Redirect URI Copied")];
            let steps = format!("1. Open {apps} and create an app. Any name will do.\n2. As redirect URI enter {}\n3. Copy the client ID of the app and paste it here.", signin::REDIRECT);
            let mut fields = vec![
                kit::describe("Connect Trakt", &steps),
                kit::field("TextField", "client", "Client ID", screen, "", json!({"placeholder": "The long text from your app"})),
                kit::describe("", "The client secret is not needed. Tezbar keeps the sign-in protected on this computer."),
            ];
            if !text(access, "reason").is_empty() {
                fields.insert(0, kit::describe("Sign In Again", text(access, "reason")));
            }
            ("Connect Trakt".into(), ui::node("Form", json!({"actionIds": ids}), fields))
        }
        "waiting" => {
            let (code, url) = (text(access, "code"), text(access, "url"));
            let ids = [view.action("Open Trakt", "open", url), kit::copy(view, "Copy Code", code, "Code Copied"), view.action("Check Now", "check", Value::Null), view.action("Cancel", "cancel", Value::Null)];
            let page = format!("# {}\n\nOpen {} and enter this code. This page goes on by itself after that.", ui::escape_markdown(code), ui::escape_markdown(url));
            ("Sign In to Trakt".into(), ui::node("Detail", json!({"markdown": page, "actionIds": ids}), vec![]))
        }
        _ => {
            let ids = [view.action("Sign In", "sign-in", Value::Null), view.action("Use Another Client ID", "forget", Value::Null)];
            let page = "# Sign In to Trakt\n\nTrakt gives you a short code that you enter in the browser.";
            ("Sign In to Trakt".into(), ui::node("Detail", json!({"markdown": page, "actionIds": ids}), vec![]))
        }
    }
}

pub fn draw(screen: &Value, view: &mut View) -> (String, Value) {
    if screen["access"].is_object() {
        return sign_in(screen, view);
    }
    match text(screen, "kind") {
        "detail" => detail(screen, view),
        "rate" => rate(screen, view),
        "when" => when(screen, view),
        "lists" | "pick" => lists(screen, view),
        "entries" => entries(screen, view),
        "list-form" => list_form(screen, view),
        "dropped" => dropped(screen, view),
        "calendar" => calendar(screen, view),
        "people" => people(screen, view),
        _ => titles(screen, view),
    }
}
