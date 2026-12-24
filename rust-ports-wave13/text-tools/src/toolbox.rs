//! ToolBox: a list of small text tools. Each one runs on typed text, in an editor, or
//! directly on the clipboard.
mod css;
pub(crate) mod dates;
mod json;
mod sql;
mod text;
mod xml;
mod yaml;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Larger text would not fit into one reply of the app protocol.
const INPUT_LIMIT: usize = 4 * 1024 * 1024;
/// A view may hold 2 MB, and the editor shows the input and the result.
const SHOWN_LIMIT: usize = 700 * 1024;

struct Tool {
    id: &'static str,
    title: &'static str,
    about: &'static str,
    example: &'static str,
    keywords: &'static [&'static str],
    run: fn(&str) -> Result<String, String>,
    /// Offers a one-line field besides the editor.
    line: bool,
    clipboard: bool,
}

const fn line(id: &'static str, title: &'static str, about: &'static str, example: &'static str, keywords: &'static [&'static str], run: fn(&str) -> Result<String, String>) -> Tool {
    Tool { id, title, about, example, keywords, run, line: true, clipboard: true }
}

const fn page(id: &'static str, title: &'static str, about: &'static str, example: &'static str, keywords: &'static [&'static str], run: fn(&str) -> Result<String, String>) -> Tool {
    Tool { id, title, about, example, keywords, run, line: false, clipboard: true }
}

const SPACE: &[&str] = &["whitespace", "empty", "space"];
const FLIP: &[&str] = &["flip", "mirror", "invert"];
const NICE: &[&str] = &["prettify", "beautify"];

