//! Made-up bank details for filling in test forms.
use crate::tray::{self, Menu, Source};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const KINDS: [(&str, &str); 4] = [("copy-iban", "IBAN"), ("copy-swift", "SWIFT Code"), ("copy-account-number", "Account Number"), ("copy-sort-code", "Sort Code")];

/// Country and the shape of what follows the check digits, as the IBAN registry writes it: a
/// length and n for digits, a for letters, c for both.
const IBANS: [(&str, &str); 43] = [
    ("AD", "8n12c"), ("AE", "19n"), ("AT", "16n"), ("AZ", "4a20c"), ("BE", "12n"), ("BG", "4a6n8c"), ("CH", "5n12c"),
    ("CY", "8n16c"), ("CZ", "20n"), ("DE", "18n"), ("DK", "14n"), ("EE", "16n"), ("ES", "20n"), ("FI", "14n"),
    ("FR", "10n11c2n"), ("GB", "4a14n"), ("GI", "4a15c"), ("GR", "7n16c"), ("HR", "17n"), ("HU", "24n"), ("IE", "4a14n"),
    ("IL", "19n"), ("IS", "22n"), ("IT", "1a10n12c"), ("KZ", "3n13c"), ("LI", "5n12c"), ("LT", "16n"), ("LU", "3n13c"),
    ("LV", "4a13c"), ("MC", "10n11c2n"), ("MT", "4a5n18c"), ("NL", "4a10n"), ("NO", "11n"), ("PL", "24n"), ("PT", "21n"),
    ("RO", "4a16c"), ("RS", "18n"), ("SA", "2n18c"), ("SE", "20n"), ("SI", "15n"), ("SK", "20n"), ("SM", "1a10n12c"), ("TR", "6n16c"),
];

const DIGITS: &[u8] = b"0123456789";
const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const BOTH: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// A whole number below `limit`, each equally likely.
fn below(limit: u8) -> Result<u8, String> {
    let limit = limit.max(1);
    let fair = u8::MAX - u8::MAX % limit;
    loop {
        let mut byte = [0u8];
        getrandom::fill(&mut byte).map_err(|_| "The system gave no random number")?;
        if byte[0] < fair {
            return Ok(byte[0] % limit);
        }
    }
}

fn pick(from: &[u8], count: usize) -> Result<String, String> {
    let limit = u8::try_from(from.len()).map_err(|_| "Too many characters")?;
    (0..count).map(|_| Ok(from.get(usize::from(below(limit)?)).copied().map_or('0', char::from))).collect()
}

/// The remainder modulo 97 after letters are replaced by 10 to 35.
fn remainder(text: &str) -> u32 {
    text.chars().filter_map(|c| c.to_digit(36)).fold(0, |rest, value| {
        let factor = if value > 9 { 100 } else { 10 };
        (rest * factor + value) % 97
    })
}

fn iban_of(country: &str, shape: &str) -> Result<String, String> {
    let mut body = String::new();
    let mut length = 0;
    for symbol in shape.chars() {
        if let Some(digit) = symbol.to_digit(10) {
            length = length * 10 + digit as usize;
            continue;
        }
        let from = match symbol {
            'a' => LETTERS,
            'c' => BOTH,
            _ => DIGITS,
        };
        body.push_str(&pick(from, std::mem::take(&mut length))?);
    }
    let check = 98 - remainder(&format!("{body}{country}00"));
    Ok(format!("{country}{check:02}{body}"))
}

fn make(kind: &str) -> Result<String, String> {
    match kind {
        "copy-iban" => {
            let index = below(u8::try_from(IBANS.len()).unwrap_or(1))?;
            let (country, shape) = IBANS.get(usize::from(index)).copied().unwrap_or(IBANS[0]);
            iban_of(country, shape)
        }
        "copy-swift" => pick(LETTERS, 8),
        "copy-account-number" => pick(DIGITS, 15),
        "copy-sort-code" => pick(DIGITS, 6),
        _ => Err("Unknown command".into()),
    }
}

async fn copy(ctx: &ExtensionContext, kind: &str) -> Result<String, String> {
    let value = make(kind)?;
    ui::copy_text(ctx, &value, "").await?;
    Ok(value)
}

pub struct Generator;

impl Source for Generator {
    const KEY: &'static str = "menu-bar-commands";
    const NAME: &'static str = "Fake Financial Data";

    fn every(_preferences: &Value) -> Duration {
        Duration::from_secs(24 * 3600)
    }

    async fn build(_ctx: &ExtensionContext, _preferences: &Value) -> Result<Menu, String> {
        let mut menu = Menu::named("Fake Financial Data");
        for (kind, name) in KINDS {
            menu.label(name);
            menu.action(&format!("Generate and Copy {name}"), json!({"make": kind}));
        }
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        copy(ctx, ui::text(data, "make")).await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command == Generator::KEY {
        return tray::enable::<Generator>(ctx, json!({})).await;
    }
    let value = copy(ctx, command).await?;
    Ok(sdk::no_view(&format!("Copied {value}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_the_official_one() {
        // The example of the standard.
        assert_eq!(remainder("WEST12345698765432GB82"), 1);
        assert_eq!(remainder("WEST12345698765432GB83"), 2);
    }

    #[test]
    fn every_country_gives_a_valid_iban() {
        let lengths = [("DE", 22), ("GB", 22), ("FR", 27), ("NO", 15), ("MT", 31), ("NL", 18), ("ES", 24), ("CH", 21), ("PL", 28), ("TR", 26), ("SA", 24), ("BE", 16), ("IT", 27), ("CY", 28)];
        for (country, shape) in IBANS {
            let iban = iban_of(country, shape).unwrap();
            assert!(iban.starts_with(country) && iban.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()), "{iban}");
            assert_eq!(remainder(&format!("{}{}", &iban[4..], &iban[..4])), 1, "{iban}");
            if let Some((_, length)) = lengths.iter().find(|(code, _)| *code == country) {
                assert_eq!(iban.len(), *length, "{iban}");
            }
        }
    }

    #[test]
    fn the_other_numbers_have_their_length() {
        let digits = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        for _ in 0..50 {
            assert!(digits(&make("copy-account-number").unwrap(), 15) && digits(&make("copy-sort-code").unwrap(), 6));
            let swift = make("copy-swift").unwrap();
            assert!(swift.len() == 8 && swift.bytes().all(|b| b.is_ascii_uppercase()));
            assert!(below(7).unwrap() < 7);
        }
        assert_ne!(make("copy-iban").unwrap(), make("copy-iban").unwrap());
        assert!(make("other").is_err());
    }
}
