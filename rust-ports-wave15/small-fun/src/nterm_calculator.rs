//! N-Term Grade Calculator: Dutch exam grades from points, with the official CvTE formula.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View};

const PAGE: usize = 100;
const MAX_POINTS: i64 = 500;
/// The N-term in tenths, from 0.0 to 2.5.
const N_TENTHS: std::ops::RangeInclusive<i64> = 0..=25;

/// The grade in tenths for a score, a maximum and an N-term in tenths.
///
/// The main line is 9 * score / max + N. Above N = 1 two border lines cap the grade, below it two
/// lines support it. Everything is multiplied by 10 * max, so the arithmetic is exact.
fn grade(score: i64, max: i64, n: i64) -> i64 {
    let main = 90 * score + n * max;
    let from_bottom = |slope: i64| 10 * max + 90 * score * slope / 2;
    let from_top = |slope: i64| 100 * max - 90 * (max - score) * slope / 2;
    let scaled = match n {
        11.. => main.min(from_bottom(4)).min(from_top(1)),
        10 => main,
        _ => main.max(from_bottom(1)).max(from_top(4)),
    };
    ((2 * scaled + max).div_euclid(2 * max)).clamp(10, 100)
}

fn tenths(value: i64) -> String {
    format!("{}.{}", value / 10, value % 10)
}

fn colour(grade: i64) -> &'static str {
    match grade {
        55.. => "green",
        45..=54 => "orange",
        _ => "red",
    }
}

/// Digits only, so that 75.5 is refused and not cut to 75.
fn whole(text: &str, range: std::ops::RangeInclusive<i64>) -> Result<i64, String> {
    let text = text.trim();
    let number = if text.bytes().all(|b| b.is_ascii_digit()) { text.parse().ok() } else { None };
    number
        .filter(|n| range.contains(n))
        .ok_or_else(|| format!("Enter a whole number from {} to {}", range.start(), range.end()))
}

struct Table {
    /// One row per number of points, or else one row per N-term.
    by_points: bool,
    max: i64,
    n: i64,
    points: i64,
}

impl Table {
    fn read(state: &Value) -> Self {
        let table = &state["table"];
        let number = |key: &str, other: i64| table[key].as_i64().unwrap_or(other);
        let max = number("max", 100).clamp(1, MAX_POINTS);
        Table {
            by_points: table["byPoints"] != false,
            max,
            n: number("n", 10).clamp(*N_TENTHS.start(), *N_TENTHS.end()),
            points: number("points", 0).clamp(0, max),
        }
    }

    fn write(&self, state: &mut Value) {
        state["table"] = json!({"byPoints": self.by_points, "max": self.max, "n": self.n, "points": self.points});
    }

    /// The row numbers with their grades.
    fn rows(&self) -> Vec<(i64, i64)> {
        if self.by_points {
            (0..=self.max).map(|points| (points, grade(points, self.max, self.n))).collect()
        } else {
            N_TENTHS.map(|n| (n, grade(self.points, self.max, n))).collect()
        }
    }

    fn csv(&self) -> String {
        let head = if self.by_points { "Points,Grade" } else { "N-Term,Grade" };
        let line = |(key, grade): &(i64, i64)| {
            let key = if self.by_points { key.to_string() } else { tenths(*key) };
            format!("{key},{}", tenths(*grade))
        };
        std::iter::once(head.to_owned()).chain(self.rows().iter().map(line)).collect::<Vec<_>>().join("\n")
    }

    /// The first row to show for what was typed in the search field.
    fn jump(&self, typed: &str) -> i64 {
        if self.by_points {
            let digits: String = typed.chars().filter(char::is_ascii_digit).take(6).collect();
            return digits.parse().unwrap_or(0).clamp(0, self.max);
        }
        let number = typed.trim().replace(',', ".").parse::<f64>().unwrap_or(0.0);
        if number.is_finite() { ((number * 10.0).round() as i64).clamp(*N_TENTHS.start(), *N_TENTHS.end()) } else { 0 }
    }
}

