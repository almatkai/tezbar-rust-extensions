//! Tuya Smart: the devices of a Tuya or Smart Life account.
//!
//! These are real things in a home. Every command is sent once and never repeated, and what is shown
//! afterwards is what Tuya or the device reports, not what was asked for.
use crate::{
    kit::{self, array, text, After, App, Fault, Page, Row, View},
    secrets,
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local};
use hmac::{Hmac, Mac};
use model::Kind;
use reqwest::Method;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};
use tokio::sync::Mutex;

mod lan;
mod model;

const SERVICE: &str = "Tuya";
const PLATFORM: &str = "https://platform.tuya.com/";
const STORE: &str = "devices";
/// Address and key of every device in the local network.
const ROUTES: &str = "devices";
const REGIONS: [&str; 6] = [
    "https://openapi.tuyaus.com",
    "https://openapi.tuyaeu.com",
    "https://openapi.tuyain.com",
    "https://openapi-weaz.tuyaeu.com",
    "https://openapi.tuyacn.com",
    "https://openapi-ueaz.tuyaus.com",
];
/// The project has no right to use the cloud (anymore). The devices still work locally.
const NO_PLAN: [i64; 3] = [1106, 28_841_002, 28_841_105];
const EXPIRED: i64 = 1010;
const FILTERS: [(&str, &str); 5] = [("all", "All"), ("online", "Online"), ("offline", "Offline"), ("on", "On"), ("off", "Off")];

struct Token {
    account: String,
    token: String,
    until: Instant,
}

static TOKEN: Mutex<Option<Token>> = Mutex::const_new(None);

struct Tuya {
    id: String,
    secret: String,
    region: String,
    unit: String,
}

/// What Tuya means by a number. It answers with HTTP 200 also when it refuses.
fn refusal(answer: &Value) -> Fault {
    let code = answer["code"].as_i64().unwrap_or(0);
    let (title, message, settings) = match code {
        1004 | 1114 => ("Keys Not Accepted", "The signature is wrong. Check the Access ID and the Access Secret in the extension settings.", true),
        EXPIRED | 1011 => ("Sign-In Expired", "Tuya did not accept the sign-in. If this happens again, check the Access ID and the Access Secret.", true),
        1013 => ("Wrong Time", "Tuya refuses requests from a computer whose clock is wrong. Set the clock and try again.", false),
        1101 | 2009 => ("Access ID Not Accepted", "Tuya does not know this Access ID in the chosen region. Check both in the extension settings.", true),
        1106 => ("No Permission", "Look in the Tuya Developer Platform whether the IoT Core subscription is active, and whether your app account is linked under Devices, not under Users.", false),
        28_841_002 => ("Cloud Plan Expired", "Renew the IoT Core subscription of your project in the Tuya Developer Platform.", false),
        28_841_105 => ("Project Not Authorized", "Subscribe your project to IoT Core and authorize it in the Tuya Developer Platform.", false),
        _ => {
            let said = kit::short(text(answer, "msg"), 200);
            return Fault { code, ..Fault::titled("Request Refused", format!("Tuya reports error {code}: {said}")) };
        }
    };
    let fault = Fault { settings, code, ..Fault::titled(title, message) };
    if settings { fault } else { fault.link("Open Tuya Developer Platform", PLATFORM) }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a request consists of for the signature: the address without the server, its query sorted
/// by name and not encoded.
struct Signed<'a> {
    method: &'a str,
    url: &'a str,
    /// `name:value` lines of headers that are signed as well.
    headers: &'a str,
    body: &'a str,
}

fn find<'a>(devices: &'a Value, id: &str) -> Option<&'a Value> {
    array(devices).iter().find(|device| text(device, "id") == id)
}

impl Tuya {
    fn new(preferences: &Value) -> Self {
        let get = |name: &str| text(preferences, name).trim().to_owned();
        Self { id: get("accessId"), secret: get("accessSecret"), region: get("region"), unit: get("temperatureUnit") }
    }

