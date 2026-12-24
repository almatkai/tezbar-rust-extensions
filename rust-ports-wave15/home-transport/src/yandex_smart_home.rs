//! Devices and scenarios of a Yandex smart home, with the user's own Yandex OAuth application.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    secrets,
    tokens::{self, Account, Session},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const API: &str = "https://api.iot.yandex.net/v1.0";
const AUTHORIZE: &str = "https://oauth.yandex.com/authorize";
const TOKEN: &str = "https://oauth.yandex.com/token";
const SHOW_CODE: &str = "https://oauth.yandex.ru/verification_code";
const SERVICE: &str = "Yandex";
const MOST: usize = 200;
const ACCOUNT: Account = Account { vault: "yandex", service: SERVICE, renew };

const ON_OFF: &str = "devices.capabilities.on_off";
const RANGE: &str = "devices.capabilities.range";
const COLOR: &str = "devices.capabilities.color_setting";

/// Kelvin and the name Yandex gives this white.
const WHITES: [(f64, &str); 8] = [
    (1500.0, "Fire White"), (2700.0, "Soft White"), (3400.0, "Warm White"), (4500.0, "White"),
    (5600.0, "Day White"), (6500.0, "Cold White"), (7500.0, "Misty White"), (9000.0, "Sky White"),
];
/// Hue and saturation.
const COLORS: [(&str, u16, u8); 10] = [
    ("Red", 0, 100), ("Orange", 30, 100), ("Yellow", 60, 100), ("Lime", 90, 100), ("Green", 120, 100),
    ("Cyan", 180, 100), ("Blue", 240, 100), ("Purple", 270, 100), ("Pink", 330, 100), ("White", 0, 0),
];

fn renew(saved: &Value) -> Request {
    exchange(&[("grant_type", "refresh_token"), ("refresh_token", text(saved, "refresh")), ("client_id", text(saved, "client"))])
}

fn exchange(form: &[(&str, &str)]) -> Request {
    let form = form.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
    Request::new(Method::POST, TOKEN).body(Body::Form(form))
}

struct Home {
    kind: &'static str,
    client: String,
    redirect: String,
    trace: bool,
}

// ---------------------------------------------------------------- what a device can do

fn capability<'a>(device: &'a Value, kind: &str, instance: &str) -> Option<&'a Value> {
    kit::array(&device["capabilities"])
        .iter()
        .find(|c| text(c, "type") == kind && (instance.is_empty() || text(&c["parameters"], "instance") == instance))
}

fn state_of(device: &Value) -> Option<bool> {
    capability(device, ON_OFF, "")?["state"]["value"].as_bool()
}

