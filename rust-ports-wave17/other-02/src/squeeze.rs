//! Removes line breaks and spaces from text.
use crate::kit::{self, text, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "options";
/// The preview is for looking at; copying and pasting give the whole text.
const PREVIEW: usize = 20_000;

struct Advanced;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "advanced-squeeze" {
        return kit::serve(&Advanced, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let input = kit::clipboard(ctx).await?;
    if input.is_empty() {
        return Err("The clipboard has no text".into());
    }
    let preferences = &payload["preferences"];
    let (output, done) = simple(command, &input, preferences["preserveParagraphs"] == true).ok_or("Unknown command")?;
    if output.is_empty() {
        return Err("Nothing is left after squeezing, so the clipboard was not changed".into());
    }
    if preferences["autoPaste"] == true {
        kit::paste(ctx, &output).await?;
        return Ok(sdk::no_view(&format!("{done} and pasted")));
    }
    kit::copy_text(ctx, &output).await?;
    Ok(sdk::no_view(&format!("{done} and copied to the clipboard")))
}

/// White space as JavaScript counts it, which the original used.
fn space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// White space within a line, without the special Unicode ones.
fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\u{b}' | '\u{c}')
}

/// Every run of characters that fit `wanted` becomes what `with` says about it. It gets the
/// character before, the run and the one after.
fn runs(input: &str, wanted: fn(char) -> bool, with: impl Fn(Option<char>, &str, Option<char>) -> String) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(wanted) {
        out.push_str(&rest[..start]);
        let end = rest[start..].find(|c| !wanted(c)).map_or(rest.len(), |n| start + n);
        let new = with(out.chars().next_back(), &rest[start..end], rest[end..].chars().next());
        out.push_str(&new);
        rest = &rest[end..];
    }
    out + rest
}

/// Line breaks become `with`; with `paragraphs`, two or more become an empty line.
fn join_lines(input: &str, paragraphs: bool, with: &str) -> String {
    runs(input, |c| c == '\n', |_, run, _| if paragraphs && run.len() > 1 { "\n\n".into() } else { with.into() })
}

fn trim_lines(input: &str, mode: &str) -> String {
    let trim = |line: &str| match mode {
        "trimLeading" => line.trim_start_matches(space).to_owned(),
        "trimTrailing" => line.trim_end_matches(space).to_owned(),
        _ => line.trim_matches(space).to_owned(),
    };
    input.split('\n').map(trim).collect::<Vec<_>>().join("\n")
}

/// Works on plain line feeds and gives back the kind of line breaks the text had.
fn with_line_feeds(input: &str, work: impl Fn(&str) -> String) -> String {
    if input.contains("\r\n") { work(&input.replace("\r\n", "\n")).replace('\n', "\r\n") } else { work(input) }
}

/// The result of a command without a form, and what it did.
fn simple(command: &str, input: &str, paragraphs: bool) -> Option<(String, &'static str)> {
    let single = |text: String| runs(&text, blank, |_, _, _| " ".into()).trim_matches(space).to_owned();
    let trimmed = |mode: &'static str| with_line_feeds(input, |text| trim_lines(text, mode));
    Some(match command {
        "brute-squeeze" => (input.chars().filter(|c| !space(*c)).collect(), "Clipboard text brute squeezed"),
        "natural-speech" => (with_line_feeds(input, |text| single(join_lines(&text.replace("-\n", ""), paragraphs, " "))), "Clipboard text converted to natural speech"),
        "remove-line-breaks" => (with_line_feeds(input, |text| single(join_lines(text, paragraphs, " "))), "Line breaks removed"),
        "trim-leading-whitespace" => (trimmed("trimLeading"), "Leading whitespace trimmed"),
        "trim-trailing-whitespace" => (trimmed("trimTrailing"), "Trailing whitespace trimmed"),
        "trim-both-whitespace" => (trimmed("trimBoth"), "Leading and trailing whitespace trimmed"),
        _ => return None,
    })
}

