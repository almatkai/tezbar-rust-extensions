//! macOS framework bindings used by the Apple Silicon workers.

use crate::{
    desktop::App,
    display::{Change, Display, Mode},
    keyboard::Layout,
};
use std::{
    ffi::{c_char, c_void, CStr},
    ptr,
};

type Ref = *const c_void;
type Obj = *mut c_void;
const UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: Ref);
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFStringGetLength(value: Ref) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(value: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFUUIDCreateString(allocator: Ref, uuid: Ref) -> Ref;
    fn CFBooleanGetValue(value: Ref) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Ref;
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayCopyDisplayMode(display: u32) -> Ref;
    fn CGDisplayCopyAllDisplayModes(display: u32, options: Ref) -> Ref;
    fn CGDisplayModeGetIODisplayModeID(mode: Ref) -> i32;
    fn CGDisplayModeGetWidth(mode: Ref) -> usize;
    fn CGDisplayModeGetHeight(mode: Ref) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: Ref) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: Ref) -> usize;
    fn CGDisplayModeGetRefreshRate(mode: Ref) -> f64;
    fn CGDisplayModeGetIOFlags(mode: Ref) -> u32;
    fn CGDisplayModeIsUsableForDesktopGUI(mode: Ref) -> bool;
    fn CGBeginDisplayConfiguration(config: *mut Obj) -> i32;
    fn CGConfigureDisplayWithDisplayMode(config: Obj, display: u32, mode: Ref, options: Ref)
        -> i32;
    fn CGCompleteDisplayConfiguration(config: Obj, scope: u32) -> i32;
    fn CGCancelDisplayConfiguration(config: Obj) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn TISCreateInputSourceList(properties: Ref, include_all_installed: u8) -> Ref;
    fn TISCopyCurrentKeyboardInputSource() -> Ref;
    fn TISGetInputSourceProperty(source: Ref, key: Ref) -> Ref;
    fn TISSelectInputSource(source: Ref) -> i32;
    static kTISPropertyInputSourceID: Ref;
    static kTISPropertyLocalizedName: Ref;
    static kTISPropertyInputSourceIsSelectCapable: Ref;
    static kTISPropertyInputSourceIsEnabled: Ref;
    static kTISPropertyInputSourceCategory: Ref;
    static kTISCategoryKeyboardInputSource: Ref;
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Obj;
    fn sel_registerName(name: *const c_char) -> Obj;
    fn objc_autoreleasePoolPush() -> Obj;
    fn objc_autoreleasePoolPop(pool: Obj);
    fn objc_msgSend();
}

extern "C" {
    fn getppid() -> i32;
}

