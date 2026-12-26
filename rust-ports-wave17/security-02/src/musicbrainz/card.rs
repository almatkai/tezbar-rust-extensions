//! Turns an answer of MusicBrainz into a small page: text, facts, links to other pages and values
//! to copy. Only this is kept, never the whole answer.
use super::{service::SITE, Kind};
use crate::kit::{array, count, text, Fact};
use chrono::Datelike;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_port_kit::ui::{clean_line, escape_markdown};

/// Lines of one list in the text, and links to other pages.
const LINES: usize = 300;
const LINKS: usize = 200;

pub fn duration(value: &Value) -> String {
    value.as_u64().map(|ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)).unwrap_or_default()
}

/// The artists of something as they are printed on it.
pub fn credit(entity: &Value) -> String {
    let parts = array(&entity["artist-credit"]).iter().map(|part| format!("{}{}", text(part, "name"), text(part, "joinphrase")));
    let all: String = parts.collect();
    if all.trim().is_empty() { "Unknown Artist".into() } else { all }
}

pub fn formats(entity: &Value) -> String {
    let mut seen = BTreeSet::new();
    array(&entity["media"]).iter().map(|medium| text(medium, "format")).filter(|format| !format.is_empty() && seen.insert(*format)).collect::<Vec<_>>().join(", ")
}

pub fn tracks(entity: &Value) -> String {
    let media = array(&entity["media"]);
    let total: u64 = media.iter().filter_map(|medium| medium["track-count"].as_u64()).fold(0, u64::saturating_add);
    if media.is_empty() { String::new() } else { count(usize::try_from(total).unwrap_or(usize::MAX), "track") }
}

/// "1990-05 (34 years ago)" for a whole or partial date.
fn aged(date: &str, today: chrono::NaiveDate) -> String {
    let mut parts = date.split('-').map(|part| part.parse::<u32>().ok());
    let year = parts.next().flatten().and_then(|year| i32::try_from(year).ok());
    let (month, day) = (parts.next().flatten().unwrap_or(1), parts.next().flatten().unwrap_or(1));
    let Some(year) = year else { return date.to_owned() };
    let years = today.year().saturating_sub(year) - i32::from((today.month(), today.day()) < (month, day));
    match usize::try_from(years) {
        Ok(years) if years > 0 => format!("{date} ({} ago)", count(years, "year")),
        _ => date.to_owned(),
    }
}

fn genres(entity: &Value) -> Vec<String> {
    let mut genres: Vec<&Value> = array(&entity["genres"]).iter().collect();
    genres.sort_by_key(|genre| std::cmp::Reverse(genre["count"].as_i64().unwrap_or_default()));
    genres.iter().map(|genre| text(genre, "name")).filter(|name| !name.is_empty()).take(5).map(str::to_owned).collect()
}

/// "LC-00193".
fn label_code(entity: &Value) -> String {
    entity["label-code"].as_u64().map(|code| format!("LC-{code:05}")).unwrap_or_default()
}

fn strings(value: &Value) -> Vec<&str> {
    array(value).iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).take(20).collect()
}

/// The page while it is put together.
struct Card {
    lines: Vec<String>,
    facts: Vec<Value>,
    go: Vec<Value>,
    copy: Vec<Value>,
}

impl Card {
    fn new(entity: &Value, title: &str) -> Self {
        let mut lines = vec![format!("# {}", escape_markdown(&clean_line(title, 1000))), String::new()];
        let note = text(entity, "disambiguation");
        if !note.is_empty() {
            lines.extend([format!("*{}*", escape_markdown(&clean_line(note, 1000))), String::new()]);
        }
        Self { lines, facts: vec![], go: vec![], copy: vec![] }
    }

    fn fact(&mut self, title: &str, value: &str) {
        self.facts.push(json!(["label", title, clean_line(value, 1000)]));
    }

    fn tags(&mut self, title: &str, tags: Vec<String>) {
        self.facts.push(json!(["tags", title, tags]));
    }

    fn line(&mut self) {
        self.facts.push(json!(["line"]));
    }

