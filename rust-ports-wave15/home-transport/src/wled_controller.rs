//! WLED light strips on the user's own network, by their JSON API.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "wled";
const MOST: usize = 50;

const PRESETS: [(&str, &str); 12] = [
    ("Red", "#ff0000"), ("Orange", "#ff7a00"), ("Yellow", "#ffd000"), ("Green", "#00ff00"), ("Mint", "#40ffb0"), ("Cyan", "#00ffff"),
    ("Blue", "#0000ff"), ("Violet", "#7a00ff"), ("Magenta", "#ff00ff"), ("Pink", "#ff5fa2"), ("Warm White", "#ffb46b"), ("White", "#ffffff"),
];
const LEVELS: [(&str, u8); 4] = [("100%", 255), ("75%", 191), ("50%", 127), ("25%", 64)];

struct Wled {
    kind: &'static str,
}

// ---------------------------------------------------------------- input

/// Host and optional port of a device, from what the user typed.
fn host(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.strip_prefix("http://").unwrap_or(raw).trim_end_matches('/');
    if raw.is_empty() || raw.len() > 253 || raw.contains(['/', '@', '?', '#', '\\', ' ']) {
        return None;
    }
    let url = url::Url::parse(&format!("http://{raw}")).ok()?;
    let name = url.host_str().filter(|name| !name.is_empty())?;
    Some(url.port().map_or_else(|| name.to_owned(), |port| format!("{name}:{port}")))
}

/// "#f80", "ff8800" or "255, 136, 0".
fn color(raw: &str) -> Option<[u8; 3]> {
    let raw = raw.trim();
    let parts: Vec<&str> = raw.split([',', ' ']).filter(|part| !part.is_empty()).collect();
    if let [red, green, blue] = parts[..] {
        return Some([red.parse().ok()?, green.parse().ok()?, blue.parse().ok()?]);
    }
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_owned(),
        _ => return None,
    };
    let part = |at: usize| u8::from_str_radix(full.get(at..at + 2)?, 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

fn hex([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

fn typed<'a>(payload: &'a Value, name: &str) -> &'a str {
    text(&payload["formValues"], name).trim()
}

// ---------------------------------------------------------------- the devices

async fn ask(device: &Value, path: &str) -> Result<Value, String> {
    let request = Request::get(format!("http://{}{path}", text(device, "ip"))).allow_http().timeout(4);
    request.json().await.map_err(|_| unreachable_text(device))
}

fn unreachable_text(device: &Value) -> String {
    format!("“{}” did not answer. Check that it has power and is in this network.", text(device, "name"))
}

/// Sends a new state once.
async fn tell(device: &Value, state: Value) -> Result<(), String> {
    let request = Request::post(format!("http://{}/json/state", text(device, "ip")), state).allow_http().timeout(6);
    match request.send().await {
        Ok(reply) if reply.ok() => Ok(()),
        Ok(reply) => Err(format!("“{}” refused the change (HTTP {}).", text(device, "name"), reply.status)),
        Err(_) => Err(unreachable_text(device)),
    }
}

/// The part of a state that a scene keeps.
fn snapshot(state: &Value) -> Value {
    let first = &state["seg"][0];
    let mut segment = json!({"id": 0});
    for key in ["col", "fx", "sx", "ix", "pal"] {
        if !first[key].is_null() {
            segment[key] = first[key].clone();
        }
    }
    json!({"on": state["on"] == true, "bri": state["bri"].as_u64().unwrap_or(0).min(255), "seg": [segment]})
}

fn percent(bri: &Value) -> String {
    format!("{:.0}%", bri.as_f64().unwrap_or(0.0) / 2.55)
}

async fn saved(ctx: &ExtensionContext) -> Result<Value, Fault> {
    Ok(sdk::read_store(ctx, STORE).await?)
}

async fn change<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static) -> Result<T, Fault> {
    Ok(kit::change(ctx, STORE, work).await?)
}

