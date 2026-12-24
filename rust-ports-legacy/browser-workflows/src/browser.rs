use crate::{data, host, text};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, process::Stdio, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tokio::process::Command;

pub struct Browser {
    pub key: &'static str,
    pub name: &'static str,
    pub bundle: &'static str,
    pub directory: &'static str,
    pub scripting: &'static str,
}

pub const BROWSERS: &[Browser] = &[
    Browser { key: "Arc", name: "Arc", bundle: "company.thebrowser.Browser", directory: "Application Support/Arc/User Data/Default", scripting: "arc" },
    Browser { key: "Brave", name: "Brave Browser", bundle: "com.brave.Browser", directory: "Application Support/BraveSoftware/Brave-Browser/Default", scripting: "chromium" },
    Browser { key: "ChatGPTAtlas", name: "ChatGPT Atlas", bundle: "com.openai.atlas", directory: "Application Support/com.openai.atlas/browser-data/host", scripting: "" },
    Browser { key: "Chrome", name: "Google Chrome", bundle: "com.google.Chrome", directory: "Application Support/Google/Chrome/Default", scripting: "chromium" },
    Browser { key: "Comet", name: "Comet", bundle: "ai.perplexity.comet", directory: "Application Support/Comet/Default", scripting: "" },
    Browser { key: "Dia", name: "Dia", bundle: "company.thebrowser.dia", directory: "Application Support/Dia/User Data/Default", scripting: "arc" },
    Browser { key: "Edge", name: "Microsoft Edge", bundle: "com.microsoft.edgemac", directory: "Application Support/Microsoft Edge/Default", scripting: "chromium" },
    Browser { key: "Firefox", name: "Firefox", bundle: "org.mozilla.firefox", directory: "Application Support/Firefox/Profiles", scripting: "" },
    Browser { key: "Helium", name: "Helium", bundle: "net.imput.helium", directory: "Application Support/net.imput.helium/Default", scripting: "" },
    Browser { key: "Iridium", name: "Iridium", bundle: "de.iridiumbrowser.Iridium", directory: "Application Support/Iridium/Default", scripting: "" },
    Browser { key: "Opera", name: "Opera", bundle: "com.operasoftware.Opera", directory: "Application Support/com.operasoftware.Opera", scripting: "chromium" },
    Browser { key: "Orion", name: "Orion", bundle: "com.kagi.kagimacOS", directory: "Application Support/Orion/Defaults", scripting: "webkit" },
    Browser { key: "Safari", name: "Safari", bundle: "com.apple.Safari", directory: "Safari", scripting: "webkit" },
    Browser { key: "Sidekick", name: "Sidekick", bundle: "com.pushplaylabs.sidekick", directory: "Application Support/Sidekick/Default", scripting: "" },
    Browser { key: "Vivaldi", name: "Vivaldi", bundle: "com.vivaldi.Vivaldi", directory: "Application Support/Vivaldi/Default", scripting: "chromium" },
];

impl Browser {
    pub fn profile(&self, prefs: &Value) -> Result<PathBuf, String> {
        let override_path = text(prefs, &format!("profilePath{}", self.key)).trim();
        if !override_path.is_empty() {
            return Path::new(override_path).is_absolute()
                .then(|| PathBuf::from(override_path))
                .ok_or_else(|| "Set an absolute profile directory in extension settings".into());
        }
        let path = data::home()?.join("Library").join(self.directory);
        match self.key {
            "Firefox" => data::firefox_profile(&path).ok_or_else(|| "Firefox profile unavailable".into()),
            "ChatGPTAtlas" => Ok(path.join(data::last_profile(&path))),
            _ => Ok(path),
        }
    }

    pub fn app_path<'a>(&self, catalog: &'a Value) -> Option<&'a str> {
        catalog.as_array()?.iter().find_map(|app| {
            let path = text(app, "path");
            let matches = self.bundle.eq_ignore_ascii_case(text(app, "bundleId"))
                || self.name.eq_ignore_ascii_case(text(app, "name"))
                || self.key == "Firefox" && text(app, "name") == "Mozilla Firefox";
            (matches && Path::new(path).is_absolute() && !path.contains('\0')).then_some(path)
        })
    }
}

pub fn vivaldi() -> &'static Browser {
    BROWSERS.last().expect("Vivaldi browser definition")
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tab {
    pub browser: String,
    pub path: String,
    pub window: String,
    pub id: String,
    pub title: String,
    pub url: String,
    pub active: bool,
}

// Adapted from the wave 5 launcher. Values travel as argv, never as script source.
const SCRIPT: &str = include_str!("tabs.js");

async fn process(program: &str, args: &[&str]) -> Result<String, String> {
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        Command::new(program).args(args).stdin(Stdio::null()).kill_on_drop(true).output(),
    )
    .await.map_err(|_| "Browser operation timed out")?
    .map_err(|_| "Could not start browser operation")?;
    if !output.status.success() {
        return Err("Browser operation failed. Check macOS Automation permissions and refresh.".into());
    }
    String::from_utf8(output.stdout).map_err(|_| "Browser automation returned invalid text".into())
}

async fn mac_event(browser: &Browser, operation: &str, args: &[&str]) -> Result<Value, String> {
    let mut argv = vec!["-l", "JavaScript", "-e", SCRIPT, "--", browser.bundle, browser.scripting, operation];
    argv.extend_from_slice(args);
    let result = process("/usr/bin/osascript", &argv).await?;
    serde_json::from_str(&result).map_err(|_| "Browser automation returned unexpected data".into())
}

