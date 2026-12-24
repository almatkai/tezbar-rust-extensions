use reqwest::{RequestBuilder, Url};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_font_and_image_service_ports::*;

const API: &str = "https://api.unsplash.com";
const ACCESS: &str = "Tezbar Unsplash Access Key";
const USER: &str = "Tezbar Unsplash User Token";
const TITLE: &str = "Unsplash";
const PAGE: usize = 30;
const MAX_IMAGE: usize = 25 * 1024 * 1024;
const DEFAULT_COLLECTIONS: &[&str] = &[
    "4324303", "8647859", "298137", "2476111", "1065976", "3430431", "1114848", "2063295",
    "9389477", "932210",
];

struct Unsplash(Network);

fn size(prefs: &Value) -> &str {
    match text(prefs, "downloadSize") {
        value @ ("raw" | "full" | "regular" | "small") => value,
        _ => "full",
    }
}

fn id(data: &Value) -> Option<String> {
    let id = data["id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| data["id"].as_u64().map(|n| n.to_string()))?;
    identifier(&id).then_some(id)
}

fn photographer(source: &Value) -> String {
    caption(&source["user"], "name", 100)
}

fn photo_title(source: &Value) -> String {
    let title = caption(source, "description", 140);
    if !title.is_empty() {
        return title;
    }
    let alternative = caption(source, "alt_description", 140);
    if alternative.is_empty() {
        "Untitled Photo".into()
    } else {
        alternative
    }
}

fn attribution(mut url: Url) -> Url {
    url.query_pairs_mut()
        .append_pair("utm_source", "tezbar")
        .append_pair("utm_medium", "referral");
    url
}

impl Unsplash {
    fn credential(&self, personal: bool) -> Result<String, String> {
        if self.0.is_fixture() {
            return Ok(if personal {
                "fixture-unsplash-user"
            } else {
                "fixture-unsplash-access"
            }
            .into());
        }
        if personal {
            credentials::get(USER)?.ok_or("Liked Images requires an Unsplash user access token with read_user permission. Store it as Tezbar Unsplash User Token.".into())
        } else {
            credentials::get(ACCESS)?.ok_or("Add the Tezbar Unsplash Access Key entry to your system credential store before using Unsplash.".into())
        }
    }

    fn get(&self, url: Url, key: &str, personal: bool) -> RequestBuilder {
        let get = self.0.client.get(url).header("Accept-Version", "v1");
        if personal {
            get.bearer_auth(key)
        } else {
            get.header("Authorization", format!("Client-ID {key}"))
        }
    }

    async fn load(
        &self,
        command: &str,
        state: &mut Value,
        search: &str,
        page: usize,
        orientation: &str,
    ) -> Result<(), String> {
        let personal = command == "likes";
        let collection = text(state, "collection");
        let searching_collections = command == "collections" && collection.is_empty();
        if !personal && collection.is_empty() && search.is_empty() {
            state["items"] = json!([]);
            state["more"] = json!(false);
            return Ok(());
        }
        let key = self.credential(personal)?;
        let mut username = text(state, "username").to_owned();
        let path = if personal {
            if username.is_empty() {
                let url = self.0.endpoint(API, "/me");
                let profile = fetch_json(self.get(url, &key, true), TITLE, JSON_LIMIT).await?;
                username = text(&profile, "username").to_owned();
                if !identifier(&username) {
                    return Err("Unsplash returned no valid account name.".into());
                }
            }
            format!("/users/{username}/likes")
        } else if !collection.is_empty() {
            format!("/collections/{collection}/photos")
        } else if searching_collections {
            "/search/collections".into()
        } else {
            "/search/photos".into()
        };
        let mut url = self.0.endpoint(API, &path);
        url.query_pairs_mut()
            .append_pair("page", &page.to_string())
            .append_pair("per_page", &PAGE.to_string());
        if !personal && collection.is_empty() {
            url.query_pairs_mut().append_pair("query", search);
            if !searching_collections && orientation != "all" {
                url.query_pairs_mut()
                    .append_pair("orientation", orientation);
            }
        }
        let data = fetch_json(self.get(url, &key, personal), TITLE, JSON_LIMIT).await?;
        let paged = personal || !collection.is_empty();
        let results = if paged {
            data.as_array()
        } else {
            data["results"].as_array()
        }
        .ok_or("Unsplash returned no result list.")?;
        let more = if paged {
            results.len() >= PAGE
        } else {
            data["total_pages"].as_u64().unwrap_or_default() > page as u64
        };
        let items: Vec<_> = results
            .iter()
            .filter(|item| id(item).is_some())
            .filter(|item| searching_collections || self.photo_url(item, "small").is_some())
            .take(PAGE)
            .collect();
        state["items"] = json!(items);
        state["more"] = json!(more && page < 100);
        state["page"] = json!(page);
        state["username"] = json!(username);
        Ok(())
    }

    fn photo_url(&self, photo: &Value, selected: &str) -> Option<Url> {
        [selected, "regular", "full", "raw", "small", "thumb"]
            .into_iter()
            .find_map(|size| {
                self.0
                    .provider_url(text(&photo["urls"], size), &["images.unsplash.com"])
            })
    }

    fn web(&self, raw: &str) -> Option<Url> {
        self.0
            .provider_url(raw, &["unsplash.com", "www.unsplash.com"])
            .map(attribution)
    }

    fn render(&self, command: &str, state: &mut Value, prefs: &Value) -> Value {
        next_generation(state);
        let collections = command == "collections" && text(state, "collection").is_empty();
        let mut actions = Vec::new();
        let mut rows = Vec::new();
        let query = text(state, "query");
        let local_filter = command == "likes" || !text(state, "collection").is_empty();
        let lower_query = query.to_lowercase();
        for (index, item) in state["items"].as_array().into_iter().flatten().enumerate() {
            let key = index.to_string();
            let title = if collections {
                caption(item, "title", 140)
            } else {
                photo_title(item)
            };
            let byline = if collections {
                format!(
                    "{} photos · {}",
                    item["total_photos"].as_u64().unwrap_or_default(),
                    photographer(item)
                )
            } else {
                photographer(item)
            };
            if local_filter
                && !title.to_lowercase().contains(&lower_query)
                && !byline.to_lowercase().contains(&lower_query)
            {
                continue;
            }
            let original = self.web(text(&item["links"], "html")).is_some();
            let author = self.web(text(&item["user"]["links"], "html")).is_some();
            let labels: &[(&str, &str, bool)] = if collections {
                &[
                    ("collection", "Browse Photos", true),
                    ("open", "Open Collection", original),
                    ("copy", "Copy Collection URL", original),
                    ("author", "Open Curator", author),
                ]
            } else {
                &[
                    ("details", "Show Details", true),
                    ("open", "Open Original", original),
                    ("author", "Open Photographer", author),
                    ("copy", "Copy Photo URL", original),
                    ("copyAuthor", "Copy Photographer URL", author),
                    ("copyImageUrl", "Copy Image URL", true),
                    ("copyImage", "Copy Image", true),
                    ("download", "Download Image", true),
                    ("wallpaper", "Set Wallpaper on All Displays", true),
                    (
                        "wallpaperCurrent",
                        "Set Wallpaper on Current Display",
                        cfg!(target_os = "macos"),
                    ),
                ]
            };
            let ids: Vec<_> = labels
                .iter()
                .filter(|(_, _, available)| *available)
                .map(|(op, label, _)| {
                    let id = item_action(state, &key, op);
                    actions.push(action(&id, label));
                    id
                })
                .collect();
            let mut item_node = row("Grid", &key, &title, &byline, &ids);
            let preview = if collections {
                self.photo_url(&item["cover_photo"], "small")
            } else {
                self.photo_url(item, "small")
            };
            if let Some(url) = preview {
                item_node["props"]["content"] = json!({"source":url.as_str()});
            }
            if !collections && prefs["showImageTitle"] != true {
                item_node["props"]["title"] =
                    json!(if byline.is_empty() { &title } else { &byline });
                item_node["props"]["subtitle"] = Value::Null;
            }
            rows.push(item_node);
        }
        let page = state["page"].as_u64().unwrap_or(1);
        for (available, op, label) in [
            (page > 1, "previous", "Previous Page"),
            (state["more"] == true, "next", "Next Page"),
        ] {
            if available {
                let id = item_action(state, "page", op);
                actions.push(action(&id, label));
                rows.push(row("Grid", op, label, "", &[id]));
            }
        }
        let columns = match text(prefs, "gridItemSize") {
            "small" => 6,
            "large" => 3,
            _ => 4,
        };
        let mut extras = json!({"columns":columns});
        if command == "images" {
            let options = [
                ("all", "All Orientations"),
                ("landscape", "Landscape"),
                ("portrait", "Portrait"),
                ("squarish", "Square"),
            ];
            extras["searchBarAccessory"] = dropdown(
                "orientation",
                orientation(state),
                options.map(|(v, t)| (v.into(), t.into())),
            );
        }
        if !text(state, "collection").is_empty() {
            actions.push(action("collections", "Back to Collections"));
            extras["backActionId"] = json!("collections");
        }
        let empty = if !local_filter && query.is_empty() {
            "Type to search Unsplash"
        } else {
            "No matching results"
        };
        let title = match command {
            "images" => "Unsplash Images",
            "likes" => "Liked Images",
            "collections" if collections => "Unsplash Collections",
            _ => text(state, "collectionTitle"),
        };
        let placeholder = if local_filter {
            "Filter this page"
        } else if collections {
            "Search collections"
        } else {
            "Search images"
        };
        view(
            "Grid",
            title,
            placeholder,
            query,
            empty,
            rows,
            actions,
            extras,
        )
    }

    async fn save_photo(
        &self,
        ctx: &ExtensionContext,
        photo: &Value,
        prefs: &Value,
        purpose: &str,
        personal: bool,
    ) -> Result<PathBuf, String> {
        let id = id(photo).ok_or("Invalid Unsplash photo ID.")?;
        let url = self
            .photo_url(photo, size(prefs))
            .ok_or("Unsplash did not return a supported image URL.")?;
        let target = self
            .0
            .provider_url(
                text(&photo["links"], "download_location"),
                &["api.unsplash.com"],
            )
            .filter(|url| url.path() == format!("/photos/{id}/download"))
            .ok_or("Unsplash did not return a trusted download tracking URL.")?;
        let key = self.credential(personal)?;
        request(self.get(target, &key, personal), TITLE).await?;
        let data = bytes(request(self.0.client.get(url), TITLE).await?, MAX_IMAGE).await?;
        let format = image_type(&data)
            .filter(|kind| matches!(*kind, "jpg" | "png"))
            .ok_or("Unsplash returned an unsupported image format.")?;
        let folder = if purpose == "wallpaper" && !self.0.is_fixture() {
            wallpaper_folder(ctx, text(prefs, "wallpaperPath"))?
        } else {
            ctx.paths.data_dir.join(match purpose {
                "wallpaper" => "wallpapers",
                "copy" => "clipboard",
                _ => "downloads",
            })
        };
        let path = folder.join(format!("{id}-{}.{format}", size(prefs)));
        atomic_write(&path, &data, true)?;
        Ok(path)
    }

    async fn random(&self, ctx: &ExtensionContext, prefs: &Value) -> CoreResult {
        let mut collections: Vec<_> = text(prefs, "collections")
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .collect();
        if collections.len() > 50 || collections.iter().any(|id| !identifier(id)) {
            return Err("Supply at most 50 valid Unsplash collection IDs.".into());
        }
        if collections.is_empty() || prefs["includeDefaults"] == "yes" {
            collections.extend(DEFAULT_COLLECTIONS);
        }
        let key = self.credential(false)?;
        let mut url = self.0.endpoint(API, "/photos/random");
        url.query_pairs_mut()
            .append_pair("orientation", "landscape")
            .append_pair("collections", &collections.join(","));
        let photo = fetch_json(self.get(url, &key, false), TITLE, JSON_LIMIT).await?;
        let path = self
            .save_photo(ctx, &photo, prefs, "wallpaper", false)
            .await?;
        if self.0.is_fixture() {
            return Ok(sdk::no_view("Random wallpaper saved in fixture mode."));
        }
        wallpaper(&path, true).await?;
        Ok(sdk::no_view("Random wallpaper set."))
    }

    async fn invoke(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        let action_id = text(payload, "actionId");
        let prefs = &payload["preferences"];
        if action_id == "orientation" && command == "images" {
            let option = text(&payload["formValues"], "value");
            if !matches!(option, "all" | "portrait" | "landscape" | "squarish") {
                return Err("Unknown orientation.".into());
            }
            let search = text(state, "query").to_owned();
            self.load(command, state, &search, 1, option).await?;
            state["orientation"] = json!(option);
            return Ok(self.render(command, state, prefs));
        }
        if action_id == "collections" && !text(state, "collection").is_empty() {
            let query = text(state, "outerQuery").to_owned();
            let mut next = json!({"query":query,"page":1,"generation":generation(state)});
            self.load(command, &mut next, &query, 1, "all").await?;
            *state = next;
            return Ok(self.render(command, state, prefs));
        }
        if action_id == "back" && state["detail"].is_number() {
            state["detail"] = Value::Null;
            return Ok(self.render(command, state, prefs));
        }
        let (index, op) = parse_item_action(state, action_id)?;
        if index == "page" {
            let page = state["page"].as_u64().unwrap_or(1) as usize;
            let page = match op {
                "previous" if page > 1 => page - 1,
                "next" if state["more"] == true => page + 1,
                _ => return Err("No more Unsplash results.".into()),
            };
            let query = text(state, "query").to_owned();
            let orientation = orientation(state).to_owned();
            self.load(command, state, &query, page, &orientation)
                .await?;
            return Ok(self.render(command, state, prefs));
        }
        let index: usize = index.parse().map_err(|_| "Unknown Unsplash result.")?;
        let item = state["items"]
            .get(index)
            .ok_or("Unknown Unsplash result.")?;
        let collections = command == "collections" && text(state, "collection").is_empty();
        match op {
            "collection" if collections => {
                let id = id(item).ok_or("Unknown collection.")?;
                let title = caption(item, "title", 140);
                let mut next = json!({"generation":generation(state),"collection":id,"collectionTitle":title,
                    "outerQuery":text(state,"query"),"query":"","page":1});
                self.load(command, &mut next, "", 1, "all").await?;
                *state = next;
                Ok(self.render(command, state, prefs))
            }
            "details" if !collections => {
                let title = photo_title(item);
                let description = caption(item, "description", 400);
                let markdown = format!(
                    "# {}\n\nPhotographer {}\n\n{}",
                    escape(&title),
                    escape(&photographer(item)),
                    escape(&description)
                );
                state["detail"] = json!(index);
                Ok(sdk::view(
                    &title,
                    json!({"type":"Detail","props":{
                        "markdown":markdown,"backActionId":"back","actionIds":["back"]
                    }}),
                    vec![action("back", "Back to Results")],
                ))
            }
            "copy" | "open" | "author" | "copyAuthor" | "copyImageUrl" => {
                let url = match op {
                    "author" | "copyAuthor" => self.web(text(&item["user"]["links"], "html")),
                    "copyImageUrl" if !collections => self.photo_url(item, size(prefs)),
                    "copyImageUrl" => None,
                    _ => self.web(text(&item["links"], "html")),
                }
                .ok_or("Unsplash did not provide a trusted link.")?;
                if op.starts_with("copy") {
                    effect(sdk::copy(ctx, url.as_str()).await?)
                } else {
                    effect(sdk::open(ctx, url.as_str()).await?)
                }
            }
            "copyImage" | "download" | "wallpaper" | "wallpaperCurrent" if !collections => {
                if op == "wallpaperCurrent" && !cfg!(target_os = "macos") {
                    return Err("Windows applies wallpaper to all displays.".into());
                }
                let kind = match op {
                    "copyImage" => "copy",
                    "download" => "download",
                    _ => "wallpaper",
                };
                let path = self
                    .save_photo(ctx, item, prefs, kind, command == "likes")
                    .await?;
                match kind {
                    "copy" => effect(
                        ctx.host("host.clipboard.writeImage", json!({"file":path}))
                            .await?,
                    ),
                    "download" => {
                        effect(ctx.host("host.shell.reveal", json!({"path":path})).await?)
                    }
                    _ if self.0.is_fixture() => Ok(sdk::unchanged()),
                    _ => {
                        wallpaper(&path, op == "wallpaper").await?;
                        Ok(sdk::unchanged())
                    }
                }
            }
            _ => Err("Unknown Unsplash action.".into()),
        }
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\u{60}', "&#96;")
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace('*', "\\*")
        .replace('_', "\\_")
        .replace('!', "\\!")
}

fn orientation(state: &Value) -> &str {
    state["orientation"].as_str().unwrap_or("all")
}

fn wallpaper_folder(ctx: &ExtensionContext, pref: &str) -> Result<PathBuf, String> {
    let pref = pref.trim();
    if pref.is_empty() {
        return Ok(ctx.paths.data_dir.join("wallpapers"));
    }
    if pref == "~" || pref.starts_with("~/") || pref.starts_with("~\\") {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .ok_or("Could not resolve the home folder.")?;
        return Ok(PathBuf::from(home).join(pref[1..].trim_start_matches(['/', '\\'])));
    }
    let path = PathBuf::from(pref);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err("Wallpaper Path must be an absolute folder.".into())
    }
}

#[cfg(windows)]
async fn wallpaper(path: &Path, _: bool) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER,
    };
    let wide: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // The pointer is a borrowed, NUL-terminated path and the call is synchronous.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            wide.as_ptr().cast_mut().cast(),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok == 0 {
        Err("Windows could not set the desktop wallpaper.".into())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
