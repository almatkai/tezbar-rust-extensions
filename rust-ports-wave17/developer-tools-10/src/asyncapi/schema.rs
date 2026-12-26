//! Checks a value against a JSON Schema of draft 7, as far as the schemas of AsyncAPI use it.
use super::Mistake;
use serde_json::{Map, Value};
use std::collections::HashMap;
use url::Url;

/// Mistakes that are told at most.
pub const MOST: usize = 50;
/// Steps after which a check is given up.
const EFFORT: usize = 3_000_000;
const DEPTH: usize = 1500;

pub struct Checker<'a> {
    /// Every schema that has an address of its own.
    known: HashMap<&'a str, &'a Value>,
    patterns: HashMap<&'a str, Option<regress::Regex>>,
    effort: usize,
}

fn index<'a>(schema: &'a Value, depth: usize, known: &mut HashMap<&'a str, &'a Value>) {
    if depth > 100 {
        return;
    }
    match schema {
        Value::Object(fields) => {
            if let Some(id) = fields.get("$id").and_then(Value::as_str) {
                known.entry(id.trim_end_matches('#')).or_insert(schema);
            }
            fields.values().for_each(|inner| index(inner, depth + 1, known));
        }
        Value::Array(entries) => entries.iter().for_each(|inner| index(inner, depth + 1, known)),
        _ => {}
    }
}

/// Checks a document against the whole schema.
pub fn check(schema: &Value, document: &Value) -> Result<Vec<Mistake>, String> {
    Checker::new(schema).run(schema, schema, document, "")
}

