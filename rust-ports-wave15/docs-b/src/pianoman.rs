//! Pianoman: the chords on a root note, drawn on a keyboard.
//!
//! Chords are written as scale degrees; semitones, note names and inversions follow from them.
use crate::shared::{self, Fact};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const ROOTS: [&str; 17] = ["C", "C#", "Db", "D", "D#", "Eb", "E", "F", "F#", "Gb", "G", "G#", "Ab", "A", "A#", "Bb", "B"];
const LETTERS: [(char, i32); 7] = [('C', 0), ('D', 2), ('E', 4), ('F', 5), ('G', 7), ('A', 9), ('B', 11)];
const INTERVALS: [&str; 12] = ["root", "b2", "2", "b3", "3", "4", "b5", "5", "b6", "6", "b7", "7"];
const HIGHLIGHT: &str = "#ff6363";

/// Quality, symbols (the first is the usual one), name if it has a common one, degrees.
type Shape = (&'static str, &'static [&'static str], &'static str, &'static str);

const SHAPES: &[Shape] = &[
    ("Major", &["", "M"], "major", "1 3 5"),
    ("Minor", &["m", "min", "-"], "minor", "1 b3 5"),
    ("Diminished", &["dim", "°", "o"], "diminished", "1 b3 b5"),
    ("Augmented", &["aug", "+", "+5"], "augmented", "1 3 #5"),
    ("Suspended", &["sus2"], "suspended 2nd", "1 2 5"),
    ("Suspended", &["sus4"], "suspended 4th", "1 4 5"),
    ("Open", &["5"], "fifth", "1 5"),
    ("Major", &["7", "dom"], "dominant seventh", "1 3 5 b7"),
    ("Major", &["maj7", "M7", "ma7", "Maj7", "Δ"], "major seventh", "1 3 5 7"),
    ("Minor", &["m7", "min7", "mi7", "-7"], "minor seventh", "1 b3 5 b7"),
    ("Minor", &["mM7", "m/maj7", "m/ma7", "m/M7", "-Δ7", "mΔ"], "minor major seventh", "1 b3 5 7"),
    ("Diminished", &["dim7", "°7", "o7"], "diminished seventh", "1 b3 b5 bb7"),
    ("Diminished", &["m7b5", "h7", "ø7"], "half diminished seventh", "1 b3 b5 b7"),
    ("Augmented", &["7#5", "+7", "7aug", "aug7"], "augmented seventh", "1 3 #5 b7"),
    ("Augmented", &["maj7#5", "maj7+5"], "augmented major seventh", "1 3 #5 7"),
    ("Suspended", &["7sus4", "7sus"], "seventh suspended 4th", "1 4 5 b7"),
    ("Major", &["6", "add6", "M6"], "major sixth", "1 3 5 6"),
    ("Minor", &["m6", "min6"], "minor sixth", "1 b3 5 6"),
    ("Major", &["6/9", "69"], "sixth ninth", "1 3 5 6 9"),
    ("Minor", &["m6/9", "m69"], "minor sixth ninth", "1 b3 5 6 9"),
    ("Major", &["9"], "dominant ninth", "1 3 5 b7 9"),
    ("Major", &["maj9", "Δ9"], "major ninth", "1 3 5 7 9"),
    ("Minor", &["m9", "min9", "-9"], "minor ninth", "1 b3 5 b7 9"),
    ("Suspended", &["11"], "eleventh", "1 5 b7 9 11"),
    ("Minor", &["m11", "min11"], "minor eleventh", "1 b3 5 b7 9 11"),
    ("Major", &["13"], "dominant thirteenth", "1 3 5 b7 9 13"),
    ("Major", &["maj13", "Maj13", "Δ13"], "major thirteenth", "1 3 5 7 9 13"),
    ("Minor", &["m13", "min13"], "minor thirteenth", "1 b3 5 b7 9 13"),
    ("Major", &["add9", "2", "add2", "Madd9"], "added ninth", "1 3 5 9"),
    ("Minor", &["madd9"], "minor added ninth", "1 b3 5 9"),
    ("Minor", &["madd4"], "minor added fourth", "1 b3 4 5"),
    ("Suspended", &["sus24", "sus4add9"], "suspended 2nd and 4th", "1 2 4 5"),
    ("Suspended", &["4", "quartal"], "quartal", "1 4 b7 b10"),
    ("Major", &["maj7#11", "maj#4", "Δ#4", "Δ#11"], "lydian", "1 3 5 7 #11"),
    ("Major", &["7#11", "7#4"], "lydian dominant", "1 3 5 b7 #11"),
    ("Major", &["7b9"], "dominant flat ninth", "1 3 5 b7 b9"),
    ("Major", &["7#9"], "dominant sharp ninth", "1 3 5 b7 #9"),
    ("Major", &["alt7"], "altered", "1 3 b7 b9"),
    ("Suspended", &["b9sus", "phryg"], "phrygian", "1 4 5 b7 b9"),
    ("Major", &["Mb5"], "", "1 3 b5"),
    ("Major", &["Mb6"], "", "1 3 b6"),
    ("Augmented", &["m#5", "m+", "mb6"], "", "1 b3 #5"),
    ("Major", &["7b5"], "", "1 3 b5 b7"),
    ("Major", &["M7b5", "maj7b5"], "", "1 3 b5 7"),
    ("Major", &["M7b6", "maj7b6"], "", "1 3 b6 7"),
    ("Major", &["7b6"], "", "1 3 5 b6 b7"),
    ("Major", &["7no5"], "", "1 3 b7"),
    ("Major", &["7b13"], "", "1 3 b7 b13"),
    ("Minor", &["m7#5"], "", "1 b3 #5 b7"),
    ("Minor", &["mb6M7"], "", "1 b3 b6 7"),
    ("Minor", &["mMaj7b6"], "", "1 b3 5 b6 7"),
    ("Minor", &["mb6b9"], "", "1 b3 b6 b9"),
    ("Minor", &["m7add11", "m7add4"], "", "1 b3 5 b7 11"),
    ("Diminished", &["oM7"], "", "1 b3 b5 7"),
    ("Diminished", &["o7M7"], "", "1 b3 b5 bb7 7"),
    ("Major", &["Maddb9"], "", "1 3 5 b9"),
    ("Augmented", &["+add9", "M#5add9"], "", "1 3 #5 9"),
    ("Augmented", &["+add#9"], "", "1 3 #5 #9"),
    ("Major", &["M7add13"], "", "1 3 5 7 13"),
    ("Major", &["M7b9"], "", "1 3 5 7 b9"),
    ("Major", &["6#11", "M6#11", "M6b5", "6b5"], "", "1 3 5 6 #11"),
    ("Major", &["9b5"], "", "1 3 b5 b7 9"),
    ("Major", &["9no5"], "", "1 3 b7 9"),
    ("Major", &["9b13"], "", "1 3 b7 9 b13"),
    ("Major", &["M9b5", "maj9b5"], "", "1 3 b5 7 9"),
    ("Augmented", &["9#5", "9+"], "", "1 3 #5 b7 9"),
    ("Augmented", &["maj9#5", "Maj9#5"], "", "1 3 #5 7 9"),
    ("Minor", &["mMaj9", "-Maj9"], "", "1 b3 5 7 9"),
    ("Minor", &["mMaj9b6"], "", "1 b3 5 b6 7 9"),
    ("Minor", &["m9b5", "h9", "-9b5"], "", "1 b3 b5 b7 9"),
    ("Minor", &["m9#5"], "", "1 b3 #5 b7 9"),
    ("Major", &["9#11", "9+4", "9#4"], "", "1 3 5 b7 9 #11"),
    ("Major", &["maj9#11", "Δ9#11"], "", "1 3 5 7 9 #11"),
    ("Major", &["6/9#11", "69#11"], "", "1 3 5 6 9 #11"),
    ("Augmented", &["9#5#11"], "", "1 3 #5 b7 9 #11"),
    ("Major", &["9#11b13", "9b5b13"], "", "1 3 5 b7 9 #11 b13"),
    ("Augmented", &["7#5b9"], "", "1 3 #5 b7 b9"),
    ("Augmented", &["7#5#9", "7alt"], "", "1 3 #5 b7 #9"),
    ("Augmented", &["7#5b9#11"], "", "1 3 #5 b7 b9 #11"),
    ("Major", &["7b9#9"], "", "1 3 5 b7 b9 #9"),
    ("Major", &["7b9#11", "7b5b9"], "", "1 3 5 b7 b9 #11"),
    ("Major", &["7b9b13"], "", "1 3 5 b7 b9 b13"),
    ("Major", &["7b9#11b13", "7b9b13#11", "7b5b9b13"], "", "1 3 5 b7 b9 #11 b13"),
    ("Major", &["7#9#11", "7b5#9"], "", "1 3 5 b7 #9 #11"),
    ("Major", &["7#9b13"], "", "1 3 5 b7 #9 b13"),
    ("Major", &["7#9#11b13"], "", "1 3 5 b7 #9 #11 b13"),
    ("Major", &["7#11b13", "7b5b13"], "", "1 3 5 b7 #11 b13"),
    ("Major", &["maj7#9#11"], "", "1 3 5 7 #9 #11"),
    ("Suspended", &["11b9"], "", "1 5 b7 b9 11"),
    ("Minor", &["m11b5", "h11"], "", "1 b3 b5 b7 9 11"),
    ("Minor", &["m11#5", "m11A"], "", "1 b3 #5 b7 9 11"),
    ("Major", &["13b5"], "", "1 3 b5 b7 9 13"),
    ("Major", &["13no5"], "", "1 3 b7 9 13"),
    ("Major", &["13b9"], "", "1 3 5 b7 b9 13"),
    ("Major", &["13#9"], "", "1 3 5 b7 #9 13"),
    ("Major", &["13#11", "13+4", "13#4"], "", "1 3 5 b7 9 #11 13"),
    ("Major", &["13b9#11"], "", "1 3 5 b7 b9 #11 13"),
    ("Major", &["13#9#11"], "", "1 3 5 b7 #9 #11 13"),
    ("Major", &["maj13#11", "M13#11", "M13+4", "M13#4"], "", "1 3 5 7 9 #11 13"),
    ("Suspended", &["M7sus4", "maj7sus4"], "", "1 4 5 7"),
    ("Suspended", &["M9sus4", "maj9sus4"], "", "1 4 5 7 9"),
    ("Suspended", &["9sus4", "9sus"], "", "1 4 5 b7 9"),
    ("Suspended", &["13sus4", "13sus"], "", "1 4 5 b7 9 13"),
    ("Suspended", &["7b9b13sus4", "7sus4b9b13"], "", "1 4 5 b7 b9 b13"),
    ("Augmented", &["7#5sus4"], "", "1 4 #5 b7"),
    ("Augmented", &["M7#5sus4", "maj7#5sus4"], "", "1 4 #5 7"),
    ("Augmented", &["M9#5sus4", "maj9#5sus4"], "", "1 4 #5 7 9"),
];

/// Chord names that have their own page on pianochord.io.
const LINKED: [&str; 15] = [
    "major", "minor", "major seventh", "dominant seventh", "minor seventh", "diminished", "half diminished seventh",
    "diminished seventh", "augmented", "suspended 2nd", "suspended 4th", "major ninth", "major thirteenth", "major sixth", "fifth",
];

/// Scale step from 0 and semitones above the root, for a degree like `b9`.
fn degree(text: &str) -> (usize, i32) {
    let digits = text.trim_start_matches(['b', '#']);
    let shift: i32 = text[..text.len() - digits.len()].chars().map(|c| if c == '#' { 1 } else { -1 }).sum();
    let step = digits.parse::<usize>().unwrap_or(1).max(1) - 1;
    (step, LETTERS[step % 7].1 + 12 * (step / 7) as i32 + shift)
}

fn semitones(shape: &Shape) -> Vec<i32> {
    shape.3.split(' ').map(|text| degree(text).1).collect()
}

/// Letter index and semitones above C.
fn pitch(root: &str) -> (usize, i32) {
    let letter = root.chars().next().unwrap_or('C');
    let index = LETTERS.iter().position(|(l, _)| *l == letter).unwrap_or(0);
    let shift = match root.chars().nth(1) {
        Some('#') => 1,
        Some('b') => -1,
        _ => 0,
    };
    (index, LETTERS[index].1 + shift)
}

/// The note `text` degrees above the root, spelled with the right letter.
fn spelled(root: &str, text: &str) -> String {
    let (letter, base) = pitch(root);
    let (step, above) = degree(text);
    let (name, natural) = LETTERS[(letter + step) % 7];
    let sharps = (base + above - natural + 6).rem_euclid(12) - 6;
    let sign = if sharps < 0 { "b" } else { "#" };
    format!("{name}{}", sign.repeat(sharps.unsigned_abs() as usize))
}

/// The root note that the text starts with.
fn root(text: &str) -> Option<&'static str> {
    let mut chars = text.trim().chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let sign = match chars.next() {
        Some('#' | '♯') => "#",
        Some('b' | '♭') => "b",
        _ => "",
    };
    let name = match format!("{letter}{sign}").as_str() {
        // The same keys under the names of the list.
        "Cb" => "B".to_owned(),
        "B#" => "C".to_owned(),
        "Fb" => "E".to_owned(),
        "E#" => "F".to_owned(),
        name => name.to_owned(),
    };
    ROOTS.into_iter().find(|root| *root == name)
}

/// A keyboard of two octaves, or three when the chord needs them.
fn keyboard(keys: &[i32]) -> String {
    let octaves = if keys.iter().any(|key| *key >= 24) { 3 } else { 2 };
    let width = octaves * 7 * 20;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} 96\" width=\"{0}\" height=\"192\"><rect width=\"{width}\" height=\"96\" fill=\"#fff\"/>",
        width * 2
    );
    let lit = |key: i32| keys.contains(&key);
    let (mut lines, mut black, mut lit_white, mut lit_black) = (String::new(), String::new(), String::new(), String::new());
    for octave in 0..octaves {
        for (index, (_, natural)) in LETTERS.iter().enumerate() {
            let (x, key) = ((octave * 7 + index as i32) * 20, octave * 12 + natural);
            lines.push_str(&format!("M{x} 0v96"));
            if lit(key) {
                lit_white.push_str(&format!("M{x} 0h20v96h-20z"));
            }
            if !matches!(index, 2 | 6) {
                let shape = format!("M{} 0h12v58h-12z", x + 14);
                let target = if lit(key + 1) { &mut lit_black } else { &mut black };
                target.push_str(&shape);
            }
        }
    }
    svg.push_str(&format!(
        "<path d=\"{lit_white}\" fill=\"{HIGHLIGHT}\"/><path d=\"{lines}\" stroke=\"#999\"/><path d=\"{black}\" fill=\"#222\"/><path d=\"{lit_black}\" fill=\"{HIGHLIGHT}\" stroke=\"#222\"/><rect x=\".5\" y=\".5\" width=\"{}\" height=\"95\" fill=\"none\" stroke=\"#999\"/></svg>",
        width - 1
    ));
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

