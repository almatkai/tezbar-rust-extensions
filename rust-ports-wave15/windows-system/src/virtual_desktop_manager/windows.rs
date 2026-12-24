//! Real desktops.
//!
//! Windows has public calls to move a program's own windows only. Everything else goes through
//! the interfaces that Explorer uses itself. They changed several times, so the version of
//! `twinui.pcshell.dll`, the file they live in, decides how they are called.
use crate::win::{narrow, problem, take, wide, Com};
use std::{ffi::c_void, mem::size_of, ptr::null_mut, time::Duration};
use windows::{
    core::{w, IUnknown, Interface, BOOL, GUID, HRESULT, PWSTR},
    Win32::{
        Foundation::{HWND, LPARAM},
        Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO},
        System::Com::{CoCreateInstance, IServiceProvider, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED},
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
            GetWindowTextLengthW, IsIconic, IsWindowVisible, SetForegroundWindow, SwitchToThisWindow, GWL_EXSTYLE,
            GW_OWNER, WS_EX_TOOLWINDOW,
        },
    },
};

pub use super::daemon::{running, start, stop};

const SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);
const MANAGER: GUID = GUID::from_u128(0xc5e0cdca_7b6e_41b2_9fc4_d93975cc467b);
const VIEWS: GUID = GUID::from_u128(0x1841c6d7_4f9d_42c0_af41_8747538f10e5);
const PINS: GUID = GUID::from_u128(0xb5a399e7_1c87_46b8_88e9_fc5747b171bd);
const PINS_INTERFACE: GUID = GUID::from_u128(0x4ce81583_1e4c_4632_a621_07a53543148f);

const FAILED: &str = "Windows did not accept the desktop command";

/// Places of the methods in the manager's table, and the ids of the two interfaces.
#[derive(Debug, PartialEq)]
struct Layout {
    manager: GUID,
    desktop: GUID,
    /// Some versions of Windows 11 want a monitor as an extra first argument; zero means all.
    monitor: bool,
    list: usize,
    switch: usize,
    create: usize,
    remove: usize,
}

const MOVE: usize = 4;
const CURRENT: usize = 6;

impl Layout {
    fn new(manager: u128, desktop: u128, monitor: bool, [list, switch, create, remove]: [usize; 4]) -> Self {
        Self {
            manager: GUID::from_u128(manager),
            desktop: GUID::from_u128(desktop),
            monitor,
            list,
            switch,
            create,
            remove,
        }
    }

    fn of(build: u32, revision: u32) -> Self {
        const DESKTOP_10: u128 = 0xff72ffdd_be7e_43fc_9c03_ad81681e88e4;
        const SERVER: u128 = 0x62fdf88b_11ca_4afb_8bd8_2296dfae49e2;
        const DESKTOP_11: u128 = 0x536d3495_b208_4cc9_ae26_de8111275bf8;
        const DESKTOP_23: u128 = 0x3f07f4be_b107_441a_af0f_39d82529072c;
        const MANAGER_11: u128 = 0xb2f925b9_5a0f_4d2e_9f4d_2b1507593c10;
        const MANAGER_24: u128 = 0x53f5ca0b_158f_4124_900c_057158060b27;
        match (build, revision) {
            (0..=20347, _) => Self::new(0xf31574d6_b682_4cdc_bd56_1827860abec6, DESKTOP_10, false, [7, 9, 10, 11]),
            (20348..=21999, _) => Self::new(0x094afe11_44f2_4ba0_976f_29a97e263ee0, SERVER, true, [7, 9, 10, 11]),
            (22000..=22482, _) => Self::new(MANAGER_11, DESKTOP_11, true, [7, 9, 10, 12]),
            (22483..=22620, _) | (22621, 0..=2214) => Self::new(MANAGER_11, DESKTOP_11, true, [8, 10, 11, 13]),
            (22621..=22630, _) | (22631, 0..=3084) => {
                Self::new(0xa3175f2d_239c_4bd2_8aa0_eeba8b0b138e, DESKTOP_23, false, [7, 9, 10, 12])
            }
            (22631..=26099, _) => Self::new(MANAGER_24, DESKTOP_23, false, [7, 9, 10, 12]),
            _ => Self::new(MANAGER_24, DESKTOP_23, false, [7, 9, 11, 13]),
        }
    }

