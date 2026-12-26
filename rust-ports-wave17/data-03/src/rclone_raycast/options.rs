//! Options of backends and flags of operations: which are offered, how they look in a form and
//! what of them is sent.
use crate::kit::{array, clean, describe, field, show, text, Fault};
use serde_json::{json, Map, Value};

pub fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(all) if all.is_empty() => String::new(),
        other => other.to_string(),
    }
}

/// The value an option has when nothing is set.
fn usual(option: &Value) -> String {
    ["ValueStr", "DefaultStr"].iter().map(|key| text(option, key)).find(|text| !text.is_empty() && *text != "[]").map_or_else(|| plain(&option["Default"]), str::to_owned)
}

pub fn is_bool(option: &Value) -> bool {
    text(option, "Type").eq_ignore_ascii_case("bool")
}

fn first_line(raw: &str) -> String {
    clean(raw.trim().lines().next().unwrap_or_default(), 200)
}

// ---- Backends ----

/// The names of passwords and keys, for values about which rclone says nothing.
fn secret_name(name: &str) -> bool {
    const PARTS: [&str; 14] = ["pass", "secret", "token", "key", "credential", "bearer", "cookie", "header", "sas", "session", "otp", "2fa", "connection_string", "private"];
    let name = name.to_lowercase();
    PARTS.iter().any(|part| name.contains(part))
}

fn has_login(value: &str) -> bool {
    value.split("://").skip(1).any(|rest| rest.split(['/', ' ']).next().is_some_and(|host| host.contains('@')))
}

/// Whether a value must not be shown. `option` is null when the backend is unknown.
pub fn secret(name: &str, option: &Value, value: &str) -> bool {
    option["IsPassword"] == true || option["Sensitive"] == true || secret_name(name) || has_login(value)
}

pub fn is_provider(option: &Value) -> bool {
    text(option, "Name").eq_ignore_ascii_case("provider") && !array(&option["Examples"]).is_empty()
}

/// A rule is a list of providers, or with `!` in front a list of those that are left out.
fn applies(rule: &str, provider: &str) -> bool {
    if rule.is_empty() || provider.is_empty() {
        return true;
    }
    match rule.strip_prefix('!') {
        Some(others) => others.split(',').all(|one| one.trim() != provider),
        None => rule.split(',').any(|one| one.trim() == provider),
    }
}

/// The options of a backend for a provider, each name once and rather the everyday one.
pub fn offered(options: &Value, provider: &str) -> Vec<Value> {
    let mut all: Vec<Value> = vec![];
    for option in array(options) {
        let name = text(option, "Name");
        let hidden = option["Hide"].as_i64().unwrap_or(0) != 0;
        let odd = name.is_empty() || name.len() > 100 || name.chars().any(char::is_control);
        if hidden || odd || !applies(text(option, "Provider"), provider) {
            continue;
        }
        match all.iter_mut().find(|one| text(one, "Name") == name) {
            Some(known) if known["Advanced"] == true && option["Advanced"] != true => *known = option.clone(),
            Some(_) => {}
            None => all.push(option.clone()),
        }
    }
    all
}

fn option_id(option: &Value) -> String {
    format!("option-{}", text(option, "Name"))
}

/// Form fields for options. `current` holds the values of an existing remote.
pub fn fields(options: &[Value], screen: &Value, current: &Value) -> Vec<Value> {
    let mut out = vec![];
    for option in options.iter().filter(|option| option["Advanced"] != true || screen["advanced"] == true) {
        let (name, id) = (text(option, "Name"), option_id(option));
        let kept = &current[name];
        let value = if kept.is_null() { usual(option) } else { plain(kept) };
        let help = first_line(text(option, "Help"));
        let title = if option["Required"] == true { format!("{name} (required)") } else { name.to_owned() };
        if is_bool(option) {
            let mut one = field("Checkbox", &id, "", screen, json!(value == "true"), "");
            one["props"]["label"] = json!(if help.is_empty() { name.to_owned() } else { format!("{name}: {help}") });
            out.push(one);
        } else if secret(name, option, &value) {
            // What is set or was typed never comes back to the form.
            let hint = if kept.is_null() || value.is_empty() { help } else { "Set. Leave empty to keep it.".into() };
            out.push(field("PasswordField", &id, &title, &Value::Null, json!(""), &hint));
        } else if is_provider(option) {
            let mut one = field("Dropdown", &id, &title, screen, json!(value), "");
            one["children"] = json!(array(&option["Examples"]).iter().map(choice).collect::<Vec<_>>());
            out.push(one);
        } else {
            let examples: Vec<String> = array(&option["Examples"]).iter().map(|one| show(&one["Value"])).filter(|one| !one.is_empty()).take(4).collect();
            let hint = if examples.is_empty() { help } else { format!("{help} Examples: {}", examples.join(", ")) };
            out.push(field("TextField", &id, &title, screen, json!(value), &hint));
        }
    }
    out
}

