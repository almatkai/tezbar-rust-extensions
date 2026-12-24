//! Pele: draws Mermaid diagrams on this computer.
mod draw;

use crate::shared::{self, Fact};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const DOCS: &str = "https://pele.run/";
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const DRAW_TIME: Duration = Duration::from_secs(90);
const PREFIX: &str = "pele-";

const THEMES: [(&str, &str); 5] =
    [("auto", "Match the System"), ("light", "Light"), ("dark", "Dark"), ("flexoki-light", "Flexoki Light"), ("flexoki-dark", "Flexoki Dark")];
const SCALES: [(&str, &str); 4] = [("1", "1×"), ("2", "2×"), ("3", "3×"), ("4", "4×")];

const EXAMPLES: [(&str, &str); 4] = [
    ("Flowchart", "flowchart TD\n  Idea[Write down the idea] --> Size{Small enough?}\n  Size -->|Yes| Build[Build it]\n  Size -->|No| Split[Split it up]\n  Split --> Size\n  Build --> Show([Show someone])"),
    ("Sequence", "sequenceDiagram\n  actor Reader\n  participant App\n  participant Library\n  Reader->>App: Search for a title\n  App->>Library: Look up the title\n  Library-->>App: Three copies\n  App-->>Reader: Ready to pick up"),
    ("Class", "classDiagram\n  class Recipe {\n    +String name\n    +int servings\n    +scale(factor)\n  }\n  class Ingredient {\n    +String name\n    +float grams\n  }\n  Recipe --> Ingredient : needs"),
    ("Pie Chart", "pie title An afternoon in the garden\n  \"Digging\" : 40\n  \"Planting\" : 25\n  \"Watering\" : 15\n  \"Sitting in the sun\" : 20"),
];

fn known<'a>(list: &[(&'a str, &str)], value: &str, otherwise: &'a str) -> &'a str {
    list.iter().map(|(id, _)| *id).find(|id| *id == value).unwrap_or(otherwise)
}

/// Whether a value looks like the system asked for dark windows.
fn says_dark(output: &str) -> bool {
    if cfg!(windows) {
        output.split_whitespace().last() == Some("0x0")
    } else {
        output.trim() == "Dark"
    }
}

/// Extensions are not told about the theme of the app, so the system decides.
async fn system_is_dark() -> bool {
    if cfg!(feature = "fixture-network") {
        return false;
    }
    let (program, arguments): (_, &[&str]) = if cfg!(windows) {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
        ("reg", &["query", key, "/v", "AppsUseLightTheme"])
    } else {
        ("/usr/bin/defaults", &["read", "-g", "AppleInterfaceStyle"])
    };
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).stdin(std::process::Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(3), command.output()).await;
    output.is_ok_and(|output| output.is_ok_and(|output| output.status.success() && says_dark(&String::from_utf8_lossy(&output.stdout))))
}

fn previews(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("previews")
}

/// Deletes drawings that were made more than a week ago.
fn clean(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_str().is_some_and(|name| name.starts_with(PREFIX)) && entry.file_type().is_ok_and(|kind| kind.is_dir());
        let old = entry.metadata().and_then(|data| data.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > WEEK));
        if ours && old {
            // A drawing that is still open somewhere goes next time.
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Draws with a deep stack: nested diagrams are drawn by nested calls.
async fn draw(code: String, theme: &'static str, scale: f32, transparent: bool) -> Result<draw::Drawing, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let work = move || {
        let _ = send.send(draw::draw(&code, theme, scale, transparent));
    };
    std::thread::Builder::new().stack_size(32 * 1024 * 1024).spawn(work).map_err(|_| "The diagram could not be drawn")?;
    match tokio::time::timeout(DRAW_TIME, receive).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("This diagram cannot be drawn. Try a simpler one.".into()),
        Err(_) => Err("Drawing took too long. Try a smaller diagram.".into()),
    }
}

