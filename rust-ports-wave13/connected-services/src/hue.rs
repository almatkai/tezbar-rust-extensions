//! Philips Hue: lights, rooms, zones and scenes through the bridge on the local network.
mod bridge;
mod color;

use crate::{
    secrets,
    shared::{self, confirm, dot, finish, first, list, message, notify, open_settings, preference},
};
use bridge::{Bridge, Fail, Found};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "bridge";
const TITLE: &str = "Philips Hue";
/// The bridge accepts a new link for 30 seconds after the press. Ask for up to 150 seconds.
const PAIR_TURNS: u64 = 75;
const PAIR_EVERY_MS: u64 = 2000;
const GREY: &str = "#808080";

/// The bridge to use: settings first, then what was linked.
#[derive(Default)]
struct Config {
    ip: String,
    id: String,
    key: String,
    fixed_ip: bool,
    fixed_key: bool,
}

impl Config {
    async fn read(ctx: &ExtensionContext, payload: &Value) -> Result<Self, String> {
        let saved = secrets::load(ctx, STORE).await?;
        let mut config = Self {
            ip: bridge::address(ui::text(&saved, "ip")).unwrap_or_default(),
            id: ui::text(&saved, "id").to_owned(),
            key: ui::text(&saved, "key").to_owned(),
            ..Self::default()
        };
        let wanted = preference(payload, "bridgeIpAddress");
        if !wanted.is_empty() {
            config.ip = bridge::address(wanted).ok_or("The bridge IP address in the settings is not valid.")?;
            config.fixed_ip = true;
        }
        let key = preference(payload, "bridgeUsername");
        if !key.is_empty() {
            if !key.bytes().all(|b| b.is_ascii_graphic()) || key.len() > 200 {
                return Err("The bridge username in the settings is not valid.".into());
            }
            config.key = key.to_owned();
            config.fixed_key = true;
        }
        Ok(config)
    }

    /// Remembers what is not already fixed in the settings.
    async fn save(&self, ctx: &ExtensionContext) -> Result<(), String> {
        let (ip, id) = (self.ip.clone(), self.id.clone());
        let key = if self.fixed_key { None } else { Some(self.key.clone()) };
        secrets::update(ctx, STORE, move |saved| {
            saved["ip"] = json!(ip);
            saved["id"] = json!(id);
            if let Some(key) = key {
                saved["key"] = json!(key);
            }
            Ok(())
        })
        .await
    }
}

fn level_of(value: &Value) -> Option<f64> {
    value["dimming"]["brightness"].as_f64()
}

fn slim_light(light: &Value, links: &[Value]) -> Option<Value> {
    let temperature = &light["color_temperature"];
    let range = &temperature["mirek_schema"];
    let xy = &light["color"]["xy"];
    let offline = links.iter().any(|link| {
        link["owner"]["rid"] == light["owner"]["rid"] && link["status"].is_string() && link["status"] != "connected"
    });
    Some(json!({
        "id": light["id"].as_str()?,
        "device": light["owner"]["rid"],
        "name": ui::clean_line(first(&[ui::text(&light["metadata"], "name")], "Unnamed light"), 120),
        "on": light["on"]["on"] == true,
        "level": level_of(light),
        "white": temperature.is_object(),
        "mirek": temperature["mirek"].as_f64(),
        "least": range["mirek_minimum"].as_f64().unwrap_or(color::COOLEST),
        "most": range["mirek_maximum"].as_f64().unwrap_or(color::WARMEST),
        "colour": light["color"].is_object(),
        "xy": xy["x"].as_f64().zip(xy["y"].as_f64()).map(|(x, y)| json!([x, y])),
        "reachable": !offline,
    }))
}