fn choice(example: &Value) -> Value {
    let (value, help) = (show(&example["Value"]), first_line(text(example, "Help")));
    let title = if help.is_empty() || help == value { value.clone() } else { format!("{value} – {help}") };
    tezbar_port_kit::ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])
}

/// The form values without the secret ones, to fill in the form again.
pub fn without_secrets(options: &[Value], values: &Value) -> Value {
    let mut kept = values.as_object().cloned().unwrap_or_default();
    for option in options {
        let id = option_id(option);
        let typed = kept.get(&id).map(plain).unwrap_or_default();
        if secret(text(option, "Name"), option, &typed) {
            kept.remove(&id);
        }
    }
    Value::Object(kept)
}

/// What the form changes, and which of the new values are secret.
pub fn changes(options: &[Value], values: &Value, current: &Value) -> Result<(Map<String, Value>, Vec<String>), Fault> {
    let (mut out, mut secrets) = (Map::new(), vec![]);
    for option in options {
        let (name, value) = (text(option, "Name"), &values[option_id(option)]);
        let kept = &current[name];
        let before = if kept.is_null() { usual(option) } else { plain(kept) };
        let hidden = secret(name, option, &before) || secret(name, option, &plain(value));
        let typed = if is_bool(option) { (value == true).to_string() } else { plain(value) };
        let typed = if hidden { typed.as_str() } else { typed.trim() };
        if option["Required"] == true && typed.is_empty() && plain(kept).is_empty() {
            return Err(Fault::new("Something Is Missing", format!("Fill in “{}”.", clean(name, 100))));
        }
        // Options that are not in the form have no value at all.
        if value.is_null() || (hidden && typed.is_empty()) || typed == before || (is_bool(option) && before.is_empty() && typed == "false") {
            continue;
        }
        if hidden && !is_bool(option) {
            secrets.push(typed.to_owned());
        }
        out.insert(name.into(), json!(typed));
    }
    Ok((out, secrets))
}

// ---- Flags of operations ----

/// The parameter a block of flags is sent as, and its heading in the form.
pub const BLOCKS: [(&str, &str, &str); 4] = [("mount", "mountOpt", "Mount"), ("vfs", "vfsOpt", "VFS"), ("filter", "_filter", "Filter"), ("main", "_config", "Config")];

/// The flags an operation takes. `groups` picks from the main block, `blocks` names whole blocks.
pub fn flags(info: &Value, now: &Value, groups: &[&str], blocks: &[&str]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for (block, ..) in BLOCKS {
        let mut found: Vec<Value> = vec![];
        for flag in array(&info[block]) {
            let name = text(flag, "Name");
            // The rules of files are listed under a part that the values and the parameters do
            // not have. Other parts, such as `MetaRules`, are objects of their own.
            let key = text(flag, "FieldName");
            let key = key.strip_prefix("RulesOpt.").unwrap_or(key);
            let wanted = if block == "main" {
                name == "use_server_modtime" || text(flag, "Groups").split([',', ' ']).any(|group| groups.contains(&group))
            } else {
                blocks.contains(&block) && !["debug_fuse", "daemon", "daemon_timeout"].contains(&name)
            };
            if !wanted || name.is_empty() || key.is_empty() || key.len() > 100 || found.iter().any(|one| one["key"] == key) {
                continue;
            }
            // rclone says nothing about a name it does not know, and an exclusion that is ignored
            // costs files. So only what is among its values is offered.
            let Some(value) = key.split('.').try_fold(&now[block], |part, name| part.get(name)) else {
                continue;
            };
            // The text of the default is easier to read than the number it stands for.
            let shown = if value.is_null() || *value == flag["Default"] { usual(flag) } else { plain(value) };
            found.push(json!({"block": block, "key": key, "name": clean(name, 100), "type": show(&flag["Type"]), "help": first_line(text(flag, "Help")), "value": shown}));
        }
        found.sort_by(|a, b| text(a, "name").cmp(text(b, "name")));
        out.extend(found);
    }
    out
}

