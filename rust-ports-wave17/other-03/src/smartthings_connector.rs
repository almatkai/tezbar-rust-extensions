//! SmartThings: lights, location modes, rooms, scenes and devices of the user's own home.
//!
//! These are real devices. One press sends one command, and a command is never sent again,
//! not even when its answer gets lost.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.smartthings.com/v1";
const SERVICE: &str = "SmartThings";
const MOST_PAGES: usize = 20;
const MOST_ITEMS: usize = 2000;
/// Every light costs one more request.
const MOST_LIGHTS: usize = 200;
/// Questions about the state of lights that run at the same time.
const AT_ONCE: usize = 6;

/// The picture of each category, from the collections of iconify.design.
const PICTURES: [(&str, &str); 12] = [
    ("switch", "material-symbols/switch"),
    ("light", "iconoir/light-bulb"),
    ("motionsensor", "cbi/motionsensor"),
    ("mobilepresence", "foundation/mobile-signal"),
    ("remotecontroller", "ri/remote-control-line"),
    ("fan", "mdi/fan"),
    ("speaker", "material-symbols/speaker"),
    ("door", "ph/door-bold"),
    ("contactsensor", "cbi/aqara-contact"),
    ("smartplug", "ic/outline-power"),
    ("hub", "solar/smart-home-bold"),
    ("temphumiditysensor", "tabler/temperature-sun"),
];

fn picture(category: &str, color: &str) -> String {
    let category = category.to_lowercase();
    let name = PICTURES.iter().find(|(known, _)| *known == category).map_or("material-symbols-light/devices-other-rounded", |(_, name)| name);
    format!("https://api.iconify.design/{name}.svg?color=%23{color}")
}

/// The user's token and location.
#[derive(Clone)]
struct Home {
    token: String,
    location: String,
}

impl Home {
    fn from(payload: &Value, needs_location: bool) -> Result<Self, Fault> {
        let token = kit::key(payload, "apiToken").ok_or_else(|| {
            let message = "Create a personal access token at account.smartthings.com/tokens and enter it in the extension settings. SmartThings makes new tokens valid for 24 hours only.";
            Fault::setup("API Token Missing", message).link("Create a Token", "https://account.smartthings.com/tokens")
        })?;
        let location = kit::key(payload, "locationId");
        if needs_location && location.is_none() {
            return Err(Fault::setup("Location ID Missing", "Enter the ID of your SmartThings location in the extension settings. You find it at my.smartthings.com under the details of the location."));
        }
        Ok(Self { token: token.into(), location: sdk::encode_component(location.unwrap_or_default()) })
    }

    async fn get(&self, url: &str) -> Result<Value, Fault> {
        judge(&web::Request::get(url).bearer(&self.token).header("Accept", "application/json").send().await?)
    }

    /// All items of a list that comes in pages.
    async fn list(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let (mut url, mut items) = (format!("{API}{path}"), vec![]);
        for _ in 0..MOST_PAGES {
            let mut page = self.get(&url).await?;
            let Some(Value::Array(new)) = page.get_mut("items").map(Value::take) else { return Err(kit::unreadable(SERVICE)) };
            items.extend(new.into_iter().filter(Value::is_object));
            // The token must not follow a link to another place.
            match page["_links"]["next"]["href"].as_str().filter(|next| next.starts_with(&format!("{API}/"))) {
                Some(next) if items.len() < MOST_ITEMS && next != url => url = next.into(),
                _ => break,
            }
        }
        items.truncate(MOST_ITEMS);
        Ok(items)
    }

    /// Sends one command, once.
    async fn command(&self, request: web::Request) -> Result<web::Reply, Fault> {
        let reply = request.bearer(&self.token).send().await;
        reply.map_err(|_| Fault::titled("No Answer from SmartThings", "The command may have worked or not. Refresh to see the state before you try again."))
    }
}

fn refused(status: u16) -> Fault {
    match status {
        401 => {
            let message = "SmartThings did not accept the token. New tokens are valid for 24 hours only, so you may need another one.";
            Fault { status, ..Fault::setup("API Token Not Accepted", message).link("Create a Token", "https://account.smartthings.com/tokens") }
        }
        403 => {
            let message = "This token may not do that here. Check the location ID, and that the token was created with rights for devices, locations and scenes.";
            Fault { status, ..Fault::setup("No Access", message) }
        }
        _ => kit::refused(status, SERVICE),
    }
}

