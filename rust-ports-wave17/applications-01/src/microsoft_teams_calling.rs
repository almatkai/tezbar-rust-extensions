//! Microsoft Teams calling: the local interface that the desktop app offers to other programs.
//!
//! Teams listens on this computer only. It asks the user once whether the program may control
//! meetings and then hands out a token, which is kept encrypted.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    secrets,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::{
    sync::{mpsc, watch, Mutex},
    time::{timeout, Instant},
};
use tokio_tungstenite::tungstenite::Message;

const VAULT: &str = "pairing";
/// How long the user has to answer the question of Teams.
const QUESTION: Duration = Duration::from_secs(if cfg!(feature = "fixture-network") { 3 } else { 30 });
/// Teams may first repeat the old state, so a new one is waited for.
const CHANGE: Duration = Duration::from_millis(1500);
const REACTIONS: [(&str, &str, &str); 5] = [("like", "Like", "👍"), ("love", "Love", "❤️"), ("applause", "Applause", "👏"), ("laugh", "Laugh", "😆"), ("wow", "Surprised", "😮")];

struct Switch {
    action: &'static str,
    state: &'static str,
    permission: &'static str,
    title: &'static str,
    /// Words for the state when it is on and when it is off.
    on: &'static str,
    off: &'static str,
    icon: &'static str,
}

const SWITCHES: [Switch; 5] = [
    Switch { action: "toggle-mute", state: "isMuted", permission: "canToggleMute", title: "Microphone", on: "Muted", off: "On", icon: "🎙️" },
    Switch { action: "toggle-video", state: "isVideoOn", permission: "canToggleVideo", title: "Camera", on: "On", off: "Off", icon: "📷" },
    Switch { action: "toggle-background-blur", state: "isBackgroundBlurred", permission: "canToggleBlur", title: "Background Blur", on: "On", off: "Off", icon: "🌫️" },
    Switch { action: "toggle-hand", state: "isHandRaised", permission: "canToggleHand", title: "Hand", on: "Raised", off: "Lowered", icon: "✋" },
    Switch { action: "leave-call", state: "isInMeeting", permission: "canLeave", title: "Leave Call", on: "", off: "", icon: "📞" },
];

fn switch(action: &str) -> Option<&'static Switch> {
    SWITCHES.iter().find(|one| one.action == action)
}

/// What is known from the messages of Teams.
#[derive(Clone, Default, Debug, PartialEq)]
struct Seen {
    state: Value,
    permissions: Value,
    paired: bool,
    /// A fresh token that still has to be saved.
    token: String,
    /// Something went wrong that does not stop the work.
    note: String,
    refusal: String,
    answers: u64,
}

impl Seen {
    /// Takes one message in. Unknown messages change nothing.
    fn hear(&mut self, raw: &str) {
        let Ok(message) = serde_json::from_str::<Value>(raw) else { return };
        if let Some(token) = message["tokenRefresh"].as_str().filter(|token| !token.is_empty() && token.len() < 1000) {
            (self.token, self.paired) = (token.to_owned(), true);
        }
        let update = &message["meetingUpdate"];
        if update["meetingState"].is_object() {
            self.state = update["meetingState"].clone();
        } else if update.is_object() && self.state.is_null() {
            self.state = json!({});
        }
        if update["meetingPermissions"].is_object() {
            self.permissions = update["meetingPermissions"].clone();
            if self.permissions["canPair"] == true {
                self.paired = false;
            }
        }
        let error = ["errorMsg", "error"].iter().find_map(|key| message[*key].as_str());
        if let Some(error) = error {
            self.refusal = ui::clean_line(error, 300);
            self.answers += 1;
        } else if message["response"].is_string() {
            self.answers += 1;
        }
    }

    fn allows(&self, permission: &str) -> bool {
        // Before the user has allowed the program, Teams reports nothing as possible.
        !self.paired || self.permissions[permission] != false
    }
}

#[derive(Clone)]
struct Hub {
    send: mpsc::UnboundedSender<String>,
    seen: watch::Receiver<Seen>,
}

static HUB: Mutex<Option<Hub>> = Mutex::const_new(None);

#[cfg(not(feature = "fixture-network"))]
fn port() -> Result<u16, Fault> {
    Ok(8124)
}

/// Test builds never talk to a real meeting.
#[cfg(feature = "fixture-network")]
fn port() -> Result<u16, Fault> {
    std::env::var("TEZBAR_W17_TEAMS_PORT").ok().and_then(|port| port.parse().ok()).ok_or_else(unreachable)
}

