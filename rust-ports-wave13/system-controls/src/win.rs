//! Small Win32 helpers shared by the real Windows back ends.
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE,
};

/// A kernel handle that closes itself.
pub struct Handle(HANDLE);

impl Handle {
    pub fn new(raw: HANDLE) -> Option<Self> {
        // Lazy on purpose: building Self from a bad handle would close it, and that would
        // replace the error code the caller is about to read.
        (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then(|| Self(raw))
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `new` accepts only a valid handle, and this is its single owner.
        unsafe { CloseHandle(self.0) };
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The text before the first NUL.
pub fn narrow(units: &[u16]) -> String {
    let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

pub fn last_error() -> u32 {
    // SAFETY: reads a thread-local value.
    unsafe { GetLastError() }
}

pub fn problem(what: &str, code: u32) -> String {
    match code {
        ERROR_ACCESS_DENIED => {
            format!("{what}: Windows denied access. Start Tezbar as administrator and try again.")
        }
        _ => format!("{what} (Windows error {code})"),
    }
}
