//! Leafcast: Nanoleaf light panels in the home network, over the interface the panels offer
//! themselves. They know only plain http and take their token as a part of the path, so the token is
//! sent to the address it was paired with and to nothing else, and that has to be a private one.
use crate::{
    color,
    kit::{self, array, describe, field, form, text, After, App, Call, Fault, Page, Row, View},
    mdns, secrets,
};
use reqwest::Method;
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const PORT: u16 = 16021;
const STEP: i64 = 10;
const SERVICE: &str = "The device";
const SECRET: &str = "device";
const CUSTOM: &str = "custom";
const FIELD: &str = "deviceAddress";

/// Devices that announce themselves. Test builds use a list like "Name|192.168.1.2;Other|…" and
/// never look at the real network.
async fn search() -> Result<Vec<mdns::Found>, String> {
    #[cfg(feature = "fixture-network")]
    {
        let list = std::env::var("TEZBAR_PORT_FIXTURE_LAMPS").unwrap_or_default();
        let one = |entry: &str| entry.split_once('|').and_then(|(name, ip)| Some(mdns::Found { name: name.into(), address: ip.parse().ok()? }));
        Ok(list.split(';').filter_map(one).collect())
    }
    #[cfg(not(feature = "fixture-network"))]
    mdns::browse().await
}

/// An address as in the home network, or what is wrong with it.
fn address(raw: &str) -> Result<Ipv4Addr, &'static str> {
    if raw.trim().is_empty() {
        return Err("Enter the address of the device");
    }
    let ip: Ipv4Addr = raw.trim().parse().map_err(|_| "Invalid IPv4 address")?;
    if ip.is_private() || ip.is_link_local() { Ok(ip) } else { Err("This is not an address in your own network") }
}

