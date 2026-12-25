//! The real windows of this computer.
use super::{Act, Screen, Window};
use crate::win::{problem, Handle};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{collections::BTreeMap, mem::size_of, path::Path, sync::Mutex};
use windows::{
    core::{BOOL, HSTRING, PWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        Graphics::{
            Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Gdi::{
                DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, MonitorFromWindow, ReleaseDC, BITMAPINFO,
                BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
            },
        },
        System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION},
        UI::{
            HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            Shell::ExtractIconExW,
            WindowsAndMessaging::{
                DestroyIcon, EnumWindows, GetClassNameW, GetIconInfo, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindowVisible, IsZoomed, PostMessageW, SetWindowPos, ShowWindow,
                SwitchToThisWindow, GWL_EXSTYLE, GW_OWNER, HICON, ICONINFO, MONITORINFOF_PRIMARY, SWP_NOACTIVATE, SWP_NOZORDER,
                SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_CLOSE, WS_EX_TOOLWINDOW,
            },
        },
    },
};

/// Makes Windows report real pixels on this thread, also on screens with their own scale.
struct RealPixels(DPI_AWARENESS_CONTEXT);

impl RealPixels {
    fn new() -> Self {
        // SAFETY: changes only this thread; `drop` puts the old setting back.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for RealPixels {
    fn drop(&mut self) {
        // SAFETY: the value comes from the same call.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

fn narrow(text: &[u16]) -> String {
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(text.get(..end).unwrap_or_default())
}

fn handle(window: &Window) -> HWND {
    HWND(window.id as isize as *mut core::ffi::c_void)
}

fn class(window: HWND) -> String {
    let mut name = [0u16; 128];
    // SAFETY: Windows writes at most the length of the buffer.
    unsafe { GetClassNameW(window, &mut name) };
    narrow(&name)
}

/// What Alt+Tab would show: visible, with a title, not a tool or a part of another window.
fn listed(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: only reads; the size matches the variable.
    unsafe {
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32);
        IsWindowVisible(window).as_bool()
            && cloaked == 0
            && GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
            && GetWindow(window, GW_OWNER).unwrap_or_default().is_invalid()
            && class(window) != "Progman"
    }
}

fn program_path(window: HWND) -> String {
    let (mut process, mut path, mut length) = (0u32, [0u16; 1024], 1024u32);
    // SAFETY: the handle closes itself, and `length` is the size of the buffer.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process));
        let Ok(raw) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else { return String::new() };
        let process = Handle::new(raw);
        if QueryFullProcessImageNameW(process.raw(), PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length).is_err() {
            return String::new();
        }
    }
    narrow(&path)
}

fn monitor(monitor: HMONITOR) -> Option<Screen> {
    let mut about = MONITORINFOEXW::default();
    about.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: the larger structure starts with the smaller one, and `cbSize` says which it is.
    let known = unsafe { GetMonitorInfoW(monitor, (&raw mut about).cast::<MONITORINFO>()) }.as_bool();
    let RECT { left, top, right, bottom } = about.monitorInfo.rcWork;
    let primary = about.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0;
    known.then(|| Screen { name: narrow(&about.szDevice), primary, area: [left, top, right - left, bottom - top] })
}

unsafe extern "system" fn collect_window(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `windows` passes a pointer to its own list, which outlives the call.
    (*(found.0 as *mut Vec<HWND>)).push(window);
    true.into()
}

pub fn windows() -> Result<Vec<Window>, String> {
    let (_pixels, mut handles, mut out) = (RealPixels::new(), Vec::<HWND>::new(), vec![]);
    // SAFETY: see `collect_window`.
    unsafe { EnumWindows(Some(collect_window), LPARAM(&raw mut handles as isize)) }.map_err(problem("Windows did not list the windows"))?;
    for window in handles.into_iter().filter(|window| listed(*window)) {
        let mut title = [0u16; 512];
        // SAFETY: only reads; Windows keeps the title itself, so a hung program does not block this.
        let (minimized, on) = unsafe {
            GetWindowTextW(window, &mut title);
            (IsIconic(window).as_bool(), MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST))
        };
        let title = crate::shared::show(&narrow(&title).into());
        if title.is_empty() {
            continue;
        }
        let path = program_path(window);
        let program = Path::new(&path).file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let screen = monitor(on).map(|screen| screen.name).unwrap_or_default();
        out.push(Window { id: window.0 as isize as i64, title, program, path, minimized, screen });
    }
    Ok(out)
}

unsafe extern "system" fn collect_monitor(raw: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
    // SAFETY: `screens` passes a pointer to its own list, which outlives the call.
    (*(found.0 as *mut Vec<Screen>)).extend(monitor(raw));
    true.into()
}

pub fn screens() -> Result<Vec<Screen>, String> {
    let (_pixels, mut found) = (RealPixels::new(), Vec::<Screen>::new());
    // SAFETY: see `collect_monitor`.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&raw mut found as isize)) };
    if found.is_empty() { Err("Windows did not name your screens".into()) } else { Ok(found) }
}

