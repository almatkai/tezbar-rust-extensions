//! Guitar Chords: fingerings from the open chords-db collection, drawn as small diagrams here.
//! The collection is loaded once and kept, so the extension works offline afterwards.
use crate::shared::{self, Step};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    fmt::Write,
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SOURCE: &str = "https://raw.githubusercontent.com/tombatossals/chords-db/master/lib/guitar.json";
const STORE: &str = "chords";
const ROWS: usize = 100;

/// The name in the collection, the shown name, and the other spelling.
const KEYS: [(&str, &str, &str); 12] = [
    ("C", "C", ""),
    ("Csharp", "C#", "Db"),
    ("D", "D", ""),
    ("Eb", "D#", "Eb"),
    ("E", "E", ""),
    ("F", "F", ""),
    ("Fsharp", "F#", "Gb"),
    ("G", "G", ""),
    ("Ab", "G#", "Ab"),
    ("A", "A", ""),
    ("Bb", "A#", "Bb"),
    ("B", "B", ""),
];

// ---- The collection ----

/// Checks the downloaded file and keeps only what the diagrams need.
fn collection(raw: &Value) -> Result<Value, String> {
    let mut out = json!({});
    for (key, ..) in KEYS {
        let chords: Vec<Value> = shared::list(&raw["chords"][key])
            .iter()
            .filter_map(|chord| {
                let suffix = chord["suffix"].as_str().filter(|s| !s.is_empty() && s.len() <= 20 && s.is_ascii())?;
                let positions: Vec<Value> = shared::list(&chord["positions"])
                    .iter()
                    .take(12)
                    .filter_map(Position::read)
                    .map(|p| json!({"frets": p.frets, "fingers": p.fingers, "barres": p.barres, "baseFret": p.base}))
                    .collect();
                (!positions.is_empty()).then(|| json!({"suffix": suffix, "positions": positions}))
            })
            .collect();
        if chords.is_empty() {
            return Err("The chord collection could not be read".into());
        }
        out[key] = Value::Array(chords);
    }
    Ok(out)
}

async fn chords(ctx: &ExtensionContext, fresh: bool) -> Result<Arc<Value>, String> {
    static LOADED: Mutex<Option<Arc<Value>>> = Mutex::new(None);
    let known = LOADED.lock().ok().and_then(|loaded| loaded.clone());
    if let Some(known) = known.filter(|_| !fresh) {
        return Ok(known);
    }
    let saved = if fresh { Value::Null } else { sdk::read_store(ctx, STORE).await.unwrap_or_default() };
    let data = if saved["C"].is_array() {
        saved
    } else {
        let data = collection(&shared::open_access("GitHub", web::Request::get(SOURCE).send().await?)?.json()?)?;
        let copy = data.clone();
        // A full disk only means that the next start loads it again.
        let _ = sdk::update_store(ctx, STORE, move |store| {
            *store = copy;
            Ok(())
        })
        .await;
        data
    };
    let data = Arc::new(data);
    if let Ok(mut loaded) = LOADED.lock() {
        *loaded = Some(data.clone());
    }
    Ok(data)
}

/// "c#", "Db", "CSHARP" and "C♯" are the same key.
fn find_key(typed: &str) -> Option<(&'static str, &'static str)> {
    let typed = typed.trim().replace('♯', "#").replace('♭', "b").to_lowercase().replace("sharp", "#").replace("flat", "b").replace(' ', "");
    KEYS.iter().find(|(_, name, other)| typed == name.to_lowercase() || (!other.is_empty() && typed == other.to_lowercase())).map(|(key, name, _)| (*key, *name))
}

fn find_chord<'a>(data: &'a Value, key: &str, suffix: &str) -> Option<&'a Value> {
    let typed = suffix.trim().replace('♯', "#").replace('♭', "b").to_lowercase();
    let suffix = match typed.as_str() {
        "" | "maj" | "dur" => "major",
        "m" | "min" | "moll" => "minor",
        other => other,
    };
    shared::list(&data[key]).iter().find(|chord| ui::text(chord, "suffix").to_lowercase() == suffix)
}

/// "C" with "major" is shown as "C major", with "7b5" as "C7b5".
fn named(key: &str, suffix: &str) -> String {
    if matches!(suffix, "major" | "minor") { format!("{key} {suffix}") } else { format!("{key}{suffix}") }
}

// ---- The diagram ----

#[derive(Debug, PartialEq)]
struct Position {
    /// Per string from the lowest: -1 muted, 0 open, otherwise counted from `base`.
    frets: Vec<i64>,
    fingers: Vec<i64>,
    barres: Vec<i64>,
    base: i64,
}

