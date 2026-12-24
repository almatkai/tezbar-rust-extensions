//! Immich: smart search, albums, single photos and videos, and API keys.
//!
//! Previews are fetched with the key in a header; no address with the key in it is ever built.
use crate::kit::{self, text, After, App, Fault, Gallery, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

const NAME: &str = "Immich";
/// A preview is about 15 KB, so this many fit into one view.
const PAGE: usize = 60;
const FILE_LIMIT: usize = 300 * 1024 * 1024;

/// Permissions that Immich 1.140, 2.0 and 4.0 all know, as `group` and its actions.
const PERMISSIONS: &[(&str, &str)] = &[
    ("activity", "create read update delete statistics"),
    ("apiKey", "create read update delete"),
    ("asset", "read update delete statistics share view download upload"),
    ("album", "create read update delete statistics share download"),
    ("albumAsset", "create delete"),
    ("albumUser", "create update delete"),
    ("auth", "changePassword"),
    ("authDevice", "delete"),
    ("archive", "read"),
    ("duplicate", "read delete"),
    ("face", "create read update delete"),
    ("job", "create read"),
    ("library", "create read update delete statistics"),
    ("timeline", "read download"),
    ("memory", "create read update delete statistics"),
    ("memoryAsset", "create delete"),
    ("notification", "create read update delete"),
    ("partner", "create read update delete"),
    ("person", "create read update delete statistics merge reassign"),
    ("pinCode", "create update delete"),
    ("server", "about apkLinks storage statistics versionCheck"),
    ("serverLicense", "read update delete"),
    ("session", "create read update delete lock"),
    ("sharedLink", "create read update delete"),
    ("stack", "create read update delete"),
    ("sync", "stream"),
    ("syncCheckpoint", "read update delete"),
    ("systemConfig", "read update"),
    ("systemMetadata", "read update"),
    ("tag", "create read update delete asset"),
    ("user", "read update"),
    ("userLicense", "create read update delete"),
    ("userOnboarding", "read update delete"),
    ("userPreference", "read update"),
    ("userProfileImage", "create read update delete"),
    ("adminUser", "create read update delete"),
    ("adminAuth", "unlinkAll"),
];

fn permissions() -> impl Iterator<Item = String> {
    PERMISSIONS.iter().flat_map(|(group, actions)| actions.split(' ').map(move |action| format!("{group}.{action}")))
}

struct Server {
    base: String,
    key: String,
}

struct Immich {
    server: Result<Server, Fault>,
    command: String,
    folder: String,
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let base = kit::base_address(text(&payload["preferences"], "base_url"), NAME)?;
        let key = kit::credential(payload, "api_key", "API key", NAME)?;
        // Some people paste the API address.
        Ok(Self { base: base.strip_suffix("/api").unwrap_or(&base).to_owned(), key })
    }

    fn ask(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}/api{path}", self.base)).allow_http().header("x-api-key", &self.key)
    }

    async fn json(&self, request: Request) -> Result<Value, Fault> {
        kit::json(request.limit(48 * 1024 * 1024).timeout(30), NAME, &[&self.key]).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, Fault> {
        self.json(self.ask(Method::POST, path).body(Body::Json(body))).await
    }

    /// The previews of these photos.
    async fn previews(&self, ids: impl Iterator<Item = &str>) {
        let jobs = ids.filter(|id| !id.is_empty()).map(|id| (preview(id), self.ask(Method::GET, &format!("/assets/{}/thumbnail", kit::part(id)))));
        kit::fetch_pictures(jobs.collect()).await;
    }

    /// The original file, with a name that is safe on disk.
    async fn original(&self, data: &Value) -> Result<(String, Vec<u8>), Fault> {
        let request = self.ask(Method::GET, &format!("/assets/{}/original", kit::part(text(data, "id"))));
        let reply = kit::call(request.limit(FILE_LIMIT).timeout(280), NAME, &[&self.key]).await.map_err(|mut fault| {
            if fault.message.contains("too large") {
                fault.message = "Files over 300 MB cannot be fetched here. Open the asset in Immich to download it.".into();
            }
            fault
        })?;
        Ok((kit::file_name(text(data, "name")), reply.body))
    }
}

fn preview(id: &str) -> String {
    format!("immich:{id}")
}