#[cfg(feature = "protocol-fixtures")]
mod fixture {
    use super::*;
    pub fn effect(name: &str, params: Value) -> Result<Option<Value>, String> {
        use std::{fs::OpenOptions, io::Write};
        let Some(path) = std::env::var_os("TEZBAR_BROWSER_FIXTURE_LOG") else { return Ok(None) };
        let mut file = OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
        writeln!(file, "{}", json!([name, params])).map_err(|e| e.to_string())?;
        let response = if name == "list" {
            let raw = std::env::var("TEZBAR_BROWSER_FIXTURE_TABS").unwrap_or_else(|_| "[]".into());
            serde_json::from_str(&raw).map_err(|e| e.to_string())?
        } else {
            json!(true)
        };
        Ok(Some(response))
    }
}

pub async fn list(ctx: &ExtensionContext, only_vivaldi: bool) -> Result<(Vec<Tab>, Vec<String>), String> {
    #[cfg(feature = "protocol-fixtures")]
    if let Some(result) = fixture::effect("list", json!({"vivaldi":only_vivaldi}))? {
        let tabs: Vec<Tab> = serde_json::from_value(result).map_err(|e| e.to_string())?;
        return Ok((tabs.into_iter().filter(|tab| !only_vivaldi || tab.browser == "Vivaldi").collect(), vec![]));
    }
    #[cfg(windows)]
    {
        let _ = (ctx, only_vivaldi);
        let tabs = tokio::task::spawn_blocking(crate::windows_tabs::list_tabs)
            .await.map_err(|_| "Windows tab enumeration interrupted")??;
        return Ok((tabs, vec![]));
    }
    #[cfg(not(windows))]
    {
        let catalog = host(ctx, "host.apps.list", json!({})).await?;
        let mut result = Vec::new();
        let mut failures = Vec::new();
        let mut scans = tokio::task::JoinSet::new();
        for browser in BROWSERS.iter()
            .filter(|b| !b.scripting.is_empty() && (!only_vivaldi || b.key == "Vivaldi"))
        {
            if let Some(path) = browser.app_path(&catalog) {
                let path = path.to_owned();
                scans.spawn(async move {
                    (browser, path, mac_event(browser, "list", &[]).await)
                });
            }
        }
        while let Some(scan) = scans.join_next().await {
            let (browser, path, tabs) = scan.map_err(|_| "Browser scan interrupted")?;
            match tabs.and_then(|value| serde_json::from_value::<Vec<Tab>>(value).map_err(|e| e.to_string())) {
                Ok(tabs) => result.extend(tabs.into_iter().map(|mut tab| {
                    tab.browser = browser.name.into();
                    tab.path.clone_from(&path);
                    tab
                })),
                Err(_) => failures.push(browser.name.to_owned()),
            }
        }
        result.sort_by(|a,b| a.browser.cmp(&b.browser));
        failures.sort();
        if only_vivaldi && vivaldi().app_path(&catalog).is_none() {
            return Err("Install Vivaldi to search its open tabs".into());
        }
        Ok((result, failures))
    }
}

pub async fn tab_action(tab: Tab, close: bool) -> Result<(), String> {
    if close && tab.id.starts_with("index:") {
        return Err("This browser does not expose a stable ID for the tab".into());
    }
    let action = if close { "close" } else { "focus" };
    #[cfg(feature = "protocol-fixtures")]
    if fixture::effect(action, json!(tab))?.is_some() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        tokio::task::spawn_blocking(move || crate::windows_tabs::tab_action(tab, close))
            .await.map_err(|_| "Windows tab action interrupted")?
    }
    #[cfg(not(windows))]
    {
        let browser = BROWSERS.iter().find(|browser| browser.name == tab.browser && !browser.scripting.is_empty())
            .ok_or("This browser does not support tab automation")?;
        if mac_event(browser, action, &[&tab.window, &tab.id, &tab.url, &tab.title]).await? != true {
            return Err("This tab is no longer available. Refresh the list.".into());
        }
        Ok(())
    }
}

pub async fn open(ctx: &ExtensionContext, url: &str, path: Option<&str>) -> Result<(), String> {
    match path {
        Some(app) => host(ctx, "host.shell.openWithApp", json!({"path":url,"appPath":app})).await?,
        None => host(ctx, "host.shell.open", json!({"target":url})).await?,
    };
    Ok(())
}

pub async fn launch_vivaldi(
    ctx: &ExtensionContext, operation: &str, profile: Option<&str>, url: &str,
) -> Result<(), String> {
    #[cfg(feature = "protocol-fixtures")]
    if fixture::effect(operation, json!({"profile":profile,"url":url}))?.is_some() {
        return Ok(());
    }
    let browser = vivaldi();
    let catalog = host(ctx, "host.apps.list", json!({})).await?;
    let path = browser.app_path(&catalog).ok_or("Install Vivaldi to open tabs or windows")?;
    match (operation, profile) {
        (_, Some(profile)) if !data::component(profile) => Err("Invalid Vivaldi profile".into()),
        ("new-tab", Some(profile)) => {
            let flag = format!("--profile-directory={profile}");
            process("/usr/bin/open", &["-n", "-a", path, "--args", &flag, if url.is_empty() { "about:blank" } else { url }]).await?;
            Ok(())
        }
        ("new-tab", None) if !url.is_empty() => open(ctx, url, Some(path)).await,
        _ => {
            let script = if operation == "new-window" {
                r#"tell application id "com.vivaldi.Vivaldi"
                    make new window
                    activate
                end tell"#
            } else {
                r#"tell application id "com.vivaldi.Vivaldi"
                    activate
                    if (count of windows) = 0 then
                        make new window
                    else
                        tell front window to make new tab
                    end if
                end tell"#
            };
            process("/usr/bin/osascript", &["-e", script]).await?;
            Ok(())
        }
    }
}
