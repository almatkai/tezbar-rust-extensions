//! Chinese Numbers: writes a number in everyday and in banking numerals, and as a sum of money.
//! Works on the digits as typed, so long numbers keep every one of them.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MOST_DIGITS: usize = 100;

struct Numerals {
    digits: [&'static str; 10],
    /// Ten, hundred and thousand.
    units: [&'static str; 3],
    /// Everyday Chinese says 十二 for 12, banking numerals need 壹拾贰.
    short_ten: bool,
}

const EVERYDAY: Numerals = Numerals {
    digits: ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"],
    units: ["十", "百", "千"],
    short_ten: true,
};
const BANKING: Numerals = Numerals {
    digits: ["零", "壹", "贰", "叁", "肆", "伍", "陆", "柒", "捌", "玖"],
    units: ["拾", "佰", "仟"],
    short_ten: false,
};

impl Numerals {
    fn digit(&self, digit: u8) -> &'static str {
        self.digits[usize::from(digit % 10)]
    }

    /// Up to four digits, without zeros at the front.
    fn group(&self, digits: &[u8]) -> String {
        let (mut text, mut gap) = (String::new(), false);
        for (index, digit) in digits.iter().enumerate() {
            if *digit == 0 {
                gap = !text.is_empty();
                continue;
            }
            if gap {
                text.push_str(self.digits[0]);
                gap = false;
            }
            text.push_str(self.digit(*digit));
            if let Some(unit) = (digits.len() - 1 - index).checked_sub(1).and_then(|place| self.units.get(place)) {
                text.push_str(unit);
            }
        }
        text
    }

    /// A whole number without zeros at the front. Every eight digits get one 亿, so that very
    /// long numbers can be read too.
    fn whole(&self, digits: &[u8]) -> String {
        let (size, unit) = match digits.len() {
            0..=4 => return self.group(digits),
            5..=8 => (4, "万"),
            _ => (8, "亿"),
        };
        let (high, low) = digits.split_at(digits.len() - size);
        let mut text = self.whole(high) + unit;
        let start = low.iter().position(|digit| *digit != 0);
        if let Some(start) = start {
            if start > 0 {
                text.push_str(self.digits[0]);
            }
            text.push_str(&self.whole(&low[start..]));
        }
        text
    }

    fn integer(&self, digits: &[u8]) -> String {
        let start = digits.iter().position(|digit| *digit != 0);
        let Some(start) = start else { return self.digits[0].into() };
        let mut text = self.whole(&digits[start..]);
        // A hundred million times a hundred million is 万万亿 in modern use.
        let above = text.matches('亿').count().saturating_sub(1);
        text = text.replacen('亿', "万万", above);
        if self.short_ten && text.starts_with("一十") {
            text = text.replacen('一', "", 1);
        }
        text
    }

    fn number(&self, number: &Number) -> String {
        let mut text = String::from(if number.negative { "负" } else { "" });
        text.push_str(&self.integer(&number.whole));
        if !number.fraction.is_empty() {
            text.push('点');
            text.extend(number.fraction.iter().map(|digit| self.digit(*digit)));
        }
        text
    }
}

#[derive(Debug, PartialEq)]
struct Number {
    negative: bool,
    /// Digits before the point, without zeros at the front.
    whole: Vec<u8>,
    /// Digits after the point, without zeros at the end.
    fraction: Vec<u8>,
}

impl Number {
    fn new(negative: bool, digits: Vec<u8>, point: usize) -> Option<Self> {
        let mut whole = digits[..point.min(digits.len())].to_vec();
        let mut fraction = digits[point.min(digits.len())..].to_vec();
        whole.drain(..whole.iter().take_while(|digit| **digit == 0).count());
        while fraction.last() == Some(&0) {
            fraction.pop();
        }
        if whole.len() > MOST_DIGITS || fraction.len() > MOST_DIGITS {
            return None;
        }
        let zero = whole.is_empty() && fraction.is_empty();
        Some(Self { negative: negative && !zero, whole, fraction })
    }

