//! Helpers used by more than one extension of this lane.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Why a screen has nothing to show. `setup` adds Open Settings to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Trouble {
    pub title: String,
    pub message: String,
    pub setup: bool,
}

pub type Got<T> = Result<T, Trouble>;

/// The title of a failure whose message says everything.
const PLAIN: &str = "Could not load this";

impl Trouble {
    pub fn new(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), setup: false }
    }

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), setup: true }
    }

    pub fn line(&self) -> String {
        if self.title == PLAIN {
            return self.message.clone();
        }
        format!("{}. {}", self.title, self.message)
    }

    pub fn to_json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "setup": self.setup})
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            title: value["title"].as_str()?.into(),
            message: ui::text(value, "message").into(),
            setup: value["setup"] == true,
        })
    }
}

impl From<String> for Trouble {
    fn from(message: String) -> Self {
        Self::new(PLAIN, message)
    }
}

impl From<&str> for Trouble {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// A failed status that is not the service's own explanation. 401 and 403 lead to the settings.
pub fn refused(status: u16) -> Trouble {
    let reply = web::Reply { status, headers: Default::default(), body: vec![] };
    let message = reply.success().err().unwrap_or_default();
    match status {
        401 | 403 => Trouble::setup("Access was refused", message),
        _ => message.into(),
    }
}

pub fn pref<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["preferences"], name).trim()
}

pub fn flag(payload: &Value, name: &str) -> bool {
    payload["preferences"][name] == true
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Turns a failure into a notice. The app replaces an action's error text with a generic one,
/// and drops the effects of an `unchanged` reply, so a `no-view` message is what people see.
pub fn told(result: CoreResult) -> CoreResult {
    Ok(result.unwrap_or_else(|error| sdk::no_view(&error)))
}

pub async fn copy(ctx: &ExtensionContext, text: &str, notice: &str) -> CoreResult {
    ui::copy_text(ctx, text, notice).await?;
    Ok(sdk::no_view(notice))
}

/// The app has one settings page for all extensions; it cannot open a single extension's page.
pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"}),
        )
        .await?;
    Ok(reply == true || reply["confirmed"] == true || reply["response"] == 1)
}

pub async fn hide_window(ctx: &ExtensionContext) {
    // Only cosmetic: the command's own result matters, not whether the window went away.
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
}

pub async fn selected_text(ctx: &ExtensionContext) -> String {
    ctx.host("host.selection.read", json!({"kind": "text"})).await.map(plain).unwrap_or_default()
}

pub async fn clipboard_text(ctx: &ExtensionContext) -> Result<String, String> {
    ctx.host("host.clipboard.read", json!({"format": "text"})).await.map(plain)
}

fn plain(reply: Value) -> String {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().trim().to_owned()
}

/// A picture address that can stand inside `![](...)` without closing it.
pub fn picture(raw: &str) -> Option<String> {
    let link = web::safe_link(raw)?;
    (link.starts_with("https://") && !link.contains(['(', ')', ' ', '<', '>', '"'])).then_some(link)
}

pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// 999, 1.2K, 34K, 5.6M: always rounded down, so 999,999 never becomes "1000K".
pub fn compact(number: u64) -> String {
    for (size, unit) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        if number >= size {
            let tenths = number / (size / 10);
            return match (tenths / 10, tenths % 10) {
                (whole, tenth) if whole < 10 && tenth > 0 => format!("{whole}.{tenth}{unit}"),
                (whole, _) => format!("{whole}{unit}"),
            };
        }
    }
    number.to_string()
}

pub fn count(number: u64, one: &str, many: &str) -> String {
    format!("{} {}", thousands(number), if number == 1 { one } else { many })
}