    fn check(&self) -> Result<(), Fault> {
        let missing = |title: &str, message: &str| Err(Fault::setup(title, message).link("Open Tuya Developer Platform", PLATFORM));
        if self.id.is_empty() || self.secret.is_empty() {
            return missing("Tuya Keys Missing", "Create a cloud project in the Tuya Developer Platform, link your app account under Devices, and enter the Access ID and the Access Secret of the project in the extension settings.");
        }
        if !REGIONS.contains(&self.region.as_str()) {
            return missing("Region Missing", "Choose the data center of your Tuya account in the extension settings.");
        }
        Ok(())
    }

    fn sign(&self, token: &str, time: &str, nonce: &str, request: &Signed<'_>) -> String {
        let hash = hex(&Sha256::digest(request.body));
        let what = format!("{}{token}{time}{nonce}{}\n{hash}\n{}\n{}", self.id, request.method, request.headers, request.url);
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(self.secret.as_bytes()).expect("HMAC takes keys of any length");
        mac.update(what.as_bytes());
        hex(&mac.finalize().into_bytes()).to_uppercase()
    }

    /// One request. Reads may be repeated by `kit::read`; a change (with a body) is sent once.
    async fn call(&self, token: &str, path: &str, query: Option<(&str, &str)>, body: Option<Value>) -> Result<Value, Fault> {
        let change = body.is_some();
        let method = if change { Method::POST } else { Method::GET };
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        let join = |value: &str| query.map_or(path.to_owned(), |(name, _)| format!("{path}?{name}={value}"));
        let raw = query.map_or("", |(_, value)| value);
        let (url, plain) = (join(&sdk::encode_component(raw).replace("%2C", ",")), join(raw));
        let build = || {
            let time = chrono::Utc::now().timestamp_millis().to_string();
            let nonce = format!("{:016x}{time}", getrandom::u64().unwrap_or_default());
            let sign = self.sign(token, &time, &nonce, &Signed { method: method.as_str(), url: &plain, headers: "", body: &body });
            let mut request = Request::new(method.clone(), format!("{}{url}", self.region));
            for (name, value) in [("client_id", self.id.as_str()), ("sign", &sign), ("t", &time), ("sign_method", "HMAC-SHA256"), ("nonce", &nonce), ("access_token", token)] {
                if !value.is_empty() {
                    request = request.header(name, value);
                }
            }
            if change { request.body(Body::Bytes(body.clone().into_bytes(), "application/json".into())) } else { request }
        };
        let reply = if change { kit::write(build()).await? } else { kit::read(build).await? };
        // An unreadable answer to a change leaves open whether it happened.
        let answer = kit::judge(reply, SERVICE).map_err(|fault| Fault { unsure: change && (fault.unsure || fault.code == 0), ..fault })?;
        if answer["success"] == true { Ok(answer["result"].clone()) } else { Err(refusal(&answer)) }
    }

    async fn token(&self) -> Result<String, Fault> {
        self.check()?;
        let account = format!("{} {} {}", self.region, self.id, self.secret);
        let mut kept = TOKEN.lock().await;
        // A minute is left for the request itself.
        if let Some(kept) = kept.as_ref().filter(|kept| kept.account == account && kept.until > Instant::now() + Duration::from_secs(60)) {
            return Ok(kept.token.clone());
        }
        let answer = self.call("", "/v1.0/token", Some(("grant_type", "1")), None).await?;
        let token = text(&answer, "access_token").to_owned();
        if token.is_empty() {
            return Err(Fault::titled("No Sign-In", "Tuya gave no access token. Try again later."));
        }
        let lasts = answer["expire_time"].as_u64().unwrap_or(0).min(7200);
        *kept = Some(Token { account, token: token.clone(), until: Instant::now() + Duration::from_secs(lasts) });
        Ok(token)
    }

    async fn get(&self, path: &str, query: Option<(&str, &str)>) -> Result<Value, Fault> {
        let first = self.call(&self.token().await?, path, query, None).await;
        if !first.as_ref().is_err_and(|fault| fault.code == EXPIRED) {
            return first;
        }
        *TOKEN.lock().await = None;
        self.call(&self.token().await?, path, query, None).await
    }

    /// `[(device ids, functions)]`. They only add names and choices, so they may be missing.
    async fn functions(&self, ids: &[String]) -> Vec<(Value, Vec<Value>)> {
        let mut all = vec![];
        for some in ids.chunks(20) {
            let answer = self.get("/v1.0/devices/functions", Some(("device_ids", &some.join(",")))).await.unwrap_or_default();
            all.extend(array(&answer).iter().map(|group| (group["devices"].clone(), kit::objects(&group["functions"]))));
        }
        all
    }

