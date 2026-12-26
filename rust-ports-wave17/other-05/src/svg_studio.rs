//! SVG Studio: look at SVG code as a picture and save it as a PNG.
//!
//! The code comes from anywhere, so it is drawn by a library that knows no scripts, and nothing
//! outside of it is opened: no file, no address. Its size and the time for drawing are limited.
use crate::kit::{self, After, App, Fact, Fault, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use resvg::{tiny_skia, usvg};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MAX_CODE: usize = 2 * 1024 * 1024;
const MAX_SIDE: f32 = 8192.0;
const MAX_PIXELS: f32 = 40_000_000.0;
const PREVIEW_SIDE: f32 = 900.0;
/// As base64 this has to fit into the text of a Detail.
const PREVIEW_BYTES: usize = 280_000;
const SCALES: [(&str, f32); 3] = [("1x", 1.0), ("2x", 2.0), ("4x", 4.0)];

/// The SVG in a text, such as the answer of an AI, ready for a strict parser. Browsers also draw
/// an SVG without its namespaces.
fn extract(text: &str) -> Option<String> {
    let start = text.find("<svg")?;
    let end = text.rfind("</svg>").map(|at| at + 6).filter(|end| *end > start);
    // `<svg ... />` alone is an empty picture.
    let code = &text[start..end.unwrap_or(text.len())];
    let tag = &code[..code.find('>')?];
    let mut added = String::new();
    if !tag.contains("xmlns=") {
        added.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
    if code.contains("xlink:") && !tag.contains("xmlns:xlink") {
        added.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    }
    Some(format!("<svg{added}{}", &code[4..]))
}

/// Width and height of a PNG, GIF or JPEG from its first bytes.
fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let big = |at: usize| Some(u32::from(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?])));
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let long = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
        return Some((long(16)?, long(20)?));
    }
    if data.starts_with(b"GIF8") {
        let little = |at: usize| Some(u32::from(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?])));
        return Some((little(6)?, little(8)?));
    }
    if !data.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    loop {
        let (mark, kind) = (*data.get(at)?, *data.get(at + 1)?);
        if mark != 0xff {
            return None;
        }
        if matches!(kind, 0xc0..=0xcf) && !matches!(kind, 0xc4 | 0xc8 | 0xcc) {
            return Some((big(at + 7)?, big(at + 5)?));
        }
        at += 2 + usize::try_from(big(at + 2)?).ok()?;
    }
}

/// A small file can hold an enormous picture.
fn harmless(data: &[u8]) -> bool {
    dimensions(data).is_some_and(|(width, height)| u64::from(width) * u64::from(height) <= 16_000_000)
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

/// Whether a tag has this attribute; `stroke-width` is not `width`.
fn names(tag: &str, attribute: &str) -> bool {
    let mut places = tag.match_indices(attribute);
    places.any(|(at, _)| tag[..at].ends_with(|c: char| c.is_ascii_whitespace() || matches!(c, '"' | '\'')) && tag[at + attribute.len()..].trim_start().starts_with('='))
}

/// A picture that names no width or no height gets 500 pixels, as in the original.
fn sized(code: &str) -> String {
    let Some(rest) = code.strip_prefix("<svg") else { return code.to_owned() };
    let tag = rest.split('>').next().unwrap_or_default();
    let added: String = ["width", "height"].into_iter().filter(|side| !names(tag, side)).map(|side| format!(" {side}=\"500\"")).collect();
    format!("<svg{added}{rest}")
}

fn tree(code: &str) -> Result<usvg::Tree, Fault> {
    let mut options = usvg::Options { fontdb: fonts(), font_family: "Arial".into(), ..Default::default() };
    if let Some(size) = usvg::Size::from_wh(500.0, 500.0) {
        // What a width of 100% refers to.
        options.default_size = size;
    }
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let embedded = usvg::ImageHrefResolver::default_data_resolver();
    options.image_href_resolver.resolve_data = Box::new(move |kind, data, options| if harmless(&data) { embedded(kind, data, options) } else { None });
    usvg::Tree::from_str(&sized(code), &options).map_err(|error| Fault::titled("The SVG Has a Mistake", format!("It could not be read: {}", ui::clean_line(&error.to_string(), 300))))
}

struct Picture {
    png: Vec<u8>,
    width: u32,
    height: u32,
}

/// Draws at a scale, or smaller when that would be too large.
fn raster(tree: &usvg::Tree, scale: f32) -> Result<Picture, Fault> {
    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    let scale = scale.min(MAX_SIDE / w).min(MAX_SIDE / h).min((MAX_PIXELS / (w * h)).sqrt());
    let whole = size.scale_by(scale).ok_or("The picture has no size")?.to_int_size();
    let too_large = "The picture is too large";
    let mut canvas = tiny_skia::Pixmap::new(whole.width(), whole.height()).ok_or(too_large)?;
    resvg::render(tree, tiny_skia::Transform::from_scale(scale, scale), &mut canvas.as_mut());
    let png = canvas.encode_png().map_err(|_| "The picture could not be written")?;
    Ok(Picture { png, width: whole.width(), height: whole.height() })
}

/// Runs in a thread of its own: deeply nested code needs a large stack, and code that takes
/// forever must not block anything else.
async fn apart<T: Send + 'static>(work: impl FnOnce() -> Result<T, Fault> + Send + 'static) -> Result<T, Fault> {
    let (tell, told) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(move || tell.send(work()));
    thread.map_err(|_| "The picture could not be drawn")?;
    match tokio::time::timeout(Duration::from_secs(20), told).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(Fault::titled("The SVG Could Not Be Drawn", "Something in it breaks the drawing. Simplify it and try again.")),
        Err(_) => Err(Fault::titled("The SVG Is Too Complex", "Drawing took longer than 20 seconds.")),
    }
}

