//! Remove Background: sends one picture to a model at Replicate and shows it before and after.
use crate::{files, kit::{self, text, After, App, Fault, Page, Setup, View}, pictures};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{path::Path, time::{Duration, Instant}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const START: &str = "https://api.replicate.com/v1/models/bria/remove-background/predictions";
const KEYS: &str = "https://replicate.com/account/api-tokens";
const SERVICE: &str = "Replicate";
const LARGEST: u64 = 10 * 1024 * 1024;
/// How long a picture may take after the first answer, which comes after a minute at the latest.
const PATIENCE: Duration = Duration::from_secs(75);
/// Two of these have to fit into one view of 2 MB.
const PREVIEW: u32 = 420;

fn fits(path: &str) -> bool {
    let ending = Path::new(path).extension().unwrap_or_default().to_string_lossy().to_lowercase();
    ["png", "jpg", "jpeg"].contains(&ending.as_str())
}

/// Reads the picture and checks that it is one.
fn load(path: &str) -> Result<(Vec<u8>, &'static str), Fault> {
    let size = std::fs::metadata(path).map_or(0, |data| data.len());
    if size > LARGEST {
        let tenths = size.saturating_mul(10) / (1024 * 1024);
        return Err(Fault::titled("Please Resize Your Image", format!("It has {}.{} MB. The limit is 10 MB.", tenths / 10, tenths % 10)));
    }
    let bytes = files::load(Path::new(path), LARGEST)?;
    match files::picture(&bytes) {
        Some((mime @ ("image/png" | "image/jpeg"), _)) => Ok((bytes, mime)),
        _ => Err(Fault::titled("Invalid File Type", "Please select a PNG or JPG image.")),
    }
}

/// Where the finished picture is, or `None` while the model still works on it.
fn finished(prediction: &Value) -> Result<Option<String>, Fault> {
    let output = &prediction["output"];
    if let Some(link) = output.as_str().or(output[0].as_str()).filter(|link| link.starts_with("https://")).and_then(web::safe_link) {
        return Ok(Some(link));
    }
    match text(prediction, "status") {
        "starting" | "processing" => Ok(None),
        _ => {
            let reason = ui::clean_line(text(prediction, "error"), 300);
            let reason = if reason.is_empty() { "Replicate returned no picture.".into() } else { format!("Replicate reported: {reason}") };
            Err(Fault::titled("Processing Failed", reason))
        }
    }
}

/// The address to ask again at. The token goes there, so it has to be Replicate's own.
fn status_address(prediction: &Value) -> Option<String> {
    let link = web::safe_link(text(&prediction["urls"], "get"))?;
    link.starts_with("https://api.replicate.com/v1/predictions/").then_some(link)
}

struct Remover(Setup);

impl Remover {
    async fn process(&self, bytes: &[u8], mime: &str) -> Result<String, Fault> {
        let token = self.0.text("replicateApiToken");
        let input = json!({
            "image": format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
            "content_moderation": false,
            "preserve_partial_alpha": true,
        });
        // Sent once: every start is paid for.
        let reply = Request::post(START, json!({"input": input})).bearer(token).header("Prefer", "wait").timeout(90).send().await?;
        let mut prediction = self.judge(reply)?;
        let began = Instant::now();
        loop {
            if let Some(link) = finished(&prediction)? {
                return Ok(link);
            }
            let address = status_address(&prediction).ok_or("Replicate did not say where the result will be")?;
            if began.elapsed() > PATIENCE {
                return Err(Fault::titled("This Takes Too Long", "Replicate is still working on the picture. Look at your predictions on replicate.com later."));
            }
            tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { 1500 })).await;
            prediction = self.judge(kit::read(|| Request::get(address.clone()).bearer(token)).await?)?;
        }
    }

    fn judge(&self, reply: web::Reply) -> Result<Value, Fault> {
        if reply.status == 401 {
            return Err(Fault::setup("Invalid API Token", "Check your Replicate API token in the extension settings.", Some(("Get an API Token", KEYS))));
        }
        kit::judge(reply, SERVICE)
    }
}