impl Position {
    fn read(raw: &Value) -> Option<Self> {
        let numbers = |name: &str| shared::list(&raw[name]).iter().filter_map(shared::int).collect::<Vec<i64>>();
        let (frets, mut fingers) = (numbers("frets"), numbers("fingers"));
        fingers.resize(6, 0);
        let sound = frets.len() == 6 && frets.iter().all(|fret| (-1..=9).contains(fret));
        let base = shared::int(&raw["baseFret"]).unwrap_or(1).clamp(1, 24);
        sound.then(|| Self { frets, fingers, barres: numbers("barres"), base })
    }

    /// "x 3 2 0 1 0", with the real fret numbers.
    fn tab(&self) -> String {
        let real = |fret: &i64| match fret {
            -1 => "x".to_owned(),
            0 => "0".to_owned(),
            fret => (fret + self.base - 1).to_string(),
        };
        self.frets.iter().map(real).collect::<Vec<_>>().join(" ")
    }
}

/// A number as line strokes, so that the picture needs no font. `x` and `y` are its middle.
fn digits(number: i64, x: f64, y: f64, size: f64) -> String {
    // Which of the seven strokes each digit has, as on a pocket calculator.
    const STROKES: [&str; 10] = ["abcdef", "bc", "abged", "abgcd", "fgbc", "afgcd", "afgedc", "abc", "abcdefg", "gfabcd"];
    let text = number.to_string();
    let (wide, step) = (size * 0.5, size * 0.8);
    let mut path = String::new();
    let mut left = x - (step * (text.len() as f64 - 1.0) + wide) / 2.0;
    for digit in text.bytes().filter(u8::is_ascii_digit) {
        let (right, top, bottom) = (left + wide, y - size / 2.0, y + size / 2.0);
        for stroke in STROKES[usize::from(digit - b'0')].chars() {
            let (x1, y1, x2, y2) = match stroke {
                'a' => (left, top, right, top),
                'b' => (right, top, right, y),
                'c' => (right, y, right, bottom),
                'd' => (left, bottom, right, bottom),
                'e' => (left, y, left, bottom),
                'f' => (left, top, left, y),
                _ => (left, y, right, y),
            };
            let _ = write!(path, "M{x1:.1} {y1:.1}L{x2:.1} {y2:.1}");
        }
        left += step;
    }
    path
}

fn draw(position: &Position) -> String {
    const LEFT: f64 = 45.0;
    const TOP: f64 = 45.0;
    const STRING: f64 = 28.0;
    const FRET: f64 = 34.0;
    let rows = position.frets.iter().copied().max().unwrap_or(0).max(4);
    let (right, bottom) = (LEFT + 5.0 * STRING, TOP + rows as f64 * FRET);
    let (width, height) = (right + 30.0, bottom + 20.0);
    let at = |string: usize| LEFT + string as f64 * STRING;
    let middle = |fret: i64| TOP + (fret as f64 - 0.5) * FRET;

    let mut grid = String::new();
    for fret in 0..=rows {
        let y = TOP + fret as f64 * FRET;
        let _ = write!(grid, "M{LEFT} {y}L{right} {y}");
    }
    for string in 0..6 {
        let _ = write!(grid, "M{} {TOP}L{} {bottom}", at(string), at(string));
    }
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\
         <rect width=\"{width}\" height=\"{height}\" rx=\"12\" fill=\"#ffffff\"/>\
         <path d=\"{grid}\" stroke=\"#555555\" stroke-width=\"1.5\" stroke-linecap=\"square\" fill=\"none\"/>"
    );
    if position.base == 1 {
        let _ = write!(out, "<path d=\"M{LEFT} {TOP}L{right} {TOP}\" stroke=\"#111111\" stroke-width=\"6\" stroke-linecap=\"square\"/>");
    } else {
        let _ = write!(out, "<path d=\"{}\" stroke=\"#111111\" stroke-width=\"2\" stroke-linecap=\"round\" fill=\"none\"/>", digits(position.base, 18.0, middle(1), 14.0));
    }
    for barre in &position.barres {
        let first = position.frets.iter().position(|fret| fret == barre);
        let last = position.frets.iter().rposition(|fret| fret == barre);
        if let (Some(first), Some(last)) = (first, last) {
            let y = middle(*barre);
            let _ = write!(out, "<path d=\"M{} {y}L{} {y}\" stroke=\"#111111\" stroke-width=\"20\" stroke-linecap=\"round\"/>", at(first), at(last));
        }
    }
    for (string, fret) in position.frets.iter().enumerate() {
        let x = at(string);
        let _ = match fret {
            -1 => write!(out, "<path d=\"M{} 20L{} 30M{} 30L{} 20\" stroke=\"#111111\" stroke-width=\"2\" stroke-linecap=\"round\"/>", x - 5.0, x + 5.0, x - 5.0, x + 5.0),
            0 => write!(out, "<circle cx=\"{x}\" cy=\"25\" r=\"5\" stroke=\"#111111\" stroke-width=\"2\" fill=\"none\"/>"),
            fret => {
                let y = middle(*fret);
                let _ = write!(out, "<circle cx=\"{x}\" cy=\"{y}\" r=\"11\" fill=\"#111111\"/>");
                match position.fingers.get(string).filter(|finger| (1..=5).contains(*finger)) {
                    Some(finger) => write!(out, "<path d=\"{}\" stroke=\"#ffffff\" stroke-width=\"1.8\" stroke-linecap=\"round\" fill=\"none\"/>", digits(*finger, x, y, 10.0)),
                    None => Ok(()),
                }
            }
        };
    }
    out.push_str("</svg>");
    out
}

