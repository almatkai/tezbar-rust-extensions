//! Files and folders in Alibaba Cloud OSS.
mod api;
mod transfer;

use crate::kit::{self, tagged, text, After, App, Fault, Page, Row, View};
use api::{Oss, Place};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use transfer::{base, folder, split};

/// Bookmarks of each bucket, and the bucket shown last.
const STORE: &str = "oss-browser";
/// How much of a text file is shown.
const PREVIEW: usize = 200 * 1024;
const IMAGES: [&str; 6] = [".png", ".jpeg", ".jpg", ".svg", ".webp", ".gif"];
const CODE: [&str; 19] = [".go", ".js", ".ts", ".java", ".php", ".css", ".sql", ".html", ".json", ".swift", ".h", ".hpp", ".c", ".cpp", ".cs", ".vue", ".py", ".tsx", ".xml"];

fn size(bytes: u64) -> String {
    // Two decimals, rounded; whole numbers keep large sizes exact.
    let part = |unit: u64| {
        let hundredths = (u128::from(bytes) * 100 + u128::from(unit) / 2) / u128::from(unit);
        format!("{}.{:02}", hundredths / 100, hundredths % 100)
    };
    match bytes {
        0..1024 => format!("{bytes}B"),
        1024..1_048_576 => format!("{}KB", part(1024)),
        1_048_576..1_073_741_824 => format!("{}MB", part(1_048_576)),
        _ => format!("{}GB", part(1_073_741_824)),
    }
}

fn place(screen: &Value) -> Place {
    Place { bucket: text(screen, "bucket").into(), region: text(screen, "region").into() }
}

/// A screen below `screen`, in the same bucket.
fn below(screen: &Value, kind: &str, extra: Value) -> Value {
    kit::with(json!({"kind": kind, "bucket": screen["bucket"], "region": screen["region"]}), extra)
}

fn open(screen: &Value, path: &str) -> Value {
    below(screen, "folder", json!({"path": path, "server": true}))
}

/// What a name typed for a file or a folder may not have. `/` makes folders in a folder name.
fn checked(name: &str, folders: bool) -> Result<String, String> {
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    if name.chars().any(char::is_control) || name.contains('\\') || name.contains("//") || (!folders && name.contains('/')) {
        return Err(if folders { "The name cannot have //, a backslash or a line break" } else { "The name cannot have a slash, a backslash or a line break" }.into());
    }
    if name.split('/').any(|part| part == "." || part == "..") {
        return Err("“.” and “..” cannot be names".into());
    }
    Ok(name.to_owned())
}

/// Object names have at most 1023 bytes.
fn fits(key: &str) -> Result<(), String> {
    if key.len() > 1023 { Err("The name with its folders is too long for OSS".into()) } else { Ok(()) }
}

struct Browser {
    oss: Arc<Oss>,
    page: u16,
    stick: bool,
    link_after: bool,
    style: String,
    threshold: u64,
    downloads: String,
}

/// The address of a file: signed when only the owner may read it. Without the right to read the
/// access rule, a signed one is the one that works.
async fn link(oss: &Oss, place: &Place, key: &str) -> Result<(String, String, String), Fault> {
    let own = oss.acl(place, key).await.map_err(|refused| (refused.code == "AccessDenied").then_some(()).ok_or(refused.fault));
    let own = match own {
        Ok(rule) => rule,
        Err(Ok(())) => String::new(),
        Err(Err(fault)) => return Err(fault),
    };
    let bucket = if own == "default" { oss.acl(place, "").await.unwrap_or_default() } else { String::new() };
    let rule = if own == "default" { &bucket } else { &own };
    let url = if rule.starts_with("public-") { oss.public(place, key)? } else { oss.signed(place, key, chrono::Utc::now())? };
    Ok((url, own, bucket))
}

async fn copy_link(ctx: &ExtensionContext, oss: &Oss, place: &Place, key: &str) -> Result<String, Fault> {
    let (url, ..) = link(oss, place, key).await?;
    ui::checked(sdk::copy(ctx, &url).await?, "Tezbar could not write to the clipboard")?;
    Ok(if url.contains("x-oss-signature=") { format!("The link works for {} minutes", api::LINK / 60) } else { "The file is public".into() })
}

