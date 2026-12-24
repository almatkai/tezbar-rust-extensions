//! Brightness Control: steps, exact levels, maximum and minimum.
//!
//! Every display that answers is changed. Levels are percentages of what each display
//! supports, because external monitors do not all count to 100.
use crate::shared::{blocking, flag, hide_window, word};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[cfg(all(windows, feature = "fixture-network"))]
#[path = "brightness_control/fake.rs"]
mod system;
#[cfg(any(target_os = "macos", test))]
#[path = "brightness_control/macos.rs"]
mod macos;
/// Test builds use the same code with stand-ins for the system's programs and disks.
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(all(windows, not(feature = "fixture-network")))]
#[path = "brightness_control/windows.rs"]
mod system;

const DEFAULT_STEP: i64 = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    To(i64),
    By(i64),
}

/// One display whose brightness can be changed.
trait Display {
    fn name(&self) -> String;
    /// The current value and the largest one, in the display's own units.
    fn level(&self) -> (u32, u32);
    /// `change` is what was asked for, `value` the same thing in the display's units.
    fn set(&self, value: u32, change: Change) -> Result<(), String>;
}

#[derive(Debug, PartialEq)]
struct Outcome {
    name: String,
    before: i64,
    after: i64,
    /// Displays that were asked but refused.
    failed: usize,
}

fn percent(value: u32, max: u32) -> i64 {
    let max = i64::from(max.max(1));
    ((i64::from(value) * 100 + max / 2) / max).clamp(0, 100)
}

/// The percentage to aim for and that value in the display's own units.
fn plan(current: u32, max: u32, change: Change) -> (i64, u32) {
    let goal = match change {
        Change::To(level) => level,
        Change::By(step) => percent(current, max) + step,
    }
    .clamp(0, 100);
    let max = i64::from(max.max(1));
    (goal, u32::try_from((goal * max + 50) / 100).unwrap_or_default())
}

/// Changes every display, and describes the first one that obeyed.
fn apply(displays: &[Box<dyn Display>], change: Change) -> Result<Outcome, String> {
    if displays.is_empty() {
        return Err("No display with adjustable brightness was found. External monitors need DDC/CI turned on in their own menu.".into());
    }
    let (mut first, mut problem, mut failed) = (None, None, 0);
    for display in displays {
        let (current, max) = display.level();
        let (goal, value) = plan(current, max, change);
        match display.set(value, change) {
            Ok(()) if first.is_none() => {
                first = Some(Outcome {
                    name: display.name(),
                    before: percent(current, max),
                    after: goal,
                    failed: 0,
                });
            }
            Ok(()) => {}
            Err(reason) => {
                failed += 1;
                problem.get_or_insert(reason);
            }
        }
    }
    match first {
        Some(outcome) => Ok(Outcome { failed, ..outcome }),
        None => Err(problem.unwrap_or_else(|| "The display did not accept the change".into())),
    }
}

/// The step preference is free text: `10`, `10%`. Anything unusable means the default.
fn step(raw: &str) -> i64 {
    raw.trim_end_matches('%')
        .trim_end()
        .parse()
        .ok()
        .filter(|step| (1..=100).contains(step))
        .unwrap_or(DEFAULT_STEP)
}

fn level(raw: &str) -> Result<i64, String> {
    let digits = raw.trim_end_matches('%').trim_end();
    digits
        .parse()
        .ok()
        .filter(|level| (0..=100).contains(level))
        .ok_or_else(|| "Enter a brightness from 0 to 100".into())
}

fn request(command: &str, payload: &Value) -> Result<Change, String> {
    let amount = step(&word(&payload["preferences"]["step"]));
    Ok(match command {
        "up" => Change::By(amount),
        "down" => Change::By(-amount),
        "set-brightness" => Change::To(level(&word(&payload["argumentValues"]["level"]))?),
        "max-brightness" => Change::To(100),
        "min-brightness" => Change::To(0),
        _ => return Err("Unknown command".into()),
    })
}

