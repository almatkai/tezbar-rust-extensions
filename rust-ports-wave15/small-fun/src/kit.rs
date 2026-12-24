//! Small helpers that several of these extensions share.
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Instant};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Milliseconds on a clock that never jumps, counted from the first use in this process.
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// An action with a shortcut. `cmd` becomes Ctrl outside macOS.
pub fn keyed(view: &mut View, title: &str, route: (&str, Value), modifiers: &[&str], key: &str) -> String {
    let id = view.action(title, route.0, route.1);
    let modifiers: Vec<_> =
        modifiers.iter().map(|m| if *m == "cmd" && !cfg!(target_os = "macos") { "ctrl" } else { *m }).collect();
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
    id
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

/// Adds a notice to a reply that also changes the view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": if success { "success" } else { "failure" }, "title": text, "message": ""}]);
    reply
}

pub async fn copied(ctx: &ExtensionContext, text: &str) -> bool {
    sdk::copy(ctx, text).await.and_then(|reply| ui::checked(reply, "")).is_ok()
}

pub fn description(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

/// Digits with a comma after every three, counted from the right.
pub fn group_digits(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_are_grouped() {
        for (raw, grouped) in [("", ""), ("7", "7"), ("999", "999"), ("1000", "1,000"), ("1234567", "1,234,567")] {
            assert_eq!(group_digits(raw), grouped);
        }
    }
}
