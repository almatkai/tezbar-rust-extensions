//! Amounts of money as whole numbers of the smallest unit. No floating point is used anywhere:
//! a decimal number is read digit by digit.
use serde_json::Value;

/// How an amount is written.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    /// Digits after the decimal sign that are shown.
    pub digits: u32,
    /// Digits after the decimal sign in the stored number.
    pub scale: u32,
    pub group: String,
    pub decimal: String,
    pub symbol: String,
    pub symbol_first: bool,
}

impl Style {
    pub fn plain(digits: u32, symbol: &str) -> Self {
        Self { digits, scale: digits, group: ",".into(), decimal: ".".into(), symbol: symbol.into(), symbol_first: true }
    }
}

fn power(places: u32) -> i128 {
    10i128.checked_pow(places).unwrap_or(1)
}

/// Divides and rounds half away from zero.
fn rounded(value: i128, by: i128) -> i128 {
    let half = by / 2;
    if value < 0 { (value - half) / by } else { (value + half) / by }
}

/// Splits "-12.5e3" into its sign, digits and the place of the decimal point.
fn digits(raw: &str) -> Option<(bool, String, i64)> {
    let raw = raw.trim();
    let (negative, raw) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let (number, exponent) = match raw.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, exponent.parse::<i64>().ok()?),
        None => (raw, 0),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let all = format!("{whole}{fraction}");
    if all.is_empty() || all.len() > 60 || !all.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let point = i64::try_from(whole.len()).ok()?.checked_add(exponent)?;
    Some((negative, all, point))
}

/// A decimal number in units of 10^-places. Digits beyond that are rounded, half away from zero.
pub fn exact(raw: &str, places: u32) -> Option<i64> {
    let (negative, all, point) = digits(raw)?;
    let end = point.checked_add(i64::from(places))?;
    if end > 60 {
        return all.bytes().all(|b| b == b'0').then_some(0);
    }
    if end < 0 {
        return Some(0);
    }
    let end = usize::try_from(end).ok()?;
    let digit = |index: usize| all.as_bytes().get(index).map_or(0, |b| i128::from(b - b'0'));
    let mut value: i128 = 0;
    for index in 0..end {
        value = value.checked_mul(10)?.checked_add(digit(index))?;
    }
    if digit(end) >= 5 {
        value += 1;
    }
    i64::try_from(if negative { -value } else { value }).ok()
}

/// The same for a JSON number, or a number written as text.
pub fn from_json(value: &Value, places: u32) -> Option<i64> {
    match value {
        Value::Number(number) => exact(&number.to_string(), places),
        Value::String(text) => exact(text, places),
        _ => None,
    }
}

/// What a person typed, in the smallest unit of `style`. Thousands may be separated the way the
/// style does it; anything unclear is refused instead of guessed.
pub fn typed(raw: &str, style: &Style) -> Result<i64, String> {
    let example = write(123_450 * i64::try_from(power(style.scale)).unwrap_or(1) / 100, &Style { symbol: String::new(), ..style.clone() });
    let wrong = || format!("Write the amount like {example}");
    let mut text: String = raw.chars().filter(|c| !matches!(c, ' ' | '\u{a0}' | '\u{202f}')).collect();
    if !style.symbol.is_empty() {
        text = text.replacen(style.symbol.as_str(), "", 1);
    }
    let (negative, text) = match text.strip_prefix(['-', '\u{2212}']) {
        Some(rest) => (true, rest.to_owned()),
        None => (false, text.strip_prefix('+').unwrap_or(&text).to_owned()),
    };
    let decimal = if style.decimal.is_empty() { "." } else { style.decimal.as_str() };
    let (whole, fraction) = text.split_once(decimal).unwrap_or((&text, ""));
    let group = style.group.trim();
    let plain = if !group.is_empty() && whole.contains(group) {
        let parts: Vec<&str> = whole.split(group).collect();
        let first = parts.first().map_or(0, |p| p.len());
        if !(1..=3).contains(&first) || parts.iter().skip(1).any(|p| p.len() != 3) {
            return Err(wrong());
        }
        parts.concat()
    } else {
        whole.to_owned()
    };
    let numeric = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (plain.is_empty() && fraction.is_empty()) || !numeric(&plain) || !numeric(fraction) {
        return Err(wrong());
    }
    if fraction.len() > style.digits as usize {
        return Err(match style.digits {
            0 => "This currency has no decimals".into(),
            digits => format!("Use at most {digits} decimals"),
        });
    }
    let amount = exact(&format!("0{plain}.{fraction}0"), style.scale).ok_or("This amount is too large")?;
    Ok(if negative { -amount } else { amount })
}

