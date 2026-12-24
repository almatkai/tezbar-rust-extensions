//! Small helpers shared by the ten extensions of this lane.
use serde_json::{json, Value};
use std::{
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Action ids that stay the same when a view is rendered again. A streaming answer replaces
/// the view several times a second, and a click on "Stop" must still find its target.
fn stable(verb: &str, data: &Value) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    verb.hash(&mut hasher);
    data.to_string().hash(&mut hasher);
    format!("{verb}-{:016x}", hasher.finish())
}

pub trait Panel {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String;
    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String;
    fn shortcut(&mut self, id: &str, key: &str, shift: bool);
    fn danger(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String;

    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("action", title, verb, data.into())
    }

    /// An action that sends the current form values.
    fn send(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("submit-form", title, verb, data.into())
    }
}

impl Panel for View {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String {
        let data = data.into();
        let id = stable(verb, &data);
        self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        id
    }

    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String {
        let id = stable(verb, &data);
        if !self.actions.iter().any(|a| a["id"] == id.as_str()) {
            self.actions.push(json!({"kind": kind, "id": id, "title": title}));
            self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        }
        id
    }

    fn danger(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        let id = self.act(title, verb, data);
        if let Some(action) = self.actions.iter_mut().find(|a| a["id"] == id.as_str()) {
            action["style"] = json!("destructive");
        }
        id
    }

    fn shortcut(&mut self, id: &str, key: &str, shift: bool) {
        let mut modifiers = vec![if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }];
        if shift {
            modifiers.push("shift");
        }
        if let Some(action) = self.actions.iter_mut().find(|a| a["id"] == id) {
            action["shortcut"] = json!({"modifiers": modifiers, "key": key});
        }
    }
}

/// A search-bar dropdown of `(value, title)`.
pub fn dropdown(view: &mut View, tooltip: &str, selected: &str, verb: &str, options: &[(String, String)]) -> Value {
    let id = view.hook(verb, Value::Null);
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": id}), rows)
}

/// A dropdown field of a form.
pub fn choice(id: &str, title: &str, chosen: &str, options: &[(String, String)]) -> Value {
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": chosen}), rows)
}

pub fn pairs(options: &[(&str, &str)]) -> Vec<(String, String)> {
    options.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

/// A full-screen message, for example a failure with a way out.
pub fn message(view: View, state: &mut Value, title: &str, body: &str, actions: Vec<String>) -> Value {
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    view.finish(state, title, root)
}

/// A failure with Refresh and the settings.
pub fn trouble(state: &mut Value, title: &str, body: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Refresh", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    message(view, state, title, body, actions)
}

/// Something has to be set first.
pub fn setup(state: &mut Value, title: &str, body: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Open Settings", "settings", Value::Null), view.act("Refresh", "refresh", Value::Null)];
    message(view, state, title, body, actions)
}

/// Adds a status-bar line to a view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": text, "message": ""}]);
    reply
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

/// Actions that mean the same everywhere: `settings`, `open` (a web address) and `copy` (a text).
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "settings" => settings(ctx).await,
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        _ => return None,
    })
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, body: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": body,
        "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Cuts at a character boundary and marks the cut.
pub fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let end = (0..=bytes).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// A code block that text containing backticks cannot close.
pub fn fenced(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{text}\n{fence}")
}

/// The text of a form field, or of a dropdown callback with the name `value`.
pub fn field<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["formValues"], name)
}

pub fn argument(payload: &Value, name: &str) -> String {
    ui::text(&payload["argumentValues"], name).trim().to_owned()
}

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

/// The home folder as Node programs see it, which is where these tools keep their files.
pub fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from).or_else(dirs::home_dir)
}

