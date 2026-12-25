//! Control of OBS Studio through its own WebSocket server (protocol version 5).
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    tungstenite::{Error, Message},
    MaybeTlsStream, WebSocketStream,
};

const DEFAULT: &str = "ws://localhost:4455";
const ANSWER: Duration = Duration::from_secs(5);
/// OBS needs some seconds to start.
const STARTS: usize = 15;
const PAUSE: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 50 } else { 1000 });
const HELP: &str = "In OBS open Tools, then WebSocket Server Settings, and turn the server on. Its port and password belong into the extension settings.";

struct Output {
    /// The end of the command names.
    key: &'static str,
    title: &'static str,
    status: &'static str,
    /// The end of the requests that start and stop it.
    request: &'static str,
    /// What stopping means, for the question before it.
    loss: &'static str,
}

const OUTPUTS: [Output; 4] = [
    Output { key: "stream", title: "Stream", status: "GetStreamStatus", request: "Stream", loss: "Your viewers lose the live stream." },
    Output { key: "recording", title: "Recording", status: "GetRecordStatus", request: "Record", loss: "OBS ends the recording and saves the file." },
    Output { key: "virtual-cam", title: "Virtual camera", status: "GetVirtualCamStatus", request: "VirtualCam", loss: "Programs that use the virtual camera lose its picture." },
    Output { key: "replay-buffer", title: "Replay buffer", status: "GetReplayBufferStatus", request: "ReplayBuffer", loss: "What is in the buffer and not saved is lost." },
];

// ---------------------------------------------------------------- connection

struct Target<'a> {
    url: url::Url,
    password: &'a str,
}

impl<'a> Target<'a> {
    fn new(preferences: &'a Value) -> Result<Self, Fault> {
        let raw = text(preferences, "obs-url").trim();
        let raw = if raw.is_empty() { DEFAULT } else { raw };
        let full = if raw.contains("://") { raw.to_owned() } else { format!("ws://{raw}") };
        let url = url::Url::parse(&full).ok().filter(|url| url.scheme() == "ws" && url.host_str().is_some());
        let url = url.ok_or_else(|| Fault::setup("Check the OBS Address", format!("The address in the extension settings must look like {DEFAULT}."), None))?;
        Ok(Self { url, password: text(preferences, "obs-password") })
    }

    fn local(&self) -> bool {
        matches!(self.url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    }

    /// Test builds talk only to the server of the test.
    fn allowed(&self) -> bool {
        !cfg!(feature = "fixture-network") || std::env::var("TEZBAR_W17_OBS_PORT").ok().and_then(|port| port.parse().ok()) == self.url.port()
    }
}

enum Trouble {
    /// Nothing listens at the address.
    Away,
    Fault(Fault),
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        Self::Fault(fault)
    }
}

struct Obs {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    asked: u64,
}

fn silent() -> Fault {
    Fault::titled("OBS Did Not Answer", "The connection to OBS broke off. Look at OBS before trying again.")
}

fn refused() -> Fault {
    Fault::setup("Password Not Accepted", format!("OBS did not accept the password. {HELP}"), None)
}

/// The answer to the challenge of the server.
fn proof(password: &str, salt: &str, challenge: &str) -> String {
    let secret = STANDARD.encode(Sha256::digest(format!("{password}{salt}")));
    STANDARD.encode(Sha256::digest(format!("{secret}{challenge}")))
}

