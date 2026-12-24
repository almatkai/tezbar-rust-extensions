//! The calculator behind Math Functions: a small parser that evaluates while it reads.
use std::f64::consts::{E, PI};

/// Name, meaning and example.
pub const FUNCTIONS: [(&str, &str, &str); 40] = [
    ("sum", "Adds numbers", "sum(1, 2, 3)"),
    ("product", "Multiplies numbers", "product(2, 3, 4)"),
    ("avg", "Average", "avg(10, 20, 30)"),
    ("min", "Smallest number", "min(5, 2, 8)"),
    ("max", "Largest number", "max(5, 2, 8)"),
    ("gcd", "Greatest common divisor", "gcd(48, 18)"),
    ("lcm", "Least common multiple", "lcm(12, 18)"),
    ("factorial", "Factorial", "factorial(5)"),
    ("abs", "Value without its sign", "abs(-5)"),
    ("sqrt", "Square root", "sqrt(16)"),
    ("pow", "Power", "pow(2, 3)"),
    ("round", "Rounds, optionally to decimal places", "round(3.14159, 2)"),
    ("floor", "Rounds down", "floor(3.7)"),
    ("ceil", "Rounds up", "ceil(3.2)"),
    ("trunc", "Drops the decimals", "trunc(3.7)"),
    ("mod", "Remainder, never negative for a positive divisor", "mod(17, 5)"),
    ("sin", "Sine", "sin(PI/2)"),
    ("cos", "Cosine", "cos(0)"),
    ("tan", "Tangent", "tan(PI/4)"),
    ("asin", "Inverse sine", "asin(1)"),
    ("acos", "Inverse cosine", "acos(0)"),
    ("atan", "Inverse tangent", "atan(1)"),
    ("sinh", "Hyperbolic sine", "sinh(1)"),
    ("cosh", "Hyperbolic cosine", "cosh(1)"),
    ("tanh", "Hyperbolic tangent", "tanh(1)"),
    ("log", "Natural logarithm, also ln", "log(E)"),
    ("log10", "Logarithm to base 10", "log10(100)"),
    ("exp", "E to a power", "exp(1)"),
    ("median", "Middle value", "median(1, 3, 5)"),
    ("mode", "Most frequent value", "mode(1, 2, 2, 3)"),
    ("range", "Largest minus smallest", "range(1, 5, 3)"),
    ("variance", "Variance of a whole population", "variance(1, 2, 3)"),
    ("std", "Standard deviation of a whole population", "std(1, 2, 3)"),
    ("isPrime", "1 for a prime number, 0 otherwise", "isPrime(17)"),
    ("fibonacci", "Fibonacci number at a position", "fibonacci(10)"),
    ("ncr", "Ways to choose r of n, in any order", "ncr(5, 2)"),
    ("npr", "Ways to arrange r of n", "npr(5, 2)"),
    ("deg2rad", "Degrees to radians", "deg2rad(180)"),
    ("rad2deg", "Radians to degrees", "rad2deg(PI)"),
    ("ln", "Natural logarithm", "ln(E)"),
];

/// Finishes an expression that is still being typed: drops a dangling operator and closes
/// open brackets.
pub fn complete(expression: &str) -> String {
    let unfinished = |c: char| c.is_whitespace() || ",+-*/%^×÷−".contains(c);
    let mut text = expression.trim_start().trim_end_matches(unfinished).to_owned();
    let count = |bracket| text.matches(bracket).count();
    let open = count('(').saturating_sub(count(')'));
    text.extend(std::iter::repeat_n(')', open));
    text
}

pub fn evaluate(expression: &str, degrees: bool) -> Result<f64, String> {
    if expression.len() > 10_000 {
        return Err("This expression is too long".into());
    }
    let mut parser = Parser { text: expression.chars().collect(), at: 0, depth: 0, degrees };
    let value = parser.sum()?;
    if let Some(extra) = parser.peek() {
        return Err(format!("“{extra}” was not expected here"));
    }
    if value.is_nan() {
        return Err("This has no result".into());
    }
    if value.is_infinite() {
        return Err("The result is infinite or too large".into());
    }
    Ok(value)
}

struct Parser {
    text: Vec<char>,
    at: usize,
    depth: usize,
    degrees: bool,
}

type Number = Result<f64, String>;

impl Parser {
    fn peek(&mut self) -> Option<char> {
        while self.text.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
        self.text.get(self.at).copied()
    }

    fn take(&mut self, wanted: &[char]) -> Option<char> {
        let found = self.peek().filter(|c| wanted.contains(c))?;
        self.at += 1;
        Some(found)
    }

