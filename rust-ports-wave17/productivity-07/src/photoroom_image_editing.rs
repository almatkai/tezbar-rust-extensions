//! Photoroom Image Editing: one form, and every chosen picture goes through Photoroom's edit call.
use crate::{files, kit::{self, text, After, App, Fault, Page, Setup, View}};
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::{Duration, Instant}};
use tezbar_extension_sdk::{read_store, update_store, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const EDIT: &str = "https://image-api.photoroom.com/v2/edit";
const PLAYGROUND: &str = "https://app.photoroom.com/playground-website";
const STORE: &str = "photoroom";
const LARGEST: u64 = 30_000_000;
const RESULT: usize = 60_000_000;
/// Every picture costs money, so a wrongly chosen folder must not send thousands of them.
const MOST: usize = 100;
/// No new picture is started after this time, because the command has to end within five minutes.
const PATIENCE: Duration = Duration::from_secs(200);

fn is_image(path: &Path) -> bool {
    let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    ["png", "jpg", "jpeg", "webp", "heic", "heif", "avif", "gif", "bmp", "tif", "tiff"].contains(&ending.as_str())
}

/// The pictures among the chosen files and in the chosen folders, at any depth.
fn collect(chosen: &[String]) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut open: Vec<PathBuf> = chosen.iter().rev().map(PathBuf::from).collect();
    let mut seen = 0;
    while let Some(path) = open.pop() {
        seen += 1;
        if seen > 50_000 || found.len() > MOST {
            break;
        }
        if path.is_file() {
            if is_image(&path) && !found.contains(&path) {
                found.push(path);
            }
        } else if let Ok(entries) = std::fs::read_dir(&path) {
            // Links inside a folder are left out: they can lead in circles.
            let inside = entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_symlink()));
            let mut inside: Vec<PathBuf> = inside.map(|entry| entry.path()).collect();
            inside.sort_by(|a, b| b.cmp(a));
            open.extend(inside);
        }
    }
    found
}

fn is_color(value: &str) -> bool {
    let digits = value.strip_prefix('#').unwrap_or_default();
    matches!(digits.len(), 3 | 4 | 6 | 8) && digits.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_size(value: &str) -> bool {
    value.split_once('x').is_some_and(|(width, height)| is_side(width) && is_side(height))
}

fn is_side(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_digit()) && value.parse::<u32>().is_ok_and(|side| side > 0)
}

