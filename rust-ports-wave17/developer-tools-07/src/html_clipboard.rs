//! Rich text on the clipboard. The app's clipboard API reads plain text only.

/// Tests name a file with the HTML; the real clipboard is never read in such a build.
#[cfg(feature = "fixture-network")]
pub async fn html() -> Result<Option<String>, String> {
    let path = std::env::var("TEZBAR_PORT_FIXTURE_CLIPBOARD_HTML").map_err(|_| "No test clipboard")?;
    Ok(std::fs::read_to_string(path).ok())
}

/// The part of the Windows clipboard format that was selected. Offsets in its head count bytes.
#[cfg(any(all(windows, not(feature = "fixture-network")), test))]
fn fragment(raw: &[u8]) -> Option<String> {
    let bytes = raw.split(|byte| *byte == 0).next().unwrap_or_default();
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1000)]).into_owned();
    let offset = |name: &str| head.lines().find_map(|line| line.strip_prefix(name)?.trim().parse::<usize>().ok());
    let part = |start: &str, end: &str| bytes.get(offset(start)?..offset(end)?).filter(|part| !part.is_empty());
    let part = part("StartFragment:", "EndFragment:").or_else(|| part("StartHTML:", "EndHTML:"));
    // Some programs write no usable offsets, or no head at all.
    let part = part.or_else(|| bytes.get(bytes.iter().position(|byte| *byte == b'<')?..))?;
    Some(String::from_utf8_lossy(part).into_owned())
}

#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn html() -> Result<Option<String>, String> {
    use std::time::Duration;
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    };

    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: only constructed after `OpenClipboard` succeeded on this thread.
            unsafe { CloseClipboard() };
        }
    }

    /// `None` while another program holds the clipboard.
    fn read() -> Option<Option<Vec<u8>>> {
        let name: Vec<u16> = "HTML Format\0".encode_utf16().collect();
        // SAFETY: `name` ends with a zero. The clipboard stays open while its memory is read, and
        // no more than the size of that memory is read.
        unsafe {
            let format = RegisterClipboardFormatW(name.as_ptr());
            if format == 0 || IsClipboardFormatAvailable(format) == 0 {
                return Some(None);
            }
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let _open = Open;
            let memory = GetClipboardData(format);
            if memory.is_null() {
                return Some(None);
            }
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() {
                return Some(None);
            }
            let bytes = std::slice::from_raw_parts(start, GlobalSize(memory)).to_vec();
            GlobalUnlock(memory);
            Some(Some(bytes))
        }
    }

    // Another program can hold the clipboard for a moment.
    for _ in 0..5 {
        if let Some(found) = read() {
            return Ok(found.as_deref().and_then(fragment));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("The clipboard is in use by another program".into())
}

#[cfg(all(not(windows), not(feature = "fixture-network")))]
pub async fn html() -> Result<Option<String>, String> {
    const SCRIPT: &str = "ObjC.import('AppKit');\
        const html = $.NSPasteboard.generalPasteboard.stringForType('public.html');\
        html.isNil() ? '' : ObjC.unwrap(html);";
    let mut command = tokio::process::Command::new("/usr/bin/osascript");
    command.args(["-l", "JavaScript", "-e", SCRIPT]).kill_on_drop(true).stdin(std::process::Stdio::null());
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), command.output())
        .await
        .map_err(|_| "Reading the clipboard took too long")?
        .map_err(|_| "The clipboard could not be read")?;
    if !output.status.success() {
        return Err("The clipboard could not be read".into());
    }
    let html = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(Some(html).filter(|html| !html.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use super::fragment;

    #[test]
    fn the_selected_part_is_found() {
        let body = "<html><body><!--StartFragment--><b>Ж</b><!--EndFragment--></body></html>";
        let head = |a: usize, b: usize| format!("Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{a:010}\r\nEndFragment:{b:010}\r\n", 0, 0);
        let length = head(0, 0).len();
        let start = length + body.find("<b>").unwrap();
        let end = length + body.find("<!--End").unwrap();
        let raw = format!("{}{body}\0garbage", head(start, end));
        assert_eq!(fragment(raw.as_bytes()).as_deref(), Some("<b>Ж</b>"));
    }

    #[test]
    fn wrong_offsets_do_no_harm() {
        for raw in ["StartFragment:9\nEndFragment:2\n<i>a</i>", "StartFragment:1\nEndFragment:99999\n<i>a</i>", "StartFragment:-1\nEndFragment:-1\n<i>a</i>", "<i>a</i>"] {
            assert_eq!(fragment(raw.as_bytes()).as_deref(), Some("<i>a</i>"), "{raw}");
        }
        assert_eq!([fragment(b""), fragment(b"text")], [None, None]);
    }
}
