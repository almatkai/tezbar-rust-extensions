//! Writes an SVG tree as a component for React, React Native or Preact.
use super::tree::{Element, Node};
use crate::transform::{json::quoted, markup::{jsx_text, jsx_value, react_name, react_style}};
use serde_json::Value;
use std::collections::BTreeSet;

const WIDTH: usize = 80;

pub struct Options {
    dimensions: bool,
    memo: bool,
    native: bool,
    passes_ref: bool,
    title: bool,
    typed: bool,
    icon: bool,
    named: bool,
    /// `end`, `start` or `none`.
    props: String,
    runtime: String,
}

impl Options {
    pub fn read(settings: &Value) -> Self {
        let on = |name: &str| settings[name] == true;
        let text = |name: &str| settings[name].as_str().unwrap_or_default().to_owned();
        Self {
            dimensions: on("dimensions"),
            memo: on("memo"),
            native: on("native"),
            passes_ref: on("ref"),
            // React Native has no title element.
            title: on("titleProp") && !on("native"),
            typed: on("typescript"),
            icon: on("icon"),
            named: text("exportType") == "named",
            props: text("expandProps"),
            runtime: text("jsxRuntime"),
        }
    }
}

/// The name of an element in `react-native-svg`, if it has one.
fn native_name(name: &str) -> Option<String> {
    const KNOWN: &[&str] = &[
        "svg", "circle", "clipPath", "ellipse", "g", "text", "tspan", "textPath", "path", "polygon", "polyline", "line", "rect", "use",
        "image", "symbol", "defs", "linearGradient", "radialGradient", "stop", "pattern", "mask", "marker", "foreignObject", "filter",
    ];
    if !KNOWN.contains(&name) && !name.starts_with("fe") {
        return None;
    }
    if name == "tspan" {
        return Some("TSpan".into());
    }
    let (first, rest) = name.split_at(1);
    Some(first.to_uppercase() + rest)
}

struct Writer<'a> {
    options: &'a Options,
    /// Elements of React Native that need an import.
    imports: BTreeSet<String>,
}

fn attribute(name: &str, value: &str) -> Option<String> {
    if name == "style" {
        return Some(format!("style={{{{ {} }}}}", react_style(value)));
    }
    // Code in an attribute is text in SVG and a function in React.
    if name.len() > 2 && name.starts_with("on") {
        return None;
    }
    let number = value.len() < 16 && value.parse::<f64>().is_ok_and(|n| n.is_finite() && n.to_string() == value);
    Some(format!("{}={}", react_name(name), if number { format!("{{{value}}}") } else { jsx_value(value) }))
}

impl Writer<'_> {
    fn element(&mut self, element: &Element, extra: &[String], depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth);
        let name = if self.options.native {
            let Some(name) = native_name(&element.name) else { return };
            if name != "Svg" {
                self.imports.insert(name.clone());
            }
            name
        } else if element.name.contains(':') {
            // JSX has no elements from other name spaces.
            return;
        } else {
            element.name.clone()
        };
        let own = element.attributes.iter().filter(|(name, _)| !(self.options.native && name == "class"));
        let mut attributes: Vec<String> = own.filter_map(|(name, value)| attribute(name, value)).collect();
        for extra in extra {
            // Properties at the start can be overruled by the attributes of the picture.
            if extra == "{...props}" && self.options.props == "start" { attributes.insert(0, extra.clone()) } else { attributes.push(extra.clone()) }
        }
        let flat = if attributes.is_empty() { String::new() } else { format!(" {}", attributes.join(" ")) };
        let inside = self.inside(element, depth);
        let end = if inside.is_empty() { " />" } else { ">" };
        out.push_str(&pad);
        if pad.len() + name.len() + 1 + flat.len() + end.len() <= WIDTH {
            out.push_str(&format!("<{name}{flat}{end}"));
        } else {
            let lines: String = attributes.iter().map(|text| format!("\n{pad}  {text}")).collect();
            out.push_str(&format!("<{name}{lines}\n{pad}{}", end.trim_start()));
        }
        if !inside.is_empty() {
            // Text stands right between the tags, because spaces would be drawn.
            if inside.starts_with('\n') {
                out.push_str(&format!("{inside}{pad}</{name}>"));
            } else {
                out.push_str(&format!("{inside}</{name}>"));
            }
        }
        out.push('\n');
    }

    fn inside(&mut self, element: &Element, depth: usize) -> String {
        let texts = element.children.iter().any(|child| matches!(child, Node::Text(text) if !text.trim().is_empty()));
        if matches!(element.name.as_str(), "style" | "script") {
            let text: String = element.children.iter().filter_map(|child| if let Node::Text(text) = child { Some(text.as_str()) } else { None }).collect();
            return if text.trim().is_empty() { String::new() } else { format!("{{{}}}", quoted(&text)) };
        }
        let mut out = String::new();
        for child in &element.children {
            match child {
                Node::Text(_) if !texts => {}
                Node::Text(text) if text.contains('\n') || text.starts_with(' ') || text.ends_with(' ') => out.push_str(&format!("{{{}}}", quoted(text))),
                Node::Text(text) => out.push_str(&jsx_text(text)),
                Node::Comment(text) => {
                    let comment = format!("{{/*{}*/}}", text.replace("*/", "* /"));
                    out.push_str(&if texts { comment } else { format!("{}{comment}\n", "  ".repeat(depth + 1)) });
                }
                Node::Element(child) if texts => {
                    let mut inner = String::new();
                    self.element(child, &[], 0, &mut inner);
                    out.push_str(inner.trim_end());
                }
                Node::Element(child) => self.element(child, &[], depth + 1, &mut out),
            }
        }
        if texts || out.is_empty() { out } else { format!("\n{out}") }
    }
}

