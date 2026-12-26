//! Packs a folder and uploads it for a new Zeabur project.
//!
//! What goes into the archive is decided the way the original does it: the usual folders with
//! tools and downloads and all hidden folders stay out, and so does everything the `.gitignore`
//! at the top of the folder names. Links are never followed, because they can lead out of it.
use super::api;
use crate::kit::{self, text, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web::{Body, Request};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const LEFT_OUT: [&str; 6] = ["node_modules/", ".git/", ".zeabur/", "venv/", "env/", ".*/"];
const MOST_FILES: usize = 20_000;
const MOST_BYTES: u64 = 200 * 1024 * 1024;
const DEEPEST: usize = 60;
const UPLOAD: &str = "https://api.zeabur.com/v2/upload";

#[derive(Debug, PartialEq)]
pub struct Entry {
    /// Below the folder, with `/` between the parts.
    pub name: String,
    pub size: u64,
}

#[derive(Default)]
pub struct Plan {
    pub files: Vec<Entry>,
    pub bytes: u64,
    /// Files and folders that stay out because of a rule.
    pub skipped: usize,
    /// Links that are not followed.
    pub links: usize,
}

impl Plan {
    /// Changes when a file was added, removed or changed its size.
    pub fn print(&self) -> String {
        let mut hash = Sha256::new();
        for file in &self.files {
            hash.update(format!("{}\0{}\0", file.name, file.size));
        }
        STANDARD.encode(hash.finalize())
    }

    /// Files whose names say that they hold keys or passwords.
    pub fn delicate(&self) -> Vec<&str> {
        let secret = |name: &str| {
            let last = name.rsplit('/').next().unwrap_or_default().to_lowercase();
            last.starts_with(".env") && !last.contains("example") || [".pem", ".key", ".p12", ".pfx", ".keystore"].iter().any(|end| last.ends_with(end)) || last.starts_with("id_rsa") || last.starts_with("id_ed25519")
        };
        self.files.iter().map(|file| file.name.as_str()).filter(|name| secret(name)).collect()
    }
}

fn rules(root: &Path) -> Result<Gitignore, String> {
    let mut builder = GitignoreBuilder::new(root);
    let path = root.join(".gitignore");
    let mut own = String::new();
    // A link is not read here either.
    if fs::symlink_metadata(&path).is_ok_and(|about| about.is_file()) {
        let mut bytes = vec![];
        File::open(&path).and_then(|file| file.take(1024 * 1024).read_to_end(&mut bytes)).map_err(|_| "The .gitignore of this folder could not be read, so nothing is sent.")?;
        own = String::from_utf8_lossy(&bytes).into_owned();
    }
    for line in LEFT_OUT.into_iter().chain(own.trim_start_matches('\u{feff}').lines()) {
        // Git also ignores a line it cannot read.
        let _ = builder.add_line(None, line);
    }
    builder.build().map_err(|_| "The .gitignore of this folder could not be read, so nothing is sent.".into())
}

/// The folder that was chosen, if it is one that can be sent.
pub fn folder(raw: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(raw.trim());
    if raw.trim().is_empty() {
        return Err("Choose the folder of your project.".into());
    }
    let path = fs::canonicalize(&path).ok().filter(|path| path.is_dir()).ok_or("This folder does not exist any more.")?;
    let home = dirs::home_dir().and_then(|home| fs::canonicalize(home).ok());
    if path.parent().is_none() || home.is_some_and(|home| home.starts_with(&path)) {
        return Err("This is a whole drive or your home folder. Choose the folder of one project.".into());
    }
    Ok(path)
}

/// Looks at everything below the folder and decides what would be sent.
pub fn scan(root: &Path) -> Result<Plan, String> {
    let rules = rules(root)?;
    let mut plan = Plan::default();
    walk(root, "", 0, &rules, &mut plan)?;
    plan.files.sort_by(|a, b| a.name.cmp(&b.name));
    if plan.files.is_empty() {
        return Err("There is nothing to send in this folder: it is empty, or everything in it is ignored.".into());
    }
    Ok(plan)
}

fn walk(dir: &Path, base: &str, depth: usize, rules: &Gitignore, plan: &mut Plan) -> Result<(), String> {
    if depth > DEEPEST {
        return Err("The folders are nested too deeply.".into());
    }
    let unreadable = |name: &str| format!("{} could not be read, so nothing is sent.", if name.is_empty() { "The folder" } else { name });
    for entry in fs::read_dir(dir).map_err(|_| unreadable(base))? {
        let entry = entry.map_err(|_| unreadable(base))?;
        let name = entry.file_name().into_string().map_err(|_| format!("A file name in {} is not valid text.", if base.is_empty() { "the folder" } else { base }))?;
        let name = if base.is_empty() { name } else { format!("{base}/{name}") };
        let kind = entry.file_type().map_err(|_| unreadable(&name))?;
        if rules.matched(&name, kind.is_dir()).is_ignore() {
            plan.skipped += 1;
        } else if kind.is_symlink() {
            plan.links += 1;
        } else if kind.is_dir() {
            walk(&entry.path(), &name, depth + 1, rules, plan)?;
        } else if kind.is_file() {
            let size = entry.metadata().map_err(|_| unreadable(&name))?.len();
            plan.bytes = plan.bytes.saturating_add(size);
            plan.files.push(Entry { name, size });
            if plan.files.len() > MOST_FILES || plan.bytes > MOST_BYTES {
                return Err(format!("This folder is too large. At most {MOST_FILES} files with {} MB together can be sent. Is this the folder of one project, and does its .gitignore name the build results?", MOST_BYTES / 1024 / 1024));
            }
        } else {
            plan.skipped += 1;
        }
    }
    Ok(())
}

/// The archive of exactly the files the user has seen.
pub fn pack(root: &Path, print: &str) -> Result<Vec<u8>, String> {
    let changed = || "The folder has changed since you looked at the list. Go back and choose it again.".to_owned();
    let plan = scan(root)?;
    if plan.print() != print {
        return Err(changed());
    }
    let failed = |_| "The archive could not be made.".to_owned();
    let mut zip = ZipWriter::new(Cursor::new(vec![]));
    for file in &plan.files {
        // The long form of a path on Windows knows no `/`.
        let path = file.name.split('/').fold(root.to_path_buf(), |path, part| path.join(part));
        let about = fs::symlink_metadata(&path).map_err(|_| changed())?;
        if !about.is_file() {
            return Err(changed());
        }
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).unix_permissions(mode(&about));
        zip.start_file(file.name.as_str(), options).map_err(failed)?;
        let mut source = File::open(&path).map_err(|_| format!("{} could not be read, so nothing was sent.", file.name))?.take(file.size.saturating_add(1));
        let mut chunk = vec![0; 64 * 1024];
        let mut copied = 0u64;
        loop {
            let read = source.read(&mut chunk).map_err(|_| format!("{} could not be read, so nothing was sent.", file.name))?;
            if read == 0 {
                break;
            }
            copied = copied.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
            zip.write_all(chunk.get(..read).unwrap_or_default()).map_err(|_| "The archive could not be made.")?;
        }
        if copied != file.size {
            return Err(changed());
        }
    }
    Ok(zip.finish().map_err(failed)?.into_inner())
}

