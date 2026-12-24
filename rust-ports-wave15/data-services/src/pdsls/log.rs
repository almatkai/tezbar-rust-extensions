//! What each operation in a PLC audit log changed, compared with the one it follows.
use crate::kit::{array, show, text};
use serde_json::Value;
use std::collections::BTreeMap;

pub struct Change {
    pub what: &'static str,
    pub icon: &'static str,
    pub facts: Vec<(&'static str, String)>,
}

pub struct Entry<'a> {
    pub source: &'a Value,
    pub at: String,
    pub changes: Vec<Change>,
}

/// An identity after an operation.
#[derive(Default)]
struct Identity {
    rotation: Vec<String>,
    methods: BTreeMap<String, String>,
    names: Vec<String>,
    services: BTreeMap<String, String>,
}

fn strings(list: &Value) -> Vec<String> {
    array(list).iter().map(show).filter(|s| !s.is_empty()).collect()
}

fn identity(op: &Value) -> Option<Identity> {
    match text(op, "type") {
        // The first format of the directory, with one server and one key for everything.
        "create" => {
            let signing = show(&op["signingKey"]);
            Some(Identity {
                rotation: vec![show(&op["recoveryKey"]), signing.clone()],
                methods: BTreeMap::from([("atproto".into(), signing)]),
                names: vec![format!("at://{}", show(&op["handle"]))],
                services: BTreeMap::from([("atproto_pds".into(), show(&op["service"]))]),
            })
        }
        "plc_operation" => Some(Identity {
            rotation: strings(&op["rotationKeys"]),
            methods: op["verificationMethods"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), show(v))).collect(),
            names: strings(&op["alsoKnownAs"]),
            services: op["services"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), show(&v["endpoint"]))).collect(),
        }),
        _ => None,
    }
}

