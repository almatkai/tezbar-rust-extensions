//! Saving the pictures, videos and voice recordings of a public Threads post.
//!
//! The post is read from the web page that Threads gives to a search engine; other visitors get
//! a page without the media. The addresses of the files are signed, so no message names them.
use crate::{files, kit::{self, array, text, Fault}};
use serde_json::Value;
use std::{io::Write, path::{Path, PathBuf}, time::{Duration, Instant}};
use tempfile::TempPath;
use tezbar_port_kit::{tool, ui, web::{Reply, Request}};
use url::Url;

const HOSTS: [&str; 4] = ["threads.com", "www.threads.com", "threads.net", "www.threads.net"];
const READER: &str = "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)";
const PAGE_LIMIT: usize = 24 * 1024 * 1024;
const FILE_LIMIT: usize = 400 * 1024 * 1024;
/// All files together, a little less than the app gives the command.
const TIME: Duration = Duration::from_secs(280);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Image,
    Video,
    Audio,
}

#[derive(Debug, PartialEq)]
struct Media {
    url: String,
    kind: Kind,
}

/// The post behind a link the user gave. It is always asked for over https.
fn link(raw: &str) -> Result<Url, String> {
    let mut url = Url::parse(raw.trim()).map_err(|_| "This is not a link. Copy the link of a post in Threads and try again.")?;
    if !matches!(url.scheme(), "https" | "http") || !url.host_str().is_some_and(|host| HOSTS.contains(&host)) || url.port().is_some() {
        return Err("This is not a link to Threads. Copy the link of a post in Threads and try again.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("This link contains a sign-in. Copy the link of a post in Threads and try again.".into());
    }
    url.set_scheme("https").map_err(|()| "This link cannot be used")?;
    Ok(url)
}

/// Reads the page and follows its redirects by hand, because the final address names the post.
async fn page(mut url: Url) -> Result<(Url, Reply), String> {
    for _ in 0..6 {
        let request = Request::get(url.as_str()).header("User-Agent", READER).timeout(30).limit(PAGE_LIMIT);
        let reply = request.send().await?;
        if !(300..400).contains(&reply.status) {
            return Ok((url, reply));
        }
        let next = reply.header("location").and_then(|next| url.join(next).ok()).ok_or("Threads sent an answer that could not be read")?;
        url = link(next.as_str()).map_err(|_| "Threads led to another site for this link")?;
    }
    Err("Threads redirected this link too often".into())
}

/// The short code in ".../post/<code>".
fn code(url: &Url) -> Option<String> {
    let mut parts = url.path_segments()?;
    parts.find(|part| *part == "post")?;
    parts.next().filter(|code| !code.is_empty() && code.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).map(str::to_owned)
}

/// The insides of all `<script>` elements. Quotes elsewhere in the page say nothing about JSON.
fn scripts(html: &str) -> Vec<&str> {
    let lower = html.to_ascii_lowercase();
    let (mut found, mut at) = (vec![], 0);
    while let Some(start) = lower[at..].find("<script").map(|n| at + n) {
        let Some(open) = lower[start..].find('>').map(|n| start + n + 1) else { break };
        let end = lower[open..].find("</script").map_or(html.len(), |n| open + n);
        found.push(&html[open..end]);
        at = end;
    }
    if found.is_empty() { vec![html] } else { found }
}

/// Every object in `source` that itself has the entry `"code": "<code>"`.
fn objects_with<'a>(source: &'a str, code: &str) -> Vec<&'a str> {
    let bytes = source.as_bytes();
    let skip = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    };
    // Whether the string that ends before `at` is the key, and the wanted code follows it.
    let follows = |at: usize| {
        let colon = skip(at);
        if bytes.get(colon) != Some(&b':') {
            return false;
        }
        let value = skip(colon + 1);
        source.get(value..).is_some_and(|rest| rest.strip_prefix('"').and_then(|rest| rest.strip_prefix(code)).is_some_and(|rest| rest.starts_with('"')))
    };
    let (mut open, mut found) = (vec![], vec![]);
    let mut string: Option<usize> = None;
    let mut at = 0;
    while at < bytes.len() {
        match (string, bytes[at]) {
            (Some(_), b'\\') => at += 1,
            (Some(start), b'"') => {
                if &bytes[start..at] == b"code" && follows(at + 1) {
                    if let Some((_, wanted)) = open.last_mut() {
                        *wanted = true;
                    }
                }
                string = None;
            }
            (Some(_), _) => {}
            (None, b'"') => string = Some(at + 1),
            (None, b'{') => open.push((at, false)),
            (None, b'}') => {
                if let Some((start, true)) = open.pop() {
                    found.push(&source[start..=at]);
                }
            }
            _ => {}
        }
        at += 1;
    }
    found
}

