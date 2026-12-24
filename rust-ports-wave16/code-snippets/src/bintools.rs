//! Binary Tools: a calculator for numbers in base 2, 8, 10 and 16 that also shows how floating
//! point numbers are stored.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const DEPTH: usize = 200;
const LENGTH: usize = 4000;

/// Whole numbers stay exact as long as they fit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Num {
    Int(i128),
    Real(f64),
}

impl Num {
    fn real(self) -> f64 {
        match self {
            Num::Int(n) => n as f64,
            Num::Real(x) => x,
        }
    }

    fn from_real(x: f64) -> Result<Self, String> {
        if !x.is_finite() {
            return Err("The result is too large".into());
        }
        let whole = x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0;
        Ok(if whole { Num::Int(x as i128) } else { Num::Real(x) })
    }

    fn apply(self, operator: char, other: Self) -> Result<Self, String> {
        let zero = other.real() == 0.0;
        if zero && matches!(operator, '/' | '%') {
            return Err("Division by zero".into());
        }
        if let (Num::Int(a), Num::Int(b)) = (self, other) {
            let exact = match operator {
                '+' => a.checked_add(b),
                '-' => a.checked_sub(b),
                '*' => a.checked_mul(b),
                '/' => a.checked_rem(b).filter(|rest| *rest == 0).and_then(|_| a.checked_div(b)),
                '%' => a.checked_rem(b),
                _ => u32::try_from(b).ok().and_then(|b| a.checked_pow(b)),
            };
            if let Some(n) = exact {
                return Ok(Num::Int(n));
            }
        }
        let (a, b) = (self.real(), other.real());
        Self::from_real(match operator {
            '+' => a + b,
            '-' => a - b,
            '*' => a * b,
            '/' => a / b,
            '%' => a % b,
            _ => a.powf(b),
        })
    }

    /// The number in base 2^`bits`, exact, with a point if it has a fraction.
    fn radix(self, bits: usize) -> String {
        let (negative, mut whole, mut fraction) = match self {
            Num::Int(n) => (n < 0, format!("{:b}", n.unsigned_abs()), String::new()),
            Num::Real(x) => {
                let (whole, fraction) = expand(x.abs());
                (x < 0.0, whole, fraction)
            }
        };
        whole.insert_str(0, &"0".repeat((bits - whole.len() % bits) % bits));
        fraction.push_str(&"0".repeat((bits - fraction.len() % bits) % bits));
        let digits = |text: &str| -> String {
            let digit = |chunk: &[u8]| chunk.iter().fold(0, |sum, bit| sum * 2 + u32::from(*bit - b'0'));
            text.as_bytes().chunks(bits).filter_map(|chunk| char::from_digit(digit(chunk), 16)).collect()
        };
        let (whole, fraction) = (digits(&whole), digits(&fraction));
        let whole = Some(whole.trim_start_matches('0')).filter(|w| !w.is_empty()).unwrap_or("0");
        let fraction = fraction.trim_end_matches('0');
        let point = if fraction.is_empty() { "" } else { "." };
        format!("{}{whole}{point}{fraction}", if negative { "-" } else { "" })
    }

    fn decimal(self) -> String {
        match self {
            Num::Int(n) => n.to_string(),
            Num::Real(x) => x.to_string(),
        }
    }
}

/// The binary digits before and after the point of a positive number.
fn expand(x: f64) -> (String, String) {
    let stored = x.to_bits();
    let exponent = ((stored >> 52) & 0x7ff) as i32;
    let mantissa = stored & ((1 << 52) - 1);
    let (mantissa, exponent) = if exponent == 0 { (mantissa, -1074) } else { (mantissa | (1 << 52), exponent - 1075) };
    let mut digits = format!("{mantissa:b}");
    if exponent >= 0 {
        digits.push_str(&"0".repeat(exponent as usize));
        return (digits, String::new());
    }
    let after = exponent.unsigned_abs() as usize;
    if digits.len() <= after {
        digits.insert_str(0, &"0".repeat(after + 1 - digits.len()));
    }
    let fraction = digits.split_off(digits.len() - after);
    (digits, fraction)
}

struct Reader<'a> {
    rest: &'a [char],
    depth: usize,
    kinds: Vec<&'static str>,
    fraction: bool,
}

