//! The background program behind the shortcuts: a copy of this extension that waits for keys.
//!
//! A command passes the shortcuts in a file. The copy writes back which keys it could not get.
//! A named mutex shows that a copy is running, and a named event asks it to end.
use super::{actions, hotkeys};
use crate::{
    launch,
    win::{problem, Handle},
};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    mem::size_of,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM},
        Graphics::Gdi::{
            BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
            SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DT_CENTER,
            DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, SetEvent, EVENT_MODIFY_STATE, INFINITE,
                SYNCHRONIZATION_SYNCHRONIZE,
            },
        },
        UI::{
            HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            Input::KeyboardAndMouse::{
                RegisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetSystemMetrics, KillTimer,
                MsgWaitForMultipleObjects, PeekMessageW, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow,
                TranslateMessage, HWND_TOPMOST, MSG, PM_REMOVE, QS_ALLINPUT, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SW_HIDE, WM_HOTKEY, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
};

/// The first argument of the copy; the second is the folder with the files.
pub const FLAG: &str = "--shortcuts";
const RUNNING: PCWSTR = w!("Local\\TezbarVirtualDesktopShortcuts");
const STOP: PCWSTR = w!("Local\\TezbarVirtualDesktopShortcutsStop");
const PATIENCE: Duration = Duration::from_secs(4);

fn orders(folder: &Path) -> PathBuf {
    folder.join("shortcuts.json")
}

fn report(folder: &Path) -> PathBuf {
    folder.join("report.json")
}

pub fn running() -> bool {
    // SAFETY: only asks whether the name exists; the handle closes itself.
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, RUNNING) }.map(Handle::new).is_ok()
}

/// Waits until `done`, or gives up.
fn wait(done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > PATIENCE {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

/// Ends the running copy. `Ok(false)` means there was none.
pub fn stop() -> Result<bool, String> {
    if !running() {
        return Ok(false);
    }
    // SAFETY: the handle closes itself.
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, false, STOP).map(Handle::new);
        event.and_then(|event| SetEvent(event.raw())).map_err(problem("The shortcuts could not be stopped"))?;
    }
    if wait(|| !running()) {
        return Ok(true);
    }
    Err("The shortcuts did not stop in time. Try again in a moment.".into())
}

/// Starts a copy with these shortcuts and returns the ids whose keys another program holds.
pub fn start(folder: &Path, keys: &[(String, String)]) -> Result<Vec<String>, String> {
    let failed = |e: std::io::Error| format!("The shortcuts could not be prepared: {e}");
    stop()?;
    std::fs::create_dir_all(folder).map_err(failed)?;
    // The copy lives outside the package, so an update of the extension is not blocked by it.
    let program = folder.join("desktop-shortcuts.exe");
    let own = std::env::current_exe().map_err(failed)?;
    // The old copy lets go of its file a little after its mutex.
    let copied = wait(|| std::fs::copy(&own, &program).is_ok());
    if !copied {
        std::fs::copy(&own, &program).map_err(failed)?;
    }
    let _ = std::fs::remove_file(report(folder));
    std::fs::write(orders(folder), json!(keys).to_string()).map_err(failed)?;
    launch::detached(&program, &[FLAG.to_owned(), folder.to_string_lossy().into_owned()])?;
    let answer = || -> Option<Vec<String>> {
        serde_json::from_slice(&std::fs::read(report(folder)).ok()?).ok()
    };
    if wait(|| answer().is_some()) {
        return Ok(answer().unwrap_or_default());
    }
    Err("The shortcuts did not start. A security program may have blocked them.".into())
}

fn modifiers(keys: &hotkeys::Keys) -> HOT_KEY_MODIFIERS {
    let mut all = MOD_NOREPEAT;
    for (held, flag) in [(keys.ctrl, MOD_CONTROL), (keys.alt, MOD_ALT), (keys.shift, MOD_SHIFT), (keys.win, MOD_WIN)] {
        if held {
            all |= flag;
        }
    }
    all
}

thread_local! {
    static NOTICE: RefCell<Vec<u16>> = const { RefCell::new(vec![]) };
}

