//! OpenAI Generator: pictures from a description, variations and edits of a picture, and text.
use crate::{
    pictures,
    shared::{self, blocking, change_top, entered, field, picked, push, show, top, Step},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const API: &str = "https://api.openai.com/v1";
const KEY_PAGE: &str = "https://platform.openai.com/api-keys";
const PAINTER: &str = "gpt-image-2.6-flare";
/// The first one takes the sampling options; the others think first and do not.
const WRITERS: [&str; 4] = ["gpt-6-luna", "gpt-6.1-terra", "gpt-6.2-sol", "gpt-6.3-astra"];
const SIZES: [(&str, &str); 3] = [("1024x1024", "Square (1024 × 1024)"), ("1536x1024", "Landscape (1536 × 1024)"), ("1024x1536", "Portrait (1024 × 1536)")];
const LONGEST_PROMPT: usize = 1000;
const LARGEST_SOURCE: u64 = 20 * 1024 * 1024;
const LARGEST_MASK: u64 = 4 * 1000 * 1000;
/// Paid pictures are kept until this many newer ones exist.
const KEPT: usize = 60;
const VARIATION: &str = "Make a new variation of this picture. Keep its subject, style and colors, but change the composition and the details.";

// ---- The service ----

/// The answer, or why there is none. OpenAI repeats parts of the key in some messages.
fn answer(reply: Reply, key: &str) -> Result<Value, String> {
    let body = reply.json();
    if reply.ok() {
        return body.map_err(|_| "OpenAI sent an answer Tezbar could not read".into());
    }
    let error = body.unwrap_or_default()["error"].take();
    let said = ui::clean_line(&ui::text(&error, "message").replace(key, "…"), 300);
    let code = ui::text(&error, "code");
    Err(match (reply.status, code) {
        (401, _) => "OpenAI rejected the API key. Check it in the extension settings.".into(),
        (_, "insufficient_quota" | "billing_hard_limit_reached") => "Your OpenAI account has no credit left. Check its billing page.".into(),
        (_, "moderation_blocked" | "content_policy_violation") => "OpenAI declined this request because of its content rules.".into(),
        (400..=499, _) if !said.is_empty() => format!("OpenAI did not accept the request: {said}"),
        _ => match reply.success() {
            Err(reason) => reason,
            Ok(_) => "OpenAI sent an answer Tezbar could not read".into(),
        },
    })
}

async fn send(key: &str, path: &str, body: Body) -> Result<Value, String> {
    let request = Request::post(format!("{API}{path}"), Value::Null).body(body).bearer(key);
    answer(request.limit(160 * 1024 * 1024).timeout(240).send().await?, key)
}

fn part(bytes: Vec<u8>) -> Result<Part, String> {
    const ODD: &str = "Choose a PNG, JPG or WEBP picture";
    let (name, mime) = match shared::sniff(&bytes) {
        Some("png") => ("image.png", "image/png"),
        Some("jpg") => ("image.jpg", "image/jpeg"),
        Some("webp") => ("image.webp", "image/webp"),
        _ => return Err(ODD.into()),
    };
    Part::bytes(bytes).file_name(name).mime_str(mime).map_err(|_| ODD.into())
}

fn read_picture(path: &Path, largest: u64, title: &str) -> Result<Vec<u8>, String> {
    let missing = |_| format!("The {title} could not be read");
    if std::fs::metadata(path).map_err(missing)?.len() > largest {
        return Err(format!("The {title} is too large. It may have at most {} MB.", largest / 1_000_000));
    }
    std::fs::read(path).map_err(missing)
}

/// Checks the picture and the mask before anything is sent and paid for.
fn sources(source: &Path, mask: Option<&Path>) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    let source = read_picture(source, LARGEST_SOURCE, "image")?;
    let size = |image: &image::DynamicImage| (image.width(), image.height());
    let image = pictures::decode(&source)?;
    if !matches!(shared::sniff(&source), Some("png" | "jpg" | "webp")) {
        return Err("Choose a PNG, JPG or WEBP picture".into());
    }
    let Some(mask) = mask else { return Ok((source, None)) };
    let mask = read_picture(mask, LARGEST_MASK, "mask")?;
    let shape = pictures::decode(&mask)?;
    if shared::sniff(&mask) != Some("png") || size(&shape) != size(&image) {
        return Err("The mask must be a PNG file with the same width and height as the image".into());
    }
    if !shape.to_rgba8().pixels().any(|pixel| pixel.0[3] == 0) {
        return Err("The mask has no transparent area. Transparent areas are the ones that change.".into());
    }
    Ok((source, Some(mask)))
}

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("images")
}