fn judge(reply: &web::Reply) -> Result<Value, Fault> {
    if reply.ok() { kit::judge(reply, SERVICE) } else { Err(refused(reply.status)) }
}

fn categories(device: &Value) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for category in kit::array(&device["components"]).iter().flat_map(|component| kit::array(&component["categories"])) {
        let name = kit::show(&category["name"]);
        if !name.is_empty() && !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

fn is_light(device: &Value) -> bool {
    device["deviceId"].is_string() && device["label"].is_string() && !kit::text(device, "roomId").is_empty() && categories(device).iter().any(|name| name == "Light")
}

/// Whether a light is on, when SmartThings knows it.
fn is_on(light: &Value) -> Option<bool> {
    match light["status"]["switch"]["switch"]["value"].as_str()? {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// A moment that may be a number, a number in quotes or a date.
fn moment(value: &Value) -> Option<i64> {
    kit::moment(value).or_else(|| value.as_str()?.parse().ok()).filter(|at| *at > 0)
}

/// The devices as tiles, grouped by category. The group whose device reported last comes first.
fn tiles(mut devices: Vec<Value>) -> Vec<Value> {
    let reported = |device: &Value| moment(&device["components"][0]["capabilities"][0]["timestamp"]).unwrap_or(0);
    devices.sort_by_key(|device| std::cmp::Reverse(reported(device)));
    let mut order: Vec<String> = vec![];
    let mut tiles = vec![];
    for device in &devices {
        for category in categories(device) {
            let rank = order.iter().position(|known| *known == category).unwrap_or(order.len());
            if rank == order.len() {
                order.push(category.clone());
            }
            tiles.push((rank, json!({
                "category": category, "label": kit::show_or(&device["label"], "Unnamed Device"), "type": kit::show(&device["deviceTypeName"]),
                "name": kit::show(&device["name"]), "categories": categories(device), "id": kit::show(&device["deviceId"]),
            })));
        }
    }
    tiles.sort_by_key(|(rank, _)| *rank);
    tiles.into_iter().map(|(_, tile)| tile).collect()
}

/// Reads the state of every light. One that does not answer stays without a state.
async fn with_status(home: &Home, lights: Vec<Value>) -> Vec<Value> {
    let work = |mut light: Value| {
        let home = home.clone();
        async move {
            let url = format!("{API}/devices/{}/status", sdk::encode_component(kit::text(&light, "deviceId")));
            if let Ok(mut status) = home.get(&url).await {
                light["status"] = status.pointer_mut("/components/main").map(Value::take).unwrap_or_default();
            }
            light
        }
    };
    kit::fan_out(lights, AT_ONCE, work).await
}

async fn current_mode(home: &Home) -> Result<Value, Fault> {
    let mut answer = home.get(&format!("{API}/locations/{}/modes/current", home.location)).await?;
    let mode = if answer["mode"].is_object() { answer["mode"].take() } else { answer };
    Ok(mode["id"].clone())
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

struct SmartThings;

impl SmartThings {
    fn lights(&self, screen: &Value, view: &mut View) -> (Vec<Value>, bool) {
        let rooms = &screen["rooms"];
        let room = |light: &Value| kit::show_or(&rooms[kit::text(light, "roomId")], "Unknown Room");
        let words = |light: &Value| format!("{} {}", kit::text(light, "label"), room(light));
        let (found, more) = kit::visible(screen, kit::array(&screen["items"]).iter(), words);
        let mut rows = vec![];
        for light in found {
            let (id, on) = (kit::text(light, "deviceId"), is_on(light));
            let mut actions = vec![];
            if let Some(on) = on {
                actions.push(view.action("Toggle Light", "switch", json!({"id": id, "to": if on { "off" } else { "on" }})));
            }
            actions.push(kit::copy(view, "Copy Device Info", &pretty(light), "Device info copied"));
            actions.push(kit::refresh(view));
            let state = match on {
                Some(true) => "on",
                Some(false) => "off",
                None => "unknown",
            };
            let level = kit::show(&light["status"]["switchLevel"]["level"]["value"]);
            let level = if level.is_empty() { "N/A".into() } else { format!("{level}%") };
            let updated = kit::show_or(&light["status"]["switch"]["switch"]["timestamp"], "N/A");
            let icon = kit::icon("💡", if on == Some(true) { "green" } else { "secondary" });
            let mut row = Row { id, title: kit::text(light, "label"), subtitle: &room(light), icon, extras: vec![state.into()], actions }.build();
            let facts = vec![Fact::Label("Switch State", state.into()), Fact::Label("Light Level", level), Fact::Label("Last Updated", updated)];
            kit::aside(&mut row, "## Device Status", facts);
            rows.push(row);
        }
        (rows, more)
    }

    fn rooms(&self, screen: &Value, view: &mut View) -> (Vec<Value>, bool) {
        let (found, more) = kit::visible(screen, kit::array(&screen["items"]).iter(), |room| kit::text(&room["room"], "name").to_owned());
        let mut rows = vec![];
        for (index, entry) in found.into_iter().enumerate() {
            let (room, devices) = (&entry["room"], kit::array(&entry["devices"]));
            let name = kit::show_or(&room["name"], "Unnamed Room");
            let actions = vec![kit::copy(view, "Copy Room Info", &pretty(room), "Room info copied"), kit::refresh(view)];
            let lines: Vec<String> = devices.iter().take(500).map(|device| format!("- {}\n", kit::md(device))).collect();
            let list = if lines.is_empty() { "No devices found".into() } else { lines.concat() };
            let count = if devices.len() == 1 { "1 Device".into() } else { format!("{} Devices", devices.len()) };
            let id = format!("{index}-{}", kit::text(room, "roomId"));
            let mut row = Row { id: &id, title: &name, subtitle: "", icon: kit::icon("🚪", "secondary"), extras: vec![count], actions }.build();
            kit::aside(&mut row, &format!("### Devices in {}\n\n{list}", ui::escape_markdown(&name)), vec![]);
            rows.push(row);
        }
        (rows, more)
    }

    fn modes(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let mut rows = vec![];
        for (index, mode) in kit::array(&screen["items"]).iter().enumerate() {
            let id = kit::show(&mode["id"]);
            let current = !id.is_empty() && mode["id"] == screen["current"];
            let mut actions = vec![];
            if !current && !id.is_empty() {
                actions.push(view.action("Switch Location Mode", "mode", id.as_str()));
            }
            actions.push(kit::refresh(view));
            let icon = if current { kit::icon("checkmark", "green") } else { kit::icon("circle", "secondary") };
            let extras = vec![if current { "Current" } else { "" }.into()];
            let title = kit::show_or(&mode["name"], &kit::show_or(&mode["label"], "Unnamed Mode"));
            rows.push(Row { id: &format!("{index}-{id}"), title: &title, subtitle: "", icon, extras, actions }.build());
        }
        rows
    }

    fn scenes(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let mut rows = vec![];
        for (index, scene) in kit::array(&screen["items"]).iter().enumerate() {
            let id = kit::text(scene, "sceneId");
            let name = kit::show_or(&scene["sceneName"], "Unnamed Scene");
            let mut actions = vec![];
            if !id.is_empty() {
                actions.push(view.action("Execute Scene", "scene", json!({"id": id, "name": name})));
            }
            actions.push(kit::refresh(view));
            let last = moment(&scene["lastExecutedDate"]).map(|at| kit::local(at, "%b %-d, %Y, %H:%M"));
            let extras = vec![format!("Last executed: {}", last.as_deref().unwrap_or("never"))];
            rows.push(Row { id: &format!("{index}-{id}"), title: &name, subtitle: "", icon: kit::icon("🎬", "purple"), extras, actions }.build());
        }
        rows
    }

    fn devices(&self, screen: &Value, view: &mut View) -> (Vec<Value>, bool) {
        let words = |tile: &Value| format!("{} {}", kit::text(tile, "label"), tile["categories"]);
        let (found, more) = kit::visible(screen, kit::array(&screen["items"]).iter(), words);
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        for (index, device) in found.into_iter().enumerate() {
            let category = kit::text(device, "category");
            let actions = vec![view.action("Show Details", "push", json!({"kind": "device", "device": device})), kit::refresh(view)];
            let content = json!({"source": {"light": picture(category, "1a1a1a"), "dark": picture(category, "f2f2f2")}});
            let tile = kit::tile(&format!("{index}-{}", kit::text(device, "id")), kit::text(device, "label"), kit::text(device, "type"), content, actions);
            match sections.last_mut().filter(|(last, _)| *last == category) {
                Some((_, tiles)) => tiles.push(tile),
                None => sections.push((category, vec![tile])),
            }
        }
        (sections.into_iter().map(|(title, tiles)| ui::node("Grid.Section", json!({"title": title}), tiles)).collect(), more)
    }
}

impl App for SmartThings {
    fn home(&self, command: &str, _: &Value) -> Value {
        match command {
            "show-lights" => json!({"kind": "lights", "search": "here"}),
            "show-rooms" => json!({"kind": "rooms", "search": "here"}),
            "show-location-mode" => json!({"kind": "modes"}),
            "show-scenes" => json!({"kind": "scenes"}),
            _ => json!({"kind": "devices", "search": "here", "grid": true}),
        }
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = kit::text(screen, "kind").to_owned();
        if kind == "device" {
            return Ok(());
        }
        let home = Home::from(payload, kind != "devices")?;
        let items = match kind.as_str() {
            "lights" => {
                let path = format!("/locations/{}/rooms", home.location);
                let (rooms, devices) = tokio::join!(home.list(&path), home.list("/devices"));
                let names = rooms?.into_iter().map(|room| (kit::text(&room, "roomId").to_owned(), room["name"].clone()));
                screen["rooms"] = Value::Object(names.collect());
                with_status(&home, devices?.into_iter().filter(is_light).take(MOST_LIGHTS).collect()).await
            }
            "rooms" => {
                let path = format!("/locations/{}/rooms", home.location);
                let (rooms, devices) = tokio::join!(home.list(&path), home.list("/devices"));
                let devices = devices?;
                let inside = |room: &Value| -> Vec<Value> {
                    let own = devices.iter().filter(|device| device["roomId"].is_string() && device["roomId"] == room["roomId"]);
                    own.map(|device| json!(kit::show_or(&device["label"], "Unnamed Device"))).collect()
                };
                rooms?.into_iter().map(|room| json!({"devices": inside(&room), "room": room})).collect()
            }
            "modes" => {
                let path = format!("/locations/{}/modes", home.location);
                let (modes, current) = tokio::join!(home.list(&path), current_mode(&home));
                screen["current"] = current?;
                modes?
            }
            "scenes" => home.list(&format!("/scenes?locationId={}", home.location)).await?,
            _ => tiles(home.list("/devices").await?),
        };
        screen["items"] = Value::Array(items);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "device" {
            let device = &screen["device"];
            let name = kit::text(device, "label");
            let category = kit::text(device, "category");
            let names = kit::array(&device["categories"]).iter().map(kit::show).collect();
            let facts = vec![Fact::Label("Type", kit::text(device, "type").into()), Fact::Label("Name", kit::text(device, "name").into()), Fact::Tags("Categories", names)];
            let text = format!("# {}\n\n{}", ui::escape_markdown(name), kit::picture(&picture(category, "808080")));
            let copy = kit::copy(view, "Copy Name", name, "Name copied");
            return (name.into(), kit::detail(&text, facts, vec![copy]));
        }
        let (title, search, empty, message) = match kit::text(screen, "kind") {
            "lights" => ("Lights", "Search by device name or room", "No Lights Found", "SmartThings lists no light that belongs to a room."),
            "rooms" => ("Rooms", "Search by room name...", "No Rooms Found", "This location has no rooms."),
            "modes" => ("Location Mode", "Search modes", "No Location Modes", "This location has no modes."),
            "scenes" => ("Scenes", "Search Scenes...", "No Scenes Found", "This location has no scenes."),
            _ => ("All Devices", "Search Devices and Groups", "No Devices Found", "SmartThings lists no devices."),
        };
        let (mut rows, more) = match kit::text(screen, "kind") {
            "lights" => self.lights(screen, view),
            "rooms" => self.rooms(screen, view),
            "modes" => (self.modes(screen, view), false),
            "scenes" => (self.scenes(screen, view), false),
            _ => self.devices(screen, view),
        };
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            let message = if kit::text(screen, "query").is_empty() { message } else { "Nothing matches your search." };
            rows.push(kit::nothing(screen, empty, message, &[refresh]));
        }
        let props = if screen["search"] == "here" { kit::props(screen, search, more) } else { json!({"searchBarPlaceholder": search}) };
        let props = if matches!(kit::text(screen, "kind"), "lights" | "rooms") { kit::also(props, "isShowingDetail", true) } else { props };
        (title.into(), kit::collection(screen, rows, props))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "switch" => {
                let (id, to) = (kit::text(&data, "id"), kit::text(&data, "to"));
                let home = Home::from(payload, true)?;
                let body = json!({"commands": [{"component": "main", "capability": "switch", "command": to}]});
                let reply = home.command(web::Request::post(format!("{API}/devices/{}/commands", sdk::encode_component(id)), body)).await?;
                if !reply.ok() {
                    return Err(refused(reply.status));
                }
                if reply.json().is_ok_and(|answer| answer["results"][0]["status"] == "FAILED") {
                    return Err(Fault::titled("The Light Did Not Switch", "SmartThings reports that the command failed. The device may be offline."));
                }
                let light = screen["items"].as_array_mut().and_then(|items| items.iter_mut().find(|item| item["deviceId"] == id));
                if let Some(value) = light.and_then(|light| light.pointer_mut("/status/switch/switch/value")) {
                    *value = json!(to);
                }
                Ok(After::Said(format!("Switched {to}")))
            }
            "mode" => {
                let home = Home::from(payload, true)?;
                let mut request = web::Request::post(format!("{API}/locations/{}/modes/current", home.location), json!({"modeId": data}));
                request.method = reqwest::Method::PUT;
                let reply = home.command(request).await?;
                if !reply.ok() {
                    return Err(refused(reply.status));
                }
                // The change went through. When reading it back fails, trust what was asked for.
                screen["current"] = current_mode(&home).await.unwrap_or_else(|_| data.clone());
                if screen["current"] != data {
                    return Err(Fault::titled("Mode Not Changed Yet", "SmartThings accepted the change but still reports another mode. Refresh in a moment."));
                }
                Ok(After::Said("Location mode changed".into()))
            }
            "scene" => {
                let home = Home::from(payload, true)?;
                let url = format!("{API}/scenes/{}/execute", sdk::encode_component(kit::text(&data, "id")));
                let reply = home.command(web::Request::new(reqwest::Method::POST, url)).await?;
                if !reply.ok() {
                    return Err(refused(reply.status));
                }
                Ok(After::Said(format!("Scene executed: {}", kit::text(&data, "name"))))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&SmartThings, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(label: &str, categories: &[&str]) -> Value {
        let categories: Vec<Value> = categories.iter().map(|name| json!({"name": name})).collect();
        json!({"deviceId": label, "label": label, "roomId": "r", "components": [{"categories": categories}, {"categories": categories}]})
    }

    #[test]
    fn lights_are_recognised() {
        assert!(is_light(&device("Лампа 💡", &["Light"])));
        assert!(!is_light(&device("Plug", &["SmartPlug"])));
        for broken in [json!({}), json!({"components": 5}), Value::Null, json!({"deviceId": 1, "label": "x", "roomId": "r"})] {
            assert!(!is_light(&broken));
        }
        let state = |value: Value| is_on(&json!({"status": {"switch": {"switch": {"value": value}}}}));
        assert_eq!([state(json!("on")), state(json!("off")), state(json!("half")), state(Value::Null)], [Some(true), Some(false), None, None]);
    }

    #[test]
    fn devices_are_grouped_once_per_category() {
        let mut newest = device("New", &["Fan"]);
        newest["components"][0]["capabilities"] = json!([{"timestamp": "2026-12-24T00:00:00Z"}]);
        let found = tiles(vec![device("A", &["Light", "Switch"]), device("B", &["Switch"]), newest, device("C", &["Light"])]);
        let names: Vec<String> = found.iter().map(|tile| format!("{}/{}", kit::text(tile, "category"), kit::text(tile, "label"))).collect();
        assert_eq!(names, ["Fan/New", "Light/A", "Light/C", "Switch/A", "Switch/B"]);
    }

    #[test]
    fn dates_and_pictures() {
        assert_eq!((moment(&json!("1700000000000")), moment(&json!(0)), moment(&json!("x"))), (Some(1_700_000_000_000), None, None));
        assert!(picture("MotionSensor", "fff").contains("cbi/motionsensor.svg?color=%23fff"));
        assert!(picture("../x", "fff").contains("devices-other"));
    }
}
