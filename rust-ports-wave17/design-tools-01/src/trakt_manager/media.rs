//! Movies, shows, seasons and episodes in one shape, whatever part of Trakt they come from.
//!
//! An item is `{kind, id, title, note, at, poster, wide, overview, facts, links, slug, imdb, show, ...}`.
//! Its key, such as "movie:12", names it in actions.
use super::api::HOST;
use crate::kit::{self, array, text};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

pub fn id(raw: &Value) -> Option<u64> {
    raw["ids"]["trakt"].as_u64()
}

pub fn key(item: &Value) -> String {
    format!("{}:{}", text(item, "kind"), item["id"])
}

/// A moment as Trakt writes it, in the user's time zone.
pub fn local(raw: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(raw.trim()).ok().map(|at| at.with_timezone(&Local))
}

pub fn moment(raw: &str) -> Option<String> {
    local(raw).map(|at| at.format("%b %-d, %Y %H:%M").to_string())
}

fn day(raw: &str) -> Option<String> {
    let date = NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").ok().or_else(|| local(raw).map(|at| at.date_naive()))?;
    Some(date.format("%b %-d, %Y").to_string())
}

fn length(minutes: u64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, rest) => format!("{rest}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, rest) => format!("{hours}h {rest}m"),
    }
}

/// "S1E2" as Trakt shows it.
pub fn code(episode: &Value) -> String {
    format!("S{}E{}", episode["season"].as_u64().unwrap_or(0), episode["number"].as_u64().unwrap_or(0))
}

/// The first picture of the first kind that has one. Trakt leaves out the "https://".
fn picture(images: &[&Value], kinds: &[&str]) -> String {
    let found = kinds.iter().flat_map(|kind| images.iter().map(move |all| &all[*kind][0])).find_map(|raw| raw.as_str().filter(|raw| !raw.is_empty()));
    let address = found.map(|raw| if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") });
    address.and_then(|raw| web::safe_link(&raw)).filter(|url| url.starts_with("https://")).unwrap_or_default()
}

/// A part of an address on Trakt; anything else would lead to another page.
fn slug(raw: &Value) -> &str {
    let slug = text(&raw["ids"], "slug");
    if slug.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) { slug } else { "" }
}

fn imdb(raw: &Value) -> &str {
    let id = text(&raw["ids"], "imdb");
    if id.chars().all(|c| c.is_ascii_alphanumeric()) { id } else { "" }
}

pub fn imdb_page(id: &str) -> String {
    format!("https://www.imdb.com/title/{id}")
}

/// Where an item is on Trakt, if Trakt told its name in addresses.
pub fn page(item: &Value) -> String {
    let show = &item["show"];
    let (kind, name) = if text(item, "kind") == "movie" { ("movies", text(item, "slug")) } else { ("shows", if show.is_object() { text(show, "slug") } else { text(item, "slug") }) };
    if name.is_empty() {
        return String::new();
    }
    let base = format!("https://{HOST}/{kind}/{name}");
    match text(item, "kind") {
        "season" => format!("{base}/seasons/{}", item["season"]),
        "episode" => format!("{base}/seasons/{}/episodes/{}", item["season"], item["number"]),
        _ => base,
    }
}

fn facts(kind: &str, raw: &Value, show: &Value) -> Vec<Value> {
    let number = |value: &Value| value.as_u64().filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
    let word = |name: &str| text(raw, name).to_owned();
    let date = |name: &str| day(text(raw, name)).unwrap_or_default();
    let rating = raw["rating"].as_f64().filter(|r| *r > 0.0).map(|r| format!("{r:.1}/10")).unwrap_or_default();
    let runtime = raw["runtime"].as_u64().filter(|n| *n > 0).map(length).unwrap_or_default();
    let genres = |raw: &Value| kit::strings(&raw["genres"]).join(", ");
    let mut lines = vec![];
    if kind == "episode" {
        lines.extend([("First Aired", moment(text(raw, "first_aired")).unwrap_or_default()), ("Runtime", runtime), ("Rating", rating), ("Votes", number(&raw["votes"]))]);
        lines.extend([("Absolute Number", number(&raw["number_abs"])), ("Type", Some(word("episode_type")).filter(|t| t != "standard").unwrap_or_default().replace('_', " "))]);
        lines.extend([("Show", text(show, "title").to_owned()), ("Year", number(&show["year"])), ("Genres", genres(show)), ("Network", text(show, "network").to_owned())]);
    } else {
        lines.extend([("Year", number(&raw["year"])), ("Tagline", word("tagline")), ("Status", word("status")), ("Network", word("network")), ("Released", date("released"))]);
        lines.extend([("First Aired", date("first_aired")), ("Runtime", runtime), ("Certification", word("certification")), ("Genres", genres(raw))]);
        lines.extend([("Language", word("language")), ("Country", word("country")), ("Rating", rating), ("Votes", number(&raw["votes"])), ("Last Updated", date("updated_at"))]);
    }
    lines.into_iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| json!([name, ui::clean_line(&value, 500)])).collect()
}