// ---- Screens ----

fn chord_screen(state: &mut Value, data: &Value) -> CoreResult {
    let screen = shared::top(state);
    let (typed_key, typed_suffix) = (shared::show(&screen["key"]), shared::show(&screen["suffix"]));
    let mut view = ui::View::default();
    let found = find_key(&typed_key).and_then(|(key, name)| Some((name, find_chord(data, key, &typed_suffix)?)));
    let Some((name, chord)) = found else {
        let text = format!(
            "# Chord not found\n\nThere is no chord “{} {}” in the collection.\n\nExamples that work:\n\n- key `C`, suffix `major`\n- key `D`, suffix `dim7`\n- key `F#`, suffix `7b5`\n- key `A`, suffix `m/E`\n\nThe command **Search Chords** lists all of them.",
            ui::escape_markdown(&shared::clip(&typed_key, 30)),
            ui::escape_markdown(&shared::clip(&typed_suffix, 30))
        );
        return Ok(shared::finish(state, view, "Chord Not Found", shared::detail(&text, vec![], &[])));
    };
    let title = named(name, ui::text(chord, "suffix"));
    let positions: Vec<Position> = shared::list(&chord["positions"]).iter().filter_map(Position::read).collect();
    let mut text = format!("# {}\n\n", ui::escape_markdown(&title));
    let mut actions = vec![];
    for (index, position) in positions.iter().enumerate() {
        let picture = draw(position);
        let _ = write!(text, "**Position {}** · `{}`\n\n![](data:image/svg+xml;base64,{})\n\n", index + 1, position.tab(), STANDARD.encode(&picture));
        actions.push(view.action(&format!("Copy Position {} as SVG", index + 1), "copy", picture));
    }
    let frets = positions.iter().map(Position::tab).collect::<Vec<_>>().join("\n");
    actions.push(view.action("Copy Fret Numbers", "copy", frets));
    Ok(shared::finish(state, view, &title, shared::detail(&text, vec![], &actions)))
}

