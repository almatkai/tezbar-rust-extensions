//! Tautulli: who is watching what on a Plex server.
//!
//! Tautulli takes its key only as a parameter. It goes into the body of a POST request, so it
//! never appears in an address or in the log of a server in between.
use crate::kit::{self, fact, After, App, Fact, Fault, Page, Row, View};
use base64::Engine;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PICTURE: usize = 1024 * 1024;

struct Tautulli {
    address: String,
    key: String,
}

impl Tautulli {
    fn server(&self) -> Result<String, Fault> {
        if self.address.trim().is_empty() || self.key.trim().is_empty() {
            return Err(Fault::setup("Tautulli Is Not Set Up", "Enter the address and the API key of your Tautulli in the settings."));
        }
        kit::server(&self.address).map_err(|error| Fault::setup("Check the Tautulli Address", format!("{error}.")))
    }

    async fn post(&self, command: &str, more: &[(&str, &str)]) -> Result<web::Reply, Fault> {
        let address = format!("{}/api/v2", self.server()?);
        let request = || {
            let own = [("apikey", self.key.trim()), ("cmd", command)];
            let fields = own.iter().chain(more).map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
            web::Request::new(reqwest::Method::POST, address.clone()).body(web::Body::Form(fields)).allow_http().limit(8 * 1024 * 1024)
        };
        Ok(kit::read(request).await?)
    }

    /// The data of an answer. Tautulli describes a failure in the body, also with HTTP 200.
    async fn ask(&self, command: &str) -> Result<Value, Fault> {
        let reply = self.post(command, &[]).await?;
        let reason = |body: &Value| ui::text(&body["response"], "message").to_owned();
        let mut body = kit::judge_with(reply, "Tautulli", &[&self.key], reason)?;
        if body["response"]["result"] == "success" {
            return Ok(body.get_mut("response").and_then(|r| r.get_mut("data")).map(Value::take).unwrap_or_default());
        }
        let said = kit::redact(&ui::clean_line(&reason(&body), 300), &[&self.key]);
        if said.is_empty() {
            return Err(Fault::titled("Unreadable Answer", "This address did not answer like Tautulli. Check it in the settings."));
        }
        let key = said.to_lowercase().contains("apikey") || said.to_lowercase().contains("api key");
        Err(Fault { settings: key, ..Fault::titled("Tautulli Refused", format!("Tautulli says: {said}")) })
    }

    async fn artwork(&self, picture: &str) -> Result<String, Fault> {
        let reply = self.post("pms_image_proxy", &[("img", picture), ("width", "600"), ("height", "900")]).await?;
        let kind = reply.header("content-type").unwrap_or_default().split(';').next().unwrap_or_default().trim().to_lowercase();
        if !reply.ok() || !matches!(kind.as_str(), "image/jpeg" | "image/png" | "image/webp" | "image/gif") {
            kit::judge(reply, "Tautulli").map_err(|fault| Fault { settings: false, ..fault })?;
            return Err(Fault::titled("No Artwork", "Tautulli did not send a picture for this title."));
        }
        if reply.body.len() > PICTURE {
            return Err(Fault::titled("No Artwork", "The picture is too large to be shown."));
        }
        Ok(format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(&reply.body)))
    }
}