fn flag_id(flag: &Value) -> String {
    format!("flag-{}-{}", text(flag, "block"), text(flag, "key"))
}

fn flag_is_bool(flag: &Value) -> bool {
    text(flag, "type") == "bool"
}

pub fn flag_fields(flags: &[Value], screen: &Value) -> Vec<Value> {
    let mut out = vec![];
    for (block, _, heading) in BLOCKS {
        let mut fields: Vec<Value> = vec![];
        for flag in flags.iter().filter(|flag| flag["block"] == block) {
            let (name, help, value) = (text(flag, "name"), text(flag, "help"), text(flag, "value"));
            fields.push(if flag_is_bool(flag) {
                let mut one = field("Checkbox", &flag_id(flag), "", screen, json!(value == "true"), "");
                one["props"]["label"] = json!(format!("{name}: {help}"));
                one
            } else {
                field("TextField", &flag_id(flag), name, screen, json!(value), &format!("{} {help}", text(flag, "type")))
            });
        }
        if !fields.is_empty() {
            out.push(describe(heading, "Only what you change is sent."));
            out.extend(fields);
        }
    }
    out
}

/// A typed value in the form rclone reads for the type of the flag.
fn converted(flag: &Value, typed: &str) -> Result<Value, Fault> {
    let kind = text(flag, "type").to_lowercase();
    let wrong = |wanted: &str| Fault::new("Check the Flags", format!("“{}” must be {wanted}.", text(flag, "name")));
    if kind.starts_with("int") || kind.starts_with("uint") {
        return typed.parse::<i64>().map(|number| json!(number)).map_err(|_| wrong("a whole number"));
    }
    if kind.starts_with("float") {
        return typed.parse::<f64>().ok().filter(|number| number.is_finite()).map(|number| json!(number)).ok_or_else(|| wrong("a number"));
    }
    if kind == "tristate" {
        return match typed.to_lowercase().as_str() {
            "true" => Ok(json!(true)),
            "false" => Ok(json!(false)),
            "unset" | "" => Ok(Value::Null),
            _ => Err(wrong("true, false or unset")),
        };
    }
    if kind.ends_with("array") || kind.ends_with("slice") || kind.ends_with("list") {
        // A list as rclone writes it. A rule may start with a bracket too, as in `[ab]*`.
        if let Ok(all) = serde_json::from_str::<Vec<String>>(typed) {
            return Ok(json!(all));
        }
        return entries(typed).map(|all| json!(all)).ok_or_else(|| wrong("a list such as a, b with closed brackets"));
    }
    Ok(json!(typed))
}

/// The entries between commas. A comma in brackets belongs to the entry, as in `*.{jpg,png}`.
fn entries(typed: &str) -> Option<Vec<String>> {
    let (mut all, mut one, mut open, mut escaped) = (vec![], String::new(), vec![], false);
    for sign in typed.chars() {
        if sign == ',' && open.is_empty() && !escaped {
            all.push(std::mem::take(&mut one));
            continue;
        }
        one.push(sign);
        if escaped {
            escaped = false;
            continue;
        }
        match sign {
            '\\' => escaped = true,
            '{' | '[' => open.push(sign),
            '}' if open.pop() != Some('{') => return None,
            ']' if open.pop() != Some('[') => return None,
            _ => {}
        }
    }
    all.push(one);
    let all = all.iter().map(|one| one.trim().to_owned()).filter(|one| !one.is_empty()).collect();
    open.is_empty().then_some(all)
}

/// Puts a value under a name such as `MetaRules.ExcludeRule`, one object in the other.
fn place(into: &mut Map<String, Value>, key: &str, value: Value) {
    match key.split_once('.') {
        None => drop(into.insert(key.into(), value)),
        Some((outer, rest)) => {
            if let Value::Object(inner) = into.entry(outer).or_insert_with(|| json!({})) {
                place(inner, rest, value);
            }
        }
    }
}

