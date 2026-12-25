//! The profiles with their keys, requests to v0, and files on their way to it.
use crate::{kit::{self, text, Fault}, secrets};
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const API: &str = "https://api.v0.dev/v1";
const KEYS: &str = "https://v0.app/chat/settings/keys";
const VAULT: &str = "profiles";
/// The profile with the key from the settings. It is always there.
pub const DEFAULT: &str = "default";
const MOST_BYTES: u64 = 20 * 1024 * 1024;
const MOST_FILES: usize = 500;

// --- profiles -----------------------------------------------------------------------------------

/// All profiles, the default one first. Only the default one has no key of its own.
fn all(vault: &Value) -> Vec<Value> {
    let mut profiles: Vec<Value> = kit::objects(&vault["profiles"]).into_iter().filter(|profile| !text(profile, "id").is_empty()).collect();
    if !profiles.iter().any(|profile| profile["id"] == DEFAULT) {
        profiles.insert(0, json!({"id": DEFAULT, "name": "Default Profile"}));
    }
    profiles
}

fn active(vault: &Value, profiles: &[Value]) -> String {
    let id = text(vault, "active");
    if profiles.iter().any(|profile| text(profile, "id") == id) { id.to_owned() } else { DEFAULT.to_owned() }
}

/// The profiles without their keys, and the id of the active one.
pub async fn profiles(ctx: &ExtensionContext) -> Result<(Vec<Value>, String), String> {
    let vault = secrets::load(ctx, VAULT).await?;
    let mut profiles = all(&vault);
    let active = active(&vault, &profiles);
    for profile in profiles.iter_mut().filter_map(Value::as_object_mut) {
        profile.remove("apiKey");
    }
    Ok((profiles, active))
}

/// Changes the profiles; `change` gets the list and the id of the active one.
pub async fn edit(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>, &mut String) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    secrets::update(ctx, VAULT, move |vault| {
        let mut profiles = all(vault);
        let mut active = active(vault, &profiles);
        change(&mut profiles, &mut active)?;
        *vault = json!({"profiles": profiles, "active": active});
        Ok(())
    })
    .await
}

// --- requests -----------------------------------------------------------------------------------

pub struct Access {
    key: String,
    /// The scope the active profile prefers.
    pub scope: String,
}

impl Access {
    /// The access of one profile, or of the active one.
    pub async fn new(ctx: &ExtensionContext, preferences: &Value, profile: Option<&str>) -> Result<Self, Fault> {
        let vault = secrets::load(ctx, VAULT).await?;
        let profiles = all(&vault);
        let id = profile.map_or_else(|| active(&vault, &profiles), str::to_owned);
        let found = profiles.iter().find(|profile| text(profile, "id") == id).ok_or("This profile was deleted")?;
        let own = text(found, "apiKey").trim();
        let key = if own.is_empty() { text(preferences, "apiKey").trim() } else { own };
        if key.is_empty() {
            return Err(Fault::setup("Add a v0 API Key", "Create a key in your v0 account and enter it in the extension settings.").link("Get v0 API Key", KEYS));
        }
        Ok(Self { key: key.to_owned(), scope: text(found, "defaultScope").to_owned() })
    }

    fn request(&self, method: Method, path: &str, scope: &str) -> Request {
        let request = Request::new(method, format!("{API}{path}")).bearer(&self.key).limit(24 * 1024 * 1024);
        if scope.is_empty() || !scope.bytes().all(|b| b.is_ascii_graphic()) { request } else { request.header("X-Scope", scope) }
    }

    /// v0 says in a sentence what is wrong; everything else is told by the status.
    fn judge(&self, reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
        if reply.status == 401 {
            return Err(Fault::setup("Key Not Accepted", "v0 did not accept the API key. Check it in the extension settings or in the active profile.").link("Get v0 API Key", KEYS));
        }
        let said = if (400..500).contains(&reply.status) { reply.json().ok().map(|body| ui::clean_line(text(&body["error"], "message"), 400)) } else { None };
        let said = said.unwrap_or_default().replace(&self.key, "[hidden]");
        kit::judge(reply, "v0").map_err(|fault| if said.is_empty() { fault } else { Fault { message: said, ..fault } })
    }

    pub async fn get(&self, path: &str, scope: &str) -> Result<Value, Fault> {
        self.judge(kit::read(|| self.request(Method::GET, path, scope).timeout(30)).await?)
    }

    /// Changes something. It is sent once.
    pub async fn send(&self, method: Method, path: &str, scope: &str, body: Value) -> Result<Value, Fault> {
        let request = self.request(method, path, scope).timeout(90);
        let reply = kit::write(if body.is_null() { request } else { request.body(Body::Json(body)) }).await?;
        // Deleting may answer without content.
        if reply.status == 204 { Ok(Value::Null) } else { self.judge(reply) }
    }
}

