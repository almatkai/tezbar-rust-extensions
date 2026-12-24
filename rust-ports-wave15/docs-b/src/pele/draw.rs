//! Mermaid text in, SVG and PNG out. Nothing leaves the computer and no other file is read.
use mermaid_rs_renderer::{DiagramKind, LayoutConfig, Theme};
use resvg::{tiny_skia, usvg};
use serde_json::Value;
use std::sync::{Arc, OnceLock};

pub const MAX_CHARS: usize = 50_000;
const MAX_SIDE: f32 = 8192.0;
const MAX_PIXELS: f32 = 16_000_000.0;
/// The preview travels inside the view, which has a size limit of its own.
const PREVIEW_SIDE: f32 = 1600.0;
const PREVIEW_BYTES: usize = 900_000;

struct Palette {
    back: &'static str,
    text: &'static str,
    muted: &'static str,
    line: &'static str,
    surface: &'static str,
    alt: &'static str,
    border: &'static str,
    accent: &'static str,
    critical: &'static str,
}

const LIGHT: Palette = Palette {
    back: "#ffffff",
    text: "#1f1f1f",
    muted: "#6e6e6e",
    line: "#1f1f1f",
    surface: "#f3f3f3",
    alt: "#e6e6e6",
    border: "#8a8a8a",
    accent: "#5b7bd5",
    critical: "#e45756",
};
const DARK: Palette = Palette {
    back: "#18181b",
    text: "#f4f4f5",
    muted: "#a1a1aa",
    line: "#e4e4e7",
    surface: "#27272a",
    alt: "#3f3f46",
    border: "#71717a",
    accent: "#93b4ff",
    critical: "#f87171",
};
const FLEXOKI_LIGHT: Palette = Palette {
    back: "#fffcf0",
    text: "#100f0f",
    muted: "#6f6e69",
    line: "#100f0f",
    surface: "#f2f0e5",
    alt: "#e6e4d9",
    border: "#cecdc3",
    accent: "#205ea6",
    critical: "#af3029",
};
const FLEXOKI_DARK: Palette = Palette {
    back: "#100f0f",
    text: "#cecdc3",
    muted: "#878580",
    line: "#cecdc3",
    surface: "#1c1b1a",
    alt: "#282726",
    border: "#6f6e69",
    accent: "#4385be",
    critical: "#d14d41",
};

fn channels(hex: &str) -> [f32; 3] {
    let part = |at: usize| hex.get(at..at + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0) as f32;
    [part(1), part(3), part(5)]
}

/// `share` of the second colour in the first.
fn mix(first: &str, second: &str, share: f32) -> String {
    let (a, b) = (channels(first), channels(second));
    let part = |i: usize| (a[i] + (b[i] - a[i]) * share).round() as u8;
    format!("#{:02x}{:02x}{:02x}", part(0), part(1), part(2))
}

/// Black or white, whichever is easier to read on the colour.
fn ink(back: &str) -> String {
    let [r, g, b] = channels(back);
    if 0.299 * r + 0.587 * g + 0.114 * b > 125.0 { "#111111".into() } else { "#ffffff".into() }
}

fn theme(name: &str) -> Theme {
    let p = match name {
        "dark" => DARK,
        "flexoki-light" => FLEXOKI_LIGHT,
        "flexoki-dark" => FLEXOKI_DARK,
        _ => LIGHT,
    };
    let own = |color: &str| color.to_owned();
    let hues = [p.accent, "#2a9d8f", "#e9a23b", p.critical, "#8e6bbf", "#4fa3d1", "#7a9a3a", "#c2698f"];
    let mut theme = Theme::modern();
    theme.font_family = "Arial, Helvetica, sans-serif".into();
    theme.primary_color = own(p.surface);
    theme.primary_text_color = own(p.text);
    theme.primary_border_color = own(p.border);
    theme.line_color = own(p.line);
    theme.secondary_color = own(p.alt);
    theme.tertiary_color = own(p.back);
    theme.edge_label_background = own(p.back);
    theme.cluster_background = mix(p.surface, p.back, 0.5);
    theme.cluster_border = own(p.border);
    theme.background = own(p.back);
    theme.sequence_actor_fill = own(p.surface);
    theme.sequence_actor_border = own(p.border);
    theme.sequence_actor_line = own(p.muted);
    theme.sequence_note_fill = mix(p.accent, p.back, 0.8);
    theme.sequence_note_border = own(p.accent);
    theme.sequence_activation_fill = own(p.alt);
    theme.sequence_activation_border = own(p.border);
    theme.text_color = own(p.text);
    theme.git_colors = hues.map(own);
    theme.git_inv_colors = [(); 8].map(|()| own(p.text));
    theme.git_branch_label_colors = hues.map(ink);
    theme.git_commit_label_color = own(p.text);
    theme.git_commit_label_background = own(p.alt);
    theme.git_tag_label_color = own(p.text);
    theme.git_tag_label_background = own(p.surface);
    theme.git_tag_label_border = own(p.border);
    theme.pie_colors = std::array::from_fn(|i| mix(hues[i % 8], p.back, if i < 8 { 0.5 } else { 0.75 }));
    theme.pie_title_text_color = own(p.text);
    theme.pie_section_text_color = own(p.text);
    theme.pie_legend_text_color = own(p.text);
    theme.pie_stroke_color = own(p.back);
    theme.pie_outer_stroke_color = own(p.border);
    theme.pie_opacity = 1.0;
    theme
}

