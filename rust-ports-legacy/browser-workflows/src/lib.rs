mod browser;
mod data;
#[cfg(windows)]
mod windows_tabs;

use browser::{Tab, BROWSERS};
use data::{HistoryFormat, Page, Profile};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::Path, sync::atomic::{AtomicU64, Ordering}};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Workflow { History, Tabs, Vivaldi }

impl Extension for Workflow {
    fn id(&self) -> &'static str {
        match self {
            Self::History => "com.tezbar.native.browser-history",
            Self::Tabs => "com.tezbar.native.browser-tabs",
            Self::Vivaldi => "com.tezbar.native.vivaldi",
        }
    }

    fn version(&self) -> &'static str { env!("CARGO_PKG_VERSION") }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::History => &["search-history"],
            Self::Tabs => &["index"],
            Self::Vivaldi => &["new-tab", "new-window", "search-tab", "search-history", "search-bookmarks"],
        }
    }

    fn handle<'a>(
        &'a self, ctx: &'a ExtensionContext, command: &'a str, operation: &'a str,
        payload: &'a Value, state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.dispatch(ctx, command, operation, payload, state).await
        })
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn web_url(input: &str) -> Option<String> {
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

async fn host(ctx: &ExtensionContext, method: &str, args: Value) -> CoreResult {
    let answer = ctx.host(method, args).await?;
    if answer == false || answer["ok"] == false || answer["success"] == false {
        return Err(format!("Tezbar rejected {method}"));
    }
    Ok(answer)
}

fn search_url(engine: &str, query: &str) -> Option<String> {
    let template = match engine {
        "Bing" => "https://www.bing.com/search?q={{query}}",
        "Baidu" => "https://www.baidu.com/s?wd={{query}}",
        "Brave" => "https://search.brave.com/search?q={{query}}",
        "DuckDuckGo" => "https://duckduckgo.com/?q={{query}}",
        "" | "Google" => "https://www.google.com/search?q={{query}}",
        custom => custom,
    };
    web_url(&template.replace("{{query}}", &sdk::encode_component(query)))
}

#[derive(Clone, Serialize, Deserialize)]
enum Route {
    Open { url: String, browser: String },
    Vivaldi { url: String, profile: Option<String> },
    Focus(Tab),
    Close(Tab),
    Copy(String),
    Settings,
    Refresh,
    Choose(Vec<String>),
}

impl Route {
    fn open(url: &str, browser: &str) -> Self {
        Self::Open { url: url.into(), browser: browser.into() }
    }
}

#[derive(Default)]
struct List {
    actions: Vec<Value>,
    routes: serde_json::Map<String, Value>,
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

impl List {
    fn action(&mut self, label: &str, route: Route) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("browser-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes.insert(id.clone(), json!(route));
        self.actions.push(json!({"id":id,"title":label,"kind":"action"}));
        id
    }

    fn row(&mut self, title: &str, subtitle: &str, options: Vec<(&str, Route)>) -> Value {
        let ids: Vec<_> = options.into_iter().map(|(label, route)| self.action(label, route)).collect();
        node("List.Item", json!({"id":ids.first(),"title":title,"subtitle":subtitle,"actionIds":ids}), vec![])
    }

    fn dropdown(&mut self, label: &str, value: &str, choices: &[(String, String)]) -> Value {
        let action = self.action(label, Route::Choose(choices.iter().map(|(id, _)| id.clone()).collect()));
        let children = choices.iter().map(|(id, title)|
            node("List.Dropdown.Item", json!({"value":id,"title":title}), vec![])
        ).collect();
        node("List.Dropdown", json!({"actionId":action,"value":value,"tooltip":label}), children)
    }

    fn status(&mut self, title: &str, detail: &str, settings: bool) -> Value {
        let mut actions = vec![("Refresh", Route::Refresh)];
        if settings { actions.push(("Open Extension Settings", Route::Settings)); }
        self.row(title, detail, actions)
    }
}

fn section(title: &str, children: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), children)
}

fn history_rows(list: &mut List, pref: &Value, pages: Vec<Page>, origin: &str, apps: &Value) -> Vec<Value> {
    let default = match text(pref, "defaultBrowser") {
        "" | "Default" => "",
        "Originator" => origin,
        other => other,
    };
    let installed: Vec<_> = BROWSERS.iter().filter(|browser| browser.app_path(apps).is_some())
        .map(|browser| (browser.key, format!("Open in {}", browser.name))).collect();
    pages.into_iter().map(|page| {
        let primary = if default.is_empty() { "Open in Default Browser".into() }
            else if let Some(browser) = BROWSERS.iter().find(|browser| browser.key == default) {
                format!("Open in {}", browser.name)
            } else { "Open in Default Browser".into() };
        let mut options = vec![
            (primary.as_str(), Route::open(&page.url, default)),
            ("Copy URL", Route::Copy(page.url.clone())),
        ];
        if !default.is_empty() {
            options.push(("Open in Default Browser", Route::open(&page.url, "")));
        }
        options.extend(installed.iter().filter(|(key, _)| *key != default)
            .map(|(key, label)| (label.as_str(), Route::open(&page.url, key))));
        list.row(&page.title, &format!("{}  {}", page.url, page.detail), options)
    }).collect()
}