#[cfg(unix)]
fn mode(about: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    // Only whether it is a program matters on the server.
    if about.permissions().mode() & 0o111 == 0 { 0o644 } else { 0o755 }
}

#[cfg(not(unix))]
fn mode(_about: &fs::Metadata) -> u32 {
    0o644
}

/// Sends the archive once and gives the page on which the user finishes the project.
pub async fn send(archive: Vec<u8>) -> Result<String, Fault> {
    let body = json!({"content_hash": STANDARD.encode(Sha256::digest(&archive)), "content_hash_algorithm": "sha256", "content_length": archive.len()});
    let session = answer(Request::post(UPLOAD, body).limit(256 * 1024).send().await?)?;
    let (place, id) = (text(&session, "presign_url"), text(&session, "upload_id"));
    if place.is_empty() || id.is_empty() {
        return Err(kit::unreadable(api::SERVICE));
    }
    let mut kind = "application/zip".to_owned();
    let mut upload = Request::new(Method::PUT, place).limit(256 * 1024).timeout(150);
    for (name, value) in session["presign_header"].as_object().into_iter().flatten() {
        // Some services give a list with one value.
        let value = kit::show(value.get(0).unwrap_or(value));
        match name.to_lowercase().as_str() {
            "content-type" => kind = value,
            // The client sets these itself.
            "host" | "content-length" => {}
            _ => upload = upload.header(name, value),
        }
    }
    let reply = upload.body(Body::Bytes(archive, kind)).send().await?;
    if !reply.ok() {
        return Err(Fault::titled("Upload Refused", format!("The storage of Zeabur did not take the files (HTTP {}). No project was made.", reply.status)));
    }
    let url = format!("{UPLOAD}/{}/prepare", sdk::encode_component(id));
    let ready = answer(Request::post(url, json!({"upload_type": "new_project"})).limit(256 * 1024).timeout(30).send().await?)?;
    let page = text(&ready, "url");
    let known = url::Url::parse(page).is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some_and(|host| host == "zeabur.com" || host.ends_with(".zeabur.com")));
    if !known {
        return Err(kit::unreadable(api::SERVICE));
    }
    Ok(page.to_owned())
}