fn title(root: &str, shape: &Shape) -> String {
    if shape.2.is_empty() { format!("{root}{}", shape.1[0]) } else { format!("{root} {}", shape.2) }
}

/// Key numbers from the C below the root. Entry 0 is the root position.
fn positions(root: &str, shape: &Shape) -> Vec<Vec<i32>> {
    let base = pitch(root).1;
    let chord: Vec<i32> = semitones(shape).iter().map(|above| base + above).collect();
    let inversions = if matches!(chord.len(), 3 | 4) && chord.iter().all(|key| key - base < 12) { chord.len() } else { 1 };
    (0..inversions).map(|turn| chord.iter().enumerate().map(|(index, key)| if index < turn { key + 12 } else { *key }).collect()).collect()
}

fn notes_view(state: &mut Value) -> Value {
    state["root"] = Value::Null;
    let mut view = View::default();
    let rows = ROOTS
        .iter()
        .map(|root| {
            let ids = vec![view.action("Show Chords", "root", *root)];
            shared::row(root, root, &format!("{} chords", SHAPES.len()), "Music", ids)
        })
        .collect();
    let props = json!({"searchBarPlaceholder": "Choose a root note"});
    shared::finish(view, state, "Piano Chords", ui::node("List", props, rows))
}

fn grid(state: &mut Value, root: &str) -> Value {
    state["chord"] = Value::Null;
    let mut view = View::default();
    let mut tiles = vec![];
    for (index, shape) in SHAPES.iter().enumerate() {
        let symbols: Vec<String> = shape.1.iter().map(|symbol| format!("{root}{symbol}")).collect();
        let ids = vec![
            view.action("Show Chord", "chord", index),
            shared::copy(&mut view, "Copy Notes", &notes(root, shape), "Notes copied"),
            view.action("All Root Notes", "notes", Value::Null),
        ];
        let image = positions(root, shape).first().map(|keys| keyboard(keys)).unwrap_or_default();
        let props = json!({
            "id": format!("{root}-{index}"), "title": title(root, shape), "subtitle": symbols.join(", "),
            "keywords": symbols, "content": image, "actionIds": ids,
        });
        tiles.push(ui::node("Grid.Item", props, vec![]));
    }
    let mut props = json!({"columns": 3, "searchBarPlaceholder": "Filter chords, such as m7"});
    if state["fromList"] == true {
        props["backActionId"] = json!(view.callback("notes", Value::Null));
    }
    let section = ui::node("Grid.Section", json!({"title": format!("Chords on {root}")}), tiles);
    shared::finish(view, state, &format!("{root} Chords"), ui::node("Grid", props, vec![section]))
}

