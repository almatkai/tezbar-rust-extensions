use chrono::{
    DateTime, Datelike, Days, Duration as ChronoDuration, Local, LocalResult, Months, NaiveDate,
    NaiveTime, Offset, TimeZone, Utc,
};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::time::Duration;

pub const STORE_NAME: &str = "simple-reminder";
pub const RESOURCE_ID: &str = "simple-reminder";
pub const TWO_HOURS_MS: i64 = 2 * 60 * 60 * 1000;
pub const MAX_TOPIC_BYTES: usize = 4096;
pub const MAX_REMINDER_AHEAD_MS: i64 = 100 * 366 * 24 * 60 * 60 * 1000;
pub const MAX_TIMER_SLEEP_MS: u64 = 3_600_000;
pub const MENU_BAR_REFRESH_MS: u64 = 30_000;
pub const MAX_RECENT_DELIVERIES: usize = 256;
pub const MAX_TRAY_ITEMS: usize = 128;

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
    fn sleep_ms(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

#[derive(Default)]
pub struct ProductionClock;

impl Clock for ProductionClock {
    fn now_ms(&self) -> i64 {
        Utc::now().timestamp_millis()
    }

    fn sleep_ms(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let clamped = ms.min(MAX_TIMER_SLEEP_MS);
        Box::pin(tokio::time::sleep(Duration::from_millis(clamped)))
    }
}

/// Resolves a local calendar `(date, time)` in `tz`.
/// - Ambiguous (DST fall-back fold): selects the earliest occurrence.
/// - Non-existent (DST spring-forward gap): shifts forward from the pre-transition
///   offset into the post-transition wall time, matching local calendar semantics.
pub fn resolve_local_in_tz<Tz: TimeZone>(
    tz: &Tz,
    date: NaiveDate,
    time: NaiveTime,
) -> Option<DateTime<Tz>> {
    let ndt = date.and_time(time);
    match tz.from_local_datetime(&ndt) {
        LocalResult::Single(dt) => Some(dt),
        LocalResult::Ambiguous(earliest, _latest) => Some(earliest),
        LocalResult::None => {
            for mins in 1i64..=24 * 60 {
                if let Some(probe) = ndt.checked_sub_signed(ChronoDuration::minutes(mins)) {
                    if let Some(prev) = tz.from_local_datetime(&probe).earliest() {
                        let pre_offset = prev.offset().fix();
                        if let Some(utc_ndt) = ndt.checked_sub_offset(pre_offset) {
                            return Some(Utc.from_utc_datetime(&utc_ndt).with_timezone(tz));
                        }
                    }
                }
            }
            for mins in 1i64..=24 * 60 {
                if let Some(probe) = ndt.checked_add_signed(ChronoDuration::minutes(mins)) {
                    if let Some(next) = tz.from_local_datetime(&probe).earliest() {
                        return Some(next);
                    }
                }
            }
            None
        }
    }
}

pub fn resolve_local(date: NaiveDate, time: NaiveTime) -> Option<DateTime<Local>> {
    resolve_local_in_tz(&Local, date, time)
}

pub fn now_local(clock: &dyn Clock) -> Result<DateTime<Local>, String> {
    let ms = clock.now_ms();
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.with_timezone(&Local))
        .ok_or_else(|| "Current clock timestamp is out of range".to_string())
}

