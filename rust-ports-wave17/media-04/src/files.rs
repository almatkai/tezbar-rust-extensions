//! Folders, files, programs, pictures, and applications chosen in the settings.
use crate::kit::{self, text, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::{gif::GifDecoder, jpeg::JpegEncoder}, AnimationDecoder, DynamicImage, ImageReader, Rgb, RgbImage};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};
use tempfile::TempPath;
use tezbar_extension_sdk::ExtensionContext;
use tokio::process::Command;

/// Test builds use the home folder the test names.
pub fn home() -> PathBuf {
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).unwrap_or_else(|| "/nonexistent/no-test-home".into());
    #[cfg(not(feature = "fixture-network"))]
    dirs::home_dir().unwrap_or_default()
}

pub fn downloads() -> PathBuf {
    let usual = home().join("Downloads");
    if cfg!(feature = "fixture-network") { usual } else { dirs::download_dir().unwrap_or(usual) }
}

/// Files selected in File Explorer or Finder. Having no selection is not an error.
pub async fn selected(ctx: &ExtensionContext) -> Vec<PathBuf> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
    let paths = match reply {
        Value::String(one) => vec![one],
        Value::Array(many) => many.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => vec![],
    };
    paths.iter().map(PathBuf::from).filter(|path| path.is_absolute()).collect()
}

/// Reads a file of at most `most` bytes.
pub fn contents(path: &Path, most: usize) -> Result<Vec<u8>, String> {
    const UNREADABLE: &str = "The file could not be read";
    if !path.is_file() {
        return Err(UNREADABLE.into());
    }
    let file = std::fs::File::open(path).map_err(|_| UNREADABLE)?;
    let mut bytes = vec![];
    file.take(most as u64 + 1).read_to_end(&mut bytes).map_err(|_| UNREADABLE)?;
    if bytes.len() > most {
        return Err(format!("The file is larger than {}", kit::bytes(&json!(most))));
    }
    Ok(bytes)
}

/// Where programs live besides the PATH, which is short for an app started from the Dock.
fn usual() -> Vec<PathBuf> {
    if cfg!(feature = "fixture-network") {
        return vec![];
    }
    let below = |variable: &str, rest: &str| std::env::var_os(variable).map(|root| Path::new(&root).join(rest));
    let folders = if cfg!(windows) {
        vec![
            below("LOCALAPPDATA", "Microsoft/WinGet/Links"),
            below("LOCALAPPDATA", "Google/Cloud SDK/google-cloud-sdk/bin"),
            below("USERPROFILE", "scoop/shims"),
            below("PROGRAMDATA", "chocolatey/bin"),
            below("PROGRAMFILES", "Amazon/AWSCLIV2"),
            below("PROGRAMFILES", "Microsoft SDKs/Azure/CLI2/wbin"),
        ]
    } else {
        let mut folders = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin", "/bin"].map(|p| Some(p.into())).to_vec();
        folders.extend([below("HOME", "bin"), below("HOME", ".local/bin"), below("HOME", "google-cloud-sdk/bin"), below("HOME", ".nix-profile/bin")]);
        folders
    };
    folders.into_iter().flatten().collect()
}

fn places() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(usual()).filter(|folder| folder.is_absolute()).collect()
}

/// Looks for a program on the PATH and in the folders where installers put it.
pub fn program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    places().iter().flat_map(|folder| endings.iter().map(move |end| folder.join(format!("{name}{end}")))).find(|candidate| candidate.is_file())
}

