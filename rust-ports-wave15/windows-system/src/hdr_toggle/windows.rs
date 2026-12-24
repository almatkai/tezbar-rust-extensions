//! Real monitors, through the Windows display configuration functions.
use super::Monitor;
use crate::win::narrow;
use std::mem::size_of;
use windows::{
    core::Error,
    Win32::{
        Devices::Display::{
            DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
        },
        Foundation::{ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, LUID, WIN32_ERROR},
    },
};

/// Asks and answers of Windows 11 24H2, which tell HDR and wide colour apart.
const GET_COLOR_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
const SET_HDR: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(16);
/// The older pair, which has one switch for both.
const GET_COLOR: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(9);
const SET_COLOR: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(10);

#[repr(C)]
#[derive(Default)]
struct Color2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    encoding: u32,
    bits: u32,
    mode: u32,
}

#[repr(C)]
#[derive(Default)]
struct Color {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    encoding: u32,
    bits: u32,
}

#[repr(C)]
#[derive(Default)]
struct Switch {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    on: u32,
}

/// Which pair of calls this version of Windows answers for a monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Hdr,
    Color,
}

struct Target {
    adapter: LUID,
    id: u32,
}

fn header<T>(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, target: &Target) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size_of::<T>() as u32, adapterId: target.adapter, id: target.id }
}

/// (supported, on) from the 24H2 flags: bit 4 says HDR is possible, bit 5 that the user has it on.
fn newer(flags: u32) -> (bool, bool) {
    (flags & (1 << 4) != 0, flags & (1 << 5) != 0)
}

/// (supported, on) from the older flags. A display that Windows runs in wide colour by itself, or
/// where a policy turned the feature off, has no HDR switch.
fn older(flags: u32) -> (bool, bool) {
    (flags & 0b1101 == 1, flags & 0b10 != 0)
}

fn check(code: WIN32_ERROR) -> Result<(), String> {
    match code.0 {
        0 => Ok(()),
        _ if code == ERROR_ACCESS_DENIED => Err("Windows does not allow display changes in this session".into()),
        _ => Err(format!("Windows could not read the displays: {}", Error::from_hresult(code.to_hresult()).message())),
    }
}

fn paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>, String> {
    // A monitor may be connected between the two calls, so a too small buffer is tried again.
    for _ in 0..4 {
        let (mut paths, mut modes) = (0, 0);
        // SAFETY: both counters are valid; the arrays below have exactly the reported lengths.
        unsafe {
            check(GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes))?;
            let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
            let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            let code = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path_list.as_mut_ptr(),
                &mut modes,
                mode_list.as_mut_ptr(),
                None,
            );
            if code != ERROR_INSUFFICIENT_BUFFER {
                check(code)?;
                path_list.truncate(paths as usize);
                return Ok(path_list);
            }
        }
    }
    Err("The displays keep changing. Try again in a moment.".into())
}

fn name(target: &Target) -> Option<(String, String)> {
    let mut answer = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, target),
        ..Default::default()
    };
    // SAFETY: the header holds the size of the structure around it.
    let code = unsafe { DisplayConfigGetDeviceInfo(&mut answer.header) };
    (code == 0).then(|| (narrow(&answer.monitorDevicePath), narrow(&answer.monitorFriendlyDeviceName)))
}

/// How the monitor is switched and whether HDR is on, or `None` when it has no HDR.
fn color(target: &Target) -> Option<(Way, bool)> {
    let mut answer = Color2 { header: header::<Color2>(GET_COLOR_2, target), ..Default::default() };
    // SAFETY: as above; an older Windows refuses the unknown question without writing.
    if unsafe { DisplayConfigGetDeviceInfo(&mut answer.header) } == 0 {
        let (supported, on) = newer(answer.flags);
        return supported.then_some((Way::Hdr, on));
    }
    let mut answer = Color { header: header::<Color>(GET_COLOR, target), ..Default::default() };
    // SAFETY: as above.
    if unsafe { DisplayConfigGetDeviceInfo(&mut answer.header) } != 0 {
        return None;
    }
    let (supported, on) = older(answer.flags);
    supported.then_some((Way::Color, on))
}

fn targets() -> Result<Vec<(Monitor, Target, Way)>, String> {
    let mut found: Vec<(Monitor, Target, Way)> = vec![];
    for path in paths()? {
        let target = Target { adapter: path.targetInfo.adapterId, id: path.targetInfo.id };
        let Some((id, label)) = name(&target) else { continue };
        let Some((way, enabled)) = color(&target) else { continue };
        if id.is_empty() || found.iter().any(|(known, ..)| known.id == id) {
            continue;
        }
        let label = match label.trim() {
            "" => format!("Display {}", found.len() + 1),
            label => label.to_owned(),
        };
        found.push((Monitor { id, name: label, enabled }, target, way));
    }
    Ok(found)
}

pub fn monitors() -> Result<Vec<Monitor>, String> {
    Ok(targets()?.into_iter().map(|(monitor, ..)| monitor).collect())
}

pub fn set(id: &str, on: bool) -> Result<(), String> {
    let (_, target, way) =
        targets()?.into_iter().find(|(monitor, ..)| monitor.id == id).ok_or("That monitor is not connected")?;
    let kind = if way == Way::Hdr { SET_HDR } else { SET_COLOR };
    let request = Switch { header: header::<Switch>(kind, &target), on: u32::from(on) };
    // SAFETY: the header holds the size of the structure around it.
    match unsafe { DisplayConfigSetDeviceInfo(&request.header) } {
        0 => Ok(()),
        code => Err(format!("Windows refused to change HDR: {}", Error::from_hresult(WIN32_ERROR(code as u32).to_hresult()).message())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_read_for_both_generations() {
        assert_eq!(newer(0b11_0011), (true, true));
        assert_eq!(newer(0b01_0011), (true, false));
        assert_eq!(newer(0b1100_0011), (false, false), "wide colour without HDR");
        assert_eq!(older(0b0011), (true, true));
        assert_eq!(older(0b0001), (true, false));
        assert_eq!(older(0b0111), (false, true), "wide colour that Windows enforces");
        assert_eq!(older(0b1001), (false, false), "turned off by policy");
    }

    #[test]
    fn questions_have_the_sizes_windows_expects() {
        assert_eq!((size_of::<Color2>(), size_of::<Color>(), size_of::<Switch>()), (36, 32, 24));
    }
}