/// Computes a bounded non-negative sleep interval in milliseconds so timers
/// never overflow `tokio::time::Instant` or spin on negative/extreme values.
pub fn bounded_sleep_ms(target_ms: i64, now_ms: i64, max_step_ms: u64) -> u64 {
    let cap = max_step_ms.clamp(1, MAX_TIMER_SLEEP_MS);
    let diff = target_ms.saturating_sub(now_ms);
    if diff <= 0 {
        return 0;
    }
    u64::try_from(diff).unwrap_or(cap).min(cap)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Frequency {
    Daily,
    Weekly,
    BiWeekly,
    Monthly,
}

impl Frequency {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::BiWeekly => "bi-weekly",
            Self::Monthly => "monthly",
        }
    }

    pub fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            "bi-weekly" => Some(Self::BiWeekly),
            "monthly" => Some(Self::Monthly),
            _ => None,
        }
    }

    fn advance_step_in_tz<Tz: TimeZone>(
        &self,
        tz: &Tz,
        anchor_date: NaiveDate,
        anchor_time: NaiveTime,
        steps: u64,
    ) -> Result<i64, String> {
        let next_date = match self {
            Self::Daily => anchor_date.checked_add_days(Days::new(steps)),
            Self::Weekly => steps
                .checked_mul(7)
                .and_then(|d| anchor_date.checked_add_days(Days::new(d))),
            Self::BiWeekly => steps
                .checked_mul(14)
                .and_then(|d| anchor_date.checked_add_days(Days::new(d))),
            Self::Monthly => u32::try_from(steps)
                .ok()
                .and_then(|m| anchor_date.checked_add_months(Months::new(m))),
        }
        .ok_or_else(|| "Recurrence date exceeds supported calendar range".to_string())?;
        let next_dt = resolve_local_in_tz(tz, next_date, anchor_time)
            .ok_or_else(|| "Recurrence date exceeds supported calendar range".to_string())?;
        Ok(next_dt.timestamp_millis())
    }

    pub fn advance_one_in_tz<Tz: TimeZone>(&self, tz: &Tz, ts_ms: i64) -> Result<i64, String> {
        let utc = Utc
            .timestamp_millis_opt(ts_ms)
            .single()
            .ok_or_else(|| "Reminder timestamp is out of range".to_string())?;
        let dt = utc.with_timezone(tz);
        self.advance_step_in_tz(tz, dt.date_naive(), dt.time(), 1)
    }

    pub fn advance_one_ms(&self, ts_ms: i64) -> Result<i64, String> {
        self.advance_one_in_tz(&Local, ts_ms)
    }

    /// Advances a due recurring timestamp strictly past `now_ms` using local
    /// calendar arithmetic (preserving wall-clock time across DST transitions).
    pub fn advance_past_in_tz<Tz: TimeZone>(
        &self,
        tz: &Tz,
        ts_ms: i64,
        now_ms: i64,
    ) -> Result<i64, String> {
        self.advance_past_at(tz, ts_ms, now_ms, None)
            .map(|(timestamp, _)| timestamp)
    }

    pub(crate) fn advance_past_at<Tz: TimeZone>(
        &self,
        tz: &Tz,
        ts_ms: i64,
        now_ms: i64,
        recurrence_time: Option<NaiveTime>,
    ) -> Result<(i64, NaiveTime), String> {
        let utc = Utc
            .timestamp_millis_opt(ts_ms)
            .single()
            .ok_or_else(|| "Reminder timestamp is out of range".to_string())?;
        let dt = utc.with_timezone(tz);
        let local = utc
            .naive_utc()
            .checked_add_offset(dt.offset().fix())
            .ok_or("Local reminder timestamp is out of range")?;
        let anchor_date = local.date();
        let anchor_time = recurrence_time.unwrap_or_else(|| local.time());

        let first = self.advance_step_in_tz(tz, anchor_date, anchor_time, 1)?;
        if first > now_ms {
            return Ok((first, anchor_time));
        }

        let now_utc = Utc
            .timestamp_millis_opt(now_ms)
            .single()
            .ok_or_else(|| "Current clock timestamp is out of range".to_string())?;
        let now_offset = tz.offset_from_utc_datetime(&now_utc.naive_utc());
        let now_dt = now_utc
            .naive_utc()
            .checked_add_offset(now_offset.fix())
            .ok_or("Local clock timestamp is out of range")?;

        let mut k = match self {
            Self::Daily => {
                let days =
                    u64::try_from((now_dt.date() - anchor_date).num_days().max(0)).unwrap_or(0);
                days.saturating_sub(1).max(1)
            }
            Self::Weekly => {
                let days =
                    u64::try_from((now_dt.date() - anchor_date).num_days().max(0)).unwrap_or(0);
                (days / 7).saturating_sub(1).max(1)
            }
            Self::BiWeekly => {
                let days =
                    u64::try_from((now_dt.date() - anchor_date).num_days().max(0)).unwrap_or(0);
                (days / 14).saturating_sub(1).max(1)
            }
            Self::Monthly => {
                let months = (now_dt.year() - anchor_date.year()) * 12
                    + (now_dt.month() as i32 - anchor_date.month() as i32);
                u64::try_from(months.max(1))
                    .unwrap_or(1)
                    .saturating_sub(1)
                    .max(1)
            }
        };

        for _ in 0..32 {
            let cand = self.advance_step_in_tz(tz, anchor_date, anchor_time, k)?;
            if cand > now_ms {
                return Ok((cand, anchor_time));
            }
            k = k
                .checked_add(1)
                .ok_or_else(|| "Recurrence advance overflow".to_string())?;
        }
        Err("Recurrence advance exceeded iteration limit".into())
    }

    pub fn advance_past(&self, ts_ms: i64, now_ms: i64) -> Result<i64, String> {
        self.advance_past_in_tz(&Local, ts_ms, now_ms)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub id: String,
    pub topic: String,
    pub timestamp_ms: i64,
    #[serde(default)]
    pub frequency: Option<Frequency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence_time: Option<NaiveTime>,
}

