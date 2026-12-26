//! OpenHue: lights, rooms and scenes of a Philips Hue Bridge in the home network. The key comes from
//! the settings, from Setup Hue Bridge, which keeps it encrypted, or from the file of the `openhue`
//! program. It is sent to the bridge alone and never shown.
use crate::{
    hue_bridge::{host, valid_key, Bridge},
    job,
    kit::{self, array, describe, field, form, text, After, App, Call, Fault, Page, Row, View},
    program, secrets,
};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SECRET: &str = "bridge";
const LEVELS: [i64; 5] = [100, 75, 50, 25, 10];
const COLORS: [(&str, u32); 9] = [
    ("Red", 0xff0000), ("Orange", 0xff8000), ("Yellow", 0xffff00), ("Green", 0x00ff00), ("Cyan", 0x00ffff),
    ("Blue", 0x0000ff), ("Purple", 0x8000ff), ("Pink", 0xff00ff), ("White", 0xffffff),
];
const TEMPERATURES: [(&str, i64); 5] = [("Cool Daylight", 153), ("Daylight", 200), ("Neutral", 300), ("Warm White", 400), ("Candlelight", 500)];

type Point = (f64, f64);

/// The colours most lamps can show, as a triangle (gamut C).
const GAMUT: [Point; 3] = [(0.6915, 0.3083), (0.17, 0.7), (0.1532, 0.0475)];

