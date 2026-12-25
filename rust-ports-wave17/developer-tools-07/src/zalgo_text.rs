//! Text with a random pile of combining marks on every character.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use std::ops::RangeInclusive;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Combining marks by where they sit, from the Unicode block "Combining Diacritical Marks".
const ABOVE: &[RangeInclusive<u32>] = &[0x300..=0x314, 0x33D..=0x344, 0x34A..=0x34C, 0x350..=0x352, 0x363..=0x36F];
const THROUGH: &[RangeInclusive<u32>] = &[0x321..=0x322, 0x327..=0x328, 0x334..=0x338];
const BELOW: &[RangeInclusive<u32>] = &[0x316..=0x319, 0x31C..=0x320, 0x323..=0x326, 0x329..=0x333, 0x339..=0x33C, 0x347..=0x349, 0x353..=0x356];
const LONGEST: usize = 100_000;

/// Random numbers that are good enough for a joke.
struct Dice(u64);

impl Dice {
    fn new() -> Self {
        let mut seed = [0; 8];
        // Without a random seed the text only looks the same each time.
        let _ = getrandom::fill(&mut seed);
        Self(u64::from_le_bytes(seed))
    }

    /// A number below `sides`.
    fn roll(&mut self, sides: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed >> 32) as u32) % sides.max(1)
    }

    fn mark(&mut self, marks: &[RangeInclusive<u32>]) -> Option<char> {
        let all: u32 = marks.iter().map(|range| range.end() - range.start() + 1).sum();
        let picked = self.roll(all) as usize;
        marks.iter().cloned().flatten().nth(picked).and_then(char::from_u32)
    }
}

fn is_mark(c: char) -> bool {
    [ABOVE, THROUGH, BELOW].into_iter().flatten().any(|range| range.contains(&(c as u32)))
}

fn zalgo(plain: &str, dice: &mut Dice) -> String {
    let mut out = String::new();
    // Text that is Zalgo already is cleaned first.
    for c in plain.chars().filter(|c| !is_mark(*c)) {
        out.push(c);
        // Emoji would fall apart.
        if c.len_utf16() > 1 || matches!(c, '\u{200d}' | '\u{fe0f}') {
            continue;
        }
        let piles = [(ABOVE, dice.roll(8) + 1), (THROUGH, dice.roll(3)), (BELOW, dice.roll(8) + 1)];
        for (marks, height) in piles {
            out.extend((0..height).filter_map(|_| dice.mark(marks)));
        }
    }
    out
}

struct Zalgo;

impl App for Zalgo {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let copy = view.submit("Copy Zalgo Text", "make", Value::Null);
        let fields = vec![
            kit::describe("", "Type a text to turn into Zalgo"),
            kit::field("TextField", "textfield", "Text", screen, json!("Raycast is cool!"), json!({"placeholder": "Enter text"})),
        ];
        Page::new("Zalgo Text", kit::form(fields, vec![copy]))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let plain = text(&payload["formValues"], "textfield");
        if plain.trim().is_empty() {
            return Err(kit::invalid(screen, payload, &[("textfield", "Enter some text".into())]));
        }
        kit::typed(screen, payload);
        let made = zalgo(&ui::bounded(plain, LONGEST), &mut Dice::new());
        ui::checked(sdk::copy(ctx, &made).await?, "Tezbar could not write to the clipboard")?;
        Ok(After::Said("Copied to Clipboard".into(), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Zalgo, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_gets_marks_and_stays() {
        let plain = "Raycast ёж 🚀!";
        for seed in 0..200 {
            let made = zalgo(plain, &mut Dice(seed));
            assert_eq!(made.chars().filter(|c| !is_mark(*c)).collect::<String>(), plain);
            let first: Vec<char> = made.chars().skip(1).take_while(|c| is_mark(*c)).collect();
            assert!((2..=18).contains(&first.len()), "{}", first.len());
            assert!(made.contains("🚀!"), "an emoji keeps its shape");
        }
        assert_ne!(zalgo(plain, &mut Dice(1)), zalgo(plain, &mut Dice(2)));
    }

    #[test]
    fn zalgo_of_zalgo_does_not_grow() {
        let twice = zalgo(&zalgo("abc", &mut Dice(5)), &mut Dice(6));
        assert!(twice.chars().count() <= 3 * 19);
        assert_eq!(zalgo("", &mut Dice(1)), "");
    }

    #[test]
    fn every_mark_can_be_drawn() {
        let mut dice = Dice(3);
        for marks in [ABOVE, THROUGH, BELOW] {
            let expected: Vec<char> = marks.iter().cloned().flatten().filter_map(char::from_u32).collect();
            let seen: std::collections::HashSet<char> = (0..5000).filter_map(|_| dice.mark(marks)).collect();
            assert_eq!(seen.len(), expected.len());
        }
    }
}