fn asset_row(raw: &Value) -> Option<Value> {
    let id = text(raw, "id");
    let tags: Vec<&str> = kit::array(&raw["tags"]).iter().map(|t| text(t, "name")).filter(|t| !t.is_empty()).take(30).collect();
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "name": text(raw, "originalFileName"), "video": raw["type"] == "VIDEO",
            "favorite": raw["isFavorite"] == true, "taken": text(raw, "localDateTime"), "tags": tags,
            "about": ui::bounded(text(&raw["exifInfo"], "description"), 5000),
        })
    })
}

/// The year of an album's newest photo and the date to sort by.
fn album_row(raw: &Value) -> Option<Value> {
    let (id, end) = (text(raw, "id"), text(raw, "endDate"));
    let year = end.split('-').next().filter(|y| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit())).unwrap_or("Unknown");
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "name": text(raw, "albumName"), "cover": raw["albumThumbnailAssetId"].as_str(),
            "count": raw["assetCount"].as_u64().unwrap_or(0), "end": end, "year": year,
        })
    })
}

/// Newest first; albums without a date come last.
fn sort_albums(rows: &mut [Value]) {
    rows.sort_by(|a, b| text(b, "end").cmp(text(a, "end")).then_with(|| text(a, "name").to_lowercase().cmp(&text(b, "name").to_lowercase())));
}

/// One page of a list that is already here.
fn slice(all: &[Value], page: usize) -> Vec<Value> {
    all.iter().skip(page.saturating_sub(1) * PAGE).take(PAGE).cloned().collect()
}

impl Immich {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    async fn photos(&self, server: &Server, screen: &mut Value) -> Result<(), Fault> {
        let page = screen["page"].as_u64().unwrap_or(1).max(1);
        let query = text(screen, "query").trim().to_owned();
        let album = text(screen, "album").to_owned();
        if album.is_empty() && query.is_empty() {
            screen["rows"] = json!([]);
            return Ok(());
        }
        if !album.is_empty() && page == 1 {
            screen["all"] = Value::Null;
            // Servers before version 2 list the photos right here.
            let info = server.json(server.ask(Method::GET, &format!("/albums/{}", kit::part(&album)))).await?;
            let all: Vec<Value> = kit::array(&info["assets"]).iter().filter_map(asset_row).collect();
            if !all.is_empty() {
                screen["all"] = json!(all);
            } else if info["assetCount"].as_u64() == Some(0) {
                screen["all"] = json!([]);
            }
        }
        if let Some(all) = screen["all"].as_array() {
            let rows = slice(all, page as usize);
            screen["further"] = json!(all.len() > page as usize * PAGE);
            screen["rows"] = json!(rows);
        } else {
            let reply = if album.is_empty() {
                server.post("/search/smart", json!({"query": query, "size": PAGE, "page": page, "withExif": false})).await?
            } else {
                server.post("/search/metadata", json!({"albumIds": [album], "size": PAGE, "page": page})).await?
            };
            let rows: Vec<Value> = kit::listed(&reply["assets"], "items", NAME)?.iter().filter_map(asset_row).collect();
            screen["further"] = json!(!reply["assets"]["nextPage"].is_null());
            screen["rows"] = json!(rows);
        }
        server.previews(kit::array(&screen["rows"]).iter().map(|row| text(row, "id"))).await;
        Ok(())
    }