fn table_view(state: &mut Value) -> Value {
    let table = Table::read(state);
    let mut view = View::default();
    let csv = view.action("Copy Table as CSV", "csv", Value::Null);
    let changed = if table.by_points { "N-Term" } else { "Points" };
    let steps = [("Increase", 1, "up"), ("Decrease", -1, "down")].map(|(word, by, key)| {
        kit::keyed(&mut view, &format!("{word} {changed}"), ("step", json!(by)), &["cmd", "shift"], key)
    });
    let change = view.action("Change Maximum Points", "max", Value::Null);
    let back = view.callback("back", Value::Null);

    let start = table.jump(ui::text(state, "typed"));
    let limit = state["limit"].as_u64().map_or(PAGE, |n| n as usize);
    let all = table.rows();
    let total = all.len();
    let (before, after): (Vec<_>, Vec<_>) = all.into_iter().partition(|(key, _)| *key < start);
    let mut item = |(key, grade): (i64, i64)| {
        let title = match (table.by_points, key) {
            (true, 1) => "1 point".into(),
            (true, points) => format!("{points} points"),
            _ => format!("N = {}", tenths(key)),
        };
        let mut actions = vec![csv.clone(), view.action("Copy This Grade", "copy", tenths(grade))];
        actions.extend(steps.iter().cloned());
        actions.push(change.clone());
        let mut row = ui::list_item(&key.to_string(), &title, "", None, actions);
        row["props"]["icon"] = json!({"source": "Circle", "tintColor": colour(grade)});
        row["props"]["accessories"] = json!([{"tag": {"value": tenths(grade), "color": colour(grade)}}]);
        row
    };
    let shown_first: Vec<_> = after.into_iter().take(limit).map(&mut item).collect();
    let left = limit - shown_first.len();
    let shown_later: Vec<_> = before.into_iter().take(left).map(&mut item).collect();

    let percent = (200 * table.points + table.max) / (2 * table.max);
    let heading = if table.by_points {
        format!("N-term {} · maximum {} points", tenths(table.n), table.max)
    } else {
        format!("{} of {} points ({percent}%)", table.points, table.max)
    };
    let mut sections = vec![ui::section(&heading, shown_first)];
    if !shown_later.is_empty() {
        sections.push(ui::section("Lower values", shown_later));
    }
    let props = json!({
        "searchBarPlaceholder": if table.by_points { "Type points to jump to" } else { "Type an N-term to jump to" },
        "__hasServerSearch": true,
        "filtering": false,
        "pagination": {"hasMore": total > limit, "pageSize": PAGE},
        "backActionId": back,
    });
    let title = if table.by_points { "Points to Grade" } else { "N-Term to Grade" };
    view.finish(state, title, ui::node("List", props, sections))
}

fn field(id: &str, title: &str, value: &Value, error: &Value) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": value});
    if error.is_string() {
        props["error"] = error.clone();
    }
    ui::node("Form.TextField", props, vec![])
}

fn dropdown(id: &str, title: &str, value: &Value, options: &[(String, String)]) -> Value {
    let options = options
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), options)
}

fn form_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let make = view.submit("Generate Table", "make", Value::Null);
    let (typed, errors) = (&state["form"], &state["errors"]);
    let modes = [
        ("nterm".to_owned(), "One N-term, all points".to_owned()),
        ("punten".to_owned(), "One score, all N-terms".to_owned()),
    ];
    let terms: Vec<_> = N_TENTHS.map(|n| (tenths(n), tenths(n))).collect();
    let fields = vec![
        field("maxPunten", "Maximum Points", &typed["maxPunten"], &errors["maxPunten"]),
        dropdown("modus", "Table", &typed["modus"], &modes),
        ui::node("Form.Separator", json!({}), vec![]),
        dropdown("nTerm", "N-Term", &typed["nTerm"], &terms),
        kit::description("", "Used for one N-term. Below 1 is stricter, above 1 is milder."),
        field("behaaldePunten", "Points Scored", &typed["behaaldePunten"], &errors["behaaldePunten"]),
        kit::description("", "Used for one score."),
    ];
    let root = ui::node("Form", json!({"actionIds": [make]}), fields);
    view.finish(state, "N-Term Grade Calculator", root)
}

fn max_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let save = view.submit("Change Maximum", "save-max", Value::Null);
    let back = view.callback("back", Value::Null);
    let value = match &state["newMax"] {
        Value::String(typed) => json!(typed),
        _ => json!(Table::read(state).max.to_string()),
    };
    let fields = vec![field("maxPunten", "Maximum Points", &value, &state["errors"]["maxPunten"])];
    let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
    view.finish(state, "Change Maximum Points", root)
}

fn show(state: &mut Value) -> Value {
    match ui::text(state, "screen") {
        "table" => table_view(state),
        "max" => max_view(state),
        _ => form_view(state),
    }
}