    /// Reads all devices and saves them. `full` also asks what their functions are called.
    async fn fetch(&self, ctx: &ExtensionContext, full: bool) -> Result<Value, Fault> {
        let (mut found, mut after) = (vec![], String::new());
        for _ in 0..50 {
            let query = (!after.is_empty()).then_some(("last_row_key", after.as_str()));
            let answer = self.get("/v1.0/iot-01/associated-users/devices", query).await?;
            found.extend(kit::objects(&answer["devices"]).into_iter().filter(|device| !text(device, "id").is_empty()));
            after = text(&answer, "last_row_key").to_owned();
            if answer["has_more"] != true || after.is_empty() {
                break;
            }
        }
        let ids: Vec<String> = found.iter().map(|device| text(device, "id").to_owned()).collect();
        let (functions, categories) = match full && !found.is_empty() {
            true => tokio::join!(self.functions(&ids), self.get("/v1.0/iot-03/device-categories", None)),
            false => (vec![], Ok(Value::Null)),
        };
        let routes: Map<String, Value> = found.iter()
            .filter(|device| !text(device, "local_key").is_empty())
            .map(|device| (text(device, "id").to_owned(), json!({"key": device["local_key"], "ip": device["ip"]})))
            .collect();
        // Without them the cloud still works.
        let _ = secrets::save(ctx, ROUTES, routes.into()).await;
        let categories: Map<String, Value> = array(&categories.unwrap_or_default()).iter().map(|c| (text(c, "code").to_owned(), json!(kit::short(text(c, "name"), 100)))).collect();
        let saved = kit::change(ctx, STORE, move |store| {
            let devices: Vec<Value> = found.iter().map(|device| {
                let id = text(device, "id");
                let known: Vec<Value> = functions.iter().filter(|(ids, _)| array(ids).iter().any(|one| one == id)).flat_map(|(_, all)| all.clone()).collect();
                model::merge(device, find(&store["devices"], id).unwrap_or(&Value::Null), &known)
            }).collect();
            store["devices"] = json!(devices);
            if !categories.is_empty() {
                store["categories"] = categories.into();
            }
            Ok(store.clone())
        });
        Ok(saved.await?)
    }

    /// The devices of the cloud, or the ones saved before if the project may not use it. Then the
    /// reason comes along.
    async fn devices(&self, ctx: &ExtensionContext, full: bool) -> Result<(Value, Option<String>), Fault> {
        match self.fetch(ctx, full).await {
            Ok(saved) => Ok((saved, None)),
            Err(fault) if NO_PLAN.contains(&fault.code) => {
                let saved = sdk::read_store(ctx, STORE).await?;
                if array(&saved["devices"]).is_empty() { Err(fault) } else { Ok((saved, Some(fault.into()))) }
            }
            Err(fault) => Err(fault),
        }
    }

    /// Sends one change through the cloud. Only if Tuya clearly refused it, for a reason that a
    /// device in the same network does not know, the device itself is asked, also once.
    async fn order(&self, ctx: &ExtensionContext, device: &Value, code: &str, value: &Value) -> Result<Option<Option<Value>>, Fault> {
        let id = text(device, "id");
        let path = format!("/v1.0/iot-03/devices/{}/commands", sdk::encode_component(id));
        let command = json!({"commands": [{"code": code, "value": value}]});
        // Without a sign-in nothing was sent, so nothing can have happened.
        let token = self.token().await.map_err(|fault| Fault { unsure: false, ..fault });
        let sent = match token {
            Ok(token) => self.call(&token, &path, None, Some(command)).await,
            Err(fault) => Err(fault),
        };
        let fault = match sent {
            // `false` is the answer of a device that did not take it.
            Ok(answer) if answer == false => Fault::titled("Not Accepted", "The device did not take the command."),
            Ok(_) => return Ok(None),
            Err(fault) => fault,
        };
        if fault.code == EXPIRED {
            *TOKEN.lock().await = None;
            return Err(Fault::titled("Nothing Sent", "The sign-in had expired. Try again."));
        }
        if fault.unsure || !(NO_PLAN.contains(&fault.code) || device["online"] != true) {
            return Err(fault);
        }
        let routes = secrets::load(ctx, ROUTES).await.unwrap_or_default();
        let (Some(address), Some(index)) = (lan::address(&routes[id]), lan::index(code)) else { return Err(fault) };
        let target = lan::Device { address, id, key: text(&routes[id], "key") };
        match lan::send(&target, index, &model::point(device, code)["value"], value).await {
            Ok(reported) => Ok(Some(reported)),
            Err(miss) => Err(Fault { unsure: miss.unsure, message: format!("{} The local network did not help either: {}", fault.message, miss.message), ..fault }),
        }
    }

