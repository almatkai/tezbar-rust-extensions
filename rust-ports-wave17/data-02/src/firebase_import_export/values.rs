//! Firestore writes every value with its type. A backup holds plain JSON.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, SecondsFormat};
use serde_json::{json, Map, Value};

/// The fields of a document as they are kept in a backup.
pub fn decode_fields(fields: &Value) -> Map<String, Value> {
    fields.as_object().into_iter().flatten().map(|(name, value)| (name.clone(), decode(value))).collect()
}

fn decode(typed: &Value) -> Value {
    let Some((kind, value)) = typed.as_object().and_then(|typed| typed.iter().next()) else { return Value::Null };
    match kind.as_str() {
        "booleanValue" | "stringValue" => value.clone(),
        // Whole numbers come as text, because JavaScript cannot hold the large ones.
        "integerValue" => value.as_i64().or_else(|| value.as_str()?.parse().ok()).map_or(Value::Null, Value::from),
        // JSON has no word for infinity or "not a number".
        "doubleValue" => value.as_f64().map_or(Value::Null, Value::from),
        "timestampValue" => match value.as_str().and_then(|raw| DateTime::parse_from_rfc3339(raw).ok()) {
            Some(at) => json!({"_seconds": at.timestamp(), "_nanoseconds": at.timestamp_subsec_nanos()}),
            None => Value::Null,
        },
        "geoPointValue" => {
            // Zero is left out by the service.
            let part = |name: &str| value[name].as_f64().unwrap_or(0.0);
            json!({"_latitude": part("latitude"), "_longitude": part("longitude")})
        }
        "bytesValue" => json!({"type": "Buffer", "data": STANDARD.decode(value.as_str().unwrap_or_default()).unwrap_or_default()}),
        "referenceValue" => {
            let path = value.as_str().and_then(|name| name.split_once("/documents/")).map_or("", |(_, path)| path);
            json!({"_path": {"segments": path.split('/').collect::<Vec<_>>()}})
        }
        "arrayValue" => value["values"].as_array().into_iter().flatten().map(decode).collect(),
        "mapValue" => Value::Object(decode_fields(&value["fields"])),
        _ => Value::Null,
    }
}

/// `PROJECT` in a reference is replaced when the document is sent.
pub const PROJECT: &str = "\u{0}project\u{0}";

pub fn encode_fields(fields: &Map<String, Value>) -> Result<Value, String> {
    fields.iter().map(|(name, value)| Ok((name.clone(), encode(value, false)?))).collect::<Result<Map<_, _>, String>>().map(Value::Object)
}

/// Exactly these two keys, and what they hold.
fn pair<'a>(map: &'a Map<String, Value>, first: &str, second: &str) -> Option<(&'a Value, &'a Value)> {
    if map.len() == 2 { map.get(first).zip(map.get(second)) } else { None }
}

fn special(map: &Map<String, Value>) -> Option<Value> {
    if let Some((seconds, nanos)) = pair(map, "_seconds", "_nanoseconds") {
        let at = DateTime::from_timestamp(seconds.as_i64()?, u32::try_from(nanos.as_u64()?).ok()?)?;
        return Some(json!({"timestampValue": at.to_rfc3339_opts(SecondsFormat::Nanos, true)}));
    }
    if let Some((latitude, longitude)) = pair(map, "_latitude", "_longitude") {
        return Some(json!({"geoPointValue": {"latitude": latitude.as_f64()?, "longitude": longitude.as_f64()?}}));
    }
    if let Some((_, data)) = pair(map, "type", "data").filter(|(kind, _)| *kind == "Buffer") {
        let bytes: Option<Vec<u8>> = data.as_array()?.iter().map(|byte| u8::try_from(byte.as_u64()?).ok()).collect();
        return Some(json!({"bytesValue": STANDARD.encode(bytes?)}));
    }
    // The original writes a reference together with its whole client. The path is enough.
    let segments = map.get("_path").filter(|_| map.keys().all(|key| matches!(key.as_str(), "_path" | "_firestore" | "_converter")))?["segments"].as_array()?;
    let segments: Option<Vec<&str>> = segments.iter().map(|part| part.as_str().filter(|part| !part.is_empty() && !part.contains('/'))).collect();
    let segments = segments.filter(|parts| !parts.is_empty() && parts.len() % 2 == 0)?;
    Some(json!({"referenceValue": format!("{PROJECT}{}", segments.join("/"))}))
}

