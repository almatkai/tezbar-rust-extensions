//! Govee lights, over the network ("LAN Control") and through the Govee cloud.
mod cloud;
mod colors;
mod lan;
mod lights;
mod menu;
mod palette;
mod scenes;

pub use menu::Lights;

use crate::kit::{self, array, icon, line, tag, text, After, App, Fault, Row, View, Why};
use cloud::Cloud;
use colors::Rgb;
use lights::Order;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Names, order, hidden rows, scenarios, colour tags and choices of the user.
const STORE: &str = "lights";
const SECTIONS: [(&str, &str); 4] = [("devices", "devicesPosition"), ("scenarios", "scenariosPosition"), ("snapshots", "snapshotsPosition"), ("music", "musicPosition")];
const SENSITIVITIES: [(&str, &str); 4] = [("25", "Sensitivity 25%"), ("50", "Sensitivity 50%"), ("75", "Sensitivity 75%"), ("100", "Sensitivity 100%")];
/// The icons of scenarios that Tezbar can draw.
const ICONS: [(&str, &str); 14] = [
    ("circle-filled", "Circle Filled"), ("circle", "Circle"), ("light-bulb", "Light Bulb"), ("star", "Star"), ("heart", "Heart"), ("music", "Music"), ("play", "Play"),
    ("video", "Video"), ("camera", "Camera"), ("clock", "Clock"), ("calendar", "Calendar"), ("person", "Person"), ("globe", "Globe"), ("gear", "Gear"),
];
const SETTING: [&str; 3] = ["power", "brightness", "color"];
/// The app keeps the text of a field when the next form has a field of the same name, so these differ.
const OWN: [&str; 3] = ["ownPower", "ownBrightness", "ownColor"];

/// What a light is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub on: bool,
    pub brightness: u8,
    pub color: Rgb,
    pub kelvin: u32,
}

impl State {
    /// A light that shows white reports black and a temperature.
    fn shown(&self) -> Rgb {
        if self.color == 0 && self.kelvin > 0 { colors::white(self.kelvin) } else { self.color }
    }
}

/// A name nobody else uses, for requests and scenarios.
fn token() -> String {
    let mut bytes = [0; 12];
    // Without random numbers the time still tells two of them apart.
    if getrandom::fill(&mut bytes).is_err() {
        bytes[..8].copy_from_slice(&chrono::Utc::now().timestamp_micros().to_le_bytes());
    }
    bytes.iter().fold("tezbar-".to_owned(), |name, byte| name + &format!("{byte:02x}"))
}

/// The sections to show. Two with the same position keep their usual order.
fn sections(preferences: &Value) -> Vec<&'static str> {
    let mut shown: Vec<(u32, &str)> = vec![];
    for (place, (section, setting)) in SECTIONS.into_iter().enumerate() {
        let wanted = text(preferences, setting);
        if wanted != "hidden" {
            shown.push((wanted.parse().unwrap_or(place as u32 + 1), section));
        }
    }
    shown.sort_by_key(|(position, _)| *position);
    shown.into_iter().map(|(_, section)| section).collect()
}

fn heading(section: &str, hidden: bool) -> &'static str {
    match (section, hidden) {
        ("devices", false) => "Devices",
        ("devices", true) => "Hidden Devices",
        ("scenarios", false) => "Scenarios",
        ("scenarios", true) => "Hidden Scenarios",
        ("snapshots", false) => "Snapshots",
        ("snapshots", true) => "Hidden Snapshots",
        (_, false) => "Music Modes",
        (_, true) => "Hidden Music Modes",
    }
}

/// The name the user gave a light, or its own.
fn name(saved: &Value, light: &Value) -> String {
    let given = &saved["names"][lights::key(light)];
    given.as_str().unwrap_or(text(light, "name")).to_owned()
}

/// Snapshots or music modes of one light: `{"id", "name", "value", "light", "at"}`.
fn choices(screen: &Value, light: &Value, at: usize, section: &str) -> Vec<Value> {
    let owner = name(&screen["saved"], light);
    let middle = if section == "music" { ":music" } else { "" };
    array(&light[section]).iter().map(|choice| json!({"id": format!("{}{middle}:{}", text(light, "id"), choice[1]), "name": choice[0], "value": choice[1], "light": owner, "at": at})).collect()
}

/// The rows of a section in the order of the user. `at` is the place of the light or scenario.
fn rows(screen: &Value, section: &str) -> Vec<Value> {
    let saved = &screen["saved"];
    let known = array(&screen["lights"]).iter().enumerate();
    let mut rows: Vec<Value> = match section {
        "devices" => known.map(|(at, light)| json!({"id": light["id"], "name": name(saved, light), "at": at})).collect(),
        "scenarios" => array(&saved["scenarios"]).iter().enumerate().map(|(at, scenario)| json!({"id": scenario["id"], "name": scenario["title"], "at": at})).collect(),
        _ => known.flat_map(|(at, light)| choices(screen, light, at, section)).collect(),
    };
    let rank = |row: &Value| array(&saved["order"]).iter().position(|id| *id == text(row, "id").to_lowercase()).unwrap_or(usize::MAX);
    rows.sort_by_cached_key(rank);
    rows
}

fn is_hidden(screen: &Value, row: &Value) -> bool {
    array(&screen["saved"]["hidden"]).iter().any(|id| *id == text(row, "id").to_lowercase())
}

