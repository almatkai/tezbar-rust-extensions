//! Turns text into a picture or a slide with the Napkin API. Napkin works on a request for a
//! while, so the view asks for the result every few seconds until it is there.
use crate::shared::{self, Failure, ACTION, DISPOSE, REFRESH, RUN};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;

const API: &str = "https://api.napkin.ai/v1/visual";
const TITLE: &str = "Generate Visual";
const STORE: &str = "options";
const PATIENCE: i64 = 120_000;
const FILE_LIMIT: usize = 50 * 1024 * 1024;
/// All previews together have to fit into one view.
const PREVIEW_LIMIT: usize = 1_400_000;
const MOST_FILES: usize = 4;

const FORMATS: &[(&str, &str)] = &[("png", "PNG"), ("svg", "SVG"), ("ppt", "PowerPoint")];
const STYLES: &[(&str, &str)] = &[
    ("CDQPRVVJCSTPRBBCD5Q6AWR", "Colorful: Vibrant Strokes"),
    ("CDQPRVVJCSTPRBBKDXK78", "Colorful: Glowful Breeze"),
    ("CDQPRVVJCSTPRBB6DHGQ8", "Colorful: Bold Canvas"),
    ("CDQPRVVJCSTPRBB6D5P6RSB4", "Colorful: Radiant Blocks"),
    ("CDQPRVVJCSTPRBB7E9GP8TB5DST0", "Colorful: Pragmatic Shades"),
    ("CDGQ6XB1DGPQ6VV6EG", "Casual: Carefree Mist"),
    ("CDGQ6XB1DGPPCTBCDHJP8", "Casual: Lively Layers"),
    ("D1GPWS1DCDQPRVVJCSTPR", "Hand-drawn: Artistic Flair"),
    ("D1GPWS1DDHMPWSBK", "Hand-drawn: Sketch Notes"),
    ("CSQQ4VB1DGPP4V31CDNJTVKFBXK6JV3C", "Formal: Elegant Outline"),
    ("CSQQ4VB1DGPPRTB7D1T0", "Formal: Subtle Accent"),
    ("CSQQ4VB1DGPQ6TBECXP6ABB3DXP6YWG", "Formal: Monochrome Pro"),
    ("CSQQ4VB1DGPPTVVEDXHPGWKFDNJJTSKCC5T0", "Formal: Corporate Clean"),
    ("DNQPWVV3D1S6YVB55NK6RRBM", "Monochrome: Minimal Contrast"),
    ("CXS62Y9DCSQP6XBK", "Monochrome: Silver Beam"),
];
const LANGUAGES: &[(&str, &str)] = &[
    ("en-US", "English (US)"),
    ("zh-TW", "繁體中文"),
    ("zh-CN", "简体中文"),
    ("ja-JP", "日本語"),
    ("ko-KR", "한국어"),
    ("es-ES", "Español"),
    ("fr-FR", "Français"),
    ("de-DE", "Deutsch"),
];
const COLOR_MODES: &[(&str, &str)] = &[("light", "Light"), ("dark", "Dark"), ("both", "Both")];
const EXTRACTION: &[(&str, &str)] = &[("auto", "Auto"), ("rewrite", "Rewrite"), ("preserve", "Preserve")];
const SORTING: &[(&str, &str)] = &[("relevance", "Relevance"), ("variation", "Variation"), ("random", "Random")];

