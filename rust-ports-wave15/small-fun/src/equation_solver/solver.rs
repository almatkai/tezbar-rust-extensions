//! Solves one equation with one unknown in exact fractions.
//!
//! Both sides become a polynomial divided by a polynomial, always in lowest terms. The equation
//! then holds where the numerator of their difference is zero, except at values that make one of
//! the divisors in the typed equation zero.
use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{One, Pow, Signed, ToPrimitive, Zero};

const MAX_INPUT: usize = 300;
const MAX_DEPTH: usize = 40;
const MAX_DEGREE: usize = 20;
const MAX_BITS: u64 = 1000;
const TOO_LARGE: &str = "The numbers in this equation are too large";

/// Coefficients from the constant term up, without zeros at the end. Zero is empty.
type Poly = Vec<BigRational>;

#[derive(Debug, PartialEq)]
pub struct Solution {
    pub answer: String,
    pub standard: String,
    pub steps: Vec<String>,
}

// ---- polynomials ----

fn trim(mut p: Poly) -> Poly {
    while p.last().is_some_and(Zero::is_zero) {
        p.pop();
    }
    p
}

fn constant(value: BigRational) -> Poly {
    trim(vec![value])
}

fn degree(p: &[BigRational]) -> usize {
    p.len().saturating_sub(1)
}

/// Keeps every later step fast, whatever was typed.
fn bounded(p: Poly) -> Result<Poly, String> {
    if degree(&p) > MAX_DEGREE {
        return Err("The powers in this equation are too high".into());
    }
    if p.iter().any(|c| c.numer().bits() > MAX_BITS || c.denom().bits() > MAX_BITS) {
        return Err(TOO_LARGE.into());
    }
    Ok(p)
}

fn add(a: &[BigRational], b: &[BigRational]) -> Poly {
    let zero = BigRational::zero();
    let at = |p: &[BigRational], i: usize| p.get(i).unwrap_or(&zero).clone();
    trim((0..a.len().max(b.len())).map(|i| at(a, i) + at(b, i)).collect())
}

fn negate(p: &[BigRational]) -> Poly {
    p.iter().map(|c| -c).collect()
}

fn multiply(a: &[BigRational], b: &[BigRational]) -> Poly {
    if a.is_empty() || b.is_empty() {
        return vec![];
    }
    let mut out = vec![BigRational::zero(); a.len() + b.len() - 1];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    trim(out)
}

/// Quotient and remainder. `b` must not be zero.
fn divide(a: &[BigRational], b: &[BigRational]) -> (Poly, Poly) {
    let mut rest = a.to_vec();
    let Some(lead) = b.last() else { return (vec![], rest) };
    let mut quotient = vec![BigRational::zero(); (a.len() + 1).saturating_sub(b.len())];
    while rest.len() >= b.len() {
        let Some(top) = rest.last() else { break };
        let factor = top / lead;
        let shift = rest.len() - b.len();
        for (i, c) in b.iter().enumerate() {
            rest[shift + i] -= &factor * c;
        }
        quotient[shift] = factor;
        rest = trim(rest);
    }
    (trim(quotient), rest)
}

/// The same polynomial up to a factor, with whole coefficients that share no divisor and a
/// positive first term.
fn primitive(p: &[BigRational]) -> Poly {
    let Some(lead) = p.last() else { return vec![] };
    let common = p.iter().fold(BigInt::one(), |all, c| all.lcm(c.denom()));
    let shared = p.iter().fold(BigInt::zero(), |all, c| all.gcd(&(c.numer() * (&common / c.denom()))));
    let mut factor = BigRational::new(common, shared);
    if lead.is_negative() {
        factor = -factor;
    }
    p.iter().map(|c| c * &factor).collect()
}

fn common_divisor(a: &[BigRational], b: &[BigRational]) -> Poly {
    let (mut a, mut b) = (primitive(a), primitive(b));
    while !b.is_empty() {
        let rest = primitive(&divide(&a, &b).1);
        a = b;
        b = rest;
    }
    a
}

fn value_at(p: &[BigRational], x: &BigRational) -> BigRational {
    p.iter().rev().fold(BigRational::zero(), |sum, c| sum * x + c)
}

// ---- fractions of polynomials ----

#[derive(Clone)]
struct Fraction {
    top: Poly,
    bottom: Poly,
}

