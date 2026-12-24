//! LinkPilot: secrets as links that open once, and short links.
//!
//! A secret is encrypted here. The service gets the ciphertext, and the key exists only after the
//! `#` of the copied link, which browsers do not send. Format: https://uselinkpilot.com/developers
use crate::kit::{self, confirm, copy, text, After, App, Fault, View};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Method;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://khiydxamyihofmtmgvjz.supabase.co/functions/v1/api-v1";
const NO_KEY: &str = "Add your LinkPilot API key in the extension settings. It starts with lp_live_ and comes from uselinkpilot.com/app/api-keys.";
const TIMES: [(&str, &str); 4] = [("3600", "1 hour"), ("21600", "6 hours"), ("86400", "24 hours"), ("604800", "7 days")];

struct Pilot {
    key: Result<String, Fault>,
}

/// AES-256-GCM. Returns what is stored, `v1.<nonce>.<ciphertext and tag>`, for a fresh nonce.
fn encrypt(secret: &str, key: &[u8; 32], nonce: [u8; 12]) -> Result<String, Fault> {
    let cipher = UnboundKey::new(&AES_256_GCM, key).map_err(|_| "The secret could not be encrypted")?;
    let mut data = secret.as_bytes().to_vec();
    LessSafeKey::new(cipher)
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut data)
        .map_err(|_| "The secret could not be encrypted")?;
    Ok(format!("v1.{}.{}", URL_SAFE_NO_PAD.encode(nonce), URL_SAFE_NO_PAD.encode(data)))
}

/// The address to share: the address of the service with the key after the `#`.
fn share_link(address: &str, key: &[u8; 32]) -> Result<String, Fault> {
    let secure = web::safe_link(address).and_then(|link| Url::parse(&link).ok()).filter(|link| link.scheme() == "https");
    let mut link = secure.ok_or("LinkPilot did not return a link for the secret")?;
    link.set_fragment(Some(&format!("k={}", URL_SAFE_NO_PAD.encode(key))));
    Ok(link.into())
}

/// What to do about a refusal. The codes say more than the HTTP status.
fn refusal(reply: web::Reply, key: &str) -> Fault {
    let error = reply.json().unwrap_or_default()["error"].take();
    // The reason starts with the name of a field, which means nothing to a reader.
    let said = ui::clean_line(text(&error, "message"), 10_000).replace(key, "***");
    let said = said.split_once("` rejected:").map(|(_, reason)| reason.trim().to_owned()).unwrap_or(said);
    let said = ui::bounded(&said.replace('`', ""), 300);
    match text(&error, "code") {
        "unauthorized" => Fault::setup("LinkPilot rejected your API key. Check it in the extension settings. Keys start with lp_live_."),
        "plan_limit" | "pro_required" | "plan_required" => format!("Your LinkPilot plan does not allow this. {said}").trim().into(),
        "rate_limited" => match reply.header("retry-after").and_then(|wait| wait.parse::<u32>().ok()) {
            Some(wait) => format!("LinkPilot is limiting requests. Try again in {}.", kit::plural(wait as usize, "second")).into(),
            None => "LinkPilot is limiting requests. Try again in a moment.".into(),
        },
        "disabled" => "LinkPilot has switched its API off at the moment. Trying again will not help until it is back.".into(),
        "invalid_request" if !said.is_empty() => format!("LinkPilot refused this: {said}").into(),
        _ => kit::answer(reply, key).err().unwrap_or_else(|| "LinkPilot refused the request".into()),
    }
}

impl Pilot {
    async fn post(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let key = self.key.clone()?;
        let request = web::Request::new(Method::POST, format!("{API}{path}")).bearer(&key).body(web::Body::Json(body));
        let sent = request.timeout(20).send().await;
        let reply = sent.map_err(|error| format!("{error} The link may still have been created."))?;
        if reply.ok() { kit::answer(reply, &key) } else { Err(refusal(reply, &key)) }
    }

    async fn share(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        self.key.clone()?;
        let form = &payload["formValues"];
        let secret = text(form, "secret");
        if secret.trim().is_empty() {
            return Err("Enter the secret first".into());
        }
        let ttl = kit::typed(payload, "ttl");
        let (seconds, label) = TIMES.iter().find(|time| time.0 == ttl).ok_or("Choose when the link expires")?;
        let burn = form["burn"] != false;
        let views = if burn { "once" } else { "any number of times" };
        let question = format!("It is encrypted on this computer first. Anyone with the link can open it {views} within {label}.");
        if !confirm(ctx, "Create a link for this secret?", &question, "Create Link").await? {
            return Ok(After::Reply(sdk::unchanged()));
        }
        let (mut key, mut nonce) = ([0u8; 32], [0u8; 12]);
        getrandom::fill(&mut key).and_then(|()| getrandom::fill(&mut nonce)).map_err(|_| "The system did not provide random numbers for the key")?;
        let body = json!({
            "ciphertext": encrypt(secret, &key, nonce)?, "enc_version": 1,
            "ttl_seconds": seconds.parse::<u64>().unwrap_or(3600), "burn_after_read": burn,
        });
        let link = share_link(text(&self.post("/secrets", body).await?, "secret_url"), &key)?;
        let said = match ui::copy_text(ctx, &link, "").await {
            Ok(_) => "The secret link is on your clipboard",
            Err(_) => "The secret link was created, but it could not be copied. Use Copy Secret Link.",
        };
        Ok(After::Swap(json!({"kind": "secret-done", "link": link, "label": label, "burn": burn}), said.into()))
    }

