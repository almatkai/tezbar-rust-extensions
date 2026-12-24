//! Playnite Launcher: the game library that the Playnite plugin FlowLauncherExporter writes.
use crate::shared::{self, first, show, Step};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PLAYNITE: &str = "https://playnite.link/";
const PLUGIN: &str = "https://github.com/Garulf/FlowLauncherExporter/releases/latest";
const PAGE: usize = 100;
const LIBRARY_LIMIT: u64 = 64 * 1024 * 1024;
/// A view is limited to 2 MB, and the icons travel inside it.
const ICON_LIMIT: u64 = 256 * 1024;
const ALL_ICONS: usize = 1_200_000;

const FILTERS: [(&str, &str); 3] = [("installed", "Installed"), ("notInstalled", "Not Installed"), ("all", "All Games")];

#[derive(Clone, Debug, PartialEq)]
struct Game {
    id: String,
    name: String,
    source: String,
    folder: String,
    icon: String,
    installed: bool,
    hidden: bool,
    seconds: i64,
    year: i64,
}

enum Library {
    NoPlaynite,
    NoPlugin,
    Broken(String),
    Games(Vec<Game>),
}

/// Playnite's own form of an id; anything else must not get into an address.
fn is_guid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12]) && parts.concat().bytes().all(|b| b.is_ascii_hexdigit())
}

fn game(raw: &Value) -> Option<Game> {
    let id = show(&raw["Id"]);
    is_guid(&id).then(|| Game {
        name: first(&[show(&raw["Name"]), "Unnamed game".into()]),
        source: first(&[show(&raw["Source"]["Name"]), "Other".into()]),
        folder: ui::text(raw, "InstallDirectory").trim().to_owned(),
        icon: ui::text(raw, "Icon").to_owned(),
        installed: raw["IsInstalled"] == true,
        hidden: raw["Hidden"] == true,
        seconds: shared::int(&raw["Playtime"]).unwrap_or(0).max(0),
        year: shared::int(&raw["ReleaseDate"]["Year"]).filter(|year| (1950..2200).contains(year)).unwrap_or(0),
        id,
    })
}

/// The file has one object in place of a list when the library has one game.
fn parse(raw: &[u8]) -> Result<Vec<Game>, String> {
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let data: Value = serde_json::from_slice(raw).map_err(|_| "The library file is damaged")?;
    let mut games: Vec<Game> = match &data {
        Value::Array(entries) => entries.iter().filter_map(game).collect(),
        Value::Object(_) => game(&data).into_iter().collect(),
        _ => return Err("The library file has an unknown format".into()),
    };
    games.sort_by_cached_key(|game| (std::cmp::Reverse(game.seconds), game.name.to_lowercase()));
    Ok(games)
}

fn read_limited(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut data = vec![];
    std::fs::File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(std::io::Error::other("The file is too large"));
    }
    Ok(data)
}

/// The folder with Playnite's data: the one from the settings, or the usual one.
fn folder(preferences: &Value) -> Option<PathBuf> {
    let chosen = ui::text(preferences, "customPlaynitePath").trim();
    if !chosen.is_empty() {
        return Some(PathBuf::from(chosen));
    }
    let roaming = std::env::var_os("APPDATA").map(PathBuf::from).or_else(dirs::config_dir)?;
    Some(roaming.join("Playnite"))
}

fn load(folder: &Path) -> Library {
    if !folder.is_dir() {
        return Library::NoPlaynite;
    }
    let file = folder.join("ExtensionsData").join("FlowLauncherExporter").join("library.json");
    match read_limited(&file, LIBRARY_LIMIT) {
        Ok(raw) => parse(&raw).map_or_else(Library::Broken, Library::Games),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Library::NoPlugin,
        Err(_) => Library::Broken("The library file could not be read".into()),
    }
}

// ---- Icons ----

/// The largest PNG inside an .ico file. The app cannot draw the old bitmap entries.
fn png_of_ico(data: &[u8]) -> Option<&[u8]> {
    let number = |at: usize, len: usize| {
        let bytes = data.get(at..at.checked_add(len)?)?;
        Some(bytes.iter().rev().fold(0usize, |sum, byte| sum << 8 | usize::from(*byte)))
    };
    if number(0, 4)? != 0x1_0000 {
        return None;
    }
    let entry = |index: usize| {
        let (size, start) = (number(6 + index * 16 + 8, 4)?, number(6 + index * 16 + 12, 4)?);
        data.get(start..start.checked_add(size)?).filter(|image| image.starts_with(b"\x89PNG"))
    };
    (0..number(4, 2)?.min(64)).filter_map(entry).max_by_key(|image| image.len())
}

