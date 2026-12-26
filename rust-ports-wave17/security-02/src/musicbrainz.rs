//! MusicBrainz: search the open music encyclopedia and read its entries.
mod card;
mod service;

use crate::kit::{self, array, list, note, searching, tag, text, After, App, Call, Fault, Page, Row, View};
use card::More;
use serde_json::{json, Value};
use service::SITE;
use std::sync::{Mutex, MutexGuard};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "musicbrainz";
const RECENT: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Artist,
    Release,
    Recording,
    ReleaseGroup,
    Label,
    Work,
}

impl Kind {
    const ALL: [Self; 6] = [Self::Artist, Self::Release, Self::Recording, Self::ReleaseGroup, Self::Label, Self::Work];

    fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    fn id(self) -> &'static str {
        match self {
            Self::Artist => "artist",
            Self::Release => "release",
            Self::Recording => "recording",
            Self::ReleaseGroup => "release-group",
            Self::Label => "label",
            Self::Work => "work",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Artist => "Artist",
            Self::Release => "Release",
            Self::Recording => "Recording",
            Self::ReleaseGroup => "Release Group",
            Self::Label => "Label",
            Self::Work => "Work",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Artist => "👤",
            Self::Release => "💿",
            Self::Recording => "🎵",
            Self::ReleaseGroup => "🗂️",
            Self::Label => "🏢",
            Self::Work => "📄",
        }
    }

    fn name_key(self) -> &'static str {
        if matches!(self, Self::Artist | Self::Label) { "name" } else { "title" }
    }
}

/// Whether this is a MusicBrainz id, such as a74b1b7f-71a5-4011-9441-d0b5e4122711.
fn is_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|part| part.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The entry that a pasted address or id names.
fn direct(input: &str) -> Option<(Option<Kind>, String)> {
    let input = input.trim();
    if is_id(input) {
        return Some((None, input.to_lowercase()));
    }
    let url = url::Url::parse(input).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !matches!(url.host_str(), Some("musicbrainz.org" | "www.musicbrainz.org")) {
        return None;
    }
    let mut path = url.path_segments()?;
    let kind = Kind::of(path.next()?)?;
    let id = path.next().filter(|id| is_id(id))?.to_lowercase();
    Some((Some(kind), id))
}

/// What a row of the search shows.
fn row(kind: Kind, it: &Value) -> Value {
    let word = |key: &str| text(it, key).to_owned();
    let (subtitle, tags) = match kind {
        Kind::Artist | Kind::Label => (word("disambiguation"), vec![word("type"), word("country")]),
        Kind::Work => (word("disambiguation"), vec![word("type"), word("language")]),
        Kind::Release => (card::credit(it), vec![word("date"), word("country"), card::formats(it), card::tracks(it)]),
        Kind::Recording => (card::credit(it), vec![card::duration(&it["length"]), word("first-release-date")]),
        Kind::ReleaseGroup => (card::credit(it), vec![word("primary-type"), word("first-release-date")]),
    };
    let tags: Vec<String> = tags.iter().map(|tag| ui::clean_line(tag, 100)).filter(|tag| !tag.is_empty()).collect();
    json!({"kind": kind.id(), "id": text(it, "id"), "name": ui::clean_line(text(it, kind.name_key()), 300), "subtitle": ui::clean_line(&subtitle, 300), "tags": tags, "score": it["score"].as_u64()})
}

fn ago(at: i64) -> String {
    let minutes = kit::now().saturating_sub(at).max(0) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        1440..=10_079 => format!("{}d ago", minutes / 1440),
        10_080..=40_319 => format!("{}w ago", minutes / 10_080),
        _ => format!("{}mo ago", (minutes / 43_200).max(1)),
    }
}

/// The recent lookups in this process, so that going back shows the newest ones.
fn recents() -> MutexGuard<'static, Option<Vec<Value>>> {
    static ALL: Mutex<Option<Vec<Value>>> = Mutex::new(None);
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

