//! Amounts in Stripe's smallest currency unit, as integers all the way.

/// Digits after the decimal point that Stripe counts in for a currency.
pub fn decimals(currency: &str) -> usize {
    match currency.to_ascii_uppercase().as_str() {
        "BIF" | "CLP" | "DJF" | "GNF" | "JPY" | "KMF" | "KRW" | "MGA" | "PYG" | "RWF" | "VND" | "VUV" | "XAF"
        | "XOF" | "XPF" => 0,
        "BHD" | "JOD" | "KWD" | "OMR" | "TND" => 3,
        _ => 2,
    }
}

/// The smallest step Stripe accepts, in its own unit. The króna and the Ugandan shilling have
/// no cents but are still sent as if they had; three-decimal amounts must end in a zero.
fn step(currency: &str) -> i64 {
    match currency.to_ascii_uppercase().as_str() {
        "ISK" | "UGX" => 100,
        other if decimals(other) == 3 => 10,
        _ => 1,
    }
}

pub fn is_currency(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_alphabetic())
}

/// `1234` in USD is "12.34 USD", in JPY "1,234 JPY".
pub fn format(amount: i64, currency: &str) -> String {
    let places = decimals(currency);
    let digits = format!("{:0>width$}", amount.unsigned_abs(), width = places + 1);
    let (whole, part) = digits.split_at(digits.len() - places);
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if amount < 0 { "-" } else { "" };
    let point = if places > 0 { "." } else { "" };
    format!("{sign}{grouped}{point}{part} {}", currency.to_uppercase())
}

/// Reads digits with an optional decimal part as an integer with `places` decimals.
fn scaled(text: &str, places: usize) -> Result<i64, String> {
    const WRONG: &str = "Enter a number such as 25 or 10.50.";
    let text = text.trim();
    let comma = text.rsplit_once(',').filter(|(whole, part)| !whole.contains(',') && !part.contains('.') && part.len() != 3);
    let (whole, part) = match (text.split_once('.'), comma) {
        (Some(parts), None) | (None, Some(parts)) => parts,
        (None, None) => (text, ""),
        _ => return Err(WRONG.into()),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(part) || (part.is_empty() && text.ends_with(['.', ','])) {
        return Err(WRONG.into());
    }
    let part = part.trim_end_matches('0');
    if part.len() > places {
        return Err(match places {
            0 => "This currency has no decimals. Enter a whole number.".into(),
            n => format!("Use at most {n} digits after the point."),
        });
    }
    format!("{whole}{part:0<places$}").parse().map_err(|_| "That number is too large.".into())
}

/// Turns what a person typed into Stripe's unit. Never rounds.
pub fn parse(text: &str, currency: &str) -> Result<i64, String> {
    let amount = scaled(text, decimals(currency))?;
    if amount == 0 {
        return Err("The amount must be more than zero.".into());
    }
    if amount % step(currency) != 0 {
        return Err(match step(currency) {
            100 => format!("Stripe takes only whole amounts in {}.", currency.to_uppercase()),
            _ => format!("Stripe takes at most 2 digits after the point in {}.", currency.to_uppercase()),
        });
    }
    if amount > 99_999_999 {
        return Err("Stripe accepts amounts of up to 8 digits.".into());
    }
    Ok(amount)
}

/// A percentage as Stripe wants it: more than 0, up to 100, at most two decimals.
pub fn percent(text: &str) -> Result<String, String> {
    let hundredths = scaled(text.trim().trim_end_matches('%'), 2)?;
    if !(1..=10_000).contains(&hundredths) {
        return Err("The discount must be more than 0 and at most 100 percent.".into());
    }
    Ok(match (hundredths / 100, hundredths % 100) {
        (whole, 0) => whole.to_string(),
        (whole, part) => format!("{whole}.{part:02}").trim_end_matches('0').to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_follow_the_currency() {
        assert_eq!(format(1234, "usd"), "12.34 USD");
        assert_eq!(format(5, "eur"), "0.05 EUR");
        assert_eq!(format(1234, "jpy"), "1,234 JPY");
        assert_eq!(format(1_234_560, "kwd"), "1,234.560 KWD");
        assert_eq!(format(-123_456_789, "usd"), "-1,234,567.89 USD");
        assert_eq!(format(0, "krw"), "0 KRW");
        assert_eq!(format(i64::MIN, "jpy"), "-9,223,372,036,854,775,808 JPY");
    }

    #[test]
    fn typed_amounts_are_exact() {
        assert_eq!(parse("10", "usd"), Ok(1000));
        assert_eq!(parse(" 10.5 ", "usd"), Ok(1050));
        assert_eq!(parse("0.29", "usd"), Ok(29));
        assert_eq!(parse("19,99", "eur"), Ok(1999));
        assert_eq!(parse("500", "jpy"), Ok(500));
        assert_eq!(parse("500.00", "jpy"), Ok(500));
        assert_eq!(parse("1.23", "kwd"), Ok(1230));
        assert_eq!(parse("100", "isk"), Ok(10_000));
    }

    #[test]
    fn doubtful_amounts_are_refused() {
        for (text, currency) in [
            ("", "usd"), ("abc", "usd"), ("-5", "usd"), ("1.234", "usd"), ("1.", "usd"), (".5", "usd"), ("1,000", "usd"),
            ("1,000.50", "usd"), ("1.2.3", "usd"), ("0", "usd"), ("5.5", "jpy"), ("1.234", "kwd"), ("10.50", "isk"),
            ("\u{661}\u{662}", "usd"), ("1e5", "usd"), ("99999999999999999999", "usd"), ("1000000.00", "usd"),
        ] {
            assert!(parse(text, currency).is_err(), "{text} {currency}");
        }
    }

    #[test]
    fn percentages_have_limits() {
        assert_eq!(percent("25%").as_deref(), Ok("25"));
        assert_eq!(percent("12.50").as_deref(), Ok("12.5"));
        assert_eq!(percent("0.05").as_deref(), Ok("0.05"));
        assert_eq!(percent("100").as_deref(), Ok("100"));
        for bad in ["0", "100.01", "-1", "1.234", "ten", ""] {
            assert!(percent(bad).is_err(), "{bad}");
        }
    }
}