fn created(now: &Identity) -> Change {
    let mut facts: Vec<(&'static str, String)> = now.names.iter().map(|n| ("Handle", n.clone())).collect();
    facts.extend(now.services.iter().map(|(id, end)| ("Service", format!("{id}: {end}"))));
    facts.extend(now.rotation.iter().map(|k| ("Rotation Key", k.clone())));
    facts.extend(now.methods.iter().map(|(id, k)| ("Signing Key", format!("#{id}: {k}"))));
    Change { what: "Identity Created", icon: "plus", facts }
}

/// Additions, removals and changes of named values.
fn compare(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>, words: [&'static str; 3], icon: &'static str, out: &mut Vec<Change>) {
    for (id, value) in new {
        match old.get(id) {
            None => out.push(Change { what: words[0], icon, facts: vec![("Name", id.clone()), ("Value", value.clone())] }),
            Some(before) if before != value => {
                out.push(Change { what: words[1], icon, facts: vec![("Name", id.clone()), ("From", before.clone()), ("To", value.clone())] });
            }
            _ => {}
        }
    }
    for (id, value) in old.iter().filter(|(id, _)| !new.contains_key(*id)) {
        out.push(Change { what: words[2], icon, facts: vec![("Name", id.clone()), ("Value", value.clone())] });
    }
}

fn members(old: &[String], new: &[String], words: [&'static str; 2], fact: &'static str, icon: &'static str) -> Vec<Change> {
    let gone = |a: &[String], b: &[String], what: &'static str| -> Vec<Change> {
        a.iter().filter(|x| !b.contains(x)).map(|x| Change { what, icon, facts: vec![(fact, x.clone())] }).collect()
    };
    let mut out = gone(new, old, words[0]);
    out.extend(gone(old, new, words[1]));
    out
}

fn differences(old: &Identity, new: &Identity) -> Vec<Change> {
    let mut out = members(&old.rotation, &new.rotation, ["Rotation Key Added", "Rotation Key Removed"], "Key", "key");
    compare(&old.methods, &new.methods, ["Signing Key Added", "Signing Key Changed", "Signing Key Removed"], "shield", &mut out);
    match (old.names.as_slice(), new.names.as_slice()) {
        ([a], [b]) if a != b => {
            out.push(Change { what: "Handle Changed", icon: "at-symbol", facts: vec![("From", a.clone()), ("To", b.clone())] });
        }
        ([_], [_]) => {}
        (a, b) => out.extend(members(a, b, ["Handle Added", "Handle Removed"], "Handle", "at-symbol")),
    }
    compare(&old.services, &new.services, ["Service Added", "Service Changed", "Service Removed"], "hard-drive", &mut out);
    out
}

/// The log, newest operation first.
pub fn history(log: &[Value]) -> Vec<Entry<'_>> {
    let mut out = vec![];
    let mut last: Option<Identity> = None;
    for source in log {
        let op = &source["operation"];
        let now = identity(op);
        let mut changes = match (&now, &last) {
            (None, _) if op["type"] == "plc_tombstone" => vec![Change { what: "Identity Deleted", icon: "trash", facts: vec![] }],
            (None, _) => vec![Change { what: "Unknown Operation", icon: "question-mark", facts: vec![("Type", show(&op["type"]))] }],
            (Some(now), None) => vec![created(now)],
            (Some(now), Some(before)) => differences(before, now),
        };
        if changes.is_empty() {
            changes.push(Change { what: "No Visible Change", icon: "circle", facts: vec![] });
        }
        out.push(Entry { source, at: text(source, "createdAt").into(), changes });
        // A nullified operation was overruled, so the next one does not build on it.
        if source["nullified"] != true && now.is_some() {
            last = now;
        }
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn whats(entry: &Entry) -> Vec<&'static str> {
        entry.changes.iter().map(|c| c.what).collect()
    }

    fn op(handle: &str, server: &str, keys: &[&str], nullified: bool) -> Value {
        json!({"createdAt": "2026-01-01T00:00:00Z", "nullified": nullified, "operation": {"type": "plc_operation",
            "rotationKeys": keys, "alsoKnownAs": [handle], "verificationMethods": {"atproto": "k1"},
            "services": {"atproto_pds": {"type": "AtprotoPersonalDataServer", "endpoint": server}}}})
    }

    #[test]
    fn each_operation_is_compared_with_the_valid_one_before() {
        let first = json!({"operation": {"type": "create", "signingKey": "k1", "recoveryKey": "r1", "handle": "a.com", "service": "https://one"}});
        let log = [
            first,
            op("at://b.com", "https://one", &["r1", "k1"], false),
            op("at://evil.com", "https://two", &["r1", "k1"], true),
            op("at://b.com", "https://two", &["r1", "r2"], false),
            op("at://b.com", "https://two", &["r1", "r2"], false),
            json!({"operation": {"type": "plc_tombstone"}}),
        ];
        let all = history(&log);
        assert_eq!(whats(&all[0]), ["Identity Deleted"]);
        assert_eq!(whats(&all[1]), ["No Visible Change"]);
        assert_eq!(whats(&all[2]), ["Rotation Key Added", "Rotation Key Removed", "Service Changed"]);
        assert_eq!(all[2].changes[2].facts, [("Name", "atproto_pds".to_owned()), ("From", "https://one".into()), ("To", "https://two".into())]);
        assert_eq!(whats(&all[3]), ["Handle Changed", "Service Changed"]);
        assert_eq!(whats(&all[4]), ["Handle Changed"]);
        assert_eq!(whats(&all[5]), ["Identity Created"]);
    }

    #[test]
    fn odd_logs_are_harmless() {
        assert!(history(&[]).is_empty());
        assert_eq!(whats(&history(&[json!(null), json!({"operation": {"type": "новое"}})])[0]), ["Unknown Operation"]);
        let log = [op("at://a.com", "x", &[], false), json!({"operation": {"type": "plc_operation", "alsoKnownAs": ["at://a.com", "at://c.com"]}})];
        assert_eq!(whats(&history(&log)[0]), ["Signing Key Removed", "Handle Added", "Service Removed"]);
    }
}
