//! Slack Status: the status and paused notifications of one or more workspaces.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    secrets,
};
use chrono::{DateTime, Duration, Local, Utc};
use reqwest::Method;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const VAULT: &str = "workspaces";
const STORE: &str = "settings";
const NEW_APP: &str = "https://api.slack.com/apps?new_app=1";
const EMOJI: &str = "https://raw.githubusercontent.com/iamcal/emoji-data/master/emoji.json";
/// How long notifications stay paused with a status that has no end.
const LONG_PAUSE: i64 = 720;
const DURATIONS: [(i64, &str); 9] = [
    (0, "Do Not Clear"), (15, "15 Minutes"), (30, "30 Minutes"), (45, "45 Minutes"), (60, "1 Hour"), (90, "1.5 Hours"), (120, "2 Hours"),
    (180, "3 Hours"), (300, "5 Hours"),
];
const COMMON: &[(&str, &str)] = &[
    ("technologist", "🧑‍💻"), ("spiral_calendar_pad", "🗓️"), ("hamburger", "🍔"), ("coffee", "☕"), ("walking", "🚶"), ("house", "🏠"),
    ("house_with_garden", "🏡"), ("palm_tree", "🌴"), ("face_with_thermometer", "🤒"), ("speech_balloon", "💬"), ("no_entry", "⛔"),
    ("bus", "🚌"), ("headphones", "🎧"), ("dart", "🎯"), ("telephone_receiver", "📞"), ("calendar", "📆"), ("airplane", "✈️"), ("zzz", "💤"),
];

/// What a new Slack app needs, for the page on which Slack creates apps.
fn manifest() -> String {
    let scopes = ["emoji:read", "users.profile:write", "users.profile:read", "dnd:write", "dnd:read"];
    let manifest = json!({"display_information": {"name": "Tezbar Status"}, "oauth_config": {"scopes": {"user": scopes}}});
    serde_json::to_string_pretty(&manifest).unwrap_or_default()
}

fn default_presets() -> Value {
    let preset = |id: &str, text: &str, emoji: &str, minutes: i64, pause: bool| json!({"id": id, "text": text, "emoji": emoji, "minutes": minutes, "pause": pause});
    json!([
        preset("focus", "Focus Mode", ":technologist:", 120, true),
        preset("meeting", "In a Meeting", ":spiral_calendar_pad:", 30, false),
        preset("eating", "Eating", ":hamburger:", 60, false),
        preset("break", "Coffee Break", ":coffee:", 15, false),
        preset("afk", "AFK", ":walking:", 0, false),
    ])
}

fn presets(store: &Value) -> Vec<Value> {
    if store["presets"].is_array() { kit::array(&store["presets"]).to_vec() } else { kit::array(&default_presets()).to_vec() }
}

/// Slack writes three signs of a text the way HTML does.
fn plain(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn lasting(minutes: i64) -> String {
    DURATIONS.iter().find(|(length, _)| *length == minutes).map_or_else(|| format!("{minutes} Minutes"), |(_, name)| (*name).to_owned())
}

/// `:code:` from what was typed: a code with or without colons, or the character itself.
fn emoji_code(raw: &str, map: &Map<String, Value>) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let code = raw.trim_matches(':').to_lowercase();
    let valid = code.len() <= 100 && !code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '\'' | ':'));
    if valid && code.chars().any(|c| c.is_ascii_alphanumeric()) {
        return Ok(format!(":{code}:"));
    }
    // The same character may come with or without the mark for a coloured picture.
    let plain = |text: &str| text.replace('\u{FE0F}', "");
    let common = COMMON.iter().find(|(_, sign)| plain(sign) == plain(raw)).map(|(name, _)| (*name).to_owned());
    common
        .or_else(|| map.iter().find(|(_, sign)| sign.as_str().is_some_and(|sign| plain(sign) == plain(raw))).map(|(name, _)| name.clone()))
        .map(|name| format!(":{name}:"))
        .ok_or_else(|| "Write one emoji, or its Slack code such as :coffee:".into())
}

