//! Gistly: insights, transcript and summary of a YouTube video.
use crate::kit::{self, refresh, text, typed, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://gist.ly/api/v1/public";
/// The view shows this much; copying gives everything.
const SHOWN: usize = 400_000;

struct Gistly {
    key: Option<String>,
    video: String,
}

/// The ID of a video, from the ID itself or any kind of YouTube link.
fn video_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let valid = |id: &str| (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).then(|| id.to_owned());
    if let Some(id) = valid(raw) {
        return Some(id);
    }
    let url = Url::parse(&kit::typed_url(raw)?).ok()?;
    let host = url.host_str()?;
    let mut path = url.path_segments()?;
    if host == "youtu.be" {
        return valid(path.next()?);
    }
    if !["youtube.com", "youtube-nocookie.com"].iter().any(|site| host == *site || host.ends_with(&format!(".{site}"))) {
        return None;
    }
    match path.next()? {
        "watch" => valid(&url.query_pairs().find(|(name, _)| name == "v")?.1),
        "embed" | "shorts" | "live" | "v" => valid(path.next()?),
        _ => None,
    }
}

fn clock(seconds: u64) -> String {
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// The text of an answer. Transcripts are timed in milliseconds. For a summary the unit is not
/// documented, so a time after the end of the video (or after ten hours) means milliseconds.
fn content(kind: &str, answer: &Value, length: Option<u64>) -> Result<String, Fault> {
    let rows = answer["content"].as_array().ok_or("Gistly answered in a format this extension does not know")?;
    let offset = |row: &Value| row["offset"].as_f64().filter(|n| *n >= 0.0).unwrap_or(0.0);
    let last = rows.iter().map(offset).fold(0.0, f64::max);
    let millis = kind == "transcript" || last > length.map_or(36_000.0, |length| length as f64 + 60.0);
    let lines: Vec<String> = rows
        .iter()
        .filter_map(|row| match row {
            Value::String(line) => Some(line.trim().to_owned()),
            _ => {
                let line = ui::clean_line(text(row, "text"), 20_000);
                let seconds = if millis { offset(row) / 1000.0 } else { offset(row) };
                (!line.is_empty()).then(|| format!("{}: {line}", clock(seconds as u64)))
            }
        })
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err(format!("Gistly returned an empty {kind} for this video. Try again later or choose another video.").into());
    }
    Ok(lines.join("\n\n"))
}

fn refusal(status: u16, body: &Value, keyed: bool) -> Option<Fault> {
    if status == 429 {
        let hint = if keyed { "Try again later." } else { "Try again tomorrow, or add a Gistly API key in the extension settings." };
        return Some(Fault::setup(format!("You have reached the limit of Gistly. {hint}")));
    }
    match text(body, "error") {
        "" => None,
        "transcript-unavailable" => Some("This video has no transcript, so Gistly cannot work with it. Choose another video.".into()),
        "insights-unavailable" => Some("Gistly found no insights for this video. Try again or choose another video.".into()),
        _ if (200..300).contains(&status) => Some("Gistly could not process this video. Try again or choose another video.".into()),
        _ => None,
    }
}

/// The digits after `"name":"` in the page of a video.
fn number(page: &str, name: &str) -> Option<u64> {
    let start = page.find(&format!("\"{name}\":\""))? + name.len() + 4;
    page.get(start..)?.split('"').next()?.parse().ok()
}

fn published(page: &str) -> Option<String> {
    let start = page.find("\"publishDate\":\"")? + 15;
    let day = page.get(start..)?.get(..10)?;
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().map(|day| day.format("%b %-d, %Y").to_string())
}

fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let parts: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|part| std::str::from_utf8(part).ok()).collect();
    parts.join(",")
}

