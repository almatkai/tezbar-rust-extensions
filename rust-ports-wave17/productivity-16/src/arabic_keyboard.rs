//! A grid of Arabic letters and digits. Each one that is chosen goes to the end of the search
//! field, which can then be copied.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Longest text the search field keeps.
const LONGEST: usize = 4000;

const LETTERS: [(&str, &str); 28] = [
    ("أ", "A, Aleph"),
    ("ب", "B, Baa"),
    ("ت", "T, Ta"),
    ("ث", "Th, Thaa"),
    ("ج", "J, Jeem"),
    ("ح", "H, Haa"),
    ("خ", "KH, Khaa"),
    ("د", "D, Daal"),
    ("ذ", "DH, Thaal"),
    ("ر", "R, Raa"),
    ("ز", "Z, Zaay"),
    ("س", "S, Seen"),
    ("ش", "SH, Sheen"),
    ("ص", "S, Saad"),
    ("ض", "D, Daad"),
    ("ط", "T, Taa"),
    ("ظ", "Z, Zaa"),
    ("ع", "A, Ayn"),
    ("غ", "GH, Ghayn"),
    ("ف", "F, Faa"),
    ("ق", "Q, Qaaf"),
    ("ك", "K, Kaaf"),
    ("ل", "L, Laam"),
    ("م", "M, Meem"),
    ("ن", "N, Noon"),
    ("ه", "H, Haa"),
    ("و", "W, Waw"),
    ("ي", "Y, Yaa"),
];

const DIGITS: [(&str, &str); 10] = [
    ("٠", "0, Zero"),
    ("١", "1, One"),
    ("٢", "2, Two"),
    ("٣", "3, Three"),
    ("٤", "4, Four"),
    ("٥", "5, Five"),
    ("٦", "6, Six"),
    ("٧", "7, Seven"),
    ("٨", "8, Eight"),
    ("٩", "9, Nine"),
];

struct Keyboard;

impl App for Keyboard {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true, "query": ""})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let copy = view.action("Copy to Clipboard", "copy-text", Value::Null);
        kit::key(view, "c");
        let mut tiles = |title: &str, signs: &[(&str, &str)]| {
            let tiles = signs.iter().map(|(sign, name)| {
                let select = view.action("Select", "select", *sign);
                // The app draws a short text as it is, which needs no picture.
                ui::node("Grid.Item", json!({"id": sign, "title": name, "content": sign, "actionIds": [select, copy]}), vec![])
            });
            ui::node("Grid.Section", json!({"title": title}), tiles.collect())
        };
        let sections = vec![tiles("Letters", &LETTERS), tiles("Numbers", &DIGITS)];
        let mut props = kit::searched("Choose the letter or number you want to copy", screen, false);
        props["columns"] = json!(11);
        Page::new("Arabic Keyboard", ui::node("Grid", props, sections))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let typed = text(screen, "query").to_owned();
        match verb {
            "select" => {
                let sign = data.as_str().unwrap_or_default();
                if typed.len() + sign.len() > LONGEST {
                    return Err(Fault::titled("The Text Is Full", "Copy it and start a new one."));
                }
                screen["query"] = json!(typed + sign);
                Ok(After::Redraw)
            }
            "copy-text" if typed.is_empty() => Err(Fault::titled("Nothing to Copy", "Choose a letter first.")),
            "copy-text" => {
                ui::copy_text(ctx, &typed, "").await?;
                Ok(After::Changed("Copied to clipboard".into(), typed))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Keyboard, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_key_is_there_once() {
        let signs: HashSet<&str> = LETTERS.iter().chain(&DIGITS).map(|(sign, _)| *sign).collect();
        assert_eq!(signs.len(), 38);
        assert!(signs.iter().all(|sign| sign.chars().count() == 1 && !sign.is_ascii()));
    }
}