fn valid_token(token: &str) -> bool {
    (1..=200).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

struct Device {
    address: Ipv4Addr,
    token: String,
}

fn unpaired() -> Fault {
    Fault::titled("Device Not Paired", "Device is not paired. Run the Pair Device command first.")
}

/// The sentences of the HTTP client, in words that fit a lamp.
fn absent(error: String) -> Fault {
    Fault::titled("Device Not Reached", if error.contains("too long") { "Connection timed out. Make sure your device is on the same network and try again." } else { "Couldn't reach the device. Double-check the IP address." })
}

fn request(address: Ipv4Addr, method: Method, path: &str) -> Request {
    Request::new(method, format!("http://{address}:{PORT}/api/v1/{path}")).allow_http().timeout(8)
}

fn judged(reply: Reply) -> Result<Reply, Fault> {
    if reply.status == 401 {
        return Err(Fault::titled("Pair Again", "The device does not know this pairing any more. Run the Pair Device command again."));
    }
    kit::accepted(reply, SERVICE)
}

impl Device {
    async fn paired(ctx: &ExtensionContext) -> Result<Option<Self>, Fault> {
        let saved = secrets::load(ctx, SECRET).await?;
        let token = text(&saved, "token");
        let address = address(text(&saved, "address")).ok().filter(|_| valid_token(token));
        Ok(address.map(|address| Self { address, token: token.to_owned() }))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let ask = || request(self.address, Method::GET, &format!("{}{path}", self.token));
        judged(kit::read(ask).await.map_err(absent)?)?.json().map_err(|_| kit::unreadable(SERVICE))
    }

    /// Sent once.
    async fn put(&self, path: &str, body: Option<Value>) -> Result<(), Fault> {
        let request = request(self.address, Method::PUT, &format!("{}/{path}", self.token));
        judged(request.body(body.map_or(Body::Empty, Body::Json)).send().await.map_err(absent)?).map(|_| ())
    }

    async fn state(&self) -> Result<State, Fault> {
        State::read(&self.get("").await?).ok_or_else(|| kit::unreadable(SERVICE))
    }

    async fn power(&self, on: bool) -> Result<(), Fault> {
        self.put("state", Some(json!({"on": {"value": on}}))).await
    }

    async fn brightness(&self, value: i64) -> Result<(), Fault> {
        self.put("state", Some(json!({"brightness": {"value": value}}))).await
    }

    async fn effect(&self, name: &str) -> Result<(), Fault> {
        self.put("effects", Some(json!({"select": name}))).await
    }

    async fn paint(&self, preferences: &Value, hsv: [f64; 3]) -> Result<(), Fault> {
        self.put("state", Some(paint(hsv, preferences["maintainBrightnessOnColorChange"] != false))).await
    }
}

/// What to send for a colour. Its brightness is left out when the lamps should keep theirs.
fn paint([hue, saturation, value]: [f64; 3], keep: bool) -> Value {
    let share = |part: f64| (part * 100.0).round().clamp(0.0, 100.0) as i64;
    let mut body = json!({"hue": {"value": hue.round() as i64}, "sat": {"value": share(saturation)}});
    if !keep {
        body["brightness"] = json!({"value": share(value)});
    }
    body
}

/// What the device says about itself, without its layout and its serial number.
struct State {
    name: String,
    on: bool,
    brightness: i64,
    effect: String,
    effects: Vec<String>,
}

fn effects(raw: &Value) -> Vec<String> {
    array(raw).iter().filter_map(Value::as_str).filter(|name| !name.is_empty() && name.len() <= 300).take(1000).map(str::to_owned).collect()
}

impl State {
    fn read(raw: &Value) -> Option<Self> {
        Some(Self {
            name: ui::clean_line(text(raw, "name"), 200),
            on: raw["state"]["on"]["value"].as_bool()?,
            brightness: raw["state"]["brightness"]["value"].as_i64()?.clamp(0, 100),
            effect: text(&raw["effects"], "select").to_owned(),
            effects: effects(&raw["effects"]["effectsList"]),
        })
    }

    /// The effect after (or before) the current one, in a circle. After an effect that is not in
    /// the list comes the first one, and before it the last one.
    fn neighbour(&self, next: bool) -> Option<&String> {
        let count = self.effects.len();
        let now = self.effects.iter().position(|name| *name == self.effect);
        let at = match (now, next) {
            (None, true) => 0,
            (None, false) => count.checked_sub(1)?,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        self.effects.get(at)
    }
}

/// The commands without a page.
async fn quick(ctx: &ExtensionContext, command: &str) -> Result<String, Fault> {
    let title = match command {
        "identify" => "Couldn't Identify Device",
        "toggle-power" => "Couldn't Toggle Power",
        "next-effect" | "previous-effect" => "Couldn't Switch Effect",
        _ => "Couldn't Change Brightness",
    };
    let work = async {
        let device = Device::paired(ctx).await?.ok_or_else(unpaired)?;
        if command == "identify" {
            device.put("identify", None).await?;
            return Ok("Identifying device".to_owned());
        }
        let state = device.state().await?;
        Ok(match command {
            "toggle-power" => {
                device.power(!state.on).await?;
                if state.on { "Lights turned off".into() } else { "Lights turned on".into() }
            }
            "next-effect" | "previous-effect" => {
                let effect = state.neighbour(command == "next-effect").ok_or_else(|| Fault::from("No effects available on the device."))?;
                device.effect(effect).await?;
                format!("Effect: {}", ui::clean_line(effect, 200))
            }
            _ => {
                let step = if command == "brightness-up" { STEP } else { -STEP };
                let level = (state.brightness + step).clamp(0, 100);
                device.brightness(level).await?;
                format!("Brightness: {level}%")
            }
        })
    };
    work.await.map_err(|fault: Fault| Fault { title: title.into(), ..fault })
}

struct Pair;

impl App for Pair {
    fn home(&self, _call: Call) -> Value {
        json!({"kind": "pair"})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") != "pair" {
            return Ok(());
        }
        let saved = secrets::load(call.ctx, SECRET).await?;
        // The address that is entered at the moment, the one of the paired device, the setting.
        let places = [saved["pending"].as_str(), saved["address"].as_str(), call.preferences()[FIELD].as_str()];
        let known = places.into_iter().flatten().find(|place| address(place).is_ok()).unwrap_or_default().trim();
        screen["address"] = json!(if screen["change"] == true { "" } else { known });
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "found" {
            let mut rows = vec![];
            for device in array(&screen["devices"]) {
                let address = text(device, "address");
                let actions = vec![view.action("Use This Device", "use", address)];
                rows.push(Row { id: address, title: text(device, "name"), subtitle: address, icon: kit::icon("💡", "yellow"), actions, ..Default::default() }.build());
            }
            return Page::new("Discovered Devices", kit::list(rows, json!({"filtering": true})));
        }
        let place = text(screen, "address");
        if place.is_empty() {
            let actions = vec![view.submit("Save Device Address", "save", Value::Null), view.submit("Attempt Auto-Scan", "scan", Value::Null)];
            let mut extra = json!({"placeholder": "E.g. 192.168.2.13"});
            if let Some(fill) = screen["fill"].as_object() {
                // Puts the address that was found over what stands in the field.
                (extra["value"], extra["replacementBase"], extra["replacementId"]) = (fill["value"].clone(), fill["base"].clone(), fill["id"].clone());
            }
            let fields = vec![
                field("TextField", FIELD, "Device Address", screen, json!(""), extra),
                describe("", "Attempt Auto-Scan looks for Nanoleaf devices in your network. If nothing turns up, enter the IPv4 address of the device yourself."),
            ];
            return Page::new("Pair Device", form(fields, actions));
        }
        let mut actions = vec![];
        let (title, message) = match text(screen, "status") {
            "success" => {
                actions.push(view.action("Open Control Lights", "launch", "control-lights"));
                actions.push(view.action("Identify Device", "identify", Value::Null));
                ("Device successfully paired!", "You can now control your lights.")
            }
            status => {
                actions.push(view.action("Pair Device", "pair", place));
                if status.is_empty() {
                    ("Ready to pair", "Place your device in pairing mode by pressing and holding the power button until the LED starts flashing, then choose Pair Device.")
                } else {
                    ("Pairing failed", status)
                }
            }
        };
        actions.push(view.action("Change Device Address", "change", Value::Null));
        kit::danger(view);
        Page::new(format!("Pair · {place}"), kit::list(vec![ui::empty("List.EmptyView", title, message, &actions)], json!({"filtering": false})))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let typed = call.field(FIELD).trim().to_owned();
                if let Err(error) = address(&typed) {
                    return Err(kit::invalid(call, screen, &[FIELD], &[(FIELD, error.into())]));
                }
                secrets::update(call.ctx, SECRET, move |saved| saved["pending"] = json!(typed)).await?;
                *screen = json!({"kind": "pair"});
                Ok(After::Reload)
            }
            "scan" => {
                kit::keep(call, screen, &[FIELD]);
                let failed = |_| Fault::titled("Scan Failed", "Enter the address manually.");
                let found: Vec<_> = search().await.map_err(failed)?.into_iter().filter(|device| address(&device.address.to_string()).is_ok()).collect();
                match found.as_slice() {
                    [] => Err(Fault::titled("No Devices Found", "No devices found on the network.")),
                    [one] => {
                        let place = one.address.to_string();
                        screen["fill"] = json!({"value": place, "base": call.field(FIELD), "id": kit::unique()?});
                        screen["values"] = json!({FIELD: place});
                        Ok(After::Said(format!("Found {}", one.name)))
                    }
                    several => {
                        let devices: Vec<_> = several.iter().map(|device| json!({"name": device.name, "address": device.address.to_string()})).collect();
                        Ok(After::Push(json!({"kind": "found", "devices": devices})))
                    }
                }
            }
            "use" => Ok(After::Return(json!({"values": {FIELD: data}, "errors": null, "fill": null}))),
            "change" => {
                *screen = json!({"kind": "pair", "change": true});
                Ok(After::Reload)
            }
            "pair" => {
                let place = address(data.as_str().unwrap_or_default())?;
                let result = async {
                    // Asked once: the device answers only while it is in pairing mode.
                    let reply = request(place, Method::POST, "new").body(Body::Json(json!({}))).send().await.map_err(absent)?;
                    if matches!(reply.status, 401 | 403) {
                        return Err(Fault::from("Device isn't in pairing mode. Hold the power button until the LED flashes, then try again."));
                    }
                    let answer = kit::judge(reply, SERVICE)?;
                    let token = text(&answer, "auth_token").to_owned();
                    if valid_token(&token) { Ok(token) } else { Err(Fault::from("Device responded without an auth token.")) }
                };
                match result.await {
                    Ok(token) => {
                        secrets::update(call.ctx, SECRET, move |saved| *saved = json!({"address": place.to_string(), "token": token})).await?;
                        screen["status"] = json!("success");
                        Ok(After::Said("Device successfully paired!".into()))
                    }
                    Err(fault) => {
                        screen["status"] = json!(fault.message);
                        Err(Fault::titled("Pairing Failed", fault.message))
                    }
                }
            }
            "identify" => {
                Device::paired(call.ctx).await?.ok_or_else(unpaired)?.put("identify", None).await?;
                Ok(After::Said("Identifying device".into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

struct Lights;

fn capital(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn hsv(color: &Value) -> Option<[f64; 3]> {
    let part = |name: &str, most: f64| color[name].as_f64().filter(|part| (0.0..=most).contains(part));
    Some([part("h", 360.0)?, part("s", 1.0)?, part("v", 1.0)?])
}

/// Remembers a colour at the end of the list, in place of one with the same name.
async fn remember(ctx: &ExtensionContext, [h, s, v]: [f64; 3]) -> Result<String, String> {
    let name = color::name(color::from_hsv([h, s, v]));
    let entry = json!({"name": name, "h": h, "s": s, "v": v});
    let keep = move |store: &mut Value| {
        let mut colors = array(&store["colors"]).to_vec();
        colors.retain(|color| color["name"] != entry["name"]);
        colors.push(entry);
        let extra = colors.len().saturating_sub(200);
        colors.drain(..extra);
        put(store, "colors", json!(colors))
    };
    kit::change(ctx, CUSTOM, keep).await?;
    Ok(name)
}

fn put(store: &mut Value, name: &str, value: Value) -> Result<(), String> {
    store.as_object_mut().ok_or("The saved colors are damaged")?.insert(name.into(), value);
    Ok(())
}

impl App for Lights {
    fn home(&self, _call: Call) -> Value {
        json!({"kind": "lights"})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if matches!(kind.as_str(), "lights" | "levels" | "colors") {
            screen["custom"] = sdk::read_store(call.ctx, CUSTOM).await?;
        }
        if !matches!(kind.as_str(), "lights" | "effects") {
            return Ok(());
        }
        let Some(device) = Device::paired(call.ctx).await? else {
            screen["unpaired"] = json!(true);
            return Ok(());
        };
        if kind == "effects" {
            screen["effects"] = json!(effects(&device.get("/effects/effectsList").await?));
            return Ok(());
        }
        let state = device.state().await?;
        screen["unpaired"] = json!(false);
        screen["state"] = json!({"name": state.name, "on": state.on, "brightness": state.brightness, "effect": state.effect});
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let custom = &screen["custom"];
        let (levels, colors) = (array(&custom["brightness"]), array(&custom["colors"]));
        let add_level = |view: &mut View| view.action("Add Custom Brightness", "push", json!({"kind": "add-level"}));
        let add_color = |view: &mut View| view.action("Add Custom Color", "push", json!({"kind": "add-color"}));
        match text(screen, "kind") {
            "effects" => {
                let mut rows = vec![];
                for (at, effect) in array(&screen["effects"]).iter().filter_map(Value::as_str).enumerate() {
                    let actions = vec![view.action("Select Effect", "effect", effect)];
                    rows.push(Row { id: &at.to_string(), title: effect, actions, ..Default::default() }.build());
                }
                if rows.is_empty() {
                    let again = kit::refresh(view, "Refresh");
                    rows.push(ui::empty("List.EmptyView", "No Effects", "No effects available on the device.", &[again]));
                }
                Page::new("Select Effect", kit::list(rows, json!({"filtering": true, "searchBarPlaceholder": "Search effects"})))
            }
            "levels" => {
                let mut row = |level: i64, own: &str| {
                    let title = format!("{level}% Brightness");
                    Row { id: &format!("{own}{level}"), title: &title, actions: vec![view.action("Set Brightness", "level", level)], ..Default::default() }.build()
                };
                let own: Vec<_> = levels.iter().filter_map(Value::as_i64).map(|level| row(level, "own-")).collect();
                let usual: Vec<_> = (0..=100).step_by(10).map(|level| row(level, "")).collect();
                let mut sections = vec![];
                if !own.is_empty() {
                    sections.push(ui::section("Custom Values", own));
                }
                sections.push(ui::section("Brightness", usual));
                Page::new("Manage Brightness", kit::list(sections, json!({"filtering": true})))
            }
            "colors" => {
                let mut cells = vec![kit::cell("add", "Add Custom Color", "", json!("＋"), vec![add_color(view)])];
                for color in colors {
                    let (name, Some(parts)) = (text(color, "name"), hsv(color)) else { continue };
                    let mut actions = vec![view.action("Set Color", "color", color.clone()), view.action("Delete Color", "delete", name)];
                    kit::danger(view);
                    actions.push(add_color(view));
                    let [h, s, v] = parts;
                    let shade = format!("hsv({}, {}%, {}%)", h.round(), (s * 100.0).round(), (v * 100.0).round());
                    cells.push(kit::cell(name, &capital(name), &shade, json!({"color": color::hex(color::from_hsv(parts))}), actions));
                }
                Page::new("Set Color", ui::node("Grid", json!({"filtering": true}), cells))
            }
            "add-level" => {
                let actions = vec![view.submit("Add Custom Brightness", "add-level", Value::Null)];
                let fields = vec![field("TextField", "value", "Value", screen, json!("50"), json!({"info": "Must be a number between 0 and 100"}))];
                Page::new("Add Custom Brightness", form(fields, actions))
            }
            "add-color" => {
                let actions = vec![view.submit("Add Custom Color", "add-color", Value::Null)];
                let fields = vec![field("TextField", "color", "Color", screen, json!("Red"), json!({"info": "A name like skyblue, a code like #1e90ff, or rgb(), hsl() and hsv()"}))];
                Page::new("Add Custom Color", form(fields, actions))
            }
            _ if screen["unpaired"] == true => {
                let ids = [view.action("Pair Device", "launch", "pair-device"), kit::refresh(view, "Refresh")];
                Page::new("Control Lights", kit::list(vec![ui::empty("List.EmptyView", "Device not paired", "Before you can control your Nanoleaf panels, you must first pair your device.", &ids)], json!({"filtering": false})))
            }
            _ => {
                let state = &screen["state"];
                let on = state["on"] == true;
                let mut rows = vec![];
                let (yes, no) = (view.action("Turn on", "power", true), view.action("Turn off", "power", false));
                let refresh = kit::refresh(view, "Refresh");
                let mut row = |id: &str, title: &str, glyph: &str, accessory: Value, mut actions: Vec<String>| {
                    actions.push(refresh.clone());
                    rows.push(Row { id, title, icon: kit::icon(glyph, "primary-text"), accessories: vec![accessory], actions, ..Default::default() }.build());
                };
                let power = if on { kit::tag("On", "green") } else { kit::tag("Off", "red") };
                row("power", "Power", "⏻", power, if on { vec![no, yes] } else { vec![yes, no] });
                let effect = text(state, "effect").replace("*Solid*", "Solid Color");
                row("effect", "Select effect", "✦", kit::note(ui::clean_line(&effect, 200)), vec![view.action("Select an Effect", "push", json!({"kind": "effects"}))]);
                let mut actions = vec![view.action("Select a Brightness", "push", json!({"kind": "levels"})), add_level(view)];
                if !levels.is_empty() {
                    actions.push(view.action("Clear Custom Brightness List", "clear", "brightness"));
                    kit::danger(view);
                }
                row("brightness", "Manage brightness", "☀", kit::note(format!("{}%", state["brightness"])), actions);
                let mut actions = vec![view.action("Set Color", "push", json!({"kind": "colors"})), add_color(view)];
                for color in colors.iter().rev().take(20) {
                    actions.push(view.action(&capital(text(color, "name")), "color", color.clone()));
                }
                if !colors.is_empty() {
                    actions.push(view.action("Clear Custom Colors List", "clear", "colors"));
                    kit::danger(view);
                }
                row("color", "Set Color", "◉", Value::Null, actions);
                Page::new("Control Lights", kit::list(vec![ui::section(text(state, "name"), rows)], json!({"filtering": true})))
            }
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let device = || async { Device::paired(call.ctx).await?.ok_or_else(unpaired) };
        Ok(match verb {
            "power" => {
                let on = data == true;
                device().await?.power(on).await?;
                After::Changed(if on { "Lights turned on" } else { "Lights turned off" }.into())
            }
            "effect" => {
                let effect = data.as_str().unwrap_or_default();
                device().await?.effect(effect).await?;
                After::Done(format!("Effect set to {}", ui::clean_line(effect, 200)))
            }
            "level" => {
                let level = data.as_i64().unwrap_or_default().clamp(0, 100);
                device().await?.brightness(level).await?;
                After::Done(format!("Brightness set to {level}%"))
            }
            "color" => {
                let parts = hsv(&data).ok_or("This color is damaged. Delete it and add it again.")?;
                let name = remember(call.ctx, parts).await?;
                device().await?.paint(call.preferences(), parts).await?;
                After::Changed(format!("Color set to {name}"))
            }
            "delete" => {
                let name = data.as_str().unwrap_or_default().to_owned();
                let said = format!("{name} was deleted");
                let delete = move |store: &mut Value| {
                    let left: Vec<_> = array(&store["colors"]).iter().filter(|color| color["name"] != name).cloned().collect();
                    put(store, "colors", json!(left))
                };
                kit::change(call.ctx, CUSTOM, delete).await?;
                After::Changed(said)
            }
            "clear" => {
                let levels = data == "brightness";
                let (question, said) = if levels {
                    ("Are you sure you want to delete all of your custom brightness values?", "Custom brightness values have been cleared")
                } else {
                    ("Are you sure you want to delete all of your custom colors? This will not delete any of the effects you have saved on your device.", "Custom colors have been cleared")
                };
                if !kit::confirm(call.ctx, "Delete Custom Values", question, "Yes, Delete Them").await? {
                    return Ok(After::Stay);
                }
                kit::change(call.ctx, CUSTOM, move |store| put(store, if levels { "brightness" } else { "colors" }, json!([]))).await?;
                After::Changed(said.into())
            }
            "add-level" => {
                let typed = call.field("value").trim().trim_end_matches('%').trim_end();
                let Some(level) = typed.parse::<i64>().ok().filter(|level| (0..=100).contains(level)) else {
                    return Err(kit::invalid(call, screen, &["value"], &[("value", "Please enter a valid number between 0 and 100".into())]));
                };
                let add = move |store: &mut Value| {
                    let mut levels = array(&store["brightness"]).to_vec();
                    let new = levels.len() < 100 && !levels.contains(&json!(level));
                    if new {
                        levels.push(json!(level));
                        put(store, "brightness", json!(levels))?;
                    }
                    Ok(new)
                };
                if !kit::change(call.ctx, CUSTOM, add).await? {
                    return Err(kit::invalid(call, screen, &["value"], &[("value", "That value already exists.".into())]));
                }
                After::Done("Custom brightness value added successfully".into())
            }
            "add-color" => {
                let Some(rgb) = color::parse(call.field("color")) else {
                    return Err(kit::invalid(call, screen, &["color"], &[("color", "Invalid color".into())]));
                };
                kit::keep(call, screen, &["color"]);
                let parts = color::to_hsv(rgb);
                let name = remember(call.ctx, parts).await?;
                device().await?.paint(call.preferences(), parts).await?;
                After::Done(format!("Color set to {name}"))
            }
            _ => After::Stay,
        })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "pair-device" => kit::serve(&Pair, ctx, op, payload, state).await,
        "control-lights" => kit::serve(&Lights, ctx, op, payload, state).await,
        _ if op != "extension:run-command" => Ok(sdk::unchanged()),
        _ => Ok(sdk::no_view(&quick(ctx, command).await?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_at_home_are_accepted() {
        for good in ["192.168.2.13", " 10.0.0.1 ", "172.16.0.9", "169.254.1.1"] {
            assert!(address(good).is_ok(), "{good}");
        }
        for bad in ["", "8.8.8.8", "127.0.0.1", "0.0.0.0", "nanoleaf.local", "192.168.1", "192.168.1.300", "192.168.1.2/x", "::1", "192.168.1.2:80"] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert!(valid_token("aB3") && !valid_token("") && !valid_token("a/b") && !valid_token("a?b") && !valid_token(&"a".repeat(201)));
    }

    #[test]
    fn effects_go_round_in_a_circle() {
        let of = |effect: &str, effects: &[&str]| {
            let state = json!({"name": "A\nB", "state": {"on": {"value": true}, "brightness": {"value": 50}}, "effects": {"select": effect, "effectsList": effects}});
            let state = State::read(&state).unwrap();
            assert_eq!(state.name, "A B");
            (state.neighbour(true).cloned(), state.neighbour(false).cloned())
        };
        let some = |next: &str, last: &str| (Some(next.to_owned()), Some(last.to_owned()));
        assert_eq!(of("b", &["a", "b", "c"]), some("c", "a"));
        assert_eq!(of("c", &["a", "b", "c"]), some("a", "b"));
        assert_eq!(of("a", &["a"]), some("a", "a"));
        assert_eq!(of("*Solid*", &["a", "b"]), some("a", "b"));
        assert_eq!(of("a", &[]), (None, None));
        for bad in [json!(null), json!([]), json!({"state": 5}), json!({"state": {"on": {"value": "x"}}})] {
            assert!(State::read(&bad).is_none());
        }
    }

    #[test]
    fn colours_become_whole_numbers() {
        assert_eq!(paint([359.6, 0.456, 0.5], true), json!({"hue": {"value": 360}, "sat": {"value": 46}}));
        assert_eq!(paint([30.1, 1.0, 0.504], false), json!({"hue": {"value": 30}, "sat": {"value": 100}, "brightness": {"value": 50}}));
        assert_eq!(capital("skyblue"), "Skyblue");
    }
}
