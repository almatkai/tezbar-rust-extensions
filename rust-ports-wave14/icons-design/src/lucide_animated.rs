//! Lucide Animated: find an animated icon, copy its component source or its install command.
//! Names come from the site's shadcn registry; the drawings from the `lucide-static` npm package.
use crate::shared::{self, Budget, Catalog, Draw, Step, Want, Window};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Lucide Animated";
const REGISTRY: &str = "https://raw.githubusercontent.com/pqoqubbw/icons/main/registry.json";
const SPRITE: &str = "https://cdn.jsdelivr.net/npm/lucide-static@0/sprite.svg";
const SITE: &str = "https://lucide-animated.com";
/// Package managers and the start of their install command.
const MANAGERS: [(&str, &str); 4] = [
    ("pnpm", "pnpm dlx shadcn@latest add"),
    ("npm", "npx shadcn@latest add"),
    ("yarn", "yarn dlx shadcn@latest add"),
    ("bun", "bunx --bun shadcn@latest add"),
];
const SHAPES: [&str; 7] = ["path", "circle", "line", "rect", "polyline", "polygon", "ellipse"];
const SHAPE_ATTRIBUTES: [&str; 18] = [
    "d", "cx", "cy", "r", "rx", "ry", "x", "y", "x1", "x2", "y1", "y2", "width", "height", "points", "fill",
    "stroke", "transform",
];

static NAMES: Catalog = Catalog::new("names");
static DRAWINGS: Catalog = Catalog::new("drawings");

fn icon_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 80 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

async fn fetch_names() -> Result<Value, String> {
    let registry = web::Request::get(REGISTRY).json().await?;
    let items = shared::list(&registry["items"]).iter();
    let mut names: Vec<&str> = items.map(|item| ui::text(item, "name")).filter(|name| icon_name(name)).collect();
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(json!(names))
}

fn parse_sprite(sprite: &str) -> Map<String, Value> {
    let symbol = |part: &str| {
        let (head, rest) = part.split_once('>')?;
        let (shapes, _) = rest.split_once("</symbol>")?;
        let id = shared::attributes(head).into_iter().find(|(name, _)| *name == "id")?.1;
        Some((id.to_owned(), json!(shapes.trim())))
    };
    sprite.split("<symbol ").skip(1).filter_map(symbol).collect()
}

async fn fetch_drawings() -> Result<Value, String> {
    let sprite = parse_sprite(&web::Request::get(SPRITE).send().await?.success()?.text());
    if sprite.is_empty() {
        return Err("The drawings could not be read".into());
    }
    Ok(Value::Object(sprite))
}

/// Attributes of a JSX tag with plain values, and where the tag ends.
fn jsx_attributes(text: &str) -> (Vec<(&str, &str)>, usize) {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() && bytes[at] != b'>' {
        let start = at;
        // Bytes of other scripts count as part of a name, so that every cut is between characters.
        while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || !bytes[at].is_ascii() || b"-_:".contains(&bytes[at])) {
            at += 1;
        }
        let name = &text[start..at];
        if !name.is_empty() && bytes.get(at) == Some(&b'=') {
            at += 1;
        }
        match bytes.get(at) {
            Some(b'"') => {
                let end = text[at + 1..].find('"').map_or(bytes.len(), |length| at + 1 + length);
                found.push((name, &text[at + 1..end]));
                at = (end + 1).min(bytes.len());
            }
            Some(b'{') => {
                let mut depth = 0;
                let open = at;
                while at < bytes.len() {
                    match bytes[at] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    at += 1;
                    if depth == 0 {
                        break;
                    }
                }
                let inner = text[open..at].trim_matches(['{', '}']).trim();
                let plain = !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit() || b".-".contains(&b));
                if plain {
                    found.push((name, inner));
                }
            }
            _ if at == start => at += 1,
            _ => {}
        }
    }
    (found, at)
}

/// The still drawing inside a component. Used for icons that Lucide itself does not have.
fn still(source: &str) -> Option<String> {
    let mut rest = &source[source.find("svg\n").or_else(|| source.find("svg "))?..];
    let mut out = String::new();
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        let tag = rest.strip_prefix("motion.").unwrap_or(rest);
        let length = tag.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(tag.len());
        let (name, after) = tag.split_at(length);
        if !SHAPES.contains(&name) {
            continue;
        }
        let (attributes, end) = jsx_attributes(after);
        out += &format!("<{name}");
        for (key, value) in attributes {
            if SHAPE_ATTRIBUTES.contains(&key) && !value.contains(['<', '&']) {
                out += &format!(" {key}=\"{value}\"");
            }
        }
        out += "/>";
        rest = &after[end..];
    }
    (!out.is_empty()).then_some(out)
}

fn drawing(shapes: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" \
         stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\">{shapes}</svg>"
    )
}

fn component(name: &str) -> Want {
    Want::new(&format!("component-{name}"), format!("{SITE}/r/{name}.json"))
}

fn is_component(bytes: &[u8]) -> bool {
    !source(bytes).is_empty()
}