/// Writes the pictures down before anything else can go wrong, and forgets the oldest.
fn keep(folder: &Path, body: &Value) -> Result<Vec<String>, String> {
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S%3f").to_string();
    let mut names = vec![];
    for (index, entry) in shared::list(&body["data"]).iter().enumerate() {
        let Some(bytes) = STANDARD.decode(ui::text(entry, "b64_json")).ok().filter(|bytes| !bytes.is_empty()) else { continue };
        let Some(format) = shared::sniff(&bytes) else { continue };
        let name = format!("{stamp}-{index:02}.{format}");
        shared::write(&folder.join(&name), &bytes)?;
        names.push(name);
    }
    if names.is_empty() {
        return Err("OpenAI returned no picture. Try again or change the description.".into());
    }
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    all.sort();
    for old in all.iter().rev().skip(KEPT) {
        let _ = std::fs::remove_file(old);
    }
    Ok(names)
}

/// Makes the pictures. `request` is `{prompt, source, mask, size, n, count}`.
async fn paint(ctx: &ExtensionContext, key: &str, request: &Value) -> Result<Vec<String>, String> {
    let text = |name| ui::text(request, name);
    let count = shared::int(&request["n"]).unwrap_or(1);
    let source = text("source");
    let body = if source.is_empty() {
        send(key, "/images/generations", Body::Json(json!({"model": PAINTER, "prompt": text("prompt"), "n": count, "size": text("size")}))).await?
    } else {
        let (source, mask) = (PathBuf::from(source), Some(PathBuf::from(text("mask"))).filter(|mask| !mask.as_os_str().is_empty()));
        let (source, mask) = blocking(move || sources(&source, mask.as_deref())).await?;
        let prompt = match (mask.is_some(), text("prompt")) {
            (true, prompt) => prompt.to_owned(),
            (false, "") => VARIATION.to_owned(),
            (false, prompt) => format!("{VARIATION} It was made from this description: {prompt}"),
        };
        let mut form = Form::new()
            .text("model", PAINTER)
            .text("prompt", prompt)
            .text("n", count.to_string())
            .text("size", text("size").to_owned())
            .part("image", part(source)?);
        if let Some(mask) = mask {
            form = form.part("mask", part(mask)?);
        }
        send(key, "/images/edits", Body::Multipart(form)).await?
    };
    let folder = folder(ctx);
    blocking(move || keep(&folder, &body)).await
}

/// The body of a text request from checked options.
fn question(request: &Value) -> Value {
    let model = ui::text(request, "model");
    let mut body = json!({
        "model": model, "messages": [{"role": "user", "content": request["prompt"]}], "max_completion_tokens": request["max_tokens"],
    });
    if model != WRITERS[0] {
        body["reasoning_effort"] = json!("low");
        return body;
    }
    body["reasoning_effort"] = json!("none");
    for name in ["temperature", "top_p"] {
        body[name] = request[name].clone();
    }
    for name in ["frequency_penalty", "presence_penalty"] {
        if request[name].as_f64().is_some_and(|value| value != 0.0) {
            body[name] = request[name].clone();
        }
    }
    body
}

/// The text, and whether it stopped at the maximum length.
fn completion(body: &Value) -> Result<(String, bool), String> {
    let choice = &body["choices"][0];
    let cut = choice["finish_reason"] == "length";
    let text = ui::text(&choice["message"], "content").trim();
    if !text.is_empty() {
        return Ok((ui::bounded(text, 200_000), cut));
    }
    let refusal = show(&choice["message"]["refusal"]);
    Err(match (cut, refusal.is_empty()) {
        (true, _) => "The maximum length was used up before the answer began. Raise it in the advanced options.".into(),
        (_, false) => format!("The model declined: {refusal}"),
        _ if choice["finish_reason"] == "content_filter" => "OpenAI withheld the answer because of its content rules.".into(),
        _ => "OpenAI returned an empty answer. Try again.".into(),
    })
}

// ---- What was entered ----