fn render_history(list: &mut List, state: &Value, query: &str, children: &mut Vec<Value>) {
    let prefs = &state["prefs"];
    let mut enabled: Vec<_> = BROWSERS.iter()
        .filter(|browser| prefs[format!("enable{}", browser.key)] == true).collect();
    if enabled.is_empty() {
        children.push(list.status("Enable a browser in Extension Settings", "", true));
        return;
    }
    enabled.sort_by_key(|browser| browser.key != text(prefs, "firstInResults"));
    let mut found = false;
    let mut issues = Vec::new();
    for browser in enabled {
        let format = match browser.key {
            "Firefox" => HistoryFormat::Gecko,
            "Safari" => HistoryFormat::Safari,
            "Orion" => HistoryFormat::Orion,
            _ => HistoryFormat::Chromium,
        };
        let pages = browser.profile(prefs).and_then(|dir| data::history(&dir, format, query, 30));
        match pages {
            Ok(pages) if !pages.is_empty() => {
                found = true;
                let rows = history_rows(list, prefs, pages, browser.key, &state["apps"]);
                children.push(section(browser.name, rows));
            }
            Err(error) => issues.push(list.status(&format!("{} history unavailable", browser.name), &error, true)),
            _ => {}
        }
    }
    if !found && !query.is_empty() {
        if let Some(url) = search_url(text(prefs, "searchEngine"), query) {
            children.push(list.row("Search in Browser", query, vec![("Search in Browser", Route::open(&url, ""))]));
        } else {
            children.push(list.status("Invalid search engine URL", "Use an HTTP or HTTPS URL", true));
        }
    }
    if !issues.is_empty() { children.push(section("Unavailable Profiles", issues)); }
    if children.is_empty() { children.push(list.status("No browser history found", "", true)); }
}

fn tab_rows(list: &mut List, state: &Value, query: &str, filter: &str, allow_close: bool) -> Vec<Value> {
    let mut tabs: Vec<Tab> = serde_json::from_value(state["tabs"].clone()).unwrap_or_default();
    if state["prefs"]["recentOnTop"] != false { tabs.sort_by_key(|tab| !tab.active); }
    tabs.into_iter().filter(|tab| {
        (filter.is_empty() || filter == tab.browser)
            && data::matches(query, &[&tab.title, &tab.url, &tab.browser])
    }).take(200).map(|tab| {
        let url = web_url(&tab.url);
        let mut actions = vec![("Switch to Tab", Route::Focus(tab.clone()))];
        if let Some(url) = url.as_ref() {
            actions.push(("Copy URL", Route::Copy(url.clone())));
            if allow_close {
                actions.push(("Open URL in Default Browser", Route::open(url, "")));
            }
        }
        if allow_close && !tab.id.starts_with("index:") {
            actions.push(("Close Tab", Route::Close(tab.clone())));
        }
        let domain = if state["prefs"]["showDomain"] == false {
            None
        } else {
            url.and_then(|url| Url::parse(&url).ok()).and_then(|url| url.host_str().map(str::to_owned))
        };
        let detail = match domain {
            Some(domain) => format!("{} · {domain}", tab.browser),
            None => tab.browser.clone(),
        };
        let title = if tab.title.is_empty() { "Untitled tab" } else { &tab.title };
        list.row(title, &detail, actions)
    }).collect()
}

fn tab_issues(list: &mut List, state: &Value, children: &mut Vec<Value>) {
    if let Some(error) = state["tabError"].as_str() {
        children.push(list.status("Could not read open tabs", error, false));
    }
    if let Some(failures) = state["tabFailures"].as_array().filter(|failures| !failures.is_empty()) {
        let browsers = failures.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        children.push(list.status("Check macOS Automation permissions", &browsers, false));
    }
}

