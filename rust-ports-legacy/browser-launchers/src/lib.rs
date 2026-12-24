mod data;
mod platform;
#[cfg(windows)]
mod windows_launch;

use platform::{host, Launch, Tab};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const CHANGE_PROFILE: &str = "select-profile";
const PROFILE_STORE: &str = "profile-selection";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Firefox,
    Edge,
    Brave,
}

pub(crate) struct Channel {
    name: &'static str,
    mac_ids: &'static [&'static str],
    windows_alias: &'static str,
    windows_root: &'static str,
    windows_executable: &'static str,
    firefox_suffix: &'static str,
}

macro_rules! firefox {
    ($name:literal, $ids:expr, $folder:literal, $suffix:literal) => {
        Channel {
            name: $name,
            mac_ids: $ids,
            windows_alias: $folder,
            windows_root: $folder,
            windows_executable: "firefox.exe",
            firefox_suffix: $suffix,
        }
    };
}
macro_rules! chromium {
    ($name:literal, $id:literal, $alias:literal, $root:literal, $exe:literal) => {
        Channel {
            name: $name,
            mac_ids: &[$id],
            windows_alias: $alias,
            windows_root: $root,
            windows_executable: $exe,
            firefox_suffix: "",
        }
    };
}

impl Browser {
    fn channel(self, prefs: &Value) -> &'static Channel {
        match self {
            Self::Firefox => match text(prefs, "browserApp") {
                "Firefox Nightly" => &firefox!(
                    "Firefox Nightly",
                    &["org.mozilla.nightly"],
                    "Firefox Nightly",
                    "default-nightly"
                ),
                "Firefox ESR" => &firefox!(
                    "Firefox ESR",
                    &["org.mozilla.firefoxesr", "org.mozilla.firefox"],
                    "Mozilla Firefox ESR",
                    "default-esr"
                ),
                "Firefox Developer Edition" => &firefox!(
                    "Firefox Developer Edition",
                    &["org.mozilla.firefoxdeveloperedition", "org.mozilla.aurora"],
                    "Firefox Developer Edition",
                    "dev-edition-default"
                ),
                _ => &firefox!(
                    "Firefox",
                    &["org.mozilla.firefox"],
                    "Mozilla Firefox",
                    "default-release"
                ),
            },
            Self::Edge => match text(prefs, "buildChoice") {
                "dev" => &chromium!(
                    "Microsoft Edge Dev",
                    "com.microsoft.edgemac.Dev",
                    "Edge Dev",
                    "Microsoft/Edge Dev",
                    "Application/msedge.exe"
                ),
                "beta" => &chromium!(
                    "Microsoft Edge Beta",
                    "com.microsoft.edgemac.Beta",
                    "Edge Beta",
                    "Microsoft/Edge Beta",
                    "Application/msedge.exe"
                ),
                "canary" => &chromium!(
                    "Microsoft Edge Canary",
                    "com.microsoft.edgemac.Canary",
                    "Edge Canary",
                    "Microsoft/Edge SxS",
                    "Application/msedge.exe"
                ),
                _ => &chromium!(
                    "Microsoft Edge",
                    "com.microsoft.edgemac",
                    "Edge",
                    "Microsoft/Edge",
                    "Application/msedge.exe"
                ),
            },
            Self::Brave => match text(prefs, "browserOption") {
                "Brave Browser Beta" => &chromium!(
                    "Brave Browser Beta",
                    "com.brave.Browser.beta",
                    "Brave Beta",
                    "BraveSoftware/Brave-Browser-Beta",
                    "Application/brave.exe"
                ),
                "Brave Browser Nightly" => &chromium!(
                    "Brave Browser Nightly",
                    "com.brave.Browser.nightly",
                    "Brave Nightly",
                    "BraveSoftware/Brave-Browser-Nightly",
                    "Application/brave.exe"
                ),
                _ => &chromium!(
                    "Brave Browser",
                    "com.brave.Browser",
                    "Brave",
                    "BraveSoftware/Brave-Browser",
                    "Application/brave.exe"
                ),
            },
        }
    }
}