/// The JSON of a good answer, or the reason the service gives.
fn answer(reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
    let said = reply.json().map(|answer| kit::show(&answer["error"])).unwrap_or_default();
    if !reply.ok() && !said.is_empty() {
        return Err(Fault::titled("Upload Refused", format!("Zeabur answered: {}", tezbar_port_kit::ui::clean_line(&said, 300))));
    }
    kit::judge(&reply, api::SERVICE)
}

/// A size in words.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} bytes"),
        1024..=1_048_575 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{}.{} MB", bytes / 1_048_576, bytes % 1_048_576 * 10 / 1_048_576),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("index.js", "console.log(1)"),
            ("src/Привет 👋.txt", "hi"),
            ("src/build/out.js", "x"),
            ("node_modules/a/index.js", "x"),
            ("src/node_modules/b.js", "x"),
            (".git/config", "x"),
            (".next/cache", "x"),
            ("venv/bin/python", "x"),
            (".env.local", "KEY=1"),
            ("notes.log", "x"),
            ("keep.log", "x"),
            (".gitignore", "build/\n*.log\n!keep.log\n[bad\n"),
        ] {
            let path = folder.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        folder
    }

    fn names(plan: &Plan) -> Vec<&str> {
        plan.files.iter().map(|file| file.name.as_str()).collect()
    }

    #[test]
    fn tools_hidden_folders_and_ignored_files_stay_out() {
        let folder = project();
        let plan = scan(folder.path()).unwrap();
        assert_eq!(names(&plan), [".env.local", ".gitignore", "index.js", "keep.log", "src/Привет 👋.txt"]);
        assert_eq!(plan.delicate(), [".env.local"]);
        assert!(plan.skipped >= 6 && plan.links == 0);
    }

    #[test]
    fn the_archive_holds_what_was_shown() {
        let folder = project();
        let plan = scan(folder.path()).unwrap();
        let bytes = pack(folder.path(), &plan.print()).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut found: Vec<String> = zip.file_names().map(str::to_owned).collect();
        found.sort();
        assert_eq!(found, names(&plan));
        let mut body = String::new();
        zip.by_name("src/Привет 👋.txt").unwrap().read_to_string(&mut body).unwrap();
        assert_eq!(body, "hi");
        fs::write(folder.path().join("new.txt"), "secret").unwrap();
        assert!(pack(folder.path(), &plan.print()).unwrap_err().contains("has changed"));
    }

    #[cfg(unix)]
    #[test]
    fn links_do_not_lead_out_of_the_folder() {
        let (folder, other) = (project(), tempfile::tempdir().unwrap());
        fs::write(other.path().join("secret.txt"), "x").unwrap();
        std::os::unix::fs::symlink(other.path(), folder.path().join("linked")).unwrap();
        std::os::unix::fs::symlink(other.path().join("secret.txt"), folder.path().join("one.txt")).unwrap();
        let plan = scan(folder.path()).unwrap();
        assert!(plan.links == 2 && !names(&plan).iter().any(|name| name.contains("linked") || name.contains("one.txt")));
    }

    #[test]
    fn whole_drives_and_empty_folders_are_refused() {
        let empty = tempfile::tempdir().unwrap();
        assert!(scan(empty.path()).err().unwrap().contains("nothing to send"));
        assert!(folder("").is_err() && folder("/srv/not-there/at-all").is_err());
        let root = empty.path().ancestors().last().unwrap().to_string_lossy().into_owned();
        assert!(folder(&root).unwrap_err().contains("whole drive"));
        assert!(folder(&empty.path().to_string_lossy()).is_ok());
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!([size(5), size(1500), size(1_572_864)], ["5 bytes", "2 KB", "1.5 MB"]);
    }
}
