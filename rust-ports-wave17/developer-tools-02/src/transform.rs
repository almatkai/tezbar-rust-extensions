//! Transform: 29 converters that share one form. The result appears while typing.
mod css;
pub mod json;
mod markdown;
pub mod markup;
mod pug;
mod toml;
mod types;
pub mod words;
pub mod yaml;

use crate::shared::{self, ACTION, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// More text would make every key press slow.
const LIMIT: usize = 1024 * 1024;
/// How much of a result the form shows. Copying takes all of it.
const SHOWN: usize = 20_000;
const SPLITS: &[(&str, &str)] = &[(" ", "Space"), (",", "Comma"), ("\n", "Newline")];

struct Converter {
    command: &'static str,
    title: &'static str,
    placeholder: &'static str,
    run: fn(&str) -> Result<String, String>,
}

const fn row(command: &'static str, title: &'static str, placeholder: &'static str, run: fn(&str) -> Result<String, String>) -> Converter {
    Converter { command, title, placeholder, run }
}

const JSON: &str = r#"{"name": "Ada", "tags": ["a", "b"]}"#;
const HTML: &str = r#"<p class="note">Hello</p>"#;
const PUG: &str = "p.note Hello";
const MARKDOWN: &str = "# Title";

const CONVERTERS: &[Converter] = &[
    row("css-to-js", "CSS to JS Object", ".note { font-size: 12px; }", css::to_object),
    row("html-to-jsx", "HTML to JSX", HTML, markup::to_jsx),
    row("html-to-markdown", "HTML to Markdown", HTML, markdown::from_html),
    row("html-to-pug", "HTML to Pug", HTML, markup::to_pug),
    row("markdown-to-pug", "Markdown to Pug", MARKDOWN, |text| markup::to_pug(&html(text)?)),
    row("js-object-to-json", "JS Object to JSON", "{ name: 'Ada', tags: ['a', 'b'] }", |text| Ok(json::to_json(&json::parse_object(text)?))),
    row("json-to-big-query", "JSON to BigQuery Schema", JSON, types::bigquery),
    row("json-to-go-bson", "JSON to Go BSON", JSON, types::go_bson),
    row("json-to-go-struct", "JSON to Go Struct", JSON, types::go_struct),
    row("json-to-graphql", "JSON to GraphQL", JSON, types::graphql),
    row("json-to-js-object", "JSON to JS Object", JSON, json::json_to_object),
    row("json-to-jsdoc", "JSON to JSDoc", JSON, types::jsdoc),
    row("json-to-json-schema", "JSON to JSON Schema", JSON, types::json_schema),
    row("json-to-kotlin", "JSON to Kotlin", JSON, types::kotlin),
    row("json-to-toml", "JSON to TOML", JSON, |text| toml::to_toml(&json::parse(text)?)),
    row("json-to-typescript-type", "JSON to TypeScript Type", JSON, |text| types::typescript(text, false)),
    row("json-to-typescript-interface", "JSON to TypeScript Interface", JSON, |text| types::typescript(text, true)),
    row("json-to-yaml", "JSON to YAML", JSON, |text| Ok(yaml::to_yaml(&json::parse(text)?))),
    row("json-to-string", "JSON to String", JSON, words::quote),
    row("markdown-to-html", "Markdown to HTML", MARKDOWN, html),
    row("pug-to-html", "Pug to HTML", PUG, pug::to_html),
    row("pug-to-markdown", "Pug to Markdown", PUG, |text| markdown::from_html(&pug::to_html(text)?)),
    row("string-to-color", "String to Color", "#ff8800, orange or rgb(255, 136, 0)", |text| words::colour(text).map(|colour| colour.hex)),
    row("string-to-regex", "String to Regex", "foo bar baz", |text| words::to_regex(text, " ")),
    row("string-to-json", "String to JSON", r#""{\"name\": \"Ada\"}""#, words::unquoted),
    row("toml-to-json", "TOML to JSON", "name = \"Ada\"", |text| Ok(json::to_json(&toml::parse(text)?))),
    row("toml-to-yaml", "TOML to YAML", "name = \"Ada\"", |text| Ok(yaml::to_yaml(&toml::parse(text)?))),
    row("yaml-to-json", "YAML to JSON", "name: Ada", |text| Ok(json::to_json(&yaml::parse(text)?))),
    row("yaml-to-toml", "YAML to TOML", "name: Ada", |text| toml::to_toml(&yaml::parse(text)?)),
];

fn html(input: &str) -> Result<String, String> {
    use pulldown_cmark::{html::push_html, Options, Parser};
    if input.trim().is_empty() {
        return Err("There is no Markdown to read".into());
    }
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = String::with_capacity(input.len() * 3 / 2);
    push_html(&mut out, Parser::new_ext(input, options));
    Ok(out.trim_end().to_owned())
}

/// What came out, with a label for each form of it.
async fn convert(converter: &'static Converter, input: &str, split: &str) -> Result<Vec<(&'static str, String)>, String> {
    if input.len() > LIMIT {
        return Err(format!("This text is longer than {} MB", LIMIT / 1024 / 1024));
    }
    let (input, split) = (input.to_owned(), split.to_owned());
    let work = move || match converter.command {
        "string-to-regex" => Ok(vec![("Output", words::to_regex(&input, &split)?)]),
        "string-to-color" => words::colour(&input).map(|colour| vec![("hex", colour.hex), ("rgb", colour.rgb), ("hsl", colour.hsl)]),
        _ => Ok(vec![("Output", (converter.run)(&input)?)]),
    };
    shared::compute(work).await?
}

/// `shown` is what the field holds if the form has to replace it.
async fn form(converter: &'static Converter, state: &mut Value, shown: Option<&str>) -> Value {
    let (input, split) = (ui::text(state, "input").to_owned(), ui::text(state, "splitBy").to_owned());
    let mut view = View::default();
    let mut field = shared::field("Form.TextArea", "input", "Input", &input, converter.placeholder);
    field["props"]["actionId"] = json!(shared::fixed(&mut view, "input"));
    if let Some(shown) = shown {
        shared::replace_text(&mut field, shown, &input);
    }
    let mut fields = vec![field];
    if converter.command == "string-to-regex" {
        let mut choice = shared::choices("splitBy", "Split by", &split, SPLITS.iter().copied());
        choice["props"]["actionId"] = json!(shared::fixed(&mut view, "splitBy"));
        fields.push(choice);
    }
    let mut actions = vec![];
    if input.trim().is_empty() {
        fields.push(shared::description("Output", "The result appears here while you type."));
    } else {
        match convert(converter, &input, &split).await {
            Err(reason) => fields.push(shared::description("Invalid input", shared::head(&reason, 2000))),
            Ok(results) => {
                for (label, text) in &results {
                    let mut preview = shared::head(text, SHOWN).to_owned();
                    if preview.len() < text.len() {
                        preview.push_str(&format!("\n\nOnly the start is shown. Copying takes all {} KB.", text.len() / 1024));
                    }
                    fields.push(shared::description(label, &preview));
                    actions.push(view.submit(&if *label == "Output" { "Copy Result".into() } else { format!("Copy {label}") }, "copy", *label));
                }
                actions.push(view.submit("Paste to Active App", "paste", results.first().map(|(label, _)| *label)));
            }
        }
    }
    actions.push(view.submit("Use Copied Text", "fill", Value::Null));
    actions.push(view.submit("Clear", "clear", Value::Null));
    let root = ui::node("Form", json!({"navigationTitle": converter.title, "actionIds": actions}), fields);
    shared::finish(view, state, converter.title, root)
}

async fn act(ctx: &ExtensionContext, converter: &'static Converter, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let sent = &payload["formValues"];
    if matches!(verb.as_str(), "input" | "splitBy") {
        if let Some(text) = sent["value"].as_str() {
            state[&verb] = json!(text);
        }
        return Ok(form(converter, state, None).await);
    }
    for id in ["input", "splitBy"] {
        if let Some(text) = sent[id].as_str() {
            state[id] = json!(text);
        }
    }
    let input = ui::text(state, "input").to_owned();
    match verb.as_str() {
        "copy" | "paste" => {
            let results = convert(converter, &input, ui::text(state, "splitBy")).await?;
            let wanted = data.as_str().unwrap_or_default();
            let (_, text) = results.iter().find(|(label, _)| *label == wanted).ok_or("There is no result yet")?;
            if verb == "paste" {
                shared::paste(ctx, text).await?;
                return Ok(sdk::unchanged());
            }
            ui::copy_text(ctx, text, "Copied to the clipboard").await
        }
        "fill" => {
            let text = shared::clipboard_text(ctx).await?;
            if text.trim().is_empty() {
                return Err("There is no text on the clipboard".into());
            }
            state["input"] = json!(text);
            Ok(form(converter, state, Some(&input)).await)
        }
        "clear" => {
            state["input"] = json!("");
            Ok(form(converter, state, Some(&input)).await)
        }
        _ => Ok(form(converter, state, None).await),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let converter = CONVERTERS.iter().find(|converter| converter.command == command).ok_or("Unknown command")?;
    match op {
        RUN => {
            *state = json!({"input": "", "splitBy": " "});
            Ok(form(converter, state, None).await)
        }
        REFRESH => Ok(form(converter, state, None).await),
        ACTION => act(ctx, converter, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command by name, with an input and what must come out.
    const CASES: &[(&str, &str, &str)] = &[
        ("css-to-js", ".a { font-size: 12px; z-index: 2 }", "{\n  \".a\": {\n    \"fontSize\": \"12px\",\n    \"zIndex\": 2\n  }\n}"),
        ("html-to-jsx", "<p class=\"n\">Hi<br></p>", "<p className=\"n\">Hi<br /></p>"),
        ("html-to-markdown", "<h2>Hi</h2><p>a <b>b</b> <a href=\"/x\">c</a></p>", "## Hi\n\na **b** [c](/x)"),
        ("html-to-pug", "<p class=\"n\">Hi</p>", "p.n Hi"),
        ("markdown-to-pug", "# Hi\n\nyou", "h1 Hi\np you"),
        ("js-object-to-json", "{a: 'b', c: [0x10,],}", "{\n  \"a\": \"b\",\n  \"c\": [\n    16\n  ]\n}"),
        (
            "json-to-big-query",
            r#"{"id":1,"r":[{"ok":true}]}"#,
            "[\n  {\n    \"name\": \"id\",\n    \"type\": \"INTEGER\",\n    \"mode\": \"NULLABLE\"\n  },\n  {\n    \"name\": \"r\",\n    \"type\": \"RECORD\",\n    \"mode\": \"REPEATED\",\n    \"fields\": [\n      {\n        \"name\": \"ok\",\n        \"type\": \"BOOLEAN\",\n        \"mode\": \"NULLABLE\"\n      }\n    ]\n  }\n]",
        ),
        ("json-to-go-bson", r#"{"a":[1,"x"],"b":null}"#, "bson.M{\n\t\"a\": bson.A{\n\t\t1,\n\t\t\"x\",\n\t},\n\t\"b\": nil,\n}"),
        ("json-to-go-struct", r#"{"user_id":1,"name":"x"}"#, "type AutoGenerated struct {\n\tUserID int    `json:\"user_id\"`\n\tName   string `json:\"name\"`\n}"),
        ("json-to-graphql", r#"{"a":1,"b":[{"c":1.5}]}"#, "type Root {\n  a: Int\n  b: [B]\n}\n\ntype B {\n  c: Float\n}"),
        ("json-to-js-object", r#"{"a":"b","c-d":1}"#, "{\n  a: 'b',\n  'c-d': 1,\n}"),
        ("json-to-jsdoc", r#"{"a":[1]}"#, "/**\n * @typedef {Object} Root\n * @property {Array<number>} a\n */"),
        (
            "json-to-json-schema",
            r#"{"a":1}"#,
            "{\n  \"$schema\": \"http://json-schema.org/draft-07/schema#\",\n  \"title\": \"Root\",\n  \"type\": \"object\",\n  \"properties\": {\n    \"a\": {\n      \"type\": \"integer\"\n    }\n  },\n  \"required\": [\n    \"a\"\n  ]\n}",
        ),
        ("json-to-kotlin", r#"{"a":1,"b":null}"#, "data class Root(\n    val a: Int,\n    val b: Any? = null,\n)"),
        ("json-to-toml", r#"{"t":{"x":1},"a":"b"}"#, "a = \"b\"\n\n[t]\nx = 1"),
        ("json-to-typescript-type", r#"{"a":{"b":1}}"#, "export type Root = {\n  a: A;\n};\n\nexport type A = {\n  b: number;\n};"),
        ("json-to-typescript-interface", r#"{"a":[true]}"#, "export interface Root {\n  a: boolean[];\n}"),
        ("json-to-yaml", r#"{"a":[1,"yes"],"b":{}}"#, "a:\n  - 1\n  - 'yes'\nb: {}\n"),
        ("json-to-string", "{\"a\": 1}", "\"{\\\"a\\\": 1}\""),
        ("markdown-to-html", "# Hi\n\n- a", "<h1>Hi</h1>\n<ul>\n<li>a</li>\n</ul>"),
        ("pug-to-html", "p.n Hi", "<p class=\"n\">Hi</p>"),
        ("pug-to-markdown", "h1 Hi\np you", "# Hi\n\nyou"),
        ("string-to-color", "orange", "#ffa500"),
        ("string-to-regex", "bar baz", "/ba[rz]/"),
        ("string-to-json", "\"{\\\"a\\\": 1}\"", "{\"a\": 1}"),
        ("toml-to-json", "a = 1\n[t]\nb = \"й\"", "{\n  \"a\": 1,\n  \"t\": {\n    \"b\": \"й\"\n  }\n}"),
        ("toml-to-yaml", "a = [1, 2]", "a:\n  - 1\n  - 2\n"),
        ("yaml-to-json", "a: [1, x]", "{\n  \"a\": [\n    1,\n    \"x\"\n  ]\n}"),
        ("yaml-to-toml", "a:\n  b: true", "[a]\nb = true"),
    ];

    #[test]
    fn every_command_gives_its_known_result() {
        assert_eq!(CASES.iter().map(|case| case.0).collect::<Vec<_>>(), CONVERTERS.iter().map(|row| row.command).collect::<Vec<_>>());
        let mut wrong = vec![];
        for ((name, input, wanted), converter) in CASES.iter().zip(CONVERTERS) {
            let got = (converter.run)(input);
            if got.as_deref() != Ok(*wanted) {
                wrong.push(format!("{name}: {got:?}\n  wanted {wanted:?}"));
            }
            assert!((converter.run)("").is_err(), "{name} takes an empty text");
            assert!((converter.run)(converter.placeholder.split(" or ").next().unwrap().split(", o").next().unwrap()).is_ok(), "{name}: placeholder");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn odd_text_never_panics() {
        let long = "й👋{".repeat(3000);
        for converter in CONVERTERS {
            for input in ["👋", "{", "}", "\"", "<", "- a: [", "a = '", "#{", "\\", "\0", "[[[", "&", "é: é", long.as_str()] {
                let _ = (converter.run)(input);
            }
        }
    }
}