fn glyph(code: &str, map: &Map<String, Value>) -> Option<String> {
    let name = code.trim_matches(':').split("::").next().unwrap_or_default();
    COMMON.iter().find(|(known, _)| *known == name).map(|(_, sign)| (*sign).to_owned()).or_else(|| map.get(name)?.as_str().map(str::to_owned))
}

/// Slack's names of the emoji, taken from the public table that Slack's own names come from.
fn compact(table: &Value) -> Map<String, Value> {
    let mut map = Map::new();
    for entry in kit::array(table) {
        let sign: Option<String> = text(entry, "unified").split('-').map(|code| u32::from_str_radix(code, 16).ok().and_then(char::from_u32)).collect();
        let Some(sign) = sign.filter(|sign| !sign.is_empty()) else { continue };
        for name in kit::array(&entry["short_names"]).iter().filter_map(Value::as_str) {
            map.insert(name.to_owned(), json!(sign));
        }
    }
    map
}

async fn emoji_table(ctx: &ExtensionContext) -> Map<String, Value> {
    let saved = sdk::read_store(ctx, "emoji").await.unwrap_or_default();
    if let Some(map) = saved["map"].as_object().filter(|map| !map.is_empty()) {
        return map.clone();
    }
    let reply = Request::get(EMOJI).limit(8 * 1024 * 1024).timeout(6).json().await.unwrap_or_default();
    let map = compact(&reply);
    if !map.is_empty() {
        let kept = map.clone();
        // Without the copy the table is loaded again next time.
        let _ = kit::remember(ctx, "emoji", "map", Value::Object(kept)).await;
    }
    map
}

#[derive(Clone)]
struct Workspace {
    id: String,
    name: String,
    token: String,
}

fn refusal(code: &str) -> Fault {
    match code {
        "invalid_auth" | "not_authed" | "token_revoked" | "token_expired" | "account_inactive" => {
            Fault::setup("Not Signed In", "Slack does not accept this token any more. Create a new one and enter it again.", Some(("Open Slack Apps", "https://api.slack.com/apps")))
        }
        "missing_scope" | "not_allowed_token_type" => {
            Fault::titled("Missing Permission", "The Slack app of this token may not do this. Add the user scopes users.profile:read, users.profile:write, dnd:read and dnd:write, install the app again and use the new token.")
        }
        "ratelimited" => Fault::titled("Too Many Requests", "Slack limits how often it can be asked. Wait a minute, then try again."),
        "profile_status_set_failed_not_valid_emoji" => Fault::titled("Unknown Emoji", "Slack does not know this emoji."),
        "profile_status_set_failed_not_emoji_syntax" => Fault::titled("Unknown Emoji", "Write the emoji as a Slack code such as :coffee:."),
        "too_long" => Fault::titled("Text Too Long", "A Slack status has at most 100 characters."),
        code => Fault::titled("Slack Refused", format!("Slack answered: {}", kit::title_case(&ui::clean_line(code, 100)).to_lowercase())),
    }
}

/// Boxed, because a failure is much larger than an answer.
type Refusal = Box<Fault>;

fn answer(reply: tezbar_port_kit::web::Reply) -> Result<Value, Refusal> {
    let value = kit::judge(reply, "Slack").map_err(Box::new)?;
    if value["ok"] == true {
        return Ok(value);
    }
    Err(Box::new(refusal(text(&value, "error"))))
}

async fn ask(token: &str, method: &str) -> Result<Value, Refusal> {
    let url = format!("https://slack.com/api/{method}");
    let reply = kit::read(|| Request::get(&url).bearer(token)).await.map_err(|error| Box::new(error.into()))?;
    answer(reply)
}

async fn tell(token: &str, method: &str, body: Body) -> Result<Value, Refusal> {
    let request = Request::new(Method::POST, format!("https://slack.com/api/{method}")).bearer(token).body(body);
    answer(kit::write(request).await.map_err(|error| Box::new(error.into()))?)
}

#[derive(Clone)]
struct Status {
    text: String,
    emoji: String,
    minutes: i64,
    pause: bool,
}

impl Status {
    fn from(value: &Value) -> Self {
        Self {
            text: text(value, "text").to_owned(),
            emoji: text(value, "emoji").to_owned(),
            minutes: value["minutes"].as_i64().unwrap_or(0).clamp(0, 10_000),
            pause: value["pause"] == true,
        }
    }

