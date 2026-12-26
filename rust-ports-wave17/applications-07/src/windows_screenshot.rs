//! Windows Screenshot: takes pictures of the screen with the drawing functions of Windows, inside
//! this process. While the user chooses, a window that shows the frozen screen lies over everything;
//! nothing stays behind afterwards, no program and no keyboard hook. Text is read by the engine that
//! comes with Windows, on this computer.
use crate::{
    kit::{self, describe, field, form, text, After, App, Call, Fault, Page, Row, View},
    program,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use windows_sys::{
    core::{w, BOOL, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DwmFlush, DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Gdi::{
                BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint, GdiFlush, GetDC, InvalidateRect, ReleaseDC, SelectObject, BITMAPINFO,
                BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
            },
        },
        Storage::Xps::PrintWindow,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentProcessId},
        UI::{
            HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            Input::KeyboardAndMouse::{RegisterHotKey, SetCapture, UnregisterHotKey, MOD_NOREPEAT, VK_ESCAPE, VK_SPACE},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowW, GetClassNameW, GetCursorPos, GetMessageW, GetShellWindow, GetSystemMetrics,
                GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor,
                SetForegroundWindow, SetTimer, ShowWindow, GWL_EXSTYLE, IDC_CROSS, IDC_HAND, MSG, PW_RENDERFULLCONTENT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
                WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
};

/// The command itself may take three minutes.
const PATIENCE: Duration = Duration::from_secs(165);
const CLASS: PCWSTR = w!("TezbarScreenshotOverlay");
const CANCEL: u32 = WM_APP + 1;
const BLUE: [u8; 3] = [0, 120, 215];
const TYPES: [&str; 5] = ["png", "jpg", "jpeg", "bmp", "webp"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Screen,
    Window,
    Region,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

type Spot = (i32, i32);

impl Area {
    fn between(a: Spot, b: Spot) -> Self {
        Self { x: a.0.min(b.0), y: a.1.min(b.1), width: (a.0 - b.0).abs(), height: (a.1 - b.1).abs() }
    }

    fn of(rect: &RECT) -> Self {
        Self { x: rect.left, y: rect.top, width: rect.right - rect.left, height: rect.bottom - rect.top }
    }

    fn moved(self, x: i32, y: i32) -> Self {
        Self { x: self.x + x, y: self.y + y, ..self }
    }

    /// The part inside a picture of this size.
    fn inside(self, width: i32, height: i32) -> Option<Self> {
        let (left, top) = (self.x.max(0), self.y.max(0));
        let (right, bottom) = ((self.x + self.width).min(width), (self.y + self.height).min(height));
        (right > left && bottom > top).then_some(Self { x: left, y: top, width: right - left, height: bottom - top })
    }

    fn holds(self, (x, y): Spot) -> bool {
        self.x <= x && x <= self.x + self.width && self.y <= y && y <= self.y + self.height
    }
}

/// A picture, four bytes for each point: blue, green, red and one without a meaning.
#[derive(Clone, PartialEq, Debug)]
struct Shot {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Shot {
    fn at(&self, x: i32, y: i32) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }

    fn cut(&self, area: Area) -> Option<Self> {
        let area = area.inside(self.width, self.height)?;
        let rows = (area.y..area.y + area.height).map(|y| self.at(area.x, y));
        let pixels = rows.flat_map(|start| &self.pixels[start..start + area.width as usize * 4]).copied().collect();
        Some(Self { width: area.width, height: area.height, pixels })
    }

    fn png(&self) -> Result<Vec<u8>, String> {
        let problem = |_| "The picture could not be written".to_owned();
        let colors: Vec<u8> = self.pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        let mut out = vec![];
        let mut encoder = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(problem)?;
        writer.write_image_data(&colors).map_err(problem)?;
        writer.finish().map_err(problem)?;
        Ok(out)
    }

    /// The stand-in for the screen in tests: a PNG of plain red, green and blue.
    fn read(png: &[u8]) -> Option<Self> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().ok()?;
        let mut data = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut data).ok()?;
        (info.color_type == png::ColorType::Rgb && info.bit_depth == png::BitDepth::Eight).then_some(())?;
        let pixels = data[..info.buffer_size()].as_chunks::<3>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        Some(Self { width: info.width as i32, height: info.height as i32, pixels })
    }
}

/// A window the user can choose. `area` is what is seen of it, without its invisible borders.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Target {
    window: isize,
    area: Area,
}

enum Event {
    Press(Spot),
    Move(Spot, Option<Target>),
    Release(Spot),
    Toggle(Option<Target>),
}

#[derive(PartialEq, Debug)]
enum Step {
    Wait,
    Cancel,
    Cut(Area),
    Portrait(Target),
}

/// What the user sees while choosing. All places are relative to the picture.
struct Scene {
    full: Shot,
    dim: Vec<u8>,
    mode: Mode,
    magnifier: bool,
    cursor: Option<Spot>,
    start: Option<Spot>,
    selection: Area,
    target: Option<Target>,
}

impl Scene {
    fn new(full: Shot, mode: Mode, magnifier: bool) -> Self {
        // As if black with an opacity of 120 of 255 lay over it.
        let dim = full.pixels.iter().map(|value| (u32::from(*value) * 135 / 255) as u8).collect();
        Self { full, dim, mode, magnifier, cursor: None, start: None, selection: Area::default(), target: None }
    }

