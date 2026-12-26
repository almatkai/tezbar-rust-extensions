//! Escape RegExp Characters: makes a text match itself inside a regular expression.
use crate::kit::{self, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// The same result as version 5 of the JavaScript package `escape-string-regexp`: a hyphen becomes
/// `\x2d`, because `\-` is an error in patterns with the `u` flag.
fn escaped(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '|' | '\\' | '{' | '}' | '(' | ')' | '[' | ']' | '^' | '$' | '+' | '*' | '?' | '.' => out.extend(['\\', c]),
            '-' => out.push_str("\\x2d"),
            c => out.push(c),
        }
    }
    out
}

struct Escape;

impl App for Escape {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let actions = vec![view.submit("Escape Special Characters", "escape", Value::Null)];
        let input = kit::field("TextArea", "input", "Input", screen, json!(""), json!({"placeholder": "The text to escape"}));
        Page::new("Escape RegExp Characters", kit::form(vec![input], actions))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        // Spaces and line breaks at the ends belong to the text.
        let input = kit::text(&payload["formValues"], "input");
        if input.is_empty() {
            return kit::check(screen, vec![("input".into(), "Enter some text first".into())]).map(|()| After::Stay);
        }
        if !kit::copied(ctx, &escaped(input)).await {
            return Err("Tezbar could not write to the clipboard".into());
        }
        Ok(After::Said("Copied to Clipboard".into(), String::new()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Escape, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::escaped;

    #[test]
    fn every_special_character_is_escaped() {
        assert_eq!(escaped(r"\ ^ $ * + ? . ( ) | { } [ ]"), r"\\ \^ \$ \* \+ \? \. \( \) \| \{ \} \[ \]");
        assert_eq!(escaped("foo - bar"), r"foo \x2d bar");
        assert_eq!(escaped("/a_b,c:d#e&f=g<h>'i'\"!@%~`"), "/a_b,c:d#e&f=g<h>'i'\"!@%~`");
    }

    #[test]
    fn other_text_stays() {
        assert_eq!(escaped(" Привет, 👩‍👧 ёж?\n\t"), " Привет, 👩‍👧 ёж\\?\n\t");
        assert_eq!(escaped(""), "");
    }
}
