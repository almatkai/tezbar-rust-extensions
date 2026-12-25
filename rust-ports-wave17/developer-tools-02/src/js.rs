//! JavaScript regular expressions and Pug templates that people type in. The engine is embedded
//! and has no files, network or programs; it stops after about two seconds of work.
use rquickjs::{CatchResultExt, CaughtError, Context, Runtime};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(2);
/// On a busy computer time passes without any work. The engine asks about every 10,000 steps
/// whether to go on; before this many questions only the long limit counts.
const WORK: u32 = 500;
const LONG_LIMIT: Duration = Duration::from_secs(10);
const MEMORY: usize = 256 * 1024 * 1024;

/// Reads `__input`, removes it, calls the function that follows and reports in JSON.
const HEAD: &str = r#"(() => {
  const input = JSON.parse(globalThis.__input);
  delete globalThis.__input;
  const plain = (text) => String(text).toWellFormed();
  const compile = (pattern, flags) => {
    // Unicode mode sees an emoji as one character, but it refuses some patterns that are
    // fine without it.
    try { return new RegExp(pattern, flags + "u"); } catch { return new RegExp(pattern, flags); }
  };
  let answer;
  try { answer = { ok: (("#;
const TAIL: &str = r#")(input)) }; }
  catch (error) { answer = { error: plain(error?.message ?? error) }; }
  return JSON.stringify(answer);
})()"#;

const STOPPED: &str = "it took too long or used too much memory and was stopped";

fn run(function: &str, input: &Value) -> Result<String, String> {
    let start = || {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(512 * 1024);
        let (start, mut asked) = (Instant::now(), 0u32);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            asked = asked.saturating_add(1);
            start.elapsed() > if asked > WORK { LIMIT } else { LONG_LIMIT }
        })));
        Context::full(&runtime)
    };
    start().map_err(|_| STOPPED)?.with(|js| {
        js.globals().set("__input", input.to_string()).map_err(|_| STOPPED)?;
        js.eval::<String, _>(format!("{HEAD}{function}{TAIL}")).catch(&js).map_err(|error| match error {
            // A mistake in the spelling of generated code; everything else is caught inside.
            CaughtError::Exception(thrown) => thrown.message().filter(|text| !text.is_empty() && text != "interrupted"),
            _ => None,
        }.unwrap_or_else(|| STOPPED.to_owned()))
    })
}

/// Calls a function with JSON input. Blocks for about two seconds at most, or ten on a busy computer.
pub fn call(function: &str, input: &Value) -> Result<Value, String> {
    let answer = run(function, input)?;
    let mut answer: Value = serde_json::from_str(&answer).map_err(|_| STOPPED)?;
    match answer["error"].as_str() {
        Some(reason) => Err(reason.to_owned()),
        None => Ok(answer["ok"].take()),
    }
}

/// Why JavaScript refuses a pattern, or nothing.
pub fn pattern_error(pattern: &str) -> Option<String> {
    call("({pattern}) => { compile(pattern, \"\"); return true; }", &json!({"pattern": pattern})).err()
}

/// A match: the whole text first, then the groups. A group that took no part is `None`.
pub type Found = Vec<Option<String>>;

pub struct Pieces {
    /// The text before each match, with the match.
    pub matches: Vec<(String, Found)>,
    /// The text after the last match.
    pub rest: String,
}

/// Cuts a text at the matches of a pattern. `flags` are JavaScript's; without `g` only the first
/// match counts.
pub fn split(text: &str, pattern: &str, flags: &str) -> Result<Pieces, String> {
    let cut = r#"({text, pattern, flags}) => {
      const found = [];
      let from = 0;
      const regex = compile(pattern, flags);
      const all = flags.includes("g") ? text.matchAll(regex) : [regex.exec(text)].filter(Boolean);
      for (const match of all) {
        const groups = Array.from(match, (group) => group === undefined ? null : plain(group));
        found.push([plain(text.slice(from, match.index)), groups]);
        from = match.index + match[0].length;
      }
      return { found, rest: plain(text.slice(from)) };
    }"#;
    let answer = call(cut, &json!({"text": text, "pattern": pattern, "flags": flags}))?;
    let owned = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let matches = answer["found"].as_array().into_iter().flatten().map(|pair| {
        let groups = pair[1].as_array().into_iter().flatten().map(|group| group.as_str().map(str::to_owned)).collect();
        (owned(&pair[0]), groups)
    });
    Ok(Pieces { matches: matches.collect(), rest: owned(&answer["rest"]) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matched(text: &str, pattern: &str, flags: &str) -> Vec<String> {
        split(text, pattern, flags).unwrap().matches.into_iter().map(|(_, m)| m[0].clone().unwrap()).collect()
    }

    #[test]
    fn patterns_are_javascript() {
        assert_eq!(matched("a1 я22 👋3", r"\d+", "g"), ["1", "22", "3"]);
        assert_eq!(matched("a1 b2", r"\d", ""), ["1"]);
        assert_eq!(matched("Ab\nab", "^AB$", "gim"), ["Ab", "ab"]);
        assert_eq!(matched("x=1; y=2", r"(?<=y=)\d", "g"), ["2"]);
        // One emoji is one character, and a pattern that Unicode mode refuses still works.
        assert_eq!(matched("👋a", ".", "g"), ["👋", "a"]);
        assert_eq!(matched("a-b", r"\-", "g"), ["-"]);
        let pieces = split("один-два!", r"(\p{L}+)(\d)?-", "g").unwrap();
        assert_eq!(pieces.matches, [(String::new(), vec![Some("один-".into()), Some("один".into()), None])]);
        assert_eq!(pieces.rest, "два!");
        // An empty match moves on.
        assert_eq!(split("ab", "", "g").unwrap().matches.len(), 3);
    }

    #[test]
    fn mistakes_and_endless_work_are_contained() {
        assert!(pattern_error("(").is_some());
        assert_eq!(pattern_error(r"\s+"), None);
        assert!(split("a", "[", "g").is_err());
        let start = Instant::now();
        assert!(split(&"a".repeat(60), "(a+)+$b", "g").is_err());
        assert!(call("() => { for (;;); }", &json!(1)).unwrap_err().contains("too long"));
        assert!(call("() => { (", &json!(1)).is_err());
        assert!(start.elapsed() < LONG_LIMIT * 2 + Duration::from_secs(5));
    }
}
