//! Speedcubing: the algorithms of the last layer of a Rubik's Cube, and what their letters mean.
use crate::kit::{self, text, App, Fault, View, UPSTREAM};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Id (also of the picture), name, and the algorithms with the preferred one first.
type Case = (&'static str, &'static str, &'static [&'static str]);
type Group = (&'static str, &'static [&'static str]);

const CASES: &[Case] = &[
    ("dot-shape", "Dot Shape", &["F ( R U R' U' ) F' f ( R U R' U' ) f'"]),
    ("i-shape", "I-Shape", &["F ( R U R' U' ) F'"]),
    ("l-shape", "L-Shape", &["f ( R U R' U' ) f'", "Fw ( R U R' U' ) Fw'", "F ( U R U' R' ) F'", "F ( R U R' U' ) ( R U R' U' ) F'"]),
    ("sune", "Sune", &["R U R' U R U2 R'"]),
    ("anti-sune", "Anti-Sune", &["R U2 R' U' R U' R'"]),
    ("h", "H", &["( R U R' U ) ( R U' R' U ) R U2 R'"]),
    ("l", "L", &["F R' F' r U R U' r'"]),
    ("pi", "Pi", &["R U2 ( R2 U' R2 U' ) R2 U2 R"]),
    ("t", "T", &["r ( U R' U' r' ) F R F'"]),
    ("u", "U", &["R2 D R' U2 R D' R' U2 R'"]),
    ("oll-1", "OLL (1)", &["R U2 R2 F R F' U2 R' F R F'"]),
    ("oll-2", "OLL (2)", &["r U r' U2 r U2 R' U2 R U' r'"]),
    ("oll-3", "OLL (3)", &["r' R2 U R' U r U2 r' U M'"]),
    ("oll-4", "OLL (4)", &["M U' r U2 r' U' R U' R' M'"]),
    ("oll-5", "OLL (5)", &["l' U2 L U L' U l"]),
    ("oll-6", "OLL (6)", &["r U2 R' U' R U' r'"]),
    ("oll-7", "OLL (7)", &["r U R' U R U2 r'"]),
    ("oll-8", "OLL (8)", &["l' U' L U' L' U2 l"]),
    ("oll-9", "OLL (9)", &["R U R' U' R' F R2 U R' U' F'"]),
    ("oll-10", "OLL (10)", &["R U R' U R' F R F' R U2 R'"]),
    ("oll-11", "OLL (11)", &["r U R' U R' F R F' R U2 r'"]),
    ("oll-12", "OLL (12)", &["M' R' U' R U' R' U2 R U' R r'"]),
    ("oll-13", "OLL (13)", &["F U R U' R2 F' R U R U' R'"]),
    ("oll-14", "OLL (14)", &["R' F R U R' F' R F U' F'"]),
    ("oll-15", "OLL (15)", &["l' U' l L' U' L U l' U l"]),
    ("oll-16", "OLL (16)", &["r U r' R U R' U' r U' r'"]),
    ("oll-17", "OLL (17)", &["F R' F' R2 r' U R U' R' U' M'"]),
    ("oll-18", "OLL (18)", &["r U R' U R U2 r2 U' R U' R' U2 r"]),
    ("oll-19", "OLL (19)", &["r' R U R U R' U' M' R' F R F'"]),
    ("oll-20", "OLL (20)", &["r U R' U' M2 U R U' R' U' M'"]),
    ("oll-28", "OLL (28)", &["r U R' U' r' R U R U' R'"]),
    ("oll-29", "OLL (29)", &["R U R' U' R U' R' F' U' F R U R'"]),
    ("oll-30", "OLL (30)", &["F R' F R2 U' R' U' R U R' F2"]),
    ("oll-31", "OLL (31)", &["R' U' F U R U' R' F' R"]),
    ("oll-32", "OLL (32)", &["L U F' U' L' U L F L'"]),
    ("oll-33", "OLL (33)", &["R U R' U' R' F R F'"]),
    ("oll-34", "OLL (34)", &["R U R2 U' R' F R U R U' F'"]),
    ("oll-35", "OLL (35)", &["R U2 R2 F R F' R U2 R'"]),
    ("oll-36", "OLL (36)", &["L' U' L U' L' U L U L F' L' F"]),
    ("oll-37", "OLL (37)", &["F R' F' R U R U' R'"]),
    ("oll-38", "OLL (38)", &["R U R' U R U' R' U' R' F R F'"]),
    ("oll-39", "OLL (39)", &["L F' L' U' L U F U' L'"]),
    ("oll-40", "OLL (40)", &["R' F R U R' U' F' U R"]),
    ("oll-41", "OLL (41)", &["R U R' U R U2 R' F R U R' U' F'"]),
    ("oll-42", "OLL (42)", &["R' U' R U' R' U2 R F R U R' U' F'"]),
    ("oll-43", "OLL (43)", &["F' U' L' U L F"]),
    ("oll-44", "OLL (44)", &["F U R U' R' F'"]),
    ("oll-45", "OLL (45)", &["F R U R' U' F'"]),
    ("oll-46", "OLL (46)", &["R' U' R' F R F' U R"]),
    ("oll-47", "OLL (47)", &["R' U' R' F R F' R' F R F' U R"]),
    ("oll-48", "OLL (48)", &["F R U R' U' R U R' U' F'"]),
    ("oll-49", "OLL (49)", &["r U' r2 U r2 U r2 U' r"]),
    ("oll-50", "OLL (50)", &["r' U r2 U' r2 U' r2 U r'"]),
    ("oll-51", "OLL (51)", &["F U R U' R' U R U' R' F'"]),
    ("oll-52", "OLL (52)", &["R U R' U R U' B U' B' R'"]),
    ("oll-53", "OLL (53)", &["l' U2 L U L' U' L U L' U l"]),
    ("oll-54", "OLL (54)", &["r U2 R' U' R U R' U' R U' r'"]),
    ("oll-55", "OLL (55)", &["R' F R U R U' R2 F' R2 U' R' U R U R'"]),
    ("oll-56", "OLL (56)", &["r' U' r U' R' U R U' R' U R r' U r"]),
    ("oll-57", "OLL (57)", &["R U R' U' M' U R U' r'"]),
    ("diagonal", "Diagonal", &["F ( R U' R' U' ) R U R' F' R ( U R' U' R' ) F R F'"]),
    ("headlights", "Headlights", &["( R U R' U' R' ) F R2 U' ( R' U' R U R' ) F'"]),
    ("pll-h", "PLL (H)", &["M2 U M2 U2 M2 U M2"]),
    ("pll-ua", "PLL (Ua)", &["R U' ( R U R U ) ( R U' R' U' ) R2"]),
    ("pll-ub", "PLL (Ub)", &["R2 U R U R' ( U' R' U' R' ) U R'"]),
    ("pll-z", "PLL (Z)", &["M' U M2 U M2 U M' U2 M2"]),
    ("pll-e", "PLL (E)", &["x' L' U L D' L' U' L D L' U' L D' L' U L D"]),
    ("pll-na", "PLL (Na)", &["R U R' U R U R' F' R U R' U' R' F R2 U' R' U2 R U' R'"]),
    ("pll-nb", "PLL (Nb)", &["R' U R U' R' F' U' F R U R' F R' F' R U' R"]),
    ("pll-v", "PLL (V)", &["R' U R' U' y R' F' R2 U' R' U R' F R F"]),
    ("pll-y", "PLL (Y)", &["F ( R U' R' U' ) R U R' F' ( R U R' U' ) R' F R F'"]),
    ("pll-aa", "PLL (Aa)", &["x L2 D2 L' U' L D2 L' U L'", "y Lw' U R' D2 R U' R' D2 R2"]),
    ("pll-ab", "PLL (Ab)", &["x' L2 D2 L U L' D2 L U' L"]),
    ("pll-f", "PLL (F)", &["R' U' F' R U R' U' R' F R2 U' R' U' R U R' U R"]),
    ("pll-ga", "PLL (Ga)", &["R2 U R' U R' U' R U' R2 U' D R' U R D'"]),
    ("pll-gb", "PLL (Gb)", &["R' U' R U D' R2 U R' U R U' R U' R2 D"]),
    ("pll-gc", "PLL (Gc)", &["R2 U' R U' R U R' U R2 U D' R U' R' D"]),
    ("pll-gd", "PLL (Gd)", &["R U R' U' D R2 U' R U' R' U R' U R2 D'"]),
    ("pll-ja", "PLL (Ja)", &["x R2 F R F' R U2 r' U r U2"]),
    ("pll-jb", "PLL (Jb)", &["R U R' F' R U R' U' R' F R2 U' R'"]),
    ("pll-ra", "PLL (Ra)", &["R U' R' U' R U R D R' U' R D' R' U2 R'"]),
    ("pll-rb", "PLL (Rb)", &["R2 F R U R U' R' F' R U2 R' U2 R"]),
    ("pll-t", "PLL (T)", &["R U R' U' R' F R2 U' R' U' R U R' F'"]),
];

const FOUR_LOOK: &[Group] = &[
    ("Orient Last Layer Edges", &["dot-shape", "i-shape", "l-shape"]),
    ("Orient Last Layer Corners", &["anti-sune", "h", "l", "pi", "sune", "t", "u"]),
    ("Permute Last Layer Corners", &["diagonal", "headlights"]),
    ("Permute Last Layer Edges", &["pll-h", "pll-ua", "pll-ub", "pll-z"]),
];

const PERMUTATION: &[Group] = &[
    (
        "Adjacent Corner Swap",
        &["pll-aa", "pll-ab", "pll-f", "pll-ga", "pll-gb", "pll-gc", "pll-gd", "pll-ja", "pll-jb", "pll-ra", "pll-rb", "pll-t"],
    ),
    ("Diagonal Corner Swap", &["pll-e", "pll-na", "pll-nb", "pll-v", "pll-y"]),
    ("Edges Only", &["pll-h", "pll-ua", "pll-ub", "pll-z"]),
];

const ORIENTATION: &[Group] = &[
    ("Awkward Shape", &["oll-29", "oll-30", "oll-41", "oll-42"]),
    ("Big Lightning Bolt", &["oll-39", "oll-40"]),
    ("C Shape", &["oll-34", "oll-46"]),
    ("Corners Oriented", &["oll-28", "oll-57"]),
    ("Cross", &["sune", "anti-sune", "h", "l", "pi", "u", "t"]),
    ("Dot", &["oll-1", "oll-2", "oll-3", "oll-4", "oll-17", "oll-18", "oll-19", "oll-20"]),
    ("Fish Shape", &["oll-9", "oll-10", "oll-35", "oll-37"]),
    ("I Shape", &["oll-51", "oll-52", "oll-55", "oll-56"]),
    ("Knight Move Shape", &["oll-13", "oll-14", "oll-15", "oll-16"]),
    ("P Shape", &["oll-31", "oll-32", "oll-43", "oll-44"]),
    ("Small L Shape", &["oll-47", "oll-48", "oll-49", "oll-50", "oll-53", "oll-54"]),
    ("Small Lightning Bolt", &["oll-7", "oll-8", "oll-11", "oll-12"]),
    ("Square Shape", &["oll-5", "oll-6"]),
    ("T Shape", &["oll-33", "oll-45"]),
    ("W Shape", &["oll-36", "oll-38"]),
];

const NOTATION: &[Group] = &[
    ("Clockwise", &["F", "R", "U", "L", "B", "D"]),
    ("Counter-Clockwise", &["F'", "R'", "U'", "L'", "B'", "D'"]),
    ("Double Turn", &["F2", "R2", "U2", "L2", "B2", "D2"]),
    ("Wide Moves", &["Fw-f", "Rw-r", "Uw-u", "Lw-l", "Bw-b", "Dw-d"]),
    ("Slice Moves", &["M", "E", "S", "M'", "E'", "S'"]),
    ("Cube Rotations", &["x", "y", "z", "x'", "y'", "z'"]),
];

fn case(id: &str) -> Option<&'static Case> {
    CASES.iter().find(|(known, ..)| *known == id)
}

fn picture(folder: &str, name: &str) -> String {
    format!("{UPSTREAM}/speedcubing/assets/{folder}/{}.png", name.replace('\'', "%27"))
}

/// "Copy Algorithm" and "View Notation", which a tile and the page of a case share.
fn actions(view: &mut View, moves: &str) -> Vec<String> {
    let copy = kit::copy(view, "Copy Algorithm", moves, "Algorithm Copied");
    let notation = view.action("View Notation", "push", json!({"kind": "notation"}));
    kit::shortcut(view, &["cmd"], "n");
    vec![copy, notation]
}

fn case_page((id, name, moves): &Case, view: &mut View) -> (String, Value) {
    let mut markdown = format!("![]({})\n\n# {}\n\n", picture("cases", id), ui::escape_markdown(name));
    for (index, algorithm) in moves.iter().enumerate() {
        match index {
            0 => markdown.push_str("#### Algorithm\n\n"),
            1 => markdown.push_str("#### Alternative Algorithms\n\n"),
            _ => {}
        }
        markdown.push_str(&format!("```\n{algorithm}\n```\n\n"));
    }
    let ids = actions(view, moves.first().copied().unwrap_or_default());
    ((*name).into(), kit::detail(&markdown, vec![], ids))
}

fn case_tile(id: &str, view: &mut View) -> Option<Value> {
    let (id, name, moves) = case(id)?;
    let first = moves.first()?;
    let mut ids = vec![view.action("View Case", "push", json!({"kind": "case", "id": id}))];
    ids.extend(actions(view, first));
    let mut tile = kit::tile(id, first, "", json!({"value": picture("cases", id), "tooltip": name}), ids);
    tile["props"]["keywords"] = json!([name]);
    Some(tile)
}

fn notation_tile(name: &str, view: &mut View) -> Value {
    let title = name.replace('-', " / ");
    let ids = vec![kit::copy(view, "Copy Notation", &title, "Notation Copied")];
    kit::tile(name, &title, "", json!(picture("notation", name)), ids)
}

struct Speedcubing;

impl App for Speedcubing {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": command})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (title, groups) = match text(screen, "kind") {
            "case" => {
                return match case(text(screen, "id")) {
                    Some(found) => case_page(found, view),
                    None => ("Speedcubing".into(), kit::detail("This case does not exist.", vec![], vec![])),
                };
            }
            "four-look-last-layer" => ("4LLL", FOUR_LOOK),
            "orientation-of-the-last-layer" => ("OLL", ORIENTATION),
            "permutation-of-the-last-layer" => ("PLL", PERMUTATION),
            _ => {
                let sections = NOTATION.iter().map(|(title, names)| kit::section(title, "", names.iter().map(|name| notation_tile(name, view)).collect()));
                let sections = sections.collect();
                return ("Notation".into(), ui::node("Grid", json!({"columns": 6, "searchBarPlaceholder": "Search moves"}), sections));
            }
        };
        let sections = groups.iter().map(|(title, ids)| kit::section(title, &format!("{} Cases", ids.len()), ids.iter().filter_map(|id| case_tile(id, view)).collect()));
        let sections = sections.collect();
        (title.into(), ui::node("Grid", json!({"columns": 4, "searchBarPlaceholder": "Search cases or moves"}), sections))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Speedcubing, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn ids(groups: &[Group]) -> Vec<&'static str> {
        groups.iter().flat_map(|(_, ids)| ids.iter().copied()).collect()
    }

    #[test]
    fn no_case_is_missing_or_doubled() {
        for (groups, expected) in [(FOUR_LOOK, 16), (ORIENTATION, 57), (PERMUTATION, 21), (NOTATION, 36)] {
            let ids = ids(groups);
            assert_eq!((ids.len(), ids.iter().collect::<BTreeSet<_>>().len()), (expected, expected));
        }
        // The 57 cases of OLL are numbered; 21 to 27 have names instead.
        let numbered: BTreeSet<u32> = ids(ORIENTATION).iter().filter_map(|id| id.strip_prefix("oll-")?.parse().ok()).collect();
        assert_eq!(numbered, (1..=20).chain(28..=57).collect());
        let known: BTreeSet<_> = CASES.iter().map(|(id, ..)| *id).collect();
        let used: BTreeSet<_> = [FOUR_LOOK, ORIENTATION, PERMUTATION].into_iter().flat_map(ids).collect();
        assert_eq!((known.len(), &known), (CASES.len(), &used));
    }

    #[test]
    fn every_algorithm_uses_known_moves() {
        let known: BTreeSet<&str> = NOTATION.iter().flat_map(|(_, names)| names.iter().flat_map(|name| name.split('-'))).chain(["(", ")"]).collect();
        for (id, _, algorithms) in CASES {
            assert!(!algorithms.is_empty(), "{id}");
            for step in algorithms.iter().flat_map(|moves| moves.split(' ')) {
                let turn = step.trim_end_matches(['\'', '2']);
                assert!(known.contains(step) || known.contains(turn), "{step:?} in {id}");
            }
        }
        let distinct: BTreeSet<_> = CASES.iter().filter_map(|(.., moves)| moves.first()).collect();
        assert_eq!(distinct.len(), CASES.len());
    }

    #[test]
    fn pictures_have_whole_addresses() {
        assert!(picture("notation", "F'").ends_with("/speedcubing/assets/notation/F%27.png"));
        assert_eq!(kit::picture(&json!(picture("cases", "pll-aa"))), Some(picture("cases", "pll-aa")));
    }
}