impl Fraction {
    fn whole(top: Poly) -> Self {
        Fraction { top, bottom: vec![BigRational::one()] }
    }

    fn new(top: Poly, bottom: Poly) -> Result<Self, String> {
        let shared = common_divisor(&top, &bottom);
        let (top, bottom) = (divide(&top, &shared).0, divide(&bottom, &shared).0);
        Ok(Fraction { top: bounded(top)?, bottom: bounded(bottom)? })
    }

    fn plus(&self, other: &Self) -> Result<Self, String> {
        let top = add(&multiply(&self.top, &other.bottom), &multiply(&other.top, &self.bottom));
        Self::new(top, multiply(&self.bottom, &other.bottom))
    }

    fn minus(&self, other: &Self) -> Result<Self, String> {
        self.plus(&Fraction { top: negate(&other.top), bottom: other.bottom.clone() })
    }

    fn times(&self, other: &Self) -> Result<Self, String> {
        Self::new(multiply(&self.top, &other.top), multiply(&self.bottom, &other.bottom))
    }
}

// ---- reading ----

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(BigRational),
    Name(String),
    Sign(char),
}

/// A number such as `12`, `0.5` or `.5`.
fn literal(text: &str) -> Option<BigRational> {
    let (before, after) = text.split_once('.').unwrap_or((text, ""));
    let digits = format!("{before}{after}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let scale: BigInt = Pow::pow(BigInt::from(10), after.len() as u32);
    Some(BigRational::new(digits.parse().ok()?, scale))
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let text = text.chars().map(|c| -> String { match c {
        '×' | '✕' | '·' | '∙' | '⋅' => "*".into(),
        '÷' | '∕' => "/".into(),
        '−' | '–' | '—' => "-".into(),
        '²' => "^2".into(),
        '³' => "^3".into(),
        other => other.to_string(),
    }});
    let chars: Vec<char> = text.collect::<String>().chars().filter(|c| !c.is_whitespace()).collect();
    let mut out = vec![];
    let mut at = 0;
    while let Some(&first) = chars.get(at) {
        let run = |fits: &dyn Fn(char) -> bool| chars[at..].iter().take_while(|c| fits(**c)).collect::<String>();
        if first.is_ascii_digit() || first == '.' {
            let number = run(&|c| c.is_ascii_digit() || c == '.');
            at += number.len();
            let value = literal(&number).ok_or_else(|| format!("{number} is not a number"))?;
            out.push(Token::Number(value));
        } else if first.is_alphabetic() {
            let name = run(&|c| c.is_alphanumeric() || c == '_');
            at += name.chars().count();
            out.push(Token::Name(name));
        } else if "+-*/^()".contains(first) {
            at += 1;
            out.push(Token::Sign(first));
        } else {
            return Err(format!("The character {first} is not supported"));
        }
    }
    Ok(out)
}

struct Reader<'a> {
    tokens: &'a [Token],
    depth: usize,
    /// Everything the equation divides by. None of these may be zero.
    divisors: &'a mut Vec<Poly>,
}