/// The result of the form, whose fields are in `values`.
fn squeeze(values: &Value) -> String {
    with_line_feeds(text(values, "input"), |input| {
        let outer = text(values, "outerWhitespace");
        let mut out = if outer.starts_with("trim") { trim_lines(input, outer) } else { input.to_owned() };
        let paragraphs = values["keepDouble"] == true;
        out = match text(values, "rmLineBreaks") {
            "rm" => join_lines(&out, paragraphs, ""),
            "natSpeech" => join_lines(&out.replace("-\n", ""), paragraphs, " "),
            _ => out,
        };
        let between = match text(values, "innerWhitespace") {
            "rm" => "",
            "natSpeech" => " ",
            _ => return out,
        };
        // Only between two words, so the space at the ends of a line stays.
        let word = |c: Option<char>| c.is_some_and(|c| !space(c));
        runs(&out, blank, |before, run, after| if word(before) && word(after) { between.into() } else { run.into() })
    })
}

const LINES: [(&str, &str); 3] = [("keep", "Keep Line Breaks"), ("rm", "Remove Line Breaks"), ("natSpeech", "Use Natural Speech")];
const INNER: [(&str, &str); 3] = [("keep", "Keep Inner Whitespace"), ("rm", "Remove Inner Whitespace"), ("natSpeech", "Natural Speech")];
const OUTER: [(&str, &str); 4] =
    [("keep", "Keep Outer Whitespace"), ("trimLeading", "Trim Leading Whitespace"), ("trimTrailing", "Trim Trailing Whitespace"), ("trimBoth", "Trim Leading & Trailing Whitespace")];
const OPTIONS: [&str; 4] = ["rmLineBreaks", "keepDouble", "innerWhitespace", "outerWhitespace"];