/// Asks before something with the name `key` is replaced in the bucket. `None` means no.
async fn allowed(ctx: &ExtensionContext, oss: &Oss, place: &Place, key: &str) -> Result<Option<bool>, Fault> {
    if !oss.exists(place, key).await? {
        return Ok(Some(false));
    }
    let message = format!("The bucket “{}” already has an object with this name:\n{key}\n\nIts content would be lost.", place.bucket);
    Ok(kit::confirm(ctx, "Replace the Existing Object?", &message, "Replace").await?.then_some(true))
}

impl Browser {
    async fn load_folder(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.oss.ready()?;
        let root = text(screen, "path").is_empty();
        if screen["marks"].is_null() || screen["searching"] != true {
            screen["marks"] = kit::saved(ctx, STORE).await?;
        }
        if root && screen["buckets"].is_null() {
            let own = &self.oss.own;
            let mut buckets = self.oss.buckets().await.unwrap_or_default();
            // Without the right to list buckets, the one of the settings is left. Any other trouble
            // shows below, when its files are listed.
            if !buckets.iter().any(|one| one.bucket == own.bucket) {
                buckets.push(own.clone());
            }
            let last = text(&screen["marks"], "bucket");
            let shown = buckets.iter().find(|one| one.bucket == last).or_else(|| buckets.iter().find(|one| one.bucket == own.bucket)).unwrap_or(own).clone();
            (screen["bucket"], screen["region"]) = (json!(shown.bucket), json!(shown.region));
            screen["buckets"] = buckets.iter().map(|one| json!([one.bucket, one.region])).collect();
        }
        let more = screen["appending"] == true;
        let marker = if more { text(screen, "marker").to_owned() } else { String::new() };
        let prefix = format!("{}{}", text(screen, "path"), text(screen, "query"));
        let found = self.oss.list(&place(screen), &prefix, &marker, self.page, true).await?;
        for name in ["files", "folders"] {
            // The folder itself is an object, too.
            let new = kit::array(&found[name]).iter().filter(|row| !text(row, "key").ends_with('/')).cloned();
            let before = if more { kit::array(&screen[name]).to_vec() } else { vec![] };
            screen[name] = before.into_iter().chain(new).collect();
        }
        screen["more"] = json!(!found["marker"].is_null());
        screen["marker"] = found["marker"].clone();
        Ok(())
    }

    async fn load_file(&self, screen: &mut Value) -> Result<(), Fault> {
        let (place, key) = (place(screen), text(screen, "key").to_owned());
        let (url, own, bucket) = link(&self.oss, &place, &key).await?;
        let ending = split(base(&key)).1.to_lowercase();
        let ending = ending.as_str();
        let shown = if IMAGES.contains(&ending) {
            format!("![]({url})")
        } else if CODE.contains(&ending) || [".md", ".txt"].contains(&ending) {
            let empty = screen["size"] == 0;
            let (body, _) = if empty { Default::default() } else { crate::wire::body(self.oss.get(&place, &key, Some(PREVIEW)).await?, PREVIEW).await? };
            let body = ui::bounded(&String::from_utf8_lossy(&body), PREVIEW * 2);
            let cut = if screen["size"].as_u64().unwrap_or(0) > 200 * 1024 { "*This is the beginning of the file.*\n\n" } else { "" };
            match ending {
                ".md" => format!("{cut}{body}"),
                ".txt" => format!("{cut}{}", kit::fenced("", &body)),
                _ => format!("{cut}{}", kit::fenced(&ending[1..], &body)),
            }
        } else {
            format!("There is no preview for {} files.", if ending.is_empty() { "such".into() } else { ui::escape_markdown(ending) })
        };
        (screen["preview"], screen["acl"], screen["bucket_acl"]) = (json!(shown), json!(own), json!(bucket));
        Ok(())
    }