fn source(bytes: &[u8]) -> String {
    let item: Value = serde_json::from_slice(bytes).unwrap_or_default();
    ui::text(&item["files"][0], "content").to_owned()
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let (names, drawings) = tokio::join!(
        NAMES.load(ctx, 24, draw.force, fetch_names()),
        DRAWINGS.load(ctx, 7 * 24, draw.force, fetch_drawings())
    );
    let names = match names {
        Ok(names) => names,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    // Without the drawings the icons can still be found by name.
    let shapes = drawings.map(|loaded| loaded.data).unwrap_or_default();
    let query = ui::text(shared::top(state), "q").replace(['-', '_'], " ");
    let mut found = shared::strings(&names.data);
    found.retain(|name| shared::has_words(&name.replace('-', " "), &query));
    if !query.is_empty() {
        found.sort_by_key(|name| shared::closeness(&name.replace('-', " "), &query));
    }
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let own: Vec<&str> = page.iter().copied().filter(|name| shapes.is_object() && shapes[*name].is_null()).collect();
    let wants: Vec<Want> = own.iter().map(|name| component(name)).collect();
    let sources = shared::files(ctx, &wants, is_component).await;

    let manager = ui::text(shared::top(state), "manager").to_owned();
    let install = MANAGERS.iter().find(|(id, _)| *id == manager).unwrap_or(&MANAGERS[0]);
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for name in page {
        let shapes = shapes[*name].as_str().map(str::to_owned).or_else(|| {
            let at = own.iter().position(|own| own == name)?;
            still(&source(sources.get(at)?.as_ref()?))
        });
        let picture = budget.take(shapes.and_then(|shapes| shared::picture(&drawing(&shapes))));
        let actions = vec![
            view.action("Copy TSX Code", "source", *name),
            view.action(&format!("Copy {} Command", install.0), "copy", format!("{} {SITE}/r/{name}.json", install.1)),
            view.action("Copy Name", "copy", *name),
            view.action("Open on Lucide Animated", "open", format!("{SITE}/icons/{name}")),
            view.action(
                "Open in v0",
                "open",
                format!("https://v0.dev/chat?q=use+the+{name}+icon+from+lucide-animated"),
            ),
        ];
        tiles.push(shared::tile(name, name, "", picture.unwrap_or_else(shared::placeholder), actions));
    }
    let mut props = shared::searchable(state, "Search animated icons");
    props["columns"] = json!(6);
    props["searchBarAccessory"] = view.dropdown("Package manager", install.0, "manager", MANAGERS.map(|m| (m.0, m.0)).into_iter());
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another word", &[])]
    } else {
        vec![shared::shelf(&window.title("icons"), tiles)]
    };
    draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, children)), names.stale.as_deref())
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let first = match op {
        "extension:run-command" => json!({"manager": shared::recall(ctx, "manager").await}),
        _ => Value::Null,
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => {
            match verb.as_str() {
                "source" => {
                    let name = data.as_str().unwrap_or_default();
                    let file = shared::file(ctx, &component(name), is_component).await?;
                    return shared::copy(ctx, &source(&file)).await;
                }
                "manager" => {
                    let chosen = ui::text(&payload["formValues"], "value");
                    if let Some((id, _)) = MANAGERS.iter().find(|(id, _)| *id == chosen) {
                        shared::set(state, "manager", *id);
                        shared::remember(ctx, "manager", id).await;
                    }
                }
                _ => {}
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    Ok(show(ctx, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_drawing_is_read_from_the_component() {
        let tsx = r#"import { motion } from "motion/react";
        const X = () => (<div onClick={() => a > b}>
          <motion.svg
            animate={controls} strokeWidth="2" viewBox="0 0 24 24">
            <motion.path d="M1 2" variants={{ normal: { x: 0 }, animate: { x: [0, 3] } }} />
            <circle cx={12} cy="12" r={size} {...rest}></circle>
            <g><line x1="1" x2="-2.5" onEnd={() => go("x")} /></g>
          </motion.svg></div>);"#;
        assert_eq!(
            still(tsx).unwrap(),
            r#"<path d="M1 2"/><circle cx="12" cy="12"/><line x1="1" x2="-2.5"/>"#
        );
        for odd in ["", "<svg ", "svg <path", "svg <path d=\"", "svg <path d={", "svg <circle ж=\"\u{1f600}\"", "svg <path =}}>"] {
            still(odd);
        }
    }

    #[test]
    fn the_sprite_gives_shapes_by_name() {
        let sprite = "<svg><defs>\n<symbol id=\"heart\">\n <path d=\"M1\" />\n</symbol><symbol id=\"cut\"><path";
        let shapes = parse_sprite(sprite);
        assert_eq!((shapes.len(), &shapes["heart"]), (1, &json!("<path d=\"M1\" />")));
    }

    #[test]
    fn names_are_plain() {
        assert!(icon_name("a-arrow-down") && !icon_name("../x") && !icon_name("") && !icon_name("имя"));
    }
}
