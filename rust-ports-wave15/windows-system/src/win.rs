//! Small Win32 helpers shared by the real Windows back ends.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use windows::{
    core::{Error, HSTRING, PWSTR},
    Win32::{
        Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE},
        System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT, COINIT_MULTITHREADED},
    },
};

/// A kernel handle that closes itself.
pub struct Handle(HANDLE);

impl Handle {
    pub fn new(raw: HANDLE) -> Self {
        Self(raw)
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: every caller passes a handle it has just opened, and this is its single owner.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// COM on this thread, for as long as the value lives. Keep it in a variable declared before any
/// COM object, so that the objects are released first.
pub struct Com(bool);

impl Com {
    pub fn start() -> Self {
        Self::with(COINIT_MULTITHREADED)
    }

    pub fn with(model: COINIT) -> Self {
        // SAFETY: balanced by `drop` when it succeeded. A thread that already runs COM in another
        // mode answers with an error and can be used as it is.
        Self(unsafe { CoInitializeEx(None, model) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful start on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The text before the first NUL.
pub fn narrow(units: &[u16]) -> String {
    let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// Copies a string that Windows allocated, and frees it.
pub fn take(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: the callers pass NUL-terminated strings from CoTaskMemAlloc, once.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

pub fn wide(text: &str) -> HSTRING {
    HSTRING::from(text)
}

pub fn problem(what: &str) -> impl Fn(Error) -> String + '_ {
    move |error| {
        if error.code() == E_ACCESSDENIED {
            return format!("{what}: Windows denied access. Start Tezbar as administrator and try again.");
        }
        let reason = error.message();
        match reason.trim() {
            "" => format!("{what} (Windows error {:#010X})", error.code().0),
            reason => format!("{what}: {reason}"),
        }
    }
}