/// Such a device opens or closes something in the real world.
fn opens(device: &Value) -> bool {
    let kind = text(device, "type");
    ["openable", "lock", "gate", "door"].iter().any(|part| kind.contains(part))
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// At most 21 steps from the lowest to the highest value.
fn range_steps(range: &Value) -> Vec<f64> {
    let (low, high) = (kit::number(&range["min"]).unwrap_or(0.0), kit::number(&range["max"]).unwrap_or(100.0));
    if high < low {
        return vec![];
    }
    let least = kit::number(&range["precision"]).filter(|step| *step > 0.0).unwrap_or(10.0);
    let step = least * ((high - low) / 20.0 / least).ceil().max(1.0);
    let mut steps: Vec<f64> = (0..21).map(|n| round2(low + step * f64::from(n))).take_while(|value| *value <= high).collect();
    if steps.last().is_some_and(|last| *last < high) {
        steps.truncate(20);
        steps.push(round2(high));
    }
    steps
}

/// A full-brightness colour as the 24-bit number the API wants.
fn rgb(hue: u16, saturation: u8) -> u32 {
    let strength = f64::from(saturation) / 100.0;
    let part = |shift: f64| {
        let k = (shift + f64::from(hue) / 60.0) % 6.0;
        (255.0 * (1.0 - strength * k.min(4.0 - k).clamp(0.0, 1.0))).round() as u32
    };
    (part(5.0) << 16) | (part(3.0) << 8) | part(1.0)
}

fn sensor(property: &Value) -> Option<(String, String)> {
    let state = &property["state"];
    if state["value"].is_null() {
        return None;
    }
    let instance = Some(text(state, "instance")).filter(|s| !s.is_empty()).unwrap_or(text(&property["parameters"], "instance"));
    let name = match instance {
        "" => return None,
        "co2_level" => "CO₂".to_owned(),
        "pm1_density" => "PM1".into(),
        "pm2.5_density" | "pm2_5_density" => "PM2.5".into(),
        "pm10_density" => "PM10".into(),
        "tvoc" => "TVOC".into(),
        "battery_level" => "Battery".into(),
        other => kit::title_case(other),
    };
    let unit = match text(&property["parameters"], "unit") {
        "unit.temperature.celsius" => "°C",
        "unit.temperature.kelvin" => " K",
        "unit.percent" => "%",
        "unit.illumination.lux" => " lx",
        "unit.pressure.mmhg" => " mmHg",
        "unit.pressure.pascal" => " Pa",
        "unit.pressure.bar" => " bar",
        "unit.watt" => " W",
        "unit.volt" => " V",
        "unit.ampere" => " A",
        "unit.ppm" => " ppm",
        "unit.density.mcg_m3" => " µg/m³",
        "unit.kilowatt_hour" => " kWh",
        "unit.cubic_meter" => " m³",
        _ => "",
    };
    let value = state["value"].as_f64().map_or_else(|| kit::title_case(&kit::show(&state["value"])), |n| format!("{}{unit}", round2(n)));
    Some((name, value))
}

fn sensors(device: &Value) -> Vec<(String, String)> {
    kit::array(&device["properties"]).iter().filter_map(sensor).take(20).collect()
}

/// One change of one device, ready to be sent.
fn order(device: &Value, kind: &str, instance: &str, value: Value) -> Value {
    json!({"id": text(device, "id"), "name": kit::show(&device["name"]), "type": kind, "instance": instance, "value": value})
}

/// The label of a choice, what is sent for it, and whether it is the current one.
type Choice = (String, Value, bool);

fn settings_of(device: &Value) -> Vec<(&'static str, Vec<Choice>)> {
    let mut groups = vec![];
    if let Some(dimmer) = capability(device, RANGE, "brightness") {
        let now = dimmer["state"]["value"].as_f64();
        let rows = range_steps(&dimmer["parameters"]["range"]);
        groups.push(("Brightness", rows.into_iter().map(|v| (format!("{v}%"), order(device, RANGE, "brightness", json!(v)), now == Some(v))).collect()));
    }
    let Some(light) = capability(device, COLOR, "") else { return groups };
    let (can, state) = (&light["parameters"], &light["state"]);
    let active = |instance: &str, value: &Value| text(state, "instance") == instance && state["value"] == *value;
    if can["temperature_k"].is_object() {
        let (low, high) = (kit::number(&can["temperature_k"]["min"]).unwrap_or(2000.0), kit::number(&can["temperature_k"]["max"]).unwrap_or(9000.0));
        let rows = WHITES.iter().filter(|(kelvin, _)| (low..=high).contains(kelvin)).map(|(kelvin, name)| {
            let value = json!(*kelvin as u32);
            (format!("{name}, {kelvin} K"), order(device, COLOR, "temperature_k", value.clone()), active("temperature_k", &value))
        });
        groups.push(("White", rows.collect()));
    }
    let model = text(can, "color_model");
    if ["hsv", "rgb"].contains(&model) {
        let rows = COLORS.iter().map(|(name, hue, saturation)| {
            let value = if model == "rgb" { json!(rgb(*hue, *saturation)) } else { json!({"h": hue, "s": saturation, "v": 100}) };
            ((*name).to_owned(), order(device, COLOR, model, value.clone()), active(model, &value))
        });
        groups.push(("Color", rows.collect()));
    }
    let scenes = kit::array(&can["color_scene"]["scenes"]).iter().take(40).map(|scene| {
        let id = &scene["id"];
        (kit::title_case(&kit::show(id)), order(device, COLOR, "scene", id.clone()), active("scene", id))
    });
    groups.push(("Scene", scenes.collect()));
    groups.retain(|(_, rows)| !rows.is_empty());
    groups
}

/// The API answers 200 even when a device did not do it. The reason is inside.
fn refusal(answer: &Value) -> Option<String> {
    if text(answer, "status") == "error" {
        return Some(ui::clean_line(text(answer, "message"), 200));
    }
    let results = kit::array(&answer["devices"]).iter().flat_map(|device| {
        std::iter::once(&device["action_result"]).chain(kit::array(&device["capabilities"]).iter().map(|c| &c["state"]["action_result"]))
    });
    results.into_iter().find(|result| text(result, "status") == "ERROR").map(|result| {
        let said = Some(text(result, "error_message")).filter(|s| !s.is_empty()).unwrap_or(text(result, "error_code"));
        if text(result, "error_code") == "DEVICE_UNREACHABLE" { "The device cannot be reached.".into() } else { ui::clean_line(&said.replace('_', " "), 200) }
    })
}

// ---------------------------------------------------------------- requests

impl Home {
    fn log(&self, what: &str, status: &str) {
        if self.trace {
            eprintln!("[yandex-smart-home] {what}: {status}");
        }
    }

    async fn session<'a>(&self, ctx: &'a ExtensionContext) -> Result<Option<Session<'a>>, Fault> {
        if self.client.is_empty() {
            return Err(Fault::setup("Client ID Needed", "Create an application at oauth.yandex.com with access to the smart home, then enter its Client ID in the extension settings.", Some(("Open Yandex OAuth", "https://oauth.yandex.com/client/new"))));
        }
        // Tokens belong to the application they were made for.
        Ok(Session::open(ctx, ACCOUNT).await?.filter(|session| text(&session.saved, "client") == self.client))
    }

    /// Sends a change once.
    async fn send(&self, ctx: &ExtensionContext, path: &str, body: Value, what: &str) -> Result<(), Fault> {
        let Some(session) = self.session(ctx).await? else {
            return Err(Fault::titled("Not Connected", "Refresh this list and connect Yandex again."));
        };
        let request = Request::post(format!("{API}{path}"), body).bearer(&session.token);
        let reply: Reply = kit::write(request).await?;
        self.log(what, &reply.status.to_string());
        if reply.status == 401 {
            tokens::forget(ctx, ACCOUNT).await?;
            return Err(Fault::titled("Not Connected", "Yandex no longer accepts the sign-in. Refresh to connect again."));
        }
        let reason = reply.json().ok().and_then(|answer| refusal(&answer));
        match reason {
            Some(reason) => Err(Fault::titled("Not Done", if reason.is_empty() { "Yandex gave no reason.".into() } else { reason })),
            None => kit::judge(reply, SERVICE).map(|_| ()),
        }
    }

    async fn open_yandex(&self, ctx: &ExtensionContext) -> Result<After, Fault> {
        let redirect = if self.redirect.is_empty() { SHOW_CODE } else { &self.redirect };
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
        let verifier = URL_SAFE_NO_PAD.encode(raw);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = kit::random_hex(16)?;
        let url = kit::address(AUTHORIZE, &[
            ("response_type", "code"), ("client_id", &self.client), ("redirect_uri", redirect), ("scope", "iot:view iot:control"),
            ("state", &state), ("code_challenge", &challenge), ("code_challenge_method", "S256"),
        ]);
        let begun = json!({"client": self.client, "redirect": redirect, "verifier": verifier, "state": state});
        secrets::update(ctx, ACCOUNT.vault, move |saved| {
            *saved = begun;
            Ok(())
        })
        .await?;
        ui::open_url(ctx, &url).await?;
        Ok(After::Push(json!({"kind": "code"})))
    }

    async fn connect(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let begun = secrets::load(ctx, ACCOUNT.vault).await?;
        if text(&begun, "verifier").is_empty() || text(&begun, "client") != self.client {
            return Err(Fault::titled("Open Yandex First", "Go back and open the Yandex sign-in page."));
        }
        let code = kit::pasted_code(text(&payload["formValues"], "codeSecret"), text(&begun, "state"))
            .map_err(|error| kit::invalid(screen, payload, &[("codeSecret", error)]))?;
        let form = [
            ("grant_type", "authorization_code"), ("code", code.as_str()), ("code_verifier", text(&begun, "verifier")),
            ("client_id", text(&begun, "client")), ("redirect_uri", text(&begun, "redirect")),
        ];
        let reply = exchange(&form).send().await?;
        self.log("sign-in", &reply.status.to_string());
        if (400..=403).contains(&reply.status) {
            return Err(Fault::titled("Yandex Refused the Code", "Codes expire quickly and work once. Go back, open Yandex again and paste the new code."));
        }
        tokens::keep(ctx, ACCOUNT, &kit::judge(reply, SERVICE)?).await?;
        secrets::update(ctx, ACCOUNT.vault, |saved| {
            saved["verifier"] = Value::Null;
            Ok(())
        })
        .await?;
        Ok(After::Done("Yandex Connected".into(), String::new()))
    }
}

