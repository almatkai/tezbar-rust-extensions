//! Uploads and downloads, as background jobs.
use super::graph;
use crate::{
    files,
    jobs::{Done, Job},
    kit::{text, Fault},
};
use reqwest::Method;
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web;
use tokio::io::AsyncReadExt;

/// Larger files are sent in parts.
const SIMPLE: u64 = 4 * 1000 * 1000;
/// Microsoft wants multiples of 320 KiB.
const PART: usize = 16 * 320 * 1024;
const MOST: usize = 2000;
const LARGEST: u64 = 250 * 1000 * 1000 * 1000;

pub async fn download(ctx: ExtensionContext, item: Value, job: Job) -> Result<Done, String> {
    // The address in an older answer has expired after an hour.
    let fresh = graph::get(&ctx, &graph::item_path(&item)).await?;
    let link = text(&fresh, "@microsoft.graph.downloadUrl");
    if link.is_empty() {
        return Err("Microsoft gave no download address for this file".into());
    }
    let folder = files::folder("").await?;
    let got = files::fetch(link, &folder, LARGEST, Some(&job)).await?;
    let name = files::safe_name(text(&fresh, "name"));
    let path = files::blocking(move || files::place(got.temp, &folder, &name)).await?;
    Ok(Done { message: "Downloaded".into(), path: Some(path.to_string_lossy().into_owned()) })
}

/// A file or folder to upload. Folders come before what is in them.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    path: PathBuf,
    pub name: String,
    /// The position of its folder in the list; nothing for what the user chose.
    pub parent: Option<usize>,
    /// Nothing for a folder.
    size: Option<u64>,
}

/// Everything below the chosen paths. Links are left out, since they could lead anywhere.
pub fn collect(chosen: &[String]) -> Result<Vec<Entry>, String> {
    let mut list: Vec<Entry> = vec![];
    let mut waiting: Vec<(PathBuf, Option<usize>)> = chosen.iter().rev().map(|path| (PathBuf::from(path), None)).collect();
    while let Some((path, parent)) = waiting.pop() {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or("A whole disk cannot be uploaded")?;
        let data = path.symlink_metadata().map_err(|_| format!("{name} can no longer be found"))?;
        if !path.is_absolute() || data.is_symlink() || matches!(name.as_str(), ".DS_Store" | "Thumbs.db" | "desktop.ini") {
            continue;
        }
        if list.len() >= MOST {
            return Err(format!("At most {MOST} files and folders can be uploaded at once"));
        }
        let index = list.len();
        if data.is_dir() {
            let inside = std::fs::read_dir(&path).map_err(|_| format!("The folder {name} cannot be read"))?;
            let mut inside: Vec<PathBuf> = inside.filter_map(|entry| Some(entry.ok()?.path())).collect();
            inside.sort();
            waiting.extend(inside.into_iter().rev().map(|path| (path, Some(index))));
            list.push(Entry { path, name, parent, size: None });
        } else if data.is_file() {
            list.push(Entry { path, name, parent, size: Some(data.len()) });
        }
    }
    if list.is_empty() {
        return Err("There is nothing to upload in your choice".into());
    }
    Ok(list)
}

/// Uploads into the folder at `target`. A name that is taken gets a number.
pub async fn upload(ctx: ExtensionContext, target: String, drive: String, entries: Vec<Entry>, job: Job) -> Result<Done, String> {
    let total: u64 = entries.iter().filter_map(|e| e.size).sum::<u64>().max(1);
    let (mut sent, mut done) = (0u64, 0usize);
    let mut folders: Vec<Option<String>> = vec![None; entries.len()];
    for (index, entry) in entries.iter().enumerate() {
        let place = match entry.parent {
            None => target.clone(),
            Some(parent) => folders.get(parent).cloned().flatten().ok_or("A folder is missing")?,
        };
        let before = sent;
        let result = match entry.size {
            None => folder(&ctx, &place, &entry.name).await.map(|id| folders[index] = Some(graph::folder_path(&drive, &id))),
            Some(size) if size <= SIMPLE => small(&ctx, &place, entry).await,
            Some(size) => large(&ctx, &place, entry, size, |part| job.progress((before + part) as f64 / total as f64)).await,
        };
        if let Err(fault) = result {
            return Err(format!("{}: {} ({done} of {} uploaded)", entry.name, fault.message, entries.len()));
        }
        done += 1;
        sent += entry.size.unwrap_or(0);
        job.progress(sent as f64 / total as f64);
    }
    Ok(Done { message: format!("Uploaded {}", files::plural(entries.iter().filter(|e| e.size.is_some()).count(), "file")), path: None })
}

async fn folder(ctx: &ExtensionContext, place: &str, name: &str) -> Result<String, Fault> {
    let body = json!({"name": name, "folder": {}, "@microsoft.graph.conflictBehavior": "rename"});
    let made = graph::post(ctx, &format!("{place}/children"), &body).await?;
    let id = text(&made, "id");
    if id.is_empty() { Err("Microsoft did not say where the new folder is".into()) } else { Ok(id.into()) }
}

