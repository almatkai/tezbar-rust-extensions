//! Lexicon schemas: where they are published and how they are shown.
use super::{did_from_dns, document, is_domain};
use crate::kit::{self, array, show, text, Fault};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::encode_component as enc;
use tezbar_port_kit::{ui, web};
use url::Url;

/// `app.bsky.feed.post` is published by whoever controls `feed.bsky.app`.
pub fn authority(nsid: &str) -> Option<String> {
    let (group, name) = nsid.rsplit_once('.')?;
    let named = !name.is_empty() && name.len() <= 63 && name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric());
    let host = group.split('.').rev().collect::<Vec<_>>().join(".");
    (named && nsid.len() <= 317 && is_domain(&host)).then_some(host)
}

pub async fn fetch(nsid: &str) -> Result<Value, Fault> {
    let Some(host) = authority(nsid) else {
        return Err(Fault::titled("Not a Lexicon Name", "Enter a full name with at least three parts, such as app.bsky.feed.post."));
    };
    let did = did_from_dns(&format!("_lexicon.{host}"))
        .await
        .map_err(|error| Fault::titled("Lexicon Not Found", format!("{host} does not say where its lexicons are published: {error}")))?;
    let doc = document(&did).await?;
    let server = array(&doc["service"])
        .iter()
        .find(|s| text(s, "id").ends_with("#atproto_pds"))
        .and_then(|s| Url::parse(text(s, "serviceEndpoint")).ok())
        .ok_or_else(|| Fault::from("The publisher has no data server"))?;
    let path = format!("/xrpc/com.atproto.repo.getRecord?repo={}&collection=com.atproto.lexicon.schema&rkey={}", enc(&did), enc(nsid));
    let url = server.join(&path).map_err(|_| "The data server has an invalid address")?;
    let reply = kit::read(|| web::Request::get(url.as_str())).await?;
    if reply.status == 400 || reply.status == 404 {
        return Err(Fault::titled("Lexicon Not Found", format!("{host} has not published {nsid}.")));
    }
    let schema = reply.success()?.json()?["value"].clone();
    if !schema["defs"].is_object() || schema["id"] != nsid {
        return Err("The data server sent something that is not this lexicon".into());
    }
    Ok(json!({"did": did, "schema": schema}))
}

fn code(value: &str) -> String {
    format!("`{}`", ui::clean_line(value, 500).replace('`', "'"))
}

fn plain(value: &Value) -> String {
    ui::escape_markdown(&ui::bounded(value.as_str().unwrap_or_default(), 4000))
}

fn words(value: &Value) -> Vec<String> {
    array(value).iter().map(show).collect()
}

fn kind(prop: &Value) -> String {
    let name = text(prop, "type");
    if let Some(target) = prop["ref"].as_str() {
        code(target)
    } else if prop["refs"].is_array() {
        "one of".into()
    } else if let Some(format) = prop["format"].as_str() {
        code(&format!("{name}:{format}"))
    } else {
        code(name)
    }
}

fn limits(prop: &Value) -> String {
    let mut out = vec![];
    for (key, label) in [
        ("minLength", "min bytes"), ("maxLength", "max bytes"), ("minGraphemes", "min characters"), ("maxGraphemes", "max characters"),
        ("minimum", "at least"), ("maximum", "at most"), ("maxSize", "max size"),
    ] {
        if prop[key].is_number() {
            out.push(format!("{label} {}", prop[key]));
        }
    }
    for (key, label) in [("accept", "accepts"), ("enum", "only"), ("knownValues", "such as")] {
        let list = words(&prop[key]);
        if !list.is_empty() {
            out.push(format!("{label} {}", list.join(", ")));
        }
    }
    for (key, label) in [("const", "always"), ("default", "default")] {
        if !prop[key].is_null() {
            out.push(format!("{label} {}", prop[key]));
        }
    }
    if prop["closed"] == true {
        out.push("closed".into());
    }
    if out.is_empty() { String::new() } else { format!(" ({})", ui::escape_markdown(&out.join("; "))) }
}

fn refs(prop: &Value) -> String {
    words(&prop["refs"]).iter().map(|r| format!("  - {}\n", code(r))).collect()
}

/// One line per property, with its limits and description.
fn properties(object: &Value) -> String {
    let required = words(&object["required"]);
    let mut out = String::new();
    for (name, prop) in object["properties"].as_object().into_iter().flatten() {
        let must = if required.contains(name) { ", required" } else { "" };
        out.push_str(&format!("- **{}** {}{must}{}\n{}", ui::escape_markdown(name), kind(prop), limits(prop), refs(prop)));
        if prop["items"].is_object() {
            out.push_str(&format!("  - each {}{}\n{}", kind(&prop["items"]), limits(&prop["items"]), refs(&prop["items"])));
        }
        if prop["description"].is_string() {
            out.push_str(&format!("  - {}\n", plain(&prop["description"]).replace('\n', " ")));
        }
    }
    out
}

fn body(out: &mut String, title: &str, part: &Value) {
    if !part.is_object() {
        return;
    }
    let schema = &part["schema"];
    out.push_str(&format!("### {title}\n\nEncoding {}\n\n", code(text(part, "encoding"))));
    if schema["ref"].is_string() {
        out.push_str(&format!("Schema {}\n\n", kind(schema)));
    }
    out.push_str(&refs(schema));
    out.push_str(&properties(schema));
    out.push('\n');
}

