//! What all LocalSend commands share: the receive server and who needs it, transfers that wait
//! or arrive, known devices, and the tray menu.
use super::{
    net::{self, Config, Identity, Peer},
    server::{self, Incoming, Pending},
};
use crate::shared;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{atomic::AtomicU64, Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{oneshot, watch};

pub const STORE: &str = "localsend";
pub const TRAY: &str = "localsend-status";
const HISTORY: usize = 50;

struct Running {
    config: Config,
    stop: watch::Sender<bool>,
    stopped: oneshot::Receiver<()>,
}

#[derive(Default)]
pub struct Hub {
    /// Lives as long as the process; its task scope owns the server.
    root: Option<ExtensionContext>,
    pub config: Option<Config>,
    running: Option<Running>,
    pub error: Option<String>,
    owners: BTreeSet<String>,
    views: HashMap<String, ExtensionContext>,
    tray: Option<Value>,
    pub pending: HashMap<String, Pending>,
    pub incoming: HashMap<String, Incoming>,
    pub devices: Vec<Peer>,
    pub favorites: Vec<Peer>,
    pub recents: Vec<Peer>,
    quick: Option<String>,
    /// Device discovery and sending belong to one open command each, named by its session.
    pub searches: HashMap<String, Search>,
    pub sending: HashMap<String, Arc<Sending>>,
    last_progress: Option<Instant>,
}

#[derive(Default)]
pub struct Search {
    pub active: bool,
    pub error: Option<String>,
}

pub struct Sending {
    /// `3 files (12 MB) to Phone`
    pub title: String,
    pub total: AtomicU64,
    pub sent: Arc<AtomicU64>,
    /// Empty while it runs.
    pub outcome: OnceLock<Result<String, String>>,
    pub cancel: watch::Sender<bool>,
}

pub fn hub() -> MutexGuard<'static, Hub> {
    static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();
    HUB.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starting and stopping never overlap.
fn lifecycle() -> &'static tokio::sync::Mutex<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &LOCK
}

fn peers(list: &Value) -> Vec<Peer> {
    let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter().filter_map(|peer| serde_json::from_value(peer.clone()).ok()).collect()
}

impl Hub {
    pub fn quick_save(&self) -> String {
        let preference = self.config.as_ref().map(|c| c.quick_save.clone());
        self.quick.clone().or(preference).unwrap_or_else(|| "off".into())
    }

    pub fn folder(&self) -> Option<PathBuf> {
        self.config.as_ref().map(|c| c.folder.clone())
    }

    /// The port, while the server runs.
    pub fn port(&self) -> Option<u16> {
        self.running.as_ref().map(|r| r.config.port)
    }

    /// Every view shows the new state, and so does the tray.
    pub fn changed() {
        let (views, tray) = {
            let hub = hub();
            let views: Vec<_> = hub.views.values().cloned().collect();
            (views, hub.root.clone().filter(|_| hub.tray.is_some()))
        };
        for view in views {
            let _ = view.invalidate();
        }
        if let Some(root) = tray {
            let ctx = root.clone();
            let _ = root.spawn(async move { drop(show_tray(&ctx).await) });
        }
    }

    /// Like `changed`, for updates that come with every network packet.
    pub fn progress() {
        let views: Vec<_> = {
            let mut hub = hub();
            if hub.last_progress.is_some_and(|last| last.elapsed() < Duration::from_millis(500)) {
                return;
            }
            hub.last_progress = Some(Instant::now());
            hub.views.values().cloned().collect()
        };
        for view in views {
            let _ = view.invalidate();
        }
    }

    pub fn failed(message: &str) {
        hub().error = Some(message.to_owned());
        Self::changed();
    }

    /// A system notification, for when only the tray menu is there to see a transfer.
    pub fn notify(title: &str, body: &str) {
        let root = {
            let hub = hub();
            hub.root.clone().filter(|_| hub.tray.is_some() && hub.views.is_empty())
        };
        if let Some(root) = root {
            let ctx = root.clone();
            let message = json!({"id": format!("localsend-{}", net::random_id()), "title": title, "body": body});
            let _ = root.spawn(async move { drop(ctx.host("host.notifications.show", message).await) });
        }
    }

    pub fn found(peer: Peer) {
        {
            let mut hub = hub();
            hub.devices.retain(|known| known.fingerprint != peer.fingerprint);
            hub.devices.insert(0, peer);
            hub.devices.truncate(100);
        }
        Self::changed();
    }

    /// Adds a saved file to the list of received files.
    pub async fn remember(path: &Path, size: u64) {
        let Some(root) = hub().root.clone() else { return };
        let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let entry = json!({"path": path.to_string_lossy(), "name": name, "size": size, "at": at});
        let saved = sdk::update_store(&root, STORE, move |store| {
            let mut history = store["history"].as_array().cloned().unwrap_or_default();
            history.insert(0, entry);
            history.truncate(HISTORY);
            store["history"] = json!(history);
            Ok(())
        });
        let _ = saved.await;
    }
}