impl Obs {
    async fn connect(target: &Target<'_>) -> Result<Self, Trouble> {
        if !target.allowed() {
            return Err(Trouble::Away);
        }
        let foreign = || Fault::setup("This Is Not OBS", format!("Something else answers at the address in the extension settings. {HELP}"), None);
        let (socket, _) = match timeout(ANSWER, tokio_tungstenite::connect_async(target.url.as_str())).await {
            Ok(Ok(connected)) => connected,
            Err(_) | Ok(Err(Error::Io(_))) => return Err(Trouble::Away),
            Ok(Err(_)) => return Err(foreign().into()),
        };
        let mut obs = Self { socket, asked: 0 };
        let hello = obs.hear().await?;
        if hello["op"] != 0 {
            return Err(foreign().into());
        }
        let mut identify = json!({"rpcVersion": 1, "eventSubscriptions": 0});
        let asked = &hello["d"]["authentication"];
        if asked.is_object() {
            if target.password.is_empty() {
                return Err(Fault::setup("OBS Needs a Password", format!("Enter the password of OBS in the extension settings. {HELP}"), None).into());
            }
            identify["authentication"] = json!(proof(target.password, text(asked, "salt"), text(asked, "challenge")));
        }
        obs.say(json!({"op": 1, "d": identify})).await?;
        if obs.hear().await?["op"] != 2 {
            return Err(refused().into());
        }
        Ok(obs)
    }

    async fn say(&mut self, message: Value) -> Result<(), Fault> {
        timeout(ANSWER, self.socket.send(Message::text(message.to_string()))).await.map_err(|_| silent())?.map_err(|_| silent())
    }

    async fn hear(&mut self) -> Result<Value, Fault> {
        loop {
            match timeout(ANSWER, self.socket.next()).await.map_err(|_| silent())? {
                Some(Ok(Message::Text(raw))) => return serde_json::from_str(raw.as_str()).map_err(|_| Fault::titled("Unreadable Answer", "OBS sent something that is not valid JSON.")),
                Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == 4009 => return Err(refused()),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(silent()),
                Some(Ok(_)) => {}
            }
        }
    }

    /// Sends one request once and waits for its answer.
    async fn ask(&mut self, request: &str, data: Value) -> Result<Value, Fault> {
        self.asked += 1;
        let id = self.asked.to_string();
        self.say(json!({"op": 6, "d": {"requestType": request, "requestId": id, "requestData": data}})).await?;
        loop {
            let mut message = self.hear().await?;
            if message["op"] != 7 || message["d"]["requestId"] != id.as_str() {
                continue;
            }
            let status = &message["d"]["requestStatus"];
            if status["result"] == true {
                return Ok(message["d"]["responseData"].take());
            }
            let reason = ui::clean_line(text(status, "comment"), 300);
            let reason = if reason.is_empty() { format!("OBS refused this with the code {}.", kit::show(&status["code"])) } else { reason };
            return Err(Fault::titled("OBS Refused", reason));
        }
    }

    async fn on(&mut self, request: &str, field: &str) -> Result<bool, Fault> {
        Ok(self.ask(request, json!({})).await?[field] == true)
    }
}

fn away(target: &Target<'_>) -> Fault {
    if target.local() {
        Fault::setup("OBS Did Not Answer", format!("OBS is not running, or its WebSocket server is off. {HELP}"), None)
    } else {
        Fault::setup("OBS Did Not Answer", format!("No OBS answers at the address in the extension settings. {HELP}"), None)
    }
}

async fn plain(target: &Target<'_>) -> Result<Obs, Fault> {
    Obs::connect(target).await.map_err(|trouble| match trouble {
        Trouble::Away => away(target),
        Trouble::Fault(fault) => fault,
    })
}

/// Connects, and starts OBS on this computer first when it is not running.
async fn reach(ctx: &ExtensionContext, target: &Target<'_>) -> Result<Obs, Fault> {
    match Obs::connect(target).await {
        Ok(obs) => return Ok(obs),
        Err(Trouble::Away) if target.local() => {}
        Err(Trouble::Away) => return Err(away(target)),
        Err(Trouble::Fault(fault)) => return Err(fault),
    }
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let list = apps.as_array().or(apps["apps"].as_array()).map(Vec::as_slice).unwrap_or_default();
    let known = |app: &&Value| app["bundleId"] == "com.obsproject.obs-studio" || text(app, "name").to_lowercase().starts_with("obs studio");
    let Some(path) = list.iter().find(known).map(|app| text(app, "path")).filter(|path| !path.is_empty()) else {
        if kit::confirm(ctx, "OBS Studio is not installed", "This extension controls OBS Studio, a free program. Open its download page?", "Open Download Page").await? {
            ui::open_url(ctx, "https://obsproject.com/download").await?;
        }
        return Err(Fault::setup("OBS Studio Not Found", format!("Install OBS Studio, or start it yourself. {HELP}"), Some(("Open Download Page", "https://obsproject.com/download"))));
    };
    ui::checked(sdk::open(ctx, path).await?, "Tezbar could not start OBS Studio")?;
    for _ in 0..STARTS {
        tokio::time::sleep(PAUSE).await;
        match Obs::connect(target).await {
            Ok(obs) => return Ok(obs),
            Err(Trouble::Away) => {}
            Err(Trouble::Fault(fault)) => return Err(fault),
        }
    }
    Err(Fault::setup("OBS Did Not Answer", format!("OBS Studio was opened, but its WebSocket server does not answer. {HELP}"), None))
}