/// The largest of several versions of a file.
fn best(versions: &Value) -> Option<String> {
    let area = |version: &Value| kit::number(&version["width"]).unwrap_or(0.0) * kit::number(&version["height"]).unwrap_or(0.0);
    let mut chosen: Option<(f64, String)> = None;
    for version in array(versions) {
        let Some(url) = usable(&version["url"]) else { continue };
        if chosen.as_ref().is_none_or(|(size, _)| area(version) > *size) {
            chosen = Some((area(version), url));
        }
    }
    chosen.map(|(_, url)| url)
}

fn usable(url: &Value) -> Option<String> {
    tezbar_port_kit::web::safe_link(url.as_str()?).filter(|url| url.starts_with("https://"))
}

fn pick(node: &Value) -> Option<Media> {
    let video = best(&node["video_versions"]).map(|url| Media { url, kind: Kind::Video });
    let image = || best(&node["image_versions2"]["candidates"]).map(|url| Media { url, kind: Kind::Image });
    let audio = || usable(&node["audio"]["audio_src"]).map(|url| Media { url, kind: Kind::Audio });
    video.or_else(image).or_else(audio)
}

/// The files of one post, or nothing when the page does not describe the post at all. The page
/// also names it in places without media, for example where another post quotes it.
fn media_in(html: &str, code: &str) -> Option<Vec<Media>> {
    let mut known = false;
    for object in scripts(html).into_iter().flat_map(|script| objects_with(script, code)) {
        let Ok(post) = serde_json::from_str::<Value>(object) else { continue };
        known = true;
        let slides = array(&post["carousel_media"]);
        let media: Vec<Media> = if slides.is_empty() { pick(&post).into_iter().collect() } else { slides.iter().filter_map(pick).collect() };
        if !media.is_empty() {
            return Some(media);
        }
    }
    known.then(Vec::new)
}

/// The file ending. The address says nothing reliable, so the type the server names decides.
fn ending(mime: &str, kind: Kind) -> &'static str {
    match (mime, kind) {
        // Threads calls voice recordings videos.
        ("video/mp4", Kind::Audio) | ("audio/mp4", _) => "m4a",
        ("image/webp", _) => "webp",
        ("image/jpeg", _) => "jpg",
        ("image/png", _) => "png",
        ("image/gif", _) => "gif",
        ("image/heic", _) => "heic",
        ("image/avif", _) => "avif",
        ("video/mp4", _) => "mp4",
        ("video/quicktime", _) => "mov",
        ("video/webm", _) => "webm",
        ("audio/mpeg", _) => "mp3",
        ("audio/aac", _) => "aac",
        ("audio/ogg", _) => "ogg",
        ("audio/webm", _) => "weba",
        ("audio/flac", _) => "flac",
        ("audio/wav", _) => "wav",
        (_, Kind::Image) => "jpg",
        (_, Kind::Video) => "mp4",
        (_, Kind::Audio) => "m4a",
    }
}

