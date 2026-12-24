//! The app and the web page that a paste would go to.
//!
//! Test builds take both from `TEZBAR_W14_FRONT` and look at the real desktop only when that
//! is `live`.
use std::time::Duration;
use url::Url;

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// What the lists compare: a program name on Windows, a bundle id on macOS.
    pub id: String,
    pub name: String,
    #[cfg(windows)]
    window: isize,
}

impl App {
    #[cfg(any(windows, feature = "fixture-network"))]
    fn named(id: &str) -> Self {
        App {
            id: app_id(id),
            name: id.to_owned(),
            #[cfg(windows)]
            window: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Site {
    /// Not a browser, or a page that is not on the web.
    None,
    Known(String),
    /// A browser that did not say which page is open.
    Unknown,
}

/// The form in which app ids are saved and compared.
pub fn app_id(raw: &str) -> String {
    let id = raw.trim().to_lowercase();
    if cfg!(windows) && !id.is_empty() && !id.ends_with(".exe") { id + ".exe" } else { id }
}

/// The host of an address or of a bare host name, without `www.`.
pub fn host(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let url = if raw.contains("://") { Url::parse(raw) } else { Url::parse(&format!("https://{raw}")) };
    let host = url.ok()?.host_str()?.trim_end_matches('.').to_owned();
    let host = host.strip_prefix("www.").map(str::to_owned).unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

fn site_of(address: &str) -> Site {
    if !address.starts_with("http://") && !address.starts_with("https://") {
        return Site::None;
    }
    host(address).map_or(Site::Unknown, Site::Known)
}

#[cfg(feature = "fixture-network")]
fn fixture() -> Option<serde_json::Value> {
    let raw = std::env::var("TEZBAR_W14_FRONT").unwrap_or_default();
    (raw != "live").then(|| serde_json::from_str(&raw).unwrap_or_default())
}

/// The front app, ignoring Tezbar itself.
pub async fn app() -> Option<App> {
    #[cfg(feature = "fixture-network")]
    if let Some(fake) = fixture() {
        return fake["app"].as_str().map(App::named);
    }
    system::apps().await.0
}

/// Apps with an open window.
pub async fn running() -> Vec<App> {
    #[cfg(feature = "fixture-network")]
    if let Some(fake) = fixture() {
        return crate::shared::strings(&fake["running"]).iter().map(|name| App::named(name)).collect();
    }
    system::apps().await.1
}

pub async fn site(app: &App) -> Site {
    #[cfg(feature = "fixture-network")]
    if let Some(fake) = fixture() {
        return match fake["site"].as_str() {
            Some("unknown") => Site::Unknown,
            Some(address) => site_of(address),
            None => Site::None,
        };
    }
    let search = tokio::time::timeout(Duration::from_secs(5), system::address(app));
    match search.await.ok().flatten() {
        Some(address) => site_of(&address),
        None => Site::Unknown,
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::App;
    use serde_json::Value;

    const APPS: &str = r#"
ObjC.import("AppKit");
function run() {
    const space = $.NSWorkspace.sharedWorkspace;
    const describe = (app) => ({ id: ObjC.unwrap(app.bundleIdentifier) || "", name: ObjC.unwrap(app.localizedName) || "" });
    const open = ObjC.unwrap(space.runningApplications).filter((app) => app.activationPolicy == 0);
    const front = space.frontmostApplication;
    return JSON.stringify({ front: front.isNil() ? null : describe(front), open: open.map(describe) });
}"#;
    const PAGE: &str = r#"
function run([id]) {
    const window = Application(id).windows[0];
    return (id === "com.apple.Safari" ? window.currentTab : window.activeTab).url();
}"#;
    const BROWSERS: [&str; 8] = [
        "com.apple.safari", "com.google.chrome", "com.microsoft.edgemac", "com.brave.browser", "com.vivaldi.vivaldi",
        "com.operasoftware.opera", "company.thebrowser.browser", "org.chromium.chromium",
    ];
    /// Browsers that cannot be asked.
    const SILENT: [&str; 4] =
        ["org.mozilla.firefox", "org.mozilla.firefoxdeveloperedition", "app.zen-browser.zen", "io.gitlab.librewolf-community"];

    async fn script(code: &str, argument: &str) -> Option<String> {
        let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"));
        command.args(["-l", "JavaScript", "-e", code, argument]).stdin(std::process::Stdio::null()).kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(5), command.output()).await.ok()?.ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn read(value: &Value) -> Option<App> {
        let id = value["id"].as_str().filter(|id| !id.is_empty() && !id.to_lowercase().contains("tezbar"))?;
        Some(App { id: id.to_owned(), name: value["name"].as_str().unwrap_or(id).to_owned() })
    }

    pub async fn apps() -> (Option<App>, Vec<App>) {
        let found: Value = script(APPS, "").await.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        (read(&found["front"]), found["open"].as_array().into_iter().flatten().filter_map(read).collect())
    }

    pub async fn address(app: &App) -> Option<String> {
        let id = app.id.to_lowercase();
        if SILENT.contains(&id.as_str()) {
            return None;
        }
        if !BROWSERS.contains(&id.as_str()) {
            return Some(String::new());
        }
        script(PAGE, &app.id).await.filter(|address| !address.is_empty())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::App;

    pub async fn apps() -> (Option<App>, Vec<App>) {
        (None, vec![])
    }

    pub async fn address(_: &App) -> Option<String> {
        None
    }
}

#[cfg(windows)]
mod system {
    use super::App;
    use std::{collections::VecDeque, path::Path, time::Duration};
    use windows::core::{BOOL, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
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
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetForegroundWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible,
    };

    const BROWSERS: [&str; 13] = [
        "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "vivaldi.exe", "opera.exe", "opera_gx.exe", "arc.exe",
        "zen.exe", "chromium.exe", "librewolf.exe", "browser.exe", "waterfox.exe",
    ];

    pub async fn apps() -> (Option<App>, Vec<App>) {
        // SAFETY: `open_apps` only reads window and process properties.
        let found = tokio::task::spawn_blocking(|| unsafe { open_apps() });
        found.await.unwrap_or_default()
    }

    /// `Some("")` when the app is not a browser. Runs on its own thread, because a browser that
    /// hangs must not keep the extension from closing.
    pub async fn address(app: &App) -> Option<String> {
        if !BROWSERS.contains(&app.id.as_str()) {
            return Some(String::new());
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        let window = app.window;
        std::thread::spawn(move || {
            // SAFETY: COM is started and stopped on this thread, and every COM object made in
            // `page` is dropped before that.
            let address = unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).is_ok().then(|| {
                    let address = page(HWND(window as *mut _));
                    CoUninitialize();
                    address
                })
            };
            let _ = send.send(address.flatten());
        });
        receive.await.ok().flatten()
    }

    unsafe fn page(window: HWND) -> Option<String> {
        let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let root = automation.ElementFromHandle(window).ok()?;
        // A browser builds its accessibility tree only after the first request for it.
        for _ in 0..8 {
            if let Some(address) = document(&automation, &root) {
                return Some(address);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        None
    }

    /// The address of the visible page. Documents are leaves, so page content is never read.
    unsafe fn document(automation: &IUIAutomation, window: &IUIAutomationElement) -> Option<String> {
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
                if !child.CurrentControlType().is_ok_and(|kind| kind == UIA_DocumentControlTypeId) {
                    if depth < 16 {
                        queue.push_back((child, depth + 1));
                    }
                    continue;
                }
                let hidden = child.CurrentIsOffscreen().is_ok_and(|b| b.as_bool());
                let pattern = child.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId);
                let value = pattern.and_then(|p| p.CurrentValue()).map(|text| text.to_string()).unwrap_or_default();
                if !hidden && value.contains(':') {
                    return Some(value);
                }
            }
        }
        None
    }

    unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is a vector that outlives the enumeration in `gather`.
        (*(list.0 as *mut Vec<HWND>)).push(window);
        true.into()
    }

    unsafe fn gather(parent: Option<HWND>) -> Vec<HWND> {
        let mut windows: Vec<HWND> = vec![];
        let list = LPARAM(&mut windows as *mut Vec<HWND> as isize);
        let _ = match parent {
            Some(parent) => EnumChildWindows(Some(parent), Some(collect), list).ok(),
            None => EnumWindows(Some(collect), list),
        };
        windows
    }

    /// The app that gets the next key press once Tezbar is out of the way, and all open apps.
    unsafe fn open_apps() -> (Option<App>, Vec<App>) {
        let mut apps: Vec<App> = vec![];
        let front = GetForegroundWindow();
        let on_screen = |window: &HWND| {
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(*window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            IsWindowVisible(*window).as_bool() && !IsIconic(*window).as_bool() && cloaked == 0 && GetWindowTextLengthW(*window) > 0
        };
        // Front to back, as Windows lists them.
        for window in std::iter::once(front).chain(gather(None).into_iter().filter(on_screen)) {
            let Some(name) = owner(window).filter(|name| !name.starts_with("tezbar")) else { continue };
            if !apps.iter().any(|app| app.id == name) {
                apps.push(App { window: window.0 as isize, ..App::named(&name) });
            }
        }
        (apps.first().cloned(), apps)
    }

    /// The program behind a window. Store apps live inside a window of ApplicationFrameHost.
    unsafe fn owner(window: HWND) -> Option<String> {
        let name = program(window)?;
        if name != "applicationframehost.exe" {
            return Some(name);
        }
        gather(Some(window)).into_iter().filter_map(|child| program(child)).find(|inner| *inner != name).or(Some(name))
    }

    unsafe fn program(window: HWND) -> Option<String> {
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
        let _ = CloseHandle(handle);
        result.ok()?;
        let path = String::from_utf16_lossy(buffer.get(..length as usize)?);
        Some(Path::new(&path).file_name()?.to_string_lossy().to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_compared_without_the_rest_of_the_address() {
        for (raw, expected) in [
            ("https://www.Example.com:8080/a?b#c", Some("example.com")),
            (" mail.example.com/inbox ", Some("mail.example.com")),
            ("пример.рф", Some("xn--e1afmkfd.xn--p1ai")),
            ("example.com.", Some("example.com")),
            ("", None),
            ("two words", None),
            ("👋 //", None),
        ] {
            assert_eq!(host(raw).as_deref(), expected, "{raw}");
        }
        assert_eq!(site_of("https://a.dev/x"), Site::Known("a.dev".into()));
        assert_eq!(site_of("chrome://settings"), Site::None);
        assert_eq!(site_of(""), Site::None);
    }

    #[test]
    fn app_names_have_one_form() {
        assert_eq!(app_id(" com.Apple.Safari "), if cfg!(windows) { "com.apple.safari.exe" } else { "com.apple.safari" });
        assert_eq!(app_id("Chrome.EXE"), "chrome.exe");
        assert_eq!(app_id(" "), "");
    }
}
