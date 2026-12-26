//! Bark: sends a notification to the user's iPhone through the push service of the Bark app.
//!
//! The documented POST interface is used, so the device key is in the body and in no address.
use crate::kit::{self, field, form, text, After, App, Call, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const PUBLIC: &str = "https://api.day.app";
const STORE: &str = "last-choices";
/// Apple refuses notifications above 4 KB; the rest is for the fields around the text.
const LARGEST: usize = 3_600;
const DEFAULT_SOUND: &str = "silence.caf";
const SOUNDS: [&str; 29] = [
    "alarm", "anticipate", "bell", "birdsong", "calypso", "chime", "choo", "descent", "electronic", "fanfare", "glass",
    "gotosleep", "healthnotification", "horn", "ladder", "mailsent", "multiwayinvitation", "newmail", "newsflash", "noir",
    "paymentsuccess", "sherwoodforest", "silence", "spell", "suspense", "telegraph", "tiptoes", "typewriters", "update",
];

#[derive(Debug, PartialEq)]
struct Device {
    server: String,
    key: String,
}

/// The setting is the device key, or the address with it that the Bark app shows for copying.
fn device(preferences: &Value) -> Result<Device, Fault> {
    let hint = "Open the Bark app on your iPhone, copy the address it shows, and paste the address or the key in it into the extension settings.";
    let wrong = |title: &str, why: &str| Err(Fault::setup(title, format!("{why}{hint}")));
    let raw = text(preferences, "deviceToken").trim();
    if raw.is_empty() {
        return wrong("Device Key Missing", "");
    }
    let (server, key) = if raw.contains("://") {
        let url = web::safe_link(raw).and_then(|url| url::Url::parse(&url).ok()).filter(|url| url.scheme() == "https");
        let Some(url) = url else { return wrong("Device Key Not Valid", "The address has to start with https://. ") };
        let key = url.path_segments().and_then(|mut parts| parts.next()).unwrap_or_default().to_owned();
        (url.origin().ascii_serialization(), key)
    } else {
        (PUBLIC.to_owned(), raw.to_owned())
    };
    if key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return wrong("Device Key Needed", "The settings contain the device token. This needs the shorter device key. ");
    }
    if key.is_empty() || key.len() > 64 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return wrong("Device Key Not Valid", "This is not a device key. ");
    }
    Ok(Device { server, key })
}

#[derive(Default)]
struct Message<'a> {
    body: &'a str,
    title: &'a str,
    subtitle: &'a str,
    badge: i64,
    icon: &'a str,
    sound: &'a str,
}

impl Message<'_> {
    fn json(&self, key: &str) -> Value {
        let sound = if self.sound.is_empty() { DEFAULT_SOUND } else { self.sound };
        let mut json = json!({"device_key": key, "body": self.body, "badge": self.badge, "sound": sound});
        for (name, value) in [("title", self.title), ("subtitle", self.subtitle), ("icon", self.icon)] {
            if !value.is_empty() {
                json[name] = json!(value);
            }
        }
        json
    }

    fn size(&self) -> usize {
        [self.body, self.title, self.subtitle, self.icon].iter().map(|part| part.len()).sum()
    }
}

/// Sends once. A failed attempt is not repeated, because the message may have arrived all the same.
async fn send(device: &Device, message: &Message<'_>) -> Result<(), Fault> {
    if message.size() > LARGEST {
        return Err(Fault::titled("Message Too Long", "An iPhone notification can hold about 3,600 bytes of text. Shorten it."));
    }
    let reply = Request::post(format!("{}/push", device.server), message.json(&device.key)).limit(64 * 1024).send().await?;
    let answer = reply.json().unwrap_or_default();
    if reply.ok() && answer["code"] == 200 {
        return Ok(());
    }
    let said = ui::clean_line(&text(&answer, "message").replace(&device.key, "[hidden]"), 300);
    let lower = said.to_lowercase();
    if lower.contains("device token") || lower.contains("device key") {
        return Err(Fault::setup("Device Not Known", "Bark does not know this device key. Copy the address from the Bark app again and save it in the extension settings."));
    }
    if said.is_empty() || reply.status == 429 || reply.status >= 500 {
        kit::accepted(reply, "Bark")?;
        return Err(Fault::titled("Not Confirmed", "Bark did not confirm the message. Check your iPhone before you send it again."));
    }
    Err(Fault::titled("Not Sent", format!("Bark says: {said}")))
}

fn one_line(raw: &str) -> String {
    raw.replace("\r\n", " ").replace(['\n', '\r'], " ").trim().to_owned()
}

async fn hide(call: Call<'_>) {
    if call.preferences()["autoCloseWindow"] != false {
        // The message is out. A window that stays open is no reason to report a failure.
        let _ = call.ctx.host("host.window.visibility", json!({"visible": false})).await;
    }
}

struct Bark;