    /// Codes like the ISNI: shown, and each of them to copy.
    fn codes(&mut self, title: &str, value: &Value) {
        let codes = strings(value);
        self.fact(title, &codes.join(", "));
        self.copy.extend(codes.iter().map(|code| json!([format!("Copy {title}: {}", clean_line(code, 100)), clean_line(code, 100)])));
    }

    /// A link to the page of another entry. The same entry appears once.
    fn link(&mut self, kind: Kind, entity: &Value, note: &str) {
        let (id, name) = (text(entity, "id"), clean_line(text(entity, kind.name_key()), 300));
        let known = self.go.iter().any(|link| link["id"] == id);
        if known || self.go.len() >= LINKS || !super::is_id(id) || name.is_empty() {
            return;
        }
        let title = format!("View {}: {name}{}", kind.label(), if note.is_empty() { String::new() } else { format!(" ({})", clean_line(note, 100)) });
        self.go.push(json!({"title": title, "kind": kind.id(), "id": id, "name": name}));
    }

    fn list(&mut self, title: &str, rows: Vec<String>) {
        if rows.is_empty() {
            return;
        }
        let more = rows.len().saturating_sub(LINES);
        self.lines.extend([format!("## {title}"), String::new()]);
        self.lines.extend(rows.into_iter().take(LINES));
        if more > 0 {
            self.lines.push(format!("- and {more} more on MusicBrainz"));
        }
        self.lines.push(String::new());
    }

    fn picture(&mut self, cover: Option<&str>) {
        self.lines.extend(cover.map(|url| format!("![Cover]({url})\n")));
    }

    fn summary(&mut self, summary: Option<&(String, String)>) {
        if let Some((extract, url)) = summary {
            self.lines.push(format!("{}\n\n*[Read more on Wikipedia]({url})*\n", escape_markdown(extract)));
        }
    }

    fn aliases(&mut self, entity: &Value) {
        let mut seen = BTreeSet::new();
        let names = array(&entity["aliases"]).iter().map(|alias| text(alias, "name")).filter(|name| !name.is_empty() && seen.insert(*name));
        let names: Vec<String> = names.take(LINES).map(|name| escape_markdown(&clean_line(name, 300))).collect();
        if !names.is_empty() {
            self.lines.extend(["## Aliases".into(), String::new(), names.join(", "), String::new()]);
        }
    }
}

/// What other services know about an entry.
#[derive(Default)]
pub struct More {
    pub summary: Option<(String, String)>,
    pub cover: Option<String>,
    pub discography: Vec<Value>,
}

fn line(text: &str) -> String {
    escape_markdown(&clean_line(text, 600))
}

/// " (a, b)", or nothing.
fn brackets(parts: &[&str], between: &str) -> String {
    let parts: Vec<String> = parts.iter().filter(|part| !part.is_empty()).map(|part| line(part)).collect();
    if parts.is_empty() { String::new() } else { format!(" ({})", parts.join(between)) }
}

fn artist(card: &mut Card, it: &Value, more: &More, today: chrono::NaiveDate) {
    let (begun, from, ended) = match text(it, "type") {
        "Group" => ("Founded", "Founded In", "Disbanded"),
        "Person" => ("Born", "Born In", "Died"),
        _ => ("Started", "Origin", "Ended"),
    };
    let (first, area) = (text(&it["begin-area"], "name"), text(&it["area"], "name"));
    let origin: Vec<&str> = [first, if area == first { "" } else { area }].into_iter().filter(|place| !place.is_empty()).collect();
    card.fact("Type", text(it, "type"));
    card.fact("Gender", text(it, "gender"));
    card.fact(begun, &aged(text(&it["life-span"], "begin"), today));
    card.fact(ended, &aged(text(&it["life-span"], "end"), today));
    card.fact(from, &origin.join(", "));
    card.tags("Genres", genres(it));
    card.codes("ISNI", &it["isnis"]);
    card.codes("IPI", &it["ipis"]);
    card.summary(more.summary.as_ref());
    // Live albums, compilations and the like have a second type.
    let mut own: Vec<&Value> = more.discography.iter().filter(|group| array(&group["secondary-types"]).is_empty()).collect();
    own.sort_by(|a, b| text(b, "first-release-date").cmp(text(a, "first-release-date")));
    let rows = own.iter().map(|group| {
        let year: String = text(group, "first-release-date").chars().take(4).collect();
        let year = if year.is_empty() { "?".into() } else { line(&year) };
        format!("- **{year}** {}{}", line(text(group, "title")), brackets(&[&text(group, "primary-type").to_lowercase()], ""))
    });
    let rows = rows.collect();
    card.list("Discography", rows);
    for group in own {
        card.link(Kind::ReleaseGroup, group, "");
    }
}