impl Reader<'_> {
    fn take(&mut self, sign: char) -> bool {
        let found = self.tokens.first() == Some(&Token::Sign(sign));
        if found {
            self.tokens = &self.tokens[1..];
        }
        found
    }

    fn all(mut self) -> Result<Fraction, String> {
        let value = self.sum()?;
        if self.tokens.is_empty() {
            Ok(value)
        } else {
            Err("Check the brackets and signs at the end of that expression".into())
        }
    }

    fn sum(&mut self) -> Result<Fraction, String> {
        let mut value = self.product()?;
        loop {
            if self.take('+') {
                value = value.plus(&self.product()?)?;
            } else if self.take('-') {
                value = value.minus(&self.product()?)?;
            } else {
                return Ok(value);
            }
        }
    }

    fn product(&mut self) -> Result<Fraction, String> {
        let mut value = self.signed()?;
        loop {
            if self.take('*') {
                value = value.times(&self.signed()?)?;
            } else if self.take('/') {
                let divisor = self.signed()?;
                value = value.times(&self.inverse(divisor)?)?;
            } else if matches!(self.tokens.first(), Some(Token::Number(_) | Token::Name(_) | Token::Sign('('))) {
                // 2x, 3(x+2), (x+1)(x-1)
                value = value.times(&self.signed()?)?;
            } else {
                return Ok(value);
            }
        }
    }

    fn inverse(&mut self, value: Fraction) -> Result<Fraction, String> {
        if value.top.is_empty() {
            return Err("This equation divides by zero".into());
        }
        let divisor = primitive(&value.top);
        if degree(&divisor) > 0 && !self.divisors.contains(&divisor) {
            self.divisors.push(divisor);
        }
        Ok(Fraction { top: value.bottom, bottom: value.top })
    }

    fn signed(&mut self) -> Result<Fraction, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("This equation has too many nested brackets or signs".into());
        }
        let value = if self.take('-') {
            let value = self.signed()?;
            Fraction { top: negate(&value.top), bottom: value.bottom }
        } else if self.take('+') {
            self.signed()?
        } else {
            self.power()?
        };
        self.depth -= 1;
        Ok(value)
    }

    fn power(&mut self) -> Result<Fraction, String> {
        let base = self.single()?;
        if !self.take('^') {
            return Ok(base);
        }
        let exponent = self.signed()?;
        if degree(&exponent.top) > 0 || degree(&exponent.bottom) > 0 {
            return Err("The unknown cannot be in an exponent".into());
        }
        let zero = BigRational::zero();
        let exponent = exponent.top.first().unwrap_or(&zero) / exponent.bottom.first().unwrap_or(&zero);
        let times = exponent.to_integer().to_i32().filter(|n| exponent.is_integer() && n.abs() <= 10);
        let times = times.ok_or("Powers must be whole numbers from -10 to 10")?;
        let base = if times < 0 { self.inverse(base)? } else { base };
        let mut value = Fraction::whole(vec![BigRational::one()]);
        for _ in 0..times.abs() {
            value = value.times(&base)?;
        }
        Ok(value)
    }

    fn single(&mut self) -> Result<Fraction, String> {
        let Some((first, rest)) = self.tokens.split_first() else {
            return Err("Something is missing at the end of that expression".into());
        };
        self.tokens = rest;
        match first {
            Token::Number(value) => Ok(Fraction::whole(bounded(constant(value.clone()))?)),
            Token::Name(_) => Ok(Fraction::whole(vec![BigRational::zero(), BigRational::one()])),
            Token::Sign('(') => {
                let value = self.sum()?;
                if self.take(')') { Ok(value) } else { Err("A closing bracket is missing".into()) }
            }
            Token::Sign(sign) => Err(format!("A number or the unknown is missing before {sign}")),
        }
    }
}

// ---- writing ----

/// Ten significant digits without trailing zeros.
fn decimal(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let text = format!("{:.9e}", value.abs());
    let sign = if value < 0.0 { "-" } else { "" };
    let Some((digits, exponent)) = text.split_once('e').and_then(|(d, e)| Some((d.replace('.', ""), e.parse::<i32>().ok()?)))
    else {
        return text;
    };
    let digits = digits.trim_end_matches('0');
    let split = |at: usize| match digits.split_at_checked(at) {
        Some((before, "")) => before.to_owned(),
        Some((before, after)) => format!("{before}.{after}"),
        None => format!("{digits}{}", "0".repeat(at - digits.len())),
    };
    match exponent {
        0..=20 => format!("{sign}{}", split(exponent as usize + 1)),
        -15..=-1 => format!("{sign}0.{}{digits}", "0".repeat((-exponent - 1) as usize)),
        _ => format!("{sign}{}e{exponent}", split(1)),
    }
}

fn whole(value: &BigInt) -> String {
    let text = value.abs().to_string();
    let sign = if value.is_negative() { "-" } else { "" };
    if text.len() <= 30 {
        return format!("{sign}{text}");
    }
    let digits = text[..10].trim_end_matches('0');
    let point = if digits.len() > 1 { "." } else { "" };
    format!("{sign}{}{point}{}e{}", &digits[..1], &digits[1..], text.len() - 1)
}

fn near(value: &BigRational) -> f64 {
    value.to_f64().unwrap_or(f64::NAN)
}

/// Whether `decimal` shows the value without rounding.
fn is_exact(value: &BigRational) -> bool {
    literal(decimal(near(value)).trim_start_matches('-')).is_some_and(|shown| shown == value.abs())
}

fn tidy(value: &BigRational) -> bool {
    value.denom() <= &BigInt::from(1000) && value.numer().bits() <= 64
}

