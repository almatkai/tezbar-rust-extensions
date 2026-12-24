//! Elgato Key Lights on the local network. The lamps answer plain HTTP without a sign-in.
mod mdns;

use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const STORE: &str = "lights";
/// Known lamps are used this long before the network is searched again.
const WEEK: i64 = 7 * 24 * 3600;
const PORT: u16 = 9123;
/// The scale of the lamps: 143 is 7000 K, 344 is 2900 K.
const COLDEST: f64 = 143.0;
const WARMEST: f64 = 344.0;
const STEP: f64 = 5.0;

#[derive(Clone, Debug, PartialEq)]
struct Light {
    /// The name of the service, which stays when the address changes.
    id: String,
    name: String,
    host: String,
    port: u16,
    /// Added by address, so a search does not remove it.
    manual: bool,
}

impl Light {
    fn read(raw: &Value) -> Option<Self> {
        let port = raw["port"].as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0)?;
        let (id, name, host) = (text(raw, "id"), text(raw, "name"), text(raw, "host"));
        (!id.is_empty() && !host.is_empty()).then(|| Self { id: id.into(), name: name.into(), host: host.into(), port, manual: raw["manual"] == true })
    }

    fn json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "host": self.host, "port": self.port, "manual": self.manual})
    }

    fn request(&self, method: Method, path: &str) -> Request {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        Request::new(method, format!("http://{host}:{}/elgato/{path}", self.port)).allow_http().timeout(3).limit(64 * 1024)
    }

    async fn state(&self) -> Result<Value, String> {
        let state = self.request(Method::GET, "lights").send().await?.success()?.json()?;
        if kit::array(&state["lights"]).is_empty() { Err("The lamp sent no state".into()) } else { Ok(state) }
    }

    async fn set(&self, state: &Value) -> Result<(), String> {
        self.request(Method::PUT, "lights").body(Body::Json(state.clone())).send().await?.success().map(|_| ())
    }

    /// The name given in the Elgato app, if there is one.
    async fn named(mut self) -> Self {
        let about = async { self.request(Method::GET, "accessory-info").send().await?.success()?.json() };
        if let Ok(about) = about.await {
            let name = ui::clean_line(text(&about, "displayName"), 100);
            if !name.is_empty() {
                self.name = name;
            }
        }
        self
    }
}

// ---------------------------------------------------------------- finding lamps

#[cfg(not(feature = "fixture-network"))]
async fn search() -> Result<Vec<Light>, String> {
    mdns::browse().await
}

/// Test builds never ask the real network.
#[cfg(feature = "fixture-network")]
async fn search() -> Result<Vec<Light>, String> {
    let answer = Request::get("https://key-lights.test/services").json().await?;
    Ok(kit::array(&answer).iter().filter_map(Light::read).collect())
}

fn known(store: &Value) -> Vec<Light> {
    kit::array(&store["lights"]).iter().filter_map(Light::read).collect()
}

fn fresh(store: &Value, now: i64) -> bool {
    store["searched"].as_i64().is_some_and(|at| (0..WEEK).contains(&(now - at)))
}

async fn update<T: Send + 'static>(ctx: &ExtensionContext, change: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, STORE, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        change(store)
    })
    .await
}

/// Searches the network and saves what was found, next to the lamps added by hand.
async fn discover(ctx: &ExtensionContext) -> Result<Vec<Light>, String> {
    let found = kit::fan_out(search().await?, 8, Light::named).await;
    update(ctx, move |store| {
        let mut lights = found;
        for light in known(store).into_iter().filter(|light| light.manual) {
            if !lights.iter().any(|new| new.host == light.host && new.port == light.port) {
                lights.push(light);
            }
        }
        store["lights"] = lights.iter().map(Light::json).collect();
        store["searched"] = json!(Utc::now().timestamp());
        Ok(lights)
    })
    .await
}

async fn lights(ctx: &ExtensionContext) -> Result<Vec<Light>, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    let lights = known(&store);
    if !lights.is_empty() && fresh(&store, Utc::now().timestamp()) { Ok(lights) } else { discover(ctx).await }
}

