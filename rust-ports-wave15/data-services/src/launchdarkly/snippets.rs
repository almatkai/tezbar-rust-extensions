//! Short code samples that read a flag. The off variation is the fallback value.
use crate::kit::{array, text};
use serde_json::Value;

pub const LANGUAGES: [(&str, &str); 6] =
    [("node", "Node.js"), ("react", "React"), ("python", "Python"), ("go", "Go"), ("java", "Java"), ("ruby", "Ruby")];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Bool,
    Text,
    Whole,
    Decimal,
    Json,
}

fn kind(flag: &Value) -> Kind {
    let values: Vec<&Value> = array(&flag["variations"]).iter().map(|v| &v["value"]).collect();
    let all = |test: fn(&Value) -> bool| !values.is_empty() && values.iter().all(|v| test(v));
    if all(Value::is_boolean) {
        Kind::Bool
    } else if all(Value::is_string) {
        Kind::Text
    } else if all(|v| v.as_i64().is_some_and(|n| i32::try_from(n).is_ok())) {
        Kind::Whole
    } else if all(Value::is_number) {
        Kind::Decimal
    } else {
        Kind::Json
    }
}

fn fallback(flag: &Value) -> Value {
    let list = array(&flag["variations"]);
    let off = flag["defaults"]["offVariation"].as_u64().and_then(|i| list.get(i as usize)).or(list.last());
    off.map(|v| v["value"].clone()).unwrap_or(Value::Null)
}

/// A string literal that JavaScript, Python, Go and Java read alike.
fn quoted(raw: &str) -> String {
    Value::from(raw).to_string()
}

/// Ruby fills in `#{}` between double quotes, so single ones are used.
fn ruby(raw: &str) -> String {
    format!("'{}'", raw.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn python(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(yes) => if *yes { "True" } else { "False" }.into(),
        Value::Array(items) => format!("[{}]", items.iter().map(python).collect::<Vec<_>>().join(", ")),
        Value::Object(fields) => format!("{{{}}}", fields.iter().map(|(k, v)| format!("{}: {}", quoted(k), python(v))).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

/// The React SDK hands out flags under camel-case names.
fn camel(key: &str) -> String {
    let words = key.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let mut out = String::new();
    for (i, word) in words.enumerate() {
        let mut chars = word.chars();
        let first = chars.next();
        if i == 0 {
            out.extend(first.into_iter().flat_map(char::to_lowercase));
        } else {
            out.extend(first.into_iter().flat_map(char::to_uppercase));
        }
        out.push_str(chars.as_str());
    }
    out
}

pub fn code(flag: &Value, language: &str) -> String {
    let (key, kind, off) = (quoted(text(flag, "key")), kind(flag), fallback(flag));
    let pick = |names: [&'static str; 5]| names[kind as usize];
    match language {
        "react" => {
            let name = camel(text(flag, "key"));
            let line = if name.starts_with(|c: char| c.is_alphabetic()) { format!("const {{ {name} }} = useFlags();") } else { format!("const value = useFlags()[{}];", quoted(&name)) };
            format!("import {{ useFlags }} from \"launchdarkly-react-client-sdk\";\n\n{line}")
        }
        "python" => format!("value = client.variation({key}, context, {})", python(&off)),
        "go" => {
            let method = pick(["BoolVariation", "StringVariation", "IntVariation", "Float64Variation", "JSONVariation"]);
            let off = if kind == Kind::Json { format!("ldvalue.Parse([]byte({}))", quoted(&off.to_string())) } else { off.to_string() };
            format!("value, err := client.{method}({key}, context, {off})")
        }
        "java" => {
            let method = pick(["boolVariation", "stringVariation", "intVariation", "doubleVariation", "jsonValueVariation"]);
            let name = pick(["boolean", "String", "int", "double", "LDValue"]);
            let off = if kind == Kind::Json { format!("LDValue.parse({})", quoted(&off.to_string())) } else { off.to_string() };
            format!("{name} value = client.{method}({key}, context, {off});")
        }
        "ruby" => {
            let off = match &off {
                Value::String(s) => ruby(s),
                Value::Array(_) | Value::Object(_) => format!("JSON.parse({})", ruby(&off.to_string())),
                Value::Null => "nil".into(),
                other => other.to_string(),
            };
            format!("value = client.variation({}, context, {off})", ruby(text(flag, "key")))
        }
        _ => {
            let method = pick(["boolVariation", "stringVariation", "numberVariation", "numberVariation", "jsonVariation"]);
            format!("const value = await client.{method}({key}, context, {off});")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn flag(values: Value, off: u64) -> Value {
        let list: Vec<Value> = array(&values).iter().map(|v| json!({"value": v})).collect();
        json!({"key": "new-checkout.v2", "variations": list, "defaults": {"offVariation": off}})
    }

    #[test]
    fn each_language_gets_its_own_literals() {
        let yes = flag(json!([true, false]), 1);
        assert_eq!(code(&yes, "node"), "const value = await client.boolVariation(\"new-checkout.v2\", context, false);");
        assert!(code(&yes, "react").contains("const { newCheckoutV2 } = useFlags();"));
        assert!(code(&yes, "python").ends_with("context, False)"));
        let words = flag(json!(["it's #{x}", "b"]), 0);
        assert!(code(&words, "ruby").ends_with("'it\\'s #{x}')"));
        assert!(code(&words, "java").starts_with("String value = client.stringVariation("));
        let tree = flag(json!([{"a": [null, true]}, 1]), 0);
        assert!(code(&tree, "python").contains("{\"a\": [None, True]}"));
        assert!(code(&tree, "go").contains("client.JSONVariation(") && code(&tree, "go").contains("ldvalue.Parse([]byte(\"{\\\"a\\\""));
    }

    #[test]
    fn numbers_and_odd_flags() {
        assert_eq!([kind(&flag(json!([1, 2]), 0)), kind(&flag(json!([1, 2.5]), 0)), kind(&flag(json!([1, 9_000_000_000u64]), 0)), kind(&Value::Null)], [Kind::Whole, Kind::Decimal, Kind::Decimal, Kind::Json]);
        assert_eq!(code(&json!({"key": "2fa"}), "react").lines().last(), Some("const value = useFlags()[\"2fa\"];"));
        assert!(code(&json!({}), "ruby").ends_with("nil)"));
        assert_eq!((camel("Новый флаг"), camel("--")), ("новыйФлаг".into(), String::new()));
    }
}