// Core Foundation functions containing Create or Copy return owned references.
struct Owned(Ref);
impl Owned {
    fn new(value: Ref, failure: &str) -> Result<Self, String> {
        if value.is_null() {
            Err(failure.into())
        } else {
            Ok(Self(value))
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

fn string(value: Ref) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // Callers supply a CFString or a toll-free bridged NSString.
    unsafe {
        let size =
            CFStringGetMaximumSizeForEncoding(CFStringGetLength(value), UTF8).checked_add(1)?;
        if !(1..=65_536).contains(&size) {
            return None;
        }
        let mut buffer = vec![0; size as usize];
        if CFStringGetCString(value, buffer.as_mut_ptr(), size, UTF8) == 0 {
            return None;
        }
        CStr::from_ptr(buffer.as_ptr())
            .to_str()
            .ok()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
}

fn entries(array: &Owned) -> impl Iterator<Item = Ref> + '_ {
    // The owned array outlives all borrowed elements.
    (0..unsafe { CFArrayGetCount(array.0) }).map(|i| unsafe { CFArrayGetValueAtIndex(array.0, i) })
}

fn status(value: i32, operation: &str) -> Result<(), String> {
    if value == 0 {
        Ok(())
    } else {
        Err(format!("{operation} failed (macOS status {value})"))
    }
}

fn mode(value: Ref) -> Mode {
    // IOGraphicsTypes.h kDisplayModeValidFlag and kDisplayModeSafeFlag.
    const VALID_AND_SAFE: u32 = 0x0000_0003;
    unsafe {
        Mode {
            id: CGDisplayModeGetIODisplayModeID(value),
            width: CGDisplayModeGetWidth(value),
            height: CGDisplayModeGetHeight(value),
            pixels_wide: CGDisplayModeGetPixelWidth(value),
            pixels_high: CGDisplayModeGetPixelHeight(value),
            hz: CGDisplayModeGetRefreshRate(value),
            safe: CGDisplayModeGetIOFlags(value) & VALID_AND_SAFE == VALID_AND_SAFE,
            suitable: CGDisplayModeIsUsableForDesktopGUI(value),
        }
    }
}

fn display(id: u32) -> Result<(Display, Owned), String> {
    unsafe {
        let uuid = Owned::new(
            CGDisplayCreateUUIDFromDisplayID(id),
            "Display identity is unavailable",
        )?;
        let uuid_text = Owned::new(
            CFUUIDCreateString(ptr::null(), uuid.0),
            "Display identity is unavailable",
        )?;
        let uuid = string(uuid_text.0).ok_or("Display identity is unavailable")?;
        let current = Owned::new(
            CGDisplayCopyDisplayMode(id),
            "Current display mode is unavailable",
        )?;
        let modes = Owned::new(
            CGDisplayCopyAllDisplayModes(id, ptr::null()),
            "Display modes are unavailable",
        )?;
        let valid_modes = entries(&modes)
            .map(mode)
            .filter(|m| {
                m.width > 0
                    && m.height > 0
                    && m.pixels_wide > 0
                    && m.pixels_high > 0
                    && m.hz.is_finite()
            })
            .collect();
        Ok((
            Display {
                id,
                uuid,
                built_in: CGDisplayIsBuiltin(id) != 0,
                current: mode(current.0),
                modes: valid_modes,
            },
            modes,
        ))
    }
}

fn active_displays() -> Result<Vec<u32>, String> {
    let mut ids = [0; 64];
    let mut count = 0;
    unsafe {
        status(
            CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count),
            "Enumerating active displays",
        )?;
    }
    Ok(ids[..count as usize].to_vec())
}

pub fn displays() -> Result<Vec<Display>, String> {
    active_displays()?
        .into_iter()
        .map(|id| display(id).map(|(display, _)| display))
        .collect()
}

pub fn set_display(change: &Change) -> Result<(), String> {
    if !active_displays()?.contains(&change.id) {
        return Err("Display disconnected".into());
    }
    let (current, modes) = display(change.id)?;
    crate::display::validate(std::slice::from_ref(&current), change)?;
    let selected = entries(&modes)
        .find(|value| mode(*value) == change.target)
        .ok_or("Display mode disappeared")?;
    unsafe {
        let mut config = ptr::null_mut();
        status(
            CGBeginDisplayConfiguration(&mut config),
            "Beginning display change",
        )?;
        if let Err(error) = status(
            CGConfigureDisplayWithDisplayMode(config, change.id, selected, ptr::null()),
            "Configuring display",
        ) {
            CGCancelDisplayConfiguration(config);
            return Err(error);
        }
        const FOR_SESSION: u32 = 1;
        status(
            CGCompleteDisplayConfiguration(config, FOR_SESSION),
            "Applying display mode",
        )?;
    }
    let (after, _) = display(change.id)?;
    if after.uuid != change.uuid || after.current != change.target {
        return Err("macOS did not report the requested mode after applying it".into());
    }
    Ok(())
}

fn source_id(source: Ref) -> Option<String> {
    if source.is_null() {
        return None;
    }
    unsafe { string(TISGetInputSourceProperty(source, kTISPropertyInputSourceID)) }
}

fn keyboard_sources() -> Result<(Owned, Vec<(Layout, Ref)>), String> {
    unsafe {
        let all = Owned::new(
            TISCreateInputSourceList(ptr::null(), 0),
            "Keyboard input sources are unavailable",
        )?;
        let active = Owned::new(
            TISCopyCurrentKeyboardInputSource(),
            "Current keyboard input source is unavailable",
        )?;
        let active_id =
            source_id(active.0).ok_or("Current keyboard input source has no identifier")?;
        let category = string(kTISCategoryKeyboardInputSource)
            .ok_or("Keyboard source category unavailable")?;
        let mut sources = Vec::new();
        for source in entries(&all) {
            let capable = TISGetInputSourceProperty(source, kTISPropertyInputSourceIsSelectCapable);
            let enabled = TISGetInputSourceProperty(source, kTISPropertyInputSourceIsEnabled);
            if capable.is_null()
                || CFBooleanGetValue(capable) == 0
                || enabled.is_null()
                || CFBooleanGetValue(enabled) == 0
                || string(TISGetInputSourceProperty(
                    source,
                    kTISPropertyInputSourceCategory,
                ))
                .as_deref()
                    != Some(&category)
            {
                continue;
            }
            if let (Some(id), Some(name)) = (
                source_id(source),
                string(TISGetInputSourceProperty(source, kTISPropertyLocalizedName)),
            ) {
                let active = id == active_id;
                sources.push((Layout { id, name, active }, source));
            }
        }
        Ok((all, sources))
    }
}

pub fn layouts() -> Result<Vec<Layout>, String> {
    let (_owner, sources) = keyboard_sources()?;
    Ok(sources.into_iter().map(|(layout, _)| layout).collect())
}

pub fn select_layout(target: &Layout, previous: Option<&str>) -> Result<(), String> {
    let (_owner, sources) = keyboard_sources()?;
    let current: Vec<_> = sources.iter().map(|(layout, _)| layout.clone()).collect();
    crate::keyboard::validate(&current, target, previous)?;
    let (_, source) = sources
        .iter()
        .find(|(layout, _)| layout == target)
        .ok_or("Layout disappeared")?;
    unsafe {
        status(
            TISSelectInputSource(*source),
            "Selecting keyboard input source",
        )
    }
}

struct Pool(Obj);
impl Pool {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

// Each selector is paired with its Objective-C ABI signature at the call site.
macro_rules! send {
    ($target:expr, $method:literal => $ret:ty) => {{
        let call: unsafe extern "C" fn(Obj, Obj) -> $ret =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        call(
            $target,
            sel_registerName(concat!($method, "\0").as_ptr().cast()),
        )
    }};
    ($target:expr, $method:literal, $arg:expr, $arg_type:ty => $ret:ty) => {{
        let call: unsafe extern "C" fn(Obj, Obj, $arg_type) -> $ret =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        call(
            $target,
            sel_registerName(concat!($method, "\0").as_ptr().cast()),
            $arg,
        )
    }};
}

unsafe fn application_list() -> Result<Obj, String> {
    let class = objc_getClass(c"NSWorkspace".as_ptr());
    let workspace = send!(class, "sharedWorkspace" => Obj);
    let applications = send!(workspace, "runningApplications" => Obj);
    if applications.is_null() {
        Err("The macOS running app list is unavailable".into())
    } else {
        Ok(applications)
    }
}

unsafe fn app_info(app: Obj) -> Option<App> {
    if app.is_null()
        || send!(app, "activationPolicy" => isize) != 0
        || send!(app, "isTerminated" => bool)
    {
        return None;
    }
    let bundle_id = string(send!(app, "bundleIdentifier" => Obj).cast())?;
    let url = send!(app, "bundleURL" => Obj);
    let path = string(send!(url, "path" => Obj).cast())?;
    let name =
        string(send!(app, "localizedName" => Obj).cast()).unwrap_or_else(|| bundle_id.clone());
    let date = send!(app, "launchDate" => Obj);
    if date.is_null() {
        return None;
    }
    Some(App {
        pid: send!(app, "processIdentifier" => i32),
        bundle_id,
        path,
        name,
        launched: send!(date, "timeIntervalSinceReferenceDate" => f64),
        visible: !send!(app, "isHidden" => bool),
    })
}

pub fn parent_pid() -> i32 {
    unsafe { getppid() }
}

pub fn running_apps() -> Result<Vec<App>, String> {
    let _pool = Pool::new();
    unsafe {
        let applications = application_list()?;
        let count = send!(applications, "count" => usize);
        Ok((0..count)
            .filter_map(|i| app_info(send!(applications, "objectAtIndex:", i, usize => Obj)))
            .collect())
    }
}

pub fn hide_apps(targets: &[App]) -> Result<(usize, usize), String> {
    let _pool = Pool::new();
    let parent = parent_pid();
    let mut hidden = 0;
    unsafe {
        let applications = application_list()?;
        let count = send!(applications, "count" => usize);
        for i in 0..count {
            let app = send!(applications, "objectAtIndex:", i, usize => Obj);
            if app_info(app).is_some_and(|info| info.eligible(parent) && targets.contains(&info))
                && send!(app, "hide" => bool)
            {
                hidden += 1;
            }
        }
    }
    Ok((hidden, targets.len().saturating_sub(hidden)))
}