fn release(card: &mut Card, it: &Value, more: &More) {
    let packaging = Some(text(it, "packaging")).filter(|packaging| *packaging != "None").unwrap_or_default();
    let labels = array(&it["label-info"]).iter().map(|info| {
        let number = Some(text(info, "catalog-number")).filter(|number| !number.is_empty() && *number != "[none]");
        format!("{} {}", text(&info["label"], "name"), number.map(|number| format!("({number})")).unwrap_or_default()).trim().to_owned()
    });
    let labels: Vec<String> = labels.filter(|label| !label.is_empty()).collect();
    let format: Vec<String> = [formats(it), tracks(it)].into_iter().filter(|part| !part.is_empty()).collect();
    card.fact("Type", text(&it["release-group"], "primary-type"));
    card.fact("Artist", &credit(it));
    card.fact("Status", text(it, "status"));
    card.fact("Date", text(it, "date"));
    card.fact("Country", text(it, "country"));
    card.fact("Barcode", text(it, "barcode"));
    card.fact("Packaging", packaging);
    card.fact("Label", &labels.join(", "));
    card.fact("Format", &format.join(" · "));
    card.fact("Language", text(&it["text-representation"], "language"));
    if !text(it, "barcode").is_empty() {
        card.copy.push(json!(["Copy Barcode", clean_line(text(it, "barcode"), 100)]));
    }
    card.picture(more.cover.as_deref());
    let media = array(&it["media"]);
    let mut rows = vec![];
    for medium in media {
        let kind = Some(text(medium, "format")).filter(|format| !format.is_empty()).unwrap_or("Medium");
        if media.len() > 1 {
            let title = text(medium, "title");
            let title = if title.is_empty() { String::new() } else { format!(": {}", line(title)) };
            rows.push(format!("\n**{} {}{title}**\n", line(kind), medium["position"].as_u64().unwrap_or_default()));
        }
        let songs = array(&medium["tracks"]);
        if songs.is_empty() {
            rows.push(format!("- {}: {}", line(kind), tracks(&json!({"media": [medium]}))));
        }
        rows.extend(songs.iter().map(|song| {
            let place = song["position"].as_u64().unwrap_or_default();
            format!("{place}. {}{}", line(text(song, "title")), brackets(&[&duration(&song["length"])], ""))
        }));
    }
    card.list("Tracks", rows);
    for part in array(&it["artist-credit"]) {
        card.link(Kind::Artist, &part["artist"], "");
    }
    for info in array(&it["label-info"]) {
        card.link(Kind::Label, &info["label"], "");
    }
    card.link(Kind::ReleaseGroup, &it["release-group"], "");
    for song in media.iter().flat_map(|medium| array(&medium["tracks"])) {
        card.link(Kind::Recording, &song["recording"], "");
    }
}

fn recording(card: &mut Card, it: &Value) {
    card.fact("Artist", &credit(it));
    card.fact("Duration", &duration(&it["length"]));
    card.fact("First Released", text(it, "first-release-date"));
    card.codes("ISRC", &it["isrcs"]);
    let releases = array(&it["releases"]);
    let rows = releases.iter().map(|release| format!("- {}{}", line(text(release, "title")), brackets(&[text(release, "date")], "")));
    card.list("Appears On", rows.collect());
    for part in array(&it["artist-credit"]) {
        card.link(Kind::Artist, &part["artist"], "");
    }
    for link in array(&it["relations"]).iter().filter(|link| link["type"] == "performance") {
        card.link(Kind::Work, &link["work"], "");
    }
    for release in releases {
        card.link(Kind::Release, release, "");
    }
}