impl Reminder {
    pub fn next_occurrence(&self, now_ms: i64) -> Option<(i64, NaiveTime)> {
        let frequency = self.frequency.as_ref()?;
        match frequency.advance_past_at(&Local, self.timestamp_ms, now_ms, self.recurrence_time) {
            Ok(next) => Some(next),
            Err(_) => {
                eprintln!("Simple Reminder recurrence ended outside the supported calendar range");
                None
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeliveredOccurrence {
    pub id: String,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderStore {
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    #[serde(default)]
    pub menu_bar_enabled: bool,
    #[serde(default)]
    pub recently_delivered: Vec<DeliveredOccurrence>,
}

impl ReminderStore {
    pub fn sort(&mut self) {
        self.reminders.sort_by(|a, b| {
            a.timestamp_ms
                .cmp(&b.timestamp_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    pub fn was_delivered(&self, id: &str, timestamp_ms: i64) -> bool {
        self.recently_delivered
            .iter()
            .any(|d| d.id == id && d.timestamp_ms == timestamp_ms)
    }

    pub fn record_delivered(&mut self, id: String, timestamp_ms: i64) {
        if !self.was_delivered(&id, timestamp_ms) {
            self.recently_delivered
                .push(DeliveredOccurrence { id, timestamp_ms });
            if self.recently_delivered.len() > MAX_RECENT_DELIVERIES {
                let excess = self.recently_delivered.len() - MAX_RECENT_DELIVERIES;
                self.recently_delivered.drain(0..excess);
            }
        }
    }
}

pub fn format_local_ts(ts_ms: i64) -> String {
    Utc.timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".into())
}

pub fn format_relative_for_menubar(ts_ms: i64, now_ms: i64) -> String {
    let diff_ms = ts_ms.saturating_sub(now_ms);
    if diff_ms < TWO_HOURS_MS {
        let mins = diff_ms.saturating_add(30_000).max(0) / 60_000;
        if mins <= 1 {
            "in 1 minute".into()
        } else {
            format!("in {mins} minutes")
        }
    } else {
        format_local_ts(ts_ms)
    }
}

pub fn sanitize_for_notification(topic: &str) -> String {
    topic
        .replace(['"', '\r', '\n', '\0'], " ")
        .trim()
        .to_owned()
}

pub type SharedClock = Arc<dyn Clock>;

#[cfg(test)]
pub mod test_clock {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Mutex;
    use tokio::sync::Notify;

    #[derive(Default)]
    pub struct SyntheticClock {
        now: AtomicI64,
        notify: Notify,
        pub requested_sleeps: Mutex<Vec<u64>>,
    }

    impl SyntheticClock {
        pub fn new(initial_ms: i64) -> Arc<Self> {
            Arc::new(Self {
                now: AtomicI64::new(initial_ms),
                notify: Notify::new(),
                requested_sleeps: Mutex::new(Vec::new()),
            })
        }

        pub fn set_now_ms(&self, ms: i64) {
            self.now.store(ms, Ordering::SeqCst);
            self.notify.notify_waiters();
        }

        pub fn advance_ms(&self, delta: i64) {
            self.now.fetch_add(delta, Ordering::SeqCst);
            self.notify.notify_waiters();
        }
    }

    impl Clock for SyntheticClock {
        fn now_ms(&self) -> i64 {
            self.now.load(Ordering::SeqCst)
        }

        fn sleep_ms(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            let clamped = ms.min(MAX_TIMER_SLEEP_MS);
            self.requested_sleeps.lock().unwrap().push(clamped);
            let start = self.now_ms();
            let target = start.saturating_add(i64::try_from(clamped).unwrap_or(i64::MAX));
            Box::pin(async move {
                loop {
                    let notified = self.notify.notified();
                    if self.now_ms() >= target {
                        return;
                    }
                    notified.await;
                }
            })
        }
    }
}
