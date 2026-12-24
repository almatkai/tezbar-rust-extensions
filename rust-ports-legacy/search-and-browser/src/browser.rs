use super::*;
use std::collections::{HashMap, HashSet};
use tokio::sync::Mutex;

const PICKER: &str = "open-link-in-specific-browser";
const MENUBAR: &str = "open-link-from-menubar";
const SELECTED: &str = "open-selected-link";
const TITLE: &str = "Open Link in Specific Browser";
const RESOURCE: &str = "browser-picker";
const STORE: &str = "browser-picker";

#[derive(Clone)]
struct Browser {
    name: String,
    path: String,
    key: String,
}

const BUNDLE_IDS: &[&str] = &[
    "com.apple.safari",
    "com.apple.safaritechnologypreview",
    "company.thebrowser.browser",
    "com.google.chrome",
    "com.google.chrome.beta",
    "com.google.chrome.dev",
    "com.google.chrome.canary",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "com.microsoft.edgemac",
    "com.microsoft.edgemac.beta",
    "com.microsoft.edgemac.dev",
    "com.microsoft.edgemac.canary",
    "com.brave.browser",
    "com.brave.browser.beta",
    "com.brave.browser.nightly",
    "com.brave.browser.dev",
    "com.vivaldi.vivaldi",
    "com.operasoftware.opera",
    "com.operasoftware.operagx",
    "com.kagi.kagimacos",
    "com.kagi.kagimacos.rc",
    "com.duckduckgo.macos.browser",
    "com.yandex.desktop.yandex-browser",
    "com.sigmaos.sigmaos.macos",
    "org.torproject.torbrowser",
    "app.zen-browser.zen",
];
const NAMES: &[&str] = &[
    "safari",
    "safari technology preview",
    "google chrome",
    "google chrome beta",
    "google chrome dev",
    "google chrome canary",
    "chromium",
    "firefox",
    "mozilla firefox",
    "firefox developer edition",
    "firefox nightly",
    "microsoft edge",
    "microsoft edge beta",
    "microsoft edge dev",
    "microsoft edge canary",
    "brave",
    "brave browser",
    "brave browser beta",
    "brave browser dev",
    "brave browser nightly",
    "vivaldi",
    "opera",
    "opera gx",
    "opera browser",
    "arc",
    "orion",
    "duckduckgo",
    "yandex",
    "yandex browser",
    "sigmaos",
    "tor browser",
    "zen browser",
];

fn recognized(app: &Value) -> Option<Browser> {
    let name = text(app, "name").trim();
    let path = text(app, "path");
    let bundle = text(app, "bundleId").to_ascii_lowercase();
    if name.is_empty()
        || name.len() > 100
        || path.len() > 1024
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let lowercase = path.to_ascii_lowercase();
    let valid_mac = path.starts_with('/')
        && lowercase.ends_with(".app")
        && (BUNDLE_IDS.contains(&bundle.as_str())
            || (bundle.is_empty() && NAMES.contains(&name.to_ascii_lowercase().as_str())));
    let valid_windows = path
        .as_bytes()
        .get(1..3)
        .is_some_and(|drive| matches!(drive, b":\\" | b":/"))
        && path.as_bytes()[0].is_ascii_alphabetic()
        && (lowercase.ends_with(".exe") || lowercase.ends_with(".lnk"))
        && NAMES.contains(&name.to_ascii_lowercase().as_str());
    (valid_mac || valid_windows).then(|| Browser {
        name: name.to_owned(),
        path: path.to_owned(),
        key: if valid_windows || bundle.is_empty() {
            lowercase
        } else {
            bundle
        },
    })
}

async fn installed(ctx: &ExtensionContext) -> Result<Vec<Browser>, String> {
    let reply = ctx
        .host("host.apps.list", json!({}))
        .await
        .map_err(|_| "Tezbar could not list installed browsers")?;
    let apps = reply
        .as_array()
        .ok_or("Tezbar could not list installed browsers")?;
    let mut seen = HashSet::new();
    Ok(apps
        .iter()
        .filter_map(recognized)
        .filter(|app| seen.insert(app.key.clone()))
        .take(48)
        .collect())
}

fn ranked(apps: &mut [Browser], data: &Value) {
    apps.sort_by_cached_key(|app| {
        (
            std::cmp::Reverse(data["visits"][&app.key].as_u64().unwrap_or(0)),
            app.name.to_lowercase(),
        )
    });
}