fn as_address(data: &[u8]) -> Option<String> {
    let (kind, image) = if data.starts_with(b"\x89PNG") {
        ("png", data)
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        ("jpeg", data)
    } else {
        ("png", png_of_ico(data)?)
    };
    Some(format!("data:image/{kind};base64,{}", STANDARD.encode(image)))
}

/// The icons of the shown games. The app does not open pictures outside the extension itself.
fn icons(folder: &Path, names: &[String]) -> Vec<String> {
    let mut used = 0;
    let mut one = |name: &String| {
        let path = Path::new(name);
        let inside = !name.is_empty() && path.components().all(|part| matches!(part, std::path::Component::Normal(_)));
        if !inside || used > ALL_ICONS {
            return String::new();
        }
        let data = read_limited(&folder.join("library").join("files").join(path), ICON_LIMIT).ok();
        let icon = data.and_then(|data| as_address(&data)).filter(|icon| used + icon.len() <= ALL_ICONS).unwrap_or_default();
        used += icon.len();
        icon
    };
    names.iter().map(&mut one).collect()
}

// ---- Screen ----

fn played(seconds: i64) -> String {
    match seconds {
        0 => String::new(),
        short if short < 3600 => format!("{} min", (short / 60).max(1)),
        long => format!("{} h", (long + 1800) / 3600),
    }
}