fn slim_group(group: &Value, kind: &str, lights: &[Value]) -> Option<Value> {
    let children = list(&group["children"]);
    let inside: Vec<&Value> = lights
        .iter()
        .filter(|light| children.iter().any(|c| c["rid"] == light["id"] || c["rid"] == light["device"]))
        .map(|light| &light["id"])
        .collect();
    let service = list(&group["services"]).iter().find(|s| s["rtype"] == "grouped_light")?;
    Some(json!({
        "id": group["id"].as_str()?,
        "service": service["rid"].as_str()?,
        "kind": kind,
        "name": ui::clean_line(first(&[ui::text(&group["metadata"], "name")], "Unnamed group"), 120),
        "lights": inside,
    }))
}

fn slim_scene(scene: &Value) -> Option<Value> {
    let actions: Vec<Value> =
        list(&scene["actions"]).iter().map(|a| json!({"id": a["target"]["rid"], "action": a["action"]})).collect();
    Some(json!({
        "id": scene["id"].as_str()?,
        "name": ui::clean_line(first(&[ui::text(&scene["metadata"], "name")], "Unnamed scene"), 120),
        "group": scene["group"]["rid"].as_str()?,
        "active": scene["status"]["active"].as_str().is_some_and(|s| s != "inactive"),
        "actions": actions,
    }))
}

fn by_name(rows: &mut [Value]) {
    rows.sort_by_cached_key(|row| ui::text(row, "name").to_lowercase());
}

/// Everything the views need, from five requests one after the other as Philips asks.
async fn load_home(bridge: &Bridge) -> Result<Value, Fail> {
    let raw = bridge.get("light").await?;
    let links = bridge.get("zigbee_connectivity").await?;
    let mut lights: Vec<Value> = raw.iter().filter_map(|l| slim_light(l, &links)).collect();
    by_name(&mut lights);
    let mut groups = vec![];
    for kind in ["room", "zone"] {
        let mut some: Vec<Value> = bridge.get(kind).await?.iter().filter_map(|g| slim_group(g, kind, &lights)).collect();
        by_name(&mut some);
        groups.extend(some);
    }
    let mut scenes: Vec<Value> = bridge.get("scene").await?.iter().filter_map(slim_scene).collect();
    by_name(&mut scenes);
    Ok(json!({"lights": lights, "groups": groups, "scenes": scenes}))
}

/// Applies an accepted command to the kept copy, so that the view is right without a reload.
fn apply(light: &mut Value, body: &Value) {
    if let Some(on) = body["on"]["on"].as_bool() {
        light["on"] = json!(on);
    }
    if let Some(level) = level_of(body).filter(|_| light["level"].is_number()) {
        light["level"] = json!(level);
    }
    if let Some(mirek) = body["color_temperature"]["mirek"].as_f64().filter(|_| light["white"] == true) {
        light["mirek"] = json!(mirek.max(light["least"].as_f64().unwrap_or(mirek)).min(light["most"].as_f64().unwrap_or(mirek)));
        light["xy"] = Value::Null;
    }
    let xy = &body["color"]["xy"];
    if let Some((x, y)) = xy["x"].as_f64().zip(xy["y"].as_f64()).filter(|_| light["colour"] == true) {
        light["xy"] = json!([x, y]);
        light["mirek"] = Value::Null;
    }
}

fn mirek_of(light: &Value) -> Option<f64> {
    light["mirek"].as_f64().or_else(|| color::xy_to_mirek(light["xy"][0].as_f64()?, light["xy"][1].as_f64()?))
}

fn shade(light: &Value) -> String {
    if light["on"] != true {
        return GREY.into();
    }
    match (light["mirek"].as_f64(), light["xy"][0].as_f64().zip(light["xy"][1].as_f64())) {
        (Some(mirek), _) => color::mirek_to_hex(mirek),
        (_, Some((x, y))) => color::xy_to_hex(x, y),
        _ => color::mirek_to_hex(366.0),
    }
}

/// The lights an action is about: one light, or all of a room or zone.
fn chosen<'a>(state: &'a Value, target: &Value) -> Vec<&'a Value> {
    let lights = list(&state["home"]["lights"]);
    if target["kind"] == "light" {
        return lights.iter().filter(|l| l["id"] == target["id"]).collect();
    }
    let group = list(&state["home"]["groups"]).iter().find(|g| g["id"] == target["id"]);
    let ids = group.map(|g| list(&g["lights"])).unwrap_or_default();
    lights.iter().filter(|l| ids.contains(&l["id"])).collect()
}