fn hidden(data: &Value, app: &Browser) -> bool {
    array(&data["hidden"])
        .iter()
        .any(|item| item.as_str() == Some(&app.key))
}

async fn set_browser_state(ctx: &ExtensionContext, key: &str, action: &str) -> CoreResult {
    let key = key.to_owned();
    let action = action.to_owned();
    sdk::update_store(ctx, STORE, move |data| {
        if matches!(action.as_str(), "visit" | "reset") {
            if !data["visits"].is_object() {
                data["visits"] = json!({});
            }
            let visits = data["visits"].as_object_mut().expect("normalized visits");
            if action == "reset" {
                visits.remove(&key);
            } else {
                if visits.len() >= 128 && !visits.contains_key(&key) {
                    if let Some(key) = visits
                        .iter()
                        .min_by_key(|(_, count)| count.as_u64())
                        .map(|(key, _)| key.clone())
                    {
                        visits.remove(&key);
                    }
                }
                let count = visits.get(&key).and_then(Value::as_u64).unwrap_or(0);
                visits.insert(key, json!(count.saturating_add(1)));
            }
        } else {
            let mut keys = array(&data["hidden"])
                .iter()
                .filter(|value| value.as_str() != Some(&key))
                .take(127)
                .cloned()
                .collect::<Vec<_>>();
            if action == "hide" {
                keys.push(json!(key));
            } else if action == "unhide-all" {
                keys.clear();
            }
            data["hidden"] = json!(keys);
        }
        Ok(())
    })
    .await
}

async fn selection(ctx: &ExtensionContext) -> Option<String> {
    read_text(ctx, "host.selection.read", json!({"kind":"text"})).await
}

async fn available_input(ctx: &ExtensionContext) -> Option<String> {
    if let Some(text) = selection(ctx).await {
        Some(text)
    } else {
        clipboard(ctx).await
    }
}

fn target(input: &str, engine: &str) -> Option<(String, bool)> {
    if let Some(url) = web::likely_url(input) {
        return Some((url.into(), true));
    }
    if web::explicit_scheme(input) || input.trim().is_empty() || input.len() > MAX_QUERY {
        return None;
    }
    let base = match engine {
        "Bing" => "https://www.bing.com/search?q=",
        "Baidu" => "https://www.baidu.com/s?wd=",
        "Brave" => "https://search.brave.com/search?q=",
        "DuckDuckGo" => "https://duckduckgo.com/?q=",
        _ => "https://google.com/search?q=",
    };
    Some((format!("{base}{}", sdk::encode_component(input)), false))
}

async fn open_in(ctx: &ExtensionContext, browser: &Browser, url: &str) -> CoreResult {
    let url = web::url(url).ok_or("Only valid HTTP and HTTPS addresses can be opened")?;
    let reply = ctx
        .host(
            "host.shell.openWithApp",
            json!({"appPath":browser.path,"path":url.as_str()}),
        )
        .await;
    if !reply.is_ok_and(|value| acknowledged(&value)) {
        return Err(format!(
            "Tezbar could not open {}. It may no longer be installed.",
            browser.name
        ));
    }
    set_browser_state(ctx, &browser.key, "visit").await?;
    Ok(sdk::unchanged())
}

async fn settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section":"extensions"}))
        .await?;
    Ok(sdk::unchanged())
}

async fn open_selected(ctx: &ExtensionContext) -> CoreResult {
    // This no-view command restores the previous app before reading selection.
    let hidden = ctx
        .host("host.window.visibility", json!({"visible":false}))
        .await?;
    if hidden == false || hidden["ok"] == false {
        return Err("Tezbar could not restore the previous application".into());
    }
    let Some(text) = selection(ctx).await else {
        return Ok(sdk::no_view("No text selected"));
    };
    let url = web::likely_url(&text).ok_or("Select a valid HTTP or HTTPS link")?;
    open(ctx, url.as_str()).await?;
    Ok(sdk::no_view("Opened selected link"))
}

