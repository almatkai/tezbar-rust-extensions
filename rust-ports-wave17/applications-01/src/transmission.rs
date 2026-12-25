//! Transmission: the RPC interface of a Transmission program on this computer or in the network.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use std::{path::Path, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const SHOWN: usize = 300;
/// Files, trackers and pieces are fetched for this many torrents only.
const DETAILED: usize = 40;
const POLL: u64 = 5000;
const STORE: &str = "view";
const FILTERS: [(&str, &str); 6] =
    [("all", "All"), ("downloading", "Downloading"), ("seeding", "Seeding"), ("paused", "Paused"), ("completed", "Completed"), ("error", "With Errors")];
const FIELDS: &[&str] = &[
    "hashString", "name", "status", "percentDone", "recheckProgress", "rateDownload", "rateUpload", "eta", "totalSize", "leftUntilDone", "addedDate",
    "downloadDir", "error", "errorString", "uploadRatio", "peersConnected", "bandwidthPriority", "downloadLimit", "downloadLimited", "uploadLimit",
    "uploadLimited", "magnetLink", "comment",
];

fn status(torrent: &Value) -> (&'static str, &'static str, &'static str) {
    if torrent["error"].as_i64().unwrap_or(0) != 0 {
        return ("Error", "warning", "red");
    }
    match torrent["status"].as_i64() {
        Some(0) if torrent["leftUntilDone"] == 0 && torrent["percentDone"].as_f64() == Some(1.0) => ("Completed", "checkmark", "green"),
        Some(0) => ("Paused", "minus", "secondary"),
        Some(1) => ("Waiting to Verify", "clock", "yellow"),
        Some(2) => ("Verifying", "clock", "yellow"),
        Some(3) => ("Waiting to Download", "clock", "blue"),
        Some(4) => ("Downloading", "arrow-down", "blue"),
        Some(5) => ("Waiting to Seed", "clock", "green"),
        Some(6) => ("Seeding", "arrow-up", "green"),
        _ => ("Unknown", "warning", "secondary"),
    }
}

fn belongs(torrent: &Value, filter: &str) -> bool {
    let state = torrent["status"].as_i64().unwrap_or(-1);
    match filter {
        "downloading" => matches!(state, 3 | 4),
        "seeding" => matches!(state, 5 | 6),
        "paused" => state == 0,
        "completed" => torrent["percentDone"].as_f64() == Some(1.0),
        "error" => torrent["error"].as_i64().unwrap_or(0) != 0,
        _ => true,
    }
}

fn arrange(torrents: &mut [Value], by: &str, direction: &str) {
    torrents.sort_by(|a, b| {
        let number = |key: &str| a[key].as_f64().unwrap_or(0.0).total_cmp(&b[key].as_f64().unwrap_or(0.0));
        let order = match by {
            "name" => text(a, "name").to_lowercase().cmp(&text(b, "name").to_lowercase()),
            "status" => number("status"),
            "addedDate" => number("addedDate"),
            _ => number("percentDone"),
        };
        if direction == "asc" { order } else { order.reverse() }
    });
}

fn size(value: &Value) -> String {
    let mut amount = value.as_f64().unwrap_or(0.0).max(0.0);
    for unit in ["B", "kB", "MB", "GB", "TB"] {
        if amount < 999.5 {
            return if unit == "B" || amount >= 100.0 { format!("{amount:.0} {unit}") } else { format!("{amount:.1} {unit}") };
        }
        amount /= 1000.0;
    }
    format!("{amount:.1} PB")
}

fn duration(seconds: i64) -> String {
    match seconds {
        ..=-1 => String::new(),
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{}d {}h", seconds / 86_400, seconds % 86_400 / 3600),
    }
}

