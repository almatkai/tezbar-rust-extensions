//! GeForce NOW: the user's library, started with the shortcuts that the NVIDIA app makes.
use crate::shared::{self, first, id, list, show, Step};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://play.geforcenow.com";
const API: &str = "https://games.geforce.com/graphql";
/// The library query that the service knows by this number.
const QUERY: &str = "5ae1cfe2e04debdcd81279b5559313abab7d9cfa3ac9d9c048e969b3d445dcb9";
const BATCH: usize = 100;
const MAX_BATCHES: usize = 50;
const PAGE: usize = 100;
const ENDING: &str = " on GeForce NOW";

// ---- What the NVIDIA app keeps on this computer ----

struct Places {
    storage: PathBuf,
    /// The Start menu folders with game shortcuts. New ones go into the first.
    shortcuts: Vec<PathBuf>,
    streamers: Vec<PathBuf>,
}

fn places() -> Option<Places> {
    let from = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let local = from("LOCALAPPDATA").or_else(dirs::data_local_dir)?;
    let roaming = from("APPDATA").or_else(dirs::config_dir)?;
    let shared = from("PROGRAMDATA");
    let folder = |base: &Path, parts: &[&str]| parts.iter().fold(base.to_owned(), |path, part| path.join(part));
    let menu = ["Microsoft", "Windows", "Start Menu", "Programs", "NVIDIA Corporation", "Games"];
    let program = ["NVIDIA Corporation", "GeforceNowInstallerFiles", "GeforceNOW", "CEF", "GeForceNOWStreamer.exe"];
    Some(Places {
        storage: folder(&local, &["NVIDIA Corporation", "GeForceNOW", "sharedstorage.json"]),
        shortcuts: std::iter::once(&roaming).chain(&shared).map(|base| folder(base, &menu)).collect(),
        streamers: std::iter::once(&local).chain(&shared).map(|base| folder(base, &program)).collect(),
    })
}

/// "%7B" as "{".
fn percent_decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        let code = text.get(at + 1..at + 3).filter(|_| *byte == b'%').and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(*byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    out
}

/// The session of the signed-in user. It is used for the library only and never kept.
struct Session {
    token: String,
    device: String,
}

fn session(raw: &[u8]) -> Option<Session> {
    let storage: Value = serde_json::from_slice(raw).ok()?;
    let packed = storage["starfleetSession"]["data"].as_str()?;
    let text = STANDARD.decode(packed.trim()).ok().and_then(|raw| String::from_utf8(raw).ok()).unwrap_or_else(|| packed.to_owned());
    let tokens: Value = serde_json::from_slice(&percent_decoded(&text)).ok()?;
    let token = tokens["idToken"].as_str().filter(|token| !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()))?;
    let device = ui::text(&storage["gfnTelemetry"], "deviceId");
    Some(Session { token: token.to_owned(), device: device.chars().filter(char::is_ascii_alphanumeric).take(32).collect() })
}

// ---- The library ----

#[derive(Clone, Debug, Default, PartialEq)]
struct Game {
    title: String,
    /// Empty for a game that is known only from its shortcut.
    cms: String,
    short: String,
    parent: String,
    shortcut: Option<PathBuf>,
}

impl Game {
    fn data(&self) -> Value {
        let shortcut = self.shortcut.as_ref().map(|path| path.to_string_lossy().into_owned());
        json!({"title": self.title, "cms": self.cms, "short": self.short, "parent": self.parent, "shortcut": shortcut})
    }

    /// The words after `--url-route=`. Nothing in them can end the quotes around them.
    fn route(&self) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("cmsId", &self.cms).append_pair("launchSource", "External");
        query.append_pair("shortName", &self.short).append_pair("parentGameId", &self.parent);
        format!("#?{}", query.finish())
    }
}