/// An id as a part of a path.
pub fn part(id: &str) -> String {
    sdk::encode_component(id)
}

// --- files --------------------------------------------------------------------------------------

fn mime(path: &Path) -> &'static str {
    let end = path.extension().and_then(|end| end.to_str()).unwrap_or_default().to_ascii_lowercase();
    match end.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn unreadable(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    format!("“{}” could not be read", ui::clean_line(&name, 100))
}

/// Files as data addresses.
pub async fn attachments(paths: Vec<String>) -> Result<Vec<Value>, String> {
    let work = move || {
        let mut left = MOST_BYTES;
        let mut found = vec![];
        for path in paths.iter().map(Path::new) {
            let size = path.metadata().ok().filter(|about| about.is_file()).ok_or_else(|| unreadable(path))?.len();
            left = left.checked_sub(size).ok_or("The attachments are larger than 20 MB in all")?;
            let bytes = std::fs::read(path).map_err(|_| unreadable(path))?;
            found.push(json!({"url": format!("data:{};base64,{}", mime(path), base64::engine::general_purpose::STANDARD.encode(bytes))}));
        }
        Ok(found)
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the files was interrupted")?
}

/// Text files for a new chat.
#[derive(Default)]
pub struct Source {
    pub files: Vec<Value>,
    pub bytes: u64,
    /// Files that are not text, and links.
    pub skipped: usize,
}

/// Folders are read with everything in them, except what tools put there.
fn collect(path: &Path, name: &str, depth: usize, out: &mut Source) -> Result<(), String> {
    let about = path.symlink_metadata().map_err(|_| unreadable(path))?;
    if about.is_dir() {
        if depth > 20 {
            return Err("The folders are nested too deeply".into());
        }
        let mut inside: Vec<PathBuf> = std::fs::read_dir(path).map_err(|_| unreadable(path))?.filter_map(|entry| Some(entry.ok()?.path())).collect();
        inside.sort();
        for entry in inside {
            let file = entry.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if [".git", "node_modules", ".next", ".DS_Store"].contains(&file.as_str()) {
                continue;
            }
            collect(&entry, &if name.is_empty() { file } else { format!("{name}/{file}") }, depth + 1, out)?;
        }
        return Ok(());
    }
    if !about.is_file() {
        out.skipped += 1;
        return Ok(());
    }
    if out.bytes.saturating_add(about.len()) > MOST_BYTES {
        return Err("The files are larger than 20 MB in all".into());
    }
    let bytes = std::fs::read(path).map_err(|_| unreadable(path))?;
    match String::from_utf8(bytes) {
        Ok(content) if !content.contains('\0') => {
            if out.files.len() >= MOST_FILES {
                return Err(format!("There are more than {MOST_FILES} files. Choose fewer"));
            }
            out.bytes += about.len();
            out.files.push(json!({"name": name, "content": content}));
        }
        _ => out.skipped += 1,
    }
    Ok(())
}

pub async fn source(paths: Vec<String>) -> Result<Source, String> {
    let work = move || {
        let mut out = Source::default();
        for path in paths.iter().map(Path::new) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // Names inside a folder begin below it, as in a project.
            collect(path, if path.is_dir() { "" } else { &name }, 0, &mut out)?;
        }
        Ok(out)
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the files was interrupted")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_profile_is_always_there() {
        assert_eq!(all(&json!({}))[0]["id"], DEFAULT);
        let vault = json!({"profiles": [{"id": "a", "name": "A"}, 5, {"name": "no id"}], "active": "a"});
        let profiles = all(&vault);
        assert_eq!((profiles.len(), active(&vault, &profiles).as_str()), (2, "a"));
        assert_eq!(active(&json!({"active": "gone"}), &profiles), DEFAULT);
    }

    #[test]
    fn folders_become_files_with_paths() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for (name, content) in [("src/app.ts", &b"let a"[..]), ("node_modules/x.js", b"no"), ("logo.png", b"\x89PNG\0\xff"), ("readme.md", "Привет".as_bytes())] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let mut out = Source::default();
        collect(root, "", 0, &mut out).unwrap();
        assert_eq!(out.files, [json!({"name": "readme.md", "content": "Привет"}), json!({"name": "src/app.ts", "content": "let a"})]);
        assert_eq!((out.skipped, out.bytes), (1, 17));
        assert!(collect(&root.join("missing"), "missing", 0, &mut out).unwrap_err().contains("missing"));
        assert_eq!((mime(Path::new("a.PNG")), mime(Path::new("a"))), ("image/png", "application/octet-stream"));
    }
}
