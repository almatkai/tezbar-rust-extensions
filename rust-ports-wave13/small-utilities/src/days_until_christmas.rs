//! Days Until Christmas: a one-line answer, and the same line in the menu bar or tray.
use crate::{clock, random};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{json, Value};
use std::{cmp::Ordering, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

/// Command name, tray resource and background lease key.
const MENU: &str = "menu-bar";
const DECORATIONS: [&str; 6] = ["🎄", "🎁", "⛄", "🦌", "🔔", "🍪"];
/// The text changes once an hour. Looking every half minute also catches wake from sleep,
/// clock changes and travel; the tray is only touched when the text differs.
const CHECK_EVERY: Duration = if cfg!(feature = "fixture-network") {
    Duration::from_millis(50)
} else {
    Duration::from_secs(30)
};

struct Menu {
    active: bool,
    /// The text the tray shows now, without decoration.
    shown: Option<String>,
}

static TRAY: Mutex<Menu> = Mutex::const_new(Menu { active: false, shown: None });

/// Full days and hours to the next 25 December, or `None` on the day itself. Both times are
/// wall clock times in one zone, so a daylight saving change on the way adds no stray hour.
fn remaining(now: NaiveDateTime) -> Option<(i64, i64)> {
    let christmas = |year| NaiveDate::from_ymd_opt(year, 12, 25);
    let this_year = christmas(now.year())?;
    let next = match now.date().cmp(&this_year) {
        Ordering::Less => this_year,
        Ordering::Equal => return None,
        Ordering::Greater => christmas(now.year() + 1)?,
    };
    let left = next.and_time(NaiveTime::MIN) - now;
    Some((left.num_days(), left.num_hours() % 24))
}

fn phrase(now: NaiveDateTime) -> String {
    let count = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match remaining(now) {
        None => "Merry Christmas!".into(),
        Some((0, 0)) => "Less than an hour until Christmas".into(),
        Some((days, 0)) => format!("{} until Christmas", count(days, "day")),
        Some((0, hours)) => format!("{} until Christmas", count(hours, "hour")),
        Some((days, hours)) => {
            format!("{} and {} until Christmas", count(days, "day"), count(hours, "hour"))
        }
    }
}

fn decorated(text: &str) -> Result<String, String> {
    Ok(format!("{} {text}", random::pick(&DECORATIONS)?))
}

impl Menu {
    async fn show(&mut self, ctx: &ExtensionContext, text: String) -> Result<(), String> {
        let title = decorated(&text)?;
        // Windows has no text next to a tray icon, so the tooltip and the menu carry it too.
        let item = json!({
            "resourceId": MENU,
            "title": title,
            "tooltip": title,
            "icon": "resources/icon.png",
            "items": [
                {"id": "countdown", "title": title, "enabled": false},
                {"id": "remove", "title": "Remove Countdown"},
            ],
        });
        ui::checked(ctx.host("host.tray.set", item).await?, "Tezbar could not show the countdown")?;
        self.shown = Some(text);
        Ok(())
    }

    /// Shows the countdown and keeps the extension running for it, also after a restart.
    async fn activate(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        self.show(ctx, phrase(clock::local_now())).await?;
        let lease = ctx
            .host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}}))
            .await;
        if lease.is_ok_and(|reply| reply["retained"] == true && reply["key"] == MENU) {
            self.active = true;
            return Ok(());
        }
        // Without the lease the text would freeze: show nothing instead.
        let _ = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await;
        self.active = false;
        self.shown = None;
        Err("Tezbar could not keep the countdown running. Try again.".into())
    }

    /// Gives the lease back first. If that fails the entry stays, so it can be tried again.
    async fn remove(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let reply = ctx.host("host.background.release", json!({"key": MENU})).await?;
        if reply["retained"] != false {
            return Err("Tezbar could not stop the countdown. Try again.".into());
        }
        self.active = false;
        let reply = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?;
        ui::checked(reply, "Tezbar could not remove the countdown. Try again.")?;
        self.shown = None;
        Ok(())
    }
}

/// Starts the check that keeps the tray text current. It does nothing until `activate`.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            let mut menu = TRAY.lock().await;
            if !menu.active {
                continue;
            }
            let text = phrase(clock::local_now());
            if menu.shown.as_deref() != Some(text.as_str()) {
                // After a failure `shown` is still the old text, so the next check retries.
                let _ = menu.show(&background, text).await;
            }
        }
    })
}

/// Tezbar restarted and hands back the durable lease.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background key".into());
    }
    TRAY.lock().await.activate(ctx).await?;
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray resource".into());
    }
    if params["actionId"] == "remove" {
        TRAY.lock().await.remove(ctx).await?;
    }
    Ok(json!(true))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    _payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    match (command, op) {
        ("index", "extension:run-command") => {
            Ok(sdk::no_view(&decorated(&phrase(clock::local_now()))?))
        }
        (MENU, "extension:run-command") => {
            TRAY.lock().await.activate(ctx).await?;
            Ok(sdk::no_view(if cfg!(target_os = "macos") {
                "The countdown is in the menu bar"
            } else {
                "The countdown is in the system tray"
            }))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, FixedOffset, Utc};

    fn at(text: &str) -> NaiveDateTime {
        text.parse().unwrap()
    }

    #[test]
    fn the_days_around_christmas_are_right() {
        for (now, expected) in [
            ("2026-12-23T00:00:00", "2 days until Christmas"),
            ("2026-12-23T18:30:00", "1 day and 5 hours until Christmas"),
            ("2026-12-24T00:00:00", "1 day until Christmas"),
            ("2026-12-24T00:00:01", "23 hours until Christmas"),
            ("2026-12-24T22:59:59", "1 hour until Christmas"),
            ("2026-12-24T23:59:59.999", "Less than an hour until Christmas"),
            ("2026-12-25T00:00:00", "Merry Christmas!"),
            ("2026-12-25T23:59:59.999", "Merry Christmas!"),
            ("2026-12-26T00:00:00", "364 days until Christmas"),
            ("2026-12-31T23:00:00", "358 days and 1 hour until Christmas"),
            ("2027-01-01T00:00:00", "358 days until Christmas"),
        ] {
            assert_eq!(phrase(at(now)), expected, "{now}");
        }
    }

    #[test]
    fn a_leap_day_on_the_way_counts() {
        assert_eq!(remaining(at("2027-12-26T00:00:00")), Some((365, 0)));
        assert_eq!(remaining(at("2028-02-28T00:00:00")), Some((301, 0)));
        assert_eq!(remaining(at("2028-02-29T12:00:00")), Some((299, 12)));
        assert_eq!(remaining(at("2028-12-26T00:00:00")), Some((364, 0)));
        // 2100 is not a leap year.
        assert_eq!(remaining(at("2099-12-26T00:00:00")), Some((364, 0)));
    }

    #[test]
    fn each_time_zone_has_its_own_christmas() {
        let instant: DateTime<Utc> = "2026-12-24T11:00:00Z".parse().unwrap();
        let local = |hours: i32| {
            instant.with_timezone(&FixedOffset::east_opt(hours * 3600).unwrap()).naive_local()
        };
        assert_eq!(phrase(local(14)), "Merry Christmas!");
        assert_eq!(phrase(local(5)), "8 hours until Christmas");
        assert_eq!(phrase(local(-12)), "1 day and 1 hour until Christmas");
    }

    #[test]
    fn the_last_representable_years_do_not_panic() {
        phrase(NaiveDateTime::MAX);
        phrase(NaiveDateTime::MIN);
    }
}