async fn remember(ctx: &ExtensionContext, kind: Kind, id: &str, name: &str) -> Result<(), String> {
    let entry = json!({"kind": kind.id(), "id": id, "name": name, "at": kit::now()});
    let all = kit::change(ctx, STORE, move |store| {
        let mut all = vec![entry];
        all.extend(array(&store["recent"]).iter().filter(|old| old["id"] != all[0]["id"]).take(RECENT - 1).cloned().collect::<Vec<_>>());
        store["recent"] = json!(all);
        Ok(all)
    })
    .await?;
    *recents() = Some(all);
    Ok(())
}

/// Makes the page of an entry, or takes the copy from the last hour.
async fn page(ctx: &ExtensionContext, kind: Kind, id: &str) -> Result<Value, Fault> {
    let saved = service::saved(ctx, kind.id(), id).await;
    let old = match saved {
        Some(saved) if saved.fresh => return Ok(saved.card),
        saved => saved.map(|saved| saved.card),
    };
    let cover = async {
        match kind {
            Kind::Release | Kind::ReleaseGroup => service::cover(kind.id(), id).await,
            _ => Ok(None),
        }
    };
    let (found, cover) = tokio::join!(service::lookup(kind.id(), id), cover);
    let found = match (found, old) {
        (Ok(found), _) => found,
        (Err(fault), Some(mut old)) if fault.title != "Not Found" => {
            old["old"] = json!(true);
            return Ok(old);
        }
        (Err(fault), _) => return Err(fault),
    };
    let summary = async {
        match kind {
            Kind::Release | Kind::Recording => Ok(None),
            _ => service::summary(&found).await,
        }
    };
    let albums = async { if kind == Kind::Artist { service::discography(id).await } else { Ok(vec![]) } };
    let (summary, albums) = tokio::join!(summary, albums);
    // A page without one of its extras is shown, and asked for again the next time.
    let complete = cover.is_ok() && summary.is_ok() && albums.is_ok();
    let more = More { summary: summary.unwrap_or_default(), cover: cover.unwrap_or_default(), discography: albums.unwrap_or_default() };
    let card = card::make(kind, &found, &more, chrono::Local::now().date_naive());
    service::save(ctx, kind.id(), id, &card, complete).await;
    Ok(card)
}

/// The kind of an entry of which only the id is known.
async fn resolve(ctx: &ExtensionContext, kind: Option<Kind>, id: &str) -> Result<Option<Value>, Fault> {
    let kinds: Vec<Kind> = kind.map_or(Kind::ALL.to_vec(), |kind| vec![kind]);
    for kind in &kinds {
        if let Some(saved) = service::saved(ctx, kind.id(), id).await.filter(|saved| saved.fresh) {
            return Ok(Some(saved.card["row"].clone()));
        }
    }
    for kind in kinds {
        match page(ctx, kind, id).await {
            Ok(card) => return Ok(Some(card["row"].clone())),
            Err(fault) if fault.title == "Not Found" => {}
            Err(fault) => return Err(fault),
        }
    }
    Ok(None)
}

fn values(view: &mut View, kind: Kind, id: &str, name: &str) -> (Vec<String>, Vec<String>) {
    let mut first = vec![view.action("Copy MBID", "copy", id)];
    if matches!(kind, Kind::Artist | Kind::ReleaseGroup) {
        first.push(view.action("Copy Lidarr Search", "copy", format!("lidarr:{id}")));
    }
    let mut rest = view.link_actions("Open in MusicBrainz", "Copy MusicBrainz URL", &format!("{SITE}/{}/{id}", kind.id()));
    rest.push(view.action("Copy Name", "copy", name));
    (first, rest)
}

