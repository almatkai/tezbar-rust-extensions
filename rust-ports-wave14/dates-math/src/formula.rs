//! Formulas with one variable `x`: reading and calculating them.
//!
//! The rules are those of math.js: `-x^2` is `-(x^2)`, `2x` is a product that binds tighter than
//! `/`, and a fraction of two plain numbers comes first, so `1/2 x` is half of `x`.
use std::iter::once;

const MAX_LENGTH: usize = 500;
const MAX_DEPTH: usize = 60;

#[derive(Debug)]
pub enum Formula {
    Number(f64),
    X,
    Negative(Box<Formula>),
    Factorial(Box<Formula>),
    Two(char, Box<Formula>, Box<Formula>),
    Call(&'static str, Vec<Formula>),
    If(Box<[Formula; 3]>),
}

/// Name, and the least and the most number of arguments.
const FUNCTIONS: [(&str, usize, usize); 52] = [
    ("sin", 1, 1), ("cos", 1, 1), ("tan", 1, 1), ("sec", 1, 1), ("csc", 1, 1), ("cot", 1, 1), ("asin", 1, 1), ("acos", 1, 1),
    ("atan", 1, 1), ("asec", 1, 1), ("acsc", 1, 1), ("acot", 1, 1), ("atan2", 2, 2), ("sinh", 1, 1), ("cosh", 1, 1), ("tanh", 1, 1),
    ("sech", 1, 1), ("csch", 1, 1), ("coth", 1, 1), ("asinh", 1, 1), ("acosh", 1, 1), ("atanh", 1, 1), ("arcsin", 1, 1),
    ("arccos", 1, 1), ("arctan", 1, 1), ("sqrt", 1, 1), ("cbrt", 1, 1), ("nthRoot", 1, 2), ("abs", 1, 1), ("exp", 1, 1),
    ("expm1", 1, 1), ("ln", 1, 1), ("log", 1, 2), ("log10", 1, 1), ("log2", 1, 2), ("log1p", 1, 1), ("ceil", 1, 1), ("floor", 1, 1),
    ("round", 1, 2), ("fix", 1, 1), ("sign", 1, 1), ("square", 1, 1), ("cube", 1, 1), ("pow", 2, 2), ("mod", 2, 2), ("hypot", 1, 20),
    ("min", 1, 20), ("max", 1, 20), ("gamma", 1, 1), ("factorial", 1, 1), ("erf", 1, 1), ("mean", 1, 20),
];

fn constant(name: &str) -> Option<f64> {
    Some(match name {
        "pi" | "PI" | "π" => std::f64::consts::PI,
        "e" | "E" => std::f64::consts::E,
        "tau" => std::f64::consts::TAU,
        "phi" => (1. + 5f64.sqrt()) / 2.,
        "Infinity" => f64::INFINITY,
        _ => return None,
    })
}

// ---- Calculating ----

/// The Lanczos approximation.
fn gamma(x: f64) -> f64 {
    const TERMS: [f64; 8] = [
        676.5203681218851, -1259.1392167224028, 771.323_428_777_653_1, -176.615_029_162_140_6, 12.507343278686905, -0.13857109526572012,
        9.984_369_578_019_572e-6, 1.5056327351493116e-7,
    ];
    if x == x.floor() && x <= 0. {
        return f64::NAN;
    }
    if x == x.floor() && x < 171.5 {
        return (2..x as u32).map(f64::from).product();
    }
    if x < 0.5 {
        return std::f64::consts::PI / ((std::f64::consts::PI * x).sin() * gamma(1. - x));
    }
    let x = x - 1.;
    let sum = TERMS.iter().zip(1..).fold(0.999_999_999_999_809_9, |sum, (term, i)| sum + term / (x + f64::from(i)));
    let t = x + 7.5;
    std::f64::consts::TAU.sqrt() * t.powf(x + 0.5) * (-t).exp() * sum
}

/// Abramowitz and Stegun 7.1.26 is too coarse for a zoomed graph; this is the series or the fraction.
fn erf(x: f64) -> f64 {
    let size = x.abs();
    if size > 6. {
        return x.signum();
    }
    if size < 2.5 {
        let mut term = x;
        let mut sum = x;
        for n in 1..60 {
            let n = f64::from(n);
            term *= -x * x / n;
            sum += term / (2. * n + 1.);
        }
        return sum * std::f64::consts::FRAC_2_SQRT_PI;
    }
    let fraction = (1..60).rev().fold(size, |below, n| size + f64::from(n) / 2. / below);
    x.signum() * (1. - (-x * x).exp() / fraction * std::f64::consts::FRAC_2_SQRT_PI / 2.)
}

fn remainder(a: f64, b: f64) -> f64 {
    if b == 0. { a } else { a - b * (a / b).floor() }
}

fn root(a: f64, n: f64) -> f64 {
    if a < 0. && n.rem_euclid(2.) == 1. { -(-a).powf(1. / n) } else { a.powf(1. / n) }
}

fn call(name: &str, v: &[f64]) -> f64 {
    let a = v.first().copied().unwrap_or(f64::NAN);
    let b = v.get(1).copied();
    match name {
        "sin" => a.sin(),
        "cos" => a.cos(),
        "tan" => a.tan(),
        "sec" => 1. / a.cos(),
        "csc" => 1. / a.sin(),
        "cot" => 1. / a.tan(),
        "asin" | "arcsin" => a.asin(),
        "acos" | "arccos" => a.acos(),
        "atan" | "arctan" => a.atan(),
        "asec" => (1. / a).acos(),
        "acsc" => (1. / a).asin(),
        "acot" => (1. / a).atan(),
        "atan2" => a.atan2(b.unwrap_or(1.)),
        "sinh" => a.sinh(),
        "cosh" => a.cosh(),
        "tanh" => a.tanh(),
        "sech" => 1. / a.cosh(),
        "csch" => 1. / a.sinh(),
        "coth" => 1. / a.tanh(),
        "asinh" => a.asinh(),
        "acosh" => a.acosh(),
        "atanh" => a.atanh(),
        "sqrt" => a.sqrt(),
        "cbrt" => a.cbrt(),
        "nthRoot" => root(a, b.unwrap_or(2.)),
        "abs" => a.abs(),
        "exp" => a.exp(),
        "expm1" => a.exp_m1(),
        "ln" => a.ln(),
        "log" | "log2" => match (name, b) {
            (_, Some(base)) => a.ln() / base.ln(),
            ("log2", None) => a.log2(),
            _ => a.ln(),
        },
        "log10" => a.log10(),
        "log1p" => a.ln_1p(),
        "ceil" => a.ceil(),
        "floor" => a.floor(),
        "round" => {
            let scale = 10f64.powf(b.unwrap_or(0.).clamp(0., 15.).floor());
            // 2.345 is stored slightly too small; people still expect 2.35.
            (a * scale * (1. + 2. * f64::EPSILON)).round() / scale
        }
        "fix" => a.trunc(),
        "sign" => if a == 0. { 0. } else { a.signum() },
        "square" => a * a,
        "cube" => a * a * a,
        "pow" => a.powf(b.unwrap_or(1.)),
        "mod" => remainder(a, b.unwrap_or(1.)),
        "hypot" => v.iter().map(|x| x * x).sum::<f64>().sqrt(),
        "min" => v.iter().copied().fold(f64::INFINITY, f64::min),
        "max" => v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        "mean" => v.iter().sum::<f64>() / v.len() as f64,
        "gamma" => gamma(a),
        "factorial" => if a < 0. { f64::NAN } else { gamma(a + 1.) },
        "erf" => erf(a),
        _ => f64::NAN,
    }
}

impl Formula {
    pub fn at(&self, x: f64) -> f64 {
        match self {
            Self::Number(n) => *n,
            Self::X => x,
            Self::Negative(a) => -a.at(x),
            Self::Factorial(a) => call("factorial", &[a.at(x)]),
            Self::Call(name, arguments) => call(name, &arguments.iter().map(|a| a.at(x)).collect::<Vec<_>>()),
            Self::If(parts) => {
                let test = parts[0].at(x);
                match test.is_nan() {
                    true => f64::NAN,
                    false => parts[if test == 0. { 2 } else { 1 }].at(x),
                }
            }
            Self::Two(sign, a, b) => {
                let (a, b) = (a.at(x), b.at(x));
                let truth = |yes: bool| if a.is_nan() || b.is_nan() { f64::NAN } else { f64::from(u8::from(yes)) };
                match sign {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    '/' => a / b,
                    '^' => a.powf(b),
                    '%' => remainder(a, b),
                    '<' => truth(a < b),
                    '>' => truth(a > b),
                    '≤' => truth(a <= b),
                    '≥' => truth(a >= b),
                    '=' => truth(a == b),
                    _ => truth(a != b),
                }
            }
        }
    }