/// The names of the lights a scenario is for, and the brightness it sets.
fn summary(screen: &Value, row: &Value) -> String {
    let scenario = scenario_at(screen, row);
    let names: Vec<String> = array(&scenario["devices"]).iter().map(|device| device_name(screen, device).unwrap_or("Offline device".into())).collect();
    [names.join(", "), levels(scenario)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn scenario_at<'a>(screen: &'a Value, row: &Value) -> &'a Value {
    &screen["saved"]["scenarios"][row["at"].as_u64().unwrap_or(u64::MAX) as usize]
}

fn device_name(screen: &Value, device: &Value) -> Option<String> {
    let id = text(device, "id").to_lowercase();
    array(&screen["lights"]).iter().find(|light| lights::key(light) == id).map(|light| name(&screen["saved"], light))
}

fn levels(scenario: &Value) -> String {
    scenes::outcome(scenario, "brightness").iter().map(|level| format!("{level}%")).collect::<Vec<_>>().join(" / ")
}

fn circle(color: &str, tooltip: &str) -> Value {
    json!({"icon": icon("circle-filled", color), "tooltip": tooltip})
}

/// The colours for a snapshot, and whether the user chose them.
fn tags(saved: &Value, id: &str, name: &str) -> (Vec<String>, bool) {
    let chosen: Vec<String> = array(&saved["tags"][id.to_lowercase()]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    if chosen.is_empty() { (colors::guess(name).into_iter().map(colors::hex).collect(), false) } else { (chosen, true) }
}

fn sensitivity(saved: &Value) -> u64 {
    saved["sensitivity"].as_u64().filter(|level| (1..=100).contains(level)).unwrap_or(75)
}

struct Govee {
    cloud: Option<Cloud>,
    order: Vec<&'static str>,
    wait: Duration,
}

/// One row being drawn: where its actions go, and what every row gets.
struct Pen<'a> {
    view: &'a mut View,
    screen: &'a Value,
    tail: &'a [String],
}