/// `5`, `15/4` or a decimal.
fn short(value: &BigRational) -> String {
    if value.is_integer() {
        whole(value.numer())
    } else if tidy(value) {
        value.to_string()
    } else {
        decimal(near(value))
    }
}

/// `x = 5`, `x = 15/4 = 3.75` or `x ≈ 0.3333333333`.
fn equals(name: &str, value: &BigRational) -> String {
    let sign = if is_exact(value) { "=" } else { "≈" };
    if value.is_integer() {
        format!("{name} = {}", whole(value.numer()))
    } else if tidy(value) {
        format!("{name} = {value} {sign} {}", decimal(near(value)))
    } else {
        format!("{name} {sign} {}", decimal(near(value)))
    }
}

fn written(p: &[BigRational], name: &str) -> String {
    let mut out = String::new();
    for (power, c) in p.iter().enumerate().rev().filter(|(_, c)| !c.is_zero()) {
        out.push_str(match (out.is_empty(), c.is_negative()) {
            (true, false) => "",
            (true, true) => "-",
            (false, false) => " + ",
            (false, true) => " - ",
        });
        let size = c.abs();
        if power == 0 || !size.is_one() {
            out.push_str(&short(&size));
        }
        match power {
            0 => {}
            1 => out.push_str(name),
            2 => out.push_str(&format!("{name}²")),
            3 => out.push_str(&format!("{name}³")),
            _ => out.push_str(&format!("{name}^{power}")),
        }
    }
    if out.is_empty() { "0".into() } else { out }
}

// ---- solving ----

#[derive(Clone, Debug, PartialEq)]
enum Root {
    Exact(BigRational),
    /// An irrational root, rounded.
    Near(f64),
}

impl Root {
    fn size(&self) -> f64 {
        match self {
            Root::Exact(value) => near(value),
            Root::Near(value) => *value,
        }
    }

    fn equals(&self, name: &str) -> String {
        match self {
            Root::Exact(value) => equals(name, value),
            Root::Near(value) => format!("{name} ≈ {}", decimal(*value)),
        }
    }

    fn short(&self) -> String {
        match self {
            Root::Exact(value) => short(value),
            Root::Near(value) => decimal(*value),
        }
    }
}

enum Roots {
    Real(Vec<Root>),
    Complex { real: BigRational, imaginary: f64 },
}

/// The roots of a primitive polynomial of degree 1 or 2, the larger first.
fn roots(p: &[BigRational]) -> Option<Roots> {
    match p {
        [c, b] => Some(Roots::Real(vec![Root::Exact(-c / b)])),
        [c, b, a] => {
            let two_a = a + a;
            let middle = -b / &two_a;
            let inside = discriminant(a, b, c);
            if inside.is_zero() {
                return Some(Roots::Real(vec![Root::Exact(middle)]));
            }
            if inside.is_negative() {
                let imaginary = near(&(-&inside / (&two_a * &two_a))).sqrt();
                return Some(Roots::Complex { real: middle, imaginary });
            }
            // The coefficients are whole, so an exact square root is whole too.
            let square = inside.to_integer();
            let root = square.sqrt();
            let mut found = if &root * &root == square {
                let step = BigRational::from(root) / &two_a;
                vec![Root::Exact(&middle + &step), Root::Exact(&middle - &step)]
            } else {
                // The larger root first and the other from the product, so that neither loses digits.
                let step = near(&(inside / (&two_a * &two_a))).sqrt();
                let far = if middle.is_negative() { near(&middle) - step } else { near(&middle) + step };
                vec![Root::Near(far), Root::Near(near(&(c / a)) / far)]
            };
            found.sort_by(|a, b| b.size().total_cmp(&a.size()));
            Some(Roots::Real(found))
        }
        _ => None,
    }
}

fn discriminant(a: &BigRational, b: &BigRational, c: &BigRational) -> BigRational {
    let four = BigRational::from(BigInt::from(4));
    b * b - four * a * c
}

/// Values the unknown must not have. `None` if a divisor is too complicated to list them.
fn excluded(divisors: &[Poly]) -> Option<Vec<Root>> {
    let mut out: Vec<Root> = vec![];
    for divisor in divisors {
        if let Roots::Real(found) = roots(divisor)? {
            for root in found {
                if !out.contains(&root) {
                    out.push(root);
                }
            }
        }
    }
    out.sort_by(|a, b| a.size().total_cmp(&b.size()));
    Some(out)
}

