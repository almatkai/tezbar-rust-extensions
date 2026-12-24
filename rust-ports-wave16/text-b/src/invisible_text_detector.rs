//! Invisible Text Detector: counts, shows and removes characters that nobody sees, and turns
//! typographic ones into those of a keyboard.
use crate::{
    hidden,
    shared::{self, fixed, setting, shortcut, switched_on},
};
use serde_json::{json, Value};
use std::fmt::Write;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// The form works on each key press, so it takes less than the commands without a window.
const FORM_LIMIT: usize = 200_000;
const PREVIEW: usize = 3000;
const NO_TEXT: &str = "There is no text. Select or copy some text and try again.";
const EXAMPLE: &str = "This sentence looks clean\u{200b}, but it is not.\nA soft hy\u{ad}phen, a no-break\u{a0}space, a word\u{2060} joiner and “curly” quotes — all pasted from the web…";

fn special_space(c: char) -> bool {
    matches!(c, '\u{2000}'..='\u{200a}' | '\u{a0}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{180e}')
}

fn not_on_keyboard(c: char) -> bool {
    matches!(c, '‘' | '’' | '“' | '”' | '–' | '—' | '…')
}

// ---------------------------------------------------------------- Analysis

#[derive(Default)]
struct Group {
    count: usize,
    codes: Vec<char>,
}

impl Group {
    fn add(&mut self, c: char) {
        self.count += 1;
        if !self.codes.contains(&c) {
            self.codes.push(c);
        }
    }

    fn list(&self) -> String {
        let mut names: Vec<String> = self.codes.iter().take(40).map(|c| format!("U+{:04X}", u32::from(*c))).collect();
        if self.codes.len() > names.len() {
            names.push(format!("and {} more", self.codes.len() - names.len()));
        }
        if names.is_empty() { "none".into() } else { names.join(", ") }
    }
}

#[derive(Default)]
struct Analysis {
    characters: usize,
    words: usize,
    invisible: Group,
    typographic: Group,
    spaces: Group,
}

fn analyze(text: &str) -> Analysis {
    let chars: Vec<char> = text.chars().collect();
    let mut result = Analysis { characters: chars.len(), ..Default::default() };
    let mut inside = false;
    for (c, hidden) in chars.iter().zip(hidden::marks(&chars)) {
        if hidden {
            result.invisible.add(*c);
            continue;
        }
        if special_space(*c) {
            result.spaces.add(*c);
        } else if not_on_keyboard(*c) {
            result.typographic.add(*c);
        }
        let blank = c.is_whitespace() || special_space(*c);
        result.words += usize::from(!blank && !inside);
        inside = !blank;
    }
    result
}

impl Analysis {
    fn summary(&self) -> String {
        format!("Invisible: {} • Typographic: {} • Special spaces: {}", self.invisible.count, self.typographic.count, self.spaces.count)
    }

    fn report(&self) -> String {
        format!(
            "{}\n\nInvisible: {}\nTypographic: {}\nSpecial spaces: {}",
            self.summary(),
            self.invisible.list(),
            self.typographic.list(),
            self.spaces.list()
        )
    }
}

// ---------------------------------------------------------------- Cleaning

struct Rules {
    spaces: bool,
    quotes: bool,
    dashes: bool,
    ellipsis: bool,
    tab: usize,
    collapse: bool,
    normalize: bool,
}

fn rules(payload: &Value) -> Rules {
    let tab = &payload["preferences"]["tabWidth"];
    let tab = tab.as_str().and_then(|text| text.trim().parse().ok()).or_else(|| tab.as_u64().map(|n| n as usize));
    Rules {
        spaces: switched_on(payload, "replaceNBSPWithSpace", true),
        quotes: switched_on(payload, "convertSmartQuotes", true),
        dashes: switched_on(payload, "convertDashes", true),
        ellipsis: switched_on(payload, "replaceEllipsis", true),
        tab: tab.unwrap_or(4).min(16),
        collapse: switched_on(payload, "collapseMultipleSpaces", false),
        normalize: switched_on(payload, "normalizeNFKD", true),
    }
}

fn without_hidden(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().zip(hidden::marks(&chars)).filter(|(_, hidden)| !hidden).map(|(c, _)| *c).collect()
}