    /// Sends the status. The text returned tells what did not work beside it.
    async fn send(&self, token: &str) -> Result<Option<String>, Fault> {
        let until = if self.minutes > 0 { (Utc::now() + Duration::minutes(self.minutes)).timestamp() } else { 0 };
        let profile = json!({"profile": {"status_text": self.text, "status_emoji": self.emoji, "status_expiration": until}});
        tell(token, "users.profile.set", Body::Json(profile)).await.map_err(|fault| *fault)?;
        if !self.pause {
            return Ok(None);
        }
        let minutes = if self.minutes > 0 { self.minutes } else { LONG_PAUSE };
        let result = tell(token, "dnd.setSnooze", Body::Form(vec![("num_minutes".into(), minutes.to_string())])).await;
        Ok(result.err().map(|fault| format!("notifications were not paused ({})", fault.message)))
    }
}

async fn clear(token: &str) -> Result<Option<String>, Fault> {
    let status = Status { text: String::new(), emoji: String::new(), minutes: 0, pause: false };
    status.send(token).await?;
    match ask(token, "dnd.info").await {
        Ok(info) if info["snooze_enabled"] == true => {
            let result = tell(token, "dnd.endSnooze", Body::Form(vec![])).await;
            Ok(result.err().map(|fault| format!("notifications are still paused ({})", fault.message)))
        }
        _ => Ok(None),
    }
}

/// What a language model answered, as far as it is usable.
fn suggestion(raw: &str) -> Option<Value> {
    let (from, to) = (raw.find('{')?, raw.rfind('}')?);
    let value: Value = serde_json::from_str(raw.get(from..=to)?).ok()?;
    let words: String = ui::clean_line(text(&value, "text"), 1000).chars().take(100).collect();
    let wanted = value["minutes"].as_i64().unwrap_or(0).max(0);
    let minutes = DURATIONS.iter().map(|(length, _)| *length).min_by_key(|length| length.abs_diff(wanted)).unwrap_or(0);
    (!words.is_empty()).then(|| json!({"text": words, "emoji": ui::clean_line(text(&value, "emoji"), 100), "minutes": minutes.to_string()}))
}

struct Slack<'a>(&'a Value);