/// The item in an entry of any list. `wanted` is the kind of entries that do not say it themselves.
pub fn item(wanted: &str, raw: &Value) -> Option<Value> {
    let next = &raw["progress"]["next_episode"];
    let (kind, core) = [("movie", &raw["movie"]), ("episode", &raw["episode"]), ("episode", next), ("season", &raw["season"]), ("show", &raw["show"])]
        .into_iter()
        .find(|(_, core)| core.is_object())
        .unwrap_or((wanted, raw));
    let show = &raw["show"];
    let part = matches!(kind, "episode" | "season");
    let pictures = [&core["images"], &show["images"]];
    let moments = [text(raw, "watched_at"), text(raw, "listed_at"), text(raw, "paused_at"), text(&raw["progress"], "last_watched_at")];
    let at = moments.into_iter().find(|at| !at.is_empty()).unwrap_or_default();
    let mut item = json!({
        "kind": kind, "id": id(core)?, "title": ui::clean_line(text(core, "title"), 300), "year": core["year"].as_u64(),
        "slug": slug(core), "imdb": imdb(core), "poster": picture(&if part { [pictures[1], pictures[0]] } else { pictures }, &["poster"]),
        "wide": picture(&pictures, &["screenshot", "fanart", "thumb", "banner"]),
        "overview": ui::bounded(text(core, "overview"), 4000), "facts": facts(kind, core, show),
        "at": at,
    });
    if part {
        item["season"] = json!(if kind == "season" { core["number"].as_u64() } else { core["season"].as_u64() }.unwrap_or(0));
        item["number"] = json!(core["number"].as_u64().unwrap_or(0));
        item["episodes"] = json!(core["episode_count"].as_u64());
        if show.is_object() {
            item["show"] = parent(show);
        }
    }
    let links = [("Watch Trailer", text(core, "trailer")), ("Official Website", text(core, "homepage"))];
    item["links"] = links.iter().filter_map(|(name, url)| Some(json!([name, web::safe_link(url)?]))).collect();
    let watched = moment(text(raw, "watched_at")).map(|at| json!(["Watched", at]));
    let paused = raw["progress"].as_f64().zip(raw["id"].as_u64());
    if let Some((percent, playback)) = paused.filter(|_| kind == "movie") {
        item["playback"] = json!(playback);
        item["note"] = json!(match core["runtime"].as_u64().filter(|n| *n > 0) {
            // At least a minute, or the entry would look finished.
            Some(runtime) => format!("{} · {} left", length(runtime), length(((runtime as f64 * (1.0 - percent / 100.0)).round() as u64).max(1))),
            None => format!("{:.0}% left", (100.0 - percent).clamp(0.0, 100.0)),
        });
    }
    if let Some((aired, done)) = raw["progress"]["aired"].as_u64().zip(raw["progress"]["completed"].as_u64()) {
        item["left"] = json!(kit::plural(usize::try_from(aired.saturating_sub(done)).unwrap_or(0), "episode"));
    }
    for (name, word) in [("watchers", "watching"), ("list_count", "lists")] {
        if let Some(count) = raw[name].as_u64() {
            item["note"] = json!(format!("{count} {word}"));
        }
    }
    if let (Some(watched), Some(facts)) = (watched, item["facts"].as_array_mut()) {
        facts.push(watched);
    }
    Some(item)
}

/// What an episode or a season has to know about its show.
pub fn parent(show: &Value) -> Value {
    json!({"id": id(show), "title": ui::clean_line(text(show, "title"), 300), "slug": slug(show), "imdb": imdb(show)})
}

/// The same from the item of a show.
pub fn parent_of(item: &Value) -> Value {
    json!({"id": item["id"], "title": item["title"], "slug": item["slug"], "imdb": item["imdb"]})
}