pub fn write(mut root: Element, name: &str, options: &Options) -> String {
    if options.icon {
        let size = if options.native { "24" } else { "1em" };
        root.set("width", size);
        root.set("height", size);
    } else if !options.dimensions {
        root.attributes.retain(|(name, _)| name != "width" && name != "height");
    }
    let mut extra = vec![];
    if options.title {
        extra.push("aria-labelledby={titleId}".to_owned());
    }
    if options.passes_ref {
        extra.push("ref={ref}".into());
    }
    if options.props != "none" {
        extra.push("{...props}".into());
    }
    let mut old_title = None;
    if options.title {
        root.children.retain(|child| match child {
            Node::Element(child) if child.name == "title" => {
                let text = child.children.iter().filter_map(|child| if let Node::Text(text) = child { Some(text.as_str()) } else { None });
                old_title = Some(text.collect::<String>().trim().to_owned());
                false
            }
            _ => true,
        });
        // The writer puts the condition in the place of this comment.
        root.children.insert(0, Node::Comment("title".into()));
    }
    let mut writer = Writer { options, imports: BTreeSet::new() };
    let mut svg = String::new();
    writer.element(&root, &extra, 1, &mut svg);
    if options.title {
        let given = "title ? <title id={titleId}>{title}</title> : null";
        let line = match old_title.filter(|text| !text.is_empty()) {
            Some(old) => format!("{{title === undefined ? (\n      <title id={{titleId}}>{}</title>\n    ) : {given}}}", jsx_text(&old)),
            None => format!("{{{given}}}"),
        };
        svg = svg.replacen("{/*title*/}", &line, 1);
    }

    let mut head = String::new();
    let library = if options.runtime == "classic-preact" { "preact/compat" } else { "react" };
    match options.runtime.as_str() {
        "classic" => head.push_str("import * as React from \"react\";\n"),
        "classic-preact" => head.push_str("import { h } from \"preact\";\n"),
        _ => {}
    }
    let mut from_library = vec![];
    if options.typed && !options.native && (options.props != "none" || options.title || options.passes_ref) {
        from_library.push("SVGProps");
    }
    if options.passes_ref {
        if options.typed {
            from_library.push("Ref");
        }
        from_library.push("forwardRef");
    }
    if options.memo {
        from_library.push("memo");
    }
    if options.native {
        let mut names: Vec<String> = writer.imports.into_iter().collect();
        if options.typed {
            names.insert(0, "SvgProps".into());
        }
        let names = if names.is_empty() { String::new() } else { format!(", {{ {} }}", names.join(", ")) };
        head.push_str(&format!("import Svg{names} from \"react-native-svg\";\n"));
    }
    if !from_library.is_empty() {
        head.push_str(&format!("import {{ {} }} from \"{library}\";\n", from_library.join(", ")));
    }
    if options.title && options.typed {
        head.push_str("\ninterface SVGRProps {\n  title?: string;\n  titleId?: string;\n}\n\n");
    }

    let kind = match (options.typed, options.native, options.title) {
        (false, ..) => String::new(),
        (true, true, _) => ": SvgProps".into(),
        (true, false, true) => ": SVGProps<SVGSVGElement> & SVGRProps".into(),
        (true, false, false) => ": SVGProps<SVGSVGElement>".into(),
    };
    let rest = if options.props == "none" { "" } else { ", ...props" };
    let first = match (options.title, options.props == "none", options.passes_ref) {
        (true, ..) => format!("{{ title, titleId{rest} }}{kind}"),
        (false, true, false) => String::new(),
        (false, true, true) => format!("_props{kind}"),
        (false, false, _) => format!("props{kind}"),
    };
    let second = match (options.passes_ref, options.typed) {
        (false, _) => "",
        (true, false) => ", ref",
        (true, true) if options.native => ", ref: Ref<Svg>",
        (true, true) => ", ref: Ref<SVGSVGElement>",
    };
    let mut out = format!("{head}const {name} = ({first}{second}) => (\n{svg});\n");
    let mut last = name.to_owned();
    for (on, wrapper, call) in [(options.passes_ref, "ForwardRef", "forwardRef"), (options.memo, "Memo", "memo")] {
        if on {
            // The person may have chosen this very name.
            let wrapped = if last == wrapper || name == wrapper { format!("{wrapper}Component") } else { wrapper.to_owned() };
            out.push_str(&format!("const {wrapped} = {call}({last});\n"));
            last = wrapped;
        }
    }
    out.push_str(&if options.named { format!("export {{ {last} as ReactComponent }};\n") } else { format!("export default {last};\n") });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::svgr::{settled, tree};
    use serde_json::json;

    const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><title>Old</title><path stroke-width="1.5" class="a" style="fill:red" d="M0 0"/></svg>"##;

    fn code(svg: &str, change: Value) -> String {
        write(tree::parse(svg).unwrap(), "Icon", &Options::read(&settled(&change)))
    }

    #[test]
    fn the_default_component() {
        assert_eq!(
            code(ICON, json!({})),
            "import * as React from \"react\";\nconst Icon = (props) => (\n  <svg xmlns=\"http://www.w3.org/2000/svg\" width={24} height={24} {...props}>\n    <title>Old</title>\n    <path strokeWidth={1.5} className=\"a\" style={{ fill: 'red' }} d=\"M0 0\" />\n  </svg>\n);\nexport default Icon;\n"
        );
    }

    #[test]
    fn every_setting_changes_the_code() {
        let all = code(ICON, json!({"dimensions": false, "typescript": true, "ref": true, "memo": true, "titleProp": true, "exportType": "named", "expandProps": "start", "jsxRuntime": "automatic"}));
        assert_eq!(
            all,
            "import { SVGProps, Ref, forwardRef, memo } from \"react\";\n\ninterface SVGRProps {\n  title?: string;\n  titleId?: string;\n}\n\nconst Icon = ({ title, titleId, ...props }: SVGProps<SVGSVGElement> & SVGRProps, ref: Ref<SVGSVGElement>) => (\n  <svg\n    {...props}\n    xmlns=\"http://www.w3.org/2000/svg\"\n    aria-labelledby={titleId}\n    ref={ref}\n  >\n    {title === undefined ? (\n      <title id={titleId}>Old</title>\n    ) : title ? <title id={titleId}>{title}</title> : null}\n    <path strokeWidth={1.5} className=\"a\" style={{ fill: 'red' }} d=\"M0 0\" />\n  </svg>\n);\nconst ForwardRef = forwardRef(Icon);\nconst Memo = memo(ForwardRef);\nexport { Memo as ReactComponent };\n"
        );
        let native = code(ICON, json!({"native": true, "typescript": true, "icon": true}));
        assert!(native.contains("import Svg, { SvgProps, Path } from \"react-native-svg\";\nconst Icon = (props: SvgProps) => (\n  <Svg xmlns=\"http://www.w3.org/2000/svg\" width={24} height={24} {...props}>\n    <Path "), "{native}");
        assert!(!native.contains("itle") && !native.contains("className"));
        let bare = code("<svg><g/></svg>", json!({"expandProps": "none", "jsxRuntime": "classic-preact", "icon": true}));
        assert_eq!(bare, "import { h } from \"preact\";\nconst Icon = () => (\n  <svg width=\"1em\" height=\"1em\">\n    <g />\n  </svg>\n);\nexport default Icon;\n");
    }

    #[test]
    fn text_keeps_its_spaces() {
        let svg = "<svg><style>.a{b:c}</style><text x=\"1\">Привет {x} <tspan>b</tspan> &lt;c</text><a onclick=\"x()\"/></svg>";
        let out = code(svg, json!({}));
        assert!(out.contains("<style>{\".a{b:c}\"}</style>"), "{out}");
        assert!(out.contains("<text x={1}>{\"Привет {x} \"}<tspan>b</tspan>{\" <c\"}</text>"), "{out}");
        assert!(out.contains("<a />"), "{out}");
    }
}
