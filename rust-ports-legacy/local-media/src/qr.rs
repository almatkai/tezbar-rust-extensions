use crate::{accepted, title, ACTION, RUN};
#[cfg(not(target_os = "macos"))]
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::{json, Value};
use std::io::Cursor;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

#[derive(Default)]
pub struct Adapter {
    capture: tokio::sync::Mutex<()>,
}

fn decode(bytes: &[u8]) -> Result<Option<String>, String> {
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Screenshot exceeds the image size limit.".into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|err| format!("Could not decode screenshot: {err}"))?
        .into_luma8();
    for inverted in [false, true] {
        let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
            image.width() as usize,
            image.height() as usize,
            |x, y| {
                let gray = image.get_pixel(x as u32, y as u32).0[0];
                if inverted {
                    255 - gray
                } else {
                    gray
                }
            },
        );
        for grid in prepared.detect_grids() {
            let mut payload = Vec::new();
            if grid.decode_to(&mut payload).is_err() {
                continue;
            }
            let decoded = String::from_utf8(payload)
                .unwrap_or_else(|err| encoding_rs::SHIFT_JIS.decode(err.as_bytes()).0.into_owned());
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_string()));
            }
        }
    }
    Ok(None)
}

async fn decode_png(bytes: Vec<u8>) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || decode(&bytes))
        .await
        .map_err(|err| err.to_string())?
}

fn open_target(text: &str) -> Option<String> {
    let url = match Url::parse(text) {
        Ok(url) => url,
        Err(_) => {
            let domain = text.split('/').next()?;
            let (_, suffix) = domain.rsplit_once('.')?;
            if suffix.len() < 2
                || !suffix.bytes().all(|b| b.is_ascii_alphabetic())
                || !domain
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                || text.chars().any(char::is_whitespace)
            {
                return None;
            }
            Url::parse(&format!("https://{text}")).ok()?
        }
    };
    matches!(url.scheme(), "http" | "https" | "ftp" | "mailto").then(|| url.to_string())
}

enum Scan {
    Found(String),
    Empty,
    Cancelled,
}

#[cfg(not(target_os = "macos"))]
async fn host_scan(
    ctx: &ExtensionContext,
    fullscreen: bool,
    session: &Value,
) -> Result<Scan, String> {
    if ctx.supports(sdk::CAPTURE_FEATURE) {
        let target = if fullscreen {
            "all"
        } else {
            "interactive-region"
        };
        let reply = ctx
            .host(
                "host.screen.capture",
                json!({"sessionId":session,"target":target,"maxWidth":4096}),
            )
            .await?;
        return match sdk::CaptureReply::parse(reply)? {
            sdk::CaptureReply::Cancelled { .. } => Ok(Scan::Cancelled),
            sdk::CaptureReply::Captured { images } => {
                for image in images {
                    let bytes = STANDARD.decode(image.data).map_err(|e| e.to_string())?;
                    if let Some(text) = decode_png(bytes).await? {
                        return Ok(Scan::Found(text));
                    }
                }
                Ok(Scan::Empty)
            }
        };
    }
    let result = ctx
        .host("host.screen.capture", json!({"maxWidth":4096}))
        .await?;
    let data = result["data"]
        .as_str()
        .filter(|s| s.len() <= 15 * 1024 * 1024)
        .ok_or("The host returned no usable screenshot.")?;
    if result["mimeType"] != "image/png" {
        return Err("The host screenshot must be a PNG.".into());
    }
    let bytes = STANDARD.decode(data).map_err(|e| e.to_string())?;
    Ok(decode_png(bytes).await?.map_or(Scan::Empty, Scan::Found))
}

#[cfg(target_os = "macos")]
async fn mac_scan(ctx: &ExtensionContext, fullscreen: bool, silence: bool) -> Result<Scan, String> {
    use std::ffi::OsString;
    let workspace = tempfile::tempdir_in(&ctx.paths.temp_dir).map_err(|e| e.to_string())?;
    let path = workspace.path().join("capture.png");
    for display in 1..=if fullscreen { 16 } else { 1 } {
        let mut args: Vec<OsString> = vec!["-t".into(), "png".into()];
        if silence {
            args.push("-x".into());
        }
        if fullscreen {
            args.extend(["-D".into(), display.to_string().into()]);
        } else {
            args.push("-i".into());
        }
        args.push(path.as_os_str().to_owned());
        let result = crate::process(
            "/usr/sbin/screencapture",
            &args,
            if fullscreen { 8 } else { 100 },
        )
        .await?;
        if !path.is_file() {
            let error = String::from_utf8_lossy(&result.stderr);
            if fullscreen && display > 1 && error.contains("Invalid display specified") {
                return Ok(Scan::Empty);
            }
            if !fullscreen && (error.is_empty() || error.contains("cancel")) {
                return Ok(Scan::Cancelled);
            }
            return Err(format!(
                "Screen capture failed. Check Screen Recording permission. {}",
                error.trim()
            ));
        }
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        if let Some(text) = decode_png(bytes).await? {
            return Ok(Scan::Found(text));
        }
    }
    Ok(Scan::Empty)
}

