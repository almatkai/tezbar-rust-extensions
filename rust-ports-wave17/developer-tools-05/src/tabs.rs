//! The open tabs of the user's browsers, the one in front first.
//!
//! macOS lets a script list every tab. Windows has no such interface, so there the page that each
//! browser window shows is read through UI Automation.
use serde::{Deserialize, Serialize};

pub const NOTHING: &str = "No open web page was found. Open a page in your browser and try again.";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Tab {
    pub browser: String,
    pub title: String,
    pub url: String,
    pub id: String,
}

/// `all` asks for every tab; otherwise the search ends at the first one.
pub async fn open(all: bool) -> Result<Vec<Tab>, String> {
    let mut tabs = read(all).await?;
    tabs.retain(|tab| tab.url.starts_with("http://") || tab.url.starts_with("https://"));
    if !all {
        tabs.truncate(1);
    }
    Ok(tabs)
}

/// Tests get the tabs from the environment and never look at a real browser.
#[cfg(all(windows, feature = "fixture-network"))]
async fn read(_all: bool) -> Result<Vec<Tab>, String> {
    let text = std::env::var("TEZBAR_PORT_FIXTURE_TABS").unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| "The browser did not answer in time".into())
}

#[cfg(all(windows, not(feature = "fixture-network")))]
async fn read(all: bool) -> Result<Vec<Tab>, String> {
    let search = tokio::task::spawn_blocking(move || windows_tabs::find(all));
    tokio::time::timeout(std::time::Duration::from_secs(15), search)
        .await
        .map_err(|_| "The browser did not answer in time")?
        .map_err(|_| "Reading the browser window failed")?
}

/// Each browser is asked only if it is already running, because a script would start it.
#[cfg(target_os = "macos")]
async fn read(all: bool) -> Result<Vec<Tab>, String> {
    const SCRIPT: &str = r#"
ObjC.import("AppKit");
function run(argv) {
    const all = argv[0] === "all";
    const known = ["Safari", "Google Chrome", "Arc", "Brave Browser", "Microsoft Edge", "Vivaldi", "Opera", "Chromium"];
    const front = ObjC.unwrap($.NSWorkspace.sharedWorkspace.frontmostApplication.localizedName);
    known.sort((a, b) => (b === front) - (a === front));
    const found = [];
    let refused = "";
    for (const name of known) {
        let app;
        try {
            app = Application(name);
            if (!app.running()) continue;
        } catch (_) { continue; }
        try {
            for (const window of app.windows()) {
                const safari = name === "Safari";
                let active = 0, urls = [], titles = [], ids = [];
                try {
                    urls = window.tabs.url();
                    titles = safari ? window.tabs.name() : window.tabs.title();
                    ids = safari ? window.tabs.index() : window.tabs.id();
                    active = (safari ? window.currentTab.index() : window.activeTabIndex()) - 1;
                } catch (_) { continue; }
                const order = urls.map((_, i) => i).sort((a, b) => (b === active) - (a === active));
                for (const i of order) {
                    if (/^https?:/i.test(urls[i] || "")) found.push({browser: name, title: titles[i] || "", url: urls[i], id: String(ids[i])});
                }
                if (!all && found.length) return JSON.stringify({tabs: found.slice(0, 1)});
            }
        } catch (error) { refused = name; }
    }
    return JSON.stringify({tabs: found, refused: refused});
}"#;
    #[derive(Deserialize)]
    struct Answer {
        tabs: Vec<Tab>,
        #[serde(default)]
        refused: String,
    }
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"));
    command.args(["-l", "JavaScript", "-e", SCRIPT, if all { "all" } else { "front" }]);
    command.stdin(std::process::Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), command.output())
        .await
        .map_err(|_| "The browser did not answer in time")?
        .map_err(|_| "macOS could not run the browser script")?;
    let denied = "Allow Tezbar to control it under Privacy & Security, Automation.";
    let answer: Answer = serde_json::from_slice(&output.stdout)
        .ok()
        .filter(|_| output.status.success())
        .ok_or_else(|| format!("macOS refused access to the browser. {denied}"))?;
    if answer.tabs.is_empty() && !answer.refused.is_empty() {
        return Err(format!("{} did not show its tabs. {denied}", answer.refused));
    }
    Ok(answer.tabs)
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn read(_all: bool) -> Result<Vec<Tab>, String> {
    Err("Reading browser tabs works on Windows and macOS only".into())
}