    fn step(&mut self, event: Event) -> Step {
        match event {
            Event::Press(spot) if self.mode == Mode::Region => {
                self.start = Some(spot);
                self.selection = Area::between(spot, spot);
            }
            // A click beside every window is ignored.
            Event::Press(_) => return self.target.map_or(Step::Wait, Step::Portrait),
            Event::Move(spot, target) => {
                self.cursor = Some(spot);
                self.target = target.filter(|_| self.mode == Mode::Window);
                if let Some(start) = self.start {
                    self.selection = Area::between(start, spot);
                }
            }
            Event::Release(spot) => {
                let Some(start) = self.start.take() else { return Step::Wait };
                let area = Area::between(start, spot);
                let chosen = area.inside(self.full.width, self.full.height).filter(|_| area.width > 4 && area.height > 4);
                return chosen.map_or(Step::Cancel, Step::Cut);
            }
            Event::Toggle(target) => {
                self.mode = if self.mode == Mode::Region { Mode::Window } else { Mode::Region };
                self.target = target.filter(|_| self.mode == Mode::Window);
                self.start = None;
                self.selection = Area::default();
            }
        }
        Step::Wait
    }

    /// Lays a color over an area.
    fn fill(&self, out: &mut [u8], area: Area, color: [u8; 3], opacity: u32) {
        let Some(area) = area.inside(self.full.width, self.full.height) else { return };
        for y in area.y..area.y + area.height {
            let start = self.full.at(area.x, y);
            for pixel in out[start..start + area.width as usize * 4].as_chunks_mut::<4>().0 {
                for (value, new) in pixel.iter_mut().zip([color[2], color[1], color[0]]) {
                    *value = ((u32::from(*value) * (255 - opacity) + u32::from(new) * opacity) / 255) as u8;
                }
            }
        }
    }

    /// The four sides around an area, one point outside of it and the rest inside.
    fn frame(&self, out: &mut [u8], area: Area, thick: i32, color: [u8; 3], opacity: u32) {
        let Area { x, y, width, height } = Area { x: area.x - 1, y: area.y - 1, width: area.width + 2, height: area.height + 2 };
        for side in [
            Area { x, y, width, height: thick },
            Area { x, y: y + height - thick, width, height: thick },
            Area { x, y: y + thick, width: thick, height: height - 2 * thick },
            Area { x: x + width - thick, y: y + thick, width: thick, height: height - 2 * thick },
        ] {
            self.fill(out, side, color, opacity);
        }
    }

    fn paint(&self, out: &mut [u8]) {
        out.copy_from_slice(&self.dim);
        let area = if self.mode == Mode::Window { self.target.map(|target| target.area).unwrap_or_default() } else { self.selection };
        if let Some(bright) = area.inside(self.full.width, self.full.height) {
            for y in bright.y..bright.y + bright.height {
                let start = self.full.at(bright.x, y);
                let end = start + bright.width as usize * 4;
                out[start..end].copy_from_slice(&self.full.pixels[start..end]);
            }
            self.frame(out, area, if self.mode == Mode::Window { 3 } else { 2 }, BLUE, 255);
        }
        if let Some(cursor) = self.cursor.filter(|_| self.magnifier && self.mode == Mode::Region) {
            self.magnify(out, cursor);
        }
    }

    /// 25 × 25 points around the cursor, four times as large, with lines through the middle one.
    fn magnify(&self, out: &mut [u8], (x, y): Spot) {
        const ZOOM: i32 = 4;
        const SAMPLE: i32 = 25;
        const SIDE: i32 = SAMPLE * ZOOM;
        const ROUND: i32 = 6;
        let (width, height) = (self.full.width, self.full.height);
        if width < SAMPLE || height < SAMPLE {
            return;
        }
        // Beside the cursor, on the side with more room.
        let place = |at: i32, room: i32| (if at + 22 + SIDE + 10 > room { at - SIDE - 22 } else { at + 22 }).max(10);
        let (left, top) = (place(x, width), place(y, height));
        let from = ((x - SAMPLE / 2).clamp(0, width - SAMPLE), (y - SAMPLE / 2).clamp(0, height - SAMPLE));
        let rounded = |dx: i32, dy: i32| {
            let side = |at: i32| if at < ROUND { ROUND - at } else if at >= SIDE - ROUND { at - (SIDE - ROUND - 1) } else { 0 };
            side(dx).pow(2) + side(dy).pow(2) <= ROUND * ROUND
        };
        for dy in (0..SIDE).filter(|dy| top + dy < height) {
            for dx in (0..SIDE).filter(|dx| left + dx < width && rounded(*dx, dy)) {
                let (to, source) = (self.full.at(left + dx, top + dy), self.full.at(from.0 + dx / ZOOM, from.1 + dy / ZOOM));
                out[to..to + 4].copy_from_slice(&self.full.pixels[source..source + 4]);
            }
        }
        let (middle_x, middle_y) = (left + SIDE / 2, top + SIDE / 2);
        for (thick, color, opacity) in [(2, [0, 0, 0], 120), (1, [0, 180, 255], 240)] {
            self.fill(out, Area { x: left, y: middle_y - thick / 2, width: SIDE, height: thick }, color, opacity);
            self.fill(out, Area { x: middle_x - thick / 2, y: top, width: thick, height: SIDE }, color, opacity);
        }
        let point = Area { x: middle_x - ZOOM / 2, y: middle_y - ZOOM / 2, width: ZOOM, height: ZOOM };
        self.frame(out, point, 1, [255, 60, 60], 255);
        for side in [
            Area { x: left + ROUND, y: top, width: SIDE - 2 * ROUND, height: 1 },
            Area { x: left + ROUND, y: top + SIDE - 1, width: SIDE - 2 * ROUND, height: 1 },
            Area { x: left, y: top + ROUND, width: 1, height: SIDE - 2 * ROUND },
            Area { x: left + SIDE - 1, y: top + ROUND, width: 1, height: SIDE - 2 * ROUND },
        ] {
            self.fill(out, side, [255, 255, 255], 230);
        }
    }
}