fn permission(p: &Value) -> String {
    let mut out = format!("- {}\n", code(text(p, "resource")));
    for (key, label) in [("collection", "Collections"), ("action", "Actions"), ("lxm", "Methods")] {
        let list: Vec<String> = words(&p[key]).iter().map(|w| code(w)).collect();
        if !list.is_empty() {
            out.push_str(&format!("  - {label}: {}\n", list.join(", ")));
        }
    }
    if p["aud"].is_string() {
        out.push_str(&format!("  - Audience: {}\n", code(text(p, "aud"))));
    }
    if p["inheritAud"] == true {
        out.push_str("  - Uses the audience of the request\n");
    }
    out
}

fn definition(name: &str, def: &Value) -> String {
    let mut out = format!("## {} {}{}\n\n", if name == "main" { "Main".into() } else { ui::escape_markdown(name) }, code(text(def, "type")), limits(def));
    for (key, label) in [("title", "Title: "), ("detail", "Detail: "), ("description", "")] {
        if def[key].is_string() {
            out.push_str(&format!("{label}{}\n\n", plain(&def[key])));
        }
    }
    for key in ["title:langs", "detail:langs"] {
        for (language, translated) in def[key].as_object().into_iter().flatten() {
            out.push_str(&format!("- {}: {}\n", code(language), plain(translated)));
        }
    }
    if def["key"].is_string() {
        out.push_str(&format!("Record key {}\n\n", code(text(def, "key"))));
    }
    // The format allows other kinds, but only these two mean something in a permission set.
    let granted: String = array(&def["permissions"]).iter().filter(|p| matches!(text(p, "resource"), "repo" | "rpc")).map(permission).collect();
    for (title, part) in [
        ("Permissions", granted),
        ("Properties", properties(&def["record"])),
        ("Properties", properties(def)),
        ("Parameters", properties(&def["parameters"])),
    ] {
        if !part.is_empty() {
            out.push_str(&format!("### {title}\n\n{part}\n"));
        }
    }
    body(&mut out, "Input", &def["input"]);
    body(&mut out, "Output", &def["output"]);
    body(&mut out, "Messages", &def["message"]);
    if !array(&def["errors"]).is_empty() {
        out.push_str("### Errors\n\n");
        for error in array(&def["errors"]) {
            let about = plain(&error["description"]);
            out.push_str(&format!("- **{}**{}{about}\n", plain(&error["name"]), if about.is_empty() { "" } else { ": " }));
        }
        out.push('\n');
    }
    if def["refs"].is_array() {
        out.push_str(&format!("### One Of\n\n{}\n", refs(def)));
    }
    if def["items"].is_object() {
        out.push_str(&format!("### Items\n\n{}{}\n{}\n", kind(&def["items"]), limits(&def["items"]), refs(&def["items"])));
    }
    out
}

pub fn render(schema: &Value) -> String {
    let mut out = format!("# {}\n\n", plain(&schema["id"]));
    if schema["description"].is_string() {
        out.push_str(&format!("{}\n\n", plain(&schema["description"])));
    }
    let none = Map::new();
    let defs = schema["defs"].as_object().unwrap_or(&none);
    // The main definition is what the name stands for, so it comes first.
    let (main, others): (Vec<_>, Vec<_>) = defs.iter().partition(|(name, _)| *name == "main");
    for (name, def) in main.into_iter().chain(others) {
        out.push_str(&definition(name, def));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lead_to_their_publisher() {
        assert_eq!(authority("app.bsky.feed.post").as_deref(), Some("feed.bsky.app"));
        assert_eq!(authority("com.example.thing").as_deref(), Some("example.com"));
        for bad in ["", "post", "a.b", "app.bsky.feed.", "app.bsky.feed.po-st", "приложение.а.б", "app.bsky feed.x", &"a.".repeat(400)] {
            assert_eq!(authority(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_schema_is_readable() {
        let shown = render(&json!({"lexicon": 1, "id": "com.example.thing", "defs": {
            "aux": {"type": "string", "knownValues": ["a", "b"], "maxLength": 10},
            "main": {"type": "procedure", "description": "Does *things*",
                "parameters": {"type": "params", "required": ["who"], "properties": {"who": {"type": "string", "format": "did", "description": "Кто"}}},
                "input": {"encoding": "application/json", "schema": {"type": "ref", "ref": "#aux"}},
                "output": {"encoding": "application/json", "schema": {"type": "object", "properties": {
                    "list": {"type": "array", "items": {"type": "union", "refs": ["#one", "#two"]}}, "n": {"type": "integer", "minimum": 1, "default": 5}}}},
                "errors": [{"name": "Gone", "description": "It is gone"}]}}}));
        assert!(shown.find("## Main `procedure`") < shown.find("## aux `string`"), "{shown}");
        for part in ["Does \\*things\\*", "- **who** `string:did`, required", "Кто", "Schema `#aux`", "each one of", "  - `#two`",
            "- **n** `integer` (at least 1; default 5)", "- **Gone**: It is gone", "max bytes 10; such as a, b"] {
            assert!(shown.contains(part), "{part} not in {shown}");
        }
    }

    #[test]
    fn a_permission_set_is_readable() {
        let shown = render(&json!({"id": "x", "defs": {"main": {"type": "permission-set", "title": "Post", "title:langs": {"ru": "Публикация"},
            "permissions": [{"resource": "repo", "collection": ["a.b.c"], "action": ["create"]}, {"resource": "blob"}, {"resource": "rpc", "lxm": ["x`y"], "inheritAud": true}]}}}));
        assert!(shown.contains("Публикация") && shown.contains("Collections: `a.b.c`") && shown.contains("`x'y`"), "{shown}");
        assert!(!shown.contains("blob"));
        assert_eq!(render(&Value::Null), "# \n\n");
    }
}