pub fn ago(then: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (now - then).num_seconds();
    let (amount, unit) = match seconds {
        ..=59 => return "just now".into(),
        60..=3_599 => (seconds / 60, "minute"),
        3_600..=86_399 => (seconds / 3_600, "hour"),
        86_400..=2_591_999 => (seconds / 86_400, "day"),
        2_592_000..=31_535_999 => (seconds / 2_592_000, "month"),
        _ => (seconds / 31_536_000, "year"),
    };
    format!("{amount} {unit}{} ago", if amount == 1 { "" } else { "s" })
}

pub fn ago_text(rfc3339: &str, now: DateTime<Utc>) -> String {
    DateTime::parse_from_rfc3339(rfc3339).map(|then| ago(then.to_utc(), now)).unwrap_or_default()
}

pub fn day(rfc3339: &str) -> String {
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|then| then.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string())
        .unwrap_or_default()
}

/// Shortens to `max` characters, the last of which is then an ellipsis.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}\u{2026}", kept.trim_end())
}

/// Rows of a List or Grid in sections, each with its own heading.
pub fn group(kind: &str, title: &str, subtitle: &str, rows: Vec<Value>) -> Value {
    ui::node(&format!("{kind}.Section"), json!({"title": title, "subtitle": subtitle}), rows)
}

/// The common way to end a List or Grid: search handled here, Refresh always at hand.
pub struct Page<'a> {
    pub kind: &'a str,
    pub query: &'a str,
    pub hint: &'a str,
    pub back: bool,
    pub more: bool,
}

impl Page<'_> {
    pub fn root(&self, view: &mut ui::View, trouble: Option<&Trouble>, sections: Vec<Value>, nothing: (&str, &str)) -> Value {
        let mut ids = vec![];
        if trouble.is_some_and(|t| t.setup) {
            ids.push(view.action("Open Settings", "settings", Value::Null));
        }
        ids.push(view.action("Refresh", "refresh", Value::Null));
        let mut children: Vec<Value> =
            sections.into_iter().filter(|s| !list(&s["children"]).is_empty()).collect();
        if let Some(trouble) = trouble {
            // Rows that are already loaded stay; the reason then goes on top of them.
            if children.is_empty() {
                children.push(ui::empty(&format!("{}.EmptyView", self.kind), &trouble.title, &trouble.message, &ids));
            } else {
                let row = ui::node(
                    &format!("{}.Item", self.kind),
                    json!({"id": "trouble", "title": trouble.title, "subtitle": trouble.message,
                        "icon": "ExclamationMark", "content": "ExclamationMark", "actionIds": ids}),
                    vec![],
                );
                children.insert(0, group(self.kind, "Something went wrong", "", vec![row]));
            }
        } else if children.is_empty() {
            children.push(ui::empty(&format!("{}.EmptyView", self.kind), nothing.0, nothing.1, &ids));
        }
        let mut props = json!({
            "searchText": self.query,
            "searchBarPlaceholder": self.hint,
            "__hasServerSearch": true,
            "filtering": false,
            "actionIds": ids,
        });
        if self.back {
            props["backActionId"] = view.callback("back", Value::Null).into();
        }
        if self.more && trouble.is_none() {
            props["pagination"] = json!({"hasMore": true});
        }
        ui::node(self.kind, props, children)
    }
}

/// `view.finish` without the app's default half-second polling.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn label(prefix: &str, title: &str, text: impl Into<String>) -> Value {
    ui::node(
        &format!("{prefix}.Metadata.Label"),
        json!({"title": title, "text": text.into()}),
        vec![],
    )
}

/// One tray icon with the background lease that keeps this process, and so the icon, alive.
pub struct Tray {
    key: &'static str,
    shown: Option<Value>,
}

impl Tray {
    pub const fn new(key: &'static str) -> Self {
        Self { key, shown: None }
    }

    /// Asks the app to draw only when something changed.
    pub async fn show(&mut self, ctx: &ExtensionContext, title: &str, tooltip: &str, items: Vec<Value>) -> Result<(), String> {
        let spec = json!({
            "resourceId": self.key, "title": title, "tooltip": tooltip,
            "icon": "resources/icon.png", "items": items,
        });
        if self.shown.as_ref() == Some(&spec) {
            return Ok(());
        }
        ui::checked(ctx.host("host.tray.set", spec.clone()).await?, "Tezbar could not show the menu")?;
        self.shown = Some(spec);
        Ok(())
    }