fn notes(root: &str, shape: &Shape) -> String {
    shape.3.split(' ').map(|text| spelled(root, text)).collect::<Vec<_>>().join(" ")
}

fn chord_page(state: &mut Value, root: &str, shape: &Shape) -> Value {
    let name = title(root, shape);
    let names: Vec<String> = shape.3.split(' ').map(|text| spelled(root, text)).collect();
    let mut text = format!("# {}\n", ui::escape_markdown(&name));
    for (turn, keys) in positions(root, shape).iter().enumerate() {
        let heading = ["", "First inversion", "Second inversion", "Third inversion"].get(turn).copied().unwrap_or_default();
        if turn > 0 {
            text.push_str(&format!("\n### {heading}, {} in the bass\n", ui::escape_markdown(&names[turn])));
        }
        text.push_str(&format!("\n![{}]({})\n", if turn == 0 { "Root position" } else { heading }, keyboard(keys)));
    }
    let mut view = View::default();
    let key = root.replace('b', "-flat").replace('#', "-sharp");
    let mut url = format!("https://pianochord.io/chord/{key}/");
    if LINKED.contains(&shape.2) {
        url.push_str(&name.replace('#', "sharp").replace(' ', "-"));
    }
    let ids = [
        shared::copy(&mut view, "Copy Notes", &names.join(" "), "Notes copied"),
        view.action("Open on PianoChord.io", "open", url.as_str()),
        view.action("Back to Chords", "back", Value::Null),
    ];
    let steps: Vec<String> = semitones(shape)
        .iter()
        .map(|above| format!("{above} ({})", INTERVALS[above.rem_euclid(12) as usize]))
        .collect();
    let facts = vec![
        Fact::Label("Root", root.to_owned()),
        Fact::Label("Notes", names.join(" ")),
        Fact::Label("Degrees", shape.3.to_owned()),
        Fact::Label("Semitones", steps.join(", ")),
        Fact::Label("Quality", shape.0.to_owned()),
        Fact::Tags("Symbols", shape.1.iter().map(|symbol| format!("{root}{symbol}")).collect()),
        Fact::Line,
        Fact::Link("More", "PianoChord.io".into(), url),
    ];
    let mut root = shared::detail(&text, facts, &ids);
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    shared::finish(view, state, &name, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == shared::RUN {
        let typed = shared::argument(payload, "rootNote");
        let Some(name) = root(&typed) else {
            state["fromList"] = json!(true);
            let reply = notes_view(state);
            return Ok(if typed.is_empty() { reply } else { shared::with_notice(reply, "That is not a note. Choose one from the list.", false) });
        };
        state["root"] = json!(name);
    } else if op == shared::ACTION {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "root" => state["root"] = data,
                "chord" => state["chord"] = data,
                "back" => state["chord"] = Value::Null,
                "notes" => {
                    state["fromList"] = json!(true);
                    state["root"] = Value::Null;
                }
                _ => {}
            }
        }
    }
    let Some(name) = state["root"].as_str().and_then(root) else { return Ok(notes_view(state)) };
    match state["chord"].as_u64().and_then(|index| SHAPES.get(index as usize)) {
        Some(shape) => Ok(chord_page(state, name, shape)),
        None => Ok(grid(state, name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(symbol: &str) -> &'static Shape {
        SHAPES.iter().find(|shape| shape.1.contains(&symbol)).unwrap()
    }

    #[test]
    fn notes_are_spelled_for_their_key() {
        for (root, symbol, expected) in [
            ("C", "", "C E G"),
            ("Eb", "m7", "Eb Gb Bb Db"),
            ("F#", "maj7", "F# A# C# E#"),
            ("B", "dim7", "B D F Ab"),
            ("Ab", "7#9", "Ab C Eb Gb B"),
            ("C", "13", "C E G Bb D A"),
            ("D#", "+", "D# F## A##"),
        ] {
            assert_eq!(notes(root, shape(symbol)), expected, "{root}{symbol}");
        }
    }

    #[test]
    fn semitones_and_inversions_are_right() {
        assert_eq!(semitones(shape("m9b5")), [0, 3, 6, 10, 14]);
        assert_eq!(semitones(shape("7b13")), [0, 4, 10, 20]);
        assert_eq!(semitones(shape("quartal")), [0, 5, 10, 15]);
        assert_eq!(positions("G", shape("7")), [vec![7, 11, 14, 17], vec![19, 11, 14, 17], vec![19, 23, 14, 17], vec![19, 23, 26, 17]]);
        assert_eq!(positions("C", shape("add9")).len(), 1);
    }

    #[test]
    fn every_chord_can_be_drawn() {
        let mut symbols = std::collections::BTreeSet::new();
        for shape in SHAPES {
            assert!(shape.1.iter().all(|symbol| symbols.insert(*symbol)), "{shape:?}");
            let steps = semitones(shape);
            assert!(steps.is_sorted_by(|a, b| a < b) && steps[0] == 0, "{shape:?}");
            for root in ROOTS {
                for keys in positions(root, shape) {
                    assert!(keys.iter().all(|key| (0..36).contains(key)), "{root} {shape:?}");
                    assert!(keyboard(&keys).len() < 3000);
                }
            }
        }
        assert!(SHAPES.len() > 100);
    }

    #[test]
    fn the_first_letters_name_the_root() {
        for (text, expected) in [("c#m7", Some("C#")), ("bb", Some("Bb")), ("  a minor", Some("A")), ("E#", Some("F")), ("G♯", Some("G#"))] {
            assert_eq!(root(text), expected, "{text}");
        }
        for text in ["", "h", "До", "😀", "1"] {
            assert_eq!(root(text), None, "{text}");
        }
    }
}