fn list_mut<'a>(store: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, String> {
    if !store[key].is_array() {
        store[key] = json!([]);
    }
    store[key].as_array_mut().ok_or_else(|| "The saved list is damaged".into())
}

fn position(list: &[Value], id: &str) -> Result<usize, String> {
    list.iter().position(|entry| text(entry, "id") == id).ok_or_else(|| "This entry no longer exists. Refresh the list.".into())
}

/// Moves a scene past its neighbour of the same group.
fn shift(scenes: &mut [Value], id: &str, up: bool) -> Result<bool, String> {
    let at = position(scenes, id)?;
    let group = scenes[at]["pinned"] == true;
    let same = |index: &usize| (scenes[*index]["pinned"] == true) == group;
    let other = if up { (0..at).rev().find(same) } else { (at + 1..scenes.len()).find(same) };
    if let Some(other) = other {
        scenes.swap(at, other);
    }
    Ok(other.is_some())
}

// ---------------------------------------------------------------- screens

fn devices(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let add = view.action("Add Device", "push", json!({"kind": "add"}));
    let rows: Vec<Value> = kit::array(&screen["devices"])
        .iter()
        .map(|device| {
            let state = &device["state"];
            let on = state["on"] == true;
            let actions = vec![
                view.action("Turn On or Off", "toggle", device.clone()),
                view.action("Set Color", "push", json!({"kind": "colors", "device": device})),
                view.action("Set Effect", "push", json!({"kind": "effects", "device": device})),
                view.action("Set Brightness", "push", json!({"kind": "brightness", "device": device})),
                add.clone(),
                refresh.clone(),
                kit::copy(view, "Copy Address", text(device, "ip"), "Address Copied"),
                kit::danger(view, "Delete Device", "delete", device.clone()),
            ];
            let tag = match state.is_object() {
                false => kit::tag("Not reachable", "red"),
                true if on => kit::tag(format!("On, {}", percent(&state["bri"])), "green"),
                true => kit::tag("Off", "gray"),
            };
            let tint = color_of(state).filter(|_| on).map_or_else(|| "gray".to_owned(), hex);
            Row { id: text(device, "id"), title: text(device, "name"), subtitle: text(device, "ip"), icon: kit::icon("circle", &tint), accessories: vec![tag], actions, ..Row::default() }.build()
        })
        .collect();
    if rows.is_empty() {
        let nothing = ui::empty("List.EmptyView", "No Devices Yet", "Add a WLED device with its address in your network.", &[add]);
        return Page::new("WLED Devices", kit::list(vec![nothing], json!({})));
    }
    Page::new("WLED Devices", kit::list(rows, json!({"searchBarPlaceholder": "Filter devices"})))
}

fn color_of(state: &Value) -> Option<[u8; 3]> {
    let first = kit::array(&state["seg"][0]["col"][0]);
    let part = |index: usize| first.get(index)?.as_u64().and_then(|n| u8::try_from(n).ok());
    Some([part(0)?, part(1)?, part(2)?])
}

fn colors(screen: &Value, view: &mut View) -> Page {
    let device = &screen["device"];
    let own = view.action("Enter a Color", "push", json!({"kind": "color", "device": device}));
    let mut rows: Vec<Value> = PRESETS
        .iter()
        .map(|(name, code)| {
            let actions = vec![view.action("Set Color", "color", json!({"name": name, "color": code})), own.clone()];
            Row { id: code, title: name, subtitle: code, icon: kit::icon("circle", code), actions, ..Row::default() }.build()
        })
        .collect();
    rows.push(Row { id: "custom", title: "Other Color", subtitle: "Hexadecimal or RGB", icon: kit::icon("plus", "gray"), actions: vec![own], ..Row::default() }.build());
    Page::new(format!("Color of {}", text(device, "name")), kit::list(rows, json!({"searchBarPlaceholder": "Filter colors"})))
}