fn render_tabs(list: &mut List, state: &Value, query: &str, props: &mut Value, children: &mut Vec<Value>) {
    let mut browsers: Vec<_> = state["tabs"].as_array().into_iter().flatten()
        .filter_map(|tab| tab["browser"].as_str()).collect();
    browsers.sort_unstable();
    browsers.dedup();
    let chosen = text(state, "choice");
    let filter = if browsers.contains(&chosen) { chosen } else { "" };
    if browsers.len() > 1 {
        let mut choices = vec![(String::new(), "All Browsers".into())];
        choices.extend(browsers.into_iter().map(|name| (name.into(), name.into())));
        props["searchBarAccessory"] = list.dropdown("Filter by Browser", filter, &choices);
    }
    let rows = tab_rows(list, state, query, filter, true);
    if !rows.is_empty() { children.push(section("Open Tabs", rows)); }
    if !query.is_empty() {
        if let Some(url) = search_url(text(&state["prefs"], "searchEngine"), query) {
            children.push(list.row("Search the Web", query, vec![("Search the Web", Route::open(&url, ""))]));
        }
    }
    tab_issues(list, state, children);
    if children.is_empty() { children.push(list.status("No open browser tabs found", "", true)); }
}

fn profile_route(prefs: &Value, current: &str, origin: &str, url: String) -> Route {
    let profile = match text(prefs, "openTabInProfile") {
        "profile_current" => Some(current.into()),
        "profile_original" => Some(if origin.is_empty() { current } else { origin }.into()),
        _ => None,
    };
    Route::Vivaldi { url, profile }
}

fn render_vivaldi(list: &mut List, state: &Value, command: &str, query: &str, props: &mut Value, children: &mut Vec<Value>) {
    let prefs = &state["prefs"];
    let current = text(state, "choice");
    let mut profiles: Vec<Profile> = serde_json::from_value(state["profiles"].clone()).unwrap_or_default();
    profiles.sort_by_key(|profile| profile.id != current);
    if command != "search-tab" && profiles.len() > 1 {
        let choices: Vec<_> = profiles.iter().map(|profile| (profile.id.clone(), profile.name.clone())).collect();
        props["searchBarAccessory"] = list.dropdown("Select Vivaldi Profile", current, &choices);
    }
    if command == "new-tab" {
        let url = if query.is_empty() { Some(String::new()) }
            else { web_url(query).or_else(|| search_url("Google", query)) };
        if let Some(url) = url {
            let title = if query.is_empty() { "Open Empty Tab".into() } else { format!("Open or Search “{query}”") };
            children.push(list.row(&title, "", vec![("Open in Vivaldi", profile_route(prefs, current, "", url))]));
        }
    }
    if matches!(command, "new-tab" | "search-tab") {
        let rows = tab_rows(list, state, query, "", false);
        if !rows.is_empty() { children.push(section("Open Tabs", rows)); }
        tab_issues(list, state, children);
    }
    if command != "search-tab" {
        let root = Path::new(text(state, "root"));
        for profile in profiles.into_iter().filter(|profile| command == "new-tab" || profile.id == current) {
            let dir = root.join(&profile.id);
            let pages = if command == "search-bookmarks" { data::bookmarks(&dir, query) }
                else { data::history(&dir, HistoryFormat::Chromium, query, 30) };
            let rows = match pages {
                Ok(pages) => pages.into_iter().map(|page| {
                    let route = profile_route(prefs, current, &profile.id, page.url.clone());
                    list.row(&page.title, &format!("{}  {}", page.url, page.detail), vec![
                        ("Open in Vivaldi", route),
                        ("Copy URL", Route::Copy(page.url.clone())),
                        ("Open in This Profile", Route::Vivaldi { url: page.url, profile: Some(profile.id.clone()) }),
                    ])
                }).collect::<Vec<_>>(),
                Err(error) if command != "new-tab" => vec![list.status("Could not read profile data", &error, false)],
                Err(_) => vec![],
            };
            if !rows.is_empty() { children.push(section(&profile.name, rows)); }
        }
    }
    if children.is_empty() {
        let kind = match command { "search-tab" => "tabs", "search-bookmarks" => "bookmarks", _ => "history" };
        children.push(list.status(&format!("No Vivaldi {kind} found"), "", false));
    }
}

fn render(workflow: Workflow, command: &str, state: &mut Value) -> CoreResult {
    let query = text(state, "query");
    let mut list = List::default();
    let mut props = json!({"searchText":query,"filtering":false,"__hasServerSearch":true});
    let mut children = Vec::new();
    let title = match workflow {
        Workflow::History => {
            render_history(&mut list, state, query, &mut children);
            "Search Browser History"
        }
        Workflow::Tabs => {
            render_tabs(&mut list, state, query, &mut props, &mut children);
            "Search Browser Tabs"
        }
        Workflow::Vivaldi => {
            render_vivaldi(&mut list, state, command, query, &mut props, &mut children);
            match command {
                "new-tab" => "New Tab",
                "search-tab" => "Search Tabs",
                "search-bookmarks" => "Search Bookmarks",
                _ => "Search History",
            }
        }
    };
    state["routes"] = Value::Object(list.routes);
    Ok(sdk::view(title, node("List", props, children), list.actions))
}

