use crate::{copy, host, no_view, read_json, text, toast, ui, web_url, Call, REFRESH, RUN};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult};

struct Browser {
    key: &'static str,
    name: &'static str,
    data: &'static str,
    app: &'static str,
}

impl Browser {
    fn selected(pref: &Value) -> Self {
        let (key, name, data, app) = match text(pref, "browser") {
            "chrome-canary" => (
                "chrome-canary",
                "Google Chrome Canary",
                "Google/Chrome Canary",
                "/Applications/Google Chrome Canary.app",
            ),
            "brave" => (
                "brave",
                "Brave Browser",
                "BraveSoftware/Brave-Browser",
                "/Applications/Brave Browser.app",
            ),
            "brave-origin" => (
                "brave-origin",
                "Brave Origin",
                "BraveSoftware/Brave-Origin",
                "/Applications/Brave Origin.app",
            ),
            _ => (
                "chrome",
                "Google Chrome",
                "Google/Chrome",
                "/Applications/Google Chrome.app",
            ),
        };
        Self {
            key,
            name,
            data,
            app,
        }
    }

    fn root(&self) -> Result<PathBuf, String> {
        #[cfg(feature = "fixtures")]
        if let Some(path) = std::env::var_os("TEZBAR_CHROME_FIXTURE") {
            return Ok(PathBuf::from(path).join(self.key));
        }
        if !cfg!(target_os = "macos") {
            return Err("Chrome Profiles requires macOS window automation.".into());
        }
        let home = std::env::var_os("HOME").ok_or("Home directory not found.")?;
        Ok(PathBuf::from(home)
            .join("Library/Application Support")
            .join(self.data))
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Profile {
    directory: String,
    name: String,
    given: String,
    account: String,
    email: String,
    used: f64,
}

impl Profile {
    fn labels(&self) -> Vec<String> {
        if self.given.is_empty() {
            vec![self.name.clone()]
        } else {
            vec![format!("{} ({})", self.given, self.name), self.name.clone()]
        }
    }
}

fn safe_directory(root: &Path, directory: &str) -> bool {
    !directory.is_empty()
        && directory.len() <= 160
        && !directory.contains(['\\', '/', ':'])
        && !directory.chars().any(char::is_control)
        && matches!(
            Path::new(directory).components().next(),
            Some(Component::Normal(_))
        )
        && root
            .join(directory)
            .canonicalize()
            .ok()
            .zip(root.canonicalize().ok())
            .is_some_and(|(path, base)| path.parent() == Some(base.as_path()) && path.is_dir())
}

fn profile_json(directory: &Path, name: &str, limit: u64) -> Result<Option<Value>, String> {
    let base = directory.canonicalize().map_err(|_| "Chrome data directory is unavailable.")?;
    let path = base.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => return Err("Chrome metadata must be a regular file in the selected data directory.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not inspect the selected Chrome metadata file.".into()),
    }
    let resolved = path.canonicalize().map_err(|_| "Chrome metadata file is unavailable.")?;
    if resolved.parent() != Some(base.as_path()) {
        return Err("Chrome metadata points outside its selected directory.".into());
    }
    read_json(&resolved, limit).map(Some)
}

fn profiles(root: &Path, prefs: &Value) -> Result<Vec<Profile>, String> {
    let data = profile_json(root, "Local State", 12 * 1024 * 1024)?
        .ok_or("Chrome Local State is missing.")?;
    let entries = data["profile"]["info_cache"]
        .as_object()
        .ok_or("Chrome did not provide profile information.")?;
    let mut rows = Vec::new();
    for (directory, cache) in entries.iter().take(300) {
        if !safe_directory(root, directory) {
            continue;
        }
        let name = ui::clean(text(cache, "name"), 150);
        if name.is_empty() {
            continue;
        }
        rows.push(Profile {
            directory: directory.clone(),
            name,
            given: ui::clean(text(cache, "gaia_given_name"), 100),
            account: ui::clean(text(cache, "gaia_name"), 130),
            email: ui::clean(text(cache, "user_name"), 200),
            used: cache["active_time"].as_f64().unwrap_or_default(),
        });
    }
    rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.directory.cmp(&b.directory))
    });
    if prefs["sortProfiles"] == "lastUsed" {
        rows.sort_by(|a, b| b.used.total_cmp(&a.used));
    }
    Ok(rows)
}