fn unreachable() -> Fault {
    Fault::titled(
        "Teams Did Not Answer",
        "Start the Microsoft Teams desktop app. In its settings open Privacy, then “Manage API” under “Third-party app API”, and turn the API on.",
    )
}

/// The connection of this session. It lives until the session ends or Teams closes it.
async fn join(ctx: &ExtensionContext) -> Result<Hub, Fault> {
    let mut hub = HUB.lock().await;
    if let Some(known) = hub.as_ref().filter(|known| !known.send.is_closed()) {
        return Ok(known.clone());
    }
    let port = port()?;
    let mut first = Seen::default();
    // Without the saved token Teams only asks the user again.
    let token = match secrets::load(ctx, VAULT).await {
        Ok(saved) => text(&saved, "token").to_owned(),
        Err(error) => {
            first.note = error;
            String::new()
        }
    };
    first.paired = !token.is_empty();
    let query = [
        ("protocol-version", "2.0.0"), ("manufacturer", "Tezbar"), ("device", "Tezbar"), ("app", "Tezbar"), ("app-version", env!("CARGO_PKG_VERSION")), ("token", &token),
    ];
    let url = kit::address(&format!("ws://127.0.0.1:{port}/"), &query);
    let (socket, _) = timeout(Duration::from_secs(4), tokio_tungstenite::connect_async(url)).await.map_err(|_| unreachable())?.map_err(|_| unreachable())?;
    let (send, mut orders) = mpsc::unbounded_channel::<String>();
    let (tell, mut seen) = watch::channel(first);
    let own = ctx.clone();
    ctx.spawn(async move {
        let (mut out, mut incoming) = socket.split();
        loop {
            tokio::select! {
                order = orders.recv() => {
                    let Some(order) = order else { break };
                    if out.send(Message::text(order)).await.is_err() { break }
                }
                message = incoming.next() => {
                    let Some(Ok(message)) = message else { break };
                    let Message::Text(raw) = message else { continue };
                    tell.send_modify(|seen| seen.hear(raw.as_str()));
                    let token = tell.borrow().token.clone();
                    if !token.is_empty() {
                        let saved = secrets::update(&own, VAULT, move |vault| { *vault = json!({"token": token}); Ok(()) }).await;
                        tell.send_modify(|seen| {
                            seen.token.clear();
                            seen.note = saved.err().map(|error| format!("Teams will ask again next time: {error}")).unwrap_or_default();
                        });
                    }
                }
            }
        }
    })?;
    // Teams reports the state right after the start.
    let _ = timeout(Duration::from_secs(3), seen.wait_for(|seen| !seen.state.is_null())).await;
    let made = Hub { send, seen };
    if made.send.is_closed() {
        return Err(unreachable());
    }
    *hub = Some(made.clone());
    Ok(made)
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// The new state shows the change.
    Changed(Value),
    /// Teams took the order and reported no change.
    Sent,
    /// The user has allowed the program, and Teams reported no change.
    Paired,
    /// The question of Teams is still open.
    Asked,
}

/// Sends one order once and waits for what follows. `question` is the time for the user's answer.
async fn order(hub: &mut Hub, action: &str, parameters: Value, question: Duration) -> Result<Outcome, Fault> {
    let before = hub.seen.borrow_and_update().clone();
    if before.state["isInMeeting"] != true {
        return Err(Fault::titled("Not in a Meeting", "Join a meeting in Microsoft Teams first."));
    }
    let known = switch(action);
    let permission = known.map_or("canReact", |one| one.permission);
    if !before.allows(permission) {
        return Err(Fault::titled("Not Possible Now", "Teams does not allow this in the current meeting."));
    }
    let request = json!({"requestId": before.answers + 1, "action": action, "parameters": parameters});
    hub.send.send(request.to_string()).map_err(|_| unreachable())?;
    let mut end = Instant::now() + if before.paired { CHANGE } else { question };
    let mut paired = before.paired;
    while let Ok(result) = tokio::time::timeout_at(end, hub.seen.changed()).await {
        let now = hub.seen.borrow_and_update().clone();
        if known.is_some_and(|one| now.state[one.state] != before.state[one.state]) {
            return Ok(Outcome::Changed(now.state));
        }
        // The connection ended.
        result.map_err(|_| unreachable())?;
        if now.answers > before.answers && !now.refusal.is_empty() && now.refusal != before.refusal {
            return Err(Fault::titled("Teams Refused", now.refusal));
        }
        if now.paired && !paired {
            (paired, end) = (true, Instant::now() + CHANGE);
        }
        // Nothing in the state shows a reaction.
        if known.is_none() && paired && now.answers > before.answers {
            return Ok(Outcome::Sent);
        }
    }
    Ok(match (before.paired, paired) {
        (true, _) => Outcome::Sent,
        (_, true) => Outcome::Paired,
        _ => Outcome::Asked,
    })
}