fn prompt(payload: &Value, longest: usize) -> Result<String, String> {
    let prompt = entered(payload, "prompt");
    match prompt.chars().count() {
        0 => Err("Enter a prompt".into()),
        length if length > longest => Err(format!("The prompt has {length} characters. At most {longest} are allowed.")),
        _ => Ok(prompt),
    }
}

fn number(payload: &Value, name: &str, title: &str, standard: f64, range: std::ops::RangeInclusive<f64>) -> Result<Value, String> {
    let raw = entered(payload, name).replace(',', ".");
    let value = if raw.is_empty() { Some(standard) } else { raw.parse().ok() };
    let value = value.filter(|value| range.contains(value)).ok_or_else(|| format!("{title} must be a number from {} to {}", range.start(), range.end()))?;
    Ok(json!(value))
}

fn picture_request(command: &str, payload: &Value) -> Result<Value, String> {
    let path = |name: &str, missing: &str| picked(payload, name).map(|path| path.to_string_lossy().into_owned()).ok_or_else(|| missing.to_owned());
    let count = entered(payload, "n");
    let count = if count.is_empty() { Some(1) } else { count.parse::<i64>().ok() };
    let size = entered(payload, "size");
    Ok(json!({
        "prompt": if command == "createImageVariation" { String::new() } else { prompt(payload, LONGEST_PROMPT)? },
        "source": if command == "createImage" { String::new() } else { path("images", "Choose an image")? },
        "mask": if command == "createImageEdit" { path("masks", "Choose a mask")? } else { String::new() },
        "n": count.filter(|n| (1..=10).contains(n)).ok_or("The number of images must be from 1 to 10")?,
        "size": SIZES.iter().find(|(known, _)| *known == size).map_or(SIZES[0].0, |(known, _)| known),
        "count": 0,
    }))
}

fn text_request(payload: &Value) -> Result<Value, String> {
    let model = entered(payload, "model");
    let length = entered(payload, "max_tokens");
    let length = if length.is_empty() { Some(256) } else { length.parse::<i64>().ok() };
    Ok(json!({
        "prompt": prompt(payload, 100_000)?,
        "advanced": payload["formValues"]["showAdvanced"] == true,
        "model": WRITERS.iter().find(|known| **known == model).unwrap_or(&WRITERS[0]),
        "temperature": number(payload, "temperature", "The temperature", 0.7, 0.0..=2.0)?,
        "max_tokens": length.filter(|n| (1..=16_000).contains(n)).ok_or("The maximum length must be a whole number from 1 to 16000")?,
        "top_p": number(payload, "top_p", "Top P", 1.0, 0.0..=1.0)?,
        "frequency_penalty": number(payload, "frequency_penalty", "The frequency penalty", 0.0, 0.0..=2.0)?,
        "presence_penalty": number(payload, "presence_penalty", "The presence penalty", 0.0, 0.0..=2.0)?,
    }))
}

/// Remembers one value of a command under `kind`, or forgets it.
async fn remember(ctx: &ExtensionContext, kind: &'static str, command: &str, value: Value) -> Result<(), String> {
    let command = command.to_owned();
    sdk::update_store(ctx, "forms", move |store| {
        if !store[kind].is_object() {
            if !store.is_object() {
                *store = json!({});
            }
            store[kind] = json!({});
        }
        store[kind][command] = value;
        Ok(())
    })
    .await?;
    Ok(())
}

/// What a form starts with: an unfinished prompt, or else the last one if the settings keep it.
async fn beginning(ctx: &ExtensionContext, command: &str, payload: &Value) -> Value {
    let store = sdk::read_store(ctx, "forms").await.unwrap_or_default();
    let saved = |kind: &str, wanted: &str| Some(ui::text(&store[kind], command).to_owned()).filter(|text| shared::checked(payload, wanted) && !text.is_empty());
    let prompt = saved("draft", "enableDrafts").or_else(|| saved("last", "storeValue")).unwrap_or_default();
    json!({"prompt": prompt, "size": store["size"][command]})
}

// ---- Screens ----

fn text_area(view: &mut ui::View, value: &str, placeholder: &str, drafts: bool) -> Value {
    let mut node = field("TextArea", "prompt", "Prompt", value, placeholder);
    if drafts {
        node["props"]["actionId"] = json!(view.callback("draft", Value::Null));
    }
    node
}

fn file(id: &str, title: &str, path: &str) -> Value {
    let chosen = if path.is_empty() { json!([]) } else { json!([path]) };
    ui::node("Form.FilePicker", json!({"id": id, "title": title, "allowMultipleSelection": false, "canChooseDirectories": false, "defaultValue": chosen}), vec![])
}

