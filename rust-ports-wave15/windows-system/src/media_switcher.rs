//! Media Switcher: every program that plays something, with its playback controls.
use crate::kit::{self, MAIN_KEY};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[cfg(feature = "fixture-network")]
#[path = "media_switcher/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "media_switcher/windows.rs"]
mod system;

const STORE: &str = "settings";

/// One program that offers media controls to Windows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// The app's id, and a number when one app has several sessions.
    pub id: String,
    pub app: String,
    pub app_name: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub can_next: bool,
    pub can_previous: bool,
    /// The cover as a `data:` address.
    pub art: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum Control {
    Play,
    Pause,
    Next,
    Previous,
}

impl Session {
    /// Some browsers keep a session after the video is closed. Nothing can be done with it.
    fn usable(&self) -> bool {
        !(self.title.trim().is_empty() && self.artist.trim().is_empty())
    }

    fn track(&self) -> String {
        [&self.title, &self.artist].map(|text| ui::clean_line(text, 300)).into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" — ")
    }
}

struct Settings {
    pinned: Vec<String>,
    detail: bool,
}

async fn settings(ctx: &ExtensionContext) -> Result<Settings, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    Ok(Settings {
        pinned: kit::list(&store["pinned"]).iter().filter_map(|id| Some(id.as_str()?.to_owned())).collect(),
        detail: store["detail"].as_bool().unwrap_or(true),
    })
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

/// Whether it is time to read again. The interval is a setting; 0 turns reading off.
fn due(payload: &Value, last: u64, now: u64) -> bool {
    let seconds = kit::number(&payload["preferences"]["refreshInterval"], 5.0, 0.0, 3600.0);
    // The app asks once a second and is never quite exact.
    seconds > 0.0 && now.saturating_sub(last) as f64 + 200.0 >= seconds * 1000.0
}

fn step(payload: &Value) -> i32 {
    kit::number(&payload["preferences"]["volumeStep"], 5.0, 1.0, 100.0).round() as i32
}

fn detail_panel(session: &Session) -> Value {
    let art = session.art.as_ref().map(|art| format!("![]({art})"));
    let mut rows = vec![];
    for (label, text) in [("Title", &session.title), ("Artist", &session.artist), ("Album", &session.album)] {
        let text = ui::clean_line(text, 300);
        if !text.is_empty() {
            rows.push((label, text));
        }
    }
    rows.push(("App", ui::clean_line(&session.app_name, 200)));
    rows.push(("Status", if session.playing { "Playing" } else { "Paused" }.into()));
    kit::panel("List.Item.Detail", art.as_deref(), &kit::rows(&rows))
}

/// What a row needs to know besides its own session.
struct Around<'a> {
    payload: &'a Value,
    settings: &'a Settings,
    /// Another session is playing, so switching makes sense.
    other_plays: bool,
}

fn row(view: &mut View, session: &Session, around: &Around) -> Value {
    let mut ids = vec![];
    if session.usable() {
        let control = |view: &mut View, title: &str, verb: &str| view.action(title, verb, session.id.as_str());
        if session.playing {
            ids.push(control(view, "Pause", "pause"));
        } else {
            if around.other_plays {
                ids.push(control(view, "Switch to This Session", "switch"));
            }
            ids.push(control(view, "Play", "play"));
        }
        let arrows = kit::preference(around.payload, "prevNextTrackShortcuts") == "arrowKeys";
        let keys = if arrows { ("arrowLeft", "arrowRight") } else { ("[", "]") };
        for (allowed, title, verb, key) in [
            (session.can_previous, "Previous Track", "previous", keys.0),
            (session.can_next, "Next Track", "next", keys.1),
        ] {
            if allowed {
                let id = control(view, title, verb);
                kit::shortcut(view, &id, &[MAIN_KEY], key);
                ids.push(id);
            }
        }
    }
    ids.push(view.action("Reveal Application", "reveal", session.app.as_str()));
    if session.usable() {
        let copy = view.action("Copy Track Info", "copy", session.track());
        kit::shortcut(view, &copy, &[MAIN_KEY, "shift"], "c");
        let words = format!("{} {} lyrics", session.title, session.artist);
        let link = format!("https://www.google.com/search?q={}", sdk::encode_component(&ui::clean_line(&words, 400)));
        ids.extend([copy, view.action("Search Web for Lyrics", "open", link)]);
    }
    let pinned = around.settings.pinned.contains(&session.app);
    let pin = view.action(if pinned { "Unpin" } else { "Pin" }, "pin", session.app.as_str());
    kit::shortcut(view, &pin, &[MAIN_KEY, "shift"], "p");
    ids.push(pin);
    for (title, verb, key) in [("Turn Volume Up", "louder", "arrowUp"), ("Turn Volume Down", "quieter", "arrowDown")] {
        let id = view.action(title, verb, Value::Null);
        kit::shortcut(view, &id, &[MAIN_KEY], key);
        ids.push(id);
    }
    let detail = if around.settings.detail { "Hide Detail" } else { "Show Detail" };
    ids.push(view.action(detail, "detail", Value::Null));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    kit::shortcut(view, &refresh, &[MAIN_KEY], "r");
    ids.push(refresh);

    let app = ui::clean_line(&session.app_name, 200);
    let title = match (session.usable(), ui::clean_line(&session.title, 300)) {
        (false, _) => "Playback Unavailable".to_owned(),
        (true, title) if title.is_empty() => app.clone(),
        (true, title) => title,
    };
    let subtitle = if around.settings.detail { String::new() } else { ui::clean_line(&session.artist, 300) };
    let accessory = if session.playing { format!("▶ {app}") } else { app };
    let mut item = ui::list_item(&session.id, &title, &subtitle, Some(&accessory), ids);
    item["props"]["icon"] = json!({"source": session.art.as_deref().unwrap_or("🎵")});
    if around.settings.detail {
        item["children"] = json!([detail_panel(session)]);
    }
    item
}

