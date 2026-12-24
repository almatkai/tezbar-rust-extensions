use crate::{
    checked, hide_window, list, pop_to_root, row, run_osascript, section, show_window, text, View,
    ACTION, REFRESH, RUN,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

pub const COMMANDS: &[&str] = &[
    "all-shortcuts",
    "app-shortcuts",
    "web-shortcuts",
    "current-app",
];
const FAVORITES: &str = "shortcut-favorites";
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct App {
    name: String,
    slug: String,
    bundle_id: Option<String>,
    hostname: Option<String>,
}

#[derive(Deserialize)]
struct AppIndex {
    apps: Vec<App>,
}

#[derive(Deserialize, Serialize)]
struct Collection {
    #[serde(flatten)]
    app: App,
    keymaps: Vec<Keymap>,
}

#[derive(Deserialize, Serialize)]
struct Keymap {
    title: String,
    platforms: Option<Vec<String>>,
    sections: Vec<Section>,
}

#[derive(Deserialize, Serialize)]
struct Section {
    title: String,
    shortcuts: Vec<Shortcut>,
}

#[derive(Deserialize, Serialize)]
struct Shortcut {
    title: String,
    key: Option<String>,
    comment: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyCodes {
    key_codes: Vec<(String, String)>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    bundle_id: String,
    url: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Chord {
    key_code: u8,
    modifiers: Vec<&'static str>,
}

pub struct ShortcutsService {
    client: reqwest::Client,
}

impl Default for ShortcutsService {
    fn default() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("valid catalog client configuration"),
        }
    }
}

impl ShortcutsService {
    async fn fetch<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        #[cfg(feature = "fixture")]
        if crate::fixture_mode() {
            let root = std::env::var_os("TEZBAR_SHORTCUTS_CATALOG")
                .ok_or("Missing synthetic shortcuts catalog")?;
            let data = std::fs::read(std::path::Path::new(&root).join(path))
                .map_err(|e| format!("Cannot read synthetic catalog: {e}"))?;
            return serde_json::from_slice(&data).map_err(|e| format!("Invalid catalog: {e}"));
        }
        let mut response = self
            .client
            .get(format!("https://hotkys.com/data/{path}"))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| format!("Unable to load Hotkys catalog: {e}"))?;
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            if data.len() + chunk.len() > MAX_CATALOG_BYTES {
                return Err("Hotkys catalog response is too large".into());
            }
            data.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&data).map_err(|e| format!("Invalid Hotkys catalog: {e}"))
    }

    async fn load_collection(&self, state: &mut Value, app: &App) -> Result<(), String> {
        if app.slug.is_empty()
            || !app
                .slug
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("Invalid catalog application slug".into());
        }
        let path = format!("macos/{}.json", app.slug);
        let (mut collection, codes): (Collection, KeyCodes) =
            tokio::try_join!(self.fetch(&path), self.fetch("key-codes.json"))?;
        if collection.app.slug != app.slug {
            return Err("Shortcut collection identity changed".into());
        }
        collection.keymaps.retain(|keymap| {
            keymap
                .platforms
                .as_ref()
                .is_none_or(|platforms| platforms.iter().any(|p| p == "macos"))
        });
        let target = if state["target"].is_object() {
            state["target"].clone()
        } else if app.hostname.is_none() {
            app.bundle_id
                .as_deref()
                .filter(|id| valid_bundle(id))
                .map_or(Value::Null, |id| {
                    json!(Target {
                        bundle_id: id.into(),
                        url: None
                    })
                })
        } else {
            Value::Null
        };
        state["executionTarget"] = target;
        state["collection"] = json!(collection);
        state["codes"] = json!(codes.key_codes.into_iter().collect::<HashMap<_, _>>());
        state["listQuery"] = state["query"].clone();
        state["query"] = json!("");
        state["keymap"] = json!("");
        Ok(())
    }

    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
        route: &Value,
    ) -> CoreResult {
        if !cfg!(target_os = "macos") {
            return Err("This Shortcuts Search worker requires macOS".into());
        }
        if command == "current-app" {
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            let id = capture_frontmost(ctx).await?;
            checked(
                sdk::copy(ctx, &id).await?,
                "Could not copy the current bundle ID",
            )?;
            return Ok(sdk::no_view(&format!("Copied bundle ID {id}")));
        }
        if operation == RUN {
            if command != "all-shortcuts" {
                let bundle_id = capture_frontmost(ctx).await?;
                let url = if command == "web-shortcuts" {
                    Some(active_url(&bundle_id).await?)
                } else {
                    None
                };
                state["target"] = json!(Target { bundle_id, url });
            }
        }
        if operation == RUN || operation == REFRESH {
            let index: AppIndex = self.fetch("macos/apps.json").await?;
            let apps = matching_apps(command, index.apps, &state["target"])?;
            let selected = text(&state["collection"], "slug");
            let selection = apps
                .iter()
                .find(|app| app.slug == selected)
                .or_else(|| (command != "all-shortcuts" && apps.len() == 1).then(|| &apps[0]));
            if let Some(app) = selection {
                let query = state["query"].clone();
                let keymap = state["keymap"].clone();
                let list_query = state["listQuery"].clone();
                self.load_collection(state, app).await?;
                if operation == REFRESH {
                    state["keymap"] = keymap;
                    state["query"] = query;
                    state["listQuery"] = list_query;
                }
            } else {
                state["collection"] = Value::Null;
            }
            state["apps"] = json!(apps);
        }
        if operation == ACTION {
            let value = &route["value"];
            match text(route, "verb") {
                "collection" => {
                    let app: App = decode(value)?;
                    self.load_collection(state, &app).await?;
                }
                "back" => {
                    state["collection"] = Value::Null;
                    state["query"] = state["listQuery"].clone();
                }
                "filter" | "keymap" => {
                    let key = text(route, "verb");
                    state[key] = payload["formValues"]["value"].clone();
                }
                "favorite" => {
                    let id = value
                        .as_str()
                        .ok_or("Missing favorite identity")?
                        .to_owned();
                    sdk::update_store(ctx, FAVORITES, move |raw| {
                        let mut favorites: Vec<String> =
                            serde_json::from_value(raw["items"].clone()).unwrap_or_default();
                        if let Some(pos) = favorites.iter().position(|item| item == &id) {
                            favorites.remove(pos);
                        } else {
                            favorites.push(id);
                        }
                        *raw = json!({"items": favorites});
                        Ok(())
                    })
                    .await?;
                }
                "apply" => {
                    let target: Target = decode(&state["executionTarget"])?;
                    let codes: HashMap<String, String> = decode(&state["codes"])?;
                    let chords =
                        sequence(value.as_str().ok_or("Missing shortcut binding")?, &codes)?;
                    let delay = match &state["preferences"]["delay"] {
                        Value::String(s) if s.trim().is_empty() => 0.0,
                        Value::String(s) => {
                            s.trim().parse().map_err(|_| "Invalid shortcut delay")?
                        }
                        Value::Null => 0.0,
                        n => n.as_f64().ok_or("Invalid shortcut delay")?,
                    };
                    if !(0.0..=5.0).contains(&delay) {
                        return Err("Delay must be between 0 and 5 seconds".into());
                    }
                    return apply(ctx, &target, delay, &chords).await;
                }
                _ => return Err("Unsupported shortcut action".into()),
            }
        }
        let store = sdk::read_store(ctx, FAVORITES).await?;
        let favorites: Vec<String> = decode(&store["items"]).unwrap_or_default();
        render(state, &favorites)
    }
}

fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|e| e.to_string())
}

fn matches_host(pattern: &str, hostname: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix('*') {
        return suffix.starts_with('.')
            && hostname.ends_with(suffix)
            && hostname.len() > suffix.len();
    }
    pattern == hostname || hostname.strip_prefix("www.") == Some(pattern)
}

fn matching_apps(command: &str, mut apps: Vec<App>, target: &Value) -> Result<Vec<App>, String> {
    match command {
        "all-shortcuts" => Ok(apps),
        "app-shortcuts" => {
            let id = text(target, "bundleId");
            apps.retain(|app| app.bundle_id.as_deref() == Some(id));
            Ok(apps)
        }
        "web-shortcuts" => {
            let url = web_url(text(target, "url"))?;
            let host = url.host_str().ok_or("Could not read page hostname")?;
            let index = apps
                .iter()
                .position(|app| app.hostname.as_deref() == Some(host))
                .or_else(|| {
                    apps.iter().position(|app| {
                        app.hostname
                            .as_deref()
                            .is_some_and(|p| matches_host(p, host))
                    })
                });
            Ok(index.map(|i| apps.swap_remove(i)).into_iter().collect())
        }
        _ => Err("Unknown Shortcuts Search command".into()),
    }
}

fn render(state: &mut Value, favorites: &[String]) -> CoreResult {
    let mut view = View::default();
    let query = text(state, "query").to_string();
    let needle = query.trim().to_lowercase();
    let favorite_title = |id: &String| {
        if favorites.contains(id) {
            "Remove from Favorites"
        } else {
            "Add to Favorites"
        }
    };
    if state["collection"].is_null() {
        let apps: Vec<App> = decode(&state["apps"])?;
        let filter = text(state, "filter");
        let filtered = filter == "favorites";
        let rows = apps
            .iter()
            .filter_map(|app| {
                let id = app_id(&app.slug);
                let identity = app
                    .bundle_id
                    .as_deref()
                    .or(app.hostname.as_deref())
                    .unwrap_or("");
                if (filtered && !favorites.contains(&id))
                    || !format!("{} {identity}", app.name)
                        .to_lowercase()
                        .contains(&needle)
                {
                    return None;
                }
                let actions = vec![
                    view.action("Show Shortcuts", "collection", json!(app)),
                    view.action(favorite_title(&id), "favorite", id),
                ];
                Some(row(
                    &app.slug,
                    &app.name,
                    identity,
                    actions,
                    vec![],
                    None,
                    None,
                ))
            })
            .collect();
        let picker = state["target"].is_null().then(|| {
            view.dropdown(
                "Filter Applications",
                if filtered { "favorites" } else { "all" },
                "filter",
                [
                    ("all".into(), "All Apps".into()),
                    ("favorites".into(), "Favorites".into()),
                ],
            )
        });
        let title = "List Shortcuts";
        let root = list(
            "Search applications",
            &query,
            rows,
            "No applications found",
            None,
            picker,
            Some(title),
            false,
            true,
        );
        return Ok(view.finish(state, title, root));
    }
    let collection: Collection = decode(&state["collection"])?;
    let codes: HashMap<String, String> = decode(&state["codes"])?;
    let has_target = state["executionTarget"].is_object();
    let selected = collection
        .keymaps
        .iter()
        .find(|k| k.title == text(state, "keymap"))
        .or_else(|| collection.keymaps.first());
    let mut sections = Vec::new();
    let back = view.action("Back to Applications", "back", Value::Null);
    view.shortcut("b", &["cmd"]);
    if let Some(keymap) = selected {
        for (section_no, group) in keymap.sections.iter().enumerate() {
            let mut rows = Vec::new();
            for (index, shortcut) in group.shortcuts.iter().enumerate() {
                let key = shortcut.key.as_deref().unwrap_or("");
                let comment = shortcut.comment.as_deref().unwrap_or("");
                if !format!("{} {} {key} {comment}", shortcut.title, group.title)
                    .to_lowercase()
                    .contains(&needle)
                {
                    continue;
                }
                let id = json!([
                    "shortcut",
                    collection.app.slug,
                    keymap.title,
                    group.title,
                    shortcut.title,
                    key
                ])
                .to_string();
                let mut actions = Vec::new();
                if has_target && sequence(key, &codes).is_ok() {
                    actions.push(view.action("Apply", "apply", key));
                }
                actions.push(view.action(favorite_title(&id), "favorite", id));
                actions.push(back.clone());
                let accessories = [key, comment]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| json!({"text": s}))
                    .collect();
                rows.push(row(
                    &format!("{section_no}-{index}"),
                    &shortcut.title,
                    "",
                    actions,
                    accessories,
                    None,
                    None,
                ));
            }
            if !rows.is_empty() {
                sections.push(section(&group.title, "", rows));
            }
        }
    }
    let picker = (collection.keymaps.len() > 1).then(|| {
        view.dropdown(
            "Keymap",
            selected.map_or("", |k| &k.title),
            "keymap",
            collection
                .keymaps
                .iter()
                .map(|k| (k.title.clone(), k.title.clone())),
        )
    });
    let mut root = list(
        "Search for shortcuts",
        &query,
        sections,
        "No shortcuts found",
        None,
        picker,
        Some(&collection.app.name),
        false,
        true,
    );
    root["props"]["backActionId"] = json!(back);
    Ok(view.finish(state, &collection.app.name, root))
}