fn draw_picture_form(state: &mut Value, command: &str, payload: &Value) -> Value {
    let entries = top(state)["entries"].clone();
    let value = |name| ui::text(&entries, name);
    let (title, about) = match command {
        "createImageVariation" => ("Create Image Variation", "Makes new pictures that resemble yours."),
        "createImageEdit" => ("Create Image Edit", "Changes the transparent areas of the mask as you describe."),
        _ => ("Create Image", "Makes pictures from your description."),
    };
    let mut view = ui::View::default();
    let submit = view.submit(title, "paint", Value::Null);
    let mut fields = vec![shared::remark("OpenAI Images", about)];
    if command != "createImageVariation" {
        fields.push(text_area(&mut view, value("prompt"), "Describe the picture you want", shared::checked(payload, "enableDrafts")));
    }
    if command != "createImage" {
        fields.push(file("images", "Image", value("source")));
        fields.push(shared::remark("Image File", "PNG, JPG or WEBP, at most 20 MB."));
    }
    if command == "createImageEdit" {
        fields.push(file("masks", "Image Mask", value("mask")));
        fields.push(shared::remark("Mask File", "PNG with the size of the image, at most 4 MB. Its transparent areas are changed."));
    }
    let size = Some(value("size")).filter(|size| !size.is_empty()).unwrap_or(SIZES[0].0);
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    fields.push(shared::choice("size", "Size", size, &SIZES));
    let count = shared::int(&entries["n"]).unwrap_or(1).to_string();
    fields.push(field("TextField", "n", "Number of Images", &count, "1 to 10"));
    fields.push(shared::remark("Cost", "OpenAI charges your account for every picture. Several pictures can take minutes."));
    shared::finish(state, view, title, shared::form(&[submit], fields))
}

fn draw_text_form(state: &mut Value, payload: &Value) -> Value {
    let screen = top(state);
    let entries = &screen["entries"];
    let advanced = screen["advanced"] == true;
    let mut view = ui::View::default();
    let submit = view.submit("Complete Text", "write", Value::Null);
    let toggle = view.callback("advanced", Value::Null);
    let mut fields = vec![
        text_area(&mut view, ui::text(entries, "prompt"), "The text to continue or the question to answer", shared::checked(payload, "enableDrafts")),
        ui::node("Form.Checkbox", json!({"id": "showAdvanced", "label": "Show Advanced Options", "defaultValue": advanced, "actionId": toggle}), vec![]),
    ];
    if advanced {
        let number = |name: &str, standard: &str| if entries[name].is_number() { entries[name].to_string() } else { standard.to_owned() };
        let model = Some(ui::text(entries, "model")).filter(|model| !model.is_empty()).unwrap_or(WRITERS[0]);
        fields.extend([
            ui::node("Form.Separator", json!({}), vec![]),
            shared::choice("model", "Model", model, &WRITERS.map(|model| (model, model))),
            field("TextField", "max_tokens", "Maximum Length", &number("max_tokens", "256"), "Tokens, 1 to 16000"),
            field("TextField", "temperature", "Temperature", &number("temperature", "0.7"), "0 to 2: higher is more surprising"),
            field("TextField", "top_p", "Top P", &number("top_p", "1"), "0 to 1: lower leaves out unlikely words"),
            field("TextField", "frequency_penalty", "Frequency Penalty", &number("frequency_penalty", "0"), "0 to 2: higher repeats less"),
            field("TextField", "presence_penalty", "Presence Penalty", &number("presence_penalty", "0"), "0 to 2: higher brings up more topics"),
            shared::remark("Note", "Only gpt-6-luna uses the last four options. The other models think first and do not accept them."),
        ]);
    }
    shared::finish(state, view, "Complete Text", shared::form(&[submit], fields))
}

fn picture_actions(view: &mut ui::View, name: &str, request: &Value, listed: bool) -> Vec<String> {
    let mut actions = vec![];
    if listed {
        actions.push(view.action("View Details", "push", json!({"image": name, "request": request})));
    }
    actions.extend([
        view.action("Copy Image", "copy-image", name),
        view.action("Open Image", "open-image", name),
        view.action("Save to Downloads", "save-image", name),
        view.action("Show in Folder", "reveal", name),
        view.action("Create Variations", "vary", json!({"image": name, "request": request})),
    ]);
    actions
}