fn encode(value: &Value, inside_list: bool) -> Result<Value, String> {
    Ok(match value {
        Value::Null => json!({"nullValue": null}),
        Value::Bool(known) => json!({"booleanValue": known}),
        Value::String(known) => json!({"stringValue": known}),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => json!({"integerValue": whole.to_string()}),
            None => json!({"doubleValue": number.as_f64()}),
        },
        Value::Array(_) if inside_list => return Err("has a list directly inside a list, which Firestore cannot store".into()),
        Value::Array(many) => json!({"arrayValue": {"values": many.iter().map(|one| encode(one, true)).collect::<Result<Vec<_>, _>>()?}}),
        Value::Object(map) => match special(map) {
            Some(known) => known,
            None => json!({"mapValue": {"fields": encode_fields(map)?}}),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_keeps_every_type() {
        let fields = json!({
            "whole": {"integerValue": "9007199254740993"}, "part": {"doubleValue": 5.0}, "text": {"stringValue": "Мир 😀"}, "yes": {"booleanValue": true}, "none": {"nullValue": null},
            "time": {"timestampValue": "2026-01-02T03:04:05.000006Z"}, "early": {"timestampValue": "1970-01-01T00:00:00Z"}, "place": {"geoPointValue": {"latitude": 43.25, "longitude": 0.0}},
            "bytes": {"bytesValue": "AP8="}, "list": {"arrayValue": {"values": [{"mapValue": {"fields": {"a": {"integerValue": "1"}}}}]}}, "empty": {"arrayValue": {"values": []}},
        });
        let kept = decode_fields(&fields);
        assert_eq!(kept["whole"], json!(9007199254740993i64));
        assert_eq!(kept["time"], json!({"_seconds": 1767323045, "_nanoseconds": 6000}));
        assert_eq!((&kept["bytes"], &kept["place"]), (&json!({"type": "Buffer", "data": [0, 255]}), &json!({"_latitude": 43.25, "_longitude": 0.0})));
        // Through a file and back again.
        let read: Value = serde_json::from_str(&Value::Object(kept).to_string()).unwrap();
        let mut again = encode_fields(read.as_object().unwrap()).unwrap();
        for (name, expected) in [("time", "2026-01-02T03:04:05.000006000Z"), ("early", "1970-01-01T00:00:00.000000000Z")] {
            assert_eq!(again[name]["timestampValue"], expected);
            again[name] = fields[name].clone();
        }
        assert_eq!(again, fields);
    }

    #[test]
    fn references_keep_their_path() {
        let kept = decode(&json!({"referenceValue": "projects/p/databases/(default)/documents/users/я"}));
        assert_eq!(kept, json!({"_path": {"segments": ["users", "я"]}}));
        assert_eq!(encode(&kept, false).unwrap(), json!({"referenceValue": format!("{PROJECT}users/я")}));
        let old = json!({"_firestore": {"projectId": "p"}, "_path": {"segments": ["a", "b"]}, "_converter": {}});
        assert_eq!(encode(&old, false).unwrap(), json!({"referenceValue": format!("{PROJECT}a/b")}));
    }

    #[test]
    fn look_alikes_stay_maps() {
        for odd in [json!({"_seconds": "x", "_nanoseconds": 1}), json!({"_seconds": 1, "_nanoseconds": 1, "more": 2}), json!({"type": "Buffer", "data": [300]}), json!({"_path": {"segments": ["one"]}}), json!({"_path": 1})] {
            assert!(encode(&odd, false).unwrap()["mapValue"].is_object(), "{odd}");
        }
        assert_eq!((decode(&json!({"doubleValue": "NaN"})), decode(&json!({})), decode(&json!(5))), (Value::Null, Value::Null, Value::Null));
        assert!(encode(&json!([[1]]), false).is_err() && encode(&json!([{"a": [1]}]), false).is_ok());
    }
}