    async fn download(&self, ctx: &ExtensionContext, screen: &Value, data: &Value) -> Result<After, Fault> {
        let (place, key) = (place(screen), text(data, "key").to_owned());
        let path = transfer::target(&transfer::downloads(&self.downloads)?, &key);
        let there = path.symlink_metadata().is_ok();
        if there && !kit::confirm(ctx, "Replace the Existing File?", &format!("This file is on your computer already:\n{}\n\nIts content would be lost.", path.display()), "Replace").await? {
            return Ok(After::Stay);
        }
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if data["size"].as_u64().unwrap_or(0) > self.threshold {
            let (oss, said) = (self.oss.clone(), name.clone());
            let work = async move {
                transfer::fetch(&oss, &place, &key, &path, there).await?;
                Ok(("File Downloaded".to_owned(), path.display().to_string()))
            };
            transfer::background(ctx, format!("“{name}” Was Not Downloaded"), work).await?;
            return kit::said("Downloading in the Background", format!("A notification tells you when “{said}” is there"));
        }
        transfer::patient(transfer::fetch(&self.oss, &place, &key, &path, there)).await?;
        let shown = ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await;
        kit::said("File Downloaded", if shown.is_ok() { name } else { path.display().to_string() })
    }

    async fn upload(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let Some(path) = kit::chosen(payload, "file").first().map(PathBuf::from) else {
            return Err(kit::invalid(screen, payload, &[("file", "Choose a file".into())]));
        };
        let length = transfer::measure(&path)?;
        let (local, style) = (path.clone(), self.style.clone());
        let name = tokio::task::spawn_blocking(move || transfer::upload_name(&local, &style)).await.map_err(|_| "Reading the file was interrupted.")??;
        let (place, key) = (place(screen), format!("{}{}", text(screen, "path"), checked(&name, false)?));
        fits(&key)?;
        let Some(replace) = allowed(ctx, &self.oss, &place, &key).await? else { return Ok(After::Stay) };
        if length > self.threshold {
            let (oss, context, wanted) = (self.oss.clone(), ctx.host_client.clone(), self.link_after);
            let work = async move {
                transfer::send(&oss, &place, &key, &path, replace).await?;
                let mut said = key.clone();
                if wanted {
                    let copied = match link(&oss, &place, &key).await {
                        Ok((url, ..)) => context.call("host.clipboard.write", json!({"text": url})).await.is_ok(),
                        Err(_) => false,
                    };
                    said.push_str(if copied { " · its link is in the clipboard" } else { " · its link could not be copied" });
                }
                Ok(("File Uploaded".to_owned(), said))
            };
            transfer::background(ctx, format!("“{name}” Was Not Uploaded"), work).await?;
            return kit::done("Uploading in the Background", format!("A notification tells you when “{name}” is there"));
        }
        transfer::patient(async { Ok(transfer::send(&self.oss, &place, &key, &path, replace).await?) }).await?;
        // The file is there now, so trouble with its link must not look like a failed upload.
        let said = match self.link_after {
            true => copy_link(ctx, &self.oss, &place, &key).await.map_or_else(|_| "Its link could not be copied".into(), |about| format!("Link copied. {about}")),
            false => name,
        };
        kit::done("File Uploaded", said)
    }

    async fn new_folder(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let typed = kit::given(payload, "name").trim_matches('/');
        let key = checked(typed, true).map(|name| format!("{}{name}/", text(screen, "path"))).and_then(|key| fits(&key).map(|()| key));
        let key = key.map_err(|error| kit::invalid(screen, payload, &[("name", error)]))?;
        let place = place(screen);
        match self.oss.put(&place, &key, "application/x-directory", Default::default(), 0, false).await {
            Err(refused) if refused.code == "FileAlreadyExists" => Err(kit::invalid(screen, payload, &[("name", "There is such a folder already".into())])),
            Err(refused) => Err(refused.fault),
            Ok(()) => kit::done("Folder Created", key),
        }
    }

