//! Bambu Lab Controller: what the user's 3D printers do, orders for them, and files to print.
//!
//! Orders that move, heat or stop something ask first and are sent exactly once: when a
//! connection breaks, nobody tries again. Access codes and tokens are kept in the protected
//! storage (see `secrets`) and never enter a view or the state of a session.
mod cloud;
mod ftp;
mod mqtt;
mod tls;

use crate::{
    kit::{self, After, App, Fault, Row, View},
    secrets,
};
use cloud::Session;
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::time::timeout;

const STORE: &str = "printers";
const KEYS: &str = "keys";
const LEGACY: &str = "legacy";
const MESSAGES: u16 = 8883;
const PRINTERS: usize = 20;
/// For a report of the whole state after the connection stands.
const REPORT: Duration = Duration::from_secs(6);
/// An upload has to end before the command does.
const UPLOAD: Duration = Duration::from_secs(280);
/// Larger files would not get through in that time.
const LARGEST: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
struct Printer {
    id: String,
    name: String,
    ip: String,
    serial: String,
    code: String,
    ams: bool,
    /// The account of a printer that is reached through Bambu Cloud.
    account: Option<String>,
    session: Option<Session>,
}

impl Printer {
    /// What a screen may know about it.
    fn public(&self) -> Value {
        json!({"id": self.id, "name": self.name, "ip": self.ip, "serial": self.serial, "ams": self.ams, "account": self.account, "signedIn": self.session.is_some()})
    }

    async fn connect(&self) -> Result<mqtt::Client<tls::Stream>, Fault> {
        if self.account.is_some() {
            let session = self.session.as_ref().ok_or_else(|| Fault::titled("Sign-In Needed", "Edit the printer and sign in to Bambu Cloud again."))?;
            let stream = tls::Link::cloud(session.server())?.open(MESSAGES).await?;
            return mqtt::Client::connect(stream, &session.username, &session.token).await;
        }
        mqtt::Client::connect(tls::Link::printer(&self.ip)?.open(MESSAGES).await?, "bblp", &self.code).await
    }

    fn topic(&self, kind: &str) -> String {
        format!("device/{}/{kind}", self.serial)
    }

    /// Sends some orders, one after the other and each of them once.
    async fn send(&self, orders: &[Value]) -> Result<(), Fault> {
        let mut client = self.connect().await?;
        for (index, order) in orders.iter().enumerate() {
            if index > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            client.publish(&self.topic("request"), &order.to_string()).await?;
        }
        client.close().await;
        Ok(())
    }

    async fn status(&self) -> Result<Value, Fault> {
        let mut client = self.connect().await?;
        let report = self.topic("report");
        client.subscribe(&report).await?;
        client.publish(&self.topic("request"), &json!({"pushing": {"sequence_id": "0", "command": "pushall", "version": 1, "push_target": 1}}).to_string()).await?;
        let mut partial = None;
        let work = async {
            loop {
                let (topic, content) = client.next().await?;
                let Some(found) = (topic == report).then(|| serde_json::from_slice::<Value>(&content).ok()).flatten() else { continue };
                let found = &found["print"];
                if !found["gcode_state"].is_string() {
                    continue;
                }
                // Between full reports a printer sends only what changed.
                if found["msg"] != 1 {
                    return Ok(preview(found));
                }
                partial = Some(preview(found));
            }
        };
        let done: Result<Value, Fault> = timeout(REPORT, work).await.unwrap_or_else(|_| Err(Fault::titled("No Report", "The printer accepted the connection but sent no report. Check its serial number.")));
        client.close().await;
        done.or_else(|fault| partial.ok_or(fault))
    }
}

/// Only what the screens show.
fn preview(report: &Value) -> Value {
    let number = |name: &str| report[name].as_f64().filter(|n| n.is_finite());
    let mut light = json!({"node": "chamber_light", "on": null});
    if let Some(lights) = report["lights_report"].as_array() {
        let named = |name: &str| lights.iter().find(|light| light["node"] == name);
        if let Some(found) = named("chamber_light").or_else(|| named("camera_light")) {
            light = json!({"node": found["node"], "on": found["mode"] == "on"});
        }
    } else if let Some(on) = match &report["lights_report"] {
        Value::String(word) => matches!(word.as_str(), "on" | "off").then_some(word == "on"),
        Value::Number(number) => number.as_u64().filter(|n| *n < 2).map(|n| n == 1),
        _ => None,
    } {
        light = json!({"node": "camera_light", "on": on});
    }
    let slot = |(index, tray): (usize, &Value)| {
        let number = tray["id"].as_u64().or_else(|| kit::text(tray, "id").parse().ok()).filter(|n| *n < 16).unwrap_or(index as u64) + 1;
        let color = kit::text(tray, "tray_color");
        let color = color.get(..6).filter(|_| matches!(color.len(), 6 | 8) && color.bytes().all(|b| b.is_ascii_hexdigit())).map(|color| format!("#{color}"));
        json!({"number": number, "material": ui::clean_line(kit::text(tray, "tray_type"), 100), "color": color, "left": tray["remain"].as_u64().filter(|left| *left <= 100)})
    };
    let units = report["ams"]["ams"].as_array().map(|units| units.iter().take(16).map(|unit| kit::array(&unit["tray"]).iter().take(16).enumerate().map(slot).collect::<Value>()).collect::<Value>());
    json!({
        "state": ui::clean_line(kit::text(report, "gcode_state"), 40), "percent": number("mc_percent").filter(|n| (0.0..=100.0).contains(n)),
        "minutes": report["mc_remaining_time"].as_u64(), "layer": report["layer_num"].as_u64(), "layers": report["total_layer_num"].as_u64(),
        "job": ui::clean_line(kit::text(report, "subtask_name"), 200), "nozzle": number("nozzle_temper"), "bed": number("bed_temper"), "light": light, "units": units,
    })
}