fn build(view: &mut View, entry: &Value, extra: &[String]) -> Option<Value> {
    let kind = Kind::of(text(entry, "kind"))?;
    let (id, name) = (text(entry, "id"), text(entry, "name"));
    if !is_id(id) {
        return None;
    }
    let mut actions = vec![view.action("View Details", "view", json!({"kind": kind.id(), "id": id, "name": name}))];
    let (first, rest) = values(view, kind, id, name);
    actions.extend(first.into_iter().chain(rest));
    actions.extend(extra.iter().cloned());
    let mut accessories: Vec<Value> = array(&entry["tags"]).iter().filter_map(Value::as_str).map(note).collect();
    if let Some(at) = entry["at"].as_i64() {
        accessories = vec![note(ago(at)), note(kind.label())];
    }
    if let Some(score) = entry["score"].as_u64() {
        let color = match score {
            90.. => "green",
            70.. => "yellow",
            50.. => "orange",
            _ => "red",
        };
        accessories.push(tag(format!("{score}%"), color));
    }
    Some(Row { id, title: name, subtitle: text(entry, "subtitle"), icon: json!(kind.icon()), accessories, actions, ..Row::default() }.build())
}

struct Music;

impl Music {
    fn details(screen: &Value, view: &mut View) -> Page {
        let (Some(kind), id) = (Kind::of(text(screen, "kind")), text(screen, "id")) else {
            return Page::new("MusicBrainz", kit::detail("# Not Found", vec![], vec![]));
        };
        let card = &screen["card"];
        let name = text(card, "name");
        let (mut actions, rest) = values(view, kind, id, name);
        actions.extend(array(&card["go"]).iter().map(|link| view.action(text(link, "title"), "view", link.clone())));
        actions.extend(rest);
        actions.extend(array(&card["copy"]).iter().map(|pair| view.action(pair[0].as_str().unwrap_or("Copy"), "copy", pair[1].clone())));
        actions.push(kit::refresh(view));
        let warning = if card["old"] == true { "> MusicBrainz cannot be reached. This is an older copy.\n\n" } else { "" };
        Page::new(format!("{}: {name}", kind.label()), kit::detail(&format!("{warning}{}", text(card, "text")), card::facts(kind, id, card), actions))
    }
}

impl App for Music {
    fn home(&self, _: Call) -> Value {
        let kinds: Vec<Value> = Kind::ALL.iter().map(|kind| json!([kind.id(), kind.label()])).collect();
        json!({"server": true, "query": "", "kind": "artist", "kinds": kinds})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let kind = Kind::of(text(screen, "kind")).ok_or("This kind of entry is not known")?;
        if screen["server"] != true {
            screen["card"] = page(call.ctx, kind, text(screen, "id")).await?;
            return Ok(());
        }
        let query = text(screen, "query").trim().to_owned();
        screen["rows"] = json!([]);
        screen["direct"] = json!(false);
        if query.is_empty() {
            let store = sdk::read_store(call.ctx, STORE).await?;
            screen["recent"] = store["recent"].clone();
            *recents() = Some(array(&store["recent"]).to_vec());
        } else if let Some((kind, id)) = direct(&query) {
            screen["direct"] = json!(true);
            screen["rows"] = resolve(call.ctx, kind, &id).await?.into_iter().collect();
        } else {
            let rows = service::search(kind.id(), &query).await?;
            screen["rows"] = rows.iter().map(|it| row(kind, it)).collect();
        }
        Ok(())
    }