/// The finished pieces as a bar. Neighbours of the same shade are drawn together.
fn pieces(torrent: &Value) -> Option<String> {
    const CELLS: usize = 120;
    let bits = STANDARD.decode(text(torrent, "pieces")).ok()?;
    let count = usize::try_from(torrent["pieceCount"].as_u64()?).ok()?;
    if count == 0 || bits.len() < count.div_ceil(8) || torrent["percentDone"].as_f64() == Some(1.0) {
        return None;
    }
    let cells = CELLS.min(count);
    let shade = |cell: usize| {
        let (from, to) = (cell * count / cells, (cell + 1) * count / cells);
        let have = (from..to).filter(|piece| bits[piece / 8] & (0x80 >> (piece % 8)) != 0).count();
        // Quarters, rounded down, so a full shade means that nothing is missing.
        have * 4 / (to - from).max(1)
    };
    let (mut drawing, mut start) = (String::new(), 0);
    for cell in 1..=cells {
        if cell < cells && shade(cell) == shade(start) {
            continue;
        }
        let (x, width) = (start * 480 / cells, cell * 480 / cells - start * 480 / cells);
        let opacity = [0, 30, 50, 75, 100][shade(start)];
        if opacity > 0 {
            drawing += &format!("<rect x='{x}' width='{width}' height='16' fill='#3b82f6' fill-opacity='.{opacity:02}'/>").replace("'.100'", "'1'");
        }
        start = cell;
    }
    Some(kit::svg(&format!("<svg xmlns='http://www.w3.org/2000/svg' width='480' height='16'><rect width='480' height='16' rx='3' fill='#888' fill-opacity='.2'/>{drawing}</svg>")))
}

struct Server<'a>(&'a Value);

impl Server<'_> {
    fn local(&self) -> bool {
        matches!(text(self.0, "host").trim().to_ascii_lowercase().as_str(), "" | "localhost" | "127.0.0.1" | "::1" | "[::1]")
    }

    fn base(&self) -> Result<String, Fault> {
        let host = text(self.0, "host").trim();
        let bare = host.strip_prefix("http://").or_else(|| host.strip_prefix("https://")).unwrap_or(host).trim_end_matches('/');
        let bare = if bare.is_empty() { "localhost" } else { bare };
        let bare = if bare.matches(':').count() > 1 && !bare.starts_with('[') { format!("[{bare}]") } else { bare.to_owned() };
        let port = Some(text(self.0, "port").trim()).filter(|port| !port.is_empty()).unwrap_or("9091");
        let scheme = if self.0["ssl"] == true { "https" } else { "http" };
        let plain = !bare.contains(['/', '@', '?', '#']) && port.parse::<u16>().is_ok_and(|port| port > 0);
        url::Url::parse(&format!("{scheme}://{bare}:{port}"))
            .ok()
            .filter(|_| plain)
            .map(|url| url.as_str().trim_end_matches('/').to_owned())
            .ok_or_else(|| Fault::setup("Check the Address", "The host or port in the settings is not valid. The usual values are localhost and 9091.", None))
    }

    /// One call. The server first refuses a call without its session number and tells the number.
    async fn call(&self, method: &str, arguments: Value) -> Result<Value, Fault> {
        static SESSION: Mutex<String> = Mutex::new(String::new());
        let url = format!("{}/transmission/rpc", self.base()?);
        let (user, password) = (text(self.0, "username"), text(self.0, "password"));
        for _ in 0..2 {
            let session = SESSION.lock().unwrap_or_else(|broken| broken.into_inner()).clone();
            let mut request = Request::new(Method::POST, &url).body(Body::Json(json!({"method": method, "arguments": arguments}))).allow_http().limit(32 * 1024 * 1024);
            if !session.is_empty() {
                request = request.header("X-Transmission-Session-Id", session);
            }
            if !user.is_empty() || !password.is_empty() {
                request = request.header("Authorization", format!("Basic {}", STANDARD.encode(format!("{user}:{password}"))));
            }
            let reply = request.send().await.map_err(|error| {
                Fault::setup("Transmission Did Not Answer", format!("{error} Check that Transmission runs, that its remote access is turned on, and the address in the settings."), None)
            })?;
            match reply.status {
                409 => {
                    let given = reply.header("x-transmission-session-id").filter(|id| id.len() < 200).unwrap_or_default();
                    given.clone_into(&mut SESSION.lock().unwrap_or_else(|broken| broken.into_inner()));
                }
                401 => return Err(Fault::setup("Not Signed In", "Transmission did not accept the username or password from the settings.", None)),
                403 => return Err(Fault::titled("No Access", "Transmission refuses this computer. Allow its address in the remote access settings of Transmission.")),
                _ => {
                    let answer = kit::judge(reply, "Transmission")?;
                    if answer["result"] != "success" {
                        let reason = ui::clean_line(text(&answer, "result"), 300);
                        return Err(Fault::titled("Transmission Refused", if reason.is_empty() { "It gave no reason.".into() } else { reason }));
                    }
                    return Ok(answer["arguments"].clone());
                }
            }
        }
        Err(Fault::titled("No Session", "Transmission did not start a session. Try again."))
    }
}