fn state(status: &Value) -> (String, &'static str) {
    let (label, color) = match kit::text(status, "state") {
        "IDLE" => ("Idle", "secondarytext"),
        "PREPARE" => ("Preparing", "blue"),
        "RUNNING" => ("Printing", "blue"),
        "PAUSE" => ("Paused", "yellow"),
        "FINISH" => ("Finished", "green"),
        "FAILED" => ("Failed", "red"),
        "" => ("Unavailable", "red"),
        other => (other, "secondarytext"),
    };
    (label.to_owned(), color)
}

fn is_busy(status: &Value) -> bool {
    ["PREPARE", "RUNNING", "PAUSE"].contains(&kit::text(status, "state"))
}

/// 1h05 for 65 minutes.
fn hours(minutes: u64) -> String {
    format!("{}h{:02}", minutes / 60, minutes % 60)
}

fn degrees(value: &Value) -> String {
    value.as_f64().map(|n| format!("{}°C", (n * 10.0).round() / 10.0)).unwrap_or_default()
}

fn bytes(size: u64) -> String {
    let mut number = size as f64;
    for unit in ["B", "KB", "MB"] {
        if number < 1024.0 {
            return format!("{} {unit}", (number * 100.0).round() / 100.0);
        }
        number /= 1024.0;
    }
    format!("{} GB", (number * 100.0).round() / 100.0)
}

fn is_project(name: &str) -> bool {
    name.to_lowercase().ends_with(".3mf")
}

fn is_printable(name: &str) -> bool {
    is_project(name) || name.to_lowercase().ends_with(".gcode")
}

/// A serial number becomes a part of a topic, where some characters have a meaning.
fn serial(raw: &str) -> Option<String> {
    let raw = raw.trim();
    ((4..=40).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| raw.to_owned())
}

/// The text of a question and its button.
type Question = (String, &'static str);

/// What goes to the printer for an order, the message afterwards, and the question before.
fn order(what: &str, node: &str, printer: &Printer) -> Option<(Vec<Value>, &'static str, Option<Question>)> {
    let name = &printer.name;
    let job = |command: &str| vec![json!({"print": {"sequence_id": "6000", "command": command}})];
    let light = |mode: &str| vec![json!({"system": {"sequence_id": "2000", "command": "ledctrl", "led_node": node, "led_mode": mode, "led_on_time": 500, "led_off_time": 500, "loop_times": 0, "interval_time": 0}})];
    let heat = |bed: u32, nozzle: u32| {
        let line = |id: &str, code: String| json!({"print": {"sequence_id": id, "command": "gcode_line", "param": code}});
        vec![line("2002", format!("M140 S{bed}\n")), line("2003", format!("M104 S{nozzle}\n"))]
    };
    let hot = |bed: u32, nozzle: u32| Some((format!("{name} heats its bed to {bed} °C and its nozzle to {nozzle} °C, and stays hot until you cool it down."), "Preheat"));
    Some(match what {
        "pause" => (job("pause"), "Pause sent", Some((format!("Pause the print on {name}?"), "Pause"))),
        "resume" => (job("resume"), "Resume sent", Some((format!("{name} starts to move again. Make sure that nothing is in its way."), "Resume"))),
        "stop" => (job("stop"), "Stop sent", Some((format!("The print on {name} ends and cannot be continued."), "Stop"))),
        "light-on" => (light("on"), "Light switched on", None),
        "light-off" => (light("off"), "Light switched off", None),
        "pla" => (heat(60, 220), "Preheating for PLA", hot(60, 220)),
        "petg" => (heat(80, 250), "Preheating for PETG", hot(80, 250)),
        "cool" => (heat(0, 0), "Cooling down", None),
        _ => return None,
    })
}

fn print_order(file: &str, ams: bool, now: i64) -> Value {
    let base = file.rsplit('/').next().unwrap_or(file);
    let project = is_project(file);
    json!({"print": {
        "sequence_id": now.to_string(), "command": if project { "project_file" } else { "gcode_file" }, "url": format!("file:///sdcard/{file}"),
        "param": if project { "Metadata/plate_1.gcode" } else { base },
        "bed_levelling": true, "flow_cali": true, "vibration_cali": true, "layer_inspect": true, "use_ams": ams,
    }})
}

/// Why a file cannot go to the printer. Its name becomes a part of a command there.
fn odd_file(name: &str, size: u64) -> Option<String> {
    if !is_printable(name) {
        Some("Only .3mf and .gcode files can be printed.".into())
    } else if name.len() > 200 || name.starts_with(['.', '-']) || name.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)) {
        Some("Rename the file first: its name is too long or has characters that the card of the printer does not allow.".into())
    } else if size == 0 {
        Some("The file is empty.".into())
    } else if size > LARGEST {
        Some(format!("The file has {}. Files up to {} can be sent.", bytes(size), bytes(LARGEST)))
    } else {
        None
    }
}

async fn sessions(ctx: &ExtensionContext) -> Result<Vec<Session>, Fault> {
    let keys = secrets::load(ctx, KEYS).await?;
    Ok(keys["sessions"].as_object().into_iter().flatten().filter_map(|(name, saved)| Session::read(name, saved)).collect())
}

/// Changes one entry of the protected storage; an empty value removes it.
async fn keep(ctx: &ExtensionContext, group: &str, id: &str, value: Value) -> Result<(), Fault> {
    let mut keys = secrets::load(ctx, KEYS).await?;
    if !keys[group].is_object() {
        keys[group] = json!({});
    }
    if let Some(entries) = keys[group].as_object_mut() {
        if value.is_null() {
            entries.remove(id);
        } else {
            entries.insert(id.to_owned(), value);
        }
    }
    Ok(secrets::save(ctx, KEYS, keys).await?)
}