fn action(id: &str, label: &str) -> Value {
    json!({"id":id,"title":label,"kind":"Action"})
}

async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    if accepted(&sdk::copy(ctx, text).await?) {
        Ok(())
    } else {
        Err("The clipboard did not accept the QR text.".into())
    }
}

fn result_view(state: &Value, status: &str) -> Value {
    let text = state["text"].as_str().unwrap_or_default();
    // A fenced literal keeps QR contents from becoming actionable Markdown.
    let fence = "`".repeat(
        text.split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .max(2)
            + 1,
    );
    let mut actions = vec![action("scan", "Scan Again")];
    if !text.is_empty() {
        actions.insert(0, action("copy", "Copy QR Text"));
        if state["url"].is_string() {
            actions.push(action("open", "Open URL"));
        }
    }
    let contents = if text.is_empty() {
        status.to_string()
    } else {
        format!("{status}\n\n{fence}text\n{text}\n{fence}")
    };
    title("QR Code Scanner", &contents, actions)
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.qr-code-scanner"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let act = payload["actionId"].as_str().unwrap_or_default();
            if op == ACTION && act == "copy" {
                copy(ctx, state["text"].as_str().ok_or("Scan a QR code first.")?).await?;
                return Ok(result_view(state, "Copied to the clipboard."));
            }
            if op == ACTION && act == "open" {
                let target = state["url"]
                    .as_str()
                    .ok_or("The QR code contains no supported URL.")?;
                return match sdk::open(ctx, target).await {
                    Ok(result) if accepted(&result) => Ok(result_view(state, "Opened URL.")),
                    _ => Ok(result_view(state, "Could not open the URL.")),
                };
            }
            if op != RUN && (op != ACTION || act != "scan") {
                return Ok(sdk::unchanged());
            }
            let _capture = self
                .capture
                .try_lock()
                .map_err(|_| "A QR capture is already running.")?;
            let prefs = &payload["preferences"];
            let fullscreen = prefs["captureMode"] == "fullscreen";
            if op == RUN {
                state["session"] = payload["sessionId"].clone();
            }
            #[cfg(target_os = "macos")]
            let scan = {
                ctx.host("host.window.visibility", json!({"visible":false}))
                    .await?;
                let result = mac_scan(
                    ctx,
                    fullscreen,
                    prefs["silence"] == true || prefs["silence"] == "true",
                )
                .await;
                ctx.host("host.window.visibility", json!({"visible":true}))
                    .await?;
                result
            };
            #[cfg(not(target_os = "macos"))]
            let scan = host_scan(ctx, fullscreen, &state["session"]).await;

            state["text"] = Value::Null;
            state["url"] = Value::Null;
            let status = match scan {
                Ok(Scan::Found(text)) => {
                    let url = open_target(&text);
                    state["url"] = json!(url);
                    state["text"] = json!(text);
                    match copy(ctx, &text).await {
                        Ok(())
                            if prefs["openUrlAfterScan"] == true
                                || prefs["openUrlAfterScan"] == "true" =>
                        {
                            if let Some(target) = url {
                                match sdk::open(ctx, &target).await {
                                    Ok(result) if accepted(&result) => {
                                        "Copied to the clipboard and opened URL.".to_string()
                                    }
                                    _ => "Copied to the clipboard. Could not open the URL."
                                        .to_string(),
                                }
                            } else {
                                "Copied to the clipboard.".to_string()
                            }
                        }
                        Ok(()) => "Copied to the clipboard.".to_string(),
                        Err(_) => {
                            "Found a QR code. Clipboard copy failed. Use Copy QR Text to retry."
                                .to_string()
                        }
                    }
                }
                Ok(Scan::Cancelled) => "Capture cancelled.".into(),
                Ok(Scan::Empty) => "No QR code found.".into(),
                Err(err) => format!("Could not scan the screen. {err}"),
            };
            Ok(result_view(state, &status))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::open_target;

    #[test]
    fn only_opens_web_and_mail_targets() {
        assert_eq!(
            open_target("example.test/path").as_deref(),
            Some("https://example.test/path")
        );
        for text in [
            "file:///tmp/me",
            "javascript:alert(1)",
            "custom://anything",
            "example.test some text",
        ] {
            assert_eq!(open_target(text), None);
        }
    }
}