/// Whether a root of `equation` makes `divisor` zero.
fn forbidden(root: &Root, equation: &[BigRational], divisor: &[BigRational]) -> bool {
    match root {
        Root::Exact(value) => value_at(divisor, value).is_zero(),
        // The equation has no factors with fractions then, so they share all roots or none.
        Root::Near(_) => divide(divisor, equation).1.is_empty(),
    }
}

pub fn solve(input: &str) -> Result<Solution, String> {
    if input.chars().count() > MAX_INPUT {
        return Err(format!("An equation can have at most {MAX_INPUT} characters"));
    }
    let input = input.replace('＝', "=");
    let sides: Vec<_> = input.split('=').map(str::trim).collect();
    let [left, right] = sides[..] else {
        return Err("Write one equation with one = sign, for example x + 15 = 20".into());
    };
    if left.is_empty() || right.is_empty() {
        return Err("Write something on both sides of the = sign".into());
    }
    let (left, right) = (tokens(left)?, tokens(right)?);
    let mut names: Vec<&str> = vec![];
    for token in left.iter().chain(&right) {
        if let Token::Name(name) = token {
            if !names.iter().any(|known| known.to_lowercase() == name.to_lowercase()) {
                names.push(name);
            }
        }
    }
    let name = match names[..] {
        [name] => name,
        [] => return Err("There is no unknown to solve for, such as x".into()),
        _ => return Err(format!("Only one unknown is supported, but there are {}: {}", names.len(), names.join(", "))),
    };
    let mut divisors = vec![];
    let left = Reader { tokens: &left, depth: 0, divisors: &mut divisors }.all()?;
    let right = Reader { tokens: &right, depth: 0, divisors: &mut divisors }.all()?;
    finish(name, &left.minus(&right)?, &divisors)
}

fn finish(name: &str, difference: &Fraction, divisors: &[Poly]) -> Result<Solution, String> {
    let equation = primitive(&difference.top);
    let bottom = primitive(&difference.bottom);
    let mut steps = vec![];
    let standard = if degree(&bottom) > 0 {
        format!("({}) / ({}) = 0", written(&equation, name), written(&bottom, name))
    } else {
        format!("{} = 0", written(&equation, name))
    };
    steps.push(format!("Move everything to one side: {standard}"));
    let excluded = excluded(divisors);
    let listed = excluded.as_ref().map(|roots| roots.iter().map(Root::short).collect::<Vec<_>>().join(", "));
    match listed.as_deref() {
        Some("") => {}
        Some(list) => steps.push(format!("A divisor cannot be 0, so {name} ≠ {list}")),
        None => steps.push(format!("A divisor cannot be 0, so some values of {name} are not allowed")),
    }
    if degree(&bottom) > 0 {
        steps.push(format!("A fraction is 0 when its top is 0: {} = 0", written(&equation, name)));
    }

    let answer = match degree(&equation) {
        0 if equation.is_empty() => {
            steps.push("Both sides are always equal".into());
            match listed.as_deref() {
                Some("") => format!("{name} can be any number"),
                Some(list) => format!("{name} can be any number except {list}"),
                None => format!("{name} can be any number that does not make a divisor 0"),
            }
        }
        0 => {
            steps.push("Both sides can never be equal".into());
            "No solution".into()
        }
        1 | 2 => real_answer(name, &equation, divisors, &mut steps)?,
        high => return Err(format!("This is an equation of degree {high}. Only degrees 1 and 2 are supported.")),
    };
    Ok(Solution { answer, standard, steps })
}

