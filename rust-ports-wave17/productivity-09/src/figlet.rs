//! Draws a text as a banner of letters. The fonts are fetched when they are first used and kept.
mod banner;
mod font;

use crate::kit::{self, Fault};
use font::Font;
use serde_json::Value;
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;
use url::Url;

/// The fonts of the original extension, at the revision this port was made from.
const FONTS: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/figlet/assets/fonts/";
/// The largest of them has 90 KB.
const LARGEST: usize = 1024 * 1024;
const LONGEST: usize = 1000;

/// Font names are file names too, so they hold nothing that could lead elsewhere.
fn is_font_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || " -_.'()&+,!".contains(c);
    !name.is_empty() && name.len() <= 80 && name.chars().all(plain) && !name.starts_with('.')
}

async fn fetch(name: &str) -> Result<String, Fault> {
    let mut url = Url::parse(FONTS).map_err(|_| "Invalid address")?;
    url.path_segments_mut().map_err(|()| "Invalid address")?.pop_if_empty().push(&format!("{name}.flf"));
    let reply = Request::get(url).limit(LARGEST).send().await;
    let reply = reply.map_err(|error| Fault::titled("Font Not Loaded", format!("The font {name} has to be downloaded once. {error}")))?;
    if reply.status == 404 {
        return Err(Fault::titled("Font Not Found", format!("There is no font named {name}. Choose another one.")));
    }
    if !reply.ok() {
        return Err(Fault::titled("Font Not Loaded", kit::refused(reply.status, "GitHub").message));
    }
    Ok(reply.text())
}

async fn load(ctx: &ExtensionContext, name: &str) -> Result<Font, Fault> {
    if !is_font_name(name) {
        return Err(Fault::titled("Font Not Found", "Choose a font from the list in the settings."));
    }
    let folder: PathBuf = ctx.paths.data_dir.join("fonts");
    let path = folder.join(format!("{name}.flf"));
    if let Some(font) = tokio::fs::read(&path).await.ok().and_then(|bytes| Font::parse(&String::from_utf8_lossy(&bytes)).ok()) {
        return Ok(font);
    }
    let source = fetch(name).await?;
    let font = Font::parse(&source).map_err(|error| Fault::titled("Font Not Usable", error))?;
    // A font that cannot be kept is simply downloaded again next time.
    let _ = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&folder)?;
        let file = tempfile::NamedTempFile::new_in(&folder)?;
        std::fs::write(file.path(), source)?;
        file.persist(&path).map(|_| ()).map_err(|error| error.error)
    })
    .await;
    Ok(font)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != kit::RUN {
        return Ok(sdk::unchanged());
    }
    let arguments = &payload["argumentValues"];
    let mut words = kit::text(arguments, "text").to_owned();
    if words.trim().is_empty() {
        words = kit::selection(ctx).await;
    }
    if words.trim().is_empty() {
        return Err("Type a text behind the command, or select one in another app first".into());
    }
    if words.chars().count() > LONGEST {
        return Err(format!("The text is too long for a banner; {LONGEST} characters are the most"));
    }
    let name = Some(kit::text(arguments, "font").trim()).filter(|name| !name.is_empty()).or(kit::setting(payload, "defaultFont")).unwrap_or("Big");
    let font = load(ctx, name).await?;
    let banner = tokio::task::spawn_blocking(move || banner::draw(&font, &words)).await.map_err(|_| "Drawing was interrupted")?;
    if banner.trim().is_empty() {
        return Err(format!("The font {name} has no letters for this text. Choose another font."));
    }
    if command == "paste-figlet" {
        kit::paste(ctx, &banner).await?;
        return Ok(sdk::no_view("FIGlet pasted to active application"));
    }
    kit::copy_text(ctx, &banner).await?;
    Ok(sdk::no_view("FIGlet copied to clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every font the manifest offers can be asked for.
    #[test]
    fn offered_fonts_have_usable_names() {
        let manifest: Value = serde_json::from_str(include_str!("../figlet/extension.json")).unwrap();
        for command in kit::array(&manifest["commands"]) {
            let names: Vec<&str> = kit::array(&command["arguments"][1]["data"]).iter().map(|font| kit::text(font, "value")).collect();
            assert_eq!(names.len(), 289);
            for name in names {
                assert!(is_font_name(name), "{name}");
            }
        }
        for bad in ["", "../Big", "a/b", "a\\b", "..", "C:x", "Шрифт"] {
            assert!(!is_font_name(bad), "{bad}");
        }
    }
}
