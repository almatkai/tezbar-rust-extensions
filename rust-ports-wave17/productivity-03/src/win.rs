//! Small Win32 helpers.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use windows::{
    core::Error,
    Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE},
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

pub fn problem(what: &str) -> impl Fn(Error) -> String + '_ {
    move |error| {
        if error.code() == E_ACCESSDENIED {
            return format!("{what}: Windows denied access. That program may run as administrator.");
        }
        let reason = error.message();
        match reason.trim() {
            "" => format!("{what} (Windows error {:#010X})", error.code().0),
            reason => format!("{what}: {reason}"),
        }
    }
}