fn app_id(slug: &str) -> String {
    format!("app:{slug}")
}

fn sequence(key: &str, codes: &HashMap<String, String>) -> Result<Vec<Chord>, String> {
    let parts: Vec<_> = key.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 32 {
        return Err("Shortcut has no executable key sequence".into());
    }
    parts
        .into_iter()
        .map(|part| {
            let (base, modifiers) = if part == "+" {
                ("+", "")
            } else if let Some(prefix) = part.strip_suffix("++") {
                ("+", prefix)
            } else if let Some((prefix, base)) = part.rsplit_once('+') {
                if prefix.is_empty() {
                    return Err("Invalid shortcut modifier".into());
                }
                (base, prefix)
            } else {
                (part, "")
            };
            let key_code = codes
                .get(base)
                .filter(|code| !code.is_empty() && code.bytes().all(|c| c.is_ascii_digit()))
                .and_then(|code| code.parse::<u8>().ok())
                .filter(|code| *code <= 127)
                .ok_or("Shortcut has an unsupported key")?;
            let mut parsed = Vec::new();
            for token in modifiers.split('+').filter(|_| !modifiers.is_empty()) {
                let modifier = match token {
                    "cmd" => "command down",
                    "ctrl" => "control down",
                    "opt" | "alt" => "option down",
                    "shift" => "shift down",
                    _ => return Err("Shortcut has an unsupported modifier".into()),
                };
                if parsed.contains(&modifier) {
                    return Err("Shortcut has a repeated modifier".into());
                }
                parsed.push(modifier);
            }
            Ok(Chord {
                key_code,
                modifiers: parsed,
            })
        })
        .collect()
}