    fn power_sign(&mut self) -> bool {
        match self.peek() {
            Some('^') => self.at += 1,
            Some('*') if self.text.get(self.at + 1) == Some(&'*') => self.at += 2,
            _ => return false,
        }
        true
    }

    fn sum(&mut self) -> Number {
        let mut total = self.term()?;
        while let Some(sign) = self.take(&['+', '-', '−']) {
            let next = self.term()?;
            total = if sign == '+' { total + next } else { total - next };
        }
        Ok(total)
    }

    fn term(&mut self) -> Number {
        let mut total = self.signed()?;
        while let Some(sign) = self.take(&['*', '×', '/', '÷', '%']) {
            let next = self.signed()?;
            total = match sign {
                '*' | '×' => total * next,
                '%' => total % next,
                _ => total / next,
            };
        }
        Ok(total)
    }

    /// Every way to nest passes through here, so this is where the depth is limited.
    fn signed(&mut self) -> Number {
        self.depth += 1;
        if self.depth > 200 {
            return Err("This expression is nested too deeply".into());
        }
        let value = match self.take(&['+', '-', '−']) {
            Some('+') => self.signed(),
            Some(_) => self.signed().map(|n| -n),
            None => self.power(),
        };
        self.depth -= 1;
        value
    }

    fn power(&mut self) -> Number {
        let base = self.value()?;
        if self.power_sign() {
            return Ok(base.powf(self.signed()?));
        }
        Ok(base)
    }

