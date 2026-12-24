use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{no_view, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_system_port_support::{action, item, list, load, save, serve, unsupported, Tray};

const TIMER: &str = "pomodoro-control-timer";
const STATS: &str = "stats-pomodoro-timer";
const MENU: &str = "pomodoro-menu-bar";
const COMMANDS: &[&str] = &[TIMER, STATS, MENU];
const DAY: u64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Interval {
    Focus,
    ShortBreak,
    LongBreak,
}

impl Interval {
    fn label(self) -> &'static str {
        match self {
            Self::Focus => "Focus",
            Self::ShortBreak => "Short Break",
            Self::LongBreak => "Long Break",
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Clock {
    Running { deadline: u64 },
    Paused { remaining: u64 },
}

impl Clock {
    fn remaining(self, now: u64) -> u64 {
        match self {
            Self::Running { deadline } => deadline.saturating_sub(now),
            Self::Paused { remaining } => remaining,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Active {
    interval: Interval,
    duration: u64,
    clock: Clock,
}

#[derive(Default, Deserialize, Serialize)]
struct Timer {
    active: Option<Active>,
    next: Option<Interval>,
    completed_in_cycle: u64,
    totals: Totals,
    days: std::collections::BTreeMap<u64, Totals>,
}

#[derive(Default, Deserialize, Serialize)]
struct Totals {
    focus_count: u64,
    focus_seconds: u64,
    break_count: u64,
}

impl Totals {
    fn record(&mut self, active: Active) {
        if active.interval == Interval::Focus {
            self.focus_count += 1;
            self.focus_seconds += active.duration;
        } else {
            self.break_count += 1;
        }
    }

    fn summary(&self) -> String {
        format!(
            "{} focus sessions · {} focus minutes · {} breaks",
            self.focus_count,
            self.focus_seconds / 60,
            self.break_count
        )
    }
}

struct Config {
    durations: [u64; 3],
    threshold: u64,
}

impl Config {
    fn read(prefs: &Value) -> Self {
        let setting = |name: &str, default, limit| {
            prefs[name]
                .as_u64()
                .or_else(|| prefs[name].as_str()?.parse().ok())
                .filter(|value| (1..=limit).contains(value))
                .unwrap_or(default)
        };
        Self {
            durations: [
                setting("focusIntervalDuration", 25, 1440) * 60,
                setting("shortBreakIntervalDuration", 5, 1440) * 60,
                setting("longBreakIntervalDuration", 20, 1440) * 60,
            ],
            threshold: setting("longBreakStartThreshold", 4, 100),
        }
    }
}

impl Timer {
    fn start(&mut self, interval: Interval, config: &Config, now: u64) {
        let duration = config.durations[interval as usize];
        self.active = Some(Active {
            interval,
            duration,
            clock: Clock::Running {
                deadline: now + duration,
            },
        });
        self.next = None;
    }

    fn next_interval(&self, interval: Interval, config: &Config) -> Interval {
        match interval {
            Interval::Focus if self.completed_in_cycle >= config.threshold => Interval::LongBreak,
            Interval::Focus => Interval::ShortBreak,
            _ => Interval::Focus,
        }
    }

    fn reconcile(&mut self, now: u64, config: &Config) -> bool {
        let Some(
            active @ Active {
                clock: Clock::Running { deadline },
                ..
            },
        ) = self.active
        else {
            return false;
        };
        if now < deadline {
            return false;
        }
        match active.interval {
            Interval::Focus => self.completed_in_cycle += 1,
            Interval::LongBreak => self.completed_in_cycle = 0,
            Interval::ShortBreak => {}
        }
        self.totals.record(active);
        self.days.entry(deadline / DAY).or_default().record(active);
        self.active = None;
        self.next = Some(self.next_interval(active.interval, config));
        true
    }

    fn apply(&mut self, id: &str, config: &Config, now: u64) -> Result<(), String> {
        match (id, self.active) {
            ("start-focus", None) => self.start(Interval::Focus, config, now),
            ("start-short-break", None) => self.start(Interval::ShortBreak, config, now),
            ("start-long-break", None) => self.start(Interval::LongBreak, config, now),
            ("start-next", None) => {
                self.start(self.next.ok_or("No pending interval")?, config, now)
            }
            (
                "pause",
                Some(
                    active @ Active {
                        clock: Clock::Running { .. },
                        ..
                    },
                ),
            ) => {
                self.active = Some(Active {
                    clock: Clock::Paused {
                        remaining: active.clock.remaining(now),
                    },
                    ..active
                });
            }
            (
                "continue",
                Some(
                    active @ Active {
                        clock: Clock::Paused { remaining },
                        ..
                    },
                ),
            ) => {
                self.active = Some(Active {
                    clock: Clock::Running {
                        deadline: now + remaining,
                    },
                    ..active
                });
            }
            ("stop", Some(_)) => {
                self.active = None;
                self.next = None;
            }
            ("restart", Some(active)) => self.start(active.interval, config, now),
            ("skip", Some(active)) => {
                self.start(self.next_interval(active.interval, config), config, now)
            }
            _ => return Err("This timer action is unavailable in the current state".into()),
        }
        Ok(())
    }

    fn render(&self, command: &str, prefs: &Value, now: u64) -> Value {
        if command == STATS {
            let mut rows = vec![item("total", "All Time", &self.totals.summary(), &[])];
            let today = now / DAY;
            if prefs["showDailyStats"] == true {
                let daily = self.days.get(&today);
                rows.push(item(
                    "today",
                    "Today (UTC)",
                    &daily.map_or_else(|| Totals::default().summary(), Totals::summary),
                    &[],
                ));
            }
            if prefs["showWeeklyStats"] == true {
                let mut week = Totals::default();
                for (_, day) in self.days.range(today.saturating_sub(6)..=today) {
                    week.focus_count += day.focus_count;
                    week.focus_seconds += day.focus_seconds;
                    week.break_count += day.break_count;
                }
                rows.push(item("week", "Last 7 Days (UTC)", &week.summary(), &[]));
            }
            return list("Pomodoro Stats", rows, vec![], None);
        }

        let mut actions = Vec::new();
        let mut rows = Vec::new();
        if let Some(active) = self.active {
            let remaining = active.clock.remaining(now);
            let (toggle, title) = match active.clock {
                Clock::Running { .. } => ("pause", "Pause"),
                Clock::Paused { .. } => ("continue", "Continue"),
            };
            let mode = if toggle == "pause" {
                "Running"
            } else {
                "Paused"
            };
            rows.push(item(
                "timer",
                active.interval.label(),
                &format!("{mode} · {:02}:{:02}", remaining / 60, remaining % 60),
                &[toggle, "stop", "restart", "skip"],
            ));
            actions.extend([
                action(toggle, title),
                action("stop", "Stop"),
                action("restart", "Restart"),
                action("skip", "Skip Interval"),
            ]);
        } else {
            if let Some(next) = self.next {
                rows.push(item(
                    "next",
                    "Interval Complete",
                    next.label(),
                    &["start-next"],
                ));
                actions.push(action("start-next", "Start Next Interval"));
            }
            for (id, interval) in [
                ("start-focus", Interval::Focus),
                ("start-short-break", Interval::ShortBreak),
                ("start-long-break", Interval::LongBreak),
            ] {
                let title = format!("Start {}", interval.label());
                rows.push(item(id, &title, "", &[id]));
                actions.push(action(id, &title));
            }
        }
        let refresh = self
            .active
            .and_then(|a| matches!(a.clock, Clock::Running { .. }).then_some(1000));
        list("Pomodoro", rows, actions, refresh)
    }
}

fn update_timer(
    dir: &Path,
    prefs: &Value,
    action: Option<&str>,
    now: u64,
) -> Result<Timer, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Keep the lock separate from the state file, which is atomically replaced.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("timer.lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let path = dir.join("timer.json");
    let mut timer: Timer = load(&path)?;
    let config = Config::read(prefs);
    if timer.reconcile(now, &config) {
        save(&path, &timer)?;
    }
    if let Some(action) = action {
        timer.apply(action, &config, now)?;
        save(&path, &timer)?;
    }
    Ok(timer)
}

fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|e| e.to_string())
}

fn tray_snapshot(ctx: &ExtensionContext, prefs: &Value) -> CoreResult {
    let now = now()?;
    let timer = update_timer(&ctx.paths.data_dir, prefs, None, now)?;
    if timer.active.is_none() && timer.next.is_none() && prefs["hideMenuBarWhenStopped"] == true {
        return Ok(Value::Null);
    }
    let status = match timer.active {
        Some(active) => {
            let remaining = active.clock.remaining(now);
            format!(
                "{} {:02}:{:02}",
                active.interval.label(),
                remaining / 60,
                remaining % 60
            )
        }
        None => timer.next.map_or_else(
            || {
                if prefs["hideTimeWhenStopped"] == false {
                    "Ready 00:00".into()
                } else {
                    "Ready".into()
                }
            },
            |next| format!("Next: {}", next.label()),
        ),
    };
    let title = if prefs["enableTimeOnMenuBar"] == false {
        "Pomodoro"
    } else {
        &status
    };
    Ok(json!({
        "title":title,"tooltip":format!("Pomodoro · {status}"),
        "items":[
            {"id":"control","title":"Control Pomodoro Timer","commandName":TIMER},
            {"id":"stats","title":"View Pomodoro Stats","commandName":STATS},
            {"id":"remove","title":"Remove Pomodoro from Menu Bar"}
        ]
    }))
}

#[derive(Default)]
struct Pomodoro {
    tray: Tray,
}

impl Extension for Pomodoro {
    fn id(&self) -> &'static str {
        "com.tezbar.native.pomodoro"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { self.tray.initialize(ctx) })
    }

    fn background_activate<'a>(
        &'a self,
        _: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["key"] != MENU {
                return Err("Unknown Pomodoro background lease".into());
            }
            self.tray
                .start(
                    MENU,
                    params["data"].clone(),
                    Duration::from_secs(1),
                    tray_snapshot,
                )
                .await?;
            Ok(json!({"active":true}))
        })
    }

    fn background_event<'a>(
        &'a self,
        _: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["resourceId"] != MENU || params["actionId"] != "remove" {
                return Err("Unknown Pomodoro menu action".into());
            }
            self.tray.remove(MENU).await
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" if command == MENU => {
                    self.tray
                        .start(
                            MENU,
                            payload["preferences"].clone(),
                            Duration::from_secs(1),
                            tray_snapshot,
                        )
                        .await?;
                    Ok(no_view("Pomodoro menu enabled"))
                }
                "extension:run-command"
                | "extension:refresh-session"
                | "extension:invoke-action" => {
                    let action = if operation == "extension:invoke-action" {
                        if command != TIMER {
                            return Err("This command has no timer actions".into());
                        }
                        Some(payload["actionId"].as_str().ok_or("Missing timer action")?)
                    } else {
                        None
                    };
                    let now = now()?;
                    let timer =
                        update_timer(&ctx.paths.data_dir, &payload["preferences"], action, now)?;
                    Ok(timer.render(command, &payload["preferences"], now))
                }
                "extension:dispose-session" | "extension:search-text-changed" => {
                    Ok(tezbar_extension_sdk::unchanged())
                }
                _ => unsupported(operation),
            }
        })
    }
}

fn main() {
    serve(Pomodoro::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_time_is_excluded_and_completion_counts_once() {
        let config =
            Config::read(&json!({"focusIntervalDuration":"1","longBreakStartThreshold":"1"}));
        let mut timer = Timer::default();
        timer.apply("start-focus", &config, 100).unwrap();
        timer.apply("pause", &config, 130).unwrap();
        assert!(!timer.reconcile(250, &config));
        assert_eq!(timer.active.unwrap().clock.remaining(250), 30);
        timer.apply("continue", &config, 300).unwrap();
        assert!(!timer.reconcile(329, &config));
        assert!(timer.reconcile(330, &config));
        assert!(!timer.reconcile(400, &config));
        assert_eq!(timer.totals.focus_seconds, 60);
        assert_eq!(timer.next, Some(Interval::LongBreak));
        timer.apply("start-next", &config, 401).unwrap();
        timer.apply("skip", &config, 410).unwrap();
        assert_eq!(timer.active.unwrap().interval, Interval::Focus);
        assert_eq!(timer.totals.break_count, 0);
    }
}
