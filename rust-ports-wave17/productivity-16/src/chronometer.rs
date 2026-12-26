//! A stopwatch. It is a start time in a file: nothing has to run while it counts.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "chronometer";
/// The view is drawn twice a second, so the list has an end.
const MOST_LAPS: usize = 500;

/// Milliseconds since 1970, or a length in milliseconds.
type Millis = i64;

#[derive(Debug, Clone, Default, PartialEq)]
struct Watch {
    running: bool,
    /// When it would have been started for the time it shows.
    start: Millis,
    /// What it shows while it stands still.
    elapsed: Millis,
    last_lap: Millis,
    /// Lap time and total time, the newest first.
    laps: Vec<(Millis, Millis)>,
}

fn now() -> Millis {
    chrono::Utc::now().timestamp_millis()
}

impl Watch {
    fn read(saved: &Value) -> Self {
        let number = |name: &str| saved[name].as_i64().unwrap_or(0).max(0);
        let lap = |lap: &Value| Some((lap["time"].as_i64()?.max(0), lap["totalTime"].as_i64()?.max(0)));
        Self {
            running: saved["isRunning"] == true && saved["startTime"].is_i64(),
            start: number("startTime"),
            elapsed: number("currentTime"),
            last_lap: number("lastLapTime"),
            laps: kit::array(&saved["laps"]).iter().take(MOST_LAPS).filter_map(lap).collect(),
        }
    }

    fn write(&self) -> Value {
        let laps: Vec<Value> = self.laps.iter().map(|(time, total)| json!({"time": time, "totalTime": total})).collect();
        json!({"isRunning": self.running, "startTime": self.start, "currentTime": self.elapsed, "lastLapTime": self.last_lap, "laps": laps})
    }

    /// The time on the watch. A clock that was set back does not make it negative.
    fn time(&self, now: Millis) -> Millis {
        if self.running { now.saturating_sub(self.start).max(0) } else { self.elapsed }
    }

    /// Changes the watch and says what to tell the user.
    fn work(&mut self, verb: &str, now: Millis) -> Result<(String, String), String> {
        let time = self.time(now);
        match verb {
            "start" if self.running => return Err("The chronometer is already running".into()),
            "stop" | "lap" if !self.running => return Err("The chronometer is not running".into()),
            "start" => {
                self.start = now.saturating_sub(self.elapsed);
                self.running = true;
                return Ok(("Chronometer started".into(), format!("From {}", clock(time))));
            }
            "stop" => {
                self.elapsed = time;
                self.running = false;
                return Ok(("Chronometer stopped".into(), format!("At {}", clock(time))));
            }
            "lap" if self.laps.len() >= MOST_LAPS => return Err(format!("There is room for {MOST_LAPS} laps. Reset the chronometer to go on.")),
            "lap" => {
                let lap = time.saturating_sub(self.last_lap).max(0);
                self.last_lap = time;
                self.laps.insert(0, (lap, time));
                return Ok((format!("Lap {} recorded", self.laps.len()), format!("Time: {}", clock(lap))));
            }
            _ => *self = Self::default(),
        }
        Ok(("Chronometer reset".into(), String::new()))
    }
}

/// `02:05.3`; the minutes go on beyond 99.
fn clock(time: Millis) -> String {
    format!("{:02}:{:02}.{}", time / 60_000, time / 1000 % 60, time / 100 % 10)
}

/// `2 min 5.3 s`
fn spoken(time: Millis) -> String {
    let seconds = format!("{}.{} s", time / 1000 % 60, time / 100 % 10);
    if time < 60_000 { seconds } else { format!("{} min {seconds}", time / 60_000) }
}

async fn load(ctx: &ExtensionContext) -> Result<Watch, String> {
    let saved = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved time cannot be read. Reset the chronometer.")?;
    Ok(Watch::read(&saved))
}

/// Changes the saved watch in one step, so that two commands cannot undo each other.
async fn change(ctx: &ExtensionContext, verb: &str) -> Result<(String, String), String> {
    let (verb, (sender, told)) = (verb.to_owned(), std::sync::mpsc::channel());
    let edit = move |saved: &mut Value| {
        let mut watch = Watch::read(saved);
        let done = watch.work(&verb, now());
        *saved = watch.write();
        let _ = sender.send(done);
        Ok(())
    };
    sdk::update_store(ctx, STORE, edit).await.map_err(|_| "The time could not be saved")?;
    told.recv().map_err(|_| "The time could not be saved")?
}

struct Chronometer;