/// The changed flags by the parameter they are sent as, and their names.
pub fn changed(flags: &[Value], values: &Value) -> Result<(Map<String, Value>, Vec<String>), Fault> {
    let (mut out, mut names) = (Map::new(), vec![]);
    for (block, parameter, _) in BLOCKS {
        let mut own = Map::new();
        for flag in flags.iter().filter(|flag| flag["block"] == block) {
            let value = &values[flag_id(flag)];
            let before = text(flag, "value");
            let new = match value {
                Value::Bool(on) if *on != (before == "true") => json!(on),
                Value::String(typed) if typed.trim() != before.trim() => converted(flag, typed.trim())?,
                _ => continue,
            };
            place(&mut own, text(flag, "key"), new);
            names.push(text(flag, "name").to_owned());
        }
        if !own.is_empty() {
            out.insert(parameter.into(), Value::Object(own));
        }
    }
    Ok((out, names))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend() -> Value {
        json!([
            {"Name": "provider", "Examples": [{"Value": "AWS", "Help": "Amazon"}, {"Value": "Other"}], "Required": true},
            {"Name": "region", "Provider": "AWS", "Help": "Region.\nMore", "DefaultStr": ""},
            {"Name": "region", "Provider": "!AWS,Minio", "Advanced": true},
            {"Name": "secret_access_key", "Sensitive": true}, {"Name": "pass", "IsPassword": true},
            {"Name": "env_auth", "Type": "bool", "DefaultStr": "false"}, {"Name": "old", "Hide": 3},
            {"Name": "chunk", "Type": "SizeSuffix", "DefaultStr": "5Mi", "Advanced": true}, 7
        ])
    }

    #[test]
    fn rules_of_providers() {
        assert!(applies("AWS,Minio", "Minio") && !applies("AWS,Minio", "Min") && applies("", "x") && applies("AWS", ""));
        assert!(!applies("!AWS,Minio", "AWS") && applies("!AWS,Minio", "Other"));
        let names = |provider: &str| offered(&backend(), provider).iter().map(|one| text(one, "Name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names("AWS"), ["provider", "region", "secret_access_key", "pass", "env_auth", "chunk"]);
        assert_eq!(names("Minio"), ["provider", "secret_access_key", "pass", "env_auth", "chunk"]);
        assert!(offered(&json!("x"), "").is_empty());
    }

    #[test]
    fn only_changes_are_sent_and_secrets_do_not_come_back() {
        let options = offered(&backend(), "AWS");
        let values = json!({"option-region": " eu ", "option-secret_access_key": " s p ", "option-pass": "", "option-env_auth": false, "option-chunk": "5Mi", "option-provider": "AWS"});
        let (sent, secrets) = changes(&options, &values, &Value::Null).unwrap_or_else(|_| panic!());
        assert_eq!(json!(sent), json!({"provider": "AWS", "region": "eu", "secret_access_key": " s p "}));
        assert_eq!(secrets, [" s p "]);
        assert!(!without_secrets(&options, &values).to_string().contains("s p"));
        let current = json!({"provider": "AWS", "region": "eu", "secret_access_key": "GEHEIM", "env_auth": "true"});
        let (sent, _) = changes(&options, &json!({"option-region": "", "option-provider": "AWS", "option-env_auth": false, "option-secret_access_key": ""}), &current).unwrap_or_else(|_| panic!());
        assert_eq!(json!(sent), json!({"region": "", "env_auth": "false"}));
        assert!(changes(&options, &json!({}), &Value::Null).is_err());
        assert!(!json!(fields(&options, &json!({"values": values}), &current)).to_string().contains("GEHEIM"));
    }

    #[test]
    fn values_that_stay_hidden() {
        for name in ["pass", "client_secret", "token", "sas_url", "access_key_id"] {
            assert!(secret(name, &Value::Null, "x"), "{name}");
        }
        assert!(secret("url", &Value::Null, "https://me:pw@host/") && !secret("url", &Value::Null, "https://host/a@b") && !secret("region", &Value::Null, "eu"));
    }

    #[test]
    fn flags_are_picked_converted_and_only_sent_when_changed() {
        let info = json!({
            "main": [
                {"Name": "transfers", "FieldName": "Transfers", "Groups": "Performance", "Type": "int", "Default": 4, "DefaultStr": "4"},
                {"Name": "dry_run", "FieldName": "DryRun", "Groups": "Config,Important", "Type": "bool"},
                {"Name": "checksum", "FieldName": "CheckSum", "Groups": "Copy", "Type": "bool", "Default": false, "DefaultStr": "false"},
                {"Name": "timeout", "FieldName": "Timeout", "Groups": "Networking", "Type": "Duration", "Default": 300, "DefaultStr": "5m0s"}
            ],
            "filter": [
                {"Name": "exclude", "FieldName": "RulesOpt.ExcludeRule", "Type": "stringArray", "Default": [], "DefaultStr": "[]"},
                {"Name": "metadata_exclude", "FieldName": "MetaRules.ExcludeRule", "Type": "stringArray", "Default": [], "DefaultStr": "[]"},
                {"Name": "metadata_include", "FieldName": "MetaRules.IncludeRule", "Type": "stringArray", "Default": [], "DefaultStr": "[]"},
                {"Name": "unknown_to_the_values", "FieldName": "Other.ExcludeRule", "Type": "stringArray"}
            ],
            "mount": [{"Name": "daemon", "FieldName": "Daemon", "Type": "bool"}]
        });
        let now = json!({
            "main": {"Transfers": 8, "Timeout": 300, "CheckSum": false, "DryRun": false},
            "filter": {"ExcludeRule": [], "MetaRules": {"ExcludeRule": ["a=b"], "IncludeRule": null}},
            "mount": {"Daemon": false}
        });
        let found = flags(&info, &now, &["Copy", "Performance", "Networking"], &["filter", "mount"]);
        assert_eq!(
            found.iter().map(|one| (text(one, "name"), text(one, "value"))).collect::<Vec<_>>(),
            [("exclude", ""), ("metadata_exclude", r#"["a=b"]"#), ("metadata_include", ""), ("checksum", "false"), ("timeout", "5m0s"), ("transfers", "8")]
        );
        let values = json!({
            "flag-main-Transfers": "16", "flag-main-CheckSum": true, "flag-main-Timeout": "5m0s", "flag-filter-ExcludeRule": "*.tmp, кэш/**",
            "flag-filter-MetaRules.ExcludeRule": r#"["a=b", "c=d"]"#, "flag-filter-MetaRules.IncludeRule": "e=f"
        });
        let (sent, names) = changed(&found, &values).unwrap_or_else(|_| panic!());
        assert_eq!(json!(sent), json!({
            "_filter": {"ExcludeRule": ["*.tmp", "кэш/**"], "MetaRules": {"ExcludeRule": ["a=b", "c=d"], "IncludeRule": ["e=f"]}},
            "_config": {"Transfers": 16, "CheckSum": true}
        }));
        assert_eq!(names, ["exclude", "metadata_exclude", "metadata_include", "checksum", "transfers"]);
        assert!(changed(&found, &json!({"flag-main-Transfers": "много"})).is_err());
        assert!(changed(&found, &json!({"flag-filter-ExcludeRule": "*.{jpg,png"})).is_err());
        assert!(changed(&found, &Value::Null).is_ok_and(|(sent, _)| sent.is_empty()));
    }

    #[test]
    fn a_flag_with_three_states() {
        let flag = json!({"name": "mount_case_insensitive", "type": "Tristate"});
        let sent = |typed: &str| converted(&flag, typed).ok();
        assert_eq!([sent("True"), sent("false"), sent("unset"), sent("x")], [Some(json!(true)), Some(json!(false)), Some(Value::Null), None]);
    }

    #[test]
    fn a_comma_in_brackets_does_not_end_a_rule() {
        let list = |typed: &str| entries(typed).unwrap_or_default();
        assert_eq!(list("*.{jpg,png}, [a,b]*, фото/**,"), ["*.{jpg,png}", "[a,b]*", "фото/**"]);
        assert_eq!(list(r"a\,b, {{\d{2,3}}}, \{x"), [r"a\,b", r"{{\d{2,3}}}", r"\{x"]);
        assert!(list("").is_empty());
        for broken in ["*.{a,b", "a}", "[a}", "a]"] {
            assert!(entries(broken).is_none(), "{broken}");
        }
    }
}
