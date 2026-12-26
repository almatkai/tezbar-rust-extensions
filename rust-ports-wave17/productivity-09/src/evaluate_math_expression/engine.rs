//! A calculator for one line of text. Nothing in it is run as code: the text becomes a tree of
//! numbers and known operations, with limits on its length, its nesting and the work it causes.
//!
//! Angles are in degrees, `log` has base 10, and powers group from the left (2^3^2 is 64), as in
//! the calculator the original extension uses.

const MAX_LENGTH: usize = 1000;
const MAX_DEPTH: usize = 100;
/// Operations one expression may cost, sums and products included.
const MAX_WORK: u32 = 2_000_000;

const TOO_LARGE: &str = "The result is too large";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Number(f64),
    /// `n`, the running number inside Sigma and Pi.
    Counter,
    /// A function of one value.
    Function(Function),
    /// `Sigma` or `Pi`; true for the product.
    Series(bool),
    Power2,
    Operator(Operator),
    Factorial,
    Open,
    Close,
    Comma,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Operator {
    Add,
    Subtract,
    And,
    Multiply,
    Divide,
    Modulo,
    Power,
    Permutations,
    Combinations,
}

impl Operator {
    /// How tightly it binds.
    fn rank(self) -> u8 {
        match self {
            Self::Add | Self::Subtract | Self::And => 1,
            Self::Multiply | Self::Divide | Self::Modulo => 2,
            Self::Power | Self::Permutations | Self::Combinations => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Function {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Ln,
    Log,
    Root,
    Floor,
}

/// Longer names stand before the ones they start with.
const WORDS: [(&str, Token); 24] = [
    ("Sigma", Token::Series(false)),
    ("asinh", Token::Function(Function::Asinh)),
    ("acosh", Token::Function(Function::Acosh)),
    ("atanh", Token::Function(Function::Atanh)),
    ("asin", Token::Function(Function::Asin)),
    ("acos", Token::Function(Function::Acos)),
    ("atan", Token::Function(Function::Atan)),
    ("sinh", Token::Function(Function::Sinh)),
    ("cosh", Token::Function(Function::Cosh)),
    ("tanh", Token::Function(Function::Tanh)),
    ("root", Token::Function(Function::Root)),
    ("sin", Token::Function(Function::Sin)),
    ("cos", Token::Function(Function::Cos)),
    ("tan", Token::Function(Function::Tan)),
    ("log", Token::Function(Function::Log)),
    ("int", Token::Function(Function::Floor)),
    ("Mod", Token::Operator(Operator::Modulo)),
    ("pow", Token::Power2),
    ("ln", Token::Function(Function::Ln)),
    ("pi", Token::Number(std::f64::consts::PI)),
    ("Pi", Token::Series(true)),
    ("P", Token::Operator(Operator::Permutations)),
    ("C", Token::Operator(Operator::Combinations)),
    ("e", Token::Number(std::f64::consts::E)),
];

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let mut found = vec![];
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        if digits > 0 {
            let number = &rest[..digits];
            // Two dots, or a dot with nothing behind it.
            let value = number.parse().ok().filter(|_| !number.ends_with('.')).ok_or_else(|| format!("\"{number}\" is not a number"))?;
            found.push(Token::Number(value));
            rest = &rest[digits..];
            let next = rest.trim_start_matches(' ');
            if next.len() < rest.len() && next.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                return Err("There is an operator missing between two numbers".into());
            }
            continue;
        }
        if let Some((name, token)) = WORDS.iter().find(|(name, _)| rest.starts_with(name)) {
            found.push(*token);
            rest = &rest[name.len()..];
            continue;
        }
        found.push(match first {
            ' ' => {
                rest = &rest[1..];
                continue;
            }
            '+' => Token::Operator(Operator::Add),
            '-' => Token::Operator(Operator::Subtract),
            '&' => Token::Operator(Operator::And),
            '*' => Token::Operator(Operator::Multiply),
            '/' => Token::Operator(Operator::Divide),
            '^' => Token::Operator(Operator::Power),
            '!' => Token::Factorial,
            '(' => Token::Open,
            ')' => Token::Close,
            ',' => Token::Comma,
            'n' => Token::Counter,
            '\n' | '\r' | '\t' => return Err("Select a single line without tabs".into()),
            _ => return Err(format!("\"{}\" is not part of a math expression", tezbar_port_kit::ui::clean_line(rest, 40))),
        });
        rest = &rest[first.len_utf8()..];
    }
    Ok(found)
}