/// Draws `state` and keeps the files; `state.drawing` then describes them.
async fn make(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let code = draw::extract(ui::text(state, "source"))?;
    if code.is_empty() {
        return Err("Write or paste Mermaid code first.".into());
    }
    let theme = match known(&THEMES, ui::text(state, "theme"), "auto") {
        "auto" if system_is_dark().await => "dark",
        "auto" => "light",
        theme => theme,
    };
    let scale = known(&SCALES, ui::text(state, "scale"), "2").parse().unwrap_or(2.0);
    let drawing = draw(code.clone(), theme, scale, state["transparent"] == true).await?;
    let root = previews(ctx);
    let (kind, width, height, reduced) = (drawing.kind, drawing.width, drawing.height, drawing.reduced);
    let save = move || -> std::io::Result<String> {
        fs::create_dir_all(&root)?;
        clean(&root);
        let folder = tempfile::Builder::new().prefix(PREFIX).tempdir_in(&root)?;
        fs::write(folder.path().join("diagram.svg"), &drawing.svg)?;
        fs::write(folder.path().join("diagram.png"), &drawing.png)?;
        fs::write(folder.path().join("preview.png"), &drawing.preview)?;
        let kept = folder.keep();
        Ok(kept.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
    };
    let name = tokio::task::spawn_blocking(save).await.ok().and_then(Result::ok).ok_or("The drawing could not be stored")?;
    state["source"] = json!(code);
    state["drawing"] = json!({"name": name, "kind": kind, "width": width, "height": height, "reduced": reduced, "theme": theme});
    Ok(())
}

/// A file of the current drawing.
fn file(ctx: &ExtensionContext, state: &Value, name: &str) -> Result<PathBuf, String> {
    let folder = state["drawing"]["name"].as_str().filter(|n| n.starts_with(PREFIX) && !n.contains(['/', '\\', '.'])).ok_or("Draw the diagram first")?;
    let path = previews(ctx).join(folder).join(name);
    if path.is_file() { Ok(path) } else { Err("The drawing is no longer stored. Edit the diagram and preview it again.".into()) }
}

fn save_folder(payload: &Value) -> Result<PathBuf, String> {
    let chosen = ui::text(&payload["preferences"], "saveFolder").trim();
    if chosen.is_empty() {
        return dirs::download_dir().map(|folder| folder.join("Pele")).ok_or_else(|| "Choose a save folder in the settings".into());
    }
    let path = match chosen.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            dirs::home_dir().ok_or("The home folder was not found")?.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(chosen),
    };
    if path.is_absolute() { Ok(path) } else { Err("The save folder in the settings has to be a full path".into()) }
}

/// Writes a new file and never replaces one.
fn save(folder: &Path, stem: &str, extension: &str, data: &[u8]) -> Result<PathBuf, String> {
    let failed = |_| "The save folder cannot be written. Choose another one in the settings.".to_owned();
    fs::create_dir_all(folder).map_err(failed)?;
    for n in 1..1000 {
        let name = if n == 1 { format!("{stem}.{extension}") } else { format!("{stem} ({n}).{extension}") };
        let path = folder.join(name);
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(data) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(failed(error));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed(error)),
        }
    }
    Err("The save folder has too many files with this name".into())
}

// ---- Views --------------------------------------------------------------------------------------

/// A new value for a field needs a new field id, or the app keeps what was typed.
fn field(state: &Value, name: &str) -> String {
    format!("{name}~{}", state["form"])
}

fn renew(state: &mut Value) {
    state["form"] = json!(state["form"].as_u64().unwrap_or(0) + 1);
}

/// Takes over what the form holds. A field that was not sent keeps its last value.
fn submitted(state: &mut Value, payload: &Value) {
    for name in ["source", "theme", "scale", "transparent"] {
        let value = payload["formValues"][field(state, name)].clone();
        let fits = if name == "transparent" { value.is_boolean() } else { value.as_str().is_some_and(|text| text.len() < 400_000) };
        if fits {
            state[name] = value;
        }
    }
}

