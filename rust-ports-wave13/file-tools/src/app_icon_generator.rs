//! App Icon Generator: one picture in, a folder of icon sizes for each platform out.
use crate::shared;
use image::{codecs::ico, imageops, DynamicImage, ExtendedColorType, ImageDecoder, RgbaImage};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Platform {
    /// Also the preference name and the output folder.
    key: &'static str,
    title: &'static str,
    sizes: &'static [u32],
}

const PLATFORMS: &[Platform] = &[
    Platform { key: "ico", title: "ICO", sizes: &[16, 24, 32, 48, 64, 128, 256] },
    Platform { key: "ios", title: "iOS", sizes: &[20, 29, 40, 58, 60, 76, 80, 87, 120, 152, 167, 180, 1024] },
    Platform { key: "ipad", title: "iPad", sizes: &[20, 29, 40, 58, 76, 80, 87, 120, 152, 167, 180, 1024] },
    Platform { key: "macos", title: "macOS", sizes: &[16, 32, 64, 128, 256, 512, 1024] },
    Platform { key: "android", title: "Android", sizes: &[48, 72, 96, 144, 192, 512] },
    Platform { key: "watchOS", title: "watchOS", sizes: &[48, 55, 58, 80, 87, 88, 100, 172, 196, 216, 1024] },
    Platform { key: "tvOS", title: "tvOS", sizes: &[400, 1280] },
    Platform { key: "chrome", title: "Chrome", sizes: &[16, 32, 48, 128] },
    Platform { key: "microsoftStore", title: "Microsoft Store", sizes: &[44, 50, 71, 150, 300] },
    Platform { key: "steam", title: "Steam", sizes: &[32, 64, 184, 256] },
    Platform { key: "epic", title: "Epic Games Store", sizes: &[128, 256, 1024] },
];

const MAX_FILE: u64 = 100 * 1024 * 1024;

fn load(path: &Path) -> Result<DynamicImage, String> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !["png", "jpg", "jpeg"].contains(&extension.as_str()) {
        return Err("Choose a PNG or JPEG image".into());
    }
    let info = std::fs::metadata(path).map_err(|_| "That image can no longer be found")?;
    if !info.is_file() || info.len() > MAX_FILE {
        return Err("Choose an image file of at most 100 MB".into());
    }
    let mut reader = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| format!("The image could not be opened: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(1024 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| "That file is not a readable PNG or JPEG image")?;
    let orientation = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|_| "The image is damaged or too large")?;
    if let Some(orientation) = orientation {
        picture.apply_orientation(orientation);
    }
    Ok(picture)
}

/// Centres a picture that is not square on a transparent square instead of stretching it.
fn square(picture: DynamicImage) -> RgbaImage {
    let picture = picture.into_rgba8();
    let (width, height) = picture.dimensions();
    if width == height {
        return picture;
    }
    let side = width.max(height);
    let mut canvas = RgbaImage::new(side, side);
    imageops::replace(&mut canvas, &picture, i64::from((side - width) / 2), i64::from((side - height) / 2));
    canvas
}

fn png(picture: &RgbaImage, size: u32) -> Result<Vec<u8>, String> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    let resized;
    let picture = if picture.width() == size {
        picture
    } else {
        resized = imageops::resize(picture, size, size, imageops::FilterType::Lanczos3);
        &resized
    };
    picture.write_to(&mut bytes, image::ImageFormat::Png).map_err(|e| format!("An icon could not be encoded: {e}"))?;
    Ok(bytes.into_inner())
}

fn write(path: PathBuf, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("The icons could not be saved: {e}"))
}

struct Made {
    folder: PathBuf,
    files: usize,
    note: Option<String>,
}