// ---------------------------------------------------------------- screens

fn connect_page(view: &mut View) -> Page {
    let actions = vec![
        view.action("Open Yandex Sign-In", "open-yandex", Value::Null),
        view.action("Enter Code", "push", json!({"kind": "code"})),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let text = "# Connect Yandex\n\n1. Open the sign-in page and allow access to your smart home.\n2. Copy the code Yandex shows.\n3. Come back and paste it.";
    Page::new("Connect Yandex", kit::detail(text, &[], actions))
}

fn device_row(device: &Value, details: bool, refresh: &str, view: &mut View) -> Value {
    let (id, name) = (text(device, "id"), kit::show(&device["name"]));
    let state = state_of(device);
    let values = sensors(device);
    let mut actions = vec![];
    if capability(device, ON_OFF, "").is_some() {
        let ask = opens(device);
        for (title, value) in [("Turn On", true), ("Turn Off", false)] {
            if state != Some(value) {
                let mut data = order(device, ON_OFF, "on", json!(value));
                data["ask"] = json!(if ask { title } else { "" });
                actions.push(view.action(title, "set", data));
            }
        }
    }
    if !settings_of(device).is_empty() {
        actions.push(view.action("Light Settings", "push", json!({"kind": "device", "id": id})));
    }
    actions.push(view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null));
    actions.push(refresh.to_owned());
    let tag = match state {
        Some(true) => kit::tag("On", "green"),
        Some(false) => kit::tag("Off", "gray"),
        None => Value::Null,
    };
    let mut accessories: Vec<Value> = if details { vec![] } else { values.iter().take(3).map(|(name, value)| kit::note(format!("{name} {value}"))).collect() };
    let level = capability(device, RANGE, "brightness").and_then(|c| c["state"]["value"].as_f64());
    accessories.extend(level.filter(|_| state == Some(true)).map(|n| kit::note(format!("{n}%"))));
    accessories.push(tag);
    let kind = kit::title_case(&text(device, "type").trim_start_matches("devices.types.").replace('.', " "));
    let mut item = Row { id, title: &name, subtitle: if details { "" } else { &kind }, icon: kit::icon("circle", if state == Some(true) { "green" } else { "gray" }), accessories, actions, ..Row::default() }.build();
    if details {
        let mut facts = vec![("Type", kind.clone()), ("State", match state { Some(true) => "On".into(), Some(false) => "Off".into(), None => String::new() })];
        facts.push(("Brightness", level.map_or_else(String::new, |n| format!("{n}%"))));
        facts.extend(values.iter().map(|(name, value)| (name.as_str(), value.clone())));
        kit::aside(&mut item, &format!("## {}", ui::escape_markdown(&name)), &facts);
    }
    item
}

