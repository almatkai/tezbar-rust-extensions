//! Rules of AsyncAPI that a schema cannot express: references inside the document, and for
//! version 2 also names that must fit together.
use super::{
    schema::{Checker, MOST},
    Mistake,
};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Places that hold sample data, in which "$ref" is not a reference.
const SAMPLES: [&str; 5] = ["example", "examples", "default", "const", "enum"];

struct Rules<'a> {
    document: &'a Value,
    found: Vec<Mistake>,
}

/// Decodes the parts of a reference such as `#/channels/user~1signedup`.
fn target<'a>(document: &'a Value, reference: &str) -> Option<&'a Value> {
    let raw = reference.strip_prefix('#')?;
    // References are addresses, so they may also be percent-encoded.
    let (mut bytes, mut rest) = (vec![], raw.as_bytes());
    while let Some((first, more)) = rest.split_first() {
        let digit = |at: usize| more.get(at).and_then(|b| char::from(*b).to_digit(16));
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                bytes.extend(u8::try_from(high * 16 + low));
                rest = &more[2..];
            }
            _ => {
                bytes.push(*first);
                rest = more;
            }
        }
    }
    document.pointer(raw).or_else(|| document.pointer(&String::from_utf8(bytes).ok()?))
}

/// The names in braces: `{userId}/signedup` has one.
fn placeholders(text: &str) -> impl Iterator<Item = &str> {
    text.split('{').skip(1).filter_map(|part| part.split_once('}')).map(|(name, _)| name)
}

fn place(parts: &[&str]) -> String {
    parts.join(" › ")
}

impl<'a> Rules<'a> {
    fn say(&mut self, place: String, what: String) {
        if self.found.len() < MOST {
            self.found.push(Mistake { place, what });
        }
    }