/// A picture in the memory of Windows that its functions can draw on.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self, String> {
        let problem = "Windows gave no memory for the picture";
        // More than any set of screens, and small enough for its size in bytes.
        if width < 1 || height < 1 || i64::from(width) * i64::from(height) > 400_000_000 {
            return Err(problem.into());
        }
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: the first row is the top one.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        // SAFETY: every handle is checked, and `Drop` gives back those that were made.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dc.is_null() || bitmap.is_null() || bits.is_null() {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return Err(problem.into());
            }
            let before = SelectObject(dc, bitmap);
            Ok(Self { dc, bitmap, before, bits: bits.cast(), width, height })
        }
    }

    fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: Windows made the memory with four bytes for each point, and it lives as long as `self`.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.width as usize * self.height as usize * 4)
        }
    }

    fn shot(mut self) -> Shot {
        Shot { width: self.width, height: self.height, pixels: self.pixels().to_vec() }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: the handles were made in `new` and are used nowhere else.
        unsafe {
            SelectObject(self.dc, self.before);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// All screens together.
fn desktop() -> Area {
    // SAFETY: only reads numbers.
    let [x, y, width, height] = [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|number| unsafe { GetSystemMetrics(number) });
    Area { x, y, width, height }
}

fn grab(area: Area) -> Result<Shot, String> {
    let surface = Surface::new(area.width, area.height)?;
    // SAFETY: `screen` is checked and given back, `surface` is alive.
    let done = unsafe {
        let screen = GetDC(null_mut());
        let copy = |how| !screen.is_null() && BitBlt(surface.dc, 0, 0, area.width, area.height, screen, area.x, area.y, how) != 0;
        let done = copy(SRCCOPY | CAPTUREBLT) || copy(SRCCOPY);
        ReleaseDC(null_mut(), screen);
        done
    };
    if done { Ok(surface.shot()) } else { Err("Windows did not hand out the picture of the screen".into()) }
}

/// What a function of Windows writes about a window.
fn words(window: HWND, ask: unsafe extern "system" fn(HWND, *mut u16, i32) -> i32) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer is as long as said.
    let length = unsafe { ask(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0).min(256)]).trim().to_owned()
}

fn attribute<T: Default>(window: HWND, which: i32) -> Option<T> {
    let mut value = T::default();
    // SAFETY: the size given is the one of `value`.
    let result = unsafe { DwmGetWindowAttribute(window, which as u32, (&raw mut value).cast(), size_of::<T>() as u32) };
    (result == 0).then_some(value)
}

fn bounds(window: HWND) -> Area {
    let mut rect = RECT::default();
    // SAFETY: writes into `rect` only.
    unsafe { GetWindowRect(window, &mut rect) };
    Area::of(&rect)
}

/// The visible area of a window of an ordinary program, or `None` for everything else.
fn ordinary(window: HWND) -> Option<Area> {
    let mut process = 0;
    // SAFETY: these functions only read, and accept windows that are gone.
    let shown = unsafe {
        GetWindowThreadProcessId(window, &mut process);
        window != GetShellWindow() && IsWindowVisible(window) != 0 && IsIconic(window) == 0 && GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0 && process != GetCurrentProcessId()
    };
    if !shown || attribute::<u32>(window, DWMWA_CLOAKED).is_some_and(|cloaked| cloaked != 0) {
        return None;
    }
    let area = attribute::<RECT>(window, DWMWA_EXTENDED_FRAME_BOUNDS).map_or_else(|| bounds(window), |rect| Area::of(&rect));
    let known = selectable(&words(window, GetClassNameW), &words(window, GetWindowTextW));
    (known && area.width >= 80 && area.height >= 80).then_some(area)
}

/// The desktop, the taskbar and the like are windows too.
fn selectable(class: &str, title: &str) -> bool {
    let shell = [
        "Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "SysListView32", "FolderView", "Shell_LightDismissOverlay", "Windows.UI.Core.CoreWindow", "SideBar",
        "MultitaskingViewFrame",
    ];
    let names = ["", "Program Manager", "Desktop", "Windows Input Experience", "Taskbar", "Cortana", "Search", "Start", "Snap Assist"];
    !shell.contains(&class) && !names.contains(&title)
}