/// Builds everything in a hidden folder first, so an interrupted run leaves no half-filled
/// result, and an earlier result is never overwritten.
fn generate(source: &Path, platforms: &[&Platform]) -> Result<Made, String> {
    let parent = source.parent().ok_or("That image has no folder")?;
    let original = load(source)?;
    let (width, height) = (original.width(), original.height());
    let picture = square(original);
    let staging = tempfile::Builder::new()
        .prefix(".tezbar-icons-")
        .tempdir_in(parent)
        .map_err(|e| format!("The image's folder cannot be written to: {e}"))?;
    let mut made: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut files = 0;
    for platform in platforms {
        let folder = staging.path().join(platform.key);
        std::fs::create_dir(&folder).map_err(|e| format!("The icons could not be saved: {e}"))?;
        for size in platform.sizes {
            if !made.contains_key(size) {
                made.insert(*size, png(&picture, *size)?);
            }
        }
        if platform.key == "ico" {
            let frames = platform
                .sizes
                .iter()
                .map(|s| ico::IcoFrame::with_encoded(made[s].as_slice(), *s, *s, ExtendedColorType::Rgba8))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("The ICO file could not be built: {e}"))?;
            let mut bytes = Vec::new();
            ico::IcoEncoder::new(&mut bytes)
                .encode_images(&frames)
                .map_err(|e| format!("The ICO file could not be built: {e}"))?;
            write(folder.join("icon.ico"), &bytes)?;
            files += 1;
        } else {
            for size in platform.sizes {
                write(folder.join(format!("icon_{size}x{size}.png")), &made[size])?;
                files += 1;
            }
        }
    }
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let target = (0..1000)
        .map(|n| parent.join(shared::numbered(&format!("{stem}_icons"), "", n)))
        .find(|p| p.symlink_metadata().is_err())
        .ok_or("There are too many icon folders for this image")?;
    std::fs::rename(staging.path(), &target).map_err(|e| format!("The icons could not be saved: {e}"))?;
    // The folder now lives under its final name, so there is nothing left to clean up.
    let _ = staging.keep();
    let mut notes = vec![];
    if width != height {
        notes.push("The image is not square, so it was centred on a transparent background.");
    }
    if width.max(height) < platforms.iter().flat_map(|p| p.sizes).copied().max().unwrap_or(0) {
        notes.push("The image is smaller than the largest icon, so big sizes may look soft.");
    }
    Ok(Made { folder: target, files, note: (!notes.is_empty()).then(|| notes.join(" ")) })
}

