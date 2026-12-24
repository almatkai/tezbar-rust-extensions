//! UnSure Calculator: arithmetic with ranges such as `7~10 * 17~23`.
//!
//! A range is a normal distribution with 90% of its values between the two ends. The answer has
//! exact bounds and a simulation with random values.
use crate::kit::{self, MAIN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Standard deviations between the 5th and the 95th percentile of a normal distribution.
const SPREAD: f64 = 3.28970725;
const MAX_LENGTH: usize = 2_000;
const MAX_DEPTH: usize = 100;
/// Random values for one answer, over all operations. Long expressions get fewer samples.
const WORK: usize = 10_000_000;
const MAX_SAMPLES: usize = 200_000;

// ---- Random numbers ----

/// SplitMix64.
struct Random(u64);

impl Random {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        // Never zero, because the logarithm follows.
        (((z ^ (z >> 31)) >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        (-2. * self.unit().ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

// ---- Values ----

#[derive(Clone, Debug)]
struct Uncertain {
    average: f64,
    low: f64,
    high: f64,
    /// Empty for an exact number.
    samples: Vec<f64>,
}

impl Uncertain {
    fn exact(value: f64) -> Self {
        Self { average: value, low: value, high: value, samples: vec![] }
    }

    fn negative(mut self) -> Self {
        (self.low, self.high) = (-self.high, -self.low);
        self.average = -self.average;
        self.samples.iter_mut().for_each(|s| *s = -*s);
        self
    }
}

fn compute(op: char, a: f64, b: f64) -> f64 {
    match op {
        '+' => a + b,
        '-' => a - b,
        '*' => a * b,
        '/' if b == 0. => f64::NAN,
        '/' => a / b,
        _ => a.powf(b),
    }
}

fn combine(op: char, a: Uncertain, b: Uncertain) -> Result<Uncertain, String> {
    let zero = |v: &Uncertain| v.low == 0. && v.high == 0.;
    if op == '/' && zero(&b) {
        return Err("Division by zero".into());
    }
    let corners = [compute(op, a.low, b.low), compute(op, a.low, b.high), compute(op, a.high, b.low), compute(op, a.high, b.high)];
    let (mut low, mut high) = corners.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), c| (low.min(*c), high.max(*c)));
    match op {
        '/' if b.low <= 0. && b.high >= 0. => {
            (low, high) = if zero(&a) { (0., 0.) } else { (f64::NEG_INFINITY, f64::INFINITY) };
        }
        '^' if corners.iter().any(|c| c.is_nan()) => return Err("A negative number has no fractional power".into()),
        '^' if a.low < 0. && a.high > 0. => {
            // Between its ends an even power goes down to zero, and a negative power has no bounds.
            if b.low < 0. {
                (low, high) = (f64::NEG_INFINITY, f64::INFINITY);
            } else if b.high > 0. {
                low = low.min(0.);
            }
        }
        _ => {}
    }
    let samples = match (a.samples.is_empty(), b.samples.is_empty()) {
        (true, true) => vec![],
        (false, true) => a.samples.iter().map(|x| compute(op, *x, b.average)).collect(),
        (true, false) => b.samples.iter().map(|y| compute(op, a.average, *y)).collect(),
        _ => a.samples.iter().zip(&b.samples).map(|(x, y)| compute(op, *x, *y)).collect(),
    };
    Ok(Uncertain { average: compute(op, a.average, b.average), low, high, samples })
}

// ---- Expressions ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    Number(f64),
    Sign(char),
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    if text.len() > MAX_LENGTH {
        return Err("The expression is too long".into());
    }
    let mut out = vec![];
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        let length = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        if length > 0 {
            let number = rest[..length].parse().map_err(|_| format!("\"{}\" is not a number", &rest[..length]))?;
            out.push(Token::Number(number));
            rest = rest[length..].trim_start();
            continue;
        }
        out.push(Token::Sign(match c {
            '+' | '-' | '*' | '/' | '^' | '~' | '(' | ')' => c,
            '−' | '–' => '-',
            '×' | '·' => '*',
            '÷' => '/',
            _ => return Err(format!("\"{c}\" is not allowed here")),
        }));
        rest = rest[c.len_utf8()..].trim_start();
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    depth: usize,
    count: usize,
    random: Random,
}

impl Parser<'_> {
    fn next(&mut self) -> Option<Token> {
        self.at += 1;
        self.tokens.get(self.at - 1).copied()
    }

    /// A sign in front binds tighter than any operator, so `-2^2` is 4.
    fn operand(&mut self) -> Result<Uncertain, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("The expression has too many levels".into());
        }
        let value = match self.next() {
            Some(Token::Number(n)) => Uncertain::exact(n),
            Some(Token::Sign('-')) => self.operand()?.negative(),
            Some(Token::Sign('(')) => {
                let value = self.expression(1)?;
                if self.next() != Some(Token::Sign(')')) {
                    return Err("A closing parenthesis is missing".into());
                }
                value
            }
            Some(Token::Sign(')')) => return Err("A closing parenthesis has no opening one".into()),
            Some(Token::Sign(c)) => return Err(format!("A number is missing before \"{c}\"")),
            None => return Err("The expression is not finished".into()),
        };
        self.depth -= 1;
        Ok(value)
    }

    fn expression(&mut self, lowest: u8) -> Result<Uncertain, String> {
        let mut left = self.operand()?;
        while let Some(Token::Sign(op)) = self.tokens.get(self.at).copied() {
            let level = match op {
                '+' | '-' => 1,
                '*' | '/' => 2,
                '^' => 3,
                '~' => 4,
                _ => break,
            };
            if level < lowest {
                break;
            }
            self.at += 1;
            let right = self.expression(level + 1)?;
            left = if op == '~' { self.range(&left, &right)? } else { combine(op, left, right)? };
        }
        Ok(left)
    }

    fn range(&mut self, from: &Uncertain, to: &Uncertain) -> Result<Uncertain, String> {
        if from.low != from.high || to.low != to.high || !from.samples.is_empty() || !to.samples.is_empty() {
            return Err("The ends of a range must be exact numbers, like 100~200".into());
        }
        let (a, b) = (from.average, to.average);
        let average = (a + b) / 2.;
        let deviation = (b - a).abs() / SPREAD;
        let samples = (0..self.count).map(|_| average + deviation * self.random.normal()).collect();
        Ok(Uncertain { average, low: a.min(b), high: a.max(b), samples })
    }
}

