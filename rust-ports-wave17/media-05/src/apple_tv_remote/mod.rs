//! Apple TV Remote: buttons, apps, text and "play a show" for an Apple TV in the same network.
//!
//! `link` speaks Apple's Companion protocol with the messages of `opack` and `plist` and the keys
//! of `keys`; `mdns` finds devices, `play` and `lookup` find a title, and the screens are here. The
//! pairing is one encrypted entry, and nothing of it leaves this process except to the Apple TV.
mod apps;
mod keys;
mod link;
mod lookup;
mod mdns;
mod opack;
mod play;
mod playing;
mod plist;

use crate::{
    kit::{self, After, App, Fault, Page, Row},
    secrets,
    tray::{self, Menu, Source},
};
use apps::Installed;
use keys::Pairing;
use link::{wait, Invitation, Link, Trouble};
use mdns::Device;
use playing::Watch;
use serde_json::{json, Value};
use std::{
    sync::{atomic::{AtomicU64, Ordering}, Arc},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tokio::{sync::Mutex, time::timeout};

const SECRET: &str = "apple-tv";
const APPS: &str = "apps";
const EXPIRED: &str = "Pairing Expired";
const PAIR_HINT: &str = "Run “Set up Apple TV” to pair it.";
const HELP: &str = "No PIN on the TV? tvOS 26 and later sometimes do not draw it. Restart the Apple TV, then pair again.\n\nAfter each wrong PIN the Apple TV waits longer before the next attempt, up to 64 seconds, until it restarts.\n\nStart with the Apple TV awake on its home screen, and check that Settings > AirPlay and HomeKit > Allow Access is not restricted.";

pub struct Buttons;

impl Buttons {
    pub const UP: u64 = 1;
    pub const DOWN: u64 = 2;
    pub const LEFT: u64 = 3;
    pub const RIGHT: u64 = 4;
    pub const MENU: u64 = 5;
    pub const SELECT: u64 = 6;
    const HOME: u64 = 7;
}

#[derive(Clone, Copy)]
enum Do {
    Press(u64),
    Hold(u64),
    /// Unlike the button of the remote, "play" and "pause" are one state each.
    Media(u64),
    Skip(f64),
    /// Home twice.
    Switcher,
}

struct Action {
    id: &'static str,
    run: Do,
    said: &'static str,
    /// What people say besides the id.
    phrases: &'static [&'static str],
}

const fn action(id: &'static str, run: Do, said: &'static str, phrases: &'static [&'static str]) -> Action {
    Action { id, run, said, phrases }
}

const ACTIONS: &[Action] = &[
    action("up", Do::Press(Buttons::UP), "Up", &[]),
    action("down", Do::Press(Buttons::DOWN), "Down", &[]),
    action("left", Do::Press(Buttons::LEFT), "Left", &[]),
    action("right", Do::Press(Buttons::RIGHT), "Right", &[]),
    action("select", Do::Press(Buttons::SELECT), "Select", &["ok"]),
    action("menu", Do::Press(Buttons::MENU), "Back", &["back", "top_menu"]),
    action("home", Do::Press(Buttons::HOME), "Home", &[]),
    action("home_hold", Do::Hold(Buttons::HOME), "Home (Hold)", &[]),
    action("guide", Do::Press(17), "Guide", &[]),
    action("play_pause", Do::Press(14), "Play/Pause", &[]),
    action("play", Do::Media(1), "Play", &["resume", "unpause"]),
    action("pause", Do::Media(2), "Pause", &[]),
    action("next", Do::Media(3), "Next", &["skip"]),
    action("previous", Do::Media(4), "Previous", &[]),
    action("volume_up", Do::Press(8), "Volume Up", &["louder"]),
    action("volume_down", Do::Press(9), "Volume Down", &["quieter"]),
    action("skip_forward", Do::Skip(10.0), "10 Seconds Forward", &[]),
    action("skip_backward", Do::Skip(-10.0), "10 Seconds Back", &["skip_back"]),
    action("context_menu", Do::Hold(Buttons::SELECT), "Context Menu", &["hold_select", "long_press", "long_press_select"]),
    action("app_switcher", Do::Switcher, "App Switcher", &["switcher", "multitask"]),
    // Over the network this is not a long press of Home but a button of its own.
    action("control_center", Do::Press(19), "Control Center", &[]),
    action("screensaver", Do::Press(11), "Screensaver", &[]),
    action("sleep", Do::Press(12), "Apple TV Is Going to Sleep", &["turn_off", "off"]),
    action("wake", Do::Press(13), "Apple TV Is Waking Up", &["wake_up", "turn_on", "on"]),
];

impl Action {
    /// The action that a phrase such as "Volume up" or "app-switcher" names.
    fn find(phrase: &str) -> Option<&'static Action> {
        let words: Vec<String> = phrase.split(|c: char| c.is_whitespace() || c == '-').filter(|word| !word.is_empty()).map(str::to_lowercase).collect();
        let wanted = words.join("_");
        ACTIONS.iter().find(|action| action.id == wanted).or_else(|| ACTIONS.iter().find(|action| action.phrases.contains(&wanted.as_str())))
    }

    async fn perform(&self, link: &Link) -> Result<(), Trouble> {
        match self.run {
            Do::Press(button) => link.press(button, 0).await,
            Do::Hold(button) => link.press(button, 1000).await,
            Do::Media(command) => link.media(command).await,
            Do::Skip(seconds) => link.skip(seconds).await,
            Do::Switcher => {
                link.press(Buttons::HOME, 0).await?;
                wait(150).await;
                link.press(Buttons::HOME, 0).await
            }
        }
    }
}