fn told(action: &str, state: &Value) -> String {
    match switch(action) {
        Some(one) if one.action == "leave-call" => "You left the call".into(),
        Some(one) => format!("{}: {}", one.title, if state[one.state] == true { one.on } else { one.off }),
        None => "Reaction sent".into(),
    }
}

struct Meeting;

impl App for Meeting {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let hub = join(ctx).await?;
        let seen = hub.seen.borrow().clone();
        (screen["state"], screen["permissions"]) = (seen.state, seen.permissions);
        (screen["paired"], screen["note"]) = (json!(seen.paired), json!(seen.note));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let state = &screen["state"];
        let refresh = kit::refresh(view);
        let mut children = vec![];
        if state["isInMeeting"] == true {
            let seen = Seen { permissions: screen["permissions"].clone(), paired: screen["paired"] == true, ..Seen::default() };
            let mut hints = vec![];
            if !seen.paired {
                hints.push(Row { id: "pair", title: "Teams will ask whether Tezbar may control meetings", subtitle: "Choose any control, then allow it in Teams", icon: kit::icon("warning", "orange"), actions: vec![refresh.clone()], ..Row::default() }.build());
            }
            if !text(screen, "note").is_empty() {
                hints.push(Row { id: "note", title: text(screen, "note"), icon: kit::icon("warning", "orange"), actions: vec![refresh.clone()], ..Row::default() }.build());
            }
            children.extend(hints);
            let mut controls = vec![];
            for one in &SWITCHES {
                let possible = seen.allows(one.permission);
                let on = state[one.state] == true;
                let title = match one.action {
                    "toggle-mute" => if on { "Unmute" } else { "Mute" },
                    "toggle-hand" => if on { "Lower Hand" } else { "Raise Hand" },
                    "leave-call" => "Leave Call",
                    _ => if on { "Turn Off" } else { "Turn On" },
                };
                let data = json!({"action": one.action, "parameters": {}});
                let mut actions = vec![];
                if possible {
                    actions.push(if one.action == "leave-call" { kit::danger(view, title, "order", data) } else { view.action(title, "order", data) });
                }
                actions.push(refresh.clone());
                let live = on != (one.action == "toggle-mute");
                let label = if possible { kit::tag(if on { one.on } else { one.off }, if live { "green" } else { "secondary" }) } else { kit::tag("Not Possible Now", "secondary") };
                controls.push(Row { id: one.action, title: one.title, icon: json!(one.icon), accessories: vec![label], actions, ..Row::default() }.build());
            }
            let title = if state["isRecordingOn"] == true { "Meeting · Being Recorded" } else { "Meeting" };
            children.push(ui::section(title, controls));
            if seen.allows("canReact") {
                let rows = REACTIONS
                    .iter()
                    .map(|(kind, title, icon)| {
                        let actions = vec![view.action("Send Reaction", "order", json!({"action": "send-reaction", "parameters": {"type": kind}})), refresh.clone()];
                        Row { id: kind, title, icon: json!(icon), actions, ..Row::default() }.build()
                    })
                    .collect();
                children.push(ui::section("Reactions", rows));
            }
        } else {
            children.push(ui::empty("List.EmptyView", "You Are Not in a Meeting", "The controls appear here as soon as you join one in Microsoft Teams.", &[refresh]));
        }
        Page { poll: Some(1000), ..Page::new("Meeting", kit::list(children, json!({"searchBarPlaceholder": "Filter controls"}))) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "order" {
            return Ok(After::Redraw);
        }
        let mut hub = join(ctx).await?;
        let action = text(&data, "action");
        // The list stays usable while Teams asks: it learns the answer with the next refresh.
        let outcome = order(&mut hub, action, data["parameters"].clone(), Duration::from_millis(500)).await?;
        self.load(ctx, screen).await?;
        Ok(match outcome {
            Outcome::Changed(state) => After::Said(told(action, &state), String::new()),
            Outcome::Sent if switch(action).is_none() => After::Said(told(action, &Value::Null), String::new()),
            Outcome::Sent => After::Said("Sent to Teams".into(), "Teams has not reported a change yet.".into()),
            Outcome::Paired => After::Said("Teams Is Connected".into(), "Choose the control again if nothing changed.".into()),
            Outcome::Asked => After::Said("Look at Teams".into(), "Allow Tezbar there. Choose the control again if nothing changed.".into()),
        })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let action = match command {
        "toggleMute" => "toggle-mute",
        "toggleVideo" => "toggle-video",
        "leaveCall" => "leave-call",
        _ => return kit::serve(&Meeting, ctx, op, payload, state).await,
    };
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let mut hub = join(ctx).await?;
    let outcome = order(&mut hub, action, json!({}), QUESTION).await?;
    let note = hub.seen.borrow().note.clone();
    let said = match outcome {
        Outcome::Changed(state) => told(action, &state),
        Outcome::Sent => "Sent to Teams".into(),
        Outcome::Paired => "Teams is connected. Run the command again if nothing changed.".into(),
        Outcome::Asked => return Err("Teams was not allowed to be controlled. Run the command again and allow Tezbar in Teams.".into()),
    };
    Ok(sdk::no_view(&if note.is_empty() { said } else { format!("{said}. {note}") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_of_teams() {
        let mut seen = Seen::default();
        for noise in ["", "no json", "[]", "{\"tokenRefresh\": 5}", "{\"meetingUpdate\": null}", "{\"response\": null}"] {
            seen.hear(noise);
        }
        assert_eq!(seen, Seen::default());
        seen.hear(r#"{"meetingUpdate": {"meetingState": {"isMuted": true, "isInMeeting": true}, "meetingPermissions": {"canToggleMute": true, "canLeave": false}}}"#);
        assert!(seen.state["isMuted"] == true && seen.allows("canLeave"));
        seen.hear(r#"{"tokenRefresh": "abc"}"#);
        assert!(seen.paired && seen.token == "abc" && !seen.allows("canLeave") && seen.allows("canToggleMute"));
        seen.hear(r#"{"requestId": 1, "response": "Success"}"#);
        assert_eq!((seen.answers, seen.refusal.as_str()), (1, ""));
        seen.hear(r#"{"requestId": 2, "errorMsg": "no active call"}"#);
        assert_eq!((seen.answers, seen.refusal.as_str()), (2, "no active call"));
        seen.hear(r#"{"meetingUpdate": {"meetingPermissions": {"canPair": true}}}"#);
        assert!(!seen.paired);
    }

    fn hub(first: Seen) -> (Hub, watch::Sender<Seen>, mpsc::UnboundedReceiver<String>) {
        let ((send, orders), (tell, seen)) = (mpsc::unbounded_channel(), watch::channel(first));
        (Hub { send, seen }, tell, orders)
    }

    #[tokio::test]
    async fn an_order_is_sent_once_and_waits_for_the_change() {
        let first = Seen { state: json!({"isInMeeting": true, "isMuted": false}), paired: true, ..Seen::default() };
        let (mut one, tell, mut orders) = hub(first.clone());
        let work = tokio::spawn(async move { order(&mut one, "toggle-mute", json!({}), QUESTION).await });
        let sent: Value = serde_json::from_str(&orders.recv().await.unwrap()).unwrap();
        assert_eq!(sent, json!({"requestId": 1, "action": "toggle-mute", "parameters": {}}));
        // The old state again, then the new one.
        tell.send_modify(|_| ());
        tell.send_modify(|seen| seen.state["isMuted"] = json!(true));
        assert_eq!(work.await.unwrap(), Ok(Outcome::Changed(json!({"isInMeeting": true, "isMuted": true}))));
        assert!(orders.recv().await.is_none());

        let (mut one, _tell, mut orders) = hub(Seen { state: json!({"isInMeeting": false}), ..first });
        assert_eq!(order(&mut one, "toggle-mute", json!({}), QUESTION).await.unwrap_err().title, "Not in a Meeting");
        drop(one);
        assert!(orders.recv().await.is_none());
    }

    #[test]
    fn states_in_words() {
        assert_eq!(told("toggle-mute", &json!({"isMuted": true})), "Microphone: Muted");
        assert_eq!(told("toggle-video", &json!({"isVideoOn": false})), "Camera: Off");
        assert_eq!((told("leave-call", &json!({})), told("send-reaction", &json!({}))), ("You left the call".into(), "Reaction sent".into()));
    }
}