    /// The build and revision of the file that holds the interfaces.
    fn version() -> Option<(u32, u32)> {
        let folder = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let path = wide(&format!("{folder}\\System32\\twinui.pcshell.dll"));
        // SAFETY: the pointer Windows returns points into `data`; its length is checked.
        unsafe {
            let size = GetFileVersionInfoSizeW(&path, None);
            let mut data = vec![0u8; size as usize];
            GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
            let (mut value, mut length): (*mut c_void, u32) = (null_mut(), 0);
            let found = VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut value, &mut length);
            if !found.as_bool() || value.is_null() || (length as usize) < size_of::<VS_FIXEDFILEINFO>() {
                return None;
            }
            let low = value.cast::<VS_FIXEDFILEINFO>().read_unaligned().dwFileVersionLS;
            Some((low >> 16, low & 0xffff))
        }
    }
}

/// Calls method number `$place` of a COM object that has no published description.
macro_rules! call {
    ($object:expr, $place:expr $(, $value:expr => $kind:ty)*) => {{
        let raw: *mut c_void = $object.as_raw();
        let table = *raw.cast::<*const *const c_void>();
        let method: unsafe extern "system" fn(*mut c_void $(, $kind)*) -> HRESULT = std::mem::transmute(*table.add($place));
        method(raw $(, $value)*)
    }};
}

/// Calls a method whose last argument receives an object.
macro_rules! object {
    ($object:expr, $place:expr $(, $value:expr => $kind:ty)*) => {{
        let mut out: *mut c_void = null_mut();
        call!($object, $place $(, $value => $kind)*, &mut out => *mut *mut c_void)
            .ok()
            .and_then(|()| if out.is_null() { Err(windows::core::Error::empty()) } else { Ok(IUnknown::from_raw(out)) })
    }};
}

pub struct Desktops {
    manager: IUnknown,
    services: IServiceProvider,
    layout: Layout,
    /// Last, so that COM ends after the objects are released.
    _com: Com,
}

pub struct Window {
    handle: HWND,
    view: IUnknown,
}

impl Desktops {
    pub fn open() -> Result<Self, String> {
        const UNKNOWN: &str = "This version of Windows does not offer its desktops to other programs yet";
        let com = Com::with(COINIT_APARTMENTTHREADED);
        let (build, revision) = Layout::version().ok_or(UNKNOWN)?;
        let layout = Layout::of(build, revision);
        // SAFETY: COM runs on this thread.
        let services: IServiceProvider = unsafe { CoCreateInstance(&SHELL, None, CLSCTX_LOCAL_SERVER) }
            .map_err(|_| "Windows Explorer is not running")?;
        let manager = service(&services, &MANAGER, &layout.manager).map_err(|_| UNKNOWN)?;
        Ok(Self { manager, services, layout, _com: com })
    }

    fn list(&self) -> Result<Vec<IUnknown>, String> {
        let (manager, place) = (&self.manager, self.layout.list);
        // SAFETY: `Layout` describes these methods. The list has GetCount at 3 and GetAt at 4.
        unsafe {
            let list = match self.layout.monitor {
                true => object!(manager, place, 0 => isize),
                false => object!(manager, place),
            }
            .map_err(problem(FAILED))?;
            let mut count = 0u32;
            call!(list, 3, &mut count => *mut u32).ok().map_err(problem(FAILED))?;
            (0..count)
                .map(|n| object!(list, 4, n => u32, &self.layout.desktop => *const GUID).map_err(problem(FAILED)))
                .collect()
        }
    }

    fn now(&self) -> Result<IUnknown, String> {
        let manager = &self.manager;
        // SAFETY: as above.
        unsafe {
            match self.layout.monitor {
                true => object!(manager, CURRENT, 0 => isize),
                false => object!(manager, CURRENT),
            }
        }
        .map_err(problem(FAILED))
    }

    fn at(&self, number: u32) -> Result<IUnknown, String> {
        self.list()?.into_iter().nth(number.saturating_sub(1) as usize).ok_or_else(|| format!("There is no desktop {number}"))
    }