/// Colours and spacing that the diagram sets for itself.
fn overrides(theme: &mut Theme, layout: &mut LayoutConfig, init: &Value) {
    let color = |name: &str| {
        let value = init["themeVariables"][name].as_str()?.trim();
        let fine = !value.is_empty() && value.len() < 60 && value.chars().all(|c| c.is_ascii_alphanumeric() || "#(),.% ".contains(c));
        fine.then(|| value.to_owned())
    };
    for (name, field) in [
        ("primaryColor", &mut theme.primary_color),
        ("primaryTextColor", &mut theme.primary_text_color),
        ("primaryBorderColor", &mut theme.primary_border_color),
        ("lineColor", &mut theme.line_color),
        ("secondaryColor", &mut theme.secondary_color),
        ("tertiaryColor", &mut theme.tertiary_color),
        ("textColor", &mut theme.text_color),
        ("background", &mut theme.background),
        ("clusterBkg", &mut theme.cluster_background),
        ("clusterBorder", &mut theme.cluster_border),
        ("edgeLabelBackground", &mut theme.edge_label_background),
    ] {
        if let Some(value) = color(name) {
            *field = value;
        }
    }
    for (name, field) in [("nodeSpacing", &mut layout.node_spacing), ("rankSpacing", &mut layout.rank_spacing)] {
        if let Some(value) = init["flowchart"][name].as_f64().filter(|v| (5.0..=500.0).contains(v)) {
            *field = value as f32;
        }
    }
}

/// The Mermaid code in a text: the only fenced block, or all of it.
pub fn extract(text: &str) -> Result<String, String> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: Vec<Vec<&str>> = vec![];
    let mut fence: Option<(&str, bool)> = None;
    for line in text.lines() {
        let bare = line.trim();
        match fence {
            None => {
                if let Some(mark) = ["```", "~~~"].into_iter().find(|mark| bare.starts_with(mark)) {
                    let language = bare.trim_start_matches(&mark[..1]).split_whitespace().next().unwrap_or_default();
                    let ours = language.eq_ignore_ascii_case("mermaid");
                    fence = Some((mark, ours));
                    if ours {
                        blocks.push(vec![]);
                    }
                }
            }
            Some((mark, _)) if bare.starts_with(mark) && bare.trim_matches(['`', '~']).is_empty() => fence = None,
            Some((_, true)) => {
                if let Some(block) = blocks.last_mut() {
                    block.push(line);
                }
            }
            Some(_) => {}
        }
    }
    if blocks.len() > 1 {
        return Err("The text has several Mermaid blocks. Select one of them.".into());
    }
    let code = blocks.pop().map_or_else(|| text.trim().to_owned(), |block| block.join("\n").trim().to_owned());
    if code.chars().count() > MAX_CHARS {
        return Err("The diagram is longer than 50,000 characters.".into());
    }
    Ok(code)
}

/// Whether the first line that counts names a diagram type.
pub fn recognised(code: &str) -> bool {
    const KINDS: [&str; 32] = [
        "graph", "flowchart", "flowchart-elk", "sequencediagram", "classdiagram", "classdiagram-v2", "statediagram", "statediagram-v2", "erdiagram", "pie", "mindmap",
        "journey", "timeline", "gantt", "requirementdiagram", "gitgraph", "sankey", "sankey-beta", "quadrantchart", "zenuml", "block", "block-beta", "packet", "packet-beta",
        "kanban", "architecture", "architecture-beta", "radar-beta", "treemap", "treemap-beta", "xychart", "xychart-beta",
    ];
    let mut header = false;
    for (n, line) in code.lines().map(str::trim).filter(|line| !line.is_empty()).enumerate() {
        if line == "---" && (n == 0 || header) {
            header = !header;
            continue;
        }
        if header || line.starts_with("%%") {
            continue;
        }
        let word = line.split(|c: char| c.is_whitespace() || ":;{".contains(c)).next().unwrap_or_default().to_ascii_lowercase();
        return KINDS.contains(&word.as_str()) || (word.starts_with("c4") && word.len() > 2);
    }
    false
}

