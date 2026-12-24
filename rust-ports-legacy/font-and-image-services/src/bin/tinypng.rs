use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_font_and_image_service_ports::*;

const API: &str = "https://api.tinify.com";
const KEY: &str = "Tezbar TinyPNG API Key";
const MAX_IMAGE: usize = 20 * 1024 * 1024;
const MAX_SELECTION: usize = 8;

enum Operation {
    Compress(u8),
    Resize(Value),
}

impl Operation {
    fn parse(command: &str, args: &Value) -> Result<Self, String> {
        match command {
            "compressImages" => Ok(Self::Compress(1)),
            "compressImagesMultipleTimes" => {
                let n = match text(args, "count") {
                    "" | "2 times" => 2,
                    "3 times" => 3,
                    "4 times" => 4,
                    "5 times" => 5,
                    _ => return Err("Choose 2, 3, 4 or 5 compression passes.".into()),
                };
                Ok(Self::Compress(n))
            }
            "resizingImages" => {
                let method = text(args, "method");
                let width = dimension(args, "width")?;
                let height = dimension(args, "height")?;
                let valid = match method {
                    "scale" => width.is_some() ^ height.is_some(),
                    "fit" | "cover" | "thumb" => width.is_some() && height.is_some(),
                    _ => return Err("Choose fit, scale, cover, or thumb.".into()),
                };
                if !valid {
                    return Err(if method == "scale" {
                        "Scale requires exactly one dimension."
                    } else {
                        "This resize method requires both width and height."
                    }
                    .into());
                }
                let mut resize = json!({"method":method});
                if let Some(n) = width {
                    resize["width"] = json!(n);
                }
                if let Some(n) = height {
                    resize["height"] = json!(n);
                }
                Ok(Self::Resize(json!({"resize":resize})))
            }
            _ => Err("Unknown TinyPNG command.".into()),
        }
    }

    fn suffix(&self) -> String {
        match self {
            Self::Compress(1) => "-compressed".into(),
            Self::Compress(n) => format!("-compressed-{n}x"),
            Self::Resize(_) => "-resized".into(),
        }
    }

    fn default_folder(&self) -> (&'static str, &'static str) {
        match self {
            Self::Compress(_) => ("destinationFolderPath", "./compressed-images"),
            Self::Resize(_) => ("resizeDestinationFolderPath", "./resized-images"),
        }
    }
}

fn dimension(args: &Value, field: &str) -> Result<Option<u32>, String> {
    let raw = text(args, field).trim();
    if raw.is_empty() && !args[field].is_number() {
        return Ok(None);
    }
    args[field]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| raw.parse().ok())
        .filter(|n| (1..=10000).contains(n))
        .map(Some)
        .ok_or_else(|| format!("{field} must be an integer from 1 to 10000 pixels."))
}

fn expected_type(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "webp" => Some("webp"),
        "avif" => Some("avif"),
        _ => None,
    }
}

fn read_image(path: &Path, format: &str) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|_| "Could not inspect selected image.")?;
    if !meta.file_type().is_file() || meta.len() > MAX_IMAGE as u64 {
        return Err("Selected images must be regular files of 20 MiB or less.".into());
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .map_err(|_| "Could not open selected image.")?
        .take((MAX_IMAGE + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|_| "Could not read selected image.")?;
    if data.len() > MAX_IMAGE || image_type(&data) != Some(format) {
        return Err(
            "Selected image content must match its supported extension and size limit.".into(),
        );
    }
    Ok(data)
}

fn selected(reply: &Value) -> Result<Vec<PathBuf>, String> {
    let rows = reply
        .as_array()
        .or_else(|| reply["files"].as_array())
        .ok_or("No files were selected.")?;
    let mut seen = HashSet::new();
    let files: Vec<PathBuf> = rows
        .iter()
        .filter_map(|x| x.as_str().or_else(|| x["path"].as_str()))
        .filter(|path| path.len() <= 32767)
        .map(PathBuf::from)
        .filter(|path| {
            path.is_absolute() && expected_type(path).is_some() && seen.insert(path.clone())
        })
        .take(MAX_SELECTION + 1)
        .collect();
    if files.is_empty() {
        return Err("Select PNG, JPEG, WebP, or AVIF files in the file manager.".into());
    }
    if files.len() > MAX_SELECTION {
        return Err(format!(
            "Select at most {MAX_SELECTION} images per command."
        ));
    }
    Ok(files)
}

fn output_path(
    op: &Operation,
    input: &Path,
    prefs: &Value,
    single: bool,
) -> Result<PathBuf, String> {
    if prefs["overwrite"] == true {
        return Ok(input.to_owned());
    }
    let parent = input
        .parent()
        .ok_or("The image path has no parent folder.")?;
    let (pref, fallback) = op.default_folder();
    let raw = text(prefs, pref).trim();
    let raw = if raw.is_empty() { fallback } else { raw };
    let specified = if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .ok_or("Could not resolve the home folder.")?;
        PathBuf::from(home).join(raw[1..].trim_start_matches(['/', '\\']))
    } else {
        PathBuf::from(raw)
    };
    let dest_folder = if single {
        parent.to_owned()
    } else {
        parent.join(specified)
    };
    let same_folder =
        dest_folder == parent || fs::canonicalize(&dest_folder).ok() == Some(parent.to_owned());
    if !single && !same_folder {
        return Ok(dest_folder.join(input.file_name().ok_or("Missing source filename.")?));
    }
    let mut name = input
        .file_stem()
        .ok_or("Missing source filename.")?
        .to_owned();
    name.push(op.suffix());
    name.push(".");
    name.push(input.extension().ok_or("Missing source extension.")?);
    Ok(dest_folder.join(name))
}

