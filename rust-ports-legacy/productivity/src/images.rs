use super::{effect, empty, row, text, toast, List, ACTION, RUN};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{
    codecs::jpeg::JpegEncoder, imageops, DynamicImage, ImageDecoder, ImageFormat, ImageReader,
    Rgba, RgbaImage,
};
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::{BufWriter, Cursor},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "flip-horizontally",
    "flip-vertically",
    "rotate",
    "convert",
    "resize",
    "scale",
    "pad",
    "apply-filter",
    "optimize",
    "create-image",
    "strip-exif",
    "remove-bg",
];
const PIXELS: u64 = 32_000_000;
const FORMATS: &[(&str, &str)] = &[
    ("BMP", "bmp"),
    ("EXR", "exr"),
    ("GIF", "gif"),
    ("ICO", "ico"),
    ("JPEG", "jpeg"),
    ("PBM", "pbm"),
    ("PNG", "png"),
    ("TGA", "tga"),
    ("TIFF", "tiff"),
    ("WEBP", "webp"),
];
const MAC_FORMATS: &[(&str, &str)] = &[
    ("ASTC", "astc"),
    ("AVIF", "avif"),
    ("DDS", "dds"),
    ("HEIC", "heic"),
    ("HEICS", "heics"),
    ("ICNS", "icns"),
    ("JP2", "jp2"),
    ("KTX", "ktx"),
    ("PDF", "pdf"),
    ("PSD", "psd"),
    ("PVR", "pvr"),
];
const FILTERS: &[(&str, &str)] = &[
    ("mono", "Mono"),
    ("invert", "Invert"),
    ("gaussian", "Gaussian Blur"),
    ("sepia", "Sepia"),
    ("unsharp", "Unsharp Mask"),
    ("posterize", "Posterize"),
    ("pixel", "Pixellate"),
];
const PATTERNS: &[(&str, &str)] = &[
    ("solid", "Constant Color"),
    ("checker", "Checkerboard"),
    ("linear", "Linear Gradient"),
    ("radial", "Radial Gradient"),
    ("stripes", "Stripes"),
    ("random", "Random"),
    ("halo", "Lenticular Halo"),
    ("star", "Star Shine"),
    ("sun", "Sunbeams"),
];

#[derive(Clone)]
enum Operation {
    FlipH,
    FlipV,
    Rotate(f64),
    Resize(Option<u32>, Option<u32>),
    Scale(f64),
    Pad(u32, Rgba<u8>),
    Convert(String),
    Filter(String),
    Optimize(u8),
    Strip,
    Remove(Rgba<u8>, bool, bool),
}

fn number(value: &str, label: &str, min: f64, max: f64) -> Result<f64, String> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("{label} must be between {min} and {max}"))
}

fn dimension(value: &str) -> Result<Option<u32>, String> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    value
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|value| (1..=16384).contains(value))
        .map(Some)
        .ok_or_else(|| "Width and height must be integers between 1 and 16384".into())
}

fn color(value: &str) -> Result<Rgba<u8>, String> {
    let value = value.trim().trim_start_matches('#');
    if value.len() != 6 && value.len() != 8 {
        return Err("Enter an RGB or RGBA hex color".into());
    }
    let n = u32::from_str_radix(value, 16).map_err(|_| "Enter an RGB or RGBA hex color")?;
    Ok(Rgba(if value.len() == 6 {
        ((n << 8) | 255).to_be_bytes()
    } else {
        n.to_be_bytes()
    }))
}

fn option<'a>(arg: &'a str, fallback: &'a str) -> &'a str {
    if arg.trim().is_empty() {
        fallback
    } else {
        arg
    }
}