fn is_full(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/') || path.starts_with("\\\\") || (bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
}

/// A folder on the computer where Transmission runs.
fn directory(raw: &str, local: bool) -> Result<String, String> {
    let raw = raw.trim();
    let path = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().filter(|_| local).ok_or("Write the full path of the folder: Transmission runs on another computer")?;
            home.join(rest.trim_start_matches(['/', '\\'])).to_string_lossy().into_owned()
        }
        _ => raw.to_owned(),
    };
    if is_full(&path) && !path.chars().any(char::is_control) { Ok(path) } else { Err("Write the full path of the folder".into()) }
}

/// Whether Transmission can fetch this: a magnet link or a web address.
fn is_source(raw: &str) -> bool {
    let magnet = raw.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("magnet:?")) && raw.contains("xt=");
    let web = url::Url::parse(raw).is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
    raw.len() < 16_000 && !raw.chars().any(|c| c.is_control() || c.is_whitespace()) && (magnet || web)
}

async fn torrent_file(path: &str) -> Result<String, String> {
    const LIMIT: u64 = 20 * 1024 * 1024;
    let name = Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let known = tokio::fs::metadata(path).await.map_err(|_| format!("{name} cannot be read"))?;
    if !known.is_file() || known.len() > LIMIT {
        return Err(format!("{name} is not a torrent file"));
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| format!("{name} cannot be read"))?;
    // Every torrent file is a dictionary in the format "bencode".
    if bytes.first() != Some(&b'd') || bytes.last() != Some(&b'e') {
        return Err(format!("{name} is not a torrent file"));
    }
    Ok(STANDARD.encode(bytes))
}

struct Client<'a> {
    preferences: &'a Value,
    adding: bool,
}