fn valid_bundle(id: &str) -> bool {
    id.len() >= 2
        && id.len() <= 255
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
}

fn web_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "Could not read the current web page")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Current browser tab must contain an HTTP(S) page".into());
    }
    Ok(url)
}

fn browser_family(id: &str) -> Option<&'static str> {
    match id {
        "com.apple.Safari" | "com.apple.SafariTechPreview" => Some("safari"),
        "company.thebrowser.Browser" => Some("arc"),
        "com.google.Chrome"
        | "com.google.Chrome.beta"
        | "com.google.Chrome.canary"
        | "com.vivaldi.Vivaldi"
        | "com.brave.Browser"
        | "com.microsoft.edgemac"
        | "com.operasoftware.Opera"
        | "org.chromium.Chromium" => Some("chromium"),
        _ => None,
    }
}

const BROWSER_SCRIPT: &str = r#"
function page(app, family) {
    if (family === 'safari') return app.documents[0].url();
    if (family === 'arc') return app.windows[0].activeTab.url();
    return app.windows[0].activeTab().url();
}
"#;

async fn capture_frontmost(ctx: &ExtensionContext) -> Result<String, String> {
    hide_window(ctx).await;
    let result = frontmost_bundle().await;
    show_window(ctx).await;
    result
}

async fn frontmost_bundle() -> Result<String, String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        return std::env::var("TEZBAR_SHORTCUTS_BUNDLE")
            .map_err(|_| "No synthetic application".into());
    }
    let id = run_osascript(
        Some("JavaScript"),
        r#"
ObjC.import('AppKit');
function run() {
    for (let attempt = 0; attempt < 20; attempt++) {
        const id = ObjC.unwrap($.NSWorkspace.sharedWorkspace.frontmostApplication.bundleIdentifier);
        if (id && id !== 'com.tezbar.app') return id;
        delay(0.05);
    }
    throw new Error('Focus an application and run the command again');
}
"#,
        &[],
        4,
    )
    .await?;
    if !valid_bundle(&id) {
        return Err("Could not detect the current application".into());
    }
    Ok(id)
}

