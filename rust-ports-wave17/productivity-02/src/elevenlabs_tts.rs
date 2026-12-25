//! ElevenLabs TTS: reads the selected or copied text aloud.
use crate::{
    kit,
    player::Audio,
    speech::{self, Maker},
    task::Fault,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};

/// The one ElevenLabs recommends in place of Turbo v2.5: the same voices and languages, and faster.
const MODEL: &str = "eleven_flash_v2_5";
const RATE: u32 = 24_000;
const MAX_SPEECH: usize = 20 * 1024 * 1024;

struct Voice {
    key: String,
    id: String,
    stability: f64,
    similarity: f64,
    speed: f64,
}

/// A setting that is a number between two others.
fn setting(payload: &Value, name: &str, label: &str, usual: f64, limits: (f64, f64)) -> Result<f64, String> {
    let text = kit::preference(payload, name).replace(',', ".");
    if text.is_empty() {
        return Ok(usual);
    }
    let number = text.parse::<f64>().ok().filter(|n| (limits.0..=limits.1).contains(n));
    number.ok_or_else(|| format!("{label} in the extension settings has to be a number from {} to {}", limits.0, limits.1))
}

fn voice(payload: &Value) -> Result<Voice, String> {
    let id = kit::preference(payload, "voiceId");
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("Choose a voice in the extension settings".into());
    }
    Ok(Voice {
        key: kit::key(payload, "elevenLabsApiKey", "ElevenLabs API key")?,
        id,
        stability: setting(payload, "stability", "Stability", 0.5, (0.0, 1.0))?,
        similarity: setting(payload, "similarityBoost", "Similarity Boost", 0.75, (0.0, 1.0))?,
        speed: setting(payload, "playbackSpeed", "Playback Speed", 1.0, (0.25, 4.0))?,
    })
}

/// The part of the speed the service can do itself, and the rest.
fn split_speed(speed: f64) -> (f64, f64) {
    let own = speed.clamp(0.7, 1.2);
    (own, speed / own)
}

fn refused(reply: &Reply, key: &str) -> Fault {
    let body = reply.json().unwrap_or_default();
    let detail = &body["detail"];
    let status = if detail["status"].is_string() { ui::text(detail, "status") } else { ui::text(detail, "code") };
    let said = ui::clean_line(ui::text(detail, "message"), 300).replace(key, "[hidden]");
    match (reply.status, status) {
        (_, "quota_exceeded") => "Your ElevenLabs account has no characters left for this text.".into(),
        (_, "missing_permissions") => Fault::key("This ElevenLabs API key is not allowed to make speech. Allow \"Text to Speech\" for it or use another key."),
        (_, "voice_not_found") => "This voice is no longer available in your ElevenLabs account. Choose another one in the extension settings.".into(),
        (401, _) => Fault::key("ElevenLabs rejected the API key. Check it in the extension settings."),
        (429, _) => "ElevenLabs is busy or limiting your requests. Try again in a moment.".into(),
        (500..=599, _) => format!("ElevenLabs is having problems (HTTP {}). Try again later.", reply.status).into(),
        _ if !said.is_empty() => format!("ElevenLabs refused the request: {said}").into(),
        _ => format!("ElevenLabs refused the request (HTTP {}).", reply.status).into(),
    }
}

async fn speak(voice: &Voice, text: &str) -> Result<Audio, Fault> {
    let (own, rest) = split_speed(voice.speed);
    let body = json!({
        "text": text,
        "model_id": MODEL,
        "voice_settings": {"stability": voice.stability, "similarity_boost": voice.similarity, "speed": own},
    });
    let url = format!("https://api.elevenlabs.io/v1/text-to-speech/{}?output_format=pcm_{RATE}", voice.id);
    let reply = Request::post(url, body).header("xi-api-key", voice.key.as_str()).timeout(90).limit(MAX_SPEECH).send().await?;
    if !reply.ok() {
        return Err(refused(&reply, &voice.key));
    }
    // Anything else than samples would only be noise.
    let audio = reply.header("content-type").is_some_and(|kind| kind.starts_with("audio/") || kind.starts_with("application/octet-stream"));
    let audio = audio.then_some(&reply.body).and_then(|body| Audio::raw(RATE, body)).ok_or("ElevenLabs sent no speech. Try again.")?;
    tokio::task::spawn_blocking(move || audio.paced(rest)).await.map_err(|_| "The speech could not be prepared".into())
}

fn speaker(voice: Voice) -> Maker {
    let voice = Arc::new(voice);
    Box::new(move |text| {
        let voice = voice.clone();
        Box::pin(async move { speak(&voice, &text).await })
    })
}

/// "12 words: The first of them…"
fn summary(text: &str) -> String {
    let line = ui::clean_line(text, 1000);
    let short: String = line.chars().take(40).collect();
    let more = if short.len() < line.len() { "…" } else { "" };
    format!("Reading {}: {}{more}", kit::plural(text.split_whitespace().count(), "word"), short.trim_end())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if speech::end().await {
        return Ok(sdk::no_view("Stopped reading"));
    }
    if command == "stop-speaking" {
        return Ok(sdk::no_view("Nothing is being read"));
    }
    let voice = voice(payload)?;
    let text = if command == "speak-copied" { kit::clipboard(ctx, kit::MAX_TEXT).await } else { kit::selection(ctx, kit::MAX_TEXT).await }?;
    speech::say(&text, &text, speaker(voice)).await.map_err(|fault| fault.text)?;
    Ok(sdk::no_view(&summary(&text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_have_limits() {
        let of = |text: &str| setting(&json!({"preferences": {"s": text}}), "s", "Stability", 0.5, (0.0, 1.0));
        assert_eq!((of(""), of(" 0,3 "), of("1")), (Ok(0.5), Ok(0.3), Ok(1.0)));
        for bad in ["-1", "1.1", "NaN", "inf", "много"] {
            assert!(of(bad).unwrap_err().contains("Stability"), "{bad}");
        }
        assert!(voice(&json!({"preferences": {"voiceId": "../x", "elevenLabsApiKey": "k"}})).is_err());
    }

    #[test]
    fn the_service_does_what_it_can_of_the_speed() {
        assert_eq!(split_speed(1.0), (1.0, 1.0));
        for speed in [0.5, 0.75, 1.25, 2.0] {
            let (own, rest) = split_speed(speed);
            assert!((0.7..=1.2).contains(&own) && (own * rest - speed).abs() < 1e-9);
        }
    }

    #[test]
    fn refusals_name_the_way_out() {
        let of = |status, body: Value| refused(&Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }, "k-1");
        assert!(of(401, json!({"detail": {"status": "quota_exceeded"}})).text.contains("no characters left"));
        assert!(of(401, json!({"detail": {"status": "invalid_api_key"}})).key);
        assert!(of(401, json!({"detail": {"status": "missing_permissions"}})).text.contains("Text to Speech"));
        assert_eq!(of(400, json!({"detail": {"message": "Bad k-1"}})).text, "ElevenLabs refused the request: Bad [hidden]");
        assert!(of(502, json!("x")).text.contains("502") && of(429, json!({})).text.contains("moment"));
    }

    #[test]
    fn the_summary_is_short() {
        assert_eq!(summary("Привет"), "Reading 1 word: Привет");
        let long = summary(&"👋 слово\n".repeat(50));
        assert!(long.starts_with("Reading 100 words: ") && long.ends_with('…') && long.chars().count() < 62, "{long}");
    }
}