impl Reader<'_> {
    fn take(&mut self, wanted: &[char]) -> Option<char> {
        let next = self.rest.first().copied().filter(|c| wanted.contains(c))?;
        self.rest = &self.rest[1..];
        Some(next)
    }

    fn sum(&mut self) -> Result<Num, String> {
        let mut left = self.product()?;
        while let Some(operator) = self.take(&['+', '-']) {
            left = left.apply(operator, self.product()?)?;
        }
        Ok(left)
    }

    fn product(&mut self) -> Result<Num, String> {
        let mut left = self.signed()?;
        while let Some(operator) = self.take(&['*', '/', '%']) {
            left = left.apply(operator, self.signed()?)?;
        }
        Ok(left)
    }

    fn signed(&mut self) -> Result<Num, String> {
        let mut negative = false;
        while let Some(sign) = self.take(&['-', '+']) {
            negative ^= sign == '-';
        }
        let value = self.power()?;
        if !negative {
            return Ok(value);
        }
        Ok(match value {
            Num::Int(n) => n.checked_neg().map_or(Num::Real(-(n as f64)), Num::Int),
            Num::Real(x) => Num::Real(-x),
        })
    }

    fn power(&mut self) -> Result<Num, String> {
        self.depth += 1;
        if self.depth > DEPTH {
            return Err("This calculation is nested too deeply".into());
        }
        let base = if self.take(&['(']).is_some() {
            let inner = self.sum()?;
            // A missing bracket at the end is still being typed.
            if self.take(&[')']).is_none() && !self.rest.is_empty() {
                return Err(self.unexpected());
            }
            inner
        } else {
            self.literal()?
        };
        let result = if self.take(&['^']).is_some() { base.apply('^', self.signed()?)? } else { base };
        self.depth -= 1;
        Ok(result)
    }

    fn unexpected(&self) -> String {
        match self.rest.first() {
            Some(c) => format!("\"{c}\" does not belong here"),
            None => "A number is missing".into(),
        }
    }

    fn literal(&mut self) -> Result<Num, String> {
        let prefix: String = self.rest.iter().take(2).collect::<String>().to_lowercase();
        let (radix, kind) = match prefix.as_str() {
            "0b" => (2, "Binary"),
            "0o" => (8, "Octal"),
            "0x" => (16, "Hexadecimal"),
            _ => (10, "Decimal"),
        };
        if radix != 10 {
            self.rest = &self.rest[2..];
        }
        let digits = |rest: &[char]| rest.iter().take_while(|c| c.is_digit(radix)).count();
        let count = digits(self.rest);
        let (whole, mut rest) = self.rest.split_at(count);
        let mut fraction: &[char] = &[];
        if matches!(rest.first(), Some('.' | ',')) {
            let count = digits(&rest[1..]);
            (fraction, rest) = rest[1..].split_at(count);
        }
        if whole.is_empty() && fraction.is_empty() {
            return Err(if radix == 10 { self.unexpected() } else { format!("Type digits after {prefix}") });
        }
        if let Some(wrong) = rest.first().filter(|c| c.is_alphanumeric()) {
            return Err(format!("\"{wrong}\" is not a digit of a {} number", kind.to_lowercase()));
        }
        self.rest = rest;
        if !self.kinds.contains(&kind) {
            self.kinds.push(kind);
        }
        if fraction.iter().any(|c| *c != '0') {
            self.fraction = true;
            if radix == 10 {
                let text: String = whole.iter().chain(&['.']).chain(fraction).collect();
                return Num::from_real(text.parse().map_err(|_| "This number cannot be read")?);
            }
            let base = f64::from(radix);
            let value = |sum: f64, c: &char| sum * base + f64::from(c.to_digit(radix).unwrap_or(0));
            let whole = whole.iter().fold(0.0, value);
            // From the last digit to the first, so that small digits are not lost.
            let part = fraction.iter().rev().fold(0.0, |sum: f64, c| (sum + f64::from(c.to_digit(radix).unwrap_or(0))) / base);
            return Num::from_real(whole + part);
        }
        let digit = |c: &char| c.to_digit(radix).unwrap_or(0);
        let exact = whole.iter().try_fold(0i128, |sum, c| sum.checked_mul(radix.into())?.checked_add(digit(c).into()));
        match exact {
            Some(n) => Ok(Num::Int(n)),
            None => Num::from_real(whole.iter().fold(0.0, |sum, c| sum * f64::from(radix) + f64::from(digit(c)))),
        }
    }
}

struct Answer {
    value: Num,
    input: String,
    /// The input or the result has a fraction, so its storage format is of interest.
    float: bool,
}

/// `None` while there is nothing to calculate.
fn calculate(text: &str) -> Result<Option<Answer>, String> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace() && *c != '_').collect();
    // What comes after a last operator has not been typed yet.
    let clean = clean.trim_end_matches(['+', '-', '*', '/', '%', '^', '(']);
    if clean.is_empty() {
        return Ok(None);
    }
    if clean.len() > LENGTH {
        return Err("This calculation is too long".into());
    }
    let chars: Vec<char> = clean.chars().collect();
    let mut reader = Reader { rest: &chars, depth: 0, kinds: vec![], fraction: false };
    let value = reader.sum()?;
    if !reader.rest.is_empty() {
        return Err(reader.unexpected());
    }
    let float = reader.fraction || matches!(value, Num::Real(x) if x.fract() != 0.0);
    let input = format!("{}{}", reader.kinds.join(" + "), if reader.fraction { " with fraction" } else { "" });
    Ok(Some(Answer { value, input, float }))
}