const NONE: &str = "No Key Light was found. Check that the lamp is on and in the same network, or add it by address in Configure Target Lights.";

/// Whether commands control this lamp.
fn targeted(store: &Value, id: &str) -> bool {
    store["mode"] != "selected" || kit::array(&store["selected"]).iter().any(|chosen| chosen == id)
}

async fn targets(ctx: &ExtensionContext) -> Result<Vec<Light>, String> {
    let all = lights(ctx).await?;
    if all.is_empty() {
        return Err(NONE.into());
    }
    let store = sdk::read_store(ctx, STORE).await?;
    let chosen: Vec<Light> = all.into_iter().filter(|light| targeted(&store, &light.id)).collect();
    if chosen.is_empty() { Err("No light is selected. Choose lights in Configure Target Lights.".into()) } else { Ok(chosen) }
}

// ---------------------------------------------------------------- changing lamps

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Toggle,
    Brightness(f64),
    /// Percent of the way from cold to warm.
    Warmth(f64),
    Preset(f64, f64),
}


fn mired(percent: f64) -> f64 {
    (COLDEST + percent.clamp(0.0, 100.0) / 100.0 * (WARMEST - COLDEST)).round()
}

fn kelvin(raw: f64) -> f64 {
    (1_000_000.0 / raw.clamp(COLDEST, WARMEST) / 50.0).round() * 50.0
}

/// The new state of one lamp. `lit` is whether the first lamp is on.
fn changed(state: &Value, change: Change, lit: bool) -> Value {
    let lamps: Vec<Value> = kit::array(&state["lights"])
        .iter()
        .map(|lamp| {
            let brightness = kit::number(&lamp["brightness"]).unwrap_or(50.0);
            let raw = kit::number(&lamp["temperature"]).unwrap_or(200.0).clamp(COLDEST, WARMEST);
            let on = lamp["on"] == 1 || lamp["on"] == true;
            let (on, brightness, raw) = match change {
                Change::Toggle => (!lit, brightness, raw),
                Change::Brightness(step) => (on, brightness + step, raw),
                // The lamp rounds, so a step is made on its own scale.
                Change::Warmth(step) => (on, brightness, raw + step / 100.0 * (WARMEST - COLDEST)),
                Change::Preset(brightness, warmth) => (true, brightness, mired(warmth)),
            };
            json!({"on": u8::from(on), "brightness": brightness.clamp(0.0, 100.0).round() as i64, "temperature": raw.clamp(COLDEST, WARMEST).round() as i64})
        })
        .collect();
    json!({"numberOfLights": lamps.len(), "lights": lamps})
}

/// Reads every lamp. Lamps that do not answer are looked for once more, since they may have a
/// new address.
async fn states(ctx: &ExtensionContext, lights: Vec<Light>) -> Result<Vec<(Light, Result<Value, String>)>, String> {
    let ask = |light: Light| async move {
        let state = light.state().await;
        (light, state)
    };
    let mut read = kit::fan_out(lights, 8, ask).await;
    if read.iter().any(|(_, state)| state.is_err()) {
        let again = discover(ctx).await.unwrap_or_default();
        for (light, state) in &mut read {
            let moved = again.iter().find(|new| new.id == light.id && (new.host != light.host || new.port != light.port));
            if let (true, Some(moved)) = (state.is_err(), moved) {
                *light = moved.clone();
                *state = light.state().await;
            }
        }
    }
    Ok(read)
}

fn plural(count: usize) -> String {
    format!("{count} light{}", if count == 1 { "" } else { "s" })
}

fn sentence(change: Change, first: &Value, done: usize, silent: &[String]) -> String {
    let lamp = &first["lights"][0];
    let raw = kit::number(&lamp["temperature"]).unwrap_or(COLDEST);
    let mut said = match change {
        Change::Toggle => format!("Turned {} {}", if lamp["on"] == 1 { "on" } else { "off" }, plural(done)),
        Change::Brightness(_) => format!("Brightness {}%", lamp["brightness"]),
        Change::Warmth(_) => format!("Color temperature {:.0} K", kelvin(raw)),
        Change::Preset(..) => format!("Set {}: {}%, {:.0} K", plural(done), lamp["brightness"], kelvin(raw)),
    };
    if !silent.is_empty() {
        said.push_str(&format!(". Not reached: {}", silent.join(", ")));
    }
    said
}

