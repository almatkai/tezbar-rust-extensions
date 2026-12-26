//! Safe Secret: puts a message on a server that deletes it after a while, and copies the link and
//! the PIN that open it.
use crate::kit::{self, describe, field, form, text, After, App, Call, Fact, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "The Safe Secret server";

fn server(call: Call) -> Result<String, Fault> {
    kit::server(call.preferences(), "serverUrl", "server address", "https://safesecret.info", false)
}

fn request(request: Request, server: &str) -> Request {
    // `server` allows plain http only on this computer.
    if server.starts_with("http://") { request.allow_http() } else { request }
}

/// Digits that nobody can guess.
fn pin(length: usize) -> Result<String, String> {
    let mut pin = String::new();
    while pin.len() < length {
        // 250 and above would make some digits more likely than others.
        let digits = kit::random::<32>()?.into_iter().filter(|byte| *byte < 250).map(|byte| char::from(b'0' + byte % 10));
        pin.extend(digits.take(length - pin.len()));
    }
    Ok(pin)
}

/// When something ends that starts now.
fn ends(seconds: u64) -> String {
    let millis = i64::try_from(seconds).ok().and_then(|seconds| seconds.checked_mul(1000)).and_then(|millis| millis.checked_add(kit::now()));
    millis.map(kit::local).unwrap_or_default()
}

struct SafeSecret;

impl App for SafeSecret {
    fn home(&self, _call: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if screen["link"].is_string() {
            return Ok(());
        }
        let server = server(call)?;
        let reply = kit::judge(kit::read(|| request(Request::get(format!("{server}/api/v1/params")).limit(64 * 1024), &server)).await?, SERVICE)?;
        let (longest, digits) = (reply["max_exp_sec"].as_u64(), reply["pin_size"].as_u64().and_then(|n| usize::try_from(n).ok()));
        let (Some(longest), Some(digits)) = (longest.filter(|n| *n > 0), digits.filter(|n| *n <= 64)) else { return Err(kit::unreadable(SERVICE)) };
        // An unreadable clipboard leaves the field empty.
        let message = kit::clipboard(call.ctx).await.unwrap_or_default();
        *screen = json!({"message": message, "longest": longest, "digits": digits, "open": reply["allow_no_pin"] == true, "pin": pin(digits)?});
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        if let Some(link) = screen["link"].as_str() {
            let pin = text(screen, "pin");
            let actions = vec![view.action("Copy Link and PIN", "copy", both(link, pin)), view.action("Copy Link", "copy", link)];
            let facts = vec![Fact::label("PIN", pin), Fact::label("Expires", text(screen, "ends"))];
            return Page::new("Secret Created", kit::detail(&format!("# Secret Created\n\n{}", ui::escape_markdown(link)), facts, actions));
        }
        let longest = screen["longest"].as_u64().unwrap_or_default();
        let usual = longest.min(3600);
        let hint = format!("At most {longest}. {usual} seconds from now is {}. The exact time is in the question before sending.", ends(usual));
        let fields = vec![
            field("TextArea", "message", "Message", screen, screen["message"].clone(), json!({})),
            field("TextField", "expiration", "Expiration (seconds)", screen, json!(usual.to_string()), json!({})),
            describe("Expires", &hint),
            field("PasswordField", "pin", "PIN", screen, screen["pin"].clone(), json!({"info": "Whoever opens the link has to enter it."})),
        ];
        let actions = vec![view.submit("Share Secret", "share", Value::Null)];
        Page::new("Share Secret", form(fields, actions))
    }

    async fn act(&self, call: Call<'_>, verb: &str, _data: Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "share" || screen["link"].is_string() {
            return Ok(After::Redraw);
        }
        let server = server(call)?;
        let (message, pin) = (call.field("message"), call.field("pin").trim());
        let (longest, digits) = (screen["longest"].as_u64().unwrap_or_default(), screen["digits"].as_u64().unwrap_or_default());
        let seconds = call.field("expiration").trim().parse::<u64>().ok().filter(|seconds| (1..=longest).contains(seconds));
        let mut errors = vec![];
        if message.trim().is_empty() {
            errors.push(("message", "Enter a message".to_owned()));
        } else if message.len() > kit::MAX_TEXT {
            errors.push(("message", "This message is too long".to_owned()));
        }
        if seconds.is_none() {
            errors.push(("expiration", format!("Enter a whole number from 1 to {longest}")));
        }
        if pin.chars().count() as u64 != digits && !(pin.is_empty() && screen["open"] == true) {
            errors.push(("pin", format!("This server needs a PIN with {digits} characters")));
        }
        let all = ["message", "expiration", "pin"];
        let seconds = match seconds {
            Some(seconds) if errors.is_empty() => seconds,
            _ => return Err(kit::invalid(call, screen, &all, &errors)),
        };
        kit::keep(call, screen, &all);
        let (host, ends) = (server.split("://").nth(1).unwrap_or_default(), ends(seconds));
        let question = format!("The message goes to {host}. Whoever has the link{} can read it, until {ends} at the latest.", if pin.is_empty() { "" } else { " and the PIN" });
        if !kit::confirm(call.ctx, "Share this secret?", &question, "Share").await? {
            return Ok(After::Stay);
        }
        let body = json!({"message": message, "exp": seconds, "pin": pin});
        let reply = kit::judge(request(Request::post(format!("{server}/api/v1/message"), body).limit(64 * 1024), &server).send().await?, SERVICE)?;
        let key = text(&reply, "key");
        if key.is_empty() || key.len() > 300 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b)) {
            return Err(kit::unreadable(SERVICE));
        }
        let link = format!("{server}/message/{key}");
        let copied = kit::copy(call.ctx, &both(&link, pin)).await;
        // The message is gone from here. The page with the link is shown only if the command stays open.
        *screen = json!({"link": link, "pin": pin, "ends": ends});
        Ok(match copied {
            Ok(()) => After::Left("Link and PIN copied".into()),
            Err(_) => After::Warned("The secret was created, but the link could not be copied".into()),
        })
    }
}

fn both(link: &str, pin: &str) -> String {
    if pin.is_empty() { link.to_owned() } else { format!("{link}\nPIN: {pin}") }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&SafeSecret, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_has_digits_only() {
        for length in [0, 1, 5, 64] {
            let pin = pin(length).unwrap();
            assert!(pin.len() == length && pin.bytes().all(|b| b.is_ascii_digit()), "{pin}");
        }
        assert_ne!(pin(32).unwrap(), pin(32).unwrap());
        assert_eq!(both("https://a.example/message/k", ""), "https://a.example/message/k");
        assert_eq!(ends(u64::MAX), "");
    }
}