    /// The digits from the first that is not zero, and the power of ten of that first one.
    fn scientific(&self) -> Option<(Vec<u8>, i64)> {
        let digits: Vec<u8> = self.whole.iter().chain(&self.fraction).copied().collect();
        let start = digits.iter().position(|digit| *digit != 0)?;
        let mut digits = digits[start..].to_vec();
        while digits.last() == Some(&0) {
            digits.pop();
        }
        Some((digits, self.whole.len() as i64 - 1 - start as i64))
    }
}

/// `Err` holds what to tell a person whose text is not a number this can write.
fn parse(raw: &str) -> Result<Number, &'static str> {
    const WRONG: &str = "Type a number such as 1024, -3.5 or 1.2e6";
    const LONG: &str = "The number is too long. The limit is 100 digits.";
    let plain: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ',' | '，' | '_' | '\''))
        .map(|c| match c {
            '０'..='９' => char::from_digit(c as u32 - '０' as u32, 10).unwrap_or(c),
            '．' | '。' => '.',
            '－' | '−' | '–' | '负' => '-',
            '＋' => '+',
            _ => c.to_ascii_lowercase(),
        })
        .collect();
    let (negative, body) = match plain.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, plain.strip_prefix('+').unwrap_or(&plain)),
    };
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = body.strip_prefix(prefix) {
            let value = u128::from_str_radix(digits, radix).ok().filter(|_| !digits.starts_with('+')).ok_or(WRONG)?;
            let digits: Vec<u8> = value.to_string().bytes().map(|b| b - b'0').collect();
            let point = digits.len();
            return Number::new(negative, digits, point).ok_or(LONG);
        }
    }
    let (body, power) = match body.split_once('e') {
        Some((body, power)) => (body, power.parse::<i64>().map_err(|_| WRONG)?),
        None => (body, 0),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let mut digits: Vec<u8> = whole.bytes().chain(fraction.bytes()).map(|b| b.wrapping_sub(b'0')).collect();
    if digits.is_empty() || digits.iter().any(|digit| *digit > 9) {
        return Err(WRONG);
    }
    if digits.len() > 4 * MOST_DIGITS || power.abs() > 2 * MOST_DIGITS as i64 {
        return Err(LONG);
    }
    let mut point = whole.len() as i64 + power;
    if point < 0 {
        digits.splice(..0, vec![0; point.unsigned_abs() as usize]);
        point = 0;
    }
    let point = point as usize;
    if point > digits.len() {
        digits.resize(point, 0);
    }
    Number::new(negative, digits, point).ok_or(LONG)
}

/// 一点二乘以十的六次方
fn scientific(number: &Number) -> String {
    let Some((digits, power)) = number.scientific() else { return "零".into() };
    let front = Number { negative: number.negative, whole: vec![digits[0]], fraction: digits[1..].to_vec() };
    let places: Vec<u8> = power.unsigned_abs().to_string().bytes().map(|b| b - b'0').collect();
    let sign = if power < 0 { "负" } else { "" };
    format!("{}乘以十的{sign}{}次方", EVERYDAY.number(&front), EVERYDAY.integer(&places))
}

/// Yuan, jiao and fen. Anything smaller than a fen is cut off, as on a bill.
fn money(number: &Number) -> String {
    let place = |index: usize| number.fraction.get(index).copied().unwrap_or(0);
    let (jiao, fen) = (place(0), place(1));
    let whole = !number.whole.is_empty();
    if !whole && jiao == 0 && fen == 0 {
        return "人民币零元整".into();
    }
    let mut text = String::from(if number.negative { "人民币负" } else { "人民币" });
    if whole {
        text.push_str(&BANKING.integer(&number.whole));
        text.push('元');
    }
    match (jiao, fen) {
        (0, 0) => text.push('整'),
        (0, fen) => {
            text.push_str(if whole { "零" } else { "" });
            text.push_str(&format!("{}分", BANKING.digit(fen)));
        }
        (jiao, 0) => text.push_str(&format!("{}角", BANKING.digit(jiao))),
        (jiao, fen) => text.push_str(&format!("{}角{}分", BANKING.digit(jiao), BANKING.digit(fen))),
    }
    text
}

