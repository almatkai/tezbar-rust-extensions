//! The three-coin method of the I Ching: six throws build a hexagram from the bottom up.
mod hexagrams;

use crate::shared::{common, with_icon, Page, ACT, RUN};
use hexagrams::{HEXAGRAMS, ORDER, TRIGRAMS};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const BOOK: &str = "https://en.wikipedia.org/wiki/List_of_hexagrams_of_the_I_Ching";

/// A throw: how many of the three coins showed the marked side.
#[derive(Clone, Copy)]
struct Line(u8);

impl Line {
    fn solid(self) -> bool {
        matches!(self.0, 1 | 3)
    }

    fn changing(self) -> bool {
        matches!(self.0, 0 | 3)
    }

    fn name(self) -> &'static str {
        match self.0 {
            3 => "Old Yang",
            2 => "Young Yin",
            1 => "Young Yang",
            _ => "Old Yin",
        }
    }

    fn drawing(self) -> &'static str {
        match (self.solid(), self.changing()) {
            (true, false) => "━━━━━━━",
            (true, true) => "━━━━━━━  ○",
            (false, false) => "━━━ ━━━",
            (false, true) => "━━━ ━━━  ✕",
        }
    }
}

fn throw() -> Result<Line, String> {
    let mut byte = [0u8];
    getrandom::fill(&mut byte).map_err(|_| "The computer gave no random numbers. Try again.")?;
    Ok(Line((byte[0] & 0b111).count_ones() as u8))
}

/// Number, lower and upper trigram. `lines` go from the bottom up. With `changed`, every
/// changing line is turned over first.
fn hexagram(lines: &[Line], changed: bool) -> (usize, usize, usize) {
    let mut trigrams = [0usize; 2];
    for (index, line) in lines.iter().take(6).enumerate() {
        if line.solid() != (changed && line.changing()) {
            trigrams[index / 3] |= 1 << (index % 3);
        }
    }
    let [lower, upper] = trigrams;
    (ORDER[lower][upper], lower, upper)
}

fn lines(state: &Value) -> Vec<Line> {
    let thrown = state["lines"].as_array().into_iter().flatten().filter_map(Value::as_u64);
    thrown.take(6).map(|sum| Line(sum.min(3) as u8)).collect()
}

fn result(lines: &[Line]) -> String {
    let (number, lower, upper) = hexagram(lines, false);
    let [name, reading, title, image, advice] = HEXAGRAMS[number - 1];
    let mut out = format!("# {number}. {name} {reading}: {title}\n\n```\n");
    for (index, line) in lines.iter().enumerate().rev() {
        out.push_str(&format!("{}  {}   {}\n", index + 1, line.drawing(), line.name()));
    }
    let ((above, above_name), (below, below_name)) = (TRIGRAMS[upper], TRIGRAMS[lower]);
    out.push_str(&format!(
        "```\n\n{above_name} {above} above, {below_name} {below} below\n\n{image}\n\n**Advice:** {advice}\n"
    ));
    let changing: Vec<String> =
        lines.iter().enumerate().filter(|(_, l)| l.changing()).map(|(index, _)| (index + 1).to_string()).collect();
    if changing.is_empty() {
        out.push_str("\nNo line is changing: the situation is stable.\n");
    } else {
        let (next, ..) = hexagram(lines, true);
        let [name, reading, title, image, advice] = HEXAGRAMS[next - 1];
        let word = if changing.len() == 1 { "line" } else { "lines" };
        out.push_str(&format!(
            "\n---\n\n## Changing {word} {}: moving toward {next}. {name} {reading}, {title}\n\n{image}\n\n{advice}\n",
            changing.join(", "),
        ));
    }
    out
}