impl Slack<'_> {
    async fn workspaces(&self, ctx: &ExtensionContext) -> Result<Vec<Workspace>, Fault> {
        let mut all = vec![];
        let token = text(self.0, "accessToken").trim();
        if !token.is_empty() {
            all.push(Workspace { id: "primary".into(), name: "Workspace From the Settings".into(), token: token.into() });
        }
        let saved = secrets::load(ctx, VAULT).await?;
        all.extend(kit::array(&saved["list"]).iter().map(|one| Workspace { id: text(one, "id").into(), name: text(one, "name").into(), token: text(one, "token").into() }));
        Ok(all)
    }

    async fn enabled(&self, ctx: &ExtensionContext) -> Result<Vec<Workspace>, Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        let mut all = self.workspaces(ctx).await?;
        let off = |one: &Workspace| kit::array(&store["disabled"]).iter().any(|id| *id == one.id.as_str());
        if !all.iter().all(off) {
            all.retain(|one| !off(one));
        }
        Ok(all)
    }

    async fn load_home(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let workspaces = self.enabled(ctx).await?;
        screen["setup"] = json!(workspaces.is_empty());
        if workspaces.is_empty() {
            return Ok(());
        }
        let results = kit::fan_out(workspaces, 4, |one| async move {
            let result = async {
                let name = if one.id == "primary" { ask(&one.token, "auth.test").await?["team"].as_str().map(str::to_owned) } else { None };
                let profile = ask(&one.token, "users.profile.get").await?;
                let pause = ask(&one.token, "dnd.info").await.unwrap_or_default();
                Ok::<_, Refusal>((name, profile, pause))
            }
            .await;
            (one, result)
        })
        .await;
        if results.iter().all(|(_, result)| result.is_err()) {
            if let Some((_, Err(fault))) = results.into_iter().next() {
                return Err(*fault);
            }
            return Err("Slack could not be asked. Try again.".into());
        }
        let now = Utc::now().timestamp();
        let rows: Vec<Value> = results
            .into_iter()
            .map(|(one, result)| match result {
                Ok((name, profile, pause)) => {
                    let profile = &profile["profile"];
                    let paused = pause["snooze_enabled"] == true && pause["snooze_endtime"].as_i64().is_some_and(|end| end > now);
                    json!({
                        "id": one.id, "name": name.unwrap_or(one.name), "text": plain(text(profile, "status_text")), "emoji": profile["status_emoji"],
                        "until": profile["status_expiration"], "paused": if paused { pause["snooze_endtime"].clone() } else { Value::Null },
                    })
                }
                Err(fault) => json!({"id": one.id, "name": one.name, "error": fault.message}),
            })
            .collect();
        let presets = presets(&sdk::read_store(ctx, STORE).await?);
        let codes: Vec<String> = rows.iter().chain(&presets).map(|entry| text(entry, "emoji").to_owned()).filter(|code| !code.is_empty()).collect();
        let known = codes.iter().all(|code| glyph(code, &Map::new()).is_some());
        let map = if known { Map::new() } else { emoji_table(ctx).await };
        screen["glyphs"] = codes.into_iter().filter_map(|code| glyph(&code, &map).map(|sign| (code, json!(sign)))).collect::<Map<_, _>>().into();
        (screen["rows"], screen["presets"]) = (json!(rows), json!(presets));
        Ok(())
    }

    /// Does the same in every workspace that is switched on.
    async fn everywhere(&self, ctx: &ExtensionContext, status: Option<Status>, title: &str) -> Result<(String, String), Fault> {
        let workspaces = self.enabled(ctx).await?;
        if workspaces.is_empty() {
            return Err(Fault::setup("Connect Slack", "Enter a Slack token in the settings first.", None));
        }
        let several = workspaces.len() > 1;
        let results = kit::fan_out(workspaces, 4, |one| {
            let status = status.clone();
            async move {
                let result = match &status {
                    Some(status) => status.send(&one.token).await,
                    None => clear(&one.token).await,
                };
                (one.name, result)
            }
        })
        .await;
        let all_failed = results.iter().all(|(_, result)| result.is_err());
        let mut notes = vec![];
        for (name, result) in results {
            let note = match result {
                Err(fault) if all_failed && !several => return Err(fault),
                Err(fault) => format!("not changed: {}", fault.message),
                Ok(Some(note)) => note,
                Ok(None) => continue,
            };
            notes.push(if several { format!("{name}: {note}") } else { ui::clean_line(&note, 500) });
        }
        if all_failed {
            return Err(Fault::titled("Status Not Changed", notes.join("\n")));
        }
        Ok((if notes.is_empty() { title.to_owned() } else { format!("{title}, With Problems") }, notes.join("\n")))
    }

    async fn read_status(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<Status, Fault> {
        let form = &payload["formValues"];
        let words = ui::clean_line(text(form, "text"), 2000);
        if words.is_empty() || words.chars().count() > 100 {
            return Err(kit::invalid(screen, payload, &[("text", "Write a status of 1 to 100 characters".into())]));
        }
        let raw = text(form, "emoji");
        let map = if raw.is_ascii() { Map::new() } else { emoji_table(ctx).await };
        let emoji = emoji_code(raw, &map).map_err(|error| kit::invalid(screen, payload, &[("emoji", error)]))?;
        kit::typed(screen, payload);
        let minutes = text(form, "minutes").parse::<i64>().unwrap_or(0).clamp(0, 10_000);
        Ok(Status { text: words, emoji, minutes, pause: form["pause"] == true })
    }

    async fn add_workspace(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let token = text(&payload["formValues"], "tokenSecret").trim().to_owned();
        if !token.starts_with("xoxp-") || token.len() > 500 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(kit::invalid(screen, payload, &[("tokenSecret", "A user token starts with xoxp-".into())]));
        }
        let who = ask(&token, "auth.test").await.map_err(|fault| *fault)?;
        let (id, name) = (text(&who, "team_id").to_owned(), ui::clean_line(text(&who, "team"), 200));
        if id.is_empty() {
            return Err("Slack did not tell which workspace this is. Try again.".into());
        }
        let primary = text(self.0, "accessToken").trim();
        let same = !primary.is_empty() && (primary == token || ask(primary, "auth.test").await.is_ok_and(|who| who["team_id"] == id.as_str()));
        if same {
            return Err(Fault::titled("Already Connected", format!("{name} is the workspace from the settings.")));
        }
        let entry = json!({"id": id, "name": name, "token": token});
        secrets::update(ctx, VAULT, move |vault| {
            // A new token for a known workspace replaces the old one.
            let mut list = kit::array(&vault["list"]).to_vec();
            list.retain(|one| one["id"] != entry["id"]);
            list.push(entry);
            *vault = json!({"list": list});
            Ok(())
        })
        .await?;
        Ok(After::Done("Workspace Added".into(), name))
    }

    fn draw_home(&self, screen: &Value, view: &mut View) -> Page {
        if screen["setup"] == true {
            let settings = view.action("Open Settings", "settings", Value::Null);
            let create = view.action("Copy App Manifest and Open Slack", "create", Value::Null);
            let refresh = kit::refresh(view);
            let markdown = "# Connect Slack\n\n1. Choose **Copy App Manifest and Open Slack**. On the page, choose *From a manifest*, your workspace, and paste the manifest.\n2. Install the app to your workspace.\n3. Open *OAuth & Permissions* and copy the **User OAuth Token**. It starts with `xoxp-`.\n4. Enter it as the access token in the settings of this extension.";
            return Page::new("Connect Slack", kit::detail(markdown, &[], vec![settings, create, refresh]));
        }
        let shared = [
            view.action("Set Custom Status", "push", json!({"kind": "status"})),
            view.action("Write Status With AI", "push", json!({"kind": "ai"})),
            view.action("Create Preset", "push", json!({"kind": "preset"})),
            view.action("Manage Workspaces", "push", json!({"kind": "workspaces"})),
            kit::refresh(view),
            view.action("Open Settings", "settings", Value::Null),
        ];
        let picture = |code: &str| {
            let sign = screen["glyphs"][code].as_str().filter(|sign| sign.chars().count() <= 4);
            json!(sign.unwrap_or("💬"))
        };
        let clock = |value: &Value| value.as_i64().filter(|at| *at > 0).and_then(|at| DateTime::from_timestamp(at, 0)).map(|at| {
            let at = at.with_timezone(&Local);
            at.format(if at.date_naive() == Local::now().date_naive() { "%H:%M" } else { "%Y-%m-%d %H:%M" }).to_string()
        });
        let mut current = vec![];
        for row in kit::array(&screen["rows"]) {
            let mut actions = vec![];
            let words = text(row, "text");
            let set = !words.is_empty() || !text(row, "emoji").is_empty();
            if set || row["paused"].is_i64() {
                actions.push(view.action("Clear Status", "clear", Value::Null));
            }
            actions.extend_from_slice(&shared);
            let failed = row["error"].as_str();
            let title = failed.unwrap_or(if set { if words.is_empty() { text(row, "emoji") } else { words } } else { "No Status" });
            let mut accessories = vec![kit::note(clock(&row["until"]).map(|at| format!("until {at}")).unwrap_or_default())];
            if let Some(end) = clock(&row["paused"]) {
                accessories.push(kit::tag(format!("Paused until {end}"), "orange"));
            }
            let icon = if failed.is_some() { kit::icon("warning", "red") } else { picture(text(row, "emoji")) };
            current.push(Row { id: text(row, "id"), title, subtitle: text(row, "name"), icon, accessories, actions, ..Row::default() }.build());
        }
        let mut choices = vec![];
        for preset in kit::array(&screen["presets"]) {
            let mut actions = vec![
                view.action("Set Status", "set", preset.clone()),
                view.action("Set Status for…", "push", json!({"kind": "duration", "preset": preset})),
                view.action("Edit Preset", "push", json!({"kind": "preset", "preset": preset})),
                kit::danger(view, "Delete Preset", "delete", preset.clone()),
            ];
            actions.extend_from_slice(&shared);
            let mut accessories = vec![kit::note(lasting(preset["minutes"].as_i64().unwrap_or(0)))];
            if preset["pause"] == true {
                accessories.push(kit::tag("Pauses Notifications", "orange"));
            }
            let id = format!("preset-{}", text(preset, "id"));
            choices.push(Row { id: &id, title: text(preset, "text"), icon: picture(text(preset, "emoji")), accessories, actions, ..Row::default() }.build());
        }
        let more = [("status", "Set Custom Status", "✏️"), ("ai", "Write Status With AI", "✨"), ("preset", "Create Preset", "➕"), ("workspaces", "Manage Workspaces", "🏢")];
        let more = more.iter().zip(&shared).map(|((id, title, icon), action)| Row { id, title, icon: json!(icon), actions: vec![action.clone()], ..Row::default() }.build()).collect();
        let children = vec![ui::section("Current Status", current), ui::section("Presets", choices), ui::section("More", more)];
        Page::new("Slack Status", kit::list(children, json!({"searchBarPlaceholder": "Filter presets"})))
    }
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (kind, old) = (text(screen, "kind"), &screen["preset"]);
    let (title, button) = match kind {
        "status" => ("Set Custom Status", "Set Status"),
        _ if old.is_object() => ("Edit Preset", "Save Preset"),
        _ => ("Create Preset", "Create Preset"),
    };
    let submit = view.submit(button, if kind == "status" { "custom" } else { "save" }, Value::Null);
    let options: Vec<Value> = DURATIONS.iter().map(|(minutes, name)| json!([minutes.to_string(), name])).collect();
    let fields = vec![
        kit::field("TextField", "text", "Status", screen, json!(text(old, "text")), json!({"placeholder": "Up to 100 characters", "required": true})),
        kit::field("TextField", "emoji", "Emoji", screen, json!(text(old, "emoji")), json!({"placeholder": ":coffee: or ☕"})),
        kit::field("Dropdown", "minutes", "Clear After", screen, json!(old["minutes"].as_i64().unwrap_or(0).to_string()), json!({"options": options})),
        kit::field("Checkbox", "pause", "Notifications", screen, json!(old["pause"] == true), json!({"label": "Pause notifications"})),
    ];
    Page::new(title, kit::form(fields, vec![submit]))
}