static GROUPS: &[(&str, &[Tool])] = &[
    ("Case", &[
        line("camelCase", "Camel Case", "Write words as camelCase", "order item id", &[], text::camel),
        line("startCase", "Start Case", "Begin each word with a capital", "order item id", &["title"], text::start),
        line("snakeCase", "Snake Case", "Write words as snake_case", "order item id", &["underscore"], text::snake),
        line("kebabCase", "Kebab Case", "Write words as kebab-case", "order item id", &["dash"], text::kebab),
        line("upCase", "Upper Case", "Make every letter a capital", "order", &["capital"], text::upper),
        line("downCase", "Lower Case", "Make every letter small", "ORDER", &["lower"], text::lower),
    ]),
    ("Convert", &[
        page("yamlToJson", "YAML to JSON", "Turn YAML into JSON", "name: Ada\ntags: [a, b]", &["markup"], yaml::to_json),
        page("javaScriptToJson", "JS Object to JSON", "Turn a JavaScript object into JSON", "{ name: 'Ada', id: 7 }", &["markup", "json5"], json::object_to_json),
        page("jsonToJavaScript", "JSON to JS Object", "Turn JSON into a JavaScript object", "{\"name\": \"Ada\", \"id\": 7}", &["markup", "json5"], json::json_to_object),
        page("JsonToYaml", "JSON to YAML", "Turn JSON into YAML", "{\"name\": \"Ada\", \"tags\": [1, 2]}", &["markup"], yaml::from_json),
        page("HexToString", "Hex to String", "Read hex bytes as UTF-8 text", "48656c6c6f", &["markup"], text::hex_to_text),
        page("StringToHex", "String to Hex", "Write text as UTF-8 hex bytes", "Hello", &["markup"], text::text_to_hex),
    ]),
    ("Date", &[
        line("dateToTimestamp", "Date to Timestamp", "Turn a date into Unix seconds", "2001-05-22 11:22:00", &["unix", "epoch"], dates::to_timestamp),
        line("dateToUtc", "Date to UTC", "Turn a date or timestamp into UTC", "2001-05-22 11:22:00", &["gmt"], dates::to_utc),
        line("timestampToDate", "Timestamp to Date", "Turn Unix seconds or milliseconds into a date", "1702400391", &["unix", "epoch"], dates::from_timestamp),
        line("timeToSeconds", "Time to Seconds", "Turn hh:mm:ss into seconds", "11:22:00", &["duration"], dates::to_seconds),
    ]),
    ("Format", &[
        page("formatJson", "Format JSON", "Indent JSON", "{\"a\": {\"b\": [1, 2]}}", NICE, json::format),
        page("minifyJson", "Minify JSON", "Remove the space around JSON tokens", "{ \"a\": 1 }", &["compress"], json::minify),
        page("escapeJson", "Escape JSON", "Turn text into a JSON string", "say \"hi\"", &["quote"], json::escape),
        page("unescapeJson", "Unescape JSON", "Turn a JSON string back into text", "\"say \\\"hi\\\"\"", &["unquote"], json::unescape),
        page("formatCss", "Format CSS", "Indent a stylesheet", ".a{margin:0;color:red}", &["prettify", "beautify", "stylesheets"], css::format),
        page("minifyCss", "Minify CSS", "Shrink a stylesheet and remove its comments", ".a { margin: 0 } /* note */", &["compress", "stylesheets"], css::minify),
        page("formatXml", "Format XML/HTML", "Indent XML or HTML", "<a><b>1</b><c/></a>", NICE, xml::format),
        page("minifyXml", "Minify XML/HTML", "Remove spare whitespace and comments from XML or HTML", "<a> <b>1</b> </a>", &["compress"], xml::minify),
        page("formatSql", "Format SQL", "Lay out an SQL query", "select id, name from users where id = 1", &["queries", "prettify", "beautify"], sql::format),
        page("minifySql", "Minify SQL", "Remove spare whitespace from an SQL query", "SELECT id\nFROM users", &["queries", "compress"], sql::minify),
    ]),
    ("Html", &[
        line("base64Encode", "Base64 Encode", "Write text as Base64", "Hello", &[], text::base64_encode),
        line("base64Decode", "Base64 Decode", "Read Base64 as text", "SGVsbG8=", &[], text::base64_decode),
        line("hexToRgb", "Hex to Rgb", "Turn a hex colour into RGB, without its opacity", "#51cf75", &["color", "colour"], text::hex_to_rgb),
        line("rgbToHex", "Rgb to Hex", "Turn an RGB colour into hex", "81,207,117", &["color", "colour"], text::rgb_to_hex),
        page("jwt", "JWT Decode", "Show what a JWT holds; the signature is not checked", "header.payload.signature", &["token"], text::jwt),
        line("urlEncode", "URL Encode", "Escape text for a URL", "a b&c", &["percent"], text::url_encode),
        line("urlDecode", "URL Decode", "Read escaped URL text", "a%20b%26c", &["percent"], text::url_decode),
    ]),
    ("Number", &[Tool {
        id: "numberRandom",
        title: "Random Number",
        about: "Pick a whole number between two limits",
        example: "1,100",
        keywords: &["dice"],
        run: text::random,
        line: true,
        clipboard: false,
    }]),
    ("String", &[
        line("countWords", "Count Words", "Count the words in text", "two words", &["length"], text::count_words),
        page("countLines", "Count Lines", "Count the lines in text", "one\ntwo", &["length"], text::count_lines),
        line("countCharacters", "Count Characters", "Count the characters in text", "hello", &["length"], text::count_characters),
        line("trim", "Trim", "Remove whitespace at both ends", "  text  ", SPACE, text::trim),
        line("trimStart", "Trim Start", "Remove whitespace at the start", "  text", SPACE, text::trim_start),
        line("trimEnd", "Trim End", "Remove whitespace at the end", "text  ", SPACE, text::trim_end),
        page("reverseLines", "Reverse Lines", "Mirror each line; the order of lines stays", "abc\n123", FLIP, text::reverse_lines),
        line("reverseString", "Reverse String", "Mirror the whole text", "abc", FLIP, text::reverse),
    ]),
];

fn find(id: &str) -> Option<&'static Tool> {
    GROUPS.iter().flat_map(|(_, tools)| *tools).find(|tool| tool.id == id)
}

async fn convert(tool: &'static Tool, input: &str) -> Result<String, String> {
    if input.len() > INPUT_LIMIT {
        return Err("This text is too large. The limit is 4 MB.".into());
    }
    let (run, input) = (tool.run, input.to_owned());
    tokio::task::spawn_blocking(move || run(&input))
        .await
        .unwrap_or_else(|_| Err("This tool could not process that text".into()))
}