// ---------------------------------------------------------------- outputs

#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    On,
    Off,
    Toggle,
}

impl Want {
    fn of(verb: &str) -> Option<Self> {
        Some(match verb {
            "start" | "pause" => Self::On,
            "stop" | "resume" => Self::Off,
            "toggle" => Self::Toggle,
            _ => return None,
        })
    }

    fn after(self, now: bool) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Toggle => !now,
        }
    }
}

async fn output(ctx: &ExtensionContext, target: &Target<'_>, output: &Output, want: Want) -> Result<String, Fault> {
    let mut obs = if want == Want::Off { stopped(target, output.title).await? } else { reach(ctx, target).await? };
    let now = obs.on(output.status, "outputActive").await?;
    let on = want.after(now);
    let already = |on: bool| Ok(format!("{} is already {}", output.title, if on { "on" } else { "off" }));
    if now == on {
        return already(on);
    }
    let question = match (on, output.key) {
        (false, _) => Some((format!("Stop: {}?", output.title), output.loss, "Stop")),
        (true, "stream") => Some(("Go live now?".into(), "OBS starts to send the stream, and others can watch it.", "Go Live")),
        _ => None,
    };
    if let Some((title, message, button)) = question {
        drop(obs);
        if !kit::confirm(ctx, &title, message, button).await? {
            return Ok("Nothing was changed".into());
        }
        // The answer may have taken a while, so look again.
        obs = plain(target).await?;
        if obs.on(output.status, "outputActive").await? == on {
            return already(on);
        }
    }
    let answer = obs.ask(&format!("{}{}", if on { "Start" } else { "Stop" }, output.request), json!({})).await?;
    let saved = text(&answer, "outputPath");
    Ok(match (on, saved.rsplit(['/', '\\']).next().unwrap_or_default()) {
        (true, _) => format!("{} started", output.title),
        (false, "") => format!("{} stopped", output.title),
        (false, file) => format!("Recording saved as {}", ui::clean_line(file, 200)),
    })
}

/// A connection for commands that make sense only while OBS runs.
async fn stopped(target: &Target<'_>, title: &str) -> Result<Obs, Fault> {
    match Obs::connect(target).await {
        Ok(obs) => Ok(obs),
        Err(Trouble::Away) => Err(Fault::setup("OBS Did Not Answer", format!("{title}: nothing to do. {}", away(target).message), None)),
        Err(Trouble::Fault(fault)) => Err(fault),
    }
}

async fn pause(target: &Target<'_>, want: Want) -> Result<String, Fault> {
    let mut obs = stopped(target, "Recording").await?;
    let status = obs.ask("GetRecordStatus", json!({})).await?;
    if status["outputActive"] != true {
        return Err(Fault::titled("No Recording", "OBS is not recording at the moment."));
    }
    let now = status["outputPaused"] == true;
    let on = want.after(now);
    if now == on {
        return Ok(if on { "Recording is already paused".into() } else { "Recording is not paused".into() });
    }
    obs.ask(if on { "PauseRecord" } else { "ResumeRecord" }, json!({})).await?;
    Ok(if on { "Recording paused".into() } else { "Recording resumed".into() })
}