    /// Sends one change and says what is reported afterwards. The saved devices come along if they
    /// are newer than before.
    async fn change(&self, ctx: &ExtensionContext, device: &Value, code: &str, value: Value) -> Result<(String, Option<Value>), Fault> {
        let before = model::point(device, code);
        if model::kind(device) == Kind::Lock {
            let question = format!("{} becomes “{}”. This is a lock.", model::label(before), self.shown(device, before, &value));
            if !kit::confirm(ctx, &format!("Change {}?", text(device, "name")), &question, "Change").await? {
                return Ok(("Nothing was sent. The lock stays as it is.".into(), None));
            }
        }
        let id = text(device, "id").to_owned();
        let name = model::label(before);
        let (saved, way) = match self.order(ctx, device, code, &value).await? {
            None => {
                // Tuya needs a moment until it reports the new state.
                tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 1 } else { 250 })).await;
                match self.fetch(ctx, false).await {
                    Ok(saved) => (saved, ""),
                    Err(_) => return Ok((format!("Sent. The new state of {name} could not be read, so refresh in a moment."), None)),
                }
            }
            Some(None) => return Ok((format!("Sent over the local network. The device did not report {name}."), None)),
            Some(Some(reported)) => {
                let (id, code) = (id.clone(), code.to_owned());
                let update = move |store: &mut Value| {
                    let device = store["devices"].as_array_mut().and_then(|all| all.iter_mut().find(|device| device["id"] == id));
                    let point = device.and_then(|device| device["status"].as_array_mut()?.iter_mut().find(|point| point["code"] == code));
                    if let Some(point) = point {
                        point["value"] = reported;
                    }
                    Ok(store.clone())
                };
                (kit::change(ctx, STORE, update).await?, " (over the local network)")
            }
        };
        let now = find(&saved["devices"], &id).map_or(Value::Null, |device| model::point(device, code)["value"].clone());
        let told = self.shown(device, before, &now);
        let said = if lan::same(&now, &value) {
            format!("{name}: {told}{way}")
        } else if told.is_empty() {
            format!("Sent. Tuya does not report {name} at the moment.")
        } else {
            format!("Sent, but {name} is still reported as {told}. Refresh in a moment.")
        };
        Ok((said, Some(saved)))
    }

    /// `value` as the data point `point` would show it.
    fn shown(&self, device: &Value, point: &Value, value: &Value) -> String {
        if let (true, Some(_)) = (model::BRIGHTNESS.iter().chain(&model::WARMTH).any(|code| point["code"] == *code), value.as_f64()) {
            let level = model::percent(&json!({"value": value, "values": point["values"]})).unwrap_or(0.0);
            return format!("{level:.0}%");
        }
        model::shown(&json!({"code": point["code"], "value": value}), model::fahrenheit(device, &self.unit))
    }

    async fn control(&self, ctx: &ExtensionContext, given: &Value) -> Result<String, String> {
        let readings = model::read(text(given, "query"), text(given, "action"))?;
        let (saved, _) = self.devices(ctx, true).await?;
        let (device, intent) = model::find(array(&saved["devices"]), &readings)?;
        let (code, value) = model::resolve(device, intent, text(given, "switchName"))?;
        let (said, _) = self.change(ctx, device, &code, value).await?;
        Ok(format!("{} — {said}", text(device, "name")))
    }

    /// The actions that change one data point.
    fn settings(&self, view: &mut View, device: &Value, point: &Value, prefix: &str) -> Vec<String> {
        let (id, code) = (text(device, "id"), text(point, "code"));
        let value = &point["value"];
        let mut send = |title: &str, value: Value| view.action(title, "send", json!({"id": id, "code": code, "value": value}));
        let titled = |label: &str, current: bool| format!("{prefix}{label}{}", if current { " (Current)" } else { "" });
        if let Some(on) = value.as_bool() {
            return vec![send(if on { "Turn Off" } else { "Turn On" }, json!(!on))];
        }
        if value.is_number() {
            let now = model::percent(point);
            return model::LEVELS.iter().map(|level| send(&titled(&format!("{level}%"), now == Some(f64::from(*level))), model::level(point, *level))).collect();
        }
        model::options(point).iter().map(|option| send(&titled(&model::option_label(code, option), value == option), json!(option))).collect()
    }

    fn row(&self, screen: &Value, view: &mut View, device: &Value) -> Value {
        let (id, name, details) = (text(device, "id"), text(device, "name"), screen["details"] == true);
        let (switches, controls, online) = (model::switches(device), model::controls(device), device["online"] == true);
        let mut actions = vec![];
        match switches.as_slice() {
            [only] => actions.extend(self.settings(view, device, only, "")),
            [] => {
                for point in controls.iter().filter(|point| point["value"].is_string()) {
                    actions.extend(self.settings(view, device, point, &format!("{}: ", model::label(point))));
                }
            }
            _ => {}
        }
        if controls.len() > 1 {
            actions.push(view.action("Show Controls", "controls", id));
        }
        actions.push(view.action(if device["pinned"] == true { "Unpin Device" } else { "Pin Device" }, "pin", id));
        actions.push(view.action(if details { "Hide Details" } else { "Show Details" }, "details", !details));
        for (codes, title) in [(model::BRIGHTNESS, "Brightness: "), (model::WARMTH, "Colour Temperature: ")] {
            if let Some(point) = model::first(device, &codes).filter(|point| point["value"].is_number()) {
                actions.extend(self.settings(view, device, point, title));
            }
        }
        if let [only] = switches.as_slice() {
            actions.push(view.action("Rename Switch", "rename", json!({"id": id, "code": only["code"]})));
        }
        actions.extend([
            kit::copy(view, "Copy Device ID", id, "Device ID copied"),
            kit::copy(view, "Copy Device Name", name, "Device name copied"),
            kit::refresh(view),
        ]);
        let state = |code: &str| model::point(device, code)["value"] == true;
        let (icon, tint) = match model::kind(device) {
            Kind::Control if switches.iter().any(|point| point["value"] == true) => ("checkmark", "green"),
            Kind::Control => ("circle", "red"),
            Kind::Lock if state("lock_motor_state") => ("warning", "orange"),
            Kind::Lock => ("square", "green"),
            Kind::Sensor if state("doorcontact_state") => ("exclamationmark", "orange"),
            Kind::Sensor => ("circle", "#3b82f6"),
        };
        let mut accessories: Vec<Value> = model::alarms(device).iter().map(|alarm| kit::tag(*alarm, "red")).collect();
        let summary = model::summary(device, &self.unit);
        let battery = model::battery(device).map(|level| format!("{level:.0}%")).unwrap_or_default();
        accessories.extend([kit::note(summary.as_str()), kit::note(battery)]);
        if !online {
            accessories.push(kit::tag("Offline", "secondarytext"));
        }
        let category = Some(text(&screen["categories"], text(device, "category"))).filter(|name| !name.is_empty()).unwrap_or(text(device, "category"));
        let keywords = [category, text(device, "product")].iter().filter(|word| !word.is_empty()).map(|word| (*word).to_owned()).collect();
        let icon = kit::icon(icon, if online { tint } else { "secondarytext" });
        let mut item = Row { id, title: name, icon, accessories, keywords, actions, ..Row::default() }.build();
        if details {
            let unit = model::fahrenheit(device, &self.unit);
            let points: Vec<(String, String)> = model::readable(device).into_iter().filter(|point| point["code"] != "temp_unit_convert")
                .map(|point| (model::label(point), model::shown(point, unit))).collect();
            let added = device["added"].as_f64().filter(|at| *at > 0.0).and_then(|at| DateTime::from_timestamp(format!("{at:.0}").parse().ok()?, 0));
            let mut rows = vec![("Needs Attention", model::alarms(device).join(", ")), ("State", summary), ("Connection", if online { "Online" } else { "Offline" }.into())];
            rows.extend(points.iter().map(|(label, value)| (label.as_str(), value.clone())));
            rows.extend([
                ("Device", text(device, "product").to_owned()),
                ("Category", category.to_owned()),
                ("Added", added.map_or("Unknown".into(), |at| at.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())),
                ("ID", id.to_owned()),
            ]);
            kit::aside(&mut item, "", &rows);
        }
        item
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let filter = text(screen, "filter");
        let shown: Vec<&Value> = array(&screen["devices"]).iter().filter(|device| model::wanted(device, filter)).collect();
        let mut children = vec![view.dropdown("Filter Devices", filter, "filter", FILTERS.into_iter())];
        if let Some(reason) = screen["cached"].as_str() {
            let actions = vec![kit::refresh(view), view.action("Open Tuya Developer Platform", "open", PLATFORM)];
            let title = "Showing Saved Devices";
            let hint = format!("Commands go over the local network where possible. {reason}");
            children.push(Row { id: "saved", title, subtitle: &hint, icon: kit::icon("warning", "orange"), actions, ..Row::default() }.build());
        }
        if shown.is_empty() {
            let message = match filter {
                "all" => "Tuya reported nothing. Check in the Tuya Developer Platform that your app account is linked under Devices.",
                _ => "No device fits this filter.",
            };
            let actions = [kit::refresh(view), view.action("Open Tuya Developer Platform", "open", PLATFORM)];
            children.push(ui::empty("List.EmptyView", "No Devices", message, &actions));
        }
        let mut room = kit::ROWS;
        let group = |device: &Value| if device["pinned"] == true { None } else { Some(model::kind(device)) };
        for (title, which) in [("Pinned", None), ("Controls", Some(Kind::Control)), ("Sensors", Some(Kind::Sensor)), ("Locks", Some(Kind::Lock))] {
            let members: Vec<&&Value> = shown.iter().filter(|device| group(device) == which).collect();
            if members.is_empty() {
                continue;
            }
            let rows: Vec<Value> = members.iter().take(room).map(|device| self.row(screen, view, device)).collect();
            room -= rows.len();
            let count = if rows.len() < members.len() { format!("{} of {}", rows.len(), members.len()) } else { rows.len().to_string() };
            children.push(ui::section(&format!("{title} ({count})"), rows));
        }
        let hint = match filter {
            "online" | "offline" | "on" | "off" => format!("Search devices that are {filter}"),
            _ => "Search devices by name".into(),
        };
        let details = screen["details"] == true && !shown.is_empty();
        Page::new("Tuya Smart", kit::list(children, json!({"isShowingDetail": details, "searchBarPlaceholder": hint})))
    }

    fn draw_controls(&self, view: &mut View, device: &Value) -> Page {
        let id = text(device, "id");
        let rows: Vec<Value> = model::controls(device).into_iter().map(|point| {
            let mut actions = self.settings(view, device, point, "");
            actions.push(view.action("Rename", "rename", json!({"id": id, "code": point["code"]})));
            actions.push(kit::refresh(view));
            let value = &point["value"];
            let on = value.as_bool().unwrap_or(value.as_f64() != Some(0.0));
            let icon = kit::icon(if *value == true { "checkmark" } else { "circle" }, if on { "green" } else { "red" });
            let accessories = vec![kit::note(self.shown(device, point, value))];
            Row { id: text(point, "code"), title: &model::label(point), icon, accessories, actions, ..Row::default() }.build()
        }).collect();
        let list = kit::list(vec![ui::section(&format!("Controls ({})", rows.len()), rows)], json!({"searchBarPlaceholder": "Search controls by name"}));
        Page::new(text(device, "name"), list)
    }

    /// Changes the saved devices and shows them.
    async fn keep(&self, ctx: &ExtensionContext, screen: &mut Value, id: String, work: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), Fault> {
        let saved = kit::change(ctx, STORE, move |store| {
            let device = store["devices"].as_array_mut().and_then(|all| all.iter_mut().find(|device| device["id"] == id));
            work(device.ok_or("This device is not known anymore")?);
            Ok(store.clone())
        });
        screen["devices"] = saved.await?["devices"].take();
        tray::wake();
        Ok(())
    }
}