async fn picker(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let act = text(route, "operation");
    let key = text(route, "value");
    let mut apps = installed(ctx).await?;
    match operation {
        RUN if !apps.is_empty() => state["input"] = json!(available_input(ctx).await),
        SEARCH => state["query"] = json!(text(payload, "searchText")),
        ACTION => match act {
            "settings" => return settings(ctx).await,
            "refresh" => state["input"] = json!(available_input(ctx).await),
            "toggle-hidden" => state["showHidden"] = json!(state["showHidden"] != true),
            "unhide-all" => {
                if !confirm(ctx, "Unhide all browsers?", "Unhide All").await? {
                    return Ok(sdk::unchanged());
                }
                set_browser_state(ctx, "", act).await?;
            }
            "open" | "hide" | "unhide" | "reset" => {
                let browser = apps
                    .iter()
                    .find(|app| app.path == key)
                    .ok_or("The selected browser is no longer installed")?;
                if act == "open" {
                    let (url, _) = target(text(state, "input"), text(prefs, "surfEngine"))
                        .ok_or("Select or copy a web link or search text, then refresh")?;
                    return open_in(ctx, browser, &url).await;
                }
                if act == "hide"
                    && !confirm(ctx, &format!("Hide {}?", browser.name), "Hide").await?
                {
                    return Ok(sdk::unchanged());
                }
                set_browser_state(ctx, &browser.key, act).await?;
            }
            _ => return Err("Unknown browser action".into()),
        },
        _ => {}
    }
    let data = sdk::read_store(ctx, STORE).await?;
    ranked(&mut apps, &data);
    Ok(render(state, prefs, &data, &apps))
}

fn render(state: &mut Value, prefs: &Value, data: &Value, browsers: &[Browser]) -> Value {
    let mut view = View::default();
    let kind = if prefs["layout"] == "List" {
        "List"
    } else {
        "Grid"
    };
    let query = text(state, "query");
    let needle = query.to_lowercase();
    let settings = view.action("Configure Command", "settings", "");
    let refresh = view.action("Refresh Link", "refresh", "");
    let mut global = vec![refresh.clone(), settings.clone()];
    let show_hidden = state["showHidden"] == true;
    if browsers.iter().any(|app| hidden(data, app)) {
        global.push(view.action(
            if show_hidden {
                "Hide Hidden Browsers"
            } else {
                "Show Hidden Browsers"
            },
            "toggle-hidden",
            "",
        ));
        global.push(view.action("Unhide All Browsers", "unhide-all", ""));
    }
    let input = text(state, "input");
    let destination = target(input, text(prefs, "surfEngine"));
    let subtitle = if input.is_empty() {
        "Select or copy a link or search text".into()
    } else if destination.is_none() {
        "Unsupported URL or search text".into()
    } else {
        clipped(input, 100)
    };
    let mut visible_rows = Vec::new();
    let mut hidden_rows = Vec::new();
    for (index, browser) in browsers.iter().enumerate() {
        let is_hidden = hidden(data, browser);
        if (is_hidden && !show_hidden) || !browser.name.to_lowercase().contains(&needle) {
            continue;
        }
        let mut actions = Vec::new();
        if let Some((_, is_link)) = destination {
            let verb = if is_link { "Open" } else { "Search" };
            actions.push(view.action(
                &format!("{verb} in {}", browser.name),
                "open",
                &browser.path,
            ));
        }
        actions.extend(global.iter().cloned());
        let (label, act) = if is_hidden {
            ("Unhide Browser", "unhide")
        } else {
            ("Hide Browser", "hide")
        };
        actions.push(view.action(label, act, &browser.path));
        actions.push(view.action("Reset Ranking", "reset", &browser.path));
        let mut item = row(
            kind,
            &format!("browser-{index}"),
            &browser.name,
            &subtitle,
            actions,
        );
        item["props"]["icon"] = json!("resources/open-link.png");
        if kind == "Grid" {
            item["props"]["content"] = json!("resources/open-link.png");
        }
        if is_hidden {
            hidden_rows.push(item);
        } else {
            visible_rows.push(item);
        }
    }
    let mut rows = Vec::new();
    if !visible_rows.is_empty() {
        rows.push(node(
            &format!("{kind}.Section"),
            json!({"title":subtitle}),
            visible_rows,
        ));
    }
    if !hidden_rows.is_empty() {
        rows.push(node(
            &format!("{kind}.Section"),
            json!({"title":"Hidden"}),
            hidden_rows,
        ));
    }
    if rows.is_empty() {
        rows.push(empty(
            kind,
            if browsers.is_empty() {
                "No compatible browsers found"
            } else {
                "No matching browsers"
            },
        ));
    }
    let mut props = list_props("Open link in", query);
    props["actionIds"] = json!(global);
    if kind == "Grid" {
        props["columns"] = json!(text(prefs, "columns")
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=8).contains(n))
            .unwrap_or(7));
        props["inset"] = json!(match prefs["itemInset"].as_str() {
            Some(value @ ("" | "sm" | "md" | "lg")) => value,
            _ => "sm",
        });
    }
    view.finish(state, TITLE, node(kind, props, rows))
}