fn form(state: &mut Value, preferences: &Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.submit("Generate Icons", "generate", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let chosen: Vec<_> = PLATFORMS.iter().filter(|p| preferences[p.key] == true).map(|p| p.key).collect();
    let tags = PLATFORMS
        .iter()
        .map(|p| ui::node("Form.TagPicker.Item", json!({"value": p.key, "title": p.title}), vec![]))
        .collect();
    let fields = vec![
        ui::node(
            "Form.FilePicker",
            json!({"id": "imagePath", "title": "Image", "allowMultipleSelection": false}),
            vec![],
        ),
        ui::node("Form.TagPicker", json!({"id": "platforms", "title": "Platforms", "defaultValue": chosen}), tags),
        ui::node(
            "Form.Description",
            json!({"text": "Use a square PNG or JPEG, best at 1024 by 1024 pixels or more. The icons go into a new folder beside the image. Settings hold your usual platforms."}),
            vec![],
        ),
    ];
    let root = ui::node("Form", json!({"actionIds": actions}), fields);
    shared::finish(view, state, "Generate App Icons", root)
}

fn result(state: &mut Value, made: &Made, platforms: &[&Platform]) -> Value {
    let mut view = ui::View::default();
    let folder = made.folder.to_string_lossy();
    let actions = [
        view.action("Open Folder", "open", folder.as_ref()),
        view.action("Generate More Icons", "form", Value::Null),
    ];
    let mut markdown = format!(
        "# {} created\n\nSaved in {}\n",
        shared::plural(made.files, "icon file"),
        ui::escape_markdown(&folder)
    );
    if let Some(note) = &made.note {
        markdown.push_str(&format!("\n{note}\n"));
    }
    for platform in platforms {
        let sizes: Vec<_> = platform.sizes.iter().map(u32::to_string).collect();
        markdown.push_str(&format!("\n- **{}** {}", platform.title, sizes.join(", ")));
    }
    let root = ui::node(
        "Detail",
        json!({"markdown": markdown, "actionIds": actions, "backActionId": view.callback("form", Value::Null)}),
        vec![],
    );
    shared::finish(view, state, "App Icons", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    if op == "extension:run-command" {
        return Ok(form(state, preferences));
    }
    if op != "extension:invoke-action" {
        return Ok(sdk::unchanged());
    }
    match shared::route(state, payload) {
        Some((verb, data)) if verb == "open" => shared::open_path(ctx, data.as_str().unwrap_or_default()).await,
        Some((verb, _)) if verb == "settings" => shared::settings(ctx).await,
        Some((verb, _)) if verb == "generate" => {
            let values = &payload["formValues"];
            let Some(source) = shared::strings(&values["imagePath"]).into_iter().next().map(PathBuf::from) else {
                return Ok(ui::toast("No image", "Choose an image first", false));
            };
            let wanted = shared::strings(&values["platforms"]);
            let platforms: Vec<_> = PLATFORMS.iter().filter(|p| wanted.iter().any(|w| w == p.key)).collect();
            if platforms.is_empty() {
                return Ok(ui::toast("No platform", "Choose at least one platform", false));
            }
            let work = platforms.clone();
            match shared::blocking(move || generate(&source, &work)).await {
                Ok(made) => {
                    // As upstream does, show the result right away. Failing to is not a failure.
                    let _ = shared::open_path(ctx, &made.folder.to_string_lossy()).await;
                    Ok(result(state, &made, &platforms))
                }
                Err(error) => Ok(ui::toast("Could not generate the icons", &error, false)),
            }
        }
        _ => Ok(form(state, preferences)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.join(name);
        RgbaImage::from_pixel(width, height, image::Rgba([200, 30, 30, 255])).save(&path).unwrap();
        path
    }

    #[test]
    fn every_platform_gets_its_sizes_and_a_second_run_gets_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let source = sample(dir.path(), "лого 🙂.png", 300, 200);
        let all: Vec<_> = PLATFORMS.iter().collect();
        let made = generate(&source, &all).unwrap();
        assert_eq!(made.folder, dir.path().join("лого 🙂_icons"));
        assert!(made.note.unwrap().contains("not square"));
        for platform in &PLATFORMS[1..] {
            for size in platform.sizes {
                let icon = image::open(made.folder.join(platform.key).join(format!("icon_{size}x{size}.png"))).unwrap();
                assert_eq!((icon.width(), icon.height()), (*size, *size));
            }
        }
        // The band above a wide picture stays transparent, the middle keeps its colour.
        let icon = image::open(made.folder.join("epic/icon_256x256.png")).unwrap().into_rgba8();
        assert_eq!(icon.get_pixel(128, 2)[3], 0);
        assert_eq!(icon.get_pixel(128, 128).0, [200, 30, 30, 255]);
        let bytes = std::fs::read(made.folder.join("ico/icon.ico")).unwrap();
        assert_eq!(&bytes[..6], [0, 0, 1, 0, 7, 0]);
        assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 256);

        let again = generate(&source, &all[..1]).unwrap();
        assert_eq!(again.folder, dir.path().join("лого 🙂_icons_1"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn unusable_files_are_explained_and_leave_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        for (name, message) in [("a.gif", "PNG or JPEG"), ("b.png", "not a readable"), ("missing.png", "no longer")] {
            let path = dir.path().join(name);
            if name != "missing.png" {
                std::fs::write(&path, "not an image").unwrap();
            }
            let error = generate(&path, &[&PLATFORMS[0]]).err().unwrap();
            assert!(error.contains(message), "{error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