struct Search {
    spot: Spot,
    found: Option<Target>,
}

unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
    // SAFETY: `under` passes a `Search` that lives until `EnumWindows` is done.
    let search = unsafe { &mut *(search as *mut Search) };
    search.found = ordinary(window).filter(|area| area.holds(search.spot)).map(|area| Target { window: window as isize, area });
    // The windows come from the front to the back.
    BOOL::from(search.found.is_none())
}

fn under(spot: Spot) -> Option<Target> {
    let mut search = Search { spot, found: None };
    // SAFETY: see `look`.
    unsafe { EnumWindows(Some(look), &raw mut search as LPARAM) };
    search.found
}

/// The picture of a window, also of parts that are covered by another one.
fn portrait(target: Target) -> Result<Shot, String> {
    let window = target.window as HWND;
    let whole = bounds(window);
    if let Ok(surface) = Surface::new(whole.width, whole.height) {
        // SAFETY: `surface` is alive; a window that is gone gives an error.
        let done = unsafe { PrintWindow(window, surface.dc, PW_RENDERFULLCONTENT) != 0 || PrintWindow(window, surface.dc, 0) != 0 };
        // Windows draws the window with its invisible borders.
        if let Some(shot) = done.then(|| surface.shot().cut(target.area.moved(-whole.x, -whole.y))).flatten() {
            return Ok(shot);
        }
    }
    grab(target.area)
}

unsafe extern "system" fn answer(window: HWND, message: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    // SAFETY: only passes on what Windows gave.
    unsafe {
        match message {
            WM_ERASEBKGND | WM_SETCURSOR => 1,
            WM_CLOSE => {
                PostMessageW(window, CANCEL, 0, 0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, first, second),
        }
    }
}

/// Lets the command end the choice from another thread.
#[derive(Default)]
struct Stop {
    window: AtomicIsize,
    stopped: AtomicBool,
}

struct Guard(Arc<Stop>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        let window = self.0.window.load(Ordering::SeqCst);
        if window != 0 {
            // SAFETY: a window that is gone gives an error.
            unsafe { PostMessageW(window as HWND, CANCEL, 0, 0) };
        }
    }
}

struct Overlay<'a> {
    window: HWND,
    stop: &'a Stop,
}

impl Drop for Overlay<'_> {
    fn drop(&mut self) {
        self.stop.window.store(0, Ordering::SeqCst);
        // SAFETY: the window belongs to this thread.
        unsafe {
            UnregisterHotKey(self.window, 1);
            UnregisterHotKey(self.window, 2);
            DestroyWindow(self.window);
        }
    }
}

/// Takes the picture, after the user has chosen what of. `None`: cancelled.
fn choose(mode: Mode, magnifier: bool, stop: &Stop) -> Result<Option<Shot>, String> {
    // SAFETY: changes this thread only. Without it Windows would give scaled sizes and a blurred picture.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let screens = desktop();
    if mode == Mode::Screen {
        return grab(screens).map(Some);
    }
    // SAFETY: the class name is a constant with an end.
    let other = unsafe { FindWindowW(CLASS, null()) };
    if !other.is_null() {
        // As in the original: asking for a second one while the first is open closes it.
        // SAFETY: a window that is gone gives an error.
        unsafe { PostMessageW(other, CANCEL, 0, 0) };
        return Ok(None);
    }
    let mut surface = Surface::new(screens.width, screens.height)?;
    let mut scene = Scene::new(grab(screens)?, mode, magnifier);
    // SAFETY: the texts are constants, and `answer` is a function of the required kind.
    let window = unsafe {
        let program = GetModuleHandleW(null());
        let class = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(answer), hInstance: program, lpszClassName: CLASS, ..Default::default() };
        // Fails when an earlier picture has already done it.
        RegisterClassExW(&class);
        let Area { x, y, width, height } = screens;
        CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Screenshot"), WS_POPUP, x, y, width, height, null_mut(), null_mut(), program, null())
    };
    if window.is_null() {
        return Err("The window for choosing could not be opened".into());
    }
    let overlay = Overlay { window, stop };
    stop.window.store(window as isize, Ordering::SeqCst);
    if stop.stopped.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let here = || {
        let mut point = POINT::default();
        // SAFETY: writes into `point` only.
        unsafe { GetCursorPos(&mut point) };
        (point.x, point.y)
    };
    // What the mouse is over, relative to the picture.
    let target = |mode: Mode| {
        let found = if mode == Mode::Window { under(here()) } else { None };
        found.map(|target| Target { area: target.area.moved(-screens.x, -screens.y), ..target })
    };
    let (x, y) = here();
    scene.step(Event::Move((x - screens.x, y - screens.y), target(mode)));
    // SAFETY: the window belongs to this thread. The two keys are taken only while it is open.
    unsafe {
        SetTimer(window, 1, PATIENCE.as_millis() as u32, None);
        RegisterHotKey(window, 1, MOD_NOREPEAT, VK_ESCAPE.into());
        RegisterHotKey(window, 2, MOD_NOREPEAT, VK_SPACE.into());
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
    }
    let mut message = MSG::default();
    // SAFETY: writes into `message` only.
    while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
        let spot = (i32::from(message.lParam as i16), i32::from((message.lParam >> 16) as i16));
        let key = match message.message {
            WM_HOTKEY => [0, VK_ESCAPE, VK_SPACE].get(message.wParam).copied().unwrap_or(0),
            // Another program may have taken the keys for itself.
            WM_KEYDOWN => message.wParam as u16,
            _ => 0,
        };
        let step = match message.message {
            CANCEL | WM_TIMER | WM_RBUTTONDOWN => Step::Cancel,
            _ if key == VK_ESCAPE => Step::Cancel,
            _ if key == VK_SPACE => {
                let next = if scene.mode == Mode::Region { Mode::Window } else { Mode::Region };
                scene.step(Event::Toggle(target(next)))
            }
            WM_LBUTTONDOWN => {
                // SAFETY: the window belongs to this thread.
                unsafe { SetCapture(window) };
                scene.step(Event::Press(spot))
            }
            WM_LBUTTONUP => scene.step(Event::Release(spot)),
            WM_MOUSEMOVE => scene.step(Event::Move(spot, target(scene.mode))),
            WM_PAINT => {
                scene.paint(surface.pixels());
                // SAFETY: begun and ended for the same window.
                unsafe {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(window, &mut paint);
                    BitBlt(dc, 0, 0, screens.width, screens.height, surface.dc, 0, 0, SRCCOPY);
                    EndPaint(window, &paint);
                }
                continue;
            }
            _ => {
                // SAFETY: a message as Windows gave it.
                unsafe { DispatchMessageW(&message) };
                continue;
            }
        };
        match step {
            Step::Wait => {}
            Step::Cancel => return Ok(None),
            Step::Cut(area) => return Ok(scene.full.cut(area)),
            Step::Portrait(target) => {
                // SAFETY: the window belongs to this thread.
                unsafe {
                    ShowWindow(window, SW_HIDE);
                    DwmFlush();
                }
                drop(overlay);
                return portrait(Target { area: target.area.moved(screens.x, screens.y), ..target }).map(Some);
            }
        }
        // SAFETY: the window belongs to this thread, and the cursors belong to Windows.
        unsafe {
            SetCursor(LoadCursorW(null_mut(), if scene.mode == Mode::Region { IDC_CROSS } else { IDC_HAND }));
            InvalidateRect(window, null(), 0);
        }
    }
    Ok(None)
}

