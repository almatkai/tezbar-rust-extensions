use crate::{data, text, Browser, Channel};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tokio::process::Command;

pub async fn host(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let result = ctx.host(method, params).await?;
    if result == false || result["ok"] == false || result["success"] == false {
        return Err(format!("Tezbar rejected {method}"));
    }
    Ok(result)
}

fn catalog_application<'a>(apps: &'a Value, channel: &Channel, mac: bool) -> Option<&'a str> {
    apps.as_array()?.iter().find_map(|app| {
        let name = text(app, "name");
        let path = text(app, "path");
        let matches = if mac {
            let bundle = text(app, "bundleId");
            channel.mac_ids[0].eq_ignore_ascii_case(bundle)
                || (name.eq_ignore_ascii_case(channel.name)
                    && channel
                        .mac_ids
                        .iter()
                        .skip(1)
                        .any(|id| bundle.eq_ignore_ascii_case(id)))
        } else {
            [channel.name, channel.windows_alias]
                .iter()
                .any(|alias| name.eq_ignore_ascii_case(alias))
        };
        (matches && Path::new(path).is_absolute() && !path.contains('\0')).then_some(path)
    })
}

fn windows_executable(
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
) -> Result<Option<PathBuf>, String> {
    if !cfg!(windows) {
        return Ok(None);
    }
    if browser == Browser::Brave {
        let override_path = text(prefs, "bravePath").trim();
        if !override_path.is_empty() {
            let path = PathBuf::from(override_path);
            if path.is_absolute()
                && path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            {
                return Ok(Some(path));
            }
            return Err("Set Brave Executable to an existing absolute .exe path".into());
        }
    }
    let local = dirs::data_local_dir();
    let locations = [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        local.clone(),
        local.map(|path| path.join("Programs")),
    ];
    Ok(locations
        .into_iter()
        .flatten()
        .filter(|root| root.is_absolute())
        .map(|root| {
            root.join(channel.windows_root)
                .join(channel.windows_executable)
        })
        .find(|path| path.is_file()))
}

async fn application(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    require_executable: bool,
) -> Result<PathBuf, String> {
    let catalog = host(ctx, "host.apps.list", json!({})).await?;
    let path = catalog_application(&catalog, channel, cfg!(target_os = "macos"));
    if cfg!(windows)
        && (require_executable || path.is_none() || !text(prefs, "bravePath").trim().is_empty())
    {
        // Prefer the exact known executable over Start Menu shortcuts for an installed channel.
        if let Some(exe) = windows_executable(browser, channel, prefs)? {
            return Ok(exe);
        }
    }
    path.map(PathBuf::from).ok_or_else(|| {
        format!(
            "{} was not found. Check installation or select another browser build.",
            channel.name
        )
    })
}

pub async fn open_link(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    url: &str,
) -> Result<(), String> {
    let path = application(ctx, browser, channel, prefs, false).await?;
    let path = path
        .to_str()
        .ok_or("Browser application path is not Unicode")?;
    host(
        ctx,
        "host.shell.openWithApp",
        json!({"path":url,"appPath":path}),
    )
    .await?;
    Ok(())
}