/// The saved printers, and the one from the settings until it is edited or removed here.
async fn printers(ctx: &ExtensionContext, payload: &Value) -> Result<Vec<Printer>, Fault> {
    let (store, keys) = (sdk::read_store(ctx, STORE).await?, secrets::load(ctx, KEYS).await?);
    let mut all = vec![];
    for (id, saved) in store["list"].as_object().into_iter().flatten().filter(|(_, saved)| saved.is_object()) {
        let word = |name: &str| kit::text(saved, name).to_owned();
        let account = saved["account"].as_str().map(str::to_owned);
        let session = account.as_ref().and_then(|name| Session::read(name, &keys["sessions"][name.as_str()]));
        all.push(Printer { id: id.clone(), name: word("name"), ip: word("ip"), serial: word("serial"), code: kit::text(&keys["codes"], id).to_owned(), ams: saved["ams"] == true, account, session });
    }
    let given = |name: &str| kit::setting(payload, name).unwrap_or_default();
    if let (true, Some(ip), Some(serial), Some(code)) = (store["list"][LEGACY].is_null(), tls::address(given("ipAddress")), serial(given("serialNumber")), code(given("accessCode"))) {
        all.push(Printer { id: LEGACY.into(), name: "Bambu Lab Printer".into(), ip, serial, code, ams: payload["preferences"]["useAmsDefault"] == true, account: None, session: None });
    }
    all.sort_by_cached_key(|printer| (printer.name.to_lowercase(), printer.serial.clone()));
    all.truncate(PRINTERS);
    Ok(all)
}

/// An access code goes into a line of its own to the file server, so it holds nothing special.
fn code(raw: &str) -> Option<String> {
    let raw = raw.trim();
    ((1..=64).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_graphic())).then(|| raw.to_owned())
}

async fn printer(ctx: &ExtensionContext, payload: &Value, id: &str) -> Result<Printer, Fault> {
    let gone = || Fault::titled("Printer Not Found", "This printer was removed.");
    printers(ctx, payload).await?.into_iter().find(|printer| printer.id == id).ok_or_else(gone)
}

async fn save_printer(ctx: &ExtensionContext, payload: &Value, id: &str, wanted: Value) -> Result<String, Fault> {
    let all = printers(ctx, payload).await?;
    if !id.is_empty() && !all.iter().any(|printer| printer.id == id) {
        return Err(Fault::titled("Printer Not Found", "This printer was removed."));
    }
    if all.iter().any(|printer| printer.id != id && printer.serial.eq_ignore_ascii_case(kit::text(&wanted, "serial"))) {
        return Err(Fault::titled("Printer Already Added", "There is a printer with this serial number."));
    }
    if id.is_empty() && all.len() >= PRINTERS {
        return Err(Fault::titled("Too Many Printers", format!("This extension keeps {PRINTERS} printers. Remove one first.")));
    }
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|_| "This computer gave no random numbers")?;
    let id = if id.is_empty() { format!("{:016x}", u64::from_be_bytes(random)) } else { id.to_owned() };
    write_printer(ctx, &id, wanted).await?;
    Ok(id)
}

/// `false` remembers that the printer from the settings was removed.
async fn write_printer(ctx: &ExtensionContext, id: &str, value: Value) -> Result<(), Fault> {
    let id = id.to_owned();
    let put = move |old: Value| {
        let mut list = old.as_object().cloned().unwrap_or_default();
        if value.is_null() {
            list.remove(&id);
        } else {
            list.insert(id, value);
        }
        Value::Object(list)
    };
    kit::change(ctx, STORE, "list", put).await.map(|_| ())
}

struct Bambu;

impl Bambu {
    /// The orders that fit the state of a printer.
    fn orders(view: &mut View, one: &Value, status: &Value) -> Vec<String> {
        let light = &status["light"];
        let node = if light["node"] == "camera_light" { "camera_light" } else { "chamber_light" };
        let mut ids = vec![];
        let mut add = |title: &str, what: &str| ids.push(view.action(title, "order", json!({"id": one["id"], "what": what, "node": node, "job": status["job"]})));
        // Bambu Cloud accepts nothing but the light from other apps.
        let lan = one["account"].is_null();
        if lan && is_busy(status) {
            if status["state"] == "PAUSE" { add("Resume Printing", "resume") } else { add("Pause Printing", "pause") }
            add("Stop Printing", "stop");
        }
        if light["on"] != true {
            add("Enable Light", "light-on");
        }
        if light["on"] != false {
            add("Disable Light", "light-off");
        }
        if lan {
            add("Preheat for PLA (60 °C / 220 °C)", "pla");
            add("Preheat for PETG (80 °C / 250 °C)", "petg");
            add("Cool Down", "cool");
        }
        ids
    }

    fn row(view: &mut View, one: &Value, files: bool) -> Value {
        let (id, status) = (kit::text(one, "id"), &one["status"]);
        let cloud = !one["account"].is_null();
        let mut subtitle = match (cloud, one["signedIn"] == true) {
            (false, _) => kit::text(one, "ip").to_owned(),
            (true, true) => "Bambu Cloud".into(),
            (true, false) => "Bambu Cloud, sign-in needed".into(),
        };
        let mut actions = vec![];
        let (mut extras, mut color) = (vec![], "secondarytext");
        if files {
            actions.push(view.action("Open Printer", "push", json!({"kind": "files", "id": id})));
        } else {
            actions.push(view.action("View AMS Content", "push", json!({"kind": "ams", "id": id})));
            actions.push(view.action("Refresh Printer Status", "refresh", Value::Null));
            actions.extend(Self::orders(view, one, status));
            let (label, tint) = state(status);
            color = tint;
            extras.push(label);
            if is_busy(status) {
                let job = kit::text(status, "job");
                let job = job.strip_suffix(".3mf").unwrap_or(job);
                let left = status["minutes"].as_u64().filter(|minutes| *minutes > 0).map(|minutes| format!("{} left", hours(minutes)));
                let layer = status["layer"].as_u64().zip(status["layers"].as_u64().filter(|n| *n > 0)).map(|(layer, layers)| format!("layer {layer} of {layers}"));
                for part in [Some(job.strip_suffix(".gcode").unwrap_or(job).to_owned()).filter(|job| !job.is_empty()), left, layer].into_iter().flatten() {
                    subtitle.push_str(&format!(" · {part}"));
                }
                extras.extend(status["percent"].as_f64().map(|percent| format!("{percent:.0}%")));
            }
            let trouble = kit::text(one, "trouble");
            if !trouble.is_empty() {
                subtitle.push_str(&format!(" · {trouble}"));
            }
            extras.push(Some(degrees(&status["nozzle"])).filter(|text| !text.is_empty()).map(|text| format!("Nozzle {text}")).unwrap_or_default());
            extras.push(Some(degrees(&status["bed"])).filter(|text| !text.is_empty()).map(|text| format!("Bed {text}")).unwrap_or_default());
            extras.push(match status["light"]["on"].as_bool() {
                Some(true) => "Light on".into(),
                Some(false) => "Light off".into(),
                None => String::new(),
            });
        }
        actions.extend(Self::adding(view, files));
        actions.push(view.action("Edit Printer", "push", json!({"kind": if cloud { "cloud" } else { "lan" }, "id": id, "printer": {"name": one["name"], "ip": one["ip"], "serial": one["serial"], "ams": one["ams"], "account": one["account"]}})));
        actions.push(kit::danger(view, "Remove Printer", "remove", json!({"id": id, "name": one["name"]})));
        Row { id, title: kit::text(one, "name"), subtitle: &subtitle, icon: kit::icon("🖨", color), extras, actions }.build()
    }