    fn draw_photos(&self, screen: &Value, view: &mut View) -> Page {
        let page = screen["page"].as_u64().unwrap_or(1).max(1);
        let searching = text(screen, "album").is_empty();
        let mut gallery = Gallery::new();
        let mut turn = vec![];
        if screen["further"] == true {
            turn.push(("Next Page", "ArrowRight", page + 1));
        }
        if page > 1 {
            turn.push(("Previous Page", "ArrowLeft", page - 1));
        }
        let mut tiles: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let mut ids = vec![view.action("View Asset", "push", json!({"view": "asset", "asset": row}))];
                ids.push(view.action("Open in Immich", "web", row["id"].clone()));
                ids.extend(turn.iter().map(|(title, _, page)| view.action(title, "turn", *page)));
                ids.push(kit::refresh(view));
                let mut marks = vec![];
                if row["video"] == true {
                    marks.push("Video");
                }
                if row["favorite"] == true {
                    marks.push("Favorite");
                }
                let picture = gallery.show(&preview(text(row, "id")), "Document");
                kit::tile(text(row, "id"), text(row, "name"), &marks.join(", "), picture, ids)
            })
            .collect();
        for (title, icon, page) in &turn {
            let id = view.action(title, "turn", *page);
            tiles.push(kit::tile(title, title, &format!("Page {page}"), kit::icon(icon, "SecondaryText"), vec![id]));
        }
        if tiles.is_empty() {
            let refresh = kit::refresh(view);
            let (title, message) = match (searching, text(screen, "query").trim().is_empty()) {
                (true, true) => ("Search Your Photos", "Describe what is in the picture, for example \"dog on a beach\"."),
                (true, false) => ("Nothing Found", "Immich found no photo or video for this."),
                _ => ("Empty Album", "There is nothing in this album yet."),
            };
            tiles.push(ui::empty("Grid.EmptyView", title, message, &[refresh]));
        }
        let props = if searching { kit::server_search("Search your photos") } else { json!({"searchBarPlaceholder": "Search by file name"}) };
        let title = if searching { "Explore" } else { text(screen, "name") };
        Page::new(if page > 1 { format!("{title}, Page {page}") } else { title.to_owned() }, ui::node("Grid", props, tiles))
    }

    fn draw_albums(&self, screen: &Value, view: &mut View) -> Page {
        let mut gallery = Gallery::new();
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for row in kit::array(&screen["rows"]) {
            let target = json!({"view": "photos", "album": row["id"], "name": row["name"]});
            let ids = vec![view.action("View Album", "push", target), kit::refresh(view)];
            let picture = gallery.show(&preview(text(row, "cover")), "Folder");
            let tile = kit::tile(text(row, "id"), text(row, "name"), &kit::count(row["count"].as_u64().unwrap_or(0), "item"), picture, ids);
            match sections.last_mut().filter(|(year, _)| year == text(row, "year")) {
                Some(section) => section.1.push(tile),
                None => sections.push((text(row, "year").into(), vec![tile])),
            }
        }
        let mut children: Vec<Value> =
            sections.into_iter().map(|(year, tiles)| ui::node("Grid.Section", json!({"title": year}), tiles)).collect();
        if children.is_empty() {
            let refresh = kit::refresh(view);
            children.push(ui::empty("Grid.EmptyView", "No Albums", "Create an album in Immich and it appears here.", &[refresh]));
        }
        Page::new("Albums", ui::node("Grid", json!({"searchBarPlaceholder": "Search albums"}), children))
    }

    fn draw_asset(&self, screen: &Value, view: &mut View) -> Page {
        let asset = &screen["asset"];
        let favorite = asset["favorite"] == true;
        let actions = vec![
            kit::button(view, "Open in Immich", "web", asset["id"].clone(), "o"),
            kit::button(view, if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", Value::Null, "f"),
            kit::button(view, "Copy to Clipboard", "file", Value::Null, "c"),
            kit::button(view, "Save to Downloads", "save", Value::Null, "s"),
            kit::refresh(view),
        ];
        let mut markdown = String::new();
        if let Some(data) = Gallery::new().show(&preview(text(asset, "id")), "")["source"].as_str().filter(|s| s.starts_with("data:")) {
            markdown = format!("![Preview]({data})\n\n");
        }
        let about = text(asset, "about");
        markdown.push_str(&ui::escape_markdown(about));
        if markdown.is_empty() {
            markdown = "There is no preview.".into();
        }
        let tags: Vec<&str> = kit::array(&asset["tags"]).iter().filter_map(Value::as_str).collect();
        // The camera's own clock time; it carries no real time zone.
        let taken = text(asset, "taken").get(..16).unwrap_or_default().replace('T', " ");
        let rows = [
            ("File", text(asset, "name").to_owned()),
            ("Description", about.to_owned()),
            ("Kind", if asset["video"] == true { "Video" } else { "Photo" }.to_owned()),
            ("Taken", taken),
            ("Favorite", if favorite { "Yes" } else { "No" }.to_owned()),
            ("Tags", tags.join(", ")),
        ];
        let title = match text(asset, "name") {
            "" => "Asset",
            name => name,
        };
        let mut root = kit::detail("", &rows, actions);
        // The picture is longer than the text limit of `detail`.
        root["props"]["markdown"] = json!(markdown);
        Page::new(title, root)
    }

    fn draw_keys(&self, screen: &Value, view: &mut View) -> Page {
        let new = json!({"view": "new-key"});
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let ids = vec![
                    view.action("New API Key", "push", new.clone()),
                    kit::danger(view, "Delete API Key", "delete-key", row.clone()),
                    kit::refresh(view),
                ];
                let allowed: Vec<&str> = kit::array(&row["permissions"]).iter().filter_map(Value::as_str).collect();
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    subtitle: &allowed.join(", "),
                    icon: kit::icon("Key", "SecondaryText"),
                    accessories: vec![kit::note(kit::stamp(text(row, "createdAt")))],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [view.action("New API Key", "push", new), kit::refresh(view)];
            rows.push(kit::nothing("No API Keys", "Create one for another app.", &ids));
        }
        Page::new("API Keys", kit::list(rows, json!({"searchBarPlaceholder": "Search keys"})))
    }
}