/// The colors of an icon as red, green, blue and opacity.
fn pixels(icon: HICON) -> Option<(u32, Vec<u8>)> {
    const SIDE: i32 = 32;
    let mut parts = ICONINFO::default();
    let mut colors = vec![0u8; (SIDE * SIDE * 4) as usize];
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: SIDE,
        // A negative height puts the first row on top.
        biHeight: -SIDE,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    // SAFETY: the buffer has room for SIDE rows as described by `info`; both bitmaps belong to us.
    let rows = unsafe {
        GetIconInfo(icon, &mut parts).ok()?;
        let screen = GetDC(None);
        let rows = GetDIBits(screen, parts.hbmColor, 0, SIDE as u32, Some(colors.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        let _ = DeleteObject(parts.hbmColor.into());
        let _ = DeleteObject(parts.hbmMask.into());
        rows
    };
    if rows != SIDE {
        return None;
    }
    // Old icons have no opacity at all.
    let opaque = colors.iter().skip(3).step_by(4).all(|alpha| *alpha == 0);
    for [blue, _, red, alpha] in colors.as_chunks_mut::<4>().0 {
        std::mem::swap(blue, red);
        if opaque {
            *alpha = 255;
        }
    }
    Some((SIDE as u32, colors))
}

fn load_icon(path: &str) -> Option<String> {
    let mut icon = HICON::default();
    // SAFETY: room for one icon is offered, and it is destroyed below.
    let count = unsafe { ExtractIconExW(&HSTRING::from(path), 0, Some(&mut icon), None, 1) };
    if count == 0 || count == u32::MAX || icon.is_invalid() {
        return None;
    }
    let picture = pixels(icon);
    // SAFETY: the icon was made for us and is not used again.
    let _ = unsafe { DestroyIcon(icon) };
    let (side, colors) = picture?;
    let mut file = vec![];
    let mut encoder = png::Encoder::new(&mut file, side, side);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(&colors).ok()?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(&file)))
}

/// The icon of a program as an address that holds the picture.
pub fn icon(path: &str) -> Option<String> {
    static KNOWN: Mutex<BTreeMap<String, Option<String>>> = Mutex::new(BTreeMap::new());
    if path.is_empty() {
        return None;
    }
    if let Some(icon) = KNOWN.lock().ok()?.get(path) {
        return icon.clone();
    }
    let icon = load_icon(path);
    KNOWN.lock().ok()?.insert(path.to_owned(), icon.clone());
    icon
}

/// Moves a window so that its visible frame fills the area. Windows adds an invisible border.
fn move_to(window: HWND, [left, top, width, height]: [i32; 4], maximize: bool) -> Result<(), String> {
    let failed = problem("The window could not be moved");
    let (mut outer, mut frame) = (RECT::default(), RECT::default());
    // SAFETY: the sizes match the variables; a window that has been closed gives an error.
    unsafe {
        if IsIconic(window).as_bool() || IsZoomed(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        GetWindowRect(window, &mut outer).map_err(&failed)?;
        let size = size_of::<RECT>() as u32;
        if DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut frame).cast(), size).is_err() {
            frame = outer;
        }
        let border = [frame.left - outer.left, frame.top - outer.top, outer.right - frame.right, outer.bottom - frame.bottom];
        // During an animation the two do not belong together.
        let [l, t, r, b] = if border.iter().all(|side| (0..=40).contains(side)) { border } else { [0; 4] };
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(window, None, left - l, top - t, width + l + r, height + t + b, flags).map_err(&failed)?;
        if maximize {
            let _ = ShowWindow(window, SW_MAXIMIZE);
        }
    }
    Ok(())
}

pub fn act(window: &Window, act: Act) -> Result<(), String> {
    let (_pixels, target) = (RealPixels::new(), handle(window));
    // SAFETY: a window that has been closed is ignored or gives an error.
    unsafe {
        if act != Act::Switch && IsHungAppWindow(target).as_bool() {
            return Err("This program does not respond at the moment".into());
        }
        match act {
            Act::Switch => {
                if IsIconic(target).as_bool() {
                    let _ = ShowWindow(target, SW_RESTORE);
                }
                SwitchToThisWindow(target, true);
            }
            Act::Minimize => {
                let _ = ShowWindow(target, SW_MINIMIZE);
                if !IsIconic(target).as_bool() {
                    return Err("The window did not react. Its program may run as administrator.".into());
                }
            }
            Act::Close => PostMessageW(Some(target), WM_CLOSE, WPARAM(0), LPARAM(0)).map_err(problem("The window could not be closed"))?,
            Act::Place { area, maximize } => {
                move_to(target, area, maximize)?;
                SwitchToThisWindow(target, true);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reads. The build computer may have no open windows, so nothing is said about them.
    #[test]
    fn windows_and_screens_can_be_read() {
        for window in windows().unwrap() {
            assert!(!window.title.is_empty());
        }
        if let Ok(screens) = screens() {
            assert!(screens.iter().all(|screen| screen.area[2] > 0 && screen.area[3] > 0));
        }
    }

    #[test]
    fn programs_have_icons() {
        let explorer = format!("{}\\explorer.exe", std::env::var("SystemRoot").unwrap());
        assert!(icon(&explorer).unwrap().starts_with("data:image/png;base64,iVBOR"));
        assert_eq!(icon("C:\\no\\such.exe"), None);
        assert_eq!(icon(""), None);
    }
}