    /// "Rename" and "Copy": a copy under the new name, and for a rename the old object goes.
    async fn copy(&self, ctx: &ExtensionContext, place: &Place, from: &str, to: &str, rename: bool) -> Result<bool, Fault> {
        fits(to)?;
        api::reachable(from)?;
        let Some(replace) = allowed(ctx, &self.oss, place, to).await? else { return Ok(false) };
        self.oss.copy(place, from, to, replace).await?;
        if rename {
            self.oss.delete(place, from).await.map_err(|refused| Fault::titled("The Old File Is Still There", format!("The file was copied to its new name, but the old one could not be deleted. {}", refused.fault.message)))?;
        }
        Ok(true)
    }

    async fn delete_file(&self, ctx: &ExtensionContext, screen: &Value, key: &str) -> Result<After, Fault> {
        let place = place(screen);
        let message = format!("{key}\n\nThe object is deleted from the bucket “{}” for good.", place.bucket);
        if !kit::confirm(ctx, "Delete This File?", &message, "Delete").await? {
            return Ok(After::Stay);
        }
        self.oss.delete(&place, key).await?;
        if screen["kind"] == "file" { kit::done("File Deleted", key) } else { kit::changed("File Deleted", key) }
    }

    async fn delete_folder(&self, ctx: &ExtensionContext, screen: &Value, key: &str) -> Result<After, Fault> {
        let place = place(screen);
        let inside = self.oss.list(&place, key, "", 2, false).await?;
        if kit::array(&inside["files"]).iter().any(|file| file["key"] != *key) {
            return Err(Fault::titled("The Folder Is Not Empty", "Only an empty folder can be deleted. Delete the files in it first."));
        }
        let message = format!("{key}\n\nThe empty folder is deleted from the bucket “{}” for good.", place.bucket);
        if !kit::confirm(ctx, "Delete This Folder?", &message, "Delete").await? {
            return Ok(After::Stay);
        }
        self.oss.delete(&place, key).await?;
        bookmark(ctx, &place.bucket, key, false).await?;
        kit::changed("Folder Deleted", key)
    }

    /// Actions that every row and an empty folder have.
    fn common(&self, screen: &Value, folder: &str, view: &mut View, ids: &mut Vec<String>) {
        ids.push(view.action("New Folder", "push", below(screen, "new", json!({"path": folder}))));
        kit::key(view, &["cmd"], "n");
        ids.push(view.action("Upload to Current Folder", "push", below(screen, "upload", json!({"path": folder}))));
        kit::key(view, &["cmd"], "u");
        if !marks(screen).is_empty() {
            ids.push(view.action("Open Bookmarks", "push", below(screen, "marks", json!({}))));
            kit::key(view, &["cmd", "shift"], "b");
        }
        ids.push(kit::refresh(view));
        ids.push(view.action("Open Preferences", "settings", Value::Null));
        kit::key(view, &["cmd", "shift"], "p");
    }

    fn folder_row(&self, screen: &Value, path: &str, sticky: bool, view: &mut View) -> Value {
        let marked = marks(screen).iter().any(|mark| mark == path);
        let mut ids = vec![view.action("Open Folder", "push", open(screen, path))];
        ids.push(view.action("Upload to Selected Folder", "push", below(screen, "upload", json!({"path": path}))));
        kit::key(view, &["cmd"], "t");
        ids.push(view.action(if marked { "Remove from Bookmarks" } else { "Add to Bookmarks" }, "mark", json!({"path": path, "on": !marked})));
        kit::key(view, if marked { &["cmd", "opt"] } else { &["cmd"] }, "b");
        ids.push(kit::danger(view, "Delete Folder", "delete-folder", path));
        self.common(screen, folder(path), view, &mut ids);
        let icon = kit::icon("▣", if sticky { "yellow" } else { "blue" });
        let accessories = vec![kit::note(if marked && !sticky { "★" } else { "" }), kit::note("Folder")];
        let id = format!("{}:{path}", if sticky { "mark" } else { "folder" });
        let title = if base(path).is_empty() { "(no name)" } else { base(path) };
        Row { id: &ui::clean_line(&id, 1200), title, subtitle: if sticky { path } else { "" }, icon, accessories, actions: ids }.build()
    }