    fn draw(&self, _: Call, screen: &Value, view: &mut View) -> Page {
        if screen["server"] != true {
            return Self::details(screen, view);
        }
        let kind = Kind::of(text(screen, "kind")).unwrap_or(Kind::Artist);
        let things = format!("{}s", kind.label().to_lowercase());
        let query = text(screen, "query");
        let (title, entries, extra) = if query.trim().is_empty() {
            let entries = recents().clone().unwrap_or_else(|| array(&screen["recent"]).to_vec());
            let clear = if entries.is_empty() { vec![] } else { vec![kit::danger(view, "Clear Recent Lookups", "clear", Value::Null)] };
            ("Recent".to_owned(), entries, clear)
        } else {
            let title = if screen["direct"] == true { "Direct Lookup".into() } else { format!("{}s", kind.label()) };
            (title, array(&screen["rows"]).to_vec(), vec![])
        };
        let rows: Vec<Value> = entries.iter().filter_map(|entry| build(view, entry, &extra)).collect();
        let children = if !rows.is_empty() {
            vec![ui::section(&format!("{title} · {}", rows.len()), rows)]
        } else if query.trim().is_empty() {
            vec![ui::empty("List.EmptyView", "Search MusicBrainz", &format!("Type to search for {things}, or paste a MusicBrainz address or id"), &[])]
        } else if screen["direct"] == true {
            vec![ui::empty("List.EmptyView", "Not Found", "MusicBrainz has no entry with this id", &[])]
        } else {
            vec![ui::empty("List.EmptyView", "No Results", &format!("MusicBrainz found no {things} for this search"), &[])]
        };
        let mut root = list(children, searching(query, &format!("Search MusicBrainz for {things}")));
        if screen["direct"] != true {
            root["props"]["searchBarAccessory"] = view.dropdown("Type", kind.id(), "kind", Kind::ALL.iter().map(|kind| (kind.id(), kind.label())));
        }
        Page::new("Search MusicBrainz", root)
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "kind" => match Kind::of(call.field("value")) {
                Some(kind) if text(screen, "kind") != kind.id() => {
                    screen["kind"] = json!(kind.id());
                    // Without a search only the words on the page change.
                    Ok(if text(screen, "query").trim().is_empty() { After::Redraw } else { After::Reload })
                }
                _ => Ok(After::Stay),
            },
            "view" => {
                let (Some(kind), id) = (Kind::of(text(&data, "kind")), text(&data, "id")) else { return Ok(After::Stay) };
                remember(call.ctx, kind, id, text(&data, "name")).await?;
                Ok(After::Push(json!({"kind": kind.id(), "id": id})))
            }
            "clear" => {
                kit::change(call.ctx, STORE, |store| {
                    store["recent"] = json!([]);
                    Ok(())
                })
                .await?;
                *recents() = Some(vec![]);
                Ok(After::Said("Recent lookups cleared".into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Music, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";

    #[test]
    fn addresses_and_ids_are_recognized() {
        assert_eq!(direct(&format!(" {} ", ID.to_uppercase())), Some((None, ID.into())));
        assert_eq!(direct(&format!("https://www.musicbrainz.org/release-group/{ID}/tags?x#y")), Some((Some(Kind::ReleaseGroup), ID.into())));
        for other in ["Radiohead", "", "https://musicbrainz.org/artist/abc", "https://musicbrainz.org/area/a74b1b7f-71a5-4011-9441-d0b5e4122711", "https://musicbrainz.org.example/artist/a74b1b7f-71a5-4011-9441-d0b5e4122711", "a74b1b7f-71a5-4011-9441-d0b5e412271g"] {
            assert_eq!(direct(other), None, "{other}");
        }
    }

    #[test]
    fn rows_show_what_matters() {
        let release = row(Kind::Release, &json!({"id": ID, "title": "R", "score": 71, "date": "2001", "artist-credit": [{"name": "A"}], "media": [{"format": "CD", "track-count": 1}]}));
        assert_eq!((&release["subtitle"], &release["tags"]), (&json!("A"), &json!(["2001", "CD", "1 track"])));
        let mut view = View::default();
        let built = build(&mut view, &release, &[]).unwrap();
        assert_eq!(built["props"]["accessories"][3], json!({"tag": {"value": "71%", "color": "yellow"}}));
        assert_eq!(build(&mut view, &json!({"kind": "artist", "id": "../x", "name": "n"}), &[]), None);
        let now = kit::now();
        assert_eq!([0, 5, 60 * 25, 60 * 24 * 8, 60 * 24 * 29, 60 * 24 * 90].map(|m| ago(now - m * 60_000)), ["just now", "5m ago", "1d ago", "1w ago", "1mo ago", "3mo ago"]);
    }
}
