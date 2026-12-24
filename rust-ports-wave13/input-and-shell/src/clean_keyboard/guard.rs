//! The rules of a keyboard lock, kept apart from the Windows hook so that they can be tested.
//!
//! A lock ends at the first of: its time limit, a request, the shortcut, or silence from the
//! screen that carries the Unlock button. Four parts enforce this independently:
//! the hook lets every key through once the lock is over; the hook's thread then removes it;
//! a watchdog thread ends the whole process if that did not happen; and Windows removes the
//! hook of a process that ended or that stopped answering.
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::SeqCst},
        mpsc, Arc, Mutex, PoisonError,
    },
    time::{Duration, Instant},
};

/// No lock lasts longer, whatever was chosen.
pub const HARD_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);
/// The screen reports in every second. Without it nobody can press Unlock with the mouse.
pub const SCREEN_SILENCE: Duration = Duration::from_secs(15);
/// How long the hook's thread may take to let go before the watchdog acts.
const PATIENCE: Duration = Duration::from_secs(2);

const LEFT_CONTROL: u32 = 0xA2;
const RIGHT_CONTROL: u32 = 0xA3;
const KEY_U: u32 = 0x55;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
pub enum Ending {
    Requested = 1,
    Shortcut,
    TimeUp,
    ScreenGone,
    Failure,
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    pub silence: Duration,
    pub patience: Duration,
}

impl Limits {
    /// `None` means "until unlocked".
    pub fn lasting(seconds: Option<u64>) -> Self {
        let time = seconds.map_or(HARD_LIMIT, |s| Duration::from_secs(s).min(HARD_LIMIT));
        Self { time, silence: SCREEN_SILENCE, patience: PATIENCE }
    }
}

pub struct Lock {
    started: Instant,
    limits: Limits,
    /// Milliseconds after `started` when the screen last reported in.
    seen: AtomicU64,
    ending: AtomicU8,
    /// The keyboard is free again: the hook is gone.
    free: AtomicBool,
    control: AtomicBool,
    shortcut: AtomicBool,
    /// One bit per key whose press was swallowed, so that its release is swallowed too.
    /// The release of a key that was already down passes, or that key would stay stuck.
    swallowed: [AtomicU64; 4],
}

impl Lock {
    pub fn new(limits: Limits) -> Self {
        Self {
            started: Instant::now(),
            limits,
            seen: AtomicU64::new(0),
            ending: AtomicU8::new(0),
            free: AtomicBool::new(false),
            control: AtomicBool::new(false),
            shortcut: AtomicBool::new(false),
            swallowed: Default::default(),
        }
    }

    pub fn end(&self, why: Ending) {
        let _ = self.ending.compare_exchange(0, why as u8, SeqCst, SeqCst);
    }

    /// Whether the keyboard must be free now. Every part asks this, not only the thread.
    pub fn over(&self) -> bool {
        if self.ending.load(SeqCst) == 0 {
            let age = self.started.elapsed();
            if age >= self.limits.time {
                self.end(Ending::TimeUp);
            } else if age.saturating_sub(Duration::from_millis(self.seen.load(SeqCst))) >= self.limits.silence {
                self.end(Ending::ScreenGone);
            }
        }
        self.ending.load(SeqCst) != 0
    }

    pub fn ending(&self) -> Option<Ending> {
        [Ending::Requested, Ending::Shortcut, Ending::TimeUp, Ending::ScreenGone, Ending::Failure]
            .into_iter()
            .find(|e| *e as u8 == self.ending.load(SeqCst))
    }

    pub fn free(&self) -> bool {
        self.free.load(SeqCst)
    }

    pub fn screen_is_there(&self) {
        if !self.over() {
            self.seen.store(self.started.elapsed().as_millis() as u64, SeqCst);
        }
    }

    pub fn left(&self) -> Duration {
        self.limits.time.saturating_sub(self.started.elapsed())
    }