async fn previews(ctx: &ExtensionContext, names: Vec<String>, side: u32) -> Result<Vec<Option<String>>, String> {
    let folder = folder(ctx);
    blocking(move || Ok(names.iter().map(|name| pictures::preview(&std::fs::read(folder.join(name)).ok()?, side).ok()).collect())).await
}

fn heading(request: &Value) -> String {
    match (shared::int(&request["count"]).unwrap_or_default(), ui::text(request, "prompt")) {
        (0, "") => "Variations".into(),
        (0, prompt) => ui::clean_line(&shared::clip(prompt, 60), 300),
        (count, _) => format!("Variation {count}"),
    }
}

async fn draw_pictures(ctx: &ExtensionContext, state: &mut Value, screen: &Value) -> CoreResult {
    let request = &screen["request"];
    let names: Vec<String> = shared::list(&screen["images"]).iter().filter_map(|name| name.as_str().map(str::to_owned)).collect();
    let mut view = ui::View::default();
    let mut tiles = vec![];
    for (index, (name, preview)) in names.iter().zip(previews(ctx, names.clone(), 480).await?).enumerate() {
        let actions = picture_actions(&mut view, name, request, true);
        tiles.push(shared::tile(name, &format!("Image {}", index + 1), "", &preview.unwrap_or_default(), "🖼️", &actions));
    }
    let root = ui::node("Grid", json!({"columns": 3}), tiles);
    Ok(shared::finish(state, view, &heading(request), root))
}

async fn draw_picture(ctx: &ExtensionContext, state: &mut Value, screen: &Value) -> CoreResult {
    let (name, request) = (ui::text(screen, "image"), &screen["request"]);
    let preview = previews(ctx, vec![name.to_owned()], 900).await?.into_iter().flatten().next();
    let markdown = preview.map_or_else(|| "This picture no longer exists.".to_owned(), |uri| format!("![]({uri})"));
    let base = |name: &str| Path::new(ui::text(request, name)).file_name().map(|name| show(&json!(name.to_string_lossy()))).unwrap_or_default();
    let count = shared::int(&request["count"]).unwrap_or_default();
    let facts = shared::labels("Detail", &[
        ("Prompt", ui::clean_line(ui::text(request, "prompt"), 4000)),
        ("Original Image", base("source")),
        ("Mask", base("mask")),
        ("Size", show(&request["size"])),
        ("Variation", if count == 0 { "Original".into() } else { count.to_string() }),
        ("Model", PAINTER.into()),
    ]);
    let mut view = ui::View::default();
    let actions = picture_actions(&mut view, name, request, false);
    Ok(shared::finish(state, view, &heading(request), shared::detail(&markdown, facts, &actions)))
}

fn draw_answer(state: &mut Value, screen: &Value) -> Value {
    let (request, answer) = (&screen["request"], ui::text(screen, "answer"));
    let mut text = format!("**Prompt**\n\n{}\n\n---\n\n**Result**\n\n{answer}", ui::escape_markdown(&shared::clip(ui::text(request, "prompt"), 4000)));
    if screen["cut"] == true {
        text.push_str("\n\n---\n\n*The answer stops here because it reached the maximum length.*");
    }
    let sampled = request["model"] == WRITERS[0];
    let option = |name: &str| if sampled { request[name].to_string() } else { String::new() };
    let facts = shared::labels("Detail", &[
        ("Model", show(&request["model"])),
        ("Maximum Length", show(&request["max_tokens"])),
        ("Temperature", option("temperature")),
        ("Top P", option("top_p")),
        ("Frequency Penalty", option("frequency_penalty")),
        ("Presence Penalty", option("presence_penalty")),
    ]);
    let mut view = ui::View::default();
    let actions = [view.action("Copy Result", "copy", answer), view.action("Edit Request", "back", Value::Null)];
    shared::finish(state, view, "Text Completion", shared::detail(&text, facts, &actions))
}

