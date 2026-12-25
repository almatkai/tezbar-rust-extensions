//! Publishes one notification to an ntfy topic.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const SERVICE: &str = "The ntfy server";
/// ntfy turns longer messages into attachments.
const LONGEST: usize = 4096;

/// What is sent, and its name in the message for the user.
#[derive(Debug, PartialEq)]
struct Note {
    kind: &'static str,
    title: &'static str,
    message: String,
    tag: &'static str,
    link: Option<String>,
}

fn link(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return None;
    }
    if raw.contains("://") {
        return web::safe_link(raw);
    }
    web::safe_link(&format!("https://{raw}"))
}

/// A text that is a whole web address by itself.
fn address(raw: &str) -> Option<String> {
    link(raw).filter(|_| raw.contains("://"))
}

fn compose(message: &str, url: &str, selected: &str) -> Result<Note, Fault> {
    let linked = |url: String, message: &str| Note {
        kind: "link",
        title: "Your Link",
        message: if message.is_empty() { url.clone() } else { message.to_owned() },
        tag: "link",
        link: Some(url),
    };
    if !url.is_empty() {
        let url = link(url).ok_or_else(|| Fault::titled("Not a Web Address", "The URL has to be a web address such as example.com/page."))?;
        return Ok(linked(url, message));
    }
    if let Some(url) = address(message) {
        return Ok(linked(url, ""));
    }
    if !message.is_empty() {
        return Ok(Note { kind: "message", title: "Your Message", message: message.into(), tag: "speech_balloon", link: None });
    }
    if let Some(url) = address(selected) {
        return Ok(linked(url, ""));
    }
    if !selected.is_empty() {
        return Ok(Note { kind: "selected text", title: "Your Selected Text", message: selected.into(), tag: "clipboard", link: None });
    }
    Ok(Note { kind: "ping", title: "Your Ping", message: "Pong!".into(), tag: "ping_pong", link: None })
}

/// A topic is a name of up to 64 letters, digits, dashes and underscores.
fn topic(raw: &str) -> Result<&str, Fault> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Fault::setup("No Topic", "Give a topic, or set a default topic in the extension settings."));
    }
    let fine = raw.len() <= 64 && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    fine.then_some(raw).ok_or_else(|| Fault::titled("Not a Topic", "A topic has up to 64 letters, digits, dashes and underscores."))
}

fn server(raw: &str) -> Result<String, Fault> {
    let raw = raw.trim();
    let raw = if raw.is_empty() { "https://ntfy.sh" } else { raw };
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    web::safe_link(&full).ok_or_else(|| Fault::setup("Not a Server", "The default server has to be a web address such as https://ntfy.sh. Change it in the extension settings."))
}

async fn send(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let (given, own) = (&payload["argumentValues"], &payload["preferences"]);
    let chosen = Some(text(given, "topic").trim()).filter(|t| !t.is_empty()).unwrap_or(text(own, "defaultTopic"));
    let topic = topic(chosen)?;
    let server = server(text(own, "defaultServer"))?;
    let (message, url) = (text(given, "message").trim(), text(given, "url").trim());
    let mut selected = String::new();
    if message.is_empty() && url.is_empty() {
        // The app answers with an error when nothing is selected. Then this is a ping.
        let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
        selected = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().trim().to_owned();
    }
    let note = compose(message, url, &selected)?;
    if note.message.len() > LONGEST {
        return Err(Fault::titled("Too Long", format!("A notification holds {LONGEST} bytes of text. Nothing was sent.")));
    }
    let mut body = json!({"topic": topic, "title": note.title, "message": note.message, "tags": [note.tag]});
    if let Some(link) = &note.link {
        body["actions"] = json!([{"action": "view", "label": "Open Link", "url": link}]);
    }
    // Redirects are not followed, so the token stays with this server.
    let mut request = Request::post(server, body).allow_http();
    if own["cache"] != true && own["cache"] != "true" {
        request = request.header("Cache", "no");
    }
    let token = text(own, "access_token").trim();
    if !token.is_empty() {
        request = request.bearer(token);
    }
    let reply = kit::write(request).await.map_err(|fault| Fault { message: "The ntfy server did not answer. The notification may still have been sent; look at the topic before you send it again.".into(), ..fault })?;
    match reply.status {
        200..=299 => {}
        300..=399 => return Err(Fault::setup("Server Has Moved", "The ntfy server points to another address. Set that address as the default server.")),
        401 | 403 => return Err(Fault::setup("Not Allowed", "This topic needs an access token that may write to it. Check the token in the extension settings.")),
        413 => return Err(Fault::titled("Too Long", "The ntfy server refused the notification because it is too large.")),
        _ => return Err(kit::judge(reply, SERVICE).err().unwrap_or_else(|| "The notification was refused".into())),
    }
    // Another web page at that address also answers with 200.
    let taken = kit::judge(reply, SERVICE).is_ok_and(|answer| answer["event"] == "message" || !text(&answer, "id").is_empty());
    if !taken {
        return Err(Fault::setup("Not an ntfy Server", "Something answered at the default server, but not the way ntfy does. Check the address in the extension settings."));
    }
    Ok(format!("Sent {} to: {topic}", note.kind))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    match send(ctx, payload).await {
        Ok(said) => Ok(sdk::no_view(&said)),
        Err(fault) => Err(ui::clean_line(&String::from(fault), 400)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_follows_from_what_is_given() {
        let kind = |m, u, s| compose(m, u, s).map(|n| (n.kind, n.message, n.link)).unwrap();
        assert_eq!(kind("Hi", "example.com/a", "x"), ("link", "Hi".into(), Some("https://example.com/a".into())));
        assert_eq!(kind("", "http://10.0.0.2/", ""), ("link", "http://10.0.0.2/".into(), Some("http://10.0.0.2/".into())));
        assert_eq!(kind("https://a.example/x", "", ""), ("link", "https://a.example/x".into(), Some("https://a.example/x".into())));
        // A word is a message even though it could be a host name.
        assert_eq!(kind("Привет", "", "x"), ("message", "Привет".into(), None));
        assert_eq!(kind("", "", "see https://a.example"), ("selected text", "see https://a.example".into(), None));
        assert_eq!(kind("", "", "https://a.example/").0, "link");
        assert_eq!(kind("", "", ""), ("ping", "Pong!".into(), None));
        for bad in ["file:///etc/passwd", "a b", "javascript:alert(1)", "https://u:p@a.example"] {
            assert!(compose("", bad, "").is_err(), "{bad}");
        }
    }

    #[test]
    fn topics_and_servers_are_checked() {
        assert_eq!(topic(" my_topic-1 ").unwrap(), "my_topic-1");
        assert!(topic("").unwrap_err().settings);
        for bad in ["a/b", "a b", "тема", &"x".repeat(65)] {
            assert!(topic(bad).is_err(), "{bad}");
        }
        assert_eq!(server("").unwrap(), "https://ntfy.sh/");
        assert_eq!(server("http://nas.local:8080").unwrap(), "http://nas.local:8080/");
        assert!(server("ftp://x").is_err() && server("https://u:p@x.example").is_err());
    }
}
