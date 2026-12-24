//! Numbers, rates and trust levels as Kurslog shows them. Rates arrive as ordinary JSON numbers
//! and every result is an estimate, so ordinary arithmetic is exact enough here.
use crate::kit;
use serde_json::Value;
use tezbar_port_kit::ui;

const NONE: &str = "—";

/// Whole numbers from 10 000 on, two or three decimals below, more for very small values.
pub fn number(value: f64) -> String {
    if !value.is_finite() {
        return NONE.into();
    }
    let size = value.abs();
    let text = if size >= 10_000.0 || size.fract() == 0.0 {
        format!("{size:.0}")
    } else if size < 0.1 {
        let decimals = (3.0 - size.log10().floor()).clamp(4.0, 12.0) as usize;
        format!("{size:.decimals$}").trim_end_matches('0').trim_end_matches('.').to_owned()
    } else if size.fract() < 0.1 {
        format!("{size:.3}")
    } else {
        format!("{size:.2}")
    };
    let (whole, fraction) = text.split_once('.').map_or((text.as_str(), None), |(w, f)| (w, Some(f)));
    let sign = if value < 0.0 { "-" } else { "" };
    let fraction = fraction.map(|digits| format!(".{digits}")).unwrap_or_default();
    format!("{sign}{}{fraction}", kit::group(whole, ' '))
}

/// What one unit gives, or `None` when there is no usable rate.
pub fn ratio(rate: &Value) -> Option<f64> {
    let (give, get) = (kit::number(&rate["rate_in"])?, kit::number(&rate["rate_out"])?);
    Some(get / give).filter(|ratio| give > 0.0 && ratio.is_finite() && *ratio > 0.0)
}

/// `1 USDT ≈ 46.61 UAH`, turned around when one unit gives very little.
pub fn rate(rate: &Value, from: &str, to: &str) -> String {
    match ratio(rate) {
        None => "Rate not available".into(),
        Some(ratio) if ratio >= 0.1 => format!("1 {from} ≈ {} {to}", number(ratio)),
        Some(ratio) => format!("{} {from} ≈ 1 {to}", number(1.0 / ratio)),
    }
}

/// `1000 USDT ≈ 46 607 UAH`.
pub fn exchange(amount: f64, rate: &Value, from: &str, to: &str) -> String {
    match ratio(rate) {
        None => "Rate not available".into(),
        Some(ratio) => format!("{} {from} ≈ {} {to}", number(amount), number(amount * ratio)),
    }
}

/// Reads `1000`, `1 000.5` and `0,5`. `1,000` can mean two things, so it is refused.
pub fn amount(text: &str) -> Option<f64> {
    let plain: String = text.chars().filter(|c| !c.is_whitespace()).take(40).collect();
    let (whole, fraction) = plain.split_once(['.', ',']).unwrap_or((&plain, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let unclear = plain.contains(',') && fraction.len() == 3 && !whole.trim_start_matches('0').is_empty();
    if whole.len() > 18 || fraction.len() > 18 || !digits(whole) || !digits(fraction) || unclear {
        return None;
    }
    format!("0{whole}.{fraction}0").parse().ok().filter(|amount| *amount > 0.0)
}

/// How much Kurslog trusts an exchanger, from 4 (most) to 0, and the name of that level.
pub fn trust(badge: &str) -> (u8, &'static str) {
    match badge {
        "diamond_status_badge" => (4, "Diamond"),
        "premium_status_badge" => (3, "Premium"),
        "gold_status_badge" => (2, "Gold"),
        "new_status_badge" => (1, "New"),
        _ => (0, ""),
    }
}

/// The name of the trust level that the service sent, or the usual one for the badge.
pub fn trust_name(row: &Value) -> String {
    let sent = ui::clean_line(ui::text(row, "trust_status_label"), 60);
    if sent.is_empty() { trust(ui::text(row, "trust_status_css_class")).1.into() } else { sent }
}

/// Text without HTML tags.
pub fn plain(html: &str) -> String {
    let mut inside = false;
    let text: String = html
        .chars()
        .take(20_000)
        .filter(|c| match c {
            '<' => {
                inside = true;
                false
            }
            '>' if inside => {
                inside = false;
                false
            }
            _ => !inside,
        })
        .collect();
    let mut text = text;
    for (code, mark) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")] {
        text = text.replace(code, mark);
    }
    ui::clean_line(&text, 1000)
}

/// Short words for the codes that an exchanger attaches to a rate.
pub fn conditions(codes: &str) -> Vec<String> {
    let codes = codes.split(',').map(str::trim).filter(|code| !code.is_empty()).take(20);
    let words = codes.map(|code| match code {
        "manual" => "Handled by hand".into(),
        "verifying" => "Needs identity documents".into(),
        "reg" => "Needs an account".into(),
        "cardverify" => "Needs card verification".into(),
        "floating" => "Rate can change".into(),
        other => ui::clean_line(other, 60),
    });
    words.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_get_sensible_decimals() {
        for (value, expected) in [
            (0.0, "0"),
            (1000.0, "1 000"),
            (46.606, "46.61"),
            (46.0512, "46.051"),
            (1234.567, "1 234.57"),
            (46606.786, "46 607"),
            (0.021456, "0.02146"),
            (0.00001234567, "0.00001235"),
            (0.05, "0.05"),
            (-1234.5, "-1 234.50"),
            (f64::NAN, "—"),
        ] {
            assert_eq!(number(value), expected);
        }
        number(f64::MAX);
        number(f64::MIN_POSITIVE);
    }

    #[test]
    fn small_rates_are_turned_around() {
        assert_eq!(rate(&json!({"rate_in": 1, "rate_out": 46.60678642}), "USDT", "UAH"), "1 USDT ≈ 46.61 UAH");
        assert_eq!(rate(&json!({"rate_in": 65000, "rate_out": 1}), "USDT", "BTC"), "65 000 USDT ≈ 1 BTC");
        assert_eq!(rate(&json!({"rate_in": "2", "rate_out": "1"}), "A", "B"), "1 A ≈ 0.50 B");
        for bad in [json!({}), json!({"rate_in": 0, "rate_out": 1}), json!({"rate_in": 1, "rate_out": -1})] {
            assert_eq!(rate(&bad, "A", "B"), "Rate not available");
        }
        assert_eq!(exchange(1000.0, &json!({"rate_in": 1, "rate_out": 46.6}), "USDT", "UAH"), "1 000 USDT ≈ 46 600 UAH");
    }

    #[test]
    fn amounts_are_read_carefully() {
        for (text, expected) in [("1000", 1000.0), ("46 607", 46607.0), ("0,5", 0.5), ("0.125", 0.125), ("0,125", 0.125), (".5", 0.5)] {
            assert_eq!(amount(text), Some(expected), "{text}");
        }
        let long = "9".repeat(9000);
        for bad in ["", "0", "-1", "1,000", "1.2.3", "1e5", "abc", "٣", "NaN", "inf", &long] {
            assert_eq!(amount(bad), None, "{bad}");
        }
    }

    #[test]
    fn html_becomes_text() {
        assert_eq!(plain("<p>Works&nbsp;since <b>2015</b></p>"), "Works since 2015");
        assert_eq!(plain("a <b"), "a");
        assert_eq!(plain("&amp;lt;"), "&lt;");
    }

    #[test]
    fn conditions_are_explained() {
        assert_eq!(conditions("manual, floating,,x"), ["Handled by hand", "Rate can change", "x"]);
        assert!(conditions("").is_empty());
    }
}
