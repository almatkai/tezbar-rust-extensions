//! The launch form of a template: which fields it has and what is sent.
use crate::kit::{self, array, show, text};
use serde_json::{json, Map, Value};

/// What a template can ask for: the flag, the name in the request and the label.
const PROMPTS: [(&str, &str, &str); 4] = [
    ("ask_job_type_on_launch", "job_type", "Job Type"),
    ("ask_limit_on_launch", "limit", "Limit"),
    ("ask_tags_on_launch", "job_tags", "Job Tags"),
    ("ask_skip_tags_on_launch", "skip_tags", "Skip Tags"),
];

/// Asked by the template, but only the web page of AWX has the lists to choose from.
const DEFAULTS_ONLY: [(&str, &str); 9] = [
    ("ask_inventory_on_launch", "inventory"),
    ("ask_credential_on_launch", "credentials"),
    ("ask_execution_environment_on_launch", "execution environment"),
    ("ask_labels_on_launch", "labels"),
    ("ask_instance_groups_on_launch", "instance groups"),
    ("ask_verbosity_on_launch", "verbosity"),
    ("ask_forks_on_launch", "forks"),
    ("ask_timeout_on_launch", "timeout"),
    ("ask_diff_mode_on_launch", "show changes"),
];

fn questions(survey: &Value) -> &[Value] {
    array(&survey["spec"])
}

/// A password must never be put back into a form; the kit drops fields with this name.
fn field_id(question: &Value) -> String {
    let prefix = if question["type"] == "password" { "password" } else { "survey" };
    format!("{prefix}:{}", text(question, "variable"))
}

/// AWX sends lists as an array or as one line per entry.
fn lines(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().map(show).filter(|s| !s.is_empty()).collect(),
        Value::String(s) => s.lines().map(|l| l.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    }
}

fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| show(value), str::to_owned)
}

/// Why this template cannot be started here.
pub fn blocked(config: &Value) -> Option<&'static str> {
    if !array(&config["passwords_needed_to_start"]).is_empty() {
        Some("This template asks for credential passwords. Launch it on the AWX page.")
    } else if config["inventory_needed_to_start"] == true {
        Some("This template has no inventory of its own. Launch it on the AWX page and choose one.")
    } else if config["credential_needed_to_start"] == true {
        Some("This template needs a credential to be chosen. Launch it on the AWX page.")
    } else {
        None
    }
}

fn default_vars(config: &Value) -> String {
    let raw = plain(&config["defaults"]["extra_vars"]);
    if matches!(raw.trim(), "---" | "{}") { String::new() } else { raw }
}

pub fn fields(screen: &Value) -> Vec<Value> {
    let (config, survey) = (&screen["config"], &screen["survey"]);
    let mut out = vec![];
    for (flag, name, title) in PROMPTS {
        if config[flag] != true {
            continue;
        }
        let id = format!("prompt:{name}");
        let default = plain(&config["defaults"][name]);
        out.push(if name == "job_type" {
            let options = json!({"options": [["run", "Run"], ["check", "Check (changes nothing)"]]});
            let default = if default == "check" { "check" } else { "run" };
            kit::field("Dropdown", &id, title, screen, json!(default), options)
        } else {
            kit::field("TextField", &id, title, screen, json!(default), json!({}))
        });
    }
    for q in questions(survey) {
        let (id, title) = (field_id(q), show(&q["question_name"]));
        let title = if title.is_empty() { text(q, "variable") } else { &title };
        let mut extra = json!({"required": q["required"] == true});
        let about = text(q, "question_description");
        if !about.is_empty() {
            extra["info"] = json!(about);
        }
        let options = || -> Vec<Value> { lines(&q["choices"]).iter().map(|c| json!([c, c])).collect() };
        let (kind, default) = match text(q, "type") {
            "textarea" | "json" => ("TextArea", json!(plain(&q["default"]))),
            "password" => {
                if !plain(&q["default"]).is_empty() {
                    extra["info"] = json!(format!("{about} Leave empty to use the saved value.").trim());
                }
                ("PasswordField", json!(""))
            }
            "multiplechoice" => {
                let mut all = options();
                if q["required"] != true {
                    all.insert(0, json!(["", "None"]));
                }
                extra["options"] = json!(all);
                ("Dropdown", json!(plain(&q["default"])))
            }
            "multiselect" => {
                extra["options"] = json!(options());
                ("TagPicker", json!(lines(&q["default"])))
            }
            _ => ("TextField", json!(plain(&q["default"]))),
        };
        out.push(kit::field(kind, &id, title, screen, default, extra));
    }
    if config["ask_variables_on_launch"] == true {
        let info = if questions(survey).is_empty() { "YAML or JSON" } else { "A JSON object, added to the answers above" };
        out.push(kit::field("TextArea", "vars", "Variables", screen, json!(default_vars(config)), json!({"info": info})));
    }
    let kept: Vec<&str> = DEFAULTS_ONLY.iter().filter(|(flag, _)| config[*flag] == true).map(|(_, name)| *name).collect();
    if !kept.is_empty() {
        out.push(kit::describe("From the Template", &format!("These are used as saved in the template: {}.", kept.join(", "))));
    }
    out
}

