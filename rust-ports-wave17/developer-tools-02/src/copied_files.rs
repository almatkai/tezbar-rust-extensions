//! The files that were copied in Explorer or Finder. The app's clipboard API only says that
//! there are some, not which.
use std::path::PathBuf;

/// Tests name the files; the real clipboard is never read in such a build.
#[cfg(feature = "fixture-network")]
pub async fn files() -> Result<Vec<PathBuf>, String> {
    let list = std::env::var("TEZBAR_PORT_FIXTURE_CLIPBOARD_FILES").map_err(|_| "No test clipboard")?;
    Ok(list.lines().map(PathBuf::from).collect())
}

#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn files() -> Result<Vec<PathBuf>, String> {
    use std::{os::windows::ffi::OsStringExt, time::Duration};
    use windows_sys::Win32::{
        System::DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard},
        UI::Shell::DragQueryFileW,
    };
    const CF_HDROP: u32 = 15;

    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: only constructed after `OpenClipboard` succeeded on this thread.
            unsafe { CloseClipboard() };
        }
    }

    fn read() -> Option<Vec<PathBuf>> {
        // SAFETY: the clipboard is open for the whole time its handle is used, and each buffer
        // is as long as the length passed with it.
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP) == 0 {
                return Some(vec![]);
            }
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let _open = Open;
            let drop = GetClipboardData(CF_HDROP);
            if drop.is_null() {
                return Some(vec![]);
            }
            let count = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0).min(1000);
            let path = |index| {
                let length = DragQueryFileW(drop, index, std::ptr::null_mut(), 0);
                let mut buffer = vec![0u16; length as usize + 1];
                let written = DragQueryFileW(drop, index, buffer.as_mut_ptr(), length + 1) as usize;
                buffer.truncate(written);
                PathBuf::from(std::ffi::OsString::from_wide(&buffer))
            };
            Some((0..count).map(path).collect())
        }
    }

    // Another program can hold the clipboard for a moment.
    for _ in 0..5 {
        if let Some(files) = read() {
            return Ok(files);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("The clipboard is in use by another program".into())
}

#[cfg(all(not(windows), not(feature = "fixture-network")))]
pub async fn files() -> Result<Vec<PathBuf>, String> {
    const SCRIPT: &str = "ObjC.import('AppKit');\
        const items = $.NSPasteboard.generalPasteboard.pasteboardItems;\
        const paths = [];\
        for (let i = 0; i < items.count; i++) {\
            const raw = items.objectAtIndex(i).stringForType('public.file-url');\
            if (!raw.isNil()) paths.push(ObjC.unwrap($.NSURL.URLWithString(raw).path));\
        }\
        paths.join('\\n');";
    let mut command = tokio::process::Command::new("/usr/bin/osascript");
    command.args(["-l", "JavaScript", "-e", SCRIPT]).kill_on_drop(true).stdin(std::process::Stdio::null());
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), command.output())
        .await
        .map_err(|_| "Reading the clipboard took too long")?
        .map_err(|_| "The clipboard could not be read")?;
    if !output.status.success() {
        return Err("The clipboard could not be read".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().filter(|l| l.starts_with('/')).map(PathBuf::from).collect())
}