fn form(state: &mut Value, problem: Option<&str>) -> Value {
    let mut view = View::default();
    let mut ids = vec![view.submit("Preview Diagram", "preview", Value::Null), view.action("Use Clipboard", "clipboard", Value::Null)];
    for (n, (name, _)) in EXAMPLES.iter().enumerate() {
        ids.push(view.action(&format!("Load Example: {name}"), "example", n));
    }
    ids.push(view.action("Open Pele Documentation", "open", DOCS));
    let mut source = json!({
        "id": field(state, "source"), "title": "Mermaid Code", "placeholder": "flowchart TD\n  Start --> Finish", "value": state["source"].as_str().unwrap_or_default(),
    });
    if let Some(problem) = problem {
        source["error"] = json!(ui::clean_line(problem, 500));
    }
    let choice = |name: &str, title: &str, list: &[(&str, &str)], value: &str| {
        let items = list.iter().map(|(id, title)| ui::node("Form.Dropdown.Item", json!({"value": id, "title": title}), vec![])).collect();
        ui::node("Form.Dropdown", json!({"id": field(state, name), "title": title, "value": value}), items)
    };
    let mut fields = vec![
        ui::node("Form.TextArea", source, vec![]),
        choice("theme", "Theme", &THEMES, known(&THEMES, ui::text(state, "theme"), "auto")),
        choice("scale", "PNG Resolution", &SCALES, known(&SCALES, ui::text(state, "scale"), "2")),
        ui::node("Form.Checkbox", json!({"id": field(state, "transparent"), "label": "Transparent background", "value": state["transparent"] == true}), vec![]),
    ];
    if let Some(problem) = problem {
        fields.insert(0, ui::node("Form.Description", json!({"text": ui::clean_line(problem, 500)}), vec![]));
    }
    shared::finish(view, state, "Create Diagram", ui::node("Form", json!({"navigationTitle": "Create Diagram", "actionIds": ids}), fields))
}

async fn preview(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let path = file(ctx, state, "preview.png")?;
    let image = tokio::fs::read(path).await.map_err(|_| "The drawing could not be read")?;
    let drawing = state["drawing"].clone();
    let mut view = View::default();
    let mut ids = vec![];
    for (title, verb, data) in [
        ("Copy Image", "copy-image", ""),
        ("Edit Diagram", "edit", ""),
        ("Save PNG", "save", "png"),
        ("Save SVG", "save", "svg"),
        ("Open Full Size", "show", "diagram.png"),
        ("Open SVG", "show", "diagram.svg"),
        ("Copy SVG Code", "copy-svg", ""),
        ("Copy Mermaid Code", "copy-source", ""),
    ] {
        ids.push(view.action(title, verb, data));
    }
    if state["saved"].is_string() {
        ids.push(view.action("Show Saved File", "reveal", Value::Null));
    }
    ids.push(view.action("Open Pele Documentation", "open", DOCS));
    let theme = THEMES.iter().find(|(id, _)| drawing["theme"] == *id).map_or("", |(_, title)| title);
    let size = format!("{} × {} pixels{}", drawing["width"], drawing["height"], if drawing["reduced"] == true { " (largest possible)" } else { "" });
    let facts = vec![
        Fact::Label("Diagram", ui::text(&drawing, "kind").to_owned()),
        Fact::Label("Theme", theme.to_owned()),
        Fact::Label("Background", if state["transparent"] == true { "Transparent" } else { "Filled" }.to_owned()),
        Fact::Label("PNG", size),
        Fact::Label("SVG", "Text saved as shapes".to_owned()),
    ];
    let root = shared::detail(&format!("![Diagram](data:image/png;base64,{})", STANDARD.encode(image)), facts, &ids);
    Ok(shared::finish(view, state, "Diagram", root))
}

/// Draws and shows the diagram, or returns to the form with the reason.
async fn attempt(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["saved"] = Value::Null;
    match make(ctx, state).await {
        Ok(()) => preview(ctx, state).await,
        Err(reason) => {
            state["drawing"] = Value::Null;
            Ok(form(state, Some(&reason)))
        }
    }
}