/// Reads the first form. Mistakes are shown at their fields.
fn make(values: &Value, state: &mut Value) {
    for key in ["maxPunten", "modus", "nTerm", "behaaldePunten"] {
        if let Some(typed) = values[key].as_str() {
            state["form"][key] = json!(ui::clean_line(typed, 100));
        }
    }
    let form = &state["form"];
    let by_points = form["modus"] != "punten";
    let max = whole(ui::text(form, "maxPunten"), 1..=MAX_POINTS);
    let points = if by_points { Ok(0) } else { whole(ui::text(form, "behaaldePunten"), 0..=*max.as_ref().unwrap_or(&MAX_POINTS)) };
    let n = (*N_TENTHS.start()..=*N_TENTHS.end()).find(|n| form["nTerm"] == tenths(*n)).unwrap_or(10);
    match (max, points) {
        (Ok(max), Ok(points)) => {
            Table { by_points, max, n, points }.write(state);
            state["errors"] = Value::Null;
            state["limit"] = json!(PAGE);
            state["screen"] = json!("table");
        }
        (max, points) => state["errors"] = json!({"maxPunten": max.err(), "behaaldePunten": points.err()}),
    }
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let mut table = Table::read(state);
    match verb {
        "make" => make(&payload["formValues"], state),
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Grade copied").await,
        "csv" => return ui::copy_text(ctx, &table.csv(), "Table copied as CSV").await,
        "step" => {
            let by = data.as_i64().unwrap_or(0);
            let now = if table.by_points {
                table.n = (table.n + by).clamp(*N_TENTHS.start(), *N_TENTHS.end());
                format!("N-term {}", tenths(table.n))
            } else {
                table.points = (table.points + by).clamp(0, table.max);
                format!("{} points", table.points)
            };
            table.write(state);
            return Ok(kit::with_notice(show(state), &now, true));
        }
        "max" => {
            state["screen"] = json!("max");
            state["newMax"] = Value::Null;
            state["errors"] = Value::Null;
        }
        "save-max" => {
            let typed = ui::text(&payload["formValues"], "maxPunten");
            match whole(typed, 1..=MAX_POINTS) {
                Ok(max) => {
                    table.max = max;
                    table.points = table.points.min(max);
                    table.write(state);
                    state["screen"] = json!("table");
                    state["limit"] = json!(PAGE);
                    return Ok(kit::with_notice(show(state), &format!("Maximum {max} points"), true));
                }
                Err(reason) => {
                    state["newMax"] = json!(ui::clean_line(typed, 100));
                    state["errors"] = json!({"maxPunten": reason});
                }
            }
        }
        "back" => {
            let from_max = state["screen"] == "max";
            state["screen"] = json!(if from_max { "table" } else { "form" });
            state["errors"] = Value::Null;
        }
        _ => {}
    }
    Ok(show(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({
                "screen": "form",
                "form": {"maxPunten": "100", "modus": "nterm", "nTerm": "1.0", "behaaldePunten": "50"},
            });
            Ok(show(state))
        }
        "extension:search-text-changed" if state["screen"] == "table" => {
            state["typed"] = json!(ui::clean_line(ui::text(payload, "searchText"), 100));
            state["limit"] = json!(PAGE);
            Ok(show(state))
        }
        "extension:load-more" if state["screen"] == "table" => {
            let limit = state["limit"].as_u64().unwrap_or(0) + PAGE as u64;
            state["limit"] = json!(limit.min(MAX_POINTS as u64 + 1));
            Ok(show(state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, &verb, &data, payload, state).await,
            None => Ok(show(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades_follow_the_main_line_and_the_borders() {
        // N = 1: 9 * 50 / 100 + 1 = 5.5.
        assert_eq!(grade(50, 100, 10), 55);
        assert_eq!((grade(0, 75, 10), grade(75, 75, 10)), (10, 100));
        // N = 2: the main line gives 6.5; near the ends the borders win.
        assert_eq!(grade(50, 100, 20), 65);
        assert_eq!(grade(2, 100, 20), 14); // 1 + 2 * 9/100 * 2 = 1.36
        assert_eq!(grade(98, 100, 20), 99); // 10 - 2 * 9/100 / 2 = 9.91
        // N = 0: the main line gives 4.5; near the ends the borders support the grade.
        assert_eq!(grade(50, 100, 0), 45);
        assert_eq!(grade(10, 100, 0), 15); // 1 + 10 * 9/100 / 2 = 1.45, rounded up
        assert_eq!(grade(97, 100, 0), 95); // 10 - 3 * 9/100 * 2 = 9.46
    }

    #[test]
    fn every_grade_is_in_range_and_never_falls_with_more_points() {
        for max in [1, 7, 75, 500] {
            for n in N_TENTHS {
                let grades: Vec<_> = (0..=max).map(|points| grade(points, max, n)).collect();
                assert_eq!((grades.first(), grades.last()), (Some(&10), Some(&100)), "max {max}, n {n}");
                assert!(grades.windows(2).all(|pair| pair[0] <= pair[1]));
            }
        }
    }

    #[test]
    fn input_is_strict() {
        assert_eq!(whole(" 75 ", 1..=500), Ok(75));
        for bad in ["", "75.5", "75abc", "-1", "0", "501", "٧٥", "99999999999999999999"] {
            assert!(whole(bad, 1..=500).is_err(), "{bad}");
        }
    }

    #[test]
    fn jumps_go_to_the_nearest_row() {
        let mut table = Table { by_points: true, max: 80, n: 10, points: 0 };
        assert_eq!(["", "40", "40 pt", "9999999999", "балл"].map(|t| table.jump(t)), [0, 40, 40, 80, 0]);
        table.by_points = false;
        assert_eq!(["", "1,2", "0.94", "7", "-3", "nan", "x"].map(|t| table.jump(t)), [0, 12, 9, 25, 0, 0, 0]);
    }

    #[test]
    fn csv_has_every_row() {
        let table = Table { by_points: true, max: 2, n: 10, points: 0 };
        assert_eq!(table.csv(), "Points,Grade\n0,1.0\n1,5.5\n2,10.0");
        let table = Table { by_points: false, max: 2, n: 10, points: 1 };
        assert_eq!(table.csv().lines().count(), 27);
        assert!(table.csv().contains("\n1.0,5.5\n"));
    }
}
