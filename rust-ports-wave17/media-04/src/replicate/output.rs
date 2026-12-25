//! What a prediction made: texts and files, their copies on this computer, and small pictures of
//! them for the lists.
use crate::{
    files,
    kit::{self, text},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

const MOST_ITEMS: usize = 40;
const LONGEST_TEXT: usize = 200_000;
/// The largest file that is copied to this computer.
const LARGEST: usize = 200 * 1024 * 1024;
const REDIRECTS: usize = 5;
const PRIVATE: &str = "The link points to this computer or a private network, so it was not opened.";

// ---- Kinds ----

fn kind_of(ending: &str) -> Option<&'static str> {
    Some(match ending {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "heic" | "bmp" | "tif" | "tiff" | "svg" | "ico" => "image",
        "mp4" | "webm" | "mov" | "m4v" => "video",
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac" => "audio",
        _ => return None,
    })
}

pub fn noun(kind: &str) -> &'static str {
    match kind {
        "image" => "Image",
        "video" => "Video",
        "audio" => "Audio",
        _ => "File",
    }
}

fn plain_ending(raw: &str) -> Option<String> {
    let ending = raw.to_ascii_lowercase();
    (!ending.is_empty() && ending.len() <= 12 && ending.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(ending)
}

/// The file ending in the path of an address.
fn ending_of(url: &str) -> Option<String> {
    let url = Url::parse(url).ok().filter(|url| url.scheme() != "data")?;
    plain_ending(url.path().rsplit('/').next()?.rsplit_once('.')?.1)
}

/// The file ending that belongs to a media type such as "image/svg+xml; charset=utf-8".
fn ending_for(media: &str) -> Option<String> {
    let kind = media.split(';').next()?.split_once('/')?.1.split('+').next()?.trim().to_ascii_lowercase();
    plain_ending(match kind.as_str() {
        "jpeg" => "jpg",
        "mpeg" => "mp3",
        "quicktime" => "mov",
        "x-wav" | "wave" | "vnd.wave" => "wav",
        "plain" => "txt",
        "octet-stream" => return None,
        other => other,
    })
}

fn item(value: &Value) -> Option<Value> {
    let Some(raw) = value.as_str() else {
        return (!value.is_null()).then(|| json!({"kind": "text", "text": kit::plain(&serde_json::to_string_pretty(value).unwrap_or_default(), LONGEST_TEXT)}));
    };
    if let Some(media) = raw.strip_prefix("data:").and_then(|rest| rest.split([';', ',']).next()) {
        let kind = ["image", "video", "audio"].into_iter().find(|kind| media.starts_with(kind)).unwrap_or("file");
        return Some(json!({"kind": kind, "url": raw}));
    }
    match Url::parse(raw).ok().filter(|url| matches!(url.scheme(), "http" | "https") && !raw.trim().contains(char::is_whitespace)) {
        // Replicate serves some pictures from addresses without any file ending.
        Some(url) => Some(json!({"kind": ending_of(url.as_str()).map_or("image", |ending| kind_of(&ending).unwrap_or("file")), "url": url.as_str()})),
        None => Some(json!({"kind": "text", "text": kit::plain(raw, LONGEST_TEXT)})),
    }
}

/// The texts and files in the output of a prediction.
pub fn items(output: &Value) -> Vec<Value> {
    let Some(list) = output.as_array() else { return item(output).into_iter().collect() };
    let found: Vec<Value> = list.iter().take(LONGEST_TEXT).filter_map(item).collect();
    if !found.is_empty() && list.iter().all(Value::is_string) && found.iter().all(|one| one["kind"] == "text") {
        // Language models give one entry for each piece of a word.
        let whole: String = list.iter().filter_map(Value::as_str).collect();
        return vec![json!({"kind": "text", "text": kit::plain(&whole, LONGEST_TEXT)})];
    }
    found.into_iter().take(MOST_ITEMS).collect()
}

// ---- Copies on this computer ----

/// The copies in `folder` by prediction. They are named `<prediction>-<number>.<ending>`.
pub type Saved = BTreeMap<String, BTreeMap<usize, PathBuf>>;

pub fn saved(folder: &Path) -> Saved {
    let mut all = Saved::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let stem = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
        let known = stem.rsplit_once('-').and_then(|(id, index)| Some((id, index.parse::<usize>().ok()?)));
        if let Some((id, index)) = known.filter(|(id, index)| !id.is_empty() && *index < MOST_ITEMS) {
            all.entry(id.to_owned()).or_default().insert(index, path);
        }
    }
    all
}

