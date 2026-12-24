//! Quicktype: turns a JSON sample into types, and code that reads and writes them, in one of
//! nineteen languages. The conversion runs here; nothing is sent anywhere.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod compiled;
mod model;
mod scripts;
mod write;

use model::Model;

/// The most JSON that is converted, and the most code that fits on the screen.
const MOST_INPUT: usize = 500_000;
const MOST_CODE: usize = 100_000;

type Writer = fn(&Model) -> String;

/// Name, code block language, writer.
const LANGUAGES: [(&str, &str, Writer); 19] = [
    ("Swift", "swift", compiled::swift),
    ("C#", "csharp", compiled::csharp),
    ("C++", "cpp", compiled::cpp),
    ("Crystal", "crystal", compiled::crystal),
    ("Dart", "dart", compiled::dart),
    ("Elm", "elm", scripts::elm),
    ("Flow", "javascript", scripts::flow),
    ("Go", "go", compiled::go),
    ("Haskell", "haskell", compiled::haskell),
    ("Java", "java", compiled::java),
    ("JavaScript PropTypes", "javascript", scripts::prop_types),
    ("JavaScript", "javascript", scripts::javascript),
    ("Kotlin", "kotlin", compiled::kotlin),
    ("Objective-C", "objectivec", compiled::objective_c),
    ("Pike", "c", scripts::pike),
    ("Python", "python", scripts::python),
    ("Ruby", "ruby", scripts::ruby),
    ("Rust", "rust", compiled::rust),
    ("TypeScript", "typescript", scripts::typescript),
];

struct Code {
    language: &'static str,
    marker: &'static str,
    text: String,
}

fn generate(form: &Value) -> Result<Code, String> {
    let sample = ui::text(form, "textarea").trim().trim_start_matches('\u{feff}');
    if sample.is_empty() {
        return Err("Paste some JSON first".into());
    }
    if sample.len() > MOST_INPUT {
        return Err("This JSON is larger than 500 KB. A shorter sample gives the same types".into());
    }
    let sample: Value = serde_json::from_str(sample).map_err(|error| {
        let place = format!("line {}, column {}", error.line(), error.column());
        if error.is_eof() { format!("This JSON ends too early, at {place}") } else { format!("This is not valid JSON: look at {place}") }
    })?;
    let chosen = ui::text(form, "dropdown");
    let known = LANGUAGES.iter().find(|(name, ..)| *name == chosen);
    let (language, marker, writer) = known.ok_or("Choose a language from the list")?;
    let text = writer(&Model::new(ui::text(form, "title"), &sample));
    Ok(Code { language, marker, text: format!("{}\n", text.trim_end()) })
}

/// Code between fences that are longer than any row of backticks in it.
fn block(code: &Code) -> String {
    let longest = code.text.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat((longest + 1).max(3));
    let shown = ui::bounded(&code.text, MOST_CODE);
    let note = if shown.len() < code.text.len() { "Only the beginning is shown here. The whole code was copied.\n\n" } else { "" };
    format!("{note}{fence}{}\n{}\n{fence}", code.marker, shown.trim_end())
}

fn form(state: &mut Value) -> Value {
    let form = state["form"].clone();
    let mut view = ui::View::default();
    let convert = view.submit("Convert", "convert", Value::Null);
    let languages = LANGUAGES
        .iter()
        .map(|(name, ..)| ui::node("Form.Dropdown.Item", json!({"value": name, "title": name}), vec![]))
        .collect();
    let mut fields = vec![];
    if let Some(error) = state["error"].as_str() {
        fields.push(ui::node("Form.Description", json!({"title": "Not converted", "text": error}), vec![]));
    }
    fields.extend([
        ui::node(
            "Form.TextField",
            json!({"id": "title", "title": "Model Name", "placeholder": "WeatherModel", "value": form["title"]}),
            vec![],
        ),
        ui::node(
            "Form.TextArea",
            json!({"id": "textarea", "title": "Raw JSON Data", "placeholder": "Paste JSON here", "value": form["textarea"]}),
            vec![],
        ),
        ui::node("Form.Separator", json!({}), vec![]),
        ui::node("Form.Dropdown", json!({"id": "dropdown", "title": "Language", "value": form["dropdown"]}), languages),
    ]);
    kit::finish(view, state, "Quicktype", ui::node("Form", json!({"actionIds": [convert]}), fields))
}

