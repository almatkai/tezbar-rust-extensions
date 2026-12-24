//! Open in JSON Hero: uploads the copied JSON and opens the page that shows it.
use crate::kit::{self, confirm, text, Fault};
use reqwest::Method;
use serde::de::IgnoredAny;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const DEFAULT_SITE: &str = "https://jsonhero.io";

/// The address that takes the upload. A server on this computer may use plain http.
fn endpoint(domain: &str) -> Result<Url, Fault> {
    let domain = domain.trim();
    let local = ["localhost", "127.0.0.1"].iter().any(|host| domain.starts_with(host));
    let link = match domain {
        "" => Some(DEFAULT_SITE.to_owned()),
        _ if local => kit::web_url(&format!("http://{domain}")),
        _ => kit::typed_url(domain),
    };
    let mut url = link.and_then(|link| Url::parse(&link).ok()).ok_or("The JSON Hero domain in the extension settings is not a web address")?;
    url.set_path("/api/create.json");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// Checks the copied text. It is sent as it is, so big numbers and the order of keys survive.
fn checked(copied: &str) -> Result<&str, Fault> {
    let json = copied.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return Err("The clipboard has no text. Copy some JSON first.".into());
    }
    serde_json::from_str::<IgnoredAny>(json).map_err(|error| format!("The clipboard does not contain valid JSON: {error}"))?;
    if ["null", "false", "0", "\"\""].contains(&json) {
        return Err("JSON Hero does not accept an empty value. Copy an object or a list.".into());
    }
    Ok(json)
}

fn lifetime(seconds: u64) -> String {
    match seconds {
        0 => "It stays there until JSON Hero deletes it.".into(),
        s if s % 86_400 == 0 => format!("It is deleted after {}.", kit::plural((s / 86_400) as usize, "day")),
        s if s % 3600 == 0 => format!("It is deleted after {}.", kit::plural((s / 3600) as usize, "hour")),
        s => format!("It is deleted after {}.", kit::plural((s / 60) as usize, "minute")),
    }
}

async fn upload(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let (arguments, preferences) = (&payload["argumentValues"], &payload["preferences"]);
    let target = endpoint(text(preferences, "domain"))?;
    let copied = kit::read_text(ctx, false).await?;
    let json = checked(&copied)?;
    let chosen = [text(arguments, "ttl"), text(preferences, "ttl")].into_iter().find(|ttl| !ttl.trim().is_empty());
    // JSON Hero refuses less than a minute; 0 means forever.
    let seconds = chosen.unwrap_or("86400").trim().parse::<u64>().ok().filter(|ttl| *ttl == 0 || *ttl >= 60).ok_or("Choose how long to keep the file")?;
    let title = ui::clean_line(text(arguments, "title"), 200);
    let title = if title.is_empty() { "Untitled" } else { &title };
    let host = target.host_str().unwrap_or_default();
    let size = kit::plural(json.chars().count(), "character");
    let question = format!("{size} from your clipboard go to {host}. Anyone with the link can read them. {}", lifetime(seconds));
    if !confirm(ctx, "Upload this JSON?", &question, "Upload").await? {
        return Ok("Nothing was uploaded".into());
    }
    let ttl = if seconds == 0 { Value::Null } else { json!(seconds) };
    let body = format!("{{\"title\":{},\"content\":{json},\"ttl\":{ttl}}}", json!(title));
    let request = web::Request::new(Method::POST, target).body(web::Body::Bytes(body.into_bytes(), "application/json".into()));
    let answer = kit::write(request.allow_http().timeout(60), "").await?;
    let page = web::safe_link(text(&answer, "location")).ok_or("JSON Hero did not return the address of the page")?;
    ui::open_url(ctx, &page).await.map_err(|_| format!("Uploaded, but the browser could not be opened. The page is {page}"))?;
    Ok("Uploaded and opened in JSON Hero".into())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(sdk::no_view(&upload(ctx, payload).await?)),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_domain_becomes_an_endpoint() {
        let of = |domain: &str| endpoint(domain).map(String::from);
        assert_eq!(of("").unwrap(), "https://jsonhero.io/api/create.json");
        assert_eq!(of("http://localhost:8787").unwrap(), "http://localhost:8787/api/create.json");
        assert_eq!(of("localhost:8787").unwrap(), "http://localhost:8787/api/create.json");
        assert_eq!(of("json.example.com/x?y#z").unwrap(), "https://json.example.com/api/create.json");
        for bad in ["nonsense", "ftp://a.b", "https://u:p@a.b", "🙂"] {
            assert!(of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn json_is_checked_but_not_rewritten() {
        assert_eq!(checked("\u{feff} {\"b\":12345678901234567890123,\"a\":\"Привет\"}\n").unwrap(), "{\"b\":12345678901234567890123,\"a\":\"Привет\"}");
        for bad in ["", " \n", "{", "{\"a\":1} x", "hello", "null", "0", "false", "\"\""] {
            assert!(checked(bad).is_err(), "{bad}");
        }
        assert!(checked(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn lifetimes_are_readable() {
        assert!(lifetime(60).contains("1 minute.") && lifetime(3600).contains("1 hour.") && lifetime(604_800).contains("7 days."));
        assert!(lifetime(0).contains("stays"));
    }
}