    fn file_actions(&self, file: &Value, detail: bool, view: &mut View) -> Vec<String> {
        let mut ids = vec![view.action("Copy URL to Clipboard", "link", file.clone())];
        ids.push(view.action("Open in Browser", "browse", file.clone()));
        kit::key(view, &["cmd"], "o");
        ids.push(view.action("Download File", "download", file.clone()));
        kit::key(view, &["cmd"], "s");
        if !detail {
            ids.push(view.action("Copy File", "copy-file", file.clone()));
            kit::key(view, &["cmd"], "d");
        }
        ids
    }

    fn file_row(&self, screen: &Value, file: &Value, view: &mut View) -> Value {
        let key = text(file, "key");
        let mut ids = vec![view.action("Show Details", "push", below(screen, "file", file.clone()))];
        ids.extend(self.file_actions(file, false, view));
        ids.push(view.action("Rename File", "push", below(screen, "rename", json!({"key": key}))));
        ids.push(kit::danger(view, "Delete File", "delete", key));
        self.common(screen, folder(key), view, &mut ids);
        let accessories = vec![kit::note(size(file["size"].as_u64().unwrap_or(0))), kit::note(kit::moment(text(file, "time"), kit::MINUTE))];
        let title = if base(key).is_empty() { "(no name)" } else { base(key) };
        Row { id: &ui::clean_line(&format!("file:{key}"), 1200), title, icon: kit::icon("▤", "secondary-text"), accessories, actions: ids, ..Row::default() }.build()
    }

    fn draw_folder(&self, screen: &Value, view: &mut View) -> Page {
        let path = text(screen, "path");
        let mut children = vec![];
        if path.is_empty() && self.stick && text(screen, "query").is_empty() && !marks(screen).is_empty() {
            let rows = marks(screen).iter().map(|mark| self.folder_row(screen, mark, true, view)).collect();
            children.push(ui::section("Bookmarks", rows));
        }
        let folders: Vec<Value> = kit::array(&screen["folders"]).iter().filter_map(Value::as_str).map(|path| self.folder_row(screen, path, false, view)).collect();
        let files: Vec<Value> = kit::array(&screen["files"]).iter().map(|file| self.file_row(screen, file, view)).collect();
        for (title, rows) in [("Folders", folders), ("Files", files)] {
            if !rows.is_empty() {
                children.push(ui::section(&format!("{title} ({})", rows.len()), rows));
            }
        }
        if children.is_empty() {
            let mut ids = vec![];
            self.common(screen, path, view, &mut ids);
            children.push(kit::nothing(screen, "Nothing Here", "This folder is empty.", &ids));
        }
        children.extend(self.menu(screen, view));
        let title = if path.is_empty() { text(screen, "bucket").to_owned() } else { ui::clean_line(base(path), 200) };
        Page::new(title, kit::searchable(screen, &format!("Search names that begin with … in /{}", ui::clean_line(path, 200)), false, children))
    }