fn fault(trouble: Trouble, device: &str) -> Fault {
    match trouble {
        Trouble::Silent => Fault::titled("Apple TV Unreachable", format!("Could not reach “{device}”. Is it powered on and in the same network?")),
        Trouble::Rejected(_) => Fault::titled(EXPIRED, format!("The Apple TV no longer accepts this pairing. {PAIR_HINT}")),
        Trouble::Refused(what) => Fault::titled("Apple TV Refused", format!("The Apple TV refused {}.", ui::clean_line(&what, 300))),
        Trouble::Other(message) => Fault::titled("Apple TV Error", message),
    }
}

/// The Apple TV that was set up.
async fn paired(ctx: &ExtensionContext) -> Result<(Device, Pairing), Fault> {
    let saved = secrets::load(ctx, SECRET).await?;
    if saved.is_empty() {
        return Err(Fault::titled("No Apple TV Set Up", format!("No Apple TV is set up yet. {PAIR_HINT}")));
    }
    let saved: Value = serde_json::from_str(&saved).unwrap_or_default();
    let both = Device::read(&saved["device"]).zip(Pairing::parse(ui::text(&saved, "keys")));
    both.ok_or_else(|| Fault::titled(EXPIRED, format!("The saved pairing is damaged. {PAIR_HINT}")))
}

async fn keep(ctx: &ExtensionContext, device: &Device, pairing: &Pairing) -> Result<(), Fault> {
    Ok(secrets::save(ctx, SECRET, &json!({"device": device.json(), "keys": pairing.text()}).to_string()).await?)
}

/// A connection to the Apple TV that was set up, and its name.
async fn connect(ctx: &ExtensionContext) -> Result<(Link, String), Fault> {
    let (device, pairing) = paired(ctx).await?;
    let work = async {
        let first = match Link::open(&device, &pairing).await {
            Ok(link) => return Ok((link, None)),
            Err(first) => first,
        };
        // An Apple TV may get another address, and chooses another port when it restarts.
        let found = mdns::scan(Duration::from_secs(3), false).await.unwrap_or_default();
        let best = found.into_iter().filter(|other| device.likeness(other) > 0).max_by_key(|other| (device.likeness(other), other.port == device.port));
        match best.filter(|best| (&best.address, best.port) != (&device.address, device.port)) {
            Some(best) => Link::open(&best, &pairing).await.map(|link| (link, Some(best))),
            None => Err(first),
        }
    };
    let (link, moved) = timeout(Duration::from_secs(14), work).await.unwrap_or(Err(Trouble::Silent)).map_err(|trouble| fault(trouble, &device.name))?;
    if let Some(moved) = moved {
        // The names stay the ones from the pairing. Without this entry it would only be searched again.
        let _ = keep(ctx, &Device { ids: device.ids, name: device.name.clone(), ..moved }, &pairing).await;
    }
    Ok((link, device.name))
}

/// The installed apps as far as they are known without asking.
async fn known_apps(ctx: &ExtensionContext) -> Option<Installed> {
    let saved = kit::saved(ctx, APPS).await.ok()?;
    let pairs: Vec<_> = kit::array(&saved["list"]).iter().map(|pair| (ui::text(pair, "id").to_owned(), ui::text(pair, "name").to_owned())).filter(|(id, _)| !id.is_empty()).collect();
    (!pairs.is_empty()).then(|| Installed::from_pairs(pairs))
}

async fn fetch_apps(ctx: &ExtensionContext, link: &Link) -> Result<Installed, Trouble> {
    let clean = |(id, name): (String, String)| {
        let (id, name) = (ui::clean_line(&id, 200), ui::clean_line(&name, 200));
        (!id.is_empty()).then(|| (id.clone(), if name.is_empty() { id } else { name }))
    };
    let apps = Installed::from_pairs(link.apps().await?.into_iter().filter_map(clean).take(500).collect());
    let list: Value = apps.pairs().iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
    // This list only saves time later; what is asked for now does not depend on it.
    let _ = kit::change(ctx, APPS, move |store| {
        *store = json!({"list": list});
        Ok(())
    })
    .await;
    Ok(apps)
}

async fn installed(ctx: &ExtensionContext, link: &Link) -> Installed {
    match known_apps(ctx).await {
        Some(apps) => apps,
        None => fetch_apps(ctx, link).await.unwrap_or_default(),
    }
}

/// Opens an app by name. A list from before may lack it, so then the Apple TV is asked.
async fn open_app(ctx: &ExtensionContext, query: &str) -> Result<String, Fault> {
    let (link, device) = connect(ctx).await?;
    let wrong = |trouble| fault(trouble, &device);
    let known = known_apps(ctx).await.and_then(|apps| apps.find(query));
    let found = match known {
        Some(app) => Some(app),
        None => fetch_apps(ctx, &link).await.unwrap_or_default().find(query),
    };
    let app = found.ok_or_else(|| Fault::titled("Unknown App", format!("Nothing on the Apple TV matches “{}”. The Launch Apple TV App command lists what there is.", ui::clean_line(query, 100))))?;
    link.launch(&app.id).await.map_err(wrong)?;
    Ok(format!("Opened {}", app.name))
}

async fn type_text(link: &Link, device: &str, text: &str) -> Result<(), Fault> {
    if link.enter(text).await.map_err(|trouble| fault(trouble, device))? {
        // Text is sent without an answer. This question is answered after it, so the text has
        // arrived before the connection may close.
        link.typed().await.map_err(|trouble| fault(trouble, device))?;
        return Ok(());
    }
    Err(Fault::titled("Couldn't Send Text", "Focus a text field on the Apple TV first, such as a search box."))
}