    /// Whether to swallow this key event.
    pub fn swallow(&self, key: u32, down: bool) -> bool {
        if self.over() {
            return false;
        }
        let bit = 1u64 << (key % 64);
        let word = &self.swallowed[(key as usize / 64) % 4];
        let control = key == LEFT_CONTROL || key == RIGHT_CONTROL;
        if down {
            if control {
                self.control.store(true, SeqCst);
            } else if key == KEY_U && self.control.load(SeqCst) {
                self.shortcut.store(true, SeqCst);
            }
            word.fetch_or(bit, SeqCst);
            return true;
        }
        if control {
            self.control.store(false, SeqCst);
        }
        // On release, so that a held "U" is not typed into the next window.
        if key == KEY_U && self.shortcut.load(SeqCst) {
            self.end(Ending::Shortcut);
        }
        word.fetch_and(!bit, SeqCst) & bit != 0
    }
}

/// Reports whether the hook is in place.
pub type Ready = mpsc::SyncSender<Result<(), String>>;
/// Puts the hook in place, reports, and returns only after removing it once the lock is over.
pub type Hold = fn(&Arc<Lock>, &Ready);

static CURRENT: Mutex<Option<Arc<Lock>>> = Mutex::new(None);

pub fn current() -> Option<Arc<Lock>> {
    CURRENT.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Starts a lock, or refuses if any of the parts that end it cannot be put in place.
/// `last_resort` must end the process.
pub fn engage(limits: Limits, hold: Hold, last_resort: fn()) -> Result<Arc<Lock>, String> {
    let mut slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.as_ref().is_some_and(|lock| !lock.free()) {
        return Err("The keyboard is already locked".into());
    }
    let lock = Arc::new(Lock::new(limits));

    let watched = lock.clone();
    let watchdog = std::thread::Builder::new().name("keyboard-watchdog".into()).spawn(move || {
        let mut over_since: Option<Instant> = None;
        while !watched.free() {
            std::thread::sleep(Duration::from_millis(50));
            if watched.over() && over_since.get_or_insert_with(Instant::now).elapsed() >= limits.patience {
                last_resort();
                return;
            }
        }
    });
    if watchdog.is_err() {
        return Err("The keyboard was not locked, because its safety timer could not start".into());
    }

    let (ready, is_ready) = mpsc::sync_channel(1);
    let held = lock.clone();
    let holder = std::thread::Builder::new().name("keyboard-lock".into()).spawn(move || {
        let _ = catch_unwind(AssertUnwindSafe(|| hold(&held, &ready)));
        // Reached after a panic too; unwinding has removed the hook by then.
        held.end(Ending::Failure);
        held.free.store(true, SeqCst);
    });
    if holder.is_err() {
        lock.free.store(true, SeqCst);
        return Err("The keyboard could not be locked".into());
    }
    match is_ready.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => {
            *slot = Some(lock.clone());
            Ok(lock)
        }
        other => {
            lock.end(Ending::Failure);
            let reason = other.ok().and_then(Result::err);
            Err(reason.unwrap_or_else(|| "The keyboard could not be locked".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Limits = Limits {
        time: Duration::from_millis(300),
        silence: Duration::from_secs(60),
        patience: Duration::from_millis(200),
    };

    fn no_last_resort() {}

    fn holds(lock: &Arc<Lock>, ready: &Ready) {
        let _ = ready.send(Ok(()));
        while !lock.over() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait(what: impl Fn() -> bool) -> bool {
        (0..400).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            what()
        })
    }

    fn lasting(limits: Limits) -> Lock {
        Lock::new(limits)
    }

    /// One test, because a process has one keyboard.
    #[test]
    fn a_lock_always_ends() {
        let long = Limits { time: Duration::from_secs(60), ..SHORT };

        // Time limit.
        let lock = engage(SHORT, holds, no_last_resort).expect("locked");
        assert!(wait(|| lock.free()));
        assert_eq!(lock.ending(), Some(Ending::TimeUp));

        // Request, and no second lock meanwhile.
        let lock = engage(long, holds, no_last_resort).expect("locked");
        assert!(current().is_some_and(|current| !current.free()));
        assert!(engage(SHORT, holds, no_last_resort).is_err());
        lock.end(Ending::Requested);
        assert!(wait(|| lock.free()));
        assert_eq!(lock.ending(), Some(Ending::Requested));

        // The screen went away.
        let silent = Limits { silence: Duration::from_millis(200), ..long };
        let lock = engage(silent, holds, no_last_resort).expect("locked");
        assert!(wait(|| lock.free()));
        assert_eq!(lock.ending(), Some(Ending::ScreenGone));

        // A panic in the thread that holds the keyboard.
        fn panics(_: &Arc<Lock>, ready: &Ready) {
            let _ = ready.send(Ok(()));
            panic!("expected by this test");
        }
        let lock = engage(long, panics, no_last_resort).expect("locked");
        assert!(wait(|| lock.free()));
        assert_eq!(lock.ending(), Some(Ending::Failure));

        // A panic before the hook is in place, and a refusal by Windows.
        fn panics_early(_: &Arc<Lock>, _: &Ready) {
            panic!("expected by this test");
        }
        fn refused(_: &Arc<Lock>, ready: &Ready) {
            let _ = ready.send(Err("no hook".into()));
        }
        assert!(engage(long, panics_early, no_last_resort).is_err());
        assert_eq!(engage(long, refused, no_last_resort).err().as_deref(), Some("no hook"));

        // A thread that never lets go: the process is ended.
        static ENDED: AtomicBool = AtomicBool::new(false);
        fn hangs(_: &Arc<Lock>, ready: &Ready) {
            let _ = ready.send(Ok(()));
            std::thread::sleep(Duration::from_secs(2));
        }
        engage(SHORT, hangs, || ENDED.store(true, SeqCst)).expect("locked");
        assert!(wait(|| ENDED.load(SeqCst)));
    }

    #[test]
    fn no_choice_exceeds_the_hard_limit() {
        assert_eq!(Limits::lasting(None).time, HARD_LIMIT);
        assert_eq!(Limits::lasting(Some(u64::MAX)).time, HARD_LIMIT);
        assert_eq!(Limits::lasting(Some(15)).time, Duration::from_secs(15));
    }

    #[test]
    fn the_shortcut_unlocks_when_it_is_released() {
        let lock = lasting(Limits::lasting(None));
        assert!(lock.swallow(KEY_U, true) && lock.swallow(KEY_U, false) && !lock.over(), "U alone");
        assert!(lock.swallow(LEFT_CONTROL, true) && lock.swallow(LEFT_CONTROL, false));
        assert!(lock.swallow(KEY_U, true) && lock.swallow(KEY_U, false) && !lock.over(), "one after the other");
        assert!(lock.swallow(RIGHT_CONTROL, true) && lock.swallow(KEY_U, true) && lock.swallow(KEY_U, true));
        assert!(!lock.over());
        assert!(lock.swallow(KEY_U, false), "the release belongs to the shortcut");
        assert_eq!(lock.ending(), Some(Ending::Shortcut));
        assert!(!lock.swallow(0x41, true), "keys work again");
    }

    #[test]
    fn a_key_held_before_the_lock_is_not_left_stuck() {
        let lock = lasting(Limits::lasting(None));
        assert!(!lock.swallow(0x0D, false));
        assert!(lock.swallow(0x0D, true) && lock.swallow(0x0D, false));
        assert!(lock.swallow(u32::MAX, true));
    }

    #[test]
    fn keys_pass_once_the_time_is_up_even_if_the_hook_is_still_there() {
        let lock = lasting(Limits { time: Duration::ZERO, ..SHORT });
        assert!(!lock.swallow(0x41, true));
        assert_eq!(lock.left(), Duration::ZERO);
    }
}