fn real_answer(name: &str, equation: &[BigRational], divisors: &[Poly], steps: &mut Vec<String>) -> Result<String, String> {
    if let [c, b, a] = equation {
        steps.push(format!("Quadratic equation with a = {}, b = {}, c = {}", short(a), short(b), short(c)));
        steps.push(format!("Discriminant: b² - 4ac = {}", short(&discriminant(a, b, c))));
    }
    let found = match roots(equation) {
        Some(Roots::Real(found)) => found,
        Some(Roots::Complex { real, imaginary }) => {
            if !(near(&real).is_finite() && imaginary.is_finite()) {
                return Err(TOO_LARGE.into());
            }
            steps.push("The discriminant is negative, so no real number fits".into());
            let real = if real.is_zero() { String::new() } else { format!("{} ", short(&real)) };
            let imaginary = decimal(imaginary);
            return Ok(format!("No real solution (complex: {real}± {imaginary}i)"));
        }
        None => return Err("This equation is not supported".into()),
    };
    if found.iter().any(|root| !root.size().is_finite()) {
        return Err(TOO_LARGE.into());
    }
    let list = found.iter().map(|root| root.equals(name)).collect::<Vec<_>>().join(" or ");
    if let [c, b] = equation {
        if !c.is_zero() {
            let moved = format!("{} = {}", written(&[BigRational::zero(), b.clone()], name), short(&-c));
            let verb = if c.is_negative() { "Add" } else { "Subtract" };
            steps.push(format!("{verb} {} on both sides: {moved}", short(&c.abs())));
        }
        if !b.is_one() {
            steps.push(format!("Divide both sides by {}: {list}", short(b)));
        }
    } else if found.len() == 1 {
        steps.push(format!("The discriminant is 0, so both roots are the same: {name} = -b / 2a, {list}"));
    } else {
        steps.push(format!("Quadratic formula: {name} = (-b ± √(b² - 4ac)) / 2a, so {list}"));
    }
    let mut kept = vec![];
    for root in &found {
        if divisors.iter().any(|divisor| forbidden(root, equation, divisor)) {
            steps.push(format!("{} is not allowed, because it makes a divisor 0", root.equals(name)));
        } else {
            kept.push(root.equals(name));
        }
    }
    let double = found.len() == 1 && degree(equation) == 2;
    if kept.is_empty() {
        return Ok("No solution".into());
    }
    Ok(kept.join(" or ") + if double { " (double root)" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(input: &str) -> String {
        solve(input).map_or_else(|reason| format!("error: {reason}"), |solution| solution.answer)
    }

    #[test]
    fn linear_equations() {
        for (input, expected) in [
            ("x+15=20", "x = 5"),
            ("2x-4=10", "x = 7"),
            ("30=x/15", "x = 450"),
            ("3(x+2)=21", "x = 5"),
            ("0.5x = 1.5", "x = 3"),
            ("4y = 15", "y = 15/4 = 3.75"),
            ("3X = 1", "X = 1/3 ≈ 0.3333333333"),
            ("(20-Va)/10+(15-va)/5=VA/5", "Va = 10"),
            ("0.0000000000005x=1", "x = 2000000000000"),
            ("(10000.1-10000)x = 0.1", "x = 1"),
            ("x + 100000000000000 = 0", "x = -100000000000000"),
            ("-x^2 + x² + 2x = 8", "x = 4"),
            ("2 × x ÷ 4 − 1 = 0", "x = 2"),
            ("ж·2 = 5", "ж = 5/2 = 2.5"),
            ("1/2x = 3", "x = 6"),
            ("2^-1 x = 1", "x = 2"),
            ("7x = 0", "x = 0"),
        ] {
            assert_eq!(answer(input), expected, "{input}");
        }
    }

    #[test]
    fn quadratic_equations() {
        for (input, expected) in [
            ("y^2-5y+6=0", "y = 3 or y = 2"),
            ("(x+1)(x-1)=0", "x = 1 or x = -1"),
            ("x^2 = 2", "x ≈ 1.414213562 or x ≈ -1.414213562"),
            ("x^2 + 1000000000x + 1 = 0", "x ≈ -0.000000001 or x ≈ -1000000000"),
            ("x^2 - 2000000x + 999999999999 = 0", "x = 1000001 or x = 999999"),
            ("x^2 - 4x + 4 = 0", "x = 2 (double root)"),
            ("0.0000001x^2 = 0.0000004", "x = 2 or x = -2"),
            ("x^2+1=0", "No real solution (complex: ± 1i)"),
            ("x^2+2x+5=0", "No real solution (complex: -1 ± 2i)"),
            ("x*x*x = x^3 + x^2 - 9", "x = 3 or x = -3"),
        ] {
            assert_eq!(answer(input), expected, "{input}");
        }
    }

    #[test]
    fn divisors_must_not_be_zero() {
        for (input, expected) in [
            ("1/5=3/x", "x = 15"),
            ("(x+1)/(x-1)=2", "x = 3"),
            ("2x/(x-3)=6/(x-3)", "No solution"),
            ("x/(1/x) = 0", "No solution"),
            ("x/(1/x) = x", "x = 1"),
            ("5/(x-2) = 5/(x-2)", "x can be any number except 2"),
            ("1/(x^2-2) = 1/(x^2-2)", "x can be any number except -1.414213562, 1.414213562"),
            ("1/(1/(x^2-2)) = 0", "No solution"),
            ("1/((x-1)(x-2)(x-3)) = 1/((x-1)(x-2)(x-3))", "x can be any number that does not make a divisor 0"),
            ("x^2/x = 4", "x = 4"),
            ("x^-1 = 4", "x = 1/4 = 0.25"),
            // Common factors are cancelled, so the degree stays low.
            ("x/(x-3) + 2/(x-3) = 5 + 1/(x-3)", "x = 4"),
        ] {
            assert_eq!(answer(input), expected, "{input}");
        }
    }

    #[test]
    fn identities_and_contradictions() {
        assert_eq!(answer("2(x+1) = 2x+2"), "x can be any number");
        assert_eq!(answer("x = x + 1"), "No solution");
    }

    #[test]
    fn the_steps_show_the_work() {
        let solution = solve("3x + 2 = 17").unwrap();
        assert_eq!(solution.standard, "x - 5 = 0");
        let solution = solve("4x + 2 = 17").unwrap();
        assert_eq!(solution.standard, "4x - 15 = 0");
        assert_eq!(solution.steps[1..], ["Add 15 on both sides: 4x = 15", "Divide both sides by 4: x = 15/4 = 3.75"]);
        let steps = solve("2x/(x-3)=6/(x-3)").unwrap().steps.join("\n");
        assert!(steps.contains("x ≠ 3"), "{steps}");
        let steps = solve("x/(1/x) = x").unwrap().steps.join("\n");
        assert!(steps.contains("x = 0 is not allowed"), "{steps}");
    }

    #[test]
    fn mistakes_are_explained() {
        let nested = format!("{}x{}=1", "(".repeat(100), ")".repeat(100));
        let signs = format!("{}x=1", "-".repeat(200));
        let digits = format!("x={}", "9".repeat(298));
        let long = "x".repeat(MAX_INPUT + 1);
        for (input, reason) in [
            ("", "one = sign"),
            ("x+1", "one = sign"),
            ("x=1=2", "one = sign"),
            ("=5", "both sides"),
            ("x=", "both sides"),
            ("1=1", "no unknown"),
            ("x+y=10", "there are 2: x, y"),
            ("x^3=8", "degree 3"),
            ("2^x=8", "exponent"),
            ("x^0.5=2", "whole numbers"),
            ("x^11=2", "whole numbers"),
            ("(((x^10)^10)^10)^10=1", "too high"),
            ("((((9^10)^10)^10)^10)x=1", "too large"),
            ("1/0=x", "divides by zero"),
            ("x/(2-2)=1", "divides by zero"),
            ("x+=1", "missing at the end"),
            ("(x=1", "closing bracket"),
            ("x)=1", "brackets"),
            ("x**2=1", "missing before *"),
            ("1.2.3x=1", "not a number"),
            (".x=1", "not a number"),
            ("x=🎲", "🎲"),
            ("0,5x=1", "character ,"),
            (&nested, "nested"),
            (&signs, "nested"),
            (&digits, ""),
            (&long, "at most"),
        ] {
            let said = answer(input);
            assert!(said.contains(reason), "{input}: {said}");
        }
        assert!(answer("5/x = 0").contains("No solution"));
    }

    #[test]
    fn numbers_are_readable() {
        for (value, text) in [
            (0.0, "0"),
            (3.75, "3.75"),
            (-1.0 / 3.0, "-0.3333333333"),
            (0.000_000_001_6, "0.0000000016"),
            (1e-20, "1e-20"),
            (1.5e25, "1.5e25"),
            (120.0, "120"),
            (1e20, "100000000000000000000"),
        ] {
            assert_eq!(decimal(value), text);
        }
        assert_eq!(whole(&"1".repeat(40).parse().unwrap()), "1.111111111e39");
        assert_eq!(whole(&format!("-1{}", "0".repeat(40)).parse().unwrap()), "-1e40");
    }
}