    pub fn has_x(&self) -> bool {
        match self {
            Self::Number(_) => false,
            Self::X => true,
            Self::Negative(a) | Self::Factorial(a) => a.has_x(),
            Self::Two(_, a, b) => a.has_x() || b.has_x(),
            Self::Call(_, arguments) => arguments.iter().any(Self::has_x),
            Self::If(parts) => parts.iter().any(Self::has_x),
        }
    }
}

// ---- Reading ----

struct Reader {
    chars: Vec<char>,
    at: usize,
    depth: usize,
}

type Read = Result<Formula, String>;

fn two(sign: char, a: Formula, b: Formula) -> Formula {
    Formula::Two(sign, Box::new(a), Box::new(b))
}

impl Reader {
    fn peek(&mut self) -> Option<char> {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
        self.chars.get(self.at).copied()
    }

    fn eat(&mut self, text: &str) -> bool {
        self.peek();
        let length = text.chars().count();
        let found = self.chars.get(self.at..self.at + length).is_some_and(|c| c.iter().copied().eq(text.chars()));
        if found {
            self.at += length;
        }
        found
    }

    fn word(&mut self) -> String {
        self.peek();
        let name = |c: &&char| c.is_alphabetic() || c.is_ascii_digit() || **c == '_';
        self.chars[self.at.min(self.chars.len())..].iter().take_while(name).collect()
    }