fn effect(mut reply: Value, kind: &str, style: &str, title: &str, message: &str) -> Value {
    reply["effects"] = json!([{"kind": kind, "style": style, "title": title, "message": message}]);
    reply
}

fn list(state: &mut Value) -> Value {
    *state = json!({});
    let mut view = ui::View::default();
    let sections = GROUPS
        .iter()
        .map(|(group, tools)| {
            let rows = tools
                .iter()
                .map(|tool| {
                    let mut actions = vec![];
                    if tool.line {
                        actions.push(view.action("Type Text", "line", tool.id));
                    } else {
                        actions.push(view.action("Open Editor", "page", tool.id));
                    }
                    if tool.clipboard {
                        actions.push(view.action("Convert Clipboard", "clipboard", tool.id));
                    }
                    if tool.line {
                        actions.push(view.action("Open Editor", "page", tool.id));
                    }
                    let mut row = ui::list_item(tool.id, tool.title, "", Some(tool.about), actions);
                    row["props"]["keywords"] = json!(tool.keywords);
                    row
                })
                .collect();
            ui::section(group, rows)
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search tools"}), sections);
    let mut reply = view.finish(state, "ToolBox", root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// Ids that stay the same between replies, so that fast typing never meets an outdated one.
fn fixed(view: &mut ui::View, id: &str, title: &str) -> String {
    view.routes.insert(id.into(), json!({"verb": id, "data": null}));
    if !title.is_empty() {
        view.actions.push(json!({"kind": "submit-form", "id": id, "title": title}));
    }
    id.into()
}

/// The input screen. `fill` puts text into the field; without it the user's text stays.
fn editor(state: &mut Value, tool: &'static Tool, fill: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let (result, error) = (ui::text(state, "result").to_owned(), ui::text(state, "error").to_owned());
    let mut actions = vec![fixed(&mut view, "copy-result", "Copy Result"), fixed(&mut view, "copy-input", "Copy Input")];
    if !tool.clipboard {
        actions.push(fixed(&mut view, "again", "Pick Another Number"));
    }
    let change = fixed(&mut view, "input", "");
    let mut field = json!({"id": "query", "title": "Text", "placeholder": tool.example, "actionId": change});
    if let Some(fill) = fill {
        field["value"] = json!(fill);
    }
    if !error.is_empty() {
        field["error"] = json!(error);
    }
    let kind = if state["page"] == true { "Form.TextArea" } else { "Form.TextField" };
    let shown = if result.len() > SHOWN_LIMIT { "" } else { &result };
    let mut children = vec![
        ui::node("Form.Description", json!({"text": tool.about}), vec![]),
        ui::node(kind, field, vec![]),
        ui::node("Form.TextArea", json!({"id": "result", "title": "Result", "value": shown}), vec![]),
    ];
    if shown.len() < result.len() {
        let text = format!("The result is ready but too large to show ({} KB). Copy it instead.", result.len() / 1024);
        children.push(ui::node("Form.Description", json!({"text": text}), vec![]));
    }
    let back = fixed(&mut view, "back", "");
    let title = format!("ToolBox - {}", tool.title);
    let root = ui::node(
        "Form",
        json!({"navigationTitle": title, "actionIds": actions, "backActionId": back}),
        children,
    );
    let mut reply = view.finish(state, &title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// Runs the tool on `input` and remembers what came out.
async fn update(state: &mut Value, tool: &'static Tool, input: &str) {
    let result = if input.is_empty() { Ok(String::new()) } else { convert(tool, input).await };
    state["input"] = json!(input);
    state["result"] = json!(result.as_deref().unwrap_or_default());
    state["error"] = json!(result.err().unwrap_or_default());
}

/// What the "Action after copy" preference asks for.
async fn copied(ctx: &ExtensionContext, payload: &Value, state: &mut Value, message: &str) -> CoreResult {
    match payload["preferences"]["copy"].as_str() {
        Some("back") => {}
        Some("exit") => {
            let session = json!({"sessionId": payload["sessionId"], "clearSearch": true});
            if ctx.host("host.navigation.popToRoot", session).await.is_ok() {
                return Ok(sdk::no_view(message));
            }
        }
        _ => return Ok(sdk::no_view(message)),
    }
    Ok(effect(list(state), "hud", "success", message, ""))
}

async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

async fn clipboard(ctx: &ExtensionContext, payload: &Value, state: &mut Value, tool: &'static Tool) -> CoreResult {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
    let input = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned();
    if input.is_empty() {
        *state = json!({"tool": tool.id, "page": true});
        let view = editor(state, tool, Some(""));
        return Ok(effect(view, "toast", "failure", "There is no text on the clipboard", ""));
    }
    let error = match convert(tool, &input).await {
        Ok(result) if result.is_empty() => "There is nothing to convert, so the clipboard was not changed".into(),
        Ok(result) if result == input => {
            return Ok(sdk::no_view("The text already looks like this, so the clipboard was not changed"))
        }
        Ok(result) => {
            copy(ctx, &result).await?;
            return copied(ctx, payload, state, "Copied the result").await;
        }
        Err(error) => error,
    };
    // Too much text for the editor would make the whole view fail.
    let input = if input.len() > SHOWN_LIMIT { String::new() } else { input };
    *state = json!({"tool": tool.id, "page": true, "input": input, "error": error});
    let view = editor(state, tool, Some(&input));
    Ok(effect(view, "toast", "failure", &error, ""))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let open = state["tool"].as_str().and_then(find);
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(match open {
            Some(tool) => editor(state, tool, None),
            None => list(state),
        });
    };
    if let Some(tool) = data.as_str().and_then(find) {
        if verb == "clipboard" {
            return clipboard(ctx, payload, state, tool).await;
        }
        *state = json!({"tool": tool.id, "page": verb == "page"});
        return Ok(editor(state, tool, Some("")));
    }
    let Some(tool) = open else {
        return Ok(list(state));
    };
    let form = &payload["formValues"];
    let input = form["value"].as_str().filter(|_| verb == "input").or_else(|| form["query"].as_str());
    let input = input.unwrap_or(ui::text(state, "input")).to_owned();
    if verb == "back" {
        return Ok(list(state));
    }
    if verb != "copy-result" || input != ui::text(state, "input") {
        update(state, tool, &input).await;
    }
    if !verb.starts_with("copy-") {
        return Ok(editor(state, tool, None));
    }
    let (text, message) = match verb.as_str() {
        "copy-input" => (input, "Copied the input"),
        _ => (ui::text(state, "result").to_owned(), "Copied the result"),
    };
    if text.is_empty() {
        let error = ui::text(state, "error").to_owned();
        let title = if error.is_empty() { "There is nothing to copy" } else { &error };
        return Ok(effect(editor(state, tool, None), "toast", "failure", title, ""));
    }
    copy(ctx, &text).await?;
    copied(ctx, payload, state, message).await
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => Ok(list(state)),
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_listed_once_and_its_example_works() {
        let tools: Vec<&Tool> = GROUPS.iter().flat_map(|(_, tools)| *tools).collect();
        assert_eq!(tools.len(), 42);
        for tool in tools {
            assert!(std::ptr::eq(find(tool.id).unwrap(), tool), "{}", tool.id);
            let result = (tool.run)(tool.example);
            if tool.id == "jwt" {
                assert!(result.is_err());
            } else {
                assert!(!result.unwrap_or_else(|error| panic!("{}: {error}", tool.id)).is_empty());
            }
        }
    }

    #[test]
    fn no_tool_panics_on_odd_input() {
        let long = "я👋 {\"'<[(/*--#$".repeat(3000);
        let odd = ["", " ", "\u{0}", "👋", "Привет, мир", "'", "\"", "<", "</", "<!", "<a", "{", "[", "#", "$", "$a$", "%", "\\", "/*", "--", "`", "url(", "@", "-", ":", "0x", "a:", "é\u{301}\r\n", "&a *a", "- - -", "?", "🇰🇿T1:2", "١٢:٣٤", "2001-é5-2", "é001-05", "(", "Z", ":Z", ":GMT", "+", long.as_str()];
        for tool in GROUPS.iter().flat_map(|(_, tools)| *tools) {
            for input in odd {
                let _ = (tool.run)(input);
            }
        }
    }
}