type Errors = Vec<(&'static str, String)>;

/// What to send for every picture besides the picture itself.
fn options(form: &Value) -> Result<Vec<(&'static str, String)>, Errors> {
    let value = |id: &str| text(form, id).trim().to_owned();
    let (color, prompt, size) = (value("backgroundColor"), value("backgroundPrompt"), value("outputSize"));
    let snapped = form["snappedToCroppedEdges"] == true;
    let mut errors: Errors = vec![];
    if !color.is_empty() && !is_color(&color) {
        errors.push(("backgroundColor", "Enter a valid color such as #ffffff".into()));
    }
    if !color.is_empty() && !prompt.is_empty() {
        errors.push(("backgroundPrompt", "Use either a color or a prompt".into()));
    }
    if snapped && form["removeBackground"] != true {
        errors.push(("snappedToCroppedEdges", "This needs “Remove background”".into()));
    }
    if size == "custom" && !is_size(&value("widthxHeight")) {
        errors.push(("widthxHeight", "Enter a width and height such as 1000x1000".into()));
    }
    let limited = ["originalImage", "croppedSubject"].contains(&size.as_str());
    for (id, name) in [("maxWidth", "width"), ("maxHeight", "height")] {
        if limited && !value(id).is_empty() && !is_side(&value(id)) {
            errors.push((id, format!("Enter a valid maximum {name}")));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    // A new background only makes sense when the old one goes.
    let remove = form["removeBackground"] == true || !color.is_empty() || !prompt.is_empty();
    let mut fields = vec![
        ("removeBackground", remove.to_string()),
        ("outputSize", if size == "custom" { value("widthxHeight") } else { size }),
        ("scaling", if value("scalingMode") == "fill" { "fill" } else { "fit" }.into()),
        ("ignorePaddingAndSnapOnCroppedSides", snapped.to_string()),
    ];
    if !color.is_empty() {
        fields.push(("background.color", color.trim_start_matches('#').into()));
    }
    if !prompt.is_empty() {
        fields.push(("background.prompt", prompt));
    }
    let shadow = value("shadowMode");
    if ["ai.soft", "ai.hard", "ai.floating"].contains(&shadow.as_str()) {
        fields.push(("shadow.mode", shadow));
    }
    for id in ["maxWidth", "maxHeight"] {
        if limited && !value(id).is_empty() {
            fields.push((id, value(id)));
        }
    }
    Ok(fields)
}

/// The edited picture and its file ending, or what Photoroom said against it.
fn judge(reply: Reply) -> Result<(Vec<u8>, &'static str), Fault> {
    if let Some(mut fault) = kit::refusal(reply.status, "Photoroom") {
        fault.settings = matches!(reply.status, 401 | 403);
        let answer = reply.json().unwrap_or_default();
        let detail = [&answer["error"]["message"], &answer["message"], &answer["detail"], &answer["error"]].into_iter().find_map(Value::as_str);
        if let Some(detail) = detail.map(|detail| ui::clean_line(detail, 300)).filter(|detail| !detail.is_empty()) {
            fault.message = format!("{} It said: {detail}", fault.message);
        }
        return Err(fault);
    }
    match files::picture(&reply.body) {
        Some((_, ending)) => Ok((reply.body, ending)),
        None => Err("Photoroom sent something that is not a picture".into()),
    }
}

/// `<name>_<date>_<time>`, short enough to keep both ends.
fn saved_name(path: &Path, stamp: &str) -> String {
    let stem: String = files::name(&path.file_stem().unwrap_or_default().to_string_lossy(), "Image").chars().take(38).collect();
    format!("{}_{stamp}", stem.trim_end())
}

struct Photoroom(Setup);

impl Photoroom {
    async fn edit(&self, path: &Path, fields: &[(&'static str, String)], desktop: PathBuf) -> Result<PathBuf, Fault> {
        let file = path.to_owned();
        let bytes = kit::blocking(move || files::load(&file, LARGEST)).await??;
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut form = Form::new().part("imageFile", Part::bytes(bytes).file_name(name));
        for (field, value) in fields {
            form = form.text(*field, value.clone());
        }
        let request = Request::new(reqwest::Method::POST, EDIT).header("x-api-key", self.0.text("photoroomApiKey"));
        let request = request.header("Accept", "image/png, application/json").body(Body::Multipart(form)).limit(RESULT).timeout(75);
        let (edited, ending) = judge(request.send().await?)?;
        let stamp = chrono::Local::now().format("%-m-%-d-%Y_%H-%M-%S").to_string();
        Ok(files::save(desktop, &saved_name(path, &stamp), "Image", ending, edited).await?)
    }

    async fn edit_all(&self, ctx: &ExtensionContext, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let chosen = kit::chosen(&form["imagePaths"]);
        let mut errors = vec![];
        if chosen.is_empty() {
            errors.push(("imagePaths", "Select at least one image".to_owned()));
        }
        let fields = options(form).unwrap_or_else(|more| {
            errors.extend(more);
            vec![]
        });
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let paths = kit::blocking(move || collect(&chosen)).await?;
        if paths.is_empty() {
            return Err(kit::invalid(screen, payload, &[("imagePaths", "There is no image among these files".into())]));
        }
        if paths.len() > MOST {
            return Err(kit::invalid(screen, payload, &[("imagePaths", format!("These are more than {MOST} images. Choose fewer at a time."))]));
        }
        kit::typed(screen, payload);
        let kept = json!({"removeBackground": form["removeBackground"], "shadowMode": form["shadowMode"]});
        update_store(ctx, STORE, move |store| {
            *store = kept;
            Ok(())
        })
        .await?;

        let desktop = files::desktop().ok_or("The Desktop folder was not found")?;
        let began = Instant::now();
        let edits = paths.into_iter().map(|path| {
            let (fields, desktop) = (&fields, desktop.clone());
            async move {
                if began.elapsed() > PATIENCE {
                    return Err((path, Fault::titled("Not Sent", "There was no time left for this image. Try it again on its own.")));
                }
                self.edit(&path, fields, desktop).await.map_err(|fault| (path, fault))
            }
        });
        let results: Vec<_> = futures_util::stream::iter(edits).buffered(4).collect().await;
        let saved = results.iter().filter(|result| result.is_ok()).count();
        if saved > 0 {
            // The pictures are there; not being able to show the folder does not undo that.
            let _ = tezbar_extension_sdk::open(ctx, &desktop.to_string_lossy()).await;
        }
        let failed: Vec<Value> = results.iter().filter_map(|result| result.as_ref().err()).map(|(path, fault)| {
            json!({"name": path.file_name().unwrap_or_default().to_string_lossy(), "why": fault.message, "settings": fault.settings})
        }).collect();
        if failed.is_empty() {
            return kit::said("Done", format!("Saved {} to the Desktop", kit::plural(saved, "image")));
        }
        Ok(After::Push(json!({"kind": "report", "saved": saved, "failed": failed})))
    }
}

fn report(screen: &Value, view: &mut View) -> Page {
    let failed = kit::array(&screen["failed"]);
    let saved = usize::try_from(screen["saved"].as_u64().unwrap_or_default()).unwrap_or_default();
    let mut markdown = format!("# Failed to Edit {}\n\n", kit::plural(failed.len(), "Image"));
    if saved > 0 {
        markdown += &format!("{} saved to the Desktop.\n\n", kit::plural(saved, "image"));
    }
    for one in failed {
        markdown += &format!("- **{}**: {}\n", ui::escape_markdown(text(one, "name")), ui::escape_markdown(text(one, "why")));
    }
    let mut ids = vec![view.action("Back to the Form", "back", Value::Null)];
    if failed.iter().any(|one| one["settings"] == true) {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    Page::new("Edit Images", kit::detail(&markdown, vec![], ids))
}

impl App for Photoroom {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.0.text("photoroomApiKey").is_empty() {
            return Err(Fault::setup("API Key Needed", "Enter your Photoroom API key in the extension settings.", Some(("Open API Dashboard", "https://app.photoroom.com/api-dashboard"))));
        }
        if screen["kind"] == "form" {
            screen["kept"] = read_store(ctx, STORE).await.unwrap_or_default();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "report" {
            return report(screen, view);
        }
        let kept = &screen["kept"];
        let field = |kind: &str, id: &str, title: &str, default: Value, extra: Value| kit::field(kind, id, title, screen, default, extra);
        let line = || ui::node("Form.Separator", json!({}), vec![]);
        let fields = vec![
            field("FilePicker", "imagePaths", "Images", json!([]), json!({"allowMultipleSelection": true, "canChooseDirectories": true, "canChooseFiles": true, "info": "Images, or folders with images in them. Other files are skipped."})),
            line(),
            field("Checkbox", "removeBackground", "Background", json!(kept["removeBackground"] != false), json!({"label": "Remove background"})),
            field("TextField", "backgroundColor", "Background Color", json!(""), json!({"placeholder": "#ffffff", "info": "A color as hex digits. #00000000 is fully transparent."})),
            field("TextArea", "backgroundPrompt", "Background Prompt", json!(""), json!({"placeholder": "Describe a background", "info": "Instead of a color: Photoroom creates a background from this description."})),
            line(),
            field("Dropdown", "shadowMode", "AI Shadow", json!(kept["shadowMode"].as_str().unwrap_or("none")), json!({"options": [["none", "None"], ["ai.soft", "Soft"], ["ai.hard", "Hard"], ["ai.floating", "Floating"]]})),
            line(),
            field("Dropdown", "scalingMode", "Scaling Mode", json!("fit"), json!({"options": [["fit", "Fit"], ["fill", "Fill"]], "info": "Fit shows the whole subject and leaves the rest transparent. Fill covers the whole image."})),
            field("Checkbox", "snappedToCroppedEdges", "Position", json!(false), json!({"label": "Snapped to cropped edges", "info": "Sides where the subject is cut off touch the edge of the image. Needs “Remove background”."})),
            line(),
            field("Dropdown", "outputSize", "Output Size", json!("custom"), json!({"options": [["custom", "Custom"], ["originalImage", "Original Image"], ["croppedSubject", "Cutout"]]})),
            field("TextField", "widthxHeight", "Width x Height", json!("1000x1000"), json!({"placeholder": "1000x1000", "info": "In pixels. Used for the output size Custom."})),
            field("TextField", "maxHeight", "Max Height", json!(""), json!({"placeholder": "1000", "info": "In pixels. Used for the output sizes Original Image and Cutout."})),
            field("TextField", "maxWidth", "Max Width", json!(""), json!({"placeholder": "1000", "info": "In pixels. Used for the output sizes Original Image and Cutout."})),
        ];
        let ids = vec![
            view.submit("Edit Images", "edit", Value::Null),
            view.action("Open Settings", "settings", Value::Null),
            view.action("Open API Playground", "open", PLAYGROUND),
        ];
        Page::new("Edit Images with Photoroom", kit::form(fields, ids))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        self.edit_all(ctx, screen, payload).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Photoroom(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(changes: Value) -> Value {
        let mut form = json!({"removeBackground": true, "backgroundColor": "", "backgroundPrompt": "", "shadowMode": "none", "scalingMode": "fit", "snappedToCroppedEdges": false, "outputSize": "custom", "widthxHeight": "1000x1000", "maxWidth": "5", "maxHeight": ""});
        for (name, value) in changes.as_object().unwrap() {
            form[name] = value.clone();
        }
        form
    }

    fn sent(changes: Value) -> Vec<String> {
        let fields = options(&form(changes)).unwrap();
        fields.into_iter().map(|(name, value)| format!("{name}={value}")).collect()
    }

    fn wrong(changes: Value) -> &'static str {
        options(&form(changes)).unwrap_err()[0].0
    }

    #[test]
    fn a_form_becomes_fields() {
        assert_eq!(sent(json!({})), ["removeBackground=true", "outputSize=1000x1000", "scaling=fit", "ignorePaddingAndSnapOnCroppedSides=false"]);
        let fields = sent(json!({"removeBackground": false, "backgroundColor": "#FfF", "shadowMode": "ai.soft", "outputSize": "croppedSubject", "scalingMode": "fill"}));
        assert_eq!(fields, ["removeBackground=true", "outputSize=croppedSubject", "scaling=fill", "ignorePaddingAndSnapOnCroppedSides=false", "background.color=FfF", "shadow.mode=ai.soft", "maxWidth=5"]);
        assert!(sent(json!({"backgroundPrompt": "море"})).contains(&"background.prompt=море".to_owned()));
        assert_eq!(wrong(json!({"backgroundColor": "red"})), "backgroundColor");
        assert_eq!(wrong(json!({"backgroundColor": "#fff", "backgroundPrompt": "sea"})), "backgroundPrompt");
        assert_eq!(wrong(json!({"snappedToCroppedEdges": true, "removeBackground": false})), "snappedToCroppedEdges");
        for size in ["", "10", "0x5", "axb", "10x", "99999999999x1", "+5x5"] {
            assert_eq!(wrong(json!({"widthxHeight": size})), "widthxHeight", "{size}");
        }
        assert_eq!(wrong(json!({"outputSize": "originalImage", "maxWidth": "wide"})), "maxWidth");
        assert!(is_color("#12345678") && !is_color("#12345") && !is_color("123456") && !is_color("#ццц"));
    }

    #[test]
    fn folders_are_searched_for_pictures() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("a/b")).unwrap();
        for name in ["z.PNG", "a/Фото.jpg", "a/b/c.webp", "a/notes.txt"] {
            std::fs::write(folder.path().join(name), "x").unwrap();
        }
        let path = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
        assert_eq!(collect(&[path(""), path("z.PNG")]).len(), 3);
        assert!(collect(&[path("a/notes.txt"), path("missing.png")]).is_empty());
    }

    #[test]
    fn names_keep_the_time() {
        let long = saved_name(Path::new(&format!("{}.png", "Ж".repeat(200))), "7-4-2026_09-08-07");
        assert_eq!(files::name(&long, "x"), long);
        assert_eq!(saved_name(Path::new("a.b.png"), "T"), "a.b_T");
    }

    #[test]
    fn refusals_carry_the_reason() {
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert!(judge(reply(400, r#"{"error":{"message":"Bad size"}}"#)).unwrap_err().message.ends_with("It said: Bad size"));
        assert!(judge(reply(403, "[]")).unwrap_err().settings);
        assert!(judge(reply(200, "{}")).is_err());
    }
}