impl App for Advanced {
    fn home(&self, _: &str) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let stored = sdk::read_store(ctx, STORE).await?;
        let choice = |name: &str, options: &[(&str, &str)]| {
            let value = text(&stored, name);
            json!(if options.iter().any(|(known, _)| *known == value) { value } else { "keep" })
        };
        screen["values"] = json!({
            "input": "", "rmLineBreaks": choice("rmLineBreaks", &LINES), "keepDouble": stored["keepDouble"] == true,
            "innerWhitespace": choice("innerWhitespace", &INNER), "outerWhitespace": choice("outerWhitespace", &OUTER),
        });
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let values = &screen["values"];
        let mut live = |mut node: Value| {
            let id = text(&node["props"], "id").to_owned();
            node["props"]["actionId"] = json!(kit::live(view, &id));
            node
        };
        let choice = |id, title, options: &'static [(&'static str, &'static str)]| kit::dropdown(id, title, text(values, id), options.iter().copied());
        let output = squeeze(values);
        let cut = ui::bounded(&output, PREVIEW);
        let more = if cut.len() + 100 < output.len() { "\n…" } else { "" };
        let children = vec![
            live(kit::field("TextArea", "input", "Input", values["input"].clone(), json!({"placeholder": "Type or paste text here", "autoFocus": true}))),
            live(choice("rmLineBreaks", "Line Breaks", &LINES)),
            live(kit::field("Checkbox", "keepDouble", "Paragraphs", values["keepDouble"].clone(), json!({"label": "Preserve paragraphs"}))),
            live(choice("innerWhitespace", "Inner Whitespace", &INNER)),
            live(choice("outerWhitespace", "Outer Whitespace", &OUTER)),
            ui::node("Form.Separator", json!({}), vec![]),
            kit::describe("Preview", &if output.is_empty() { "The result appears here.".into() } else { cut + more }),
            kit::describe("", "Natural speech joins lines with a space and puts words together again that were split with a hyphen. With “Preserve paragraphs”, empty lines stay as paragraph breaks."),
        ];
        let actions = vec![
            view.submit("Insert Output", "insert", Value::Null),
            view.submit("Copy Output", "copy-output", Value::Null),
            view.submit("Copy, Paste & Close", "close", Value::Null),
        ];
        ("Advanced Squeeze".into(), kit::form(children, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        if verb == "input" || OPTIONS.contains(&verb) {
            let Some(values) = screen["values"].as_object_mut() else { return Ok(After::Redraw) };
            values.insert(verb.into(), form["value"].clone());
            if verb != "input" {
                let (name, value) = (verb.to_owned(), form["value"].clone());
                sdk::update_store(ctx, STORE, move |store| {
                    store.as_object_mut().ok_or("The saved options are damaged")?.insert(name, value);
                    Ok(())
                })
                .await?;
            }
            return Ok(After::Redraw);
        }
        // The form knows letters that were typed after the last answer.
        if let Some(values) = screen["values"].as_object_mut() {
            for (name, value) in form.as_object().into_iter().flatten().filter(|(name, _)| *name == "input" || OPTIONS.contains(&name.as_str())) {
                values.insert(name.clone(), value.clone());
            }
        }
        let output = squeeze(&screen["values"]);
        if output.is_empty() {
            return Err(Fault::titled("Nothing to Use", "Enter some text first"));
        }
        if verb != "insert" {
            kit::copy_text(ctx, &output).await?;
        }
        if verb != "copy-output" {
            kit::paste(ctx, &output).await?;
        }
        if verb == "close" {
            let reply = ctx.host("host.window.visibility", json!({"visible": false})).await?;
            ui::checked(reply, "Tezbar could not close its window")?;
        }
        Ok(After::Said(match verb {
            "insert" => "Output Inserted".into(),
            "copy-output" => "Output Copied".into(),
            _ => "Output Copied and Pasted".into(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str, input: &str, paragraphs: bool) -> String {
        simple(command, input, paragraphs).unwrap().0
    }

    #[test]
    fn commands_for_the_clipboard() {
        assert_eq!(run("brute-squeeze", " a\tб\r\n\u{a0}👋\u{feff} ", false), "aб👋");
        let speech = "  Hey, who's   that\nperson over the-\nre?\n\n\nПривет ";
        assert_eq!(run("natural-speech", speech, false), "Hey, who's that person over there? Привет");
        assert_eq!(run("natural-speech", speech, true), "Hey, who's that person over there?\n\nПривет");
        assert_eq!(run("remove-line-breaks", "a-\nb\n\nc\t d", true), "a- b\n\nc d");
        assert_eq!(run("remove-line-breaks", "a\n\n\nb", false), "a b");
        assert_eq!(run("trim-leading-whitespace", "  a \n\t b ", false), "a \nb ");
        assert_eq!(run("trim-trailing-whitespace", "  a \n\t b ", false), "  a\n\t b");
        assert_eq!(run("trim-both-whitespace", "  a \n\n\t b ", false), "a\n\nb");
        assert!(simple("other", "", false).is_none());
    }

    #[test]
    fn windows_line_breaks_come_back() {
        assert_eq!(run("trim-both-whitespace", " a \r\n b ", false), "a\r\nb");
        assert_eq!(run("natural-speech", "a-\r\nb\r\n\r\nc\r\nd", true), "ab\r\n\r\nc d");
    }

    fn form(input: &str, lines: &str, double: bool, inner: &str, outer: &str) -> String {
        squeeze(&json!({"input": input, "rmLineBreaks": lines, "keepDouble": double, "innerWhitespace": inner, "outerWhitespace": outer}))
    }

    #[test]
    fn the_form() {
        let input = " First  line.\nSe-\ncond\tline.\n\n\nThird. ";
        assert_eq!(form(input, "keep", false, "keep", "keep"), input);
        assert_eq!(form(input, "natSpeech", true, "natSpeech", "trimBoth"), "First line. Second line.\n\nThird.");
        assert_eq!(form(input, "rm", false, "rm", "keep"), " Firstline.Se-condline.Third. ");
        assert_eq!(form(input, "keep", false, "natSpeech", "trimLeading"), "First line.\nSe-\ncond line.\n\n\nThird. ");
        assert_eq!(form("a b c", "keep", false, "rm", "keep"), "abc");
        assert_eq!(form("", "rm", true, "rm", "trimBoth"), "");
    }
}
