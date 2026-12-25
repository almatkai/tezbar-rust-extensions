//! Files to and from Telegram, in parts.
use super::client::{Client, Trouble};
use crate::kit::{self, text, Fault};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use grammers_tl_types::{self as tl, enums};
use serde_json::Value;
use std::{io::SeekFrom, path::{Path, PathBuf}, sync::Arc, time::Duration};
use tokio::{io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt}, time::Instant};

const PART: u64 = 512 * 1024;
/// Telegram takes 4000 parts from an account without Premium.
const LARGEST_UPLOAD: u64 = 4000 * PART;
/// From this size on the parts are sent with another request.
const BIG: u64 = 10 * 1024 * 1024;
const LARGEST_DOWNLOAD: i64 = 500 * 1024 * 1024;
const LARGEST_PREVIEW: usize = 256 * 1024;
/// A command may run for five minutes; this leaves time to say what happened.
pub const TIME: Duration = Duration::from_secs(270);

pub fn random_id() -> Result<i64, Fault> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "The system gave no random number")?;
    Ok(i64::from_le_bytes(bytes))
}

fn mime(name: &str) -> &'static str {
    let ending = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
    match ending.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        _ => "application/octet-stream",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    pub path: PathBuf,
    pub name: String,
    size: u64,
}

/// Looks at a chosen file before anything is sent.
pub async fn inspect(path: &str) -> Result<Local, String> {
    let path = PathBuf::from(path);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or("Choose a file")?;
    let about = tokio::fs::metadata(&path).await.map_err(|_| format!("{name} cannot be read"))?;
    if !about.is_file() {
        return Err(format!("{name} is not a file"));
    }
    match about.len() {
        0 => Err(format!("{name} is empty")),
        size if size > LARGEST_UPLOAD => Err(format!("{name} is larger than 2 GB")),
        size => Ok(Local { path, name, size }),
    }
}

async fn part(path: PathBuf, number: u64, size: u64) -> std::io::Result<Vec<u8>> {
    let mut file = tokio::fs::File::open(path).await?;
    let start = number * PART;
    file.seek(SeekFrom::Start(start)).await?;
    let mut bytes = vec![];
    let wanted = PART.min(size.saturating_sub(start));
    file.take(wanted).read_to_end(&mut bytes).await?;
    // The file changed while it was being sent.
    if u64::try_from(bytes.len()).ok() != Some(wanted) { Err(std::io::ErrorKind::UnexpectedEof.into()) } else { Ok(bytes) }
}

/// Sends the bytes and returns what a message needs to refer to them.
pub async fn upload(client: &Arc<Client>, file: &Local, until: Instant) -> Result<enums::InputMedia, Fault> {
    let id = random_id()?;
    let total = file.size.div_ceil(PART);
    let parts = i32::try_from(total).map_err(|_| "This file is too large")?;
    let big = file.size > BIG;
    let send = |number: u64| {
        let (client, path, size) = (client.clone(), file.path.clone(), file.size);
        async move {
            let bytes = part(path, number, size).await.map_err(|_| Fault::from("The file could not be read to its end."))?;
            let file_part = i32::try_from(number).map_err(|_| "This file is too large")?;
            let stored = if big {
                client.ask(&tl::functions::upload::SaveBigFilePart { file_id: id, file_part, file_total_parts: parts, bytes }).await?
            } else {
                client.ask(&tl::functions::upload::SaveFilePart { file_id: id, file_part, bytes }).await?
            };
            if stored { Ok(()) } else { Err(Fault::from("Telegram did not keep a part of the file.")) }
        }
    };
    let groups = async {
        // Small groups, so that a failure stops the rest.
        for first in (0..total).step_by(4) {
            for result in kit::fan_out((first..total.min(first + 4)).collect(), 4, send).await {
                result?;
            }
        }
        Ok::<(), Fault>(())
    };
    tokio::time::timeout_at(until, groups).await.map_err(|_| Fault::titled("Too Slow", "The file could not be sent within the time a command may run. Send it in Telegram."))??;
    let sent: enums::InputFile = if big {
        tl::types::InputFileBig { id, parts, name: file.name.clone() }.into()
    } else {
        tl::types::InputFile { id, parts, name: file.name.clone(), md5_checksum: String::new() }.into()
    };
    let mime = mime(&file.name);
    if matches!(mime, "image/jpeg" | "image/png") && !big {
        return Ok(tl::types::InputMediaUploadedPhoto { spoiler: false, live_photo: false, file: sent, stickers: None, ttl_seconds: None, video: None }.into());
    }
    Ok(tl::types::InputMediaUploadedDocument {
        nosound_video: false,
        force_file: false,
        spoiler: false,
        file: sent,
        thumb: None,
        mime_type: mime.into(),
        attributes: vec![tl::types::DocumentAttributeFilename { file_name: file.name.clone() }.into()],
        stickers: None,
        video_cover: None,
        video_timestamp: None,
        ttl_seconds: None,
    }
    .into())
}

