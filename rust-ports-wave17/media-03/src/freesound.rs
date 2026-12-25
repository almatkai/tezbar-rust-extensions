//! Searching sounds on Freesound, listening to their previews, and looking up who made them.
use crate::kit::{self, array, show, text, After, App, Fault, View, ASIDE};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{safe_link, Request}};

const API: &str = "https://freesound.org/apiv2";
const KEYS: &str = "https://freesound.org/apiv2/apply/";
const FIELDS: &str = "id,name,username,url,description,license,num_downloads,type,avg_rating,num_ratings,duration,previews,images,bitrate,bitdepth,samplerate,channels,tags";
const PAGE: usize = 20;
const MOST: usize = 200;
/// The app's limit for one sound.
const LARGEST: usize = 8 * 1024 * 1024;
/// Previews kept on disk.
const KEPT: usize = 50;

struct Sounds {
    payload: Value,
}

fn seconds(value: &Value) -> String {
    kit::number(value).filter(|n| *n > 0.0).map(|n| format!("{}s", (n * 100.0).round() / 100.0)).unwrap_or_default()
}

/// What the list needs of one sound.
fn slim(sound: &Value) -> Option<Value> {
    let id = kit::int(&sound["id"])?;
    let images = &sound["images"];
    Some(json!({
        "id": id, "name": show(&sound["name"]), "user": show(&sound["username"]), "url": safe_link(text(sound, "url")),
        "about": ui::bounded(text(sound, "description"), 2000), "license": show(&sound["license"]),
        "downloads": sound["num_downloads"].as_i64(), "type": show(&sound["type"]).to_uppercase(),
        "rating": kit::number(&sound["avg_rating"]), "ratings": sound["num_ratings"].as_i64(),
        "duration": kit::number(&sound["duration"]), "preview": safe_link(text(&sound["previews"], "preview-hq-mp3")),
        "wave": kit::picture(&images["waveform_l"]), "spectrum": kit::picture(&images["spectral_l"]),
        "bitrate": kit::number(&sound["bitrate"]), "depth": sound["bitdepth"].as_i64(), "rate": kit::number(&sound["samplerate"]),
        "channels": sound["channels"].as_i64(), "tags": array(&sound["tags"]).iter().map(show).take(30).collect::<Vec<_>>(),
    }))
}

/// The "about" text of a profile, which is HTML, as Markdown: paragraphs, list items and links.
fn from_html(html: &str) -> String {
    let (mut out, mut rest, mut target) = (String::new(), html, None::<String>);
    while let Some(at) = rest.find('<') {
        out.push_str(&ui::escape_markdown(&entities(&rest[..at])));
        let Some(end) = rest[at..].find('>') else {
            return out;
        };
        let tag = &rest[at + 1..at + end];
        rest = &rest[at + end + 1..];
        let name: String = tag.chars().take_while(|c| *c == '/' || c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        match name.trim_end_matches('/') {
            "br" | "p" | "/p" | "div" | "/div" | "/ul" | "/ol" | "/li" => out.push_str("\n\n"),
            "li" => out.push_str("- "),
            "a" => {
                let href = tag.split_once("href=").map(|(_, rest)| rest.trim_start_matches(['"', '\'']));
                target = href.and_then(|href| safe_link(&entities(href.split(['"', '\'', ' ']).next()?)));
                if target.is_some() {
                    out.push('[');
                }
            }
            "/a" => {
                if let Some(link) = target.take() {
                    out.push_str(&format!("]({})", link.replace('(', "%28").replace(')', "%29")));
                }
            }
            _ => {}
        }
    }
    out.push_str(&ui::escape_markdown(&entities(rest)));
    out
}

fn entities(text: &str) -> String {
    [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&nbsp;", " "), ("&amp;", "&")].iter().fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

/// The preview as a file. Files of earlier previews are reused; only the newest are kept.
async fn preview(ctx: &ExtensionContext, id: i64, url: &str) -> Result<PathBuf, Fault> {
    let folder = ctx.paths.data_dir.join("sounds");
    let file = folder.join(format!("{id}-hq.mp3"));
    if file.is_file() {
        return Ok(file);
    }
    let reply = Request::get(url).follow().limit(LARGEST).timeout(60).send().await?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, "Freesound"));
    }
    let bytes = reply.body;
    if !(bytes.starts_with(b"ID3") || matches!(bytes.as_slice(), [0xff, second, ..] if second & 0xe0 == 0xe0)) {
        return Err(Fault::titled("No Preview", "Freesound did not send a sound that can be played."));
    }
    let path = file.clone();
    kit::blocking(move || {
        let failed = |_| "The preview could not be saved".to_owned();
        std::fs::create_dir_all(&folder).map_err(failed)?;
        prune(&folder);
        let mut temp = tempfile::NamedTempFile::new_in(&folder).map_err(failed)?;
        std::io::Write::write_all(&mut temp, &bytes).map_err(failed)?;
        temp.persist(&path).map_err(|error| failed(error.error))?;
        Ok(())
    })
    .await?;
    Ok(file)
}