/// Puts the copies in the place of the addresses, which stop working after about an hour.
pub fn merged(raw: &[Value], copies: Option<&BTreeMap<usize, PathBuf>>) -> Vec<Value> {
    let Some(copies) = copies else { return raw.to_vec() };
    let copy = |path: &PathBuf| {
        let ending = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        json!({"kind": kind_of(&ending).unwrap_or("file"), "path": path.to_string_lossy()})
    };
    if !raw.iter().any(|item| item["url"].is_string()) {
        return raw.iter().cloned().chain(copies.values().map(copy)).collect();
    }
    let mut index = 0;
    raw.iter()
        .map(|item| {
            if !item["url"].is_string() {
                return item.clone();
            }
            index += 1;
            copies.get(&(index - 1)).map_or_else(|| item.clone(), copy)
        })
        .collect()
}

/// Copies the files of a prediction that are not on this computer yet. Answers how many failed.
pub async fn keep(folder: &Path, id: &str, raw: &[Value]) -> usize {
    let place = folder.to_owned();
    let have = kit::blocking(move || Ok(saved(&place))).await.unwrap_or_default().remove(id).unwrap_or_default();
    let mut failed = 0;
    let addresses = raw.iter().filter_map(|item| item["url"].as_str()).enumerate();
    for (index, address) in addresses.filter(|(index, _)| !have.contains_key(index)) {
        if store(folder, &format!("{id}-{index}"), address).await.is_err() {
            failed += 1;
        }
    }
    failed
}

/// Saves the file at `address` in `folder` under a free name.
pub async fn store(folder: &Path, stem: &str, address: &str) -> Result<PathBuf, String> {
    let (bytes, media) = fetch(address).await?;
    let ending = files::sniff(&bytes).map(str::to_owned).or_else(|| ending_of(address)).or_else(|| ending_for(&media)).unwrap_or_else(|| "bin".into());
    let (folder, stem) = (folder.to_owned(), files::safe_stem(stem));
    kit::blocking(move || files::save(&folder, &stem, &ending, &bytes)).await
}

// ---- Fetching ----

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || a == 0 || a >= 240 || (a == 100 && (64..128).contains(&b)))
}