fn quick(command: &str, args: &Value, prefs: &Value) -> Result<Operation, String> {
    Ok(match command {
        "flip-horizontally" => Operation::FlipH,
        "flip-vertically" => Operation::FlipV,
        "rotate" => {
            let angle = number(text(args, "angle"), "Angle", -1e9, 1e9)?;
            Operation::Rotate(if prefs["rotationUnit"] == "radians" {
                angle.to_degrees()
            } else {
                angle
            })
        }
        "resize" => {
            let width = dimension(text(args, "width"))?;
            let height = dimension(text(args, "height"))?;
            if width.is_none() && height.is_none() {
                return Err("Enter a width or height".into());
            }
            Operation::Resize(width, height)
        }
        "scale" => Operation::Scale(number(text(args, "scaleFactor"), "Scale", 0.001, 1000.0)?),
        "pad" => {
            let amount = text(args, "amount")
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= 16384)
                .ok_or("Padding must be an integer between 0 and 16384")?;
            let default = prefs["defaultPadColor"].as_str().unwrap_or("#FFFFFF");
            Operation::Pad(amount, color(option(text(args, "hexcolor"), default))?)
        }
        "optimize" => Operation::Optimize(
            number(
                option(text(args, "optimizationFactor"), "50"),
                "Optimization",
                0.0,
                100.0,
            )?
            .round() as u8,
        ),
        "strip-exif" => Operation::Strip,
        "remove-bg" => {
            let background = option(text(args, "bgcolor"), text(prefs, "defaultBgColor"));
            let crop = match text(args, "crop").trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => true,
                "false" | "no" | "0" => false,
                "" => prefs["cropByDefault"] != false,
                _ => return Err("Use true or false for Crop".into()),
            };
            Operation::Remove(
                if background.is_empty() {
                    Rgba([0; 4])
                } else {
                    color(background)?
                },
                crop,
                prefs["preserveFormat"] != false,
            )
        }
        _ => return Err("Unknown image operation".into()),
    })
}

fn size(width: u32, height: u32) -> Result<(u32, u32), String> {
    if width == 0
        || height == 0
        || width > 16384
        || height > 16384
        || u64::from(width) * u64::from(height) > PIXELS
    {
        return Err("Image dimensions exceed the supported range (32 megapixels)".into());
    }
    Ok((width, height))
}

fn decode(
    mut reader: ImageReader<impl std::io::BufRead + std::io::Seek>,
) -> Result<DynamicImage, String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|err| err.to_string())?;
    let (width, height) = decoder.dimensions();
    size(width, height)?;
    let orientation = decoder.orientation().map_err(|err| err.to_string())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn decode_path(path: &Path) -> Result<DynamicImage, String> {
    let reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|err| err.to_string())?;
    decode(reader)
}

fn rotate(image: DynamicImage, degrees: f64) -> Result<DynamicImage, String> {
    let degrees = degrees.rem_euclid(360.0);
    if (degrees - 90.0).abs() < 1e-9 {
        return Ok(image.rotate90());
    }
    if (degrees - 180.0).abs() < 1e-9 {
        return Ok(image.rotate180());
    }
    if (degrees - 270.0).abs() < 1e-9 {
        return Ok(image.rotate270());
    }
    if degrees < 1e-9 {
        return Ok(image);
    }
    let (s, c) = degrees.to_radians().sin_cos();
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let (width, height) = size(
        (w * c.abs() + h * s.abs()).ceil() as u32,
        (w * s.abs() + h * c.abs()).ceil() as u32,
    )?;
    let input = image.into_rgba8();
    Ok(RgbaImage::from_fn(width, height, |x, y| {
        let dx = f64::from(x) + 0.5 - f64::from(width) / 2.0;
        let dy = f64::from(y) + 0.5 - f64::from(height) / 2.0;
        let sx = c * dx + s * dy + w / 2.0;
        let sy = -s * dx + c * dy + h / 2.0;
        if sx >= 0.0 && sx < w && sy >= 0.0 && sy < h {
            *input.get_pixel(sx as u32, sy as u32)
        } else {
            Rgba([0; 4])
        }
    })
    .into())
}