#[derive(Default)]
pub struct Tray {
    state: Mutex<TrayState>,
}

#[derive(Default)]
struct TrayState {
    entries: HashMap<String, Browser>,
    engine: String,
}

impl Tray {
    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
        route: &Value,
    ) -> CoreResult {
        match command {
            PICKER => picker(ctx, operation, payload, state, route).await,
            SELECTED if operation == RUN => open_selected(ctx).await,
            MENUBAR if operation == RUN => {
                let engine = text(&payload["preferences"], "surfEngine");
                let mut tray = self.state.lock().await;
                let updated = self.install(ctx, engine).await?;
                let retained = ctx
                    .host(
                        "host.background.retain",
                        json!({
                            "key":RESOURCE,"durable":true,"data":{"surfEngine":engine},
                        }),
                    )
                    .await;
                if !retained
                    .is_ok_and(|reply| reply["retained"] == true && reply["key"] == RESOURCE)
                {
                    let _ = ctx
                        .host("host.tray.remove", json!({"resourceId":RESOURCE}))
                        .await;
                    *tray = TrayState::default();
                    return Err("Tezbar could not keep the browser menu running".into());
                }
                *tray = updated;
                Ok(sdk::no_view("Browser menu enabled"))
            }
            _ => Ok(sdk::unchanged()),
        }
    }

    pub async fn activate(&self, ctx: &ExtensionContext, params: &Value) -> CoreResult {
        if params["key"] != RESOURCE {
            return Err("Unknown browser menu key".into());
        }
        let mut tray = self.state.lock().await;
        *tray = self
            .install(ctx, text(&params["data"], "surfEngine"))
            .await?;
        Ok(json!(true))
    }

    pub async fn event(&self, ctx: &ExtensionContext, params: &Value) -> CoreResult {
        if params["resourceId"] != RESOURCE {
            return Err("Unknown browser menu resource".into());
        }
        let action = text(params, "actionId");
        let mut tray = self.state.lock().await;
        match action {
            "settings" => return settings(ctx).await,
            "refresh" => {
                *tray = self.install(ctx, &tray.engine).await?;
                return Ok(sdk::unchanged());
            }
            _ => {}
        }
        let selected = tray
            .entries
            .get(action)
            .ok_or("Browser menu item is no longer available")?;
        let data = sdk::read_store(ctx, STORE).await?;
        let apps = installed(ctx).await?;
        let browser = apps
            .iter()
            .find(|app| app.path == selected.path && app.key == selected.key && !hidden(&data, app))
            .ok_or("The selected browser is no longer available")?;
        let input = available_input(ctx)
            .await
            .ok_or("Select or copy a link or search text first")?;
        let (url, _) = target(&input, &tray.engine).ok_or("Unsupported URL or search text")?;
        open_in(ctx, browser, &url).await?;
        Ok(sdk::no_view("Opened in browser"))
    }

    async fn install(&self, ctx: &ExtensionContext, engine: &str) -> Result<TrayState, String> {
        let mut browsers = installed(ctx).await?;
        let data = sdk::read_store(ctx, STORE).await?;
        ranked(&mut browsers, &data);
        let mut entries = HashMap::new();
        let mut items = Vec::new();
        for app in browsers.into_iter().filter(|app| !hidden(&data, app)) {
            let id = next_id();
            items.push(json!({"id":id,"title":app.name}));
            entries.insert(id, app);
        }
        items.push(json!({"id":"picker","title":"Choose Browser…","commandName":PICKER}));
        items.push(json!({"id":"refresh","title":"Refresh Browser List"}));
        items.push(json!({"id":"settings","title":"Settings…"}));
        let reply = ctx.host("host.tray.set",json!({
            "resourceId":RESOURCE,"title":"Browser","tooltip":TITLE,"icon":"resources/open-link.png","items":items,
        })).await?;
        if !acknowledged(&reply) {
            return Err("Tezbar could not register the browser menu".into());
        }
        Ok(TrayState {
            entries,
            engine: engine.to_owned(),
        })
    }
}