/// Every word of the search has to be in the name or the source.
fn fits(game: &Game, query: &str) -> bool {
    let text = format!("{} {}", game.name, game.source).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

async fn games(state: &mut Value, screen: &Value, preferences: &Value) -> Result<Value, String> {
    const TITLE: &str = "Playnite Games";
    let Some(folder) = folder(preferences) else { return Err("The Playnite folder could not be found".into()) };
    let place = folder.clone();
    let library = tokio::task::spawn_blocking(move || load(&place)).await.map_err(|_| "The library could not be read")?;
    let mut view = ui::View::default();
    let games = match library {
        Library::Games(games) => games,
        Library::NoPlaynite => {
            let actions = [
                view.action("Get Playnite", "open", PLAYNITE),
                view.action("Open Settings", "settings", Value::Null),
                view.action("Refresh", "refresh", Value::Null),
            ];
            let text = "Install Playnite first. If yours is a portable version, choose its folder in the extension settings.";
            return Ok(shared::notice(state, view, "Playnite was not found", text, &actions, None));
        }
        Library::NoPlugin => {
            let actions = [
                view.action("Get the Plugin", "open", PLUGIN),
                view.action("Refresh", "refresh", Value::Null),
                view.action("Open Settings", "settings", Value::Null),
            ];
            let text = "The list of games comes from the Playnite plugin FlowLauncherExporter. Install it in Playnite and update the library there.";
            return Ok(shared::notice(state, view, "A Playnite plugin is missing", text, &actions, None));
        }
        Library::Broken(reason) => return Err(reason),
    };

    let filter = FILTERS.iter().find(|(id, _)| *id == ui::text(screen, "filter")).unwrap_or(&FILTERS[0]).0;
    let dropdown = shared::choice(&mut view, "Installation", filter, "filter", None, &shared::pairs(&FILTERS));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let hidden = preferences["includeHidden"] == true;
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    let fitting: Vec<&Game> = games
        .iter()
        .filter(|game| hidden || !game.hidden)
        .filter(|game| filter == "all" || game.installed == (filter == "installed"))
        .filter(|game| fits(game, &query))
        .collect();
    if fitting.is_empty() {
        let text = if games.is_empty() { "The Playnite library is empty." } else { "No game fits this filter and search." };
        return Ok(shared::notice(state, view, TITLE, text, &[refresh], Some(dropdown)));
    }
    let limit = shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 20) as usize * PAGE;
    let shown: Vec<Game> = fitting.iter().take(limit).map(|game| (*game).clone()).collect();
    let names: Vec<String> = shown.iter().map(|game| game.icon.clone()).collect();
    let pictures = tokio::task::spawn_blocking(move || icons(&folder, &names)).await.unwrap_or_default();
    let rows = shown
        .iter()
        .enumerate()
        .map(|(index, game)| {
            let mut actions = vec![];
            if game.installed {
                actions.push(view.action("Launch Game", "launch", game.id.clone()));
            }
            actions.push(view.action("View in Playnite", "view", game.id.clone()));
            if game.installed && !game.folder.is_empty() {
                actions.push(view.action("Open Install Folder", "folder", game.folder.clone()));
            }
            actions.push(refresh.clone());
            let year = if game.year > 0 { game.year.to_string() } else { String::new() };
            let state = if game.installed { "Installed" } else { "Not installed" };
            let icon = pictures.get(index).map(String::as_str).unwrap_or_default();
            shared::row(&game.id, &game.name, &game.source, icon, &[year, played(game.seconds), state.into()], &actions)
        })
        .collect();
    let props = json!({"searchBarPlaceholder": "Search games", "searchBarAccessory": dropdown,
        "pagination": {"hasMore": fitting.len() > limit, "pageSize": PAGE}});
    Ok(shared::finish(state, view, TITLE, ui::node("List", props, rows)))
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &str) -> CoreResult {
    let (target, done) = match verb {
        "launch" if is_guid(data) => (format!("playnite://playnite/start/{data}"), "Sent to Playnite"),
        "view" if is_guid(data) => (format!("playnite://playnite/showgame/{data}"), "Opened in Playnite"),
        "folder" => {
            let place = PathBuf::from(data);
            // Only a folder: opening a file would run it.
            if !tokio::task::spawn_blocking(move || place.is_dir()).await.unwrap_or(false) {
                return Err("The install folder does not exist any more".into());
            }
            (data.to_owned(), "Folder opened")
        }
        _ => return Ok(sdk::unchanged()),
    };
    ui::checked(sdk::open(ctx, &target).await?, "Tezbar could not open that. Is Playnite installed?")?;
    Ok(ui::hud(done))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "play-game" {
        return Err("Unknown command".into());
    }
    let preferences = &payload["preferences"];
    let root = json!({"v": "games", "q": "", "pages": 1, "filter": ui::text(preferences, "defaultFilter")});
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => {}
        Step::Verb(verb, data) => return act(ctx, &verb, data.as_str().unwrap_or_default()).await,
    }
    let screen = shared::top(state);
    let shown = games(state, &screen, preferences).await;
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, false, "Could not load the library", &reason, "")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b1c2d3e-0000-4000-8000-00000000000a";

    #[test]
    fn only_a_guid_gets_into_an_address() {
        assert!(is_guid(ID) && is_guid(&ID.to_uppercase()));
        for bad in ["", "1", "0b1c2d3e-0000-4000-8000-0000000000/a", "0b1c2d3e000040008000-00000000000a", "жжжж-0000-4000-8000-00000000000a"] {
            assert!(!is_guid(bad), "{bad}");
        }
    }

    #[test]
    fn libraries_of_any_size_are_read() {
        let one = json!({"Id": ID, "Name": "Игра 🎮", "IsInstalled": true, "Playtime": 7200, "Source": null});
        let games = parse(format!("\u{feff}{one}").as_bytes()).unwrap();
        assert_eq!((games[0].name.as_str(), games[0].source.as_str(), games[0].seconds), ("Игра 🎮", "Other", 7200));
        assert!(fits(&games[0], "ИГРА oth") && !fits(&games[0], "steam"));
        let many = json!([
            {"Id": ID, "Name": "b"}, {"Id": ID, "Name": "A"}, {"Id": ID, "Name": "c", "Playtime": 5}, {"Id": "x", "Name": "bad"}, null
        ]);
        let names: Vec<String> = parse(many.to_string().as_bytes()).unwrap().into_iter().map(|game| game.name).collect();
        assert_eq!(names, ["c", "A", "b"]);
        assert!(parse(b"[]").unwrap().is_empty());
        assert!(parse(b"{").is_err() && parse(b"5").is_err() && parse(b"").is_err());
    }

    #[test]
    fn icons_come_from_known_formats() {
        let png = b"\x89PNG....";
        let mut ico = vec![0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 22, 0, 0, 0];
        ico.extend_from_slice(png);
        assert_eq!(png_of_ico(&ico), Some(&png[..]));
        assert_eq!(as_address(&ico), as_address(png));
        for cut in 0..ico.len() {
            assert_eq!(png_of_ico(&ico[..cut]), None);
        }
        assert_eq!(as_address(b"MZ"), None);
        assert!(as_address(&[0xff, 0xd8, 0xff, 1]).unwrap().starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn icons_stay_inside_the_library() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("library/files/a")).unwrap();
        std::fs::write(folder.path().join("library/files/a/1.png"), b"\x89PNG").unwrap();
        std::fs::write(folder.path().join("library/secret.png"), b"\x89PNG").unwrap();
        let names = ["a/1.png", "../secret.png", "", "a/none.png"].map(String::from);
        let found = icons(folder.path(), &names);
        assert!(found[0].starts_with("data:image/png"));
        assert_eq!(found[1..], ["", "", ""]);
    }

    #[test]
    fn play_time_is_short() {
        assert_eq!((played(0), played(20), played(3599), played(5400)), ("".into(), "1 min".into(), "59 min".into(), "2 h".into()));
    }
}