/// The answer has had several forms, so the list is taken from wherever it is.
fn apps(data: &Value) -> &Value {
    let data = &data["data"];
    let places = [&data["viewer"]["apps"], &data["apps"]];
    let lists = places.iter().flat_map(|place| [&place["items"], *place]);
    lists.into_iter().find(|value| value.is_array()).unwrap_or(&Value::Null)
}

fn next_cursor(data: &Value, received: usize) -> Option<String> {
    let data = &data["data"];
    let page = [&data["viewer"]["apps"]["pageInfo"], &data["apps"]["pageInfo"]].into_iter().find(|page| page.is_object())?;
    if page["hasNextPage"] == false || received < BATCH {
        return None;
    }
    ["endCursor", "nextCursor", "cursor"].iter().find_map(|key| page[key].as_str()).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn game(app: &Value) -> Option<Game> {
    let parent = id(&app["id"]);
    let variant = &app["variants"][0];
    let title = first(&["title", "displayName", "name", "sortName"].map(|key| show(&app[key])));
    let cms = first(&[id(&variant["id"]), parent.clone()]);
    (!title.is_empty() && !cms.is_empty()).then(|| Game {
        short: first(&[show(&variant["sortName"]), cms.clone()]),
        parent: first(&[parent, cms.clone()]),
        title,
        cms,
        shortcut: None,
    })
}

fn library_address(session: &Session, cursor: &str) -> String {
    let variables = json!({
        "vpcId": "NP-WAW-01", "locale": "en_US", "fetchCount": BATCH, "cursor": cursor,
        "filters": {"variants": {"gfn": {"library": {"status": {"notEquals": "NOT_OWNED"}}}}},
        "sortString": "variants.gfn.library.lastPlayedDate:DESC,computedValues.libraryAddedDate:DESC,sortName:ASC",
    });
    let extensions = json!({"persistedQuery": {"sha256Hash": QUERY}});
    shared::address(
        API,
        &[
            ("requestType", "apps"),
            ("huId", &session.device),
            ("variables", &variables.to_string()),
            ("extensions", &extensions.to_string()),
        ],
    )
}

const EXPIRED: &str = "Your GeForce NOW session has ended. Open the GeForce NOW app, sign in and refresh.";

async fn library(session: &Session) -> Result<Vec<Game>, String> {
    let (mut games, mut cursor, mut seen) = (vec![], String::new(), HashSet::new());
    for _ in 0..MAX_BATCHES {
        let request = web::Request::get(library_address(session, &cursor))
            .header("Authorization", format!("GFNJWT {}", session.token))
            .header("Accept", "application/json")
            .header("NV-Client-Type", "BROWSER")
            .header("NV-Device-OS", "WINDOWS")
            .header("NV-Device-Type", "DESKTOP")
            .header("Origin", SITE)
            .header("x-sw-cachebypass", "true");
        let reply = request.send().await?;
        if matches!(reply.status, 401 | 403) {
            return Err(EXPIRED.into());
        }
        let data = reply.success()?.json()?;
        let batch = apps(&data);
        if !batch.is_array() {
            return Err("GeForce NOW sent an answer without a library".into());
        }
        let batch = list(batch);
        games.extend(batch.iter().filter_map(game));
        match next_cursor(&data, batch.len()) {
            Some(next) if seen.insert(next.clone()) => cursor = next,
            _ => break,
        }
    }
    Ok(games)
}

/// Letters and digits only, so that "Game™: One" and the file "Game One" are the same.
fn title_key(title: &str) -> String {
    title.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The name of the game when this is one of the NVIDIA app's shortcuts.
fn shortcut_title(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let stem = path.file_stem()?.to_str()?;
    let at = stem.len().checked_sub(ENDING.len())?;
    let (title, ending) = stem.split_at_checked(at)?;
    let title = ui::clean_line(title, 200);
    (["lnk", "url"].contains(&extension.as_str()) && ending.eq_ignore_ascii_case(ENDING) && !title.is_empty()).then_some(title)
}

fn shortcuts(folders: &[PathBuf]) -> Vec<Game> {
    let files = folders.iter().filter_map(|folder| std::fs::read_dir(folder).ok()).flatten().flatten().take(5000);
    files
        .filter_map(|file| {
            let path = file.path();
            Some(Game { title: shortcut_title(&path)?, shortcut: Some(path), ..Game::default() })
        })
        .collect()
}

fn merged(library: Vec<Game>, shortcuts: Vec<Game>) -> Vec<Game> {
    let mut games: BTreeMap<String, Game> = BTreeMap::new();
    for game in library {
        games.entry(title_key(&game.title)).or_insert(game);
    }
    for found in shortcuts {
        let game = games.entry(title_key(&found.title)).or_insert_with(|| found.clone());
        if game.shortcut.is_none() {
            game.shortcut = found.shortcut;
        }
    }
    let mut games: Vec<Game> = games.into_values().collect();
    games.sort_by_cached_key(|game| game.title.to_lowercase());
    games
}

// ---- Starting a game ----

/// A file name for a new shortcut. Windows refuses some characters and a dot at the end.
fn file_name(game: &Game) -> String {
    let allowed = |c: &char| c.is_alphanumeric() || " -.()[]'_,&!".contains(*c);
    let name = ui::clean_line(&game.title.chars().filter(allowed).collect::<String>(), 120);
    let name = name.trim_matches(['.', ' ']);
    let name = if name.is_empty() { format!("Game {}", game.cms) } else { name.to_owned() };
    format!("{name}{ENDING}.lnk")
}

/// Fixed text. The values arrive as environment variables and are never read as a script.
const MAKE_SHORTCUT: &str = "$ErrorActionPreference='Stop';\
$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:TZ_LINK);\
$s.TargetPath=$env:TZ_PROGRAM;$s.IconLocation=$env:TZ_PROGRAM;\
$s.Arguments='--url-route=\"'+$env:TZ_ROUTE+'\"';$s.Save()";

async fn make_shortcut(game: &Game, places: &Places) -> Result<PathBuf, String> {
    let program = places.streamers.iter().find(|path| path.is_file()).ok_or("GeForce NOW is not installed on this computer")?;
    let folder = places.shortcuts.first().ok_or("The Start menu folder could not be found")?;
    tokio::fs::create_dir_all(folder).await.map_err(|_| "The folder for the shortcut could not be created")?;
    let link = folder.join(file_name(game));
    let mut command = tokio::process::Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", MAKE_SHORTCUT])
        .env("TZ_LINK", &link)
        .env("TZ_PROGRAM", program)
        .env("TZ_ROUTE", game.route())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    // On a busy computer PowerShell alone can need more than ten seconds to start.
    let made = tokio::time::timeout(Duration::from_secs(28), command.status()).await;
    if made.is_ok_and(|status| status.is_ok_and(|status| status.success())) && link.is_file() {
        return Ok(link);
    }
    Err("The shortcut for this game could not be created".into())
}

async fn launch(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    let places = places().ok_or("The user folders could not be found")?;
    let game = Game {
        title: show(&data["title"]),
        cms: id(&data["cms"]),
        short: show(&data["short"]),
        parent: id(&data["parent"]),
        shortcut: data["shortcut"].as_str().map(PathBuf::from),
    };
    let link = match game.shortcut.clone().filter(|path| path.is_file()) {
        Some(link) => link,
        None if game.cms.is_empty() => return Err("The shortcut of this game does not exist any more".into()),
        None => make_shortcut(&game, &places).await?,
    };
    ui::checked(sdk::open(ctx, &link.to_string_lossy()).await?, "Tezbar could not start the game")?;
    Ok(ui::hud(&format!("Starting {}", game.title)))
}

// ---- Screen ----

async fn games(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    const TITLE: &str = "GeForce NOW Games";
    let places = places().ok_or("The user folders could not be found")?;
    let work = tokio::task::spawn_blocking(move || {
        let session = std::fs::read(&places.storage).ok().and_then(|raw| session(&raw));
        (session, shortcuts(&places.shortcuts), places.streamers.iter().any(|path| path.is_file()))
    });
    let (session, links, installed) = work.await.map_err(|_| "The GeForce NOW files could not be read")?;
    let signed_in = session.is_some();
    // Typing in the search field must not load the library again.
    let mut trouble = None;
    let owned = match session {
        None => vec![],
        Some(session) => {
            let load = async { library(&session).await.map(|games| games.iter().map(Game::data).collect::<Value>()) };
            match shared::cached("geforce-now", if fresh { shared::FRESH } else { Duration::from_secs(600) }, load).await {
                Ok(data) => list(&data).iter().map(from_data).collect(),
                Err(reason) => {
                    trouble = Some(reason);
                    vec![]
                }
            }
        }
    };
    let all = merged(owned, links);
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let site = view.action("Open GeForce NOW in Browser", "open", SITE);
    let common = [refresh, site];
    if all.is_empty() {
        let (title, text) = match trouble {
            Some(reason) => ("Could not load the library", reason),
            None if !signed_in && !installed => {
                ("GeForce NOW was not found", "Install the GeForce NOW app, sign in there and refresh.".into())
            }
            None if !signed_in => ("You are not signed in", "Open the GeForce NOW app, sign in there and refresh.".into()),
            None => ("No games found", "Your GeForce NOW library is empty.".into()),
        };
        return Ok(shared::notice(state, view, title, &text, &common, None));
    }
    let query = ui::clean_line(ui::text(screen, "q"), 100).to_lowercase();
    let fits = |game: &&Game| {
        let title = game.title.to_lowercase();
        query.split_whitespace().all(|word| title.contains(word))
    };
    let found: Vec<&Game> = all.iter().filter(fits).collect();
    let limit = shared::int(&screen["pages"]).unwrap_or(1).clamp(1, 50) as usize * PAGE;
    let mut rows: Vec<Value> = found
        .iter()
        .take(limit)
        .map(|game| {
            let start = view.action("Launch Game", "launch", game.data());
            let origin = if game.cms.is_empty() { "Shortcut" } else { "Library" };
            shared::row(&title_key(&game.title), &game.title, "", "", &[origin.into()], &[start, common[0].clone(), common[1].clone()])
        })
        .collect();
    // The shortcuts still work, but the list may be incomplete and has to say so.
    let missing = trouble.or_else(|| (!signed_in).then(|| "You are not signed in to the GeForce NOW app.".into()));
    if let Some(reason) = missing {
        rows.insert(0, shared::row("trouble", "Only shortcuts are shown", &reason, "", &[], &common));
    } else if rows.is_empty() {
        return Ok(shared::notice(state, view, TITLE, "No game has this name.", &common, None));
    }
    let props = json!({"searchBarPlaceholder": "Search your games",
        "pagination": {"hasMore": found.len() > limit, "pageSize": PAGE}});
    Ok(shared::finish(state, view, TITLE, ui::node("List", props, rows)))
}

fn from_data(data: &Value) -> Game {
    Game { title: show(&data["title"]), cms: show(&data["cms"]), short: show(&data["short"]), parent: show(&data["parent"]), shortcut: None }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "launch-game" {
        return Err("Unknown command".into());
    }
    let root = json!({"v": "games", "q": "", "pages": 1});
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, .. } => fresh,
        Step::Verb(verb, data) if verb == "launch" => return launch(ctx, &data).await,
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let shown = games(state, &screen, fresh).await;
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, false, "Could not load the library", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage(tokens: &str) -> Vec<u8> {
        let packed: String = tokens.bytes().map(|b| format!("%{b:02X}")).collect();
        json!({"starfleetSession": {"data": STANDARD.encode(packed)}, "gfnTelemetry": {"deviceId": "ab-".repeat(40)}}).to_string().into_bytes()
    }

    #[test]
    fn a_session_is_unpacked_or_absent() {
        let found = session(&storage(r#"{"idToken":"id.ж","accessToken":"a"}"#));
        assert!(found.is_none(), "a token must fit into a header");
        let found = session(&storage(r#"{"idToken":"id.token"}"#)).unwrap();
        assert_eq!((found.token.as_str(), found.device.len()), ("id.token", 32));
        for bad in [&b""[..], b"{}", b"[1]", &storage("{}"), br#"{"starfleetSession":{"data":"%%%"}}"#] {
            assert!(session(bad).is_none());
        }
        assert_eq!(percent_decoded("a%2Fb%zz%4"), b"a/b%zz%4");
        assert_eq!(percent_decoded("%ж"), "%ж".as_bytes());
    }

    #[test]
    fn every_known_form_of_the_answer_is_read() {
        let app = json!({"id": "9", "title": "One™", "variants": [{"id": "77", "sortName": "one"}]});
        for data in [
            json!({"data": {"viewer": {"apps": {"items": [app]}}}}),
            json!({"data": {"viewer": {"apps": [app]}}}),
            json!({"data": {"apps": {"items": [app]}}}),
            json!({"data": {"apps": [app]}}),
        ] {
            let games: Vec<Game> = list(apps(&data)).iter().filter_map(game).collect();
            assert_eq!((games[0].cms.as_str(), games[0].parent.as_str()), ("77", "9"));
        }
        assert!(apps(&json!({"errors": []})).is_null());
        let page = |info: Value| json!({"data": {"apps": {"items": [], "pageInfo": info}}});
        assert_eq!(next_cursor(&page(json!({"endCursor": "n"})), BATCH), Some("n".into()));
        assert_eq!(next_cursor(&page(json!({"endCursor": "n"})), 3), None);
        assert_eq!(next_cursor(&page(json!({"endCursor": "n", "hasNextPage": false})), BATCH), None);
    }

    #[test]
    fn a_route_cannot_leave_its_quotes() {
        let game = Game { title: "x".into(), cms: "77".into(), short: "a\" & calc 'ж".into(), parent: "9".into(), shortcut: None };
        let route = game.route();
        assert!(route.starts_with("#?cmsId=77&launchSource=External&shortName=a%22+%26+calc"), "{route}");
        assert!(!route.contains(['"', ' ']) && route.ends_with("&parentGameId=9"));
    }

    #[test]
    fn shortcuts_and_library_become_one_list() {
        let link = |name: &str| shortcut_title(Path::new(name));
        assert_eq!(link("Игра Two on geforce now.LNK"), Some("Игра Two".into()));
        assert_eq!((link("Two.lnk"), link("Two on GeForce NOW.exe"), link(" on GeForce NOW.lnk")), (None, None, None));
        let library = Game { title: "Two®: Part II".into(), cms: "2".into(), ..Game::default() };
        let known = Game { title: "Two Part II".into(), shortcut: Some("a.lnk".into()), ..Game::default() };
        let other = Game { title: "Another".into(), shortcut: Some("b.lnk".into()), ..Game::default() };
        let all = merged(vec![library], vec![known, other]);
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].title.as_str(), all[1].cms.as_str(), all[1].shortcut.is_some()), ("Another", "2", true));
    }

    #[test]
    fn file_names_are_valid() {
        let named = |title: &str| file_name(&Game { title: title.into(), cms: "5".into(), ..Game::default() });
        assert_eq!(named("A: B/C?"), "A BC on GeForce NOW.lnk");
        assert_eq!(named("..\\..\\x"), "x on GeForce NOW.lnk");
        assert_eq!(named("™🎮"), "Game 5 on GeForce NOW.lnk");
        assert!(named(&"ж".repeat(400)).len() < 160);
    }
}