fn location(file: &Value) -> Option<(enums::InputFileLocation, i32)> {
    let (id, access_hash) = (file["id"].as_i64()?, file["hash"].as_i64()?);
    let (file_reference, thumb_size) = (BASE64.decode(text(file, "reference")).ok()?, text(file, "part").to_owned());
    let place = match text(file, "of") {
        "photo" => tl::types::InputPhotoFileLocation { id, access_hash, file_reference, thumb_size }.into(),
        "document" => tl::types::InputDocumentFileLocation { id, access_hash, file_reference, thumb_size }.into(),
        _ => return None,
    };
    Some((place, i32::try_from(file["server"].as_i64()?).ok()?))
}

/// Reads a file part by part and hands each one to `keep`, which says whether to go on.
struct Source {
    client: Arc<Client>,
    place: enums::InputFileLocation,
    server: i32,
    offset: i64,
}

impl Source {
    fn new(client: &Arc<Client>, file: &Value) -> Result<Self, Fault> {
        let (place, server) = location(file).ok_or("This attachment cannot be downloaded")?;
        Ok(Self { client: client.clone(), place, server, offset: 0 })
    }

    /// The next part; an empty one at the end.
    async fn next(&mut self) -> Result<Vec<u8>, Fault> {
        let limit = i32::try_from(PART).unwrap_or(i32::MAX);
        let mut introduced = false;
        for _ in 0..4 {
            let request = tl::functions::upload::GetFile { precise: false, cdn_supported: false, location: self.place.clone(), offset: self.offset, limit };
            match self.client.ask_at(self.server, &request).await {
                Ok(enums::upload::File::File(part)) => {
                    self.offset += i64::from(limit);
                    return Ok(part.bytes);
                }
                Ok(enums::upload::File::CdnRedirect(_)) => return Err(Trouble::Strange.into()),
                // The server that has the file does not know this account yet.
                Err(trouble) if trouble.is("AUTH_KEY_UNREGISTERED") && self.server != self.client.home() && !introduced => {
                    self.client.introduce(self.server).await?;
                    introduced = true;
                }
                Err(Trouble::Refused { name, value, .. }) if name == "FILE_MIGRATE" => {
                    self.server = i32::try_from(value).map_err(|_| Trouble::Strange)?;
                }
                Err(trouble) => return Err(trouble.into()),
            }
        }
        Err(Trouble::Strange.into())
    }
}

/// A picture as an image address, when it is small enough for a window.
pub async fn picture(client: &Arc<Client>, file: &Value) -> Result<String, Fault> {
    let mut source = Source::new(client, file)?;
    let mut bytes = vec![];
    loop {
        let more = source.next().await?;
        let last = more.len() < usize::try_from(PART).unwrap_or(usize::MAX);
        bytes.extend(more);
        if bytes.len() > LARGEST_PREVIEW {
            return Err("This picture is too large for a preview.".into());
        }
        if last {
            break;
        }
    }
    let kind = match bytes.as_slice() {
        [0xff, 0xd8, ..] => "jpeg",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'R', b'I', b'F', b'F', ..] => "webp",
        _ => return Err("This picture cannot be shown here.".into()),
    };
    Ok(format!("data:image/{kind};base64,{}", BASE64.encode(bytes)))
}

/// A file name without anything a file system or a shell treats specially.
pub fn file_name(media: &Value, message: &str) -> String {
    let given: String = text(media, "name").chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '(' | ')') { c } else { '_' }).collect();
    let given = given.trim_matches(['.', ' ']);
    let ending = match text(media, "mime") {
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        "video/mp4" => ".mp4",
        "audio/mpeg" => ".mp3",
        "audio/ogg" => ".ogg",
        "application/pdf" => ".pdf",
        _ => ".bin",
    };
    // The ending decides which program opens a file, so it is kept when the name is cut.
    let (stem, own) = match given.rfind('.').filter(|at| *at > 0 && given.len() - at <= 12) {
        Some(at) => given.split_at(at),
        None => (given, ending),
    };
    let stem: String = if stem.is_empty() { text(media, "kind").replace(' ', "-").to_lowercase() } else { stem.chars().take(60).collect() };
    format!("{message}-{stem}{own}")
}

