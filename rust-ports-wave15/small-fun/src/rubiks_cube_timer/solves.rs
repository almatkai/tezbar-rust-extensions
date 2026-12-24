//! Saved solves: averages, scrambles and the csTimer file format.
use crate::random::{self, Source};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// csTimer writes this instead of a penalty time when a solve does not count.
pub const DNF: i64 = -1;
/// More is not a real history, and would make every change slow.
pub const MAX_SOLVES: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Solve {
    /// Milliseconds without a penalty.
    pub time: u64,
    pub scramble: String,
    /// Seconds since 1970.
    pub date: i64,
    /// Milliseconds to add, or `DNF`.
    pub penalty: i64,
    pub size: String,
}

impl Solve {
    /// The time that counts. `None` is a DNF.
    pub fn result(&self) -> Option<u64> {
        u64::try_from(self.penalty).ok().map(|extra| self.time.saturating_add(extra))
    }

    /// Whether a lower limit in milliseconds keeps this solve. A DNF is always kept.
    fn at_least(&self, limit: u64) -> bool {
        self.result().is_none_or(|time| time >= limit)
    }
}

pub fn read(stored: &Value) -> Vec<Solve> {
    let entries = stored["solves"].as_array().into_iter().flatten();
    entries.filter_map(|entry| Solve::deserialize(entry).ok()).collect()
}

/// `9.87`, `1:05.30` or `DNF`.
pub fn clock(time: Option<u64>) -> String {
    let Some(time) = time else { return "DNF".into() };
    // Rounding comes first, so that 59.999 becomes 1:00.00.
    let hundredths = time.saturating_add(5) / 10;
    let (minutes, rest) = (hundredths / 6000, hundredths % 6000);
    if minutes > 0 {
        format!("{minutes}:{:02}.{:02}", rest / 100, rest % 100)
    } else {
        format!("{}.{:02}", rest / 100, rest % 100)
    }
}

/// The mean of the latest `count` results without the best and the worst one. The outer `None`
/// means too few solves, the inner one a DNF.
fn average(results: &[Option<u64>], count: usize) -> Option<Option<u64>> {
    let mut latest = results.get(..count)?.to_vec();
    latest.sort_by_key(|time| time.unwrap_or(u64::MAX));
    let middle = latest.get(1..count.checked_sub(1)?)?;
    let sum: Option<u64> = middle.iter().try_fold(0u64, |sum, time| sum.checked_add((*time)?));
    let many = middle.len() as u64;
    Some(sum.map(|sum| (sum + many / 2) / many))
}

/// One line about the solves, which are in order from new to old.
pub fn summary(solves: &[Solve]) -> String {
    if solves.is_empty() {
        return "No saved solves yet".into();
    }
    let results: Vec<_> = solves.iter().map(Solve::result).collect();
    let show = |time: Option<Option<u64>>| time.map_or_else(|| "–".into(), clock);
    let best = results.iter().flatten().min().map(|time| Some(*time));
    let count = if solves.len() == 1 { "1 solve".into() } else { format!("{} solves", solves.len()) };
    format!(
        "**Best** {} · **Ao5** {} · **Ao12** {} · {count}",
        show(best),
        show(average(&results, 5)),
        show(average(&results, 12)),
    )
}

/// Random face turns. The same face never follows itself, and no more than two turns in a row
/// share an axis, because a third one could be merged with the first.
pub fn scramble(size: &str, random: Source) -> Result<String, String> {
    // A 2x2 has no centres, so turning one of two opposite faces is enough.
    let (faces, length): (&[(char, u8)], usize) = if size == "2x2" {
        (&[('R', 0), ('U', 1), ('F', 2)], 9)
    } else {
        (&[('R', 0), ('L', 0), ('U', 1), ('D', 1), ('F', 2), ('B', 2)], 20)
    };
    let mut turns: Vec<(char, u8)> = vec![];
    let mut out = vec![];
    while turns.len() < length {
        let allowed: Vec<_> = faces
            .iter()
            .filter(|(face, axis)| match turns[..] {
                [.., (_, older), (last, newer)] => last != *face && !(older == *axis && newer == *axis),
                [(last, _)] => last != *face,
                [] => true,
            })
            .collect();
        let turn = **random::pick(&allowed, random)?;
        turns.push(turn);
        out.push(format!("{}{}", turn.0, random::pick(&["", "'", "2"], random)?));
    }
    Ok(out.join(" "))
}

