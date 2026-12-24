//! The Windows part: a low-level keyboard hook that lives on one thread.
//!
//! Ctrl+Alt+Del is handled by Windows before any hook and on another desktop, so it always works.
use super::guard::{Ending, Lock, Ready};
use std::{
    cell::RefCell,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WAIT_FAILED, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{GetCurrentProcess, TerminateProcess},
    },
    UI::WindowsAndMessaging::{
        CallNextHookEx, MsgWaitForMultipleObjectsEx, PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
        KBDLLHOOKSTRUCT, MSG, PM_REMOVE, QS_ALLINPUT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
    },
};

thread_local! {
    /// Windows calls the hook on the thread that installed it.
    static LOCK: RefCell<Option<Arc<Lock>>> = const { RefCell::new(None) };
}

struct Hook(HHOOK);

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetWindowsHookExW on this thread.
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

unsafe extern "system" fn on_key(code: i32, event: WPARAM, data: LPARAM) -> LRESULT {
    // A panic must not cross into Windows; it frees the keyboard instead.
    let swallow = code >= 0
        && catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: for a non-negative code, Windows passes a valid KBDLLHOOKSTRUCT.
            let key = unsafe { (*(data as *const KBDLLHOOKSTRUCT)).vkCode };
            let down = event == WM_KEYDOWN as usize || event == WM_SYSKEYDOWN as usize;
            LOCK.with_borrow(|lock| lock.as_ref().is_some_and(|lock| lock.swallow(key, down)))
        }))
        .unwrap_or_else(|_| {
            let _ = LOCK.try_with(|lock| {
                if let Ok(lock) = lock.try_borrow() {
                    lock.iter().for_each(|lock| lock.end(Ending::Failure));
                }
            });
            false
        });
    if swallow {
        1
    } else {
        // SAFETY: forwards exactly what was received.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, event, data) }
    }
}

pub fn hold(lock: &Arc<Lock>, ready: &Ready) {
    LOCK.set(Some(lock.clone()));
    // SAFETY: the callback is a function of this executable and lives as long as the process.
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), GetModuleHandleW(std::ptr::null()), 0) };
    if hook.is_null() {
        let _ = ready.send(Err("Windows did not allow the keyboard to be locked".into()));
        return;
    }
    let _hook = Hook(hook);
    if ready.send(Ok(())).is_err() {
        return;
    }
    while !lock.over() {
        // Keys arrive while this thread waits for messages; the timeout bounds the reaction time.
        // SAFETY: `message` is valid for the calls and there are no handles to wait for.
        unsafe {
            if MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 50, QS_ALLINPUT, 0) == WAIT_FAILED {
                lock.end(Ending::Failure);
            }
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {}
        }
    }
}

/// Ends this process at once. Windows then removes its hook.
pub fn last_resort() {
    // SAFETY: terminating the current process has no preconditions.
    unsafe { TerminateProcess(GetCurrentProcess(), 1) };
}

/// No test installs the hook: that would block the keyboard of the computer it runs on.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean_keyboard::guard::Limits;
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYUP;

    /// What Windows would do with a key event, which goes only to the callback here.
    fn blocked(key: u32, message: u32) -> bool {
        // SAFETY: the structure is plain data and lives through the call.
        unsafe {
            let mut data: KBDLLHOOKSTRUCT = std::mem::zeroed();
            data.vkCode = key;
            on_key(0, message as usize, (&raw const data) as LPARAM) == 1
        }
    }

    #[test]
    fn the_callback_blocks_keys_only_during_a_lock() {
        assert!(!blocked(0x41, WM_KEYDOWN), "no lock");
        let lock = Arc::new(Lock::new(Limits::lasting(None)));
        LOCK.set(Some(lock.clone()));
        assert!(blocked(0x41, WM_KEYDOWN) && blocked(0x41, WM_KEYUP) && blocked(0x12, WM_SYSKEYDOWN));
        // SAFETY: Windows asks with a negative code when the event must be passed on unread.
        assert_eq!(unsafe { on_key(-1, 0, 0) }, 0);
        // The borrow makes the callback panic. The key passes and nothing crosses into Windows.
        LOCK.with_borrow_mut(|_| assert!(!blocked(0x42, WM_KEYDOWN)));
        assert!(blocked(0xA2, WM_KEYDOWN) && blocked(0x55, WM_KEYDOWN) && blocked(0x55, WM_KEYUP));
        assert_eq!(lock.ending(), Some(Ending::Shortcut));
        assert!(!blocked(0x41, WM_KEYDOWN), "the lock is over");
        LOCK.set(None);
    }

    /// Run by the next test in a process of its own.
    #[test]
    #[ignore = "ends the process"]
    fn ends_this_process() {
        last_resort();
    }

    #[test]
    fn the_last_resort_ends_the_process() {
        let status = std::process::Command::new(std::env::current_exe().expect("tests"))
            .args(["--ignored", "--exact", "clean_keyboard::hook::tests::ends_this_process"])
            .stdout(std::process::Stdio::null())
            .status()
            .expect("started");
        // The test runner itself ends with 0 or 101.
        assert_eq!(status.code(), Some(1));
    }
}