/// Title and second line of an item in a grid of `source`.
pub fn label(item: &Value, source: &str) -> (String, String) {
    let (title, note) = (text(item, "title"), text(item, "note"));
    match text(item, "kind") {
        "season" => {
            let name = if item["season"] == 0 { "Specials".to_owned() } else { format!("Season {}", item["season"]) };
            (name, item["episodes"].as_u64().map(|n| kit::plural(usize::try_from(n).unwrap_or(0), "episode")).unwrap_or_default())
        }
        "episode" => {
            let title = if title.is_empty() { "Untitled" } else { title };
            let show = text(&item["show"], "title");
            match source {
                "episodes" => (title.into(), format!("Episode {}", item["number"])),
                "search" => (title.into(), format!("{show} · {}", code(item))),
                _ => {
                    let left = item["left"].as_str().map(|left| format!(" · {left} left")).unwrap_or_default();
                    (show.into(), format!("{} · {title}{left}", code(item)))
                }
            }
        }
        _ => (title.into(), if note.is_empty() { item["year"].as_u64().map(|year| year.to_string()).unwrap_or_default() } else { note.into() }),
    }
}

/// How an item is named in questions and messages.
pub fn name(item: &Value) -> String {
    match text(item, "kind") {
        "episode" => format!("{} {}", text(&item["show"], "title"), code(item)).trim().to_owned(),
        "season" => format!("{} {}", text(&item["show"], "title"), label(item, "").0).trim().to_owned(),
        _ => text(item, "title").to_owned(),
    }
}

/// Newest first. Items older than the end of a list that goes on are held back, because the next
/// part of that list may contain newer ones. `ends` are the last moments of the unfinished lists.
pub fn merge(mut items: Vec<Value>, ends: &[String]) -> (Vec<Value>, Vec<Value>) {
    items.sort_by(|a, b| text(b, "at").cmp(text(a, "at")));
    let border = ends.iter().max().cloned().unwrap_or_default();
    items.into_iter().partition(|item| text(item, "at") >= border.as_str())
}

/// The titles somebody worked on, newest first, each once with every role.
pub fn credits(raw: &Value, kind: &str) -> Vec<Value> {
    let mut found: Vec<(Value, Vec<String>)> = vec![];
    let mut add = |entry: &Value, roles: Vec<String>| {
        let Some(item) = item(kind, &entry[kind]) else { return };
        let at = found.iter().position(|(known, _)| known["id"] == item["id"]).unwrap_or(found.len());
        if at == found.len() {
            found.push((item, vec![]));
        }
        for role in roles {
            if !role.is_empty() && !found[at].1.contains(&role) {
                found[at].1.push(role);
            }
        }
    };
    for entry in array(&raw["cast"]) {
        let characters = kit::strings(&entry["characters"]).into_iter().filter(|c| !c.is_empty()).collect::<Vec<_>>().join(", ");
        add(entry, vec![if characters.is_empty() { "Cast".into() } else { format!("as {characters}") }]);
    }
    for entry in raw["crew"].as_object().into_iter().flatten().flat_map(|(_, department)| array(department)) {
        add(entry, kit::strings(&entry["jobs"]));
    }
    found.sort_by_key(|(item, _)| std::cmp::Reverse(item["year"].as_u64()));
    let finish = |(mut item, roles): (Value, Vec<String>)| {
        item["note"] = json!(ui::clean_line(&roles.join(" · "), 300));
        item
    };
    found.into_iter().map(finish).collect()
}

/// The days of the calendar, from today on.
pub struct Window {
    pub first: NaiveDate,
    pub last: NaiveDate,
    /// The same days as Trakt counts them: a UTC date and a number of days.
    pub start: String,
    pub days: String,
}