/// Changes all targeted lamps and says what happened.
async fn apply(ctx: &ExtensionContext, change: Change) -> Result<String, String> {
    let read = states(ctx, targets(ctx).await?).await?;
    let lit = read.iter().find_map(|(_, state)| state.as_ref().ok()).is_some_and(|state| state["lights"][0]["on"] == 1);
    let jobs: Vec<(Light, Option<Value>)> = read.into_iter().map(|(light, state)| (light, state.ok().map(|state| changed(&state, change, lit)))).collect();
    let results = kit::fan_out(jobs, 8, |(light, state)| async move {
        let done = match &state {
            Some(state) => light.set(state).await.is_ok(),
            None => false,
        };
        (light.name, state.filter(|_| done))
    })
    .await;
    let silent: Vec<String> = results.iter().filter(|(_, state)| state.is_none()).map(|(name, _)| name.clone()).collect();
    let done: Vec<&Value> = results.iter().filter_map(|(_, state)| state.as_ref()).collect();
    match done.first() {
        Some(first) => Ok(sentence(change, first, done.len(), &silent)),
        None => Err(format!("Not reached: {}. Check that the lamp has power and is in the same network.", silent.join(", "))),
    }
}

// ---------------------------------------------------------------- presets

fn preset(id: &str, name: &str, icon: &str, brightness: u8, warmth: u8) -> Value {
    json!({"id": id, "name": name, "icon": icon, "brightness": brightness, "temperature": warmth})
}

fn presets(store: &Value) -> Vec<Value> {
    if let Some(saved) = store["presets"].as_array() {
        return saved.clone();
    }
    vec![
        preset("default", "Default", "💡", 20, 50), preset("night", "Night", "🌙", 10, 10), preset("day", "Day", "☀️", 80, 60),
        preset("warm", "Warm", "🔥", 50, 80), preset("cold", "Cold", "❄️", 50, 20),
    ]
}

fn percent(raw: &str) -> Result<u8, String> {
    raw.trim().trim_end_matches('%').trim().parse().ok().filter(|n| *n <= 100).ok_or_else(|| "Enter a whole number from 0 to 100".into())
}

/// The address of a lamp: an IPv4 address or a host name, with a port if it is not the usual one.
fn address(raw: &str) -> Result<(String, u16), String> {
    let wrong = || "Enter an address such as 192.168.1.20".to_owned();
    let raw = raw.trim();
    let (host, port) = match raw.split_once(':') {
        Some((host, port)) => (host, port.parse().ok().filter(|port: &u16| *port > 0).ok_or_else(wrong)?),
        None => (raw, PORT),
    };
    let valid = !host.is_empty() && host.len() <= 253 && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if valid { Ok((host.to_lowercase(), port)) } else { Err(wrong()) }
}

struct Lamps;

impl Lamps {
    async fn add(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (host, port) = address(text(&payload["formValues"], "address")).map_err(|error| kit::invalid(screen, payload, &[("address", error)]))?;
        kit::typed(screen, payload);
        let id = format!("{host}:{port}");
        let light = Light { id: id.clone(), name: id, host, port, manual: true };
        if light.state().await.is_err() {
            return Err(kit::invalid(screen, payload, &[("address", "No Key Light answers at this address".into())]));
        }
        let light = light.named().await;
        let name = light.name.clone();
        update(ctx, move |store| {
            let mut lights = known(store);
            lights.retain(|old| old.host != light.host || old.port != light.port);
            lights.push(light);
            store["lights"] = lights.iter().map(Light::json).collect();
            store["searched"] = json!(Utc::now().timestamp());
            Ok(())
        })
        .await?;
        Ok(After::Done("Light Added".into(), name))
    }