fn effects(screen: &Value, view: &mut View) -> Page {
    let current = &screen["current"];
    let refresh = kit::refresh(view);
    let rows: Vec<Value> = kit::array(&screen["effects"])
        .iter()
        .map(|effect| {
            let (index, name) = (&effect["index"], text(effect, "name"));
            let actions = vec![view.action("Set Effect", "effect", effect.clone()), refresh.clone()];
            Row { id: &index.to_string(), title: name, icon: kit::icon("star", "blue"), accessories: vec![if index == current { kit::tag("Active", "green") } else { Value::Null }], actions, ..Row::default() }.build()
        })
        .collect();
    let children = if rows.is_empty() { vec![ui::empty("List.EmptyView", "No Effects", "The device lists no effects.", &[refresh])] } else { rows };
    Page::new(format!("Effect of {}", text(&screen["device"], "name")), kit::list(children, json!({"searchBarPlaceholder": "Filter effects"})))
}

fn brightness(screen: &Value, view: &mut View) -> Page {
    let device = &screen["device"];
    let own = view.action("Enter a Value", "push", json!({"kind": "level", "device": device}));
    let mut rows: Vec<Value> = LEVELS
        .iter()
        .map(|(name, level)| {
            let actions = vec![view.action("Set Brightness", "brightness", *level), own.clone()];
            Row { id: name, title: name, subtitle: &format!("{level} of 255"), icon: kit::icon("circle", "yellow"), actions, ..Row::default() }.build()
        })
        .collect();
    rows.push(Row { id: "custom", title: "Other Value", subtitle: "0 to 255", icon: kit::icon("plus", "gray"), actions: vec![own], ..Row::default() }.build());
    Page::new(format!("Brightness of {}", text(device, "name")), kit::list(rows, json!({})))
}

fn scene_form(screen: &Value, view: &mut View) -> Page {
    let devices = kit::array(&screen["devices"]);
    if devices.is_empty() {
        let refresh = kit::refresh(view);
        let nothing = ui::empty("List.EmptyView", "No Devices Yet", "Add a device with the command Control WLED Devices first.", &[refresh]);
        return Page::new("New Scene", kit::list(vec![nothing], json!({})));
    }
    let save = view.submit("Save Scene", "create", Value::Null);
    let mut fields = vec![
        kit::describe("New Scene", "Saves how the chosen devices are lit right now."),
        kit::field("TextField", "name", "Name", screen, json!(""), json!({"required": true, "placeholder": "Movie night"})),
        kit::field("TextField", "description", "Description", screen, json!(""), json!({})),
    ];
    fields.extend(devices.iter().enumerate().map(|(index, device)| {
        let title = if index == 0 { "Devices" } else { "" };
        kit::field("Checkbox", &format!("device_{}", text(device, "ip")), title, screen, json!(true), json!({"label": format!("{} ({})", text(device, "name"), text(device, "ip"))}))
    }));
    Page::new("New Scene", kit::form(fields, vec![save]))
}

fn lit(state: &Value) -> String {
    if state["on"] != true {
        return "Off".into();
    }
    let color = color_of(state).map_or_else(String::new, |rgb| format!(", {}", hex(rgb)));
    format!("{}{color}, effect {}", percent(&state["bri"]), state["seg"][0]["fx"].as_u64().unwrap_or(0))
}

