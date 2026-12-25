//! The subscriber count of one YouTube channel in the menu bar, with a notice when it has grown.
use crate::{kit::{self, text}, tray::{self, Menu, Wish}};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const STORE: &str = "celebration";

pub struct Subscribers;

/// Why the count is not there. Wrong keys get the title the user can act on.
enum Trouble {
    Setup(String),
    Other(String),
}

/// A channel id has no characters that mean something in an address.
fn channel(preferences: &Value) -> Option<&str> {
    let id = text(preferences, "youtubeChannelId").trim();
    (!id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))).then_some(id)
}

/// The count in an answer. YouTube writes numbers as text.
fn count(answer: &Value) -> Result<u64, Trouble> {
    let Some(channel) = answer["items"].get(0) else {
        return Err(Trouble::Setup("YouTube does not know this channel ID".into()));
    };
    let statistics = &channel["statistics"];
    if statistics["hiddenSubscriberCount"] == true {
        return Err(Trouble::Other("This channel hides its subscriber count".into()));
    }
    let number = &statistics["subscriberCount"];
    number.as_str().and_then(|raw| raw.parse().ok()).or(number.as_u64()).ok_or(Trouble::Other("YouTube sent no subscriber count".into()))
}

/// Whether more than `threshold` people subscribed since the last celebration.
fn celebrates(count: u64, last: u64, threshold: u64) -> bool {
    threshold > 0 && count.checked_sub(last).is_some_and(|more| more > threshold)
}

async fn fetch(key: &str, id: &str) -> Result<u64, Trouble> {
    let url = format!("https://www.googleapis.com/youtube/v3/channels?part=statistics&id={id}");
    let reply = kit::read(|| web::Request::get(&url).header("X-Goog-Api-Key", key).limit(1024 * 1024)).await.map_err(Trouble::Other)?;
    let answer = reply.json().unwrap_or_default();
    let reason = text(&answer["error"]["errors"][0], "reason");
    match (reply.status, reason) {
        (403, "quotaExceeded" | "rateLimitExceeded" | "dailyLimitExceeded") => Err(Trouble::Other("The daily limit of this YouTube key is used up".into())),
        (400 | 401 | 403, _) => Err(Trouble::Setup("YouTube did not accept the API key".into())),
        _ => count(&kit::judge(&reply, "YouTube").map_err(|fault| Trouble::Other(fault.message))?),
    }
}

/// Tells the user once about new subscribers and remembers the count.
async fn celebrate(ctx: &ExtensionContext, id: &str, count: u64, preferences: &Value) -> Result<(), String> {
    let threshold = text(preferences, "celebrationThreshold").trim().parse::<u64>().unwrap_or(0);
    if threshold == 0 {
        return Ok(());
    }
    let name = id.to_owned();
    // The count is saved first, so a notice that fails is not repeated every minute.
    let due = kit::change(ctx, STORE, move |saved| {
        let due = celebrates(count, saved[&name].as_u64().unwrap_or(0), threshold);
        if due {
            kit::set(saved, &name, json!(count));
        }
        Ok(due)
    })
    .await?;
    if due {
        let body = format!("Your channel now has {} subscribers.", kit::thousands(count));
        ctx.host("host.notifications.show", json!({"id": "subscribers", "title": "🎉 New Subscribers", "body": body})).await?;
    }
    Ok(())
}

impl tray::Source for Subscribers {
    const KEY: &'static str = "index";
    const NAME: &'static str = "YouTube Subscriber Count";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(ctx: &ExtensionContext, wish: &Wish) -> Result<Option<Menu>, String> {
        let mut menu = Menu::named(Self::NAME);
        let key = text(&wish.access, "youtubeApiKey").trim();
        let id = channel(&wish.preferences);
        let result = match id {
            _ if key.is_empty() => Err(Trouble::Setup("Add your YouTube API key in the settings".into())),
            None => Err(Trouble::Setup("Add a valid YouTube channel ID in the settings".into())),
            Some(id) => fetch(key, id).await,
        };
        match (result, id) {
            (Ok(count), Some(id)) => {
                menu.title = if wish.preferences["localeFormat"] == false { count.to_string() } else { kit::thousands(count) };
                menu.label(&format!("{} subscribers", menu.title.clone()));
                menu.action("Open in YouTube Studio", json!({"open": format!("https://studio.youtube.com/channel/{id}")}));
                // The count is shown even when the notice does not work.
                if celebrate(ctx, id, count, &wish.preferences).await.is_err() {
                    menu.label("Tezbar could not show the notice about new subscribers");
                }
            }
            (Err(Trouble::Setup(why)), _) => {
                menu.title = "Check Credentials".into();
                menu.label(&why);
            }
            (Err(Trouble::Other(why)), _) => {
                menu.title = "No Count".into();
                menu.label(&why);
            }
            (Ok(_), None) => {}
        }
        Ok(Some(menu))
    }

    async fn clicked(_ctx: &ExtensionContext, _wish: &Wish, _data: &Value) -> Result<(), String> {
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let mut preferences = payload["preferences"].clone();
    // The key is kept apart from the rest, which goes into a readable file.
    let key = preferences.as_object_mut().and_then(|all| all.remove("youtubeApiKey")).unwrap_or_default();
    tray::enable::<Subscribers>(ctx, Wish { access: json!({"youtubeApiKey": key}), preferences }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_read_from_text() {
        let answer = |statistics: Value| json!({"items": [{"statistics": statistics}]});
        assert!(matches!(count(&answer(json!({"subscriberCount": "1234"}))), Ok(1234)));
        assert!(matches!(count(&answer(json!({"subscriberCount": 5}))), Ok(5)));
        assert!(matches!(count(&json!({"items": []})), Err(Trouble::Setup(_))));
        assert!(matches!(count(&json!([1])), Err(Trouble::Setup(_))));
        for bad in [json!({"subscriberCount": "-1"}), json!({"subscriberCount": "много"}), json!({"subscriberCount": "3", "hiddenSubscriberCount": true}), json!(null)] {
            assert!(matches!(count(&answer(bad)), Err(Trouble::Other(_))));
        }
    }

    #[test]
    fn a_celebration_needs_more_than_the_threshold() {
        assert!(celebrates(11, 0, 10) && !celebrates(10, 0, 10) && !celebrates(500, 0, 0));
        assert!(!celebrates(5, 100, 1), "people left");
    }

    #[test]
    fn a_channel_id_cannot_change_the_address() {
        let of = |id: &str| channel(&json!({"youtubeChannelId": id})).map(str::to_owned);
        assert_eq!(of(" UC_a-1 ").as_deref(), Some("UC_a-1"));
        for bad in ["", "a&key=b", "канал", "a/b", &"x".repeat(101)] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }
}