fn average(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (count, sum) = values.fold((0.0, 0.0), |(n, sum), v| (n + 1.0, sum + v));
    (count > 0.0).then(|| sum / count)
}

/// Brightness of the lights that are on, or of all when none is.
fn brightness(lights: &[&Value]) -> Option<f64> {
    let levels = |on: bool| average(lights.iter().filter(|l| !on || l["on"] == true).filter_map(|l| l["level"].as_f64()));
    levels(true).or_else(|| levels(false))
}

fn percent(level: f64) -> String {
    format!("{}%", level.round().clamp(1.0, 100.0))
}

fn control_actions(view: &mut ui::View, state: &Value, target: &Value) -> Vec<String> {
    let lights = chosen(state, target);
    let on = lights.iter().any(|l| l["on"] == true);
    let set = |body: Value| json!({"target": target, "body": body});
    let mut ids = vec![view.action(if on { "Turn Off" } else { "Turn On" }, "set", set(json!({"on": {"on": !on}})))];
    if target["kind"] != "light" {
        ids.push(view.action("Set Scene", "pick", json!({"pick": "scene", "target": target})));
    }
    if let Some(level) = brightness(&lights) {
        ids.push(view.action("Set Brightness", "pick", json!({"pick": "level", "target": target})));
        for (title, up) in [("Increase Brightness", true), ("Decrease Brightness", false)] {
            let next = color::next_level(level, up);
            ids.push(view.action(title, "set", set(json!({"on": {"on": true}, "dimming": {"brightness": next}}))));
        }
    }
    if lights.iter().any(|l| l["colour"] == true) {
        ids.push(view.action("Set Color", "pick", json!({"pick": "colour", "target": target})));
    }
    let whites: Vec<&&Value> = lights.iter().filter(|l| l["white"] == true).collect();
    if !whites.is_empty() {
        let now = average(whites.iter().filter_map(|l| mirek_of(l))).unwrap_or(366.0);
        let least = whites.iter().filter_map(|l| l["least"].as_f64()).fold(color::WARMEST, f64::min);
        let most = whites.iter().filter_map(|l| l["most"].as_f64()).fold(color::COOLEST, f64::max);
        for (title, warmer) in [("Warmer White", true), ("Cooler White", false)] {
            let mirek = color::shift(now, warmer, least, most) as u64;
            ids.push(view.action(title, "set", set(json!({"on": {"on": true}, "color_temperature": {"mirek": mirek}}))));
        }
    }
    ids
}

fn light_row(view: &mut ui::View, state: &Value, light: &Value, common: &[String]) -> Value {
    let mut ids = control_actions(view, state, &json!({"kind": "light", "id": light["id"]}));
    ids.extend_from_slice(common);
    let status = match (light["reachable"] == true, light["on"] == true) {
        (false, _) => "Unreachable".into(),
        (_, false) => "Off".into(),
        _ => light["level"].as_f64().map_or("On".into(), percent),
    };
    dot(ui::list_item(ui::text(light, "id"), ui::text(light, "name"), "", Some(&status), ids), &shade(light))
}

fn show_lights(view: &mut ui::View, state: &Value, common: &[String]) -> Vec<Value> {
    let (lights, groups) = (list(&state["home"]["lights"]), list(&state["home"]["groups"]));
    let mut placed: Vec<&Value> = vec![];
    let mut sections = vec![];
    for room in groups.iter().filter(|g| g["kind"] == "room") {
        let inside: Vec<&Value> = lights.iter().filter(|l| list(&room["lights"]).contains(&l["id"])).collect();
        if !inside.is_empty() {
            let rows = inside.iter().map(|light| light_row(view, state, light, common)).collect();
            sections.push(ui::section(ui::text(room, "name"), rows));
            placed.extend(inside.iter().map(|l| &l["id"]));
        }
    }
    let rest: Vec<Value> =
        lights.iter().filter(|l| !placed.contains(&&l["id"])).map(|light| light_row(view, state, light, common)).collect();
    if !rest.is_empty() {
        sections.push(ui::section("Not in a room", rest));
    }
    sections
}

