//! Numbers the way JavaScript reads, rounds and writes them, so that results equal the originals'.

/// The digits at the start of a text, and what follows them.
fn digits(raw: &str) -> (&str, &str) {
    raw.split_at(raw.bytes().take_while(u8::is_ascii_digit).count())
}

/// The sign at the start of a text, and what follows it.
fn sign(raw: &str) -> (f64, &str) {
    match raw.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, raw.strip_prefix('+').unwrap_or(raw)),
    }
}

/// `parseFloat`: the number a text starts with, whatever follows it.
pub fn parse_float(raw: &str) -> f64 {
    let (sign, rest) = sign(raw.trim_start());
    if rest.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let (whole, tail) = digits(rest);
    let fraction = tail.strip_prefix('.').map(|tail| digits(tail).0).unwrap_or_default();
    if whole.is_empty() && fraction.is_empty() {
        return f64::NAN;
    }
    let after = match tail.strip_prefix('.') {
        Some(tail) => digits(tail).1,
        None => tail,
    };
    let mut number = format!("0{whole}.{fraction}0");
    if let Some(power) = after.strip_prefix(['e', 'E']) {
        let (minus, power) = match power.strip_prefix('-') {
            Some(power) => ("-", power),
            None => ("", power.strip_prefix('+').unwrap_or(power)),
        };
        let power = digits(power).0;
        if !power.is_empty() {
            number.push_str(&format!("e{minus}{power}"));
        }
    }
    sign * number.parse().unwrap_or(f64::NAN)
}

/// `parseInt` with base ten.
pub fn parse_int(raw: &str) -> f64 {
    let (sign, rest) = sign(raw.trim_start());
    let whole = digits(rest).0;
    if whole.is_empty() { f64::NAN } else { sign * whole.parse().unwrap_or(f64::NAN) }
}

/// `toString`: the shortest digits that mean the same number.
pub fn write(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value == 0.0 {
        return "0".into();
    }
    let minus = if value < 0.0 { "-" } else { "" };
    if value.is_infinite() {
        return format!("{minus}Infinity");
    }
    let short = format!("{:e}", value.abs());
    let (mantissa, power) = short.split_once('e').unwrap_or((&short, "0"));
    let figures = mantissa.replace('.', "");
    let power: i32 = power.parse().unwrap_or(0);
    let length = i32::try_from(figures.len()).unwrap_or(i32::MAX);
    let zeros = |n: i32| "0".repeat(usize::try_from(n).unwrap_or(0));
    let body = if !(-6..21).contains(&power) {
        let (first, rest) = figures.split_at(1);
        let point = if rest.is_empty() { "" } else { "." };
        format!("{first}{point}{rest}e{}{}", if power < 0 { '-' } else { '+' }, power.abs())
    } else if power < 0 {
        format!("0.{}{figures}", zeros(-power - 1))
    } else if power + 1 >= length {
        format!("{figures}{}", zeros(power + 1 - length))
    } else {
        let (whole, rest) = figures.split_at(usize::try_from(power + 1).unwrap_or(0));
        format!("{whole}.{rest}")
    };
    format!("{minus}{body}")
}

/// `parseFloat(value.toFixed(places))`: rounds by the exact value, and a tie away from zero.
pub fn round(value: f64, places: usize) -> f64 {
    if !value.is_finite() || value.abs() >= 1e21 {
        return value;
    }
    // No number of this type has more than 1074 decimals, so this text is exact.
    let exact = format!("{:.1074}", value.abs());
    let (whole, fraction) = exact.split_once('.').unwrap_or((&exact, ""));
    let (kept, rest) = fraction.split_at(places.min(fraction.len()));
    let mut figures: Vec<u8> = whole.bytes().chain(kept.bytes()).collect();
    if rest.as_bytes().first().is_some_and(|next| *next >= b'5') {
        for figure in figures.iter_mut().rev() {
            if *figure == b'9' {
                *figure = b'0';
            } else {
                *figure += 1;
                break;
            }
        }
        if figures.iter().all(|figure| *figure == b'0') {
            figures.insert(0, b'1');
        }
    }
    let figures = String::from_utf8(figures).unwrap_or_default();
    let (whole, fraction) = figures.split_at(figures.len() - kept.len());
    let rounded: f64 = format!("{whole}.{fraction}").parse().unwrap_or(f64::NAN);
    if value < 0.0 { -rounded } else { rounded }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_read_like_parse_float() {
        for (raw, expected) in [
            ("1.5", "1.5"), ("  -12abc", "-12"), ("+.5", "0.5"), ("5.", "5"), ("1e3x", "1000"), ("1e", "1"), ("1e+", "1"), ("2E-2", "0.02"),
            ("-Infinityx", "-Infinity"), ("1,5", "1"), ("1_000", "1"), ("-0", "0"), ("0x10", "0"), ("1e999", "Infinity"), ("1.2.3", "1.2"),
            ("", "NaN"), ("abc", "NaN"), (".", "NaN"), ("-", "NaN"), ("e5", "NaN"), ("Привет 1", "NaN"), ("１", "NaN"), ("infinity", "NaN"),
        ] {
            assert_eq!(write(parse_float(raw)), expected, "{raw:?}");
        }
        assert_eq!(write(parse_float(&"9".repeat(5000))), "Infinity");
    }

    #[test]
    fn texts_are_read_like_parse_int() {
        for (raw, expected) in [(" 24px", "24"), ("-3.9", "-3"), ("+7", "7"), ("007", "7"), ("1e3", "1"), ("", "NaN"), ("px", "NaN"), ("👋", "NaN")] {
            assert_eq!(write(parse_int(raw)), expected, "{raw:?}");
        }
        assert_eq!(write(parse_int("1000000000000000000000000")), "1e+24");
    }

    /// The expected texts were printed by Node.js.
    #[test]
    fn numbers_are_written_like_javascript() {
        for (value, expected) in [
            (0.1 + 0.2, "0.30000000000000004"), (1e21, "1e+21"), (1.5e300, "1.5e+300"), (123_456_789_012_345_680_000.0, "123456789012345680000"),
            (1e-6, "0.000001"), (1.25e-6, "0.00000125"), (1e-7, "1e-7"), (-1.25e-9, "-1.25e-9"), (100.0, "100"), (-2.5, "-2.5"), (5e-324, "5e-324"), (-0.0, "0"),
        ] {
            assert_eq!(write(value), expected);
        }
    }

    /// The expected values were printed by Node.js as well: 1.005 is a little less than it looks,
    /// 0.125 is an exact tie.
    #[test]
    fn rounding_is_exact() {
        for (value, places, expected) in [
            (1.005, 2, "1"), (0.125, 2, "0.13"), (-0.125, 2, "-0.13"), (2.5, 0, "3"), (0.0005, 3, "0.001"), (1.0005, 3, "1"), (1.0015, 3, "1.002"), (999.9996, 3, "1000"),
            (0.004, 2, "0"), (-0.004, 2, "0"), (9.995, 2, "9.99"), (1e20, 3, "100000000000000000000"), (1e22, 3, "1e+22"), (f64::INFINITY, 3, "Infinity"), (f64::NAN, 2, "NaN"),
        ] {
            assert_eq!(write(round(value, places)), expected, "{value} to {places}");
        }
    }
}