fn show(state: &mut Value) -> Value {
    let lines = lines(state);
    let mut view = ui::View::default();
    if lines.len() == 6 {
        let markdown = result(&lines);
        let actions = vec![
            view.action("Throw Again", "reset", Value::Null),
            view.action("Copy Result", "copy", markdown.as_str()),
            view.action("Read About the Hexagrams", "open", BOOK),
        ];
        return Page { title: "I Ching", markdown, actions, facts: vec![], back: false }.show(view, state);
    }
    let mut actions = vec![view.action("Throw Coins", "throw", Value::Null)];
    if !lines.is_empty() {
        actions.push(view.action("Reset", "reset", Value::Null));
    }
    let next = lines.len() + 1;
    let hint = "Think of your question, then throw three coins six times. The lines are built from the bottom up.";
    let rows = if lines.is_empty() {
        vec![ui::empty("List.EmptyView", "Throw 1 of 6", hint, &actions)]
    } else {
        let throw = with_icon(ui::list_item("next", &format!("Throw {next} of 6"), "", None, actions.clone()), "🪙");
        let done = lines.iter().enumerate().rev().map(|(index, line)| {
            let changing = if line.changing() { "changing" } else { "" };
            let title = format!("Line {}: {}", index + 1, line.name());
            ui::list_item(&format!("line-{index}"), &title, line.drawing(), Some(changing), actions.clone())
        });
        let heading = format!("Lines ({}/6)", lines.len());
        vec![ui::section("Next", vec![throw]), ui::section(&heading, done.collect())]
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Press Enter to throw the coins"}), rows);
    view.finish(state, "I Ching", root)
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == RUN {
        *state = json!({"lines": []});
    } else if op == ACT {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "throw" => {
                    let line = throw()?;
                    if let Some(lines) = state["lines"].as_array_mut().filter(|lines| lines.len() < 6) {
                        lines.push(json!(line.0));
                    }
                }
                "reset" => state["lines"] = json!([]),
                _ => {}
            }
        }
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(sums: [u8; 6], changed: bool) -> usize {
        hexagram(&sums.map(Line), changed).0
    }

    #[test]
    fn the_order_has_every_hexagram_once() {
        let mut all: Vec<usize> = ORDER.iter().flatten().copied().collect();
        all.sort_unstable();
        assert_eq!(all, (1..=64).collect::<Vec<_>>());
        for row in HEXAGRAMS {
            assert!(row.iter().all(|text| !text.is_empty()));
        }
    }

    #[test]
    fn lines_give_the_traditional_hexagram() {
        assert_eq!(number([1; 6], false), 1);
        assert_eq!(number([2; 6], false), 2);
        // Heaven below and earth above is Harmony; the reverse is Standstill.
        assert_eq!(number([1, 1, 1, 2, 2, 2], false), 11);
        assert_eq!(number([2, 2, 2, 1, 1, 1], false), 12);
        // Fire below water is After Completion, water below fire is Before Completion.
        assert_eq!(number([1, 2, 1, 2, 1, 2], false), 63);
        assert_eq!(number([2, 1, 2, 1, 2, 1], false), 64);
        assert_eq!(number([1, 2, 2, 2, 2, 2], false), 24);
        assert_eq!(number([2, 2, 2, 2, 2, 1], false), 23);
        assert_eq!(number([3; 6], true), 2);
        assert_eq!(number([0, 2, 2, 2, 2, 2], true), 24);
        assert_eq!(HEXAGRAMS[63][0], "未濟");
    }

    /// Hexagrams come in pairs: one is the other upside down, or, if that changes nothing, inverted.
    #[test]
    fn neighbours_are_pairs() {
        let bits = |n: usize| (0..64).find(|b| ORDER[b & 7][b >> 3] == n).unwrap();
        for odd in (1..64).step_by(2) {
            let (first, second) = (bits(odd), bits(odd + 1));
            let turned = (0..6).filter(|bit| (first >> bit) & 1 == 1).map(|bit| 32 >> bit).sum::<usize>();
            assert_eq!(second, if turned == first { 63 - first } else { turned }, "{odd}");
        }
    }

    #[test]
    fn throws_have_the_odds_of_three_coins() {
        let mut seen = [0usize; 4];
        for _ in 0..8000 {
            seen[throw().unwrap().0 as usize] += 1;
        }
        assert!((700..1300).contains(&seen[0]) && (700..1300).contains(&seen[3]), "{seen:?}");
        assert!((2600..3400).contains(&seen[1]) && (2600..3400).contains(&seen[2]), "{seen:?}");
    }

    #[test]
    fn the_result_names_the_change() {
        let text = result(&[3, 1, 1, 2, 2, 2].map(Line));
        assert!(text.starts_with("# 11. 泰 Tài: Harmony"), "{text}");
        assert!(text.contains("Earth 坤 above, Heaven 乾 below"), "{text}");
        assert!(text.contains("Changing line 1: moving toward 46. 升"), "{text}");
        assert!(result(&[1, 1, 1, 2, 2, 2].map(Line)).contains("No line is changing"));
    }
}