fn labels(profile: &Profile, profiles: &[Profile]) -> Vec<String> {
    profile
        .labels()
        .into_iter()
        .filter(|label| {
            !profiles
                .iter()
                .any(|other| other.directory != profile.directory && other.labels().contains(label))
        })
        .collect()
}

fn bookmarks(root: &Path, directory: &str) -> Result<Vec<Value>, String> {
    if !safe_directory(root, directory) {
        return Err("Profile directory is unavailable.".into());
    }
    let Some(data) = profile_json(&root.join(directory), "Bookmarks", 16 * 1024 * 1024)? else {
        return Ok(vec![]);
    };
    let roots = data["roots"]
        .as_object()
        .ok_or("Chrome bookmarks are missing their root folders.")?;
    let mut items = Vec::new();
    let mut stack: Vec<_> = roots
        .values()
        .rev()
        .map(|root| (root, String::new()))
        .collect();
    while let Some((item, parent)) = stack.pop() {
        if items.len() >= 4000 {
            break;
        }
        let name = ui::clean(text(item, "name"), 180);
        match text(item, "type") {
            "url" => {
                if let Some(url) =
                    web_url(text(item, "url")).filter(|url| url.as_str().len() <= 4096)
                {
                    items.push(json!({"url":url.as_str(),"name":name,"folder":parent}));
                }
            }
            "folder" => {
                let folder = if parent.is_empty() {
                    name
                } else {
                    format!("{parent} / {name}")
                };
                if let Some(children) = item["children"].as_array() {
                    stack.extend(children.iter().rev().map(|child| (child, folder.clone())));
                }
            }
            _ => {}
        }
    }
    Ok(items)
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Source {
    window: u64,
    tab: u64,
    url: String,
    label: String,
}

fn source_profile<'a>(source: &Source, profiles: &'a [Profile]) -> Result<&'a Profile, String> {
    let mut matches = profiles
        .iter()
        .filter(|profile| profile.labels().contains(&source.label));
    let profile = matches
        .next()
        .ok_or("The active tab's profile could not be identified.")?;
    if matches.next().is_some() {
        return Err("The active Chrome profile name is ambiguous.".into());
    }
    Ok(profile)
}

fn script(browser: &Browser) -> String {
    // Only the fixed, selected browser name enters the script text. User data is passed via argv.
    include_str!("chrome.applescript").replace("__BROWSER__", browser.name)
}

async fn current(browser: &Browser, root: &Path) -> Result<Source, String> {
    #[cfg(feature = "fixtures")]
    if std::env::var_os("TEZBAR_CHROME_FIXTURE").is_some() {
        let value = read_json(&root.join("active-tab.json"), 65536)?;
        if value["incognito"] == true {
            return Err("Incognito tabs cannot be moved.".into());
        }
        return serde_json::from_value(value).map_err(|_| "Invalid active tab fixture.".into());
    }
    let _ = root;
    let result = crate::process(
        "/usr/bin/osascript",
        &["-e", &script(browser), "--", "read"],
        7,
    )
    .await
    .map_err(|_| {
        "Could not identify the active tab. Check Chrome and macOS Automation permissions."
    })?;
    let raw = String::from_utf8(result).map_err(|_| "Chrome returned an invalid active tab.")?;
    let fields: Vec<_> = raw.trim_end_matches(['\r', '\n']).split('\u{1f}').collect();
    let [window, tab, url, label] = fields.as_slice() else {
        return Err("Chrome returned an invalid active tab.".into());
    };
    Ok(Source {
        window: window.parse().map_err(|_| "Invalid Chrome window ID.")?,
        tab: tab.parse().map_err(|_| "Invalid Chrome tab ID.")?,
        url: url.to_string(),
        label: label.to_string(),
    })
}