fn show_groups(view: &mut ui::View, state: &Value, common: &[String]) -> Vec<Value> {
    let groups = list(&state["home"]["groups"]);
    let mut sections = vec![];
    for (kind, title) in [("room", "Rooms"), ("zone", "Zones")] {
        let rows: Vec<Value> = groups
            .iter()
            .filter(|g| g["kind"] == kind)
            .map(|group| {
                let target = json!({"kind": kind, "id": group["id"]});
                let lights = chosen(state, &target);
                let on = lights.iter().filter(|l| l["on"] == true).count();
                let (subtitle, level) = match (on, lights.len()) {
                    (_, 0) => ("No lights".into(), None),
                    (0, _) => ("Off".into(), None),
                    (on, all) if on == all => ("All on".into(), brightness(&lights)),
                    (on, all) => (format!("{on} of {all} on"), brightness(&lights)),
                };
                let mut ids = control_actions(view, state, &target);
                ids.extend_from_slice(common);
                let lit = lights.iter().find(|l| l["on"] == true).map_or(GREY.into(), |l| shade(l));
                let level = level.map(percent);
                dot(ui::list_item(ui::text(group, "id"), ui::text(group, "name"), &subtitle, level.as_deref(), ids), &lit)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    sections
}

fn show_scenes(view: &mut ui::View, state: &Value, only: Option<&Value>, common: &[String]) -> Vec<Value> {
    let scenes = list(&state["home"]["scenes"]);
    list(&state["home"]["groups"])
        .iter()
        .filter(|group| only.is_none_or(|id| group["id"] == *id))
        .filter_map(|group| {
            let rows: Vec<Value> = scenes
                .iter()
                .filter(|scene| scene["group"] == group["id"])
                .map(|scene| {
                    let mut ids = vec![view.action("Set Scene", "scene", scene["id"].clone())];
                    ids.extend_from_slice(common);
                    let active = (scene["active"] == true).then_some("Active");
                    ui::list_item(ui::text(scene, "id"), ui::text(scene, "name"), "", active, ids)
                })
                .collect();
            (!rows.is_empty()).then(|| ui::section(ui::text(group, "name"), rows))
        })
        .collect()
}

fn show_pick(view: &mut ui::View, state: &Value) -> Vec<Value> {
    let target = &state["pick"]["target"];
    let set = |body: Value| json!({"target": target, "body": body});
    let near = brightness(&chosen(state, target)).map(|level| {
        let distance = |l: &&u8| (f64::from(**l) - level).abs();
        color::LEVELS.iter().min_by(|a, b| distance(a).total_cmp(&distance(b))).copied().unwrap_or_default()
    });
    match state["pick"]["pick"].as_str() {
        Some("level") => color::LEVELS
            .iter()
            .map(|level| {
                let body = json!({"on": {"on": true}, "dimming": {"brightness": level}});
                let ids = vec![view.action("Set Brightness", "set", set(body))];
                let title = percent(f64::from(*level));
                ui::list_item(&title, &title, "", (near == Some(*level)).then_some("Current"), ids)
            })
            .collect(),
        Some("colour") => color::COLOURS
            .iter()
            .filter_map(|(name, hex)| {
                let (x, y) = color::hex_to_xy(hex)?;
                let round = |n: f64| (n * 10_000.0).round() / 10_000.0;
                let body = json!({"on": {"on": true}, "color": {"xy": {"x": round(x), "y": round(y)}}});
                let ids = vec![view.action("Set Color", "set", set(body))];
                Some(dot(ui::list_item(name, name, "", None, ids), hex))
            })
            .collect(),
        _ => show_scenes(view, state, Some(&target["id"]), &[]),
    }
}

fn show_home(command: &str, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let common = [refresh, view.action("Unlink Bridge", "unlink", Value::Null)];
    let (mut rows, title, nothing) = if state["pick"].is_object() {
        let title = match state["pick"]["pick"].as_str() {
            Some("level") => "Brightness",
            Some("colour") => "Color",
            _ => "Scenes",
        };
        (show_pick(&mut view, state), title, "There are no scenes for this group. Create them in the Hue app.")
    } else {
        match command {
            "controlLights" => (show_lights(&mut view, state, &common), "Lights", "Add lights to the bridge in the Hue app."),
            "controlGroups" => (show_groups(&mut view, state, &common), "Rooms and Zones", "Create rooms in the Hue app."),
            _ => (show_scenes(&mut view, state, None, &common), "Scenes", "Create scenes in the Hue app."),
        }
    };
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "Nothing here yet", nothing, &common));
    }
    let mut props = json!({"searchBarPlaceholder": "Search by name"});
    if state["pick"].is_object() {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    finish(view, state, title, ui::node("List", props, rows))
}

// Linking.

fn problem(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    view.action("Refresh", "refresh", Value::Null);
    view.action("Link Bridge Again", "link", Value::Null);
    view.action("Unlink Bridge", "unlink", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let text = format!("# Could not control your lights\n\n{}\n\nPress Refresh to try again.", ui::escape_markdown(reason));
    message(view, state, TITLE, &text, None)
}

fn no_bridge(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    view.action("Search Again", "link", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let text = format!(
        "# No Hue bridge found\n\n{}\n\nCheck that the bridge has power and is on the same network as this computer. \
         You can also enter its IP address in the settings. The Hue app shows it under Settings, My Hue system.",
        ui::escape_markdown(reason)
    );
    message(view, state, TITLE, &text, None)
}

fn wait_for_button(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    view.action("Check Now", "poll", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let text = format!(
        "# Press the button on your Hue bridge\n\nPress the round button on top of the bridge at **{}**. \
         Tezbar links to it as soon as you do.\n\nThe link is stored encrypted on this computer.",
        ui::escape_markdown(ui::text(&state["link"], "ip"))
    );
    let mut reply = message(view, state, TITLE, &text, None);
    reply["refreshMs"] = json!(PAIR_EVERY_MS);
    reply
}

fn begin_link(state: &mut Value, bridge: &Found) -> Value {
    state["link"] = json!({"ip": bridge.ip, "id": bridge.id, "left": PAIR_TURNS});
    wait_for_button(state)
}

async fn start_link(config: &Config, state: &mut Value) -> Value {
    state["link"] = Value::Null;
    if config.fixed_ip {
        return begin_link(state, &Found { ip: config.ip.clone(), id: String::new() });
    }
    let found = match bridge::discover().await {
        Ok(found) if found.is_empty() => return no_bridge(state, "The search gave no result."),
        Ok(found) => found,
        Err(reason) => return no_bridge(state, &reason),
    };
    if let [only] = &found[..] {
        return begin_link(state, only);
    }
    let mut view = ui::View::default();
    let rows = found
        .iter()
        .take(20)
        .map(|b| {
            let ids = vec![view.action("Link This Bridge", "link-to", json!({"ip": b.ip, "id": b.id}))];
            ui::list_item(&b.ip, &format!("Hue bridge {}", b.id.to_uppercase()), &b.ip, None, ids)
        })
        .collect();
    finish(view, state, "Choose a Bridge", ui::node("List", json!({}), rows))
}

async fn poll(ctx: &ExtensionContext, payload: &Value, command: &str, state: &mut Value) -> CoreResult {
    let link = state["link"].clone();
    let (ip, id) = (ui::text(&link, "ip"), ui::text(&link, "id"));
    let bridge = Bridge::new(ip, id, "")?;
    match bridge.pair().await {
        Ok(None) => {
            let left = link["left"].as_u64().unwrap_or(0).saturating_sub(1);
            state["link"]["left"] = json!(left);
            if left > 0 {
                return Ok(wait_for_button(state));
            }
            state["link"] = Value::Null;
            Ok(no_bridge(state, "The button on the bridge was not pressed in time."))
        }
        Ok(Some(key)) => {
            let config = Config { ip: ip.to_owned(), id: bridge.id(), key, ..Config::default() };
            config.save(ctx).await?;
            state["link"] = Value::Null;
            Ok(notify(refresh(ctx, payload, command, state).await, "Bridge linked", "", true))
        }
        Err(fail) => {
            state["link"] = Value::Null;
            Ok(no_bridge(state, &fail.text()))
        }
    }
}

/// Connects and loads. Finds the bridge again when the router gave it a new address.
async fn connect(ctx: &ExtensionContext, config: &mut Config) -> Result<(Bridge, Value), Fail> {
    let open = |config: &Config| Bridge::new(&config.ip, &config.id, &config.key).map_err(Fail::Refused);
    let mut bridge = open(config)?;
    let mut home = load_home(&bridge).await;
    if matches!(home, Err(Fail::Unreachable)) && !config.fixed_ip && !config.id.is_empty() {
        let moved = bridge::discover().await.unwrap_or_default().into_iter().find(|b| b.id == config.id && b.ip != config.ip);
        if let Some(moved) = moved {
            config.ip = moved.ip;
            bridge = open(config)?;
            home = load_home(&bridge).await;
            if home.is_ok() {
                config.save(ctx).await.map_err(Fail::Refused)?;
            }
        }
    }
    let home = home?;
    if config.id != bridge.id() {
        config.id = bridge.id();
        config.save(ctx).await.map_err(Fail::Refused)?;
    }
    Ok((bridge, home))
}

async fn refresh(ctx: &ExtensionContext, payload: &Value, command: &str, state: &mut Value) -> Value {
    let mut config = match Config::read(ctx, payload).await {
        Ok(config) => config,
        Err(reason) => return problem(state, &reason),
    };
    if config.ip.is_empty() && config.fixed_key {
        // A username without an address: the bridge still has to be found, but not linked.
        config.ip = match bridge::discover().await.unwrap_or_default().into_iter().next() {
            Some(found) => found.ip,
            None => return no_bridge(state, "The search gave no result."),
        };
        if let Err(reason) = config.save(ctx).await {
            return problem(state, &reason);
        }
    }
    if config.key.is_empty() || config.ip.is_empty() {
        return start_link(&config, state).await;
    }
    match connect(ctx, &mut config).await {
        Ok((_, home)) => {
            state["home"] = home;
            show_home(command, state)
        }
        Err(Fail::Unlinked) if config.fixed_key => problem(state, "The bridge does not accept the username in the settings."),
        Err(fail) => problem(state, &fail.text()),
    }
}

async fn set(ctx: &ExtensionContext, payload: &Value, command: &str, state: &mut Value, data: &Value) -> CoreResult {
    let (target, body) = (&data["target"], &data["body"]);
    let config = Config::read(ctx, payload).await?;
    let bridge = Bridge::new(&config.ip, &config.id, &config.key)?;
    let result = if target["kind"] == "light" {
        bridge.put("light", ui::text(target, "id"), body.clone()).await
    } else {
        let group = list(&state["home"]["groups"]).iter().find(|g| g["id"] == target["id"]);
        match group.and_then(|g| g["service"].as_str()) {
            Some(service) => bridge.put("grouped_light", service, body.clone()).await,
            None => Err(Fail::Refused("That group is gone. Refresh the list.".into())),
        }
    };
    if let Err(fail) = result {
        return Ok(failed(state, fail));
    }
    let ids: Vec<Value> = chosen(state, target).iter().map(|l| l["id"].clone()).collect();
    if let Some(lights) = state["home"]["lights"].as_array_mut() {
        lights.iter_mut().filter(|l| ids.contains(&l["id"])).for_each(|light| apply(light, body));
    }
    state["pick"] = Value::Null;
    Ok(show_home(command, state))
}

fn failed(state: &mut Value, fail: Fail) -> Value {
    match fail {
        Fail::Unlinked => problem(state, &Fail::Unlinked.text()),
        other => ui::toast("The bridge did not do that", &other.text(), false),
    }
}

async fn recall(ctx: &ExtensionContext, payload: &Value, command: &str, state: &mut Value, id: &Value) -> CoreResult {
    let config = Config::read(ctx, payload).await?;
    let bridge = Bridge::new(&config.ip, &config.id, &config.key)?;
    let body = json!({"recall": {"action": "active"}});
    if let Err(fail) = bridge.put("scene", id.as_str().unwrap_or_default(), body).await {
        return Ok(failed(state, fail));
    }
    let scene = list(&state["home"]["scenes"]).iter().find(|s| s["id"] == *id).cloned().unwrap_or_default();
    if let Some(scenes) = state["home"]["scenes"].as_array_mut() {
        for other in scenes.iter_mut().filter(|s| s["group"] == scene["group"]) {
            other["active"] = json!(other["id"] == *id);
        }
    }
    if let Some(lights) = state["home"]["lights"].as_array_mut() {
        for action in list(&scene["actions"]) {
            lights.iter_mut().filter(|l| l["id"] == action["id"]).for_each(|light| apply(light, &action["action"]));
        }
    }
    let name = ui::text(&scene, "name").to_owned();
    Ok(notify(show_home(command, state), "Scene set", &name, true))
}

/// What the whole home should do: on or off.
fn all_should_be_on(lights: &[Value], prefer_on: bool) -> bool {
    let on = lights.iter().filter(|l| l["on"] == true).count();
    on == 0 || (prefer_on && on < lights.len())
}

async fn toggle_all(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let mut config = Config::read(ctx, payload).await?;
    if config.key.is_empty() || config.ip.is_empty() {
        return Err("Link your Hue bridge first: open the Control Lights command.".into());
    }
    let (bridge, home) = connect(ctx, &mut config).await.map_err(Fail::text)?;
    let lights: Vec<Value> = list(&home["lights"]).iter().filter(|l| l["reachable"] == true).cloned().collect();
    if lights.is_empty() {
        return Err("The bridge has no reachable lights.".into());
    }
    let on = all_should_be_on(&lights, preference(payload, "toggleAllLights") == "on");
    let (mut done, mut problems) = (0, vec![]);
    for light in lights.iter().filter(|l| (l["on"] == true) != on) {
        match bridge.put("light", ui::text(light, "id"), json!({"on": {"on": on}})).await {
            Ok(()) => done += 1,
            Err(fail @ (Fail::Unlinked | Fail::Unreachable)) => return Err(fail.text()),
            Err(fail) => problems.push(fail.text()),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let word = if on { "on" } else { "off" };
    match problems.first() {
        None => Ok(sdk::no_view(&format!("Turned {done} {} {word}", if done == 1 { "light" } else { "lights" }))),
        Some(reason) => Err(format!("Turned {done} lights {word}, {} failed. {reason}", problems.len())),
    }
}

async fn unlink(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let text = "Tezbar forgets the bridge and its key. To end the access on the bridge too, remove Tezbar in the Hue app.";
    if !confirm(ctx, "Unlink the Hue bridge?", text, "Unlink").await? {
        return Ok(sdk::unchanged());
    }
    secrets::remove(ctx, STORE).await?;
    *state = json!({});
    let mut view = ui::View::default();
    view.action("Link a Bridge", "link", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    Ok(message(view, state, TITLE, "# Bridge unlinked\n\nLink a bridge to control your lights again.", None))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "toggleAllLights" {
        return match op {
            "extension:run-command" => toggle_all(ctx, payload).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    if !matches!(command, "controlLights" | "controlGroups" | "setScene") {
        return Err(shared::UNKNOWN.into());
    }
    let waiting = state["link"].is_object();
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:refresh-session" if waiting => ("poll".into(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload)
            .unwrap_or_else(|| (if waiting { "poll" } else { "refresh" }.into(), Value::Null)),
        _ => return Ok(sdk::unchanged()),
    };
    match verb.as_str() {
        "settings" => open_settings(ctx).await,
        "poll" if waiting => poll(ctx, payload, command, state).await,
        "link" => Ok(match Config::read(ctx, payload).await {
            Ok(config) => start_link(&config, state).await,
            Err(reason) => problem(state, &reason),
        }),
        "link-to" => {
            let bridge = Found { ip: ui::text(&data, "ip").to_owned(), id: ui::text(&data, "id").to_owned() };
            Ok(begin_link(state, &bridge))
        }
        "unlink" => unlink(ctx, state).await,
        "set" => set(ctx, payload, command, state, &data).await,
        "scene" => recall(ctx, payload, command, state, &data).await,
        "pick" => {
            state["pick"] = data;
            Ok(show_home(command, state))
        }
        "back" => {
            state["pick"] = Value::Null;
            Ok(show_home(command, state))
        }
        _ => Ok(refresh(ctx, payload, command, state).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(id: &str, on: bool, level: f64) -> Value {
        let raw = json!({
            "id": id, "owner": {"rid": format!("d-{id}")}, "metadata": {"name": format!("\u{41b}\u{430}\u{43c}\u{43f}\u{430} {id}")},
            "on": {"on": on}, "dimming": {"brightness": level},
            "color_temperature": {"mirek": 300, "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 454}},
            "color": {"xy": {"x": 0.4, "y": 0.4}},
        });
        slim_light(&raw, &[json!({"owner": {"rid": "d-b"}, "status": "connectivity_issue"})]).unwrap()
    }

    #[test]
    fn resources_become_rows_and_broken_ones_are_skipped() {
        let lights = [light("a", true, 50.0), light("b", false, 80.0)];
        assert_eq!((&lights[0]["reachable"], &lights[1]["reachable"]), (&json!(true), &json!(false)));
        assert!(slim_light(&json!({"on": {}}), &[]).is_none());
        let room = json!({"id": "r", "children": [{"rid": "d-a"}], "services": [{"rid": "g", "rtype": "grouped_light"}]});
        let room = slim_group(&room, "room", &lights).unwrap();
        assert_eq!((&room["lights"], &room["name"]), (&json!(["a"]), &json!("Unnamed group")));
        let zone = json!({"id": "z", "children": [{"rid": "b"}], "services": []});
        assert!(slim_group(&zone, "zone", &lights).is_none());
        assert!(slim_scene(&json!({"id": "s"})).is_none());
    }

    #[test]
    fn commands_change_only_what_a_light_can_do() {
        let mut a = light("a", false, 50.0);
        apply(&mut a, &json!({"on": {"on": true}, "color_temperature": {"mirek": 500}}));
        assert_eq!((&a["on"], &a["mirek"], &a["xy"]), (&json!(true), &json!(454.0), &Value::Null));
        apply(&mut a, &json!({"color": {"xy": {"x": 0.64, "y": 0.33}}}));
        assert_eq!(shade(&a), "#ff0000");
        let mut plug = slim_light(&json!({"id": "p", "on": {"on": true}}), &[]).unwrap();
        apply(&mut plug, &json!({"dimming": {"brightness": 5}, "color": {"xy": {"x": 0.1, "y": 0.1}}}));
        assert!(plug["level"].is_null() && plug["xy"].is_null());
    }

    #[test]
    fn toggling_follows_the_setting() {
        let (on, off) = (light("a", true, 1.0), light("b", false, 1.0));
        let mixed = [on.clone(), off.clone()];
        assert!(!all_should_be_on(&mixed, false));
        assert!(all_should_be_on(&mixed, true));
        assert!(all_should_be_on(&[off], false));
        assert!(!all_should_be_on(&[on], true));
    }

    #[test]
    fn group_brightness_counts_lights_that_are_on() {
        let (a, b, c) = (light("a", true, 40.0), light("b", false, 100.0), light("c", true, 60.0));
        assert_eq!(brightness(&[&a, &b, &c]), Some(50.0));
        assert_eq!(brightness(&[&b]), Some(100.0));
        assert_eq!(brightness(&[]), None);
        assert_eq!((percent(0.2), percent(99.6)), ("1%".into(), "100%".into()));
    }
}