    fn draw_file(&self, screen: &Value, view: &mut View) -> Page {
        let (key, plain) = (text(screen, "key"), "primary-text");
        let file = json!({"key": key, "size": screen["size"], "time": screen["time"]});
        let mut ids = self.file_actions(&file, true, view);
        ids.push(kit::danger(view, "Delete File", "delete", key));
        let or_unknown = |rule: &str| if rule.is_empty() { "unknown".to_owned() } else { rule.to_owned() };
        let facts = vec![
            tagged("Name", base(key), "blue"), tagged("Kind", split(base(key)).1.trim_start_matches('.').to_uppercase(), plain),
            tagged("Size", size(screen["size"].as_u64().unwrap_or(0)), plain), tagged("Date added", kit::moment(text(screen, "time"), kit::MINUTE), plain),
            tagged("ACL", or_unknown(text(screen, "acl")), plain), tagged("Bucket ACL", if screen["acl"] == "default" { or_unknown(text(screen, "bucket_acl")) } else { String::new() }, plain),
        ];
        Page::new(ui::clean_line(key, 300), kit::detail(text(screen, "preview"), facts, ids))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let path = text(screen, "path");
        let to = kit::describe("Folder", &format!("{}/{}", text(screen, "bucket"), ui::clean_line(path, 500)));
        match text(screen, "kind") {
            "new" => {
                let submit = view.submit("Create Folder", "new", Value::Null);
                Page::new("New Folder", kit::form(vec![to, kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Folder name", "info": "photos/2026 makes a folder in a folder."}))], vec![submit]))
            }
            "rename" => {
                let submit = view.submit("Rename File", "rename", Value::Null);
                Page::new("Rename File", kit::form(vec![kit::field("TextField", "name", "Name", screen, json!(base(text(screen, "key"))), json!({"placeholder": "File name"}))], vec![submit]))
            }
            _ => {
                let submit = view.submit("Upload", "upload", Value::Null);
                Page::new("Upload File", kit::form(vec![to, kit::field("FilePicker", "file", "File", screen, json!([]), json!({"allowMultipleSelection": false}))], vec![submit]))
            }
        }
    }
}

/// The bookmarked folders of the bucket.
fn marks(screen: &Value) -> Vec<String> {
    kit::strings(&screen["marks"]["bookmarks"][text(screen, "bucket")])
}

async fn bookmark(ctx: &ExtensionContext, bucket: &str, path: &str, on: bool) -> Result<Value, Fault> {
    let (bucket, path) = (bucket.to_owned(), path.to_owned());
    let work = move |store: &mut Value| {
        let mut all = store["bookmarks"].as_object().cloned().unwrap_or_default();
        let mut paths = all.get(&bucket).map(kit::strings).unwrap_or_default();
        paths.retain(|one| *one != path);
        if on {
            paths.push(path);
        }
        all.insert(bucket, json!(paths));
        store["bookmarks"] = json!(all);
        Ok(store.clone())
    };
    kit::change(ctx, STORE, work).await
}

impl App for Browser {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "folder", "path": "", "server": true, "bucket": self.oss.own.bucket, "region": self.oss.own.region})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "folder" => self.load_folder(ctx, screen).await,
            "file" => self.load_file(screen).await,
            "marks" => {
                screen["marks"] = kit::saved(ctx, STORE).await?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "folder" => self.draw_folder(screen, view),
            "file" => self.draw_file(screen, view),
            "marks" => {
                let mut rows: Vec<Value> = marks(screen).iter().map(|mark| self.folder_row(screen, mark, true, view)).collect();
                if rows.is_empty() {
                    rows.push(ui::empty("List.EmptyView", "No Bookmarks", "Add folders to the bookmarks to find them here.", &[]));
                }
                Page::new("Bookmarks", kit::list(rows, json!({"searchBarPlaceholder": "Search bookmarks"})))
            }
            _ => self.draw_form(screen, view),
        }
    }