/// One answer as AWX wants it, `None` when it was left empty.
fn answer(q: &Value, given: &Value) -> Result<Option<Value>, String> {
    let kind = text(q, "type");
    let required = q["required"] == true;
    let bound = |key: &str| q[key].as_f64().or_else(|| q[key].as_str().and_then(|s| s.trim().parse().ok()));
    if kind == "multiselect" {
        let picked = lines(given);
        return if !picked.is_empty() {
            Ok(Some(json!(picked)))
        } else if required {
            Err("Choose at least one".into())
        } else {
            Ok(None)
        };
    }
    let raw = given.as_str().unwrap_or_default();
    let value = if matches!(kind, "password" | "textarea") { raw } else { raw.trim() };
    if value.is_empty() {
        // AWX fills in a saved password itself.
        let saved = kind == "password" && !plain(&q["default"]).is_empty();
        return if required && !saved { Err("This answer is needed".into()) } else { Ok(None) };
    }
    match kind {
        "integer" | "float" => {
            let number = if kind == "integer" { value.parse::<i64>().ok().map(|n| (json!(n), n as f64)) } else { value.parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| (json!(n), n)) };
            let (number, size) = number.ok_or(if kind == "integer" { "Enter a whole number" } else { "Enter a number" })?;
            if let Some(min) = bound("min").filter(|min| size < *min) {
                return Err(format!("The smallest value is {min}"));
            }
            if let Some(max) = bound("max").filter(|max| size > *max) {
                return Err(format!("The largest value is {max}"));
            }
            Ok(Some(number))
        }
        "multiplechoice" => Ok(Some(json!(value))),
        _ => {
            let length = value.chars().count() as f64;
            if let Some(min) = bound("min").filter(|min| length < *min) {
                return Err(format!("Enter at least {min} characters"));
            }
            if let Some(max) = bound("max").filter(|max| length > *max) {
                return Err(format!("Enter at most {max} characters"));
            }
            Ok(Some(json!(value)))
        }
    }
}

