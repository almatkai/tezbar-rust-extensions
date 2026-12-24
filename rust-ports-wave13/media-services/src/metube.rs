//! MeTube: hands a link to the user's own MeTube server, which downloads it with yt-dlp.
use crate::shared::{self, pref};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const QUALITIES: [(&str, &str); 5] =
    [("best", "Best"), ("1440", "1440p"), ("1080", "1080p"), ("720", "720p"), ("480", "480p")];
const FORMATS: [(&str, &str); 8] = [
    ("any", "Any"),
    ("mp4", "MP4"),
    ("m4a", "M4A"),
    ("mp3", "MP3"),
    ("opus", "OPUS"),
    ("wav", "WAV"),
    ("flac", "FLAC"),
    ("thumbnail", "Thumbnail"),
];

/// The server address from the settings. A path is kept: MeTube can sit behind a proxy.
fn server(payload: &Value) -> Result<Url, String> {
    let raw = pref(payload, "metubeUrl");
    let raw = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let mut url = Url::parse(&raw)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .ok_or("The MeTube address in the extension settings is not a web address")?;
    url.set_query(None);
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

fn choice(options: &[(&'static str, &str)], wanted: &str) -> &'static str {
    options.iter().find(|(value, _)| *value == wanted).unwrap_or(&options[0]).0
}

/// Sends one link. Success means MeTube accepted it, not that the download is complete.
async fn add(payload: &Value, link: &str, quality: &str, format: &str) -> Result<(), String> {
    let mut url = server(payload)?;
    let path = format!("{}/add", url.path().trim_end_matches('/'));
    url.set_path(&path);
    let body = json!({
        "url": link,
        "quality": choice(&QUALITIES, quality),
        "format": choice(&FORMATS, format),
    });
    // MeTube answers only after yt-dlp has looked at the page, which can take a while.
    let reply = web::Request::post(url, body).allow_http().timeout(60).send().await.map_err(|error| {
        if error.starts_with("Could not reach") {
            "Could not reach your MeTube server. Check that it is running, and its address in the extension settings.".into()
        } else {
            error
        }
    })?;
    let answer = reply.json().unwrap_or_default();
    let reason = shared::shorten(&ui::clean_line(ui::text(&answer, "msg"), 2_000), 300);
    match (reply.status, ui::text(&answer, "status")) {
        (200..=299, "ok") => Ok(()),
        (_, "error") if reason.is_empty() => Err("MeTube could not add this link".into()),
        (_, "error") => Err(format!("MeTube could not add this link: {reason}")),
        (300..=399, _) => Err("Your MeTube address redirects elsewhere. Enter the final address in the extension settings.".into()),
        (401 | 403, _) => Err("Your MeTube server asks for a sign-in. Check its address in the extension settings.".into()),
        (200..=299 | 404 | 405, _) => {
            Err("The server answered, but not like MeTube. Check its address in the extension settings.".into())
        }
        _ => Err(reply.success().err().unwrap_or_else(|| "MeTube could not add this link".into())),
    }
}

async fn from_clipboard(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let text = shared::clipboard_text(ctx).await?;
    if text.is_empty() {
        return Err("The clipboard has no text".into());
    }
    let link = web::safe_link(&text).ok_or("The clipboard does not contain a web address")?;
    add(payload, &link, pref(payload, "quality"), pref(payload, "format")).await?;
    Ok(sdk::no_view("Added to MeTube"))
}

fn field(id: &str, title: &str, value: &str, options: &[(&str, &str)]) -> Value {
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "value": value}), rows)
}

fn form(state: &mut Value, note: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let ids = [
        view.submit("Add to MeTube", "add", Value::Null),
        view.action("Open MeTube", "site", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let mut fields = vec![];
    if let Some(note) = note {
        fields.push(ui::node("Form.Description", json!({"text": note}), vec![]));
    }
    fields.push(ui::node(
        "Form.TextField",
        json!({"id": "url", "title": "Link", "placeholder": "https://", "required": true, "value": state["url"]}),
        vec![],
    ));
    fields.push(field("quality", "Quality", ui::text(state, "quality"), &QUALITIES));
    fields.push(field("format", "Format", ui::text(state, "format"), &FORMATS));
    let root = ui::node("Form", json!({"actionIds": ids}), fields);
    shared::finish(view, state, "Add to MeTube", root)
}

async fn invoke(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let route = ui::route(state, payload);
    match route.as_ref().map(|(verb, _)| verb.as_str()) {
        Some("add") => {}
        Some("site") => {
            // The browser does not take a password inside an address, and would show it.
            let mut url = server(payload)?;
            if url.set_username("").and(url.set_password(None)).is_err() {
                return Err("The MeTube address in the extension settings is not a web address".into());
            }
            return ui::open_url(ctx, url.as_str()).await;
        }
        Some("settings") => return shared::open_settings(ctx).await,
        _ => return Ok(form(state, None)),
    }
    let values = &payload["formValues"];
    let typed = ui::bounded(ui::text(values, "url").trim(), 4_096);
    state["url"] = typed.clone().into();
    state["quality"] = choice(&QUALITIES, ui::text(values, "quality")).into();
    state["format"] = choice(&FORMATS, ui::text(values, "format")).into();
    let Some(link) = web::safe_link(&typed) else {
        return Ok(form(state, Some("Enter a full web address, beginning with https:// or http://.")));
    };
    Ok(match add(payload, &link, ui::text(state, "quality"), ui::text(state, "format")).await {
        Ok(()) => {
            state["url"] = "".into();
            form(state, Some("Added to MeTube. You can add another link."))
        }
        Err(error) => form(state, Some(&error)),
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (command, op) {
        ("clipboard-to-metube", "extension:run-command") => shared::told(from_clipboard(ctx, payload).await),
        ("add-to-metube", "extension:run-command") => {
            *state = json!({
                "url": "",
                "quality": choice(&QUALITIES, pref(payload, "quality")),
                "format": choice(&FORMATS, pref(payload, "format")),
            });
            Ok(form(state, None))
        }
        ("add-to-metube", "extension:invoke-action") => shared::told(invoke(ctx, payload, state).await),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> Result<String, String> {
        server(&json!({"preferences": {"metubeUrl": raw}})).map(String::from)
    }

    #[test]
    fn server_addresses_are_tidied() {
        for (raw, expected) in [
            ("http://localhost:8081", "http://localhost:8081/"),
            (" http://localhost:8081/ ", "http://localhost:8081/"),
            ("https://home.example/tools/metube//", "https://home.example/tools/metube"),
            ("192.168.1.5:8081", "http://192.168.1.5:8081/"),
            ("http://nas/?x=1#y", "http://nas/"),
        ] {
            assert_eq!(at(raw).as_deref(), Ok(expected), "{raw}");
        }
        for bad in ["", "ftp://nas", "http://", "file:///c:/x", "javascript://a"] {
            assert!(at(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unknown_choices_fall_back_to_the_first() {
        assert_eq!(choice(&QUALITIES, "720"), "720");
        assert_eq!(choice(&QUALITIES, "8k"), "best");
        assert_eq!(choice(&FORMATS, ""), "any");
    }
}
