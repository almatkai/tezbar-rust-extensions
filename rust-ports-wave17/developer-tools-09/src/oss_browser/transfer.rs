//! Files on their way from and to a bucket, with names that are safe on both sides.
use super::api::{Oss, Place, Refused};
use crate::kit::Fault;
use md5::{Digest, Md5};
use serde_json::json;
use std::{future::Future, io::Read, path::{Path, PathBuf}, sync::atomic::{AtomicU64, Ordering}, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tokio::io::AsyncWriteExt;

/// What OSS takes in one request.
const LARGEST: u64 = 5 * 1024 * 1024 * 1024;
/// Larger files are fetched and sent after the command has answered, so this one is for small ones.
/// The command has 300 seconds, and a question before the transfer can take 120 of them.
const PATIENCE: Duration = Duration::from_secs(170);

/// The last part of an object name.
pub fn base(key: &str) -> &str {
    let key = key.strip_suffix('/').unwrap_or(key);
    key.rsplit('/').next().unwrap_or_default()
}

/// The folder an object is in: empty, or with a slash at its end.
pub fn folder(key: &str) -> &str {
    let key = key.strip_suffix('/').unwrap_or(key);
    key.rfind('/').map_or("", |at| &key[..=at])
}

/// A file name as its stem and its ending with the dot. ".env" has no ending.
pub fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    }
}

/// The name of an object as a file name that every system accepts.
fn local_name(key: &str) -> String {
    let clean: String = base(key).chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    let (stem, ending) = split(clean);
    let ending: String = ending.chars().take(20).collect();
    let stem: String = stem.chars().take(120).collect();
    let device = stem.split('.').next().unwrap_or_default().trim().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")));
    match (clean.is_empty(), device) {
        (true, _) => "file".into(),
        (_, true) => format!("_{stem}{ending}"),
        _ => format!("{stem}{ending}"),
    }
}

/// The name an uploaded file gets, as the settings say.
pub fn upload_name(path: &Path, style: &str) -> Result<String, String> {
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("The file has a name that cannot be written as text. Rename it first.")?;
    let (stem, ending) = split(name);
    Ok(match style {
        "namedWithDate" => format!("{stem}_{}{ending}", chrono::Local::now().format("%Y-%m-%d")),
        "md5OfContent" => format!("{}{ending}", md5_of(path).map_err(|_| "The file could not be read.")?),
        _ => name.to_owned(),
    })
}

fn md5_of(path: &Path) -> std::io::Result<String> {
    let (mut file, mut hash, mut part) = (std::fs::File::open(path)?, Md5::new(), vec![0; 256 * 1024]);
    loop {
        match file.read(&mut part)? {
            0 => return Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            count => hash.update(&part[..count]),
        }
    }
}

fn kind_of(name: &str) -> &'static str {
    match split(name).1.to_lowercase().as_str() {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".svg" => "image/svg+xml",
        ".ico" => "image/x-icon",
        ".pdf" => "application/pdf",
        ".json" => "application/json",
        ".xml" => "application/xml",
        ".zip" => "application/zip",
        ".gz" => "application/gzip",
        ".html" | ".htm" => "text/html",
        ".css" => "text/css",
        ".js" | ".mjs" => "application/javascript",
        ".txt" | ".log" => "text/plain",
        ".md" => "text/markdown",
        ".csv" => "text/csv",
        ".mp3" => "audio/mpeg",
        ".wav" => "audio/wav",
        ".flac" => "audio/flac",
        ".mp4" => "video/mp4",
        ".mov" => "video/quicktime",
        ".avi" => "video/x-msvideo",
        ".flv" => "video/x-flv",
        _ => "application/octet-stream",
    }
}

/// The folder for downloads, made when it is missing.
pub fn downloads(chosen: &str) -> Result<PathBuf, Fault> {
    let desktop = if cfg!(feature = "fixture-network") { None } else { dirs::desktop_dir() };
    let folder = if chosen.trim().is_empty() { desktop } else { Some(crate::places::expand(chosen)) };
    let folder = folder.filter(|folder| folder.is_absolute()).ok_or_else(|| Fault::setup("No Folder for Downloads", "Choose the folder for downloaded files in the extension settings.", None))?;
    std::fs::create_dir_all(&folder).map_err(|_| Fault::setup("No Folder for Downloads", format!("“{}” does not exist and could not be made. Choose another folder in the extension settings.", folder.display()), None))?;
    Ok(folder)
}

pub fn target(folder: &Path, key: &str) -> PathBuf {
    folder.join(local_name(key))
}

