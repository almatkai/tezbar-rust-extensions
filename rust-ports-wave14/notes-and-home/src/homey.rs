//! Flows and devices of a Homey Pro, through the local Web API and an API key the user makes.
use crate::shared::{self, Failure, ACTION, DISPOSE, RUN};
use reqwest::Method;
use serde_json::{json, Value};
use std::net::IpAddr;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::{Body, Request};

const NAME: &str = "Homey";
const HELP: &str = "https://support.homey.app/hc/en-us/articles/8178797067292";
const MOST: usize = 600;

struct Api {
    base: String,
    key: String,
}

/// `192.168.1.20`, `homey-….local` or a full address. Homey itself speaks plain HTTP at home.
fn address(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Add the address of your Homey Pro in the extension settings, for example 192.168.1.20.".into());
    }
    let full = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let base = shared::base_address(&full).map_err(|_| "This is not a Homey address. Write it like 192.168.1.20 in the extension settings.")?;
    if base.starts_with("https://") || at_home(&base) {
        return Ok(base);
    }
    Err("The key must not travel over the open internet unprotected. Use the address of Homey in your own network, or one that starts with https://.".into())
}

/// Plain HTTP is accepted only inside the user's own network.
fn at_home(base: &str) -> bool {
    let Some(host) = url::Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_owned)) else { return false };
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.segments()[0] & 0xfe00 == 0xfc00 || ip.segments()[0] & 0xffc0 == 0xfe80,
        Err(_) => host == "localhost" || host.ends_with(".local") || !host.contains('.'),
    }
}

impl Api {
    fn new(payload: &Value) -> Result<Self, String> {
        Ok(Self { base: address(&shared::pref(payload, "address"))?, key: shared::credential(payload, "apiKey", "Homey API key")? })
    }

    async fn call(&self, method: Method, path: &str, body: Body) -> Result<tezbar_port_kit::web::Reply, Failure> {
        let request = Request::new(method, format!("{}/api/manager{path}", self.base)).bearer(&self.key).allow_http().body(body);
        shared::call(request, NAME, &[&self.key]).await.map_err(|mut failure| {
            match failure.status {
                403 => failure.text = "This API key is not allowed to do that. Make a key with permission for flows, devices and zones.".into(),
                0 if failure.text.starts_with("Could not reach") => {
                    failure.text = "Homey did not answer. Check its address in the extension settings and that you are in the same network.".into();
                }
                _ => {}
            }
            failure
        })
    }

    async fn get(&self, path: &str) -> Result<Value, Failure> {
        let reply = self.call(Method::GET, path, Body::Empty).await?;
        reply.json().map_err(|_| "Homey sent an answer that could not be read. Check the address in the extension settings.".into())
    }

    /// The id the web app uses. Without it only the links are missing.
    async fn homey_id(&self) -> String {
        let reply = self.call(Method::GET, "/system/ping", Body::Empty).await;
        let id = reply.ok().and_then(|r| r.header("x-homey-id").map(str::to_owned)).unwrap_or_default();
        if shared::plain_id(&id) { id } else { String::new() }
    }
}

/// Homey answers with an object of entries by id.
fn entries(answer: &Value) -> Vec<&Value> {
    let all: Vec<&Value> = match answer {
        Value::Object(map) => map.values().collect(),
        Value::Array(list) => list.iter().collect(),
        _ => vec![],
    };
    all.into_iter().filter(|e| shared::plain_id(ui::text(e, "id"))).collect()
}

fn name(entry: &Value) -> String {
    shared::line_or(ui::text(entry, "name"), 120, "Unnamed")
}

/// Groups the entries by folder or zone. What belongs nowhere comes first.
fn slim_groups(groups: &Value) -> Vec<Value> {
    let mut all: Vec<Value> = entries(groups).into_iter().map(|g| json!({"id": g["id"], "name": name(g), "order": g["order"]})).collect();
    all.sort_by_key(|g| (g["order"].as_i64().unwrap_or(i64::MAX), ui::text(g, "name").to_lowercase()));
    all
}

fn slim_flow(flow: &Value, advanced: bool) -> Value {
    json!({
        "id": flow["id"], "name": name(flow), "group": flow["folder"], "advanced": advanced, "order": flow["order"],
        "enabled": flow["enabled"] != false, "broken": flow["broken"] == true,
        "can": flow["triggerable"] == true && flow["enabled"] != false && flow["broken"] != true,
    })
}