fn result(state: &mut Value, code: &Code) -> Value {
    let mut view = ui::View::default();
    let actions = vec![view.action("Copy Code", "copy", Value::Null), view.action("Change the Input", "back", Value::Null)];
    let back = view.callback("back", Value::Null);
    let props = json!({"markdown": block(code), "actionIds": actions, "backActionId": back});
    kit::finish(view, state, &format!("{} Code", code.language), ui::node("Detail", props, vec![]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == kit::RUN {
        *state = json!({"screen": "form", "form": {"title": "EmptyModel", "textarea": "", "dropdown": LANGUAGES[0].0}});
        return Ok(form(state));
    }
    let (verb, _) = match op {
        kit::ACT => ui::route(state, payload).unwrap_or_default(),
        _ => Default::default(),
    };
    match verb.as_str() {
        "convert" => {
            let values = &payload["formValues"];
            // One byte more than allowed is enough to see that it is too long.
            let sample = ui::bounded(ui::text(values, "textarea"), MOST_INPUT + 1);
            state["form"] = json!({
                "title": ui::clean_line(ui::text(values, "title"), 200),
                "textarea": sample,
                "dropdown": ui::clean_line(ui::text(values, "dropdown"), 60),
            });
            state["error"] = Value::Null;
            let input = state["form"].clone();
            let code = tokio::task::spawn_blocking(move || generate(&input)).await.map_err(|_| "The conversion was interrupted")?;
            let code = match code {
                Ok(code) => code,
                Err(reason) => {
                    state["error"] = json!(reason);
                    return Ok(form(state));
                }
            };
            state["screen"] = json!("code");
            let copied = ui::copy_text(ctx, &code.text, "Copied the code to the clipboard").await;
            let mut view = result(state, &code);
            view["effects"] = match copied {
                Ok(notice) => notice["effects"].clone(),
                Err(reason) => ui::toast("The code was not copied", &reason, false)["effects"].clone(),
            };
            Ok(view)
        }
        "copy" => ui::copy_text(ctx, &generate(&state["form"])?.text, "Copied the code to the clipboard").await,
        "back" => {
            state["screen"] = json!("form");
            Ok(form(state))
        }
        // The app redraws from the last view; there is nothing to update.
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{"id": 7, "user-name": "Ann", "type": "x", "score": 1.5, "ok": true, "tags": ["a", null], "nothing": null,
        "items": [{"class": "a", "size": 1}, {"class": "b"}], "home": {"lat": 1.5}, "work": null, "mixed": [1, "a"],
        "byDay": {"2026-01-01": {"lat": 2.5}}, "empty": [], "$\"#{\u0001": 1, "\u0438": 2}"##;

    fn code(language: &str, sample: &str) -> String {
        generate(&json!({"title": "weather model", "textarea": sample, "dropdown": language})).unwrap().text
    }

    /// The same lines in this order; indents and the lines between do not matter.
    fn assert_lines(language: &str, expected: &[&str]) {
        let code = code(language, SAMPLE);
        let mut lines = code.lines().map(str::trim);
        for line in expected {
            assert!(lines.any(|found| found == *line), "{language}: no {line:?} in its place in\n{code}");
        }
    }

    #[test]
    fn every_language_writes_the_model() {
        assert_lines("Swift", &["struct WeatherModel: Codable {", "var id: Int", "var type: String", "var tags: [String?]", "var nothing: JSONValue?",
            "var items: [Item]", "case userName = \"user-name\"", "case field = \"$\\\"#{\\u{1}\"", "struct Home: Codable {", "var size: Int?", "enum JSONValue: Codable {"]);
        assert_lines("C#", &["public class WeatherModel", "[JsonPropertyName(\"user-name\")]", "public string UserName { get; set; } = default!;",
            "public JsonElement? Nothing { get; set; }", "public List<Item> Items { get; set; } = default!;", "public class Item", "public string Class { get; set; } = default!;", "public long? Size { get; set; }"]);
        assert_lines("C++", &["struct Item {", "std::string class_;", "std::optional<std::int64_t> size;", "struct WeatherModel {", "std::int64_t id{};",
            "std::vector<nlohmann::json> tags;", "std::map<std::string, Home> by_day;", "json.at(\"$\\\"#{\\001\").get_to(value.field);"]);
        assert_lines("Crystal", &["class Item", "@[JSON::Field(key: \"class\")]", "property class_ : String", "property size : Int64 | Nil", "property tags : Array(String | Nil)", "property mixed : Array(Int64 | String)"]);
        assert_lines("Dart", &["final String type;", "final List<String?> tags;", "final List<Item> items;", "required this.id,", "this.work,",
            "items: (json[\"items\"] as List).map((item1) => Item.fromJson(item1 as Map<String, dynamic>)).toList(),", "\"\\$\\\"#{\\u{1}\": field,", "final String class_;"]);
        assert_lines("Elm", &["type alias WeatherModel =", "{ id : Int", ", tags : List (Maybe String)", "|> optional \"nothing\" (D.nullable D.value) Nothing", ", ( \"items\", E.list encodeItem value.items )"]);
        assert_lines("Flow", &["// @flow", "export type WeatherModel = {", "\"user-name\": string,", "nothing?: any,", "size?: number | null,"]);
        assert_lines("Go", &["type WeatherModel struct {", "type Item struct {", "Class string `json:\"class\"`", "Size  *int64 `json:\"size,omitempty\"`"]);
        assert_lines("Haskell", &["data WeatherModel = WeatherModel", "{ weatherModelId :: Int", ", weatherModelTags :: [(Maybe Text)]", "<$> o .: \"id\"", "<*> o .:? \"nothing\"", "data Item = Item"]);
        assert_lines("Java", &["public static WeatherModel parse(String json) throws JsonProcessingException {", "@JsonProperty(\"id\") long id,", "@JsonProperty(\"items\") List<Item> items,",
            "public record Item(", "@JsonProperty(\"class\") String class_,", "@JsonInclude(JsonInclude.Include.NON_NULL) @JsonProperty(\"size\") Long size"]);
        assert_lines("JavaScript PropTypes", &["export const Item = PropTypes.shape({", "class: PropTypes.string.isRequired,", "size: PropTypes.number,", "mixed: PropTypes.arrayOf(PropTypes.oneOfType([PropTypes.number, PropTypes.string])).isRequired,"]);
        assert_lines("JavaScript", &["* @typedef {{", "*   \"user-name\": string,", "* }} WeatherModel", "function toWeatherModel(json) {"]);
        assert_lines("Kotlin", &["data class WeatherModel(", "@SerialName(\"user-name\") val userName: String,", "val nothing: JsonElement? = null,", "@SerialName(\"\\$\\\"#{\\u0001\") val field: Long,", "@SerialName(\"class\") val class_: String,"]);
        assert_lines("Objective-C", &["@interface Item : NSObject", "@property (nonatomic, strong, nullable) NSNumber *size;", "@property (nonatomic, strong) NSArray<Item *> *items;",
            "_items = MapArray(dictionary[@\"items\"], ^id(id item1) { return [[Item alloc] initWithDictionary:item1]; });"]);
        assert_lines("Pike", &["class Item {", "string class_;", "mixed size = Val.null;", "value->items = map(json[\"items\"], lambda(mixed item1) { return Item_from_json(item1); });"]);
        assert_lines("Python", &["class Item:", "class_: str", "size: Optional[int] = None", "class WeatherModel:", "mixed: List[Union[int, str]]", "items=[Item.from_dict(item1) for item1 in data[\"items\"]],"]);
        assert_lines("Ruby", &["class Item", "attr_accessor :class_", "value.items = data[\"items\"].map { |item1| Item.from_data(item1) }", "\"$\\\"\\#{\\u0001\" => @field,"]);
        assert_lines("Rust", &["pub struct WeatherModel {", "#[serde(rename = \"user-name\")]", "pub user_name: String,", "#[serde(rename = \"$\\\"#{\\u{1}\")]", "pub struct Item {", "pub class: String,", "pub size: Option<i64>,"]);
        assert_lines("TypeScript", &["export interface WeatherModel {", "tags: (string | null)[];", "nothing?: any;", "mixed: (number | string)[];", "byDay: { [key: string]: Home };", "export interface Item {", "size?: number | null;"]);
    }

    #[test]
    fn any_document_has_a_result_in_any_language() {
        let samples = ["1", "null", "\"\\u0438\"", "true", "[]", "{}", "[[1, null], []]", "[{\"a\": [{\"b\": {}}]}, null]", "{\"\": 1, \"a b\": {\"\\ud83c\\udf89\": null}, \"*/\": 1, \"```\": 2}"];
        for (language, ..) in LANGUAGES {
            for sample in samples {
                let code = code(language, sample);
                let named = code.replace('_', "").to_lowercase().contains("weathermodel");
                assert!(named && !code.contains('%'), "{language} {sample}\n{code}");
            }
        }
        assert!(code("JavaScript", samples[8]).contains("\"*\\/\": number"));
        let hard = generate(&json!({"title": "", "textarea": samples[8], "dropdown": "Go"})).unwrap();
        assert!(hard.text.contains("type EmptyModel struct"));
        assert!(block(&hard).starts_with("````go\n") && block(&hard).ends_with("\n````"));
    }

    #[test]
    fn unusable_input_is_explained() {
        let error = |sample: &str, language: &str| generate(&json!({"title": "a", "textarea": sample, "dropdown": language})).err().unwrap();
        assert_eq!(error(" \n", "Go"), "Paste some JSON first");
        assert_eq!(error("{\"a\": 1,\n \u{043F}}", "Go"), "This is not valid JSON: look at line 2, column 2");
        assert_eq!(error("{\"a\": [", "Go"), "This JSON ends too early, at line 1, column 7");
        assert_eq!(error("1", "Cobol"), "Choose a language from the list");
        assert!(error(&"[".repeat(500), "Go").starts_with("This is not valid JSON"));
        assert!(error(&"1".repeat(MOST_INPUT + 1), "Go").contains("larger than 500 KB"));
    }

    #[test]
    fn long_code_is_shortened_only_on_the_screen() {
        let sample = json!((0..4000).map(|n| (format!("a_rather_long_key_{n}"), json!(n))).collect::<serde_json::Map<_, _>>()).to_string();
        let code = generate(&json!({"title": "Big", "textarea": sample, "dropdown": "Java"})).unwrap();
        assert!(code.text.len() > MOST_CODE && code.text.contains("aRatherLongKey3999"));
        assert!(block(&code).starts_with("Only the beginning") && block(&code).len() < MOST_CODE + 200);
    }
}