/// Draws the notice and hides it again after its time.
unsafe extern "system" fn notice(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_TIMER => {
            let _ = KillTimer(Some(window), 1);
            let _ = ShowWindow(window, SW_HIDE);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut frame = PAINTSTRUCT::default();
            let target = BeginPaint(window, &mut frame);
            let mut area = RECT::default();
            let _ = GetClientRect(window, &mut area);
            let brush = CreateSolidBrush(COLORREF(0x0028_2828));
            FillRect(target, &area, brush);
            let _ = DeleteObject(brush.into());
            let font = CreateFontW(
                -(area.bottom * 2 / 5), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"),
            );
            let before = SelectObject(target, font.into());
            SetBkMode(target, TRANSPARENT);
            SetTextColor(target, COLORREF(0x00f0_f0f0));
            let mut text = NOTICE.with_borrow(Clone::clone);
            DrawTextW(target, &mut text, &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            SelectObject(target, before);
            let _ = DeleteObject(font.into());
            let _ = EndPaint(window, &frame);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, w, l),
    }
}

unsafe fn notice_window() -> Result<HWND, String> {
    let module = GetModuleHandleW(None).map_err(problem("Shortcuts"))?;
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(notice),
        hInstance: module.into(),
        lpszClassName: w!("TezbarDesktopNotice"),
        ..Default::default()
    };
    RegisterClassExW(&class);
    let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let name = w!("TezbarDesktopNotice");
    CreateWindowExW(style, name, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)
        .map_err(problem("Shortcuts"))
}

/// Shows a line above the taskbar for a moment, without taking the keyboard.
unsafe fn tell(window: HWND, text: &str) {
    NOTICE.set(text.encode_utf16().collect());
    let scale = |pixels: i32| pixels * GetDpiForSystem().max(96) as i32 / 96;
    let wide = scale(40 + 9 * text.chars().count() as i32).min(GetSystemMetrics(SM_CXSCREEN));
    let (left, top) = ((GetSystemMetrics(SM_CXSCREEN) - wide) / 2, GetSystemMetrics(SM_CYSCREEN) - scale(120));
    let _ = SetWindowPos(window, Some(HWND_TOPMOST), left, top, wide, scale(40), SWP_NOACTIVATE | SWP_SHOWWINDOW);
    let _ = InvalidateRect(Some(window), None, true);
    SetTimer(Some(window), 1, 1400, None);
}

pub fn run(folder: &str) -> Result<(), String> {
    let folder = Path::new(folder);
    let orders = std::fs::read(orders(folder)).map_err(|e| e.to_string())?;
    let orders: Value = serde_json::from_slice(&orders).map_err(|e| e.to_string())?;
    let bindings: Vec<_> = crate::kit::list(&orders)
        .iter()
        .filter_map(|pair| Some((hotkeys::find(pair[0].as_str()?)?, hotkeys::parse(pair[1].as_str()?).ok()?)))
        .collect();
    // SAFETY: plain window calls on one thread. The handles stay open until the end.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let stop = CreateEventW(None, false, false, STOP).map(Handle::new).map_err(problem("Shortcuts"))?;
        let _single = CreateMutexW(None, false, RUNNING).map(Handle::new).map_err(problem("Shortcuts"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Err("The shortcuts are already running".into());
        }
        let window = notice_window()?;
        let mut taken = vec![];
        for (number, (binding, keys)) in bindings.iter().enumerate() {
            if RegisterHotKey(None, number as i32, modifiers(keys), keys.code).is_err() {
                taken.push(binding.id);
            }
        }
        // Written to another name first, so that nobody reads half of it.
        let draft = folder.join("report.tmp");
        std::fs::write(&draft, json!(taken).to_string()).map_err(|e| e.to_string())?;
        std::fs::rename(draft, report(folder)).map_err(|e| e.to_string())?;

        while MsgWaitForMultipleObjects(Some(&[stop.raw()]), false, INFINITE, QS_ALLINPUT) != WAIT_OBJECT_0 {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message != WM_HOTKEY || !message.hwnd.is_invalid() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                    continue;
                }
                let Some((binding, _)) = bindings.get(message.wParam.0) else { continue };
                let Some(act) = binding.act else { return Ok(()) };
                let quiet = !matches!(
                    act,
                    actions::Act::Current | actions::Act::Count | actions::Act::Window(_) | actions::Act::App(_)
                );
                match actions::perform(act) {
                    Ok(_) if quiet => {}
                    Ok(text) | Err(text) => tell(window, &text),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_reach_windows() {
        let keys = hotkeys::parse("$^+#left").unwrap();
        assert_eq!(modifiers(&keys), MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT | MOD_WIN);
        assert_eq!(modifiers(&hotkeys::parse("!f5").unwrap()), MOD_NOREPEAT | MOD_ALT);
    }
}