fn kind_name(kind: DiagramKind) -> &'static str {
    match kind {
        DiagramKind::Flowchart => "Flowchart",
        DiagramKind::Class => "Class diagram",
        DiagramKind::State => "State diagram",
        DiagramKind::Sequence => "Sequence diagram",
        DiagramKind::Er => "Entity relationship diagram",
        DiagramKind::Pie => "Pie chart",
        DiagramKind::Mindmap => "Mind map",
        DiagramKind::Journey => "User journey",
        DiagramKind::Timeline => "Timeline",
        DiagramKind::Gantt => "Gantt chart",
        DiagramKind::Requirement => "Requirement diagram",
        DiagramKind::GitGraph => "Git graph",
        DiagramKind::C4 => "C4 diagram",
        DiagramKind::Sankey => "Sankey diagram",
        DiagramKind::Quadrant => "Quadrant chart",
        DiagramKind::ZenUML => "ZenUML",
        DiagramKind::Block => "Block diagram",
        DiagramKind::Packet => "Packet diagram",
        DiagramKind::Kanban => "Kanban board",
        DiagramKind::Architecture => "Architecture diagram",
        DiagramKind::Radar => "Radar chart",
        DiagramKind::Treemap => "Treemap",
        DiagramKind::XYChart => "XY chart",
    }
}

/// Removes the rectangles that only paint the whole canvas.
fn without_canvas(svg: &str, back: &str) -> String {
    let end = format!(" fill=\"{back}\"/>");
    let width = |tag: &str| tag.split_once(" width=\"")?.1.split('"').next()?.parse::<f32>().ok();
    let full = svg.split_once("viewBox=\"").and_then(|(_, rest)| rest.split('"').next()?.split_whitespace().nth(2)?.parse::<f32>().ok());
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(at) = rest.find("<rect ") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let length = rest.find('>').map_or(rest.len(), |i| i + 1);
        let tag = &rest[..length];
        let canvas = tag.ends_with(&end) && tag.matches('=').count() == 5 && full.zip(width(tag)).is_some_and(|(full, own)| own >= full * 0.9);
        if !canvas {
            out.push_str(tag);
        }
        rest = &rest[length..];
    }
    out.push_str(rest);
    out
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let load = || {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        Arc::new(fonts)
    };
    FONTS.get_or_init(load).clone()
}

pub struct Drawing {
    pub kind: &'static str,
    pub svg: String,
    pub png: Vec<u8>,
    pub preview: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The chosen scale was too large for the diagram.
    pub reduced: bool,
}

fn raster(tree: &usvg::Tree, scale: f32) -> Result<(Vec<u8>, u32, u32), String> {
    let size = tree.size();
    let side = |length: f32| (length * scale).round().clamp(1.0, MAX_SIDE) as u32;
    let (width, height) = (side(size.width()), side(size.height()));
    let mut canvas = tiny_skia::Pixmap::new(width, height).ok_or("The diagram is too large for an image")?;
    resvg::render(tree, tiny_skia::Transform::from_scale(scale, scale), &mut canvas.as_mut());
    let png = canvas.encode_png().map_err(|_| "The image could not be written")?;
    Ok((png, width, height))
}

