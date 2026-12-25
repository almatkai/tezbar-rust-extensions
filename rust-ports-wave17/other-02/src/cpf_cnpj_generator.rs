//! Random but valid Brazilian tax numbers for tests.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

/// Evenly spread random digits.
fn digits(count: usize) -> Result<Vec<u32>, String> {
    let mut found = Vec::with_capacity(count);
    while found.len() < count {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| "The system gave no random numbers")?;
        // 250 is the largest multiple of ten in a byte.
        found.extend(bytes.iter().filter(|b| **b < 250).map(|b| u32::from(b % 10)).take(count - found.len()));
    }
    Ok(found)
}

/// The check digit: weights count up from 2, from the last digit to the first, and start again
/// after `highest`.
fn check(digits: &[u32], highest: u32) -> u32 {
    let sum: u32 = digits.iter().rev().zip((2..=highest).cycle()).map(|(digit, weight)| digit * weight).sum();
    match sum % 11 {
        0 | 1 => 0,
        rest => 11 - rest,
    }
}

fn complete(mut digits: Vec<u32>, highest: u32) -> String {
    for _ in 0..2 {
        digits.push(check(&digits, highest));
    }
    digits.iter().map(u32::to_string).collect()
}

fn cpf() -> Result<String, String> {
    let mut digits = digits(9)?;
    // Numbers of one repeated digit pass the check but are not valid.
    if digits.iter().all(|d| *d == digits[0]) {
        digits[8] = (digits[8] + 1) % 10;
    }
    let all = complete(digits, 11);
    Ok(format!("{}.{}.{}-{}", &all[..3], &all[3..6], &all[6..9], &all[9..]))
}

fn cnpj() -> Result<String, String> {
    let mut digits = digits(8)?;
    // 0001 is the main office of a company.
    digits.extend([0, 0, 0, 1]);
    let all = complete(digits, 9);
    Ok(format!("{}.{}.{}/{}-{}", &all[..2], &all[2..5], &all[5..8], &all[8..12], &all[12..]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let number = if command == "cpf" { cpf()? } else { cnpj()? };
    kit::copy_text(ctx, &number).await?;
    if payload["preferences"]["pasteToApplication"] == true {
        kit::paste(ctx, &number).await?;
    }
    Ok(sdk::no_view("Copied to clipboard!"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_digits_of_known_numbers() {
        // Numbers used as examples in public documentation.
        assert_eq!(complete(vec![1, 1, 1, 4, 4, 4, 7, 7, 7], 11), "11144477735");
        assert_eq!(complete(vec![1, 1, 2, 2, 2, 3, 3, 3, 0, 0, 0, 1], 9), "11222333000181");
    }

    #[test]
    fn numbers_have_their_form() {
        for _ in 0..500 {
            let (cpf, cnpj) = (cpf().unwrap(), cnpj().unwrap());
            let shape = |text: &str| text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect::<String>();
            assert_eq!((shape(&cpf).as_str(), shape(&cnpj).as_str()), ("000.000.000-00", "00.000.000/0000-00"));
            let plain: Vec<u32> = cpf.chars().filter_map(|c| c.to_digit(10)).collect();
            assert!(plain[..9].iter().any(|d| *d != plain[0]));
            assert_eq!(complete(plain[..9].to_vec(), 11), plain.iter().map(u32::to_string).collect::<String>());
            assert!(cnpj.contains("/0001-"));
        }
        let many = digits(5000).unwrap();
        assert!((0..10).all(|d| many.contains(&d)));
    }
}
