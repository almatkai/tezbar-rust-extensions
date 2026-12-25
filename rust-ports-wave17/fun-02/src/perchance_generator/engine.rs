//! The language of Perchance's lists: indented lists, `name = value`, `[list]`, `{a|b}`,
//! `{import:name}`, odds such as `^2`, and the usual properties such as `.selectOne`.
//!
//! Generators are written by strangers, so size, depth and work are limited, and whatever needs
//! JavaScript ends with a message. The caller loads imports: `Stop::Needs` names the next one.
use std::{collections::BTreeMap, sync::Arc};

const MOST_LINES: usize = 50_000;
const DEEPEST: usize = 48;
/// The work for one text, counted in characters read and items looked at.
const MOST_WORK: usize = 4_000_000;
const LONGEST: usize = 20_000;
const MOST_ITEMS: usize = 500;

/// Characters for private use stand for `{a}`, `{A}` and `{s}` until the text around them is known.
const ARTICLE: char = '\u{E000}';
const BIG_ARTICLE: char = '\u{E001}';
const PLURAL: char = '\u{E002}';

#[derive(Debug, PartialEq)]
pub enum Stop {
    /// Another generator has to be loaded first.
    Needs(String),
    Cannot(String),
}

type Outcome<T> = Result<T, Stop>;

fn cannot<T>(reason: &str) -> Outcome<T> {
    Err(Stop::Cannot(reason.to_owned()))
}

fn script<T>(part: &str) -> Outcome<T> {
    let part: String = part.trim().chars().take(40).collect();
    Err(Stop::Cannot(format!("This generator needs JavaScript, which Tezbar does not run here (\"{part}\"). Open it in the browser instead.")))
}

// ---- Lists ----

#[derive(Debug, Default)]
struct Line {
    text: String,
    /// The value of a line `name = value`, whose name is `text`.
    value: Option<String>,
    /// Nothing if they are to be worked out.
    odds: Option<f64>,
    parent: usize,
    children: Vec<usize>,
}

#[derive(Debug)]
pub struct Book {
    name: String,
    /// The first one stands for the whole generator.
    lines: Vec<Line>,
}

/// A comment starts a line or follows a space, so that an address is none.
fn without_comment(line: &str) -> &str {
    let comment = line.match_indices("//").find(|(at, _)| line.get(..*at).is_some_and(|before| before.is_empty() || before.ends_with([' ', '\t'])));
    comment.and_then(|(at, _)| line.get(..at)).unwrap_or(line)
}

fn is_name(text: &str) -> bool {
    let mut letters = text.chars();
    letters.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_' || first == '$') && letters.all(|letter| letter.is_ascii_alphanumeric() || letter == '_' || letter == '$')
}

/// Splits `text ^2` into the text and its odds.
fn odds(text: &str) -> (&str, Option<f64>) {
    let Some((before, after)) = text.rsplit_once('^').filter(|(before, _)| !before.ends_with('\\')) else { return (text, Some(1.0)) };
    match after.trim().parse::<f64>() {
        Ok(odds) if odds.is_finite() && odds >= 0.0 => (before.trim_end(), Some(odds)),
        _ if after.starts_with('[') && after.ends_with(']') => (before.trim_end(), None),
        _ => (text, Some(1.0)),
    }
}

pub fn read(name: &str, source: &str) -> Result<Book, String> {
    let mut lines = vec![Line::default()];
    // The lines that are still open with the width of their indent; the generator itself has none.
    let mut open: Vec<(usize, usize)> = vec![(0, 0)];
    for line in source.lines() {
        let line = without_comment(line).trim_end();
        let body = line.trim_start_matches([' ', '\t']);
        if body.is_empty() {
            continue;
        }
        if lines.len() > MOST_LINES {
            return Err("This generator is too large.".into());
        }
        let width = 1 + line.chars().take_while(|letter| matches!(letter, ' ' | '\t')).map(|letter| if letter == '\t' { 2 } else { 1 }).sum::<usize>();
        open.retain(|(other, _)| *other < width);
        let (parent, id) = (open.last().map_or(0, |(_, id)| *id), lines.len());
        open.push((width, id));
        let body: String = body.chars().filter(|letter| !letter.is_control() && !(ARTICLE..=PLURAL).contains(letter)).collect();
        let property = body.split_once(" = ").filter(|(name, _)| is_name(name.trim()));
        let line = match property {
            Some((name, value)) => Line { text: name.trim().to_owned(), value: Some(value.trim().to_owned()), odds: Some(1.0), parent, children: vec![] },
            None => {
                let (text, odds) = odds(&body);
                Line { text: text.to_owned(), value: None, odds, parent, children: vec![] }
            }
        };
        lines.push(line);
        if let Some(parent) = lines.get_mut(parent) {
            parent.children.push(id);
        }
    }
    Ok(Book { name: name.to_owned(), lines })
}