/// Addresses that carry another one inside count as that one.
fn public_v6(ip: Ipv6Addr) -> bool {
    let parts = ip.segments();
    let inner = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    match parts {
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => public_v4(inner(high, low)),
        [first, ..] => first & 0xfe00 != 0xfc00 && first < 0xfe80,
    }
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

/// Where the host of `url` is, if all of it is on the public internet. The output of a model must
/// not be able to read this computer or its network.
async fn located(url: &Url) -> Result<Vec<SocketAddr>, String> {
    let port = url.port_or_known_default().unwrap_or(443);
    let found: Vec<SocketAddr> = match url.host() {
        Some(url::Host::Ipv4(ip)) => vec![(ip, port).into()],
        Some(url::Host::Ipv6(ip)) => vec![(ip, port).into()],
        Some(url::Host::Domain("localhost")) | None => return Err(PRIVATE.into()),
        // The names in tests do not exist; the requests go to the test server.
        Some(url::Host::Domain(_)) if cfg!(feature = "fixture-network") => return Ok(vec![]),
        Some(url::Host::Domain(name)) => tokio::net::lookup_host((name, port)).await.map_err(|_| "The server of this file was not found.")?.collect(),
    };
    if found.is_empty() || !found.iter().all(|place| public(place.ip())) {
        return Err(PRIVATE.into());
    }
    Ok(found)
}

fn decoded(address: &str) -> Result<(Vec<u8>, String), String> {
    let (head, body) = address.strip_prefix("data:").and_then(|rest| rest.split_once(',')).ok_or("The file could not be read.")?;
    let bytes = if head.ends_with(";base64") { STANDARD.decode(body.trim()).ok() } else { None };
    Ok((bytes.ok_or("The file could not be read.")?, head.to_owned()))
}

/// The bytes at an address and their media type. No token is sent along.
pub async fn fetch(address: &str) -> Result<(Vec<u8>, String), String> {
    if address.starts_with("data:") {
        return decoded(address);
    }
    let mut url = Url::parse(address).map_err(|_| "The address of this file is not valid.")?;
    for _ in 0..=REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
            return Err("The address of this file is not valid.".into());
        }
        let places = located(&url).await?;
        // The connection goes to the addresses that were checked, not to a second answer.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .user_agent("Tezbar-Extension/0.1")
            .resolve_to_addrs(url.host_str().unwrap_or_default(), &places)
            .build()
            .map_err(|_| "Could not start the HTTP client.")?;
        let mut answer = client.get(kit::routed(&url)).send().await.map_err(|_| "The file could not be loaded.")?;
        if answer.status().is_redirection() {
            let next = answer.headers().get("location").and_then(|to| to.to_str().ok()).and_then(|to| url.join(to).ok());
            url = next.ok_or("The file has moved to an unknown place.")?;
            continue;
        }
        if matches!(answer.status().as_u16(), 403 | 404 | 410) {
            return Err("Replicate no longer has this file. It deletes files about an hour after a run.".into());
        }
        if !answer.status().is_success() {
            return Err(format!("The file could not be loaded (HTTP {}).", answer.status().as_u16()));
        }
        let media = answer.headers().get("content-type").and_then(|kind| kind.to_str().ok()).unwrap_or_default().to_owned();
        let mut bytes = vec![];
        while let Some(part) = answer.chunk().await.map_err(|_| "The connection was lost while loading the file.")? {
            if bytes.len() + part.len() > LARGEST {
                return Err("The file is larger than 200 MB.".into());
            }
            bytes.extend_from_slice(&part);
        }
        return Ok((bytes, media));
    }
    Err("The file has moved too many times.".into())
}

// ---- Small pictures ----

/// A small picture of a saved one, kept so that the list opens quickly.
fn small(path: &Path) -> Option<String> {
    let (folder, name) = (path.parent()?.join("small"), files::name(path));
    let note = folder.join(format!("{name}.txt"));
    if let Some(known) = std::fs::read_to_string(&note).ok().filter(|known| known.starts_with("data:image/jpeg;base64,") && known.len() < 200_000) {
        return Some(known);
    }
    let made = files::preview(&files::contents(path, LARGEST).ok()?, 320)?;
    // Without this note the picture is made again the next time.
    let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&note, &made));
    Some(made)
}

/// Adds small pictures of the saved images to list rows, while there is room in the view.
pub fn thumbnails(rows: &mut [Value]) {
    let mut room = 900_000;
    for row in rows {
        let path = kit::array(&row["items"]).iter().find(|item| item["kind"] == "image").and_then(|item| item["path"].as_str()).map(PathBuf::from);
        let Some(look) = path.and_then(|path| small(&path)).filter(|look| look.len() < room) else { continue };
        let icon = decoded(&look).ok().and_then(|(bytes, _)| files::preview(&bytes, 48)).unwrap_or_default();
        room = room.saturating_sub(look.len() + icon.len());
        kit::set(row, "look", look);
        kit::set(row, "icon", icon);
    }
}

