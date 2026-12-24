//! SteamGridDB: search a game, look through its artwork, save a picture or copy its address.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://www.steamgriddb.com/api/v2";
const SITE: &str = "https://www.steamgriddb.com";

/// Value (also the API path), title, page on the website, columns.
const KINDS: [(&str, &str, &str, u8); 4] =
    [("grids", "Grids", "grid", 5), ("heroes", "Heroes", "hero", 4), ("logos", "Logos", "logo", 5), ("icons", "Icons", "icon", 5)];

fn kind_of(value: &str) -> (&'static str, &'static str, &'static str, u8) {
    KINDS.into_iter().find(|(key, ..)| *key == value).unwrap_or(KINDS[0])
}

async fn api(key: &str, path: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{API}/{path}");
    let data = shared::cached(&url, shared::age(fresh), async {
        let data = web::Request::get(&url).bearer(key).json().await?;
        if data["data"].is_array() { Ok(data) } else { Err("SteamGridDB sent an answer this extension does not understand".into()) }
    });
    data.await
}

async fn games(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let query = ui::text(screen, "q").trim();
    let mut view = ui::View::default();
    if query.is_empty() {
        let actions = [view.action("Open SteamGridDB", "open", SITE)];
        return Ok(shared::notice(state, view, "Search SteamGridDB", "Type the name of a game to see its artwork.", &actions, None));
    }
    shared::settle_typing().await;
    let data = api(key, &format!("search/autocomplete/{}", sdk::encode_component(query)), fresh).await?;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = shared::list(&data["data"])
        .iter()
        .take(100)
        .filter_map(|game| {
            let id = shared::id(&game["id"]);
            if id.is_empty() {
                return None;
            }
            let name = shared::first(&[shared::show(&game["name"]), "Unnamed game".into()]);
            let actions = [
                view.action("View Grids", "push", json!({"v": "images", "id": id, "name": name, "kind": "grids"})),
                view.action("Open on SteamGridDB", "open", format!("{SITE}/game/{id}")),
                refresh.clone(),
            ];
            let stores: Vec<String> = shared::list(&game["types"]).iter().map(shared::show).collect();
            Some(shared::row(&id, &name, "", "GameController", &stores, &actions))
        })
        .collect();
    if rows.is_empty() {
        let text = format!("SteamGridDB has no game called “{}”.", ui::clean_line(query, 100));
        return Ok(shared::notice(state, view, "No games found", &text, &[refresh], None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search games", "actionIds": [refresh]}), rows);
    Ok(shared::finish(state, view, "SteamGridDB", root))
}

/// What the picture screens need of one picture.
fn image(raw: &Value, kind: &str) -> Option<Value> {
    let (id, url) = (shared::id(&raw["id"]), shared::picture(&raw["url"]));
    if id.is_empty() || url.is_empty() {
        return None;
    }
    let size = match (shared::int(&raw["width"]), shared::int(&raw["height"])) {
        (Some(width), Some(height)) => format!("{width}x{height}"),
        _ => String::new(),
    };
    let author = shared::first(&[shared::show(&raw["author"]["name"]), "Unknown author".into()]);
    Some(json!({"v": "image", "id": id, "url": url, "size": size, "author": author, "style": shared::show(&raw["style"]), "kind": kind}))
}

fn image_actions(view: &mut ui::View, image: &Value) -> Vec<String> {
    let page = kind_of(ui::text(image, "kind")).2;
    vec![
        view.action("Download Image", "download", image["url"].clone()),
        view.action("Copy URL to Clipboard", "copy", image["url"].clone()),
        view.action("Open in Browser", "open", format!("{SITE}/{page}/{}", ui::text(image, "id"))),
    ]
}

async fn images(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let (kind, title, _, columns) = kind_of(ui::text(screen, "kind"));
    let data = api(key, &format!("{kind}/game/{}", ui::text(screen, "id")), fresh).await?;
    let mut view = ui::View::default();
    let options: Vec<(String, String)> = KINDS.iter().map(|(value, title, ..)| ((*value).into(), (*title).into())).collect();
    let dropdown = shared::choice(&mut view, "Kind of artwork", kind, "kind", None, &options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let name = ui::text(screen, "name");
    let cells: Vec<Value> = shared::list(&data["data"])
        .iter()
        .take(100)
        .filter_map(|raw| {
            let image = image(raw, kind)?;
            let mut actions = vec![view.action("View Image", "push", image.clone())];
            actions.extend(image_actions(&mut view, &image));
            actions.push(refresh.clone());
            let thumb = shared::first(&[shared::picture(&raw["thumb"]), ui::text(&image, "url").to_owned()]);
            let props = json!({
                "id": image["id"], "title": image["author"], "subtitle": image["size"], "content": thumb,
                "keywords": [image["style"]], "actionIds": actions,
            });
            Some(ui::node("Grid.Item", props, vec![]))
        })
        .collect();
    if cells.is_empty() {
        let text = format!("Nobody has uploaded {} for this game yet.", title.to_lowercase());
        return Ok(shared::notice(state, view, name, &text, &[refresh], Some(dropdown)));
    }
    let root = ui::node(
        "Grid",
        json!({"columns": columns, "searchBarPlaceholder": "Artwork", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        cells,
    );
    Ok(shared::finish(state, view, name, root))
}

fn picture(state: &mut Value, image: &Value) -> Value {
    let mut view = ui::View::default();
    let actions = image_actions(&mut view, image);
    let rows = shared::labels(
        "Detail",
        &[
            ("Author", ui::text(image, "author").to_owned()),
            ("Size", ui::text(image, "size").to_owned()),
            ("Style", ui::text(image, "style").replace('_', " ")),
        ],
    );
    let markdown = format!("![]({})", ui::text(image, "url").replace(['(', ')', ' '], ""));
    let title = kind_of(ui::text(image, "kind")).1;
    shared::finish(state, view, title, shared::detail(&markdown, &actions, rows))
}

/// The last part of the address, cut down to what every file system accepts.
fn file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).take(120).collect();
    let clean = clean.trim_matches('.');
    if clean.is_empty() { "steamgriddb-image".into() } else { format!("steamgriddb-{clean}") }
}

/// Writes under the first free name; an existing file is never replaced.
fn save(folder: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if !folder.is_dir() {
        return Err("The download folder does not exist. Choose another one in the extension settings.".into());
    }
    let (stem, extension) = name.rsplit_once('.').map_or((name, String::new()), |(stem, end)| (stem, format!(".{end}")));
    for attempt in 0..1000 {
        let suffix = if attempt == 0 { String::new() } else { format!("-{attempt}") };
        let path = folder.join(format!("{stem}{suffix}{extension}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if file.write_all(bytes).and_then(|()| file.sync_all()).is_err() {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err("Could not save the image. Is the disk full?".into());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err("Tezbar may not write to the download folder. Choose another one in the extension settings.".into()),
        }
    }
    Err("The download folder already has too many copies of this image".into())
}

async fn download(ctx: &ExtensionContext, preferences: &Value, url: &str) -> CoreResult {
    let reply = web::Request::get(url).follow().limit(60 * 1024 * 1024).timeout(40).send().await?.success()?;
    if reply.body.is_empty() {
        return Err("SteamGridDB sent an empty image".into());
    }
    let folder = match ui::text(preferences, "downloadPath").trim() {
        "" => dirs::download_dir().ok_or("There is no Downloads folder. Choose a folder in the extension settings.")?,
        chosen => PathBuf::from(chosen),
    };
    let name = file_name(url);
    let path = tokio::task::spawn_blocking(move || save(&folder, &name, &reply.body))
        .await
        .map_err(|_| "Saving the image failed unexpectedly")??;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if preferences["showInFinderAfterDownload"] != false {
        let shown = ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await;
        if shown.and_then(|reply| ui::checked(reply, "")).is_err() {
            return Ok(ui::toast("Downloaded, but the folder could not be opened", &name, true));
        }
    }
    Ok(ui::toast("Downloaded", &name, true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "games", "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(data) => return download(ctx, preferences, data.as_str().unwrap_or_default()).await,
    };
    let screen = shared::top(state);
    let key = ui::text(preferences, "apiKey").trim();
    if key.is_empty() {
        let mut view = ui::View::default();
        let actions = [
            view.action("Open Settings", "settings", Value::Null),
            view.action("Get an API Key", "open", format!("{SITE}/profile/preferences/api")),
        ];
        let text = "Add your SteamGridDB API key in the extension settings, then open this command again.";
        return Ok(shared::notice(state, view, "API key needed", text, &actions, None));
    }
    let shown = match ui::text(&screen, "v") {
        "images" => images(state, &screen, key, fresh).await,
        "image" => Ok(picture(state, &screen)),
        _ => games(state, &screen, key, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| {
        let mut view = ui::View::default();
        let actions = [view.action("Refresh", "refresh", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        shared::notice(state, view, "Could not load SteamGridDB", &reason, &actions, None)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_harmless() {
        for (url, expected) in [
            ("https://cdn2.steamgriddb.com/grid/ab12.png", "steamgriddb-ab12.png"),
            ("https://x.example/a%2F..%2Fb.png?x=/y.exe", "steamgriddb-a2F..2Fb.png"),
            ("https://x.example/", "steamgriddb-image"),
            ("https://x.example/..", "steamgriddb-image"),
            ("https://x.example/обложка", "steamgriddb-image"),
        ] {
            assert_eq!(file_name(url), expected, "{url}");
        }
    }

    #[test]
    fn saving_never_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let first = save(folder.path(), "a.png", b"one").unwrap();
        let second = save(folder.path(), "a.png", b"two").unwrap();
        assert_eq!(second.file_name().unwrap(), "a-1.png");
        assert_eq!((std::fs::read(first).unwrap(), std::fs::read(second).unwrap()), (b"one".to_vec(), b"two".to_vec()));
        assert!(save(&folder.path().join("missing"), "a.png", b"x").unwrap_err().contains("folder"));
    }

    #[test]
    fn pictures_without_an_address_are_left_out() {
        assert!(image(&json!({"id": 1}), "grids").is_none());
        assert!(image(&json!({"id": 1, "url": "file:///c:/x"}), "grids").is_none());
        let found = image(&json!({"id": 1, "url": "https://x.example/a.png", "width": 600}), "logos").unwrap();
        assert_eq!((&found["size"], &found["author"]), (&json!(""), &json!("Unknown author")));
    }
}
