//! An SVG as a small tree, and the steps that tidy it up.
use crate::{shared::rx, transform::words};
use roxmltree::{Document, Error, ParsingOptions};
use serde_json::Value;
use std::collections::HashSet;

const DEEPEST: usize = 400;
const XLINK: &str = "http://www.w3.org/1999/xlink";
const SVG: &str = "http://www.w3.org/2000/svg";
/// Name spaces of drawing programs, which no browser reads.
const EDITORS: &[&str] = &["inkscape", "sodipodi", "sketch", "figma", "adobe.com", "serif.com", "vectornator", "corel", "boxy-svg", "creativecommons", "purl.org", "22-rdf-syntax"];

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Element(Element),
    Text(String),
    Comment(String),
}

impl Element {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    /// Changes an attribute, or adds it at the end.
    pub fn set(&mut self, name: &str, value: &str) {
        match self.attributes.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => *old = value.to_owned(),
            None => self.attributes.push((name.to_owned(), value.to_owned())),
        }
    }

    fn drop(&mut self, names: &[&str]) {
        self.attributes.retain(|(name, _)| !names.contains(&name.as_str()));
    }

    /// Visits this element and everything in it, the inside first.
    fn each(&mut self, work: &mut dyn FnMut(&mut Element)) {
        for child in &mut self.children {
            if let Node::Element(child) = child {
                child.each(work);
            }
        }
        work(self);
    }

    fn look(&self, work: &mut dyn FnMut(&Element)) {
        work(self);
        for child in &self.children {
            if let Node::Element(child) = child {
                child.look(work);
            }
        }
    }
}

fn editor(space: &str) -> bool {
    EDITORS.iter().any(|name| space.contains(name))
}

/// Reads the code. Code copied out of a web page often lacks the names of its name spaces.
pub fn parse(input: &str) -> Result<Element, String> {
    let input = input.trim_start_matches('\u{feff}').trim();
    match parse_exact(input) {
        Ok(root) => Ok(root),
        Err(reason) => match (input.find("<svg"), input.rfind("</svg>")) {
            // Other code around the picture.
            (Some(start), Some(end)) if start < end => parse_exact(&input[start..end + 6]).map_err(|_| reason),
            _ => Err(reason),
        },
    }
}

fn parse_exact(input: &str) -> Result<Element, String> {
    let mut text = input.to_owned();
    for _ in 0..16 {
        let missing = match Document::parse_with_options(&text, ParsingOptions { allow_dtd: true, nodes_limit: 200_000, ..Default::default() }) {
            Ok(page) => {
                let root = page.root_element();
                if root.tag_name().name() != "svg" {
                    return Err("There is no <svg> in this code".into());
                }
                return element(root, 0);
            }
            Err(Error::UnknownNamespace(prefix, _)) => prefix,
            Err(error) => return Err(format!("This SVG is not valid: {error}")),
        };
        let start = text.find("<svg").ok_or("There is no <svg> in this code")? + 4;
        let space = if missing == "xlink" { XLINK.to_owned() } else { format!("urn:{missing}") };
        text.insert_str(start, &format!(" xmlns:{missing}=\"{space}\""));
    }
    Err("This SVG is not valid: too many unknown name spaces".into())
}

fn full_name(node: roxmltree::Node, space: Option<&str>, name: &str) -> String {
    match space {
        None | Some(SVG) => name.to_owned(),
        Some(XLINK) => format!("xlink:{name}"),
        Some(space) => match node.lookup_prefix(space) {
            Some(prefix) if !prefix.is_empty() => format!("{prefix}:{name}"),
            _ => name.to_owned(),
        },
    }
}

fn element(node: roxmltree::Node, depth: usize) -> Result<Element, String> {
    if depth > DEEPEST {
        return Err("This SVG is nested too deeply".into());
    }
    let mut attributes = vec![];
    let above = node.parent_element();
    for space in node.namespaces().filter(|space| space.name() != Some("xml")) {
        // Only what this element declares itself.
        if above.is_some_and(|above| above.lookup_namespace_uri(space.name()) == Some(space.uri())) {
            continue;
        }
        attributes.push((space.name().map_or("xmlns".to_owned(), |name| format!("xmlns:{name}")), space.uri().to_owned()));
    }
    attributes.extend(node.attributes().map(|a| (full_name(node, a.namespace(), a.name()), a.value().to_owned())));
    let mut children = vec![];
    for child in node.children() {
        if child.is_element() {
            children.push(Node::Element(element(child, depth + 1)?));
        } else if child.is_text() {
            children.push(Node::Text(child.text().unwrap_or_default().to_owned()));
        } else if child.is_comment() {
            children.push(Node::Comment(child.text().unwrap_or_default().to_owned()));
        }
    }
    Ok(Element { name: full_name(node, node.tag_name().namespace(), node.tag_name().name()), attributes, children })
}