/// The folders of `PATH`. An app started from the Dock does not get the `PATH` of the shell, so on
/// a Mac the usual folders for command line programs follow.
pub fn search_path() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if cfg!(unix) && !cfg!(feature = "fixture-network") {
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        folders.extend(home().into_iter().flat_map(|home| [".local/bin", ".bun/bin", ".volta/bin"].map(|folder| home.join(folder))));
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// A program on `PATH`, with the endings Windows adds.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    search_path()
        .into_iter()
        .flat_map(|folder| endings.iter().map(move |ending| folder.join(format!("{name}{ending}"))))
        .find(|file| file.is_file())
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{:x}-{:x}-{:x}", now_ms(), std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// A metadata line. Lists use other node names than a full Detail.
#[derive(Clone, Copy)]
pub enum Place {
    Detail,
    List,
}

impl Place {
    fn prefix(self) -> &'static str {
        match self {
            Place::Detail => "Detail.Metadata",
            Place::List => "List.Item.Detail.Metadata",
        }
    }

    pub fn label(self, title: &str, text: &str) -> Value {
        ui::node(&format!("{}.Label", self.prefix()), json!({"title": title, "text": text}), vec![])
    }

    pub fn separator(self) -> Value {
        ui::node(&format!("{}.Separator", self.prefix()), json!({}), vec![])
    }

    pub fn link(self, title: &str, text: &str, target: &str) -> Value {
        ui::node(&format!("{}.Link", self.prefix()), json!({"title": title, "text": text, "target": target}), vec![])
    }

    pub fn tags(self, title: &str, tags: &[(String, &str)]) -> Value {
        let kind = format!("{}.TagList.Item", self.prefix());
        let rows = tags.iter().map(|(text, color)| ui::node(&kind, json!({"text": text, "color": color}), vec![])).collect();
        ui::node(&format!("{}.TagList", self.prefix()), json!({"title": title}), rows)
    }

    pub fn metadata(self, lines: Vec<Value>) -> Value {
        ui::node(self.prefix(), json!({}), lines)
    }
}

/// The right-hand side of a list row.
pub fn beside(markdown: &str, lines: Vec<Value>) -> Value {
    let mut detail = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !lines.is_empty() {
        detail["metadata"] = Place::List.metadata(lines);
    }
    detail
}

/// `1234567` as `1,234,567`.
pub fn grouped(number: f64) -> String {
    let digits = format!("{:.0}", number.abs().min(1e15));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if number < 0.0 && digits != "0" { format!("-{out}") } else { out }
}

/// `1234567` as `1.2M`.
pub fn compact(number: f64) -> String {
    let steps = [(1e9, "B"), (1e6, "M"), (1e3, "K")];
    match steps.iter().find(|(size, _)| number.abs() >= *size) {
        Some((size, unit)) => format!("{}{unit}", trimmed(number / size, 1)),
        None => trimmed(number, 1),
    }
}

/// A number with at most `digits` decimals and no zeros at the end.
pub fn trimmed(number: f64, digits: usize) -> String {
    let text = format!("{number:.digits$}");
    if !text.contains('.') {
        return text;
    }
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `3m ago`, for times in milliseconds.
pub fn ago(at: i64, now: i64) -> String {
    let seconds = (now - at).max(0) / 1000;
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86_400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_a_new_render_and_never_repeat() {
        let render = || {
            let mut view = View::default();
            let first = view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 8);
            assert_eq!(view.actions.len(), 2);
            first
        };
        assert_eq!(render(), render());
        assert_ne!(new_id(), new_id());
    }

    #[test]
    fn a_hook_and_a_button_can_share_a_verb() {
        let mut view = View::default();
        let hook = view.hook("back", Value::Null);
        assert_eq!(view.act("Back", "back", Value::Null), hook);
        assert_eq!(view.actions.len(), 1);
    }

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(clip("Привет", 5), "Пр…");
        assert_eq!(clip("👋👋", 3), "…");
        assert_eq!(clip("", 0), "");
        assert!(fenced("a ```` b").starts_with("`````\n"));
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!((grouped(1_234_567.0), grouped(12.0), grouped(-1000.0)), ("1,234,567".into(), "12".into(), "-1,000".into()));
        assert_eq!((compact(1_250_000.0), compact(999.0), compact(1500.0)), ("1.2M".into(), "999".into(), "1.5K".into()));
        assert_eq!((trimmed(100.0, 0), trimmed(0.30, 2), trimmed(2.0, 2)), ("100".into(), "0.3".into(), "2".into()));
        assert_eq!((ago(0, 59_000), ago(0, 7_200_000)), ("just now".into(), "2h ago".into()));
    }
}