impl App for Chronometer {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["watch"] = load(ctx).await?.write();
        screen["now"] = json!(now());
        Ok(())
    }

    /// Follows the clock, and the commands that start and stop it from outside.
    async fn tick(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> bool {
        let Ok(watch) = load(ctx).await else { return false };
        let saved = watch.write();
        let changed = watch.running || saved != screen["watch"];
        screen["watch"] = saved;
        screen["now"] = json!(now());
        changed && !screen["fault"].is_object()
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let watch = Watch::read(&screen["watch"]);
        let time = watch.time(screen["now"].as_i64().unwrap_or(0));
        let mut actions = vec![];
        if watch.running {
            actions.push(view.action("Stop", "stop", Value::Null));
            actions.push(view.action("Lap", "lap", Value::Null));
        } else {
            actions.push(view.action("Start", "start", Value::Null));
        }
        actions.push(view.action("Reset", "reset", Value::Null));
        actions.push(view.action("Copy Elapsed Time", "copy-time", Value::Null));
        kit::key(view, "c");
        let mut rows = vec![Row {
            id: "time",
            title: &clock(time),
            subtitle: if watch.running { "Running" } else { "Stopped" },
            icon: kit::glyph(if watch.running { "▶" } else { "■" }),
            accessories: vec![kit::note(spoken(time))],
            actions,
        }
        .build()];
        let laps = watch.laps.len();
        rows.extend(watch.laps.iter().enumerate().map(|(index, (lap, total))| {
            let number = laps - index;
            let copy = kit::copy(view, "Copy Lap Time", &clock(*lap), "Lap time copied");
            let subtitle = format!("Lap Time: {} | Total: {}", clock(*lap), clock(*total));
            Row { id: &format!("lap{number}"), title: &format!("Lap {number}"), subtitle: &subtitle, icon: kit::glyph("⏱"), actions: vec![copy], ..Row::default() }.build()
        }));
        Page::new("Chronometer", kit::list(rows, json!({"searchBarPlaceholder": "Filter laps"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "copy-time" => {
                // What the watch shows now, not what it showed when the list was drawn.
                let time = load(ctx).await?.time(now());
                tezbar_port_kit::ui::copy_text(ctx, &clock(time), "").await?;
                Ok(After::Changed("Copied to clipboard".into(), clock(time)))
            }
            "start" | "stop" | "lap" | "reset" => {
                let done = change(ctx, verb).await;
                // Another command may have been faster; the view shows how it is.
                self.load(ctx, &Value::Null, screen).await?;
                done.map_err(|error| Fault::titled("Nothing Changed", error))?;
                Ok(After::Redraw)
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(verb) = command.strip_suffix("-chrono") else {
        return kit::serve(&Chronometer, ctx, command, op, payload, state).await;
    };
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (title, message) = change(ctx, verb).await?;
    Ok(sdk::no_view(&format!("{title}. {message}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_like_a_stopwatch() {
        assert_eq!([clock(0), clock(125_399), clock(6_000_000)], ["00:00.0", "02:05.3", "100:00.0"]);
        assert_eq!([spoken(0), spoken(5_300), spoken(125_399)], ["0.0 s", "5.3 s", "2 min 5.3 s"]);
    }

    #[test]
    fn a_stopped_watch_keeps_its_time() {
        let mut watch = Watch::default();
        assert!(watch.work("stop", 5).is_err() && watch.work("lap", 5).is_err());
        watch.work("start", 1_000).unwrap();
        assert!(watch.work("start", 1_500).is_err());
        assert_eq!(watch.work("lap", 3_000).unwrap(), ("Lap 1 recorded".into(), "Time: 00:02.0".into()));
        watch.work("lap", 3_500).unwrap();
        watch.work("stop", 4_000).unwrap();
        assert_eq!((watch.time(99_000), watch.laps.clone()), (3_000, vec![(500, 2_500), (2_000, 2_000)]));
        watch.work("start", 10_000).unwrap();
        assert_eq!((watch.time(11_000), watch.time(0)), (4_000, 0));
        assert_eq!(Watch::read(&watch.write()), watch);
        watch.work("reset", 12_000).unwrap();
        assert_eq!(watch, Watch::default());
    }

    #[test]
    fn a_damaged_file_is_no_reason_to_stop() {
        let strange = json!({"isRunning": true, "startTime": "x", "currentTime": -5, "laps": [1, {"time": "a"}, {"time": 5, "totalTime": 9}]});
        let watch = Watch::read(&strange);
        assert_eq!((watch.running, watch.time(1), watch.laps), (false, 0, vec![(5, 9)]));
        assert_eq!(Watch::read(&json!([])), Watch::default());
        let huge = Watch { running: true, start: i64::MIN, ..Watch::default() };
        assert_eq!(huge.time(i64::MAX), i64::MAX);
        assert!(clock(i64::MAX).ends_with(".8"));
    }

    #[test]
    fn laps_have_an_end() {
        let mut watch = Watch::default();
        watch.work("start", 0).unwrap();
        for at in 0..MOST_LAPS as i64 {
            watch.work("lap", at).unwrap();
        }
        assert!(watch.work("lap", 1).unwrap_err().contains("Reset") && watch.laps.len() == MOST_LAPS);
    }
}
