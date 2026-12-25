//! CyberChef: opens the selected or copied text in CyberChef with one operation already set up.
use crate::shared::{self, ACTION, REFRESH, RUN};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const HOME: &str = "https://gchq.github.io/CyberChef";
const CATEGORIES: &str = "https://raw.githubusercontent.com/gchq/CyberChef/master/src/core/config/Categories.json";

/// Command, the operation with its arguments as CyberChef writes them, and whether the operation
/// makes something out of nothing. `\n` and `\t` stay two characters: CyberChef reads them itself.
const RECIPES: &[(&str, &str, bool)] = &[
    ("to-base64", "To_Base64('A-Za-z0-9+/=')", false),
    ("from-base64", "From_Base64('A-Za-z0-9+/=',true,false)", false),
    ("csv-to-json", r"CSV_to_JSON(',','\r\n','Array of dictionaries')", false),
    ("json-to-csv", r"JSON_to_CSV(',','\r\n')", false),
    ("jwt-decode", "JWT_Decode()", false),
    ("url-encode", "URL_Encode(false)", false),
    ("url-decode", "URL_Decode()", false),
    ("generate-uuid", "Generate_UUID()", true),
    ("generate-qr-code", "Generate_QR_Code('PNG',5,4,'Medium')", false),
    ("generate-lorem-ipsum", "Generate_Lorem_Ipsum(3,'Paragraphs')", true),
    ("convert-area", "Convert_area('Square metre (sq m)','Square metre (sq m)')", false),
    ("convert-mass", "Convert_mass('Yoctogram (yg)','Yoctogram (yg)')", false),
    ("parse-color-code", "Parse_colour_code()", false),
    ("unescape-string", "Unescape_string()", false),
    ("escape-string", "Escape_string('Special chars','Single',false,true,false)", false),
    ("pseudo", "Pseudo-Random_Number_Generator(32,'Hex')", true),
    ("convert-speed", "Convert_speed('Metres per second (m/s)','Metres per second (m/s)')", false),
    ("convert-distance", "Convert_distance('Nanometres (nm)','Nanometres (nm)')", false),
    ("to-upper-case", "To_Upper_case('All')", false),
    ("regular-expression", "Regular_expression('User defined','',true,true,false,false,false,false,'Highlight matches')", false),
    ("find-replace", "Find_/_Replace({'option':'Regex','string':''},'',true,false,true,false)", false),
    ("pad-lines", "Pad_lines('Start',5,' ')", false),
    ("sort", "Sort('Line feed',false,'Alphabetical (case sensitive)')", false),
    ("count-occurrences", "Count_occurrences({'option':'Regex','string':''})", false),
    ("unique", "Unique('Line feed',false)", false),
    ("tail", "Tail('Line feed',10)", false),
    ("head", "Head('Line feed',10)", false),
    ("split", r"Split(',','\n')", false),
    ("shuffle", "Shuffle('Line feed')", false),
    ("reverse", "Reverse('Character')", false),
    ("to-table", r"To_Table(',','\r\n',false,'ASCII')", false),
    ("add-line-numbers", "Add_line_numbers()", false),
    ("remove-line-numbers", "Remove_line_numbers()", false),
    ("swap-case", "Swap_case()", false),
    ("to-lower-case", "To_Lower_case()", false),
    ("remove-whitespace", "Remove_whitespace(true,true,true,true,true,false)", false),
    ("translate-date-time-format", "Translate_DateTime_Format('Standard date and time','DD/MM/YYYY HH:mm:ss','UTC','dddd Do MMMM YYYY HH:mm:ss Z z','UTC')", false),
    ("get-time", "Get_Time('Seconds (s)')", true),
    ("to-unix-timestamp", "To_UNIX_Timestamp('Seconds (s)',true,true)", false),
    ("from-unix-timestamp", "From_UNIX_Timestamp('Seconds (s)')", false),
    ("parse-date-time", "Parse_DateTime('Standard date and time','DD/MM/YYYY HH:mm:ss','UTC')", false),
    ("extract-file-paths", "Extract_file_paths(true,true,false,false,false)", false),
    ("extract-dates", "Extract_dates(false)", false),
    ("extract-email-addresses", "Extract_email_addresses(false,false,false)", false),
    ("extract-domains", "Extract_domains(false,false,false)", false),
    ("extract-ip-addresses", "Extract_IP_addresses(true,false,false,false,false,false)", false),
    ("generic-code-beautify", "Generic_Code_Beautify()", false),
    ("md5", "MD5()", false),
    ("syntax-highlighter", "Syntax_highlighter('auto detect')", false),
    ("render-markdown", "Render_Markdown(false,true)", false),
    ("javascript-minify", "JavaScript_Minify()", false),
    ("javascript-beautify", r"JavaScript_Beautify('\t','Auto',true,true)", false),
    ("json-beautify", "JSON_Beautify('    ',false,true)", false),
    ("json-minify", "JSON_Minify()", false),
    ("sql-beautify", r"SQL_Beautify('\t')", false),
    ("css-beautify", r"CSS_Beautify('\t')", false),
    ("css-minify", "CSS_Minify(false)", false),
    ("diff", r"Diff('\n\n','Character',true,true,false,false)", false),
    ("to-snake-case", "To_Snake_case(false)", false),
    ("to-kebab-case", "To_Kebab_case(false)", false),
    ("to-camel-case", "To_Camel_case(false)", false),
];

