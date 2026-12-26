//! Amounts, prices and changes as Zerion writes them.
use crate::kit;

pub const MINUS: &str = "\u{2212}";

fn trimmed(text: String) -> String {
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

/// Four digits that count, for numbers below one: 0.00012346.
fn small(size: f64) -> String {
    let exponent: usize = format!("{size:.3e}").rsplit_once("e-").and_then(|(_, places)| places.parse().ok()).unwrap_or(0);
    trimmed(format!("{size:.*}", (exponent + 3).min(20)))
}

/// 1.23M, 4.5B: at most two decimals.
pub fn compact(number: f64) -> String {
    let size = number.abs();
    let (short, unit) = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")].into_iter().find(|(limit, _)| size >= *limit).map_or((size, ""), |(limit, unit)| (size / limit, unit));
    format!("{}{unit}", trimmed(format!("{short:.2}")))
}

/// An amount of a token.
pub fn quantity(number: f64) -> String {
    let size = number.abs();
    match size {
        0.0 => "0".into(),
        s if s < 0.000_001 => "<0.000001".into(),
        s if s >= 1e6 => compact(s),
        s if s >= 1000.0 => kit::grouped(s),
        s if s >= 1.0 => trimmed(format!("{s:.4}")),
        s => small(s),
    }
}

/// Dollars with cents, and without them from a million on.
pub fn usd(number: f64) -> String {
    let (size, sign) = (number.abs(), if number < 0.0 { "-" } else { "" });
    if size >= 1e6 {
        return format!("{sign}${}", kit::commas(&format!("{size:.0}")));
    }
    let text = format!("{size:.2}");
    let (whole, cents) = text.split_once('.').unwrap_or((&text, "00"));
    format!("{sign}${}.{cents}", kit::commas(whole))
}

/// The price of a token: more digits below a dollar.
pub fn price(number: f64) -> String {
    let size = number.abs();
    if size == 0.0 || size >= 1.0 { usd(number) } else { format!("${}", small(size)) }
}

/// The worth of a transfer.
pub fn fiat(number: f64) -> String {
    let size = number.abs();
    if size > 0.0 && size < 0.01 { "<$0.01".into() } else { usd(size) }
}

fn sign(number: f64) -> &'static str {
    if number >= 0.0 { "+" } else { MINUS }
}

pub fn signed_usd(number: f64) -> String {
    format!("{}{}", sign(number), usd(number.abs()))
}

pub fn signed_percent(percent: f64) -> String {
    let size = percent.abs();
    let digits = if size < 1.0 { 2 } else { 1 };
    format!("{}{size:.digits$}%", sign(percent))
}

/// A change of value for the end of a row: "-3% ($12.40)".
pub fn change(percent: f64, dollars: f64) -> String {
    let whole = format!("{percent:.0}");
    format!("{}% (${:.2})", if whole == "-0" { "0" } else { &whole }, dollars.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for (number, text) in [(0.0, "0"), (1e-9, "<0.000001"), (0.000123456, "0.0001235"), (0.5, "0.5"), (1.0, "1"), (12.345678, "12.3457"), (1234.567, "1,234.57"), (2_345_678.0, "2.35M"), (4.2e13, "42T")] {
            assert_eq!(quantity(number), text, "{number}");
        }
        for (number, text) in [(0.0, "$0.00"), (1234.5, "$1,234.50"), (-3.0, "-$3.00"), (1_234_567.9, "$1,234,568")] {
            assert_eq!(usd(number), text, "{number}");
        }
        assert_eq!((price(0.012345), price(3.0), price(1e-12)), ("$0.01235".into(), "$3.00".into(), "$0.000000000001".into()));
        assert_eq!((fiat(0.001), fiat(12.0), fiat(5e6)), ("<$0.01".into(), "$12.00".into(), "$5,000,000".into()));
    }

    #[test]
    fn changes() {
        assert_eq!((signed_usd(-2.5), signed_percent(0.123), signed_percent(-12.34)), (format!("{MINUS}$2.50"), "+0.12%".into(), format!("{MINUS}12.3%")));
        assert_eq!((change(-0.3, 1.0), change(5.4, -2.0)), ("0% ($1.00)".into(), "5% ($2.00)".into()));
    }
}