/// A child process that never flashes a console, never waits for input and ends with its handle.
/// It gets the usual folders too, because some of these programs start others.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.kill_on_drop(true).stdin(std::process::Stdio::null());
    if let Ok(path) = std::env::join_paths(places()) {
        command.env("PATH", path as OsString);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

pub fn name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Text from outside as one plain file name without an extension.
pub fn safe_stem(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(80).collect();
    if cleaned.is_empty() { "file".into() } else { cleaned }
}

/// Writes `bytes` into `folder` under the first free name; never replaces a file.
pub fn save(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let failed = |error: std::io::Error| format!("Could not save the file: {}", kit::line(&error.to_string()));
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tezbar-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Readable like any other file the user saves; the mask of the user still applies.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut file = builder.tempfile_in(folder).map_err(failed)?;
    std::io::Write::write_all(&mut file, bytes).map_err(failed)?;
    let mut temp: TempPath = file.into_temp_path();
    for attempt in 0..1000 {
        let suffix = if attempt == 0 { String::new() } else { format!(" ({attempt})") };
        let target = folder.join(format!("{stem}{suffix}.{extension}"));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(failed(error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

// ---- Applications ----

/// An application chosen in the settings, as a path to it.
pub async fn application(ctx: &ExtensionContext, value: &Value) -> Result<Option<String>, Fault> {
    let raw = value.as_str().unwrap_or_default().trim();
    let path = if raw.is_empty() { text(value, "path").trim() } else { raw };
    let name = if raw.is_empty() { text(value, "name").trim() } else { raw };
    if path.starts_with("shell:AppsFolder\\") || (Path::new(path).is_absolute() && Path::new(path).exists()) {
        return Ok(Some(path.to_owned()));
    }
    if name.is_empty() {
        return Ok(None);
    }
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let wanted = last.trim_end_matches(".app").trim_end_matches(".exe").trim_end_matches(".lnk").to_lowercase();
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let found = kit::array(&apps).iter().find(|app| called(app) == wanted && !text(app, "path").is_empty());
    match found {
        Some(app) => Ok(Some(text(app, "path").to_owned())),
        None => Err(Fault::setup("Application Not Found", format!("{} was not found. Choose an installed application in the extension settings.", kit::line(last)))),
    }
}

/// The name of an application, without the remark that Windows adds when it is installed for one
/// user only.
fn called(app: &Value) -> String {
    text(app, "name").trim().to_lowercase().trim_end_matches(" (user)").to_owned()
}

/// Media players that can play an address, as pairs of name and path.
pub fn players(apps: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = kit::array(apps)
        .iter()
        .filter(|app| {
            let bundle = text(app, "bundleId").to_lowercase();
            ["iina", "vlc", "movist", "quicktime"].iter().any(|sign| bundle.contains(sign)) || matches!(called(app).as_str(), "iina" | "vlc" | "vlc media player" | "movist" | "movist pro" | "quicktime player")
        })
        .map(|app| (kit::line(text(app, "name")), text(app, "path").to_owned()))
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .collect();
    found.sort();
    found.dedup_by(|a, b| a.0 == b.0);
    found
}

/// Hands an address to an application.
pub async fn open_with(ctx: &ExtensionContext, target: &str, app: &str) -> Result<(), Fault> {
    let reply = ctx.host("host.shell.openWithApp", json!({"path": target, "appPath": app})).await?;
    tezbar_port_kit::ui::checked(reply, "The application could not be started")?;
    Ok(())
}

// ---- Pictures ----

/// The usual file ending for a picture, from its first bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f', ..] => "avif",
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', b'i', b'c', ..] => "heic",
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..] => "bmp",
        [b'I', b'I', 0x2a, 0, ..] | [b'M', b'M', 0, 0x2a, ..] => "tif",
        _ => return None,
    })
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits
}

/// A picture as a reduced JPEG on white, in an address the app can show.
fn reduced(picture: &DynamicImage, side: u32) -> Option<String> {
    let small = if picture.width() > side || picture.height() > side { picture.thumbnail(side, side) } else { picture.clone() }.to_rgba8();
    let mut flat = RgbImage::new(small.width(), small.height());
    for (to, from) in flat.pixels_mut().zip(small.pixels()) {
        let [red, green, blue, alpha] = from.0.map(u32::from);
        let mix = |color: u32| u8::try_from((color * alpha + 255 * (255 - alpha)) / 255).unwrap_or(u8::MAX);
        *to = Rgb([mix(red), mix(green), mix(blue)]);
    }
    let mut out = vec![];
    JpegEncoder::new_with_quality(&mut out, 82).encode_image(&flat).ok()?;
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(out)))
}