    /// Keeps the extension running, also after Tezbar restarts. Without the lease the menu
    /// would freeze, so it is then taken away again.
    pub async fn retain(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let lease = ctx
            .host("host.background.retain", json!({"key": self.key, "durable": true, "data": {}}))
            .await;
        if lease.is_ok_and(|reply| reply["retained"] == true && reply["key"] == self.key) {
            return Ok(());
        }
        let _ = ctx.host("host.tray.remove", json!({"resourceId": self.key})).await;
        self.shown = None;
        Err("Tezbar could not keep the menu running. Try again.".into())
    }

    /// Gives the lease back first. If that fails the icon stays, so it can be tried again.
    pub async fn remove(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let reply = ctx.host("host.background.release", json!({"key": self.key})).await?;
        if reply["retained"] != false {
            return Err("Tezbar could not stop the menu. Try again.".into());
        }
        let reply = ctx.host("host.tray.remove", json!({"resourceId": self.key})).await?;
        ui::checked(reply, "Tezbar could not remove the menu. Try again.")?;
        self.shown = None;
        Ok(())
    }
}

/// Text for a menu entry: one line, short, and never empty.
pub fn menu_text(text: &str) -> String {
    let line = shorten(&ui::clean_line(text, 400), 70);
    if line.is_empty() { "-".into() } else { line }
}

/// Real waits in the app, short ones against the test server.
pub const fn wait(seconds: u64) -> Duration {
    if cfg!(feature = "fixture-network") {
        Duration::from_millis(60)
    } else {
        Duration::from_secs(seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        for (number, short, long) in [
            (0, "0", "0"),
            (999, "999", "999"),
            (1_000, "1K", "1,000"),
            (1_250, "1.2K", "1,250"),
            (34_900, "34K", "34,900"),
            (999_999, "999K", "999,999"),
            (5_600_000, "5.6M", "5,600,000"),
            (2_000_000_000, "2B", "2,000,000,000"),
        ] {
            assert_eq!(compact(number), short);
            assert_eq!(thousands(number), long);
        }
        compact(u64::MAX);
    }

    #[test]
    fn age_is_rounded_down_and_the_future_is_now() {
        let now: DateTime<Utc> = "2026-03-01T12:00:00Z".parse().unwrap();
        for (then, expected) in [
            ("2026-03-01T12:00:30Z", "just now"),
            ("2026-03-01T11:58:59Z", "1 minute ago"),
            ("2026-03-01T09:00:00Z", "3 hours ago"),
            ("2026-02-27T12:00:00Z", "2 days ago"),
            ("2025-12-01T12:00:00Z", "3 months ago"),
            ("2020-03-01T12:00:00Z", "6 years ago"),
            ("not a date", ""),
        ] {
            assert_eq!(ago_text(then, now), expected, "{then}");
        }
    }

    #[test]
    fn shortening_keeps_whole_characters() {
        assert_eq!(shorten("Кино", 4), "Кино");
        assert_eq!(shorten("Группа крови", 7), "Группа\u{2026}");
        assert_eq!(shorten("\u{1F3B5}\u{1F3B5}\u{1F3B5}", 2), "\u{1F3B5}\u{2026}");
        assert_eq!(shorten("", 0), "");
        assert_eq!(menu_text("a\nb"), "a b");
        assert_eq!(menu_text("\n"), "-");
    }

    #[test]
    fn pictures_cannot_break_out_of_markdown() {
        assert!(picture("https://i.ytimg.com/vi/a/hq.jpg").is_some());
        for bad in ["http://a.com/x.png", "https://a.com/x) [y](z", "javascript:1", ""] {
            assert!(picture(bad).is_none(), "{bad}");
        }
    }
}