    fn adding(view: &mut View, files: bool) -> Vec<String> {
        let mut ids = vec![view.action("Add Printer", "push", json!({"kind": "lan"}))];
        if !files {
            ids.push(view.action("Add Cloud Printer", "push", json!({"kind": "cloud"})));
        }
        ids
    }

    fn draw_ams(screen: &Value, view: &mut View) -> Value {
        let (one, status) = (&screen["printer"], &screen["status"]);
        let again = view.action("Refresh AMS Status", "refresh", Value::Null);
        let orders = Self::orders(view, one, status);
        let mut children = vec![];
        for (index, unit) in kit::array(&status["units"]).iter().enumerate() {
            let letter = char::from(b'A' + u8::try_from(index).unwrap_or(25).min(25));
            let mut rows = vec![];
            for slot in kit::array(unit) {
                let (name, color) = (format!("{letter}{}", slot["number"]), kit::text(slot, "color"));
                let copy = if color.is_empty() { kit::copy(view, "Copy Slot Name", &name, "Slot name copied") } else { kit::copy(view, "Copy Filament Color", color, "Color copied") };
                let icon = if color.is_empty() { kit::icon("circle", "secondarytext") } else { kit::icon("●", color) };
                let material = Some(kit::text(slot, "material")).filter(|material| !material.is_empty()).unwrap_or("Empty");
                let left = slot["left"].as_u64().map(|left| format!("{left}% left")).unwrap_or_default();
                let actions = [vec![copy, again.clone()], orders.clone()].concat();
                rows.push(Row { id: &name, title: &name, subtitle: material, icon, extras: vec![color.into(), left], actions }.build());
            }
            if !rows.is_empty() {
                children.push(ui::section(&format!("AMS {letter}"), rows));
            }
        }
        if children.is_empty() {
            let (title, message) = match status["units"].as_array() {
                None => ("No AMS Data", "The printer has not reported an AMS."),
                Some(units) if units.is_empty() => ("No AMS Units", "The printer reports that no AMS is connected."),
                Some(_) => ("No AMS Slot Data", "The printer reports an AMS without its slots."),
            };
            children.push(kit::nothing(title, message, &[vec![again], orders].concat()));
        }
        kit::list(children, json!({"searchBarPlaceholder": "Search slots or materials"}))
    }