/// Keeps or forgets the prompt after it was sent.
async fn sent(ctx: &ExtensionContext, command: &str, payload: &Value, request: &Value) {
    let last = if shared::checked(payload, "storeValue") { request["prompt"].clone() } else { Value::Null };
    let _ = remember(ctx, "draft", command, Value::Null).await;
    let _ = remember(ctx, "last", command, last).await;
    let _ = remember(ctx, "size", command, request["size"].clone()).await;
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let step = shared::step(ctx, op, payload, state, json!({"form": true})).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let Some(key) = shared::key(payload, "apiKey") else {
        let text = "Pictures and texts are made with your own OpenAI account. Copy an API key into the extension settings.";
        return Ok(shared::needs_key(state, "Add your OpenAI API key", text, KEY_PAGE));
    };
    if op == "extension:run-command" {
        let entries = beginning(ctx, command, payload).await;
        change_top(state, &json!({"entries": entries}));
    }
    if let Step::Verb(verb, data) = step {
        let name = data.as_str().unwrap_or_default().to_owned();
        let path = folder(ctx).join(&name);
        match verb.as_str() {
            "draft" => {
                let text = shared::chosen(payload).unwrap_or_default();
                remember(ctx, "draft", command, json!(text)).await?;
                return Ok(sdk::unchanged());
            }
            "advanced" => change_top(state, &json!({"advanced": payload["formValues"]["value"] == true})),
            "paint" => {
                let request = picture_request(command, payload)?;
                let names = paint(ctx, &key, &request).await?;
                sent(ctx, command, payload, &request).await;
                change_top(state, &json!({"entries": request}));
                push(state, json!({"images": names, "request": request}));
            }
            "vary" => {
                let mut request = data["request"].clone();
                // After an edit only the picture counts, not what was asked for the masked area.
                if !ui::text(&request, "mask").is_empty() {
                    request["prompt"] = json!("");
                }
                request["mask"] = json!("");
                request["source"] = json!(folder(ctx).join(ui::text(&data, "image")));
                request["count"] = json!(shared::int(&request["count"]).unwrap_or_default().saturating_add(1));
                let names = paint(ctx, &key, &request).await?;
                push(state, json!({"images": names, "request": request}));
            }
            "write" => {
                let request = text_request(payload)?;
                let (text, cut) = completion(&send(&key, "/chat/completions", Body::Json(question(&request))).await?)?;
                sent(ctx, command, payload, &request).await;
                change_top(state, &json!({"entries": request, "advanced": request["advanced"]}));
                push(state, json!({"answer": text, "cut": cut, "request": request}));
            }
            "copy-image" | "save-image" => {
                let bytes = blocking(move || std::fs::read(path).map_err(|_| "This picture no longer exists".into())).await?;
                if verb == "copy-image" {
                    shared::copy_picture(ctx, "image", bytes, false).await?;
                    return Ok(ui::hud("Image copied"));
                }
                let format = shared::sniff(&bytes).unwrap_or("png");
                let saved = shared::save("", &format!("openai-{}", name.split('.').next().unwrap_or_default()), format, bytes).await?;
                return Ok(ui::toast("Image saved", &saved.to_string_lossy(), true));
            }
            "open-image" => {
                ui::checked(sdk::open(ctx, &path.to_string_lossy()).await?, "The picture could not be opened")?;
                return Ok(sdk::unchanged());
            }
            "reveal" => {
                shared::reveal(ctx, &path).await?;
                return Ok(sdk::unchanged());
            }
            _ => {}
        }
    }
    let screen = top(state);
    Ok(if screen["images"].is_array() {
        draw_pictures(ctx, state, &screen).await?
    } else if screen["image"].is_string() {
        draw_picture(ctx, state, &screen).await?
    } else if screen["answer"].is_string() {
        draw_answer(state, &screen)
    } else if command == "completeText" {
        draw_text_form(state, payload)
    } else {
        draw_picture_form(state, command, payload)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pictures::tests::png;

    fn reply(status: u16, body: Value) -> Result<Value, String> {
        answer(Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }, "sk-secret")
    }

    #[test]
    fn failures_name_the_way_out_and_never_the_key() {
        assert!(reply(401, json!({"error": {"message": "Incorrect API key provided: sk-secret"}})).unwrap_err().contains("settings"));
        assert!(reply(429, json!({"error": {"code": "insufficient_quota"}})).unwrap_err().contains("credit"));
        assert!(reply(429, json!({})).unwrap_err().contains("rate limiting"));
        assert!(reply(400, json!({"error": {"code": "moderation_blocked", "message": "x"}})).unwrap_err().contains("content rules"));
        let said = reply(400, json!({"error": {"message": "Bad size for sk-secret"}})).unwrap_err();
        assert!(said.contains("Bad size") && !said.contains("secret"), "{said}");
        assert!(reply(503, json!(null)).unwrap_err().contains("503"));
        assert_eq!(reply(200, json!({"a": 1})).unwrap()["a"], 1);
    }

    #[test]
    fn completions_are_told_apart() {
        let said = |text: Value, end: &str| completion(&json!({"choices": [{"message": {"content": text}, "finish_reason": end}]}));
        assert_eq!(said(json!(" Привет "), "stop"), Ok(("Привет".into(), false)));
        assert_eq!(said(json!("Half"), "length"), Ok(("Half".into(), true)));
        assert!(said(json!(""), "length").unwrap_err().contains("maximum length"));
        assert!(said(json!(null), "content_filter").unwrap_err().contains("content rules"));
        assert!(completion(&json!({"choices": [{"message": {"refusal": "No."}}]})).unwrap_err().contains("No."));
        assert!(completion(&json!([])).unwrap_err().contains("empty"));
    }

    #[test]
    fn forms_are_checked_before_anything_is_paid() {
        let form = |values: Value| json!({"formValues": values});
        let standard = text_request(&form(json!({"prompt": " Hi "}))).unwrap();
        assert_eq!((&standard["prompt"], &standard["model"], &standard["max_tokens"], &standard["temperature"]), (&json!("Hi"), &json!("gpt-6-luna"), &json!(256), &json!(0.7)));
        let body = question(&standard);
        assert_eq!((&body["reasoning_effort"], &body["top_p"], &body["presence_penalty"]), (&json!("none"), &json!(1.0), &Value::Null));
        let thinking = question(&text_request(&form(json!({"prompt": "Hi", "model": "gpt-6.2-sol", "temperature": "0,5"}))).unwrap());
        assert_eq!((&thinking["reasoning_effort"], &thinking["temperature"]), (&json!("low"), &Value::Null));
        for bad in [json!({"prompt": ""}), json!({"prompt": "a", "temperature": "3"}), json!({"prompt": "a", "max_tokens": "0"}), json!({"prompt": "a", "top_p": "NaN"})] {
            assert!(text_request(&form(bad.clone())).is_err(), "{bad}");
        }
        for (command, bad) in [
            ("createImage", json!({"prompt": "ж".repeat(1001)})), ("createImage", json!({"prompt": "a", "n": "11"})), ("createImage", json!({"prompt": "a", "n": "1.5"})),
            ("createImageVariation", json!({"images": []})), ("createImageEdit", json!({"prompt": "a", "images": ["/a.png"]})),
        ] {
            assert!(picture_request(command, &form(bad)).is_err(), "{command}");
        }
        assert_eq!(picture_request("createImage", &form(json!({"prompt": "ж".repeat(1000), "size": "1x1"}))).unwrap()["size"], "1024x1024");
    }

    #[test]
    fn a_mask_must_fit_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: Vec<u8>| {
            std::fs::write(dir.path().join(name), bytes).unwrap();
            dir.path().join(name)
        };
        let image = file("a.png", png(8, 8, [1, 2, 3, 255]));
        let clear = file("clear.png", png(8, 8, [0, 0, 0, 0]));
        assert!(sources(&image, Some(&clear)).unwrap().1.is_some());
        assert!(sources(&image, Some(&image)).unwrap_err().contains("transparent"));
        assert!(sources(&image, Some(&file("b.png", png(9, 8, [0; 4])))).unwrap_err().contains("same width"));
        assert!(sources(&file("c.png", b"text".to_vec()), None).is_err());
        assert!(sources(Path::new("/no/such.png"), None).unwrap_err().contains("could not be read"));
    }

    #[test]
    fn pictures_are_kept_and_the_oldest_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        for old in 0..KEPT {
            std::fs::write(dir.path().join(format!("2020-{old:03}.png")), "x").unwrap();
        }
        let one = STANDARD.encode(png(2, 2, [9, 9, 9, 255]));
        let names = keep(dir.path(), &json!({"data": [{"b64_json": one}, {"b64_json": "%%"}, {"b64_json": one}]})).unwrap();
        assert_eq!(names.len(), 2);
        assert!(names.iter().all(|name| dir.path().join(name).is_file()) && !dir.path().join("2020-001.png").exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), KEPT);
        assert!(keep(dir.path(), &json!({"data": []})).unwrap_err().contains("no picture"));
    }
}