fn message(command: &str, outcome: &Outcome, show_name: bool) -> String {
    let name = ui::clean_line(&outcome.name, 100);
    let mut text = if show_name && !name.is_empty() {
        match command {
            "set-brightness" => format!("{name}: {}% to {}%", outcome.before, outcome.after),
            _ => format!("{name}: {}%", outcome.after),
        }
    } else {
        match command {
            "max-brightness" => "Brightness is at maximum".into(),
            "min-brightness" => "Brightness is at minimum".into(),
            _ => format!("Brightness set to {}%", outcome.after),
        }
    };
    if outcome.failed > 0 {
        text.push_str(&format!(". Displays that did not respond: {}", outcome.failed));
    }
    text
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let change = request(command, payload)?;
    let outcome = blocking(move || apply(&system::displays()?, change)).await?;
    let text = message(command, &outcome, flag(payload, "showDisplayName", false));
    if flag(payload, "closeRaycast", true) {
        // The brightness has changed by now, so a window that stays open is not a failure.
        let _ = hide_window(ctx).await;
    }
    Ok(sdk::no_view(&text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Panel(u32, u32, bool, RefCell<Vec<u32>>);

    impl Display for std::rc::Rc<Panel> {
        fn name(&self) -> String {
            format!("Panel {}", self.1)
        }
        fn level(&self) -> (u32, u32) {
            (self.0, self.1)
        }
        fn set(&self, value: u32, _: Change) -> Result<(), String> {
            if !self.2 {
                return Err("refused".into());
            }
            self.3.borrow_mut().push(value);
            Ok(())
        }
    }

    fn panel(current: u32, max: u32, obeys: bool) -> std::rc::Rc<Panel> {
        std::rc::Rc::new(Panel(current, max, obeys, RefCell::default()))
    }

    #[test]
    fn levels_scale_to_the_display() {
        assert_eq!(plan(128, 255, Change::To(100)), (100, 255));
        assert_eq!(plan(128, 255, Change::By(10)), (60, 153));
        assert_eq!(plan(95, 100, Change::By(10)), (100, 100));
        assert_eq!(plan(5, 100, Change::By(-10)), (0, 0));
        assert_eq!(plan(u32::MAX, u32::MAX, Change::By(-100)), (0, 0));
        assert_eq!(plan(7, 0, Change::To(50)), (50, 1));
    }

    #[test]
    fn every_display_changes_once_and_refusals_are_counted() {
        let (first, second, third) = (panel(50, 100, false), panel(40, 80, true), panel(10, 100, true));
        let all: Vec<Box<dyn Display>> =
            vec![Box::new(first.clone()), Box::new(second.clone()), Box::new(third.clone())];
        let outcome = apply(&all, Change::By(10)).unwrap();
        assert_eq!(outcome, Outcome { name: "Panel 80".into(), before: 50, after: 60, failed: 1 });
        assert_eq!((second.3.borrow().as_slice(), third.3.borrow().as_slice()), (&[48][..], &[20][..]));
        assert_eq!(apply(&all[..1], Change::To(1)), Err("refused".into()));
        assert!(apply(&[], Change::To(1)).unwrap_err().contains("DDC/CI"));
    }

    #[test]
    fn typed_values_are_checked() {
        assert_eq!((step("25"), step("10 %"), step(""), step("-5"), step("abc"), step("999")), (25, 10, 10, 10, 10, 10));
        assert_eq!((level("0"), level("100%")), (Ok(0), Ok(100)));
        for bad in ["", "-1", "101", "half", "50.5", "☀️", "99999999999999999999"] {
            assert!(level(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lunar_output_is_parsed() {
        let json = r#"note {"A-1":{"id":1,"name":"Dell","brightness":40,"main":false,"active":true,"adaptive":true},
            "B-2":{"id":2,"name":"Built-in","brightness":70,"main":true,"active":true},
            "C-3":{"id":3,"name":"Off","brightness":1,"main":false,"active":false}} done"#;
        let chosen = |cursor: &str| macos::choose(json, cursor).map(|d| (d.serial, d.brightness, d.adaptive));
        assert_eq!(chosen("Serial: A-1\n"), Ok(("A-1".into(), 40, true)));
        assert_eq!(chosen("C-3"), Ok(("B-2".into(), 70, false)));
        assert!(macos::choose("{}", "").is_err() && macos::choose("no json", "").is_err());
    }
}