fn step(path: &str, next: &str) -> String {
    if path.is_empty() { next.into() } else { format!("{path} › {next}") }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn whole(value: &Value) -> bool {
    value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

fn fits(value: &Value, wanted: &str) -> bool {
    if wanted == "integer" { whole(value) } else { kind(value) == wanted }
}

fn short(value: &Value) -> String {
    let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    if text.chars().count() > 60 { text.chars().take(60).chain("…".chars()).collect() } else { text }
}

/// The same text for equal values, in whatever order their fields were written.
fn canonical(value: &Value) -> String {
    match value {
        Value::Array(entries) => format!("[{}]", entries.iter().map(canonical).collect::<Vec<_>>().join(",")),
        Value::Object(fields) => {
            let mut fields: Vec<String> = fields.iter().map(|(name, value)| format!("{}:{}", Value::from(name.as_str()), canonical(value))).collect();
            fields.sort();
            format!("{{{}}}", fields.join(","))
        }
        _ => value.to_string(),
    }
}

/// Is this text of the wanted format? Unknown formats are not checked.
fn formatted(text: &str, format: &str) -> bool {
    match format {
        "uri" => Url::parse(text).is_ok(),
        "uri-reference" => !text.contains(char::is_whitespace),
        "email" => text.split_once('@').is_some_and(|(name, host)| !name.is_empty() && !host.is_empty() && !host.contains('@')) && !text.contains(char::is_whitespace),
        "regex" => regress::Regex::new(text).is_ok(),
        _ => true,
    }
}

impl<'a> Checker<'a> {
    pub fn new(schema: &'a Value) -> Self {
        let mut known = HashMap::new();
        index(schema, 0, &mut known);
        Self { known, patterns: HashMap::new(), effort: 0 }
    }

    /// Checks `value` against `schema`, a part of `base`.
    pub fn run(&mut self, base: &'a Value, schema: &'a Value, value: &Value, path: &str) -> Result<Vec<Mistake>, String> {
        let mut found = vec![];
        self.visit((base, schema), value, path, 0, &mut found)?;
        found.truncate(MOST);
        Ok(found)
    }

    /// A schema by its full address.
    pub fn named(&self, address: &str) -> Option<&'a Value> {
        self.known.get(address).copied()
    }

    /// Follows a `$ref`: the schema, and the document that its own references start from.
    fn follow(&self, base: &'a Value, reference: &str) -> Option<(&'a Value, &'a Value)> {
        let (address, place) = reference.split_once('#').unwrap_or((reference, ""));
        let base = if address.is_empty() { base } else { self.named(address)? };
        Some((base, if place.is_empty() { base } else { base.pointer(place)? }))
    }

    fn matches(&mut self, pattern: &'a str, text: &str) -> bool {
        // A pattern that cannot be read says nothing about the document.
        self.patterns.entry(pattern).or_insert_with(|| regress::Regex::new(pattern).ok()).as_ref().is_none_or(|regex| regex.find(text).is_some())
    }

    fn visit(&mut self, (base, schema): (&'a Value, &'a Value), value: &Value, path: &str, depth: usize, found: &mut Vec<Mistake>) -> Result<(), String> {
        self.effort += 1;
        if self.effort > EFFORT || depth > DEPTH {
            return Err("The document is too large or nested too deeply to be checked".into());
        }
        let mut say = |what: String| found.push(Mistake { place: path.into(), what });
        let Some(rules) = schema.as_object() else {
            if schema == &Value::Bool(false) {
                say("is not allowed".into());
            }
            return Ok(());
        };
        let base = if rules.get("$id").is_some_and(Value::is_string) { schema } else { base };
        if let Some(reference) = rules.get("$ref").and_then(Value::as_str) {
            // Draft 7 ignores everything beside a reference.
            return match self.follow(base, reference) {
                Some(target) => self.visit(target, value, path, depth + 1, found),
                None => Ok(()),
            };
        }
        let types: Vec<&str> = match rules.get("type") {
            Some(Value::String(one)) => vec![one],
            Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if !types.is_empty() && !types.iter().any(|wanted| fits(value, wanted)) {
            say(format!("must be {}, not {}", types.join(" or "), kind(value)));
            // The other rules would only repeat this.
            return Ok(());
        }
        if let Some(options) = rules.get("enum").and_then(Value::as_array).filter(|options| !options.contains(value)) {
            let options: Vec<String> = options.iter().take(20).map(short).collect();
            say(format!("must be one of {}, not {}", options.join(", "), short(value)));
        }
        if let Some(only) = rules.get("const").filter(|only| *only != value) {
            say(format!("must be {}", short(only)));
        }
        self.scalar(rules, value, path, found);
        if let Value::Array(entries) = value {
            self.entries((base, rules), entries, path, depth, found)?;
        }
        if let Value::Object(fields) = value {
            self.fields((base, rules), fields, path, depth, found)?;
        }
        self.combined((base, rules), value, path, depth, found)
    }

    fn scalar(&mut self, rules: &'a Map<String, Value>, value: &Value, path: &str, found: &mut Vec<Mistake>) {
        let mut say = |what: String| found.push(Mistake { place: path.into(), what });
        let limit = |name: &str| rules.get(name).and_then(Value::as_f64);
        if let Some(number) = value.as_f64() {
            for (name, wrong, words) in [
                ("minimum", limit("minimum").is_some_and(|least| number < least), "at least"),
                ("maximum", limit("maximum").is_some_and(|most| number > most), "at most"),
                ("exclusiveMinimum", limit("exclusiveMinimum").is_some_and(|least| number <= least), "more than"),
                ("exclusiveMaximum", limit("exclusiveMaximum").is_some_and(|most| number >= most), "less than"),
            ] {
                if wrong {
                    say(format!("must be {words} {}", rules[name]));
                }
            }
            // 0.3 / 0.1 is a little less than 3, so the distance to the nearest whole number counts.
            let uneven = |part: f64| part > 0.0 && (number / part - (number / part).round()).abs() > 1e-9;
            if limit("multipleOf").is_some_and(uneven) {
                say(format!("must be a multiple of {}", rules["multipleOf"]));
            }
        }
        if let Some(text) = value.as_str() {
            let length = text.chars().count() as u64;
            let count = |name: &str| rules.get(name).and_then(Value::as_u64);
            if let Some(least) = count("minLength").filter(|least| length < *least) {
                say(format!("must have at least {least} characters"));
            }
            if let Some(most) = count("maxLength").filter(|most| length > *most) {
                say(format!("must have at most {most} characters"));
            }
            if let Some(format) = rules.get("format").and_then(Value::as_str).filter(|format| !formatted(text, format)) {
                say(format!("must be a valid {format}"));
            }
            if let Some(pattern) = rules.get("pattern").and_then(Value::as_str).filter(|pattern| !self.matches(pattern, text)) {
                say(format!("must match the pattern {pattern}"));
            }
        }
    }

    fn entries(&mut self, (base, rules): (&'a Value, &'a Map<String, Value>), entries: &[Value], path: &str, depth: usize, found: &mut Vec<Mistake>) -> Result<(), String> {
        let count = |name: &str| rules.get(name).and_then(Value::as_u64);
        let mut say = |what: String| found.push(Mistake { place: path.into(), what });
        if let Some(least) = count("minItems").filter(|least| (entries.len() as u64) < *least) {
            say(format!("must have at least {least} entries"));
        }
        if let Some(most) = count("maxItems").filter(|most| entries.len() as u64 > *most) {
            say(format!("must have at most {most} entries"));
        }
        if rules.get("uniqueItems") == Some(&Value::Bool(true)) {
            let mut seen = std::collections::HashSet::new();
            if let Some(twice) = entries.iter().find(|entry| !seen.insert(canonical(entry))) {
                say(format!("must not hold {} twice", short(twice)));
            }
        }
        for (at, entry) in entries.iter().enumerate() {
            let rule = match rules.get("items") {
                Some(Value::Array(each)) => each.get(at).or_else(|| rules.get("additionalItems")),
                rule => rule,
            };
            if let Some(rule) = rule {
                self.visit((base, rule), entry, &step(path, &(at + 1).to_string()), depth + 1, found)?;
            }
        }
        if let Some(rule) = rules.get("contains") {
            let mut any = false;
            for entry in entries {
                any = any || self.holds((base, rule), entry, depth)?;
            }
            if !any {
                found.push(Mistake { place: path.into(), what: "lacks an entry of the required kind".into() });
            }
        }
        Ok(())
    }

    fn fields(&mut self, (base, rules): (&'a Value, &'a Map<String, Value>), fields: &Map<String, Value>, path: &str, depth: usize, found: &mut Vec<Mistake>) -> Result<(), String> {
        let mut say = |what: String| found.push(Mistake { place: path.into(), what });
        for name in rules.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                say(format!("lacks the field \"{name}\""));
            }
        }
        let count = |name: &str| rules.get(name).and_then(Value::as_u64);
        if let Some(least) = count("minProperties").filter(|least| (fields.len() as u64) < *least) {
            say(format!("must have at least {least} fields"));
        }
        if let Some(most) = count("maxProperties").filter(|most| fields.len() as u64 > *most) {
            say(format!("must have at most {most} fields"));
        }
        let (named, patterns) = (rules.get("properties").and_then(Value::as_object), rules.get("patternProperties").and_then(Value::as_object));
        for (name, value) in fields {
            let place = step(path, name);
            let mut known = false;
            if let Some(rule) = named.and_then(|named| named.get(name)) {
                known = true;
                self.visit((base, rule), value, &place, depth + 1, found)?;
            }
            for (pattern, rule) in patterns.into_iter().flatten() {
                if self.matches(pattern, name) {
                    known = true;
                    self.visit((base, rule), value, &place, depth + 1, found)?;
                }
            }
            match rules.get("additionalProperties").filter(|_| !known) {
                Some(Value::Bool(false)) => found.push(Mistake { place: path.into(), what: format!("has the unknown field \"{}\"", short(&Value::from(name.as_str()))) }),
                Some(rule) => self.visit((base, rule), value, &place, depth + 1, found)?,
                None => {}
            }
            if let Some(rule) = rules.get("propertyNames") {
                if !self.holds((base, rule), &Value::from(name.as_str()), depth)? {
                    found.push(Mistake { place: path.into(), what: format!("has a field with the wrong name \"{}\"", short(&Value::from(name.as_str()))) });
                }
            }
        }
        for (name, needs) in rules.get("dependencies").and_then(Value::as_object).into_iter().flatten().filter(|(name, _)| fields.contains_key(*name)) {
            for need in needs.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|need| !fields.contains_key(*need)) {
                found.push(Mistake { place: path.into(), what: format!("needs the field \"{need}\" beside \"{name}\"") });
            }
        }
        Ok(())
    }

    fn holds(&mut self, rule: (&'a Value, &'a Value), value: &Value, depth: usize) -> Result<bool, String> {
        let mut found = vec![];
        self.visit(rule, value, "", depth + 1, &mut found)?;
        Ok(found.is_empty())
    }

    fn combined(&mut self, (base, rules): (&'a Value, &'a Map<String, Value>), value: &Value, path: &str, depth: usize, found: &mut Vec<Mistake>) -> Result<(), String> {
        let list = |name: &str| rules.get(name).and_then(Value::as_array);
        for rule in list("allOf").into_iter().flatten() {
            self.visit((base, rule), value, path, depth + 1, found)?;
        }
        for (name, exact) in [("anyOf", false), ("oneOf", true)] {
            let Some(options) = list(name).filter(|options| !options.is_empty()) else { continue };
            let (mut good, mut failures) = (0, vec![]);
            for rule in options {
                let mut wrong = vec![];
                self.visit((base, rule), value, path, depth + 1, &mut wrong)?;
                if wrong.is_empty() {
                    good += 1;
                } else {
                    failures.push(wrong);
                }
            }
            if exact && good > 1 {
                found.push(Mistake { place: path.into(), what: "fits several of the allowed forms, but must fit exactly one".into() });
            } else if good == 0 {
                // The form that fits furthest is the one that was meant.
                let reach = |wrong: &Vec<Mistake>| (wrong.iter().map(|mistake| mistake.place.len()).max(), std::cmp::Reverse(wrong.len()));
                found.extend(failures.into_iter().max_by_key(reach).unwrap_or_default());
            }
        }
        if let Some(rule) = rules.get("not") {
            if self.holds((base, rule), value, depth)? {
                found.push(Mistake { place: path.into(), what: "has a form that is not allowed here".into() });
            }
        }
        if let Some(rule) = rules.get("if") {
            let next = if self.holds((base, rule), value, depth)? { "then" } else { "else" };
            if let Some(rule) = rules.get(next) {
                self.visit((base, rule), value, path, depth + 1, found)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wrong(schema: &Value, value: Value) -> Vec<String> {
        check(schema, &value).unwrap().into_iter().map(|mistake| format!("{}|{}", mistake.place, mistake.what)).collect()
    }

    #[test]
    fn every_rule_accepts_and_refuses() {
        for (schema, good, bad) in [
            (json!({"type": "integer"}), json!(2.0), json!(2.5)),
            (json!({"type": ["object", "boolean"]}), json!(true), json!("x")),
            (json!({"enum": [1, "a"]}), json!("a"), json!("b")),
            (json!({"const": {"a": 1}}), json!({"a": 1}), json!({})),
            (json!({"minimum": 1, "exclusiveMaximum": 3}), json!(1), json!(3)),
            (json!({"multipleOf": 0.1}), json!(0.3), json!(0.35)),
            (json!({"minLength": 2, "maxLength": 3}), json!("да🚀"), json!("д")),
            (json!({"pattern": "^x-[\\w\\d\\.\\x2d_]+$"}), json!("x-a.b"), json!("y")),
            (json!({"format": "uri"}), json!("https://a.b"), json!("a b")),
            (json!({"format": "email"}), json!("a@b.c"), json!("a@")),
            (json!({"items": {"type": "string"}, "minItems": 1, "uniqueItems": true}), json!(["a", "b"]), json!(["a", "a"])),
            (json!({"uniqueItems": true}), json!([{"a": 1}, {"a": 2}]), json!([{"a": 1, "b": 2}, {"b": 2, "a": 1}])),
            (json!({"items": [{"type": "string"}], "additionalItems": false}), json!(["a"]), json!(["a", 1])),
            (json!({"contains": {"const": 1}}), json!([2, 1]), json!([2])),
            (json!({"required": ["a"], "maxProperties": 1}), json!({"a": 1}), json!({"b": 1})),
            (json!({"additionalProperties": false, "properties": {"$ref": {"type": "string"}}, "patternProperties": {"^x": {}}}), json!({"$ref": "a", "x1": 2}), json!({"y": 1})),
            (json!({"propertyNames": {"pattern": "^a$"}}), json!({"a": 1}), json!({"b": 1})),
            (json!({"dependencies": {"a": ["b"]}}), json!({"b": 1}), json!({"a": 1})),
            (json!({"oneOf": [{"type": "number"}, {"type": "integer"}]}), json!(1.5), json!(1)),
            (json!({"anyOf": [{"type": "number"}, {"type": "null"}]}), json!(null), json!("a")),
            (json!({"allOf": [{"type": "object"}, false]}), json!(null), json!({})),
            (json!({"not": {"type": "string"}}), json!(1), json!("a")),
            (json!({"if": {"type": "string"}, "then": {"const": "a"}, "else": {"const": 1}}), json!("a"), json!(2)),
        ] {
            if schema["allOf"].is_null() {
                assert!(wrong(&schema, good).is_empty(), "{schema}");
            }
            assert!(!wrong(&schema, bad).is_empty(), "{schema}");
        }
    }

    #[test]
    fn references_start_from_their_own_document() {
        let schema = json!({
            "$id": "http://e.org/main.json", "properties": {"a": {"$ref": "http://e.org/part.json"}, "tree": {"$ref": "#/definitions/tree"}},
            "definitions": {
                "tree": {"additionalProperties": {"$ref": "#/definitions/tree"}, "type": "object"},
                "http://e.org/part.json": {"$id": "http://e.org/part.json#", "$ref2": 1, "items": {"$ref": "#/definitions/one"}, "definitions": {"one": {"type": "string"}}},
            },
        });
        assert!(wrong(&schema, json!({"a": ["x"], "tree": {"b": {"c": {}}}})).is_empty());
        assert_eq!(wrong(&schema, json!({"a": ["x", 5], "tree": {"b": {"c": 1}}})), ["a › 2|must be string, not number", "tree › b › c|must be object, not number"]);
    }

    #[test]
    fn the_nearest_form_explains_the_mistake() {
        let schema = json!({"oneOf": [{"type": "object", "required": ["$ref"]}, {"type": "object", "properties": {"name": {"type": "string"}}}]});
        assert_eq!(wrong(&schema, json!({"name": 5})), ["name|must be string, not number"]);
    }

    #[test]
    fn endless_schemas_end() {
        let schema = json!({"definitions": {"a": {"allOf": [{"$ref": "#/definitions/a"}, {"$ref": "#/definitions/a"}]}}, "$ref": "#/definitions/a"});
        let work = move || check(&schema, &json!(1)).is_err();
        assert!(std::thread::Builder::new().stack_size(64 << 20).spawn(work).unwrap().join().unwrap());
    }
}