/// The nearest point of the triangle.
fn within(point: Point) -> Point {
    let side = |(a, b): (Point, Point)| (b.0 - a.0) * (point.1 - a.1) - (b.1 - a.1) * (point.0 - a.0);
    let edges = [(GAMUT[0], GAMUT[1]), (GAMUT[1], GAMUT[2]), (GAMUT[2], GAMUT[0])];
    if edges.iter().all(|edge| side(*edge) >= 0.0) || edges.iter().all(|edge| side(*edge) <= 0.0) {
        return point;
    }
    let nearest = |(a, b): (Point, Point)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let along = (((point.0 - a.0) * dx + (point.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (a.0 + along * dx, a.1 + along * dy)
    };
    let away = |spot: &Point| (spot.0 - point.0).powi(2) + (spot.1 - point.1).powi(2);
    edges.into_iter().map(nearest).min_by(|a, b| away(a).total_cmp(&away(b))).unwrap_or(point)
}

/// A colour as the coordinates a lamp takes.
fn to_xy(code: u32) -> Point {
    let [red, green, blue] = [16, 8, 0].map(|shift| {
        let part = f64::from((code >> shift) & 0xff) / 255.0;
        if part > 0.04045 { ((part + 0.055) / 1.055).powf(2.4) } else { part / 12.92 }
    });
    let x = red * 0.664511 + green * 0.154324 + blue * 0.162028;
    let y = red * 0.283881 + green * 0.668433 + blue * 0.047685;
    let z = red * 0.000088 + green * 0.07231 + blue * 0.986039;
    let sum = x + y + z;
    if sum == 0.0 {
        return (0.0, 0.0);
    }
    let round = |part: f64| (part * 10_000.0).round() / 10_000.0;
    let (x, y) = within((x / sum, y / sum));
    (round(x), round(y))
}

/// About the colour a lamp shows, as "#rrggbb".
fn from_xy(x: f64, y: f64, brightness: f64) -> Option<String> {
    if !(x >= 0.0 && y > 0.0 && x + y <= 1.0) {
        return None;
    }
    let light = brightness.clamp(0.0, 100.0) / 100.0;
    let (wide, deep) = (light / y * x, light / y * (1.0 - x - y));
    let parts = [
        wide * 1.656492 - light * 0.354851 - deep * 0.255038,
        -wide * 0.707196 + light * 1.655397 + deep * 0.036152,
        wide * 0.051713 - light * 0.121364 + deep * 1.01153,
    ]
    .map(|part| part.max(0.0));
    let most = parts.iter().copied().fold(1.0, f64::max);
    let parts = parts.map(|part| {
        let part = part / most;
        255.0 * if part <= 0.0031308 { 12.92 * part } else { 1.055 * part.powf(1.0 / 2.4) - 0.055 }
    });
    Some(crate::color::hex(parts))
}

/// About the colour of a white between cold (153) and warm (500).
fn from_mirek(mirek: f64) -> Option<String> {
    if !(50.0..=1000.0).contains(&mirek) {
        return None;
    }
    let heat = 10_000.0 / mirek;
    let part = |value: f64| value.clamp(0.0, 255.0);
    Some(crate::color::hex(if heat <= 66.0 {
        let blue = if heat <= 19.0 { 0.0 } else { part(138.5177312231 * (heat - 10.0).ln() - 305.0447927307) };
        [255.0, part(99.4708025861 * heat.ln() - 161.1195681661), blue]
    } else {
        [part(329.698727446 * (heat - 60.0).powf(-0.1332047592)), part(288.1221695283 * (heat - 60.0).powf(-0.0755148492)), 255.0]
    }))
}

/// The id of a resource. It becomes a part of an address, so nothing else is accepted.
fn id(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn named(resource: &Value, otherwise: &str) -> String {
    let name = ui::clean_line(text(&resource["metadata"], "name"), 200);
    if name.is_empty() { otherwise.into() } else { name }
}

/// "living_room" as "Living Room".
fn archetype(resource: &Value, otherwise: &str) -> String {
    let raw = resource["metadata"]["archetype"].as_str().unwrap_or(otherwise);
    let word = |word: &str| word.chars().next().map(|first| first.to_uppercase().chain(word.chars().skip(1)).collect::<String>()).unwrap_or_default();
    ui::clean_line(&raw.split('_').map(word).collect::<Vec<_>>().join(" "), 100)
}

fn percent(resource: &Value) -> Option<f64> {
    resource["dimming"].is_object().then(|| resource["dimming"]["brightness"].as_f64().unwrap_or(100.0).clamp(0.0, 100.0))
}

fn light(raw: &Value, rooms: &[Value]) -> Option<Value> {
    let device = raw["owner"]["rid"].as_str();
    let room = rooms.iter().find(|room| device.is_some() && array(&room["children"]).iter().any(|child| child["rid"].as_str() == device));
    let level = percent(raw);
    let (spot, white) = (&raw["color"]["xy"], raw["color_temperature"]["mirek"].as_f64());
    let tint = match (spot["x"].as_f64(), spot["y"].as_f64()) {
        (Some(x), Some(y)) => from_xy(x, y, level.unwrap_or(100.0)),
        _ => white.and_then(from_mirek),
    };
    Some(json!({
        "id": id(&raw["id"])?, "name": named(raw, "Unknown Light"), "kind": archetype(raw, "unknown"), "on": raw["on"]["on"] == true,
        "level": level.map(f64::round), "tint": tint, "color": raw["color"].is_object(), "white": raw["color_temperature"].is_object(),
        "room": room.map(|room| named(room, "Unknown Room")),
    }))
}

fn scene(raw: &Value) -> Option<Value> {
    let active = raw["status"]["active"].as_str().is_none_or(|state| state != "inactive");
    Some(json!({"id": id(&raw["id"])?, "name": named(raw, "Unknown Scene"), "room": text(&raw["group"], "rid"), "active": active}))
}

/// A room with its scenes. Without a group of lights there is nothing to switch.
fn room(raw: &Value, groups: &[Value], scenes: &[Value]) -> Option<Value> {
    let room = id(&raw["id"])?;
    let service = array(&raw["services"]).iter().find(|service| service["rtype"] == "grouped_light");
    let group = service.and_then(|service| groups.iter().find(|group| group["id"] == service["rid"]));
    let mut own: Vec<_> = scenes.iter().filter(|scene| scene["room"] == room).cloned().collect();
    by_name(&mut own);
    Some(json!({
        "id": room, "name": named(raw, "Unknown Room"), "kind": archetype(raw, "other"),
        "group": group.and_then(|group| id(&group["id"])), "on": group.is_some_and(|group| group["on"]["on"] == true),
        "level": group.and_then(percent).map(f64::round), "scenes": own,
        "lights": array(&raw["children"]).iter().filter(|child| child["rtype"] == "device").count(),
    }))
}

fn by_name(items: &mut [Value]) {
    items.sort_by_cached_key(|item| text(item, "name").to_lowercase());
}

/// The bridge to talk to: the settings come first, then the setup, then the file of `openhue`.
async fn configured(call: Call<'_>) -> Result<Option<Bridge>, Fault> {
    let saved = secrets::load(call.ctx, SECRET).await?;
    let (place, key) = (text(call.preferences(), "bridgeIP").trim(), text(call.preferences(), "applicationKey").trim());
    let (place, key, own) = if !place.is_empty() && !key.is_empty() {
        (place.to_owned(), key.to_owned(), true)
    } else if saved["key"].is_string() {
        (text(&saved, "host").to_owned(), text(&saved, "key").to_owned(), false)
    } else if let Some((place, key)) = kit::blocking(|| Ok(openhue_file())).await? {
        (place, key, false)
    } else {
        return Ok(None);
    };
    let wrong = |message: &str| Fault { settings: own, ..Fault::titled("Bridge Address Not Valid", message) };
    let host = host(&place).ok_or_else(|| wrong("The address of the Hue Bridge has to be an address in your own network, such as 192.168.1.100."))?;
    if !valid_key(&key) {
        return Err(wrong("The key of the Hue Bridge contains characters it cannot have."));
    }
    let mut bridge = Bridge { pin: saved["pins"][&host].as_str().map(str::to_owned), host, key };
    if bridge.pin.is_none() {
        let pin = bridge.meet().await?;
        remember(call.ctx, &bridge.host, &pin, None).await?;
        bridge.pin = Some(pin);
    }
    Ok(Some(bridge))
}

/// Keeps the certificate of a bridge and, after the setup, its key.
async fn remember(ctx: &ExtensionContext, host: &str, pin: &str, key: Option<String>) -> Result<(), String> {
    let (host, pin) = (host.to_owned(), pin.to_owned());
    secrets::update(ctx, SECRET, move |saved| {
        if !saved["pins"].is_object() {
            saved["pins"] = json!({});
        }
        saved["pins"][&host] = json!(pin);
        if let Some(key) = key {
            saved["host"] = json!(host);
            saved["key"] = json!(key);
        }
    })
    .await
}

/// The file of the `openhue` program, which the original writes as well. It is only read here.
fn openhue_file() -> Option<(String, String)> {
    let file = program::home()?.join(".openhue").join("config.yaml");
    if file.metadata().ok()?.len() > 64 * 1024 {
        return None;
    }
    let config: serde_yaml::Value = serde_yaml::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let part = |name: &str| config.get(name)?.as_str().map(str::trim).filter(|part| !part.is_empty()).map(str::to_owned);
    Some((part("bridge")?, part("key")?))
}

struct Home<'a>(&'a str);

/// Actions that set the brightness of a light or a room.
fn levels(view: &mut View, target: &Value) -> Vec<String> {
    let mut ids = vec![];
    for (at, level) in LEVELS.into_iter().enumerate() {
        let mut data = target.clone();
        data["body"] = json!({"dimming": {"brightness": level}});
        data["said"] = json!(format!("{} brightness set to {level}%", text(target, "name")));
        ids.push(view.action(&format!("Set to {level}%"), "change", data));
        kit::shortcut(view, &format!("cmd+{}", at + 1));
    }
    ids
}

fn state(item: &Value) -> Vec<Value> {
    let on = item["on"] == true;
    let level = item["level"].as_f64().map(|level| kit::note(format!("{level}%")));
    level.into_iter().chain([if on { kit::tag("On", "green") } else { kit::tag("Off", "secondary-text") }]).collect()
}

fn target(kind: &str, item: &Value, id: &str) -> Value {
    json!({"kind": kind, "id": item[id], "name": item["name"]})
}

/// Switches a light or a room to the other state.
fn switch(view: &mut View, target: &Value, on: bool, all: &str) -> String {
    let word = if on { "off" } else { "on" };
    let mut data = target.clone();
    data["body"] = json!({"on": {"on": !on}});
    data["said"] = json!(format!("{} turned {word}", text(target, "name")));
    view.action(&format!("Turn {word}{all}"), "change", data)
}

fn recall(view: &mut View, title: &str, scene: &Value, action: &str) -> String {
    let said = format!("Scene \"{}\" activated", text(scene, "name"));
    view.action(title, "change", json!({"kind": "scene", "id": scene["id"], "body": {"recall": {"action": action}}, "said": said}))
}

impl Home<'_> {
    fn lights(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        // "Unassigned" comes last.
        let mut rooms: BTreeMap<(bool, String, &str), Vec<Value>> = BTreeMap::new();
        for light in array(&screen["items"]) {
            let room = light["room"].as_str();
            let shown = room.unwrap_or("Unassigned");
            let base = target("light", light, "id");
            let mut actions = vec![switch(view, &base, light["on"] == true, "")];
            if light["level"].is_number() {
                actions.extend(levels(view, &base));
            }
            let mut set = |view: &mut View, title: &str, body: Value, what: &str| {
                let mut data = base.clone();
                data["body"] = body;
                data["said"] = json!(format!("{} {what} updated", text(light, "name")));
                actions.push(view.action(title, "change", data));
            };
            if light["color"] == true {
                for (name, code) in COLORS {
                    let (x, y) = to_xy(code);
                    set(view, name, json!({"color": {"xy": {"x": x, "y": y}}}), "color");
                }
            }
            if light["white"] == true {
                for (name, mirek) in TEMPERATURES {
                    set(view, name, json!({"color_temperature": {"mirek": mirek}}), "temperature");
                }
            }
            actions.push(kit::refresh(view, "Refresh"));
            let row = Row {
                id: text(light, "id"),
                title: text(light, "name"),
                subtitle: &format!("{shown} • {}", text(light, "kind")),
                icon: kit::icon("💡", light["tint"].as_str().unwrap_or("primary-text")),
                accessories: state(light),
                keywords: vec![shown.to_owned()],
                actions,
            };
            rooms.entry((room.is_none(), shown.to_lowercase(), shown)).or_default().push(row.build());
        }
        let section = |((_, _, name), rows): (_, Vec<Value>)| sectioned(name, "light", rows);
        rooms.into_iter().map(section).collect()
    }

    fn rooms(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let mut rows = vec![];
        for room in array(&screen["items"]) {
            let mut actions = vec![];
            if room["group"].is_string() {
                let base = target("grouped_light", room, "group");
                actions.push(switch(view, &base, room["on"] == true, " All Lights"));
                for scene in array(&room["scenes"]).iter().take(40) {
                    actions.push(recall(view, &format!("Activate {}", text(scene, "name")), scene, "active"));
                }
                actions.extend(levels(view, &base));
            }
            actions.push(kit::refresh(view, "Refresh"));
            let mut accessories = state(room);
            accessories.insert(accessories.len() - 1, kit::note(kit::count(room["lights"].as_u64().unwrap_or_default() as usize, "light")));
            rows.push(Row { id: text(room, "id"), title: text(room, "name"), subtitle: text(room, "kind"), icon: kit::icon("⌂", "primary-text"), accessories, actions, ..Default::default() }.build());
        }
        rows
    }

    fn scenes(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let mut rooms: BTreeMap<(String, &str), Vec<Value>> = BTreeMap::new();
        for scene in array(&screen["items"]) {
            let room = text(scene, "room");
            let mut actions = vec![recall(view, "Activate Scene", scene, "active"), recall(view, "Activate with Dynamic Colors", scene, "dynamic_palette")];
            kit::shortcut(view, "cmd+d");
            actions.push(recall(view, "Activate Static", scene, "static"));
            kit::shortcut(view, "cmd+s");
            actions.push(kit::refresh(view, "Refresh"));
            let accessories = if scene["active"] == true { vec![kit::tag("Active", "green")] } else { vec![] };
            let row = Row { id: text(scene, "id"), title: text(scene, "name"), subtitle: room, icon: kit::icon("◐", "primary-text"), accessories, keywords: vec![room.to_owned()], actions };
            rooms.entry((room.to_lowercase(), room)).or_default().push(row.build());
        }
        rooms.into_iter().map(|((_, name), rows)| sectioned(name, "scene", rows)).collect()
    }
}

fn sectioned(title: &str, thing: &str, rows: Vec<Value>) -> Value {
    ui::node("List.Section", json!({"title": title, "subtitle": kit::count(rows.len(), thing)}), rows)
}

impl App for Home<'_> {
    fn home(&self, _call: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let bridge = configured(call).await?;
        screen["missing"] = json!(bridge.is_none());
        let Some(bridge) = bridge else { return Ok(()) };
        let mut items: Vec<Value> = match self.0 {
            "lights" => {
                let lights = bridge.all("light").await?;
                let rooms = bridge.all("room").await?;
                lights.iter().filter_map(|raw| light(raw, &rooms)).collect()
            }
            "rooms" => {
                let rooms = bridge.all("room").await?;
                let groups = bridge.all("grouped_light").await?;
                let scenes: Vec<_> = bridge.all("scene").await?.iter().filter_map(scene).collect();
                rooms.iter().filter_map(|raw| room(raw, &groups, &scenes)).collect()
            }
            _ => {
                let scenes = bridge.all("scene").await?;
                let rooms = bridge.all("room").await?;
                let place = |mut scene: Value| {
                    let room = rooms.iter().find(|room| room["id"] == scene["room"]);
                    // A scene without a group is not shown, as in the original.
                    let known = !text(&scene, "room").is_empty();
                    scene["room"] = json!(room.map_or_else(|| "Unknown Room".into(), |room| named(room, "Unknown Room")));
                    known.then_some(scene)
                };
                scenes.iter().filter_map(scene).filter_map(place).collect()
            }
        };
        if self.0 != "lights" {
            by_name(&mut items);
        }
        screen["items"] = json!(items);
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let (title, thing) = match self.0 {
            "lights" => ("Control Lights", "lights"),
            "rooms" => ("Control Rooms", "rooms"),
            _ => ("Activate Scenes", "scenes"),
        };
        if screen["missing"] == true {
            let ids = [view.action("Setup Hue Bridge", "launch", "setup"), view.action("Open Extension Settings", "settings", Value::Null)];
            let empty = ui::empty("List.EmptyView", "Hue Bridge Not Configured", "Please run 'Setup Hue Bridge' to connect to your Philips Hue system.", &ids);
            return Page::new(title, kit::list(vec![empty], json!({"filtering": false})));
        }
        let mut children = match self.0 {
            "lights" => self.lights(screen, view),
            "rooms" => self.rooms(screen, view),
            _ => self.scenes(screen, view),
        };
        if children.is_empty() {
            let again = kit::refresh(view, "Refresh");
            children.push(ui::empty("List.EmptyView", &format!("No {thing}"), &format!("The Hue Bridge knows no {thing} yet."), &[again]));
        }
        Page::new(title, kit::list(children, json!({"filtering": true, "searchBarPlaceholder": format!("Search {thing}...")})))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, _screen: &mut Value) -> Result<After, Fault> {
        let (Some(id), true) = (id(&data["id"]), verb == "change") else { return Ok(After::Stay) };
        let Some(bridge) = configured(call).await? else { return Ok(After::Reload) };
        bridge.change(text(&data, "kind"), id, &data["body"]).await?;
        Ok(After::Changed(text(&data, "said").to_owned()))
    }
}