    fn unexpected(&mut self) -> String {
        match self.peek() {
            None => "The formula is not finished".into(),
            Some('=') => "An equation cannot be plotted. Write it as y = …".into(),
            Some(c) => format!("\"{c}\" is not expected here"),
        }
    }

    /// Runs one level deeper.
    fn deeper(&mut self, read: fn(&mut Self) -> Read) -> Read {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("The formula has too many levels".into());
        }
        let result = read(self);
        self.depth -= 1;
        result
    }

    fn whole(&mut self) -> Read {
        let test = self.comparison()?;
        if !self.eat("?") {
            return Ok(test);
        }
        let yes = self.deeper(Self::whole)?;
        if !self.eat(":") {
            return Err("A condition needs the form test ? value : other".into());
        }
        Ok(Formula::If(Box::new([test, yes, self.deeper(Self::whole)?])))
    }

    fn comparison(&mut self) -> Read {
        let mut left = self.sum()?;
        loop {
            let signs = [("<=", '≤'), (">=", '≥'), ("==", '='), ("!=", '≠'), ("<", '<'), (">", '>'), ("≤", '≤'), ("≥", '≥'), ("≠", '≠')];
            let Some((_, sign)) = signs.into_iter().find(|(text, _)| self.eat(text)) else { return Ok(left) };
            left = two(sign, left, self.sum()?);
        }
    }

    fn sum(&mut self) -> Read {
        let mut left = self.product()?;
        loop {
            let sign = match self.peek() {
                Some('+') => '+',
                Some('-' | '−' | '–') => '-',
                _ => return Ok(left),
            };
            self.at += 1;
            left = two(sign, left, self.product()?);
        }
    }

    fn product(&mut self) -> Read {
        let first = self.signed()?;
        let mut left = self.implicit(first)?;
        loop {
            let sign = match self.peek() {
                Some('*' | '×' | '·') => '*',
                Some('/' | '÷') => '/',
                Some('%') => '%',
                _ if self.word() == "mod" => {
                    self.at += 2;
                    '%'
                }
                _ => return Ok(left),
            };
            self.at += 1;
            let right = self.signed()?;
            let fraction = sign == '/' && matches!((&left, &right), (Formula::Number(_), Formula::Number(_)));
            left = if fraction {
                let fraction = two('/', left, right);
                self.implicit(fraction)?
            } else {
                two(sign, left, self.implicit(right)?)
            };
        }
    }

