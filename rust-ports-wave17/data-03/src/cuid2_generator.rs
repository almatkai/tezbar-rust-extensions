//! Collision-resistant ids as the cuid2 specification describes them: a random letter, then a SHA3-512
//! hash of the time, a random salt, a counter and a fingerprint of this process, in base 36.
use crate::chance;
use serde_json::Value;
use sha3::{Digest, Sha3_512};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LENGTH: usize = 24;
const MOST: i64 = 500;
/// The first count is random below this number, so that two computers do not count alike.
const FIRST_COUNT: usize = 476_782_367;
const BASE36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn base36(mut number: u128) -> String {
    let mut out = vec![];
    loop {
        out.push(char::from(BASE36[(number % 36) as usize]));
        number /= 36;
        if number == 0 {
            return out.iter().rev().collect();
        }
    }
}

/// A SHA3-512 hash as one number in base 36. Its first digit is left out, because it is not
/// evenly distributed.
fn hash(input: &str) -> String {
    let mut number: Vec<u8> = Sha3_512::digest(input.as_bytes()).to_vec();
    let mut out = vec![];
    while number.iter().any(|byte| *byte != 0) {
        let mut rest = 0u16;
        for byte in &mut number {
            let part = rest * 256 + u16::from(*byte);
            *byte = (part / 36) as u8;
            rest = part % 36;
        }
        out.push(char::from(BASE36[usize::from(rest)]));
    }
    out.iter().rev().skip(1).collect()
}

fn entropy(length: usize) -> Result<String, String> {
    (0..length).map(|_| Ok(char::from(*chance::pick(BASE36)?))).collect()
}

/// The part of an id that follows from its ingredients.
fn assemble(letter: char, time: u128, salt: &str, count: u128, fingerprint: &str) -> String {
    let hashed = hash(&format!("{}{salt}{}{fingerprint}", base36(time), base36(count)));
    std::iter::once(letter).chain(hashed.chars().take(LENGTH - 1)).collect()
}

fn generate(amount: usize) -> Result<Vec<String>, String> {
    let fingerprint: String = hash(&format!("{}{}", std::process::id(), entropy(32)?)).chars().take(32).collect();
    let first = chance::below(FIRST_COUNT)?;
    (0..amount)
        .map(|index| {
            let time = u128::try_from(chrono::Utc::now().timestamp_millis()).map_err(|_| "The clock of this computer is wrong")?;
            let letter = char::from(*chance::pick(&BASE36[10..])?);
            Ok(assemble(letter, time, &entropy(LENGTH)?, (first + index) as u128, &fingerprint))
        })
        .collect()
}

/// The amount as the original reads it: leading digits count, whatever follows is ignored.
fn amount(typed: &str) -> Result<usize, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Ok(1);
    }
    let digits: String = typed.strip_prefix('+').unwrap_or(typed).chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return Err("That is not a number of ids. Type a number from 1 to 500.".into());
    }
    match digits.parse::<i64>() {
        Ok(0) => Err("Type a number from 1 to 500.".into()),
        Ok(number) if number <= MOST => usize::try_from(number).map_err(|error| error.to_string()),
        _ => Err(format!("{} is more than the {MOST} ids that can be made at once.", ui::clean_line(&digits, 40))),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let ids = generate(amount(ui::text(&payload["argumentValues"], "numberOfIdsToGenerate"))?)?;
    ui::checked(sdk::copy(ctx, &ids.join("\r\n")).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(&match ids.as_slice() {
        [one] => format!("Copied new Cuid2: {one}"),
        many => format!("Copied {} new Cuid2s", many.len()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_matches_values_from_another_implementation() {
        // Computed with Python's hashlib and whole-number arithmetic.
        assert_eq!(hash("abc"), "5hwonfuv75sid4792afmgodujwvqwiaurx0uynkgfengrsp48nx9fbdeznmjivmormkhvkuksgrwfsg92kq66ksh6f7trlr20g");
        assert_eq!(hash(""), "hwy9hczxnhp8h02w8vk5ozzfbicdzl7bm3tokbnp700ruweb66gvvn2smv2u019fy0avhunqj6eta7kgi9qwexyqb5aufudz52");
        assert_eq!([base36(0), base36(35), base36(36), base36(1_700_000_000_000)], ["0", "z", "10", "loyw3v28"]);
        // "a" + "b" + "0" + "c" is hashed here, so the ingredients are joined in the published order.
        assert_eq!(assemble('k', 10, "b", 0, "c"), format!("k{}", &hash("ab0c")[..23]));
    }

    #[test]
    fn ids_have_the_published_shape_and_differ() {
        let ids = generate(500).unwrap();
        assert!(ids.iter().all(|id| id.len() == LENGTH && id.starts_with(|c: char| c.is_ascii_lowercase())));
        assert!(ids.iter().all(|id| id.bytes().all(|c| BASE36.contains(&c))));
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 500);
    }

    #[test]
    fn amounts() {
        assert_eq!([amount(""), amount(" 3 "), amount("12abc"), amount("500")], [Ok(1), Ok(3), Ok(12), Ok(500)]);
        for bad in ["0", "-1", "много", "501", "99999999999999999999999"] {
            assert!(amount(bad).is_err(), "{bad}");
        }
    }
}