/// The picture for the window and the size the SVG asks for.
fn preview(code: &str) -> Result<(Picture, f32, f32), Fault> {
    let tree = tree(code)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let mut scale = 2.0f32.min(PREVIEW_SIDE / w).min(PREVIEW_SIDE / h);
    let mut picture = raster(&tree, scale)?;
    while picture.png.len() > PREVIEW_BYTES && scale > 0.01 {
        scale *= 0.7;
        picture = raster(&tree, scale)?;
    }
    Ok((picture, w, h))
}

async fn export(screen: &Value) -> Result<Picture, Fault> {
    let code = kit::text(screen, "code").to_owned();
    let scale = SCALES.iter().find(|(name, _)| *name == kit::text(screen, "scale")).map_or(2.0, |(_, scale)| *scale);
    apart(move || raster(&tree(&code)?, scale)).await
}

fn downloads(ctx: &ExtensionContext) -> Option<PathBuf> {
    if cfg!(feature = "fixture-network") { Some(ctx.paths.data_dir.join("Downloads")) } else { dirs::download_dir() }
}

struct Studio;

impl Studio {
    /// Draws the entered code, or goes back to the form and says what is wrong.
    async fn show(screen: &mut Value, text: &str) {
        let result = if text.trim().is_empty() {
            Err(Fault::from("Paste the code of an SVG"))
        } else if text.len() > MAX_CODE {
            Err(Fault::from("This code is longer than 2 MB"))
        } else {
            match extract(text) {
                Some(code) => {
                    screen["code"] = json!(code);
                    apart(move || preview(&code)).await
                }
                None => Err(Fault::from("There is no <svg> in this text")),
            }
        };
        match result {
            Ok((picture, width, height)) => {
                screen["kind"] = json!("preview");
                screen["picture"] = json!(STANDARD.encode(&picture.png));
                screen["size"] = json!(format!("{} × {}", kit::grouped(width.into()), kit::grouped(height.into())));
                screen["problem"] = Value::Null;
            }
            Err(fault) => {
                screen["kind"] = json!("form");
                screen["code"] = json!(if text.len() > MAX_CODE { "" } else { text });
                screen["problem"] = json!(fault.message);
            }
        }
    }
}