/// What somebody asks for in words.
#[derive(Debug, PartialEq)]
enum Wish<'a> {
    Do(&'static str),
    Skip(f64),
    Type(&'a str),
    Playing,
    Play(&'a str, Option<&'a str>),
    Link(&'a str),
    Open(&'a str),
}

/// The words after one of these at the beginning.
fn after<'a>(query: &'a str, starts: &[&str]) -> Option<&'a str> {
    starts.iter().find_map(|start| {
        let (first, rest) = (query.get(..start.len())?, query.get(start.len()..)?);
        (first.eq_ignore_ascii_case(start) && rest.starts_with(char::is_whitespace)).then(|| rest.trim()).filter(|rest| !rest.is_empty())
    })
}

fn wish(query: &str) -> Option<Wish<'_>> {
    let query = query.trim();
    if let Some(action) = Action::find(query) {
        return Some(Wish::Do(action.id));
    }
    let lower = query.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    if let ["skip", way @ .., seconds] = words.as_slice() {
        let sign = match way {
            [] | ["forward"] => Some(1.0),
            ["back" | "backward"] => Some(-1.0),
            _ => None,
        };
        if let (Some(sign), Ok(seconds)) = (sign, seconds.parse::<u32>()) {
            return Some(Wish::Skip(sign * f64::from(seconds)));
        }
    }
    if let Some(text) = after(query, &["type"]) {
        return Some(Wish::Type(text));
    }
    let question = words.join(" ").replace('’', "'");
    if matches!(question.trim_end_matches('?').trim_end().split_once(' '), Some(("what's" | "whats", "playing" | "on") | ("what", "is playing" | "is on"))) {
        return Some(Wish::Playing);
    }
    if let Some(rest) = after(query, &["play", "watch"]) {
        let named = rest.match_indices(|c: char| c.is_whitespace()).find_map(|(at, _)| {
            let app = after(rest.get(at..)?.trim_start(), &["on"])?;
            let title = rest.get(..at)?.trim();
            (!title.is_empty() && app.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | ' '))).then_some((title, app))
        });
        return Some(named.map_or(Wish::Play(rest, None), |(title, app)| Wish::Play(title, Some(app))));
    }
    let target = after(query, &["open", "launch", "start", "go to"]).or_else(|| Installed::default().find(query).map(|_| query))?;
    Some(if target.contains("://") { Wish::Link(target) } else { Wish::Open(target) })
}

/// Does what was asked for and says it in a few words.
async fn ask(ctx: &ExtensionContext, query: &str, preferences: &Value) -> Result<String, Fault> {
    let wish = wish(query).ok_or_else(|| Fault::titled("Didn't Understand That", "Try “pause”, “open Netflix”, or “play <show> on <app>”."))?;
    match wish {
        Wish::Play(title, app) => return play::play(ctx, title, app, preferences).await,
        Wish::Open(app) => return open_app(ctx, app).await,
        _ => {}
    }
    let (link, device) = connect(ctx).await?;
    let wrong = |trouble| fault(trouble, &device);
    Ok(match wish {
        Wish::Do(id) => {
            let action = Action::find(id).ok_or("Unknown button")?;
            action.perform(&link).await.map_err(wrong)?;
            action.said.into()
        }
        Wish::Skip(seconds) => {
            link.skip(seconds).await.map_err(wrong)?;
            format!("{} Seconds {}", seconds.abs(), if seconds < 0.0 { "Back" } else { "Forward" })
        }
        Wish::Type(text) => {
            type_text(&link, &device, text).await?;
            "Text Sent to Apple TV".into()
        }
        Wish::Link(url) => {
            link.launch(url).await.map_err(wrong)?;
            "Link Sent to Apple TV".into()
        }
        _ => {
            let mut watch = Watch::start(&link).await.map_err(wrong)?;
            let state = match watch.before.take() {
                Some(state) => Some(state),
                None => watch.next(1000, |_, _| true).await,
            };
            match state.filter(|state| state.playing || state.app.is_some() || state.title.is_some()) {
                Some(state) => format!("Now playing: {}", state.describe(&installed(ctx, &link).await, None)),
                None => "Nothing is playing".into(),
            }
        }
    })
}

/// The connection of the open remote, and the PIN question that is open. Each belongs to one view,
/// known by its ticket, and closes with it.
static REMOTE: Mutex<Option<(u64, Arc<Link>, String)>> = Mutex::const_new(None);
static PIN: Mutex<Option<(u64, Invitation)>> = Mutex::const_new(None);
static TICKETS: AtomicU64 = AtomicU64::new(1);

fn ticket(screen: &Value) -> u64 {
    screen["ticket"].as_u64().unwrap_or(0)
}

/// The connection of this view while it lasts.
async fn current(screen: &Value) -> Option<(Arc<Link>, String)> {
    let remote = REMOTE.lock().await;
    remote.as_ref().filter(|(owner, link, _)| *owner == ticket(screen) && link.alive()).map(|(_, link, name)| (link.clone(), name.clone()))
}

async fn reconnect(ctx: &ExtensionContext, screen: &Value) -> Result<(Arc<Link>, String), Fault> {
    // The old connection ends first, so that nothing uses it any more.
    REMOTE.lock().await.take();
    let (link, name) = connect(ctx).await?;
    // Like the remote of an iPhone, this wakes the Apple TV.
    let _ = link.press(13, 0).await;
    let link = Arc::new(link);
    *REMOTE.lock().await = Some((ticket(screen), link.clone(), name.clone()));
    Ok((link, name))
}