impl App for Remover {
    fn home(&self, _: &Value) -> Value {
        json!({"first": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.0.text("replicateApiToken").is_empty() {
            return Err(Fault::setup("API Token Needed", "Enter your Replicate API token in the extension settings.", Some(("Get an API Token", KEYS))));
        }
        if screen["first"].take() == true {
            let selected = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": false})).await.unwrap_or_default();
            match kit::chosen(&selected).into_iter().next() {
                Some(path) if fits(&path) => screen["path"] = json!(path),
                Some(_) => screen["note"] = json!("The selected file is not a PNG or JPG image."),
                None => {}
            }
        }
        let Some(path) = screen["path"].as_str().map(str::to_owned) else {
            return Ok(());
        };
        let (bytes, mime) = kit::blocking(move || load(&path)).await??;
        let link = self.process(&bytes, mime).await?;
        screen["original"] = json!(pictures::preview(bytes, PREVIEW).await);
        // The app shows pictures of up to 2 MB, results are often larger.
        let result = pictures::fetch(&link, SERVICE).await.ok();
        screen["processed"] = json!(match result {
            Some((bytes, _)) => pictures::preview(bytes, PREVIEW).await.unwrap_or_else(|| link.clone()),
            None => link.clone(),
        });
        screen["link"] = json!(link);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let Some(link) = screen["link"].as_str() else {
            let mut fields = vec![kit::describe("Remove Background", "Select an image to remove its background. It is sent to Replicate.")];
            if let Some(note) = screen["note"].as_str() {
                fields.push(kit::describe("Selection", note));
            }
            fields.push(kit::field("FilePicker", "file", "Select Image", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true})));
            return Page::new("Remove Background", kit::form(fields, vec![view.submit("Process Image", "process", Value::Null)]));
        };
        let ids = vec![
            view.action("Copy Processed Image", "copy-image", link),
            kit::copy(view, "Copy Processed Image URL", link, "Copied to Clipboard"),
            view.action("Paste Processed Image URL", "paste", link),
            view.action("Open Processed Image in Browser", "open", link),
        ];
        let original = screen["original"].as_str().map_or(json!({"source": "▧"}), |source| json!({"source": source}));
        let children = vec![
            ui::node("Grid.Item", json!({"id": "processed", "title": "Processed", "content": {"source": screen["processed"]}, "actionIds": ids}), vec![]),
            ui::node("Grid.Item", json!({"id": "original", "title": "Original", "content": original, "actionIds": ids}), vec![]),
        ];
        Page::new("Remove Background", ui::node("Grid", json!({"columns": 2, "aspectRatio": "4/3"}), children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let link = data.as_str().unwrap_or_default();
        match verb {
            "process" => {
                let Some(path) = kit::chosen(&payload["formValues"]["file"]).into_iter().next() else {
                    return Err(kit::invalid(screen, payload, &[("file", "Choose an image".into())]));
                };
                if !fits(&path) {
                    return Err(kit::invalid(screen, payload, &[("file", "Please select a PNG or JPG image".into())]));
                }
                kit::typed(screen, payload);
                Ok(After::Push(json!({"path": path})))
            }
            "copy-image" => {
                let (bytes, _) = pictures::fetch(link, SERVICE).await?;
                pictures::copy(ctx, bytes).await?;
                kit::said("Copied Processed Image", "")
            }
            "paste" => {
                kit::effect(ctx, "host.clipboard.pasteText", json!({"text": link}), "Tezbar could not paste the address").await?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Remover(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_finished_running_or_failed() {
        let link = "https://replicate.delivery/a.png";
        assert_eq!(finished(&json!({"status": "succeeded", "output": link})).unwrap().as_deref(), Some(link));
        assert_eq!(finished(&json!({"status": "succeeded", "output": [link]})).unwrap().as_deref(), Some(link));
        assert_eq!(finished(&json!({"status": "processing", "output": null})).unwrap(), None);
        assert!(finished(&json!({"status": "failed", "error": "No\nroom"})).unwrap_err().message.ends_with("No room"));
        for bad in [json!({}), json!([]), json!({"output": "javascript:x"}), json!({"output": "http://a.example/x"})] {
            assert!(finished(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_token_goes_only_to_replicate() {
        let ask = |link: &str| status_address(&json!({"urls": {"get": link}}));
        assert!(ask("https://api.replicate.com/v1/predictions/abc").is_some());
        for bad in ["https://api.replicate.com.evil.example/v1/predictions/a", "http://api.replicate.com/v1/predictions/a", ""] {
            assert!(ask(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_real_pictures_are_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        };
        assert_eq!(load(&path("Кот.png", &pictures::tests::png(2, 2))).unwrap().1, "image/png");
        assert!(load(&path("fake.png", b"hello")).is_err() && load("missing.png").is_err());
        assert!(load(&path("big.png", &vec![0; 11 * 1024 * 1024])).unwrap_err().message.contains("11.0 MB"));
        assert!(fits("a.JPEG") && !fits("a.gif") && !fits("png"));
    }
}
