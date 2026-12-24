//! The real Recycle Bin.
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows::{
    core::PCWSTR,
    Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE,
        SHFILEOPSTRUCTW,
    },
};

pub fn trash(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("Only a file with a full path can be deleted".into());
    }
    // The list of files ends with a second zero.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    let mut order = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    // SAFETY: the list of files outlives the call and is closed by two zeros.
    match unsafe { SHFileOperationW(&mut order) } {
        0 if !order.fAnyOperationsAborted.as_bool() => Ok(()),
        0 => Err("The file was not deleted".into()),
        code => Err(format!("Windows could not delete the file (error {code}). Another program may be using it.")),
    }
}
