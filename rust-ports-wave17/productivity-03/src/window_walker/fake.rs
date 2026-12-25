//! Pretend windows for the protocol tests. A test build never lists or touches a real window.
use super::{Act, Screen, Window};
use crate::{fixture, shared::list};
use serde_json::{json, Value};

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub fn windows() -> Result<Vec<Window>, String> {
    let world = fixture::read()?;
    let window = |raw: &Value| Window {
        id: raw["id"].as_i64().unwrap_or(0),
        title: text(&raw["title"]),
        program: text(&raw["program"]),
        path: text(&raw["path"]),
        minimized: raw["minimized"] == true,
        screen: text(&raw["screen"]),
    };
    Ok(list(&world["windows"]).iter().map(window).collect())
}

pub fn screens() -> Result<Vec<Screen>, String> {
    let world = fixture::read()?;
    let screen = |raw: &Value| {
        let number = |place: usize| raw["area"][place].as_i64().unwrap_or(0) as i32;
        Screen { name: text(&raw["name"]), primary: raw["primary"] == true, area: [number(0), number(1), number(2), number(3)] }
    };
    Ok(list(&world["screens"]).iter().map(screen).collect())
}

pub fn icon(path: &str) -> Option<String> {
    (!path.is_empty()).then(|| format!("data:image/png;base64,{path}"))
}

pub fn act(window: &Window, act: Act) -> Result<(), String> {
    let entry = match &act {
        Act::Switch => json!({"do": "switch", "id": window.id}),
        Act::Minimize => json!({"do": "minimize", "id": window.id}),
        Act::Close => json!({"do": "close", "id": window.id}),
        Act::Place { area, maximize } => json!({"do": "place", "id": window.id, "area": area, "maximize": maximize}),
    };
    fixture::act(entry, |world| {
        let Some(windows) = world["windows"].as_array_mut() else { return };
        if act == Act::Close {
            windows.retain(|raw| raw["id"] != window.id);
        }
        for raw in windows.iter_mut().filter(|raw| raw["id"] == window.id) {
            raw["minimized"] = json!(act == Act::Minimize);
        }
    })
}