pub enum Launch<'a> {
    FirefoxWindow(&'a str),
    NewWindow(&'a str),
    PrivateWindow(Option<&'a str>),
    Workspace(&'a str),
    Links(&'a [String]),
}

pub fn launch_args(profile: Option<&str>, operation: Launch<'_>) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    if let Some(profile) = profile {
        if !data::component(profile) {
            return Err("Invalid browser profile".into());
        }
        args.push(format!("--profile-directory={profile}"));
    }
    match operation {
        Launch::FirefoxWindow(url) => args.extend(["-new-window".into(), url.into()]),
        Launch::NewWindow(url) => args.extend(["--new-window".into(), url.into()]),
        Launch::PrivateWindow(url) => {
            args.push("--incognito".into());
            args.extend(url.map(str::to_owned));
        }
        Launch::Links(urls) => args.extend(urls.iter().cloned()),
        Launch::Workspace(id) => {
            if !data::component(id) {
                return Err("Invalid workspace identifier".into());
            }
            args.push(format!("--launch-workspace={id}"));
        }
    }
    Ok(args)
}

pub async fn launch(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    profile: Option<&str>,
    operation: Launch<'_>,
) -> Result<(), String> {
    let path = application(ctx, browser, channel, prefs, true).await?;
    let mut args = launch_args(profile, operation)?;
    if (browser == Browser::Edge || (browser == Browser::Brave && cfg!(windows)))
        && !text(prefs, "userDataPath").trim().is_empty()
    {
        let root = data::root(browser, channel, prefs)?;
        let root = root.to_str().ok_or("Brave User Data path is not Unicode")?;
        args.insert(0, format!("--user-data-dir={root}"));
    }
    #[cfg(windows)]
    {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            || !path.is_file()
        {
            return Err("Browser options require its executable. Install the selected channel in a standard location or configure Brave Executable.".into());
        }
        tokio::task::spawn_blocking(move || crate::windows_launch::launch(&path, &args))
            .await
            .map_err(|_| "Windows browser launch was interrupted")?
    }
    #[cfg(not(windows))]
    {
        if !cfg!(target_os = "macos") {
            return Err("This browser launcher requires macOS or Windows".into());
        }
        let mut command = Command::new("/usr/bin/open");
        command
            .args(["-n", "-a"])
            .arg(path)
            .arg("--args")
            .args(args);
        let status = tokio::time::timeout(
            Duration::from_secs(10),
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .map_err(|_| "Browser launch timed out")?
        .map_err(|error| format!("Could not start {}: {error}", channel.name))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Could not start {}", channel.name))
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tab {
    pub window: usize,
    pub index: usize,
    pub id: String,
    pub title: String,
    pub url: String,
}

// All Apple Events code is fixed. The browser bundle, operation, and tab identifiers
// are argv values, never source text or shell syntax.
const TAB_SCRIPT: &str = r#"
function run(args) {
    const app = Application(args[0]);
    if (!app.running()) return args[1] === 'list' ? '[]' : args[1] === 'active' ? '""' : 'false';
    const windows = app.windows();
    if (args[1] === 'active') {
        return JSON.stringify(windows.length ? String(windows[0].activeTab.url() || '').slice(0, 8192) : '');
    }
    if (args[1] === 'focus') {
        for (const window of windows) {
            if (String(window.id()) !== args[2]) continue;
            const tabs = window.tabs();
            for (let t = 0; t < tabs.length; t++) {
                if (String(tabs[t].id()) !== args[3]) continue;
                window.activeTabIndex = t + 1;
                window.index = 1;
                app.activate();
                return 'true';
            }
        }
        return 'false';
    }
    const result = [];
    for (const window of windows) {
        const tabs = window.tabs();
        for (let t = 0; t < tabs.length && result.length < 500; t++) {
            result.push({window: window.id(), index: t + 1, id: String(tabs[t].id()),
                title: String(tabs[t].title() || '').slice(0, 512),
                url: String(tabs[t].url() || '').slice(0, 8192)});
        }
        if (result.length >= 500) break;
    }
    return JSON.stringify(result);
}
"#;

async fn apple_tabs(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    args: &[&str],
) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("Live browser tabs require macOS Automation access".into());
    }
    application(ctx, browser, channel, prefs, false).await?;
    let mut command = Command::new("/usr/bin/osascript");
    let output = tokio::time::timeout(
        Duration::from_secs(12),
        command
            .args([
                "-l",
                "JavaScript",
                "-e",
                TAB_SCRIPT,
                "--",
                channel.mac_ids[0],
            ])
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "Browser automation timed out")?
    .map_err(|_| "Could not start macOS browser automation")?;
    if !output.status.success() {
        return Err(format!(
            "Could not automate {}. Check macOS Privacy & Security → Automation.",
            channel.name
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| "Browser automation returned unexpected data".into())
}

pub async fn tabs(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
) -> Result<Vec<Tab>, String> {
    serde_json::from_value(apple_tabs(ctx, browser, channel, prefs, &["list"]).await?)
        .map_err(|_| "Could not decode open browser tabs".into())
}

pub async fn activate_tab(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
    tab: &Tab,
) -> Result<(), String> {
    if apple_tabs(
        ctx,
        browser,
        channel,
        prefs,
        &["focus", &tab.window.to_string(), &tab.id],
    )
    .await?
        == true
    {
        Ok(())
    } else {
        Err("The browser tab is no longer available. Refresh and choose the tab again.".into())
    }
}

pub async fn active_url(
    ctx: &ExtensionContext,
    browser: Browser,
    channel: &Channel,
    prefs: &Value,
) -> Result<String, String> {
    apple_tabs(ctx, browser, channel, prefs, &["active"])
        .await?
        .as_str()
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "There is no active browser tab".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_flags_are_fixed_and_profile_and_url_are_separate_arguments() {
        let urls = vec![
            "https://one.example.test/?a=1&b=2".to_owned(),
            "https://two.example.test/".to_owned(),
        ];
        assert_eq!(
            launch_args(Some("Profile 4"), Launch::Links(&urls)).unwrap(),
            ["--profile-directory=Profile 4", &urls[0], &urls[1]]
        );
        assert_eq!(
            launch_args(None, Launch::NewWindow("brave://newtab/")).unwrap(),
            ["--new-window", "brave://newtab/"]
        );
        assert_eq!(
            launch_args(Some("Default"), Launch::PrivateWindow(None)).unwrap(),
            ["--profile-directory=Default", "--incognito"]
        );
        assert_eq!(
            launch_args(None, Launch::FirefoxWindow(&urls[0])).unwrap(),
            ["-new-window", &urls[0]]
        );
        assert_eq!(
            launch_args(Some("Profile 4"), Launch::Workspace("synthetic-id")).unwrap(),
            [
                "--profile-directory=Profile 4",
                "--launch-workspace=synthetic-id"
            ]
        );
        assert!(launch_args(Some("../Default"), Launch::PrivateWindow(None)).is_err());
    }
}