/// The connection of this view, a new one if it was lost.
async fn connected(ctx: &ExtensionContext, screen: &Value) -> Result<(Arc<Link>, String), Fault> {
    match current(screen).await {
        Some(remote) => Ok(remote),
        None => reconnect(ctx, screen).await,
    }
}

struct Cell {
    /// An action, or "type" for the text form.
    id: &'static str,
    icon: &'static str,
    title: &'static str,
    /// Keys that press it. The first one is shown.
    keys: &'static str,
}

const fn cell(id: &'static str, icon: &'static str, title: &'static str, keys: &'static str) -> Option<Cell> {
    Some(Cell { id, icon, title, keys })
}

/// Laid out like the remote itself, five in a row.
const CELLS: [Option<Cell>; 30] = [
    None, cell("context_menu", "☰", "Hold", "v"), cell("up", "▲", "Up", "wk"), cell("app_switcher", "⧉", "Apps", "x"), None,
    None, cell("left", "◀", "Left", "ah"), cell("select", "●", "Select", "fg"), cell("right", "▶", "Right", "dl"), None,
    None, cell("menu", "↩", "Back", "b"), cell("down", "▼", "Down", "sj"), cell("home", "⌂", "Home", "q"), None,
    None, cell("skip_backward", "⏪", "10s Back", ","), cell("play_pause", "⏯", "Play/Pause", " "), cell("skip_forward", "⏩", "10s Forward", "."), None,
    None, cell("previous", "⏮", "Previous", "["), cell("control_center", "⚙", "Control Center", "c"), cell("next", "⏭", "Next", "]"), None,
    None, cell("volume_down", "🔉", "Volume Down", "-"), cell("type", "⌨", "Type", "t"), cell("volume_up", "🔊", "Volume Up", "=+"), None,
];

/// What a typed character does.
fn key(character: char) -> Option<&'static str> {
    let character = character.to_lowercase().next()?;
    CELLS.iter().flatten().find(|cell| cell.keys.contains(character)).map(|cell| cell.id)
}

fn hint(keys: &str) -> String {
    match keys.chars().next() {
        Some(' ') | None => "Space".into(),
        Some(key) => key.to_uppercase().collect(),
    }
}

/// These work from every button. The bare arrow keys move the selection, so arrows need Alt.
const WITH_ALT: &[(&str, &str, &str)] = &[
    ("up", "up", "Up (Arrow)"), ("down", "down", "Down (Arrow)"), ("left", "left", "Left (Arrow)"), ("right", "right", "Right (Arrow)"),
    ("menu", "backspace", "Back (Backspace)"), ("play_pause", "p", "Play/Pause (P)"), ("screensaver", "s", "Start Screensaver"),
];

struct Remote {
    command: String,
}

fn type_form(screen: &Value) -> Value {
    json!({"kind": "type", "ticket": screen["ticket"]})
}

fn setup(screen: &Value) -> Value {
    kit::listing("setup", json!({"ticket": screen["ticket"]}))
}

impl Remote {
    /// Fills in how the connection is. It is opened once; after that the user decides.
    async fn load_remote(&self, ctx: &ExtensionContext, screen: &mut Value) {
        let repaired = screen["trouble"]["setup"] == true && paired(ctx).await.is_ok();
        if screen["begun"] == true && !repaired {
            screen["connected"] = json!(current(screen).await.is_some());
            return;
        }
        screen["begun"] = json!(true);
        match reconnect(ctx, screen).await {
            Ok((_, name)) => (screen["connected"], screen["name"], screen["trouble"]) = (json!(true), json!(name), Value::Null),
            Err(fault) => screen["trouble"] = trouble(&fault),
        }
    }

    fn draw_remote(&self, screen: &Value, view: &mut View) -> Page {
        if screen["trouble"].is_object() {
            return Page::new("Apple TV Remote", kit::list(vec![trouble_row(screen, "reconnect", view)], json!({"__hasServerSearch": true, "filtering": false})));
        }
        let mut shared = vec![];
        for (id, key, title) in WITH_ALT {
            shared.push(view.action(title, "press", *id));
            kit::key(view, &["opt"], key);
        }
        let mut own = vec![];
        for cell in CELLS.iter().flatten() {
            let id = if cell.id == "type" { view.action("Type Text", "push", type_form(screen)) } else { view.action(cell.title, "press", cell.id) };
            let bare = cell.keys.get(..1).unwrap_or_default();
            kit::key(view, &[], if bare == " " { "space" } else { bare });
            own.push((cell.id, id));
        }
        let again = view.action("Reconnect", "reconnect", Value::Null);
        kit::key(view, &["cmd"], "r");
        let rest = |first: &str| -> Vec<String> {
            let mut ids: Vec<String> = own.iter().filter(|(id, _)| *id == first).map(|(_, id)| id.clone()).collect();
            ids.extend(shared.iter().cloned());
            ids.extend(own.iter().filter(|(id, _)| *id != first).map(|(_, id)| id.clone()));
            ids.push(again.clone());
            ids
        };
        let tiles = CELLS.iter().enumerate().map(|(index, cell)| match cell {
            Some(cell) => kit::tile(cell.id, &format!("{} · {}", cell.title, hint(cell.keys)), "", cell.icon, &rest(cell.id)),
            // An empty place. Enter presses Select there, and the keys work as everywhere.
            None => ui::node("Grid.Item", json!({"id": format!("blank-{index}"), "title": "", "content": "", "actionIds": rest("select")}), vec![]),
        });
        let state = if screen["connected"] == true { "Connected" } else { "Disconnected" };
        let section = ui::node("Grid.Section", json!({"title": format!("{} · {state}", ui::text(screen, "name"))}), tiles.collect());
        let props = json!({
            "columns": 5, "aspectRatio": "4/3", "inset": "sm", "__hasServerSearch": true, "filtering": false,
            "searchBarPlaceholder": "Keys: WASD move · F select · Space play · B back · Q home",
        });
        Page::new("Apple TV Remote", ui::node("Grid", props, vec![section]))
    }