/// Large pictures for the page of one prediction. Files that are not saved are loaded for it.
pub async fn looks(items: &mut [Value]) {
    let images = items.iter().filter(|item| item["kind"] == "image").count();
    let side = if images > 2 { 560 } else { 900 };
    let mut room = 1_500_000;
    for item in items.iter_mut().filter(|item| item["kind"] == "image") {
        let (path, address) = (text(item, "path").to_owned(), text(item, "url").to_owned());
        let bytes = if path.is_empty() { fetch(&address).await.map(|(bytes, _)| bytes) } else { kit::blocking(move || files::contents(Path::new(&path), LARGEST)).await };
        let look = match bytes {
            Ok(bytes) => kit::blocking(move || Ok(files::preview(&bytes, side))).await.ok().flatten(),
            Err(_) => None,
        };
        if let Some(look) = look.filter(|look| look.len() < room) {
            room -= look.len();
            kit::set(item, "look", look);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_are_sorted_by_kind() {
        let kinds = |output: Value| items(&output).iter().map(|item| text(item, "kind").to_owned()).collect::<Vec<_>>();
        assert_eq!(items(&json!(["Hel", "lo ", "🌍"])), [json!({"kind": "text", "text": "Hello 🌍"})]);
        assert_eq!(kinds(json!(["https://a.b/x.png?sig=1.2", "https://a.b/x.MP4", "https://a.b/x.wav", "https://a.b/x.zip", "https://a.b/x"])), ["image", "video", "audio", "file", "image"]);
        assert_eq!(kinds(json!({"a": 1})), ["text"]);
        assert_eq!(kinds(json!("data:audio/wav;base64,AA==")), ["audio"]);
        assert_eq!(kinds(json!("Note: https is safe")), ["text"]);
        assert_eq!((kinds(json!(null)), kinds(json!([])), kinds(json!([null]))), (vec![], vec![], vec![]));
        assert_eq!(items(&json!(vec!["https://a.b/x"; 100])).len(), MOST_ITEMS);
    }

    #[test]
    fn endings_come_from_the_address_or_the_type() {
        assert_eq!((ending_of("https://a.b/c.d/e"), ending_of("https://a.b/c.PNG?x=.exe"), ending_of("https://a.b/c.a%2Fb")), (None, Some("png".into()), None));
        assert_eq!((ending_for("image/svg+xml; charset=utf-8"), ending_for("audio/mpeg"), ending_for("application/octet-stream"), ending_for("")), (Some("svg".into()), Some("mp3".into()), None, None));
    }

    #[test]
    fn copies_take_the_place_of_addresses() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["abc-0.png", "abc-1.mp4", "other-0.png", "notes.txt", "-1.png", "abc-x.png"] {
            std::fs::write(folder.path().join(name), b"x").unwrap();
        }
        let all = saved(folder.path());
        assert_eq!(all.keys().collect::<Vec<_>>(), ["abc", "other"]);
        let raw = items(&json!(["https://a.b/1.png", "https://a.b/2.mp4", "https://a.b/3.png"]));
        let kinds: Vec<bool> = merged(&raw, all.get("abc")).iter().map(|item| item["path"].is_string()).collect();
        assert_eq!(kinds, [true, true, false]);
        assert_eq!(merged(&[], all.get("abc")).len(), 2);
        assert_eq!(merged(&raw, None), raw);
        assert!(saved(&folder.path().join("missing")).is_empty());
    }

    #[test]
    fn private_addresses_are_not_public() {
        for bad in ["127.0.0.1", "10.1.2.3", "192.168.1.1", "172.16.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "::", "fe80::1", "fd00::1", "::ffff:10.0.0.1", "64:ff9b::7f00:1", "2002:7f00:1::", "ff02::1"] {
            assert!(!public(bad.parse().unwrap()), "{bad}");
        }
        for good in ["1.1.1.1", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "::ffff:1.1.1.1"] {
            assert!(public(good.parse().unwrap()), "{good}");
        }
    }

    #[test]
    fn lists_show_small_pictures() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("abc-0.png");
        std::fs::write(&path, files::tests::png(600, 400, [0, 200, 0, 255])).unwrap();
        let mut rows = vec![json!({"items": [{"kind": "text", "text": "x"}, {"kind": "image", "path": path.to_string_lossy()}]}), json!({"items": []}), json!(null)];
        thumbnails(&mut rows);
        assert!(text(&rows[0], "look").starts_with("data:image/jpeg") && text(&rows[0], "icon").len() < text(&rows[0], "look").len());
        assert!(rows[1]["look"].is_null() && folder.path().join("small/abc-0.png.txt").is_file());
    }
}