impl Client<'_> {
    fn server(&self) -> Server<'_> {
        Server(self.preferences)
    }

    async fn torrents(&self, screen: &mut Value) -> Result<(), Fault> {
        let answer = self.server().call("torrent-get", json!({"fields": FIELDS})).await?;
        let all = kit::array(&answer["torrents"]);
        let (down, up) = all.iter().fold((0.0, 0.0), |(down, up), torrent| {
            (down + torrent["rateDownload"].as_f64().unwrap_or(0.0), up + torrent["rateUpload"].as_f64().unwrap_or(0.0))
        });
        let mut shown: Vec<Value> = all.iter().filter(|torrent| belongs(torrent, text(screen, "filter"))).cloned().collect();
        arrange(&mut shown, text(self.preferences, "sortBy"), text(self.preferences, "sortDirection"));
        let hidden = shown.len().saturating_sub(SHOWN);
        shown.truncate(SHOWN);
        if screen["details"] == true && !shown.is_empty() {
            let ids: Vec<&str> = shown.iter().take(DETAILED).map(|torrent| text(torrent, "hashString")).collect();
            let answer = self.server().call("torrent-get", json!({"ids": ids, "fields": ["hashString", "files", "trackers", "pieces", "pieceCount"]})).await?;
            for more in kit::array(&answer["torrents"]) {
                if let Some(torrent) = shown.iter_mut().find(|torrent| torrent["hashString"] == more["hashString"]) {
                    let files = kit::array(&more["files"]);
                    torrent["pieces"] = more["pieces"].clone();
                    torrent["pieceCount"] = more["pieceCount"].clone();
                    torrent["fileCount"] = json!(files.len());
                    torrent["files"] = json!(files.iter().take(self.files_shown()).collect::<Vec<_>>());
                    let hosts = kit::array(&more["trackers"]).iter().filter_map(|tracker| Some(url::Url::parse(text(tracker, "announce")).ok()?.host_str()?.to_owned()));
                    torrent["hosts"] = json!(hosts.take(5).collect::<Vec<_>>().join(", "));
                }
            }
        }
        screen["total"] = json!(all.len());
        screen["speed"] = json!(format!("↓ {}/s  ↑ {}/s", size(&json!(down)), size(&json!(up))));
        (screen["torrents"], screen["hidden"]) = (json!(shown), json!(hidden));
        Ok(())
    }

    fn files_shown(&self) -> usize {
        text(self.preferences, "maxFilesShown").trim().parse::<usize>().unwrap_or(20).min(100)
    }

    fn panel(&self, torrent: &Value) -> (String, Vec<(&'static str, String)>) {
        let mut info = String::new();
        if torrent["error"].as_i64().unwrap_or(0) != 0 {
            info += &format!("**{}**\n\n", ui::escape_markdown(&kit::show(&torrent["errorString"])));
        }
        if let Some(picture) = pieces(torrent) {
            info += &format!("### Pieces\n\n![Finished pieces]({picture})\n\n");
        }
        if !text(torrent, "comment").is_empty() {
            info += &format!("### Comment\n\n{}\n\n", ui::escape_markdown(&ui::bounded(text(torrent, "comment"), 2000)));
        }
        let mut files = String::new();
        let count = torrent["fileCount"].as_u64().unwrap_or(0);
        if count > 0 && self.files_shown() > 0 {
            files += &format!("### Files ({count})\n\n");
            for file in kit::array(&torrent["files"]) {
                let whole = file["length"].as_f64().unwrap_or(0.0);
                let share = if whole > 0.0 { (file["bytesCompleted"].as_f64().unwrap_or(0.0) / whole * 100.0).clamp(0.0, 100.0).floor() } else { 100.0 };
                files += &format!("- {} — {}, {share:.0}%\n", ui::escape_markdown(&kit::show(&file["name"])), size(&file["length"]));
            }
            let rest = count.saturating_sub(kit::array(&torrent["files"]).len() as u64);
            files += &if rest > 0 { format!("\n{rest} more files\n\n") } else { "\n".into() };
        }
        let markdown = if self.preferences["showFilesAboveTorrentInfo"] == true { files + &info } else { info + &files };
        let added = torrent["addedDate"].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0)).map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string());
        let ratio = torrent["uploadRatio"].as_f64().filter(|ratio| *ratio >= 0.0).map(|ratio| format!("{ratio:.2}"));
        let limit = |on: &str, value: &str| if torrent[on] == true { format!("{} kB/s", torrent[value].as_u64().unwrap_or(0)) } else { String::new() };
        let rows = vec![
            ("Status", status(torrent).0.to_owned()),
            ("Progress", percent(torrent)),
            ("Size", size(&torrent["totalSize"])),
            ("Left", if torrent["leftUntilDone"].as_f64().unwrap_or(0.0) > 0.0 { size(&torrent["leftUntilDone"]) } else { String::new() }),
            ("Download", format!("{}/s", size(&torrent["rateDownload"]))),
            ("Upload", format!("{}/s", size(&torrent["rateUpload"]))),
            ("Download Limit", limit("downloadLimited", "downloadLimit")),
            ("Upload Limit", limit("uploadLimited", "uploadLimit")),
            ("Ratio", ratio.unwrap_or_default()),
            ("Peers", torrent["peersConnected"].as_u64().map(|n| n.to_string()).unwrap_or_default()),
            ("Folder", text(torrent, "downloadDir").to_owned()),
            ("Trackers", text(torrent, "hosts").to_owned()),
            ("Added", added.unwrap_or_default()),
        ];
        (markdown, rows)
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let details = screen["details"] == true;
        let web = self.server().base().map(|base| format!("{base}/transmission/web/")).unwrap_or_default();
        let shared = [
            view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null),
            view.action("Add Torrent", "push", json!({"kind": "add", "pushed": true})),
            view.action("Resume All", "all", "torrent-start"),
            view.action("Pause All", "all", "torrent-stop"),
            view.action("Open Web Interface", "open", web),
            kit::refresh(view),
            view.action("Open Settings", "settings", Value::Null),
        ];
        let mut rows = vec![];
        for (index, torrent) in kit::array(&screen["torrents"]).iter().enumerate() {
            let (id, name) = (text(torrent, "hashString"), text(torrent, "name"));
            let target = json!({"id": id, "name": name});
            let paused = torrent["status"] == 0;
            let mut actions = vec![if paused { view.action("Resume", "resume", target.clone()) } else { view.action("Pause", "pause", target.clone()) }];
            if self.server().local() {
                actions.push(view.action("Show in Folder", "reveal", json!([torrent["downloadDir"], name])));
                actions.push(view.action("Open Download Folder", "folder", torrent["downloadDir"].clone()));
            }
            actions.push(shared[0].clone());
            actions.push(view.action("Change Limits and Priority", "push", json!({"kind": "limits", "torrent": {
                "id": id, "name": name, "bandwidthPriority": torrent["bandwidthPriority"], "downloadLimited": torrent["downloadLimited"],
                "downloadLimit": torrent["downloadLimit"], "uploadLimited": torrent["uploadLimited"], "uploadLimit": torrent["uploadLimit"],
            }})));
            actions.push(kit::copy(view, "Copy Magnet Link", text(torrent, "magnetLink"), "Copied magnet link"));
            actions.push(kit::danger(view, "Remove Torrent", "remove", target.clone()));
            actions.push(kit::danger(view, "Remove Torrent and Delete Files", "delete", target));
            actions.extend_from_slice(&shared[1..]);
            let (label, icon, color) = status(torrent);
            let mut accessories = vec![];
            if !details {
                for (key, arrow) in [("rateDownload", "↓"), ("rateUpload", "↑")] {
                    if torrent[key].as_f64().unwrap_or(0.0) > 0.0 {
                        accessories.push(kit::note(format!("{arrow} {}/s", size(&torrent[key]))));
                    }
                }
                accessories.push(kit::note(duration(if torrent["status"] == 4 { torrent["eta"].as_i64().unwrap_or(-1) } else { -1 })));
                accessories.push(kit::tag(label, color));
            }
            accessories.push(kit::note(percent(torrent)));
            let subtitle = if details { String::new() } else { size(&torrent["totalSize"]) };
            let mut row = Row { id, title: name, subtitle: &subtitle, icon: kit::icon(icon, color), accessories, actions, ..Row::default() }.build();
            if details {
                let (mut markdown, labels) = self.panel(torrent);
                if index >= DETAILED {
                    markdown += "Files are shown for the first torrents of the list. Choose a status above to shorten it.";
                }
                kit::aside(&mut row, &markdown, &labels);
            }
            rows.push(row);
        }
        let total = screen["total"].as_u64().unwrap_or(0);
        let mut children = vec![];
        if rows.is_empty() {
            let (title, message) = if total == 0 { ("No Torrents", "Add a magnet link or a torrent file.") } else { ("No Such Torrents", "Choose another status above.") };
            children.push(ui::empty("List.EmptyView", title, message, &shared[1..]));
        } else {
            let hidden = screen["hidden"].as_u64().unwrap_or(0);
            let more = if hidden > 0 { format!("  ·  {hidden} not shown") } else { String::new() };
            children.push(ui::section(&format!("{total} torrents  ·  {}{more}", text(screen, "speed")), rows));
        }
        let mut root = kit::list(children, json!({"isShowingDetail": details, "searchBarPlaceholder": "Filter torrents by name"}));
        root["props"]["searchBarAccessory"] = view.dropdown("Status", text(screen, "filter"), "filter", FILTERS.into_iter());
        Page { poll: Some(POLL), ..Page::new("Torrents", root) }
    }

    fn draw_add(&self, screen: &Value, view: &mut View) -> Page {
        let submit = view.submit("Add Torrent", "add", Value::Null);
        let settings = view.action("Open Settings", "settings", Value::Null);
        let mut folders = vec![json!(["", "Folder From the Settings"])];
        folders.extend(text(self.preferences, "quickPaths").split(',').map(str::trim).filter(|path| !path.is_empty()).take(50).map(|path| json!([path, path])));
        let fields = vec![
            kit::field("TextField", "source", "Magnet or Web Link", screen, json!(""), json!({"placeholder": "magnet:?xt=…"})),
            kit::field("FilePicker", "files", "Torrent Files", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseDirectories": false})),
            kit::field("Dropdown", "quick", "Folder", screen, json!(""), json!({"options": folders})),
            kit::field("TextField", "folder", "Another Folder", screen, json!(""), json!({"placeholder": "Empty: the folder chosen above"})),
        ];
        Page::new("Add Torrent", kit::form(fields, vec![submit, settings]))
    }

    async fn add(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let source = text(form, "source").trim();
        let files: Vec<&str> = kit::array(&form["files"]).iter().filter_map(Value::as_str).collect();
        if source.is_empty() && files.is_empty() {
            return Err(kit::invalid(screen, payload, &[("source", "Enter a magnet link or choose a torrent file".into())]));
        }
        if !source.is_empty() && !is_source(source) {
            return Err(kit::invalid(screen, payload, &[("source", "This is not a magnet link or a web address".into())]));
        }
        let wanted = [text(form, "folder"), text(form, "quick"), text(self.preferences, "defaultDownloadDir")].into_iter().find(|path| !path.trim().is_empty());
        let folder = match wanted.map(|path| directory(path, self.server().local())).transpose() {
            Ok(folder) => folder,
            Err(error) => return Err(kit::invalid(screen, payload, &[("folder", error)])),
        };
        let mut jobs = vec![];
        if !source.is_empty() {
            jobs.push(json!({"filename": source}));
        }
        for path in files {
            match torrent_file(path).await {
                Ok(body) => jobs.push(json!({"metainfo": body})),
                Err(error) => return Err(kit::invalid(screen, payload, &[("files", error)])),
            }
        }
        kit::typed(screen, payload);
        let (mut added, mut known) = (vec![], vec![]);
        for mut job in jobs {
            if let Some(folder) = &folder {
                job["download-dir"] = json!(folder);
            }
            let answer = self.server().call("torrent-add", job).await.map_err(|fault| {
                let before = if added.is_empty() { String::new() } else { format!(" Added before that: {}.", added.join(", ")) };
                Fault { message: format!("{}{before}", fault.message), ..fault }
            })?;
            if answer["torrent-duplicate"].is_object() {
                known.push(ui::clean_line(text(&answer["torrent-duplicate"], "name"), 200));
            } else {
                added.push(ui::clean_line(text(&answer["torrent-added"], "name"), 200));
            }
        }
        if added.is_empty() {
            return Err(Fault::titled("Already in the List", known.join(", ")));
        }
        screen["values"] = Value::Null;
        let message = added.join(", ");
        Ok(if screen["pushed"] == true { After::Done("Torrent Added".into(), message) } else { After::Said("Torrent Added".into(), message) })
    }

    async fn change_limits(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let limit = |name: &str| match text(form, name).trim() {
            "" => Ok(None),
            raw => raw.parse::<u32>().map(Some).map_err(|_| "Write a whole number, or nothing for no limit".to_owned()),
        };
        let (down, up) = match (limit("download"), limit("upload")) {
            (Ok(down), Ok(up)) => (down, up),
            (Err(error), _) => return Err(kit::invalid(screen, payload, &[("download", error)])),
            (_, Err(error)) => return Err(kit::invalid(screen, payload, &[("upload", error)])),
        };
        let priority = text(form, "priority").parse::<i64>().unwrap_or(0).clamp(-1, 1);
        kit::typed(screen, payload);
        let mut change = json!({
            "ids": [screen["torrent"]["id"]], "bandwidthPriority": priority, "downloadLimited": down.is_some(), "uploadLimited": up.is_some(),
        });
        for (name, value) in [("downloadLimit", down), ("uploadLimit", up)] {
            if let Some(value) = value {
                change[name] = json!(value);
            }
        }
        self.server().call("torrent-set", change).await?;
        Ok(After::Done("Limits Saved".into(), kit::show(&screen["torrent"]["name"])))
    }
}