/// A file that csTimer can import: fifteen sessions, with all solves in the first one.
pub fn export(solves: &[Solve]) -> String {
    let mut oldest_first: Vec<_> = solves.iter().collect();
    oldest_first.sort_by_key(|solve| solve.date);
    let mut file = Map::new();
    let mut about = Map::new();
    for number in 1..=15 {
        let mut entry = json!({"name": number, "opt": {}, "rank": number});
        let mut times = vec![];
        if let (1, Some(first), Some(last)) = (number, oldest_first.first(), oldest_first.last()) {
            let count = oldest_first.len();
            let mean = oldest_first.iter().map(|solve| solve.time as f64).sum::<f64>() / count as f64;
            let failed = oldest_first.iter().filter(|solve| solve.result().is_none()).count();
            entry["stat"] = json!([count, failed, mean]);
            entry["date"] = json!([first.date, last.date]);
            times = oldest_first
                .iter()
                .map(|solve| json!([[solve.penalty, solve.time], solve.scramble, "", solve.date]))
                .collect();
        }
        file.insert(format!("session{number}"), json!(times));
        about.insert(number.to_string(), entry);
    }
    // csTimer keeps this part as JSON inside a string.
    file.insert("properties".into(), json!({"sessionData": Value::Object(about).to_string()}));
    Value::Object(file).to_string()
}

/// Reads the solves of every session in a csTimer file.
pub fn import(text: &str, size: &str, now: i64) -> Result<Vec<Solve>, String> {
    let wrong = "This is not a csTimer export file";
    let file: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| wrong)?;
    let sessions = file.as_object().ok_or(wrong)?.iter().filter(|(key, value)| {
        let number = key.strip_prefix("session").unwrap_or_default();
        value.is_array() && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
    });
    let mut found = false;
    let mut solves = vec![];
    for entry in sessions.flat_map(|(_, session)| {
        found = true;
        session.as_array().into_iter().flatten()
    }) {
        let number = |value: &Value| value.as_f64().filter(|n| n.abs() < 1e12).map(|n| n.round() as i64);
        let (Some(penalty), Some(time)) = (number(&entry[0][0]), number(&entry[0][1])) else { continue };
        let penalty = if penalty < 0 { DNF } else { penalty };
        if time < 0 || (time == 0 && penalty != DNF) {
            continue;
        }
        solves.push(Solve {
            time: time as u64,
            scramble: tezbar_port_kit::ui::clean_line(entry[1].as_str().unwrap_or_default(), 1000),
            date: number(&entry[3]).filter(|date| *date > 0).unwrap_or(now),
            penalty,
            size: size.to_owned(),
        });
    }
    if !found {
        return Err(wrong.into());
    }
    if solves.is_empty() {
        return Err("This csTimer file has no solves".into());
    }
    Ok(solves)
}

pub fn over(solves: &[Solve], limit: u64) -> Vec<Solve> {
    solves.iter().filter(|solve| solve.at_least(limit)).cloned().collect()
}

pub struct Import {
    /// Every solve of every cube after the import, from new to old.
    pub all: Vec<Solve>,
    pub added: usize,
    pub known: usize,
    /// Saved solves that the import removes.
    pub removed: usize,
    pub kept: usize,
}