fn group(card: &mut Card, it: &Value, more: &More) {
    let mut types = vec![text(it, "primary-type")];
    types.extend(strings(&it["secondary-types"]));
    types.retain(|kind| !kind.is_empty());
    let releases = array(&it["releases"]);
    card.fact("Type", &types.join(" + "));
    card.fact("Artist", &credit(it));
    card.fact("First Released", text(it, "first-release-date"));
    card.fact("Releases", &if it["releases"].is_array() { releases.len().to_string() } else { String::new() });
    card.tags("Genres", genres(it));
    card.picture(more.cover.as_deref());
    card.summary(more.summary.as_ref());
    let rows = releases.iter().map(|release| format!("- {}{}", line(text(release, "title")), brackets(&[text(release, "date"), text(release, "country"), text(release, "status")], ", ")));
    card.list("Releases", rows.collect());
    for part in array(&it["artist-credit"]) {
        card.link(Kind::Artist, &part["artist"], "");
    }
    for release in releases {
        card.link(Kind::Release, release, [text(release, "date"), text(release, "country")].join(" ").trim());
    }
}

fn label(card: &mut Card, it: &Value, more: &More, today: chrono::NaiveDate) {
    let country = text(it, "country");
    // The area often only repeats the country.
    let same = array(&it["area"]["iso-3166-1-codes"]).iter().any(|code| code == country);
    let code = label_code(it);
    card.fact("Type", text(it, "type"));
    card.fact("Country", country);
    card.fact("Area", if same { "" } else { text(&it["area"], "name") });
    card.fact("Label Code", &code);
    card.fact("Founded", &aged(text(&it["life-span"], "begin"), today));
    card.fact("Dissolved", &aged(text(&it["life-span"], "end"), today));
    card.tags("Genres", genres(it));
    card.codes("ISNI", &it["isnis"]);
    card.codes("IPI", &it["ipis"]);
    if !code.is_empty() {
        card.copy.push(json!(["Copy Label Code", code]));
    }
    card.summary(more.summary.as_ref());
    card.aliases(it);
}

fn work(card: &mut Card, it: &Value, more: &More) {
    let links = array(&it["relations"]);
    card.fact("Type", text(it, "type"));
    card.fact("Language", text(it, "language"));
    card.line();
    let mut writers: Vec<(&Value, Vec<&str>)> = vec![];
    for link in links.iter().filter(|link| matches!(text(link, "type"), "composer" | "lyricist" | "writer") && link["artist"].is_object()) {
        let (person, role) = (&link["artist"], match text(link, "type") {
            "composer" => "Composer",
            "lyricist" => "Lyricist",
            _ => "Writer",
        });
        match writers.iter_mut().find(|(known, _)| known["id"] == person["id"]) {
            Some((_, roles)) if roles.contains(&role) => {}
            Some((_, roles)) => roles.push(role),
            None => writers.push((person, vec![role])),
        }
    }
    for (person, roles) in &writers {
        card.fact(&roles.join(", "), text(person, "name"));
        card.link(Kind::Artist, person, "");
    }
    card.codes("ISWC", &it["iswcs"]);
    card.summary(more.summary.as_ref());
    card.aliases(it);
    let played: Vec<&Value> = links.iter().filter(|link| link["type"] == "performance" && link["recording"].is_object()).map(|link| &link["recording"]).collect();
    let rows = played.iter().map(|song| {
        let length = duration(&song["length"]);
        let parts = [length.as_str(), if song["video"] == true { "video" } else { "" }, text(song, "disambiguation")];
        format!("- {}{}", line(text(song, "title")), brackets(&parts, ", "))
    });
    card.list("Recordings", rows.collect());
    for song in played {
        card.link(Kind::Recording, song, text(song, "disambiguation"));
    }
}

