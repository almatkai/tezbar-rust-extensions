//! The scripts of Boop for the selected text, or else for the text in the clipboard.
//! No script runs code: every one is a function of this extension.
mod codes;
mod data;
mod geo;
mod json;
mod markup;
mod scripts;
mod suggest;
mod table;
mod time;
mod words;
mod yaml;

use crate::kit::{self, text, After, App, Fault, Row, View};
use scripts::{Entry, ALL};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The longest text the scripts take, in bytes.
const LONGEST: usize = 256 * 1024;
/// Longer texts are only worked on when a script is chosen, not for a hundred previews.
const PREVIEWED: usize = 32 * 1024;
/// The longest result that is handed on, in bytes.
const LARGEST: usize = 8 * 1024 * 1024;
/// What a preview shows of the text and of the result, in bytes. A hundred of them share one view.
const INPUT: usize = 1500;
const RESULT: usize = 4000;

pub type Script = Result<Output, String>;

/// What a script made.
#[derive(Debug, Default, PartialEq)]
pub struct Output {
    /// Nothing when the script only has something to say.
    pub text: Option<String>,
    pub info: String,
}

impl Output {
    fn info(info: String) -> Self {
        Self { text: None, info }
    }
}

impl From<String> for Output {
    fn from(text: String) -> Self {
        Self { text: Some(text), info: String::new() }
    }
}

impl From<&str> for Output {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

fn run(entry: &Entry, text: &str) -> Script {
    let output = (entry.run)(text)?;
    match &output.text {
        Some(text) if text.len() > LARGEST => Err("The result is too large".into()),
        _ => Ok(output),
    }
}

/// The start of a text for a preview.
fn shortened(text: &str, most: usize) -> String {
    let shown = ui::bounded(text, most);
    if shown.len() < text.len() { format!("{shown}\n…") } else { shown }
}

fn preview(entry: &Entry, text: &str) -> Value {
    match run(entry, text) {
        Ok(output) => json!({"text": output.text.map(|text| shortened(&text, RESULT)), "info": shortened(&output.info, INPUT)}),
        Err(error) => json!({"error": shortened(&error, INPUT)}),
    }
}

/// The panel beside a script.
fn panel(entry: &Entry, screen: &Value, hint: &Value) -> String {
    let mut out = format!("# {}\n\n{}\n\n", entry.name, ui::escape_markdown(entry.about));
    if hint.is_object() {
        let reasons: Vec<&str> = kit::array(&hint["reasons"]).iter().filter_map(Value::as_str).collect();
        out.push_str(&format!("**Suggested ({}%):** {}\n\n", hint["sure"], reasons.join(", ")));
    }
    let preview = &screen["previews"][entry.key];
    if let Some(error) = preview["error"].as_str() {
        out.push_str(&format!("## Not Possible\n\n{}\n\n", ui::escape_markdown(error)));
    }
    if !text(preview, "info").is_empty() {
        out.push_str(&format!("## Answer\n\n{}\n\n", ui::escape_markdown(text(preview, "info"))));
    }
    if let Some(result) = preview["text"].as_str() {
        out.push_str(&format!("## Result\n\n{}\n", kit::fenced(result)));
    }
    let input = text(screen, "text");
    if input.is_empty() {
        out.push_str("## Text\n\nNothing is selected and the clipboard holds no text.\n");
    } else {
        if preview.is_null() {
            out.push_str("The text is too long for a preview. The script works all the same.\n\n");
        }
        out.push_str(&format!("## Text\n\n{}", kit::fenced(&shortened(input, INPUT))));
    }
    out
}

fn row(entry: &Entry, screen: &Value, view: &mut View) -> Value {
    let hint = &screen["hints"][entry.key];
    let with_panel = screen["panel"] == true;
    let action = |view: &mut View, title: &str, verb: &str| view.action(title, verb, json!(entry.key));
    let first = if screen["selected"] == true {
        [action(view, "Transform and Paste Back", "paste"), action(view, "Copy to Clipboard", "transform")]
    } else {
        [action(view, "Run Script on Text", "transform"), action(view, "Transform and Paste", "paste")]
    };
    let mut actions = Vec::from(first);
    actions.push(view.action("Refresh Suggestions", "refresh", Value::Null));
    let title = if hint.is_object() { format!("⭐ {}", entry.name) } else { entry.name.to_owned() };
    let mut item = Row {
        id: entry.key,
        title: &title,
        subtitle: if with_panel { "" } else { entry.about },
        icon: json!(entry.icon),
        extras: if hint.is_object() && !with_panel { vec![format!("{}%", hint["sure"])] } else { vec![] },
        actions,
    }
    .build();
    if with_panel {
        kit::aside(&mut item, &panel(entry, screen, hint), vec![]);
    }
    item
}

/// The suggested scripts first, the best of them on top, then all others by name.
fn in_order(hints: &Value) -> (Vec<&'static Entry>, Vec<&'static Entry>) {
    let (mut wanted, mut others): (Vec<_>, Vec<_>) = ALL.iter().partition(|entry| hints[entry.key].is_object());
    wanted.sort_by_key(|entry| hints[entry.key]["place"].as_u64());
    others.sort_by(|a, b| words::by_name(a.name, b.name));
    (wanted, others)
}

fn matches(entry: &Entry, query: &str) -> bool {
    let words = format!("{} {} {}", entry.name, entry.words, entry.about).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| words.contains(word))
}