/// Steps with the names that SVGO gives them.
const PRESET: &[&str] = &[
    "removeComments", "removeMetadata", "removeEditorsNSData", "cleanupAttrs", "removeEmptyAttrs", "removeUnknownsAndDefaults",
    "removeTitle", "removeDesc", "cleanupNumericValues", "convertColors", "cleanupIds", "collapseGroups", "removeEmptyText",
    "removeEmptyContainers", "removeUselessDefs", "removeUnusedNS",
];

pub struct Optimiser {
    steps: HashSet<String>,
    digits: i32,
}

impl Default for Optimiser {
    fn default() -> Self {
        Self { steps: PRESET.iter().filter(|name| **name != "removeTitle").map(|name| (*name).to_owned()).collect(), digits: 3 }
    }
}

impl Optimiser {
    /// Reads a configuration of SVGO. Steps that do not exist here are skipped.
    pub fn read(config: &Value) -> Result<Self, String> {
        let digits = config["floatPrecision"].as_i64().and_then(|digits| i32::try_from(digits).ok()).unwrap_or(3).clamp(0, 8);
        if config["plugins"].is_null() {
            return Ok(Self { steps: PRESET.iter().map(|name| (*name).to_owned()).collect(), digits });
        }
        let plugins = config["plugins"].as_array().ok_or("In the SVGO settings, \"plugins\" must be a list")?;
        let mut steps = HashSet::new();
        for plugin in plugins {
            let name = plugin.as_str().or_else(|| plugin["name"].as_str()).ok_or("In the SVGO settings, every plugin needs a name")?;
            if name == "preset-default" {
                let kept = PRESET.iter().filter(|name| plugin["params"]["overrides"][**name] != false);
                steps.extend(kept.map(|name| (*name).to_owned()));
            } else if plugin["active"] != false {
                steps.insert(name.to_owned());
            }
        }
        Ok(Self { steps, digits })
    }

    fn on(&self, name: &str) -> bool {
        self.steps.contains(name)
    }

    fn remove(&self, root: &mut Element, unwanted: impl Fn(&Element) -> bool) {
        root.each(&mut |element| element.children.retain(|child| !matches!(child, Node::Element(child) if unwanted(child))));
    }

