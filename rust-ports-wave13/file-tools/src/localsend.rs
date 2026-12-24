//! LocalSend: sends files, folders and text to nearby devices and receives files from them.
mod hub;
mod net;
mod server;

use crate::shared;
use hub::{hub, Hub, Search, Sending, STORE};
use net::{Config, Identity, Outgoing, Peer};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, SystemTime},
};
use tempfile::TempPath;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::watch;

const KINDS: &[(&str, &str, &str)] = &[
    ("send-files", "Send Files", "Any files on this computer"),
    ("send-media", "Send Media", "Pictures and videos"),
    ("send-text", "Send Text", "Something you type"),
    ("send-clipboard", "Send Clipboard", "The text you copied last"),
    ("send-folder", "Send Folder", "A whole folder, packed as a ZIP file"),
];

fn is_media(path: &Path) -> bool {
    mime_guess::from_path(path).first().is_some_and(|mime| matches!(mime.type_().as_str(), "image" | "video"))
}

// ---- Views ----

fn menu(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = KINDS.iter().map(|(kind, title, subtitle)| {
        let ids = vec![view.action(title, "choose", *kind)];
        ui::list_item(kind, title, subtitle, None, ids)
    });
    let rows = rows.collect();
    shared::finish(view, state, "Send with LocalSend", ui::node("List", json!({"searchBarPlaceholder": "What do you want to send?"}), rows))
}