fn screen(state: &mut Value, typed: &str) -> Value {
    let mut view = ui::View::default();
    let mut rows = vec![];
    match parse(typed) {
        _ if typed.trim().is_empty() => {
            rows.push(ui::empty("List.EmptyView", "Type a number", "It is written in Chinese numerals as you type.", &[]));
        }
        Err(reason) => rows.push(ui::empty("List.EmptyView", "That is not a number I can write", reason, &[])),
        Ok(number) => {
            for (id, title, text) in [
                ("everyday", "Everyday numerals", EVERYDAY.number(&number)),
                ("banking", "Banking numerals", BANKING.number(&number)),
                ("scientific", "Scientific notation", scientific(&number)),
                ("money", "Amount in yuan", money(&number)),
            ] {
                let ids = vec![view.action("Copy", "copy", text.as_str())];
                rows.push(ui::section(title, vec![ui::list_item(id, &text, "", None, ids)]));
            }
        }
    }
    let root = json!({"searchBarPlaceholder": "Type a number", "searchText": typed, "__hasServerSearch": true, "filtering": false});
    view.finish(state, "Chinese Numbers", ui::node("List", root, rows))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN | shared::SEARCH => {
            state["typed"] = json!(ui::clean_line(ui::text(payload, "searchText"), 2000));
        }
        shared::ACTION => {
            if let Some((_, text)) = ui::route(state, payload) {
                let text = text.as_str().unwrap_or_default();
                return ui::copy_text(ctx, text, &format!("Copied {}", shared::shorten(text, 60))).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    let typed = ui::text(state, "typed").to_owned();
    Ok(screen(state, &typed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four(raw: &str) -> [String; 4] {
        let number = parse(raw).unwrap();
        [EVERYDAY.number(&number), BANKING.number(&number), scientific(&number), money(&number)]
    }

    #[test]
    fn whole_numbers_are_read() {
        for (raw, everyday, banking) in [
            ("0", "零", "零"),
            ("10", "十", "壹拾"),
            ("12", "十二", "壹拾贰"),
            ("110", "一百一十", "壹佰壹拾"),
            ("1001", "一千零一", "壹仟零壹"),
            ("1010", "一千零一十", "壹仟零壹拾"),
            ("100000", "十万", "壹拾万"),
            ("120340", "十二万零三百四十", "壹拾贰万零叁佰肆拾"),
            ("100010001", "一亿零一万零一", "壹亿零壹万零壹"),
            ("100000001", "一亿零一", "壹亿零壹"),
            ("-1,234,567,890", "负十二亿三千四百五十六万七千八百九十", "负壹拾贰亿叁仟肆佰伍拾陆万柒仟捌佰玖拾"),
            ("1e12", "一万亿", "壹万亿"),
            ("1e16", "一万万亿", "壹万万亿"),
            ("9007199254740993", "九千零七万一千九百九十二亿五千四百七十四万零九百九十三", "玖仟零柒万壹仟玖佰玖拾贰亿伍仟肆佰柒拾肆万零玖佰玖拾叁"),
        ] {
            assert_eq!(four(raw)[..2], [everyday, banking], "{raw}");
        }
    }

    #[test]
    fn decimals_and_powers_are_read() {
        assert_eq!(four("1.230")[..3], ["一点二三", "壹点贰叁", "一点二三乘以十的零次方"]);
        assert_eq!(four("-0.05")[..3], ["负零点零五", "负零点零伍", "负五乘以十的负二次方"]);
        assert_eq!(four("123000")[2], "一点二三乘以十的五次方");
        assert_eq!(four("1e12")[2], "一乘以十的十二次方");
        assert_eq!(four("-0")[..3], ["零", "零", "零"]);
    }

    #[test]
    fn money_is_written_like_on_a_bill() {
        for (raw, expected) in [
            ("0", "人民币零元整"),
            ("0.001", "人民币零元整"),
            ("10", "人民币壹拾元整"),
            ("1.05", "人民币壹元零伍分"),
            ("0.05", "人民币伍分"),
            ("0.5", "人民币伍角"),
            ("20.5", "人民币贰拾元伍角"),
            ("-3.579", "人民币负叁元伍角柒分"),
        ] {
            assert_eq!(four(raw)[3], expected, "{raw}");
        }
    }

    #[test]
    fn many_spellings_are_understood() {
        for raw in ["255", "２５５", " 2 55 ", "+255", "255.", "2.55e2", "2550E-1", "0xff", "0b11111111"] {
            assert_eq!(parse(raw), parse("255"), "{raw}");
        }
        assert_eq!(parse(".5"), parse("0.50"));
        for wrong in ["", "-", ".", "abc", "1.2.3", "1e", "1e1.5", "--1", "0x", "0x+1", "0xg", "五", "👋", "1e999", &"9".repeat(101)] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
        assert!(parse(&"9".repeat(100)).is_ok());
    }
}