async fn browser_action(
    browser: &Browser,
    _root: &Path,
    all: &[Profile],
    profile: &Profile,
    action: &str,
    raw_url: &str,
    source: Option<&Source>,
    strict_focus: bool,
) -> Result<(), String> {
    let url = match action {
        "openUrl" | "move" => web_url(raw_url)
            .filter(|url| url.as_str().len() <= 8192)
            .ok_or("Only HTTP and HTTPS tabs are supported.")?
            .to_string(),
        "newTab" => "chrome://newtab/".into(),
        "focus" | "newWindow" => String::new(),
        _ => return Err("Unknown profile action.".into()),
    };
    let labels = labels(profile, all);
    if let Some(source) = source {
        if source_profile(source, all)?.directory == profile.directory
            || source.window == 0
            || source.tab == 0
        {
            return Err("Choose a different destination profile.".into());
        }
        if labels.is_empty() {
            return Err("The destination Chrome profile name is ambiguous.".into());
        }
    }
    #[cfg(feature = "fixtures")]
    if std::env::var_os("TEZBAR_CHROME_FIXTURE").is_some() {
        use std::io::Write;
        if let Some(source) = source {
            if current(browser, _root).await? != *source {
                return Err("The source tab changed. Run the command again.".into());
            }
        }
        if action == "focus" && strict_focus && labels.is_empty() {
            return Err("Cannot identify the requested profile window.".into());
        }
        let log = _root.join("activation.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(log)
            .map_err(|e| e.to_string())?;
        writeln!(
            file,
            "{}",
            json!({"profile":profile.directory,"action":action,"url":url,"source":source})
        )
        .map_err(|e| e.to_string())?;
        return Ok(());
    }
    let argv;
    let code = script(browser);
    let mut cold_start = false;
    if action != "newWindow" && (!labels.is_empty() || (action == "focus" && strict_focus)) {
        let window = source.map(|s| s.window.to_string()).unwrap_or_default();
        let tab = source.map(|s| s.tab.to_string()).unwrap_or_default();
        let original = source.map(|s| s.url.as_str()).unwrap_or_default();
        argv = [
            "-e",
            &code,
            "--",
            action,
            &url,
            &window,
            &tab,
            original,
            labels.first().map_or("", String::as_str),
            labels.get(1).map_or("", String::as_str),
        ];
        if let Ok(output) = crate::process("/usr/bin/osascript", &argv, 12).await {
            cold_start = String::from_utf8_lossy(&output).trim() == "browser-not-running";
            if !cold_start {
                return Ok(());
            }
        }
        if source.is_some() {
            return Err("Could not confirm the Chrome tab move. Check both profile windows before retrying.".into());
        }
    }
    if action == "focus" && strict_focus && !cold_start {
        return Err("Could not focus the profile. Use New Window or review macOS Accessibility and Automation permissions.".into());
    }
    let profile_arg = format!("--profile-directory={}", profile.directory);
    let mut args = vec!["-n", "-a", browser.app, "--args", &profile_arg];
    if action == "focus" || action == "newWindow" {
        args.push("--new-window");
    }
    if !url.is_empty() {
        args.push(&url);
    }
    crate::process("/usr/bin/open", &args, 6).await?;
    Ok(())
}

fn hidden(value: &Value, key: &str) -> BTreeSet<String> {
    value[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

async fn done(call: &Call<'_>, title: &str) -> CoreResult {
    if call.prefs()["popToRootAfterOpen"] == true {
        host(
            call.ctx,
            "host.navigation.popToRoot",
            json!({"sessionId":call.input["sessionId"],"clearSearch":false}),
        )
        .await?;
    }
    Ok(toast(title, "", true))
}

fn typed_url(query: &str, prefs: &Value) -> Option<url::Url> {
    if let Some(url) = web_url(query) {
        return Some(url);
    }
    if !query.chars().any(char::is_whitespace) && query.contains('.') {
        if let Some(url) = web_url(&format!("https://{query}")) {
            return Some(url);
        }
    }
    let template = text(prefs, "newTabURL");
    let pattern = if template.is_empty() {
        "https://google.com/search?q=%query%"
    } else {
        template
    };
    web_url(&pattern.replace(
        "%query%",
        &url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>(),
    ))
}

fn render_profiles(
    call: &mut Call<'_>,
    all: &[Profile],
    hidden: &BTreeSet<String>,
    source: Option<&Source>,
) -> CoreResult {
    let query = call.query();
    let term = query.to_lowercase();
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    let from = source
        .map(|tab| source_profile(tab, all))
        .transpose()?
        .map(|p| p.directory.as_str());
    let show_hidden = call.state["showHidden"] == true && from.is_none();
    if !hidden.is_empty() && from.is_none() {
        view.global(
            if show_hidden {
                "Show Visible Profiles"
            } else {
                "Show Hidden Profiles"
            },
            "showHidden",
            Value::Null,
        );
    }
    for profile in all {
        if from == Some(&profile.directory) || hidden.contains(&profile.directory) != show_hidden {
            continue;
        }
        let searchable = format!(
            "{} {} {} {}",
            profile.name, profile.given, profile.account, profile.email
        )
        .to_lowercase();
        if !term
            .split_whitespace()
            .all(|term| searchable.contains(term))
        {
            continue;
        }
        let ids = if source.is_some() {
            vec![view.action(
                "Move Tab Here",
                "move",
                json!({"profile":profile.directory}),
            )]
        } else {
            let bookmark = view.action(
                "Show Bookmarks",
                "bookmarks",
                json!({"profile":profile.directory}),
            );
            let focus = view.action(
                "Bring to Front",
                "focus",
                json!({"profile":profile.directory}),
            );
            let mut items = if call.prefs()["directSwitch"] == true {
                vec![focus, bookmark]
            } else {
                vec![bookmark, focus]
            };
            items.push(view.action("New Tab", "newTab", json!({"profile":profile.directory})));
            items.push(view.action(
                "New Window",
                "newWindow",
                json!({"profile":profile.directory}),
            ));
            items.push(view.action(
                if show_hidden {
                    "Unhide Profile"
                } else {
                    "Hide Profile"
                },
                "hide",
                json!({"profile":profile.directory}),
            ));
            items
        };
        rows.push(view.row(&profile.name, &profile.email, ids));
    }
    let title = if source.is_some() {
        "Move Current Tab to Another Profile"
    } else {
        "Switch Profiles"
    };
    Ok(view.list(
        call.state,
        title,
        Some(&query),
        rows,
        "No matching profiles",
    ))
}

fn render_bookmarks(call: &mut Call<'_>, directory: &str, profile: &Profile) -> Value {
    let query = call.query();
    let term = query.to_lowercase();
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    view.global("Back to Profiles", "back", Value::Null);
    if !query.trim().is_empty() {
        if let Some(url) = typed_url(query.trim(), call.prefs()) {
            let id = view.action(
                "Open Search or URL in Profile",
                "openUrl",
                json!({"profile":directory,"url":url.as_str()}),
            );
            rows.push(view.row("Open Search or URL in Profile", url.as_str(), vec![id]));
        }
    } else {
        let id = view.action("New Tab", "newTab", json!({"profile":directory}));
        rows.push(view.row("New Tab", "", vec![id]));
    }
    for item in call.state["bookmarks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            format!(
                "{} {} {}",
                text(item, "name"),
                text(item, "folder"),
                text(item, "url")
            )
            .to_lowercase()
            .contains(&term)
        })
        .take(120)
    {
        let url = text(item, "url");
        let id = view.action(
            "Open Bookmark",
            "openUrl",
            json!({"profile":directory,"url":url}),
        );
        let copy = view.action("Copy Bookmark URL", "copy", json!({"url":url}));
        rows.push(view.row(text(item, "name"), text(item, "folder"), vec![id, copy]));
    }
    view.list(
        call.state,
        &profile.name,
        Some(&query),
        rows,
        "No bookmarks found",
    )
}

pub async fn handle(call: &mut Call<'_>) -> CoreResult {
    if (call.command == "open-profile" && call.op != RUN)
        || (call.command == "move-current-tab" && call.op == REFRESH)
    {
        return Ok(sdk::unchanged());
    }
    let browser = Browser::selected(call.prefs());
    let root = browser.root()?;
    let all = profiles(&root, call.prefs())?;
    let hidden_store = sdk::read_store(call.ctx, "hidden-profiles").await?;
    let hidden = hidden(&hidden_store, browser.key);
    if call.command == "open-profile" {
        let context = call
            .input
            .get("launchContext")
            .filter(|v| v.is_object())
            .unwrap_or(&call.input["argumentValues"]);
        let directory = text(context, "directory");
        let profile = all
            .iter()
            .find(|profile| profile.directory == directory)
            .ok_or("Choose an existing Chrome profile directory.")?;
        let action = text(context, "action");
        let action = if action.is_empty() { "newTab" } else { action };
        if action == "move" {
            return Err("Use Move Current Tab to move a tab.".into());
        }
        browser_action(
            &browser,
            &root,
            &all,
            profile,
            action,
            text(context, "url"),
            None,
            call.prefs()["focusWithoutNewWindow"] == true,
        )
        .await?;
        return Ok(no_view("Chrome Profile Opened", &profile.name, true));
    }
    if call.command == "move-current-tab" && call.op == RUN {
        let source = current(&browser, &root).await?;
        let from = source_profile(&source, &all)?;
        if web_url(&source.url).is_none() {
            return Err("Open an HTTP or HTTPS tab before moving it.".into());
        }
        let mut destinations = all.iter().filter(|profile| {
            profile.directory != from.directory && !hidden.contains(&profile.directory)
        });
        if let Some(profile) = destinations.next() {
            if destinations.next().is_none() {
                browser_action(
                    &browser,
                    &root,
                    &all,
                    profile,
                    "move",
                    &source.url,
                    Some(&source),
                    false,
                )
                .await?;
                return done(call, "Tab Moved").await;
            }
        } else {
            return Err("Add or unhide another Chrome profile before moving this tab.".into());
        }
        call.state["source"] = json!(source);
    }
    let data = call.data().clone();
    let directory = text(&data, "profile");
    let profile = all.iter().find(|profile| profile.directory == directory);
    match call.verb() {
        "back" => {
            call.state["profile"] = Value::Null;
            call.state["query"] = Value::Null;
        }
        "showHidden" => call.state["showHidden"] = json!(call.state["showHidden"] != true),
        "bookmarks" => {
            call.state["bookmarks"] = json!(bookmarks(&root, directory)?);
            call.state["profile"] = json!(directory);
            call.state["query"] = Value::Null;
        }
        "copy" => return copy(call.ctx, text(&data, "url")).await,
        "hide" => {
            let directory = profile
                .ok_or("Chrome profile is unavailable.")?
                .directory
                .clone();
            let key = browser.key;
            sdk::update_store(call.ctx, "hidden-profiles", move |store| {
                let mut entries = self::hidden(store, key);
                if !entries.remove(&directory) {
                    entries.insert(directory);
                }
                store[key] = json!(entries);
                Ok(())
            })
            .await?;
            let hidden = self::hidden(
                &sdk::read_store(call.ctx, "hidden-profiles").await?,
                browser.key,
            );
            return render_profiles(call, &all, &hidden, None);
        }
        "focus" | "newTab" | "newWindow" | "openUrl" | "move" => {
            let source: Option<Source> = if call.verb() == "move" {
                Some(
                    serde_json::from_value(call.state["source"].clone())
                        .map_err(|_| "Run Move Current Tab again.")?,
                )
            } else {
                None
            };
            let url = source
                .as_ref()
                .map(|s| s.url.as_str())
                .unwrap_or(text(&data, "url"));
            browser_action(
                &browser,
                &root,
                &all,
                profile.ok_or("Chrome profile is unavailable.")?,
                call.verb(),
                url,
                source.as_ref(),
                call.prefs()["focusWithoutNewWindow"] == true,
            )
            .await?;
            if source.is_some() {
                call.state["source"] = Value::Null;
                call.state["actions"] = json!({});
                let mut view = ui::View::default().detail(
                    call.state,
                    "Move Current Tab to Another Profile",
                    "Tab moved.",
                );
                view["effects"] = toast("Tab Moved", "", true)["effects"].clone();
                return Ok(view);
            }
            return done(call, "Chrome Profile Opened").await;
        }
        _ => {}
    }
    if let Some(profile) = all
        .iter()
        .find(|profile| call.state["profile"] == profile.directory)
    {
        return Ok(render_bookmarks(call, &profile.directory, profile));
    }
    let source: Option<Source> =
        serde_json::from_value(call.state["source"].clone()).unwrap_or_default();
    render_profiles(call, &all, &hidden, source.as_ref())
}