/// Browsers show the page as a UI Automation document whose value is its full address.
#[cfg(all(windows, any(test, not(feature = "fixture-network"))))]
#[cfg_attr(feature = "fixture-network", allow(dead_code))]
mod windows_tabs {
    use super::Tab;
    use std::{collections::VecDeque, path::Path, time::Duration};
    use windows::core::{BOOL, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern, TreeScope_Children,
        UIA_DocumentControlTypeId, UIA_ValuePatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible};

    const BROWSERS: [(&str, &str); 12] = [
        ("chrome", "Google Chrome"),
        ("msedge", "Microsoft Edge"),
        ("firefox", "Firefox"),
        ("brave", "Brave"),
        ("vivaldi", "Vivaldi"),
        ("opera", "Opera"),
        ("opera_gx", "Opera GX"),
        ("arc", "Arc"),
        ("zen", "Zen"),
        ("chromium", "Chromium"),
        ("librewolf", "LibreWolf"),
        ("browser", "Yandex Browser"),
    ];

    pub fn find(all: bool) -> Result<Vec<Tab>, String> {
        // SAFETY: each successful CoInitializeEx is paired with CoUninitialize on this thread,
        // after every COM object made in `search` has been dropped.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|_| "Windows accessibility is unavailable")?;
            let result = search(all);
            CoUninitialize();
            result
        }
    }

    unsafe fn search(all: bool) -> Result<Vec<Tab>, String> {
        let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| "Windows accessibility is unavailable")?;
        let mut found: Vec<Tab> = vec![];
        for (window, browser) in browser_windows() {
            let Ok(root) = automation.ElementFromHandle(window) else { continue };
            // A browser builds its accessibility tree only after the first request for it.
            for _ in 0..if found.is_empty() { 8 } else { 4 } {
                if let Some((url, title)) = page(&automation, &root) {
                    found.push(Tab { browser: browser.into(), title, url, id: (found.len() + 1).to_string() });
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if !all && !found.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    /// Walks the window's own controls. Documents are leaves, so page content is never read.
    unsafe fn page(automation: &IUIAutomation, window: &IUIAutomationElement) -> Option<(String, String)> {
        let any = automation.CreateTrueCondition().ok()?;
        let mut queue = VecDeque::from([(window.clone(), 0)]);
        let mut seen = 0;
        while let Some((element, depth)) = queue.pop_front() {
            let Ok(children) = element.FindAll(TreeScope_Children, &any) else { continue };
            for index in 0..children.Length().unwrap_or(0) {
                seen += 1;
                if seen > 2000 {
                    return None;
                }
                let Ok(child) = children.GetElement(index) else { continue };
                if child.CurrentControlType().is_ok_and(|kind| kind == UIA_DocumentControlTypeId) {
                    let hidden = child.CurrentIsOffscreen().is_ok_and(|b| b.as_bool());
                    let value = child
                        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .and_then(|pattern| pattern.CurrentValue())
                        .map(|text| text.to_string())
                        .unwrap_or_default();
                    if !hidden && (value.starts_with("http://") || value.starts_with("https://")) {
                        return Some((value, child.CurrentName().map(|name| name.to_string()).unwrap_or_default()));
                    }
                } else if depth < 16 {
                    queue.push_back((child, depth + 1));
                }
            }
        }
        None
    }

    /// Visible browser windows, front to back.
    unsafe fn browser_windows() -> Vec<(HWND, &'static str)> {
        unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
            // SAFETY: `list` is the vector below, alive for the whole EnumWindows call.
            let list = &mut *(list.0 as *mut Vec<HWND>);
            if IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool() {
                list.push(window);
            }
            true.into()
        }
        let mut windows: Vec<HWND> = Vec::new();
        let _ = EnumWindows(Some(collect), LPARAM(&mut windows as *mut Vec<HWND> as isize));
        let named = windows.into_iter().filter_map(|window| {
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            let program = program(process)?;
            BROWSERS.iter().find(|(name, _)| *name == program).map(|(_, title)| (window, *title))
        });
        named.take(24).collect()
    }

    unsafe fn program(process: u32) -> Option<String> {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
        let _ = CloseHandle(handle);
        result.ok()?;
        let path = String::from_utf16_lossy(buffer.get(..length as usize)?);
        Some(Path::new(&path).file_stem()?.to_string_lossy().to_lowercase())
    }
}