/// The CyberChef to use, without a trailing slash.
fn home(payload: &Value) -> Result<String, String> {
    let chosen = shared::setting(payload, "cyberChefUrl").trim();
    let address = if chosen.is_empty() { HOME } else { chosen };
    let address = address.split('#').next().unwrap_or_default().trim_end_matches('/');
    match web::safe_link(address) {
        Some(_) => Ok(address.to_owned()),
        None => Err("The CyberChef Instance URL in the extension settings is not a web address".into()),
    }
}

fn link(home: &str, recipe: &str, input: &str) -> String {
    let recipe = sdk::encode_component(recipe);
    if input.is_empty() {
        return format!("{home}/#recipe={recipe}");
    }
    let input = base64::engine::general_purpose::STANDARD.encode(input);
    format!("{home}/#recipe={recipe}&input={}", sdk::encode_component(&input))
}

/// Opens CyberChef. A text that does not fit into a link goes to the clipboard instead, so that
/// it can be pasted into the input box. Returns what to tell the person.
async fn open(ctx: &ExtensionContext, home: &str, recipe: &str, input: &str) -> Result<&'static str, String> {
    let whole = link(home, recipe, input);
    if web::safe_link(&whole).is_some() {
        ui::open_url(ctx, &whole).await?;
        return Ok("Opened in CyberChef");
    }
    shared::copy(ctx, input).await?;
    ui::open_url(ctx, &link(home, recipe, "")).await?;
    Ok("This text is too long for a link. It is on the clipboard: paste it into the Input box.")
}

async fn run(ctx: &ExtensionContext, command: &str, payload: &Value) -> Result<&'static str, String> {
    let known = RECIPES.iter().find(|(name, ..)| *name == command);
    let (_, recipe, from_nothing) = known.ok_or("Unknown command")?;
    let home = home(payload)?;
    let input = if *from_nothing { String::new() } else { shared::selection_or_clipboard(ctx, true).await? };
    if input.is_empty() && !from_nothing {
        return Err("There is no text to work on. Select or copy some text first.".into());
    }
    open(ctx, &home, recipe, &input).await
}

/// Every operation once, with the first group that lists it.
fn operations(categories: &Value) -> Result<Value, String> {
    let mut seen = HashSet::new();
    let mut rows = vec![];
    for category in categories.as_array().ok_or("CyberChef's list of operations has changed and cannot be read")? {
        let names = category["ops"].as_array().into_iter().flatten().filter_map(Value::as_str);
        for name in names.filter(|name| !name.is_empty() && name.len() < 200) {
            if seen.insert(name) {
                rows.push(json!([name, ui::text(category, "name")]));
            }
        }
    }
    if rows.is_empty() {
        return Err("CyberChef's list of operations is empty".into());
    }
    Ok(Value::Array(rows))
}

