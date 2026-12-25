//! The profiles of all installed browsers in one list.
use crate::{
    browsers::{self, Browser, Kind, BROWSERS},
    shared::{self, Step},
};
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Browser Profiles";

struct Profile {
    /// What the browser shows.
    label: String,
    /// What the browser is started with: a folder name, or the name of a Firefox profile.
    key: String,
}

/// A text file of at most 32 MB, or nothing.
fn read(path: &Path) -> Option<String> {
    let mut text = vec![];
    fs::File::open(path).ok()?.take(32 * 1024 * 1024).read_to_end(&mut text).ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// The key becomes a folder name and an argument, so it must be neither a path nor a switch.
fn plain(key: &str) -> bool {
    !key.is_empty() && key.len() < 200 && !key.starts_with('-') && !key.contains(['/', '\\', ':', '"']) && key != ".." && !key.chars().any(char::is_control)
}

/// The profiles that a Chromium browser lists in its "Local State" file.
fn chromium(state: &str, exists: impl Fn(&str) -> bool) -> Vec<Profile> {
    let state: Value = serde_json::from_str(state).unwrap_or_default();
    let known = state["profile"]["info_cache"].as_object();
    known
        .into_iter()
        .flatten()
        .filter(|(key, _)| plain(key) && exists(key))
        .map(|(key, about)| {
            let name = shared::show(&about["name"]);
            Profile { label: if name.is_empty() { key.clone() } else { name }, key: key.clone() }
        })
        .collect()
}

/// The profiles of Firefox's `profiles.ini`.
fn firefox(ini: &str) -> Vec<Profile> {
    let (mut found, mut inside) = (vec![], false);
    for line in ini.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line.starts_with("[Profile");
        } else if let Some(name) = line.strip_prefix("Name=").map(str::trim).filter(|name| inside && plain(name)) {
            found.push(Profile { label: name.to_owned(), key: name.to_owned() });
        }
    }
    found
}

fn profiles(browser: &Browser) -> Vec<Profile> {
    let Some(folder) = browser.profiles() else { return vec![] };
    let mut found = match browser.kind {
        Kind::Chromium => {
            read(&folder.join("Local State")).map(|state| chromium(&state, |key| folder.join(key).is_dir())).unwrap_or_default()
        }
        // Three editions share one file, so only the installed ones are listed.
        Kind::Firefox if browser.executable().is_none() => vec![],
        Kind::Firefox => read(&folder.join("profiles.ini")).map(|ini| firefox(&ini)).unwrap_or_default(),
    };
    found.sort_by_cached_key(|profile| (profile.label.to_lowercase(), profile.key.clone()));
    found.truncate(300);
    found
}

/// Whether the browser is in the user's comma-separated list. An empty list allows all.
fn wanted(filter: &str, title: &str, kind: &str) -> bool {
    let (title, mut words) = (title.to_lowercase(), filter.split(',').map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).peekable());
    words.peek().is_none() || words.any(|word| title.contains(&word) || kind.contains(&word))
}

/// Orion makes an app of its own for every profile.
#[cfg(target_os = "macos")]
fn orion() -> Vec<(String, String)> {
    fn search(folder: &Path, depth: usize, found: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten().take(500) {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            match (path.extension().is_some_and(|end| end == "app"), path.file_stem()) {
                (true, Some(name)) => found.push((name.to_string_lossy().into_owned(), path.to_string_lossy().into_owned())),
                _ if depth < 3 => search(&path, depth + 1, found),
                _ => {}
            }
        }
    }
    let mut found = vec![];
    if let Some(home) = browsers::home() {
        search(&home.join("Applications/Orion/Orion Profiles"), 0, &mut found);
    }
    found.sort_by_cached_key(|(name, _)| name.to_lowercase());
    found
}

#[cfg(target_os = "macos")]
async fn open_orion(path: &str) -> CoreResult {
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/open"));
    let done = tokio::time::timeout(std::time::Duration::from_secs(15), command.arg(path).kill_on_drop(true).output()).await;
    match done {
        Ok(Ok(output)) if output.status.success() => Ok(ui::hud("Opening Orion")),
        _ => Err("Orion could not be opened".into()),
    }
}

fn arguments(kind: Kind, key: &str) -> Vec<String> {
    match kind {
        Kind::Chromium => vec![format!("--profile-directory={key}")],
        Kind::Firefox => vec!["-P".into(), key.into()],
    }
}

fn row(view: &mut View, id: &str, label: &str, target: Value, refresh: &str) -> Value {
    let mut actions = vec![view.action("Open Browser", "launch", target)];
    actions.push(view.action("Copy Profile Name", "copy", label));
    actions.push(refresh.to_owned());
    shared::with_icon(shared::row(id, label, "", &[], &actions), "Globe")
}