    /// Follows references inside the document, but no circle of them.
    fn resolve(&self, mut value: &'a Value) -> &'a Value {
        for _ in 0..20 {
            match value["$ref"].as_str().and_then(|reference| target(self.document, reference)) {
                Some(next) => value = next,
                None => break,
            }
        }
        value
    }

    fn map(&self, value: &'a Value) -> Option<&'a Map<String, Value>> {
        self.resolve(value).as_object()
    }

    /// Every reference into the document must lead somewhere.
    fn references(&mut self, value: &'a Value, path: &str) {
        let step = |next: &str| if path.is_empty() { next.to_owned() } else { format!("{path} › {next}") };
        match value {
            Value::Object(fields) => {
                if let Some(reference) = fields.get("$ref").and_then(Value::as_str) {
                    if reference.starts_with('#') && target(self.document, reference).is_none() {
                        self.say(path.into(), format!("refers to {reference}, which does not exist"));
                    }
                }
                for (name, inner) in fields.iter().filter(|(name, _)| !SAMPLES.contains(&name.as_str()) && !name.starts_with("x-")) {
                    self.references(inner, &step(name));
                }
            }
            Value::Array(entries) => entries.iter().enumerate().for_each(|(at, inner)| self.references(inner, &step(&(at + 1).to_string()))),
            _ => {}
        }
    }

    fn servers(&mut self) {
        let schemes = self.map(&self.document["components"]["securitySchemes"]);
        for (name, server) in self.map(&self.document["servers"]).into_iter().flatten() {
            let server = self.resolve(server);
            let variables = self.map(&server["variables"]);
            for wanted in placeholders(server["url"].as_str().unwrap_or_default()) {
                if !variables.is_some_and(|known| known.contains_key(wanted)) {
                    self.say(place(&["servers", name]), format!("uses {{{wanted}}} in its url without a variable of that name"));
                }
            }
            for wanted in server["security"].as_array().into_iter().flatten().filter_map(Value::as_object).flat_map(Map::keys) {
                if !schemes.is_some_and(|known| known.contains_key(wanted)) {
                    self.say(place(&["servers", name, "security"]), format!("names \"{wanted}\", which is not in components › securitySchemes"));
                }
            }
        }
    }

    /// Notes an id that must be the only one of its kind.
    fn unique(&mut self, seen: &mut HashMap<&'a str, *const Value>, holder: &'a Value, key: &str, path: &str) {
        let Some(id) = holder[key].as_str() else { return };
        // The same message may be referred to from several places.
        let one = *seen.entry(id).or_insert(std::ptr::from_ref(holder));
        if !std::ptr::eq(one, holder) {
            self.say(path.into(), format!("has the {key} \"{id}\", which is used more than once"));
        }
    }

    fn channels(&mut self) -> Vec<(String, &'a Value)> {
        let servers = self.map(&self.document["servers"]);
        let (mut operations, mut ids, mut messages) = (HashMap::new(), HashMap::new(), vec![]);
        for (name, channel) in self.map(&self.document["channels"]).into_iter().flatten() {
            let channel = self.resolve(channel);
            if name.contains(['?', '#']) {
                self.say(place(&["channels", name]), "must have no query and no fragment in its name".into());
            }
            let parameters = self.map(&channel["parameters"]);
            for wanted in placeholders(name) {
                if !parameters.is_some_and(|known| known.contains_key(wanted)) {
                    self.say(place(&["channels", name]), format!("uses {{{wanted}}} in its name without a parameter of that name"));
                }
            }
            for wanted in channel["servers"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !servers.is_some_and(|known| known.contains_key(wanted)) {
                    self.say(place(&["channels", name, "servers"]), format!("names the server \"{wanted}\", which does not exist"));
                }
            }
            for action in ["publish", "subscribe"] {
                let path = place(&["channels", name, action]);
                let operation = self.resolve(&channel[action]);
                self.unique(&mut operations, operation, "operationId", &path);
                let message = self.resolve(&operation["message"]);
                let several = message["oneOf"].as_array();
                let all = several.map_or_else(|| vec![message], |several| several.iter().map(|message| self.resolve(message)).collect());
                for message in all {
                    self.unique(&mut ids, message, "messageId", &path);
                    messages.push((format!("{path} › message"), message));
                }
            }
        }
        for (name, message) in self.map(&self.document["components"]["messages"]).into_iter().flatten() {
            messages.push((place(&["components", "messages", name]), self.resolve(message)));
        }
        messages
    }
}

/// Is the payload written in AsyncAPI's own schema language, and not in Avro or another one?
fn own_format(message: &Value) -> bool {
    message["schemaFormat"].as_str().is_none_or(|format| format.starts_with("application/vnd.aai.asyncapi") || format.starts_with("application/schema+"))
}

pub fn check(schema: &Value, document: &Value) -> Result<Vec<Mistake>, String> {
    let mut rules = Rules { document, found: vec![] };
    rules.references(document, "");
    let version = document["asyncapi"].as_str().unwrap_or_default();
    if version.starts_with("2.") {
        rules.servers();
        let messages = rules.channels();
        // The published schema allows anything as a payload, so it is checked as a schema here.
        let mut checker = Checker::new(schema);
        if let Some(rule) = checker.named(&format!("http://asyncapi.com/definitions/{version}/schema.json")) {
            let mut seen: Vec<*const Value> = vec![];
            for (path, message) in messages.into_iter().filter(|(_, message)| own_format(message)) {
                if seen.iter().any(|known| std::ptr::eq(*known, message)) {
                    continue;
                }
                seen.push(message);
                if let Some(payload) = message.get("payload") {
                    rules.found.extend(checker.run(rule, rule, payload, &format!("{path} › payload"))?);
                }
            }
        }
    }
    rules.found.truncate(MOST);
    Ok(rules.found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wrong(document: &Value) -> Vec<String> {
        let schema = json!({"definitions": {"s": {"$id": "http://asyncapi.com/definitions/2.6.0/schema.json", "type": "object", "properties": {"type": {"enum": ["object", "string"]}}}}});
        check(&schema, document).unwrap().into_iter().map(|mistake| format!("{}|{}", mistake.place, mistake.what)).collect()
    }

    #[test]
    fn a_good_document_passes() {
        let message = json!({"$ref": "#/components/messages/Up"});
        let document = json!({
            "asyncapi": "2.6.0", "servers": {"main": {"url": "{host}:1", "variables": {"host": {}}, "security": [{"key": []}]}},
            "channels": {
                "user/{id}": {"servers": ["main"], "parameters": {"id": {}}, "subscribe": {"operationId": "a", "message": message}},
                "b": {"publish": {"operationId": "b", "message": {"oneOf": [message, {"payload": {"type": "string"}}]}}},
            },
            "components": {"messages": {"Up": {"messageId": "up", "payload": {"type": "object"}, "examples": [{"$ref": "#/none"}]}}, "securitySchemes": {"key": {}}},
        });
        assert_eq!(wrong(&document), Vec::<String>::new());
    }

    #[test]
    fn names_must_fit_together() {
        let document = json!({
            "asyncapi": "2.6.0", "servers": {"main": {"url": "{host}", "security": [{"key": []}]}},
            "channels": {
                "a/{id}?x": {"servers": ["none"], "publish": {"operationId": "same", "message": {"$ref": "#/components/messages/None"}}},
                "b": {"subscribe": {"operationId": "same", "message": {"messageId": "m", "payload": {"type": "text"}}}, "publish": {"message": {"messageId": "m", "schemaFormat": "application/vnd.apache.avro;version=1.9.0", "payload": 5}}},
            },
        });
        assert_eq!(wrong(&document), [
            "channels › a/{id}?x › publish › message|refers to #/components/messages/None, which does not exist",
            "servers › main|uses {host} in its url without a variable of that name",
            "servers › main › security|names \"key\", which is not in components › securitySchemes",
            "channels › a/{id}?x|must have no query and no fragment in its name",
            "channels › a/{id}?x|uses {id} in its name without a parameter of that name",
            "channels › a/{id}?x › servers|names the server \"none\", which does not exist",
            "channels › b › subscribe|has the operationId \"same\", which is used more than once",
            "channels › b › subscribe|has the messageId \"m\", which is used more than once",
            "channels › b › subscribe › message › payload › type|must be one of object, string, not text",
        ]);
    }

    #[test]
    fn circles_and_odd_values_do_no_harm() {
        let document = json!({"asyncapi": "2.6.0", "servers": [], "channels": {"a": 5, "b": {"$ref": "#/channels/c"}, "c": {"$ref": "#/channels/b"}, "d": {"publish": {"message": []}}}, "components": "x"});
        assert_eq!(wrong(&document), Vec::<String>::new());
        assert_eq!(target(&json!({"a/b": {"имя": 1}}), "#/a~1b/%D0%B8%D0%BC%D1%8F"), Some(&json!(1)));
        assert_eq!((target(&json!({}), "other.yaml#/a"), target(&json!({}), "#/%zz")), (None, None));
    }
}