/// A line of a generator.
#[derive(Clone, Debug)]
struct Place {
    book: Arc<Book>,
    id: usize,
}

impl Place {
    fn at(&self, id: usize) -> Self {
        Self { book: self.book.clone(), id }
    }

    /// The first line always exists.
    fn line(&self) -> &Line {
        static NOTHING: Line = Line { text: String::new(), value: None, odds: None, parent: 0, children: Vec::new() };
        self.book.lines.get(self.id).unwrap_or(&NOTHING)
    }

    fn up(&self) -> Self {
        self.at(self.line().parent)
    }

    fn child(&self, name: &str) -> Option<Self> {
        let named = |id: &&usize| self.book.lines.get(**id).is_some_and(|line| line.text == name);
        self.line().children.iter().find(named).map(|id| self.at(*id))
    }
}

// ---- Values ----

#[derive(Clone, Debug)]
enum Val {
    Text(String),
    Number(f64),
    Line(Place),
    Many(Vec<Val>),
}

/// What is left of an expression.
struct Code<'a> {
    rest: &'a str,
    this: &'a Place,
}

impl<'a> Code<'a> {
    fn peek(&mut self) -> Option<char> {
        self.rest = self.rest.trim_start();
        self.rest.chars().next()
    }

    fn eat(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        if found {
            self.rest = self.rest.get(wanted.len_utf8()..).unwrap_or_default();
        }
        found
    }

    fn take(&mut self, belongs: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest.trim_start();
        let end = rest.find(|letter| !belongs(letter)).unwrap_or(rest.len());
        let (taken, left) = rest.split_at(end);
        self.rest = left;
        taken
    }

    fn name(&mut self) -> Option<&'a str> {
        let before = self.rest;
        let name = self.take(|letter| letter.is_ascii_alphanumeric() || letter == '_' || letter == '$');
        if is_name(name) {
            return Some(name);
        }
        self.rest = before;
        None
    }
}