impl Extension for Browser {
    fn id(&self) -> &'static str {
        match self {
            Self::Firefox => "com.tezbar.native.mozilla-firefox",
            Self::Edge => "com.tezbar.native.microsoft-edge",
            Self::Brave => "com.tezbar.native.brave",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Firefox => &["new-tab", "search-history", "search-bookmarks"],
            Self::Edge if !cfg!(target_os = "macos") => {
                &["search-bookmarks", "search-history", "new-tab"]
            }
            Self::Edge => &[
                "search-bookmarks",
                "search-tab",
                "search-history",
                "search-collections",
                "new-tab",
                "copy-active-tab-url",
                "search-workspace",
            ],
            Self::Brave if !cfg!(target_os = "macos") => &[
                "new-tab",
                "open-new-window",
                "open-new-incognito-window",
                "search-history",
                "search-bookmarks",
                "search-bookmark-folders",
            ],
            Self::Brave => &[
                "new-tab",
                "open-new-window",
                "open-new-incognito-window",
                "search-tab",
                "search-history",
                "search-bookmarks",
                "search-bookmark-folders",
            ],
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { handle(*self, ctx, command, operation, payload, state).await })
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub(crate) fn web_url(input: &str) -> Option<String> {
    if input.len() > 8192 || input.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(input).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.into())
}

fn firefox_address(input: &str) -> Option<String> {
    if input.chars().any(char::is_control) || input.is_empty() {
        return None;
    }
    if input
        .get(..6)
        .is_some_and(|start| start.eq_ignore_ascii_case("about:"))
    {
        return Some(input.into());
    }
    if let Some(url) = web_url(input) {
        return Some(url);
    }
    let host = input.split([':', '/', '?', '#']).next()?;
    if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return web_url(&format!("http://{input}"));
    }
    const FILE_EXTENSIONS: &[&str] = &[
        "html", "js", "json", "txt", "ts", "tsx", "css", "jsx", "mjs", "cjs", "csv", "go", "rb",
        "php", "yml", "yaml", "toml", "xml", "vue", "kt", "java", "pdf", "png", "jpg", "jpeg",
        "svg", "zip", "sql", "log", "env", "ini",
    ];
    let (label, suffix) = host.rsplit_once('.')?;
    if !label.is_empty()
        && suffix.len() >= 2
        && suffix.bytes().all(|b| b.is_ascii_alphabetic())
        && !FILE_EXTENSIONS.contains(&suffix.to_ascii_lowercase().as_str())
    {
        return web_url(&format!("https://{input}"));
    }
    None
}

fn search_url(engine: &str, query: &str) -> String {
    let prefix = match engine {
        "DuckDuckGo" => "https://duckduckgo.com/?q=",
        "Bing" => "https://www.bing.com/search?q=",
        "Baidu" => "https://www.baidu.com/s?wd=",
        "Brave" => "https://search.brave.com/search?q=",
        _ => "https://google.com/search?q=",
    };
    format!("{prefix}{}", sdk::encode_component(query))
}

fn command_title(browser: Browser, command: &str) -> &'static str {
    match command {
        "new-tab" => "New Tab",
        "search-tab" => "Search Tabs",
        "search-history" => "Search History",
        "search-bookmarks" => "Search Bookmarks",
        "search-bookmark-folders" => "Search Bookmark Folders",
        "search-collections" => "Search Collections",
        "search-workspace" => "Search Workspace",
        "open-new-window" if browser == Browser::Brave => "Open New Window",
        _ => "Open in Browser",
    }
}

#[derive(Deserialize, Serialize)]
enum Route {
    Open {
        urls: Vec<String>,
        original: String,
        behavior: String,
    },
    DefaultBrowser(String),
    FirefoxWindow(String),
    BraveWindow {
        url: String,
        original: String,
        private: bool,
    },
    Workspace(String),
    Focus(Tab),
    Copy(String),
    Edit(String),
    Settings,
    Refresh,
}

#[derive(Default)]
struct List {
    actions: Vec<Value>,
    routes: serde_json::Map<String, Value>,
}

impl List {
    fn action(&mut self, title: &str, route: Route, shortcut: Option<(&str, &str)>) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("browser-action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes.insert(id.clone(), json!(route));
        let mut action = json!({"id":id,"title":title,"kind":"action"});
        if let Some((modifier, key)) = shortcut {
            action["shortcut"] = json!({"modifiers":[modifier],"key":key});
        }
        self.actions.push(action);
        id
    }