    fn value(&mut self) -> Number {
        match self.peek() {
            Some('(') => {
                self.at += 1;
                let value = self.sum()?;
                self.close()?;
                Ok(value)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => self.number(),
            Some(c) if c.is_ascii_alphabetic() => self.word(),
            Some(c) => Err(format!("“{c}” was not expected here")),
            None => Err("The expression is not finished".into()),
        }
    }

    fn close(&mut self) -> Result<(), String> {
        self.take(&[')']).map(|_| ()).ok_or_else(|| "A closing bracket is missing".into())
    }

    fn digits(&mut self) {
        while self.text.get(self.at).is_some_and(char::is_ascii_digit) {
            self.at += 1;
        }
    }

    fn number(&mut self) -> Number {
        let start = self.at;
        self.digits();
        if self.text.get(self.at) == Some(&'.') {
            self.at += 1;
            self.digits();
        }
        // `2e3` is a number, but the e in `2e` is not an exponent.
        if matches!(self.text.get(self.at), Some('e' | 'E')) {
            let signed = matches!(self.text.get(self.at + 1), Some('+' | '-'));
            let first = self.at + 1 + usize::from(signed);
            if self.text.get(first).is_some_and(char::is_ascii_digit) {
                self.at = first;
                self.digits();
            }
        }
        let text: String = self.text[start..self.at].iter().collect();
        text.parse().map_err(|_| format!("“{text}” is not a number"))
    }

    fn word(&mut self) -> Number {
        let start = self.at;
        while self.text.get(self.at).is_some_and(char::is_ascii_alphanumeric) {
            self.at += 1;
        }
        let name: String = self.text[start..self.at].iter().collect::<String>().to_lowercase();
        if self.take(&['(']).is_none() {
            return match name.as_str() {
                "pi" => Ok(PI),
                "e" => Ok(E),
                _ if known(&name) => Err(format!("{name} needs brackets, like {name}(…)")),
                _ => Err(format!("“{name}” is unknown")),
            };
        }
        let mut values = vec![];
        if self.take(&[')']).is_none() {
            loop {
                values.push(self.sum()?);
                if self.take(&[',', ';']).is_none() {
                    break;
                }
            }
            self.close()?;
        }
        call(&name, &values, self.degrees)
    }
}

fn known(name: &str) -> bool {
    FUNCTIONS.iter().any(|f| f.0.eq_ignore_ascii_case(name))
}

fn whole(value: f64, name: &str) -> Result<u64, String> {
    if value < 0.0 || value.fract() != 0.0 || value > 9_007_199_254_740_992.0 || value.is_nan() {
        return Err(format!("{name} needs a whole number that is not negative"));
    }
    Ok(value as u64)
}

fn call(name: &str, values: &[f64], degrees: bool) -> Number {
    if values.is_empty() && known(name) {
        return Err(format!("{name} needs at least one number"));
    }
    let to_radians = |n: f64| if degrees { n.to_radians() } else { n };
    let from_radians = |n: f64| if degrees { n.to_degrees() } else { n };
    let average = || values.iter().sum::<f64>() / values.len() as f64;
    let variance = || {
        let middle = average();
        values.iter().map(|n| (n - middle).powi(2)).sum::<f64>() / values.len() as f64
    };
    let smallest = || values.iter().copied().fold(f64::INFINITY, f64::min);
    let largest = || values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let many = match name {
        "sum" => values.iter().sum(),
        "product" => values.iter().product(),
        "avg" => average(),
        "min" => smallest(),
        "max" => largest(),
        "range" => largest() - smallest(),
        "variance" => variance(),
        "std" => variance().sqrt(),
        "gcd" => values.iter().copied().fold(0.0, gcd),
        "lcm" => values[1..].iter().copied().fold(values[0].abs(), lcm),
        "median" => {
            let mut sorted = values.to_vec();
            sorted.sort_by(f64::total_cmp);
            (sorted[(sorted.len() - 1) / 2] + sorted[sorted.len() / 2]) / 2.0
        }
        "mode" => {
            let count = |n: f64| values.iter().filter(|other| **other == n).count();
            // The first of several equally frequent values.
            values.iter().rev().copied().max_by_key(|n| count(*n)).unwrap_or_default()
        }
        _ => return fixed(name, values, to_radians, from_radians),
    };
    Ok(many)
}

fn fixed(name: &str, values: &[f64], to_radians: impl Fn(f64) -> f64, from_radians: impl Fn(f64) -> f64) -> Number {
    Ok(match (name, values) {
        ("round", [n]) => round(*n, 0.0),
        ("round", [n, places]) => round(*n, places.trunc().clamp(-300.0, 300.0)),
        ("pow", [base, power]) => base.powf(*power),
        ("mod", [a, b]) => ((a % b) + b) % b,
        ("ncr" | "npr", [n, r]) => choose(name, *n, *r)?,
        ("pow" | "mod" | "ncr" | "npr", _) => return Err(format!("{name} needs two numbers")),
        ("round", _) => return Err("round needs a number and optionally the decimal places".into()),
        (_, [n, extra @ ..]) if known(name) => {
            if !extra.is_empty() {
                return Err(format!("{name} takes one number"));
            }
            match name {
                "factorial" => match whole(*n, name)? {
                    n @ 0..=170 => (1..=n).map(|i| i as f64).product(),
                    _ => f64::INFINITY,
                },
                "fibonacci" => match whole(*n, name)? {
                    n @ 0..=1476 => (0..n).fold((0.0, 1.0), |(a, b), _| (b, a + b)).0,
                    _ => f64::INFINITY,
                },
                "isprime" => f64::from(u8::from(n.fract() == 0.0 && *n >= 2.0 && prime(whole(*n, "isPrime")?))),
                "abs" => n.abs(),
                "sqrt" => n.sqrt(),
                "floor" => n.floor(),
                "ceil" => n.ceil(),
                "trunc" => n.trunc(),
                "sin" => to_radians(*n).sin(),
                "cos" => to_radians(*n).cos(),
                "tan" => to_radians(*n).tan(),
                "asin" => from_radians(n.asin()),
                "acos" => from_radians(n.acos()),
                "atan" => from_radians(n.atan()),
                "sinh" => n.sinh(),
                "cosh" => n.cosh(),
                "tanh" => n.tanh(),
                "log" | "ln" => n.ln(),
                "log10" => n.log10(),
                "exp" => n.exp(),
                "deg2rad" => n.to_radians(),
                "rad2deg" => n.to_degrees(),
                _ => return Err(format!("“{name}” is unknown")),
            }
        }
        _ => return Err(format!("“{name}” is not a known function")),
    })
}

/// Halves go up, as in JavaScript.
fn round(value: f64, places: f64) -> f64 {
    let scale = 10f64.powf(places);
    let scaled = value * scale;
    if !scaled.is_finite() || scale == 0.0 {
        return value;
    }
    let down = scaled.floor();
    (if scaled - down >= 0.5 { down + 1.0 } else { down }) / scale
}

fn gcd(a: f64, b: f64) -> f64 {
    let (mut a, mut b) = (a.abs(), b.abs());
    if !a.is_finite() || !b.is_finite() {
        return f64::NAN;
    }
    while b != 0.0 {
        (a, b) = (b, a % b);
    }
    a
}

fn lcm(a: f64, b: f64) -> f64 {
    if a == 0.0 || b == 0.0 { 0.0 } else { (a / gcd(a, b) * b).abs() }
}

fn choose(name: &str, n: f64, r: f64) -> Number {
    let (n, r) = (whole(n, name)?, whole(r, name)?);
    if r > n {
        return Ok(0.0);
    }
    let steps = if name == "ncr" { r.min(n - r) } else { r };
    let mut result = 1.0;
    for i in 0..steps {
        if name == "ncr" {
            // Exact at every step, as long as the numbers themselves are.
            result = result * (n - i) as f64 / (i + 1) as f64;
        } else {
            result *= (n - i) as f64;
        }
        if f64::is_infinite(result) {
            break;
        }
    }
    Ok(result)
}

fn prime(n: u64) -> bool {
    if n < 4 {
        return n > 1;
    }
    let root = n.isqrt();
    !n.is_multiple_of(2) && (3..=root).step_by(2).all(|i| !n.is_multiple_of(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> f64 {
        evaluate(&complete(text), false).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn close(text: &str, expected: f64) {
        let found = value(text);
        assert!((found - expected).abs() <= 1e-12 * expected.abs().max(1.0), "{text} = {found}, not {expected}");
    }

    #[test]
    fn arithmetic_follows_the_usual_order() {
        for (text, expected) in [
            ("1 + 2 * 3", 7.0),
            ("(1 + 2) * 3", 9.0),
            ("10 - 4 - 3", 3.0),
            ("2 ** 3 ** 2", 512.0),
            ("-2^2", -4.0),
            ("2^-1", 0.5),
            ("--3", 3.0),
            ("7 % 4 × 2 ÷ 3", 2.0),
            ("5 − 2", 3.0),
            (".5 + 5.", 5.5),
            ("2e3 + 1E-1", 2000.1),
            ("1.5e+2", 150.0),
        ] {
            close(text, expected);
        }
    }

    #[test]
    fn functions_give_known_results() {
        for (text, expected) in [
            ("sum(5+4, 7, 6*3)", 34.0),
            ("gcd(48, 18)", 6.0),
            ("gcd(-7)", 7.0),
            ("lcm(12, 18, 24)", 72.0),
            ("sqrt(pow(3, 2) + pow(4, 2))", 5.0),
            ("sin(pi/2)", 1.0),
            ("factorial(5)", 120.0),
            ("factorial(0)", 1.0),
            ("avg(10, 20, 30)", 20.0),
            ("round(3.14159, 2)", 3.14),
            ("round(-2.5)", -2.0),
            ("round(1234, -2)", 1200.0),
            ("mod(-3, 5)", 2.0),
            ("median(4, 1, 3, 2)", 2.5),
            ("median(5, 1, 3)", 3.0),
            ("mode(1, 2, 2, 3, 3)", 2.0),
            ("range(1, 5, 3)", 4.0),
            ("variance(1, 2, 3, 4)", 1.25),
            ("std(2, 4, 4, 4, 5, 5, 7, 9)", 2.0),
            ("ISPRIME(17) + isPrime(1) + isPrime(9) + isPrime(2) + isPrime(-3) + isPrime(2.5)", 2.0),
            ("isPrime(9007199254740881)", 1.0),
            ("fibonacci(10)", 55.0),
            ("fibonacci(0)", 0.0),
            ("ncr(5, 2)", 10.0),
            ("ncr(200, 2)", 19900.0),
            ("ncr(2, 5)", 0.0),
            ("npr(5, 2)", 20.0),
            ("ln(e) + log(E) + log10(100)", 4.0),
            ("rad2deg(deg2rad(90))", 90.0),
            ("product(2, 3, 4) - max(5, 2, 8) - min(5, 2, 8)", 14.0),
        ] {
            close(text, expected);
        }
        assert!((evaluate("sin(30)", true).unwrap() - 0.5).abs() < 1e-12);
        assert!((evaluate("acos(0)", true).unwrap() - 90.0).abs() < 1e-12);
    }

    #[test]
    fn every_listed_example_works() {
        for (name, _, example) in FUNCTIONS {
            assert!(example.starts_with(name), "{example}");
            value(example);
        }
    }

    #[test]
    fn unfinished_expressions_are_completed() {
        for (text, expected) in [("sum(5*", "sum(5)"), ("sum(5,--+/", "sum(5)"), (" max(1, min(2,3", "max(1, min(2,3))"), ("1 + ", "1"), ("", "")] {
            assert_eq!(complete(text), expected);
        }
    }

    #[test]
    fn mistakes_are_errors_and_never_panic() {
        for text in [
            "", "()", "sum()", "1 2", "1)", "2 pi", "sin", "nope(1)", "nope", "1/0", "sqrt(-1)", "0/0", "factorial(-1)",
            "factorial(2.5)", "factorial(200)", "fibonacci(1e9)", "pow(2)", "abs(1, 2)", "round()", "1..2", "привет", "👋", "2e",
            "gcd(1/0, 2)", "mod(1, 0)", "ncr(1e15, 5e14)", "process.exit()", ",", "min(,)",
        ] {
            assert!(evaluate(text, false).is_err(), "{text}");
        }
        for nested in ["(".repeat(9_000), "-".repeat(9_000), "abs(".repeat(2_000), "2^".repeat(4_000)] {
            assert!(evaluate(&format!("{nested}1"), false).is_err());
            let _ = evaluate(&complete(&nested), false);
        }
    }
}