    async fn shorten(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let address = kit::typed_url(kit::typed(payload, "url")).ok_or("Enter a full web address, such as https://example.com/page")?;
        let answer = self.post("/links", json!({"url": address})).await?;
        let link = web::safe_link(text(&answer, "short_url")).ok_or("LinkPilot did not return a short link")?;
        let said = match ui::copy_text(ctx, &link, "").await {
            Ok(_) => "Short link copied",
            Err(_) => "The short link was created, but it could not be copied",
        };
        Ok(After::Swap(json!({"kind": "link-done", "link": link, "url": address}), said.into()))
    }
}

impl App for Pilot {
    fn home(&self, command: &str) -> Value {
        json!({"kind": if command == "shorten-link" { "link" } else { "secret" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if matches!(text(screen, "kind"), "link" | "secret") {
            self.key.clone()?;
        }
        if screen["kind"] == "link" {
            screen["url"] = json!(kit::read_text(ctx, false).await.ok().and_then(|copied| kit::web_url(&copied)));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let link = text(screen, "link");
        match text(screen, "kind") {
            "link" => {
                let address = text(screen, "url");
                let source = if address.is_empty() { "Your clipboard holds no web address. Type or paste one." } else { "Taken from your clipboard. You can change it." };
                let actions = vec![view.submit("Shorten Link", "shorten", Value::Null)];
                let fields = vec![
                    kit::field("TextField", "url", "Address", json!({"placeholder": "https://example.com/a/long/address", "required": true, "value": address})),
                    kit::describe("Source", source),
                ];
                ("Shorten Link".into(), kit::form("Shorten Link", fields, actions))
            }
            "link-done" => {
                let actions = vec![copy(view, "Copy Short Link", link, "Short link copied"), view.action("Shorten Another Address", "again", "link")];
                let markdown = format!("# Short link ready\n\n{}\n\nIt leads to {}", ui::escape_markdown(link), ui::escape_markdown(text(screen, "url")));
                ("Shorten Link".into(), kit::page(&markdown, actions))
            }
            "secret-done" => {
                // The link holds the key, so it is copied but never shown.
                let actions = vec![copy(view, "Copy Secret Link", link, "Secret link copied"), view.action("Create Another Secret Link", "again", "secret")];
                let opens = if screen["burn"] == true { "It opens once, so do not try it yourself." } else { "It can be opened more than once." };
                let label = text(screen, "label");
                let markdown = format!("# Secret link ready\n\nThe link is on your clipboard and works for {label}. {opens}\n\nSend all of it. The part after the # is the key, and LinkPilot does not have it.");
                ("Create Secret Link".into(), kit::page(&markdown, actions))
            }
            _ => {
                let actions = vec![view.submit("Create Secret Link", "share", Value::Null)];
                let times: Vec<Value> = TIMES.iter().map(|time| json!([time.0, time.1])).collect();
                let fields = vec![
                    kit::field("TextArea", "secret", "Secret", json!({"placeholder": "A password, key, token or note", "required": true})),
                    kit::field("Dropdown", "ttl", "Expires", json!({"defaultValue": "3600", "options": times})),
                    kit::field("Checkbox", "burn", "Views", json!({"label": "Destroy after the first view", "defaultValue": true})),
                    kit::describe("Before you send it", "Send the whole link. The part after the # is the key. Without it nobody can read the secret, not even LinkPilot."),
                ];
                ("Create Secret Link".into(), kit::form("Create Secret Link", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "share" => self.share(ctx, payload).await,
            "shorten" => self.shorten(ctx, payload).await,
            "again" => Ok(After::Swap(json!({"kind": data}), String::new())),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = kit::key(payload, "apiKey", NO_KEY).and_then(|key| if key.starts_with("lp_live_") { Ok(key) } else { Err(Fault::setup(NO_KEY)) });
    kit::serve(&Pilot { key }, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected text was made with Node's crypto module, not with this code.
    #[test]
    fn the_ciphertext_is_what_other_programs_expect() {
        let stored = encrypt("пароль 🙂", &[7; 32], [9; 12]).unwrap();
        assert_eq!(stored, "v1.CQkJCQkJCQkJCQkJ.9zpUJG9wEd9w2Rq0xho8RlYyE0Op6PkpDUTtfKFuDEfH");
    }

    #[test]
    fn the_key_replaces_any_other_fragment() {
        let expected = "https://shrd.link/s/abc#k=BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc";
        assert_eq!(share_link("https://shrd.link/s/abc", &[7; 32]).as_deref(), Ok(expected));
        assert_eq!(share_link("https://shrd.link/s/abc#old", &[7; 32]).as_deref(), Ok(expected));
        for bad in ["", "http://shrd.link/s/abc", "javascript:1"] {
            assert!(share_link(bad, &[7; 32]).is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_say_what_to_do() {
        let with = |status: u16, code: &str, message: &str| {
            let body = json!({"error": {"code": code, "message": message}}).to_string().into_bytes();
            refusal(web::Reply { status, headers: Default::default(), body }, "lp_live_1")
        };
        assert!(with(401, "unauthorized", "x").settings);
        assert_eq!(with(400, "invalid_request", "`url` rejected: `localhost` is private").message, "LinkPilot refused this: localhost is private");
        assert_eq!(with(400, "invalid_request", "lp_live_1 is odd").message, "LinkPilot refused this: *** is odd");
        assert!(with(402, "plan_limit", "50 links a month").message.ends_with("50 links a month"));
        assert!(with(429, "rate_limited", "").message.contains("in a moment") && with(503, "disabled", "").message.contains("off"));
        assert!(with(500, "internal_error", "").message.contains("HTTP 500"));
    }
}