fn problem(state: &mut Value, title: &str, message: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.action("Try Again", "again", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let markdown = format!("# {title}\n\n{}", ui::escape_markdown(message));
    let mut props = json!({"markdown": markdown, "actionIds": actions});
    if state["menu"] == true {
        props["backActionId"] = json!(view.callback("menu", Value::Null));
    }
    shared::finish(view, state, "LocalSend", ui::node("Detail", props, vec![]))
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Choose Device", "submit", Value::Null);
    let kind = ui::text(state, "kind").to_owned();
    let picked = state["picked"].clone();
    let (title, _) = KINDS.iter().find(|k| k.0 == kind).map_or(("LocalSend", ""), |k| (k.1, k.2));
    let main = match kind.as_str() {
        "send-text" => ui::node("Form.TextArea", json!({"id": "text", "title": "Text", "defaultValue": state["content"]["text"]}), vec![]),
        // The app's file picker cannot choose folders.
        "send-folder" => ui::node(
            "Form.TextField",
            json!({"id": "folder", "title": "Folder", "defaultValue": picked[0], "placeholder": "Full path of the folder"}),
            vec![],
        ),
        _ => ui::node(
            "Form.FilePicker",
            json!({"id": "files", "title": if kind == "send-media" { "Pictures and Videos" } else { "Files" },
                   "defaultValue": picked, "allowMultipleSelection": true}),
            vec![],
        ),
    };
    let pin = ui::node("Form.PasswordField", json!({"id": "pin", "title": "PIN", "placeholder": "Only if the other device asks for one"}), vec![]);
    let mut props = json!({"actionIds": [submit]});
    if state["menu"] == true {
        props["backActionId"] = json!(view.callback("menu", Value::Null));
    }
    shared::finish(view, state, title, ui::node("Form", props, vec![main, pin]))
}

/// Everything known about nearby devices: favourites, then found ones, then earlier receivers.
fn known_devices() -> Vec<(&'static str, Vec<Peer>)> {
    let hub = hub();
    let current = |peer: &Peer| hub.devices.iter().find(|d| d.fingerprint == peer.fingerprint).unwrap_or(peer).clone();
    let among = |list: &[Peer], peer: &Peer| list.iter().any(|known| known.fingerprint == peer.fingerprint);
    let favorites = hub.favorites.iter().map(current).collect();
    let nearby = hub.devices.iter().filter(|p| !among(&hub.favorites, p)).cloned().collect();
    let earlier = hub.recents.iter().filter(|p| !among(&hub.favorites, p) && !among(&hub.devices, p)).cloned().collect();
    vec![("Favorites", favorites), ("Nearby", nearby), ("Used before", earlier)]
}

fn devices(state: &mut Value, session: &str) -> Value {
    let mut view = ui::View::default();
    let label = state["content"]["label"].as_str().map(str::to_owned);
    let (searching, error) = hub().searches.get(session).map_or((false, None), |s| (s.active, s.error.clone()));
    let again = view.action("Discover Again", "discover", Value::Null);
    let add = view.action("Add Device by IP Address", "address", Value::Null);
    let mut sections = vec![];
    for (title, peers) in known_devices() {
        let favorite = title == "Favorites";
        let rows: Vec<_> = peers
            .iter()
            .map(|peer| {
                let data = json!(peer);
                let mut ids = vec![];
                if label.is_some() {
                    ids.push(view.action("Send", "send", data.clone()));
                }
                ids.push(view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", data.clone()));
                ids.push(view.action("Copy IP Address", "copy", peer.ip.to_string()));
                ids.push(view.action("Refresh Device Info", "lookup", data));
                ids.extend([again.clone(), add.clone()]);
                let safety = if peer.https { "encrypted" } else { "not encrypted" };
                let accessory = format!("{}, {safety}, v{}", peer.ip, peer.version);
                ui::list_item(&peer.fingerprint, &peer.alias, &peer.model, Some(&accessory), ids)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        let (title, message) = match (&error, searching) {
            (Some(error), _) => ("Could not search the network", error.as_str()),
            (None, true) => ("Looking for devices", "Open LocalSend on the other device."),
            (None, false) => ("No devices found", "Open LocalSend on a device in the same network, or add it by its IP address."),
        };
        sections.push(ui::empty("List.EmptyView", title, message, &[again, add]));
    }
    let title = label.map_or_else(|| "Nearby Devices".to_owned(), |label| format!("Send {label}"));
    let mut props = json!({"isLoading": searching, "searchBarPlaceholder": "Filter devices"});
    if !state["content"].is_null() && (state["menu"] == true || state["kind"] != "send-clipboard") {
        props["backActionId"] = json!(view.callback("form", Value::Null));
    }
    shared::finish(view, state, &title, ui::node("List", props, sections))
}

fn address_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Add Device", "add", Value::Null);
    let field = ui::node(
        "Form.TextField",
        json!({"id": "address", "title": "IP Address", "placeholder": "192.168.1.20 or 192.168.1.20:53317"}),
        vec![],
    );
    let root = ui::node("Form", json!({"actionIds": [submit], "backActionId": view.callback("devices", Value::Null)}), vec![field]);
    shared::finish(view, state, "Add Device", root)
}

fn sending(state: &mut Value, job: &Sending) -> Value {
    let mut view = ui::View::default();
    let (heading, text, action) = match job.outcome.get() {
        None => {
            let (sent, total) = (job.sent.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
            let text = if sent == 0 {
                "Waiting for the other device to accept. Keep this window open.".to_owned()
            } else {
                let percent = (sent as f64 / total.max(1) as f64 * 100.0).min(100.0);
                format!("{percent:.0}% sent, {} of {}. Keep this window open.", shared::size(sent), shared::size(total))
            };
            ("Sending", text, view.action("Cancel", "cancel", Value::Null))
        }
        Some(Ok(text)) => ("Sent", text.clone(), view.action("Send to Another Device", "devices", Value::Null)),
        Some(Err(text)) => ("Not sent", text.clone(), view.action("Back to Devices", "devices", Value::Null)),
    };
    let markdown = format!("# {heading}\n\n**{}**\n\n{}", ui::escape_markdown(&job.title), ui::escape_markdown(&text));
    let mut props = json!({"markdown": markdown, "actionIds": [action], "isLoading": job.outcome.get().is_none()});
    if job.outcome.get().is_some() {
        props["backActionId"] = json!(view.callback("devices", Value::Null));
    }
    shared::finish(view, state, "LocalSend", ui::node("Detail", props, vec![]))
}

fn names(files: &[(String, u64)]) -> String {
    let shown: Vec<_> = files.iter().take(3).map(|f| f.0.as_str()).collect();
    let more = if files.len() > 3 { format!(" and {} more", files.len() - 3) } else { String::new() };
    format!("{}{more}", shown.join(", "))
}

fn when(seconds: u64) -> String {
    let time = chrono::DateTime::from_timestamp(i64::try_from(seconds).unwrap_or(0), 0).unwrap_or_default();
    time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
}

async fn received(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let history = sdk::read_store(ctx, STORE).await?["history"].as_array().cloned().unwrap_or_default();
    let history = shared::blocking(move || {
        Ok(history.into_iter().filter(|f| Path::new(ui::text(f, "path")).is_file()).collect::<Vec<_>>())
    })
    .await?;
    let mut view = ui::View::default();
    let hub = hub();
    let port = hub.port();
    let folder = hub.folder().unwrap_or_default().to_string_lossy().into_owned();
    let toggle = if port.is_some() { view.action("Stop Server", "stop", Value::Null) } else { view.action("Start Server", "start", Value::Null) };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let status = match (port, &hub.error) {
        (Some(port), None) => format!("Ready on port {port}, saving to {folder}"),
        (Some(port), Some(error)) => format!("Ready on port {port}. Last problem: {error}"),
        (None, Some(error)) => error.clone(),
        (None, None) => "Other devices cannot send files to this computer now".into(),
    };
    let ids = vec![
        toggle.clone(),
        view.action("Open Download Folder", "open", folder.as_str()),
        refresh.clone(),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let accessory = if port.is_some() { "On" } else { "Off" };
    let mut sections = vec![ui::section("Server", vec![ui::list_item("server", "Receive Server", &status, Some(accessory), ids)])];
    let mut pending: Vec<_> = hub.pending.iter().collect();
    pending.sort_by_key(|(_, transfer)| transfer.at);
    if !pending.is_empty() {
        let rows = pending.iter().map(|(id, transfer)| {
            let ids = vec![
                view.action("Accept", "accept", id.as_str()),
                view.action("Reject", "reject", id.as_str()),
                refresh.clone(),
            ];
            let bytes = transfer.files.iter().fold(0_u64, |sum, file| sum.saturating_add(file.1));
            let accessory = format!("{}, {}, {}", shared::plural(transfer.files.len(), "file"), shared::size(bytes), transfer.ip);
            ui::list_item(id, &format!("{} wants to send", transfer.alias), &names(&transfer.files), Some(&accessory), ids)
        });
        sections.push(ui::section("Waiting for your answer", rows.collect()));
    }
    if !hub.incoming.is_empty() {
        let rows = hub.incoming.iter().map(|(id, transfer)| {
            let ids = vec![view.action("Cancel Transfer", "drop", id.as_str()), refresh.clone()];
            let percent = transfer.received as f64 / transfer.total.max(1) as f64 * 100.0;
            let (saved, all) = transfer.count();
            let subtitle = format!("{saved} of {} saved", shared::plural(all, "file"));
            ui::list_item(id, &format!("Receiving from {}", transfer.alias), &subtitle, Some(&format!("{percent:.0}%")), ids)
        });
        sections.push(ui::section("Arriving", rows.collect()));
    }
    if !history.is_empty() {
        let rows = history.iter().enumerate().map(|(index, file)| {
            let path = ui::text(file, "path");
            let ids = vec![
                view.action("Open File", "open", path),
                view.action("Show in Folder", "reveal", path),
                view.action("Copy Path", "copy", path),
                toggle.clone(),
                refresh.clone(),
            ];
            let size = shared::size(file["size"].as_u64().unwrap_or(0));
            ui::list_item(&format!("file-{index}"), ui::text(file, "name"), &size, Some(&when(file["at"].as_u64().unwrap_or(0))), ids)
        });
        sections.push(ui::section("Received files", rows.collect()));
    }
    drop(hub);
    Ok(shared::finish(view, state, "Receive with LocalSend", ui::node("List", json!({"searchBarPlaceholder": "Filter received files"}), sections)))
}

// ---- Sending ----

/// Packs a folder. Links are left out, so nothing outside the folder can slip in.
fn pack(folder: &Path, temp: &Path) -> Result<TempPath, String> {
    let failed = |e: io::Error| format!("The folder could not be packed: {e}");
    let file = tempfile::Builder::new().prefix("localsend-").suffix(".zip").tempfile_in(temp).map_err(failed)?;
    let (handle, path) = file.into_parts();
    let mut archive = zip::ZipWriter::new(io::BufWriter::new(handle));
    // Files stay uncompressed: on a local network packing would take longer than sending.
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
    let top = folder.file_name().map_or_else(|| "folder".into(), |n| n.to_string_lossy().into_owned());
    let mut waiting = vec![(folder.to_path_buf(), top)];
    let mut count = 0;
    while let Some((path, name)) = waiting.pop() {
        count += 1;
        if count > 200_000 {
            return Err("The folder holds too many files to send".into());
        }
        let kind = fs::symlink_metadata(&path).map_err(failed)?.file_type();
        if kind.is_dir() {
            archive.add_directory(format!("{name}/"), options).map_err(|e| failed(e.into()))?;
            for entry in fs::read_dir(&path).map_err(failed)? {
                let entry = entry.map_err(failed)?;
                waiting.push((entry.path(), format!("{name}/{}", entry.file_name().to_string_lossy())));
            }
        } else if kind.is_file() {
            archive.start_file(name, options).map_err(|e| failed(e.into()))?;
            io::copy(&mut fs::File::open(&path).map_err(failed)?, &mut archive).map_err(failed)?;
        }
    }
    archive.finish().map_err(|e| failed(e.into()))?.flush().map_err(failed)?;
    Ok(path)
}

fn outgoing(path: PathBuf, name: String) -> Result<Outgoing, String> {
    let size = fs::metadata(&path).ok().filter(fs::Metadata::is_file).map(|m| m.len());
    let size = size.ok_or_else(|| format!("{name} can no longer be found"))?;
    let mime = mime_guess::from_path(&name).first_or_octet_stream().to_string();
    Ok(Outgoing { path, name, size, mime, preview: None })
}

/// The files to send. A temporary file, if one was needed, lives as long as the second value.
fn prepare(content: &Value, temp: &Path) -> Result<(Vec<Outgoing>, Option<TempPath>), String> {
    if let Some(text) = content["text"].as_str() {
        let mut file = tempfile::Builder::new().prefix("localsend-").suffix(".txt").tempfile_in(temp).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).and_then(|()| file.flush()).map_err(|e| format!("The text could not be prepared: {e}"))?;
        let path = file.into_temp_path();
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut entry = outgoing(path.to_path_buf(), format!("text-{stamp}.txt"))?;
        entry.preview = Some(ui::bounded(text, 64 * 1024));
        return Ok((vec![entry], Some(path)));
    }
    if let Some(folder) = content["folder"].as_str().map(Path::new) {
        let path = pack(folder, temp)?;
        let name = folder.file_name().map_or_else(|| "folder".into(), |n| n.to_string_lossy().into_owned());
        return Ok((vec![outgoing(path.to_path_buf(), format!("{name}.zip"))?], Some(path)));
    }
    let files = shared::strings(&content["files"]).into_iter().map(|path| {
        let path = PathBuf::from(path);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        outgoing(path, name)
    });
    Ok((files.collect::<Result<_, _>>()?, None))
}

async fn transfer(ctx: &ExtensionContext, config: Config, peer: &Peer, content: Value, pin: &str, job: &Sending) -> Result<String, String> {
    let temp = ctx.paths.temp_dir.clone();
    let (files, _temp) = shared::blocking(move || {
        fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
        prepare(&content, &temp)
    })
    .await?;
    job.total.store(files.iter().map(|f| f.size).sum(), Ordering::Relaxed);
    let identity = Identity::load(ctx).await?;
    let count = net::send(peer, &config.info(&identity), &files, pin, &job.sent).await?;
    hub::remember_peer(ctx, peer.clone()).await;
    Ok(if count == files.len() {
        format!("{} received everything.", peer.alias)
    } else {
        format!("{} accepted {count} of {}.", peer.alias, shared::plural(files.len(), "file"))
    })
}

async fn start_sending(ctx: &ExtensionContext, session: &str, state: &mut Value, config: Config, peer: Peer) -> CoreResult {
    let label = ui::text(&state["content"], "label").to_owned();
    let warning = if peer.https { "" } else { "\nThe connection to this device is not encrypted." };
    let question = format!("Send {label} to {}?", peer.alias);
    if !shared::confirm(ctx, &question, &format!("Device {} at {}.{warning}", peer.model, peer.ip), "Send").await? {
        return Ok(sdk::unchanged());
    }
    let job = Arc::new(Sending {
        title: format!("{label} to {}", peer.alias),
        total: AtomicU64::new(0),
        sent: Arc::default(),
        outcome: OnceLock::new(),
        cancel: watch::channel(false).0,
    });
    hub().sending.insert(session.to_owned(), job.clone());
    state["screen"] = json!("sending");
    let (content, pin) = (state["content"].clone(), ui::text(state, "pin").to_owned());
    ctx.spawn({
        let (ctx, job) = (ctx.clone(), job.clone());
        async move {
            let mut cancel = job.cancel.subscribe();
            let repaint = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let _ = ctx.invalidate();
                }
            };
            let outcome = tokio::select! {
                biased;
                _ = cancel.wait_for(|stop| *stop) => Err("You cancelled the transfer.".into()),
                outcome = transfer(&ctx, config, &peer, content, &pin, &job) => outcome,
                () = repaint => return,
            };
            let _ = job.outcome.set(outcome);
            let _ = ctx.invalidate();
        }
    })?;
    Ok(sending(state, &job))
}

fn search(ctx: &ExtensionContext, session: &str, config: &Config) -> Result<(), String> {
    {
        let mut hub = hub();
        let search = hub.searches.entry(session.to_owned()).or_default();
        if search.active {
            return Ok(());
        }
        *search = Search { active: true, error: None };
    }
    let (work, session, config) = (ctx.clone(), session.to_owned(), config.clone());
    ctx.spawn(async move {
        let result = async {
            let identity = Identity::load(&work).await?;
            net::discover(&config, &identity, &Hub::found).await
        };
        let error = result.await.err();
        if let Some(search) = hub().searches.get_mut(&session) {
            *search = Search { active: false, error };
        }
        let _ = work.invalidate();
    })
}

/// Checks the form and describes what will be sent.
fn read_form(kind: &str, values: &Value) -> Result<Value, String> {
    match kind {
        "send-text" => {
            let text = ui::text(values, "text");
            if text.trim().is_empty() {
                return Err("Enter some text first".into());
            }
            Ok(json!({"text": text, "label": "text"}))
        }
        "send-folder" => {
            let folder = shared::expand_home(ui::text(values, "folder"));
            if !folder.is_absolute() || !folder.is_dir() {
                return Err("Enter the full path of an existing folder".into());
            }
            let name = folder.file_name().map_or_else(|| folder.to_string_lossy(), |n| n.to_string_lossy());
            let label = format!("folder {name}");
            Ok(json!({"folder": folder, "label": label}))
        }
        _ => {
            let files = shared::strings(&values["files"]);
            if files.is_empty() || files.len() > 500 {
                return Err(if files.is_empty() { "Choose at least one file" } else { "Send at most 500 files at a time" }.into());
            }
            let mut bytes = 0;
            for file in &files {
                let path = Path::new(file);
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let info = fs::metadata(path).ok().filter(fs::Metadata::is_file).ok_or_else(|| format!("{name} is not a file that exists"))?;
                if kind == "send-media" && !is_media(path) {
                    return Err(format!("{name} is not a picture or video. Use Send Files for it."));
                }
                bytes += info.len();
            }
            let label = format!("{} ({})", shared::plural(files.len(), "file"), shared::size(bytes));
            Ok(json!({"files": files, "label": label}))
        }
    }
}

/// The first screen of a sending command.
async fn open_kind(ctx: &ExtensionContext, session: &str, state: &mut Value, config: &Config, kind: &str) -> CoreResult {
    (state["kind"], state["screen"], state["content"]) = (json!(kind), json!("form"), Value::Null);
    match kind {
        "send-clipboard" => {
            let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
            let text = shared::strings(&reply).into_iter().next().unwrap_or_default();
            if text.trim().is_empty() {
                return Ok(problem(state, "The clipboard has no text", "Copy some text, then try again. To send copied files, use Send Files."));
            }
            let label = format!("copied text ({})", shared::plural(text.chars().count(), "character"));
            state["content"] = json!({"text": text, "label": label});
            state["screen"] = json!("devices");
            search(ctx, session, config)?;
            Ok(devices(state, session))
        }
        "send-text" => Ok(form(state)),
        _ => {
            let picked = shared::selected_paths(ctx, kind == "send-folder").await;
            let kind = kind.to_owned();
            let picked = shared::blocking(move || {
                let fits = |path: &String| {
                    let path = Path::new(path);
                    match kind.as_str() {
                        "send-folder" => path.is_dir(),
                        "send-media" => path.is_file() && is_media(path),
                        _ => path.is_file(),
                    }
                };
                Ok(picked.into_iter().filter(fits).collect::<Vec<_>>())
            });
            state["picked"] = json!(picked.await?);
            Ok(form(state))
        }
    }
}

async fn render(ctx: &ExtensionContext, session: &str, state: &mut Value) -> CoreResult {
    match ui::text(state, "screen") {
        "devices" => Ok(devices(state, session)),
        "receive" => received(ctx, state).await,
        "sending" => {
            let job = hub().sending.get(session).cloned();
            Ok(job.map_or_else(sdk::unchanged, |job| sending(state, &job)))
        }
        // A form keeps what the user typed, so nothing redraws it.
        _ => Ok(sdk::unchanged()),
    }
}

async fn open(ctx: &ExtensionContext, command: &str, session: &str, state: &mut Value, config: &Config) -> CoreResult {
    match command {
        "send" => {
            *state = json!({"menu": true, "screen": "menu"});
            Ok(menu(state))
        }
        "discover-devices" => {
            state["screen"] = json!("devices");
            search(ctx, session, config)?;
            Ok(devices(state, session))
        }
        "receive" => {
            state["screen"] = json!("receive");
            // A port that is taken is shown in the list, next to the way to change it.
            let _ = hub::own(session).await;
            received(ctx, state).await
        }
        kind => open_kind(ctx, session, state, config, kind).await,
    }
}

async fn act(ctx: &ExtensionContext, command: &str, session: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = shared::route(state, payload) else {
        return render(ctx, session, state).await;
    };
    let target = data.as_str().unwrap_or_default();
    let values = &payload["formValues"];
    if verb == "settings" {
        return shared::settings(ctx).await;
    }
    let config = match hub::load(ctx, &payload["preferences"]).await {
        Ok(config) => config,
        Err(error) => return Ok(problem(state, "Check the settings", &error)),
    };
    match verb.as_str() {
        "again" if state["menu"] != true => return open(ctx, command, session, state, &config).await,
        "again" => {
            let kind = ui::text(state, "kind").to_owned();
            return open_kind(ctx, session, state, &config, &kind).await;
        }
        "menu" => {
            *state = json!({"menu": true, "screen": "menu"});
            return Ok(menu(state));
        }
        "choose" => return open_kind(ctx, session, state, &config, target).await,
        "form" => {
            if state["kind"] == "send-clipboard" {
                *state = json!({"menu": true, "screen": "menu"});
                return Ok(menu(state));
            }
            state["screen"] = json!("form");
            if let Some(files) = state["content"].get("files").cloned() {
                state["picked"] = files;
            } else if let Some(folder) = state["content"].get("folder").cloned() {
                state["picked"] = json!([folder]);
            }
            return Ok(form(state));
        }
        "submit" => {
            let (kind, values) = (ui::text(state, "kind").to_owned(), values.clone());
            state["pin"] = json!(ui::text(&values, "pin").trim());
            match shared::blocking(move || read_form(&kind, &values)).await {
                Ok(content) => state["content"] = content,
                Err(error) => return Ok(ui::toast("Check the form", &error, false)),
            }
            state["screen"] = json!("devices");
            search(ctx, session, &config)?;
        }
        "devices" => state["screen"] = json!("devices"),
        "discover" => search(ctx, session, &config)?,
        "address" => {
            state["screen"] = json!("address");
            return Ok(address_form(state));
        }
        "add" | "lookup" => {
            let found = async {
                let (ip, port) = match serde_json::from_value::<Peer>(data) {
                    Ok(peer) => (peer.ip, peer.port),
                    Err(_) => net::parse_address(ui::text(values, "address"))?,
                };
                net::lookup(ip, port).await
            };
            match found.await {
                Ok(peer) => {
                    hub().devices.retain(|known| (known.ip, known.port) != (peer.ip, peer.port));
                    Hub::found(peer);
                    state["screen"] = json!("devices");
                }
                Err(error) => return Ok(ui::toast("Device not reached", &error, false)),
            }
        }
        "favorite" => {
            let peer: Peer = serde_json::from_value(data).map_err(|_| "That device is no longer listed")?;
            hub::toggle_favorite(ctx, peer).await?;
        }
        "send" => {
            let peer: Peer = serde_json::from_value(data).map_err(|_| "That device is no longer listed")?;
            return start_sending(ctx, session, state, config, peer).await;
        }
        "cancel" => {
            let job = hub().sending.get(session).cloned();
            if let Some(job) = job {
                job.cancel.send_replace(true);
            }
        }
        "start" => {
            let _ = hub::own(session).await;
        }
        "stop" => hub::stop_all().await,
        "accept" => {
            if !hub::decide(target, true) {
                return Ok(ui::toast("Too late", "The sender has already given up", false));
            }
        }
        "reject" => {
            let sender = hub().pending.get(target).map(|pending| pending.alias.clone()).unwrap_or_default();
            if shared::confirm(ctx, "Reject this transfer?", &format!("{sender} is told that you declined."), "Reject").await? {
                hub::decide(target, false);
            }
        }
        "drop" => server::stop_transfer(&mut hub(), target),
        "open" => return shared::open_path(ctx, target).await,
        "reveal" => return shared::reveal(ctx, target).await,
        "copy" => return ui::copy_text(ctx, target, "Copied").await,
        _ => {}
    }
    render(ctx, session, state).await
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let session = ui::text(payload, "sessionId").to_owned();
    match op {
        "extension:run-command" => {
            let preferences = &payload["preferences"];
            if command == hub::TRAY {
                hub::activate_tray(ctx, preferences).await?;
                return Ok(sdk::unchanged());
            }
            hub::watch_view(ctx, &session);
            match hub::load(ctx, preferences).await {
                Ok(config) => open(ctx, command, &session, state, &config).await,
                Err(error) => Ok(problem(state, "Check the settings", &error)),
            }
        }
        "extension:invoke-action" => act(ctx, command, &session, payload, state).await,
        "extension:refresh-session" => render(ctx, &session, state).await,
        "extension:dispose-session" => {
            hub::forget_view(&session);
            hub::release(&session).await;
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

pub fn initialize(ctx: &ExtensionContext) {
    hub::set_root(ctx);
}

pub fn background_activate(params: &Value) -> CoreResult {
    hub::restore_tray(params)
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    hub::tray_event(ctx, params).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_packed_with_its_structure() {
        let (dir, temp) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = dir.path().join("Фото 📷");
        fs::create_dir_all(folder.join("пусто")).unwrap();
        fs::create_dir_all(folder.join("a/b")).unwrap();
        fs::write(folder.join("a/b/кот.txt"), "мяу").unwrap();
        let path = pack(&folder, temp.path()).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        let mut names: Vec<_> = archive.file_names().map(str::to_owned).collect();
        names.sort();
        assert_eq!(names, ["Фото 📷/", "Фото 📷/a/", "Фото 📷/a/b/", "Фото 📷/a/b/кот.txt", "Фото 📷/пусто/"]);
        let text = io::read_to_string(archive.by_name("Фото 📷/a/b/кот.txt").unwrap()).unwrap();
        assert_eq!(text, "мяу");
        drop(archive);
        drop(path);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn forms_are_checked_before_choosing_a_device() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "hello").unwrap();
        let good = read_form("send-files", &json!({"files": [&file]})).unwrap();
        assert_eq!(good["label"], "1 file (5 B)");
        assert_eq!(read_form("send-text", &json!({"text": "Привет"})).unwrap()["text"], "Привет");
        assert!(read_form("send-folder", &json!({"folder": dir.path()})).is_ok());
        for (kind, values, message) in [
            ("send-files", json!({}), "at least one"),
            ("send-files", json!({"files": [dir.path()]}), "not a file"),
            ("send-media", json!({"files": [&file]}), "not a picture"),
            ("send-text", json!({"text": " \n"}), "some text"),
            ("send-folder", json!({"folder": "relative"}), "existing folder"),
            ("send-folder", json!({"folder": &file}), "existing folder"),
        ] {
            assert!(read_form(kind, &values).unwrap_err().contains(message), "{kind} {values}");
        }
    }

    #[test]
    fn long_file_lists_are_shortened() {
        let files: Vec<_> = (0..5).map(|n| (format!("{n}.txt"), 1)).collect();
        assert_eq!(names(&files), "0.txt, 1.txt, 2.txt and 2 more");
        assert_eq!(names(&files[..1]), "0.txt");
        assert_eq!(names(&[]), "");
    }
}