/// A reduced copy of a picture that fits into a view.
pub fn preview(bytes: &[u8], side: u32) -> Option<String> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits());
    reduced(&reader.decode().ok()?, side)
}

/// The last picture of an animation. The app itself draws only the first one.
pub fn last_frame(bytes: &[u8], side: u32) -> Option<String> {
    let mut decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
    image::ImageDecoder::set_limits(&mut decoder, limits()).ok()?;
    let last = decoder.into_frames().take(100).map_while(Result::ok).last()?;
    reduced(&DynamicImage::ImageRgba8(last.into_buffer()), side)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{codecs::gif::GifEncoder, Frame, ImageFormat, Rgba, RgbaImage};

    pub fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(vec![]);
        RgbaImage::from_pixel(width, height, Rgba(color)).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn color(address: &str) -> [u8; 3] {
        let raw = STANDARD.decode(address.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
        image::load_from_memory(&raw).unwrap().to_rgb8().get_pixel(3, 3).0
    }

    #[test]
    fn names_from_outside_are_plain() {
        assert_eq!(safe_stem("../..\\C:evil"), "Cevil");
        assert_eq!(safe_stem("Привет"), "file");
        assert_eq!(name(Path::new("/a/Музыка 🎵")), "Музыка 🎵");
    }

    #[test]
    fn saving_never_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.png"), "old").unwrap();
        assert_eq!(name(&save(folder.path(), "a", "png", b"new").unwrap()), "a (1).png");
        assert_eq!(std::fs::read(folder.path().join("a.png")).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn players_are_known_by_identifier_or_name() {
        let apps = json!([
            {"name": "VLC", "path": "/Applications/VLC.app", "bundleId": "org.videolan.vlc"}, {"name": "VLC media player (User)", "path": "C:/vlc.exe"},
            {"name": "VLC media player - reset preferences", "path": "C:/reset.lnk"}, {"name": "Notes", "path": "/Applications/Notes.app", "bundleId": "com.apple.Notes"},
            {"name": "IINA", "path": ""}, null,
        ]);
        assert_eq!(players(&apps).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["VLC", "VLC media player (User)"]);
    }

    #[test]
    fn large_files_are_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        std::fs::write(&file, "12345").unwrap();
        assert_eq!(contents(&file, 5).unwrap(), b"12345");
        assert!(contents(&file, 4).unwrap_err().contains("larger"));
        assert!(contents(folder.path(), 4).is_err());
    }

    #[test]
    fn pictures_are_reduced() {
        assert_eq!((sniff(b"\x89PNG\r\n"), sniff(b"\0\0\0\x20ftypavif"), sniff(b"MZ"), sniff(b"")), (Some("png"), Some("avif"), None, None));
        let [red, green, _] = color(&preview(&png(900, 900, [250, 0, 0, 255]), 200).unwrap());
        assert!(red > 230 && green < 20);
        assert_eq!((preview(b"\x89PNG broken", 10), preview(b"", 10)), (None, None));
    }

    #[test]
    fn an_animation_gives_its_last_picture() {
        let mut raw = vec![];
        {
            let mut encoder = GifEncoder::new(&mut raw);
            for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                encoder.encode_frame(Frame::new(RgbaImage::from_pixel(16, 16, Rgba(color)))).unwrap();
            }
        }
        let [red, _, blue] = color(&last_frame(&raw, 100).unwrap());
        assert!(blue > 200 && red < 60, "{red} {blue}");
        assert_eq!(last_frame(b"GIF89a", 100), None);
    }
}