/// `range` is a number of days, or "week" for the rest of this week.
pub fn window(range: &str, today: NaiveDate) -> Window {
    let days = range.parse::<u64>().unwrap_or(7 - u64::from(today.weekday().num_days_from_monday())).clamp(1, 32);
    let last = today.checked_add_days(Days::new(days - 1)).unwrap_or(today);
    let utc = |date: NaiveDate, time: NaiveTime| {
        let naive = date.and_time(time);
        Local.from_local_datetime(&naive).earliest().map_or(naive.date(), |at| at.with_timezone(&Utc).date_naive())
    };
    let start = utc(today, NaiveTime::MIN);
    let end = utc(last, NaiveTime::from_hms_opt(23, 59, 59).unwrap_or(NaiveTime::MIN));
    // Trakt answers for at most 33 days, which is enough for 32 local ones.
    let count = (end - start).num_days().clamp(0, 32) + 1;
    Window { first: today, last, start: start.format("%Y-%m-%d").to_string(), days: count.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show() -> Value {
        json!({"title": "Шоу", "year": 2020, "ids": {"trakt": 7, "slug": "sho", "imdb": "tt7"}, "images": {"poster": ["media.trakt.tv/p.webp"], "fanart": ["media.trakt.tv/f.webp"]}})
    }

    #[test]
    fn every_kind_of_entry_becomes_an_item() {
        let movie = json!({"id": 99, "progress": 50.0, "paused_at": "2026-01-02T00:00:00.000Z", "movie": {"title": "Film", "year": 2001, "runtime": 100, "ids": {"trakt": 1, "slug": "film-2001", "imdb": "tt1"}, "homepage": "javascript:1", "trailer": "https://youtube.com/watch?v=1"}});
        let film = item("x", &movie).unwrap();
        assert_eq!((key(&film), text(&film, "note"), film["playback"].as_u64()), ("movie:1".into(), "1h 40m · 50m left", Some(99)));
        assert_eq!((film["links"].as_array().unwrap().len(), page(&film)), (1, "https://trakt.tv/movies/film-2001".into()));
        let next = json!({"show": show(), "progress": {"aired": 10, "completed": 9, "last_watched_at": "2026-01-01T00:00:00.000Z", "next_episode": {"season": 1, "number": 10, "title": "Конец", "ids": {"trakt": 70}}}});
        let episode = item("show", &next).unwrap();
        assert_eq!(label(&episode, "up-next"), ("Шоу".into(), "S1E10 · Конец · 1 episode left".into()));
        assert_eq!(label(&episode, "search"), ("Конец".into(), "Шоу · S1E10".into()));
        assert_eq!((text(&episode, "poster"), text(&episode, "wide")), ("https://media.trakt.tv/p.webp", "https://media.trakt.tv/f.webp"));
        assert_eq!((page(&episode), name(&episode)), ("https://trakt.tv/shows/sho/seasons/1/episodes/10".into(), "Шоу S1E10".into()));
        let plain = item("show", &show()).unwrap();
        assert_eq!((label(&plain, ""), page(&plain)), (("Шоу".into(), "2020".into()), "https://trakt.tv/shows/sho".into()));
        assert_eq!(label(&item("season", &json!({"number": 0, "episode_count": 1, "ids": {"trakt": 3}})).unwrap(), ""), ("Specials".into(), "1 episode".into()));
        for junk in [json!(null), json!("x"), json!({"movie": {}}), json!({"ids": {"trakt": "1"}}), json!([])] {
            assert!(item("movie", &junk).is_none(), "{junk}");
        }
        let odd = item("movie", &json!({"title": "../x", "ids": {"trakt": 1, "slug": "../x"}, "images": {"poster": ["javascript://1"]}, "released": "soon"})).unwrap();
        assert_eq!((page(&odd), text(&odd, "poster"), array(&odd["facts"]).len()), (String::new(), "", 0));
    }

    #[test]
    fn two_lists_are_merged_in_order() {
        let at = |at: &str| json!({"at": at});
        let (shown, held) = merge(vec![at("3"), at("1"), at("5"), at("2")], &["2".into(), "1".into()]);
        assert_eq!((shown, held), (vec![at("5"), at("3"), at("2")], vec![at("1")]));
        assert_eq!(merge(vec![at("1")], &[]).0.len(), 1);
    }

    #[test]
    fn credits_are_joined() {
        let film = |id: u64, year: u64| json!({"title": "F", "year": year, "ids": {"trakt": id}});
        let raw = json!({"cast": [{"characters": ["A", "B"], "movie": film(1, 2000)}, {"characters": [], "movie": film(2, 2010)}, {"movie": null}],
            "crew": {"directing": [{"jobs": ["Director"], "movie": film(1, 2000)}], "production": null}});
        let notes: Vec<_> = credits(&raw, "movie").iter().map(|item| (item["id"].as_u64().unwrap(), text(item, "note").to_owned())).collect();
        assert_eq!(notes, [(2, "Cast".into()), (1, "as A, B · Director".into())]);
        assert!(credits(&json!([]), "show").is_empty());
    }

    #[test]
    fn the_calendar_covers_whole_local_days() {
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        // December 25, 2026 is a Friday.
        assert_eq!((window("week", day(25)).last, window("week", day(27)).last, window("7", day(1)).last), (day(27), day(27), day(7)));
        let long = window("32", day(1));
        assert!((32..=33).contains(&long.days.parse::<u32>().unwrap()));
        assert!(long.start == "2026-12-01" || long.start == "2026-11-30");
    }

    #[test]
    fn times_are_readable() {
        assert_eq!((length(45), length(60), length(125)), ("45m".into(), "1h".into(), "2h 5m".into()));
        assert!(moment("2026-01-02T03:04:05.000Z").unwrap().contains("2026") && moment("soon").is_none());
        assert_eq!(day("2026-01-02").unwrap(), "Jan 2, 2026");
    }
}