    fn profile_picker(&mut self, available: &[data::Profile], selected: &str) -> Value {
        self.actions
            .push(json!({"id":CHANGE_PROFILE,"title":"Select Profile","kind":"action"}));
        let choices = available
            .iter()
            .map(|profile| {
                node(
                    "List.Dropdown.Item",
                    json!({"value":profile.id,"title":profile.name}),
                    vec![],
                )
            })
            .collect();
        node(
            "List.Dropdown",
            json!({"actionId":CHANGE_PROFILE,"value":selected,"tooltip":"Select Browser Profile"}),
            choices,
        )
    }

    fn issue(&mut self, id: &str, message: &str) -> Value {
        let actions = vec![
            self.action("Refresh", Route::Refresh, None),
            self.action("Open Extension Settings", Route::Settings, None),
        ];
        row(id, message, "", actions)
    }
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(id: impl ToString, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id.to_string(),"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn section(title: &str, children: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), children)
}

fn open_route(urls: Vec<String>, original: &str, behavior: &str) -> Route {
    Route::Open {
        urls,
        original: original.into(),
        behavior: behavior.into(),
    }
}

fn open_actions(
    list: &mut List,
    browser: Browser,
    title: &str,
    url: &str,
    profile: &str,
    entry: bool,
) -> Vec<String> {
    let single = || vec![url.into()];
    let mut actions = vec![list.action(title, open_route(single(), profile, ""), None)];
    if browser == Browser::Firefox {
        if cfg!(windows) {
            actions.push(list.action(
                "Open in New Window",
                Route::FirefoxWindow(url.into()),
                Some(("ctrl", "enter")),
            ));
        }
        if entry {
            actions.push(list.action(
                "Open in Default Browser",
                Route::DefaultBrowser(url.into()),
                Some(("opt", "enter")),
            ));
            actions.push(list.action(
                "Edit URL in Search Bar",
                Route::Edit(url.into()),
                Some(("shift", "return")),
            ));
        }
    } else if entry {
        if browser == Browser::Brave {
            for (title, private) in [
                ("Open in New Window", false),
                ("Open in Private Window", true),
            ] {
                actions.push(list.action(
                    title,
                    Route::BraveWindow {
                        url: url.into(),
                        original: profile.into(),
                        private,
                    },
                    None,
                ));
            }
        }
        actions.push(list.action(
            "Open in Current Profile",
            open_route(single(), profile, "profile_current"),
            None,
        ));
        actions.push(list.action(
            "Open in Original Profile",
            open_route(single(), profile, "profile_original"),
            None,
        ));
    }
    if entry {
        actions.push(list.action("Copy URL", Route::Copy(url.into()), Some(("cmd", "c"))));
    }
    actions
}

fn populate_profile(
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    state: &mut Value,
) -> Result<(), String> {
    if browser == Browser::Firefox {
        return Ok(());
    }
    let root = data::root(browser, channel, prefs)?;
    let list = data::profiles(&root)?;
    let current = text(state, "profile");
    if !list.iter().any(|profile| profile.id == current) {
        let first = list
            .iter()
            .find(|profile| profile.id == "Default")
            .unwrap_or(&list[0]);
        state["profile"] = json!(first.id);
    }
    state["profiles"] = json!(list);
    Ok(())
}

async fn load_tabs(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    command: &str,
    state: &mut Value,
) {
    if command == "search-tab"
        || (browser == Browser::Edge && command == "new-tab" && cfg!(target_os = "macos"))
    {
        match platform::tabs(ctx, browser, channel, prefs).await {
            Ok(tabs) => {
                state["tabs"] = json!(tabs);
                state["tabError"] = Value::Null;
            }
            Err(error) => {
                state["tabs"] = Value::Null;
                state["tabError"] = json!(error);
            }
        }
    }
}

fn render(browser: Browser, command: &str, state: &mut Value) -> CoreResult {
    let prefs = &state["prefs"];
    let channel = browser.channel(prefs);
    let query = text(state, "query").trim();
    let current = text(state, "profile");
    let available: Vec<data::Profile> =
        serde_json::from_value(state["profiles"].clone()).unwrap_or_default();
    let mut list = List::default();
    let mut children = Vec::new();
    let mut props = json!({"searchText":state["query"],"filtering":false,"__hasServerSearch":true});
    if available.len() > 1 && command != "search-tab" {
        props["searchBarAccessory"] = list.profile_picker(&available, current);
    }

    let address = if browser == Browser::Firefox {
        firefox_address(query)
    } else {
        None
    };
    if command == "new-tab" || address.is_some() {
        let invalid_web_address = browser == Browser::Firefox
            && address.is_none()
            && ["http:", "https:"]
                .iter()
                .any(|scheme| query.to_ascii_lowercase().starts_with(scheme));
        let (title, url) = match (address, query) {
            (Some(url), _) => ("Open URL".into(), url),
            (None, "") => (
                "Open Empty Tab".into(),
                if browser == Browser::Firefox {
                    "about:newtab"
                } else {
                    "about:blank"
                }
                .into(),
            ),
            (None, query) => (
                format!("Search \"{query}\""),
                search_url(text(prefs, "searchEngine"), query),
            ),
        };
        if invalid_web_address {
            children.push(row(
                "invalid-url",
                "Enter a valid URL without embedded credentials",
                "",
                vec![],
            ));
        } else {
            let actions = open_actions(&mut list, browser, &title, &url, current, false);
            children.push(section(
                "New Tab",
                vec![row("new-tab", &title, "", actions)],
            ));
        }
    }

    if let Some(err) = state["tabError"].as_str() {
        children.push(list.issue("tab-error", err));
    } else if let Ok(tabs) = serde_json::from_value::<Vec<Tab>>(state["tabs"].clone()) {
        let rows: Vec<_> = tabs
            .into_iter()
            .enumerate()
            .filter(|(_, tab)| data::matches(query, &[&tab.title, &tab.url]))
            .map(|(i, tab)| {
                let title = if tab.title.trim().is_empty() {
                    tab.url.clone()
                } else {
                    tab.title.clone()
                };
                let url = tab.url.clone();
                let mut actions = vec![list.action("Go to Tab", Route::Focus(tab), None)];
                if !url.is_empty() {
                    actions.push(list.action(
                        "Copy URL",
                        Route::Copy(url.clone()),
                        Some(("cmd", "c")),
                    ));
                }
                row(format!("tab-{i}"), &title, &url, actions)
            })
            .collect();
        if !rows.is_empty() {
            children.push(section("Open Tabs", rows));
        }
    }

    if let Some(err) = state["profileError"].as_str() {
        children.push(list.issue("profile-error", err));
    } else if command != "search-tab" {
        let load = |dir: &std::path::Path| data::records(browser, dir, command, query);
        let root = data::root(browser, channel, prefs);
        let profiles: Vec<_> = if browser == Browser::Edge && command == "new-tab" {
            let mut profiles = available;
            profiles.sort_by_key(|p| p.id != current);
            profiles
        } else {
            vec![data::Profile {
                id: current.into(),
                name: current.into(),
            }]
        };
        for (p, profile) in profiles.iter().take(12).enumerate() {
            let result = if browser == Browser::Firefox {
                root.as_ref()
                    .map_err(Clone::clone)
                    .and_then(|root| data::firefox_directory(root, channel, prefs))
                    .and_then(|dir| load(&dir))
            } else {
                root.as_ref()
                    .map_err(Clone::clone)
                    .and_then(|root| load(&root.join(&profile.id)))
            };
            match result {
                Ok(records) if !records.is_empty() => {
                    let rows = records
                        .into_iter()
                        .take(if command == "search-bookmark-folders" {
                            25
                        } else {
                            100
                        })
                        .enumerate()
                        .map(|(i, item)| {
                            let actions = if !item.folder_urls.is_empty() {
                                vec![list.action(
                                    "Open All Bookmarks",
                                    open_route(item.folder_urls, &profile.id, ""),
                                    None,
                                )]
                            } else if !item.workspace_id.is_empty() {
                                let mut actions = vec![list.action(
                                    "Open Workspace",
                                    Route::Workspace(item.workspace_id),
                                    None,
                                )];
                                if !item.url.is_empty() {
                                    actions.push(list.action(
                                        "Copy Share Link",
                                        Route::Copy(item.url.clone()),
                                        Some(("cmd", "c")),
                                    ));
                                }
                                actions
                            } else {
                                let title = if browser == Browser::Firefox {
                                    "Open in Firefox"
                                } else {
                                    "Open"
                                };
                                open_actions(
                                    &mut list,
                                    browser,
                                    title,
                                    &item.url,
                                    &profile.id,
                                    true,
                                )
                            };
                            let subtitle = if item.subtitle.is_empty() {
                                &item.url
                            } else {
                                &item.subtitle
                            };
                            row(format!("record-{p}-{i}"), &item.title, subtitle, actions)
                        })
                        .collect();
                    let label = if browser == Browser::Edge && command == "new-tab" {
                        format!("History · {}", profile.name)
                    } else if browser == Browser::Firefox && command == "new-tab" {
                        "Recently Visited".into()
                    } else {
                        command_title(browser, command).into()
                    };
                    children.push(section(&label, rows));
                }
                Ok(_) => {}
                Err(err) => children.push(list.issue(&format!("read-error-{p}"), &err)),
            }
        }
    }
    if children.is_empty() {
        children.push(list.issue("empty", "No matching results"));
    }
    state["routes"] = Value::Object(list.routes);
    Ok(sdk::view(
        command_title(browser, command),
        node("List", props, children),
        list.actions,
    ))
}

fn requested_profile<'a>(
    browser: Browser,
    behavior: &str,
    current: &'a str,
    original: &'a str,
) -> Option<&'a str> {
    match behavior {
        "profile_current" if !current.is_empty() => Some(current),
        "profile_original" if !original.is_empty() => Some(original),
        _ if browser == Browser::Edge && cfg!(target_os = "macos") => Some("Default"),
        _ => None,
    }
}