    async fn load_apps(&self, ctx: &ExtensionContext, screen: &mut Value) {
        let listed = |apps: Installed| {
            let mut pairs = apps.pairs().to_vec();
            pairs.sort_by_key(|(_, name)| name.to_lowercase());
            pairs.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Value>()
        };
        if screen["apps"].is_null() {
            // Something to choose from at once. The list of the Apple TV follows with the next refresh.
            let well_known = || Installed::from_pairs(apps::KNOWN.iter().map(|app| (app.id.into(), app.name.into())).collect());
            screen["apps"] = listed(known_apps(ctx).await.unwrap_or_else(well_known));
            screen["live"] = json!(true);
            return;
        }
        let live = async {
            let (link, device) = connect(ctx).await?;
            fetch_apps(ctx, &link).await.map_err(|trouble| fault(trouble, &device))
        };
        screen["live"] = json!(false);
        match live.await {
            Ok(apps) => (screen["apps"], screen["trouble"]) = (listed(apps), Value::Null),
            Err(fault) => screen["trouble"] = trouble(&fault),
        }
    }

    fn draw_apps(&self, screen: &Value, view: &mut View) -> Page {
        let (rows, hidden) = kit::window(screen, kit::array(&screen["apps"]).iter(), |app| format!("{} {}", ui::text(app, "name"), ui::text(app, "id")));
        let again = kit::refresh(view);
        let pair = (screen["trouble"]["setup"] == true).then(|| view.action("Set Up Apple TV", "push", setup(screen)));
        let mut tiles = vec![];
        for app in rows {
            let (id, name) = (ui::text(app, "id"), ui::text(app, "name"));
            let mut actions = vec![view.action("Open on Apple TV", "launch", json!({"id": id, "name": name}))];
            actions.extend(pair.clone());
            actions.push(again.clone());
            tiles.push(kit::tile(id, name, id, "📺", &actions));
        }
        if tiles.is_empty() {
            return Page::new("Launch Apple TV App", kit::searchable(screen, "Search Apple TV apps", false, vec![kit::nothing(screen, "No Apps", "The Apple TV named no apps.", &[again])]));
        }
        let title = match (screen["live"] == true, screen["trouble"].is_object()) {
            (true, _) => "Asking the Apple TV…".into(),
            (_, true) => format!("{}: {} These apps may not all be there.", ui::text(&screen["trouble"], "title"), ui::text(&screen["trouble"], "message")),
            _ => "Installed Apps".into(),
        };
        let props = kit::with(kit::search_props(screen, "Search Apple TV apps", hidden), json!({"columns": 5, "inset": "md"}));
        Page::new("Launch Apple TV App", ui::node("Grid", props, vec![ui::node("Grid.Section", json!({"title": title}), tiles)]))
    }

    async fn load_setup(&self, ctx: &ExtensionContext, screen: &mut Value) {
        if screen["devices"].is_null() {
            match mdns::scan(Duration::from_secs(5), true).await {
                Ok(found) => (screen["devices"], screen["note"]) = (found.iter().map(Device::json).collect(), Value::Null),
                Err(error) => (screen["devices"], screen["note"]) = (json!([]), json!(error)),
            }
        }
        let own = paired(ctx).await.ok().map(|(device, _)| device);
        for device in screen["devices"].as_array_mut().into_iter().flatten() {
            let paired = Device::read(device).zip(own.as_ref()).is_some_and(|(device, own)| own.likeness(&device) > 1);
            device["paired"] = json!(paired);
        }
    }

    fn draw_setup(&self, screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add by IP Address", "push", json!({"kind": "add", "ticket": screen["ticket"]}));
        let again = view.action("Search Again", "scan", Value::Null);
        kit::key(view, &["cmd"], "r");
        let (rows, hidden) = kit::window(screen, kit::array(&screen["devices"]).iter(), |device| format!("{} {}", ui::text(device, "name"), ui::text(device, "address")));
        let mut children = vec![];
        for (index, device) in rows.iter().enumerate() {
            let pair = view.action("Pair", "push", json!({"kind": "pair", "device": device, "ticket": screen["ticket"]}));
            let mut accessories = vec![kit::note(ui::text(device, "model"))];
            if device["paired"] == true {
                accessories.insert(0, kit::tag("Paired", "green"));
            }
            let id = format!("device-{index}");
            children.push(Row { id: &id, title: ui::text(device, "name"), subtitle: ui::text(device, "address"), icon: json!("📺"), accessories, actions: vec![pair, add.clone(), again.clone()] }.build());
        }
        if children.is_empty() {
            let message = screen["note"].as_str().unwrap_or("Make sure your Apple TV is awake and in the same network, or add it by its IP address.");
            children.push(kit::nothing(screen, "No Apple TVs Found", message, &[add, again]));
        } else {
            children = vec![ui::section("Apple TVs in Your Network", children)];
        }
        Page::new("Set up Apple TV", kit::searchable(screen, "Search Apple TVs", hidden, children))
    }