/// The end of a bracket whose opening has just been read. In code, quotes hide brackets.
fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let (mut depth, mut quote, mut skip) = (0usize, None, false);
    for (at, letter) in text.char_indices() {
        if std::mem::take(&mut skip) {
            continue;
        }
        match (letter, quote) {
            ('\\', _) => skip = true,
            (_, Some(mark)) => {
                if letter == mark {
                    quote = None;
                }
            }
            ('"' | '\'' | '`', None) if open == '[' => quote = Some(letter),
            _ if letter == open => depth += 1,
            _ if letter == close && depth == 0 => return Some(at),
            _ if letter == close => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The parts between bars that are not inside of other brackets.
fn parts(text: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start, mut skip) = (vec![], 0usize, 0, false);
    for (at, letter) in text.char_indices() {
        if std::mem::take(&mut skip) {
            continue;
        }
        match letter {
            '\\' => skip = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                out.push(text.get(start..at).unwrap_or_default());
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(text.get(start..).unwrap_or_default());
    out
}

// ---- Words ----

fn title_case(text: &str) -> String {
    let mut fresh = true;
    text.chars()
        .flat_map(|letter| {
            let big = std::mem::replace(&mut fresh, letter.is_whitespace() || letter == '-') && letter.is_alphabetic();
            if big { letter.to_uppercase().collect::<Vec<_>>() } else { vec![letter] }
        })
        .collect()
}

fn sentence_case(text: &str) -> String {
    match text.char_indices().find(|(_, letter)| letter.is_alphabetic()) {
        Some((at, letter)) => {
            let (before, rest) = text.split_at(at);
            format!("{before}{}{}", letter.to_uppercase(), rest.get(letter.len_utf8()..).unwrap_or_default())
        }
        None => text.to_owned(),
    }
}

/// The plural of an English word by the common rules.
fn plural(text: &str) -> String {
    const ODD: [(&str, &str); 10] = [("woman", "women"), ("man", "men"), ("child", "children"), ("person", "people"), ("foot", "feet"), ("tooth", "teeth"), ("goose", "geese"), ("mouse", "mice"), ("sheep", "sheep"), ("fish", "fish")];
    let start = text.rfind(char::is_whitespace).map_or(0, |at| at + text.get(at..).and_then(|rest| rest.chars().next()).map_or(1, char::len_utf8));
    let (before, word) = text.split_at(start);
    if let Some((_, many)) = ODD.iter().find(|(one, _)| *one == word) {
        return format!("{before}{many}");
    }
    let stem = word.strip_suffix('y').filter(|stem| stem.ends_with(|letter: char| letter.is_ascii_alphabetic() && !"aeiou".contains(letter.to_ascii_lowercase())));
    if let Some(stem) = stem {
        return format!("{before}{stem}ies");
    }
    let hissing = ["s", "x", "z", "ch", "sh"].iter().any(|end| word.ends_with(end));
    format!("{text}{}", if hissing { "es" } else { "s" })
}

/// Fills in "a" or "an" by the next word and the plural "s" by the last number.
fn settle(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (at, letter) in text.char_indices() {
        match letter {
            ARTICLE | BIG_ARTICLE => {
                let next = text.get(at + letter.len_utf8()..).and_then(|rest| rest.chars().find(|next| next.is_alphanumeric()));
                out.push(if letter == ARTICLE { 'a' } else { 'A' });
                if next.is_some_and(|next| "aeiou".contains(next.to_ascii_lowercase())) {
                    out.push('n');
                }
            }
            PLURAL => {
                let tail = out.trim_end_matches(|letter: char| !letter.is_ascii_digit());
                let digits = tail.len() - tail.trim_end_matches(|letter: char| letter.is_ascii_digit()).len();
                let number = tail.get(tail.len() - digits..).unwrap_or_default();
                if number != "1" || tail.len() == digits + 1 && tail.starts_with('-') {
                    out.push('s');
                }
            }
            _ => out.push(letter),
        }
    }
    out
}

/// Outputs are pieces of web pages: line ends stay, everything else between angle brackets goes.
fn plain(html: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(html.len()), html);
    while let Some(at) = rest.find('<') {
        let (before, tag) = rest.split_at(at);
        out.push_str(before);
        let named = tag.get(1..).unwrap_or_default();
        let name: String = named.trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).take(12).collect::<String>().to_ascii_lowercase();
        let Some(end) = tag.find('>').filter(|_| !name.is_empty() || named.starts_with("!--")) else {
            // Just the sign.
            out.push('<');
            rest = named;
            continue;
        };
        rest = tag.get(end + 1..).unwrap_or_default();
        if matches!(name.as_str(), "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr") && !out.ends_with('\n') && !out.is_empty() {
            out.push('\n');
        }
        if matches!(name.as_str(), "script" | "style") && !named.starts_with('/') {
            let ending = format!("</{name}");
            rest = rest.to_ascii_lowercase().find(&ending).and_then(|at| rest.get(at..)).unwrap_or_default();
        }
    }
    out.push_str(rest);
    [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")].iter().fold(out, |text, (code, sign)| text.replace(code, sign))
}

// ---- Putting a text together ----

struct Run<'a> {
    books: &'a BTreeMap<String, Arc<Book>>,
    /// Values given names in the text, for each generator.
    names: BTreeMap<(String, String), Val>,
    seed: u64,
    work: usize,
}

pub fn generate(books: &BTreeMap<String, Arc<Book>>, name: &str, seed: u64) -> Outcome<String> {
    let mut run = Run { books, names: BTreeMap::new(), seed, work: 0 };
    let start = run.import(name)?;
    let raw = run.line(&start, 0)?;
    let text = plain(&settle(&raw)).trim().to_owned();
    if text.is_empty() { cannot("This generator returned no text.") } else { Ok(text) }
}

impl Run<'_> {
    fn spend(&mut self, work: usize, depth: usize) -> Outcome<()> {
        self.work = self.work.saturating_add(work + 1);
        if depth > DEEPEST || self.work > MOST_WORK {
            return cannot("This generator is nested too deeply or takes too long.");
        }
        Ok(())
    }

    /// A number from 0 up to but not including 1 (SplitMix64).
    fn chance(&mut self) -> f64 {
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.seed;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed ^ (mixed >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// One of the whole numbers from `low` to `high`.
    fn between(&mut self, low: i64, high: i64) -> i64 {
        let (low, high) = (low.min(high), low.max(high));
        low + (self.chance() * (high - low + 1) as f64) as i64
    }

    fn import(&self, name: &str) -> Outcome<Place> {
        let book = self.books.get(name).ok_or_else(|| Stop::Needs(name.to_owned()))?;
        Ok(Place { book: book.clone(), id: 0 })
    }

    /// The place of one of the odds; the first one if all are zero.
    fn pick(&mut self, odds: impl Iterator<Item = f64> + Clone) -> usize {
        let mut left = self.chance() * odds.clone().sum::<f64>();
        for (at, odds) in odds.enumerate() {
            if left < odds {
                return at;
            }
            left -= odds;
        }
        0
    }

    // -- Lines --

    fn line(&mut self, place: &Place, depth: usize) -> Outcome<String> {
        self.spend(1, depth)?;
        let line = place.line();
        if let Some(value) = &line.value {
            return self.text(value, &place.up(), depth + 1);
        }
        if let Some(output) = place.child("$output") {
            return self.line(&output, depth + 1);
        }
        if place.id == 0 {
            let Some(output) = place.child("output") else { return cannot("This generator has no list with the name \"output\".") };
            return self.line(&output, depth + 1);
        }
        if line.children.is_empty() {
            // A list without items is empty; an item is its own text.
            return if line.parent == 0 { Ok(String::new()) } else { self.text(&line.text, &place.up(), depth + 1) };
        }
        let items = self.items(&Val::Line(place.clone()))?;
        let at = self.pick(items.iter().map(|(_, odds)| *odds));
        match items.get(at) {
            Some((item, _)) => self.shown(item, depth + 1),
            None => Ok(String::new()),
        }
    }

    /// The items to choose from, with their odds.
    fn items(&mut self, value: &Val) -> Outcome<Vec<(Val, f64)>> {
        let place = match value {
            Val::Many(values) => return Ok(values.iter().map(|value| (value.clone(), 1.0)).collect()),
            Val::Line(place) if place.id == 0 => place.child("output").unwrap_or_else(|| place.clone()),
            Val::Line(place) => place.clone(),
            _ => return Ok(vec![(value.clone(), 1.0)]),
        };
        let line = place.line();
        if line.value.is_some() || line.children.is_empty() {
            return Ok(vec![(Val::Line(place), 1.0)]);
        }
        self.spend(line.children.len(), 0)?;
        let mut out = vec![];
        for item in line.children.iter().map(|id| place.at(*id)) {
            // Lines `name = value` belong to the list but are no items.
            if item.line().value.is_none() {
                let Some(odds) = item.line().odds else { return script("^[...]") };
                out.push((Val::Line(item), odds));
            }
        }
        Ok(out)
    }

    fn shown(&mut self, value: &Val, depth: usize) -> Outcome<String> {
        self.spend(0, depth)?;
        match value {
            Val::Text(text) => Ok(text.clone()),
            Val::Number(number) => Ok(number.to_string()),
            Val::Line(place) => self.line(place, depth + 1),
            Val::Many(values) => self.joined(values, "", depth + 1),
        }
    }

    fn joined(&mut self, values: &[Val], between: &str, depth: usize) -> Outcome<String> {
        let mut out = String::new();
        for (at, value) in values.iter().enumerate() {
            if at > 0 {
                out.push_str(between);
            }
            out.push_str(&self.shown(value, depth + 1)?);
            Self::fits(&out)?;
        }
        Ok(out)
    }

    fn fits(text: &str) -> Outcome<()> {
        if text.len() > LONGEST { cannot("The text of this generator is too long.") } else { Ok(()) }
    }

    // -- Texts --

    fn text(&mut self, text: &str, this: &Place, depth: usize) -> Outcome<String> {
        self.spend(text.len(), depth)?;
        let (mut out, mut rest) = (String::new(), text);
        while let Some(at) = rest.find(['\\', '[', '{']) {
            let (before, tail) = rest.split_at(at);
            out.push_str(before);
            let mut letters = tail.chars();
            let sign = letters.next().unwrap_or_default();
            let tail = letters.as_str();
            if sign == '\\' {
                out.push(match letters.next() {
                    Some('n') => '\n',
                    Some('s') => ' ',
                    Some('t') => '\t',
                    Some(other) => other,
                    None => '\\',
                });
                rest = letters.as_str();
                continue;
            }
            let Some(end) = closing(tail, sign, if sign == '[' { ']' } else { '}' }) else { return cannot("This generator has a bracket without its end.") };
            let (inner, tail) = tail.split_at(end);
            let piece = if sign == '[' {
                let value = self.expression(inner, this, depth + 1)?;
                self.shown(&value, depth + 1)?
            } else {
                self.choice(inner, this, depth + 1)?
            };
            out.push_str(&piece);
            Self::fits(&out)?;
            rest = tail.get(1..).unwrap_or_default();
        }
        out.push_str(rest);
        Self::fits(&out)?;
        Ok(out)
    }

    /// What stands between braces.
    fn choice(&mut self, inner: &str, this: &Place, depth: usize) -> Outcome<String> {
        let parts = parts(inner);
        if let [only] = parts[..] {
            if let Some(name) = only.strip_prefix("import:") {
                let place = self.import(name.trim())?;
                return self.line(&place, depth + 1);
            }
            return match only {
                "a" => Ok(ARTICLE.into()),
                "A" => Ok(BIG_ARTICLE.into()),
                "s" => Ok(PLURAL.into()),
                _ => match self.range(only) {
                    Some(text) => Ok(text),
                    None => self.text(only, this, depth + 1),
                },
            };
        }
        let mut choices = vec![];
        for part in parts {
            let (text, odds) = odds(part);
            let Some(odds) = odds else { return script("^[...]") };
            choices.push((text, odds));
        }
        let at = self.pick(choices.iter().map(|(_, odds)| *odds));
        self.text(choices.get(at).map_or("", |(text, _)| text), this, depth + 1)
    }

    /// `1-6` or `a-f`.
    fn range(&mut self, text: &str) -> Option<String> {
        let at = text.get(1..)?.find('-')? + 1;
        let (low, high) = (text.get(..at)?.trim(), text.get(at + 1..)?.trim());
        if let (Ok(low), Ok(high)) = (low.parse::<i32>(), high.parse::<i32>()) {
            return Some(self.between(low.into(), high.into()).to_string());
        }
        let letter = |text: &str| text.chars().next().filter(|letter| text.len() == 1 && letter.is_ascii_alphabetic());
        let (low, high) = (letter(low)?, letter(high)?);
        let found = self.between(i64::from(u32::from(low)), i64::from(u32::from(high)));
        u32::try_from(found).ok().and_then(char::from_u32).filter(char::is_ascii_alphabetic).map(String::from)
    }

    // -- Expressions --

    fn expression(&mut self, text: &str, this: &Place, depth: usize) -> Outcome<Val> {
        self.spend(text.len(), depth)?;
        let mut code = Code { rest: text, this };
        if code.peek().is_none() {
            return Ok(Val::Text(String::new()));
        }
        let value = self.sequence(&mut code, depth + 1)?;
        if code.peek().is_some() { script(text) } else { Ok(value) }
    }

    /// Expressions with commas between them; the last one counts.
    fn sequence(&mut self, code: &mut Code, depth: usize) -> Outcome<Val> {
        loop {
            let value = self.assignment(code, depth + 1)?;
            if !code.eat(',') {
                return Ok(value);
            }
        }
    }

    fn assignment(&mut self, code: &mut Code, depth: usize) -> Outcome<Val> {
        self.spend(0, depth)?;
        let before = code.rest;
        if let Some(name) = code.name() {
            if code.eat('=') {
                if matches!(code.rest.chars().next(), Some('=' | '>')) {
                    return script(before);
                }
                let value = self.assignment(code, depth + 1)?;
                if self.names.len() >= MOST_ITEMS {
                    return cannot("This generator names too many values.");
                }
                self.names.insert((code.this.book.name.clone(), name.to_owned()), value.clone());
                return Ok(value);
            }
        }
        code.rest = before;
        let mut left = self.operand(code, depth + 1)?;
        while code.eat('+') {
            let right = self.operand(code, depth + 1)?;
            left = match (&left, &right) {
                (Val::Number(left), Val::Number(right)) => Val::Number(left + right),
                _ => {
                    let text = self.shown(&left, depth + 1)? + &self.shown(&right, depth + 1)?;
                    Self::fits(&text)?;
                    Val::Text(text)
                }
            };
        }
        Ok(left)
    }

    fn operand(&mut self, code: &mut Code, depth: usize) -> Outcome<Val> {
        self.spend(0, depth)?;
        let before = code.rest;
        let mut value = match code.peek() {
            Some(quote @ ('"' | '\'')) => Val::Text(Self::quoted(code, quote)?),
            Some(digit) if digit.is_ascii_digit() => match code.take(|letter| letter.is_ascii_digit() || letter == '.').parse() {
                Ok(number) => Val::Number(number),
                Err(_) => return script(before),
            },
            Some('(') => {
                code.eat('(');
                let value = self.sequence(code, depth + 1)?;
                if !code.eat(')') {
                    return script(before);
                }
                value
            }
            _ => match code.name() {
                Some("this") => Val::Line(code.this.clone()),
                Some(name) => self.named(name, code.this)?,
                None => return script(before),
            },
        };
        loop {
            if code.eat('.') {
                let Some(name) = code.name() else { return script(before) };
                let arguments = if code.eat('(') { self.arguments(code, depth + 1)? } else { vec![] };
                value = self.member(&value, name, &arguments, depth + 1)?;
            } else if code.eat('[') {
                let key = self.sequence(code, depth + 1)?;
                if !code.eat(']') {
                    return script(before);
                }
                let key = self.shown(&key, depth + 1)?;
                value = self.member(&value, &key, &[], depth + 1)?;
            } else {
                return Ok(value);
            }
        }
    }

    fn quoted(code: &mut Code, quote: char) -> Outcome<String> {
        let (mut out, mut letters) = (String::new(), code.rest.chars());
        letters.next();
        while let Some(letter) = letters.next() {
            if letter == quote {
                code.rest = letters.as_str();
                return Ok(out);
            }
            out.push(match letter {
                '\\' => match letters.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some(other) => other,
                    None => break,
                },
                other => other,
            });
        }
        script(code.rest)
    }

    fn arguments(&mut self, code: &mut Code, depth: usize) -> Outcome<Vec<Val>> {
        let mut out = vec![];
        if code.eat(')') {
            return Ok(out);
        }
        while out.len() < 8 {
            out.push(self.assignment(code, depth + 1)?);
            if code.eat(')') {
                return Ok(out);
            }
            if !code.eat(',') {
                break;
            }
        }
        script(code.rest)
    }

    /// A value named in the text, or a list of the generator.
    fn named(&self, name: &str, this: &Place) -> Outcome<Val> {
        if let Some(value) = self.names.get(&(this.book.name.clone(), name.to_owned())) {
            return Ok(value.clone());
        }
        if let Some(list) = this.at(0).child(name) {
            return Ok(Val::Line(list));
        }
        // Names that every browser knows; a generator that uses them is a program.
        if ["Array", "Date", "JSON", "Math", "Number", "Object", "String", "document", "localStorage", "parseFloat", "parseInt", "window"].contains(&name) {
            return script(name);
        }
        Err(Stop::Cannot(format!("This generator uses \"{name}\", which is not one of its lists.")))
    }

    /// Follows `name = [list]` and `name = {import:other}` to what they stand for.
    fn followed(&mut self, value: &Val, depth: usize) -> Outcome<Val> {
        let Val::Line(place) = value else { return Ok(value.clone()) };
        let Some(text) = &place.line().value else { return Ok(value.clone()) };
        if let Some(name) = text.strip_prefix("{import:").and_then(|rest| rest.strip_suffix('}')) {
            return self.import(name.trim()).map(Val::Line);
        }
        match text.strip_prefix('[') {
            Some(rest) if closing(rest, '[', ']') == Some(rest.len().saturating_sub(1)) => {
                let inner = rest.get(..rest.len().saturating_sub(1)).unwrap_or_default().to_owned();
                let next = self.expression(&inner, &place.up(), depth + 1)?;
                self.followed(&next, depth + 1)
            }
            _ => Ok(value.clone()),
        }
    }

    fn amount(&mut self, arguments: &[Val]) -> Outcome<usize> {
        let mut numbers = vec![];
        for argument in arguments.iter().take(2) {
            match argument {
                Val::Number(number) => numbers.push(*number as i64),
                other => match self.shown(other, 1)?.trim().parse::<i64>() {
                    Ok(number) => numbers.push(number),
                    Err(_) => return script("selectMany"),
                },
            }
        }
        let low = numbers.first().copied().unwrap_or(1).clamp(0, MOST_ITEMS as i64);
        let high = numbers.get(1).copied().unwrap_or(low).clamp(0, MOST_ITEMS as i64);
        Ok(usize::try_from(self.between(low, high)).unwrap_or(0))
    }

    /// Several items; without `again` each one at most once.
    fn several(&mut self, value: &Val, arguments: &[Val], again: bool) -> Outcome<Val> {
        let (amount, mut items, mut out) = (self.amount(arguments)?, self.items(value)?, vec![]);
        while out.len() < amount && !items.is_empty() {
            self.spend(items.len(), 0)?;
            let at = self.pick(items.iter().map(|(_, odds)| *odds));
            out.push(if again { items.get(at).map(|(item, _)| item.clone()) } else { Some(items.swap_remove(at).0) });
        }
        Ok(Val::Many(out.into_iter().flatten().collect()))
    }

    fn member(&mut self, value: &Val, name: &str, arguments: &[Val], depth: usize) -> Outcome<Val> {
        self.spend(0, depth)?;
        let value = self.followed(value, depth + 1)?;
        if let Val::Line(place) = &value {
            if let Some(child) = place.child(name) {
                return Ok(Val::Line(child));
            }
        }
        let change: fn(&str) -> String = match name {
            "selectOne" => {
                let items = self.items(&value)?;
                let at = self.pick(items.iter().map(|(_, odds)| *odds));
                return Ok(items.into_iter().nth(at).map_or(Val::Text(String::new()), |(item, _)| item));
            }
            "selectAll" => return Ok(Val::Many(self.items(&value)?.into_iter().map(|(item, _)| item).collect())),
            "selectMany" => return self.several(&value, arguments, true),
            "selectUnique" => return self.several(&value, arguments, false),
            "getLength" | "length" => return Ok(Val::Number(self.items(&value)?.len() as f64)),
            "joinItems" => {
                let between = match arguments.first() {
                    Some(between) => self.shown(between, depth + 1)?,
                    None => String::new(),
                };
                let items: Vec<Val> = self.items(&value)?.into_iter().map(|(item, _)| item).collect();
                return self.joined(&items, &between, depth + 1).map(Val::Text);
            }
            "evaluateItem" | "toString" => str::to_owned,
            "trim" => |text| text.trim().to_owned(),
            "titleCase" => title_case,
            "sentenceCase" => sentence_case,
            "upperCase" | "toUpperCase" => str::to_uppercase,
            "lowerCase" | "toLowerCase" => str::to_lowercase,
            "pluralForm" => plural,
            "possessiveForm" => |text| format!("{text}{}", if text.ends_with('s') { "'" } else { "'s" }),
            _ => return script(&format!(".{name}")),
        };
        self.shown(&value, depth + 1).map(|text| Val::Text(change(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn books(sources: &[(&str, &str)]) -> BTreeMap<String, Arc<Book>> {
        sources.iter().map(|(name, source)| ((*name).to_owned(), Arc::new(read(name, source).unwrap()))).collect()
    }

    fn say(source: &str) -> Outcome<String> {
        generate(&books(&[("main", source)]), "main", 7)
    }

    /// All texts of many attempts.
    fn all(source: &str) -> std::collections::BTreeSet<String> {
        let books = books(&[("main", source)]);
        (0..300).map(|seed| generate(&books, "main", seed).unwrap()).collect()
    }

    fn set(words: &[&str]) -> std::collections::BTreeSet<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn lists_choose_among_their_items() {
        assert_eq!(all("// a note\noutput\n  The [animal].\n\nanimal\n\tcat // small\n\tdog\n"), set(&["The cat.", "The dog."]));
        assert_eq!(all("output\n  [x]\nx\n  big\n    whale\n    elephant\n  mouse"), set(&["whale", "elephant", "mouse"]));
        assert_eq!(all("output\n  [x.big]\nx\n  big\n    whale\n  mouse"), set(&["whale"]));
        assert_eq!(all("output\n  see https://a.example/x"), set(&["see https://a.example/x"]));
        assert_eq!(all("output\n  {a|b|c d}"), set(&["a", "b", "c d"]));
    }

    #[test]
    fn odds_decide() {
        assert_eq!(all("output\n  never ^0\n  always^2"), set(&["always"]));
        assert_eq!(all("output\n  {no^0|yes ^ 3}"), set(&["yes"]));
        let books = books(&[("main", "output\n  a\n  b^9")]);
        let often = (0..2000).filter(|seed| generate(&books, "main", *seed).unwrap() == "b").count();
        assert!((1700..1900).contains(&often), "{often}");
        assert!(matches!(say("output\n  a ^[x > 2]"), Err(Stop::Cannot(_))));
    }

    /// The parts of a real generator for names.
    #[test]
    fn names_lists_and_this_work_together() {
        let source = "output\n  [name]\nr = [make.selectOne]\nname = [r.titleCase]\nv // vowel\n  a\nmake\n  any = {[this.short]|[this.long]}\n  short\n    [v]b\n  long\n    [v]bb[v]";
        assert_eq!(all(source), set(&["Ab", "Abba"]));
        assert_eq!(all(&source.replace("make.selectOne", "make.any")), set(&["Ab", "Abba"]));
    }

    #[test]
    fn values_can_be_named_and_used_again() {
        assert_eq!(all("output\n  [x = pet.selectOne, \"\"][x] and [x]\npet\n  cat\n  dog"), set(&["cat and cat", "dog and dog"]));
        assert_eq!(say("output\n  [a = 2 + 3] [a + \" x\"] ['it\\'s']"), Ok("5 5 x it's".into()));
        assert_eq!(all("$output = [this.x.joinItems(\", \")]\nx\n  1\n  2\n  3"), set(&["1, 2, 3"]));
        assert_eq!(all("output\n  [x.selectUnique(3).joinItems(\"\")]\nx\n  a\n  b\n  c").len(), 6);
        assert_eq!(say("output\n  [x.selectMany(4).joinItems(\"-\")] [x.getLength]\nx\n  a"), Ok("a-a-a-a 1".into()));
    }

    #[test]
    fn small_words_fit_the_text() {
        assert_eq!(say("output\n  {a} [\"owl\"], {A} cat, 1 dog{s}, 11 dog{s}"), Ok("an owl, A cat, 1 dog, 11 dogs".into()));
        assert_eq!(say("output\n  [x.pluralForm] [x.upperCase] [x.possessiveForm]\nx = big fox"), Ok("big foxes BIG FOX big fox's".into()));
        for (one, many) in [("city", "cities"), ("day", "days"), ("old man", "old men"), ("", "s")] {
            assert_eq!(plural(one), many);
        }
        assert_eq!((title_case("the old-man"), sentence_case("\"hi\" there")), ("The Old-Man".into(), "\"Hi\" there".into()));
        assert_eq!(all("output\n  {1-3}{x-y}"), set(&["1x", "1y", "2x", "2y", "3x", "3y"]));
    }

    #[test]
    fn imports_are_asked_for_one_after_the_other() {
        let main = ("main", "output\n  [animal] [animal.big] {import:end}\nanimal = {import:animal}");
        let animal = ("animal", "output\n  [big]\nbig\n  whale");
        assert_eq!(generate(&books(&[main]), "main", 1), Err(Stop::Needs("animal".into())));
        assert_eq!(generate(&books(&[main, animal]), "main", 1), Err(Stop::Needs("end".into())));
        assert_eq!(generate(&books(&[main, animal, ("end", "output\n  .")]), "main", 1), Ok("whale whale .".into()));
    }

    #[test]
    fn markup_is_removed() {
        assert_eq!(say("output\n  <b>One</b><br>two <img src=x onerror=y> 3 < 4<script>bad()</script> \\[x\\]\\nend &amp;lt;"), Ok("One\ntwo  3 < 4 [x]\nend &lt;".into()));
        assert_eq!(plain("a<style>x"), "a");
        assert_eq!(plain("<"), "<");
    }

    #[test]
    fn scripts_are_named_and_not_run() {
        for source in ["output\n  [x > 2 ? \"a\" : \"b\"]\nx = 3", "output\n  [Math.random()]", "output\n  [alert(1)]\nalert\n  x", "output\n  [x.consumableList]\nx\n  a", "output\n  [x == 2]\nx\n  2", "output\n  [() => 1]", "output\n  [\"open]"] {
            assert!(matches!(say(source), Err(Stop::Cannot(_))), "{source}");
        }
        assert!(matches!(say("output\n  [x.pastTense]\nx\n  go"), Err(Stop::Cannot(text)) if text.contains(".pastTense")));
        assert!(matches!(say("title\n  x"), Err(Stop::Cannot(text)) if text.contains("output")));
        assert!(matches!(say("output\n  [y]"), Err(Stop::Cannot(text)) if text.contains("\"y\"")));
        assert!(matches!(say(""), Err(Stop::Cannot(_))));
    }

    #[test]
    fn hostile_lists_end_quickly() {
        let deep = |open: &str, close: &str| format!("output\n  {}x{}", open.repeat(20_000), close.repeat(20_000));
        let growing = format!("output\n  [a0]\n{}a30\n  x", (0..30).map(|at| format!("a{at}\n  [a{0}][a{0}]\n", at + 1)).collect::<String>());
        let steps = format!("output\n{}", (0..5000).map(|at| format!("{}x{at}\n", " ".repeat(at + 1))).collect::<String>());
        for source in [
            "output\n  [output]".to_owned(),
            "output\n  x[output][output]".into(),
            "a = [b]\nb = [a]\noutput\n  [a.x]".into(),
            "output\n  [x = x]".into(),
            deep("[", "]"),
            deep("{", "}"),
            deep("(", ")").replace("output\n  ", "output\n  [") + "]",
            deep("[a+", "]"),
            growing,
            format!("output\n  [x.selectMany(999999999).selectAll]\nx\n  {}", "y".repeat(5000)),
            format!("output\n  [{}]", "x=".repeat(5000)),
            "output\n  \\".into(),
            "output\n  }]|{".into(),
            "output\n  {^|^}".into(),
            "output\n  {--}{9999999999-1}".into(),
            "\u{E000}\u{E002} = \u{E001}\noutput\n  \u{E000}".into(),
        ] {
            // Any answer is right as long as there is one.
            let _ = say(&source);
        }
        assert!(matches!(say(&steps), Err(Stop::Cannot(_)) | Ok(_)));
        assert!(read("x", &"a\n".repeat(MOST_LINES + 5)).is_err());
    }
}