/// The amount without its currency.
pub fn write(amount: i64, style: &Style) -> String {
    let shown = style.digits.min(style.scale);
    let value = rounded(i128::from(amount), power(style.scale - shown));
    let (unsigned, unit) = (value.unsigned_abs(), power(shown).unsigned_abs());
    let whole = (unsigned / unit).to_string();
    let mut out = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            out.push_str(&style.group);
        }
        out.push(digit);
    }
    if style.digits > 0 {
        let width = style.digits as usize;
        let fraction = format!("{:0>shown$}", unsigned % unit, shown = shown as usize);
        let fraction = if shown == 0 { String::new() } else { fraction };
        out.push_str(&style.decimal);
        out.push_str(&format!("{fraction:0<width$}"));
    }
    if !style.symbol.is_empty() {
        out = if style.symbol_first { format!("{}{out}", style.symbol) } else { format!("{out}{}", style.symbol) };
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// Decimals of a currency, for the ones that do not have two.
pub fn currency_digits(code: &str) -> u32 {
    match code.to_uppercase().as_str() {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        _ => 2,
    }
}

/// The sign of a currency, or its code and a space.
pub fn currency_sign(code: &str) -> String {
    match code.to_uppercase().as_str() {
        "USD" => "$".into(),
        "EUR" => "€".into(),
        "GBP" => "£".into(),
        "JPY" => "¥".into(),
        "INR" => "₹".into(),
        "KRW" => "₩".into(),
        "ILS" => "₪".into(),
        "VND" => "₫".into(),
        "UAH" => "₴".into(),
        "PHP" => "₱".into(),
        "AUD" => "A$".into(),
        "CAD" => "CA$".into(),
        "NZD" => "NZ$".into(),
        "HKD" => "HK$".into(),
        "BRL" => "R$".into(),
        "MXN" => "MX$".into(),
        "" => String::new(),
        other => format!("{other} "),
    }
}

/// The style of a currency given by its code.
pub fn currency(code: &str) -> Style {
    Style::plain(currency_digits(code), &currency_sign(code))
}

/// `total` in `parts` whole units of 10^-(scale-digits); what does not divide goes to the first.
pub fn share(total: i64, parts: usize, style: &Style) -> Vec<i64> {
    let Some(parts) = i64::try_from(parts).ok().filter(|n| *n > 0) else { return vec![] };
    let unit = i64::try_from(power(style.scale - style.digits.min(style.scale))).unwrap_or(1);
    let each = total / unit / parts * unit;
    (0..parts).map(|index| if index == 0 { total - each * (parts - 1) } else { each }).collect()
}

/// A sum that cannot overflow silently.
pub fn sum(amounts: impl IntoIterator<Item = i64>) -> Option<i64> {
    amounts.into_iter().try_fold(0i64, i64::checked_add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn milli() -> Style {
        Style { scale: 3, ..Style::plain(2, "$") }
    }

    #[test]
    fn json_numbers_are_read_exactly() {
        for (raw, cents) in [("0.1", 10), ("1.005", 101), ("-1.005", -101), ("1234567.89", 123_456_789), ("8.29", 829), ("1e3", 100_000), ("1.5e-2", 2), ("0", 0), ("-0.004", 0), ("0.30000000000000004", 30)] {
            assert_eq!(exact(raw, 2), Some(cents), "{raw}");
        }
        assert_eq!(exact("123456789012345.67", 2), Some(12_345_678_901_234_567));
        for bad in ["", "-", ".", "1,5", "abc", "1e", "NaN", "٣", "1.2.3", "99999999999999999999", "1e40"] {
            assert_eq!(exact(bad, 2), None, "{bad}");
        }
        assert_eq!((from_json(&json!(19.99), 2), from_json(&json!("7"), 2), from_json(&json!(null), 2)), (Some(1999), Some(700), None));
        assert_eq!((exact("0e99", 2), exact("5e-90", 2)), (Some(0), Some(0)));
    }

    #[test]
    fn typed_amounts_are_strict() {
        let euro = Style { group: ".".into(), decimal: ",".into(), symbol: "€".into(), symbol_first: false, ..milli() };
        for (raw, amount) in [("12.34", 12_340), ("-1,234.5", -1_234_500), ("$5", 5_000), (".5", 500), ("5.", 5_000), ("+3", 3_000), (" 1 000 ", 1_000_000), ("\u{2212}2", -2_000), ("-$2", -2_000)] {
            assert_eq!(typed(raw, &milli()), Ok(amount), "{raw}");
        }
        assert_eq!((typed("1.234,56 €", &euro), typed("7,5", &euro)), (Ok(1_234_560), Ok(7_500)));
        assert_eq!(typed("12.50", &euro), Err("Write the amount like 1.234,50".into()));
        for bad in ["", "-", "1,23", "12,34,567", "1.234", "abc", "1e3", "١", "😀", "--1", "1.2.3", "1,,000", &"9".repeat(40)] {
            assert!(typed(bad, &milli()).is_err(), "{bad}");
        }
        let yen = Style::plain(0, "¥");
        assert_eq!((typed("1500", &yen), typed("15.0", &yen).is_err()), (Ok(1500), true));
        let dinar = Style::plain(3, "");
        assert_eq!((typed("1.234", &dinar), write(1234, &dinar)), (Ok(1234), "1.234".into()));
    }

    #[test]
    fn amounts_are_written() {
        assert_eq!(write(-1_234_560, &milli()), "-$1,234.56");
        assert_eq!([0, 5, 995, -4].map(|n| write(n, &milli())), ["$0.00", "$0.01", "$1.00", "$0.00"]);
        assert_eq!(write(i64::MIN, &Style::plain(2, "")), "-92,233,720,368,547,758.08");
        let none = Style { digits: 0, symbol: "¥".into(), ..milli() };
        assert_eq!((write(1_500_000, &none), write(1_500, &currency("JPY"))), ("¥1,500".into(), "¥1,500".into()));
        assert_eq!((write(1050, &currency("CHF")), write(1050, &currency("eur"))), ("CHF 10.50".into(), "€10.50".into()));
        let three = Style { digits: 3, scale: 2, ..Style::plain(3, "") };
        assert_eq!(write(1234, &three), "12.340");
    }

    #[test]
    fn a_split_always_adds_up() {
        assert_eq!(share(10_000, 3, &milli()), [3_340, 3_330, 3_330]);
        assert_eq!(share(-10_000, 3, &milli()), [-3_340, -3_330, -3_330]);
        assert_eq!((share(5, 0, &milli()).len(), share(0, 2, &milli())), (0, vec![0, 0]));
        for total in [-12_345, 1, 99_990, 7_770] {
            assert_eq!(sum(share(total, 7, &milli())), Some(total));
        }
        assert_eq!(sum([i64::MAX, 1]), None);
    }
}
