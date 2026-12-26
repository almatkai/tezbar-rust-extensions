//! Yopass: a message that is encrypted here with a random password and opened by a link.
//!
//! The message is OpenPGP with a password: AES-256 with integrity protection and a key made from
//! the password with SHA-256, iterated and salted. That is what the original's library wrote, and
//! the web pages of all Yopass servers since version 13 open it.
use crate::{
    kit::{self, field, form, text, After, App, Call, Fault, Page, View},
    share,
};
use pgp::{
    composed::{ArmorOptions, MessageBuilder},
    crypto::{hash::HashAlgorithm, sym::SymmetricKeyAlgorithm},
    types::{Password, StringToKey},
};
use rand::rngs::OsRng;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Where the project runs its public service today; the addresses the original used are gone.
const WEB: &str = "https://share.yopass.se";
const API: &str = "https://api2.yopass.se";
const OLD: [&str; 2] = ["https://yopass.se", "https://api.yopass.se"];
const STORE: &str = "yopass";
const TIMES: [(&str, u32, &str); 3] = [("3600", 3_600, "One Hour"), ("86400", 86_400, "One Day"), ("604800", 604_800, "One Week")];
const LETTERS: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/// The coded count of the key derivation: about 16 million bytes are hashed.
const HASHED: u8 = 224;

/// 24 letters and digits, each equally likely.
fn password() -> Result<String, String> {
    let mut out = String::new();
    while out.len() < 24 {
        let bytes = kit::random::<64>()?;
        let fair = bytes.iter().filter(|byte| **byte < 248).filter_map(|byte| LETTERS.get(usize::from(byte % 62)));
        out.extend(fair.take(24 - out.len()).map(|letter| char::from(*letter)));
    }
    Ok(out)
}

fn encrypt(message: String, password: &str) -> Result<String, String> {
    let wrong = |_| "The message could not be encrypted".to_owned();
    // Written as bytes, so that line ends stay as they were typed; the web page reads them as UTF-8.
    let mut builder = MessageBuilder::from_bytes("", message.into_bytes()).seipd_v1(OsRng, SymmetricKeyAlgorithm::AES256);
    let key = StringToKey::new_iterated(OsRng, HashAlgorithm::Sha256, HASHED);
    builder.encrypt_with_password(key, &Password::from(password)).map_err(wrong)?;
    builder.to_armored_string(OsRng, ArmorOptions::default()).map_err(wrong)
}

/// The web address for links and the address of the API.
fn servers(preferences: &Value) -> Result<(String, String), Fault> {
    let web = kit::server(preferences, "url", "Yopass URL", WEB)?;
    let api = kit::server(preferences, "apiUrl", "Yopass API URL", API)?;
    if [web.as_str(), api.as_str()] == OLD {
        return Ok((WEB.into(), API.into()));
    }
    Ok((web, api))
}

async fn send(web: &str, api: &str, message: String, expiration: u32, once: bool) -> Result<String, Fault> {
    let password = password()?;
    let key = password.clone();
    let sealed = kit::blocking(move || encrypt(message, &key)).await?;
    let body = json!({"expiration": expiration, "message": sealed, "one_time": once});
    let request = web::Request::post(format!("{api}/create/secret"), body).allow_http().limit(64 * 1024).timeout(30);
    let reply = request.send().await.map_err(|reason| share::unsent(reason.trim_end_matches('.')))?;
    if !reply.ok() {
        let said = reply.json().map(|answer| ui::clean_line(text(&answer, "message"), 200)).unwrap_or_default();
        if (400..500).contains(&reply.status) && !matches!(reply.status, 401 | 404 | 429) && !said.is_empty() {
            return Err(Fault::titled("Not Accepted", format!("{} said: {said}", share::host(api))));
        }
    }
    let id = share::id(&kit::judge(reply, &share::host(api))?, "message")?;
    Ok(format!("{web}/#/s/{id}/{password}"))
}

struct Message;