    /// Makes the Apple TV show a PIN.
    async fn load_pin(&self, screen: &mut Value) -> Result<(), Fault> {
        let mut open = PIN.lock().await;
        *open = None;
        let sorry = |message: &str| Fault::titled("Couldn't Start Pairing", format!("{message}\n\n{HELP}"));
        let device = Device::read(&screen["device"]).ok_or_else(|| sorry("The address of the Apple TV is missing."))?;
        let invitation = Invitation::ask(&device).await.map_err(|trouble| sorry(&reason(trouble, &device.name)))?;
        *open = Some((ticket(screen), invitation));
        screen["spent"] = json!(false);
        Ok(())
    }

    fn draw_pin(&self, screen: &Value, view: &mut View) -> Page {
        let name = ui::text(&screen["device"], "name");
        let mut children = vec![];
        let mut actions = vec![];
        if screen["spent"] == true {
            children.push(kit::describe("", &format!("That PIN is used up. Let “{name}” show a new one to try again.")));
        } else {
            children.push(kit::describe("", &format!("Enter the 4-digit PIN that “{name}” shows.")));
            children.push(kit::field("TextField", "pin", "PIN", screen, json!(""), json!({"placeholder": "1234"})));
            actions.push(view.submit("Pair", "pair", Value::Null));
        }
        actions.push(view.action("Show a New PIN", "refresh", Value::Null));
        children.push(kit::describe("Trouble?", HELP));
        Page::new(format!("Pair with {name}"), kit::form(children, actions))
    }

    async fn pair(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let pin = kit::given(payload, "pin").to_owned();
        if pin.len() != 4 || !pin.chars().all(|digit| digit.is_ascii_digit()) {
            return Err(kit::invalid(screen, payload, &[("pin", "The PIN has exactly 4 digits.".into())]));
        }
        let device = Device::read(&screen["device"]).ok_or("The address of the Apple TV is missing")?;
        let open = PIN.lock().await.take().filter(|(owner, _)| *owner == ticket(screen));
        screen["spent"] = json!(true);
        let (_, invitation) = open.ok_or_else(|| Fault::titled("Pairing Failed", "This PIN is no longer valid. Let the Apple TV show a new one."))?;
        let pairing = invitation.accept(&pin).await.map_err(|trouble| Fault::titled("Pairing Failed", reason(trouble, &device.name)))?;
        keep(ctx, &device, &pairing).await?;
        // The apps of another Apple TV are of no use.
        let _ = kit::change(ctx, APPS, |store| {
            *store = json!({});
            Ok(())
        })
        .await;
        tray::wake();
        Ok(After::Done(usize::MAX, format!("Paired with {}", device.name), "Try the Apple TV Remote command.".into()))
    }

    fn add(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (address, name, port) = (kit::given(payload, "address"), kit::given(payload, "name"), kit::given(payload, "port"));
        let mut errors = vec![];
        let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '%' | '_');
        if address.is_empty() {
            errors.push(("address", "Enter the IP address of the Apple TV.".to_owned()));
        } else if address.len() > 255 || !address.chars().all(fits) || (address.contains(':') && address.parse::<std::net::Ipv6Addr>().is_err()) {
            errors.push(("address", "This is not an IP address. The port has a field of its own.".to_owned()));
        }
        let port = if port.is_empty() { Some(49152) } else { port.parse::<u16>().ok().filter(|port| *port > 0) };
        if port.is_none() {
            errors.push(("port", "Enter a port from 1 to 65535.".to_owned()));
        }
        let (Some(port), true) = (port, errors.is_empty()) else { return Err(kit::invalid(screen, payload, &errors)) };
        kit::typed(screen, payload);
        let name = if name.is_empty() { "Apple TV".into() } else { ui::clean_line(name, 200) };
        let device = Device { name, address: address.into(), port, model: String::new(), ids: vec![format!("manual-{address}")] };
        Ok(After::Push(json!({"kind": "pair", "device": device.json(), "ticket": screen["ticket"]})))
    }

    async fn press(&self, ctx: &ExtensionContext, id: &str, screen: &mut Value) -> Result<(), Fault> {
        let action = Action::find(id).ok_or("Unknown button")?;
        let (link, name) = connected(ctx, screen).await?;
        let was = std::mem::replace(&mut screen["connected"], json!(true));
        let result = action.perform(&link).await;
        if !link.alive() || was != true {
            screen["connected"] = json!(link.alive());
        }
        result.map_err(|trouble| fault(trouble, &name))
    }
}

/// What the screens keep of a failure. After some of them only pairing helps.
fn trouble(fault: &Fault) -> Value {
    json!({"title": fault.title, "message": fault.message, "setup": fault.message.ends_with(PAIR_HINT)})
}

fn trouble_row(screen: &Value, again: &str, view: &mut View) -> Value {
    let trouble = &screen["trouble"];
    let retry = view.action("Reconnect", again, Value::Null);
    kit::key(view, &["cmd"], "r");
    let pair = view.action("Set Up Apple TV", "push", setup(screen));
    let ids = if trouble["setup"] == true { [pair, retry] } else { [retry, pair] };
    ui::empty("List.EmptyView", ui::text(trouble, "title"), ui::text(trouble, "message"), &ids)
}

/// Why pairing did not work. The numbers are the reasons HomeKit gives.
fn reason(trouble: Trouble, device: &str) -> String {
    match trouble {
        Trouble::Rejected(2) => "The PIN was wrong.".into(),
        Trouble::Rejected(3) => "The Apple TV wants to wait after the last attempts. Try again in a minute, or restart it.".into(),
        Trouble::Rejected(4) => "The Apple TV is paired with too many devices. Remove one in its settings.".into(),
        Trouble::Rejected(5) => "There were too many attempts. Restart the Apple TV.".into(),
        Trouble::Rejected(6 | 7) => "The Apple TV cannot pair right now. Another device may be pairing with it.".into(),
        Trouble::Rejected(code) => format!("The Apple TV refused to pair (code {code})."),
        other => fault(other, device).message,
    }
}