fn percent(torrent: &Value) -> String {
    let key = if torrent["status"] == 2 { "recheckProgress" } else { "percentDone" };
    // Rounded down: 100% means finished.
    format!("{:.0}%", (torrent[key].as_f64().unwrap_or(0.0) * 100.0 + 1e-6).clamp(0.0, 100.0).floor())
}

fn draw_limits(screen: &Value, view: &mut View) -> Page {
    let torrent = &screen["torrent"];
    let limit = |on: &str, value: &str| if torrent[on] == true { json!(torrent[value].as_u64().unwrap_or(0).to_string()) } else { json!("") };
    let options = json!({"options": [["1", "High"], ["0", "Normal"], ["-1", "Low"]]});
    let submit = view.submit("Save", "limits", Value::Null);
    let fields = vec![
        kit::describe("Torrent", &kit::show(&torrent["name"])),
        kit::field("Dropdown", "priority", "Priority", screen, json!(torrent["bandwidthPriority"].as_i64().unwrap_or(0).to_string()), options),
        kit::field("TextField", "download", "Download Limit (kB/s)", screen, limit("downloadLimited", "downloadLimit"), json!({"placeholder": "No limit"})),
        kit::field("TextField", "upload", "Upload Limit (kB/s)", screen, limit("uploadLimited", "uploadLimit"), json!({"placeholder": "No limit"})),
    ];
    Page::new("Limits and Priority", kit::form(fields, vec![submit]))
}