impl App for Message {
    fn home(&self, _: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        servers(call.preferences())?;
        screen["once"] = json!(sdk::read_store(call.ctx, STORE).await?["once"] == true);
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        if screen["at"] == "done" {
            return share::done_page(screen, view);
        }
        let submit = view.submit("Encrypt Message", "submit", Value::Null);
        let times: Vec<Value> = TIMES.iter().map(|(id, _, title)| json!([id, title])).collect();
        let server = servers(call.preferences()).map(|(_, api)| share::host(&api)).unwrap_or_default();
        let fields = vec![
            field("TextArea", "message", "Message", screen, json!(""), json!({"placeholder": "Only this computer sees it unencrypted"})),
            ui::node("Form.Separator", json!({}), vec![]),
            field("Dropdown", "expiration", "Delete After", screen, json!(TIMES[0].0), json!({"options": times})),
            field("Checkbox", "onetime", "One-Time Download", screen, screen["once"].clone(), json!({"label": "Delete it after it was opened once"})),
            kit::describe("Server", &server),
        ];
        Page::new("Encrypt Message", form(fields, vec![submit]))
    }

    async fn act(&self, call: Call<'_>, verb: &str, _: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "submit" => {}
            "copy-link" => return share::copy_again(call).await,
            "again" => {
                share::forget(call.session());
                *screen = json!({});
                return Ok(After::Reload);
            }
            _ => return Ok(After::Stay),
        }
        let message = call.field("message").to_owned();
        let once = call.payload["formValues"]["onetime"] == true;
        let (_, seconds, title) = TIMES.iter().find(|(id, ..)| *id == call.field("expiration")).unwrap_or(&TIMES[0]);
        if message.trim().is_empty() {
            return Err(kit::invalid(call, screen, &["expiration", "onetime"], &[("message", "Enter a message".into())]));
        }
        kit::change(call.ctx, STORE, move |store| {
            store["once"] = json!(once);
            Ok(())
        })
        .await?;
        let (web, api) = servers(call.preferences())?;
        let until = format!("It is deleted after {}{}.", title.to_lowercase(), if once { " or when it was opened once" } else { "" });
        if !share::asked(call, &api, "The message", &until).await? {
            return Ok(After::Stay);
        }
        let link = send(&web, &api, message, *seconds, once).await?;
        share::done(call, screen, link, &until).await
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        share::forget(text(payload, "sessionId"));
        return Ok(sdk::unchanged());
    }
    kit::serve(&Message, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use pgp::composed::Message as Opened;

    fn open(armored: &str, password: &str) -> Option<String> {
        let (message, _) = Opened::from_string(armored).ok()?;
        message.decrypt_with_password(&Password::from(password)).ok()?.as_data_string().ok()
    }

    #[test]
    fn a_message_opens_with_its_password_only() {
        let text = "Пароль: \"тест\" 🙂\nвторая строка";
        let armored = encrypt(text.into(), "aB3").unwrap();
        assert!(armored.starts_with("-----BEGIN PGP MESSAGE-----"));
        assert_eq!(open(&armored, "aB3").as_deref(), Some(text));
        assert_eq!(open(&armored, "aB4"), None);
    }

    /// The packets that openpgp.js wrote for the original: a version 4 key packet for AES-256 with
    /// an iterated and salted SHA-256, then a protected data packet of version 1.
    #[test]
    fn the_packets_are_those_of_the_original() {
        use base64::Engine;
        let armored = encrypt("x".into(), "p").unwrap();
        let body: String = armored.lines().skip_while(|line| !line.is_empty()).filter(|line| !line.starts_with(['-', '='])).collect();
        let raw = base64::engine::general_purpose::STANDARD.decode(body).unwrap();
        assert_eq!((raw[0] & 0xc0, raw[0] & 0x3f), (0xc0, 3), "{raw:?}");
        let key = &raw[2..2 + usize::from(raw[1])];
        assert_eq!((&key[..4], key[12]), ([4, 9, 3, 8].as_slice(), HASHED));
        let data = &raw[2 + usize::from(raw[1])..];
        assert_eq!((data[0], data[2]), (0xc0 | 18, 1));
    }

    #[test]
    fn passwords_are_long_and_different() {
        let (a, b) = (password().unwrap(), password().unwrap());
        assert!(a.len() == 24 && a != b && a.bytes().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn the_former_public_service_is_replaced() {
        let new = Ok((WEB.to_owned(), API.to_owned()));
        assert_eq!(servers(&json!({})), new);
        assert_eq!(servers(&json!({"url": "https://yopass.se/", "apiUrl": "https://api.yopass.se"})), new);
        let own = json!({"url": "https://y.example", "apiUrl": "https://y.example/api/"});
        assert_eq!(servers(&own), Ok(("https://y.example".into(), "https://y.example/api".into())));
        assert!(servers(&json!({"url": "http://y.example"})).is_err());
    }
}