fn unreadable(_: std::io::Error) -> Fault {
    "The file cannot be read".into()
}

async fn small(ctx: &ExtensionContext, place: &str, entry: &Entry) -> Result<(), Fault> {
    let bytes = tokio::fs::read(&entry.path).await.map_err(unreadable)?;
    if bytes.len() as u64 > SIMPLE {
        return Err("The file has grown in the meantime".into());
    }
    let path = format!("{}/content?@microsoft.graph.conflictBehavior=rename", graph::child_path(place, &entry.name));
    graph::put(ctx, &path, &bytes).await.map(|_| ())
}

async fn large(ctx: &ExtensionContext, place: &str, entry: &Entry, size: u64, progress: impl Fn(u64)) -> Result<(), Fault> {
    let mut file = tokio::fs::File::open(&entry.path).await.map_err(unreadable)?;
    let path = format!("{}/createUploadSession", graph::child_path(place, &entry.name));
    let session = graph::post(ctx, &path, &json!({"item": {"@microsoft.graph.conflictBehavior": "rename"}})).await?;
    // This address carries its own permission, so it gets no token.
    let link = web::safe_link(text(&session, "uploadUrl")).filter(|link| link.starts_with("https://")).ok_or("Microsoft gave no address for the upload")?;
    let result = parts(&mut file, &link, size, progress).await;
    if result.is_err() {
        // Best effort: an unfinished upload also expires by itself.
        let _ = web::Request::new(Method::DELETE, link.as_str()).send().await;
    }
    result
}

async fn parts(file: &mut tokio::fs::File, link: &str, size: u64, progress: impl Fn(u64)) -> Result<(), Fault> {
    let mut start = 0u64;
    while start < size {
        let length = usize::try_from(size - start).unwrap_or(PART).min(PART);
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes).await.map_err(|_| "The file became shorter during the upload")?;
        let end = start + length as u64;
        let range = format!("bytes {start}-{}/{size}", end - 1);
        let mut tries = 0;
        loop {
            let body = web::Body::Bytes(bytes.clone(), "application/octet-stream".into());
            let reply = web::Request::new(Method::PUT, link).header("Content-Range", range.as_str()).body(body).timeout(180).send().await;
            tries += 1;
            match reply {
                Ok(reply) if reply.ok() => break,
                // The answer to an earlier try got lost, but the part had arrived.
                Ok(reply) if reply.status == 416 && tries > 1 => break,
                Ok(reply) if reply.status != 429 && reply.status < 500 => return Err(crate::kit::refused(reply.status, "Microsoft")),
                Ok(reply) if tries >= 4 => return Err(crate::kit::refused(reply.status, "Microsoft")),
                Err(error) if tries >= 4 => return Err(error.into()),
                _ => tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 10 } else { 1000 << tries })).await,
            }
        }
        start = end;
        progress(start);
    }
    Ok(())
}

/// Names among the chosen things that the folder already has.
pub async fn taken(ctx: &ExtensionContext, place: &str, entries: &[Entry]) -> Result<Vec<String>, Fault> {
    let mut found = vec![];
    for entry in entries.iter().filter(|e| e.parent.is_none()) {
        if graph::exists(ctx, &format!("{}?$select=id", graph::child_path(place, &entry.name).trim_end_matches(':'))).await? {
            found.push(entry.name.clone());
        }
    }
    Ok(found)
}

/// The start of a job title.
pub fn label(paths: &[String]) -> String {
    match paths {
        [one] => Path::new(one).file_name().unwrap_or_default().to_string_lossy().into_owned(),
        many => files::plural(many.len(), "item"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_come_before_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("Папка");
        std::fs::create_dir_all(top.join("b")).unwrap();
        std::fs::write(top.join("a.txt"), "12").unwrap();
        std::fs::write(top.join("b").join("c.txt"), "").unwrap();
        std::fs::write(top.join(".DS_Store"), "x").unwrap();
        std::fs::write(dir.path().join("z.txt"), "1").unwrap();
        let paths = [top, dir.path().join("z.txt")].map(|p| p.to_string_lossy().into_owned());
        let list = collect(&paths).unwrap();
        let short: Vec<_> = list.iter().map(|e| (e.name.as_str(), e.parent, e.size)).collect();
        assert_eq!(short, [("Папка", None, None), ("a.txt", Some(0), Some(2)), ("b", Some(0), None), ("c.txt", Some(2), Some(0)), ("z.txt", None, Some(1))]);
        assert!(collect(&[]).is_err() && collect(&["/no/such/file".into()]).is_err());
        assert_eq!((label(&paths), label(&paths[1..])), ("2 items".into(), "z.txt".into()));
    }
}