pub fn set_root(ctx: &ExtensionContext) {
    hub().root = Some(ctx.clone());
}

/// Reads the preferences and the saved devices. Every command starts with this.
pub async fn load(ctx: &ExtensionContext, preferences: &Value) -> Result<Config, String> {
    let config = Config::read(preferences)?;
    let store = sdk::read_store(ctx, STORE).await?;
    let mut hub = hub();
    hub.config = Some(config.clone());
    (hub.favorites, hub.recents) = (peers(&store["favorites"]), peers(&store["recents"]));
    hub.quick = store["quickSave"].as_str().map(str::to_owned);
    Ok(config)
}

pub fn watch_view(ctx: &ExtensionContext, session: &str) {
    hub().views.insert(session.to_owned(), ctx.clone());
}

async fn stop_running() {
    let running = {
        let mut hub = hub();
        hub.pending.clear();
        let sessions: Vec<_> = hub.incoming.keys().cloned().collect();
        for session in sessions {
            server::stop_transfer(&mut hub, &session);
        }
        hub.running.take()
    };
    if let Some(running) = running {
        running.stop.send_replace(true);
        let _ = running.stopped.await;
    }
}

/// Keeps the receive server running until `release` is called for the same owner.
pub async fn own(owner: &str) -> Result<(), String> {
    let _guard = lifecycle().lock().await;
    let (root, config) = {
        let hub = hub();
        (hub.root.clone().ok_or("Not ready")?, hub.config.clone().ok_or("Not ready")?)
    };
    // The folder and Quick Save are read for each transfer, so they need no restart.
    let essential = |config: &Config| {
        let mut config = config.clone();
        (config.folder, config.quick_save, config.receive) = (PathBuf::new(), String::new(), false);
        config
    };
    let same = hub().running.as_ref().is_some_and(|r| essential(&r.config) == essential(&config));
    if !same {
        stop_running().await;
        let identity = Identity::load(&root).await?;
        let work = match server::start(&config, &identity).await {
            Ok(work) => work,
            Err(error) => {
                hub().error = Some(error.clone());
                return Err(error);
            }
        };
        let (stop, mut stopping) = watch::channel(false);
        let (finished, stopped) = oneshot::channel();
        root.spawn(async move {
            tokio::select! {
                _ = stopping.wait_for(|stop| *stop) => {}
                _ = work => {}
            }
            let _ = finished.send(());
        })?;
        hub().running = Some(Running { config, stop, stopped });
    }
    let mut hub = hub();
    hub.error = None;
    hub.owners.insert(owner.to_owned());
    Ok(())
}

pub async fn release(owner: &str) {
    let _guard = lifecycle().lock().await;
    let idle = {
        let mut hub = hub();
        hub.owners.remove(owner);
        hub.owners.is_empty()
    };
    if idle {
        stop_running().await;
    }
}

/// Stops the server for everyone, because the user asked for exactly that.
pub async fn stop_all() {
    let _guard = lifecycle().lock().await;
    hub().owners.clear();
    stop_running().await;
}

pub fn forget_view(session: &str) {
    let mut hub = hub();
    hub.views.remove(session);
    hub.searches.remove(session);
    hub.sending.remove(session);
}

pub fn decide(id: &str, accept: bool) -> bool {
    let decide = hub().pending.get_mut(id).and_then(|pending| pending.decide.take());
    decide.is_some_and(|decide| decide.send(accept).is_ok())
}

pub async fn toggle_favorite(ctx: &ExtensionContext, peer: Peer) -> Result<bool, String> {
    let same = |known: &Peer, peer: &Peer| known.fingerprint == peer.fingerprint;
    let added = !hub().favorites.iter().any(|known| same(known, &peer));
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut list = peers(&store["favorites"]);
        list.retain(|known| !same(known, &peer));
        if added {
            list.insert(0, peer);
        }
        store["favorites"] = json!(list);
        Ok(())
    })
    .await?;
    hub().favorites = peers(&store["favorites"]);
    Ok(added)
}

pub async fn remember_peer(ctx: &ExtensionContext, peer: Peer) {
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut list = peers(&store["recents"]);
        list.retain(|known| known.fingerprint != peer.fingerprint);
        list.insert(0, peer);
        list.truncate(10);
        store["recents"] = json!(list);
        Ok(())
    })
    .await;
    if let Ok(store) = store {
        hub().recents = peers(&store["recents"]);
    }
}