/// Hides Tezbar and takes a picture. `None`: the user has cancelled.
async fn take(ctx: &ExtensionContext, mode: Mode, magnifier: bool) -> Result<Option<Shot>, String> {
    // It would be in the picture. If it stays, the user sees that before choosing.
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
    if cfg!(feature = "fixture-network") {
        // Tests never look at the real screen.
        let stand_in = std::env::var("TEZBAR_PORT_FIXTURE_SCREEN").unwrap_or_default();
        if stand_in == "cancel" {
            return Ok(None);
        }
        let png = tokio::fs::read(stand_in).await.map_err(|_| "Windows did not hand out the picture of the screen")?;
        return Ok(Shot::read(&png));
    }
    // Until the window has faded away.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let stop = Arc::new(Stop::default());
    let guard = Guard(stop.clone());
    let (tell, told) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new().spawn(move || tell.send(choose(mode, magnifier, &stop)));
    thread.map_err(|_| "The picture could not be taken")?;
    let result = tokio::time::timeout(PATIENCE + Duration::from_secs(5), told).await;
    drop(guard);
    result.map_err(|_| "The window did not answer. Try again.")?.map_err(|_| "The picture could not be taken")?
}

/// The folder for pictures from the settings.
fn folder(preferences: &Value) -> Result<PathBuf, String> {
    let chosen = text(preferences, "saveLocation").trim();
    if ["", "~/Pictures/Screenshots", "%USERPROFILE%\\Pictures\\Screenshots"].contains(&chosen) {
        // Windows knows where the pictures are, also when they were moved to OneDrive.
        let pictures = if cfg!(feature = "fixture-network") { program::home().map(|home| home.join("Pictures")) } else { dirs::picture_dir() };
        return pictures.map(|pictures| pictures.join("Screenshots")).ok_or_else(|| "The Pictures folder was not found".into());
    }
    let mut parts = chosen.split('%');
    let mut path = parts.next().unwrap_or_default().to_owned();
    while let Some(name) = parts.next() {
        match parts.next() {
            Some(rest) => path.push_str(&(std::env::var(name).unwrap_or_default() + rest)),
            None => path.push_str(&format!("%{name}")),
        }
    }
    let path = program::expanded(&path);
    if path.is_absolute() { Ok(path) } else { Err("The save location in the extension settings has to be a full path".into()) }
}