/// Opens on the diagram that is selected or copied, otherwise on the form.
async fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    *state = json!({
        "form": 0, "source": "", "theme": known(&THEMES, ui::text(preferences, "theme"), "auto"), "scale": known(&SCALES, ui::text(preferences, "scale"), "2"),
        "transparent": preferences["transparent"] == true,
    });
    let mut problem = None;
    for selection in [true, false] {
        let text = if selection { shared::selected_text(ctx).await } else { shared::clipboard_text(ctx).await };
        match text.map(|text| draw::extract(&text)) {
            Some(Ok(code)) if draw::recognised(&code) => {
                state["source"] = json!(code);
                return attempt(ctx, state).await;
            }
            // Only a text that names Mermaid is worth a message.
            Some(Err(reason)) if problem.is_none() && reason.contains("Mermaid") => problem = Some(reason),
            _ => {}
        }
    }
    Ok(form(state, problem.as_deref()))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    static CACHE: std::sync::Once = std::sync::Once::new();
    // The drawing library keeps a copy of the font it measures with. It belongs in our folder.
    CACHE.call_once(|| std::env::set_var("XDG_CACHE_HOME", ctx.paths.data_dir.join("fonts")));
    if op == shared::RUN {
        return start(ctx, payload, state).await;
    }
    let Some((verb, data)) = ui::route(state, payload).filter(|_| op == shared::ACTION) else { return Ok(sdk::unchanged()) };
    if let Some(done) = shared::common(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "preview" => {
            submitted(state, payload);
            attempt(ctx, state).await
        }
        "clipboard" => {
            submitted(state, payload);
            let text = shared::clipboard_text(ctx).await.ok_or("The clipboard has no text")?;
            state["source"] = json!(draw::extract(&text)?);
            renew(state);
            Ok(form(state, None))
        }
        "example" => {
            submitted(state, payload);
            let (_, code) = data.as_u64().and_then(|n| EXAMPLES.get(n as usize)).ok_or("Unknown example")?;
            state["source"] = json!(code);
            renew(state);
            Ok(form(state, None))
        }
        "edit" => {
            renew(state);
            Ok(form(state, None))
        }
        "copy-image" => {
            let path = file(ctx, state, "diagram.png")?;
            ui::checked(ctx.host("host.clipboard.writeImage", json!({"path": path})).await?, "Tezbar could not copy the image")?;
            Ok(ui::hud("Image copied"))
        }
        "copy-svg" => {
            let path = file(ctx, state, "diagram.svg")?;
            let text = tokio::fs::read_to_string(path).await.map_err(|_| "The drawing could not be read")?;
            ui::copy_text(ctx, &text, "SVG code copied").await
        }
        "copy-source" => ui::copy_text(ctx, ui::text(state, "source"), "Mermaid code copied").await,
        "show" => {
            let path = file(ctx, state, data.as_str().filter(|name| *name == "diagram.svg").unwrap_or("diagram.png"))?;
            ui::checked(ctx.host("host.shell.open", json!({"target": path})).await?, "Tezbar could not open the drawing")?;
            Ok(sdk::unchanged())
        }
        "save" => {
            let extension = if data == "svg" { "svg" } else { "png" };
            let (from, folder) = (file(ctx, state, &format!("diagram.{extension}"))?, save_folder(payload)?);
            let stem = chrono::Local::now().format("Diagram %Y-%m-%d %H.%M.%S").to_string();
            let write = move || save(&folder, &stem, extension, &fs::read(from).map_err(|_| "The drawing could not be read")?);
            let path = tokio::task::spawn_blocking(write).await.map_err(|_| "The drawing could not be saved")??;
            state["saved"] = json!(path);
            Ok(shared::with_notice(preview(ctx, state).await?, &format!("Saved to {}", path.display()), true))
        }
        "reveal" => {
            ui::checked(ctx.host("host.shell.reveal", json!({"path": state["saved"]})).await?, "Tezbar could not show the file")?;
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examples_can_be_drawn() {
        for (name, code) in EXAMPLES {
            assert!(draw::draw(code, "light", 1.0, false).is_ok(), "{name}");
        }
    }

    #[test]
    fn saving_never_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let target = folder.path().join("новая 😀");
        let names: Vec<_> = (0..3).map(|n| save(&target, "a", "png", &[n]).unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.png", "a (2).png", "a (3).png"]);
        assert_eq!(fs::read(target.join("a.png")).unwrap(), [0]);
        assert!(save(&target.join("a.png"), "a", "png", &[]).is_err());
    }

    #[test]
    fn save_folders_are_checked() {
        let folder = |text: &str| save_folder(&json!({"preferences": {"saveFolder": text}}));
        assert!(folder("Pictures").is_err());
        assert_eq!(folder("~/Pele").ok(), dirs::home_dir().map(|home| home.join("Pele")));
        assert!(folder("~someone").is_err());
    }

    #[test]
    fn only_old_drawings_are_deleted() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("pele-new")).unwrap();
        clean(root.path());
        assert!(root.path().join("pele-new").is_dir());
        clean(&root.path().join("missing"));
    }

    #[test]
    fn the_system_answer_is_read() {
        if cfg!(windows) {
            assert!(says_dark("    AppsUseLightTheme    REG_DWORD    0x0\r\n\r\n") && !says_dark("AppsUseLightTheme REG_DWORD 0x1"));
        } else {
            assert!(says_dark("Dark\n") && !says_dark(""));
        }
    }
}