/// Leaves only the characters of an American keyboard.
fn to_ascii(text: &str, rules: &Rules) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in without_hidden(text).chars() {
        match c {
            c if rules.spaces && special_space(c) => plain.push(' '),
            '‘' | '’' if rules.quotes => plain.push('\''),
            '“' | '”' if rules.quotes => plain.push('"'),
            '–' | '—' if rules.dashes => plain.push('-'),
            '…' if rules.ellipsis => plain.push_str("..."),
            '\t' => plain.extend(std::iter::repeat_n(' ', rules.tab)),
            c => plain.push(c),
        }
    }
    if rules.normalize {
        plain = plain.nfkd().filter(|c| !is_combining_mark(*c)).collect();
    }
    let mut result = String::with_capacity(plain.len());
    for c in plain.chars().filter(|c| matches!(c, '\n' | '\r' | ' '..='~')) {
        if !(rules.collapse && c == ' ' && result.ends_with(' ')) {
            result.push(c);
        }
    }
    result
}

/// Refuses to throw a whole text away, which is what plain ASCII would do to Russian or Chinese.
fn to_ascii_checked(text: &str, rules: &Rules) -> Result<String, String> {
    let words = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
    let clean = to_ascii(text, rules);
    let before = words(text);
    if before > 0 && words(&clean) * 2 < before {
        return Err("Most letters of this text are not on an English keyboard and would be lost, so it was left alone. Remove only the invisible characters instead.".into());
    }
    Ok(clean)
}

fn clean(text: &str, all: bool, rules: &Rules) -> Result<String, String> {
    if all { to_ascii_checked(text, rules) } else { Ok(without_hidden(text)) }
}

// ---------------------------------------------------------------- Commands without a window

async fn read(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let text = if switched_on(payload, "preferSelectedText", true) {
        shared::selection_or_clipboard(ctx, true).await?
    } else {
        shared::clipboard_text(ctx).await?
    };
    if text.is_empty() {
        return Err(NO_TEXT.into());
    }
    Ok(text)
}

async fn quick(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    let text = read(ctx, payload).await?;
    let quiet = !switched_on(payload, "showToasts", true);
    if command == "analyze-clipboard-invisible-characters" {
        let found = shared::compute(move || analyze(&text)).await?;
        shared::copy(ctx, &found.report()).await?;
        return Ok(sdk::no_view(&if quiet { String::new() } else { format!("{}. The report was copied.", found.summary()) }));
    }
    let (all, rules) = (setting(payload, "defaultCleanMode") == "all", rules(payload));
    let work = move || {
        let clean = clean(&text, all, &rules)?;
        let (before, after) = (analyze(&text), analyze(&clean));
        let say = |found: &Analysis| format!("{} invisible, {} typographic", found.invisible.count, found.typographic.count);
        let note = format!("before {}, now {}", say(&before), say(&after));
        Ok::<_, String>((clean, note))
    };
    let (clean, note) = shared::compute(work).await??;
    if clean.is_empty() {
        return Err("Nothing would be left of this text, so it was left alone".into());
    }
    let paste = setting(payload, "actionAfterClean") == "paste";
    if paste {
        shared::paste(ctx, &clean).await?;
    } else {
        shared::copy(ctx, &clean).await?;
    }
    let done = if paste { "Pasted clean text" } else { "Copied clean text" };
    Ok(sdk::no_view(&if quiet { String::new() } else { format!("{done}: {note}") }))
}

// ---------------------------------------------------------------- The form

/// The checkboxes under the text: id, label and setting with the first value.
const SHOW: [(&str, &str, &str, bool); 3] = [
    ("spaces", "Show spaces", "previewShowSpaces", false),
    ("typographic", "Show typographic characters", "previewShowNonKeyboard", true),
    ("codes", "Show code points", "previewShowUnicodeTags", false),
];

/// The text with a mark in the place of every character that is hard to see.
fn reveal(text: &str, show: &Value) -> String {
    let on = |id: &str| show[id] == true;
    let chars: Vec<char> = text.chars().take(PREVIEW + 1).collect();
    let mut result = String::new();
    for (c, hidden) in chars.iter().zip(hidden::marks(&chars)).take(PREVIEW) {
        match c {
            _ if hidden => result.push('🟪'),
            ' ' if on("spaces") => result.push('·'),
            '\t' if on("spaces") => result.push('→'),
            c if on("spaces") && special_space(*c) => result.push('⍽'),
            c if on("typographic") && not_on_keyboard(*c) => result.push('🟩'),
            c => result.push(*c),
        }
        if on("codes") && !c.is_ascii() {
            let _ = write!(result, "[U+{:04X}]", u32::from(*c));
        }
    }
    if chars.len() > PREVIEW {
        result.push_str("\n… Only the beginning is shown.");
    }
    result
}