fn draw_durations(screen: &Value, view: &mut View) -> Page {
    let rows = DURATIONS
        .iter()
        .map(|(minutes, name)| {
            let mut preset = screen["preset"].clone();
            preset["minutes"] = json!(minutes);
            let actions = vec![view.action("Set Status", "set-back", preset)];
            Row { id: &minutes.to_string(), title: name, icon: kit::icon("clock", "blue"), actions, ..Row::default() }.build()
        })
        .collect();
    Page::new(format!("{} for…", text(&screen["preset"], "text")), kit::list(rows, json!({"searchBarPlaceholder": "How long"})))
}

fn draw_workspaces(screen: &Value, view: &mut View) -> Page {
    let add = view.action("Add Workspace", "push", json!({"kind": "add"}));
    let settings = view.action("Open Settings", "settings", Value::Null);
    let mut rows = vec![];
    for one in kit::array(&screen["list"]) {
        let on = one["on"] == true;
        let mut actions = vec![view.action(if on { "Skip This Workspace" } else { "Use This Workspace" }, "toggle", one.clone()), add.clone()];
        if one["id"] == "primary" {
            actions.push(settings.clone());
        } else {
            actions.push(kit::danger(view, "Remove Workspace", "remove", one.clone()));
        }
        let state = if on { kit::tag("In Use", "green") } else { kit::tag("Skipped", "secondary") };
        let icon = if on { kit::icon("checkmark", "green") } else { kit::icon("circle", "secondary") };
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), icon, accessories: vec![state], actions, ..Row::default() }.build());
    }
    rows.push(Row { id: "add", title: "Add Workspace", icon: kit::icon("plus", "blue"), actions: vec![add], ..Row::default() }.build());
    Page::new("Workspaces", kit::list(rows, json!({"searchBarPlaceholder": "Filter workspaces"})))
}