/// The dropdowns of the form: field, title, choices.
type Choice = (&'static str, &'static str, &'static [(&'static str, &'static str)]);
const CHOICES: [Choice; 6] = [
    ("format", "Format", FORMATS),
    ("style_id", "Style", STYLES),
    ("language", "Language", LANGUAGES),
    ("color_mode", "Color Mode", COLOR_MODES),
    ("text_extraction_mode", "Extraction Mode", EXTRACTION),
    ("sort_strategy", "Sort Strategy", SORTING),
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == DISPOSE {
        forget_files(state);
        return Ok(sdk::unchanged());
    }
    let route = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &route {
        if let Some(reply) = shared::common(ctx, verb, data).await {
            return reply;
        }
    }
    let key = match shared::key(payload, "napkinApiKey", "Napkin API key") {
        Ok(key) => key,
        // The app calls Refresh every two seconds; the screen that asks for a key can stay.
        Err(_) if op == REFRESH && state["screen"] == "setup" => return Ok(sdk::unchanged()),
        Err(problem) => {
            *state = json!({"screen": "setup"});
            let text = format!("{problem}\n\nNapkin gives out keys in the developer part of your account settings.");
            return Ok(shared::setup(state, TITLE, &text, Some("https://app.napkin.ai")));
        }
    };
    match (op, route) {
        (RUN, _) => form(ctx, state).await,
        (REFRESH, _) if state["screen"] == "setup" => form(ctx, state).await,
        (REFRESH, _) if state["screen"] == "working" => {
            if Utc::now().timestamp_millis() < state["next"].as_i64().unwrap_or_default() {
                return Ok(sdk::unchanged());
            }
            check(ctx, payload, state, &key).await
        }
        (ACTION, Some((verb, data))) => match verb.as_str() {
            "generate" => generate(ctx, payload, state, &key).await,
            "check" => check(ctx, payload, state, &key).await,
            "wait" => {
                state["started"] = json!(Utc::now().timestamp_millis());
                state["screen"] = json!("working");
                check(ctx, payload, state, &key).await
            }
            "save" => save(payload, state, &data).await,
            "copy-file" => copy(ctx, state, data.as_u64().unwrap_or_default() as usize).await,
            "reveal" => {
                ctx.host("host.shell.reveal", json!({"path": data})).await.map_err(|_| "The file could not be shown")?;
                Ok(sdk::unchanged())
            }
            "new" => {
                state["values"]["content"] = json!("");
                state["values"]["visual_query"] = json!("");
                form(ctx, state).await
            }
            _ => form(ctx, state).await,
        },
        _ => Ok(sdk::unchanged()),
    }
}

// ---------------------------------------------------------------- the form

fn known(choices: &[(&str, &str)], value: &str) -> bool {
    choices.iter().any(|(id, _)| *id == value)
}

async fn form(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    forget_files(state);
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let values = state["values"].take();
    *state = json!({"screen": "form"});
    let given = |name: &str| ui::text(&values, name).to_owned();
    let mut view = View::default();
    view.submit(TITLE, "generate", Value::Null);
    view.action("Browse Styles", "open", "https://api.napkin.ai/docs/styles");
    view.action("Open Settings", "settings", Value::Null);
    let content = shared::input("Form.TextArea", "content", "Content", &given("content"), "The text to turn into a visual");
    let mut fields = vec![shared::required(content)];
    for (id, title, choices) in CHOICES {
        let value = Some(ui::text(&saved, id)).filter(|value| known(choices, value)).unwrap_or(choices[0].0);
        fields.push(shared::choice(id, title, value, None, &shared::options(choices.iter().copied())));
    }
    let clear = saved["transparent_background"] == true;
    fields.insert(5, shared::checkbox("transparent_background", "Transparent Background", clear));
    let kind = shared::input("Form.TextField", "visual_query", "Visual Type", &given("visual_query"), "mindmap, flowchart, timeline");
    fields.insert(6, shared::info(kind, "Optional. Napkin picks a layout that fits when this is empty."));
    Ok(view.finish(state, TITLE, node("Form", json!({}), fields)))
}

async fn generate(ctx: &ExtensionContext, payload: &Value, state: &mut Value, key: &str) -> CoreResult {
    let content = shared::typed(payload, "content");
    if content.is_empty() {
        return Err("Enter the text to turn into a visual".into());
    }
    let mut chosen = json!({"transparent_background": payload["formValues"]["transparent_background"] == true});
    for (id, _, choices) in CHOICES {
        let value = shared::typed(payload, id);
        chosen[id] = json!(if known(choices, &value) { &value } else { choices[0].0 });
    }
    let kind = shared::typed(payload, "visual_query");
    let mut body = chosen.clone();
    body["content"] = json!(content);
    if !kind.is_empty() {
        body["visual_query"] = json!(kind);
    }
    let request = Request::post(API, body).bearer(key).timeout(30);
    let answer = shared::fetch(request, "Napkin", &[key]).await.map_err(|f| explain(f).notice())?;
    let id = shared::plain(&answer["id"]);
    if id.is_empty() {
        return Err("Napkin did not accept the request. Try again later.".into());
    }
    *state = json!({
        "screen": "working",
        "id": id,
        "format": chosen["format"],
        "mode": chosen["color_mode"],
        "values": {"content": content, "visual_query": kind},
    });
    schedule(state, 1000);
    state["started"] = json!(Utc::now().timestamp_millis());
    // The request is running; not remembering the options is no reason to stop it.
    let _ = sdk::update_store(ctx, STORE, move |saved| {
        *saved = chosen;
        Ok(())
    })
    .await;
    Ok(working(state))
}

/// Napkin's own reasons for a refusal, in words that say what to do.
fn explain(mut failure: Failure) -> Failure {
    let said = shared::reason(&failure.body, &[]).unwrap_or_default().to_lowercase();
    match failure.status {
        402 | 403 if said.contains("credit") => {
            failure.text = "Your Napkin credits are used up. Add credits at app.napkin.ai.".into();
        }
        410 => failure.text = "Napkin no longer has this visual. Generate it again.".into(),
        429 => {
            if let Some(seconds) = failure.body["retry_after"].as_f64() {
                failure.text = format!("Napkin is limiting requests. Try again in {seconds:.0} s.");
            }
        }
        _ => {}
    }
    failure
}

// ---------------------------------------------------------------- waiting

fn schedule(state: &mut Value, wait: i64) {
    state["wait"] = json!(wait);
    state["next"] = json!(Utc::now().timestamp_millis() + wait);
}

fn working(state: &mut Value) -> Value {
    let mut view = View::default();
    view.action("Check Now", "check", Value::Null);
    view.action("Stop Waiting", "form", Value::Null);
    let text = "# Napkin is working on it\n\nThis usually takes less than a minute. The result opens here by itself.";
    let mut root = shared::detail(text.into(), vec![]);
    root["props"]["isLoading"] = json!(true);
    view.finish(state, TITLE, root)
}

fn stopped(state: &mut Value, title: &str, reason: &str, wait: bool) -> Value {
    state["screen"] = json!("stopped");
    let mut view = View::default();
    if wait {
        view.action("Keep Waiting", "wait", Value::Null);
    }
    view.action("Back to the Text", "form", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let root = shared::detail(format!("# {title}\n\n{}", ui::escape_markdown(reason)), vec![]);
    view.finish(state, TITLE, root)
}

async fn check(ctx: &ExtensionContext, payload: &Value, state: &mut Value, key: &str) -> CoreResult {
    let address = format!("{API}/{}/status", sdk::encode_component(ui::text(state, "id")));
    let waited = Utc::now().timestamp_millis() - state["started"].as_i64().unwrap_or_default();
    let late = waited > PATIENCE;
    match shared::fetch(Request::get(address).bearer(key), "Napkin", &[key]).await.map_err(explain) {
        Ok(answer) => match ui::text(&answer, "status") {
            "completed" => return collect(ctx, payload, state, key, &answer).await,
            "failed" => {
                let reason = shared::reason(&answer["error"], &[key]).unwrap_or_else(|| "Napkin gave no reason.".into());
                return Ok(stopped(state, "The visual was not created", &reason, false));
            }
            _ if late => return Ok(stopped(state, "This takes longer than usual", "Napkin is still working.", true)),
            _ => {}
        },
        // A short loss of connection should not throw away a visual that was paid for.
        Err(failure) if matches!(failure.status, 0 | 429 | 500..=599) && !late => {}
        Err(failure) => {
            let again = !matches!(failure.status, 404 | 410);
            return Ok(stopped(state, "Napkin did not answer as expected", &failure.text, again));
        }
    }
    let wait = state["wait"].as_i64().unwrap_or(1000);
    schedule(state, (wait * 3 / 2).min(10_000));
    Ok(sdk::unchanged())
}

// ---------------------------------------------------------------- the result

fn extension(state: &Value) -> &'static str {
    match ui::text(state, "format") {
        "svg" => "svg",
        "ppt" => "pptx",
        _ => "png",
    }
}

fn fits(extension: &str, bytes: &[u8]) -> bool {
    match extension {
        "png" => bytes.starts_with(b"\x89PNG"),
        "pptx" => bytes.starts_with(b"PK"),
        _ => bytes.iter().find(|b| !b.is_ascii_whitespace() && !matches!(b, 0xef | 0xbb | 0xbf)) == Some(&b'<'),
    }
}

/// The key goes to Napkin only, whatever address an answer contains.
fn at_napkin(address: &str) -> bool {
    let host = url::Url::parse(address).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    host == "napkin.ai" || host.ends_with(".napkin.ai")
}

fn file_name(mode: &str, index: usize) -> String {
    match (mode, index) {
        ("both", 0) => "light".into(),
        ("both", 1) => "dark".into(),
        ("light" | "dark", 0) => mode.into(),
        _ => format!("{}", index + 1),
    }
}

async fn collect(ctx: &ExtensionContext, payload: &Value, state: &mut Value, key: &str, answer: &Value) -> CoreResult {
    let kind = extension(state);
    let mode = if kind == "pptx" { String::new() } else { ui::text(state, "mode").to_owned() };
    let mut files = vec![];
    for (index, file) in shared::list(&answer["generated_files"]).iter().take(MOST_FILES).enumerate() {
        let address = ui::text(file, "url");
        let mut request = Request::get(address).limit(FILE_LIMIT).timeout(60).follow();
        if at_napkin(address) {
            request = request.bearer(key);
        }
        let bytes = match shared::call(request, "Napkin", &[key]).await.map_err(explain) {
            Ok(reply) if fits(kind, &reply.body) => reply.body,
            Ok(_) => return Ok(stopped(state, "The file could not be read", "Napkin sent something else than expected.", true)),
            Err(failure) => return Ok(stopped(state, "The file could not be loaded", &failure.text, true)),
        };
        let name = file_name(&mode, index);
        // Not an `Err`: the view would then go on asking for the same file.
        match shared::save_new(ctx.paths.temp_dir.clone(), format!("napkin-{name}"), kind, bytes).await {
            Ok(path) => files.push(json!({"name": name, "path": path})),
            Err(reason) => return Ok(stopped(state, "The file could not be saved", &reason, true)),
        }
    }
    if files.is_empty() {
        return Ok(stopped(state, "The visual was not created", "Napkin finished without a file.", false));
    }
    state["screen"] = json!("result");
    state["files"] = json!(files);
    if kind == "pptx" {
        return match store(payload, state, 0).await {
            Ok(path) => {
                state["saved"] = json!(path);
                Ok(shared::with_toast(result(state).await, true, "PowerPoint file saved"))
            }
            Err(reason) => Ok(shared::with_toast(result(state).await, false, &reason)),
        };
    }
    Ok(shared::with_toast(result(state).await, true, "Your visual is ready"))
}

fn title_case(name: &str) -> String {
    match name {
        "light" => "Light".into(),
        "dark" => "Dark".into(),
        number => number.into(),
    }
}

async fn result(state: &mut Value) -> Value {
    let kind = extension(state);
    let files = shared::list(&state["files"]).to_vec();
    let saved = ui::text(state, "saved").to_owned();
    let several = files.len() > 1;
    let mut view = View::default();
    let mut parts = vec![];
    let mut room = PREVIEW_LIMIT;
    for (index, file) in files.iter().enumerate() {
        let name = title_case(ui::text(file, "name"));
        let label = |verb: &str| match (kind, several) {
            ("pptx", false) => format!("{verb} PowerPoint File"),
            (_, false) => format!("{verb} Image"),
            _ => format!("{verb} {name} Image"),
        };
        let save = view.action(&label("Save"), "save", json!([index]));
        if index == 0 {
            shared::shortcut(&mut view, &save, "s", &["cmd"]);
        }
        if several {
            parts.push(format!("## {name}"));
        }
        if kind == "pptx" {
            parts.push("# Your slides are ready".to_owned());
            continue;
        }
        let copy = view.action(&label("Copy"), "copy-file", index as u64);
        if index == 0 {
            shared::shortcut(&mut view, &copy, "c", &["cmd", "shift"]);
        }
        let bytes = tokio::fs::read(ui::text(file, "path")).await.unwrap_or_default();
        if bytes.is_empty() || bytes.len() > room {
            parts.push("This picture is too large for a preview. Save or copy it to see it.".into());
        } else {
            room -= bytes.len();
            let mime = if kind == "svg" { "image/svg+xml" } else { "image/png" };
            parts.push(format!("![](data:{mime};base64,{})", STANDARD.encode(bytes)));
        }
    }
    if several {
        let all: Vec<usize> = (0..files.len()).collect();
        view.action("Save All Images", "save", json!(all));
    }
    if !saved.is_empty() {
        view.action("Show Saved File", "reveal", saved.as_str());
        parts.push(format!("Saved as {}", ui::escape_markdown(&saved)));
    }
    view.action("Create Another Visual", "new", Value::Null);
    view.action("Change the Text", "form", Value::Null);
    view.finish(state, "Your Visual", shared::detail(parts.join("\n\n"), vec![]))
}

fn folder(payload: &Value) -> Result<PathBuf, String> {
    let chosen = shared::pref(payload, "savePath");
    if chosen.is_empty() {
        return shared::downloads();
    }
    Some(PathBuf::from(&chosen)).filter(|path| path.is_dir()).ok_or_else(|| {
        "The save folder from the extension settings does not exist. Choose another one there.".into()
    })
}

/// Copies a downloaded file into the user's folder.
async fn store(payload: &Value, state: &Value, index: usize) -> Result<String, String> {
    let file = &state["files"][index];
    let bytes = tokio::fs::read(ui::text(file, "path")).await.map_err(|_| "The picture is no longer there. Generate it again.")?;
    let stamp = crate::clock::Now::read().local().format("%Y%m%d-%H%M%S").to_string();
    let name = match extension(state) {
        "pptx" => format!("napkin-visual-{stamp}"),
        _ => format!("napkin-visual-{}-{stamp}", ui::text(file, "name")),
    };
    shared::save_new(folder(payload)?, name, extension(state), bytes).await
}

async fn save(payload: &Value, state: &mut Value, indexes: &Value) -> CoreResult {
    let mut count = 0;
    for index in shared::list(indexes).iter().filter_map(Value::as_u64) {
        let path = store(payload, state, index as usize).await?;
        state["saved"] = json!(path);
        count += 1;
    }
    let text = if count == 1 { "File saved".to_owned() } else { format!("{count} files saved") };
    Ok(shared::with_toast(result(state).await, true, &text))
}

async fn copy(ctx: &ExtensionContext, state: &Value, index: usize) -> CoreResult {
    let path = ui::text(&state["files"][index], "path").to_owned();
    if !Path::new(&path).is_file() {
        return Err("The picture is no longer there. Generate it again.".into());
    }
    let reply = if extension(state) == "png" {
        ctx.host("host.clipboard.writeImage", json!({"path": path})).await
    } else {
        // The clipboard refers to the file, so it has to outlive this session.
        let kept = ctx.paths.data_dir.join("copied");
        let bytes = tokio::fs::read(&path).await.map_err(|_| "The picture could not be read")?;
        let _ = tokio::fs::remove_dir_all(&kept).await;
        let copied = shared::save_new(kept, "napkin-visual".into(), "svg", bytes).await?;
        ctx.host("host.clipboard.writeFiles", json!({"paths": [copied]})).await
    };
    reply.and_then(|reply| ui::checked(reply, "")).map_err(|_| "Tezbar could not copy the picture")?;
    Ok(ui::hud("Image copied"))
}

/// Deletes the downloads of this session. Saved and copied files are separate.
fn forget_files(state: &mut Value) {
    for file in shared::list(&state["files"]) {
        let _ = std::fs::remove_file(ui::text(file, "path"));
    }
    if let Some(state) = state.as_object_mut() {
        state.remove("files");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_stays_with_napkin() {
        assert!(at_napkin("https://api.napkin.ai/v1/file/1") && at_napkin("https://napkin.ai/x"));
        for other in ["https://napkin.ai.example.com/x", "https://evilnapkin.ai/x", "https://example.com/napkin.ai", "", "x"] {
            assert!(!at_napkin(other), "{other}");
        }
    }

    #[test]
    fn files_are_checked_before_they_are_used() {
        assert!(fits("png", b"\x89PNG\r\n") && fits("pptx", b"PK\x03\x04") && fits("svg", b"\xef\xbb\xbf \n<svg/>"));
        assert!(!fits("png", b"<html>") && !fits("svg", b"") && !fits("pptx", b""));
    }

    #[test]
    fn refusals_say_what_to_do() {
        let given = |status: u16, body: Value| {
            explain(Failure { text: "other".into(), status, unsure: false, body }).text
        };
        assert!(given(403, json!({"message": "Not enough CREDITS"})).contains("credits are used up"));
        assert_eq!(given(403, json!({"message": "blocked"})), "other");
        assert_eq!(given(429, json!({"retry_after": 7})), "Napkin is limiting requests. Try again in 7 s.");
        assert_eq!(given(500, Value::Null), "other");
    }

    #[test]
    fn names_follow_the_color_mode() {
        assert_eq!([file_name("both", 0), file_name("both", 1), file_name("both", 2)], ["light", "dark", "3"]);
        assert_eq!([file_name("dark", 0), file_name("dark", 1), file_name("", 0)], ["dark", "2", "1"]);
    }
}