impl Pen<'_> {
    fn act(&mut self, title: &str, verb: &str, data: Value, (modifiers, key): (&[&str], &str)) -> String {
        let id = self.view.action(title, verb, data);
        if !key.is_empty() {
            kit::key(self.view, modifiers, key);
        }
        id
    }

    /// Order and visibility, for rows of the main list.
    fn layout(&mut self, row: &Value) -> Vec<String> {
        if self.screen["kind"] != "main" {
            return vec![];
        }
        let id = &row["id"];
        vec![
            self.act("Move Up", "move", json!({"id": id, "up": true}), (&["cmd", "shift"], "arrowUp")),
            self.act("Move Down", "move", json!({"id": id, "up": false}), (&["cmd", "shift"], "arrowDown")),
            self.act(if is_hidden(self.screen, row) { "Unhide" } else { "Hide" }, "hide", id.clone(), (&["cmd", "shift"], "h")),
        ]
    }

    fn light(&mut self, row: &Value) -> Value {
        let light = &self.screen["lights"][row["at"].as_u64().unwrap_or(u64::MAX) as usize];
        let (id, shown, own) = (&light["id"], text(row, "name"), text(light, "name"));
        let (on, renamed) = (light["on"] == true, self.screen["saved"]["names"][lights::key(light)].is_string());
        let mut actions = vec![
            self.act(if on { "Toggle (Turn Off)" } else { "Toggle (Turn On)" }, "toggle", id.clone(), (&["cmd"], "t")),
            self.act("Turn On", "power", json!({"id": id, "on": true}), (&["cmd"], "return")),
            self.act("Turn Off", "power", json!({"id": id, "on": false}), (&["cmd", "shift"], "return")),
        ];
        let mut accessories = vec![];
        if renamed {
            accessories.push(json!({"icon": icon("person", "secondary-text"), "tooltip": format!("Renamed, original: {own}")}));
        }
        let open = |pen: &mut Self, title: &str, kind: &str, key: (&[&str], &str)| pen.act(title, "show", json!({"id": id, "kind": kind}), key);
        if light["levels"] == true {
            let kelvin = light["kelvin"].as_u64().unwrap_or_default();
            accessories.push(circle(text(light, "color"), &if kelvin > 0 { format!("White, {kelvin}K") } else { "Last solid color".into() }));
            accessories.push(tag(format!("{}%", light["brightness"]), "secondary-text"));
            actions.push(self.act("Increase Brightness", "level", json!({"id": id, "by": 10}), (&["cmd"], "=")));
            actions.push(self.act("Decrease Brightness", "level", json!({"id": id, "by": -10}), (&["cmd"], "-")));
            actions.push(open(self, "Set Brightness", "brightness", (&["cmd"], "b")));
            actions.push(open(self, "Set Color", "color", (&["cmd", "opt"], "c")));
            if light["white"].is_array() {
                actions.push(open(self, "Set White Temperature", "white", (&["cmd", "opt"], "w")));
            }
            if !array(&light["segments"]).is_empty() {
                actions.push(open(self, "Subsection Coloring", "paint", (&["cmd", "opt"], "g")));
            }
        }
        actions.extend(self.layout(row));
        actions.push(open(self, "Rename", "rename", (&["cmd"], "e")));
        if renamed {
            actions.push(self.act("Reset Name", "clear-name", id.clone(), (&["cmd", "shift"], "e")));
        }
        if !array(&light["snapshots"]).is_empty() {
            actions.push(open(self, "Snapshots", "snapshots", (&["cmd", "shift"], "s")));
        }
        if !array(&light["music"]).is_empty() {
            actions.push(open(self, "Music Mode", "music", (&["cmd", "shift"], "m")));
        }
        actions.push(self.act("Create Scenario", "scenario", Value::Null, (&["cmd"], "n")));
        actions.push(self.act("Save Current as Scenario", "scenario", json!({"light": id}), (&["cmd", "shift"], "n")));
        actions.extend_from_slice(self.tail);
        let glyph = if light["group"] == true { icon("layers", "secondary-text") } else { icon("light-bulb", if on { "yellow" } else { "secondary-text" }) };
        Row { id: text(light, "id"), title: shown, subtitle: &format!("{} - {}", text(light, "model"), light["ip"].as_str().unwrap_or("Cloud")), icon: glyph, accessories, keywords: vec![own.to_owned()], actions }.build()
    }

    fn scenario(&mut self, row: &Value) -> Value {
        let scenario = scenario_at(self.screen, row);
        let id = &scenario["id"];
        let mut actions = vec![self.act("Execute", "run", id.clone(), (&[], ""))];
        actions.extend(self.layout(row));
        actions.push(self.act("Edit", "scenario", json!({"edit": id}), (&["cmd"], "e")));
        actions.push(self.act("Duplicate", "duplicate", id.clone(), (&["cmd"], "d")));
        actions.push(kit::danger(self.view, "Delete", "delete", id.clone()));
        kit::key(self.view, &["ctrl"], "x");
        actions.push(self.act("Create New Scenario", "scenario", Value::Null, (&["cmd"], "n")));
        actions.push(self.act("Show Debug Info", "debug", id.clone(), (&["cmd"], "i")));
        actions.extend_from_slice(self.tail);
        let names: Vec<Option<String>> = array(&scenario["devices"]).iter().map(|device| device_name(self.screen, device)).collect();
        let mut accessories: Vec<Value> = scenes::outcome(scenario, "color").iter().filter_map(Value::as_str).map(|color| circle(color, "Color this scenario sets")).collect();
        accessories.push(tag(levels(scenario), "secondary-text"));
        accessories.extend(names.iter().take(12).map(|name| match name {
            Some(name) => tag(name, "blue"),
            None => tag("Offline device", "red"),
        }));
        let glyph = text(scenario, "icon");
        let glyph = icon(if ICONS.iter().any(|(known, _)| *known == glyph) { glyph } else { "circle-filled" }, "primary-text");
        Row { id: text(scenario, "id"), title: text(row, "name"), icon: glyph, accessories, keywords: names.into_iter().flatten().collect(), actions, ..Row::default() }.build()
    }

    fn snapshot(&mut self, row: &Value, light: &Value) -> Value {
        let (id, owner) = (text(row, "id"), text(row, "light"));
        let (found, chosen) = tags(&self.screen["saved"], id, text(row, "name"));
        let mut actions = vec![
            self.act("Apply Snapshot", "snapshot", json!({"id": light["id"], "value": row["value"], "name": row["name"]}), (&[], "")),
            self.act("Set Custom Color Tag", "tags", json!({"id": id, "name": row["name"]}), (&["cmd", "opt"], "c")),
        ];
        if chosen {
            actions.push(self.act("Reset Custom Color Tag", "reset-tags", json!(id), (&["ctrl"], "x")));
        }
        actions.extend(self.layout(row));
        actions.extend_from_slice(self.tail);
        let mut accessories: Vec<Value> = found.iter().map(|color| circle(color, if chosen { "Custom color tag" } else { "Color guessed from the snapshot name" })).collect();
        accessories.push(tag(owner, "blue"));
        Row { id, title: text(row, "name"), icon: icon("camera", "secondary-text"), accessories, keywords: vec![owner.to_owned()], actions, ..Row::default() }.build()
    }

    fn music(&mut self, row: &Value, light: &Value) -> Value {
        let (owner, level) = (text(row, "light"), sensitivity(&self.screen["saved"]));
        let mut actions = vec![self.act("Start Music Mode", "music", json!({"id": light["id"], "value": row["value"], "name": row["name"]}), (&[], ""))];
        for other in [25, 50, 75, 100].into_iter().filter(|other| *other != level) {
            actions.push(self.act(&format!("Set Mic Sensitivity to {other}% (Now {level}%)"), "sensitivity", json!(other), (&[], "")));
        }
        actions.extend(self.layout(row));
        actions.extend_from_slice(self.tail);
        Row { id: text(row, "id"), title: text(row, "name"), icon: icon("music", "secondary-text"), accessories: vec![tag(owner, "blue")], keywords: vec![owner.to_owned(), "music".into()], actions, ..Row::default() }.build()
    }

    fn row(&mut self, section: &str, row: &Value) -> Value {
        let light = &self.screen["lights"][row["at"].as_u64().unwrap_or(u64::MAX) as usize];
        match section {
            "devices" => self.light(row),
            "scenarios" => self.scenario(row),
            "snapshots" => self.snapshot(row, light),
            _ => self.music(row, light),
        }
    }
}