/// Makes room for one more preview.
fn prune(folder: &Path) {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with("-hq.mp3"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort();
    let extra = (files.len() + 1).saturating_sub(KEPT);
    for (_, path) in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

async fn play(ctx: &ExtensionContext, file: &Path) -> Result<(), Fault> {
    if !ctx.supports("audio.local.v1") {
        return Err(Fault::titled("Cannot Play Sounds", "This version of Tezbar cannot play sounds. Update Tezbar."));
    }
    let (file, folder) = (file.to_owned(), ctx.paths.temp_dir.clone());
    let copy = kit::blocking(move || {
        let prepare = || -> std::io::Result<_> {
            let copy = tempfile::Builder::new().prefix("sound-").suffix(".mp3").tempfile_in(folder)?;
            std::fs::copy(&file, copy.path())?;
            Ok(copy.into_temp_path())
        };
        prepare().map_err(|_| "The sound could not be prepared".into())
    })
    .await?;
    // The app reads the file before it answers. The copy is deleted when it goes out of scope.
    let reply = ctx.play_audio(&copy.to_string_lossy()).await?;
    if reply["status"] != "accepted" {
        return Err(Fault::titled("Not Played", "Tezbar could not play this sound."));
    }
    Ok(())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn playing(screen: &Value) -> Option<i64> {
    screen["until"].as_i64().filter(|until| *until > now()).and(screen["playing"].as_i64())
}

impl Sounds {
    fn key(&self) -> Result<String, Fault> {
        kit::key_from(&self.payload, "apiKey").ok_or_else(|| {
            Fault::setup("API Key Needed", "Freesound gives every member a free API key. Apply for one, then enter the value called \"Client secret/Api key\" in the extension settings.").page("Get an API Key", KEYS)
        })
    }

    async fn fetch(&self, url: &str) -> Result<Value, Fault> {
        let key = self.key()?;
        let reply = kit::read(|| Request::get(url).header("Authorization", format!("Token {key}"))).await?;
        kit::judge(reply, "Freesound")
    }

    /// One page of results, added to `rows`.
    async fn page(&self, screen: &mut Value, number: usize) -> Result<(), Fault> {
        let (page, size) = (number.to_string(), PAGE.to_string());
        let url = kit::address(&format!("{API}/search/"), &[("query", text(screen, "query")), ("page_size", &size), ("page", &page), ("fields", FIELDS)]);
        let answer = self.fetch(&url).await?;
        if !answer["results"].is_array() {
            return Err(Fault::titled("Unexpected Answer", "Freesound sent an answer that could not be read."));
        }
        let mut rows = if number == 1 { vec![] } else { array(&screen["rows"]).to_vec() };
        rows.extend(array(&answer["results"]).iter().filter_map(slim));
        screen["more"] = json!(answer["next"].is_string() && rows.len() < MOST);
        screen["rows"] = json!(rows);
        screen["page"] = json!(number);
        Ok(())
    }

    async fn stop(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if playing(screen).is_some() {
            ctx.stop_audio().await?;
        }
        screen["playing"] = Value::Null;
        screen["until"] = Value::Null;
        Ok(())
    }

    fn row(&self, screen: &Value, sound: &Value, view: &mut View) -> Value {
        let id = sound["id"].as_i64().unwrap_or_default();
        let (name, user, url) = (text(sound, "name"), text(sound, "user"), text(sound, "url"));
        let (details, active) = (screen["details"] == true, playing(screen) == Some(id));
        let length = seconds(&sound["duration"]);
        let mut actions = vec![view.action("Toggle Details", "details", Value::Null)];
        if !url.is_empty() {
            actions.push(view.action("Open in Browser", "open", url));
        }
        if active {
            actions.push(view.action("Stop", "stop", Value::Null));
            kit::key(view, &["cmd"], "n");
        } else if !text(sound, "preview").is_empty() {
            actions.push(view.action("Play Preview (HQ)", "play", json!({"id": id, "url": sound["preview"], "duration": sound["duration"]})));
            kit::key(view, &["cmd"], "n");
        }
        if !user.is_empty() {
            actions.push(view.action("User Details", "push", json!({"user": user})));
            kit::key(view, &["cmd"], "u");
        }
        let first = text(sound, "about").lines().next().unwrap_or_default();
        let subtitle = if details { String::new() } else if length.is_empty() { first.to_owned() } else { format!("({length}) {first}") };
        let note = if active { "Playing" } else { "" };
        let mut row = kit::row(&format!("sound-{id}"), name, &subtitle, "", &[note], actions);
        if details {
            let mut markdown = format!("# {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(text(sound, "about")));
            for (title, picture) in [("Waveform", "wave"), ("Spectrum", "spectrum")] {
                if !text(sound, picture).is_empty() {
                    markdown.push_str(&format!("\n\n### {title}\n\n![{title}]({})", text(sound, picture)));
                }
            }
            let positive = |name: &str| kit::number(&sound[name]).filter(|n| *n > 0.0);
            let channels = match sound["channels"].as_i64() {
                Some(1) => "Mono".into(),
                Some(2) => "Stereo".into(),
                _ => show(&sound["channels"]),
            };
            let tags: Vec<String> = array(&sound["tags"]).iter().map(show).collect();
            let rows = vec![
                kit::link(ASIDE, "URL", url, url),
                kit::label(ASIDE, "Username", user),
                kit::label(ASIDE, "Rating", &positive("rating").map(|r| format!("{} ({})", (r * 100.0).round() / 100.0, show(&sound["ratings"]))).unwrap_or_default()),
                kit::label(ASIDE, "Type", text(sound, "type")),
                kit::label(ASIDE, "Channels", &channels),
                kit::label(ASIDE, "Duration", &length),
                kit::label(ASIDE, "Bitrate", &positive("bitrate").map(|n| format!("{n} kbps")).unwrap_or_default()),
                kit::label(ASIDE, "Bitdepth", &positive("depth").map(|n| format!("{n} bit")).unwrap_or_default()),
                kit::label(ASIDE, "Samplerate", &positive("rate").map(|n| format!("{} kHz", n / 1000.0)).unwrap_or_default()),
                kit::tags(ASIDE, "Tags", &tags),
                kit::link(ASIDE, "License", text(sound, "license"), text(sound, "license")).or_else(|| kit::label(ASIDE, "License", text(sound, "license"))),
                kit::label(ASIDE, "Downloads", &sound["downloads"].as_i64().map(kit::thousands).unwrap_or_default()),
            ];
            kit::aside(&mut row, &markdown, rows);
        }
        row
    }
}

fn profile(user: &Value, view: &mut View) -> (String, Value) {
    let name = show(&user["username"]);
    let mut markdown = format!("# {}", ui::escape_markdown(&name));
    let avatar = kit::picture(&user["avatar"]["large"]);
    if !avatar.is_empty() {
        markdown.push_str(&format!("\n\n![Avatar]({avatar})"));
    }
    let about = from_html(&ui::bounded(text(user, "about"), 20_000));
    if !about.trim().is_empty() {
        markdown.push_str(&format!("\n\n---\n\n{}", about.trim()));
    }
    let joined = chrono::NaiveDate::parse_from_str(text(user, "date_joined").get(..10).unwrap_or_default(), "%Y-%m-%d");
    let number = |name: &str| user[name].as_i64().filter(|n| *n > 0).map(kit::thousands).unwrap_or_default();
    let rows = vec![
        kit::label("Detail", "Joined", &joined.map(|day| day.format("%b %-d, %Y").to_string()).unwrap_or_default()),
        kit::label("Detail", "Sounds", &number("num_sounds")),
        kit::label("Detail", "Packs", &number("num_packs")),
        kit::label("Detail", "Posts", &number("num_posts")),
    ];
    let mut actions = vec![];
    if safe_link(text(user, "url")).is_some() {
        actions.push(view.action("Open Profile in Browser", "open", text(user, "url")));
    }
    actions.push(kit::refresh(view));
    (name, kit::detail(&markdown, rows, actions))
}

impl App for Sounds {
    fn home(&self) -> Value {
        json!({"search": kit::REMOTE, "query": kit::text(&self.payload, "searchText")})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if let Some(name) = screen["user"].as_str() {
            let url = format!("{API}/users/{}/", sdk::encode_component(name));
            screen["profile"] = self.fetch(&url).await?;
            return Ok(());
        }
        self.stop(ctx, screen).await?;
        self.key()?;
        if text(screen, "query").is_empty() {
            screen["rows"] = json!([]);
            screen["more"] = json!(false);
            return Ok(());
        }
        self.page(screen, 1).await
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["more"] != true {
            return Ok(());
        }
        let next = screen["page"].as_u64().and_then(|page| usize::try_from(page).ok()).unwrap_or(1) + 1;
        self.page(screen, next).await
    }

    /// The preview is over.
    async fn tick(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        if screen["playing"].is_null() || playing(screen).is_some() {
            return Ok(After::Stay);
        }
        screen["playing"] = Value::Null;
        Ok(After::Redraw)
    }

    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        kit::searched(screen, "Search for sounds")
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["user"].is_string() {
            return profile(&screen["profile"], view);
        }
        let mut props = self.frame(screen, view);
        let mut rows: Vec<Value> = array(&screen["rows"]).iter().map(|sound| self.row(screen, sound, view)).collect();
        props["pagination"] = json!({"hasMore": screen["more"] == true});
        props["isShowingDetail"] = json!(screen["details"] == true && !rows.is_empty());
        if rows.is_empty() {
            let (title, message) = if text(screen, "query").is_empty() { ("Search Sounds", "Type what you want to hear, for example \"rain\".") } else { ("No Sounds Found", "Try other words.") };
            rows.push(ui::empty("List.EmptyView", title, message, &[]));
        }
        ("Freesound".into(), ui::node("List", props, rows))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => screen["details"] = json!(screen["details"] != true),
            "stop" => self.stop(ctx, screen).await?,
            "play" => {
                let Some(id) = data["id"].as_i64() else { return Ok(After::Redraw) };
                let file = preview(ctx, id, text(&data, "url")).await?;
                play(ctx, &file).await?;
                // A preview is as long as its sound. Without a length it counts as playing for a while.
                let length = Duration::try_from_secs_f64(kit::number(&data["duration"]).unwrap_or(60.0)).unwrap_or(Duration::from_secs(60)).min(Duration::from_secs(3600));
                screen["playing"] = json!(id);
                screen["until"] = json!(now().saturating_add(i64::try_from(length.as_millis()).unwrap_or(3_600_000)));
                let later = ctx.clone();
                ctx.spawn(async move {
                    tokio::time::sleep(length + Duration::from_millis(100)).await;
                    let _ = later.invalidate();
                })?;
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sounds { payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_text_becomes_markdown() {
        assert_eq!(from_html("<p>Hi &amp; <b>welcome</b></p>"), "\n\nHi \\& welcome\n\n");
        assert_eq!(from_html("<a href=\"https://a.example/(x)\" rel=1>мой сайт</a>"), "[мой сайт](https://a.example/%28x%29)");
        assert_eq!(from_html("<a href='javascript:x'>no</a><script"), "no");
        assert_eq!(from_html("# <br/>x"), "\\# \n\nx");
    }

    #[test]
    fn sounds_with_missing_parts_are_shown() {
        assert_eq!(seconds(&json!(1.2345)), "1.23s");
        assert_eq!((seconds(&json!(null)), seconds(&json!(3))), (String::new(), "3s".into()));
        let sound = slim(&json!({"id": 5, "previews": {"preview-hq-mp3": "javascript:x"}})).unwrap();
        assert!(sound["preview"].is_null() && sound["url"].is_null());
        assert!(slim(&json!({"name": "x"})).is_none() && slim(&json!(7)).is_none());
    }

    #[test]
    fn old_previews_make_room() {
        let folder = tempfile::tempdir().unwrap();
        for id in 0..KEPT + 3 {
            std::fs::write(folder.path().join(format!("{id}-hq.mp3")), "x").unwrap();
        }
        std::fs::write(folder.path().join("other.txt"), "x").unwrap();
        prune(folder.path());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), KEPT);
        assert!(folder.path().join("other.txt").exists());
    }
}