struct Setup;

/// Waits up to half a minute for the button on the bridge, then keeps the key it hands out.
async fn pair(ctx: ExtensionContext, host: String) -> Result<Value, Fault> {
    let mut bridge = Bridge { host, pin: None, key: String::new() };
    let mut lost = None;
    for _ in 0..30 {
        let attempt = async {
            if bridge.pin.is_none() {
                bridge.pin = Some(bridge.meet().await?);
            }
            bridge.send(Method::POST, "/api", Some(&json!({"devicetype": "tezbar-openhue#tezbar"}))).await?.json()
        };
        match attempt.await {
            Ok(answer) => {
                let answer = &answer[0];
                let key = text(&answer["success"], "username");
                if valid_key(key) {
                    remember(&ctx, &bridge.host, bridge.pin.as_deref().unwrap_or_default(), Some(key.to_owned())).await?;
                    return Ok(json!({"host": bridge.host}));
                }
                // 101: the button was not pressed yet.
                if answer["error"]["type"] != 101 {
                    let said = ui::clean_line(text(&answer["error"], "description"), 300);
                    return Err(Fault::from(if said.is_empty() { "Unknown error during authentication".into() } else { said }));
                }
                lost = None;
            }
            // The user may still press the button when the network is back.
            Err(fault) => lost = Some(fault),
        }
        tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 50 } else { 1000 })).await;
    }
    Err(Fault::from(lost.map_or_else(|| "Timeout: Please press the link button on your Hue Bridge and try again.".into(), |fault| fault.message)))
}