fn scenes(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let all = kit::array(&screen["scenes"]);
    if all.is_empty() {
        let nothing = ui::empty("List.EmptyView", "No Scenes Yet", "Save one with the command Create WLED Scene.", &[refresh]);
        return Page::new("WLED Scenes", kit::list(vec![nothing], json!({})));
    }
    let mut row = |scene: &Value| {
        let id = text(scene, "id");
        let count = kit::array(&scene["devices"]).len();
        let pinned = scene["pinned"] == true;
        let actions = vec![
            view.action("Apply Scene", "apply", id),
            view.action("Show Details", "push", json!({"kind": "scene", "id": id})),
            view.action(if pinned { "Unpin Scene" } else { "Pin Scene" }, "pin", id),
            view.action("Move Up", "move", json!({"id": id, "up": true})),
            view.action("Move Down", "move", json!({"id": id, "up": false})),
            view.action("Edit Scene", "push", json!({"kind": "edit", "id": id})),
            refresh.clone(),
            kit::danger(view, "Delete Scene", "delete-scene", json!({"id": id, "name": text(scene, "name")})),
        ];
        let names = if count == 1 { "1 device".to_owned() } else { format!("{count} devices") };
        Row { id, title: text(scene, "name"), subtitle: text(scene, "description"), icon: kit::icon("star", if pinned { "yellow" } else { "gray" }), accessories: vec![kit::note(names)], actions, ..Row::default() }.build()
    };
    let (pinned, others): (Vec<&Value>, Vec<&Value>) = all.iter().partition(|scene| scene["pinned"] == true);
    let mut sections = vec![];
    for (title, group) in [("Pinned", pinned), ("Scenes", others)] {
        if !group.is_empty() {
            let rows = group.into_iter().map(&mut row).collect();
            sections.push(ui::section(title, rows));
        }
    }
    Page::new("WLED Scenes", kit::list(sections, json!({"searchBarPlaceholder": "Filter scenes"})))
}

