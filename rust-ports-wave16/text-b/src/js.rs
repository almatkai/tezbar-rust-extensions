//! JavaScript regular expressions and small functions that people type in. The engine is embedded
//! and has no files, network or programs; it stops after two seconds.
use rquickjs::{Context, Runtime};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(2);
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

fn run(function: &str, input: &Value) -> rquickjs::Result<String> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY);
    runtime.set_max_stack_size(512 * 1024);
    let end = Instant::now() + LIMIT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > end)));
    Context::full(&runtime)?.with(|js| {
        js.globals().set("__input", input.to_string())?;
        js.eval(format!("{HEAD}{function}{TAIL}"))
    })
}

/// Calls a function written here with JSON input. Blocks for up to about two seconds.
fn call(function: &str, input: &Value) -> Result<Value, String> {
    let stopped = "It took too long or used too much memory and was stopped";
    let answer = run(function, input).map_err(|_| stopped)?;
    let mut answer: Value = serde_json::from_str(&answer).map_err(|_| stopped)?;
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

/// Folds items into one value with a function the person wrote, such as `(a, b) => a + b`.
/// A single item is the result itself.
pub fn reduce(code: &str, items: &Value) -> Result<String, String> {
    let fold = r#"({code, items}) => {
      if (items.length < 2) return plain(items[0]);
      const fold = (0, eval)(`(${code}\n)`);
      if (typeof fold !== "function") throw new Error("Write a function, such as (a, b) => a + b");
      const result = items.slice(1).reduce(fold, items[0]);
      if (result === undefined) throw new Error("The function gave back nothing");
      if (result !== null && typeof result === "object") return plain(JSON.stringify(result));
      return plain(result);
    }"#;
    let answer = call(fold, &json!({"code": code, "items": items}))?;
    Ok(answer.as_str().unwrap_or_default().to_owned())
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
        assert!(reduce("(a, b) => { for (;;); }", &json!([1, 2])).is_err());
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn items_are_folded() {
        assert_eq!(reduce("(a, b) => a + b // sum", &json!([1, 2, 3.5])).as_deref(), Ok("6.5"));
        assert_eq!(reduce("(a, b) => `${a}-${b}`", &json!(["я", "👋"])).as_deref(), Ok("я-👋"));
        assert_eq!(reduce("Math.max", &json!([4])).as_deref(), Ok("4"));
        assert_eq!(reduce("(a, b) => [a, b]", &json!([1, 2])).as_deref(), Ok("[1,2]"));
        for code in ["", "a +", "1", "(a, b) => missing", "() => {}", "(a) => { throw 'я' }", "require('fs')"] {
            assert!(reduce(code, &json!([1, 2])).is_err(), "{code}");
        }
        // Code in the box cannot reach the rest of the engine's work.
        assert!(reduce("(a, b) => input", &json!([1, 2])).is_err());
    }
}