/// Writes a picture under the first free name.
fn store(folder: &Path, name: &str, png: &[u8]) -> Result<PathBuf, String> {
    let problem = |_| format!("The picture could not be saved in {}", folder.display());
    std::fs::create_dir_all(folder).map_err(problem)?;
    for number in 0..1000 {
        let path = folder.join(if number == 0 { format!("{name}.png") } else { format!("{name} ({number}).png") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => return std::io::Write::write_all(&mut file, png).map(|()| path).map_err(problem),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(problem(error)),
        }
    }
    Err("There are too many pictures with this name".into())
}

/// Saves and copies the picture as the settings say, and tells what was done.
async fn keep(ctx: &ExtensionContext, preferences: &Value, png: Arc<Vec<u8>>) -> Result<String, String> {
    let output = text(preferences, "output");
    let mut saved = None;
    if output != "copy" {
        let (folder, png) = (folder(preferences)?, png.clone());
        let name = format!("Screenshot {}", chrono::Local::now().format("%Y-%m-%d %H-%M-%S"));
        saved = Some(kit::blocking(move || store(&folder, &name, &png)).await?);
    }
    let mut copied = Ok(());
    if output != "save" {
        let passing = ctx.paths.temp_dir.join(format!("screenshot-{}.png", kit::unique()?));
        copied = match &saved {
            Some(path) => kit::copy_picture(ctx, path).await,
            None => match tokio::fs::write(&passing, png.as_slice()).await {
                Ok(()) => kit::copy_picture(ctx, &passing).await,
                Err(_) => Err("The picture could not be written".into()),
            },
        };
        let _ = tokio::fs::remove_file(&passing).await;
    }
    let name = saved.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
    match (name, copied) {
        (Some(name), Ok(())) if output == "save" => Ok(format!("Screenshot saved: {name}")),
        (Some(name), Ok(())) => Ok(format!("Screenshot saved and copied: {name}")),
        (Some(name), Err(_)) => Ok(format!("Screenshot saved, but not copied: {name}")),
        (None, copied) => copied.map(|()| "Screenshot copied to clipboard".into()),
    }
}

/// The text in a picture file, read by Windows itself.
fn recognised(data: &[u8]) -> Result<String, String> {
    use windows::{
        core::HSTRING,
        Globalization::Language,
        Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode},
        Media::Ocr::OcrEngine,
        Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    };
    let decoder = || {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(data)?;
        writer.StoreAsync()?.get()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        BitmapDecoder::CreateAsync(&stream)?.get()
    };
    let decoder = decoder().map_err(|_| "Windows cannot open this picture")?;
    let sides = || Ok::<_, windows::core::Error>((decoder.PixelWidth()?, decoder.PixelHeight()?));
    let (width, height) = sides().map_err(|_| "Windows cannot open this picture")?;
    // A small file can hold an enormous picture.
    if u64::from(width) * u64::from(height) > 200_000_000 {
        return Err("This picture is too large".into());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from("en-US"))?));
    let engine = engine.map_err(|_| "Windows has no text recognition for your languages. Add one in the Windows settings, under Language.")?;
    let read = || {
        let transform = BitmapTransform::new()?;
        let most = OcrEngine::MaxImageDimension()?;
        if width.max(height) > most {
            let scale = f64::from(most) / f64::from(width.max(height));
            transform.SetScaledWidth(((f64::from(width) * scale) as u32).max(1))?;
            transform.SetScaledHeight(((f64::from(height) * scale) as u32).max(1))?;
            transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
        }
        let (exif, color) = (ExifOrientationMode::RespectExifOrientation, ColorManagementMode::DoNotColorManage);
        let bitmap = decoder.GetSoftwareBitmapTransformedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied, &transform, exif, color)?.get()?;
        engine.RecognizeAsync(&bitmap)?.get()?.Text()
    };
    read().map(|text| text.to_string_lossy()).map_err(|_: windows::core::Error| "Windows could not read this picture".into())
}

async fn read_text(data: Arc<Vec<u8>>) -> Result<String, String> {
    if cfg!(feature = "fixture-network") {
        let stand_in = std::env::var("TEZBAR_PORT_FIXTURE_OCR").unwrap_or_default();
        return if stand_in == "fail" { Err("Windows could not read this picture".into()) } else { Ok(stand_in) };
    }
    let work = kit::blocking(move || recognised(&data));
    let text = tokio::time::timeout(Duration::from_secs(60), work).await.map_err(|_| "Reading the text took too long")??;
    Ok(text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect())
}

/// Copies the text and says so, with its beginning.
async fn copied(ctx: &ExtensionContext, found: &str) -> Result<String, String> {
    kit::copy(ctx, found).await?;
    let line = found.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(60).collect();
    let more = if short.len() < line.len() { "..." } else { "" };
    Ok(format!("Text Copied to Clipboard! {short}{more}"))
}

fn mode(name: &str) -> Option<Mode> {
    Some(match name {
        "screen" | "capture-screen" => Mode::Screen,
        "window" | "capture-window" => Mode::Window,
        "region" | "capture-region" => Mode::Region,
        _ => return None,
    })
}

struct Extract;