fn draw_main(order: &[&str], screen: &Value, view: &mut View) -> Value {
    let showing = screen["hidden"] == true;
    let again = view.action("Refresh", "again", Value::Null);
    kit::key(view, &["cmd"], "r");
    let hidden = view.action(if showing { "Hide Hidden Items" } else { "Show Hidden Items" }, "hidden", Value::Null);
    kit::key(view, &["cmd", "shift"], ".");
    let settings = view.action("Open Extension Settings", "settings", Value::Null);
    let tail = [again.clone(), hidden, settings.clone()];
    let mut parts: Vec<Value> = array(&screen["notes"]).iter().enumerate().map(|(place, note)| Row { id: &format!("note-{place}"), title: note.as_str().unwrap_or_default(), icon: icon("clock", "blue"), actions: vec![again.clone()], ..Row::default() }.build()).collect();
    let trouble = &screen["trouble"];
    let mut pen = Pen { view, screen, tail: &tail };
    let mut lists = vec![];
    for hidden in [false, true].into_iter().filter(|hidden| !hidden || showing) {
        for section in order {
            let found: Vec<Value> = rows(screen, section).into_iter().filter(|row| is_hidden(screen, row) == hidden).collect();
            if !found.is_empty() {
                lists.push(ui::section(heading(section, hidden), found.iter().map(|row| pen.row(section, row)).collect()));
            }
        }
    }
    if lists.is_empty() {
        let (title, why) = match trouble["message"].as_str() {
            Some(message) => ("Couldn't Reach Your Govee Lights", message),
            None if array(&screen["lights"]).is_empty() => ("No Lights Found", "Turn on LAN Control for your lights in the Govee Home app and connect this computer to the same network, or enter a Govee API key in the extension settings."),
            None => ("Nothing to Show", "Everything is hidden."),
        };
        lists.push(ui::empty("List.EmptyView", title, why, &tail));
    } else if trouble.is_object() {
        parts.push(Row { id: "trouble", title: text(trouble, "title"), subtitle: text(trouble, "message"), icon: icon("warning", "orange"), actions: vec![again, settings], ..Row::default() }.build());
    }
    parts.extend(lists);
    kit::list(parts, json!({"searchBarPlaceholder": "Search for Govee lights", "actionIds": tail}))
}

fn draw_choices(screen: &Value, view: &mut View, section: &str) -> Value {
    let light = &screen["light"];
    let mut pen = Pen { view, screen, tail: &[] };
    let found = choices(screen, light, 0, section).iter().map(|row| if section == "music" { pen.music(row, light) } else { pen.snapshot(row, light) }).collect();
    let mut props = json!({"searchBarPlaceholder": if section == "music" { "Search music modes" } else { "Search snapshots" }});
    if section == "music" {
        props["searchBarAccessory"] = view.dropdown("Mic Sensitivity", &sensitivity(&screen["saved"]).to_string(), "sensitivity", SENSITIVITIES.into_iter());
    }
    kit::list(found, props)
}

fn power_field(id: &str, screen: &Value, info: &str) -> Value {
    kit::field("Dropdown", id, "Power", screen, json!("ignore"), json!({"options": [["ignore", "-"], ["on", "Turn On"], ["off", "Turn Off"]], "info": info}))
}

fn level_field(id: &str, screen: &Value) -> Value {
    kit::field("TextField", id, "Brightness", screen, json!(""), json!({"placeholder": "0-100, leave empty to ignore"}))
}

fn color_field(id: &str, screen: &Value) -> Value {
    kit::field("TextField", id, "Color", screen, json!(""), json!({"placeholder": "RGB color (#RRGGBB) or leave empty to ignore"}))
}

/// Every action of a form is a "submit": only those bring along what was typed.
fn draw_scenario(screen: &Value, view: &mut View) -> Value {
    let options: Vec<Value> = array(&screen["choices"]).to_vec();
    let mut actions = vec![view.submit("Save", "save-scenario", Value::Null), view.submit("Choose Color", "pick", "color")];
    kit::key(view, &["cmd", "opt"], "c");
    actions.push(view.submit("Select All Devices", "everyone", Value::Null));
    for option in &options {
        let own = if screen["own"][option[0].as_str().unwrap_or_default()].is_object() { "Change Own Setting" } else { "Own Setting" };
        actions.push(view.submit(&format!("{own}: {}", option[1].as_str().unwrap_or_default()), "own", option.clone()));
    }
    let devices = &screen["values"]["devices"];
    kit::form(
        vec![
            kit::field("TextField", "title", "Name", screen, json!(""), json!({"placeholder": "Enter a name for the scenario"})),
            kit::field("Dropdown", "icon", "Icon", screen, json!("circle-filled"), json!({"options": ICONS})),
            kit::describe("", "Settings for all devices"),
            power_field("power", screen, "Switches all devices on or off, or leaves them as they are"),
            level_field("brightness", screen),
            color_field("color", screen),
            kit::field("Checkbox", "fade", "", screen, json!(false), json!({"label": "Quick fade to the color (LAN lights)", "info": "Fades over half a second instead of jumping. Cloud lights jump to the color anyway."})),
            // `value` and not only a default, so that Select All Devices reaches a field that is already shown.
            kit::field("TagPicker", "devices", "Devices", screen, json!([]), json!({"options": options, "value": devices, "placeholder": "Select devices"})),
        ],
        actions,
    )
}

fn draw_own(screen: &Value, view: &mut View) -> Value {
    let actions = vec![view.submit("Save", "save-own", Value::Null), view.submit("Choose Color", "pick", OWN[2])];
    kit::key(view, &["cmd", "opt"], "c");
    kit::form(vec![kit::describe("", "Specific setting for this device"), power_field(OWN[0], screen, "Switches this device on or off, or leaves it as it is"), level_field(OWN[1], screen), color_field(OWN[2], screen)], actions)
}

