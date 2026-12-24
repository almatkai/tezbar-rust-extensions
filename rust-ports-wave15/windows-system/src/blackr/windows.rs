//! The black window itself. It runs in a separate copy of this program.
use crate::win::problem;
use std::mem::size_of;
use windows::{
    core::w,
    Win32::{
        Foundation::{GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, SelectObject,
            SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DT_CENTER,
            DT_SINGLELINE, DT_VCENTER, HDC, OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{
            HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            Input::KeyboardAndMouse::{RegisterHotKey, MOD_NOREPEAT, VK_ESCAPE},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
                GetSystemMetrics, LoadCursorW, PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer,
                ShowWindow, TranslateMessage, IDC_ARROW, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_DESTROY,
                WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONUP, WM_PAINT, WM_TIMER, WNDCLASSEXW,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
};

const BLACK: COLORREF = COLORREF(0);
/// Dark enough not to disturb, light enough to find.
const BUTTON: COLORREF = COLORREF(0x0020_2020);
const LABEL: COLORREF = COLORREF(0x0078_7878);

/// Where the Exit button is: centred, a little above the lower edge.
fn exit_button(width: i32, height: i32, dpi: u32) -> RECT {
    let scale = |pixels: i32| pixels * dpi.max(96) as i32 / 96;
    let (wide, tall, gap) = (scale(96), scale(32), scale(40));
    let left = (width - wide) / 2;
    let top = (height - tall - gap).max(0);
    RECT { left, top, right: left + wide, bottom: top + tall }
}

fn inside(area: &RECT, point: POINT) -> bool {
    (area.left..area.right).contains(&point.x) && (area.top..area.bottom).contains(&point.y)
}

fn paint(target: HDC, width: i32, height: i32, dpi: u32) {
    let whole = RECT { left: 0, top: 0, right: width, bottom: height };
    let mut button = exit_button(width, height, dpi);
    let mut label: Vec<u16> = "Exit".encode_utf16().collect();
    // SAFETY: `target` is valid for the whole call; every object made here is deleted here, after
    // the old font has been put back.
    unsafe {
        for (area, colour) in [(&whole, BLACK), (&button, BUTTON)] {
            let brush = CreateSolidBrush(colour);
            FillRect(target, area, brush);
            let _ = DeleteObject(brush.into());
        }
        let font = CreateFontW(
            -(14 * dpi.max(96) as i32 / 96), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"),
        );
        let before = SelectObject(target, font.into());
        SetBkMode(target, TRANSPARENT);
        SetTextColor(target, LABEL);
        DrawTextW(target, &mut label, &mut button, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(target, before);
        let _ = DeleteObject(font.into());
    }
}

unsafe extern "system" fn window(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let size = || {
        let mut area = RECT::default();
        let _ = GetClientRect(hwnd, &mut area);
        (area.right, area.bottom, GetDpiForWindow(hwnd))
    };
    let close = match message {
        WM_HOTKEY | WM_TIMER => true,
        WM_KEYDOWN => w.0 == usize::from(VK_ESCAPE.0),
        WM_LBUTTONUP => {
            let (width, height, dpi) = size();
            let point = POINT { x: i32::from(l.0 as i16), y: i32::from((l.0 >> 16) as i16) };
            inside(&exit_button(width, height, dpi), point)
        }
        WM_PAINT => {
            let mut frame = PAINTSTRUCT::default();
            let target = BeginPaint(hwnd, &mut frame);
            let (width, height, dpi) = size();
            paint(target, width, height, dpi);
            let _ = EndPaint(hwnd, &frame);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => return DefWindowProcW(hwnd, message, w, l),
    };
    if close {
        let _ = DestroyWindow(hwnd);
    }
    LRESULT(0)
}

pub fn overlay(seconds: &str) -> Result<(), String> {
    let seconds = seconds.parse::<u32>().map_err(|_| "The time is not a number")?.clamp(10, 600);
    // SAFETY: plain window calls on one thread. The class and its procedure live as long as the
    // process, and the mutex is meant to stay open until the process ends.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _single = CreateMutexW(None, false, w!("Local\\TezbarBlackrOverlay")).map_err(problem("Blackr"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let module = GetModuleHandleW(None).map_err(problem("Blackr"))?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("TezbarBlackr"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("TezbarBlackr"),
            w!("Blackr"),
            WS_POPUP,
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(problem("The black screen could not open"))?;
        SetTimer(Some(hwnd), 1, seconds * 1000, None);
        // Escape has to work even when Windows does not give this window the keyboard.
        let _ = RegisterHotKey(Some(hwnd), 1, MOD_NOREPEAT, u32::from(VK_ESCAPE.0));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{CreateBitmap, CreateCompatibleDC, DeleteDC, GetPixel};

    #[test]
    fn the_button_stays_on_the_screen() {
        for (width, height, dpi) in [(1920, 1080, 96), (3840, 2160, 192), (1280, 720, 144)] {
            let button = exit_button(width, height, dpi);
            assert!(button.left > 0 && button.right < width && button.bottom < height, "{button:?}");
            assert!((button.left - (width - button.right)).abs() <= 1);
            assert!(inside(&button, POINT { x: width / 2, y: button.top + 1 }));
            assert!(!inside(&button, POINT { x: 5, y: 5 }));
        }
    }

    /// Draws into memory; nothing appears on a screen.
    #[test]
    fn everything_but_the_button_is_black() {
        unsafe {
            let target = CreateCompatibleDC(None);
            let picture = CreateBitmap(400, 300, 1, 32, None);
            let before = SelectObject(target, picture.into());
            paint(target, 400, 300, 96);
            for (x, y) in [(0, 0), (399, 0), (0, 299), (399, 299), (200, 100)] {
                assert_eq!(GetPixel(target, x, y), BLACK, "{x},{y}");
            }
            let button = exit_button(400, 300, 96);
            assert_eq!(GetPixel(target, button.left + 2, button.top + 2), BUTTON);
            SelectObject(target, before);
            let _ = DeleteObject(picture.into());
            let _ = DeleteDC(target);
        }
    }
}
