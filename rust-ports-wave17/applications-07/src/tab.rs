//! The address and the title of the page shown in the front browser window. Copied from the accepted
//! `web-links` lane of wave 13, which reads the address only.

const NOTHING: &str = "No open web page was found. Bring your browser window forward and try again.";

pub struct Tab {
    pub url: String,
    pub title: String,
}

/// Tests get the address and the title, one per line, from the environment. `live` is for a check
/// on a separate desktop with a throwaway browser profile; without it a test never looks at a real
/// browser.
#[cfg(feature = "fixture-network")]
pub async fn current() -> Result<Tab, String> {
    match std::env::var("TEZBAR_PORT_FIXTURE_TAB") {
        Ok(tab) if tab != "live" => {
            let (url, title) = tab.split_once('\n').unwrap_or((&tab, ""));
            Ok(Tab { url: url.into(), title: title.into() })
        }
        Ok(_) => read().await,
        Err(_) => Err(NOTHING.into()),
    }
}

#[cfg(not(feature = "fixture-network"))]
pub async fn current() -> Result<Tab, String> {
    read().await
}

#[cfg(windows)]
async fn read() -> Result<Tab, String> {
    let search = tokio::task::spawn_blocking(windows_tab::find);
    tokio::time::timeout(std::time::Duration::from_secs(10), search)
        .await
        .map_err(|_| "The browser did not answer in time")?
        .map_err(|_| "Reading the browser window failed")??
        .ok_or_else(|| NOTHING.into())
}

/// Each browser is asked only if it is already running, because `tell application` starts it.
#[cfg(target_os = "macos")]
async fn read() -> Result<Tab, String> {
    const SCRIPT: &str = r#"
function run() {
    const names = ["Safari", "Google Chrome", "Arc", "Brave Browser", "Microsoft Edge", "Vivaldi", "Opera", "Chromium"];
    for (const name of names) {
        try {
            const app = Application(name);
            if (!app.running() || app.windows.length === 0) continue;
            const window = app.windows[0];
            const tab = name === "Safari" ? window.currentTab : window.activeTab;
            const url = tab.url();
            const title = name === "Safari" ? tab.name() : tab.title();
            if (url && /^https?:/i.test(url)) return url + "\n" + title;
        } catch (_) {}
    }
    return "";
}"#;
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"));
    command.args(["-l", "JavaScript", "-e", SCRIPT]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), command.output())
        .await
        .map_err(|_| "The browser did not answer in time")?
        .map_err(|_| "macOS could not run the browser script")?;
    if !output.status.success() {
        return Err("macOS refused access to the browser. Allow Tezbar under Privacy & Security, Automation.".into());
    }
    let answer = String::from_utf8_lossy(&output.stdout);
    let (url, title) = answer.split_once('\n').unwrap_or((&answer, ""));
    if url.trim().is_empty() {
        return Err(NOTHING.into());
    }
    Ok(Tab { url: url.trim().into(), title: title.trim().into() })
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn read() -> Result<Tab, String> {
    Err("Reading the current tab works on Windows and macOS only".into())
}

/// Browsers show the page as a UI Automation document whose value is its full address.
#[cfg(windows)]
mod windows_tab {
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

    const BROWSERS: [&str; 12] = [
        "chrome", "msedge", "firefox", "brave", "vivaldi", "opera", "opera_gx", "arc", "zen", "chromium", "librewolf",
        "browser",
    ];

    pub fn find() -> Result<Option<Tab>, String> {
        // SAFETY: each successful CoInitializeEx is paired with CoUninitialize on this thread,
        // after every COM object made in `search` has been dropped.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|_| "Windows accessibility is unavailable")?;
            let result = search();
            CoUninitialize();
            result
        }
    }

    unsafe fn search() -> Result<Option<Tab>, String> {
        let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| "Windows accessibility is unavailable")?;
        for window in browser_windows() {
            let Ok(root) = automation.ElementFromHandle(window) else { continue };
            // A browser builds its accessibility tree only after the first request for it.
            for _ in 0..8 {
                if let Some(tab) = page_address(&automation, &root) {
                    return Ok(Some(tab));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Ok(None)
    }

    /// Walks the window's own controls. Documents are leaves, so page content is never read.
    unsafe fn page_address(automation: &IUIAutomation, window: &IUIAutomationElement) -> Option<Tab> {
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
                        // The document's name is the title of the page.
                        let title = child.CurrentName().map(|text| text.to_string()).unwrap_or_default();
                        return Some(Tab { url: value, title });
                    }
                } else if depth < 16 {
                    queue.push_back((child, depth + 1));
                }
            }
        }
        None
    }

    /// Visible browser windows, front to back.
    unsafe fn browser_windows() -> Vec<HWND> {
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
        windows.retain(|window| {
            let mut process = 0;
            GetWindowThreadProcessId(*window, Some(&mut process));
            program(process).is_some_and(|name| BROWSERS.contains(&name.as_str()))
        });
        windows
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