/// Converts a picture with the program macOS has for that; `None` leaves it as it is.
async fn convert(source: &Path, folder: &Path, format: &str) -> Option<TempPath> {
    let part = files::fresh(folder, if format == "jpeg" { ".jpg" } else { ".png" }).ok()?.into_temp_path();
    let mut command = files::command(&tool::system("/usr/bin/sips"));
    command.args(["-s", "format", format]).arg(source).arg("--out").arg(&part);
    command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let done = tokio::time::timeout(Duration::from_secs(60), command.status()).await.ok()?.ok()?;
    let written = std::fs::metadata(&part).is_ok_and(|file| file.is_file() && file.len() > 0);
    (done.success() && written).then_some(part)
}

async fn save(media: &Media, folder: &Path, stem: &str, format: &str, time: Duration) -> Result<(), String> {
    let seconds = time.as_secs();
    if seconds == 0 {
        return Err("There was not enough time for all files".into());
    }
    let reply = Request::get(&media.url).follow().timeout(seconds).limit(FILE_LIMIT).send().await?;
    if !reply.ok() {
        return Err(format!("Threads refused a file (HTTP {})", reply.status));
    }
    let mime = reply.header("content-type").unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    // An outdated address can lead to a page instead of the file.
    if !["image/", "video/", "audio/"].iter().any(|kind| mime.starts_with(kind)) {
        return Err("Threads sent something that is not a picture, video or recording".into());
    }
    if reply.body.is_empty() {
        return Err("Threads sent an empty file".into());
    }
    let ending = ending(&mime, media.kind);
    let place = folder.to_owned();
    let part = kit::blocking(move || {
        let write = |body: &[u8]| -> std::io::Result<TempPath> {
            let mut part = files::fresh(&place, &format!(".{ending}"))?;
            part.write_all(body)?;
            Ok(part.into_temp_path())
        };
        write(&reply.body).map_err(|error| files::failed("Could not save the file", &error))
    })
    .await?;
    let wanted = if format == "jpeg" { "jpg" } else { format };
    if cfg!(target_os = "macos") && media.kind == Kind::Image && wanted != ending && matches!(format, "jpeg" | "png") {
        // Without a conversion the original is kept: it is already there.
        if let Some(converted) = convert(&part, folder, format).await {
            return files::place(converted, folder, stem, wanted).map(|_| ());
        }
    }
    files::place(part, folder, stem, ending).map(|_| ())
}

/// Saves all files of the post behind `raw` and says how many there are and where.
pub async fn download(raw: &str, folder: PathBuf, format: &str) -> Result<String, Fault> {
    let start = Instant::now();
    let trouble = |message: &str| Fault::titled("Could Not Read the Post", message);
    if raw.trim().is_empty() {
        return Err(Fault::titled("Link Needed", "Enter the link of a Threads post, for example threads.com/@name/post/ABC123."));
    }
    // People also paste links without the scheme.
    let given = raw.trim();
    let given = if given.contains("://") { given.to_owned() } else { format!("https://{given}") };
    if !folder.is_dir() {
        return Err(Fault::setup("Folder Not Found", format!("The folder {} does not exist. Choose another one in the extension settings.", folder.display())));
    }
    let (url, reply) = page(link(&given).map_err(|error| trouble(&error))?).await.map_err(|error| trouble(&error))?;
    if !reply.ok() {
        return Err(trouble(&format!("Threads answered with HTTP {}.", reply.status)));
    }
    if url.query_pairs().any(|(name, _)| name == "error") {
        return Err(trouble("Threads does not show this post to visitors who are not signed in. It may be restricted or deleted."));
    }
    let code = code(&url).ok_or_else(|| trouble("This link does not lead to a single post."))?;
    let media = media_in(&reply.text(), &code).ok_or_else(|| trouble("The post was not found on its page. It may be private, deleted or limited by age."))?;
    if media.is_empty() {
        return Err(Fault::titled("No Media", "This post has no pictures, videos or recordings."));
    }
    let (total, stem) = (media.len(), files::safe_stem(&code));
    let mut problems = vec![];
    for (index, item) in media.iter().enumerate() {
        let name = if total == 1 { stem.clone() } else { format!("{stem}-{}", index + 1) };
        if let Err(problem) = save(item, &folder, &name, format, TIME.saturating_sub(start.elapsed())).await {
            problems.push(problem.trim_end_matches('.').to_owned());
        }
    }
    let place = ui::clean_line(&folder.to_string_lossy(), 300);
    match problems.first() {
        None => Ok(format!("Saved {} to {place}", kit::count(total, "file"))),
        Some(first) if total == 1 => Err(Fault::titled("Not Downloaded", format!("{first}."))),
        Some(first) => Err(Fault::titled("Not Everything Was Downloaded", format!("Saved {} of {total} files to {place}. {first}.", total - problems.len()))),
    }
}