fn draw_rename(screen: &Value, view: &mut View) -> Value {
    let light = &screen["light"];
    let actions = vec![view.submit("Save", "rename", Value::Null), view.action("Clear", "clear-name", light["id"].clone())];
    let current = screen["saved"]["names"][lights::key(light)].as_str().unwrap_or_default();
    kit::form(
        vec![
            kit::describe("Device ID", text(light, "id")),
            kit::describe("Device Name", text(light, "name")),
            kit::field("TextField", "name", "New Name", screen, json!(current), json!({"placeholder": "Enter a new name"})),
        ],
        actions,
    )
}

impl Govee {
    fn cloud(&self) -> Option<&Cloud> {
        self.cloud.as_ref()
    }

    /// The light an action names, from the list or from the screen that is about one light.
    fn light(screen: &Value, id: &Value) -> Result<Value, Fault> {
        let wanted = id.as_str().unwrap_or_default().to_lowercase();
        array(&screen["lights"]).iter().chain([&screen["light"]]).find(|light| !light.is_null() && lights::key(light) == wanted).cloned().ok_or_else(|| Fault::titled("Light Not Found", "It cannot be reached at the moment. Refresh the list."))
    }

    fn stored<'a>(screen: &'a Value, id: &Value) -> Result<&'a Value, Fault> {
        array(&screen["saved"]["scenarios"]).iter().find(|scenario| scenario["id"] == *id).ok_or_else(|| "This scenario no longer exists.".into())
    }

    /// Changes what is saved and shows it.
    async fn save(ctx: &ExtensionContext, screen: &mut Value, work: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), Fault> {
        menu::save(ctx, work).await?;
        screen["saved"] = sdk::read_store(ctx, STORE).await?;
        Ok(())
    }

    async fn order(&self, ctx: &ExtensionContext, screen: &mut Value, id: &Value, order: Order) -> Result<String, Fault> {
        let light = Self::light(screen, id)?;
        lights::send(ctx, self.cloud(), &light, order).await?;
        lights::show(&mut screen["lights"]);
        crate::tray::wake();
        Ok(name(&screen["saved"], &light))
    }

    /// The form for a scenario: an existing one, or a new one that may copy the state of a light.
    fn scenario_form(screen: &Value, data: &Value) -> Result<Value, Fault> {
        let mut options: Vec<Value> = array(&screen["lights"]).iter().map(|light| json!([lights::key(light), name(&screen["saved"], light)])).collect();
        let mut own = json!({});
        let mut values = json!({"title": "", "icon": "circle-filled", "fade": false, "devices": []});
        let mut setting = Value::Null;
        if data["edit"].is_string() {
            let scenario = Self::stored(screen, &data["edit"])?;
            for part in ["title", "icon", "fade"] {
                values[part] = scenario[part].clone();
            }
            setting = scenario["all"].clone();
            for device in array(&scenario["devices"]) {
                let id = text(device, "id");
                own[id] = device["own"].clone();
                if !options.iter().any(|option| option[0] == id) {
                    options.push(json!([id, "Offline device"]));
                }
            }
            values["devices"] = array(&scenario["devices"]).iter().map(|device| device["id"].clone()).collect();
        } else if data["light"].is_string() {
            let light = Self::light(screen, &data["light"])?;
            // The colour of a light that is off would switch it on.
            let copies = light["on"] == true && light["levels"] == true;
            setting = json!({"power": light["on"], "brightness": if copies { light["brightness"].clone() } else { Value::Null }, "color": if copies { light["color"].clone() } else { Value::Null }});
            values["devices"] = json!([lights::key(&light)]);
        }
        if let (Some(values), Value::Object(setting)) = (values.as_object_mut(), scenes::fields(&setting, SETTING)) {
            values.extend(setting);
        }
        Ok(json!({"kind": "scenario", "id": data["edit"], "values": values, "own": own, "choices": options}))
    }

    /// Orders and changes of the main list and of the lists of one light.
    async fn act_on_rows(&self, ctx: &ExtensionContext, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let said = |title: String| Ok(After::Said(title, String::new()));
        match verb {
            "again" => {
                screen["fresh"] = json!(true);
                Ok(After::Reload)
            }
            "hidden" => {
                screen["hidden"] = json!(screen["hidden"] != true);
                Ok(After::Redraw)
            }
            "toggle" => {
                let light = Self::light(screen, &data)?;
                let on = lights::toggle(ctx, self.cloud(), &light).await?;
                lights::show(&mut screen["lights"]);
                crate::tray::wake();
                said(format!("{} is {}", name(&screen["saved"], &light), if on { "on" } else { "off" }))
            }
            "power" => {
                let on = data["on"] == true;
                let light = self.order(ctx, screen, &data["id"], Order::Power(on)).await?;
                said(format!("{light} is {}", if on { "on" } else { "off" }))
            }
            "level" => {
                let now = i64::from(lights::state(&Self::light(screen, &data["id"])?).brightness);
                let level = (now + data["by"].as_i64().unwrap_or_default()).clamp(1, 100) as u8;
                let light = self.order(ctx, screen, &data["id"], Order::Brightness(level)).await?;
                said(format!("{light}: {level}%"))
            }
            "show" => {
                let light = Self::light(screen, &data["id"])?;
                let grid = !matches!(text(&data, "kind"), "rename" | "snapshots" | "music");
                Ok(After::Push(json!({"kind": data["kind"], "light": light, "server": grid, "live": data["kind"] == "paint"})))
            }
            "snapshot" => {
                self.order(ctx, screen, &data["id"], Order::Snapshot(data["value"].clone())).await?;
                said(format!("{} applied", line(&data, "name")))
            }
            "music" => {
                let level = sensitivity(&screen["saved"]);
                self.order(ctx, screen, &data["id"], Order::Music(data["value"].clone(), level)).await?;
                said(format!("Music mode: {}", line(&data, "name")))
            }
            "tags" => {
                let ticked = tags(&screen["saved"], text(&data, "id"), text(&data, "name")).0;
                Ok(After::Push(json!({"kind": "tags", "id": data["id"], "name": data["name"], "ticked": ticked, "server": true})))
            }
            "reset-tags" => {
                let id = data.as_str().unwrap_or_default().to_lowercase();
                Self::save(ctx, screen, move |saved| {
                    saved["tags"].as_object_mut().map(|tags| tags.remove(&id));
                })
                .await?;
                Ok(After::Redraw)
            }
            "move" => {
                let id = text(&data, "id").to_lowercase();
                let hidden = array(&screen["saved"]["hidden"]).iter().any(|other| *other == id);
                let section = |section: &&str| rows(screen, section).into_iter().filter(|row| is_hidden(screen, row) == hidden).map(|row| text(&row, "id").to_lowercase()).collect::<Vec<_>>();
                let Some(mut ids) = self.order.iter().map(section).find(|ids| ids.contains(&id)) else { return Ok(After::Redraw) };
                let from = ids.iter().position(|other| *other == id).unwrap_or_default();
                let to = if data["up"] == true { from.checked_sub(1) } else { Some(from + 1).filter(|to| *to < ids.len()) };
                let Some(to) = to else { return Ok(After::Redraw) };
                ids.swap(from, to);
                Self::save(ctx, screen, move |saved| {
                    let rest: Vec<Value> = array(&saved["order"]).iter().filter(|other| !ids.iter().any(|id| *other == id)).cloned().collect();
                    saved["order"] = ids.into_iter().map(Value::from).chain(rest).collect();
                })
                .await?;
                Ok(After::Redraw)
            }
            "hide" => {
                let id = json!(data.as_str().unwrap_or_default().to_lowercase());
                Self::save(ctx, screen, move |saved| {
                    let mut hidden = array(&saved["hidden"]).to_vec();
                    match hidden.iter().position(|other| *other == id) {
                        Some(place) => drop(hidden.remove(place)),
                        None => hidden.push(id),
                    }
                    saved["hidden"] = json!(hidden);
                })
                .await?;
                Ok(After::Redraw)
            }
            "run" => {
                let scenario = Self::stored(screen, &data)?.clone();
                let done = scenes::run(ctx, self.cloud(), &scenario, array(&screen["lights"])).await;
                lights::show(&mut screen["lights"]);
                crate::tray::wake();
                done?;
                said(format!("{} done", line(&scenario, "title")))
            }
            "scenario" => Ok(After::Push(Self::scenario_form(screen, &data)?)),
            "duplicate" => {
                let mut copy = Self::stored(screen, &data)?.clone();
                copy["title"] = json!(format!("{} (Copy)", text(&copy, "title")));
                copy["id"] = json!(token());
                Self::save(ctx, screen, move |saved| {
                    let mut all = array(&saved["scenarios"]).to_vec();
                    all.push(copy);
                    saved["scenarios"] = json!(all);
                })
                .await?;
                said("Scenario duplicated".into())
            }
            "delete" => {
                let title = line(Self::stored(screen, &data)?, "title");
                if !kit::confirm(ctx, "Delete this scenario?", &format!("{title}\n\nThis cannot be undone."), "Delete").await? {
                    return Ok(After::Stay);
                }
                Self::save(ctx, screen, move |saved| {
                    if let Some(all) = saved["scenarios"].as_array_mut() {
                        all.retain(|scenario| scenario["id"] != data);
                    }
                })
                .await?;
                said(format!("{title} deleted"))
            }
            "debug" => Ok(After::Push(json!({"kind": "debug", "scenario": Self::stored(screen, &data)?}))),
            _ => Ok(After::Redraw),
        }
    }

    /// Forms and grids.
    async fn act_on_pages(&self, ctx: &ExtensionContext, verb: &str, data: Value, form: &Value, screen: &mut Value) -> Result<After, Fault> {
        let light = screen["light"].clone();
        let done = |title: String| Ok(After::Done(title, String::new()));
        match verb {
            "sensitivity" => {
                let level = data.as_u64().or_else(|| text(form, "value").parse().ok()).filter(|level| (1..=100).contains(level)).unwrap_or(75);
                Self::save(ctx, screen, move |saved| saved["sensitivity"] = json!(level)).await?;
                Ok(After::Redraw)
            }
            "amount" => {
                let amount = text(form, "value").parse::<u32>().ok().filter(|amount| palette::AMOUNTS.iter().any(|(known, _)| *known == amount.to_string())).unwrap_or(16);
                Self::save(ctx, screen, move |saved| saved["palette"] = json!(amount)).await?;
                Ok(After::Redraw)
            }
            "brightness" => {
                let level = data.as_u64().unwrap_or(100).min(100) as u8;
                let light = self.order(ctx, screen, &light["id"], Order::Brightness(level)).await?;
                done(format!("{light}: {}%", level.max(1)))
            }
            "color" | "white" => {
                let (order, what) = if verb == "color" {
                    let color = colors::parse(text(&data, "color")).ok_or("That is no color.")?;
                    if let Some(field) = screen["give"].as_str() {
                        return Ok(After::Give(json!({"values": {field: colors::hex(color)}, "errors": null})));
                    }
                    (Order::Color(color), colors::hex(color))
                } else {
                    let kelvin = data["kelvin"].as_u64().and_then(|kelvin| u32::try_from(kelvin).ok()).ok_or("That is no temperature.")?;
                    (Order::White(kelvin), format!("{kelvin}K"))
                };
                let light = self.order(ctx, screen, &light["id"], order).await?;
                let said = format!("{light}: {what}");
                if data["stay"] == true { Ok(After::Said(said, String::new())) } else { done(said) }
            }
            "tick" => {
                let most = palette::most(screen);
                let mut ticked = array(&screen["ticked"]).to_vec();
                match ticked.iter().position(|other| *other == data) {
                    Some(place) => drop(ticked.remove(place)),
                    None if ticked.len() >= most => return Err(Fault::titled("Enough Colors", format!("Up to {most} colors can be used here."))),
                    None => ticked.push(data),
                }
                screen["ticked"] = json!(ticked);
                Ok(After::Redraw)
            }
            "save-tags" => {
                let (id, ticked) = (text(screen, "id").to_lowercase(), screen["ticked"].clone());
                Self::save(ctx, screen, move |saved| saved["tags"][id] = ticked).await?;
                done("Color tag saved".into())
            }
            "paint" => {
                let ticked: Vec<Rgb> = array(&screen["ticked"]).iter().filter_map(|color| colors::parse(color.as_str()?)).collect();
                if ticked.is_empty() {
                    return Err(Fault::titled("No Colors", "Tick at least one color first."));
                }
                let blend = data == true;
                let sending = lights::color_segments(ctx, self.cloud(), &light, &name(&screen["saved"], &light), (&ticked, blend)).await?;
                screen["note"] = lights::progress(&light);
                if sending {
                    return Ok(After::Redraw);
                }
                Ok(After::Said(if blend { "Gradient applied" } else { "Split applied" }.into(), String::new()))
            }
            "rename" | "clear-name" => {
                let light = if light.is_null() { Self::light(screen, &data)? } else { light };
                let given = if verb == "rename" { ui::clean_line(text(form, "name"), 200) } else { String::new() };
                let id = lights::key(&light);
                Self::save(ctx, screen, move |saved| {
                    if given.is_empty() {
                        saved["names"].as_object_mut().map(|names| names.remove(&id));
                    } else {
                        saved["names"][id] = json!(given);
                    }
                })
                .await?;
                if screen["kind"] == "main" { Ok(After::Redraw) } else { done(if verb == "rename" { "Name saved" } else { "Name reset" }.into()) }
            }
            "pick" => {
                screen["values"] = form.clone();
                Ok(After::Push(json!({"kind": "color", "give": data, "server": true})))
            }
            "everyone" => {
                screen["values"] = form.clone();
                screen["values"]["devices"] = array(&screen["choices"]).iter().map(|choice| choice[0].clone()).collect();
                Ok(After::Redraw)
            }
            "own" => {
                screen["values"] = form.clone();
                let own = &screen["own"][data[0].as_str().unwrap_or_default()];
                Ok(After::Push(json!({"kind": "own", "id": data[0], "name": data[1], "values": scenes::fields(own, OWN)})))
            }
            "save-own" => match scenes::setting(form, OWN) {
                Ok(own) => Ok(After::Give(json!({"own": {text(screen, "id"): own}}))),
                Err(errors) => Err(kit::invalid(screen, &json!({"formValues": form}), &errors)),
            },
            "save-scenario" => {
                let mut scenario = match scenes::scenario(form, &screen["own"]) {
                    Ok(scenario) => scenario,
                    Err(errors) => return Err(kit::invalid(screen, &json!({"formValues": form}), &errors)),
                };
                scenario["id"] = if screen["id"].is_string() { screen["id"].clone() } else { json!(token()) };
                let title = line(&scenario, "title");
                Self::save(ctx, screen, move |saved| {
                    let mut all = array(&saved["scenarios"]).to_vec();
                    match all.iter_mut().find(|other| other["id"] == scenario["id"]) {
                        Some(old) => *old = scenario,
                        None => all.push(scenario),
                    }
                    saved["scenarios"] = json!(all);
                })
                .await?;
                Ok(After::Done("Scenario saved".into(), title))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl App for Govee {
    fn home(&self, _payload: &Value) -> Value {
        // Loaded again and again: that asks only lights on the network, and shows running jobs.
        json!({"kind": "main", "live": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, why: Why) -> Result<(), Fault> {
        if matches!(why, Why::Search | Why::More) {
            return Ok(());
        }
        screen["saved"] = sdk::read_store(ctx, STORE).await?;
        if screen["kind"] == "paint" {
            screen["note"] = lights::progress(&screen["light"]);
        }
        if screen["kind"] != "main" {
            return Ok(());
        }
        // Lights may answer late, so the first rounds after opening still look for new ones.
        let rounds = screen["rounds"].as_u64().unwrap_or_default();
        if screen["fresh"].take() == true || !screen["lights"].is_array() {
            let (found, trouble) = lights::discover(self.cloud(), self.wait).await;
            screen["lights"] = json!(found);
            screen["trouble"] = trouble.map(|fault| json!({"title": fault.title, "message": fault.message})).unwrap_or_default();
            screen["rounds"] = json!(0);
        } else {
            let mut found = array(&screen["lights"]).to_vec();
            lights::update(&mut found, rounds < 3).await;
            screen["lights"] = json!(found);
            screen["rounds"] = json!((rounds + 1).min(3));
        }
        lights::show(&mut screen["lights"]);
        screen["notes"] = json!(lights::running());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let owner = name(&screen["saved"], &screen["light"]);
        match text(screen, "kind") {
            "brightness" => ("Set Brightness".into(), palette::brightness(screen, view)),
            "color" => ("Set Color".into(), palette::color(screen, view)),
            "white" => ("Set White Temperature".into(), palette::white(screen, view)),
            "paint" => (format!("{owner} — Subsection Coloring"), palette::ticks(screen, view)),
            "tags" => (format!("{} — Color Tag", line(screen, "name")), palette::ticks(screen, view)),
            "rename" => ("Rename".into(), draw_rename(screen, view)),
            "snapshots" => (format!("{owner} — Snapshots"), draw_choices(screen, view, "snapshots")),
            "music" => (format!("{owner} — Music Mode"), draw_choices(screen, view, "music")),
            "scenario" => (if screen["id"].is_string() { "Edit Scenario" } else { "New Scenario" }.into(), draw_scenario(screen, view)),
            "own" => (format!("Edit Device Scenario - {}", line(screen, "name")), draw_own(screen, view)),
            "debug" => {
                let scenario = &screen["scenario"];
                let data = serde_json::to_string_pretty(scenario).unwrap_or_default().replace("```", "'''");
                let copy = kit::copy(view, "Copy Data", &data, "Copied");
                ("Scenario Debug".into(), kit::detail(&format!("## Scenario Debug\n\n### Title\n{}\n\n### Data\n```json\n{data}\n```", ui::escape_markdown(text(scenario, "title"))), vec![], vec![copy]))
            }
            _ => ("Control Govee Lights".into(), draw_main(&self.order, screen, view)),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sensitivity" | "amount" | "brightness" | "color" | "white" | "tick" | "save-tags" | "paint" | "rename" | "clear-name" | "pick" | "everyone" | "own" | "save-own" | "save-scenario" => {
                let form = Some(&payload["formValues"]).filter(|form| form.is_object()).cloned().unwrap_or_else(|| json!({}));
                self.act_on_pages(ctx, verb, data, &form, screen).await
            }
            _ => self.act_on_rows(ctx, verb, data, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let key = text(preferences, "goveeApiKey").trim();
    let wait = text(preferences, "deviceDiscoveryTimeout").trim().parse().unwrap_or(5000).clamp(1000, 30_000);
    let govee = Govee { cloud: Cloud::new(key), order: sections(preferences), wait: Duration::from_millis(wait) };
    if command == "govee-menu-bar" {
        return if op == "extension:run-command" { menu::show(ctx, key, &govee.order, govee.wait).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&govee, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_follow_the_settings() {
        assert_eq!(sections(&json!({})), ["devices", "scenarios", "snapshots", "music"]);
        assert_eq!(sections(&json!({"devicesPosition": "2", "scenariosPosition": "1", "snapshotsPosition": "hidden", "musicPosition": "1"})), ["scenarios", "music", "devices"]);
    }

    #[test]
    fn rows_keep_the_order_of_the_user() {
        let screen = json!({
            "lights": [{"id": "AA", "name": "One", "snapshots": [["Red", 5]]}, {"id": "BB", "name": "Two", "music": [["Calm", 1]]}, {"id": "CC", "name": "Three"}],
            "saved": {"order": ["cc", "bb"], "hidden": ["aa:5"], "names": {"bb": "Desk"}, "scenarios": [{"id": "s", "title": "Movie", "all": {"brightness": 5}, "devices": [{"id": "bb"}, {"id": "zz"}]}]},
        });
        let names = |section| rows(&screen, section).iter().map(|row| text(row, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names("devices"), ["Three", "Desk", "One"]);
        let snapshots = rows(&screen, "snapshots");
        assert_eq!((&snapshots[0]["id"], is_hidden(&screen, &snapshots[0])), (&json!("AA:5"), true));
        assert_eq!(rows(&screen, "music")[0], json!({"id": "BB:music:1", "name": "Calm", "value": 1, "light": "Desk", "at": 1}));
        assert_eq!(summary(&screen, &rows(&screen, "scenarios")[0]), "Desk, Offline device · 5%");
    }

    #[test]
    fn a_new_scenario_copies_a_light_that_is_on() {
        let screen = |on: bool| json!({"saved": {}, "lights": [{"id": "AA", "name": "One", "on": on, "levels": true, "brightness": 40, "color": "#FF0000"}]});
        let form = |on: bool| Govee::scenario_form(&screen(on), &json!({"light": "AA"})).unwrap()["values"].clone();
        assert_eq!((&form(true)["power"], &form(true)["brightness"], &form(true)["color"], &form(true)["devices"]), (&json!("on"), &json!("40"), &json!("#FF0000"), &json!(["aa"])));
        assert_eq!((&form(false)["power"], &form(false)["brightness"], &form(false)["color"]), (&json!("off"), &json!(""), &json!("")));
        assert!(Govee::scenario_form(&screen(true), &json!({"edit": "gone"})).is_err());
    }

    #[test]
    fn tags_are_guessed_until_chosen() {
        let saved = json!({"tags": {"aa:1": ["#123456"]}});
        assert_eq!(tags(&saved, "AA:1", "Red"), (vec!["#123456".to_owned()], true));
        assert_eq!(tags(&saved, "AA:2", "Red").1, false);
        assert_eq!(tags(&saved, "AA:2", "Red").0.len(), 1);
    }
}