fn list_screen(state: &mut Value, data: &Value) -> CoreResult {
    let (screen, query) = (shared::top(state), shared::query(state));
    let chosen = ui::text(&screen, "key").to_owned();
    let mut view = ui::View::default();
    let size = |key: &str| shared::list(&data[key]).len();
    let all: usize = KEYS.iter().map(|(key, ..)| size(key)).sum();
    let mut options = vec![(String::new(), format!("All Keys ({all})"))];
    options.extend(KEYS.iter().map(|(key, name, _)| ((*key).to_owned(), format!("{name} ({})", size(key)))));
    let options: Vec<(&str, &str)> = options.iter().map(|(value, title)| (value.as_str(), title.as_str())).collect();
    let menu = shared::menu(&mut view, "Chord Key", &chosen, "set", json!({"$": "key", "pages": 1}), &options);
    let wanted = query.to_lowercase().replace('♯', "#").replace('♭', "b");
    let mut found = vec![];
    for (key, name, other) in KEYS.iter().filter(|(key, ..)| chosen.is_empty() || chosen == *key) {
        for chord in shared::list(&data[*key]) {
            let suffix = ui::text(chord, "suffix");
            let title = named(name, suffix);
            // "c major", "C7", "Eb m7" and "ebm7" all find their chord.
            let names = [title.clone(), format!("{name}{suffix}"), if other.is_empty() { String::new() } else { format!("{other}{suffix}") }];
            let hit = |word: &str| names.iter().any(|name| name.to_lowercase().contains(word));
            if hit(&wanted.replace(' ', "")) || wanted.split_whitespace().all(hit) {
                found.push((key, suffix, title, shared::list(&chord["positions"]).len()));
            }
        }
    }
    let shown = ROWS.saturating_mul(usize::try_from(shared::wanted(state)).unwrap_or(1));
    let more = found.len() > shown;
    let mut rows = vec![];
    for (key, suffix, title, positions) in found.into_iter().take(shown) {
        let actions = [view.action("View Chord", "push", json!({"screen": "chord", "key": key, "suffix": suffix})), view.action("Copy Name", "copy", title.as_str())];
        rows.push(shared::row(&format!("{key}-{suffix}"), &title, "", "🎸", &[shared::count(positions as i64, "position")], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No chords found", "Try a name such as C#m7 or G7", &[], Some(menu)));
    }
    let props = json!({"searchBarPlaceholder": "Chord name", "searchBarAccessory": menu, "pagination": {"hasMore": more}});
    Ok(shared::finish(state, view, "Search Chords", ui::node("List", props, rows)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let typed = &payload["argumentValues"];
    let root = if command == "chords-quickfind" {
        json!({"screen": "chord", "key": typed["chordKey"], "suffix": typed["chordSuffix"]})
    } else {
        json!({"screen": "list", "q": "", "key": ""})
    };
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
        Step::Done(reply) => return Ok(reply),
    };
    match chords(ctx, fresh).await {
        Ok(data) if shared::top(state)["screen"] == "chord" => chord_screen(state, &data),
        Ok(data) => list_screen(state, &data),
        Err(reason) => Ok(shared::failed(state, "Could not load the chords", &reason, "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        let c = json!({"frets": [-1, 3, 2, 0, 1, 0], "fingers": [0, 3, 2, 0, 1, 0], "barres": [], "baseFret": 1});
        let barre = json!({"frets": [1, 3, 3, 2, 1, 1], "fingers": [1, 3, 4, 2, 1, 1], "barres": [1], "baseFret": 13});
        let chords = json!([{"suffix": "major", "positions": [c, barre]}, {"suffix": "m9/Eb", "positions": [c]}, {"suffix": "", "positions": [c]},
            {"suffix": "broken", "positions": [{"frets": [1, 2]}, {"frets": [0, 0, 0, 0, 0, 99]}]}]);
        json!({"chords": KEYS.iter().map(|(key, ..)| ((*key).to_owned(), chords.clone())).collect::<serde_json::Map<_, _>>()})
    }

    #[test]
    fn keys_and_suffixes_are_forgiving() {
        for (typed, key) in [("C", "C"), ("c#", "Csharp"), ("CSHARP", "Csharp"), ("Db", "Csharp"), ("D#", "Eb"), ("e♭", "Eb"), ("A flat", "Ab"), (" bb ", "Bb"), ("b", "B")] {
            assert_eq!(find_key(typed).map(|(key, _)| key), Some(key), "{typed}");
        }
        for typed in ["", "H", "до", "C##", "🎸"] {
            assert_eq!(find_key(typed), None, "{typed}");
        }
        let data = collection(&sample()).unwrap();
        for (typed, suffix) in [("major", "major"), ("", "major"), ("MAJ", "major"), ("M9/EB", "m9/Eb")] {
            assert_eq!(find_chord(&data, "C", typed).unwrap()["suffix"], suffix);
        }
        assert!(find_chord(&data, "C", "nope").is_none() && find_chord(&data, "X", "major").is_none());
    }

    #[test]
    fn broken_parts_of_the_collection_are_left_out() {
        let data = collection(&sample()).unwrap();
        assert_eq!(data["C"].as_array().map(Vec::len), Some(2));
        assert!(collection(&json!({})).is_err() && collection(&json!({"chords": {"C": []}})).is_err());
    }

    #[test]
    fn a_diagram_shows_every_string() {
        let data = collection(&sample()).unwrap();
        let read = |index: usize| Position::read(&data["C"][0]["positions"][index]).unwrap();
        assert_eq!((read(0).tab().as_str(), read(1).tab().as_str()), ("x 3 2 0 1 0", "13 15 15 14 13 13"));
        let open = draw(&read(0));
        assert_eq!((open.matches("<circle").count(), open.matches("r=\"5\"").count()), (5, 2));
        assert!(open.contains("stroke-width=\"6\"") && !open.contains("stroke-width=\"20\""));
        let barre = draw(&read(1));
        assert_eq!((barre.matches("r=\"11\"").count(), barre.matches("stroke-width=\"20\"").count()), (6, 1));
        assert!(open.ends_with("</svg>") && !open.contains("NaN"));
        assert_eq!(digits(1, 0.0, 0.0, 10.0).matches('M').count(), 2);
        assert_eq!(digits(18, 0.0, 0.0, 10.0).matches('M').count(), 9);
    }
}