/// What the command was given.
pub async fn run(payload: &Value) -> Result<String, Fault> {
    let folder = kit::preference(payload, "mediaDownloadPath");
    let folder = files::folder(if folder.is_empty() { "~/Downloads" } else { &folder });
    let format = kit::preference(payload, "imageFormat");
    let raw = text(&payload["argumentValues"], "threadsUrl");
    download(raw, folder, &format).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_to_threads_are_asked_for() {
        assert_eq!(link(" http://www.threads.net/@a/post/B?x=1 ").unwrap().as_str(), "https://www.threads.net/@a/post/B?x=1");
        for bad in ["", "threads.com/x", "https://threads.com.evil.example/@a/post/B", "https://u:p@threads.com/", "ftp://threads.com/", "https://threads.com:8443/"] {
            assert!(link(bad).is_err(), "{bad}");
        }
        let of = |raw: &str| code(&Url::parse(raw).unwrap());
        assert_eq!(of("https://threads.com/@a/post/B-_1/media").as_deref(), Some("B-_1"));
        assert_eq!((of("https://threads.com/@a/post/A.b"), of("https://threads.com/@a"), of("https://threads.com/post")), (None, None, None));
    }

    #[test]
    fn media_belongs_to_the_wanted_post() {
        let html = r#"<p>5" nails</p><SCRIPT type="x">{"a":[{"code":"X"},{"note":"\"code\":\"X\" {","code" : "X","image_versions2":{"candidates":[
            {"url":"https://c.example/s.jpg","width":1,"height":1},{"url":"https://c.example/l.jpg","width":9,"height":9},{"url":"http://c.example/xl.jpg","width":99,"height":99}]}},
            {"code":"Y","audio":{"audio_src":"https://c.example/v"}}]}</script><script>{"broken</script>"#;
        assert_eq!(media_in(html, "X"), Some(vec![Media { url: "https://c.example/l.jpg".into(), kind: Kind::Image }]));
        assert_eq!(media_in(html, "Y").unwrap()[0].kind, Kind::Audio);
        assert_eq!(media_in(html, "Z"), None);
        assert_eq!(media_in(r#"{"code":"T","video_versions":[]}"#, "T"), Some(vec![]));
    }

    #[test]
    fn a_carousel_gives_every_slide() {
        let page = r#"{"code":"C","carousel_media":[{"video_versions":[{"url":"https://c.example/1"}],"image_versions2":{"candidates":[{"url":"https://c.example/poster"}]}},{},
            {"image_versions2":{"candidates":[{"url":"https://c.example/2"}]}}]}"#;
        let kinds: Vec<Kind> = media_in(page, "C").unwrap().iter().map(|media| media.kind).collect();
        assert_eq!(kinds, [Kind::Video, Kind::Image]);
    }

    #[test]
    fn broken_pages_are_survived() {
        for page in ["", "}}}", "{\"code\":\"X\"", "<script", "<script>\"code", "{\"code\":\"X\\", "Ж<script>Ж{\"code\":\"Ж\"}"] {
            assert!(media_in(page, "X").is_none_or(|media| media.is_empty()), "{page}");
        }
    }

    #[test]
    fn a_recording_is_not_called_a_video() {
        assert_eq!([ending("video/mp4", Kind::Audio), ending("video/mp4", Kind::Video), ending("image/x-new", Kind::Image), ending("audio/webm", Kind::Audio)], ["m4a", "mp4", "jpg", "weba"]);
    }
}