impl App for Studio {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"kind": "form", "scale": "2x"})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
        let text = copied.as_str().or_else(|| copied["text"].as_str()).unwrap_or_default();
        if text.len() <= MAX_CODE && extract(text).is_some() {
            Self::show(screen, text).await;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let code = kit::text(screen, "code");
        if screen["kind"] != "preview" {
            let extra = json!({"placeholder": "Paste SVG code here", "error": screen["problem"]});
            let submit = view.submit("Preview SVG", "show", Value::Null);
            return ("SVG Studio".into(), kit::form(vec![kit::field("TextArea", "code", "SVG Code", json!(code), extra)], vec![submit]));
        }
        let scale = kit::text(screen, "scale");
        let mut actions = vec![
            view.action("Copy PNG", "copy-png", Value::Null),
            view.action("Save PNG to Downloads", "save", Value::Null),
            view.action("Edit Code", "edit", Value::Null),
            kit::copy(view, "Copy SVG Code", code, "Copied the code"),
        ];
        for (name, _) in SCALES.iter().filter(|(name, _)| *name != scale) {
            actions.push(view.action(&format!("Export at {name}"), "scale", *name));
        }
        let facts = vec![Fact::Label("Size", kit::text(screen, "size").into()), Fact::Label("Export Scale", scale.into())];
        ("SVG Preview".into(), kit::detail(&format!("![SVG](data:image/png;base64,{})", kit::text(screen, "picture")), facts, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "show" => Self::show(screen, kit::text(&payload["formValues"], "code")).await,
            "edit" => screen["kind"] = json!("form"),
            "scale" => screen["scale"] = data,
            "copy-png" => {
                let picture = export(screen).await?;
                let path = ctx.paths.temp_dir.join("svg-studio.png");
                tokio::fs::write(&path, &picture.png).await.map_err(|_| "The picture could not be written")?;
                let reply = ctx.host("host.clipboard.writeImage", json!({"path": path.to_string_lossy()})).await?;
                ui::checked(reply, "Tezbar could not copy the picture")?;
                return Ok(After::Said(format!("Copied {} × {} pixels", picture.width, picture.height)));
            }
            "save" => {
                let picture = export(screen).await?;
                let folder = downloads(ctx).ok_or("The Downloads folder was not found")?;
                let name = format!("svg-{}.png", kit::now());
                let path = folder.join(&name);
                let write = async {
                    tokio::fs::create_dir_all(&folder).await?;
                    let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&path).await?;
                    tokio::io::AsyncWriteExt::write_all(&mut file, &picture.png).await?;
                    tokio::io::AsyncWriteExt::flush(&mut file).await
                };
                write.await.map_err(|_| "The picture could not be saved in the Downloads folder")?;
                return Ok(After::Said(format!("Saved {name} in Downloads")));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        return Ok(sdk::unchanged());
    }
    kit::serve(&Studio, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(code: &str) -> (u8, u8, u8, u8) {
        let picture = raster(&tree(&extract(code).unwrap()).unwrap(), 1.0).unwrap();
        let image = tiny_skia::Pixmap::decode_png(&picture.png).unwrap();
        let color = image.pixel(image.width() / 2, image.height() / 2).unwrap();
        (color.red(), color.green(), color.blue(), color.alpha())
    }

    #[test]
    fn code_is_found_in_a_text() {
        assert_eq!(extract("Вот:\n```svg\n<svg><g/></svg>\n``` 👋").as_deref(), Some("<svg xmlns=\"http://www.w3.org/2000/svg\"><g/></svg>"));
        assert_eq!(extract("<svg xmlns=\"x\"/>").as_deref(), Some("<svg xmlns=\"x\"/>"));
        assert!(extract("<svg><use xlink:href=\"#a\"/></svg>").unwrap().contains("xmlns:xlink="));
        assert_eq!((extract("svg"), extract("<svg"), extract("")), (None, None, None));
    }

    #[test]
    fn pictures_are_drawn() {
        assert_eq!(pixel("<svg width=\"10\" height=\"10\"><rect width=\"10\" height=\"10\" fill=\"#f00\"/></svg>"), (255, 0, 0, 255));
        let (_, w, h) = preview(&extract("<svg><g/></svg>").unwrap()).unwrap();
        assert_eq!((w, h), (500.0, 500.0));
        let (_, w, h) = preview(&extract("<svg viewBox=\"0 0 24 24\" stroke-width=\"2\" height = '30'><path d=\"M0 0h9v9\"/></svg>").unwrap()).unwrap();
        assert_eq!((w, h), (500.0, 30.0));
        let (picture, w, _) = preview(&extract("<svg width=\"100000\" height=\"10\"><path d=\"M0 0h9v9\"/></svg>").unwrap()).unwrap();
        assert!(picture.width <= 900 && picture.height >= 1 && w > 9e4);
        assert!(tree("<svg xmlns=\"http://www.w3.org/2000/svg\"><g></svg>").is_err_and(|fault| fault.title.contains("Mistake")));
    }

    #[test]
    fn nothing_outside_is_opened() {
        let folder = tempfile::tempdir().unwrap();
        let red = raster(&tree(&extract("<svg width=\"10\" height=\"10\"><rect width=\"10\" height=\"10\" fill=\"#f00\"/></svg>").unwrap()).unwrap(), 1.0).unwrap().png;
        let file = folder.path().join("red.png");
        std::fs::write(&file, &red).unwrap();
        let image = |href: &str| pixel(&format!("<svg width=\"10\" height=\"10\"><image href=\"{href}\" width=\"10\" height=\"10\"/></svg>"));
        assert_eq!(image(&file.to_string_lossy()).3, 0);
        assert_eq!(image(&format!("data:image/png;base64,{}", STANDARD.encode(&red))), (255, 0, 0, 255));
        // Only its script would paint this one.
        assert_eq!(pixel("<svg width=\"10\" height=\"10\"><script>document.documentElement.innerHTML='x'</script></svg>").3, 0);
    }

    #[test]
    fn enormous_pictures_are_refused() {
        let mut bomb = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bomb.extend_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        assert_eq!((dimensions(&bomb), harmless(&bomb)), (Some((65536, 65536)), false));
        assert_eq!(dimensions(&[0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 17, 8, 0, 20, 0, 30]), Some((30, 20)));
        assert_eq!((dimensions(b"GIF89a\x05\0\x06\0"), dimensions(b""), dimensions(b"<svg/>"), dimensions(&[0xff, 0xd8, 0xff])), (Some((5, 6)), None, None, None));
        let doubled: String = (1..40).map(|n| format!("<g id=\"a{n}\"><use href=\"#a{0}\"/><use href=\"#a{0}\"/></g>", n - 1)).collect();
        let code = extract(&format!("<svg width=\"10\" height=\"10\"><defs><rect id=\"a0\" width=\"1\" height=\"1\"/>{doubled}</defs><use href=\"#a39\"/></svg>")).unwrap();
        let _ = std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(move || assert!(tree(&code).is_err())).unwrap().join().unwrap();
        let huge = raster(&tree(&extract("<svg width=\"900000\" height=\"900000\"/>").unwrap()).unwrap(), 0.001);
        assert!(huge.is_ok());
    }
}