fn slim_device(device: &Value) -> Value {
    let caps = &device["capabilitiesObj"];
    let switch = shared::rows(device, "capabilities").iter().any(|c| c == "onoff") || caps["onoff"].is_object();
    let on = if switch { caps["onoff"]["value"].clone() } else { Value::Null };
    // A socket for a fridge may be read but not switched.
    let locked = caps["onoff"]["setable"] == false;
    json!({
        "id": device["id"], "name": name(device), "group": device["zone"], "on": on, "can": switch && !locked && device["available"] != false,
        "available": device["available"] != false, "kind": shared::line_or(ui::text(device, "class"), 40, ""),
    })
}

async fn load(api: &Api, flows: bool, state: &mut Value) -> Result<(), Failure> {
    if state["entries"].is_array() {
        return Ok(());
    }
    let (groups, mut all): (Value, Vec<Value>) = if flows {
        let (folders, simple, advanced) = tokio::join!(api.get("/flow/flowfolder"), api.get("/flow/flow"), api.get("/flow/advancedflow"));
        let mut all: Vec<Value> = entries(&simple?).into_iter().map(|f| slim_flow(f, false)).collect();
        match advanced {
            Ok(advanced) => all.extend(entries(&advanced).into_iter().map(|f| slim_flow(f, true))),
            // Homeys without Advanced Flow do not know this address.
            Err(failure) if failure.status == 404 => {}
            Err(failure) => return Err(failure),
        }
        (folders?, all)
    } else {
        let (zones, devices) = tokio::join!(api.get("/zones/zone"), api.get("/devices/device"));
        (zones?, entries(&devices?).into_iter().map(slim_device).collect())
    };
    all.sort_by_key(|e| (e["order"].as_i64().unwrap_or(i64::MAX), ui::text(e, "name").to_lowercase()));
    if !state["homey"].is_string() {
        state["homey"] = json!(api.homey_id().await);
    }
    state["groups"] = json!(slim_groups(&groups));
    state["entries"] = json!(all);
    Ok(())
}

fn row(view: &mut View, entry: &Value, flows: bool, homey: &str) -> Value {
    let id = ui::text(entry, "id");
    let mut ids = vec![];
    let (accessory, place) = if flows {
        let advanced = entry["advanced"] == true;
        if entry["can"] == true {
            ids.push(view.action("Start Flow", "start", json!({"id": id, "advanced": advanced, "name": entry["name"]})));
        }
        let accessory = match (entry["broken"] == true, entry["enabled"] == true, advanced) {
            (true, ..) => "Broken",
            (_, false, _) => "Disabled",
            (_, _, true) => "Advanced",
            _ => "",
        };
        (accessory, if advanced { "flows/advanced" } else { "flows" })
    } else {
        let on = entry["on"] == true;
        if entry["can"] == true {
            ids.push(view.action(if on { "Turn Off" } else { "Turn On" }, "switch", json!({"id": id, "on": !on})));
        }
        let accessory = match (entry["available"] == true, &entry["on"]) {
            (false, _) => "Unavailable",
            (_, Value::Bool(true)) => "On",
            (_, Value::Bool(false)) => "Off",
            _ => "",
        };
        (accessory, "devices")
    };
    if !homey.is_empty() {
        let link = format!("https://my.homey.app/homeys/{homey}/{place}/{id}");
        ids.push(view.action("Open in Homey", "open", link.as_str()));
        ids.push(view.action("Copy Link", "copy", link));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    ui::list_item(id, ui::text(entry, "name"), ui::text(entry, "kind"), Some(accessory), ids)
}

fn list_view(flows: bool, state: &mut Value) -> Value {
    let mut view = View::default();
    let (groups, all) = (shared::rows(state, "groups").to_vec(), shared::rows(state, "entries").to_vec());
    let homey = ui::text(state, "homey").to_owned();
    let known = |entry: &Value| groups.iter().any(|g| g["id"] == entry["group"]);
    let mut sections = vec![];
    let mut left = MOST;
    let mut add = |title: &str, members: Vec<&Value>| {
        let rows: Vec<Value> = members.into_iter().take(left).map(|e| row(&mut view, e, flows, &homey)).collect();
        left -= rows.len();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    };
    add(if flows { "General" } else { "No Zone" }, all.iter().filter(|e| !known(e)).collect());
    for group in &groups {
        add(ui::text(group, "name"), all.iter().filter(|e| e["group"] == group["id"]).collect());
    }
    if sections.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let (head, text) = if flows { ("No flows yet", "Create one in the Homey app.") } else { ("No devices yet", "Add one in the Homey app.") };
        sections.push(ui::empty("List.EmptyView", head, text, &[refresh]));
    }
    let (title, hint) = if flows { ("Homey Flows", "Filter flows") } else { ("Homey Devices", "Filter devices") };
    let mut reply = view.finish(state, title, shared::list(json!({"searchBarPlaceholder": hint}), sections));
    // The app asks again while the list is open, so lights switched elsewhere show up.
    reply["refreshMs"] = json!(30_000);
    reply
}