    /// Multiplies with every factor that follows without a sign.
    fn implicit(&mut self, mut left: Formula) -> Read {
        loop {
            let more = self.peek().is_some_and(|c| c == '(' || c.is_alphabetic()) && self.word() != "mod";
            if !more {
                return Ok(left);
            }
            left = two('*', left, self.power()?);
        }
    }

    fn signed(&mut self) -> Read {
        match self.peek() {
            Some('-' | '−' | '–') => {
                self.at += 1;
                Ok(Formula::Negative(Box::new(self.deeper(Self::signed)?)))
            }
            Some('+') => {
                self.at += 1;
                self.deeper(Self::signed)
            }
            _ => self.power(),
        }
    }

    fn power(&mut self) -> Read {
        let mut base = self.atom()?;
        loop {
            match self.peek() {
                Some('!') if self.chars.get(self.at + 1) != Some(&'=') => base = Formula::Factorial(Box::new(base)),
                Some('²') => base = two('^', base, Formula::Number(2.)),
                Some('³') => base = two('^', base, Formula::Number(3.)),
                _ => break,
            }
            self.at += 1;
        }
        if self.eat("^") || self.eat("**") {
            return Ok(two('^', base, self.deeper(Self::signed)?));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Read {
        match self.peek() {
            Some('(') => {
                self.at += 1;
                let inner = self.deeper(Self::whole)?;
                if self.eat(")") { Ok(inner) } else { Err(self.unclosed()) }
            }
            Some(c) if c.is_ascii_digit() || c == '.' => self.number(),
            Some(c) if c.is_alphabetic() => self.name(),
            _ => Err(self.unexpected()),
        }
    }

    fn unclosed(&mut self) -> String {
        match self.peek() {
            None => "A closing parenthesis is missing".into(),
            _ => self.unexpected(),
        }
    }

    fn number(&mut self) -> Read {
        let digit = |at: usize| self.chars.get(at).is_some_and(char::is_ascii_digit);
        let from = self.at;
        let mut to = from;
        while digit(to) || self.chars.get(to) == Some(&'.') {
            to += 1;
        }
        // `2e3` is a number, `2e` is two times e.
        if matches!(self.chars.get(to), Some('e' | 'E')) {
            let sign = usize::from(matches!(self.chars.get(to + 1), Some('+' | '-')));
            if digit(to + 1 + sign) {
                to += 1 + sign;
                while digit(to) {
                    to += 1;
                }
            }
        }
        let text: String = self.chars[from..to].iter().collect();
        self.at = to;
        text.parse().map(Formula::Number).map_err(|_| format!("\"{text}\" is not a number"))
    }

    fn name(&mut self) -> Read {
        let name = self.word();
        self.at += name.chars().count();
        if name == "x" || name == "X" {
            return Ok(Formula::X);
        }
        if let Some(value) = constant(&name) {
            return Ok(Formula::Number(value));
        }
        let Some((name, least, most)) = FUNCTIONS.iter().find(|(known, _, _)| *known == name).copied() else {
            return Err(format!("\"{name}\" is not known. The variable is x"));
        };
        if !self.eat("(") {
            return Err(format!("Write {name} with parentheses, like {name}(x)"));
        }
        let mut arguments = vec![self.deeper(Self::whole)?];
        while self.eat(",") {
            arguments.push(self.deeper(Self::whole)?);
        }
        if !self.eat(")") {
            return Err(self.unclosed());
        }
        if arguments.len() < least || arguments.len() > most {
            return Err(format!("{name} has the wrong number of values"));
        }
        Ok(Formula::Call(name, arguments))
    }
}

/// Reads a formula. `y =` and `f(x) =` in front are allowed.
pub fn read(text: &str) -> Read {
    if text.chars().count() > MAX_LENGTH {
        return Err("The formula is too long".into());
    }
    let body = match text.split_once('=') {
        Some((name, body)) if !body.starts_with('=') => {
            let name: String = name.chars().filter(|c| !c.is_whitespace()).collect();
            let named = once("y").chain(["f(x)", "g(x)", "h(x)", "y(x)"]).any(|known| known == name);
            if named { body } else { text }
        }
        _ => text,
    };
    let mut reader = Reader { chars: body.chars().collect(), at: 0, depth: 0 };
    let formula = reader.whole()?;
    match reader.peek() {
        None => Ok(formula),
        Some(')') => Err("A closing parenthesis has no opening one".into()),
        Some(_) => Err(reader.unexpected()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str, x: f64) -> f64 {
        read(text).unwrap_or_else(|e| panic!("{text}: {e}")).at(x)
    }

    #[test]
    fn formulas_follow_the_usual_rules() {
        for (text, x, expected) in [
            ("1+2*3", 0., 7.), ("-x^2", 3., -9.), ("2^3^2", 0., 512.), ("2^-x", 1., 0.5), ("2x", 4., 8.), ("1/2 x", 4., 2.), ("1/x 2(3)", 1., f64::NAN),
            ("8/2x", 2., 8.), ("x/2x", 2., 0.5), ("3(x+1)(x-1)", 2., 9.), ("x(x+1)", 2., 6.), ("2pi", 0., std::f64::consts::TAU), ("2e", 0., 2. * std::f64::consts::E),
            ("2e3", 0., 2000.), ("1.5e-1x", 2., 0.3), ("5!", 0., 120.), ("3!!", 0., 720.), ("x²+x³", 2., 12.), ("7 mod 4", 0., 3.), ("-7 % 4", 0., 1.),
            ("y = x + 1", 1., 2.), ("f(x)=x^2", 3., 9.), ("x > 0 ? x : -x", -4., 4.), ("x == 2", 2., 1.), ("x != 2", 2., 0.), ("max(1, x, 3)", 9., 9.),
            ("log(8, 2)", 0., 3.), ("round(2.345, 2)", 0., 2.35), ("nthRoot(-8, 3)", 0., -2.), ("sin(0)", 0., 0.), ("−x·2", 3., -6.), ("--x", 5., 5.), ("2**3", 0., 8.),
        ] {
            if expected.is_nan() {
                assert!(read(text).is_err(), "{text}");
                continue;
            }
            let found = value(text, x);
            assert!((found - expected).abs() < 1e-9, "{text}: {found} is not {expected}");
        }
    }

    #[test]
    fn special_functions_are_right() {
        assert!((value("gamma(0.5)", 0.) - std::f64::consts::PI.sqrt()).abs() < 1e-9);
        assert!((value("gamma(5.5)", 0.) - 52.34277778455352).abs() < 1e-8);
        assert!((value("erf(0.5)", 0.) - 0.5204998778130465).abs() < 1e-12);
        assert!((value("erf(3)", 0.) - 0.9999779095030014).abs() < 1e-12);
        assert!(value("sqrt(x)", -1.).is_nan() && value("gamma(0)", 0.).is_nan() && value("(-1)!", 0.).is_nan());
        for (name, least, _) in FUNCTIONS {
            let formula = format!("{name}({})", vec!["0.4"; least].join(","));
            assert!(!value(&formula, 0.).is_nan() || matches!(name, "asec" | "acsc" | "acosh"), "{name}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        for (text, part) in [
            ("", "not finished"), ("x +", "not finished"), ("(x", "parenthesis"), ("x)", "parenthesis"), ("sin x", "sin(x)"), ("foo(x)", "\"foo\""),
            ("x^2 = 4", "equation"), ("2 3", "\"3\""), ("1.2.3", "not a number"), ("pow(x)", "wrong number"), ("x ? 1", "condition"), ("🙂", "🙂"),
            ("привет", "привет"), ("x,1", "\",\""), (&"(".repeat(400), "levels"), (&"-".repeat(400), "levels"), (&"x".repeat(501), "long"), ("()", "\")\""),
        ] {
            let problem = read(text).unwrap_err();
            assert!(problem.contains(part), "{text}: {problem}");
        }
        assert!(read("2+2").is_ok_and(|f| !f.has_x()) && read("max(1,x)").is_ok_and(|f| f.has_x()));
    }
}