/// What YouTube says about the video. Everything is optional.
async fn about(id: &str) -> Value {
    let watch = format!("https://www.youtube.com/watch?v={id}");
    let mut facts = json!({});
    let mut query = Url::parse("https://www.youtube.com/oembed?format=json").ok();
    if let Some(url) = query.as_mut() {
        url.query_pairs_mut().append_pair("url", &watch);
    }
    let card = web::Request::get(query.map(String::from).unwrap_or_default());
    let (card, page) = tokio::join!(card.json(), web::Request::get(watch.as_str()).timeout(15).send());
    if let Ok(card) = card {
        facts["title"] = json!(ui::clean_line(text(&card, "title"), 300));
        facts["channel"] = json!(ui::clean_line(text(&card, "author_name"), 300));
        facts["channelUrl"] = json!(web::safe_link(text(&card, "author_url")));
    }
    if let Some(page) = page.ok().filter(web::Reply::ok).map(|page| page.text()) {
        facts["seconds"] = json!(number(&page, "lengthSeconds"));
        facts["views"] = json!(number(&page, "viewCount"));
        facts["published"] = json!(published(&page));
    }
    facts
}

impl App for Gistly {
    fn home(&self, command: &str) -> Value {
        let kind = command.strip_prefix("get-").unwrap_or("transcript");
        match video_id(&self.video) {
            Some(id) => json!({"kind": kind, "id": id}),
            None => json!({"kind": kind, "wrong": self.video}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (kind, id) = (text(screen, "kind"), text(screen, "id"));
        if id.is_empty() {
            return Ok(());
        }
        let mut url = Url::parse(API).map_err(|_| "Invalid address")?;
        url.query_pairs_mut().extend_pairs([("type", kind), ("url", id)]);
        // Insights and summaries are written while we wait.
        let mut request = web::Request::get(url).timeout(100);
        if let Some(key) = &self.key {
            request = request.bearer(key);
        }
        let (reply, facts) = tokio::join!(request.send(), about(id));
        let reply = reply?;
        let status = reply.status;
        if let Some(fault) = refusal(status, &reply.json().unwrap_or_default(), self.key.is_some()) {
            return Err(fault);
        }
        let answer = kit::answer(reply, self.key.as_deref().unwrap_or_default())?;
        let body = content(kind, &answer, facts["seconds"].as_u64())?;
        screen["text"] = json!(body);
        screen["facts"] = facts;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = text(screen, "kind");
        let title = match kind {
            "insights" => "Insights",
            "summary" => "Summary",
            _ => "Transcript",
        };
        let id = text(screen, "id");
        if id.is_empty() {
            let actions = vec![view.submit(&format!("Get {title}"), "video", Value::Null)];
            let hint = if text(screen, "wrong").is_empty() { "" } else { "That is not a YouTube video." };
            let field = kit::field("TextField", "video", "Video", json!({"placeholder": "Link or ID of a YouTube video", "required": true, "defaultValue": text(screen, "wrong")}));
            return (title.into(), kit::form(title, vec![kit::describe("", hint), field], actions));
        }
        let (body, facts) = (text(screen, "text"), &screen["facts"]);
        let mut actions = vec![view.action("Copy to Clipboard", "copy-text", Value::Null), view.action("Go to Video", "open", format!("https://www.youtube.com/watch?v={id}"))];
        let channel = facts["channelUrl"].as_str();
        actions.extend(channel.map(|url| view.action("Go to Channel", "open", url)));
        actions.push(view.action("Choose Another Video", "other", Value::Null));
        actions.push(refresh(view));
        let mut markdown = format!("# {title}\n\n{}", ui::escape_markdown(&ui::bounded(body, SHOWN)));
        if body.len() > SHOWN {
            markdown.push_str("\n\n*The rest is too long to show. Copy to Clipboard copies everything.*");
        }
        markdown.push_str(&format!("\n\n![](https://i.ytimg.com/vi/{id}/hqdefault.jpg)"));
        let mut root = kit::page(&markdown, actions);
        let length = facts["seconds"].as_u64().map(clock).unwrap_or_default();
        let views = facts["views"].as_u64().map(grouped).unwrap_or_default();
        let mut rows = vec![];
        for (name, value) in [("Title", text(facts, "title")), ("Channel", text(facts, "channel")), ("Published", text(facts, "published")), ("Duration", &length), ("Views", &views)] {
            if value.is_empty() {
                continue;
            }
            rows.push(match channel.filter(|_| name == "Channel") {
                Some(url) => ui::node("Detail.Metadata.Link", json!({"title": name, "text": value, "target": url}), vec![]),
                None => ui::node("Detail.Metadata.Label", json!({"title": name, "text": value}), vec![]),
            });
        }
        if !rows.is_empty() {
            root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
        }
        (title.into(), root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let kind = text(screen, "kind");
        match verb {
            "copy-text" => Ok(After::Reply(ui::copy_text(ctx, text(screen, "text"), "Copied").await?)),
            "other" => Ok(After::Swap(json!({"kind": kind}), String::new())),
            "video" => {
                let id = video_id(typed(payload, "video")).ok_or("Enter the link or the ID of a YouTube video")?;
                Ok(After::Swap(json!({"kind": kind, "id": id}), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let video = ui::clean_line(text(&payload["argumentValues"], "video"), 500);
    let gistly = Gistly { key: kit::key(payload, "apiKey", "").ok(), video };
    kit::serve(&gistly, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn videos_are_found_in_every_kind_of_link() {
        for good in [
            "jNQXAC9IVRw",
            " https://www.youtube.com/watch?t=5&v=jNQXAC9IVRw ",
            "youtube.com/watch?v=jNQXAC9IVRw",
            "https://youtu.be/jNQXAC9IVRw?si=x",
            "https://m.youtube.com/shorts/jNQXAC9IVRw",
            "https://music.youtube.com/watch?v=jNQXAC9IVRw",
            "https://www.youtube-nocookie.com/embed/jNQXAC9IVRw",
        ] {
            assert_eq!(video_id(good).as_deref(), Some("jNQXAC9IVRw"), "{good}");
        }
        for bad in ["", "short", "https://example.com/watch?v=jNQXAC9IVRw", "https://youtu.be/", "https://www.youtube.com/@jawed", "https://notyoutube.com/watch?v=jNQXAC9IVRw", "видео-видео"] {
            assert_eq!(video_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn times_are_read_in_the_right_unit() {
        let timed = |offset: u64| json!({"content": [{"offset": 0, "text": "a\nb"}, {"offset": offset, "text": "c"}]});
        assert_eq!(content("transcript", &timed(5318), None).unwrap(), "00:00:00: a b\n\n00:00:05: c");
        assert!(content("summary", &timed(125), Some(300)).unwrap().contains("00:02:05: c"));
        assert!(content("summary", &timed(125_000), Some(300)).unwrap().contains("00:02:05: c"));
        assert!(content("summary", &timed(3_725_000), None).unwrap().contains("01:02:05: c"));
        assert_eq!(content("insights", &json!({"content": ["Один", " ", "🐘"]}), None).unwrap(), "Один\n\n🐘");
        assert!(content("summary", &json!({"content": []}), None).unwrap_err().message.contains("empty summary"));
        assert!(content("summary", &json!({}), None).is_err());
    }

    #[test]
    fn the_page_of_a_video_is_read_carefully() {
        let page = r#"{"lengthSeconds":"3725","viewCount":"1234567","publishDate":"2005-04-23T20:31:52-07:00"}"#;
        assert_eq!((number(page, "lengthSeconds"), number(page, "viewCount").map(grouped)), (Some(3725), Some("1,234,567".into())));
        assert_eq!(published(page).as_deref(), Some("Apr 23, 2005"));
        assert_eq!((number(r#""viewCount":"many""#, "viewCount"), published(r#""publishDate":"пятница""#), published("")), (None, None, None));
        assert_eq!((grouped(0), grouped(1000), clock(3725)), ("0".into(), "1,000".into(), "01:02:05".into()));
    }
}