impl App for Immich {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "api-keys" => json!({"view": "keys"}),
            // "albums" is the only page the argument offers.
            "library" => json!({"view": "albums"}),
            _ => json!({"view": "photos", "server": true}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        match text(screen, "view") {
            "keys" => {
                let rows = kit::listed(&server.json(server.ask(Method::GET, "/api-keys")).await?, "", NAME)?;
                screen["rows"] = rows
                    .iter()
                    .map(|k| json!({"id": k["id"], "name": k["name"], "createdAt": k["createdAt"], "permissions": k["permissions"]}))
                    .collect();
            }
            "albums" => {
                let raw = kit::listed(&server.json(server.ask(Method::GET, "/albums")).await?, "", NAME)?;
                let mut rows: Vec<Value> = raw.iter().filter_map(album_row).collect();
                sort_albums(&mut rows);
                server.previews(rows.iter().take(100).map(|row| text(row, "cover"))).await;
                screen["rows"] = json!(rows);
            }
            "asset" => {
                let id = text(&screen["asset"], "id").to_owned();
                let raw = server.json(server.ask(Method::GET, &format!("/assets/{}", kit::part(&id)))).await?;
                screen["asset"] = asset_row(&raw).ok_or_else(|| kit::unreadable(NAME))?;
                server.previews(std::iter::once(id.as_str())).await;
            }
            "new-key" => {}
            _ => {
                // A new search starts at its first page.
                if screen["searched"] != screen["query"] {
                    screen["searched"] = screen["query"].clone();
                    screen["page"] = json!(1);
                }
                self.photos(server, screen).await?;
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "keys" => self.draw_keys(screen, view),
            "albums" => self.draw_albums(screen, view),
            "asset" => self.draw_asset(screen, view),
            "new-key" => {
                let submit = view.submit("Create API Key", "create-key", Value::Null);
                let options: Vec<Value> = permissions().map(|p| json!([p, p])).collect();
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Photo frame"})),
                    kit::field("Checkbox", "selectAll", "All Permissions", screen, json!(false), json!({"label": "Allow everything"})),
                    kit::field("TagPicker", "permissions", "Permissions", screen, json!([]), json!({"options": options})),
                    kit::describe("", "Immich shows a new key only once, so it is copied to the clipboard as soon as it exists."),
                ];
                Page::new("New API Key", kit::form(fields, vec![submit]))
            }
            _ => self.draw_photos(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server()?;
        match verb {
            "web" => {
                let id = kit::part(data.as_str().unwrap_or_default());
                ui::open_url(ctx, &format!("{}/photos/{id}", server.base)).await?;
                Ok(After::Stay)
            }
            "turn" => {
                screen["page"] = data;
                Ok(After::Reload)
            }
            "favorite" => {
                let on = screen["asset"]["favorite"] != true;
                let path = format!("/assets/{}", kit::part(text(&screen["asset"], "id")));
                server.json(server.ask(Method::PUT, &path).body(Body::Json(json!({"isFavorite": on})))).await?;
                screen["asset"]["favorite"] = json!(on);
                let said = if on { "Added to Favorites" } else { "Removed from Favorites" };
                Ok(After::Said(said.into(), text(&screen["asset"], "name").into()))
            }
            "file" => {
                let (name, bytes) = server.original(&screen["asset"]).await?;
                // One file, replaced on every copy, so nothing piles up.
                let folder = ctx.paths.data_dir.join("copied");
                let path = kit::blocking(move || {
                    let _ = std::fs::remove_dir_all(&folder);
                    kit::save_file(&folder, &name, &bytes)
                })
                .await?;
                let reply = ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?;
                ui::checked(reply, "Tezbar could not write to the clipboard.")?;
                Ok(After::Reply(ui::hud("File copied")))
            }
            "save" => {
                let folder: PathBuf = kit::save_folder(&self.folder)?;
                let (name, bytes) = server.original(&screen["asset"]).await?;
                let path = kit::blocking(move || kit::save_file(&folder, &name, &bytes)).await?;
                Ok(After::Reply(ui::toast("Saved", &path.to_string_lossy(), true)))
            }
            "create-key" => {
                let name = kit::given(payload, "name");
                let all = payload["formValues"]["selectAll"] == true;
                let picked = kit::picked(payload, "permissions");
                let mut wrong = vec![];
                if name.is_empty() {
                    wrong.push(("name", "Enter a name".to_owned()));
                }
                if !all && picked.is_empty() {
                    wrong.push(("permissions", "Choose at least one permission, or allow everything".to_owned()));
                }
                if !wrong.is_empty() {
                    return Err(kit::invalid(screen, payload, &wrong));
                }
                kit::typed(screen, payload);
                let allowed = if all { vec!["all".to_owned()] } else { picked };
                let reply = server.post("/api-keys", json!({"name": name, "permissions": allowed})).await?;
                let secret = text(&reply, "secret");
                let copied = !secret.is_empty() && ui::copy_text(ctx, secret, "").await.is_ok();
                if !copied {
                    // The key exists now, but nobody can ever see it again.
                    return Err(Fault::titled("The New Key Is Lost", format!("Immich created \"{name}\", but it could not be copied. Go back, refresh the list, delete it and create another one.")));
                }
                Ok(After::Done("Created. The Key Is in Your Clipboard".into(), name))
            }
            "delete-key" => {
                let name = text(&data, "name");
                if !kit::confirm(ctx, &format!("Delete the API key \"{name}\"?"), "Every app that uses this key loses access.", "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::call(server.ask(Method::DELETE, &format!("/api-keys/{}", kit::part(text(&data, "id")))), NAME, &[&server.key]).await?;
                Ok(After::Changed("API Key Deleted".into(), name.into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Immich { server: Server::new(payload), command: command.into(), folder: text(&payload["preferences"], "download_folder").into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn albums_are_grouped_by_the_year_of_their_newest_photo() {
        let raw = json!([
            {"id": "a", "albumName": "Без даты"}, {"id": "b", "albumName": "B", "endDate": "2023-05-01T00:00:00.000Z"},
            {"id": "c", "albumName": "C", "endDate": "2024-01-01T00:00:00.000Z"}, {"albumName": "no id"}, {"id": "d", "endDate": "\u{1F600}x"},
        ]);
        let mut rows: Vec<Value> = kit::array(&raw).iter().filter_map(album_row).collect();
        sort_albums(&mut rows);
        let years: Vec<_> = rows.iter().map(|r| (text(r, "id"), text(r, "year"))).collect();
        assert!(years.ends_with(&[("c", "2024"), ("b", "2023"), ("a", "Unknown")]), "{years:?}");
        assert!(years.contains(&("d", "Unknown")));
    }

    #[test]
    fn long_lists_are_cut_into_pages() {
        let all: Vec<Value> = (0..130).map(|n| json!(n)).collect();
        assert_eq!((slice(&all, 1).len(), slice(&all, 3).len(), slice(&all, 9).len()), (60, 10, 0));
        assert_eq!(slice(&all, 2)[0], 60);
    }

    #[test]
    fn permissions_are_unique_names() {
        let all: std::collections::HashSet<String> = permissions().collect();
        assert_eq!(all.len(), permissions().count());
        assert!(all.len() == 126 && all.contains("asset.upload") && all.iter().all(|p| p.split('.').count() == 2), "{}", all.len());
    }

    #[test]
    fn the_api_path_is_not_doubled() {
        let server = Server::new(&json!({"preferences": {"base_url": "https://p.example/api/", "api_key": "k"}}));
        assert_eq!(server.map(|s| s.base).ok(), Some("https://p.example".into()));
    }
}