/// Devices by room, rooms by name, devices without a room at the end.
fn rooms(info: &Value) -> Vec<(String, Vec<Value>)> {
    let names: std::collections::HashMap<&str, String> = kit::array(&info["rooms"]).iter().map(|room| (text(room, "id"), kit::show(&room["name"]))).collect();
    let mut groups = std::collections::BTreeMap::<(bool, String), Vec<Value>>::new();
    for device in kit::array(&info["devices"]).iter().filter(|device| !text(device, "id").is_empty()).take(MOST) {
        let room = names.get(text(device, "room")).cloned().unwrap_or_default();
        groups.entry((room.is_empty(), room)).or_default().push(device.clone());
    }
    groups.into_iter().map(|((none, room), devices)| (if none { "No Room".into() } else { room }, devices)).collect()
}

impl App for Home {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.kind})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "code" {
            return Ok(());
        }
        let session = self.session(ctx).await?;
        screen["signedOut"] = json!(session.is_none());
        let Some(mut session) = session else { return Ok(()) };
        let answer = session.read(|token| Request::get(format!("{API}/user/info")).bearer(token)).await;
        self.log("home", if answer.is_ok() { "ok" } else { "failed" });
        let info = answer?;
        if text(&info, "status") == "error" {
            return Err(Fault::titled("Yandex Refused", ui::clean_line(text(&info, "message"), 200)));
        }
        match text(screen, "kind") {
            "scenarios" => {
                screen["rows"] = kit::array(&info["scenarios"]).iter().filter(|s| s["is_active"] == true && !text(s, "id").is_empty()).take(MOST).cloned().collect();
            }
            "device" => {
                let id = text(screen, "id");
                let device = kit::array(&info["devices"]).iter().find(|device| text(device, "id") == id);
                screen["device"] = device.cloned().ok_or_else(|| Fault::titled("Device Not Found", "It is no longer part of your smart home."))?;
            }
            _ => screen["rooms"] = rooms(&info).into_iter().map(|(name, devices)| json!({"name": name, "devices": devices})).collect(),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        if kind == "code" {
            let send = view.submit("Connect", "connect", Value::Null);
            let fields = vec![
                kit::describe("Finish the Sign-In", "Paste the code from the Yandex page. If Yandex sent you to another page, paste its whole address."),
                kit::field("TextField", "codeSecret", "Code", screen, json!(""), json!({"required": true})),
            ];
            return Page::new("Enter Code", kit::form(fields, vec![send]));
        }
        if screen["signedOut"] == true {
            return connect_page(view);
        }
        let refresh = kit::refresh(view);
        let settings = view.action("Open Settings", "settings", Value::Null);
        if kind == "device" {
            let device = &screen["device"];
            let sections = settings_of(device)
                .into_iter()
                .map(|(group, rows)| {
                    let rows = rows
                        .into_iter()
                        .enumerate()
                        .map(|(index, (title, data, active))| {
                            let actions = vec![view.action(&format!("Set {group}"), "set", data), refresh.clone()];
                            Row { id: &format!("{group}-{index}"), title: &title, icon: kit::icon("circle", "yellow"), accessories: vec![if active { kit::tag("Active", "green") } else { Value::Null }], actions, ..Row::default() }.build()
                        })
                        .collect();
                    ui::section(group, rows)
                })
                .collect();
            return Page::new(kit::show(&device["name"]), kit::list(sections, json!({"searchBarPlaceholder": "Filter settings"})));
        }
        let nothing = |title: &str, message: &str| kit::list(vec![ui::empty("List.EmptyView", title, message, &[refresh.clone(), settings.clone()])], json!({}));
        if kind == "scenarios" {
            let rows: Vec<Value> = kit::array(&screen["rows"])
                .iter()
                .map(|scenario| {
                    let name = kit::show(&scenario["name"]);
                    let run = view.action("Run Scenario", "run", json!({"id": text(scenario, "id"), "name": name}));
                    Row { id: text(scenario, "id"), title: &name, icon: kit::icon("star", "blue"), actions: vec![run, refresh.clone(), settings.clone()], ..Row::default() }.build()
                })
                .collect();
            let root = if rows.is_empty() { nothing("No Active Scenarios", "Create a scenario in the Yandex app.") } else { kit::list(rows, json!({"searchBarPlaceholder": "Filter scenarios"})) };
            return Page::new("Yandex Scenarios", root);
        }
        let details = screen["details"] == true;
        let sections: Vec<Value> = kit::array(&screen["rooms"])
            .iter()
            .map(|room| {
                let rows = kit::array(&room["devices"]).iter().map(|device| device_row(device, details, &refresh, view)).collect();
                ui::section(text(room, "name"), rows)
            })
            .collect();
        let root = if sections.is_empty() { nothing("No Devices", "Add devices to your smart home in the Yandex app.") } else { kit::list(sections, json!({"isShowingDetail": details, "searchBarPlaceholder": "Filter devices"})) };
        Page::new("Yandex Devices", root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, name) = (text(&data, "id"), text(&data, "name"));
        match verb {
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "open-yandex" => self.open_yandex(ctx).await,
            "connect" => self.connect(ctx, payload, screen).await,
            "set" => {
                let ask = text(&data, "ask");
                if !ask.is_empty() && !kit::confirm(ctx, &format!("{ask} “{name}”?"), "This opens or closes something in your home.", ask).await? {
                    return Ok(After::Stay);
                }
                let action = json!({"type": data["type"], "state": {"instance": data["instance"], "value": data["value"]}});
                self.send(ctx, "/devices/actions", json!({"devices": [{"id": id, "actions": [action]}]}), "device action").await?;
                Ok(After::Changed("Done".into(), name.into()))
            }
            "run" => {
                if !kit::confirm(ctx, &format!("Run “{name}”?"), "Everything in this scenario happens at once in your home.", "Run Scenario").await? {
                    return Ok(After::Stay);
                }
                self.send(ctx, &format!("/scenarios/{}/actions", encode_component(id)), json!({}), "scenario").await?;
                Ok(After::Said("Scenario Started".into(), name.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Home {
        kind: if command == "scenarios" { "scenarios" } else { "devices" },
        client: text(preferences, "clientId").trim().to_owned(),
        redirect: text(preferences, "redirectUri").trim().to_owned(),
        trace: preferences["debugLogs"] == true,
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_never_get_too_many_and_reach_the_end() {
        assert_eq!(range_steps(&json!({"min": 1, "max": 100, "precision": 1})).len(), 21);
        assert_eq!(range_steps(&json!({"min": 0, "max": 100, "precision": 10})), (0..=10).map(|n| f64::from(n) * 10.0).collect::<Vec<_>>());
        assert_eq!(range_steps(&json!({"min": 1, "max": 100, "precision": 1})).last(), Some(&100.0));
        assert_eq!(range_steps(&json!({"min": 0, "max": 1e12, "precision": 1e-9})).len(), 21);
        assert_eq!(range_steps(&json!({"min": 5, "max": 1})), Vec::<f64>::new());
        assert_eq!(range_steps(&json!(null)).len(), 11);
    }

    #[test]
    fn colors_become_numbers() {
        assert_eq!((rgb(0, 100), rgb(120, 100), rgb(240, 100), rgb(0, 0)), (0xff0000, 0x00ff00, 0x0000ff, 0xffffff));
        assert_eq!((rgb(30, 100), rgb(180, 100)), (0xff8000, 0x00ffff));
    }

    #[test]
    fn settings_follow_the_abilities_of_a_lamp() {
        let lamp = json!({"id": "l", "name": "Лампа", "capabilities": [
            {"type": RANGE, "parameters": {"instance": "brightness", "range": {"min": 0, "max": 100, "precision": 50}}, "state": {"instance": "brightness", "value": 50}},
            {"type": COLOR, "parameters": {"color_model": "rgb", "temperature_k": {"min": 2700, "max": 6500}, "color_scene": {"scenes": [{"id": "night"}]}}, "state": {"instance": "scene", "value": "night"}}]});
        let groups = settings_of(&lamp);
        let shape: Vec<(&str, usize, usize)> = groups.iter().map(|(name, rows)| (*name, rows.len(), rows.iter().filter(|r| r.2).count())).collect();
        assert_eq!(shape, [("Brightness", 3, 1), ("White", 5, 0), ("Color", 10, 0), ("Scene", 1, 1)]);
        assert_eq!(groups[2].1[0].1, json!({"id": "l", "name": "Лампа", "type": COLOR, "instance": "rgb", "value": 0xff0000}));
        assert!(settings_of(&json!({})).is_empty());
    }

    #[test]
    fn sensors_have_names_and_units() {
        let read = |instance: &str, unit: &str, value: Value| sensor(&json!({"parameters": {"instance": instance, "unit": unit}, "state": {"instance": instance, "value": value}}));
        assert_eq!(read("temperature", "unit.temperature.celsius", json!(21.456)), Some(("Temperature".into(), "21.46°C".into())));
        assert_eq!(read("open", "", json!("closed")), Some(("Open".into(), "Closed".into())));
        assert_eq!(read("humidity", "unit.percent", json!(null)), None);
    }

    #[test]
    fn a_refusal_inside_a_good_answer_is_found() {
        let answer = |result: Value| json!({"status": "ok", "devices": [{"id": "1", "capabilities": [{"state": {"action_result": result}}]}]});
        assert_eq!(refusal(&answer(json!({"status": "DONE"}))), None);
        assert_eq!(refusal(&answer(json!({"status": "ERROR", "error_code": "DEVICE_BUSY"}))), Some("DEVICE BUSY".into()));
        assert_eq!(refusal(&json!({"status": "error", "message": "нет"})), Some("нет".into()));
    }

    #[test]
    fn rooms_are_sorted_and_the_rest_is_last() {
        let info = json!({"rooms": [{"id": "k", "name": "Кухня"}, {"id": "b", "name": "Ванная"}],
                          "devices": [{"id": "1", "room": null}, {"id": "2", "room": "k"}, {"id": "3", "room": "b"}, {"name": "no id"}]});
        assert_eq!(rooms(&info).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Ванная", "Кухня", "No Room"]);
        assert!(opens(&json!({"type": "devices.types.openable.curtain"})) && !opens(&json!({"type": "devices.types.light"})));
    }
}