/// `shown` is what the text field held before an action changed it.
fn form(state: &mut Value, shown: Option<&str>) -> Value {
    let text = ui::text(state, "text").to_owned();
    let found = analyze(&text);
    let mut view = ui::View::default();
    let mut ids = vec![];
    let (cmd, both): (&[&str], &[&str]) = (&["cmd"], &["cmd", "shift"]);
    for (title, verb, modifiers, key) in [
        ("Fix Only Invisible Characters", "fix", cmd, "i"),
        ("Fix All Unicode Characters", "fix-all", both, "i"),
        ("Copy Text", "copy", both, "t"),
        ("Paste Text to Active App", "paste", both, "v"),
        ("See Example", "example", cmd, "e"),
        ("Analyze Details", "details", cmd, "d"),
        ("Copy Analysis", "copy-analysis", both, "c"),
        ("Clear", "clear", both, "backspace"),
    ] {
        ids.push(view.submit(title, verb, Value::Null));
        shortcut(&mut view, modifiers, key);
    }
    let mut input = shared::field("Form.TextArea", "input", "Text", &text, "Paste or type text to look for invisible characters");
    input["props"]["actionId"] = json!(fixed(&mut view, "typed"));
    if let Some(shown) = shown {
        shared::replace_text(&mut input, shown, &text);
    }
    let visible = found.characters - found.invisible.count;
    let mut children = vec![
        input,
        shared::description("Characters", &format!("{visible} visible, {} invisible, {}", found.invisible.count, shared::plural(found.words, "word"))),
        shared::description("Found", &found.summary()),
        ui::node("Form.Separator", json!({}), vec![]),
    ];
    for (id, label, ..) in SHOW {
        let mut field = shared::checkbox(id, "", label, state["show"][id] == true);
        field["props"]["actionId"] = json!(fixed(&mut view, id));
        children.push(field);
    }
    let preview = reveal(&text, &state["show"]);
    children.push(shared::description("Preview", if text.is_empty() { "Type something above" } else { &preview }));
    children.push(shared::description("Marks", "🟪 invisible   🟩 curly quote, dash or ellipsis   · space   ⍽ special space   → tab   [U+200B] code point"));
    view.finish(state, "Invisible Text Detector", ui::node("Form", json!({"actionIds": ids}), children))
}

fn details(state: &mut Value) -> Value {
    let found = analyze(ui::text(state, "text"));
    let mut text = format!("# Analysis\n\n- Characters: {}\n- Words: {}\n", found.characters, found.words);
    for (title, group) in [("Invisible", &found.invisible), ("Typographic", &found.typographic), ("Special spaces", &found.spaces)] {
        let _ = writeln!(text, "- {title}: {} ({})", group.count, group.list());
    }
    let mut view = ui::View::default();
    let ids = [view.action("Copy Analysis", "copy-analysis", Value::Null), view.action("Back to Text", "back", Value::Null)];
    let back = view.callback("back", Value::Null);
    let root = json!({"markdown": text, "actionIds": ids, "backActionId": back});
    view.finish(state, "Analysis", ui::node("Detail", root, vec![]))
}