    pub fn run(&self, root: &mut Element) {
        if self.on("removeComments") {
            root.each(&mut |element| element.children.retain(|child| !matches!(child, Node::Comment(_))));
        }
        for (step, name) in [("removeMetadata", "metadata"), ("removeTitle", "title"), ("removeStyleElement", "style"), ("removeScripts", "script"), ("removeScriptElement", "script")] {
            if self.on(step) {
                self.remove(root, |element| element.name == name);
            }
        }
        if self.on("removeDesc") {
            let empty = |element: &Element| !element.children.iter().any(|child| match child {
                Node::Text(text) => !text.trim().is_empty() && !text.trim_start().starts_with("Created with") && !text.trim_start().starts_with("Created using"),
                _ => true,
            });
            self.remove(root, |element| element.name == "desc" && empty(element));
        }
        if self.on("removeEditorsNSData") {
            let mut prefixes = vec![];
            root.look(&mut |element| {
                prefixes.extend(element.attributes.iter().filter(|(_, space)| editor(space)).filter_map(|(name, _)| name.strip_prefix("xmlns:")).map(str::to_owned));
            });
            let foreign = |name: &str| name.split_once(':').is_some_and(|(prefix, rest)| prefixes.iter().any(|known| known == prefix || (prefix == "xmlns" && known == rest)));
            self.remove(root, |element| foreign(&element.name));
            root.each(&mut |element| element.attributes.retain(|(name, _)| !foreign(name)));
        }
        if self.on("cleanupAttrs") {
            root.each(&mut |element| {
                for (_, value) in &mut element.attributes {
                    if value.contains(['\n', '\t', '\r']) || value.contains("  ") || value.starts_with(' ') || value.ends_with(' ') {
                        *value = value.split_whitespace().collect::<Vec<_>>().join(" ");
                    }
                }
            });
        }
        if self.on("removeEmptyAttrs") {
            root.each(&mut |element| element.attributes.retain(|(_, value)| !value.is_empty()));
        }
        if self.on("removeUnknownsAndDefaults") {
            let mut text = false;
            root.look(&mut |element| text |= element.name == "text" || element.name == "foreignObject");
            root.drop(&["version", "baseProfile", "enable-background", "contentScriptType", "contentStyleType"]);
            root.attributes.retain(|(name, value)| !(matches!(name.as_str(), "x" | "y") && matches!(value.as_str(), "0" | "0px")) && (text || name != "xml:space"));
        }
        if self.on("cleanupNumericValues") {
            root.each(&mut |element| self.numbers(element));
        }
        if self.on("convertColors") {
            root.each(&mut colours);
        }
        self.structure(root);
        if self.on("removeDimensions") {
            root.drop(&["width", "height"]);
        }
        if self.on("removeViewBox") {
            root.drop(&["viewBox"]);
        }
        if self.on("removeXMLNS") {
            root.drop(&["xmlns"]);
        }
        if self.on("removeUnusedNS") {
            let mut used = HashSet::new();
            root.look(&mut |element| {
                let names = element.attributes.iter().map(|(name, _)| name).chain([&element.name]);
                used.extend(names.filter_map(|name| name.split_once(':')).filter(|(prefix, _)| *prefix != "xmlns").map(|(prefix, _)| prefix.to_owned()));
            });
            root.each(&mut |element| element.attributes.retain(|(name, _)| name.strip_prefix("xmlns:").is_none_or(|prefix| used.contains(prefix))));
        }
    }