async fn load(state: &mut Value) {
    let found = web::Request::get(CATEGORIES).json().await.and_then(|reply| operations(&reply));
    match found {
        Ok(rows) => *state = json!({"rows": rows}),
        Err(reason) => state["error"] = json!(reason),
    }
}

fn list(state: &mut Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = state["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(at, row)| {
            let (name, group) = (row[0].as_str().unwrap_or_default(), row[1].as_str().unwrap_or_default());
            let open = view.action("Open Recipe in CyberChef", "recipe", name);
            ui::list_item(&format!("op-{at}"), name, group, None, vec![open, refresh.clone()])
        })
        .collect();
    let children = if rows.is_empty() {
        let reason = ui::text(state, "error").to_owned();
        vec![ui::empty("List.EmptyView", "The operations could not be loaded", &reason, &[refresh])]
    } else {
        rows
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search CyberChef recipes..."}), children);
    shared::finish(view, state, "Search CyberChef", root)
}

async fn search(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({});
            load(state).await;
            Ok(list(state))
        }
        REFRESH => {
            load(state).await;
            Ok(list(state))
        }
        ACTION => match ui::route(state, payload) {
            Some((verb, name)) if verb == "recipe" => {
                let recipe = format!("{}()", name.as_str().unwrap_or_default().replace(' ', "_"));
                let home = home(payload)?;
                shared::step_aside(ctx).await?;
                let work = async {
                    let input = shared::selection_or_clipboard(ctx, true).await?;
                    open(ctx, &home, &recipe, &input).await
                };
                let said = work.await;
                Ok(ui::hud(shared::back_on_error(ctx, said).await?))
            }
            _ => {
                load(state).await;
                Ok(list(state))
            }
        },
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "search" {
        return search(ctx, op, payload, state).await;
    }
    if op != RUN {
        return Ok(sdk::unchanged());
    }
    shared::step_aside(ctx).await?;
    let said = run(ctx, command, payload).await;
    Ok(sdk::no_view(shared::back_on_error(ctx, said).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_recipe_has_the_shape_cyberchef_reads() {
        for (command, recipe, _) in RECIPES {
            let (name, args) = recipe.split_once('(').unwrap();
            assert!(!name.is_empty() && !name.contains([' ', '\'']), "{command}");
            // What CyberChef does itself: single quotes become double quotes, then it is JSON.
            let args = args.strip_suffix(')').unwrap().replace('\'', "\"");
            assert!(serde_json::from_str::<Value>(&format!("[{args}]")).is_ok(), "{command}: {args}");
        }
        let names: HashSet<_> = RECIPES.iter().map(|(name, ..)| name).collect();
        assert_eq!((names.len(), RECIPES.len()), (61, 61));
    }

    #[test]
    fn links_carry_recipe_and_input() {
        assert_eq!(link(HOME, "MD5()", "Hi?>"), "https://gchq.github.io/CyberChef/#recipe=MD5()&input=SGk%2FPg%3D%3D");
        assert_eq!(link(HOME, "MD5()", ""), "https://gchq.github.io/CyberChef/#recipe=MD5()");
    }

    #[test]
    fn operations_are_listed_once() {
        let list = json!([{"name": "Favourites", "ops": []}, {"name": "A", "ops": ["MD5", "Find / Replace"]}, {"name": "B", "ops": ["MD5", 5]}]);
        assert_eq!(operations(&list).unwrap(), json!([["MD5", "A"], ["Find / Replace", "A"]]));
        for bad in [json!({}), json!([]), json!([{"name": 1}])] {
            assert!(operations(&bad).is_err());
        }
    }

    #[test]
    fn the_instance_address_is_checked() {
        let home = |url: &str| home(&json!({"preferences": {"cyberChefUrl": url}}));
        assert_eq!(home("").unwrap(), HOME);
        assert_eq!(home(" http://localhost:8000/chef/#x ").unwrap(), "http://localhost:8000/chef");
        assert!(home("javascript:alert(1)").is_err());
    }
}