async fn hide_launcher(ctx: &ExtensionContext) {
    // The browser action has already succeeded even if the launcher is gone.
    let _ = host(ctx, "host.window.visibility", json!({"visible":false})).await;
}

async fn invoke(
    browser: Browser,
    ctx: &ExtensionContext,
    command: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let id = text(payload, "actionId");
    if id == CHANGE_PROFILE {
        let selected = text(&payload["formValues"], "value");
        let valid = state["profiles"].as_array().is_some_and(|profiles| {
            profiles.len() > 1 && profiles.iter().any(|profile| profile["id"] == selected)
        });
        if !valid {
            return Err("This browser profile is unavailable".into());
        }
        let selected = selected.to_owned();
        let key = browser.channel(&state["prefs"]).name;
        let saved = selected.clone();
        sdk::update_store(ctx, PROFILE_STORE, move |store| {
            store[key] = json!(saved);
            Ok(())
        })
        .await?;
        state["profile"] = json!(selected);
        return render(browser, command, state);
    }
    let route: Route = serde_json::from_value(state["routes"][id].clone())
        .map_err(|_| "This browser action is no longer available")?;
    let prefs = &state["prefs"];
    let channel = browser.channel(prefs);
    let current = text(state, "profile");
    match route {
        Route::Open {
            urls,
            original,
            behavior,
        } => {
            let behavior = if behavior.is_empty() {
                text(prefs, "openTabInProfile")
            } else {
                &behavior
            };
            let profile = requested_profile(browser, behavior, current, &original);
            if urls.len() == 1
                && profile.is_none()
                && !((browser == Browser::Edge || (browser == Browser::Brave && cfg!(windows)))
                    && !text(prefs, "userDataPath").trim().is_empty())
            {
                platform::open_link(ctx, browser, channel, prefs, &urls[0]).await?;
            } else {
                platform::launch(ctx, browser, channel, prefs, profile, Launch::Links(&urls))
                    .await?;
            }
        }
        Route::DefaultBrowser(url) => {
            host(ctx, "host.shell.open", json!({"target":url})).await?;
        }
        Route::FirefoxWindow(url) => {
            platform::launch(
                ctx,
                browser,
                channel,
                prefs,
                None,
                Launch::FirefoxWindow(&url),
            )
            .await?;
        }
        Route::BraveWindow {
            url,
            original,
            private,
        } => {
            let profile =
                requested_profile(browser, text(prefs, "openTabInProfile"), current, &original);
            let operation = if private {
                Launch::PrivateWindow(Some(&url))
            } else {
                Launch::NewWindow(&url)
            };
            platform::launch(ctx, browser, channel, prefs, profile, operation).await?;
        }
        Route::Workspace(id) => {
            platform::launch(
                ctx,
                browser,
                channel,
                prefs,
                Some(current),
                Launch::Workspace(&id),
            )
            .await?;
        }
        Route::Focus(tab) => platform::activate_tab(ctx, browser, channel, prefs, &tab).await?,
        Route::Copy(url) => {
            host(ctx, "host.clipboard.write", json!({"text":url})).await?;
            return Ok(sdk::unchanged());
        }
        Route::Edit(url) => {
            state["query"] = json!(url);
            return render(browser, command, state);
        }
        Route::Settings => {
            host(
                ctx,
                "host.settings.open",
                json!({"extensionId":browser.id()}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        Route::Refresh => return refresh(browser, ctx, command, state).await,
    }
    hide_launcher(ctx).await;
    Ok(sdk::unchanged())
}

async fn refresh(
    browser: Browser,
    ctx: &ExtensionContext,
    command: &str,
    state: &mut Value,
) -> CoreResult {
    let prefs = state["prefs"].clone();
    let channel = browser.channel(&prefs);
    state["profileError"] = Value::Null;
    if command != "search-tab" {
        if let Err(error) = populate_profile(browser, channel, &prefs, state) {
            state["profileError"] = json!(error);
            state["profiles"] = Value::Null;
        }
    }
    load_tabs(ctx, browser, channel, &prefs, command, state).await;
    render(browser, command, state)
}

async fn handle(
    browser: Browser,
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if operation == "extension:dispose-session" {
        return Ok(sdk::unchanged());
    }
    if !cfg!(target_os = "macos")
        && matches!(
            command,
            "search-tab" | "copy-active-tab-url" | "search-collections" | "search-workspace"
        )
    {
        return Err("This command requires macOS".into());
    }
    if command == "copy-active-tab-url"
        || (browser == Browser::Brave
            && matches!(
                command,
                "new-tab" | "open-new-window" | "open-new-incognito-window"
            ))
    {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let prefs = &payload["preferences"];
        let channel = browser.channel(prefs);
        if command == "copy-active-tab-url" {
            let url = platform::active_url(ctx, browser, channel, prefs).await?;
            host(ctx, "host.clipboard.write", json!({"text":url})).await?;
            return Ok(sdk::no_view("Copied active tab URL"));
        }
        let links = ["brave://newtab/".to_owned()];
        let (launch, message) = match command {
            "open-new-window" => (Launch::NewWindow(&links[0]), "Opened a Brave window"),
            "open-new-incognito-window" => {
                (Launch::PrivateWindow(None), "Opened a Brave private window")
            }
            _ => (Launch::Links(&links), "Opened a Brave tab"),
        };
        let profile_selection = if text(prefs, "openTabInProfile").starts_with("profile_") {
            let stored = sdk::read_store(ctx, PROFILE_STORE).await?;
            let root = data::root(browser, channel, prefs)?;
            let profiles = data::profiles(&root)?;
            let preferred = text(&stored, channel.name);
            profiles
                .into_iter()
                .find(|profile| profile.id == preferred)
                .map(|profile| profile.id)
                .or_else(|| Some("Default".to_owned()))
        } else {
            None
        };
        let profile = profile_selection.as_deref();
        if command == "new-tab"
            && profile.is_none()
            && !(cfg!(windows) && !text(prefs, "userDataPath").trim().is_empty())
        {
            platform::open_link(ctx, browser, channel, prefs, &links[0]).await?;
        } else {
            platform::launch(ctx, browser, channel, prefs, profile, launch).await?;
        }
        return Ok(sdk::no_view(message));
    }
    match operation {
        RUN => {
            let prefs = &payload["preferences"];
            let stored = if browser == Browser::Firefox {
                Value::Null
            } else {
                sdk::read_store(ctx, PROFILE_STORE).await?
            };
            let selected = text(&stored, browser.channel(prefs).name);
            *state = json!({"prefs":prefs,"query":"","profile":selected});
            refresh(browser, ctx, command, state).await
        }
        REFRESH => refresh(browser, ctx, command, state).await,
        SEARCH => {
            state["query"] = json!(text(payload, "searchText")
                .chars()
                .take(1024)
                .collect::<String>());
            render(browser, command, state)
        }
        ACTION => invoke(browser, ctx, command, payload, state).await,
        _ => Err("Unsupported browser operation".into()),
    }
}