async fn studio(ctx: &ExtensionContext, target: &Target<'_>) -> Result<String, Fault> {
    let mut obs = reach(ctx, target).await?;
    let on = !obs.on("GetStudioModeEnabled", "studioModeEnabled").await?;
    obs.ask("SetStudioModeEnabled", json!({"studioModeEnabled": on})).await?;
    Ok(format!("Studio mode {}", if on { "on" } else { "off" }))
}

async fn run(ctx: &ExtensionContext, command: &str, preferences: &Value) -> Result<String, Fault> {
    let target = Target::new(preferences)?;
    if command == "toggle-studio-mode" {
        return studio(ctx, &target).await;
    }
    let (verb, rest) = command.split_once('-').unwrap_or_default();
    let want = Want::of(verb).ok_or("Unknown command")?;
    if rest == "pause-recording" || matches!(verb, "pause" | "resume") {
        return pause(&target, want).await;
    }
    let found = OUTPUTS.iter().find(|output| output.key == rest).ok_or("Unknown command")?;
    output(ctx, &target, found, want).await
}

// ---------------------------------------------------------------- lists

struct Scenes<'a> {
    preferences: &'a Value,
    items: bool,
}

/// The name of a scene as OBS spells it.
fn find<'a>(scenes: &'a [Value], wanted: &str) -> Option<&'a str> {
    let names = || scenes.iter().map(|scene| text(scene, "sceneName"));
    names().find(|name| *name == wanted).or_else(|| names().find(|name| name.to_lowercase() == wanted.to_lowercase()))
}

impl Scenes<'_> {
    /// Switches to the scene named in the launcher, or to the only one. This happens once.
    async fn choose(&self, obs: &mut Obs, screen: &mut Value, scenes: &[Value], current: &mut String) -> Result<(), Fault> {
        let wanted = screen["wanted"].take();
        let Some(wanted) = wanted.as_str().map(str::trim) else { return Ok(()) };
        let found = match scenes {
            [only] if wanted.is_empty() => Some(text(only, "sceneName")),
            _ if wanted.is_empty() => return Ok(()),
            _ => find(scenes, wanted),
        };
        let Some(found) = found else {
            screen["said"] = json!(["Scene Not Found", format!("OBS has no scene called {}", ui::clean_line(wanted, 100)), false]);
            return Ok(());
        };
        obs.ask("SetCurrentProgramScene", json!({"sceneName": found})).await?;
        screen["said"] = json!([format!("Switched to {}", ui::clean_line(found, 100)), "", true]);
        *current = found.to_owned();
        Ok(())
    }

    fn scene(&self, scene: &Value, current: &str, view: &mut View, refresh: &str) -> Value {
        let name = text(scene, "sceneName");
        let live = name == current;
        let actions = vec![view.action("Switch to Scene", "switch", name), refresh.to_owned()];
        let accessories = if live { vec![kit::tag("Current", "green")] } else { vec![] };
        Row { id: name, title: name, icon: kit::icon(if live { "check-circle" } else { "circle" }, if live { "green" } else { "secondary" }), accessories, actions, ..Row::default() }.build()
    }

    fn item(&self, item: &Value, scene: &str, view: &mut View, refresh: &str) -> Value {
        let (shown, locked) = (item["sceneItemEnabled"] == true, item["sceneItemLocked"] == true);
        let id = kit::id(&item["sceneItemId"]);
        let order = |request: &str, field: &str, value: bool| json!({"request": request, "data": {"sceneName": scene, "sceneItemId": item["sceneItemId"], field: value}});
        let actions = vec![
            view.action(if shown { "Hide" } else { "Show" }, "item", order("SetSceneItemEnabled", "sceneItemEnabled", !shown)),
            view.action(if locked { "Unlock" } else { "Lock" }, "item", order("SetSceneItemLocked", "sceneItemLocked", !locked)),
            refresh.to_owned(),
        ];
        let mut accessories = vec![if shown { kit::tag("Visible", "green") } else { kit::tag("Hidden", "secondary") }];
        if locked {
            accessories.push(kit::tag("Locked", "orange"));
        }
        let icon = json!({"source": if shown { "◉" } else { "○" }, "tintColor": if shown { "green" } else { "secondary" }});
        Row { id: &id, title: text(item, "sourceName"), icon, accessories, actions, ..Row::default() }.build()
    }
}