/// The path of a torrent on this computer. The name comes from outside and must stay in the folder.
fn inside(folder: &str, name: &str) -> Option<String> {
    let plain = !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\']) && !name.chars().any(char::is_control);
    (plain && is_full(folder)).then(|| Path::new(folder).join(name).to_string_lossy().into_owned())
}

impl App for Client<'_> {
    fn home(&self, _payload: &Value) -> Value {
        if self.adding { json!({"kind": "add"}) } else { json!({"kind": "list", "filter": "", "details": false}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "add" && screen["looked"] != true {
            screen["looked"] = json!(true);
            // Only a help: without the clipboard the link is typed.
            let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
            let copied = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().trim();
            if copied.starts_with("magnet:") && is_source(copied) {
                screen["values"] = json!({"source": copied});
            }
        }
        if screen["kind"] != "list" {
            return Ok(());
        }
        if text(screen, "filter").is_empty() {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            let filter = (self.preferences["rememberStatusFilter"] != false).then(|| text(&saved, "filter"));
            let filter = filter.filter(|filter| FILTERS.iter().any(|(id, _)| id == filter)).unwrap_or("all");
            (screen["filter"], screen["details"]) = (json!(filter), json!(saved["details"] == true));
        }
        self.torrents(screen).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "add" => self.draw_add(screen, view),
            "limits" => draw_limits(screen, view),
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (server, name) = (self.server(), kit::show(&data["name"]));
        match verb {
            "add" => self.add(payload, screen).await,
            "limits" => self.change_limits(payload, screen).await,
            "filter" => {
                let chosen = text(&payload["formValues"], "value").to_owned();
                if FILTERS.iter().any(|(id, _)| *id == chosen) {
                    screen["filter"] = json!(chosen);
                    kit::remember(ctx, STORE, "filter", json!(chosen)).await?;
                }
                Ok(After::Reload)
            }
            "details" => {
                let details = screen["details"] != true;
                screen["details"] = json!(details);
                kit::remember(ctx, STORE, "details", json!(details)).await?;
                Ok(After::Reload)
            }
            "resume" | "pause" => {
                let (method, said) = if verb == "resume" { ("torrent-start", "Resumed") } else { ("torrent-stop", "Paused") };
                server.call(method, json!({"ids": [data["id"]]})).await?;
                Ok(After::Changed(said.into(), name))
            }
            "all" => {
                let method = data.as_str().unwrap_or_default();
                let (title, said) = if method == "torrent-start" { ("Resume All", "Torrents Resumed") } else { ("Pause All", "Torrents Paused") };
                let message = format!("This changes all {} torrents, also those that the list does not show now.", screen["total"].as_u64().unwrap_or(0));
                if !kit::confirm(ctx, &format!("{title} Torrents?"), &message, title).await? {
                    return Ok(After::Stay);
                }
                server.call(method, json!({})).await?;
                Ok(After::Changed(said.into(), String::new()))
            }
            "remove" | "delete" => {
                let files = verb == "delete";
                let (title, message, button) = if files {
                    ("Remove the Torrent and Delete Its Files?", format!("The downloaded files of “{name}” are deleted for good."), "Delete Files")
                } else {
                    ("Remove the Torrent?", format!("“{name}” leaves the list. The downloaded files stay."), "Remove")
                };
                if !kit::confirm(ctx, title, &message, button).await? {
                    return Ok(After::Stay);
                }
                server.call("torrent-remove", json!({"ids": [data["id"]], "delete-local-data": files})).await?;
                Ok(After::Changed("Torrent Removed".into(), name))
            }
            "reveal" => {
                let path = inside(data[0].as_str().unwrap_or_default(), data[1].as_str().unwrap_or_default()).ok_or("The path of this torrent is not valid")?;
                ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The folder could not be opened")?;
                Ok(After::Stay)
            }
            "folder" => {
                let path = data.as_str().filter(|path| is_full(path)).ok_or("The folder of this torrent is not valid")?;
                ui::checked(sdk::open(ctx, path).await?, "The folder could not be opened")?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command != "openTransmissionWebInterface" {
        return kit::serve(&Client { preferences, adding: command == "addNewTorrent" }, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let base = Server(preferences).base().map_err(|fault| fault.message)?;
    ui::open_url(ctx, &format!("{base}/transmission/web/")).await?;
    Ok(sdk::no_view("Opened Transmission"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_servers() {
        let base = |host: &str, port: &str, ssl: bool| Server(&json!({"host": host, "port": port, "ssl": ssl})).base().ok();
        assert_eq!(base("localhost", "9091", false).as_deref(), Some("http://localhost:9091"));
        assert_eq!(base("https://nas.example/", "443", true).as_deref(), Some("https://nas.example"));
        assert_eq!(base("::1", "", false).as_deref(), Some("http://[::1]:9091"));
        for (host, port) in [("a/b", "1"), ("u@a", "1"), ("a b", "1"), ("a", "0"), ("a", "70000"), ("a", "x")] {
            assert_eq!(base(host, port, false), None, "{host}:{port}");
        }
        assert!(Server(&json!({"host": "LOCALHOST"})).local() && !Server(&json!({"host": "nas"})).local());
    }

    #[test]
    fn sources_and_folders() {
        assert!(is_source("magnet:?xt=urn:btih:abc&dn=x") && is_source("MAGNET:?xt=a") && is_source("https://a.example/x.torrent"));
        for bad in ["", "magnet:?dn=x", "file:///etc/passwd", "/etc/passwd", "привет👍", "https://a.example/ x"] {
            assert!(!is_source(bad), "{bad}");
        }
        assert_eq!(directory(" /data/a ", false).as_deref(), Ok("/data/a"));
        assert!(directory("~/a", false).is_err() && directory("a", true).is_err() && directory("~a", true).is_err());
        assert!(directory("~/a", true).is_ok_and(|path| !path.contains('~') || path.contains(":\\")));
        assert!(inside("/data", "Фильм 👍").is_some() && inside("/data", "../x").is_none() && inside("/data", "..").is_none() && inside("data", "x").is_none());
    }

    #[test]
    fn sorting_filtering_and_words() {
        let mut list = vec![json!({"name": "b", "percentDone": 0.5, "status": 4}), json!({"name": "А", "percentDone": 1.0, "status": 0}), json!({"name": "a", "percentDone": 0.1, "status": 6, "error": 3})];
        let names = |list: &[Value]| list.iter().map(|t| text(t, "name").to_owned()).collect::<String>();
        arrange(&mut list, "name", "asc");
        assert_eq!(names(&list), "abА");
        arrange(&mut list, "progress", "progress");
        assert_eq!(names(&list), "Аba");
        let count = |filter| list.iter().filter(|t| belongs(t, filter)).count();
        assert_eq!(["all", "downloading", "seeding", "paused", "completed", "error"].map(count), [3, 1, 1, 1, 1, 1]);
        assert_eq!([json!(0), json!(999), json!(1500), json!(123_456_789), json!(null), json!(-5)].map(|v| size(&v)), ["0 B", "999 B", "1.5 kB", "123 MB", "0 B", "0 B"]);
        assert_eq!([-1, 5, 125, 3700, 90_000].map(duration), ["", "5s", "2m", "1h 1m", "1d 1h"]);
        assert_eq!((percent(&json!({"percentDone": 0.9999})), percent(&json!({"percentDone": 0.29}))), ("99%".into(), "29%".into()));
    }

    #[test]
    fn pieces_are_drawn_only_when_they_fit() {
        let torrent = |bytes: &[u8], count: u64| json!({"pieces": STANDARD.encode(bytes), "pieceCount": count, "percentDone": 0.5});
        assert!(pieces(&torrent(&[0xf0, 0x01], 16)).is_some_and(|svg| svg.starts_with("data:image/svg")));
        assert!(pieces(&torrent(&[0xff; 1000], 8000)).is_some());
        assert!(pieces(&torrent(&[0xf0], 16)).is_none() && pieces(&torrent(&[], 0)).is_none() && pieces(&json!({"pieces": "%%"})).is_none());
    }
}