impl App for Remote {
    fn home(&self, _: &Value) -> Value {
        let ticket = TICKETS.fetch_add(1, Ordering::Relaxed);
        match self.command.as_str() {
            "setup" => kit::listing("setup", json!({"ticket": ticket})),
            "launch-app" => kit::listing("apps", json!({"ticket": ticket})),
            _ => json!({"kind": "remote", "ticket": ticket, "live": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match ui::text(screen, "kind") {
            "remote" => self.load_remote(ctx, screen).await,
            "apps" => self.load_apps(ctx, screen).await,
            "setup" => self.load_setup(ctx, screen).await,
            "pair" => self.load_pin(screen).await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match ui::text(screen, "kind") {
            "remote" => self.draw_remote(screen, view),
            "apps" => self.draw_apps(screen, view),
            "setup" => self.draw_setup(screen, view),
            "pair" => self.draw_pin(screen, view),
            "add" => {
                let children = vec![
                    kit::describe("", "For networks where the search finds nothing, such as with a VPN or a divided Wi-Fi. The Apple TV shows its address under Settings > Network."),
                    kit::field("TextField", "address", "IP Address", screen, json!(""), json!({"placeholder": "192.168.1.42"})),
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Living Room"})),
                    kit::field("TextField", "port", "Companion Port", screen, json!(""), json!({"placeholder": "49152", "info": "The Apple TV chooses this port and may change it when it restarts. The search finds it by itself; an entry made here works as long as the port stays the same."})),
                ];
                Page::new("Add Apple TV by IP", kit::form(children, vec![view.submit("Continue to Pairing", "add", Value::Null)]))
            }
            _ => {
                let children = vec![
                    kit::describe("", "The text goes into the field that has the focus on the Apple TV. Go to a search box there first."),
                    kit::field("TextField", "text", "Text", screen, json!(""), json!({"placeholder": "rick and morty"})),
                ];
                Page::new("Type Text on Apple TV", kit::form(children, vec![view.submit("Send Text", "send", Value::Null)]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "press" => {
                self.press(ctx, data.as_str().unwrap_or_default(), screen).await?;
                Ok(After::Stay)
            }
            // Typed characters are presses, as many as came at once.
            "keys" => {
                for id in data.as_str().unwrap_or_default().chars().take(30).filter_map(key) {
                    if id == "type" {
                        return Ok(After::Push(type_form(screen)));
                    }
                    self.press(ctx, id, screen).await?;
                }
                Ok(After::Stay)
            }
            "reconnect" => {
                let result = reconnect(ctx, screen).await;
                screen["connected"] = json!(result.is_ok());
                match result {
                    Ok((_, name)) => (screen["name"], screen["trouble"]) = (json!(name), Value::Null),
                    Err(fault) => screen["trouble"] = trouble(&fault),
                }
                Ok(After::Redraw)
            }
            "send" => {
                let text = ui::text(&payload["formValues"], "text").to_owned();
                kit::typed(screen, payload);
                let (link, name) = connected(ctx, screen).await?;
                type_text(&link, &name, &text).await?;
                kit::done("Text Sent", "")
            }
            "launch" => {
                let (link, device) = connect(ctx).await?;
                link.launch(ui::text(&data, "id")).await.map_err(|trouble| fault(trouble, &device))?;
                kit::said(&format!("Opened {}", ui::text(&data, "name")), "")
            }
            "scan" => {
                screen["devices"] = Value::Null;
                Ok(After::Reload)
            }
            "add" => self.add(payload, screen),
            "pair" => self.pair(ctx, payload, screen).await,
            _ => Err("Unknown action".into()),
        }
    }
}

/// The remote in the menu bar. Its entries do the same as words given to Ask Apple TV.
pub struct Bar;

/// What went wrong with the last click; there is no other place to say it.
static LAST: Mutex<Option<String>> = Mutex::const_new(None);

impl Source for Bar {
    const KEY: &'static str = "menubar";
    const NAME: &'static str = "Apple TV Remote";
    const EVERY: Duration = Duration::from_secs(3600);

    async fn build(ctx: &ExtensionContext, _: &Value) -> Result<Menu, String> {
        let Ok((device, _)) = paired(ctx).await else {
            let mut menu = Menu::new("Apple TV Remote");
            menu.command("Set up Apple TV", "setup");
            return Ok(menu);
        };
        let mut menu = Menu::new(&format!("Apple TV: {}", device.name));
        if let Some(error) = LAST.lock().await.as_deref() {
            menu.label(error);
        }
        menu.command(&format!("Open Full Remote ({})", device.name), "remote");
        let entries = |menu: &mut Menu, entries: &[(&str, &str)]| entries.iter().for_each(|(title, query)| menu.action(title, json!({"ask": query})));
        menu.label("Navigate");
        entries(&mut menu, &[("Up", "up"), ("Down", "down"), ("Left", "left"), ("Right", "right"), ("Select", "select"), ("Home", "home"), ("Back", "menu"), ("App Switcher", "app_switcher")]);
        menu.label("Playback");
        entries(&mut menu, &[("Play/Pause", "play_pause"), ("Control Center", "control_center"), ("Skip Forward 10s", "skip_forward"), ("Skip Back 10s", "skip_backward")]);
        menu.separator();
        if let Some(apps) = known_apps(ctx).await {
            let mut inner = Menu::default();
            apps.pairs().iter().take(12).for_each(|(id, name)| inner.action(name, json!({"ask": format!("open {id}")})));
            menu.submenu("Open App", inner);
        }
        entries(&mut menu, &[("Sleep", "sleep"), ("Wake", "wake")]);
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        let result = ask(ctx, ui::text(data, "ask"), &Value::Null).await.map_err(|fault| format!("{}: {}", fault.title, fault.message));
        *LAST.lock().await = result.as_ref().err().cloned();
        result.map(|_| ())
    }
}

/// Characters added to the search field since the last time. Whatever was deleted is no press.
fn added<'a>(before: &str, now: &'a str) -> &'a str {
    now.strip_prefix(before).unwrap_or(if before.starts_with(now) { "" } else { now })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let words = &payload["argumentValues"];
    match command {
        "remote" | "setup" | "launch-app" => {
            let app = Remote { command: command.into() };
            let top = state["stack"].as_array().and_then(|stack| stack.last()).cloned().unwrap_or_default();
            if op == "extension:dispose-session" {
                close(&top).await;
                return Ok(sdk::unchanged());
            }
            if op == "extension:search-text-changed" && top["kind"] == "remote" {
                let text = ui::bounded(ui::text(payload, "searchText"), 4000);
                let fresh = added(ui::text(&top, "typed"), &text).to_owned();
                if let Some(screen) = state["stack"].as_array_mut().and_then(|stack| stack.last_mut()) {
                    screen["typed"] = json!(text);
                }
                return kit::perform(&app, ctx, "keys".into(), json!(fresh), payload, state).await;
            }
            kit::serve(&app, ctx, op, payload, state).await
        }
        _ if op != "extension:run-command" => Ok(sdk::unchanged()),
        "menubar" => tray::enable::<Bar>(ctx, json!({})).await,
        _ => {
            let result = match command {
                "ask" => ask(ctx, ui::text(words, "query"), &payload["preferences"]).await,
                "type-text" => match connect(ctx).await {
                    Ok((link, device)) => type_text(&link, &device, ui::text(words, "text")).await.map(|()| "Text Sent to Apple TV".into()),
                    Err(fault) => Err(fault),
                },
                button => ask(ctx, button, &Value::Null).await,
            };
            result.map(|said| sdk::no_view(&said)).map_err(|fault| format!("{}: {}", fault.title, fault.message))
        }
    }
}

/// Ends what belongs to a view that is gone.
async fn close(screen: &Value) {
    let owner = ticket(screen);
    let mut remote = REMOTE.lock().await;
    if remote.as_ref().is_some_and(|(ticket, _, _)| *ticket == owner) {
        *remote = None;
    }
    drop(remote);
    let mut pin = PIN.lock().await;
    if pin.as_ref().is_some_and(|(ticket, _)| *ticket == owner) {
        *pin = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_wishes() {
        for (query, expected) in [
            ("Volume UP", Wish::Do("volume_up")), ("app-switcher", Wish::Do("app_switcher")), ("back", Wish::Do("menu")), ("skip-back", Wish::Do("skip_backward")), ("turn  off", Wish::Do("sleep")),
            ("skip", Wish::Do("next")), ("play", Wish::Do("play")), ("skip 30", Wish::Skip(30.0)), ("Skip back 15", Wish::Skip(-15.0)), ("skip forward 5", Wish::Skip(5.0)),
            ("type Привет Мир 🙂", Wish::Type("Привет Мир 🙂")), ("What's playing?", Wish::Playing), ("what is on", Wish::Playing), ("what’s on", Wish::Playing),
            ("play Rick and Morty on Netflix", Wish::Play("Rick and Morty", Some("Netflix"))), ("watch Дюна", Wish::Play("Дюна", None)),
            ("play Мастер on Кинопоиск", Wish::Play("Мастер on Кинопоиск", None)), ("play Life on Mars on Apple TV+", Wish::Play("Life", Some("Mars on Apple TV+"))),
            ("open Netflix", Wish::Open("Netflix")), ("GO TO youtube", Wish::Open("youtube")), ("netflix", Wish::Open("netflix")), ("open youtube://x/Y", Wish::Link("youtube://x/Y")),
        ] {
            assert_eq!(wish(query), Some(expected), "{query}");
        }
        for query in ["", "привет", "opening hours", "skip two", "type", "🙂"] {
            assert_eq!(wish(query), None, "{query}");
        }
    }

    #[test]
    fn every_command_has_its_action() {
        for command in ["play-pause", "home", "up", "down", "left", "right", "select", "back", "volume-up", "volume-down", "skip-forward", "skip-back", "context-menu", "app-switcher", "control-center", "sleep", "wake", "screensaver"] {
            assert!(Action::find(command).is_some(), "{command}");
        }
        assert!(CELLS.iter().flatten().all(|cell| cell.id == "type" || Action::find(cell.id).is_some_and(|action| action.id == cell.id)));
        assert!(WITH_ALT.iter().all(|(id, _, _)| Action::find(id).is_some()));
    }

    #[test]
    fn characters_are_keys() {
        assert_eq!([key('W'), key('k'), key(' '), key('+'), key('t'), key('я'), key('z')], [Some("up"), Some("up"), Some("play_pause"), Some("volume_up"), Some("type"), None, None]);
        assert_eq!([added("ww", "wwd"), added("wwd", "ww"), added("ww", "ww"), added("ww", "d"), added("", "🙂")], ["d", "", "", "d", "🙂"]);
        assert_eq!((hint(" "), hint("wk"), hint("[")), ("Space".into(), "W".into(), "[".into()));
    }
}