fn remove_background(mut image: RgbaImage, replacement: Rgba<u8>, crop: bool) -> RgbaImage {
    let (w, h) = image.dimensions();
    let corners = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)];
    let references = corners.map(|(x, y)| *image.get_pixel(x, y));
    let mut queue = VecDeque::new();
    let mut removed = vec![false; (w * h) as usize];
    let mut enqueue = |x, y, queue: &mut VecDeque<_>, image: &mut RgbaImage| {
        let index = (y * w + x) as usize;
        if removed[index] {
            return;
        }
        let pixel = *image.get_pixel(x, y);
        if pixel[3] < 16
            || references
                .iter()
                .any(|bg| (0..3).all(|c| bg[c].abs_diff(pixel[c]) <= 24))
        {
            removed[index] = true;
            image.put_pixel(x, y, replacement);
            queue.push_back((x, y));
        }
    };
    for x in 0..w {
        enqueue(x, 0, &mut queue, &mut image);
        enqueue(x, h - 1, &mut queue, &mut image);
    }
    for y in 0..h {
        enqueue(0, y, &mut queue, &mut image);
        enqueue(w - 1, y, &mut queue, &mut image);
    }
    while let Some((x, y)) = queue.pop_front() {
        if x > 0 {
            enqueue(x - 1, y, &mut queue, &mut image);
        }
        if y > 0 {
            enqueue(x, y - 1, &mut queue, &mut image);
        }
        if x + 1 < w {
            enqueue(x + 1, y, &mut queue, &mut image);
        }
        if y + 1 < h {
            enqueue(x, y + 1, &mut queue, &mut image);
        }
    }
    if crop {
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        for (x, y, pixel) in image.enumerate_pixels() {
            if !removed[(y * w + x) as usize] && pixel[3] > 0 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
        if x0 <= x1 && y0 <= y1 {
            return imageops::crop(&mut image, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image();
        }
    }
    image
}

fn filter(image: DynamicImage, filter: &str) -> Result<DynamicImage, String> {
    Ok(match filter {
        "gaussian" => image.blur(3.0),
        "unsharp" => image.unsharpen(2.0, 5),
        "pixel" => image
            .resize_exact(
                (image.width() / 8).max(1),
                (image.height() / 8).max(1),
                imageops::FilterType::Triangle,
            )
            .resize_exact(image.width(), image.height(), imageops::FilterType::Nearest),
        "mono" | "invert" | "sepia" | "posterize" => {
            let mut rgba = image.into_rgba8();
            for p in rgba.pixels_mut() {
                let [r, g, b, a] = p.0;
                let (rf, gf, bf) = (f32::from(r), f32::from(g), f32::from(b));
                p.0 = match filter {
                    "invert" => [255 - r, 255 - g, 255 - b, a],
                    "posterize" => [r / 64 * 85, g / 64 * 85, b / 64 * 85, a],
                    "mono" => {
                        let gray = (0.2126 * rf + 0.7152 * gf + 0.0722 * bf) as u8;
                        [gray, gray, gray, a]
                    }
                    _ => [
                        (0.393 * rf + 0.769 * gf + 0.189 * bf) as u8,
                        (0.349 * rf + 0.686 * gf + 0.168 * bf) as u8,
                        (0.272 * rf + 0.534 * gf + 0.131 * bf) as u8,
                        a,
                    ],
                };
            }
            rgba.into()
        }
        _ => return Err("Unknown filter".into()),
    })
}

fn modify(image: DynamicImage, operation: &Operation) -> Result<DynamicImage, String> {
    let (w, h) = (image.width(), image.height());
    Ok(match operation {
        Operation::FlipH => image.fliph(),
        Operation::FlipV => image.flipv(),
        Operation::Rotate(deg) => rotate(image, *deg)?,
        Operation::Pad(amount, color) => {
            let (width, height) = size(w + amount, h + amount)?;
            let mut output = RgbaImage::from_pixel(width, height, *color);
            imageops::replace(
                &mut output,
                &image.into_rgba8(),
                i64::from(amount / 2),
                i64::from(amount / 2),
            );
            output.into()
        }
        Operation::Resize(width, height) => {
            let width = width.unwrap_or_else(|| {
                ((f64::from(height.unwrap_or(h)) * f64::from(w) / f64::from(h)).round() as u32)
                    .max(1)
            });
            let height = height.unwrap_or_else(|| {
                ((f64::from(width) * f64::from(h) / f64::from(w)).round() as u32).max(1)
            });
            let (width, height) = size(width, height)?;
            image.resize_exact(width, height, imageops::FilterType::Lanczos3)
        }
        Operation::Scale(factor) => {
            let (width, height) = size(
                (f64::from(w) * factor).round().max(1.0) as u32,
                (f64::from(h) * factor).round().max(1.0) as u32,
            )?;
            image.resize_exact(width, height, imageops::FilterType::Lanczos3)
        }
        Operation::Filter(name) => filter(image, name)?,
        Operation::Remove(background, crop, _) => {
            remove_background(image.into_rgba8(), *background, *crop).into()
        }
        Operation::Convert(_) | Operation::Optimize(_) | Operation::Strip => image,
    })
}

fn write(
    image: &DynamicImage,
    path: &Path,
    ext: &str,
    operation: &Operation,
    mac: bool,
) -> Result<(), String> {
    let format = ImageFormat::from_extension(ext);
    if format == Some(ImageFormat::Jpeg) {
        let quality = match operation {
            Operation::Optimize(level) => 100_u8.saturating_sub(*level).max(1),
            _ => 90,
        };
        let file = fs::File::create(path).map_err(|err| err.to_string())?;
        return JpegEncoder::new_with_quality(BufWriter::new(file), quality)
            .encode_image(&DynamicImage::ImageRgb8(image.to_rgb8()))
            .map_err(|err| err.to_string());
    }
    if format == Some(ImageFormat::Png) && matches!(operation, Operation::Optimize(_)) {
        let rgba = image.to_rgba8();
        let file = fs::File::create(path).map_err(|err| err.to_string())?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
        writer
            .write_image_data(rgba.as_raw())
            .map_err(|err| err.to_string())?;
        return writer.finish().map_err(|err| err.to_string());
    }
    if let Some(format) = format.filter(|format| format.can_write()) {
        if format == ImageFormat::OpenExr {
            return DynamicImage::ImageRgba32F(image.to_rgba32f())
                .save_with_format(path, format)
                .map_err(|err| err.to_string());
        }
        if format == ImageFormat::Pnm {
            let mut luma = image.to_luma8();
            luma.as_mut().iter_mut().for_each(|pixel| {
                *pixel = u8::from(*pixel >= 128);
            });
            let writer = BufWriter::new(fs::File::create(path).map_err(|err| err.to_string())?);
            return image::codecs::pnm::PnmEncoder::new(writer)
                .with_subtype(image::codecs::pnm::PnmSubtype::Bitmap(
                    image::codecs::pnm::SampleEncoding::Binary,
                ))
                .encode(
                    luma.as_raw().as_slice(),
                    luma.width(),
                    luma.height(),
                    image::ExtendedColorType::L8,
                )
                .map_err(|err| err.to_string());
        }
        return image
            .save_with_format(path, format)
            .map_err(|err| err.to_string());
    }
    if mac && MAC_FORMATS.iter().any(|(_, suffix)| *suffix == ext) {
        let scratch = tempfile::Builder::new()
            .suffix(".png")
            .tempfile()
            .map_err(|err| err.to_string())?;
        image
            .save_with_format(scratch.path(), ImageFormat::Png)
            .map_err(|err| err.to_string())?;
        return sips(scratch.path(), ext, path);
    }
    Err(format!("This installation cannot encode .{ext}"))
}

fn sips(input: &Path, format: &str, output: &Path) -> Result<(), String> {
    let run = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", format])
        .arg(input)
        .arg("--out")
        .arg(output)
        .output()
        .map_err(|err| err.to_string())?;
    if run.status.success() && fs::metadata(output).is_ok_and(|file| file.len() > 0) {
        Ok(())
    } else {
        Err(format!(
            "macOS sips could not encode {format}: {}",
            String::from_utf8_lossy(&run.stderr).trim()
        ))
    }
}

fn open_image(path: &Path, mac: bool) -> Result<DynamicImage, String> {
    match decode_path(path) {
        Err(_) if mac => {
            let temporary = tempfile::Builder::new()
                .suffix(".png")
                .tempfile()
                .map_err(|err| err.to_string())?;
            sips(path, "png", temporary.path())?;
            decode_path(temporary.path())
        }
        result => result,
    }
}

fn publish(
    file: tempfile::NamedTempFile,
    intended: &Path,
    replace: bool,
) -> Result<PathBuf, String> {
    if replace {
        file.persist(intended).map_err(|err| err.to_string())?;
        return Ok(intended.to_owned());
    }
    let stem = intended
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Invalid image filename")?;
    let ext = intended
        .extension()
        .and_then(|s| s.to_str())
        .ok_or("Missing output format")?;
    let mut file = file;
    for index in 1..10000 {
        let target = if index == 1 {
            intended.to_owned()
        } else {
            intended.with_file_name(format!("{stem} ({index}).{ext}"))
        };
        match file.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                file = error.file
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not find an unused filename".into())
}

struct Output {
    mode: String,
    data: PathBuf,
    mac: bool,
}

impl Output {
    fn new(ctx: &ExtensionContext, prefs: &Value) -> Self {
        Self {
            mode: option(text(prefs, "imageResultHandling"), "replaceOriginal").into(),
            data: ctx.paths.data_dir.clone(),
            mac: ctx.platform.contains("darwin"),
        }
    }

    fn save(
        &self,
        image: &DynamicImage,
        input: Option<&Path>,
        ext: &str,
        operation: &Operation,
    ) -> Result<PathBuf, String> {
        let same_type = input
            .and_then(Path::extension)
            .and_then(|s| s.to_str())
            .is_some_and(|original| original.eq_ignore_ascii_case(ext));
        let replace = self.mode == "replaceOriginal" && same_type;
        let folder = match self.mode.as_str() {
            "saveToDownloads" => dirs::download_dir().ok_or("Downloads folder is unavailable")?,
            "saveToDesktop" => dirs::desktop_dir().ok_or("Desktop folder is unavailable")?,
            "copyToClipboard" | "openInPreview" => self.data.join("results"),
            _ => input
                .and_then(Path::parent)
                .map(Path::to_owned)
                .or_else(dirs::download_dir)
                .unwrap_or_else(|| self.data.join("results")),
        };
        fs::create_dir_all(&folder).map_err(|err| err.to_string())?;
        let stem = input
            .and_then(Path::file_stem)
            .and_then(|s| s.to_str())
            .unwrap_or("Generated Image");
        let name = if self.mode == "saveInContainingFolder" && same_type {
            format!("{stem}-modified.{ext}")
        } else {
            format!("{stem}.{ext}")
        };
        let intended = if replace {
            input.ok_or("Missing source image")?.to_owned()
        } else {
            folder.join(name)
        };
        let file = tempfile::Builder::new()
            .prefix(".tezbar-image-")
            .suffix(&format!(".{ext}"))
            .tempfile_in(&folder)
            .map_err(|err| err.to_string())?;
        write(image, file.path(), ext, operation, self.mac)?;
        if matches!(operation, Operation::Optimize(_)) {
            if let Some(input) = input {
                let before = fs::metadata(input).map_err(|err| err.to_string())?.len();
                let after = file
                    .as_file()
                    .metadata()
                    .map_err(|err| err.to_string())?
                    .len();
                if after >= before {
                    return Err(
                        "The re-encoded image is no smaller. The original was preserved.".into(),
                    );
                }
            }
        }
        publish(file, &intended, replace)
    }

    async fn finish(&self, ctx: &ExtensionContext, paths: &[PathBuf]) -> Result<(), String> {
        match self.mode.as_str() {
            "copyToClipboard" => {
                if paths.len() == 1 {
                    effect(ctx, "host.clipboard.writeImage", json!({"path":paths[0]})).await?;
                } else {
                    effect(ctx, "host.clipboard.writeFiles", json!({"paths":paths})).await?;
                }
            }
            "openInPreview" => {
                for path in paths {
                    effect(ctx, "host.shell.open", json!({"target":path})).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

enum Source {
    Files(Vec<PathBuf>),
    Clipboard(Vec<u8>),
}

async fn selected(ctx: &ExtensionContext, prefs: &Value) -> Result<Source, String> {
    if prefs["inputMethod"] == "Clipboard" {
        let reply = ctx
            .host("host.clipboard.read", json!({"format":"image"}))
            .await?;
        return STANDARD
            .decode(text(&reply, "data"))
            .map(Source::Clipboard)
            .map_err(|err| err.to_string());
    }
    if !matches!(text(prefs, "inputMethod"), "" | "Finder") {
        return Err("Choose File Manager Selection or Clipboard in preferences".into());
    }
    let reply = ctx
        .host("host.selection.read", json!({"kind":"files"}))
        .await?;
    let entries = reply
        .as_array()
        .or_else(|| reply["files"].as_array())
        .ok_or("No image files selected")?;
    let mut seen = HashSet::new();
    let files: Vec<_> = entries
        .iter()
        .filter_map(|item| item.as_str().or_else(|| item["path"].as_str()))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
        .filter(|path| seen.insert(path.clone()))
        .take(128)
        .collect();
    if files.is_empty() {
        return Err("Select at least one image in the file manager".into());
    }
    Ok(Source::Files(files))
}

async fn batch(
    ctx: &ExtensionContext,
    prefs: &Value,
    operation: Operation,
) -> Result<String, String> {
    let source = selected(ctx, prefs).await?;
    let output = Output::new(ctx, prefs);
    let (output, paths, errors) = tokio::task::spawn_blocking(move || {
        let mut paths = Vec::new();
        let mut errors = Vec::new();
        let mut process = |image: Result<DynamicImage, String>, path: Option<&Path>, ext: &str| {
            let result = image
                .and_then(|image| modify(image, &operation))
                .and_then(|image| {
                    let suffix = match &operation {
                        Operation::Convert(target) => target,
                        Operation::Remove(color, _, preserve)
                            if !preserve
                                || (color[3] != 255 && matches!(ext, "jpg" | "jpeg" | "pbm")) =>
                        {
                            "png"
                        }
                        _ => ext,
                    };
                    output.save(&image, path, suffix, &operation)
                });
            match result {
                Ok(file) => paths.push(file),
                Err(err) => errors.push(format!(
                    "{}: {err}",
                    path.and_then(Path::file_name)
                        .and_then(|s| s.to_str())
                        .unwrap_or("Clipboard image")
                )),
            }
        };
        match source {
            Source::Files(files) => {
                for path in files {
                    let ext = path
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("png")
                        .to_ascii_lowercase();
                    process(open_image(&path, output.mac), Some(&path), &ext);
                }
            }
            Source::Clipboard(bytes) => process(
                decode(ImageReader::with_format(
                    Cursor::new(bytes),
                    ImageFormat::Png,
                )),
                None,
                "png",
            ),
        }
        (output, paths, errors)
    })
    .await
    .map_err(|err| err.to_string())?;
    if !paths.is_empty() {
        output.finish(ctx, &paths).await?;
    }
    if let Some(error) = errors.first() {
        return Err(format!(
            "Wrote {} image(s). {} failed. {error}",
            paths.len(),
            errors.len()
        ));
    }
    Ok(format!("Wrote {} image(s)", paths.len()))
}

fn generate(pattern: &str, width: u32, height: u32) -> DynamicImage {
    let mut random = 0x6d2b79f5_u32;
    RgbaImage::from_fn(width, height, |x, y| {
        let dx = f64::from(x) / f64::from(width) - 0.5;
        let dy = f64::from(y) / f64::from(height) - 0.5;
        let radius = dx.hypot(dy);
        let angle = dy.atan2(dx);
        let value = match pattern {
            "solid" => 0.4,
            "checker" => f64::from((x / (width / 8).max(1) + y / (height / 8).max(1)) % 2),
            "linear" => dx + 0.5,
            "radial" => 1.0 - 2.0 * radius,
            "stripes" => f64::from((x / (width / 12).max(1)) % 2),
            "random" => {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                f64::from(random) / f64::from(u32::MAX)
            }
            "halo" => (-140.0 * (radius - 0.26).powi(2)).exp(),
            "star" => (1.0 - 4.0 * radius * (0.55 + angle.cos().abs() * angle.sin().abs())).powi(3),
            _ => (1.0 - radius) * (0.6 + 0.4 * (angle * 16.0).cos()),
        }
        .clamp(0.0, 1.0);
        Rgba([
            (32.0 + 200.0 * value) as u8,
            (48.0 + 185.0 * value) as u8,
            (91.0 + 160.0 * value) as u8,
            255,
        ])
    })
    .into()
}

async fn create(ctx: &ExtensionContext, prefs: &Value, route: &Value) -> Result<String, String> {
    let output = Output::new(ctx, prefs);
    let pattern = text(route, "pattern").to_owned();
    let width = route["width"].as_u64().unwrap_or(512) as u32;
    let height = route["height"].as_u64().unwrap_or(width as u64) as u32;
    size(width, height)?;
    let (output, path) = tokio::task::spawn_blocking(move || {
        let image = generate(&pattern, width, height);
        let path = output.save(&image, None, "png", &Operation::Convert("png".into()));
        (output, path)
    })
    .await
    .map_err(|err| err.to_string())?;
    output.finish(ctx, &[path?]).await?;
    Ok(format!("Created {width} × {height} image"))
}

fn menu(ctx: &ExtensionContext, command: &str, state: &mut Value) -> Value {
    let mut view = List::default();
    let mut children = Vec::new();
    let query = text(state, "query").to_lowercase();
    let prefs = &state["prefs"];
    let title = match command {
        "convert" => {
            let mac = ctx.platform.contains("darwin");
            for &(label, default) in FORMATS.iter().chain(MAC_FORMATS.iter().filter(|_| mac)) {
                if prefs[format!("show{label}")] == false || !label.to_lowercase().contains(&query)
                {
                    continue;
                }
                let extension = if label == "JPEG" && prefs["jpegExtension"] == "jpg" {
                    "jpg"
                } else {
                    default
                };
                let action = view.action(
                    &format!("Convert to {label}"),
                    "Action",
                    json!({"value":extension}),
                );
                children.push(row(label, label, extension, vec![action]));
            }
            "Convert Images"
        }
        "apply-filter" => {
            let hidden = text(prefs, "hiddenFilters").to_lowercase();
            for &(key, label) in FILTERS {
                if !label.to_lowercase().contains(&query)
                    || hidden
                        .split(',')
                        .any(|value| value.trim() == label.to_lowercase())
                {
                    continue;
                }
                let action = view.action("Apply Filter", "Action", json!({"value":key}));
                children.push(row(key, label, "", vec![action]));
            }
            "Apply Image Filter"
        }
        _ => {
            for &(key, label) in PATTERNS {
                if !label.to_lowercase().contains(&query) {
                    continue;
                }
                let actions = [512, 1024, 256, 128, 100, 64, 50, 32]
                    .into_iter()
                    .map(|n| {
                        view.action(
                            &format!("Create {n} × {n} Image"),
                            "Action",
                            json!({"pattern":key,"width":n,"height":n}),
                        )
                    })
                    .collect();
                children.push(row(key, label, "PNG", actions));
            }
            "Create Image"
        }
    };
    if children.is_empty() {
        children.push(empty("No Matching Options", ""));
    }
    view.finish(state, title, children)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: Value,
) -> CoreResult {
    let prefs = state["prefs"].clone();
    if !matches!(command, "convert" | "apply-filter" | "create-image") {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let result = match quick(command, &payload["argumentValues"], &prefs) {
            Ok(operation) => batch(ctx, &prefs, operation).await,
            Err(error) => Err(error),
        };
        return Ok(toast(sdk::no_view(""), result));
    }
    if operation != ACTION {
        return Ok(menu(ctx, command, state));
    }
    let result = match command {
        "convert" => {
            batch(
                ctx,
                &prefs,
                Operation::Convert(text(&route, "value").into()),
            )
            .await
        }
        "apply-filter" => batch(ctx, &prefs, Operation::Filter(text(&route, "value").into())).await,
        _ => create(ctx, &prefs, &route).await,
    };
    Ok(toast(menu(ctx, command, state), result))
}