fn set_text(state: &mut Value, text: &str) -> Result<(), String> {
    if text.len() > FORM_LIMIT {
        return Err("The text is too long for this form. Use Fix Invisible Characters for up to 4 MB.".into());
    }
    state["text"] = json!(text);
    Ok(())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str) -> CoreResult {
    let submitted = &payload["formValues"];
    if let Some((id, ..)) = SHOW.iter().find(|(id, ..)| *id == verb) {
        state["show"][*id] = json!(submitted["value"] == true);
        return Ok(form(state, None));
    }
    if verb == "typed" {
        set_text(state, ui::text(submitted, "value"))?;
        return Ok(form(state, None));
    }
    if let Some(text) = submitted["input"].as_str() {
        set_text(state, text)?;
    }
    let text = ui::text(state, "text").to_owned();
    if text.is_empty() && matches!(verb, "fix" | "fix-all" | "copy" | "paste" | "copy-analysis") {
        return Err("Enter some text first".into());
    }
    match verb {
        "fix" | "fix-all" => {
            let clean = clean(&text, verb == "fix-all", &rules(payload))?;
            let note = if clean == text { "There was nothing to change" } else { "The text is clean now" };
            state["text"] = json!(clean);
            Ok(shared::with_notice(form(state, Some(&text)), note, true))
        }
        "example" | "clear" => {
            state["text"] = json!(if verb == "clear" { "" } else { EXAMPLE });
            Ok(form(state, Some(&text)))
        }
        "copy" => ui::copy_text(ctx, &text, "Copied the text").await,
        "copy-analysis" => ui::copy_text(ctx, &analyze(&text).report(), "Copied the analysis").await,
        "paste" => {
            shared::step_aside(ctx).await?;
            let pasted = shared::paste(ctx, &text).await;
            shared::back_on_error(ctx, pasted).await?;
            Ok(ui::hud("Pasted the text"))
        }
        "details" => Ok(details(state)),
        _ => Ok(form(state, None)),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "open-invisible-text-detector" {
        return match op {
            shared::RUN => {
                state["text"] = json!("");
                for (id, _, key, default) in SHOW {
                    state["show"][id] = json!(switched_on(payload, key, default));
                }
                Ok(form(state, None))
            }
            shared::ACTION => match ui::route(state, payload) {
                Some((verb, _)) => act(ctx, payload, state, &verb).await,
                None => Ok(form(state, None)),
            },
            _ => Ok(sdk::unchanged()),
        };
    }
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    shared::step_aside(ctx).await?;
    let result = quick(ctx, command, payload).await;
    shared::back_on_error(ctx, result).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(preferences: Value) -> Rules {
        rules(&json!({"preferences": preferences}))
    }

    #[test]
    fn characters_are_counted() {
        let found = analyze("Привет\u{200b}\u{200b}, “мир”…\u{a0}👨‍👩‍👧\u{ad}");
        assert_eq!((found.characters, found.words), (23, 3));
        assert_eq!((found.invisible.count, found.typographic.count, found.spaces.count), (3, 3, 1));
        assert_eq!(found.invisible.list(), "U+200B, U+00AD");
        assert_eq!(analyze("").report().lines().last(), Some("Special spaces: none"));
    }

    #[test]
    fn hidden_characters_are_removed() {
        assert_eq!(clean("да\u{200b}\u{feff} “нет” 👨‍👩‍👧", false, &set(json!({}))).unwrap(), "да “нет” 👨‍👩‍👧");
        assert_eq!(clean(EXAMPLE, true, &set(json!({}))).unwrap().matches(|c: char| !c.is_ascii()).count(), 0);
    }

    #[test]
    fn every_setting_counts() {
        let text = "a\u{a0}b “c” – d… \té  ﬁ";
        assert_eq!(to_ascii(text, &set(json!({}))), "a b \"c\" - d...     e  fi");
        assert_eq!(to_ascii(text, &set(json!({"collapseMultipleSpaces": true, "tabWidth": "2"}))), "a b \"c\" - d... e fi");
        let off = json!({"replaceNBSPWithSpace": false, "convertSmartQuotes": false, "convertDashes": false, "replaceEllipsis": false, "normalizeNFKD": false, "tabWidth": 0});
        assert_eq!(to_ascii(text, &set(off)), "ab c  d   ");
        assert_eq!(set(json!({"tabWidth": "many"})).tab, 4);
        assert_eq!(set(json!({"tabWidth": "999999999"})).tab, 16);
    }

    #[test]
    fn a_foreign_text_is_not_thrown_away() {
        assert!(clean("Привет, world", true, &set(json!({}))).is_err());
        assert_eq!(clean("Crème brûlée 👋", true, &set(json!({}))).unwrap(), "Creme brulee ");
        assert_eq!(clean("👋", true, &set(json!({}))).unwrap(), "");
    }

    #[test]
    fn the_preview_marks_characters() {
        let all = json!({"spaces": true, "typographic": true, "codes": true});
        assert_eq!(reveal("a \t\u{a0}\u{200b}—я", &all), "a·→⍽[U+00A0]🟪[U+200B]🟩[U+2014]я[U+044F]");
        assert_eq!(reveal("a \u{200b}—", &json!({})), "a 🟪—");
        assert!(reveal(&"👋".repeat(PREVIEW + 1), &json!({})).ends_with("shown."));
    }
}