const STORE: &str = "browser-workflow-choice";

impl Workflow {
    async fn refresh(self, ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
        if self == Self::History {
            state["apps"] = host(ctx, "host.apps.list", json!({})).await.unwrap_or(Value::Null);
        }
        if self == Self::Vivaldi && command != "search-tab" {
            let root = data::home()?.join("Library/Application Support/Vivaldi");
            let profiles = data::profiles(&root);
            let choice = text(state, "choice");
            if !profiles.iter().any(|profile| profile.id == choice) {
                let last = data::last_profile(&root);
                state["choice"] = json!(profiles.iter().find(|profile| profile.id == last).unwrap_or(&profiles[0]).id);
            }
            state["root"] = json!(root);
            state["profiles"] = json!(profiles);
        }
        if self == Self::Tabs || matches!(command, "search-tab" | "new-tab") {
            state["tabs"] = json!([]);
            state["tabError"] = Value::Null;
            state["tabFailures"] = json!([]);
            match browser::list(ctx, self == Self::Vivaldi).await {
                Ok((tabs, failures)) => {
                    state["tabs"] = json!(tabs);
                    state["tabFailures"] = json!(failures);
                }
                Err(error) => state["tabError"] = json!(error),
            }
        }
        render(self, command, state)
    }

    async fn dispatch(
        self, ctx: &ExtensionContext, command: &str, operation: &str, payload: &Value, state: &mut Value,
    ) -> CoreResult {
        match operation {
            "extension:run-command" if command == "new-window" => {
                browser::launch_vivaldi(ctx, "new-window", None, "").await?;
                Ok(sdk::no_view("Opened a Vivaldi window"))
            }
            "extension:run-command" => {
                let prefs = &payload["preferences"];
                let remember = self == Self::Vivaldi || self == Self::Tabs && prefs["rememberFilterTag"] == true;
                let saved = if remember { sdk::read_store(ctx, STORE).await? } else { Value::Null };
                *state = json!({"prefs":prefs,"query":"","choice":text(&saved, "choice"),"remember":remember});
                self.refresh(ctx, command, state).await
            }
            "extension:refresh-session" => self.refresh(ctx, command, state).await,
            "extension:search-text-changed" => {
                state["query"] = json!(text(payload, "searchText").chars().take(1024).collect::<String>());
                render(self, command, state)
            }
            "extension:invoke-action" => {
                let id = text(payload, "actionId");
                let route: Route = serde_json::from_value(state["routes"][id].clone())
                    .map_err(|_| "This browser action is no longer available")?;
                match route {
                    Route::Refresh => return self.refresh(ctx, command, state).await,
                    Route::Choose(choices) => {
                        let choice = text(&payload["formValues"], "value").to_owned();
                        if !choices.contains(&choice) { return Err("This selection is unavailable".into()); }
                        if state["remember"] == true {
                            let saved = choice.clone();
                            sdk::update_store(ctx, STORE, move |store| { store["choice"] = json!(saved); Ok(()) }).await?;
                        }
                        state["choice"] = json!(choice);
                        return render(self, command, state);
                    }
                    Route::Settings => {
                        host(ctx, "host.settings.open", json!({"section": "extensions"})).await?;
                        return Ok(sdk::unchanged());
                    }
                    Route::Copy(url) => {
                        host(ctx, "host.clipboard.write", json!({"text":url})).await?;
                        return Ok(sdk::unchanged());
                    }
                    Route::Close(tab) => {
                        browser::tab_action(tab, true).await?;
                        return self.refresh(ctx, command, state).await;
                    }
                    Route::Focus(tab) => browser::tab_action(tab, false).await?,
                    Route::Vivaldi { url, profile } => {
                        browser::launch_vivaldi(ctx, "new-tab", profile.as_deref(), &url).await?;
                    }
                    Route::Open { url, browser } => {
                        let path = if browser.is_empty() {
                            None
                        } else {
                            let selected = BROWSERS.iter().find(|b| b.key == browser).ok_or("Unknown browser")?;
                            let apps = host(ctx, "host.apps.list", json!({})).await?;
                            Some(selected.app_path(&apps).ok_or_else(|| format!("{} was not found", selected.name))?.to_owned())
                        };
                        browser::open(ctx, &url, path.as_deref()).await?;
                    }
                }
                let _ = host(ctx, "host.window.visibility", json!({"visible":false})).await;
                Ok(sdk::unchanged())
            }
            "extension:dispose-session" => Ok(sdk::unchanged()),
            _ => Err("Unsupported browser operation".into()),
        }
    }
}