impl Extract {
    /// The path and the content of the chosen file.
    fn chosen(call: Call) -> Result<Vec<u8>, String> {
        let files = &call.payload["formValues"]["files"];
        let path = files[0].as_str().or(files.as_str()).filter(|path| !path.is_empty()).ok_or("Choose a picture")?;
        let path = Path::new(path);
        let ending = path.extension().map(|ending| ending.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !TYPES.contains(&ending.as_str()) {
            return Err("Choose a PNG, JPG, JPEG, BMP or WebP file".into());
        }
        let size = path.metadata().map_err(|_| "This file does not exist any more")?.len();
        if size > 100 * 1024 * 1024 {
            return Err("This file is larger than 100 MB".into());
        }
        std::fs::read(path).map_err(|_| "This file could not be read".into())
    }

    /// Takes a picture and reads it. The window is hidden, so the outcome is a short message.
    async fn screenshot(call: Call<'_>, mode: Mode) -> Result<Option<String>, String> {
        let preferences = call.preferences();
        let Some(shot) = take(call.ctx, mode, preferences["showMagnifier"] == true).await? else { return Ok(None) };
        let png = Arc::new(kit::blocking(move || shot.png()).await?);
        keep(call.ctx, preferences, png.clone()).await?;
        let found = read_text(png).await.map_err(|error| format!("OCR Failed: {error}"))?;
        if found.trim().is_empty() {
            return Ok(Some("No Text Found: the captured screenshot contains no readable text".into()));
        }
        copied(call.ctx, &found).await.map(Some)
    }
}

impl App for Extract {
    fn home(&self, _call: Call) -> Value {
        json!({"page": "menu"})
    }

