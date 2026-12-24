use super::Request;
use std::ffi::{c_char, c_void, CStr};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::ptr;
use std::time::Duration;

type CfRef = *const c_void;
const UTF8: u32 = 0x08000100;
const SINT32: i64 = 3;
const SINT64: i64 = 4;
const DESKTOP: &CStr = c"_HIHideMenuBar";
const FULLSCREEN: &CStr = c"AppleMenuBarVisibleInFullscreen";
const CONTROL_CENTER: &CStr = c"com.apple.controlcenter";
const CONTROL_OPTION: &CStr = c"AutoHideMenuBarOption";

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFPreferencesAnyApplication: CfRef;
    static kCFPreferencesCurrentUser: CfRef;
    static kCFPreferencesAnyHost: CfRef;
    static kCFBooleanTrue: CfRef;
    static kCFBooleanFalse: CfRef;
    fn CFStringCreateWithCString(allocator: CfRef, c_str: *const c_char, encoding: u32) -> CfRef;
    fn CFRelease(value: CfRef);
    fn CFGetTypeID(value: CfRef) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: CfRef) -> u8;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberCreate(allocator: CfRef, kind: i64, input: *const c_void) -> CfRef;
    fn CFNumberGetValue(number: CfRef, kind: i64, output: *mut c_void) -> u8;
    fn CFPreferencesCopyValue(key: CfRef, app: CfRef, user: CfRef, host: CfRef) -> CfRef;
    fn CFPreferencesSetValue(key: CfRef, value: CfRef, app: CfRef, user: CfRef, host: CfRef);
    fn CFPreferencesSynchronize(app: CfRef, user: CfRef, host: CfRef) -> u8;
    fn CFPreferencesCopyAppValue(key: CfRef, app: CfRef) -> CfRef;
    fn CFPreferencesSetAppValue(key: CfRef, value: CfRef, app: CfRef);
    fn CFPreferencesAppSynchronize(app: CfRef) -> u8;
    fn CFNotificationCenterGetDistributedCenter() -> CfRef;
    fn CFNotificationCenterPostNotificationWithOptions(
        center: CfRef,
        name: CfRef,
        object: CfRef,
        info: CfRef,
        options: usize,
    );
}

struct OwnedCf(CfRef);

impl OwnedCf {
    fn string(text: &CStr) -> Self {
        Self(unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), UTF8) })
    }
}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

pub fn execute(request: Request) -> Result<usize, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(std::env::temp_dir().join("toggle-menu-bar-mutation.lock"))
        .map_err(|error| format!("Could not open the menu bar lock: {error}"))?;
    if !file
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Menu bar lock is not a regular file".into());
    }
    let lock = if matches!(request, Request::Read) {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    lock.map_err(|error| format!("Could not acquire the menu bar lock: {error}"))?;
    let current = read_current()?;
    if let Some(target) = request.target(current) {
        apply(target)
    } else {
        Ok(current)
    }
}

fn sync_global() -> Result<(), String> {
    // CoreFoundation exports these opaque constants and returns an 8-bit Boolean.
    if unsafe {
        CFPreferencesSynchronize(
            kCFPreferencesAnyApplication,
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost,
        )
    } == 0
    {
        return Err("Could not synchronize global menu bar preferences".into());
    }
    Ok(())
}

fn flag(key: &CStr) -> Result<Option<bool>, String> {
    let name = OwnedCf::string(key);
    // The Copy operation returns a retained reference, handled by OwnedCf.
    let value = OwnedCf(unsafe {
        CFPreferencesCopyValue(
            name.0,
            kCFPreferencesAnyApplication,
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost,
        )
    });
    if value.0.is_null() {
        return Ok(None);
    }
    unsafe {
        let kind = CFGetTypeID(value.0);
        if kind == CFBooleanGetTypeID() {
            return Ok(Some(CFBooleanGetValue(value.0) != 0));
        }
        let mut number = 0i64;
        if kind == CFNumberGetTypeID()
            && CFNumberGetValue(value.0, SINT64, (&mut number as *mut i64).cast()) != 0
            && matches!(number, 0 | 1)
        {
            return Ok(Some(number == 1));
        }
    }
    Err(format!(
        "Unexpected macOS setting for {}",
        key.to_string_lossy()
    ))
}

fn option(hide_desktop: bool, visible_fullscreen: bool) -> usize {
    (if hide_desktop { 0 } else { 2 }) + usize::from(visible_fullscreen)
}

fn read_current() -> Result<usize, String> {
    sync_global()?;
    let desktop = flag(DESKTOP)?;
    let fullscreen = flag(FULLSCREEN)?;
    if let (Some(desktop), Some(fullscreen)) = (desktop, fullscreen) {
        return Ok(option(desktop, fullscreen));
    }
    let key = OwnedCf::string(CONTROL_OPTION);
    let domain = OwnedCf::string(CONTROL_CENTER);
    let value = OwnedCf(unsafe { CFPreferencesCopyAppValue(key.0, domain.0) });
    let mut mode = -1i32;
    if unsafe {
        !value.0.is_null()
            && CFGetTypeID(value.0) == CFNumberGetTypeID()
            && CFNumberGetValue(value.0, SINT32, (&mut mode as *mut i32).cast()) != 0
    } && (0..=3).contains(&mode)
    {
        return Ok(mode as usize);
    }
    Ok(option(
        desktop.unwrap_or(false),
        fullscreen.unwrap_or(false),
    ))
}