    /// The buckets, grouped by region. Kept when a bucket cannot be listed.
    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let buckets = kit::array(&screen["buckets"]);
        if !text(screen, "path").is_empty() || buckets.is_empty() {
            return None;
        }
        let mut menu = view.dropdown("Select Bucket", text(screen, "bucket"), "bucket", std::iter::empty());
        let mut regions: Vec<(&str, Vec<Value>)> = vec![];
        for bucket in buckets {
            let (name, region) = (bucket[0].as_str().unwrap_or_default(), bucket[1].as_str().unwrap_or_default());
            let item = ui::node("List.Dropdown.Item", json!({"value": name, "title": name}), vec![]);
            match regions.iter_mut().find(|(known, _)| *known == region) {
                Some((_, items)) => items.push(item),
                None => regions.push((region, vec![item])),
            }
        }
        menu["children"] = regions.into_iter().map(|(region, items)| ui::node("List.Dropdown.Section", json!({"title": format!("Region: {region}")}), items)).collect();
        Some(menu)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let key = text(&data, "key").to_owned();
        match verb {
            "bucket" => {
                let name = kit::given(payload, "value").to_owned();
                let Some(bucket) = kit::array(&screen["buckets"]).iter().find(|bucket| bucket[0] == *name).cloned() else { return Ok(After::Redraw) };
                if screen["bucket"] == bucket[0] {
                    return Ok(After::Redraw);
                }
                (screen["bucket"], screen["region"]) = (bucket[0].clone(), bucket[1].clone());
                (screen["files"], screen["folders"], screen["marker"]) = (Value::Null, Value::Null, Value::Null);
                kit::change(ctx, STORE, move |store| {
                    store["bucket"] = json!(name);
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            "mark" => {
                let on = data["on"] == true;
                screen["marks"] = bookmark(ctx, text(screen, "bucket"), text(&data, "path"), on).await?;
                kit::said(if on { "Bookmark Added" } else { "Bookmark Removed" }, text(&data, "path"))
            }
            "link" => {
                let about = copy_link(ctx, &self.oss, &place(screen), &key).await?;
                kit::said("Copied to Clipboard", about)
            }
            "browse" => {
                ui::open_url(ctx, &link(&self.oss, &place(screen), &key).await?.0).await?;
                Ok(After::Stay)
            }
            "download" => self.download(ctx, screen, &data).await,
            "copy-file" => {
                let (stem, ending) = split(base(&key));
                let to = format!("{}{stem} copy{ending}", folder(&key));
                if self.copy(ctx, &place(screen), &key, &to, false).await? { kit::changed("File Copied", to) } else { Ok(After::Stay) }
            }
            "rename" => {
                let from = text(screen, "key").to_owned();
                let to = checked(kit::given(payload, "name"), false).map(|name| format!("{}{name}", folder(&from))).map_err(|error| kit::invalid(screen, payload, &[("name", error)]))?;
                kit::typed(screen, payload);
                // Copying an object onto itself and deleting the old one would leave nothing.
                if to == from {
                    return kit::done("Name Unchanged", to);
                }
                if self.copy(ctx, &place(screen), &from, &to, true).await? { kit::done("File Renamed", to) } else { Ok(After::Stay) }
            }
            "new" => self.new_folder(payload, screen).await,
            "upload" => self.upload(ctx, payload, screen).await,
            "delete" => self.delete_file(ctx, screen, data.as_str().unwrap_or_default()).await,
            "delete-folder" => self.delete_folder(ctx, screen, data.as_str().unwrap_or_default()).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let given = |name: &str| text(preferences, name).trim().to_owned();
    let typed = given("endPoint");
    // An address without its scheme is meant to be a secure one.
    let address = if typed.contains("://") { typed.clone() } else { format!("https://{typed}") };
    let endpoint = url::Url::parse(&address).ok().filter(|url| !typed.is_empty() && matches!(url.scheme(), "https" | "http") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none());
    let oss = Oss {
        id: given("accessKeyId"), secret: given("accessKeySecret"), own: Place { bucket: given("bucket"), region: given("region") }, endpoint, custom: preferences["useCustomDomain"] == true,
    };
    let browser = Browser {
        oss: Arc::new(oss),
        page: given("pageSize").parse().ok().filter(|n| (1..=1000).contains(n)).unwrap_or(100),
        stick: preferences["stickBookmark"] != false,
        link_after: preferences["copyUrlAfterUpload"] != false,
        style: given("renameFileAs"),
        threshold: given("streamThreshold").parse::<u64>().ok().filter(|n| (1..=1000).contains(n)).unwrap_or(50) * 1024 * 1024,
        downloads: given("downloadLoc"),
    };
    kit::serve(&browser, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_names() {
        assert_eq!([size(0), size(1023), size(1536), size(5 * 1024 * 1024), size(u64::MAX)], ["0B", "1023B", "1.50KB", "5.00MB", "17179869184.00GB"]);
        for good in ["Отчёт.pdf", "a b", "..a", "😀"] {
            assert_eq!(checked(good, false).as_deref(), Ok(good));
        }
        for bad in ["", "a/b", "..", "a\nb", "a\\b", "."] {
            assert!(checked(bad, false).is_err(), "{bad}");
        }
        assert!(checked("a/b", true).is_ok() && checked("a//b", true).is_err() && checked("a/../b", true).is_err());
        assert!(fits(&"я".repeat(511)).is_ok() && fits(&"я".repeat(512)).is_err());
    }
}