    pub fn count(&self) -> Result<u32, String> {
        Ok(self.list()?.len() as u32)
    }

    pub fn current(&self) -> Result<u32, String> {
        let now = id(&self.now()?)?;
        for (place, desktop) in self.list()?.iter().enumerate() {
            if id(desktop)? == now {
                return Ok(place as u32 + 1);
            }
        }
        Err("Windows did not name the current desktop".into())
    }

    pub fn switch(&self, to: u32) -> Result<(), String> {
        let (manager, place, target) = (&self.manager, self.layout.switch, self.at(to)?);
        // SAFETY: as above.
        unsafe {
            match self.layout.monitor {
                true => call!(manager, place, 0 => isize, target.as_raw() => *mut c_void),
                false => call!(manager, place, target.as_raw() => *mut c_void),
            }
        }
        .ok()
        .map_err(problem(FAILED))?;
        // The keyboard would otherwise stay with a window of the old desktop, and Windows could
        // go back to it.
        std::thread::sleep(Duration::from_millis(80));
        focus_top();
        Ok(())
    }

    pub fn create(&self) -> Result<(), String> {
        let (manager, place) = (&self.manager, self.layout.create);
        // SAFETY: as above.
        unsafe {
            match self.layout.monitor {
                true => object!(manager, place, 0 => isize),
                false => object!(manager, place),
            }
        }
        .map(drop)
        .map_err(problem(FAILED))
    }

    pub fn remove_current(&self) -> Result<(), String> {
        let current = self.current()?;
        let (gone, instead) = (self.at(current)?, self.at(if current > 1 { current - 1 } else { 2 })?);
        let (manager, place) = (&self.manager, self.layout.remove);
        // SAFETY: as above.
        unsafe { call!(manager, place, gone.as_raw() => *mut c_void, instead.as_raw() => *mut c_void) }
            .ok()
            .map_err(problem(FAILED))
    }

    pub fn active_window(&self) -> Result<Window, String> {
        const NONE: &str = "No window is active. Click a window first.";
        // SAFETY: only reads; the view collection has GetViewForHwnd at 6.
        unsafe {
            let handle = GetForegroundWindow();
            let mut class = [0u16; 64];
            let length = GetClassNameW(handle, &mut class).max(0) as usize;
            let class = narrow(&class[..length]);
            if handle.is_invalid() || matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
                return Err(NONE.into());
            }
            let views = service(&self.services, &VIEWS, &VIEWS).map_err(problem(FAILED))?;
            let view = object!(views, 6, handle => HWND).map_err(|_| NONE)?;
            Ok(Window { handle, view })
        }
    }

    pub fn move_window(&self, window: &Window, to: u32) -> Result<(), String> {
        let (manager, target) = (&self.manager, self.at(to)?);
        // SAFETY: as above.
        unsafe { call!(manager, MOVE, window.view.as_raw() => *mut c_void, target.as_raw() => *mut c_void) }
            .ok()
            .map_err(problem("The window could not be moved"))
    }

    pub fn focus(&self, window: &Window) {
        // SAFETY: a window that has been closed is ignored.
        unsafe { SwitchToThisWindow(window.handle, true) };
    }

    /// The pin list, and the app id when the question is about the whole app.
    fn pins(&self, window: &Window, app: bool) -> Result<(IUnknown, PWSTR), String> {
        let pins = service(&self.services, &PINS, &PINS_INTERFACE).map_err(problem(FAILED))?;
        let mut name = PWSTR::null();
        if app {
            // SAFETY: the view has GetAppUserModelId at 17; `take` or `Id` frees the text.
            unsafe { call!(window.view, 17, &mut name => *mut PWSTR) }
                .ok()
                .map_err(problem("The app of this window is not known"))?;
        }
        Ok((pins, name))
    }

    pub fn pinned(&self, window: &Window, app: bool) -> Result<bool, String> {
        let (pins, name) = self.pins(window, app)?;
        let mut answer = BOOL(0);
        // SAFETY: the pin list has IsAppIdPinned at 3 and IsViewPinned at 6.
        let code = unsafe {
            match app {
                true => call!(pins, 3, name => PWSTR, &mut answer => *mut BOOL),
                false => call!(pins, 6, window.view.as_raw() => *mut c_void, &mut answer => *mut BOOL),
            }
        };
        take(name);
        code.ok().map_err(problem(FAILED))?;
        Ok(answer.as_bool())
    }

    pub fn set_pinned(&self, window: &Window, app: bool, on: bool) -> Result<(), String> {
        let (pins, name) = self.pins(window, app)?;
        // SAFETY: PinAppID 4, UnpinAppID 5, PinView 7, UnpinView 8.
        let code = unsafe {
            match app {
                true => call!(pins, if on { 4 } else { 5 }, name => PWSTR),
                false => call!(pins, if on { 7 } else { 8 }, window.view.as_raw() => *mut c_void),
            }
        };
        take(name);
        code.ok().map_err(problem(FAILED))
    }
}