impl App for Slack<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "home"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "home" => self.load_home(ctx, screen).await,
            "workspaces" => {
                let on: Vec<String> = self.enabled(ctx).await?.into_iter().map(|one| one.id).collect();
                let all = self.workspaces(ctx).await?;
                screen["list"] = all.iter().map(|one| json!({"id": one.id, "name": one.name, "on": on.contains(&one.id)})).collect();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "status" | "preset" => draw_form(screen, view),
            "duration" => draw_durations(screen, view),
            "workspaces" => draw_workspaces(screen, view),
            "add" => {
                let submit = view.submit("Add Workspace", "add", Value::Null);
                let create = view.action("Copy App Manifest and Open Slack", "create", Value::Null);
                let fields = vec![
                    kit::field("PasswordField", "tokenSecret", "User Token", screen, json!(""), json!({"placeholder": "xoxp-…", "required": true})),
                    kit::describe("", "Create a Slack app in the other workspace and copy its User OAuth Token. Tezbar keeps it encrypted on this computer."),
                ];
                Page::new("Add Workspace", kit::form(fields, vec![submit, create]))
            }
            "ai" => {
                let submit = view.submit("Write Status", "write", Value::Null);
                let fields = vec![kit::field("TextField", "about", "What Are You Doing?", screen, json!(""), json!({"placeholder": "Lunch with a client until two", "required": true}))];
                Page::new("Write Status With AI", kit::form(fields, vec![submit]))
            }
            _ => self.draw_home(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "set" => {
                let (title, message) = self.everywhere(ctx, Some(Status::from(&data)), "Status Set").await?;
                Ok(After::Changed(title, message))
            }
            "set-back" => {
                let (title, message) = self.everywhere(ctx, Some(Status::from(&data)), "Status Set").await?;
                Ok(After::Done(title, message))
            }
            "custom" => {
                let status = self.read_status(ctx, payload, screen).await?;
                let (title, message) = self.everywhere(ctx, Some(status), "Status Set").await?;
                Ok(After::Done(title, message))
            }
            "clear" => {
                let (title, message) = self.everywhere(ctx, None, "Status Cleared").await?;
                Ok(After::Changed(title, message))
            }
            "save" => {
                let status = self.read_status(ctx, payload, screen).await?;
                let old = text(&screen["preset"], "id").to_owned();
                let id = if old.is_empty() { kit::random_hex(8)? } else { old };
                let name = status.text.clone();
                let preset = json!({"id": id, "text": status.text, "emoji": status.emoji, "minutes": status.minutes, "pause": status.pause});
                kit::change(ctx, STORE, move |store| {
                    let mut list = presets(store);
                    let full = list.len() >= 100;
                    match list.iter_mut().find(|one| one["id"] == preset["id"]) {
                        Some(one) => *one = preset,
                        None if full => return Err("There are already 100 presets".into()),
                        None => list.push(preset),
                    }
                    store["presets"] = json!(list);
                    Ok(())
                })
                .await?;
                Ok(After::Done("Preset Saved".into(), name))
            }
            "delete" => {
                let name = text(&data, "text").to_owned();
                if !kit::confirm(ctx, "Delete Preset?", &format!("“{name}” is removed from your presets."), "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, move |store| {
                    let mut list = presets(store);
                    list.retain(|one| one["id"] != data["id"]);
                    store["presets"] = json!(list);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Preset Deleted".into(), name))
            }
            "toggle" => {
                let on = kit::array(&screen["list"]).iter().filter(|one| one["on"] == true).count();
                if data["on"] == true && on < 2 {
                    return Err(Fault::titled("One Must Stay", "At least one workspace has to be in use."));
                }
                let off: Vec<Value> = kit::array(&screen["list"]).iter().filter(|one| (one["on"] == true) == (one["id"] == data["id"])).map(|one| one["id"].clone()).collect();
                kit::remember(ctx, STORE, "disabled", json!(off)).await?;
                Ok(After::Changed(if data["on"] == true { "Workspace Skipped" } else { "Workspace in Use" }.into(), kit::show(&data["name"])))
            }
            "remove" => {
                let name = kit::show(&data["name"]);
                if !kit::confirm(ctx, "Remove Workspace?", &format!("Tezbar forgets the token of {name}. The Slack app stays in the workspace."), "Remove").await? {
                    return Ok(After::Stay);
                }
                secrets::update(ctx, VAULT, move |vault| {
                    let mut list = kit::array(&vault["list"]).to_vec();
                    list.retain(|one| one["id"] != data["id"]);
                    *vault = json!({"list": list});
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Workspace Removed".into(), name))
            }
            "add" => self.add_workspace(ctx, payload, screen).await,
            "create" => {
                ui::copy_text(ctx, &manifest(), "").await?;
                ui::open_url(ctx, NEW_APP).await?;
                Ok(After::Said("Manifest Copied".into(), "Paste it on the Slack page under “From a manifest”.".into()))
            }
            "write" => {
                let about = ui::clean_line(text(&payload["formValues"], "about"), 1000);
                if about.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("about", "Write a few words".into())]));
                }
                kit::typed(screen, payload);
                let prompt = format!(
                    "Write a short, friendly Slack status for this situation. The local time is {}. Answer with JSON only: \
                     {{\"text\": at most 60 characters without emoji, in the language of the situation, \"emoji\": one standard Slack emoji code such as \":coffee:\", \
                     \"minutes\": after how many minutes the status should be cleared, 0 if unknown}}.\n\nSituation: {about}",
                    Local::now().format("%A %H:%M"),
                );
                let reply = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {}})).await.map_err(|error| Fault::titled("No Answer From the AI", error))?;
                let words = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
                let values = suggestion(words).ok_or_else(|| Fault::titled("Unusable Answer", "The AI did not write a usable status. Try again with other words."))?;
                // The form is shown first: nothing is sent to Slack before the user has seen it.
                Ok(After::Push(json!({"kind": "status", "values": values})))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Slack(&payload["preferences"]), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_are_named_the_way_slack_does() {
        let table = json!([
            {"unified": "1F468-200D-1F4BB", "short_names": ["male-technologist"]}, {"unified": "2708-FE0F", "short_names": ["airplane", "plane"]},
            {"unified": "zz", "short_names": ["bad"]}, {"unified": "D800", "short_names": ["half"]}, {"short_names": ["none"]}, 3,
        ]);
        let map = compact(&table);
        assert_eq!(map.keys().collect::<Vec<_>>(), ["airplane", "male-technologist", "plane"]);
        assert_eq!(emoji_code("👨‍💻", &map).as_deref(), Ok(":male-technologist:"));
        assert_eq!(emoji_code("✈", &map).as_deref(), Ok(":airplane:"));
        for (raw, code) in [("", ""), (" Coffee ", ":coffee:"), (":+1:", ":+1:"), (":wave::skin-tone-3:", ":wave::skin-tone-3:"), ("☕", ":coffee:")] {
            assert_eq!(emoji_code(raw, &map).as_deref(), Ok(code), "{raw}");
        }
        for bad in ["::", "two words", "🦄", "привет"] {
            assert!(emoji_code(bad, &map).is_err(), "{bad}");
        }
        assert_eq!((glyph(":plane:", &map).as_deref(), glyph(":own:", &map)), (Some("✈\u{FE0F}"), None));
    }

    #[test]
    fn suggestions_are_checked() {
        let good = suggestion("Sure! ```json\n{\"text\": \"На обеде\", \"emoji\": \":hamburger:\", \"minutes\": 50}\n```").unwrap();
        assert_eq!(good, json!({"text": "На обеде", "emoji": ":hamburger:", "minutes": "45"}));
        for bad in ["", "no", "{", "}{", "{\"text\": 5}", "{\"text\": \" \"}"] {
            assert!(suggestion(bad).is_none(), "{bad}");
        }
        assert_eq!(suggestion(&format!("{{\"text\": \"{}\", \"minutes\": -9}}", "я".repeat(300))).unwrap()["text"].as_str().unwrap().chars().count(), 100);
    }

    #[test]
    fn presets_can_be_emptied() {
        assert_eq!(presets(&json!({})).len(), 5);
        assert!(presets(&json!({"presets": []})).is_empty()); assert_eq!(plain("a &amp;lt; b &lt;3"), "a &lt; b <3");
        assert_eq!((lasting(0), lasting(90), lasting(7)), ("Do Not Clear".into(), "1.5 Hours".into(), "7 Minutes".into()));
        assert!(refusal("something_new").message.ends_with("something new"));
        assert!(manifest().contains("users.profile:write"));
    }
}
