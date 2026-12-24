//! DNS records without any I/O: what a form means, what a copy looks like, what looks wrong.
use crate::kit::{array, text};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{Ipv4Addr, Ipv6Addr},
};

pub const TYPES: [&str; 9] = ["A", "AAAA", "CAA", "CNAME", "MX", "NS", "PTR", "SRV", "TXT"];

pub fn proxiable(kind: &str) -> bool {
    matches!(kind, "A" | "AAAA" | "CNAME")
}

pub fn ttl(raw: &str) -> Option<u64> {
    raw.trim().parse::<u64>().ok().filter(|t| *t == 1 || (30..=86_400).contains(t))
}

/// `www` and `@` relative to the zone, or a full name inside it.
pub fn full_name(raw: &str, zone: &str) -> String {
    let name = raw.trim().trim_end_matches('.').to_lowercase();
    if name.is_empty() || name == "@" || name == zone {
        zone.into()
    } else if name.ends_with(&format!(".{zone}")) {
        name
    } else {
        format!("{name}.{zone}")
    }
}

/// TXT values go over the wire in quotes.
fn quoted(raw: &str) -> String {
    let raw = raw.trim();
    if raw.len() > 1 && raw.starts_with('"') && raw.ends_with('"') {
        return raw.into();
    }
    format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The record a form describes, or which fields are wrong.
pub fn from_form(form: &Value, zone: &str) -> Result<Value, Vec<(&'static str, String)>> {
    let kind = text(form, "type");
    let content = text(form, "content").trim();
    let mut errors: Vec<(&'static str, String)> = vec![];
    let mut record = json!({"type": kind, "name": full_name(text(form, "name"), zone)});
    if !TYPES.contains(&kind) {
        errors.push(("type", "Choose a record type".into()));
    }
    if text(&record, "name").len() > 255 || text(&record, "name").contains(char::is_whitespace) {
        errors.push(("name", "Enter a host name without spaces".into()));
    }
    let mut wrong = |message: &str| errors.push(("content", message.into()));
    let parts: Vec<&str> = content.split_whitespace().collect();
    match kind {
        _ if content.is_empty() => wrong("Enter the content"),
        "A" if content.parse::<Ipv4Addr>().is_err() => wrong("Enter an IPv4 address"),
        "AAAA" if content.parse::<Ipv6Addr>().is_err() => wrong("Enter an IPv6 address"),
        // These two have no plain content in the API.
        "SRV" => match parts[..] {
            [priority, weight, port, target] => {
                let numbers = (priority.parse::<u16>(), weight.parse::<u16>(), port.parse::<u16>());
                if let (Ok(priority), Ok(weight), Ok(port)) = numbers {
                    record["data"] = json!({"priority": priority, "weight": weight, "port": port, "target": target});
                } else {
                    wrong("Priority, weight and port must be numbers from 0 to 65535");
                }
            }
            _ => wrong("Write: priority weight port target"),
        },
        "CAA" => {
            let mut words = content.splitn(3, char::is_whitespace);
            match (words.next().and_then(|f| f.parse::<u8>().ok()), words.next(), words.next()) {
                (Some(flags), Some(tag), Some(value)) => {
                    record["data"] = json!({"flags": flags, "tag": tag, "value": value.trim().trim_matches('"')});
                }
                _ => wrong("Write: flags tag value, for example 0 issue \"letsencrypt.org\""),
            }
        }
        "TXT" => record["content"] = json!(quoted(content)),
        "CNAME" | "MX" | "NS" | "PTR" if parts.len() != 1 => wrong("Enter one host name"),
        _ => record["content"] = json!(content),
    }
    match ttl(text(form, "ttl")) {
        Some(ttl) => record["ttl"] = json!(ttl),
        None => errors.push(("ttl", "Use 1 for automatic, or 30 to 86400 seconds".into())),
    }
    if proxiable(kind) {
        record["proxied"] = json!(form["proxied"] == true);
    }
    if kind == "MX" {
        match text(form, "priority").trim().parse::<u16>() {
            Ok(priority) => record["priority"] = json!(priority),
            Err(_) => errors.push(("priority", "Enter a number from 0 to 65535".into())),
        }
    }
    let comment = text(form, "comment").trim();
    if comment.chars().count() > 100 {
        errors.push(("comment", "Use at most 100 characters".into()));
    }
    record["comment"] = if comment.is_empty() { Value::Null } else { json!(comment) };
    if errors.is_empty() { Ok(record) } else { Err(errors) }
}

/// The same record for another zone, with its name moved there.
pub fn for_zone(record: &Value, from: &str, to: &str) -> Value {
    let name = text(record, "name");
    let name = match name.strip_suffix(from) {
        Some("") => to.to_owned(),
        Some(host) if host.ends_with('.') => format!("{host}{to}"),
        _ => name.to_owned(),
    };
    let mut copy = Map::new();
    for key in ["type", "content", "ttl", "priority", "data", "settings", "comment", "tags"] {
        let value = &record[key];
        let blank = value.is_null() || value.as_object().is_some_and(Map::is_empty) || value.as_array().is_some_and(Vec::is_empty);
        // A record with structured data is described by that alone.
        if !blank && !(key == "content" && record["data"].is_object()) {
            copy.insert(key.into(), value.clone());
        }
    }
    if proxiable(text(record, "type")) {
        copy.insert("proxied".into(), json!(record["proxied"] == true));
    }
    copy.insert("name".into(), json!(name));
    Value::Object(copy)
}

/// The batch request for one bulk action, or what is missing for it.
pub fn bulk(form: &Value, records: &[Value], from: &str, to: Option<&str>) -> Result<Value, (&'static str, String)> {
    let patch = |key: &str, value: Value| records.iter().map(|r| json!({"id": r["id"], key: value})).collect::<Vec<_>>();
    if records.is_empty() {
        return Err(("records", "Choose at least one record".into()));
    }
    Ok(match text(form, "action") {
        "set-ttl" => {
            let ttl = ttl(text(form, "ttl")).ok_or(("ttl", "Use 1 for automatic, or 30 to 86400 seconds".to_owned()))?;
            json!({"patches": patch("ttl", json!(ttl))})
        }
        "set-proxied" => {
            let chosen: Vec<Value> = records
                .iter()
                .filter(|r| proxiable(text(r, "type")))
                .map(|r| json!({"id": r["id"], "proxied": form["proxied"] == true}))
                .collect();
            if chosen.is_empty() {
                return Err(("records", "Only A, AAAA and CNAME records can be proxied".into()));
            }
            json!({"patches": chosen})
        }
        "add-tag" => {
            let tag = text(form, "tag").trim();
            if tag.is_empty() {
                return Err(("tag", "Enter a tag".into()));
            }
            let patches: Vec<Value> = records
                .iter()
                .map(|r| {
                    let mut tags: Vec<&str> = array(&r["tags"]).iter().filter_map(Value::as_str).collect();
                    if !tags.contains(&tag) {
                        tags.push(tag);
                    }
                    json!({"id": r["id"], "tags": tags})
                })
                .collect();
            json!({"patches": patches})
        }
        "copy" => {
            let to = to.ok_or(("target", "Choose the zone to copy to".to_owned()))?;
            json!({"posts": records.iter().map(|r| for_zone(r, from, to)).collect::<Vec<_>>()})
        }
        "delete" => json!({"deletes": records.iter().map(|r| json!({"id": r["id"]})).collect::<Vec<_>>()}),
        _ => return Err(("action", "Choose an action".into())),
    })
}

#[derive(Debug, PartialEq)]
pub struct Finding {
    pub severity: &'static str,
    pub title: String,
    pub about: String,
    pub records: Vec<String>,
}

/// Simple checks on a zone's records. Returns a score out of 100 and what lowered it.
pub fn health(zone: &str, records: &[Value], dnssec: &str) -> (i64, Vec<Finding>) {
    let mut found = vec![];
    let mut add = |severity, title: &str, about: String, records: Vec<&Value>| {
        found.push(Finding { severity, title: title.into(), about, records: records.iter().map(|r| text(r, "id").to_owned()).collect() });
    };
    let mut by_name: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for record in records {
        by_name.entry(text(record, "name").to_lowercase()).or_default().push(record);
    }
    let value = |r: &Value| text(r, "content").trim_matches('"').to_lowercase();
    if dnssec != "active" {
        add("warning", "DNSSEC is not active", format!("Answers for {zone} are not signed."), vec![]);
    }
    let apex = by_name.get(zone).map(Vec::as_slice).unwrap_or_default();
    if !apex.iter().any(|r| proxiable(text(r, "type"))) {
        add("warning", "The bare domain leads nowhere", format!("{zone} has no A, AAAA or CNAME record."), vec![]);
    }
    let policy = by_name.get(&format!("_dmarc.{zone}")).map(Vec::as_slice).unwrap_or_default();
    if !policy.iter().any(|r| r["type"] == "TXT" && value(r).starts_with("v=dmarc1")) {
        add("info", "No DMARC policy", format!("Add a TXT record at _dmarc.{zone} to protect against forged mail."), vec![]);
    }
    for (name, group) in &by_name {
        let spf: Vec<&Value> = group.iter().copied().filter(|r| r["type"] == "TXT" && value(r).starts_with("v=spf1")).collect();
        if spf.len() > 1 {
            add("critical", "More than one SPF record", format!("{name} has {} of them; receivers then ignore SPF.", spf.len()), spf);
        }
        let aliases: Vec<&Value> = group.iter().copied().filter(|r| r["type"] == "CNAME").collect();
        if !aliases.is_empty() && group.len() > aliases.len() {
            add("critical", "CNAME next to other records", format!("{name} has a CNAME and other records, which contradict each other."), group.clone());
        }
        let mut same: BTreeMap<(&str, String), Vec<&Value>> = BTreeMap::new();
        for record in group {
            same.entry((text(record, "type"), value(record))).or_default().push(record);
        }
        for ((kind, _), twins) in same.into_iter().filter(|(_, twins)| twins.len() > 1) {
            add("warning", "Duplicate record", format!("{name} has the same {kind} record {} times.", twins.len()), twins);
        }
    }
    let open: Vec<&Value> = records
        .iter()
        .filter(|r| {
            let name = text(r, "name").to_lowercase();
            proxiable(text(r, "type")) && r["proxied"] != true && (name == zone || name == format!("www.{zone}"))
        })
        .collect();
    if !open.is_empty() {
        let names: BTreeSet<&str> = open.iter().map(|r| text(r, "name")).collect();
        let names = names.into_iter().collect::<Vec<_>>().join(", ");
        add("info", "Web records are not proxied", format!("Visitors of {names} reach your server directly."), open);
    }
    let lost: i64 = found.iter().map(|f| match f.severity { "critical" => 30, "warning" => 15, _ => 5 }).sum();
    ((100 - lost).max(0), found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_end_up_inside_the_zone() {
        for (raw, full) in [("@", "ex.com"), ("", "ex.com"), ("www", "www.ex.com"), ("WWW.ex.com.", "www.ex.com"), ("notex.com", "notex.com.ex.com")] {
            assert_eq!(full_name(raw, "ex.com"), full, "{raw}");
        }
    }

    #[test]
    fn forms_become_records() {
        let form = |kind: &str, content: &str| json!({"type": kind, "name": "a", "content": content, "ttl": "1", "priority": "10", "proxied": true, "comment": ""});
        assert_eq!(
            from_form(&form("A", "1.2.3.4"), "ex.com").unwrap(),
            json!({"type": "A", "name": "a.ex.com", "content": "1.2.3.4", "ttl": 1, "proxied": true, "comment": null})
        );
        assert_eq!(from_form(&form("TXT", r#"привет "x""#), "ex.com").unwrap()["content"], r#""привет \"x\"""#);
        assert_eq!(from_form(&form("MX", "mail.ex.com"), "ex.com").unwrap()["priority"], 10);
        assert_eq!(from_form(&form("SRV", "1 2 443 t.ex.com"), "ex.com").unwrap()["data"]["port"], 443);
        assert_eq!(from_form(&form("CAA", "0 issue \"le.org\""), "ex.com").unwrap()["data"], json!({"flags": 0, "tag": "issue", "value": "le.org"}));
        for (kind, content) in [("A", "::1"), ("AAAA", "1.2.3.4"), ("SRV", "1 2 3"), ("SRV", "1 2 99999 t"), ("CAA", "x"), ("MX", "a b"), ("TXT", " "), ("LOC", "x")] {
            assert!(from_form(&form(kind, content), "ex.com").is_err(), "{kind} {content}");
        }
        let long = json!({"type": "A", "name": "a b", "content": "1.1.1.1", "ttl": "20", "comment": "й".repeat(101)});
        let fields: Vec<_> = from_form(&long, "ex.com").unwrap_err().into_iter().map(|(f, _)| f).collect();
        assert_eq!(fields, ["name", "ttl", "comment"]);
    }

    #[test]
    fn copies_move_to_the_other_zone() {
        let record = json!({"id": "1", "type": "A", "name": "www.a.com", "content": "1.1.1.1", "ttl": 1, "proxied": false, "tags": []});
        assert_eq!(for_zone(&record, "a.com", "b.org"), json!({"type": "A", "name": "www.b.org", "content": "1.1.1.1", "ttl": 1, "proxied": false}));
        assert_eq!(for_zone(&json!({"type": "TXT", "name": "a.com"}), "a.com", "b.org")["name"], "b.org");
        assert_eq!(for_zone(&json!({"type": "TXT", "name": "xa.com"}), "a.com", "b.org")["name"], "xa.com");
    }

    #[test]
    fn bulk_requests_name_only_chosen_records() {
        let records = [json!({"id": "1", "type": "A", "tags": ["x"]}), json!({"id": "2", "type": "TXT"})];
        assert_eq!(bulk(&json!({"action": "delete"}), &records, "a.com", None).unwrap(), json!({"deletes": [{"id": "1"}, {"id": "2"}]}));
        assert_eq!(bulk(&json!({"action": "set-proxied", "proxied": true}), &records, "a.com", None).unwrap(), json!({"patches": [{"id": "1", "proxied": true}]}));
        assert_eq!(bulk(&json!({"action": "add-tag", "tag": "x"}), &records, "a.com", None).unwrap()["patches"][0]["tags"], json!(["x"]));
        assert_eq!(bulk(&json!({"action": "set-ttl", "ttl": "5"}), &records, "a.com", None).unwrap_err().0, "ttl");
        assert_eq!(bulk(&json!({"action": "copy"}), &records, "a.com", None).unwrap_err().0, "target");
        assert_eq!(bulk(&json!({"action": "delete"}), &[], "a.com", None).unwrap_err().0, "records");
    }

    #[test]
    fn health_counts_what_is_wrong() {
        let good = [
            json!({"id": "1", "type": "A", "name": "ex.com", "content": "1.1.1.1", "proxied": true}),
            json!({"id": "2", "type": "TXT", "name": "_dmarc.ex.com", "content": "\"v=DMARC1; p=none\""}),
        ];
        assert_eq!(health("ex.com", &good, "active"), (100, vec![]));
        let bad = [
            json!({"id": "1", "type": "TXT", "name": "ex.com", "content": "v=spf1 a"}),
            json!({"id": "2", "type": "TXT", "name": "ex.com", "content": "\"v=spf1 b\""}),
            json!({"id": "3", "type": "CNAME", "name": "x.ex.com", "content": "y"}),
            json!({"id": "4", "type": "A", "name": "x.ex.com", "content": "1.1.1.1"}),
        ];
        let (score, found) = health("ex.com", &bad, "disabled");
        assert_eq!(score, 5);
        assert_eq!(found.iter().filter(|f| f.severity == "critical").count(), 2);
        assert_eq!(health("ex.com", &[], "active").0, 80);
    }
}
