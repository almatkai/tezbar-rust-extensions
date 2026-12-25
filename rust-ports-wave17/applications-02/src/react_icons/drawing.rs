//! Turns the icon data of a react-icons module into standalone SVG files.
//!
//! A module holds one function per icon whose body is `return GenIcon({...})(props);`. Only the
//! JSON inside is used; nothing of the module is run.
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Finds the wanted icons in the text of a module.
pub fn find(module: &str, wanted: &HashSet<String>) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for part in module.split("export function ").skip(1) {
        if found.len() == wanted.len() {
            break;
        }
        let name = part.split([' ', '(']).next().unwrap_or_default();
        if !wanted.contains(name) {
            continue;
        }
        let data = part.split_once("GenIcon(").and_then(|(_, rest)| rest.rsplit_once(")(props)")).map(|(data, _)| data);
        let tree = data.and_then(|data| serde_json::from_str::<Value>(data).ok());
        if let Some(svg) = tree.as_ref().and_then(svg) {
            found.insert(name.to_owned(), svg);
        }
    }
    found
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The name an attribute has in a file; the module uses the names of React.
fn attribute(name: &str) -> Option<String> {
    // These contain capitals in SVG itself.
    const OWN: [&str; 20] = [
        "viewBox", "preserveAspectRatio", "gradientUnits", "gradientTransform", "patternUnits", "patternContentUnits", "patternTransform",
        "clipPathUnits", "maskUnits", "maskContentUnits", "markerUnits", "markerWidth", "markerHeight", "refX", "refY", "spreadMethod",
        "stdDeviation", "filterUnits", "baseProfile", "textLength",
    ];
    let safe = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'_'));
    // Anything that starts with "on" would be a script.
    if !safe || name.to_ascii_lowercase().starts_with("on") || name.starts_with(|c: char| !c.is_ascii_alphabetic()) {
        return None;
    }
    Some(match name {
        "className" => return None,
        "xlinkHref" => "xlink:href".into(),
        "xmlSpace" => "xml:space".into(),
        "xmlnsXlink" => "xmlns:xlink".into(),
        name if OWN.contains(&name) || name.contains(['-', ':']) => name.into(),
        name => name.chars().fold(String::new(), |mut out, c| {
            if c.is_ascii_uppercase() {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
            out
        }),
    })
}

fn attributes(values: &Map<String, Value>, out: &mut String) {
    for (name, value) in values {
        let Some(name) = attribute(name) else { continue };
        let value = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Object(style) if name == "style" => {
                let rules = style.iter().filter_map(|(name, value)| Some(format!("{}:{}", attribute(name)?, value.as_str().map_or_else(|| value.to_string(), str::to_owned))));
                rules.collect::<Vec<_>>().join(";")
            }
            _ => continue,
        };
        // Drawings never need to load or run something.
        let value_lower = value.to_ascii_lowercase();
        if (name.ends_with("href") && !value.starts_with('#')) || value_lower.contains("javascript:") {
            continue;
        }
        out.push_str(&format!(" {name}=\"{}\"", escape(&value)));
    }
}

fn element(node: &Value, depth: usize, out: &mut String) {
    let tag = node["tag"].as_str().unwrap_or_default();
    let known = !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_alphanumeric());
    if depth > 30 || !known || matches!(tag.to_ascii_lowercase().as_str(), "script" | "foreignobject" | "iframe") {
        return;
    }
    out.push('<');
    out.push_str(tag);
    if let Some(values) = node["attr"].as_object() {
        attributes(values, out);
    }
    let children = node["child"].as_array().map(Vec::as_slice).unwrap_or_default();
    if children.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for child in children {
        element(child, depth + 1, out);
    }
    out.push_str(&format!("</{tag}>"));
}

/// The library gives every icon these defaults on its outermost element.
fn svg(tree: &Value) -> Option<String> {
    let given = tree["attr"].as_object().filter(|_| tree["tag"] == "svg")?;
    let mut root = Map::new();
    root.insert("xmlns".into(), "http://www.w3.org/2000/svg".into());
    for (name, value) in [("stroke", "currentColor"), ("fill", "currentColor"), ("strokeWidth", "0")] {
        root.insert(name.into(), value.into());
    }
    root.extend(given.clone());
    if !root.contains_key("viewBox") {
        root.insert("viewBox".into(), "0 0 24 24".into());
    }
    root.retain(|name, _| !matches!(name.as_str(), "width" | "height"));
    let mut out = String::new();
    let mut tree = tree.clone();
    tree["attr"] = Value::Object(root);
    element(&tree, 0, &mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(data: &str) -> Option<String> {
        let module = format!("import {{ GenIcon }} from '../lib/index.mjs';\nexport function FiA (props) {{\n  return GenIcon({data})(props);\n}};\nexport function FiB (props) {{\n  return GenIcon({{}})(props);\n}};\n");
        find(&module, &HashSet::from(["FiA".to_owned(), "FiB".into()])).remove("FiA")
    }

    #[test]
    fn data_becomes_a_file() {
        let made = one(r#"{"tag":"svg","attr":{"viewBox":"0 0 24 24","fill":"none","strokeWidth":"2"},"child":[{"tag":"path","attr":{"d":"M1 1","fillRule":"evenodd"},"child":[]}]}"#).unwrap();
        for part in ["<svg ", "xmlns=\"http://www.w3.org/2000/svg\"", "viewBox=\"0 0 24 24\"", "fill=\"none\"", "stroke=\"currentColor\"", "stroke-width=\"2\"", "<path d=\"M1 1\" fill-rule=\"evenodd\"/></svg>"] {
            assert!(made.contains(part), "{part} in {made}");
        }
        assert_eq!(made.matches("stroke-width").count(), 1);
    }

    #[test]
    fn nothing_active_gets_into_a_file() {
        let made = one(r##"{"tag":"svg","attr":{"onLoad":"x()","xlinkHref":"https://e.example"},"child":[{"tag":"script","attr":{},"child":[]},{"tag":"a b","child":[]},{"tag":"use","attr":{"xlinkHref":"#p","title":"\"<x>"}}]}"##).unwrap();
        assert!(!made.contains("x()") && !made.contains("script") && !made.contains("e.example") && made.contains("xlink:href=\"#p\""), "{made}");
        assert!(made.contains("title=\"&quot;&lt;x&gt;\""), "{made}");
        for bad in ["", "{", "[]", "{\"tag\":\"g\",\"attr\":{}}", "привет"] {
            assert_eq!(one(bad), None, "{bad}");
        }
    }
}