    /// Steps that change what is inside of what.
    fn structure(&self, root: &mut Element) {
        if self.on("cleanupIds") {
            let (mut used, mut styled) = (HashSet::new(), false);
            let reference = rx!(r##"#([^\s"')]+)"##);
            root.look(&mut |element| {
                styled |= matches!(element.name.as_str(), "style" | "script");
                for (name, value) in &element.attributes {
                    if name.starts_with("aria-") {
                        used.extend(value.split_whitespace().map(str::to_owned));
                    }
                    used.extend(reference.captures_iter(value).map(|found| found[1].to_owned()));
                    // Animations start with "name.click".
                    if matches!(name.as_str(), "begin" | "end") {
                        used.extend(value.split(';').filter_map(|part| part.trim().split_once('.')).map(|(id, _)| id.to_owned()));
                    }
                }
            });
            if !styled {
                root.each(&mut |element| element.attributes.retain(|(name, value)| name != "id" || used.contains(value)));
            }
        }
        if self.on("removeEmptyText") {
            self.remove(root, |element| matches!(element.name.as_str(), "text" | "tspan") && element.children.is_empty() && element.get("dx").is_none());
        }
        if self.on("removeEmptyContainers") || self.on("removeUselessDefs") {
            let blank = |element: &Element| element.children.iter().all(|child| matches!(child, Node::Text(text) if text.trim().is_empty()));
            let (groups, defs) = (self.on("removeEmptyContainers"), self.on("removeUselessDefs"));
            // A filter can draw something even in an empty group.
            self.remove(root, |element| blank(element) && ((groups && element.name == "g" && element.get("filter").is_none()) || (defs && element.name == "defs")));
        }
        if self.on("collapseGroups") {
            root.each(&mut |element| {
                if element.name == "switch" {
                    return;
                }
                let children = std::mem::take(&mut element.children);
                for child in children {
                    match child {
                        Node::Element(group) if group.name == "g" && group.attributes.is_empty() => element.children.extend(group.children),
                        child => element.children.push(child),
                    }
                }
            });
        }
    }

    fn rounded(&self, number: f64) -> String {
        let scale = 10f64.powi(self.digits);
        let number = (number * scale).round() / scale;
        if number == 0.0 { "0".into() } else { number.to_string() }
    }

    fn numbers(&self, element: &mut Element) {
        const LENGTHS: &[&str] = &["width", "height", "x", "y", "cx", "cy", "r", "rx", "ry", "x1", "x2", "y1", "y2", "stroke-width", "font-size", "stroke-miterlimit"];
        for (name, value) in &mut element.attributes {
            if name == "viewBox" {
                let parts: Option<Vec<f64>> = value.split([' ', ',']).filter(|part| !part.is_empty()).map(|part| part.parse().ok().filter(|n: &f64| n.is_finite())).collect();
                if let Some(parts) = parts.filter(|parts| parts.len() == 4) {
                    *value = parts.into_iter().map(|part| self.rounded(part)).collect::<Vec<_>>().join(" ");
                }
            } else if LENGTHS.contains(&name.as_str()) {
                if let Some(number) = value.strip_suffix("px").unwrap_or(value).parse().ok().filter(|n: &f64| n.is_finite()) {
                    *value = self.rounded(number);
                }
            }
        }
    }
}

/// Colours as short hex codes. Names stay, because they are readable.
fn colours(element: &mut Element) {
    for (name, value) in &mut element.attributes {
        if !matches!(name.as_str(), "fill" | "stroke" | "color" | "stop-color" | "flood-color" | "lighting-color") || !(value.starts_with('#') || value.starts_with("rgb(")) {
            continue;
        }
        if let Some(hex) = words::colour(value).ok().map(|colour| colour.hex).filter(|hex| hex.len() == 7) {
            let digits = hex.as_bytes();
            let short = digits[1] == digits[2] && digits[3] == digits[4] && digits[5] == digits[6];
            *value = if short { [0, 1, 3, 5].iter().filter_map(|at| hex.get(*at..at + 1)).collect() } else { hex };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tidy(svg: &str, config: Value) -> Element {
        let mut root = parse(svg).unwrap();
        Optimiser::read(&config).unwrap().run(&mut root);
        root
    }

    #[test]
    fn what_drawing_programs_add_is_removed() {
        let svg = r##"<?xml version="1.0"?><!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<!-- Made by a program --><svg version="1.1" id="a" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
 xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" x="0px" y="0px" width="24.00001px" viewBox="0,0 24 24" xml:space="preserve" inkscape:version="1">
<title>Т</title><desc>Created with X.</desc><metadata>m</metadata><inkscape:view/><defs></defs><g><g id="b"><path id="c" fill="#FF0000" stroke="rgb(1,2,3)" d="M0 0
 L1 1"/></g></g><use href="#u"/><g id="u"><circle r="1"/></g></svg>"##;
        let root = tidy(svg, json!({"plugins": [{"name": "preset-default", "params": {"overrides": {"removeTitle": false}}}]}));
        assert_eq!(root.attributes, [("xmlns", "http://www.w3.org/2000/svg"), ("width", "24"), ("viewBox", "0 0 24 24")].map(|(a, b)| (a.to_owned(), b.to_owned())));
        let names: Vec<_> = root.children.iter().filter_map(|child| if let Node::Element(child) = child { Some(child) } else { None }).collect();
        assert_eq!(names.iter().map(|child| child.name.as_str()).collect::<Vec<_>>(), ["title", "path", "use", "g"]);
        assert_eq!((names[1].get("fill"), names[1].get("stroke"), names[1].get("d"), names[1].get("id")), (Some("#f00"), Some("#010203"), Some("M0 0 L1 1"), None));
        assert_eq!(names[3].get("id"), Some("u"));
    }

    #[test]
    fn single_steps_can_be_chosen() {
        let svg = "<svg width='10' height='10'><!--c--><g/><title>t</title></svg>";
        assert_eq!(tidy(svg, json!({"plugins": []})), parse(svg).unwrap());
        assert_eq!(tidy(svg, json!({"plugins": ["removeDimensions"]})).attributes, []);
        assert_eq!(tidy(svg, json!({})).children, []);
        assert!(Optimiser::read(&json!({"plugins": 1})).is_err() && Optimiser::read(&json!({"plugins": [{}]})).is_err());
    }

    #[test]
    fn odd_code_is_read_or_refused() {
        assert!(parse("<svg><use xlink:href='#a' foo:bar='1'/></svg>").is_ok());
        assert!(parse("<p>Here: <br><svg><g/></svg> done").is_ok());
        for wrong in ["", "Привет", "<div/>", "<svg><g></svg>", "<svg"] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
        let deep = format!("<svg>{}{}</svg>", "<g>".repeat(5000), "</g>".repeat(5000));
        assert_eq!(parse(&deep), Err("This SVG is nested too deeply".into()));
    }
}