impl App for Tuya {
    fn home(&self, _payload: &Value) -> Value {
        json!({"filter": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (mut saved, reason) = self.devices(ctx, true).await?;
        let filter = text(&saved, "filter");
        screen["filter"] = json!(if FILTERS.iter().any(|(value, _)| *value == filter) { filter } else { "all" });
        for part in ["devices", "categories", "details"] {
            screen[part] = saved[part].take();
        }
        screen["cached"] = json!(reason);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rename = &screen["rename"];
        let mut page = if let Some(device) = find(&screen["devices"], text(rename, "id")) {
            let point = model::point(device, text(rename, "code"));
            let label = model::label(point);
            let field = kit::field("TextField", "name", "Name", screen, json!(label), json!({"placeholder": label}));
            let save = view.submit("Save Name", "renamed", rename.clone());
            Page::new("Rename", kit::form(vec![field], vec![save]))
        } else if let Some(device) = find(&screen["devices"], text(screen, "open")) {
            self.draw_controls(view, device)
        } else {
            return self.draw_list(screen, view);
        };
        page.root["props"]["backActionId"] = json!(view.callback("leave", Value::Null));
        page
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "send" => {
                let device = find(&screen["devices"], text(&data, "id")).cloned().ok_or("This device is not known anymore")?;
                let (said, saved) = self.change(ctx, &device, text(&data, "code"), data["value"].clone()).await?;
                if let Some(mut saved) = saved {
                    screen["devices"] = saved["devices"].take();
                }
                tray::wake();
                return Ok(After::Said(text(&device, "name").into(), said));
            }
            "pin" => {
                let id = data.as_str().unwrap_or_default().to_owned();
                self.keep(ctx, screen, id.clone(), |device| device["pinned"] = json!(device["pinned"] != true)).await?;
                let device = find(&screen["devices"], &id).cloned().unwrap_or_default();
                let title = if device["pinned"] == true { "Device Pinned" } else { "Device Unpinned" };
                return Ok(After::Said(title.into(), text(&device, "name").into()));
            }
            "filter" | "details" => {
                let value = if verb == "filter" { json!(kit::choice(payload)) } else { data };
                screen[verb] = value.clone();
                let verb = verb.to_owned();
                kit::change(ctx, STORE, move |store| {
                    store[verb] = value;
                    Ok(())
                })
                .await?;
            }
            "controls" => screen["open"] = data,
            "rename" => {
                screen["rename"] = data;
                screen["values"] = Value::Null;
            }
            "renamed" => {
                let name = ui::clean_line(kit::entered(payload, "name"), 200);
                screen["rename"] = Value::Null;
                if name.is_empty() {
                    return Ok(After::Redraw);
                }
                let code = data["code"].clone();
                self.keep(ctx, screen, text(&data, "id").into(), move |device| {
                    if let Some(point) = device["status"].as_array_mut().and_then(|all| all.iter_mut().find(|point| point["code"] == code)) {
                        point["name"] = json!(name);
                    }
                })
                .await?;
            }
            _ => {
                let part = if screen["rename"].is_object() { "rename" } else { "open" };
                screen[part] = Value::Null;
            }
        }
        Ok(After::Redraw)
    }
}

/// The pinned devices.
pub struct Pinned;

impl Source for Pinned {
    const KEY: &'static str = "menubar";
    const NAME: &'static str = "Tuya Smart";
    /// The free plan of Tuya counts requests.
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let tuya = Tuya::new(preferences);
        let known = !array(&sdk::read_store(ctx, STORE).await?["devices"]).is_empty();
        let (saved, reason) = tuya.devices(ctx, !known).await.map_err(|fault| fault.message)?;
        let pinned: Vec<&Value> = array(&saved["devices"]).iter().filter(|device| device["pinned"] == true).collect();
        let of = |kind: Kind| pinned.iter().copied().filter(move |device| model::kind(device) == kind);
        let switches: Vec<(&Value, &Value)> = of(Kind::Control).flat_map(|device| model::switches(device).into_iter().map(move |point| (device, point))).collect();
        let on = switches.iter().filter(|(_, point)| point["value"] == true).count();
        let warning = if pinned.iter().any(|device| model::attention(device)) { "⚠ " } else { "" };
        let title = if switches.is_empty() { "Tuya".into() } else { format!("{on}/{}", switches.len()) };
        let mut menu = Menu::named(&format!("{warning}{title}"), Self::NAME);
        if let Some(reason) = reason {
            menu.label(&reason);
        }
        if !switches.is_empty() {
            menu.label("Switches");
        }
        for (device, point) in switches {
            let on = point["value"] == true;
            let mut title = text(device, "name").to_owned();
            if model::switches(device).len() > 1 {
                title += &format!(" · {}", model::label(point));
            }
            title += if device["online"] != true { " · Offline" } else if on { " · On" } else { " · Off" };
            menu.switch(&title, on, json!({"id": device["id"], "code": point["code"], "value": !on}));
        }
        for (title, kind) in [("Sensors", Kind::Sensor), ("Locks", Kind::Lock)] {
            for (index, device) in of(kind).enumerate() {
                if index == 0 {
                    menu.label(title);
                }
                menu.action(&format!("{} · {}", text(device, "name"), model::line(device, &tuya.unit)), Value::Null);
            }
        }
        if pinned.is_empty() {
            menu.action("Pin a Device in Tuya Smart", Value::Null);
        }
        menu.separator();
        menu.action("Open Tuya Smart", Value::Null);
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<(), String> {
        if data.is_null() {
            return kit::launch(ctx, "index", json!({})).await;
        }
        let saved = sdk::read_store(ctx, STORE).await?;
        let device = find(&saved["devices"], text(data, "id")).ok_or("This device is not known anymore")?;
        Tuya::new(preferences).change(ctx, device, text(data, "code"), data["value"].clone()).await?;
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let tuya = Tuya::new(preferences);
    if command == "index" {
        return kit::serve(&tuya, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    tuya.check()?;
    if command == "menubar" {
        return tray::enable::<Pinned>(ctx, preferences.clone()).await;
    }
    Ok(sdk::no_view(&tuya.control(ctx, &payload["argumentValues"]).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example Tuya publishes in “Sign Requests for Cloud Authorization”, with its results.
    #[test]
    fn signatures_match_the_published_example() {
        let tuya = Tuya { id: "1KAD46OrT9HafiKdsXeg".into(), secret: "4OHBOnWOqaEC1mWXOpVL3yV50s0qGSRC".into(), region: String::new(), unit: String::new() };
        let headers = "area_id:29a33e8796834b1efa6\ncall_id:8afdb70ab2ed11eb85290242ac130003\n";
        let sign = |token: &str, url: &str| tuya.sign(token, "1588925778000", "5138cc3a9033d69856923fd07b491173", &Signed { method: "GET", url, headers, body: "" });
        assert_eq!(sign("", "/v1.0/token?grant_type=1"), "9E48A3E93B302EEECC803C7241985D0A34EB944F40FB573C7B5C2A82158AF13E");
        assert_eq!(
            sign("3f4eda2bdec17232f67c0b188af3eec1", "/v2.0/apps/schema/users?page_no=1&page_size=50"),
            "AE4481C692AA80B25F3A7E12C3A5FD9BBF6251539DD78E565A1A72A508A88784"
        );
    }

    #[test]
    fn refusals_are_explained() {
        for code in [1004, 1010, 1011, 1013, 1101, 1106, 1114, 2009, 28_841_002, 28_841_105] {
            let fault = refusal(&json!({"success": false, "code": code, "msg": "raw words"}));
            assert!(fault.code == code && !fault.unsure && !fault.message.contains("raw words"), "{fault:?}");
        }
        assert!(refusal(&json!({"code": 501, "msg": "device\nis offline"})).message.ends_with("501: device is offline"));
        assert!(Tuya::new(&json!({"accessId": "a", "accessSecret": "b", "region": "https://evil.example"})).check().is_err());
        assert!(Tuya::new(&json!({"accessId": "a", "accessSecret": "b", "region": REGIONS[1]})).check().is_ok());
    }
}