fn apply(target: usize) -> Result<usize, String> {
    let sky = SkyLight::load()?;
    let result = pulse(target, &sky);
    if result.is_err() {
        // Keep a failed transition from leaving an intermediate option selected.
        let _ = write(target, true, &sky);
        notify();
    }
    result
}

fn pulse(target: usize, sky: &SkyLight) -> Result<usize, String> {
    let sequence = [2, 0, 1, 3];
    let start = sequence
        .iter()
        .position(|&mode| mode == target)
        .ok_or("Invalid menu bar option")?;
    // Flip one real preference per notification so existing full-screen spaces refresh.
    for step in 0..=sequence.len() {
        let mode = sequence[(start + step) % sequence.len()];
        write(mode, step == 0 || step == sequence.len(), sky)?;
        if step > 0 {
            notify();
        }
        if step > 0 && step < sequence.len() {
            delay(60);
        }
    }
    delay(120);
    notify();
    delay(200);
    notify();
    write(target, true, sky)?;
    delay(100);
    notify();
    sync_global()?;
    match (flag(DESKTOP)?, flag(FULLSCREEN)?) {
        (Some(desktop), Some(fullscreen)) if option(desktop, fullscreen) == target => Ok(target),
        _ => Err("macOS did not retain the requested menu bar mode".into()),
    }
}

fn delay(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn write(mode: usize, control_center: bool, sky: &SkyLight) -> Result<(), String> {
    let desktop = mode <= 1;
    let fullscreen = mode % 2 == 1;
    unsafe {
        for (key, flag) in [(DESKTOP, desktop), (FULLSCREEN, fullscreen)] {
            let name = OwnedCf::string(key);
            let boolean = if flag {
                kCFBooleanTrue
            } else {
                kCFBooleanFalse
            };
            CFPreferencesSetValue(
                name.0,
                boolean,
                kCFPreferencesAnyApplication,
                kCFPreferencesCurrentUser,
                kCFPreferencesAnyHost,
            );
        }
        sync_global()?;
        if control_center {
            let key = OwnedCf::string(CONTROL_OPTION);
            let domain = OwnedCf::string(CONTROL_CENTER);
            let mode = mode as i32;
            let number = OwnedCf(CFNumberCreate(
                ptr::null(),
                SINT32,
                (&mode as *const i32).cast(),
            ));
            CFPreferencesSetAppValue(key.0, number.0, domain.0);
            if CFPreferencesAppSynchronize(domain.0) == 0 {
                return Err("Could not synchronize the Control Center preference".into());
            }
        }
        let result = (sky.autohide)((sky.connection)(), desktop);
        if result != 0 {
            return Err(format!(
                "WindowServer rejected the menu bar mode ({result})"
            ));
        }
    }
    Ok(())
}

fn notify() {
    unsafe {
        let center = CFNotificationCenterGetDistributedCenter();
        if center.is_null() {
            return;
        }
        for name in [
            c"AppleInterfaceFullScreenMenuBarVisibilityChangedNotification",
            c"AppleInterfaceMenuBarHidingChangedNotification",
        ] {
            let name = OwnedCf::string(name);
            // kCFNotificationDeliverImmediately is 1.
            CFNotificationCenterPostNotificationWithOptions(
                center,
                name.0,
                ptr::null(),
                ptr::null(),
                1,
            );
        }
    }
}

struct SkyLight {
    handle: *mut c_void,
    connection: unsafe extern "C" fn() -> u32,
    autohide: unsafe extern "C" fn(u32, bool) -> i32,
}

impl SkyLight {
    fn load() -> Result<Self, String> {
        // The pinned implementation uses these WindowServer symbols. Missing symbols
        // are detected before any settings are written.
        unsafe {
            let path = c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
            let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                return Err("Could not load macOS SkyLight".into());
            }
            let connection = libc::dlsym(handle, c"CGSMainConnectionID".as_ptr());
            let autohide = libc::dlsym(handle, c"CGSSetMenuBarAutohideEnabled".as_ptr());
            if connection.is_null() || autohide.is_null() {
                libc::dlclose(handle);
                return Err("Could not resolve the SkyLight menu bar functions".into());
            }
            Ok(Self {
                handle,
                connection: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> u32>(
                    connection,
                ),
                autohide: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32, bool) -> i32>(
                    autohide,
                ),
            })
        }
    }
}

impl Drop for SkyLight {
    fn drop(&mut self) {
        unsafe { libc::dlclose(self.handle) };
    }
}