async fn active_url(id: &str) -> Result<String, String> {
    let family = browser_family(id).ok_or("The current application is not a supported browser")?;
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        let url = std::env::var("TEZBAR_SHORTCUTS_URL").map_err(|_| "No synthetic browser page")?;
        web_url(&url)?;
        return Ok(url);
    }
    let script = format!(
        "{BROWSER_SCRIPT}\nfunction run(argv) {{ return page(Application(argv[0]), argv[1]); }}"
    );
    let url = run_osascript(Some("JavaScript"), &script, &[id, family], 5).await?;
    web_url(&url)?;
    Ok(url)
}

async fn apply(
    ctx: &ExtensionContext,
    target: &Target,
    delay: f64,
    chords: &[Chord],
) -> CoreResult {
    if !valid_bundle(&target.bundle_id) {
        return Err("Application target is unavailable".into());
    }
    let family = if let Some(url) = &target.url {
        web_url(url)?;
        Some(browser_family(&target.bundle_id).ok_or("Browser is unsupported")?)
    } else {
        None
    };
    hide_window(ctx).await;
    let result = deliver(target, family, delay, chords).await;
    if let Err(error) = result {
        show_window(ctx).await;
        return Err(error);
    }
    pop_to_root(ctx, true).await;
    Ok(sdk::no_view("Applied Shortcut"))
}

async fn deliver(
    target: &Target,
    family: Option<&str>,
    wait: f64,
    chords: &[Chord],
) -> Result<(), String> {
    let request = json!({"target": target, "family": family, "delay": wait, "chords": chords});
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        crate::fixture_log(&request)?;
        if std::env::var_os("TEZBAR_SHORTCUTS_TARGET_CHANGED").is_some() {
            return Err("Application focus changed; remaining keys were cancelled".into());
        }
        return Ok(());
    }
    let script = format!(
        "{BROWSER_SCRIPT}\n{}",
        r#"
function run(argv) {
    const request = JSON.parse(argv[0]);
    const target = request.target;
    const events = Application('System Events');
    const app = Application(target.bundleId);
    const focused = () => {
        const front = events.applicationProcesses.whose({frontmost: true});
        return front.length && front[0].bundleIdentifier() === target.bundleId;
    };
    app.activate();
    for (let attempt = 0; attempt < 100 && !focused(); attempt++) delay(0.05);
    if (!focused()) throw new Error('Application did not become ready; no keys were sent');
    delay(request.delay);
    for (let i = 0; i < request.chords.length; i++) {
        if (!focused()) throw new Error('Application focus changed; remaining keys were cancelled');
        if (request.family && page(app, request.family) !== target.url)
            throw new Error('Web page changed; remaining keys were cancelled');
        const chord = request.chords[i];
        try { events.keyCode(chord.keyCode, {using: chord.modifiers}); }
        catch (_) { throw new Error('Could not send chord ' + (i + 1) + '; earlier chords may have run'); }
    }
}
"#
    );
    run_osascript(Some("JavaScript"), &script, &[&request.to_string()], 15).await?;
    Ok(())
}