fn float_rows(x: f64, single: bool) -> [(&'static str, String); 5] {
    let (bits, exponent, mantissa) = if single { (u64::from((x as f32).to_bits()), 8, 23) } else { (x.to_bits(), 11, 52) };
    let sign = bits >> (exponent + mantissa);
    let power = (bits >> mantissa) & ((1 << exponent) - 1);
    let rest = bits & ((1 << mantissa) - 1);
    let stored = if single { f64::from(x as f32) } else { x };
    [
        ("Sign", sign.to_string()),
        ("Exponent", power.to_string()),
        ("Mantissa", format!("{rest:0mantissa$b}")),
        ("Floating Point", format!("{sign} {power:0exponent$b} {rest:0mantissa$b}")),
        ("Floating Point Decimal", stored.to_string()),
    ]
}

fn show(state: &mut Value, text: &str) -> Value {
    let mut view = View::default();
    let mut row = |id: String, title: &str, value: &str| {
        let actions = vec![view.action("Copy to Clipboard", "copy", value), view.action("Paste", "paste", value)];
        ui::list_item(&id, title, "", Some(&shared::short(value, 120)), actions)
    };
    let children = match calculate(text) {
        Ok(None) => vec![ui::empty("List.EmptyView", "Enter a Calculation", "For example 0b0101 + 0xff or 10.625", &[])],
        Err(error) => vec![ui::empty("List.EmptyView", "This cannot be calculated", &error, &[])],
        Ok(Some(Answer { value, input, float })) => {
            let point = if float { "Fixed Point " } else { "" };
            let mut rows = vec![
                row("input".into(), "Detected Input", &input),
                row("2".into(), &format!("{point}Binary Representation"), &value.radix(1)),
                row("10".into(), &format!("{point}Decimal Representation"), &value.decimal()),
                row("16".into(), &format!("{point}Hexadecimal Representation"), &value.radix(4)),
                row("8".into(), &format!("{point}Octal Representation"), &value.radix(3)),
            ];
            if float {
                for (single, name) in [(true, "Single Precision"), (false, "Double Precision")] {
                    let parts = float_rows(value.real(), single);
                    let parts = parts.iter().map(|(title, value)| row(format!("{name} {title}"), title, value)).collect();
                    rows.push(ui::section(&format!("Floating Point, {name}"), parts));
                }
            }
            rows
        }
    };
    let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Calculation, such as 0b0101 + 0xff"});
    shared::finish(view, state, "Binary Calculator", ui::node("List", props, children))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => state["text"] = json!(""),
        "extension:search-text-changed" => state["text"] = payload["searchText"].clone(),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let value = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, value, "Copied to the clipboard").await,
                "paste" => return shared::paste(ctx, value).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    let text = ui::text(state, "text").to_owned();
    Ok(show(state, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> [String; 4] {
        let value = calculate(text).unwrap().unwrap().value;
        [value.radix(1), value.decimal(), value.radix(4), value.radix(3)]
    }

    #[test]
    fn bases_can_be_mixed() {
        assert_eq!(run("0b0101+0xff"), ["100000100", "260", "104", "404"]);
        assert_eq!(run("0o17 - 20"), ["-101", "-5", "-5", "-5"]);
        assert_eq!(run("0XFFFFFFFFFFFFFFFF")[1], "18446744073709551615");
        assert_eq!(calculate("0b1+0xf*0b1").unwrap().unwrap().input, "Binary + Hexadecimal");
        for (text, value) in [("2+3*4", "14"), ("(2+3)*4", "20"), ("2^3^2", "512"), ("-2^2", "-4"), ("7/2", "3.5"), ("7%4", "3"), ("2^-1", "0.5"), ("5--3", "8"), ("0", "0"), ("6/3", "2"), ("1.5+1.5", "3")] {
            assert_eq!(run(text)[1], value, "{text}");
        }
    }

    #[test]
    fn unfinished_input_keeps_the_last_result() {
        assert_eq!([run("5+")[1].as_str(), run("(5+2")[1].as_str(), run("3*(")[1].as_str()], ["5", "7", "3"]);
        assert!(calculate(" ").unwrap().is_none() && calculate("-").unwrap().is_none());
        for text in ["0x", "0b12", "12ab", "привет", "👋", "1/0", "5%0", "1)", "()", "1..2", "0b1.2", "9^99999", &"(".repeat(300), &format!("{}1", "(".repeat(300)), &"1".repeat(5000)] {
            assert!(calculate(text).map(|answer| answer.is_none()).unwrap_or(true), "{text}");
        }
    }

    #[test]
    fn fractions_show_how_they_are_stored() {
        assert_eq!(run("-10.625"), ["-1010.101", "-10.625", "-a.a", "-12.5"]);
        assert_eq!(run("0b1010,101")[1], "10.625");
        assert_eq!(run("0x0.8")[0], "0.1");
        let answer = calculate("0b0.1").unwrap().unwrap();
        assert!(answer.float && answer.input == "Binary with fraction");
        let single = float_rows(-10.625, true).map(|(_, value)| value);
        assert_eq!(single, ["1", "130", "01010100000000000000000", "1 10000010 01010100000000000000000", "-10.625"]);
        let single = float_rows(0.1, true).map(|(_, value)| value);
        assert_eq!((single[2].as_str(), single[4].as_str()), ("10011001100110011001101", "0.10000000149011612"));
        assert_eq!(float_rows(0.1, false)[1].1, "1019");
    }
}