fn tray_items() -> Vec<Value> {
    let hub = hub();
    let open = |command: &str, title: &str| json!({"id": command, "title": title, "commandName": command});
    let line = |id: &str| json!({"id": id, "title": "", "kind": "separator"});
    let label = |id: &str, title: &str| json!({"id": id, "title": title, "kind": "section"});
    let mut items = vec![];
    if !hub.pending.is_empty() {
        let title = format!("Review {}", shared::plural(hub.pending.len(), "incoming transfer"));
        items.push(json!({"id": "review", "title": title, "commandName": "receive"}));
        items.push(line("line-0"));
    }
    items.extend([
        open("send-files", "Send Files"),
        open("send-media", "Send Media"),
        open("send-text", "Send Text"),
        open("send-clipboard", "Send Clipboard"),
        open("send-folder", "Send Folder"),
        open("receive", "Receive"),
        open("discover-devices", "Discover Devices"),
        line("line-1"),
    ]);
    if let Some(config) = &hub.config {
        for (index, text) in config.summary().into_iter().enumerate() {
            items.push(label(&format!("device-{index}"), text));
        }
    }
    let address = net::local_ip().map_or_else(|| "Not connected to a network".into(), |ip| format!("IP address {ip}"));
    items.extend([label("address", &address), line("line-2")]);
    let mode = hub.quick_save();
    let modes = [("off", "Off, ask every time"), ("favorites", "Favorites only"), ("on", "On, accept from everyone")];
    let modes: Vec<_> = modes
        .iter()
        .map(|(key, title)| json!({"id": format!("quick-{key}"), "title": title, "checked": mode == *key}))
        .collect();
    items.push(json!({"id": "quick", "title": "Quick Save", "kind": "submenu", "items": modes}));
    let background = hub.owners.contains(TRAY);
    items.push(json!({"id": "background", "title": "Receive in the Background", "checked": background}));
    items.extend([
        line("line-3"),
        json!({"id": "settings", "title": "Settings"}),
        json!({"id": "hide", "title": "Hide This Menu"}),
    ]);
    items
}

async fn show_tray(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx
        .host(
            "host.tray.set",
            json!({"resourceId": TRAY, "tooltip": "LocalSend", "icon": "resources/icon.png", "items": tray_items()}),
        )
        .await?;
    ui::checked(reply, "Tezbar could not show the LocalSend menu").map(drop)
}

/// Shows the tray menu and keeps it after the command closes and after a restart.
pub async fn activate_tray(ctx: &ExtensionContext, preferences: &Value) -> Result<(), String> {
    let config = load(ctx, preferences).await?;
    hub().tray = Some(preferences.clone());
    let store = sdk::read_store(ctx, STORE).await?;
    let shown = async {
        if store["background"].as_bool().unwrap_or(config.receive) {
            // A busy port must not hide the menu; the Receive command explains it.
            let _ = own(TRAY).await;
        }
        show_tray(ctx).await?;
        let lease = json!({"key": TRAY, "durable": true, "data": preferences});
        let reply = ctx.host("host.background.retain", lease).await?;
        if reply["retained"] != true {
            return Err("Tezbar could not keep the LocalSend menu".to_owned());
        }
        Ok(())
    };
    let shown = shown.await;
    if shown.is_err() {
        hub().tray = None;
        release(TRAY).await;
        let _ = ctx.host("host.tray.remove", json!({"resourceId": TRAY})).await;
    }
    shown
}

/// Called when Tezbar starts and the menu was visible before.
pub fn restore_tray(params: &Value) -> CoreResult {
    if params["key"] != TRAY {
        return Err("Unknown background item".into());
    }
    let root = hub().root.clone().ok_or("Not ready")?;
    let (ctx, preferences) = (root.clone(), params["data"].clone());
    root.spawn(async move { drop(activate_tray(&ctx, &preferences).await) })?;
    Ok(json!(true))
}

pub async fn set_quick_save(ctx: &ExtensionContext, mode: &str) -> Result<bool, String> {
    if mode == "on" {
        let message = "Every device on your network could then save files on this computer without asking.";
        if !shared::confirm(ctx, "Accept files from everyone?", message, "Accept from Everyone").await? {
            return Ok(false);
        }
    }
    let value = mode.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        store["quickSave"] = json!(value);
        Ok(())
    })
    .await?;
    hub().quick = Some(mode.to_owned());
    Hub::changed();
    Ok(true)
}

pub async fn tray_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != TRAY {
        return Err("Unknown menu".into());
    }
    match ui::text(params, "actionId") {
        "settings" => return shared::settings(ctx).await,
        "hide" => {
            hub().tray = None;
            release(TRAY).await;
            ctx.host("host.tray.remove", json!({"resourceId": TRAY})).await?;
            ctx.host("host.background.release", json!({"key": TRAY})).await?;
        }
        "background" => {
            let on = !hub().owners.contains(TRAY);
            if on {
                own(TRAY).await?;
            } else {
                release(TRAY).await;
            }
            sdk::update_store(ctx, STORE, move |store| {
                store["background"] = json!(on);
                Ok(())
            })
            .await?;
            show_tray(ctx).await?;
        }
        action => {
            let mode = action.strip_prefix("quick-").filter(|mode| ["off", "favorites", "on"].contains(mode));
            set_quick_save(ctx, mode.ok_or("Unknown menu item")?).await?;
        }
    }
    Ok(sdk::unchanged())
}