struct Boop;

impl App for Boop {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        for old in ["text", "hints", "previews"] {
            screen[old] = Value::Null;
        }
        let selected = kit::selection(ctx).await;
        let is_selected = !words::trimmed(&selected).is_empty();
        let input = if is_selected { selected } else { kit::clipboard(ctx).await };
        if input.len() > LONGEST {
            let whose = if is_selected { "selected text" } else { "text in the clipboard" };
            return Err(Fault::titled("Too Much Text", format!("The {whose} is longer than 256 KB. Take a smaller part, then refresh.")));
        }
        let hints: Map<String, Value> = suggest::suggest(&input)
            .into_iter()
            .enumerate()
            .map(|(place, found)| (found.key.to_owned(), json!({"place": place, "sure": found.sure, "reasons": found.reasons})))
            .collect();
        let with_panel = payload["preferences"]["showPreview"] != false;
        if with_panel && input.len() <= PREVIEWED {
            screen["previews"] = ALL.iter().map(|entry| (entry.key.to_owned(), preview(entry, &input))).collect::<Map<_, _>>().into();
        }
        screen["panel"] = json!(with_panel);
        screen["selected"] = json!(is_selected);
        screen["hints"] = hints.into();
        screen["text"] = json!(input);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let (wanted, others) = in_order(&screen["hints"]);
        let source = if screen["selected"] == true { "selected text" } else { "clipboard" };
        let titles = [format!("Suggested for the {source}"), if wanted.is_empty() { "Scripts" } else { "All Other Scripts" }.to_owned()];
        let mut children = vec![];
        for (title, entries) in titles.iter().zip([wanted, others]) {
            let rows: Vec<Value> = entries.into_iter().filter(|entry| matches(entry, query)).map(|entry| row(entry, screen, view)).collect();
            if !rows.is_empty() {
                children.push(ui::node("List.Section", json!({"title": title, "subtitle": rows.len().to_string()}), rows));
            }
        }
        if children.is_empty() {
            children.push(kit::nothing("No Such Script", "Try another word, such as \"json\" or \"lines\".", &[]));
        }
        let props = kit::props(screen, &format!("Search scripts for the {source}"), false);
        ("Ray Boop".into(), kit::list(children, kit::also(props, "isShowingDetail", screen["panel"] == true)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let Some(entry) = ALL.iter().find(|entry| data == entry.key) else {
            return Ok(After::Stay);
        };
        let output = run(entry, text(screen, "text")).map_err(|error| Fault::titled(entry.name, error))?;
        let Some(result) = output.text else {
            return Ok(After::Said(output.info));
        };
        let said = |done: &str| if output.info.is_empty() { done.to_owned() } else { format!("{done}. {}", output.info) };
        match verb {
            "paste" => {
                kit::paste(ctx, &result).await?;
                Ok(After::Left(said("Result pasted")))
            }
            "transform" => {
                kit::copy_text(ctx, &result).await?;
                Ok(After::Said(said("Result copied")))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Boop, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn script(key: &str) -> &'static Entry {
        ALL.iter().find(|entry| entry.key == key).unwrap()
    }

    fn made(key: &str, text: &str) -> String {
        run(script(key), text).unwrap().text.unwrap()
    }

    /// `tests/boop.json` holds what the scripts of the original make of many texts.
    #[test]
    fn results_are_those_of_the_original() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../tests/boop.json")).unwrap();
        let mut wrong = std::collections::BTreeMap::<&str, Vec<String>>::new();
        for case in &cases {
            let entry = script(case["script"].as_str().unwrap());
            let found = match run(entry, case["input"].as_str().unwrap()) {
                Ok(output) => json!([output.text, output.info]),
                Err(_) => json!("error"),
            };
            if found != case["output"] {
                // Only the place where they part, because some results are long.
                let (original, found) = (case["output"].to_string(), found.to_string());
                let same = original.chars().zip(found.chars()).take_while(|(a, b)| a == b).count();
                let part = |text: &str| text.chars().skip(same.saturating_sub(12)).take(36).collect::<String>();
                wrong.entry(entry.key).or_default().push(format!("{:.30} | {} | {}", case["input"].to_string(), part(&original), part(&found)));
            }
        }
        let shown: Vec<String> = wrong.iter().map(|(key, rows)| format!("{key} {}:\n{}", rows.len(), rows[..rows.len().min(4)].join("\n"))).collect();
        assert!(wrong.is_empty(), "{}", shown.join("\n"));
        // Random results cannot be compared.
        let random = ["spongeCase", "shuffleLines", "shuffleCharacters", "loremIpsum"];
        let tested: BTreeSet<&str> = cases.iter().filter_map(|case| case["script"].as_str()).chain(random).collect();
        assert_eq!(tested, ALL.iter().map(|entry| entry.key).collect());
    }

    #[test]
    fn random_scripts_keep_what_they_mix() {
        let sorted = |text: &str| {
            let mut chars: Vec<char> = text.chars().collect();
            chars.sort_unstable();
            chars
        };
        let text = "Привет 👋🏽\nмир\n\nabc def";
        assert_eq!(made("spongeCase", text).to_lowercase(), text.to_lowercase());
        assert_eq!(sorted(&made("shuffleCharacters", text)), sorted(text));
        let lines = |text: &str| text.split('\n').map(str::to_owned).collect::<BTreeSet<_>>();
        assert_eq!(lines(&made("shuffleLines", text)), lines(text));
        let lorem = made("loremIpsum", "");
        assert!(lorem.split(' ').count() == 100 && lorem.ends_with('.') && lorem.starts_with(char::is_uppercase));
        for key in ["spongeCase", "shuffleCharacters", "shuffleLines"] {
            assert_eq!(made(key, ""), "");
        }
    }

    /// Texts no script expects: it may refuse them, but has to come to an end without a panic.
    #[test]
    fn odd_texts_do_no_harm() {
        let texts = [
            "", " ", "\n", "\0", "\u{feff}", "-", "%", "%F", "%FF", "\\", "\\u", "\\u{", "&#", "&#xFFFFFFFF;", "👋🏽", "é", "\u{301}", "ß", "İ", "٣",
            "a:9999999999999999999999:{", "a:2:{i:0;", "s:5:\"é\";", "O:1:\"A\":1:{", "b:", "01", "0103000000ffffffff", "0106000000ffffffff0101", "POINT(", "POINT Z (1 2 3)",
            "MULTIPOLYGON (((", "{", "[", "{\"a\":", "{a:'", "[[[", "\"", "'", ",", "\t", ",\n,,", "\"a", "a=b&=&&=", "?", "1/0", "1e999", "99999999999999999999999999",
            "-1", "25:61:61", "1:2:3:4", "9999-99-99", "-271821-04-20", "+275760-09-13", "#", "#12345", "rgb(999,0,0)", "999,999,999", "<", "<!--", "</a></a>", "}}}}", ")))((", "'", "''' SELECT (SELECT",
            "&a", "*a", "a: &a [*a]", "- - - -", "? ", "|", ">", "%YAML 9", "<string", "<string name=\"a\">", "\"a\" = \"b", "eyJ.eyJ.", "..", "=.=.=", "$HOME", "hxxp://", "[.]",
        ];
        let long = [
            "[".repeat(5000), "{\"a\":".repeat(5000), "<a>".repeat(5000), "{".repeat(5000), "(SELECT ".repeat(5000), "((".repeat(5000), "- ".repeat(5000), "a:1:{i:0;".repeat(5000),
            "'".repeat(5001), "\\".repeat(5001), "&amp;".repeat(5000), "a,".repeat(5000), "a,b\n".repeat(3000), "Aa".repeat(9000), "-a".repeat(9000), " \n".repeat(5000), "9".repeat(5000), "1 ".repeat(5000),
            "GEOMETRYCOLLECTION(".repeat(3000), "&a [".repeat(3000), "\u{301}".repeat(5000), "👋".repeat(5000), "/*".repeat(5000), "<!-".repeat(5000), "\"".repeat(5001),
        ];
        for text in texts.into_iter().chain(long.iter().map(String::as_str)) {
            for entry in &ALL {
                let started = std::time::Instant::now();
                let _ = run(entry, text);
                assert!(started.elapsed().as_secs() < 5, "{} is slow with {}", entry.key, &text.chars().take(20).collect::<String>());
            }
            suggest::suggest(text);
        }
    }

    #[test]
    fn a_full_list_fits_into_one_view() {
        for input in ["\"Привет\" <b>\\\n".repeat(1300), "\u{1}\n".repeat(PREVIEWED / 2)] {
            let previews: Map<String, Value> = ALL.iter().map(|entry| (entry.key.to_owned(), preview(entry, &input))).collect();
            let screen = json!({"search": "here", "text": input, "previews": previews, "panel": true, "hints": {}});
            let mut view = View::default();
            let (_, root) = Boop.draw(&screen, &mut view);
            let size = root.to_string().len() + json!(view.actions).to_string().len();
            assert!(size < 1_900_000, "{size}");
        }
    }

    #[test]
    fn scripts_are_ordered_and_found() {
        let (wanted, others) = in_order(&json!({"trim": {"place": 1}, "sort": {"place": 0}}));
        assert_eq!(wanted.iter().map(|entry| entry.key).collect::<Vec<_>>(), ["sort", "trim"]);
        assert_eq!((others.len(), others[0].name, others[97].name), (98, "Add Slashes", "YAML to JSON"));
        let found = |query| ALL.iter().filter(|entry| matches(entry, query)).map(|entry| entry.key).collect::<Vec<_>>();
        assert_eq!(found("yaml JSON"), ["jsonToYaml", "yamlToJson"]);
        assert_eq!((found("").len(), found("нет").len()), (100, 0));
        assert_eq!(ALL.iter().map(|entry| entry.key).collect::<BTreeSet<_>>().len(), 100);
    }

    #[test]
    fn long_previews_are_cut() {
        assert_eq!(shortened("abc", 3), "abc");
        assert_eq!(shortened("ггг", 4), "гг\n…");
        let screen = json!({"text": "a\n```\nb", "previews": {"trim": {"text": "x"}}});
        let panel = panel(script("trim"), &screen, &Value::Null);
        assert!(panel.contains("## Result\n\n```\nx\n```") && panel.contains("````\na\n```\nb\n````"), "{panel}");
    }
}
