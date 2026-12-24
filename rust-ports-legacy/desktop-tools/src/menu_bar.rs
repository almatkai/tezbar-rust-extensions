use crate::{hide, list, row, text, View, ACTION, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[cfg(all(target_os = "macos", not(feature = "fixture-desktop")))]
#[path = "menu_bar_macos.rs"]
mod macos;

const MODES: &[(&str, &str, &str)] = &[
    ("always", "Always", "Hide on the desktop and in full screen"),
    (
        "desktop-only",
        "On Desktop Only",
        "Hide on the desktop and show in full screen",
    ),
    (
        "fullscreen-only",
        "In Full Screen Only",
        "Show on the desktop and hide in full screen",
    ),
    ("never", "Never", "Keep the menu bar visible everywhere"),
];

#[derive(Clone, Copy)]
pub enum Request {
    Read,
    Apply(usize),
    Toggle(usize, usize),
}

impl Request {
    fn target(self, current: usize) -> Option<usize> {
        match self {
            Self::Read => None,
            Self::Apply(mode) => Some(mode),
            Self::Toggle(first, second) => Some(if current == first { second } else { first }),
        }
    }
}

fn preference(value: &Value, default: usize) -> Result<usize, String> {
    if value.is_null() {
        return Ok(default);
    }
    ["always", "ondesk", "infull", "never"]
        .iter()
        .position(|&name| value.as_str() == Some(name))
        .ok_or_else(|| "Choose valid menu bar modes in preferences".into())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command == "toggle" {
        if operation == REFRESH
            || text(payload, "launchType") == "background"
            || text(&payload["launchContext"], "launchType") == "background"
        {
            let current = execute(ctx, Request::Read)?;
            return Ok(sdk::no_view(&format!("Current: {}", MODES[current].1)));
        }
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let prefs = &state["preferences"];
        let first = preference(&prefs["optionOne"], 0)?;
        let second = preference(&prefs["optionTwo"], 2)?;
        if prefs["closeWindow"] == true {
            hide(ctx).await?;
        }
        let mode = execute(ctx, Request::Toggle(first, second))?;
        return Ok(sdk::no_view(&format!("Current: {}", MODES[mode].1)));
    }
    match operation {
        RUN | REFRESH => state["current"] = json!(execute(ctx, Request::Read)?),
        ACTION => {
            let mode = route["value"]
                .as_u64()
                .filter(|n| *n < MODES.len() as u64)
                .ok_or("Unknown menu bar mode")? as usize;
            let applied = execute(ctx, Request::Apply(mode))?;
            state["current"] = json!(applied);
            if state["preferences"]["closeWindow"] == true {
                hide(ctx).await?;
            }
        }
        _ => (),
    }
    let current = state["current"]
        .as_u64()
        .ok_or("Menu bar status is unavailable")? as usize;
    let query = text(state, "query").to_owned();
    let folded = query.to_lowercase();
    let mut view = View::default();
    let rows = MODES
        .iter()
        .enumerate()
        .filter_map(|(idx, &(key, label, description))| {
            if !label.to_lowercase().contains(&folded) && !key.contains(&folded) {
                return None;
            }
            let text = if idx == current {
                format!("Current / {description}")
            } else {
                description.to_owned()
            };
            Some(row(
                key,
                label,
                &text,
                vec![view.action(&format!("Set {label}"), "apply", json!(idx))],
            ))
        })
        .collect();
    let root = list("Choose a menu bar mode", &query, rows);
    Ok(view.finish(state, "Set Menu Bar Mode", root))
}

#[cfg(all(target_os = "macos", not(feature = "fixture-desktop")))]
fn execute(_: &ExtensionContext, request: Request) -> Result<usize, String> {
    macos::execute(request)
}

#[cfg(feature = "fixture-desktop")]
fn execute(ctx: &ExtensionContext, request: Request) -> Result<usize, String> {
    use std::fs;
    let path = ctx.paths.data_dir.join("menu-bar-mode.fixture");
    let current = fs::read_to_string(&path)
        .map_err(|error| format!("Menu bar fixture: {error}"))?
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|n| *n < MODES.len())
        .ok_or("Invalid fixture mode")?;
    let Some(target) = request.target(current) else {
        return Ok(current);
    };
    fs::write(path, target.to_string()).map_err(|error| error.to_string())?;
    Ok(target)
}

#[cfg(all(not(target_os = "macos"), not(feature = "fixture-desktop")))]
fn execute(_: &ExtensionContext, request: Request) -> Result<usize, String> {
    let _ = request.target(0);
    Err("Toggle Menu Bar requires macOS".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toggles_to_first_from_an_unrelated_mode() {
        let request = Request::Toggle(0, 2);
        assert_eq!(request.target(0), Some(2));
        assert_eq!(request.target(2), Some(0));
        assert_eq!(request.target(3), Some(0));
        assert_eq!(Request::Read.target(3), None);
        assert_eq!(preference(&json!("ondesk"), 0).unwrap(), 1);
        assert_eq!(preference(&Value::Null, 2).unwrap(), 2);
        assert!(preference(&json!("wrong"), 2).is_err());
    }
}