/// The body of the launch request, or what is wrong with each field.
pub fn body(config: &Value, survey: &Value, form: &Value) -> Result<Value, Vec<(String, String)>> {
    let mut out = json!({});
    let mut errors = vec![];
    for (flag, name, _) in PROMPTS {
        let id = format!("prompt:{name}");
        if let Some(value) = form[&id].as_str().filter(|_| config[flag] == true) {
            // Left as it was, the template decides.
            if value.trim() != plain(&config["defaults"][name]).trim() {
                out[name] = json!(value.trim());
            }
        }
    }
    let mut answers = Map::new();
    for q in questions(survey) {
        let id = field_id(q);
        match answer(q, &form[&id]) {
            Ok(Some(value)) => {
                answers.insert(text(q, "variable").to_owned(), value);
            }
            Ok(None) => {}
            Err(error) => errors.push((id, error)),
        }
    }
    let vars = text(form, "vars").trim();
    if config["ask_variables_on_launch"] == true && !vars.is_empty() && vars != default_vars(config).trim() {
        match serde_json::from_str::<Value>(vars) {
            Ok(Value::Object(more)) => more.into_iter().for_each(|(name, value)| {
                answers.entry(name).or_insert(value);
            }),
            _ if vars.starts_with('{') => errors.push(("vars".into(), "This is not a JSON object".into())),
            _ if !answers.is_empty() => errors.push(("vars".into(), "Enter a JSON object, such as {\"region\": \"eu\"}".into())),
            // AWX reads YAML itself.
            _ => out["extra_vars"] = json!(vars),
        }
    }
    if !answers.is_empty() {
        out["extra_vars"] = json!(Value::Object(answers).to_string());
    }
    if errors.is_empty() { Ok(out) } else { Err(errors) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(kind: &str, required: bool, more: Value) -> Value {
        let mut q = json!({"question_name": "Q", "variable": "v", "type": kind, "required": required});
        q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        q
    }

    #[test]
    fn answers_are_checked_and_typed() {
        let good = |kind: &str, more: Value, given: Value| answer(&question(kind, true, more), &given).unwrap();
        assert_eq!(good("integer", json!({"min": 1, "max": 9}), json!(" 5 ")), Some(json!(5)));
        assert_eq!(good("float", json!({}), json!("2.5")), Some(json!(2.5)));
        assert_eq!(good("text", json!({"max": 3}), json!("аб😀")), Some(json!("аб😀")));
        assert_eq!(good("multiselect", json!({}), json!(["a", "b"])), Some(json!(["a", "b"])));
        assert_eq!(good("password", json!({"default": "$encrypted$"}), json!("")), None);
        for (kind, more, given, why) in [
            ("integer", json!({"min": 1}), json!("0"), "smallest"), ("integer", json!({}), json!("2.5"), "whole"),
            ("float", json!({"max": 2}), json!("3"), "largest"), ("float", json!({}), json!("NaN"), "number"),
            ("text", json!({"min": 3}), json!("ab"), "at least 3"), ("text", json!({}), json!(" "), "needed"),
            ("multiselect", json!({}), json!([]), "at least one"), ("password", json!({}), json!(""), "needed"),
        ] {
            assert!(answer(&question(kind, true, more), &given).unwrap_err().contains(why), "{kind} {given}");
        }
        assert_eq!(answer(&question("text", false, json!({})), &Value::Null), Ok(None));
    }

    #[test]
    fn the_body_holds_only_what_was_changed() {
        let config = json!({"ask_limit_on_launch": true, "ask_tags_on_launch": true, "ask_variables_on_launch": true, "defaults": {"limit": "web", "job_tags": "", "extra_vars": "---"}});
        let survey = json!({"spec": [question("integer", true, json!({}))]});
        let made = body(&config, &survey, &json!({"prompt:limit": "db", "prompt:job_tags": "", "prompt:job_type": "check", "survey:v": "3", "vars": "{\"v\": 9, \"w\": 1}"})).unwrap();
        assert_eq!(made["limit"], "db");
        assert!(made.get("job_tags").is_none() && made.get("job_type").is_none());
        assert_eq!(serde_json::from_str::<Value>(text(&made, "extra_vars")).unwrap(), json!({"v": 3, "w": 1}));
        let same = body(&config, &Value::Null, &json!({"prompt:limit": "web", "vars": ""})).unwrap();
        assert_eq!(same, json!({}));
        assert_eq!(body(&config, &Value::Null, &json!({"vars": "a: 1"})).unwrap()["extra_vars"], "a: 1");
        let wrong = body(&config, &survey, &json!({"survey:v": "x", "vars": "{oops"})).unwrap_err();
        assert_eq!(wrong.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["survey:v", "vars"]);
        assert_eq!(body(&config, &survey, &json!({"survey:v": "1", "vars": "a: 1"})).unwrap_err()[0].0, "vars");
    }

    #[test]
    fn fields_follow_the_template() {
        let choice = question("multiplechoice", false, json!({"choices": "one\ntwo\n", "default": "two"}));
        let screen = json!({
            "config": {"ask_job_type_on_launch": true, "ask_inventory_on_launch": true, "defaults": {"job_type": "check"}},
            "survey": {"spec": [choice, question("password", true, json!({"default": "$encrypted$"}))]},
        });
        let made = fields(&screen);
        let kinds: Vec<&str> = made.iter().map(|f| f["type"].as_str().or(f["kind"].as_str()).unwrap_or_default()).collect();
        assert_eq!(made.len(), 4, "{kinds:?}");
        assert_eq!(made[0]["props"]["defaultValue"], "check");
        assert_eq!(array(&made[1]["children"]).len(), 3);
        assert_eq!((made[2]["props"]["id"].as_str(), made[2]["props"]["defaultValue"].as_str()), (Some("password:v"), Some("")));
        assert!(text(&made[3]["props"], "text").contains("inventory"));
        assert!(blocked(&json!({"passwords_needed_to_start": ["ssh_password"]})).is_some() && blocked(&json!({})).is_none());
    }
}