async fn render(command: &str, payload: &Value, state: &mut Value) -> Value {
    let api = match Api::new(payload) {
        Ok(api) => api,
        Err(text) => {
            let text = format!("{text} In the Homey web app, make a key under Settings, API Keys. This works with Homey Pro (Early 2023) and later.");
            return shared::setup(state, NAME, &text, HELP);
        }
    };
    let flows = command == "flows";
    match load(&api, flows, state).await {
        Ok(()) => list_view(flows, state),
        Err(failure) => shared::failed(state, NAME, &failure.text, false),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({}),
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(render(command, payload, state).await) };
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            let id = ui::text(&data, "id");
            match verb.as_str() {
                "start" => {
                    let kind = if data["advanced"] == true { "advancedflow" } else { "flow" };
                    Api::new(payload)?.call(Method::POST, &format!("/flow/{kind}/{id}/trigger"), Body::Json(json!({}))).await?;
                    return Ok(ui::toast(&format!("Started {}", ui::text(&data, "name")), "", true));
                }
                "switch" => {
                    let path = format!("/devices/device/{id}/capability/onoff");
                    Api::new(payload)?.call(Method::PUT, &path, Body::Json(json!({"value": data["on"]}))).await?;
                    for entry in state["entries"].as_array_mut().into_iter().flatten().filter(|e| e["id"] == id) {
                        entry["on"] = data["on"].clone();
                    }
                }
                "refresh" => state["entries"] = Value::Null,
                _ => {}
            }
        }
        _ => {
            let old = state["entries"].take();
            let fresh = match Api::new(payload) {
                Ok(api) => load(&api, command == "flows", state).await.is_ok(),
                Err(_) => false,
            };
            // One missed update must not empty a list that is in use.
            if !fresh {
                state["entries"] = old;
            }
        }
    }
    Ok(render(command, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_stays_in_the_own_network_unless_protected() {
        for (raw, want) in [
            (" 192.168.1.20 ", "http://192.168.1.20"),
            ("http://homey-507f.local/", "http://homey-507f.local"),
            ("https://10-0-0-5.homey.homeylocal.com", "https://10-0-0-5.homey.homeylocal.com"),
            ("homey:80", "http://homey"),
            ("http://[fe80::1]", "http://[fe80::1]"),
        ] {
            assert_eq!(address(raw).unwrap(), want);
        }
        for bad in ["", "8.8.8.8", "http://homey.example.com", "ftp://192.168.1.2", "http://[2001:db8::1]", "a b"] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn devices_say_whether_they_can_be_switched() {
        let device = |more: Value| {
            let mut device = json!({"id": "d", "name": "Лампа 💡", "capabilities": ["onoff"], "capabilitiesObj": {"onoff": {"value": true}}});
            for (key, value) in more.as_object().into_iter().flatten() {
                device[key] = value.clone();
            }
            slim_device(&device)
        };
        assert_eq!((&device(json!({}))["on"], &device(json!({}))["can"]), (&json!(true), &json!(true)));
        assert_eq!(device(json!({"available": false}))["can"], false);
        assert_eq!(device(json!({"capabilitiesObj": {"onoff": {"value": true, "setable": false}}}))["can"], false);
        assert_eq!(device(json!({"capabilities": ["measure_power"], "capabilitiesObj": null}))["on"], Value::Null);
        assert_eq!(entries(&json!({"a": {"id": "a"}, "b": {"id": "../b"}, "c": 5})).len(), 1);
        assert!(entries(&json!("x")).is_empty());
    }
}