    fn draw_files(screen: &Value, view: &mut View) -> Value {
        let again = kit::refresh(view);
        let local = &screen["local"];
        let pick = view.action(if local.is_object() { "Choose Another File…" } else { "Choose File…" }, "push", json!({"kind": "pick", "id": screen["id"]}));
        let row = if local.is_object() {
            let send = view.action("Send to Printer", "upload", local["path"].clone());
            let size = local["size"].as_u64().map(bytes).unwrap_or_default();
            Row { id: "upload", title: &format!("Upload {}", kit::text(local, "name")), subtitle: &size, icon: kit::icon("upload", "blue"), actions: vec![send, pick, again.clone()], ..Row::default() }.build()
        } else {
            Row { id: "upload", title: "Upload a File", subtitle: "Send a .3mf or .gcode file to the printer", icon: kit::icon("upload", "blue"), actions: vec![pick, again.clone()], ..Row::default() }.build()
        };
        let mut children = vec![ui::section("Upload", vec![row])];
        let (shown, more) = kit::visible(screen, kit::array(&screen["files"]).iter(), |file| kit::text(file, "name").to_owned());
        let mut rows = vec![];
        for file in shown {
            let name = kit::text(file, "name");
            let usual = if screen["printer"]["ams"] == true { "Print with AMS" } else { "Print without AMS" };
            let mut print = |title: &str, ams: bool| view.action(title, "print", json!({"file": name, "ams": ams}));
            let on = screen["printer"]["ams"] == true;
            let actions = vec![print(usual, on), print(if on { "Print without AMS" } else { "Print with AMS" }, !on), again.clone()];
            let icon = if is_project(name) { kit::icon("📦", "blue") } else { kit::icon("document", "secondarytext") };
            let extras = vec![file["size"].as_u64().map(bytes).unwrap_or_default(), kit::text(file, "date").into()];
            rows.push(Row { id: name, title: name, icon, extras, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let title = if kit::array(&screen["files"]).is_empty() { "No printable files on the card" } else { "No file fits the search" };
            rows.push(Row { id: "none", title, icon: kit::icon("document", "secondarytext"), actions: vec![again], ..Row::default() }.build());
        }
        children.push(ui::section("SD Card", rows));
        kit::list(children, kit::props(screen, "Search the files on the card", more))
    }

    fn draw_form(screen: &Value, view: &mut View) -> (String, Value) {
        let old = &screen["printer"];
        let editing = !kit::text(screen, "id").is_empty();
        let input = |kind: &str, id: &str, title: &str, value: &str, extra: Value| kit::field(kind, id, title, json!(value), extra);
        let ams = |id: &str| kit::field("Checkbox", id, "Use AMS", json!(old["ams"] == true), json!({"label": "Use the AMS unless I choose otherwise"}));
        let (mut children, mut actions) = (vec![], vec![]);
        let title = match kit::text(screen, "kind") {
            "pick" => {
                let extra = json!({"allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true, "info": "A .3mf or .gcode file", "required": true});
                children.push(kit::field("FilePicker", "files", "File", json!([]), extra));
                actions.push(view.submit("Send to Printer", "upload", Value::Null));
                "Send a File"
            }
            "lan" => {
                children.push(kit::describe("", "Tezbar talks to the printer in your own network. Printers make their own security certificate, which no authority vouches for: Tezbar accepts it for the address you enter here and for nothing else."));
                children.push(input("TextField", "name", "Name", kit::text(old, "name"), json!({"placeholder": "Workshop A1", "required": true})));
                children.push(input("TextField", "ip", "IP Address", kit::text(old, "ip"), json!({"placeholder": "192.168.1.50", "required": true})));
                children.push(input("TextField", "serial", "Serial Number", kit::text(old, "serial"), json!({"placeholder": "00M00A1B2C3D", "required": true})));
                let known = editing && old["account"].is_null();
                let hint = if known { "Leave empty to keep the saved code" } else { "In the LAN settings on the printer" };
                children.push(input("PasswordField", "code", "Access Code", "", json!({"placeholder": hint, "required": !known})));
                children.push(ams("ams"));
                actions.push(view.submit(if editing { "Save Printer" } else { "Add Printer" }, "save-lan", Value::Null));
                if known {
                    actions.push(view.action("Switch to Bambu Cloud", "switch", json!("cloud")));
                }
                if editing { "Edit Printer" } else { "Add Printer" }
            }
            "signin" => {
                children.push(kit::describe("", "Through Bambu Cloud you see the status without LAN mode. From other apps it accepts only the order for the light. The password goes to Bambu Lab once and is not saved."));
                let sent = screen["sent"] == true;
                let regions = [("global", "Global"), ("china", "China")].map(|(id, title)| (id.to_owned(), title.to_owned()));
                children.push(kit::choice("region", "Region", cloud::region(kit::text(screen, "region")), regions.into()));
                children.push(input("TextField", "email", "Email", kit::text(screen, "email"), json!({"placeholder": "you@example.com", "required": true})));
                if sent {
                    children.push(input("TextField", "code", "Verification Code", "", json!({"placeholder": "From the message Bambu Lab sent you", "required": true})));
                } else {
                    children.push(input("PasswordField", "password", "Password", "", json!({"placeholder": "Leave empty to get a code by email", "info": "Accounts that sign in with Google, Apple or Facebook have no password. Leave it empty."})));
                }
                actions.push(view.submit(if sent { "Verify Code" } else { "Sign In" }, "sign-in", Value::Null));
                if sent {
                    actions.push(view.action("Start Again", "again", Value::Null));
                }
                if screen["others"] == true {
                    actions.push(view.action("Use Another Signed-In Account", "other", Value::Null));
                }
                if editing && !old["account"].is_null() {
                    actions.push(view.action("Switch to LAN Connection", "switch", json!("lan")));
                }
                "Sign In to Bambu Cloud"
            }
            _ => {
                let pairs = |list: &Value| kit::array(list).iter().map(|one| (kit::show(&one[0]), kit::show(&one[1]))).collect::<Vec<_>>();
                let mut account = kit::choice("account", "Account", kit::text(screen, "account"), pairs(&screen["accounts"]));
                kit::live(view, &mut account, "account");
                children.push(account);
                let round = kit::text(screen, "account");
                let options = pairs(&screen["devices"]);
                if options.is_empty() {
                    children.push(kit::describe("Printer", "This account has no printer."));
                } else {
                    let first = options[0].0.clone();
                    let chosen = Some(kit::text(old, "serial")).filter(|serial| !serial.is_empty()).unwrap_or(&first).to_owned();
                    children.push(kit::choice(&format!("serial-{round}"), "Printer", &chosen, options));
                }
                children.push(input("TextField", "name", "Name", kit::text(old, "name"), json!({"placeholder": "Same as in Bambu Handy"})));
                children.push(ams("ams"));
                actions.push(view.submit(if editing { "Save Printer" } else { "Add Printer" }, "save-cloud", Value::Null));
                actions.push(view.action("Reload Printers", "refresh", Value::Null));
                actions.extend(Self::account_actions(view));
                if editing && !old["account"].is_null() {
                    actions.push(view.action("Switch to LAN Connection", "switch", json!("lan")));
                }
                if editing { "Edit Cloud Printer" } else { "Add Cloud Printer" }
            }
        };
        (title.into(), kit::form(children, actions))
    }

    fn account_actions(view: &mut View) -> Vec<String> {
        vec![view.action("Sign In to Another Account", "another", Value::Null), kit::danger(view, "Sign Out of This Account", "sign-out", Value::Null)]
    }

    async fn load_cloud(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let all = sessions(ctx).await?;
        let wanted = [kit::text(screen, "account"), kit::text(&screen["printer"], "account")].into_iter().find(|name| !name.is_empty()).map(str::to_owned);
        // A printer never moves to another account by itself: the user signs in again or chooses.
        let session = match &wanted {
            Some(name) => all.iter().find(|session| session.username == *name),
            None => all.first(),
        };
        let Some(session) = session else {
            screen["kind"] = json!("signin");
            screen["others"] = json!(!all.is_empty());
            return Ok(());
        };
        screen["account"] = json!(session.username);
        screen["accounts"] = all.iter().map(|session| json!([session.username, session.email])).collect();
        let found = cloud::printers(session).await?;
        let mut devices: Vec<Value> = found.iter().map(|(serial, _, title)| json!([serial, title])).collect();
        let old = kit::text(&screen["printer"], "serial");
        if !old.is_empty() && !found.iter().any(|(serial, ..)| serial == old) {
            devices.insert(0, json!([old, format!("{}, not in this account", kit::text(&screen["printer"], "name"))]));
        }
        screen["names"] = found.iter().map(|(serial, name, _)| json!([serial, name])).collect();
        screen["devices"] = json!(devices);
        Ok(())
    }

    async fn load_files(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let printer = printer(ctx, payload, kit::text(screen, "id")).await?;
        screen["printer"] = printer.public();
        screen["local"] = selected(ctx).await.unwrap_or_default();
        screen["search"] = json!("here");
        let mut server = ftp::Files::open(&printer.ip, &printer.code).await?;
        let (today, mut all) = (chrono::Local::now().date_naive(), vec![]);
        for folder in ["", "cache", "model"] {
            match server.list(&format!("/{folder}"), today).await {
                Ok(found) => all.extend(found.into_iter().map(|file| ftp::Entry { name: if folder.is_empty() { file.name } else { format!("{folder}/{}", file.name) }, ..file })),
                // Not every printer has the two inner folders.
                Err(fault) if !folder.is_empty() && fault.status >= 400 => {}
                Err(fault) => return Err(fault),
            }
        }
        server.close().await;
        all.retain(|file| is_printable(&file.name) && !file.name.rsplit('/').next().unwrap_or_default().starts_with("._"));
        all.sort_by_key(|file| (!is_project(&file.name), std::cmp::Reverse(file.at)));
        all.truncate(5000);
        screen["files"] = all.iter().map(|file| json!({"name": file.name, "size": file.size, "date": file.date})).collect();
        Ok(())
    }

    async fn upload(ctx: &ExtensionContext, payload: &Value, screen: &Value, data: &Value) -> Result<After, Fault> {
        // The question below may take a part of the time that the command has.
        let begun = std::time::Instant::now();
        let typed = &payload["formValues"]["files"];
        let raw = data.as_str().or_else(|| typed[0].as_str()).or_else(|| typed.as_str()).ok_or_else(|| Fault::titled("No File Chosen", "Choose a .3mf or .gcode file."))?;
        let path = Path::new(raw);
        let about = local(path).await.ok_or_else(|| Fault::titled("File Not Found", "The file was moved or deleted."))?;
        let (name, size) = (kit::text(&about, "name").to_owned(), about["size"].as_u64().unwrap_or(0));
        if let Some(why) = odd_file(&name, size) {
            return Err(Fault::titled("Cannot Send the File", why));
        }
        let printer = printer(ctx, payload, kit::text(screen, "id")).await?;
        let today = chrono::Local::now().date_naive();
        let mut server = ftp::Files::open(&printer.ip, &printer.code).await?;
        if server.list("/", today).await?.iter().any(|file| file.name.eq_ignore_ascii_case(&name)) {
            // Nobody knows how long the answer takes, so the connection does not wait for it.
            server.close().await;
            if !kit::confirm(ctx, "Replace the file on the printer?", &format!("{} already has a file named {name}.", printer.name), "Replace").await? {
                return Ok(After::Stay);
            }
            server = ftp::Files::open(&printer.ip, &printer.code).await?;
        }
        let part = "A part of the file may be on the printer. Do not print it; send the file again.";
        let left = UPLOAD.saturating_sub(begun.elapsed());
        let sent = timeout(left, server.upload(path, &name)).await.unwrap_or_else(|_| Err(Fault::titled("The Upload Took Too Long", format!("It was stopped after {} seconds.", left.as_secs()))));
        sent.map_err(|fault| Fault { message: format!("{} {part}", fault.message), ..fault })?;
        let there = server.list("/", today).await?.into_iter().find(|file| file.name == name).map(|file| file.size);
        server.close().await;
        if there != Some(size) {
            return Err(Fault::titled("The Upload Is Not Complete", part));
        }
        Ok(if screen["kind"] == "pick" { After::Back(format!("Sent {name}")) } else { After::Done(format!("Sent {name}")) })
    }

    async fn save(ctx: &ExtensionContext, verb: &str, payload: &Value, screen: &Value) -> Result<After, Fault> {
        let typed = |name: &str| ui::clean_line(kit::text(&payload["formValues"], name), 200);
        let id = kit::text(screen, "id");
        let ams = payload["formValues"]["ams"] == true;
        if verb == "save-cloud" {
            let account = kit::text(screen, "account");
            let serial = serial(&typed(&format!("serial-{account}"))).ok_or_else(|| Fault::titled("Choose a Printer", "The account has to have a printer."))?;
            // Never tie a printer to an account that does not own it.
            let owned = kit::array(&screen["names"]).iter().find(|one| one[0] == serial);
            if owned.is_none() && screen["printer"]["account"] != account {
                return Err(Fault::titled("Not in This Account", "Choose another printer or another account."));
            }
            let title = owned.map(|one| kit::show(&one[1])).unwrap_or_default();
            let name = [typed("name"), title, serial.clone()].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
            let id = save_printer(ctx, payload, id, json!({"name": name, "ip": "", "serial": serial, "ams": ams, "account": account})).await?;
            keep(ctx, "codes", &id, Value::Null).await?;
            return Ok(After::Back(format!("Saved {name}")));
        }
        let name = typed("name");
        let wrong = |title: &str, message: &str| Fault::titled(title, message);
        if name.is_empty() {
            return Err(wrong("Name Missing", "Give the printer a name."));
        }
        let ip = tls::address(&typed("ip")).ok_or_else(|| wrong("Check the IP Address", "Enter only the address, for example 192.168.1.50."))?;
        let serial = serial(&typed("serial")).ok_or_else(|| wrong("Check the Serial Number", "It has only letters and digits."))?;
        let given = kit::text(&payload["formValues"], "code").trim().to_owned();
        let code = if given.is_empty() && !id.is_empty() { printer(ctx, payload, id).await?.code } else { code(&given).unwrap_or_default() };
        if code.is_empty() {
            return Err(wrong("Check the Access Code", "You find it in the LAN settings on the printer."));
        }
        let id = save_printer(ctx, payload, id, json!({"name": name, "ip": ip, "serial": serial, "ams": ams})).await?;
        keep(ctx, "codes", &id, json!(code)).await?;
        Ok(After::Back(format!("Saved {name}")))
    }

    async fn sign_in(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let typed = |name: &str| kit::text(&payload["formValues"], name).trim().to_owned();
        let (region, email) = (cloud::region(&typed("region")), typed("email"));
        if !email.contains('@') || email.len() > 200 || email.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(Fault::titled("Check the Email Address", "Enter the address of your Bambu Lab account."));
        }
        let session = if screen["sent"] == true {
            let code = typed("code");
            if code.is_empty() || code.len() > 20 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(Fault::titled("Check the Code", "Enter the code from the message Bambu Lab sent you."));
            }
            Some(cloud::sign_in_with_code(region, &email, &code).await?)
        } else {
            // Spaces around a password belong to it.
            cloud::sign_in(region, &email, kit::text(&payload["formValues"], "password")).await?
        };
        let Some(session) = session else {
            screen["sent"] = json!(true);
            screen["region"] = json!(region);
            screen["email"] = json!(email);
            return Ok(After::Said("Code sent. Look into your mail".into()));
        };
        keep(ctx, "sessions", &session.username, session.json()).await?;
        *screen = json!({"kind": "cloud", "id": screen["id"], "printer": screen["printer"], "account": session.username});
        Ok(After::Done("Signed in".into()))
    }

    async fn give(ctx: &ExtensionContext, payload: &Value, data: &Value) -> Result<After, Fault> {
        let printer = printer(ctx, payload, kit::text(data, "id")).await?;
        let what = kit::text(data, "what");
        let node = if data["node"] == "camera_light" { "camera_light" } else { "chamber_light" };
        let Some((orders, said, question)) = order(what, node, &printer) else { return Ok(After::Redraw) };
        if printer.account.is_some() && !what.starts_with("light") {
            return Err(Fault::titled("Not Possible Through Bambu Cloud", "From other apps it accepts only the order for the light."));
        }
        if let Some((mut message, button)) = question {
            let job = kit::text(data, "job");
            if !job.is_empty() && matches!(what, "pause" | "resume" | "stop") {
                message.push_str(&format!("\n\nPrint: {job}"));
            }
            if !kit::confirm(ctx, &format!("{button} on {}?", printer.name), &message, button).await? {
                return Ok(After::Stay);
            }
        }
        printer.send(&orders).await?;
        Ok(After::Done(said.into()))
    }

    async fn print(ctx: &ExtensionContext, payload: &Value, screen: &Value, data: &Value) -> Result<After, Fault> {
        let printer = printer(ctx, payload, kit::text(screen, "id")).await?;
        let (file, ams) = (kit::text(data, "file"), data["ams"] == true);
        let message = format!("File: {file}\nAMS: {}\n\nThe printer heats up and starts at once. Make sure that its plate is empty.", if ams { "on" } else { "off" });
        if !kit::confirm(ctx, &format!("Start printing on {}?", printer.name), &message, "Print").await? {
            return Ok(After::Stay);
        }
        printer.send(&[print_order(file, ams, chrono::Utc::now().timestamp_millis())]).await?;
        Ok(After::Said(format!("Sent the print of {file}")))
    }
}

/// Name and size of a file on this computer.
async fn local(path: &Path) -> Option<Value> {
    let about = tokio::fs::metadata(path).await.ok().filter(|about| about.is_file() && path.is_absolute())?;
    Some(json!({"path": path.to_str()?, "name": path.file_name()?.to_str()?, "size": about.len()}))
}

/// The first printable file among those selected in the file manager.
async fn selected(ctx: &ExtensionContext) -> Option<Value> {
    let answer = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.ok()?;
    let list = ["files", "paths"].into_iter().find_map(|name| answer.get(name)).unwrap_or(&answer);
    let word = |one: &Value| one.as_str().or_else(|| one["path"].as_str()).map(str::to_owned);
    let paths: Vec<String> = match list {
        Value::Array(list) => list.iter().filter_map(word).collect(),
        one => word(one).into_iter().collect(),
    };
    local(Path::new(paths.iter().find(|path| is_printable(path))?)).await
}

impl App for Bambu {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": "printers", "files": command == "bambulab-print"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match kit::text(screen, "kind") {
            "ams" => {
                let printer = printer(ctx, payload, kit::text(screen, "id")).await?;
                screen["printer"] = printer.public();
                screen["status"] = printer.status().await?;
            }
            "files" => Self::load_files(ctx, payload, screen).await?,
            "cloud" => Self::load_cloud(ctx, screen).await?,
            "printers" => {
                let mut all = printers(ctx, payload).await?;
                if screen["files"] == true {
                    // Bambu Cloud has no way to the card.
                    all.retain(|printer| printer.account.is_none());
                    screen["printers"] = all.iter().map(Printer::public).collect();
                    return Ok(());
                }
                let look = |printer: Printer| async move {
                    let mut one = printer.public();
                    match printer.status().await {
                        Ok(status) => one["status"] = status,
                        Err(fault) => one["trouble"] = json!(fault.title),
                    }
                    one
                };
                screen["printers"] = json!(kit::fan_out(all, 8, look).await);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "printers" => {
                let files = screen["files"] == true;
                let mut rows: Vec<Value> = kit::array(&screen["printers"]).iter().map(|one| Self::row(view, one, files)).collect();
                if rows.is_empty() {
                    let ids = Self::adding(view, files);
                    rows.push(kit::nothing("No Printers", "Add a printer with its address, serial number and access code.", &ids));
                }
                ("Printers".into(), kit::list(rows, json!({"searchBarPlaceholder": "Search printers"})))
            }
            "ams" => (kit::text(&screen["printer"], "name").into(), Self::draw_ams(screen, view)),
            "files" => (kit::text(&screen["printer"], "name").into(), Self::draw_files(screen, view)),
            _ => Self::draw_form(screen, view),
        }
    }

    fn exits(&self, screen: &Value, view: &mut View) -> Vec<String> {
        if screen["kind"] == "cloud" { Self::account_actions(view) } else { vec![] }
    }

    fn due(&self, screen: &Value) -> bool {
        // Printers that are switched off would hold up every tick.
        let online = kit::array(&screen["printers"]).iter().any(|one| one["status"].is_object());
        screen["kind"] == "ams" || screen["files"] != true && online
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "order" => Self::give(ctx, payload, &data).await,
            "print" => Self::print(ctx, payload, screen, &data).await,
            "upload" => Self::upload(ctx, payload, screen, &data).await,
            "save-lan" | "save-cloud" => Self::save(ctx, verb, payload, screen).await,
            "sign-in" => Self::sign_in(ctx, payload, screen).await,
            "again" => {
                screen["sent"] = json!(false);
                Ok(After::Redraw)
            }
            "account" => {
                screen["account"] = json!(kit::text(&payload["formValues"], "value"));
                Ok(After::Reload)
            }
            "another" => {
                *screen = json!({"kind": "signin", "id": screen["id"], "printer": screen["printer"], "others": true});
                Ok(After::Redraw)
            }
            "other" => {
                let first = sessions(ctx).await?.into_iter().next().map(|session| session.username);
                *screen = json!({"kind": "cloud", "id": screen["id"], "printer": screen["printer"], "account": first});
                Ok(After::Reload)
            }
            "sign-out" => {
                keep(ctx, "sessions", kit::text(screen, "account"), Value::Null).await?;
                screen["account"] = Value::Null;
                Ok(After::Done("Signed out".into()))
            }
            "switch" => {
                *screen = json!({"kind": data, "id": screen["id"], "printer": screen["printer"]});
                Ok(After::Reload)
            }
            "remove" => {
                let id = kit::text(&data, "id");
                if !kit::confirm(ctx, &format!("Remove {}?", kit::text(&data, "name")), "Tezbar forgets the printer and its access code. The printer itself is not changed.", "Remove Printer").await? {
                    return Ok(After::Stay);
                }
                write_printer(ctx, id, if id == LEGACY { json!(false) } else { Value::Null }).await?;
                keep(ctx, "codes", id, Value::Null).await?;
                Ok(After::Done("Printer removed".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Bambu, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lab() -> Printer {
        Printer { id: "1".into(), name: "A1".into(), ip: "192.0.2.1".into(), serial: "00M00A".into(), code: "secret".into(), ams: true, account: None, session: None }
    }

    #[test]
    fn a_report_is_cut_to_what_is_shown() {
        let status = preview(&json!({
            "gcode_state": "RUNNING", "mc_percent": 41.6, "mc_remaining_time": 65, "layer_num": 3, "total_layer_num": 100, "subtask_name": "Куб.gcode.3mf\n", "nozzle_temper": 219.96, "bed_temper": 60,
            "lights_report": [{"node": "work_light", "mode": "on"}, {"node": "chamber_light", "mode": "off"}],
            "ams": {"ams": [{"id": "0", "tray": [{"id": "0", "tray_type": "PLA", "tray_color": "FF0000FF", "remain": 80}, {"id": "1"}, {"id": 9, "tray_color": "zz", "remain": -1}]}]},
        }));
        assert_eq!((state(&status).0.as_str(), is_busy(&status), degrees(&status["nozzle"]).as_str(), degrees(&status["bed"]).as_str()), ("Printing", true, "220°C", "60°C"));
        assert_eq!(status["light"], json!({"node": "chamber_light", "on": false}));
        assert_eq!(status["units"][0][0], json!({"number": 1, "material": "PLA", "color": "#FF0000", "left": 80}));
        assert_eq!((&status["units"][0][1]["number"], &status["units"][0][2]), (&json!(2), &json!({"number": 10, "material": "", "color": null, "left": null})));
        let old = |light: Value| preview(&json!({"lights_report": light}))["light"]["on"].clone();
        assert_eq!([old(json!("on")), old(json!(0)), old(json!("x")), old(Value::Null)], [json!(true), json!(false), Value::Null, Value::Null]);
        assert_eq!(preview(&json!({"mc_percent": 400}))["percent"], Value::Null);
        assert_eq!((hours(65), bytes(0), bytes(1536), bytes(3 << 30)), ("1h05".into(), "0 B".into(), "1.5 KB".into(), "3 GB".into()));
    }

    #[test]
    fn orders_have_the_form_the_printer_knows() {
        let sent = |what: &str| order(what, "chamber_light", &lab()).unwrap();
        assert_eq!(sent("stop").0, [json!({"print": {"sequence_id": "6000", "command": "stop"}})]);
        assert_eq!(sent("petg").0[1]["print"]["param"], "M104 S250\n");
        assert_eq!(sent("light-on").0[0]["system"]["led_mode"], "on");
        for asks in ["pause", "resume", "stop", "pla", "petg"] {
            assert!(sent(asks).2.is_some(), "{asks}");
        }
        assert!(order("explode", "", &lab()).is_none());
        let print = &print_order("cache/a b.gcode.3mf", true, 7)["print"];
        assert_eq!((&print["command"], &print["param"], &print["url"], &print["use_ams"]), (&json!("project_file"), &json!("Metadata/plate_1.gcode"), &json!("file:///sdcard/cache/a b.gcode.3mf"), &json!(true)));
        assert_eq!(print_order("model/x.GCODE", false, 7)["print"]["param"], "x.GCODE");
    }

    #[test]
    fn names_numbers_and_codes_are_checked() {
        assert_eq!((odd_file("Куб 🚀.3mf", 5), odd_file("a.gcode", LARGEST)), (None, None));
        for (name, size) in [("a.stl", 5), ("a\r\nDELE x.3mf", 5), ("../a.3mf", 5), (".3mf", 5), ("a.3mf", 0), ("a.3mf", LARGEST + 1), (&*("x".repeat(300) + ".3mf"), 5)] {
            assert!(odd_file(name, size).is_some(), "{name}");
        }
        assert_eq!((serial(" 00M00A1B "), code(" 12345678 ")), (Some("00M00A1B".into()), Some("12345678".into())));
        for bad in ["", "a/b/#", "+", "a b c d", "серия"] {
            assert_eq!(serial(bad), None, "{bad}");
        }
        assert_eq!((code("a\r\nb"), code("")), (None, None));
    }

    #[test]
    fn a_screen_never_learns_the_access_code() {
        assert!(!lab().public().to_string().contains("secret"));
    }
}