fn service(services: &IServiceProvider, name: &GUID, interface: &GUID) -> windows::core::Result<IUnknown> {
    let mut out = null_mut();
    // SAFETY: a plain call through the published table; the result is owned by `IUnknown`.
    unsafe {
        (Interface::vtable(services).QueryService)(services.as_raw(), name, interface, &mut out).ok()?;
        if out.is_null() {
            return Err(windows::core::Error::empty());
        }
        Ok(IUnknown::from_raw(out))
    }
}

fn id(desktop: &IUnknown) -> Result<GUID, String> {
    let mut id = GUID::zeroed();
    // SAFETY: a desktop has GetId at 4.
    unsafe { call!(desktop, 4, &mut id => *mut GUID) }.ok().map_err(problem(FAILED))?;
    Ok(id)
}

unsafe extern "system" fn first_usable(window: HWND, found: LPARAM) -> BOOL {
    let mut hidden = 0u32;
    // SAFETY: windows of other desktops are "cloaked"; the size matches the variable.
    let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut hidden).cast(), size_of::<u32>() as u32);
    let tool = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
    let usable = IsWindowVisible(window).as_bool()
        && !IsIconic(window).as_bool()
        && hidden == 0
        && !tool
        && GetWindow(window, GW_OWNER).unwrap_or_default().is_invalid()
        && GetWindowTextLengthW(window) > 0;
    let mut class = [0u16; 32];
    let length = GetClassNameW(window, &mut class).max(0) as usize;
    if usable && narrow(&class[..length]) != "Progman" {
        // SAFETY: `focus_top` passes a pointer to its own variable, which outlives the call.
        *(found.0 as *mut HWND) = window;
        return false.into();
    }
    true.into()
}

/// Gives the keyboard to the uppermost window of the current desktop, or to the taskbar.
fn focus_top() {
    let mut top = HWND::default();
    // SAFETY: see `first_usable`.
    unsafe {
        let _ = EnumWindows(Some(first_usable), LPARAM(&raw mut top as isize));
        if !top.is_invalid() {
            SwitchToThisWindow(top, true);
        } else if let Ok(taskbar) = FindWindowW(w!("Shell_TrayWnd"), None) {
            let _ = SetForegroundWindow(taskbar);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_windows_version_has_its_layout() {
        let place = |build, revision| {
            let layout = Layout::of(build, revision);
            (layout.monitor, layout.list, layout.switch, layout.create, layout.remove)
        };
        assert_eq!(place(19041, 6456), (false, 7, 9, 10, 11));
        assert_eq!(place(20348, 1), (true, 7, 9, 10, 11));
        assert_eq!(place(22000, 1), (true, 7, 9, 10, 12));
        assert_eq!(place(22621, 2214), (true, 8, 10, 11, 13));
        assert_eq!(place(22621, 2215), (false, 7, 9, 10, 12));
        assert_eq!(Layout::of(22631, 3084).manager, Layout::of(22621, 2215).manager);
        assert_ne!(Layout::of(22631, 3085).manager, Layout::of(22621, 2215).manager);
        assert_eq!(place(26100, 1), (false, 7, 9, 11, 13));
    }

    #[test]
    fn the_version_of_this_computer_is_read() {
        assert!(Layout::version().unwrap().0 >= 10_000);
    }
}