struct TinyPng(Network);

impl TinyPng {
    async fn image(
        &self,
        op: &Operation,
        key: &str,
        mut data: Vec<u8>,
        format: &str,
    ) -> Result<Vec<u8>, String> {
        let passes = match op {
            Operation::Compress(n) => *n,
            Operation::Resize(_) => 1,
        };
        for _ in 0..passes {
            let url = self.0.endpoint(API, "/shrink");
            let reply = fetch_json(
                self.0
                    .client
                    .post(url)
                    .basic_auth("api", Some(key))
                    .body(data),
                "TinyPNG",
                64 * 1024,
            )
            .await?;
            let url = self
                .0
                .provider_url(text(&reply["output"], "url"), &["api.tinify.com"])
                .filter(|url| url.path().starts_with("/output/"))
                .ok_or("TinyPNG returned an untrusted output URL.")?;
            let download = match op {
                Operation::Compress(_) => self.0.client.get(url).basic_auth("api", Some(key)),
                Operation::Resize(resize) => self
                    .0
                    .client
                    .post(url)
                    .basic_auth("api", Some(key))
                    .json(resize),
            };
            data = bytes(request(download, "TinyPNG").await?, MAX_IMAGE).await?;
            if image_type(&data) != Some(format) {
                return Err("TinyPNG returned an unexpected image format.".into());
            }
        }
        Ok(data)
    }

    async fn run(&self, ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
        let op = Operation::parse(command, &payload["argumentValues"])?;
        let key = if self.0.is_fixture() {
            "fixture-tinypng-key".into()
        } else {
            credentials::get(KEY)?.ok_or("Add the Tezbar TinyPNG API Key entry to your system credential store before running TinyPNG.")?
        };
        let reply = ctx
            .host("host.selection.read", json!({"kind":"files"}))
            .await
            .map_err(|_| "Tezbar could not read the file-manager selection.")?;
        let files = selected(&reply)?;
        let prefs = &payload["preferences"];
        let overwrite = prefs["overwrite"] == true;
        let single = files.len() == 1 && prefs["saveSingleFileNextToOriginal"] != false;
        let mut destinations = HashSet::new();
        let mut jobs = Vec::with_capacity(files.len());
        for path in &files {
            if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file()) {
                return Err(
                    "Select regular image files. Symbolic links and directories are excluded."
                        .into(),
                );
            }
            let parent = fs::canonicalize(path.parent().ok_or("Invalid image path.")?)
                .map_err(|_| "Could not resolve the selected image folder.")?;
            let input = parent.join(path.file_name().ok_or("Invalid image filename.")?);
            let format = expected_type(&input).ok_or("Unsupported image extension.")?;
            let output = output_path(&op, &input, prefs, single)?;
            if !destinations.insert(output.clone())
                || (!overwrite && fs::symlink_metadata(&output).is_ok())
            {
                return Err(
                    "An output file already exists or multiple inputs share the same output name."
                        .into(),
                );
            }
            jobs.push((input, output, format));
        }

        let mut before = 0;
        let mut after = 0;
        let total = jobs.len();
        let started = std::time::Instant::now();
        for (index, (input, output, format)) in jobs.into_iter().enumerate() {
            let save = async {
                let data = read_image(&input, format)?;
                let size = data.len();
                let image = self.image(&op, &key, data, format).await?;
                atomic_write(&output, &image, overwrite)?;
                Ok::<_, String>((size, image.len()))
            };
            let time = Duration::from_secs(105).saturating_sub(started.elapsed());
            let result = tokio::time::timeout(time, save)
                .await
                .unwrap_or_else(|_| Err("The image batch timed out.".into()));
            let (a, b) = result.map_err(|err| format!("{err} Saved {index} of {total} images."))?;
            before += a;
            after += b;
        }
        let verb = if matches!(op, Operation::Resize(_)) {
            "Resized"
        } else {
            "Compressed"
        };
        Ok(sdk::no_view(&format!(
            "{verb} {total} image(s). {before} bytes → {after} bytes."
        )))
    }
}

impl Extension for TinyPng {
    fn id(&self) -> &'static str {
        "com.tezbar.native.tinypng"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &[
            "compressImages",
            "compressImagesMultipleTimes",
            "resizingImages",
        ]
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        method: &'a str,
        payload: &'a Value,
        _: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match method {
                "extension:run-command" => self.run(ctx, command, payload).await,
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unknown TinyPNG operation.".into()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(TinyPng(Network::new()?)).await
}