impl App for Scenes<'_> {
    fn home(&self, payload: &Value) -> Value {
        json!({"wanted": text(&payload["argumentValues"], "sceneName")})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let target = Target::new(self.preferences)?;
        let mut obs = reach(ctx, &target).await?;
        let answer = obs.ask("GetSceneList", json!({})).await?;
        let mut current = text(&answer, "currentProgramSceneName").to_owned();
        let mut rows = kit::array(&answer["scenes"]).to_vec();
        if self.items {
            rows = kit::array(&obs.ask("GetSceneItemList", json!({"sceneName": current})).await?["sceneItems"]).to_vec();
        } else {
            self.choose(&mut obs, screen, &rows, &mut current).await?;
        }
        // OBS lists the lowest one first and shows the highest one first.
        rows.reverse();
        rows.truncate(1000);
        (screen["rows"], screen["current"]) = (Value::Array(rows), json!(current));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let current = text(screen, "current");
        let mut rows: Vec<Value> = kit::array(&screen["rows"]).iter().map(|row| if self.items { self.item(row, current, view, &refresh) } else { self.scene(row, current, view, &refresh) }).collect();
        if rows.is_empty() {
            let (title, hint) = if self.items { ("Nothing in This Scene", "The current scene of OBS has no sources.") } else { ("No Scenes", "OBS has no scenes.") };
            rows.push(ui::empty("List.EmptyView", title, hint, &[refresh]));
        }
        let title = if self.items { format!("Items of {}", ui::clean_line(current, 100)) } else { "Set Scene".into() };
        Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": if self.items { "Search scene items" } else { "Search scenes" }})))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        let target = Target::new(self.preferences)?;
        let (request, data) = match verb {
            "switch" => ("SetCurrentProgramScene", json!({"sceneName": data})),
            "item" => (text(&data, "request"), data["data"].clone()),
            _ => return Ok(After::Redraw),
        };
        plain(&target).await?.ask(request, data).await?;
        Ok(After::Reload)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if matches!(command, "set-scene" | "toggle-scene-items") {
        let scenes = Scenes { preferences, items: command == "toggle-scene-items" };
        let reply = kit::serve(&scenes, ctx, op, payload, state).await?;
        let said = state["stack"].get_mut(0).and_then(|screen| screen.get_mut("said")).map(Value::take).unwrap_or_default();
        return Ok(if said.is_array() { kit::with_toast(reply, said[0].as_str().unwrap_or_default(), said[1].as_str().unwrap_or_default(), said[2] == true) } else { reply });
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(sdk::no_view(&run(ctx, command, preferences).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_password_is_proved_as_the_protocol_says() {
        // Computed with Python's hashlib from the description of the protocol.
        assert_eq!(proof("supersecretpassword", "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=", "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY="), "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4=");
    }

    #[test]
    fn addresses_are_completed() {
        let url = |raw: &str| {
            let preferences = json!({"obs-url": raw});
            Target::new(&preferences).map(|target| (target.url.to_string(), target.local())).map_err(|fault| fault.settings)
        };
        assert_eq!(url(" "), Ok(("ws://localhost:4455/".into(), true)));
        assert_eq!(url("192.168.1.5:4455"), Ok(("ws://192.168.1.5:4455/".into(), false)));
        for bad in ["wss://a.example", "http://a.example", "ws://", "привет мир"] {
            assert_eq!(url(bad), Err(true), "{bad}");
        }
    }

    #[test]
    fn scenes_are_found_by_name() {
        let scenes = [json!({"sceneName": "Игра"}), json!({"sceneName": "cam"}), json!({"sceneName": "Cam"}), json!(5)];
        assert_eq!((find(&scenes, "Cam"), find(&scenes, "CAM"), find(&scenes, "игра"), find(&scenes, "x")), (Some("Cam"), Some("cam"), Some("Игра"), None));
        assert_eq!((Want::of("pause").map(|want| want.after(true)), Want::Toggle.after(true), Want::of("set")), (Some(true), false, None));
    }
}