/// Works out an import without changing anything. Solves of the other cube are never touched.
pub fn plan(saved: &[Solve], incoming: &[Solve], size: &str, replace: bool, limit: u64) -> Import {
    let (mine, others): (Vec<_>, Vec<_>) = saved.iter().cloned().partition(|solve| solve.size == size);
    let before = mine.len();
    let mut kept = if replace { vec![] } else { over(&mine, limit) };
    let mut result =
        Import { all: others, added: 0, known: 0, removed: before - kept.len(), kept: 0 };
    let mut seen: HashSet<_> = kept.iter().map(|solve| (solve.date, solve.time)).collect();
    for solve in incoming.iter().filter(|solve| solve.at_least(limit)) {
        if seen.insert((solve.date, solve.time)) {
            result.added += 1;
            kept.push(solve.clone());
        } else {
            result.known += 1;
        }
    }
    result.kept = kept.len();
    result.all.extend(kept);
    result.all.sort_by_key(|solve| std::cmp::Reverse(solve.date));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solve(time: u64, date: i64, penalty: i64) -> Solve {
        Solve { time, scramble: "R U".into(), date, penalty, size: "3x3".into() }
    }

    #[test]
    fn times_are_rounded_before_they_are_split() {
        for (time, text) in [(0, "0.00"), (9870, "9.87"), (59_994, "59.99"), (59_995, "1:00.00"), (65_300, "1:05.30")] {
            assert_eq!(clock(Some(time)), text);
        }
        assert_eq!(clock(None), "DNF");
        clock(Some(u64::MAX));
    }

    #[test]
    fn averages_drop_the_best_and_the_worst() {
        let five = [Some(10), Some(50), Some(20), Some(30), Some(1000), Some(7)];
        assert_eq!(average(&five, 5), Some(Some(33)));
        assert_eq!(average(&five, 12), None);
        assert_eq!(average(&[Some(10), None, Some(20), Some(30), Some(40)], 5), Some(Some(30)));
        assert_eq!(average(&[Some(10), None, None, Some(30), Some(40)], 5), Some(None));
        let line = summary(&[solve(9000, 3, 0), solve(8000, 2, 2000), solve(5000, 1, DNF)]);
        assert_eq!(line, "**Best** 9.00 · **Ao5** – · **Ao12** – · 3 solves");
    }

    #[test]
    fn scrambles_have_no_wasted_turns() {
        for (size, length, faces) in [("3x3", 20, "RLUDFB"), ("2x2", 9, "RUF")] {
            for _ in 0..200 {
                let text = scramble(size, &mut random::below).unwrap();
                let turns: Vec<char> = text.split(' ').map(|turn| turn.chars().next().unwrap()).collect();
                assert_eq!(turns.len(), length);
                assert!(turns.iter().all(|face| faces.contains(*face)));
                let axis = |face: char| "RLUDFB".find(face).unwrap() / 2;
                assert!(turns.windows(2).all(|pair| pair[0] != pair[1]), "{text}");
                assert!(!turns.windows(3).any(|t| axis(t[0]) == axis(t[1]) && axis(t[1]) == axis(t[2])), "{text}");
            }
        }
    }

    #[test]
    fn an_export_comes_back_the_same() {
        let solves = [solve(9000, 30, 0), solve(8000, 20, 2000), solve(5000, 10, DNF)];
        let text = export(&solves);
        let mut back = import(&text, "3x3", 0).unwrap();
        back.sort_by_key(|solve| -solve.date);
        assert_eq!(back, solves);
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["session1"][0], json!([[-1, 5000], "R U", "", 10]));
        let about: Value = serde_json::from_str(file["properties"]["sessionData"].as_str().unwrap()).unwrap();
        assert_eq!(about["1"]["date"], json!([10, 30]));
        assert_eq!(about["1"]["stat"][1], 1);
        assert_eq!(file["session15"], json!([]));
        assert!(import(&export(&[]), "3x3", 0).is_err());
    }

    #[test]
    fn broken_files_are_refused() {
        for text in ["", "[]", "{}", "{\"session1\": 5}", "{\"sessionX\": []}", "привет"] {
            assert!(import(text, "3x3", 0).is_err(), "{text}");
        }
        let text = r#"{"session2": [7, null, [], [[0, "x"], "R"], [[0, -5], "R"], [[0, 1234.4], null], [[0, 1e300], "R", "", 5]]}"#;
        let solves = import(text, "2x2", 99).unwrap();
        assert_eq!(solves, [Solve { time: 1234, scramble: "".into(), date: 99, penalty: 0, size: "2x2".into() }]);
    }

    #[test]
    fn an_import_leaves_the_other_cube_alone() {
        let mut other = solve(1, 1, 0);
        other.size = "2x2".into();
        let saved = [solve(9000, 30, 0), solve(500, 20, 0), other.clone()];
        let incoming = [solve(9000, 30, 0), solve(7000, 40, 0), solve(300, 50, 0)];
        let done = plan(&saved, &incoming, "3x3", false, 0);
        assert_eq!((done.added, done.known, done.removed, done.kept), (2, 1, 0, 4));
        assert_eq!(done.all.iter().map(|s| s.date).collect::<Vec<_>>(), [50, 40, 30, 20, 1]);
        let done = plan(&saved, &incoming, "3x3", false, 1000);
        assert_eq!((done.added, done.removed, done.kept), (1, 1, 2));
        let done = plan(&saved, &incoming, "3x3", true, 1000);
        assert_eq!((done.added, done.removed, done.kept), (2, 2, 2));
        assert!(done.all.contains(&other));
    }
}
