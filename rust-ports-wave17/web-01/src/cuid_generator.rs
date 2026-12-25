//! Collision-resistant ids of the first CUID format: the letter `c`, the time, a counter, a
//! fingerprint of this process and computer, and eight random characters, all in base 36.
use crate::{kit, random};
use chrono::Utc;
use serde_json::Value;
use std::sync::atomic::{AtomicU32, Ordering};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const DIGITS: &str = "0123456789abcdefghijklmnopqrstuvwxyz";

fn base36(mut number: u64) -> String {
    let mut digits = vec![];
    loop {
        digits.push(char::from_digit((number % 36) as u32, 36).unwrap_or('0'));
        number /= 36;
        if number == 0 {
            return digits.iter().rev().collect();
        }
    }
}

/// Exactly `width` characters: zeros in front, or only the last digits of a longer number.
fn fixed(number: u64, width: usize) -> String {
    let digits = format!("{:0>width$}", base36(number));
    digits[digits.len() - width..].to_owned()
}

/// Two characters for the process and two for the name of the computer.
fn fingerprint(process: u32, computer: &str) -> String {
    let units = computer.encode_utf16();
    let sum = units.clone().map(u64::from).sum::<u64>() + units.count() as u64 + 36;
    fixed(process.into(), 2) + &fixed(sum, 2)
}

fn cuid(time: u64, count: u32, fingerprint: &str) -> Result<String, String> {
    Ok(format!("c{}{}{fingerprint}{}", base36(time), fixed(count.into(), 4), random::characters(DIGITS, 8)?))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let time = u64::try_from(Utc::now().timestamp_millis()).map_err(|_| "The clock of this computer is set before 1970")?;
    let computer = gethostname::gethostname();
    let id = cuid(time, COUNT.fetch_add(1, Ordering::Relaxed), &fingerprint(std::process::id(), &computer.to_string_lossy()))?;
    kit::copy(ctx, &id).await?;
    Ok(sdk::no_view(&format!("✅ Copied new CUID: {id}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_a_fixed_width() {
        assert_eq!([0, 35, 36, 1_679_616].map(base36), ["0", "z", "10", "10000"]);
        assert_eq!((fixed(0, 4), fixed(36, 4), fixed(1_679_617, 4)), ("0000".into(), "0010".into(), "0001".into()));
    }

    #[test]
    fn an_id_has_its_parts_in_order() {
        // The code units of "ab" are 97 and 98, so the sum is 97 + 98 + 2 + 36 = 233 = 6h.
        assert_eq!(fingerprint(71, "ab"), "1z6h");
        assert_eq!(fingerprint(1, "Компьютер 🎉").len(), 4);
        let id = cuid(1_700_000_000_000, 5, "1z6h").unwrap();
        assert!(id.starts_with(&format!("c{}00051z6h", base36(1_700_000_000_000))), "{id}");
        assert_eq!(id.len(), 25);
        assert_ne!(id, cuid(1_700_000_000_000, 5, "1z6h").unwrap());
    }
}
