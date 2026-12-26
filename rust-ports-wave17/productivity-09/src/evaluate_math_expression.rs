//! Works out the selected expression, then pastes, copies or shows the result.
mod engine;

use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Rounds like the "Max Decimals" setting says. 0, or something that is no number, means: do not round.
fn rounded(value: f64, setting: &str) -> f64 {
    let Some(decimals) = setting.trim().parse::<i32>().ok().filter(|n| *n != 0) else { return value };
    let factor = 10f64.powi(decimals.clamp(-300, 300));
    let scaled = value * factor;
    if !scaled.is_finite() || factor == 0.0 {
        return value;
    }
    // Halves go up, also below zero.
    let near = (scaled + 0.5).floor() / factor;
    if near.is_finite() { near } else { value }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != kit::RUN {
        return Ok(sdk::unchanged());
    }
    let selected = kit::selection(ctx).await;
    if selected.trim().is_empty() {
        return Err("Select a math expression in another app first".into());
    }
    let (paste, copy, display) = (kit::on(payload, "replaceSelection"), kit::on(payload, "copyToClipboard"), kit::on(payload, "displayResult"));
    if !(paste || copy || display) {
        return Err("Turn on at least one of the output options in the settings of this command".into());
    }
    let value = engine::evaluate(selected.trim())?;
    let result = kit::js_number(rounded(value, kit::text(&payload["preferences"], "maxDecimals")));
    if paste {
        kit::paste(ctx, &result).await?;
    }
    if copy {
        kit::copy_text(ctx, &result).await?;
    }
    Ok(sdk::no_view(&if display { format!("Result: {result}") } else { String::new() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_follows_the_setting() {
        assert_eq!(rounded(1.23456, "3"), 1.235);
        assert_eq!(rounded(-2.5, "1"), -2.5);
        assert_eq!(rounded(-1.25, "1"), -1.2);
        assert_eq!(rounded(1234.0, "-2"), 1200.0);
        for no in ["0", "", "abc", "2.5"] {
            assert_eq!(rounded(1.23456, no), 1.23456, "{no}");
        }
        assert_eq!(rounded(1e300, "20"), 1e300);
        assert_eq!(rounded(5.0, "999999"), 5.0);
        assert_eq!(rounded(5.0, "-999999"), 0.0);
    }
}