/// Whether opening the file can only show or play it. Everything else is shown in its folder, so
/// that a received program never starts by itself.
pub fn harmless(name: &str) -> bool {
    let kind = mime(name);
    (kind.starts_with("image/") && kind != "image/svg+xml") || kind.starts_with("video/") || kind.starts_with("audio/") || matches!(kind, "application/pdf" | "text/plain" | "text/csv")
}

/// Downloads an attachment into `folder` and returns its path. A finished one is used again.
pub async fn download(client: &Arc<Client>, media: &Value, folder: &Path, name: &str) -> Result<PathBuf, Fault> {
    let size = media["size"].as_i64().unwrap_or(0);
    if size > LARGEST_DOWNLOAD {
        return Err(Fault::titled("File Too Large", "Files over 500 MB have to be opened in Telegram."));
    }
    let target = folder.join(name);
    if tokio::fs::metadata(&target).await.is_ok_and(|known| known.is_file() && i64::try_from(known.len()).ok() == Some(size)) {
        return Ok(target);
    }
    let broken = |_| Fault::titled("Not Saved", "The file could not be saved on this computer.");
    tokio::fs::create_dir_all(folder).await.map_err(broken)?;
    let half = folder.join(format!("{name}.part"));
    let fetch = async {
        let mut source = Source::new(client, &media["file"])?;
        let mut file = tokio::fs::File::create(&half).await.map_err(broken)?;
        let mut done = 0i64;
        loop {
            let bytes = source.next().await?;
            file.write_all(&bytes).await.map_err(broken)?;
            done += i64::try_from(bytes.len()).unwrap_or(i64::MAX);
            if done >= size || bytes.len() < usize::try_from(PART).unwrap_or(usize::MAX) {
                break;
            }
        }
        file.flush().await.map_err(broken)?;
        if done < size { Err(Fault::titled("Incomplete File", "Telegram sent less than the whole file. Try again.")) } else { Ok(()) }
    };
    let result = tokio::time::timeout(TIME, fetch).await.unwrap_or_else(|_| Err(Fault::titled("Too Slow", "The file did not arrive in time. Open it in Telegram.")));
    if let Err(fault) = result {
        let _ = tokio::fs::remove_file(&half).await;
        return Err(fault);
    }
    tokio::fs::rename(&half, &target).await.map_err(broken)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_are_safe_and_keep_their_ending() {
        let name = |name: &str, mime: &str| file_name(&json!({"name": name, "mime": mime, "kind": "Voice Message"}), "7");
        assert_eq!(name("Отчёт 1.pdf", ""), "7-Отчёт 1.pdf");
        assert_eq!(name("../../a:b|c.exe", ""), "7-_.._a_b_c.exe");
        assert_eq!(name("", "audio/ogg"), "7-voice-message.ogg");
        assert_eq!(name("...", "x/y"), "7-voice-message.bin");
        assert_eq!(name(&format!("{}.zip", "ж".repeat(500)), ""), format!("7-{}.zip", "ж".repeat(60)));
    }

    #[test]
    fn only_media_opens_by_itself() {
        assert!(["a.JPG", "b.mp4", "c.pdf", "d.txt"].iter().all(|n| harmless(n)));
        assert!(!["a.exe", "b.html", "c.svg", "d", "e.jpg.lnk", "f.zip"].iter().any(|n| harmless(n)));
    }

    #[tokio::test]
    async fn files_are_checked_before_sending() {
        let folder = tempfile::tempdir().unwrap();
        let (empty, full) = (folder.path().join("пусто.txt"), folder.path().join("a.txt"));
        std::fs::write(&empty, "").unwrap();
        std::fs::write(&full, "abc").unwrap();
        assert_eq!(inspect(full.to_str().unwrap()).await.unwrap().size, 3);
        assert!(inspect(empty.to_str().unwrap()).await.unwrap_err().contains("empty"));
        assert!(inspect(folder.path().to_str().unwrap()).await.is_err() && inspect("").await.is_err());
        assert_eq!(part(full.clone(), 0, 3).await.unwrap(), b"abc");
        assert!(part(full, 0, 9).await.is_err());
    }
}