#[derive(Debug)]
enum Tree {
    Number(f64),
    Counter,
    Negative(Box<Tree>),
    Factorial(Box<Tree>),
    Function(Function, Box<Tree>),
    Binary(Operator, Box<Tree>, Box<Tree>),
    /// Product or sum, first number, last number, and what is added up.
    Series(bool, Box<[Tree; 3]>),
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.at).copied()
    }

    fn take(&mut self, token: Token) -> bool {
        let there = self.peek() == Some(token);
        self.at += usize::from(there);
        there
    }

    fn deeper<T>(&mut self, inner: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("The expression is nested too deeply".into());
        }
        let result = inner(self);
        self.depth -= 1;
        result
    }

    /// Operators that bind at least as tightly as `least`.
    fn chain(&mut self, least: u8) -> Result<Tree, String> {
        let mut left = self.signed()?;
        while let Some(token) = self.peek() {
            let operator = match token {
                Token::Operator(operator) => operator,
                Token::Close | Token::Comma => break,
                Token::Factorial => return Err("There is nothing in front of \"!\"".into()),
                // Two values side by side, such as 2pi or (1+2)(3+4).
                _ => Operator::Multiply,
            };
            if operator.rank() < least {
                break;
            }
            self.at += usize::from(matches!(token, Token::Operator(_)));
            let right = self.deeper(|p| p.chain(operator.rank() + 1))?;
            left = Tree::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// A value with signs in front. A minus takes the powers behind it along: -2^2 is -4.
    fn signed(&mut self) -> Result<Tree, String> {
        if self.take(Token::Operator(Operator::Add)) {
            return self.deeper(Self::signed);
        }
        if self.take(Token::Operator(Operator::Subtract)) {
            let value = self.deeper(|p| p.chain(Operator::Power.rank()))?;
            return Ok(Tree::Negative(Box::new(value)));
        }
        self.value()
    }

    fn value(&mut self) -> Result<Tree, String> {
        let token = self.peek().ok_or("The expression is not complete")?;
        self.at += 1;
        let mut value = match token {
            Token::Number(number) => Tree::Number(number),
            Token::Counter => Tree::Counter,
            Token::Open => self.bracket()?,
            Token::Function(function) => {
                let inner = if self.take(Token::Open) { self.bracket()? } else { self.deeper(Self::bare)? };
                Tree::Function(function, Box::new(inner))
            }
            Token::Power2 => {
                let [base, exponent] = self.parts()?;
                Tree::Binary(Operator::Power, Box::new(base), Box::new(exponent))
            }
            Token::Series(product) => Tree::Series(product, Box::new(self.parts()?)),
            Token::Operator(_) | Token::Factorial | Token::Close | Token::Comma => return Err("There is a value missing in the expression".into()),
        };
        while self.take(Token::Factorial) {
            value = self.deeper(|_| Ok(Tree::Factorial(Box::new(value))))?;
        }
        Ok(value)
    }

    /// What a function without brackets takes: `sin 30`, `sin -30`, `root 9`.
    fn bare(&mut self) -> Result<Tree, String> {
        if self.take(Token::Operator(Operator::Subtract)) {
            return Ok(Tree::Negative(Box::new(self.deeper(Self::bare)?)));
        }
        self.value()
    }

    /// The rest of a bracket. One that is still open at the end of the text closes there.
    fn bracket(&mut self) -> Result<Tree, String> {
        let inner = self.deeper(|p| p.chain(0))?;
        if self.take(Token::Close) || self.peek().is_none() {
            return Ok(inner);
        }
        Err("There is a comma where none belongs".into())
    }

    fn parts<const N: usize>(&mut self) -> Result<[Tree; N], String> {
        let wrong = || format!("This function needs {N} values in brackets, separated by commas");
        if !self.take(Token::Open) {
            return Err(wrong());
        }
        let mut parts = vec![self.deeper(|p| p.chain(0))?];
        while self.take(Token::Comma) {
            parts.push(self.deeper(|p| p.chain(0))?);
        }
        self.take(Token::Close);
        parts.try_into().map_err(|_| wrong())
    }
}

struct Work(u32);

fn finite(value: f64) -> Result<f64, String> {
    match value {
        v if v.is_nan() => Err("This has no result in real numbers".into()),
        v if v.is_infinite() => Err(TOO_LARGE.into()),
        v => Ok(v),
    }
}

fn whole(value: f64, what: &str) -> Result<f64, String> {
    if value.fract() == 0.0 && value >= 0.0 { Ok(value) } else { Err(format!("{what} needs whole numbers from 0 up")) }
}

/// first × (first + 1) × … × last. It grows so fast that it ends early when it is too large.
fn run(first: f64, last: f64) -> Result<f64, String> {
    let (mut product, mut next) = (1.0, first);
    while next <= last && next > 0.0 {
        product = finite(product * next)?;
        if next + 1.0 == next {
            // Beyond 2^53 the next whole number cannot be told apart any more.
            return Err(TOO_LARGE.into());
        }
        next += 1.0;
    }
    Ok(product)
}

fn combinations(n: f64, k: f64) -> Result<f64, String> {
    let k = k.min(n - k);
    let (mut result, mut i) = (1.0f64, 1.0);
    while i <= k {
        result = finite(result * (n - k + i) / i)?;
        i += 1.0;
    }
    Ok(result.round())
}

impl Work {
    fn of(&mut self, tree: &Tree, counter: Option<f64>) -> Result<f64, String> {
        self.0 = self.0.checked_sub(1).ok_or("This expression takes too much work")?;
        let value = match tree {
            Tree::Number(number) => *number,
            Tree::Counter => counter.ok_or("\"n\" only has a value inside Sigma and Pi")?,
            Tree::Negative(inner) => -self.of(inner, counter)?,
            Tree::Factorial(inner) => run(2.0, whole(self.of(inner, counter)?, "A factorial")?)?,
            Tree::Function(function, inner) => apply(*function, self.of(inner, counter)?)?,
            Tree::Binary(operator, left, right) => {
                let (left, right) = (self.of(left, counter)?, self.of(right, counter)?);
                combine(*operator, left, right)?
            }
            Tree::Series(product, parts) => {
                let (first, last) = (self.of(&parts[0], counter)?, self.of(&parts[1], counter)?);
                if last - first > f64::from(MAX_WORK) {
                    return Err("This expression takes too much work".into());
                }
                let mut total = if *product { 1.0 } else { 0.0 };
                let mut step = 0.0;
                while first + step <= last {
                    let value = self.of(&parts[2], Some(first + step))?;
                    total = finite(if *product { total * value } else { total + value })?;
                    step += 1.0;
                }
                total
            }
        };
        finite(value)
    }
}

fn apply(function: Function, x: f64) -> Result<f64, String> {
    if matches!(function, Function::Ln | Function::Log) && x <= 0.0 {
        return Err("A logarithm needs a number above 0".into());
    }
    // These are the usual definitions, so that the last digits agree with the original too.
    let (up, down) = (std::f64::consts::E.powf(x), std::f64::consts::E.powf(-x));
    let (degrees, radians) = (180.0 / std::f64::consts::PI, x * std::f64::consts::PI / 180.0);
    Ok(match function {
        Function::Sin => radians.sin(),
        Function::Cos => radians.cos(),
        Function::Tan => radians.tan(),
        Function::Asin => degrees * x.asin(),
        Function::Acos => degrees * x.acos(),
        Function::Atan => degrees * x.atan(),
        Function::Sinh => (up - down) / 2.0,
        Function::Cosh => (up + down) / 2.0,
        Function::Tanh => x.tanh(),
        Function::Asinh => x.asinh(),
        Function::Acosh => x.acosh(),
        Function::Atanh => x.atanh(),
        Function::Ln => x.ln(),
        Function::Log => x.log10(),
        Function::Root => x.sqrt(),
        Function::Floor => x.floor(),
    })
}

/// The lowest 32 bits, as JavaScript's `&` takes them.
fn bits(value: f64) -> i32 {
    let low = value.trunc().rem_euclid(4_294_967_296.0);
    // In range after the line above.
    (low as u32).cast_signed()
}

fn combine(operator: Operator, a: f64, b: f64) -> Result<f64, String> {
    Ok(match operator {
        Operator::Add => a + b,
        Operator::Subtract => a - b,
        Operator::And => f64::from(bits(a) & bits(b)),
        Operator::Multiply => a * b,
        Operator::Divide | Operator::Modulo if b == 0.0 => return Err("Nothing can be divided by zero".into()),
        Operator::Divide => a / b,
        Operator::Modulo => a % b,
        Operator::Power if a == 0.0 && b < 0.0 => return Err("Nothing can be divided by zero".into()),
        Operator::Power => a.powf(b),
        Operator::Permutations | Operator::Combinations => {
            let (n, k) = (whole(a, "Counting arrangements")?, whole(b, "Counting arrangements")?);
            if k > n {
                0.0
            } else if operator == Operator::Permutations {
                run(n - k + 1.0, n)?
            } else {
                combinations(n, k)?
            }
        }
    })
}

pub fn evaluate(text: &str) -> Result<f64, String> {
    if text.len() > MAX_LENGTH {
        return Err("The selected text is too long for one expression".into());
    }
    let mut parser = Parser { tokens: tokens(text)?, at: 0, depth: 0 };
    let tree = parser.chain(0)?;
    match parser.peek() {
        None => {}
        Some(Token::Close) => return Err("There is a closing bracket too many".into()),
        Some(_) => return Err("There is a comma where none belongs".into()),
    }
    let value = Work(MAX_WORK).of(&tree, None)?;
    // Hides the noise in the last digits, such as sin 180.
    Ok(format!("{value:.15}").parse().unwrap_or(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(text: &str, expected: f64) {
        let value = evaluate(text).unwrap_or_else(|error| panic!("{text}: {error}"));
        assert!((value - expected).abs() <= expected.abs() * 1e-13 + 1e-14, "{text} = {value}, not {expected}");
    }

    /// The expected values come from the calculator of the original, math-expression-evaluator 2.0.7.
    #[test]
    fn results_are_those_of_the_original() {
        for (text, expected) in [
            ("2+3*4", 14.0), ("(2+3)*4", 20.0), ("2^3^2", 64.0), ("-2^2", -4.0), ("5--3", 8.0), ("5+-3", 2.0),
            ("1/2pi", std::f64::consts::PI / 2.0), ("2pi^2", 19.739208802178716), ("sin 30", 0.5), ("sin(30)^2", 0.25),
            ("sin 30^2", 0.25), ("cos 60 + tan 45", 1.5), ("asin 1", 90.0), ("sinh 1", 1.1752011936438014),
            ("root 16", 4.0), ("root(9)+1", 4.0), ("log 1000", 3.0), ("ln e", 1.0), ("int 3.7", 3.0), ("int -3.2", -4.0),
            ("5!", 120.0), ("3!!", 720.0), ("5P2", 20.0), ("5C2", 10.0), ("7 Mod 4", 3.0), ("6&3", 2.0),
            ("pow(2,10)", 1024.0), ("Sigma(1,10,n)", 55.0), ("Sigma(1,3,n^2)", 14.0), ("Pi(1,5,n)", 120.0),
            ("(1+2)(3+4)", 21.0), ("(1+2", 3.0), ("2(3)4", 24.0), (".5+1", 1.5), ("sin 180", 0.0), ("0.1+0.2", 0.3),
            ("2e", 2.0 * std::f64::consts::E), ("10/4", 2.5), ("8/2*4", 16.0), ("2*-3", -6.0),
        ] {
            close(text, expected);
        }
    }

    #[test]
    fn a_power_may_be_negative() {
        close("2^-1", 0.5);
        close("Sigma(1,2,Sigma(1,2,n))", 6.0);
    }

    #[test]
    fn mistakes_are_named() {
        for (text, part) in [
            ("", "not complete"), ("2+", "not complete"), ("2 3", "between two numbers"), ("1.2.3", "not a number"), ("5.", "not a number"),
            ("alert(1)", "not part"), ("2+х", "\"х\" is not part"), ("1 😀", "not part"), ("1)", "closing bracket"), ("1,2", "comma"),
            ("(1,2)", "comma"), ("!", "missing"), ("*3", "missing"), ("n+1", "Sigma"), ("pow(2)", "2 values"), ("pow 2", "2 values"),
            ("1/0", "zero"), ("0^-1", "zero"), ("5 Mod 0", "zero"), ("root(-1)", "real"), ("asin 2", "real"), ("ln 0", "above 0"),
            ("(-1)^0.5", "real"), ("2.5!", "whole"), ("(-3)!", "whole"), ("5\n6", "single line"), ("()", "missing"),
        ] {
            let error = evaluate(text).expect_err(text);
            assert!(error.contains(part), "{text}: {error}");
        }
    }

    #[test]
    fn huge_work_ends_at_once() {
        let start = std::time::Instant::now();
        for text in [
            "9^9^9^9^9".to_owned(), "999999999!".into(), "170!*170!".into(), "3!!!!".into(), "9e".repeat(400) + "^9", "Sigma(1,999999999999,n)".into(),
            "Sigma(1,100000,Sigma(1,100000,n))".into(), "Pi(1,1000,n)".into(), "(9^300)P 5".into(), "(9^200)C 100".into(), "9007199254740993P2".into(),
            "Sigma(9^30,9^30+5,n)*9^300*9^300".into(), "(".repeat(900), "-".repeat(900) + "1", "+".repeat(900) + "1", "sin ".repeat(200) + "1",
            "1+".repeat(5000) + "1", "root(".repeat(190) + "1", "1^(".repeat(300) + "1", "9".repeat(999),
        ] {
            assert!(evaluate(&text).is_err(), "{}", &text[..text.len().min(40)]);
        }
        assert!(start.elapsed().as_secs() < 5);
        // Long but harmless.
        close(&("1+".repeat(490) + "1"), 491.0);
        close(&("1".to_owned() + &"!".repeat(900)), 1.0);
        close(&("(".repeat(90) + "1"), 1.0);
    }
}