/// Every word with a capital letter.
fn capitals(text: &str) -> String {
    let word = |word: &str| {
        let mut chars = word.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    };
    text.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

fn stream_kind(decision: &str) -> String {
    capitals(if decision == "copy" { "direct stream" } else { decision })
}

/// Milliseconds as `hh:mm:ss`.
fn timecode(raw: &str) -> String {
    // Some players report fractions.
    match raw.split('.').next().unwrap_or_default().parse::<u64>() {
        Ok(ms) => format!("{:02}:{:02}:{:02}", ms / 3_600_000, ms % 3_600_000 / 60_000, ms % 60_000 / 1000),
        Err(_) => "00:00:NA".into(),
    }
}

fn bitrate(raw: &str) -> String {
    match raw.parse::<f64>().ok().filter(|rate| rate.is_finite() && *rate > 0.) {
        Some(rate) => format!("{:.1} mbps", rate / 1000.),
        None => "Unknown".into(),
    }
}

/// A yes that Tautulli sends as `1` or `"1"`.
fn yes(value: &Value) -> bool {
    kit::id(value) == "1" || value == true
}

/// Values with single spaces between them, empty ones left out.
fn join(parts: &[&str]) -> String {
    parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

fn facts(stream: &Value) -> Vec<Fact> {
    let get = |name: &str| kit::id(&stream[name]);
    let upper = |name: &str| get(name).to_uppercase();
    let chip = |name: &str| if yes(&stream[name]) { "(hw)" } else { "(cpu)" };
    let decision = get("stream_video_decision");
    let transcoding = decision == "transcode";
    let speed = match transcoding {
        true if yes(&stream["throttled"]) => " (throttled)".to_owned(),
        true if !get("transcode_speed").is_empty() => format!(" ({}x)", get("transcode_speed")),
        _ => String::new(),
    };
    let mut facts = vec![fact("User", get("user")), fact("Title", get("full_title"))];
    if stream["media_type"] == "episode" {
        facts.push(fact("Episode", format!("S{} • E{}", get("parent_media_index"), get("media_index"))));
    }
    facts.extend([
        fact("Progress", format!("{} / {}", timecode(&get("view_offset")), timecode(&get("duration")))),
        fact("State", format!("{} {}", state_icon(&get("state")), capitals(&get("state")))),
        Fact::Line,
        fact("Stream bitrate", bitrate(&get("stream_bitrate"))),
        fact("Stream type", stream_kind(&decision) + &speed),
    ]);
    if transcoding {
        let video = join(&[&upper("video_codec"), chip("transcode_hw_decoding"), &get("video_full_resolution"), &get("video_dynamic_range")]);
        let shown = join(&[&upper("stream_video_codec"), chip("transcode_hw_encoding"), &get("stream_video_full_resolution"), &get("stream_video_dynamic_range")]);
        let audio = join(&[&upper("audio_codec"), &get("audio_channel_layout")]);
        let sound = if stream["audio_decision"] == "transcode" {
            let heard = join(&[&upper("stream_audio_codec"), &get("stream_audio_channel_layout"), &format!("({})", get("stream_audio_decision"))]);
            format!("{audio} → {heard}")
        } else {
            format!("Direct Stream ({audio})")
        };
        facts.extend([
            fact("Container", format!("{} → {}", get("container"), get("stream_container"))),
            fact("Video", format!("{video} → {shown}")),
            fact("Audio", sound),
        ]);
    }
    let lock = if yes(&stream["secure"]) { "🔒" } else { "🔓" };
    facts.extend([
        Fact::Line,
        fact("Platform", capitals(&get("platform"))),
        fact("Product", capitals(&get("product"))),
        fact("Location", format!("{lock} {}: {}", upper("location"), get("ip_address_public"))),
    ]);
    facts
}

fn state_icon(state: &str) -> &'static str {
    match state {
        "playing" => "▶",
        "paused" => "⏸",
        "buffering" => "⏳",
        _ => "❔",
    }
}

fn plex_page(server: &str, key: &str) -> Option<String> {
    let plain = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (plain(server) && plain(key)).then(|| format!("https://app.plex.tv/desktop/#!/server/{server}/details?key=%2Flibrary%2Fmetadata%2F{key}"))
}

impl App for Tautulli {
    fn home(&self, _: &Value) -> Value {
        kit::listing("streams", json!({"live": true}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "artwork" {
            screen["picture"] = json!(self.artwork(ui::text(screen, "image")).await?);
            return Ok(());
        }
        let known = screen["plex"].is_string();
        let info = async { if known { Ok(Value::Null) } else { self.ask("get_server_info").await } };
        let (activity, info) = tokio::join!(self.ask("get_activity"), info);
        let mut activity = activity?;
        // Without it only the link to Plex is missing.
        if let Some(plex) = info.ok().filter(|_| !known) {
            screen["plex"] = json!(kit::id(&plex["pms_identifier"]));
        }
        screen["streams"] = match activity.get_mut("sessions") {
            Some(sessions) if sessions.is_array() => sessions.take(),
            _ => json!([]),
        };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "artwork" {
            let markdown = format!("![artwork]({})", ui::text(screen, "picture"));
            return Page::new(ui::text(screen, "title"), ui::node("Detail", json!({"markdown": markdown, "actionIds": [kit::refresh(view)]}), vec![]));
        }
        let words = |stream: &&Value| format!("{} {}", kit::id(&stream["user"]), kit::id(&stream["full_title"]));
        let (streams, hidden) = kit::window(screen, kit::array(&screen["streams"]).iter(), words);
        let mut rows = vec![];
        for (index, stream) in streams.iter().enumerate() {
            let get = |name: &str| kit::id(&stream[name]);
            let mut actions = vec![view.action("Open Tautulli", "open", self.address.trim())];
            if let Some(page) = plex_page(ui::text(screen, "plex"), &get("rating_key")) {
                actions.push(view.action("Open in Plex", "open", page));
            }
            if !get("thumb").is_empty() {
                actions.push(view.action("Show Artwork", "push", json!({"kind": "artwork", "image": get("thumb"), "title": get("full_title")})));
                kit::key(view, &["cmd", "shift"], "a");
            }
            if !get("full_title").is_empty() {
                actions.push(kit::copy(view, "Copy Title", &get("full_title"), "Title Copied"));
                kit::key(view, &["cmd", "shift"], "c");
            }
            if !get("ip_address_public").is_empty() {
                actions.push(kit::copy(view, "Copy IP Address", &get("ip_address_public"), "IP Address Copied"));
                kit::key(view, &["cmd"], "i");
            }
            actions.push(kit::refresh(view));
            let face = web::safe_link(&get("user_thumb")).map_or(json!("👤"), |url| json!({"source": url, "mask": "circle"}));
            let key = [get("session_key"), get("session_id")].into_iter().find(|id| !id.is_empty()).unwrap_or_else(|| index.to_string());
            let mut row = Row {
                id: &key,
                title: &get("user"),
                icon: face,
                accessories: vec![kit::note(stream_kind(&get("stream_video_decision")))],
                actions,
                ..Row::default()
            }
            .build();
            kit::aside(&mut row, "", facts(stream));
            rows.push(row);
        }
        let shown = !rows.is_empty();
        if !shown {
            let ids = [view.action("Open Tautulli", "open", self.address.trim()), kit::refresh(view)];
            rows.push(kit::nothing(screen, "Nobody Is Watching", "Tautulli sees no active streams on your Plex server.", &ids));
        }
        let mut root = kit::searchable(screen, "Search by viewer or title", hidden, rows);
        root["props"]["isShowingDetail"] = json!(shown);
        Page::new("Tautulli Streams", root)
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let get = |name: &str| ui::text(&payload["preferences"], name).to_owned();
    kit::serve(&Tautulli { address: get("tautulliUrl"), key: get("apiKey") }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_readable() {
        assert_eq!((timecode("5025000"), timecode("x"), timecode("999.7"), timecode("-5")), ("01:23:45".into(), "00:00:NA".into(), "00:00:00".into(), "00:00:NA".into()));
        assert_eq!((bitrate("20450"), bitrate(""), bitrate("NaN")), ("20.4 mbps".into(), "Unknown".into(), "Unknown".into()));
        assert_eq!((capitals("direct  play"), stream_kind("copy"), capitals("привет мир")), ("Direct  Play".into(), "Direct Stream".into(), "Привет Мир".into()));
    }

    #[test]
    fn plex_links_take_only_plain_ids() {
        assert!(plex_page("abc", "12").unwrap().ends_with("/server/abc/details?key=%2Flibrary%2Fmetadata%2F12"));
        assert_eq!((plex_page("", "12"), plex_page("a/b", "12"), plex_page("a", "../x")), (None, None, None));
    }
}