impl App for Wled {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.kind})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let store = saved(ctx).await?;
        match text(screen, "kind") {
            "devices" => {
                let known = kit::array(&store["devices"]).to_vec();
                screen["devices"] = kit::fan_out(known, 8, |mut device| async move {
                    device["state"] = ask(&device, "/json/state").await.unwrap_or_default();
                    device
                })
                .await
                .into();
            }
            "create" => screen["devices"] = store["devices"].clone(),
            "color" => screen["last"] = store["color"].clone(),
            "effects" => {
                let device = screen["device"].clone();
                let (names, state) = tokio::join!(ask(&device, "/json/eff"), ask(&device, "/json/state"));
                screen["current"] = state?["seg"][0]["fx"].clone();
                screen["effects"] = kit::array(&names?)
                    .iter()
                    .enumerate()
                    .map(|(index, name)| json!({"index": index, "name": kit::show(name)}))
                    // Numbers without an effect behind them.
                    .filter(|effect| !["", "-", "RSVD"].contains(&text(effect, "name")))
                    .collect();
            }
            "scenes" => screen["scenes"] = store["scenes"].clone(),
            "scene" | "edit" => {
                let scenes = kit::array(&store["scenes"]);
                screen["scene"] = scenes[position(scenes, text(screen, "id"))?].clone();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "add" => {
                let save = view.submit("Add Device", "add", Value::Null);
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({"required": true, "placeholder": "Desk strip"})),
                    kit::field("TextField", "ip", "Address", screen, json!(""), json!({"required": true, "placeholder": "192.168.1.50 or wled-desk.local"})),
                    kit::field("Checkbox", "test", "", screen, json!(true), json!({"label": "Check the connection first"})),
                ];
                Page::new("Add Device", kit::form(fields, vec![save]))
            }
            "colors" => colors(screen, view),
            "color" => {
                let save = view.submit("Set Color", "own-color", Value::Null);
                let last = screen["last"].as_str().unwrap_or("#ff8800");
                let field = kit::field("TextField", "color", "Color", screen, json!(last), json!({"required": true, "info": "#ff8800 or 255, 136, 0"}));
                Page::new("Other Color", kit::form(vec![field], vec![save]))
            }
            "effects" => effects(screen, view),
            "brightness" => brightness(screen, view),
            "level" => {
                let save = view.submit("Set Brightness", "level", Value::Null);
                let field = kit::field("TextField", "level", "Brightness", screen, json!("128"), json!({"required": true, "info": "0 is off, 255 is brightest"}));
                Page::new("Other Brightness", kit::form(vec![field], vec![save]))
            }
            "create" => scene_form(screen, view),
            "scenes" => scenes(screen, view),
            "scene" => {
                let scene = &screen["scene"];
                let apply = view.action("Apply Scene", "apply", text(scene, "id"));
                let facts: Vec<(&str, String)> = kit::array(&scene["devices"]).iter().map(|device| (text(device, "name"), lit(&device["state"]))).collect();
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(scene, "name")), ui::escape_markdown(text(scene, "description")));
                Page::new(text(scene, "name"), kit::detail(&markdown, &facts, vec![apply]))
            }
            "edit" => {
                let scene = &screen["scene"];
                let save = view.submit("Save Scene", "edit", Value::Null);
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, scene["name"].clone(), json!({"required": true})),
                    kit::field("TextField", "description", "Description", screen, scene["description"].clone(), json!({})),
                ];
                Page::new("Edit Scene", kit::form(fields, vec![save]))
            }
            _ => devices(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let device = screen["device"].clone();
        let name = text(&device, "name").to_owned();
        let id = data.as_str().or(data["id"].as_str()).unwrap_or_default().to_owned();
        match verb {
            "toggle" => {
                let on = ask(&data, "/json/state").await?["on"] == true;
                tell(&data, json!({"on": !on})).await?;
                Ok(After::Changed(if on { "Turned Off" } else { "Turned On" }.into(), text(&data, "name").into()))
            }
            "color" => {
                let rgb = color(text(&data, "color")).ok_or("Unknown color")?;
                tell(&device, json!({"on": true, "seg": {"col": [rgb]}})).await?;
                Ok(After::Changed(format!("{name} Is {}", text(&data, "name")), String::new()))
            }
            "own-color" => {
                let Some(rgb) = color(typed(payload, "color")) else {
                    return Err(kit::invalid(screen, payload, &[("color", "Enter a color such as #ff8800 or 255, 136, 0".into())]));
                };
                kit::typed(screen, payload);
                tell(&device, json!({"on": true, "seg": {"col": [rgb]}})).await?;
                let kept = hex(rgb);
                change(ctx, move |store| {
                    store["color"] = json!(kept);
                    Ok(())
                })
                .await?;
                Ok(After::Done(format!("{name} Is {}", hex(rgb)), String::new()))
            }
            "effect" => {
                tell(&device, json!({"on": true, "seg": {"fx": data["index"]}})).await?;
                Ok(After::Changed("Effect Set".into(), text(&data, "name").into()))
            }
            "brightness" | "level" => {
                let level = data.as_u64().map(|n| n.to_string()).unwrap_or_else(|| typed(payload, "level").to_owned());
                let Ok(level) = level.parse::<u8>() else {
                    return Err(kit::invalid(screen, payload, &[("level", "Enter a whole number from 0 to 255".into())]));
                };
                if verb == "level" {
                    kit::typed(screen, payload);
                }
                tell(&device, if level == 0 { json!({"on": false}) } else { json!({"on": true, "bri": level}) }).await?;
                let said = format!("{name} at {}", percent(&json!(level)));
                Ok(if verb == "level" { After::Done(said, String::new()) } else { After::Changed(said, String::new()) })
            }
            "add" => self.add(ctx, payload, screen).await,
            "delete" => {
                if !kit::confirm(ctx, &format!("Delete “{}”?", text(&data, "name")), "It is removed from this list. The device itself does not change.", "Delete Device").await? {
                    return Ok(After::Stay);
                }
                change(ctx, move |store| {
                    list_mut(store, "devices")?.retain(|device| text(device, "id") != id);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Device Deleted".into(), text(&data, "name").into()))
            }
            "create" => create(ctx, payload, screen).await,
            "apply" => apply(ctx, &id).await,
            "pin" => {
                let pinned = change(ctx, move |store| {
                    let scenes = list_mut(store, "scenes")?;
                    let at = position(scenes, &id)?;
                    scenes[at]["pinned"] = json!(scenes[at]["pinned"] != true);
                    Ok(scenes[at]["pinned"] == true)
                })
                .await?;
                Ok(After::Changed(if pinned { "Scene Pinned" } else { "Scene Unpinned" }.into(), String::new()))
            }
            "move" => {
                let up = data["up"] == true;
                let moved = change(ctx, move |store| shift(list_mut(store, "scenes")?, &id, up)).await?;
                Ok(if moved { After::Reload } else { After::Stay })
            }
            "edit" => {
                let title = ui::clean_line(typed(payload, "name"), 100);
                if title.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
                }
                let (id, description) = (text(screen, "id").to_owned(), ui::clean_line(typed(payload, "description"), 300));
                change(ctx, move |store| {
                    let scenes = list_mut(store, "scenes")?;
                    let at = position(scenes, &id)?;
                    scenes[at]["name"] = json!(title);
                    scenes[at]["description"] = json!(description);
                    Ok(())
                })
                .await?;
                Ok(After::Done("Scene Saved".into(), String::new()))
            }
            "delete-scene" => {
                if !kit::confirm(ctx, &format!("Delete the Scene “{}”?", text(&data, "name")), "This cannot be undone.", "Delete Scene").await? {
                    return Ok(After::Stay);
                }
                change(ctx, move |store| {
                    list_mut(store, "scenes")?.retain(|scene| text(scene, "id") != id);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Scene Deleted".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Wled {
    async fn add(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = ui::clean_line(typed(payload, "name"), 100);
        let known = saved(ctx).await?;
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        let ip = host(typed(payload, "ip"));
        match &ip {
            None => errors.push(("ip", "Enter an address such as 192.168.1.50".to_owned())),
            Some(ip) if kit::array(&known["devices"]).iter().any(|device| text(device, "ip") == ip) => errors.push(("ip", "This device is already in the list".to_owned())),
            Some(_) if kit::array(&known["devices"]).len() >= MOST => errors.push(("ip", format!("The list is full with {MOST} devices"))),
            Some(_) => {}
        }
        let Some(ip) = ip.filter(|_| errors.is_empty()) else { return Err(kit::invalid(screen, payload, &errors)) };
        kit::typed(screen, payload);
        let device = json!({"id": kit::random_hex(8)?, "name": name, "ip": ip});
        if payload["formValues"]["test"] != false && ask(&device, "/json/info").await.is_err() {
            let question = "No WLED device answers at this address right now.";
            if !kit::confirm(ctx, "Add the Device Anyway?", question, "Add Anyway").await? {
                return Ok(After::Redraw);
            }
        }
        change(ctx, move |store| {
            list_mut(store, "devices")?.push(device);
            Ok(())
        })
        .await?;
        Ok(After::Done("Device Added".into(), name))
    }
}

async fn create(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let name = ui::clean_line(typed(payload, "name"), 100);
    let chosen: Vec<Value> = kit::array(&screen["devices"])
        .iter()
        .filter(|device| payload["formValues"][format!("device_{}", text(device, "ip"))] == true)
        .cloned()
        .collect();
    if name.is_empty() {
        return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
    }
    if chosen.is_empty() {
        kit::typed(screen, payload);
        return Err(Fault::titled("Choose a Device", "A scene needs at least one device."));
    }
    kit::typed(screen, payload);
    let mut kept = vec![];
    for result in kit::fan_out(chosen, 8, |mut device| async move {
        let state = ask(&device, "/json/state").await?;
        device["state"] = snapshot(&state);
        Ok::<_, String>(device)
    })
    .await
    {
        // A scene with a gap would surprise later, so nothing is saved then.
        kept.push(result.map_err(|error| Fault::titled("Scene Not Saved", error))?);
    }
    let scene = json!({"id": kit::random_hex(8)?, "name": name, "description": ui::clean_line(typed(payload, "description"), 300), "pinned": false, "devices": kept});
    change(ctx, move |store| {
        let scenes = list_mut(store, "scenes")?;
        if scenes.len() >= kit::ROWS {
            return Err(format!("There are already {} scenes. Delete one first.", kit::ROWS));
        }
        scenes.push(scene);
        Ok(())
    })
    .await?;
    screen["values"] = Value::Null;
    Ok(After::Changed("Scene Saved".into(), name))
}

async fn apply(ctx: &ExtensionContext, id: &str) -> Result<After, Fault> {
    let store = saved(ctx).await?;
    let scenes = kit::array(&store["scenes"]);
    let scene = &scenes[position(scenes, id)?];
    let jobs = kit::array(&scene["devices"]).to_vec();
    let all = jobs.len();
    let results = kit::fan_out(jobs, 8, |device| async move { tell(&device, device["state"].clone()).await }).await;
    let errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    match errors.first() {
        None => Ok(After::Said("Scene Applied".into(), text(scene, "name").into())),
        Some(first) => {
            let title = if errors.len() == all { "Scene Not Applied".to_owned() } else { format!("Applied to {} of {all} Devices", all - errors.len()) };
            Err(Fault::titled(&title, first.clone()))
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = match command {
        "create-scene" => "create",
        "set-scene" => "scenes",
        _ => "devices",
    };
    kit::serve(&Wled { kind }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_a_host_and_nothing_else() {
        assert_eq!(host(" 192.168.1.50 "), Some("192.168.1.50".into()));
        assert_eq!(host("http://wled.local:8080/"), Some("wled.local:8080".into()));
        for bad in ["", "http://", "https://a.b", "a b", "a/../b", "u:p@a", "1.2.3.4:99999", "a?x", "\u{202e}"] {
            assert_eq!(host(bad), None, "{bad}");
        }
    }

    #[test]
    fn colors_in_three_notations() {
        assert_eq!(color("#f80"), Some([255, 136, 0]));
        assert_eq!(color("FF8800"), Some([255, 136, 0]));
        assert_eq!(color("255, 136,0"), Some([255, 136, 0]));
        for bad in ["", "#", "#12345", "256,0,0", "1,2", "цвет🙂", "красный"] {
            assert_eq!(color(bad), None, "{bad}");
        }
        assert!(PRESETS.iter().all(|(_, code)| color(code).map(hex).as_deref() == Some(*code)));
    }

    #[test]
    fn a_scene_keeps_only_the_light() {
        let state = json!({"on": true, "bri": 300, "ps": 4, "seg": [{"id": 3, "col": [[1, 2, 3], [0, 0, 0]], "fx": 9, "sx": 1, "ix": 2, "pal": 5, "len": 60}]});
        let kept = snapshot(&state);
        assert_eq!(kept, json!({"on": true, "bri": 255, "seg": [{"id": 0, "col": [[1, 2, 3], [0, 0, 0]], "fx": 9, "sx": 1, "ix": 2, "pal": 5}]}));
        assert_eq!(lit(&kept), "100%, #010203, effect 9");
        assert_eq!(snapshot(&json!(null)), json!({"on": false, "bri": 0, "seg": [{"id": 0}]}));
    }

    #[test]
    fn scenes_move_within_their_group() {
        let mut scenes = vec![json!({"id": "a"}), json!({"id": "p", "pinned": true}), json!({"id": "b"})];
        assert_eq!(shift(&mut scenes, "b", true), Ok(true));
        assert_eq!(scenes.iter().map(|s| text(s, "id")).collect::<Vec<_>>(), ["b", "p", "a"]);
        assert_eq!(shift(&mut scenes, "p", true), Ok(false));
        assert!(shift(&mut scenes, "gone", true).is_err());
    }
}