/// Fetches a file. It gets its name only when it is complete; one that is there stays unless
/// `replace` says otherwise.
pub async fn fetch(oss: &Oss, place: &Place, key: &str, to: &Path, replace: bool) -> Result<(), Fault> {
    let mut response = oss.get(place, key, None).await?;
    let expected = response.content_length().ok_or("OSS did not say how long the file is.")?;
    let unsaved = |_| Fault::titled("Not Saved", "The file could not be written. Check the folder in the settings and the free space.");
    let temp = tempfile::Builder::new().prefix(".download-").tempfile_in(to.parent().unwrap_or(to)).map_err(unsaved)?;
    let mut file = tokio::fs::File::from_std(temp.reopen().map_err(unsaved)?);
    let mut got = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped before the file was complete. Nothing was saved.")? {
        got += u64::try_from(chunk.len()).unwrap_or(0);
        if got > expected {
            break;
        }
        file.write_all(&chunk).await.map_err(unsaved)?;
    }
    if got != expected {
        return Err("The file arrived incomplete. Nothing was saved.".into());
    }
    file.sync_all().await.map_err(unsaved)?;
    drop(file);
    let kept = if replace { temp.persist(to) } else { temp.persist_noclobber(to) };
    kept.map(drop).map_err(|error| match error.error.kind() {
        std::io::ErrorKind::AlreadyExists => Fault::titled("Not Saved", format!("“{}” appeared in the meantime and was left as it is.", to.display())),
        _ => unsaved(error.error),
    })
}

/// The size of a file that can be uploaded.
pub fn measure(path: &Path) -> Result<u64, Fault> {
    let about = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).ok_or_else(|| Fault::titled("No Such File", "Choose a file that exists."))?;
    if about.len() > LARGEST {
        return Err(Fault::titled("The File Is Too Large", "OSS takes files of up to 5 GB in one piece, and Tezbar sends only one piece."));
    }
    Ok(about.len())
}

pub async fn send(oss: &Oss, place: &Place, key: &str, path: &Path, replace: bool) -> Result<(), Refused> {
    let file = tokio::fs::File::open(path).await.map_err(|_| "The file could not be read.".to_owned())?;
    let length = file.metadata().await.map_err(|_| "The file could not be read.".to_owned())?.len();
    oss.put(place, key, kind_of(key), file.into(), length, replace).await
}

/// Runs work that must end while the user waits.
pub async fn patient<T>(work: impl Future<Output = Result<T, Fault>>) -> Result<T, Fault> {
    let late = || Fault::titled("This Takes Too Long", "The transfer was stopped. With a lower threshold in the settings, files of this size are transferred in the background.");
    tokio::time::timeout(PATIENCE, work).await.unwrap_or_else(|_| Err(late()))
}

/// Goes on after the command is closed. A notification tells the end; the app keeps the extension
/// until then.
pub async fn background<F>(ctx: &ExtensionContext, failed: String, work: F) -> Result<(), Fault>
where
    F: Future<Output = Result<(String, String), Fault>> + Send + 'static,
{
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("transfer-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let kept = ctx.host("host.background.retain", json!({"key": key, "durable": false})).await?;
    if kept["retained"] != true {
        return Err("Tezbar could not keep the transfer running. Try again.".into());
    }
    let host = ctx.host_client.clone();
    tokio::spawn(async move {
        // A task of its own, so that a panic in the work still releases the extension.
        let (title, body) = match tokio::spawn(work).await {
            Ok(Ok(done)) => done,
            Ok(Err(fault)) => (failed, format!("{}. {}", fault.title, fault.message)),
            Err(_) => (failed, "The work stopped unexpectedly.".into()),
        };
        let _ = host.call("host.notifications.show", json!({"id": key, "title": title, "body": body})).await;
        let _ = host.call("host.background.release", json!({"key": key})).await;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_names_are_taken_apart() {
        for (key, wanted) in [("a/b/c.txt", ("a/b/", "c.txt")), ("c.txt", ("", "c.txt")), ("a/b/", ("a/", "b")), ("a//", ("a/", "")), ("", ("", ""))] {
            assert_eq!((folder(key), base(key)), wanted, "{key}");
        }
        assert_eq!([split("a.tar.gz"), split(".env"), split("x"), split("a.")], [("a.tar", ".gz"), (".env", ""), ("x", ""), ("a", ".")]);
    }

    #[test]
    fn local_names_stay_in_their_folder() {
        for (key, name) in [("x/Отчёт за май.pdf", "Отчёт за май.pdf"), ("a/..", "file"), ("..\\..\\evil.exe", ".._.._evil.exe"), ("a:b?.txt", "a_b_.txt"), ("con.txt", "_con.txt"), ("a/ ", "file"), ("x\u{7}\n.txt", "x__.txt"), (".env", ".env"), ("name. .", "name")] {
            assert_eq!(local_name(key), name, "{key}");
        }
        let long = local_name(&format!("{}.jpeg", "😀".repeat(400)));
        assert!(long.ends_with("😀.jpeg") && long.chars().count() == 125);
    }

    #[test]
    fn uploads_are_named_as_chosen() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Мой файл.txt");
        std::fs::write(&path, "abc").unwrap();
        assert_eq!(upload_name(&path, "md5OfContent").unwrap(), "900150983cd24fb0d6963f7d28e17f72.txt");
        assert_eq!(upload_name(&path, "").unwrap(), "Мой файл.txt");
        let dated = upload_name(&path, "namedWithDate").unwrap();
        assert!(dated.starts_with("Мой файл_20") && dated.ends_with(".txt") && dated.chars().count() == 23, "{dated}");
        assert_eq!((measure(&path).unwrap(), measure(folder.path()).is_err(), kind_of("a.PNG"), kind_of("a")), (3, true, "image/png", "application/octet-stream"));
    }
}
