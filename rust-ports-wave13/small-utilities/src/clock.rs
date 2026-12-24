//! The current time. Protocol tests set it through a file, in fixture builds only.
use chrono::{Local, NaiveDateTime};

#[cfg(feature = "fixture-network")]
fn fixture() -> Option<NaiveDateTime> {
    let path = std::env::var_os("TEZBAR_FIXTURE_CLOCK")?;
    // The test may be halfway through writing the file.
    for _ in 0..200 {
        if let Some(time) = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse().ok()) {
            return Some(time);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    None
}

#[cfg(not(feature = "fixture-network"))]
fn fixture() -> Option<NaiveDateTime> {
    None
}

/// The wall clock in the user's time zone.
pub fn local_now() -> NaiveDateTime {
    fixture().unwrap_or_else(|| Local::now().naive_local())
}

/// Milliseconds on a clock that only moves forward, for measuring intervals.
pub fn millis() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    match fixture() {
        Some(time) => time.and_utc().timestamp_millis(),
        None => {
            let start = START.get_or_init(std::time::Instant::now);
            i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX)
        }
    }
}