pub fn make(kind: Kind, it: &Value, more: &More, today: chrono::NaiveDate) -> Value {
    let name = clean_line(text(it, kind.name_key()), 600);
    let mut card = Card::new(it, &name);
    match kind {
        Kind::Artist => artist(&mut card, it, more, today),
        Kind::Release => release(&mut card, it, more),
        Kind::Recording => recording(&mut card, it),
        Kind::ReleaseGroup => group(&mut card, it, more),
        Kind::Label => label(&mut card, it, more, today),
        Kind::Work => work(&mut card, it, more),
    }
    // The first row of a search shows the same as the row of a direct lookup.
    json!({"name": name, "text": card.lines.join("\n"), "facts": card.facts, "go": card.go, "copy": card.copy, "row": super::row(kind, it)})
}

/// The panel beside the text.
pub fn facts(kind: Kind, id: &str, card: &Value) -> Vec<Fact> {
    let mut facts = vec![Fact::label("MBID", id), Fact::Line];
    facts.extend(array(&card["facts"]).iter().filter_map(|fact| {
        let title = fact[1].as_str().unwrap_or_default();
        Some(match fact[0].as_str()? {
            "label" => Fact::label(title, fact[2].as_str()?),
            "tags" => Fact::Tags(title.into(), strings(&fact[2]).into_iter().map(str::to_owned).collect()),
            _ => Fact::Line,
        })
    }));
    facts.extend([Fact::Line, Fact::link("MusicBrainz", "Open in Browser", format!("{SITE}/{}/{id}", kind.id()))]);
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";
    const OTHER: &str = "b1392450-e666-3926-a536-22c65f834433";

    fn made(kind: Kind, it: Value, more: More) -> Value {
        make(kind, &it, &more, chrono::NaiveDate::from_ymd_opt(2026, 6, 15).unwrap())
    }

    fn label(card: &Value, title: &str) -> String {
        let fact = array(&card["facts"]).iter().find(|fact| fact[1] == title);
        fact.and_then(|fact| fact[2].as_str()).unwrap_or_default().to_owned()
    }

    #[test]
    fn an_artist_has_its_albums() {
        let groups = json!([
            {"id": OTHER, "title": "Second *", "primary-type": "Album", "secondary-types": [], "first-release-date": "1995-03"},
            {"id": ID, "title": "Live", "primary-type": "Album", "secondary-types": ["Live"]},
            {"id": "bad/id", "title": "First", "primary-type": "EP", "first-release-date": "1992"},
        ]);
        let it = json!({"id": ID, "name": "Группа", "disambiguation": "UK\nband", "type": "Group", "area": {"name": "UK"}, "begin-area": {"name": "Oxford"}, "life-span": {"begin": "1985-07", "end": null},
            "genres": [{"name": "a", "count": 1}, {"name": "b", "count": 9}], "isnis": ["0001"], "ipis": []});
        let card = made(Kind::Artist, it, More { summary: Some(("Text [1]".into(), "https://en.wikipedia.org/wiki/X".into())), discography: array(&groups).to_vec(), cover: None });
        let page = text(&card, "text");
        assert!(page.starts_with("# Группа\n\n*UK band*\n\nText \\[1\\]"), "{page}");
        assert!(page.contains("- **1995** Second \\* (album)\n- **1992** First (ep)") && !page.contains("Live"), "{page}");
        assert_eq!((label(&card, "Founded"), label(&card, "Founded In")), ("1985-07 (40 years ago)".into(), "Oxford, UK".into()));
        assert_eq!((&card["copy"], &card["facts"][5][2]), (&json!([["Copy ISNI: 0001", "0001"]]), &json!(["b", "a"])));
        assert_eq!(card["go"], json!([{"title": "View Release Group: Second *", "kind": "release-group", "id": OTHER, "name": "Second *"}]));
    }

    #[test]
    fn a_release_has_its_tracks() {
        let song = |id: &str, title: &str| json!({"position": 1, "title": title, "length": 61_500, "recording": {"id": id, "title": title}});
        let it = json!({"id": ID, "title": "R", "artist-credit": [{"name": "A", "joinphrase": " & ", "artist": {"id": ID, "name": "A"}}, {"name": "B", "artist": {"id": OTHER, "name": "B"}}],
            "barcode": "0724", "packaging": "None", "label-info": [{"catalog-number": "[none]", "label": {"id": "x", "name": "L"}}, {"catalog-number": "N1", "label": null}],
            "media": [{"position": 1, "format": "CD", "track-count": 1, "tracks": [song(ID, "One")]}, {"position": 2, "format": "CD", "title": "Extra", "track-count": 2}]});
        let card = made(Kind::Release, it, More { cover: Some("https://c.example/1".into()), ..More::default() });
        let page = text(&card, "text");
        assert!(page.contains("![Cover](https://c.example/1)") && page.contains("1. One (1:01)") && page.contains("**CD 2: Extra**") && page.contains("- CD: 2 tracks"), "{page}");
        assert_eq!([label(&card, "Artist"), label(&card, "Label"), label(&card, "Format"), label(&card, "Packaging")], ["A & B", "L, (N1)", "CD · 3 tracks", ""]);
        // The recording has the id of the first artist here, and an id appears once.
        assert_eq!(array(&card["go"]).len(), 2);
        assert_eq!(card["copy"], json!([["Copy Barcode", "0724"]]));
    }

    #[test]
    fn a_work_has_its_writers_once() {
        let person = json!({"id": ID, "name": "P"});
        let it = json!({"id": ID, "title": "W", "iswcs": ["T-1"], "aliases": [{"name": "x"}, {"name": "x"}, {"name": "y"}], "relations": [
            {"type": "composer", "artist": person}, {"type": "lyricist", "artist": person}, {"type": "composer", "artist": person}, {"type": "publisher", "artist": person},
            {"type": "performance", "recording": {"id": OTHER, "title": "Song", "length": 1000, "video": true, "disambiguation": "live"}}]});
        let card = made(Kind::Work, it, More::default());
        assert_eq!(label(&card, "Composer, Lyricist"), "P");
        assert!(text(&card, "text").contains("x, y") && text(&card, "text").contains("- Song (0:01, video, live)"));
        assert_eq!(array(&card["go"]).len(), 2);
    }

    #[test]
    fn labels_recordings_and_groups_are_described() {
        let it = json!({"id": ID, "name": "L", "country": "GB", "area": {"name": "United Kingdom", "iso-3166-1-codes": ["GB"]}, "label-code": 193, "life-span": {"begin": "1931", "end": "2012"}});
        let card = made(Kind::Label, it, More::default());
        assert_eq!([label(&card, "Label Code"), label(&card, "Area"), label(&card, "Dissolved")], ["LC-00193", "", "2012 (14 years ago)"]);
        let it = json!({"id": ID, "title": "Song", "length": null, "isrcs": ["GB1"], "releases": [{"id": OTHER, "title": "R", "date": "2001"}]});
        let card = made(Kind::Recording, it, More::default());
        assert!(text(&card, "text").contains("- R (2001)") && label(&card, "Artist") == "Unknown Artist" && label(&card, "ISRC") == "GB1");
        let it = json!({"id": ID, "title": "G", "primary-type": "Album", "secondary-types": ["Live"], "releases": [{"id": OTHER, "title": "R", "date": "2001", "country": "DE", "status": "Official"}]});
        let card = made(Kind::ReleaseGroup, it, More::default());
        assert!(text(&card, "text").contains("- R (2001, DE, Official)") && label(&card, "Type") == "Album + Live" && label(&card, "Releases") == "1");
    }

    #[test]
    fn odd_answers_make_an_empty_page() {
        for kind in Kind::ALL {
            let card = made(kind, json!({"id": 5, "relations": "x", "media": [1, null], "artist-credit": [null], "life-span": [], "label-info": [[]], "releases": {}}), More::default());
            assert!(!facts(kind, ID, &card).is_empty());
        }
        let today = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        assert_eq!(["", "x", "2026", "2025-01-02", "2025-01-01", "99999999999"].map(|date| aged(date, today)), ["", "x", "2026", "2025-01-02", "2025-01-01 (1 year ago)", "99999999999"]);
    }
}