impl App for Bark {
    fn home(&self, _call: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        device(call.preferences())?;
        let store = sdk::read_store(call.ctx, STORE).await?;
        let mut message = String::new();
        if call.preferences()["autoGetMessage"] != false {
            // Too long or unreadable: the field stays empty and the user types.
            message = kit::selection_or_clipboard(call.ctx).await.map(|found| one_line(&found)).unwrap_or_default();
        }
        *screen = json!({"message": message, "icon": text(&store, "icon"), "sound": text(&store, "sound")});
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let send = view.submit("Send Message", "send", Value::Null);
        kit::shortcut(view, "cmd+s");
        let sound = text(screen, "sound");
        let sound = if SOUNDS.iter().any(|name| sound.strip_suffix(".caf") == Some(name)) { sound } else { DEFAULT_SOUND };
        let options: Vec<Value> = SOUNDS.iter().map(|name| json!([format!("{name}.caf"), name])).collect();
        let fields = vec![
            field("TextArea", "message", "Message", screen, screen["message"].clone(), json!({"placeholder": "What should the notification say?"})),
            field("TextField", "title", "Title", screen, json!(""), json!({})),
            field("TextField", "subTitle", "Subtitle", screen, json!(""), json!({})),
            field("TextField", "badge", "Badge", screen, json!(""), json!({"placeholder": "0", "info": "The number on the icon of the Bark app. 0 removes it."})),
            field("TextField", "icon", "Icon", screen, screen["icon"].clone(), json!({"placeholder": "https://example.com/icon.png", "info": "Address of a picture that iOS shows beside the message."})),
            field("Dropdown", "sound", "Sound", screen, json!(sound), json!({"options": options})),
        ];
        Page::new("Send Message with Details", form(fields, vec![send]))
    }

    async fn act(&self, call: Call<'_>, verb: &str, _data: Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "send" {
            return Ok(After::Redraw);
        }
        let (icon, sound) = (call.field("icon").trim(), call.field("sound"));
        let mut errors = vec![];
        if call.field("message").trim().is_empty() {
            errors.push(("message", "Enter a message".to_owned()));
        }
        let badge = call.field("badge").trim();
        let number = if badge.is_empty() { Some(0) } else { badge.parse().ok().filter(|n| (0..=99_999).contains(n)) };
        if number.is_none() {
            errors.push(("badge", "Enter a whole number, or leave this empty".to_owned()));
        }
        if !icon.is_empty() && web::safe_link(icon).is_none() {
            errors.push(("icon", "Enter a web address that starts with https://".to_owned()));
        }
        let all = ["message", "title", "subTitle", "badge", "icon", "sound"];
        if !errors.is_empty() {
            return Err(kit::invalid(call, screen, &all, &errors));
        }
        // What is typed stays in the form when sending fails.
        kit::keep(call, screen, &all);
        let message = Message {
            body: call.field("message").trim(),
            title: call.field("title").trim(),
            subtitle: call.field("subTitle").trim(),
            badge: number.unwrap_or_default(),
            icon,
            sound,
        };
        send(&device(call.preferences())?, &message).await?;
        *screen = json!({"icon": icon, "sound": sound});
        let choices = json!({"icon": icon, "sound": sound});
        let kept = kit::change(call.ctx, STORE, move |store| {
            *store = choices;
            Ok(())
        });
        let kept = kept.await;
        hide(call).await;
        Ok(match kept {
            Ok(()) => After::Said("Message sent".into()),
            Err(_) => After::Warned("The message was sent, but the icon and the sound could not be remembered".into()),
        })
    }
}

async fn quick(call: Call<'_>) -> CoreResult {
    let device = device(call.preferences())?;
    let given = &call.payload["argumentValues"];
    let typed = text(given, "message").trim();
    let mut message = typed.to_owned();
    if message.is_empty() && call.preferences()["autoGetMessage"] != false {
        message = one_line(&kit::selection_or_clipboard(call.ctx).await?);
    }
    if message.is_empty() {
        return Err("There is no message to send. Type one, or select or copy some text.".into());
    }
    // Text that was found rather than typed is shown before it leaves the computer.
    if typed.is_empty() && !kit::confirm(call.ctx, "Send this text to your iPhone?", &kit::clip(&message, 600), "Send").await? {
        return Ok(sdk::no_view("Not sent"));
    }
    let title = text(given, "title").trim();
    send(&device, &Message { body: &message, title, subtitle: text(given, "subTitle").trim(), ..Message::default() }).await?;
    hide(call).await;
    Ok(sdk::no_view("Message sent"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "send-message-to-bark" {
        return kit::serve(&Bark, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    quick(Call { ctx, payload }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_found_in_what_the_app_shows() {
        let of = |raw: &str| device(&json!({"deviceToken": raw}));
        let public = |key: &str| Ok(Device { server: PUBLIC.into(), key: key.into() });
        assert_eq!(of(" aBc123 "), public("aBc123"));
        assert_eq!(of("https://api.day.app/aBc123/Some%20text"), public("aBc123"));
        assert_eq!(of("https://push.example:8443/aBc123/"), Ok(Device { server: "https://push.example:8443".into(), key: "aBc123".into() }));
        for bad in ["", "http://push.example/abc", "https://push.example/", "a b", "ключ", &"a1".repeat(32), &"z".repeat(65)] {
            let fault = of(bad).unwrap_err();
            assert!(fault.settings && fault.message.contains("Bark app"), "{bad}: {fault:?}");
        }
        assert!(of(&"a1".repeat(32)).unwrap_err().message.contains("shorter device key"));
    }

    #[test]
    fn only_what_was_given_is_sent() {
        let message = Message { body: "Чай 👋", ..Message::default() };
        assert_eq!(message.json("k"), json!({"device_key": "k", "body": "Чай 👋", "badge": 0, "sound": "silence.caf"}));
        let message = Message { title: "T", subtitle: "S", icon: "https://a.example/i.png", sound: "bell.caf", badge: 3, body: "B" };
        assert_eq!(message.json("k")["subtitle"], "S");
        assert_eq!(message.json("k")["sound"], "bell.caf");
        assert_eq!(one_line("  a\r\nb\nc "), "a b c");
    }
}