/// Draws the diagram. Slow for large ones, so it does not run on an async thread.
pub fn draw(code: &str, theme_name: &str, scale: f32, transparent: bool) -> Result<Drawing, String> {
    if !recognised(code) {
        return Err("The first line has to name a diagram type, such as \"flowchart TD\" or \"sequenceDiagram\".".into());
    }
    let parsed = mermaid_rs_renderer::parse_mermaid_strict(code).map_err(|e| format!("The diagram has a mistake: {e}"))?;
    let (mut theme, mut layout) = (theme(theme_name), LayoutConfig::default());
    if let Some(init) = &parsed.init_config {
        overrides(&mut theme, &mut layout, init);
    }
    let placed = mermaid_rs_renderer::compute_layout(&parsed.graph, &theme, &layout);
    let mut raw = mermaid_rs_renderer::render_svg(&placed, &theme, &layout);
    if transparent {
        raw = without_canvas(&raw, &theme.background);
    }
    let mut options = usvg::Options { fontdb: fonts(), font_family: "Arial".into(), ..Default::default() };
    // A diagram may name an image. Neither files nor addresses are opened for it.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = usvg::Tree::from_str(&raw, &options).map_err(|_| "The diagram could not be drawn. Check its colors and labels.")?;
    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    let most = (MAX_SIDE / w).min(MAX_SIDE / h).min((MAX_PIXELS / (w * h)).sqrt());
    let used = scale.min(most);
    let (png, width, height) = raster(&tree, used)?;
    let mut small = used.min(PREVIEW_SIDE / w).min(PREVIEW_SIDE / h);
    let mut preview = if small < used { raster(&tree, small)?.0 } else { png.clone() };
    while preview.len() > PREVIEW_BYTES && small > 0.01 {
        small *= 0.7;
        preview = raster(&tree, small)?.0;
    }
    // Text becomes shapes here, so the file looks the same on every computer.
    let svg = tree.to_string(&usvg::WriteOptions::default());
    Ok(Drawing { kind: kind_name(parsed.graph.kind), svg, png, preview, width, height, reduced: used < scale })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_found_in_text() {
        assert_eq!(extract("\u{feff}Notes\r\n```mermaid\r\npie\r\n  \"a\": 1\r\n```\r\nmore").unwrap(), "pie\n  \"a\": 1");
        assert_eq!(extract("~~~ Mermaid\ngraph TD\n~~~").unwrap(), "graph TD");
        assert_eq!(extract("```js\nx\n```\n```mermaid\npie").unwrap(), "pie");
        assert_eq!(extract("  graph TD \n").unwrap(), "graph TD");
        assert!(extract("```mermaid\na\n```\n```mermaid\nb\n```").is_err());
        assert!(extract(&"😀".repeat(MAX_CHARS)).is_ok() && extract(&"я".repeat(MAX_CHARS + 1)).is_err());
        assert_eq!(extract("").unwrap(), "");
    }

    #[test]
    fn diagram_types_are_recognised() {
        for good in ["graph TD", "flowchart LR;A-->B", "---\ntitle: x\n---\n%% note\n\nsequenceDiagram", "pie title x", "C4Context", "gitGraph:", "stateDiagram-v2"] {
            assert!(recognised(good), "{good}");
        }
        for bad in ["", "graphic design", "Привет 😀", "%% only", "---\ngraph TD", "c4"] {
            assert!(!recognised(bad), "{bad}");
        }
    }

    #[test]
    fn colours_mix() {
        assert_eq!((mix("#000000", "#ffffff", 0.5), mix("#102030", "#102030", 0.3)), ("#808080".into(), "#102030".into()));
        assert_eq!((ink("#ffffff"), ink("#205ea6")), ("#111111".into(), "#ffffff".into()));
    }

    #[test]
    fn every_kind_of_theme_draws() {
        let code = "flowchart LR\n  A[Привет 😀] -->|да| B{Choice}\n  subgraph S\n    B --> C[(Store)]\n  end";
        for name in ["light", "dark", "flexoki-light", "flexoki-dark"] {
            let drawing = draw(code, name, 2.0, false).unwrap();
            assert_eq!(drawing.kind, "Flowchart");
            assert!(drawing.png.starts_with(b"\x89PNG") && drawing.width > 100 && !drawing.reduced);
            assert!(drawing.svg.starts_with("<svg") && !drawing.svg.contains("<text"));
        }
    }

    #[test]
    fn a_transparent_canvas_has_no_background() {
        let corner = |transparent| {
            let png = draw("sequenceDiagram\n  Ann->>Bob: Hi\n  Note over Bob: ok", "light", 1.0, transparent).unwrap().png;
            tiny_skia::Pixmap::decode_png(&png).unwrap().pixel(0, 0).unwrap().alpha()
        };
        assert_eq!((corner(false), corner(true)), (255, 0));
    }

    #[test]
    fn large_diagrams_are_reduced() {
        let mut code = "flowchart LR\n".to_owned();
        for n in 0..60 {
            code.push_str(&format!("  N{n}[Step number {n}] --> N{}\n", n + 1));
        }
        let drawing = draw(&code, "light", 4.0, false).unwrap();
        assert!(drawing.reduced && drawing.width <= 8192 && drawing.height <= 8192, "{} {}", drawing.width, drawing.height);
        assert!(drawing.preview.len() <= PREVIEW_BYTES);
    }

    #[test]
    fn mistakes_are_explained() {
        assert!(draw("hello", "light", 1.0, false).is_err_and(|e| e.contains("flowchart TD")));
        assert!(draw("flowchart TD\n  subgraph One\n  A-->B", "light", 1.0, false).is_err_and(|e| e.contains("line 2")));
    }

    #[test]
    fn nothing_outside_is_read_and_diagram_colours_count() {
        let code = "%%{init: {\"themeVariables\": {\"primaryColor\": \"#ff0000\", \"lineColor\": \"\\\"/><script>\"}}}%%\nflowchart TD\n  A@{ img: \"https://example.com/a.png\", label: \"x\" } --> B[b]\n  click B \"https://example.com\"";
        let svg = draw(code, "light", 1.0, false).unwrap().svg;
        assert!(!svg.contains("example.com") && !svg.contains("script"), "{svg}");
        assert!(svg.contains("#ff0000"));
    }
}