impl Setup {
    fn wait_for(&self, call: Call, screen: &mut Value, host: String) -> Result<(), Fault> {
        job::stop(call.session());
        screen["step"] = json!("waiting");
        screen["host"] = json!(host);
        Ok(job::start(call.ctx, call.session(), pair(call.ctx.clone(), host))?)
    }
}

impl App for Setup {
    fn home(&self, _call: Call) -> Value {
        json!({"step": "search"})
    }

    /// Asks the service of the maker which bridges are in the network of the user, as the original does.
    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "step") != "search" {
            return Ok(());
        }
        let found = async { kit::judge(kit::read(|| Request::get("https://discovery.meethue.com/")).await?, "The Hue discovery service") };
        let found = match found.await {
            Ok(found) => found,
            Err(fault) => {
                screen["step"] = json!("error");
                screen["message"] = json!(fault.message);
                return Ok(());
            }
        };
        let one = |raw: &Value| Some(json!({"host": host(text(raw, "internalipaddress"))?, "id": ui::clean_line(text(raw, "id"), 100)}));
        let bridges: Vec<_> = array(&found).iter().take(50).filter_map(one).collect();
        screen["bridges"] = json!(bridges);
        match bridges.as_slice() {
            [] => screen["step"] = json!("none"),
            [bridge] => self.wait_for(call, screen, text(bridge, "host").to_owned())?,
            _ => screen["step"] = json!("select"),
        }
        Ok(())
    }

    async fn tick(&self, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        let Some(outcome) = job::collect(call.session()) else { return Ok(After::Stay) };
        if text(screen, "step") != "waiting" {
            return Ok(After::Stay);
        }
        match outcome {
            Ok(_) => {
                screen["step"] = json!("success");
                Ok(After::Said("Successfully connected to Hue Bridge!".into()))
            }
            Err(fault) => {
                screen["step"] = json!("error");
                screen["message"] = json!(fault.message);
                Ok(After::Redraw)
            }
        }
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        let place = text(screen, "host");
        let title = "Setup Hue Bridge";
        let manual = |view: &mut View| view.action("Enter IP Manually", "step", "manual");
        let again = |view: &mut View, title: &str| view.action(title, "search", Value::Null);
        let page = |markdown: String, actions| Page::new(title, kit::detail(&markdown, vec![], actions));
        match text(screen, "step") {
            "select" => {
                let bridges = array(&screen["bridges"]);
                let mut rows = vec![];
                for bridge in bridges {
                    let place = text(bridge, "host");
                    let actions = vec![view.action("Connect to This Bridge", "connect", place), manual(view), again(view, "Retry Discovery")];
                    rows.push(Row { id: place, title: place, subtitle: text(bridge, "id"), icon: kit::icon("◎", "primary-text"), actions, ..Default::default() }.build());
                }
                let section = ui::node("List.Section", json!({"title": "Select a Hue Bridge", "subtitle": format!("{} found", kit::count(bridges.len(), "bridge"))}), rows);
                Page::new(title, kit::list(vec![section], json!({"filtering": true})))
            }
            "manual" => {
                let actions = vec![view.submit("Connect", "manual", Value::Null), again(view, "Back to Discovery")];
                let extra = json!({"placeholder": "e.g., 192.168.1.100", "info": "You can find this in your router's admin panel or the Hue app."});
                let steps = "1. Open the Philips Hue app on your phone\n2. Go to Settings → Hue Bridges\n3. Tap the (i) icon next to your bridge\n4. The IP address will be listed there";
                Page::new(title, form(vec![field("TextField", "bridgeIP", "Bridge IP Address", screen, json!(""), extra), describe("How to Find Your Bridge IP", steps)], actions))
            }
            "waiting" => {
                let markdown = format!("# Press the Link Button\n\n**Please press the large button on top of your Hue Bridge** to authorize this extension.\n\nConnecting to: **{place}**\n\nWaiting for button press...");
                page(markdown, vec![view.action("Cancel", "cancel", Value::Null)])
            }
            "success" => {
                let mut markdown = format!("# Successfully Connected!\n\nYour Hue Bridge has been successfully connected.\n\n**Bridge IP:** `{place}`\n\nThe key of the bridge is kept encrypted on this computer.");
                let mut actions = vec![view.action("Control Lights", "launch", "lights"), view.action("Copy Bridge IP", "copy", place)];
                let set = |name: &str| !text(call.preferences(), name).trim().is_empty();
                if set("bridgeIP") && set("applicationKey") {
                    markdown.push_str("\n\n> The address and the key in the extension settings come first. Remove them there to use this connection.");
                    actions.push(view.action("Open Extension Settings", "settings", Value::Null));
                }
                page(markdown, actions)
            }
            "error" => {
                let markdown = format!("# Error\n\nSomething went wrong during setup:\n\n> {}\n\nPlease try again, enter the IP manually, or check your network connection.", ui::escape_markdown(text(screen, "message")));
                page(markdown, vec![manual(view), again(view, "Retry"), view.action("Open Extension Settings", "settings", Value::Null)])
            }
            _ => {
                let markdown = "# No Hue Bridges Found\n\nCould not find any Philips Hue Bridges on your network.\n\n**Please check that:**\n- Your Hue Bridge is powered on\n- Your Hue Bridge is connected to your network\n- Your computer is on the same network as the Bridge\n\nYou can manually enter the Bridge IP address if you know it.";
                page(markdown.into(), vec![manual(view), again(view, "Retry Discovery"), view.action("Open Extension Settings", "settings", Value::Null)])
            }
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "step" => screen["step"] = data,
            "search" => {
                screen["step"] = json!("search");
                return Ok(After::Reload);
            }
            "connect" => self.wait_for(call, screen, data.as_str().unwrap_or_default().to_owned())?,
            "manual" => {
                let Some(host) = host(call.field("bridgeIP")) else {
                    let error = if call.field("bridgeIP").trim().is_empty() { "Please enter an IP address" } else { "This is not an address in your own network" };
                    return Err(kit::invalid(call, screen, &["bridgeIP"], &[("bridgeIP", error.into())]));
                };
                kit::keep(call, screen, &["bridgeIP"]);
                self.wait_for(call, screen, host)?;
            }
            "cancel" => {
                job::stop(call.session());
                screen["step"] = json!(if array(&screen["bridges"]).is_empty() { "manual" } else { "select" });
            }
            _ => return Ok(After::Stay),
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "setup" {
        return kit::serve(&Setup, ctx, op, payload, state).await;
    }
    kit::serve(&Home(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_match_the_original() {
        // The wanted values were computed with the original's own functions.
        let wanted = [(0.6915, 0.3083), (0.6081, 0.3709), (0.4334, 0.5022), (0.17, 0.7), (0.1608, 0.3423), (0.1532, 0.0475), (0.2177, 0.0787), (0.3834, 0.159), (0.3227, 0.329)];
        assert_eq!(COLORS.map(|(_, code)| to_xy(code)), wanted);
        assert_eq!((to_xy(0x1e90ff), to_xy(0)), ((0.1562, 0.1629), (0.0, 0.0)));
        for (x, y, brightness, wanted) in [
            (0.3227, 0.329, 100.0, "#ffffff"),
            (0.6915, 0.3083, 100.0, "#ff2700"),
            (0.45, 0.41, 50.0, "#d8b269"),
            (0.17, 0.7, 10.0, "#006c16"),
            (0.1532, 0.0475, 100.0, "#3900ff"),
        ] {
            assert_eq!(from_xy(x, y, brightness).as_deref(), Some(wanted));
        }
        for bad in [(0.3, 0.0), (0.8, 0.8), (f64::NAN, 0.3), (-0.1, 0.3)] {
            assert_eq!(from_xy(bad.0, bad.1, 100.0), None);
        }
        for (mirek, wanted) in [(153.0, "#fffffb"), (200.0, "#ffe4ce"), (300.0, "#ffbc83"), (400.0, "#ff9f46"), (500.0, "#ff890e"), (100.0, "#cadaff")] {
            assert_eq!(from_mirek(mirek).as_deref(), Some(wanted));
        }
        assert_eq!(from_mirek(0.0), None);
    }

    #[test]
    fn resources_become_rows() {
        let rooms = [json!({"id": "r-1", "metadata": {"name": "Kitchen", "archetype": "kitchen"}, "children": [{"rid": "d-1", "rtype": "device"}, {"rid": "x", "rtype": "light"}], "services": [{"rid": "g-1", "rtype": "grouped_light"}]})];
        let raw = json!({"id": "l-1", "owner": {"rid": "d-1"}, "metadata": {"name": "Top", "archetype": "ceiling_round"}, "on": {"on": true}, "dimming": {"brightness": 49.6}, "color_temperature": {"mirek": null}});
        let shown = light(&raw, &rooms).unwrap();
        assert_eq!((shown["room"].as_str(), shown["kind"].as_str(), shown["level"].as_f64()), (Some("Kitchen"), Some("Ceiling Round"), Some(50.0)));
        assert_eq!((&shown["color"], &shown["white"], &shown["tint"]), (&json!(false), &json!(true), &Value::Null));
        assert_eq!(light(&json!({"id": "l-2"}), &rooms).unwrap()["room"], Value::Null);
        for bad in [json!({"id": "../x"}), json!({"id": ""}), json!(5), Value::Null] {
            assert!(light(&bad, &rooms).is_none() && scene(&bad).is_none() && room(&bad, &[], &[]).is_none());
        }
        let scenes = [json!({"id": "s-2", "name": "b", "room": "r-1"}), json!({"id": "s-1", "name": "A", "room": "r-1"}), json!({"id": "s-3", "name": "c", "room": "r-9"})];
        let shown = room(&rooms[0], &[json!({"id": "g-1", "on": {"on": true}, "dimming": {"brightness": 10}})], &scenes).unwrap();
        assert_eq!((&shown["group"], &shown["lights"], &shown["scenes"][0]["id"], array(&shown["scenes"]).len()), (&json!("g-1"), &json!(1), &json!("s-1"), 2));
        assert_eq!(room(&rooms[0], &[], &[]).unwrap()["group"], Value::Null);
        assert_eq!(scene(&json!({"id": "a", "status": {"active": "inactive"}})).unwrap()["active"], false);
    }
}