    async fn load(&self, _call: Call<'_>, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        if screen["page"] == "file" {
            let submit = view.submit("Extract Text from Image", "extract", Value::Null);
            let picker = field("FilePicker", "files", "Select Image File", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false}));
            let fields = vec![picker, describe("", "Supported formats: PNG, JPG, JPEG, BMP, WebP")];
            return Page::new("Extract Text from Image", form(fields, vec![submit]));
        }
        let shots = [("Take Screenshot (Region)", "region"), ("Take Screenshot (Window)", "window"), ("Take Screenshot (Full Screen)", "screen")];
        let rows = vec![
            Row {
                id: "screenshot",
                title: "Take Screenshot & Extract Text",
                subtitle: "Capture a new screenshot and extract its text",
                icon: json!("📸"),
                actions: shots.map(|(title, mode)| view.action(title, "shoot", mode)).into(),
                ..Default::default()
            },
            Row {
                id: "image",
                title: "Extract Text from Image",
                subtitle: "Select an image file already saved on your computer",
                icon: json!("🖼️"),
                actions: vec![view.action("Extract Text from Image", "push", json!({"page": "file"}))],
                ..Default::default()
            },
        ];
        let rows = rows.into_iter().map(Row::build).collect();
        Page::new("Extract Text", kit::list(rows, json!({"filtering": true, "searchBarPlaceholder": "Choose an option to extract text..."})))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "shoot" => {
                let Some(mode) = data.as_str().and_then(mode) else { return Ok(After::Stay) };
                // The window is hidden: a message is seen, a page would not be.
                Ok(match Self::screenshot(call, mode).await {
                    Ok(Some(done)) | Err(done) => After::Left(done),
                    Ok(None) => {
                        let _ = call.ctx.pop_to_root(true).await;
                        After::Stay
                    }
                })
            }
            "extract" => {
                kit::keep(call, screen, &["files"]);
                let data = Self::chosen(call).map_err(|error| kit::invalid(call, screen, &["files"], &[("files", error)]))?;
                let found = read_text(Arc::new(data)).await.map_err(|error| Fault::titled("OCR Failed", error))?;
                if found.trim().is_empty() {
                    return Err(Fault::titled("No Text Found", "The selected image contains no readable text"));
                }
                Ok(After::Left(copied(call.ctx, &found).await?))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(mode) = mode(command) else {
        return kit::serve(&Extract, ctx, op, payload, state).await;
    };
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    let Some(shot) = take(ctx, mode, preferences["showMagnifier"] == true).await? else { return Ok(sdk::unchanged()) };
    let png = kit::blocking(move || shot.png()).await?;
    Ok(sdk::no_view(&keep(ctx, preferences, Arc::new(png)).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each point has a color of its own.
    fn sample(width: i32, height: i32) -> Shot {
        let pixels = (0..width * height).flat_map(|at| [(at % width) as u8, (at / width) as u8, 200, 255]).collect();
        Shot { width, height, pixels }
    }

    fn pixel(pixels: &[u8], width: i32, (x, y): Spot) -> [u8; 3] {
        let at = (y * width + x) as usize * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2]]
    }

    #[test]
    fn pictures_are_cut_and_written() {
        let shot = sample(20, 10);
        let part = shot.cut(Area { x: 15, y: -2, width: 50, height: 5 }).unwrap();
        assert_eq!((part.width, part.height, pixel(&part.pixels, 5, (0, 2))), (5, 3, [15, 2, 200]));
        assert_eq!(shot.cut(Area { x: 20, y: 0, width: 5, height: 5 }), None);
        assert_eq!(Shot::read(&part.png().unwrap()), Some(part));
        assert_eq!(Shot::read(b"no"), None);
    }

    #[test]
    fn a_region_is_dragged() {
        let mut scene = Scene::new(sample(300, 200), Mode::Region, true);
        assert_eq!(scene.step(Event::Release((5, 5))), Step::Wait);
        assert_eq!(scene.step(Event::Press((50, 60))), Step::Wait);
        assert_eq!(scene.step(Event::Move((20, 100), None)), Step::Wait);
        assert_eq!(scene.selection, Area { x: 20, y: 60, width: 30, height: 40 });
        let mut out = vec![0; 300 * 200 * 4];
        scene.paint(&mut out);
        // Bright inside, blue at the edge, dark outside.
        assert_eq!(pixel(&out, 300, (30, 80)), [30, 80, 200]);
        assert_eq!(pixel(&out, 300, (20, 80)), [215, 120, 0]);
        assert_eq!(pixel(&out, 300, (200, 10)), [105, 5, 105]);
        assert_eq!(scene.step(Event::Release((20, 100))), Step::Cut(Area { x: 20, y: 60, width: 30, height: 40 }));
        scene.step(Event::Press((50, 60)));
        assert_eq!(scene.step(Event::Release((52, 61))), Step::Cancel);
    }

    #[test]
    fn the_magnifier_stays_in_the_picture() {
        let mut out = vec![0; 300 * 200 * 4];
        for cursor in [(0, 0), (299, 199), (-5, 199), (150, 100)] {
            let mut scene = Scene::new(sample(300, 200), Mode::Region, true);
            scene.step(Event::Move(cursor, None));
            scene.paint(&mut out);
            assert_ne!(out, scene.dim);
        }
        let mut scene = Scene::new(sample(300, 200), Mode::Region, true);
        scene.step(Event::Move((100, 20), None));
        scene.paint(&mut out);
        // The picture begins at (122, 42) and shows the points from (88, 8) on.
        assert_eq!(pixel(&out, 300, (122 + 40, 42 + 20)), [98, 13, 200]);
        assert_eq!(pixel(&out, 300, (122, 42)), pixel(&scene.dim, 300, (122, 42)));
        let mut small = Scene::new(sample(20, 20), Mode::Region, true);
        small.step(Event::Move((5, 5), None));
        let mut out = vec![0; 20 * 20 * 4];
        small.paint(&mut out);
        assert_eq!(out, small.dim);
    }

    #[test]
    fn a_window_is_clicked() {
        let target = Target { window: 7, area: Area { x: 10, y: 10, width: 100, height: 90 } };
        let mut scene = Scene::new(sample(300, 200), Mode::Region, true);
        scene.step(Event::Press((1, 1)));
        assert_eq!(scene.step(Event::Toggle(Some(target))), Step::Wait);
        assert_eq!((scene.mode, scene.start, scene.target), (Mode::Window, None, Some(target)));
        let mut out = vec![0; 300 * 200 * 4];
        scene.paint(&mut out);
        assert_eq!((pixel(&out, 300, (50, 50)), pixel(&out, 300, (11, 50))), ([50, 50, 200], [215, 120, 0]));
        scene.step(Event::Move((250, 150), None));
        assert_eq!(scene.step(Event::Press((250, 150))), Step::Wait);
        scene.step(Event::Move((20, 20), Some(target)));
        assert_eq!(scene.step(Event::Press((20, 20))), Step::Portrait(target));
        scene.step(Event::Toggle(None));
        assert_eq!((scene.mode, scene.target), (Mode::Region, None));
        assert!(selectable("Notepad", "Untitled") && !selectable("Progman", "x") && !selectable("Notepad", ""));
    }

    #[test]
    fn folders_and_names_are_found() {
        std::env::set_var("TEZBAR_TEST_FOLDER", "C:\\shots");
        let of = |location: &str| folder(&json!({"saveLocation": location}));
        assert_eq!(of("%TEZBAR_TEST_FOLDER%\\a").unwrap(), PathBuf::from("C:\\shots\\a"));
        assert_eq!(of("D:\\100%").unwrap(), PathBuf::from("D:\\100%"));
        assert!(of("a\\b").is_err());
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("new");
        assert_eq!(store(&folder, "Screenshot 1", b"a").unwrap(), folder.join("Screenshot 1.png"));
        assert_eq!(store(&folder, "Screenshot 1", b"b").unwrap(), folder.join("Screenshot 1 (1).png"));
        assert_eq!(std::fs::read(folder.join("Screenshot 1.png")).unwrap(), b"a");
    }

    /// Reads a picture that is drawn here; the screen is not touched.
    #[test]
    fn windows_reads_text() {
        use windows_sys::Win32::Graphics::Gdi::{CreateFontW, SetBkColor, SetTextColor, TextOutW};
        let mut surface = Surface::new(700, 160).unwrap();
        surface.pixels().fill(255);
        let words: Vec<u16> = "Hello Tezbar 2026".encode_utf16().collect();
        // SAFETY: the font is given back after it was taken out of the surface.
        unsafe {
            let font = CreateFontW(64, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, w!("Arial"));
            let before = SelectObject(surface.dc, font);
            SetBkColor(surface.dc, 0x00ff_ffff);
            SetTextColor(surface.dc, 0);
            TextOutW(surface.dc, 40, 40, words.as_ptr(), words.len() as i32);
            SelectObject(surface.dc, before);
            DeleteObject(font);
        }
        let png = surface.shot().png().unwrap();
        match recognised(&png) {
            Ok(text) => assert!(text.contains("Hello") && text.contains("2026"), "{text}"),
            // A computer without a language pack for it.
            Err(error) => assert!(error.contains("no text recognition"), "{error}"),
        }
        assert_eq!(recognised(b"not a picture"), Err("Windows cannot open this picture".into()));
    }
}