async fn wallpaper(path: &Path, all: bool) -> Result<(), String> {
    const SCRIPT: &str = r#"on run argv
    set imageFile to (POSIX file (item 1 of argv)) as alias
    set displayChoice to item 2 of argv
    tell application "System Events"
        if displayChoice is "all" then
            repeat with screen in desktops
                set picture of screen to imageFile
            end repeat
        else
            set picture of current desktop to imageFile
        end if
    end tell
end run"#;
    let mut command = tokio::process::Command::new("/usr/bin/osascript");
    command
        .kill_on_drop(true)
        .args(["-e", SCRIPT, "--"])
        .arg(path)
        .arg(if all { "all" } else { "current" });
    let output = command
        .output()
        .await
        .map_err(|_| "Could not open macOS desktop automation.")?;
    if output.status.success() {
        Ok(())
    } else {
        Err("macOS could not set the wallpaper. Check System Events automation permission.".into())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn wallpaper(_: &Path, _: bool) -> Result<(), String> {
    Err("Wallpaper is available on Windows and macOS.".into())
}

impl Extension for Unsplash {
    fn id(&self) -> &'static str {
        "com.tezbar.native.unsplash"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["images", "collections", "likes", "random"]
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        method: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &payload["preferences"];
            match method {
                "extension:run-command" if command == "random" => self.random(ctx, prefs).await,
                "extension:run-command" => {
                    let query = query(payload)?;
                    *state = json!({"query":query,"page":1,"generation":generation(state)});
                    self.load(command, state, query, 1, "all").await?;
                    Ok(self.render(command, state, prefs))
                }
                "extension:search-text-changed" => {
                    let query = query(payload)?;
                    let orientation = orientation(state).to_owned();
                    if command != "likes" && text(state, "collection").is_empty() {
                        self.load(command, state, query, 1, &orientation).await?;
                    }
                    state["query"] = json!(query);
                    state["detail"] = Value::Null;
                    Ok(self.render(command, state, prefs))
                }
                "extension:invoke-action" => self.invoke(ctx, command, payload, state).await,
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unknown Unsplash operation.".into()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Unsplash(Network::new()?)).await
}