fn draw(state: &mut Value, payload: &Value, settings: &Settings, found: &Result<Vec<Session>, String>) -> Value {
    let mut view = View::default();
    let sessions = found.as_deref().unwrap_or_default();
    let children = if sessions.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let (title, words) = match found {
            Err(reason) => ("The media sessions could not be read", reason.as_str()),
            Ok(_) => ("Nothing is playing", "Start music or a video in any app and it appears here."),
        };
        vec![ui::empty("List.EmptyView", title, words, &[refresh])]
    } else {
        let group = kit::flag(payload, "groupPlayingSessions", false);
        let mut sections = [("Pinned", vec![]), ("Playing", vec![]), ("Sessions", vec![])];
        for session in sessions {
            let place = match () {
                () if settings.pinned.contains(&session.app) => 0,
                () if group && session.playing => 1,
                () => 2,
            };
            let other_plays = sessions.iter().any(|other| other.playing && other.id != session.id);
            sections[place].1.push(row(&mut view, session, &Around { payload, settings, other_plays }));
        }
        sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect()
    };
    let props = json!({
        "isShowingDetail": settings.detail && !sessions.is_empty(), "searchBarPlaceholder": "Search media sessions",
    });
    view.finish(state, "Media Sessions", ui::node("List", props, children))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, tick: bool) -> CoreResult {
    let found = kit::blocking(system::sessions).await;
    state["readAt"] = json!(now());
    // Covers are large and belong to their title, so the titles are enough to notice a change.
    let drawn = match &found {
        Ok(sessions) => json!(sessions
            .iter()
            .map(|s| json!([s.id, s.title, s.artist, s.album, s.playing, s.can_next, s.can_previous, s.art.is_some()]))
            .collect::<Vec<_>>()),
        Err(reason) => json!(reason),
    };
    if tick && state["drawn"] == drawn {
        return Ok(sdk::unchanged());
    }
    state["drawn"] = drawn;
    let settings = settings(ctx).await?;
    Ok(draw(state, payload, &settings, &found))
}

/// Pauses whatever plays elsewhere, then plays the chosen session.
fn switch(id: &str) -> Result<(), String> {
    for other in system::sessions()?.iter().filter(|s| s.playing && s.id != id) {
        system::control(&other.id, Control::Pause)?;
    }
    system::control(id, Control::Play)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({});
            return show(ctx, payload, state, false).await;
        }
        "extension:refresh-session" => {
            if !due(payload, state["readAt"].as_u64().unwrap_or(0), now()) {
                return Ok(sdk::unchanged());
            }
            return show(ctx, payload, state, true).await;
        }
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    let target = kit::word(&data);
    let control = match verb.as_str() {
        "play" => Some(Control::Play),
        "pause" => Some(Control::Pause),
        "next" => Some(Control::Next),
        "previous" => Some(Control::Previous),
        _ => None,
    };
    if control.is_some() || verb == "switch" {
        let outcome = kit::blocking(move || match control {
            Some(control) => system::control(&target, control),
            None => switch(&target),
        })
        .await;
        // The app needs a moment to report its new state.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let view = show(ctx, payload, state, false).await?;
        return Ok(match outcome {
            Ok(()) => view,
            Err(reason) => kit::with_notice(view, Err(reason)),
        });
    }
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, &target, "Copied the track").await,
        "open" => ui::open_url(ctx, &target).await,
        "louder" | "quieter" => {
            let change = if verb == "louder" { step(payload) } else { -step(payload) };
            let level = kit::blocking(move || system::change_volume(change)).await?;
            Ok(ui::hud(&format!("Volume {level}%")))
        }
        "reveal" => {
            kit::hide_window(ctx).await?;
            kit::blocking(move || system::reveal(&target)).await?;
            Ok(sdk::unchanged())
        }
        "pin" => {
            sdk::update_store(ctx, STORE, move |store| {
                let mut pinned = kit::list(&store["pinned"]).to_vec();
                let before = pinned.len();
                pinned.retain(|id| *id != target);
                if pinned.len() == before {
                    pinned.push(json!(target));
                }
                store["pinned"] = json!(pinned);
                Ok(())
            })
            .await?;
            show(ctx, payload, state, false).await
        }
        "detail" => {
            sdk::update_store(ctx, STORE, |store| {
                store["detail"] = json!(!store["detail"].as_bool().unwrap_or(true));
                Ok(())
            })
            .await?;
            show(ctx, payload, state, false).await
        }
        _ => show(ctx, payload, state, false).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_follows_the_setting() {
        let every = |seconds: &str| json!({"preferences": {"refreshInterval": seconds}});
        assert!(due(&every("5"), 10_000, 14_900));
        assert!(!due(&every("5"), 10_000, 13_000));
        assert!(!due(&every("0"), 0, u64::MAX / 2));
        assert!(due(&every("часто"), 0, 5_000), "not a number means the standard five seconds");
    }

    #[test]
    fn volume_steps_stay_in_range() {
        let with = |value: Value| json!({"preferences": {"volumeStep": value}});
        assert_eq!([step(&with(json!("10"))), step(&with(json!("0"))), step(&with(json!("500"))), step(&with(json!("x")))], [10, 1, 100, 5]);
    }

    #[test]
    fn a_track_reads_well_with_missing_parts() {
        let session = |title: &str, artist: &str| Session { title: title.into(), artist: artist.into(), ..Default::default() };
        assert_eq!(session("Песня 🙂", "Группа\n").track(), "Песня 🙂 — Группа");
        assert_eq!(session("Only", "").track(), "Only");
        assert!(!session(" ", "").usable());
    }
}