fn evaluate(text: &str, samples: usize, seed: u64) -> Result<Uncertain, String> {
    let tokens = tokens(text)?;
    let signs = tokens.iter().filter(|t| matches!(t, Token::Sign(_))).count();
    let count = samples.clamp(1, MAX_SAMPLES).min(WORK / signs.max(1));
    let mut parser = Parser { tokens: &tokens, at: 0, depth: 0, count, random: Random(seed) };
    let value = parser.expression(1)?;
    match tokens.get(parser.at) {
        None if value.average.is_nan() => Err("The result is not a number".into()),
        None => Ok(value),
        Some(Token::Sign(')')) => Err("A closing parenthesis has no opening one".into()),
        Some(_) => Err("An operator is missing between two numbers".into()),
    }
}

// ---- Output ----

/// More decimals for smaller numbers.
fn written(value: f64) -> String {
    let size = value.abs();
    if value.is_infinite() {
        return if value > 0. { "∞" } else { "-∞" }.into();
    }
    let decimals = match size {
        0. => return "0".into(),
        s if !(1e-6..1e9).contains(&s) => return format!("{value:.4e}"),
        s if s >= 1000. => 1,
        s if s >= 100. => 2,
        s if s >= 10. => 3,
        s if s >= 1. => 4,
        s if s >= 0.01 => 5,
        _ => 6,
    };
    let text = format!("{value:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

struct Look {
    bins: usize,
    width: usize,
    bar: char,
}

/// Bars from the highest values to the lowest. `sorted` must not be empty.
fn histogram(sorted: &[f64], look: &Look) -> Vec<String> {
    let (Some(low), Some(high)) = (sorted.first().copied(), sorted.last().copied()) else { return vec![] };
    let bar = |width: usize| look.bar.to_string().repeat(width);
    if low == high {
        return vec![format!("{} | {}", written(low), bar(look.width))];
    }
    let step = (high - low) / look.bins as f64;
    let place = |value: f64| (((value - low) / step) as usize).min(look.bins - 1);
    let mut counts = vec![0usize; look.bins];
    sorted.iter().for_each(|value| counts[place(*value)] += 1);
    let most = counts.iter().copied().max().unwrap_or(1).max(1);
    let average = place(sorted.iter().sum::<f64>() / sorted.len() as f64);
    let labels: Vec<String> = (0..look.bins).map(|i| written(low + step * i as f64)).collect();
    let pad = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    (0..look.bins)
        .rev()
        .map(|i| {
            let width = (counts[i] * look.width + most / 2) / most;
            format!("{:>pad$} | {}{}", labels[i], bar(width), if i == average { " ◀ average" } else { "" })
        })
        .collect()
}

struct Answer {
    subtitle: String,
    markdown: String,
    copy: String,
}

fn answer(expression: &str, value: &Uncertain, look: &Look) -> Answer {
    let mut sorted: Vec<f64> = value.samples.iter().copied().filter(|s| s.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    let exact = value.low == value.high;
    let mut facts = vec![("Average", written(value.average))];
    let mut subtitle = written(value.average);
    if !exact {
        facts.push(("Bounds", format!("{} to {}", written(value.low), written(value.high))));
    }
    let share = |part: f64| sorted.get(((part * sorted.len() as f64).ceil() as usize).saturating_sub(1)).copied();
    if let (Some(low), Some(high)) = (share(0.05), share(0.95)) {
        let simulated = format!("{} to {}", written(low), written(high));
        subtitle = format!("{subtitle} · mostly {simulated}");
        facts.push(("Simulated, 90% of cases", simulated));
    } else if exact {
        facts.push(("Simulated, 90% of cases", "Not needed for an exact number".into()));
    }
    let mut markdown = format!("# {}\n\n| | |\n| --- | --- |\n", ui::escape_markdown(&written(value.average)));
    let mut copy = format!("{expression}\n");
    for (title, text) in &facts {
        markdown.push_str(&format!("| {title} | {text} |\n"));
        copy.push_str(&format!("{title}: {text}\n"));
    }
    let bars = histogram(&sorted, look);
    if !bars.is_empty() {
        markdown.push_str(&format!("\n**Histogram**\n\n```\n{}\n```\n", bars.join("\n")));
    }
    Answer { subtitle, markdown, copy: copy.trim_end().to_owned() }
}

const HELP: &str = "# Calculate with ranges\n\nWrite a range with `~`. Its two ends hold 90% of the likely values.\n\n\
    - `7~10 * 17~23`\n- `(100~130) / (2~4)`\n- `1500 - 12*(40~60)`\n\n\
    You get exact bounds, a simulated range and a histogram. Operators: `+ - * / ^ ( )`.";

async fn show(payload: &Value, state: &mut Value) -> Value {
    let expression = state["pasted"].as_str().unwrap_or(ui::text(state, "query")).trim().to_owned();
    let preference = |name: &str, usual: usize, most: usize| {
        ui::text(&payload["preferences"], name).trim().parse::<f64>().ok().filter(|n| *n >= 1.).map_or(usual, |n| (n as usize).min(most))
    };
    let look = Look {
        bins: preference("histogramBins", 20, 100),
        width: preference("histogramWidth", 40, 200),
        bar: ui::text(&payload["preferences"], "barChar").chars().next().filter(|c| !c.is_control()).unwrap_or('█'),
    };
    let samples = preference("samples", 10_000, MAX_SAMPLES);
    let mut seed = [0u8; 8];
    // Without a random seed the simulation is the same each time, which is still right.
    let _ = getrandom::fill(&mut seed);

    let mut view = ui::View::default();
    let title = if expression.is_empty() { "Type an expression".to_owned() } else { ui::clean_line(&expression, 300) };
    let answer = if expression.is_empty() {
        Answer { subtitle: "For example 7~10 * 17~23".into(), markdown: HELP.into(), copy: String::new() }
    } else {
        let text = expression.clone();
        let work = move || evaluate(&text, samples, u64::from_le_bytes(seed)).map(|value| answer(&text, &value, &look));
        match tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| Err("The calculation stopped".into())) {
            Ok(answer) => answer,
            Err(problem) => {
                let problem = ui::clean_line(&problem, 300);
                Answer { markdown: format!("# No answer yet\n\n{}\n\nRanges look like `7~10`.", ui::escape_markdown(&problem)), subtitle: problem, copy: String::new() }
            }
        }
    };
    let mut ids = vec![];
    if !answer.copy.is_empty() {
        ids.push(view.action("Copy Summary", "copy", answer.copy));
    }
    ids.push(kit::keyed(&mut view, "Paste Expression", "paste", Value::Null, &[MAIN, "shift", "v"]));
    if !expression.is_empty() {
        ids.push(kit::keyed(&mut view, "Clear", "clear", Value::Null, &[MAIN, "backspace"]));
    }
    let mut row = ui::list_item("answer", &title, &answer.subtitle, None, ids);
    row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": answer.markdown}), vec![])]);
    let props = json!({
        "isShowingDetail": true, "searchBarPlaceholder": "Use ~ for a range, for example 7~10 * 17~23",
        "__hasServerSearch": true, "filtering": false,
    });
    view.finish(state, "UnSure Calculator", ui::node("List", props, vec![row]))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": ""});
            Ok(show(payload, state).await)
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), MAX_LENGTH + 1));
            // New typing replaces a pasted or cleared expression.
            state["pasted"] = Value::Null;
            Ok(show(payload, state).await)
        }
        "extension:invoke-action" => {
            match ui::route(state, payload) {
                Some((verb, data)) if verb == "copy" => {
                    return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await;
                }
                Some((verb, _)) if verb == "clear" => state["pasted"] = json!(""),
                Some((verb, _)) if verb == "paste" => {
                    let text = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
                    let text = text.as_str().or(text["text"].as_str()).unwrap_or_default().trim();
                    if text.is_empty() {
                        return Err("The clipboard has no text".into());
                    }
                    state["pasted"] = json!(ui::bounded(text, MAX_LENGTH + 1));
                }
                _ => {}
            }
            Ok(show(payload, state).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(text: &str) -> (f64, f64, f64) {
        let value = evaluate(text, 100, 1).unwrap_or_else(|e| panic!("{text}: {e}"));
        (value.average, value.low, value.high)
    }

    #[test]
    fn exact_arithmetic_follows_the_rules() {
        for (text, expected) in [
            ("1+2*3", 7.), ("(1+2)*3", 9.), ("10-4-3", 3.), ("-2^2", 4.), ("2^3^2", 64.), ("2*-3", -6.), ("--5", 5.), (".5 + 1.", 1.5),
            ("8 ÷ 2 × 3 − 1", 11.), ("100/8", 12.5),
        ] {
            assert_eq!(bounds(text), (expected, expected, expected), "{text}");
        }
    }

    #[test]
    fn ranges_have_exact_bounds() {
        for (text, expected) in [
            ("((1-2)~3)", (1., -1., 3.)), ("7~10 * 17~23", (170., 119., 230.)), ("-2~3", (0.5, -2., 3.)), ("5~1", (3., 1., 5.)),
            ("10/(2~4)", (10. / 3., 2.5, 5.)), ("(-2~4)^2", (1., 0., 16.)), ("0/(-1~3)", (0., 0., 0.)), ("1-(2~3)", (-1.5, -2., -1.)),
        ] {
            assert_eq!(bounds(text), expected, "{text}");
        }
        assert_eq!(bounds("1/(-1~3)"), (1., f64::NEG_INFINITY, f64::INFINITY));
    }

    #[test]
    fn the_simulation_agrees_with_the_range() {
        let value = evaluate("100~200", 50_000, 42).unwrap();
        let inside = value.samples.iter().filter(|s| (100. ..=200.).contains(*s)).count() as f64 / 50_000.;
        assert!((inside - 0.9).abs() < 0.01, "{inside}");
        let average = value.samples.iter().sum::<f64>() / 50_000.;
        assert!((average - 150.).abs() < 1., "{average}");
    }

    #[test]
    fn mistakes_are_explained() {
        for (text, part) in [
            ("", "not finished"), ("1+", "not finished"), ("(1", "closing"), ("1)", "no opening"), ("()", "no opening"), ("1 2", "operator"), ("*2", "before"),
            ("1.2.3", "not a number"), ("привет", "\"п\""), ("🙂", "\"🙂\""), ("1/0", "zero"), ("(1~2)~3", "exact"), ("(-4)^.5", "fractional"),
            ("(0-0)/(0~0)", "zero"), (&"(".repeat(500), "levels"), (&"-".repeat(500), "levels"), (&"1".repeat(5000), "long"),
        ] {
            let problem = evaluate(text, 10, 1).unwrap_err();
            assert!(problem.contains(part), "{text}: {problem}");
        }
        assert!(evaluate(&vec!["1~2"; 400].join("*"), 1_000_000, 1).unwrap().samples.len() <= WORK / 700);
    }

    #[test]
    fn answers_are_drawn() {
        let look = Look { bins: 4, width: 10, bar: '#' };
        let bars = histogram(&[0., 1., 1., 2., 3., 4.], &look);
        assert_eq!(bars, ["3 | ##########", "2 | #####", "1 | ########## ◀ average", "0 | #####"]);
        assert_eq!(histogram(&[5.], &look), ["5 | ##########"]);
        let text = answer("1~3", &evaluate("1~3", 1000, 3).unwrap(), &look);
        assert!(text.copy.starts_with("1~3\nAverage: 2\nBounds: 1 to 3\n") && text.markdown.contains("Histogram"));
        assert!(!answer("4", &Uncertain::exact(4.), &look).markdown.contains("Histogram"));
        assert_eq!((written(1234.56), written(1e12), written(0.012345678), written(-0.5)), ("1234.6".into(), "1.0000e12".into(), "0.01235".into(), "-0.5".into()));
    }
}