    async fn save_preset(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let name = ui::clean_line(text(form, "name"), 100);
        let icon: String = ui::clean_line(text(form, "icon"), 40);
        let (brightness, warmth) = (percent(text(form, "brightness")), percent(text(form, "temperature")));
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        for (field, value) in [("brightness", &brightness), ("temperature", &warmth)] {
            errors.extend(value.as_ref().err().map(|error| (field, error.clone())));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let old = text(&screen["preset"], "id").to_owned();
        let id = if old.is_empty() { kit::random_hex(8)? } else { old };
        let made = preset(&id, &name, if icon.is_empty() { "💡" } else { &icon }, brightness?, warmth?);
        update(ctx, move |store| {
            let mut all = presets(store);
            match all.iter().position(|preset| preset["id"] == made["id"]) {
                Some(place) => all[place] = made,
                None if all.len() >= kit::ROWS => return Err("There are too many presets".into()),
                None => all.push(made),
            }
            store["presets"] = json!(all);
            Ok(())
        })
        .await?;
        Ok(After::Done("Preset Saved".into(), name))
    }
}

impl App for Lamps {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": payload["command"]})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "configure-target-lights" {
            screen["lights"] = lights(ctx).await?.iter().map(Light::json).collect();
        }
        screen["store"] = sdk::read_store(ctx, STORE).await?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "address" => {
                let submit = view.submit("Add Light", "add", Value::Null);
                let field = kit::field("TextField", "address", "Address", screen, json!(""), json!({"required": true, "placeholder": "192.168.1.20", "info": "The Elgato app shows it in the settings of the lamp"}));
                Page::new("Add Light by Address", kit::form(vec![field], vec![submit]))
            }
            "preset" => preset_form(screen, view),
            "apply-preset" => preset_list(screen, view),
            _ => target_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "all" => {
                update(ctx, |store| {
                    store["mode"] = json!("all");
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Commands Control All Lights".into(), String::new()))
            }
            "select" => {
                let id = data["id"].clone();
                let count = update(ctx, move |store| {
                    let mut chosen = if store["mode"] == "selected" { kit::array(&store["selected"]).to_vec() } else { vec![] };
                    match chosen.iter().position(|known| *known == id) {
                        Some(place) => {
                            chosen.remove(place);
                        }
                        None => chosen.push(id),
                    }
                    let count = chosen.len();
                    store["mode"] = json!("selected");
                    store["selected"] = json!(chosen);
                    Ok(count)
                })
                .await?;
                let said = if count == 0 { "No Light Selected".into() } else { format!("Commands Control {}", plural(count)) };
                Ok(After::Changed(said, String::new()))
            }
            "search" => {
                let count = discover(ctx).await?.len();
                Ok(After::Changed(format!("Found {}", plural(count)), String::new()))
            }
            "forget" => {
                let id = data["id"].clone();
                update(ctx, move |store| {
                    if let Some(lights) = store["lights"].as_array_mut() {
                        lights.retain(|light| light["id"] != id);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Light Removed".into(), text(&data, "name").into()))
            }
            "add" => self.add(ctx, payload, screen).await,
            "save-preset" => self.save_preset(ctx, payload, screen).await,
            "activate" => {
                let value = |name: &str| kit::number(&data[name]).unwrap_or(50.0);
                let said = apply(ctx, Change::Preset(value("brightness"), value("temperature"))).await?;
                Ok(After::Said(text(&data, "name").into(), said))
            }
            "delete-preset" => {
                let name = text(&data, "name").to_owned();
                if !kit::confirm(ctx, "Delete this preset?", &format!("{name} is removed from the list."), "Delete").await? {
                    return Ok(After::Stay);
                }
                let id = data["id"].clone();
                update(ctx, move |store| {
                    let mut all = presets(store);
                    all.retain(|preset| preset["id"] != id);
                    store["presets"] = json!(all);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Preset Deleted".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn target_list(screen: &Value, view: &mut View) -> Page {
    let common = [view.action("Search Again", "search", Value::Null), view.action("Add Light by Address", "push", json!({"kind": "address"}))];
    let lights = kit::array(&screen["lights"]);
    if lights.is_empty() {
        let hint = "Check that the lamp is on and in the same network as this computer. You can also add it by its address.";
        return Page::new("Target Lights", kit::list(vec![ui::empty("List.EmptyView", "No Key Lights Found", hint, &common)], json!({})));
    }
    let store = &screen["store"];
    let every = store["mode"] != "selected";
    let mut actions = vec![view.action("Control All Lights", "all", Value::Null)];
    actions.extend(common.clone());
    let mark = |chosen: bool| if chosen { kit::icon("check-circle", "green") } else { kit::icon("circle", "secondary") };
    let mut rows = vec![Row { id: "all", title: "All Lights", subtitle: "Also lamps that are found later", icon: mark(every), actions, ..Row::default() }.build()];
    for light in lights.iter().take(kit::ROWS) {
        let (id, name) = (text(light, "id"), text(light, "name"));
        let chosen = !every && targeted(store, id);
        let mut actions = vec![view.action(if chosen { "Deselect Light" } else { "Select Light" }, "select", json!({"id": id}))];
        actions.extend(common.clone());
        if light["manual"] == true {
            actions.push(kit::danger(view, "Remove Light", "forget", json!({"id": id, "name": name})));
        }
        let address = format!("{}:{}", text(light, "host"), light["port"]);
        rows.push(Row { id: &format!("light {id}"), title: name, icon: mark(chosen), accessories: vec![kit::note(address)], actions, ..Row::default() }.build());
    }
    Page::new("Target Lights", kit::list(rows, json!({"searchBarPlaceholder": "Search lights"})))
}

fn preset_list(screen: &Value, view: &mut View) -> Page {
    let create = view.action("Create Preset", "push", json!({"kind": "preset", "preset": {}}));
    let mut rows: Vec<Value> = presets(&screen["store"])
        .iter()
        .map(|preset| {
            let (id, name) = (text(preset, "id"), text(preset, "name"));
            let warmth = kit::number(&preset["temperature"]).unwrap_or(50.0);
            let actions = vec![
                view.action("Activate", "activate", preset.clone()),
                view.action("Edit", "push", json!({"kind": "preset", "preset": preset})),
                create.clone(),
                kit::danger(view, "Delete", "delete-preset", json!({"id": id, "name": name})),
            ];
            let accessories = vec![kit::note(format!("{}%", preset["brightness"])), kit::note(format!("{:.0} K", kelvin(mired(warmth))))];
            Row { id, title: name, icon: preset["icon"].clone(), accessories, actions, ..Row::default() }.build()
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Presets", "A preset sets brightness and color temperature together.", &[create]));
    }
    Page::new("Presets", kit::list(rows, json!({"searchBarPlaceholder": "Search presets"})))
}

fn preset_form(screen: &Value, view: &mut View) -> Page {
    let preset = &screen["preset"];
    let edited = !text(preset, "id").is_empty();
    let submit = view.submit("Save Preset", "save-preset", Value::Null);
    let number = |name: &str, default: &str| json!(preset[name].as_u64().map_or_else(|| default.to_owned(), |n| n.to_string()));
    let fields = vec![
        kit::field("TextField", "name", "Name", screen, json!(text(preset, "name")), json!({"required": true})),
        kit::field("TextField", "icon", "Emoji", screen, json!(text(preset, "icon")), json!({"placeholder": "💡"})),
        kit::field("TextField", "brightness", "Brightness", screen, number("brightness", "50"), json!({"required": true, "info": "0 to 100 percent"})),
        kit::field("TextField", "temperature", "Warmth", screen, number("temperature", "50"), json!({"required": true, "info": "0 is the coldest light (7000 K), 100 the warmest (2900 K)"})),
    ];
    Page::new(if edited { "Edit Preset" } else { "Create Preset" }, kit::form(fields, vec![submit]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let change = match command {
        "toggle" => Change::Toggle,
        "increaseBrightness" => Change::Brightness(STEP),
        "decreaseBrightness" => Change::Brightness(-STEP),
        "increaseTemperature" => Change::Warmth(STEP),
        "decreaseTemperature" => Change::Warmth(-STEP),
        "discoverLights" if op == "extension:run-command" => {
            let found = discover(ctx).await?;
            if found.is_empty() {
                return Err(NONE.into());
            }
            let names: Vec<&str> = found.iter().take(5).map(|light| light.name.as_str()).collect();
            return Ok(sdk::no_view(&format!("Found {}: {}", plural(found.len()), names.join(", "))));
        }
        "discoverLights" => return Ok(sdk::unchanged()),
        _ => {
            let mut payload = payload.clone();
            payload["command"] = json!(command);
            return kit::serve(&Lamps, ctx, op, &payload, state).await;
        }
    };
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(sdk::no_view(&apply(ctx, change).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lamp(on: u8, brightness: i64, raw: i64) -> Value {
        json!({"numberOfLights": 1, "lights": [{"on": on, "brightness": brightness, "temperature": raw}]})
    }

    #[test]
    fn changes_stay_on_the_scale() {
        assert_eq!(changed(&lamp(1, 98, 200), Change::Brightness(5.0), true), lamp(1, 100, 200));
        assert_eq!(changed(&lamp(1, 3, 200), Change::Brightness(-5.0), true), lamp(1, 0, 200));
        assert_eq!(changed(&lamp(0, 40, 340), Change::Warmth(5.0), true), lamp(0, 40, 344));
        assert_eq!(changed(&lamp(1, 40, 200), Change::Warmth(-5.0), true), lamp(1, 40, 190));
        assert_eq!(changed(&lamp(1, 40, 200), Change::Toggle, false), lamp(1, 40, 200));
        assert_eq!(changed(&lamp(0, 40, 200), Change::Preset(80.0, 100.0), false), lamp(1, 80, 344));
        assert_eq!(changed(&json!({"lights": [{}]}), Change::Toggle, true)["lights"][0]["on"], 0);
    }

    #[test]
    fn scales_match_the_lamp() {
        assert_eq!((mired(0.0), mired(50.0), mired(500.0)), (143.0, 244.0, 344.0));
        assert_eq!((kelvin(143.0), kelvin(344.0)), (7000.0, 2900.0));
    }

    #[test]
    fn input_is_checked() {
        assert_eq!(address(" 192.168.1.20 "), Ok(("192.168.1.20".into(), 9123)));
        assert_eq!(address("Lamp.local:80"), Ok(("lamp.local".into(), 80)));
        for bad in ["", "a b", "x:0", "x:99999", "http://x", "лампа", "a/b", "::1"] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert_eq!((percent(" 40 % "), percent("0")), (Ok(40), Ok(0)));
        for bad in ["", "101", "-1", "4.5", "много"] {
            assert!(percent(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_empty_selection_controls_nothing() {
        assert!(targeted(&json!({}), "a") && targeted(&json!({"mode": "all", "selected": []}), "a"));
        assert!(!targeted(&json!({"mode": "selected", "selected": []}), "a") && targeted(&json!({"mode": "selected", "selected": ["a"]}), "a"));
        assert!(fresh(&json!({"searched": 100}), 200) && !fresh(&json!({"searched": 100}), 100 + WEEK) && !fresh(&json!({}), 0) && !fresh(&json!({"searched": 100}), 50));
    }

    #[test]
    fn answers_are_sentences() {
        assert_eq!(sentence(Change::Toggle, &lamp(1, 1, 200), 2, &[]), "Turned on 2 lights");
        assert_eq!(sentence(Change::Brightness(5.0), &lamp(1, 45, 200), 1, &["Стол".into()]), "Brightness 45%. Not reached: Стол");
        assert_eq!(sentence(Change::Preset(1.0, 1.0), &lamp(1, 80, 344), 1, &[]), "Set 1 light: 80%, 2900 K");
    }
}