fn list(state: &mut Value, filter: &str) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut sections = vec![];
    for browser in BROWSERS {
        let kind = if browser.kind == Kind::Chromium { "chromium" } else { "firefox" };
        if !wanted(filter, browser.title, kind) {
            continue;
        }
        let rows: Vec<Value> = profiles(browser)
            .iter()
            .map(|profile| {
                let target = json!({"browser": browser.title, "profile": profile.key, "label": profile.label});
                row(&mut view, &format!("{}/{}", browser.title, profile.key), &profile.label, target, &refresh)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(browser.title, rows));
        }
    }
    #[cfg(target_os = "macos")]
    if wanted(filter, "Orion", "orion") {
        let rows: Vec<Value> =
            orion().into_iter().map(|(name, path)| row(&mut view, &path, &name, json!({"orion": path}), &refresh)).collect();
        if !rows.is_empty() {
            sections.push(ui::section("Orion", rows));
        }
    }
    if sections.is_empty() {
        let settings = view.action("Open Settings", "settings", Value::Null);
        let text = "No profile of the browsers in the filter was found on this computer.";
        return shared::notice(state, view, "No profiles", text, &[refresh, settings]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search for a profile", "actionIds": [refresh]}), sections);
    shared::finish(state, view, TITLE, root)
}

async fn launch(target: &Value) -> CoreResult {
    #[cfg(target_os = "macos")]
    if let Some(path) = target["orion"].as_str() {
        return open_orion(path).await;
    }
    let (title, key) = (ui::text(target, "browser"), ui::text(target, "profile"));
    let browser = BROWSERS.iter().find(|browser| browser.title == title).filter(|_| plain(key)).ok_or("That profile cannot be opened")?;
    let program = browser.executable().ok_or_else(|| format!("{title} is not installed in its usual place"))?;
    browsers::start(browser, &program, arguments(browser.kind, key)).await.map_err(|reason| format!("{title} could not be opened: {reason}"))?;
    Ok(ui::hud(&format!("Opening {}", ui::text(target, "label"))))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({"v": "list"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Other => {
            return match ui::route(state, payload) {
                Some((_, target)) => launch(&target).await,
                None => Err("That action is no longer available".into()),
            }
        }
        Step::Show(_) => {}
    }
    let filter = ui::text(&payload["preferences"], "browsers.filter").to_owned();
    let mut drawn = std::mem::take(state);
    let (kept, view) = tokio::task::spawn_blocking(move || {
        let view = list(&mut drawn, &filter);
        (drawn, view)
    })
    .await
    .map_err(|_| "Reading the profiles was interrupted")?;
    *state = kept;
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(found: Vec<Profile>) -> Vec<String> {
        found.into_iter().map(|profile| format!("{}={}", profile.key, profile.label)).collect()
    }

    #[test]
    fn chromium_profiles_need_a_safe_folder_that_exists() {
        let state = json!({"profile": {"info_cache": {
            "Default": {"name": "Личный 🎉"}, "Profile 2": {}, "Gone": {"name": "x"}, "../up": {"name": "x"}, "--headless": {"name": "x"}, "Profile 3": 7,
        }}});
        assert_eq!(labels(chromium(&state.to_string(), |key| key != "Gone")), ["Default=Личный 🎉", "Profile 2=Profile 2", "Profile 3=Profile 3"]);
        for bad in ["", "{", "[]", "{\"profile\": 3}"] {
            assert!(chromium(bad, |_| true).is_empty());
        }
    }

    #[test]
    fn firefox_profiles_are_only_the_profile_sections() {
        let ini = "\u{feff}[Install1]\r\nName=no\r\n[Profile1]\r\nName=work\r\nPath=Profiles/x\r\n[Profile0]\nName= Дом \n[General]\nName=no\n[Profile2]\nName=--x\n";
        assert_eq!(labels(firefox(ini)), ["work=work", "Дом=Дом"]);
        assert!(firefox("Name=a").is_empty());
    }

    #[test]
    fn the_filter_compares_names_and_families() {
        assert!(wanted("", "Vivaldi", "chromium") && wanted(" , ", "Vivaldi", "chromium"));
        assert!(wanted("Chrome, vival", "Vivaldi", "chromium") && wanted("CHROMIUM", "Vivaldi", "chromium"));
        assert!(!wanted("Chrome,Edge", "Vivaldi", "chromium"));
    }

    #[test]
    fn a_profile_is_one_argument() {
        assert_eq!(arguments(Kind::Chromium, "Profile 2"), ["--profile-directory=Profile 2"]);
        assert_eq!(arguments(Kind::Firefox, "my work"), ["-P", "my work"]);
    }
}
