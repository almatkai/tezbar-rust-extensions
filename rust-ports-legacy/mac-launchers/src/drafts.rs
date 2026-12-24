use crate::{
    checked, confirm, field, hide_window, list, node, pop_to_root, row, run_osascript, show_window,
    tag_picker_field, text, text_reply, toast, View, ACTION, REFRESH, RUN,
};
use chrono::{Local, TimeZone};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Mutex,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "create-draft-and-open",
    "create-draft-background",
    "open-new-draft",
    "create-draft-from-clipboard-and-open",
    "create-draft-from-clipboard-background",
    "create-draft-from-selection-and-open",
    "create-draft-from-selection-background",
    "open-drafts-dictate",
    "workspace-list",
    "action-runner-list",
    "drafts-list-options",
    "quicklink-helper",
    "quicklink-open-draft-creator",
    "capture",
    "find-drafts",
    "find-actions",
    "find-latest-actions",
    "find-workspace",
];

const STORE_NAME: &str = "drafts-store";
const DRAFTS_BUNDLE_ID: &str = "com.agiletortoise.Drafts-OSX";
const DRAFTS_DOWNLOAD_URL: &str = "https://getdrafts.com";
const RECENT_TAGS_MAX: usize = 10;
const COCOA_EPOCH_OFFSET_SECS: i64 = 978_307_200;
const FIND_PAGE_SIZE: usize = 40;
const FIND_PREVIEW_BYTES: usize = 8 * 1024;
const FIND_LABEL_BYTES: usize = 256;
const INLINE_FAVORITES: usize = 8;

#[derive(Default)]
pub struct DispatchFence {
    consumed: Mutex<HashMap<String, HashSet<String>>>,
}

struct Dispatch<'a> {
    fence: &'a DispatchFence,
    session: &'a str,
    action: &'a str,
}

impl DispatchFence {
    pub fn dispose(&self, session: &str) {
        self.consumed.lock().unwrap().remove(session);
    }

    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
        route: &Value,
    ) -> CoreResult {
        let dispatch = Dispatch {
            fence: self,
            session: text(payload, "sessionId"),
            action: text(payload, "actionId"),
        };
        if operation == ACTION {
            // The SDK has already checked the session and the adapter resolved this action
            // against its committed routes. Forget only IDs absent from that committed view.
            let mut sessions = self.consumed.lock().unwrap();
            if let Some(ids) = sessions.get_mut(dispatch.session) {
                ids.retain(|id| state["actions"].get(id).is_some());
                if ids.contains(dispatch.action) {
                    return Err("Action is no longer available".into());
                }
            }
        }
        let mut reply = handle(ctx, command, operation, payload, state, route, &dispatch).await?;
        if operation == ACTION
            && matches!(
                text(route, "verb"),
                "quicklink" | "run-favorite" | "run-direct"
            )
            && reply["mode"] == "unchanged"
        {
            let effects = reply.get_mut("effects").map(Value::take);
            reply = handle(
                ctx,
                command,
                REFRESH,
                payload,
                state,
                &Value::Null,
                &dispatch,
            )
            .await?;
            if let Some(effects) = effects {
                reply["effects"] = effects;
            }
        }
        Ok(reply)
    }
}

impl Dispatch<'_> {
    // Claim immediately before the first mutation. The SDK may roll back the view
    // on cancellation or error after the side effect was already accepted.
    fn claim(&self) -> Result<(), String> {
        if self.session.is_empty() || self.action.is_empty() {
            return Err("Drafts dispatch requires a session and action".into());
        }
        if !self
            .fence
            .consumed
            .lock()
            .unwrap()
            .entry(self.session.to_owned())
            .or_default()
            .insert(self.action.to_owned())
        {
            return Err("Action is no longer available".into());
        }
        Ok(())
    }
}

const QUICKLINK_DEFINITIONS: &[(&str, &str, &str)] = &[
    (
        "Create Draft",
        "create a draft",
        "drafts://x-callback-url/create?text={input}",
    ),
    (
        "Quick Search",
        "open the quicksearch in Drafts",
        "drafts://x-callback-url/quickSearch?query={input}",
    ),
    (
        "Search Drafts List",
        "search in the drafts list",
        "drafts://x-callback-url/search?query={input}",
    ),
    (
        "Search Actions List",
        "search in the Action list",
        "drafts://x-callback-url/actionSearch?query={input}",
    ),
    (
        "Capture Text",
        "capture text with Drafts capture window",
        "drafts://x-callback-url/capture?text={input}",
    ),
    (
        "Dictate to Drafts",
        "open the dictation window",
        "drafts://x-callback-url/dictate?",
    ),
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftsStore {
    #[serde(default)]
    recent_tags: Vec<String>,
    #[serde(default)]
    stored_workspaces: Vec<String>,
    #[serde(default)]
    stored_actions: Vec<StoredAction>,
    #[serde(default)]
    stored_drafts: Vec<StoredDraft>,
    #[serde(default)]
    db_consent: bool,
    #[serde(default)]
    favorite_drafts: Vec<String>,
    #[serde(default)]
    favorite_actions: HashMap<String, bool>,
    #[serde(default)]
    favorite_workspaces: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAction {
    action_name: String,
    requires_input: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredDraft {
    title: String,
    uuid: String,
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    prefer_prepend: bool,
}

#[derive(Clone, Debug)]
pub struct DraftRow {
    pub uuid: String,
    pub title: String,
    pub content: String,
    pub modified: f64,
    pub flagged: bool,
    pub open_url: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftActionRow {
    pub uuid: String,
    pub name: String,
    #[serde(default)]
    pub action_description: Option<String>,
    #[serde(default)]
    pub executed_at: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct WorkspaceRow {
    pub key: String,
    pub name: String,
}

async fn read_store(ctx: &ExtensionContext) -> Result<DraftsStore, String> {
    let raw = sdk::read_store(ctx, STORE_NAME).await?;
    Ok(serde_json::from_value(raw).unwrap_or_default())
}

async fn update_store<F, T>(ctx: &ExtensionContext, f: F) -> Result<(DraftsStore, T), String>
where
    F: FnOnce(&mut DraftsStore) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    sdk::update_store(ctx, STORE_NAME, move |raw| {
        let mut store: DraftsStore = serde_json::from_value(raw.clone()).unwrap_or_default();
        let res = f(&mut store)?;
        *raw = serde_json::to_value(&store).map_err(|e| e.to_string())?;
        let _ = tx.send((store, res));
        Ok(())
    })
    .await?;
    rx.recv()
        .map_err(|_| "Drafts store transaction failed".into())
}

fn merge_recent_tags(existing: &[String], added: &[String]) -> Vec<String> {
    let common: Vec<String> = existing
        .iter()
        .filter(|t| added.iter().any(|a| a == *t))
        .cloned()
        .collect();
    let new_uncommon: Vec<String> = added
        .iter()
        .filter(|t| !t.is_empty() && !common.contains(t))
        .cloned()
        .collect();
    let old_uncommon: Vec<String> = existing
        .iter()
        .filter(|t| !t.is_empty() && !common.contains(t))
        .cloned()
        .collect();
    common
        .into_iter()
        .chain(new_uncommon)
        .chain(old_uncommon)
        .take(RECENT_TAGS_MAX)
        .collect()
}

fn drafts_db_path() -> Result<PathBuf, String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        return std::env::var_os("TEZBAR_DRAFTS_DB_PATH")
            .map(PathBuf::from)
            .ok_or_else(|| "Missing synthetic Drafts database".into());
    }
    let home = std::env::var_os("HOME").ok_or("HOME is unavailable")?;
    Ok(PathBuf::from(home)
        .join("Library/Group Containers/GTFQ98J4YG.com.agiletortoise.Drafts/DraftStore.sqlite"))
}

pub fn format_cocoa_date(cocoa_secs: Option<f64>) -> String {
    let Some(secs) = cocoa_secs else {
        return "No Date".to_string();
    };
    if !secs.is_finite() {
        return "No Date".to_string();
    }
    let unix_secs = secs.round() as i64 + COCOA_EPOCH_OFFSET_SECS;
    match Local.timestamp_opt(unix_secs, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d at %H:%M").to_string(),
        None => "No Date".to_string(),
    }
}

pub fn query_drafts_from_db(db_path: &std::path::Path) -> Result<Vec<DraftRow>, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed to open Drafts database: {e}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT ZUUID, ZCONTENT, ZCHANGED_AT, ZFLAGGED \
             FROM ZMANAGEDDRAFT \
             WHERE ZFOLDER != 10000 \
             ORDER BY ZCHANGED_AT DESC",
        )
        .map_err(|e| format!("Failed to query Drafts: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            let uuid: String = row.get(0)?;
            let content: Option<String> = row.get(1)?;
            let modified: Option<f64> = row.get(2)?;
            let flagged: Option<i64> = row.get(3)?;
            Ok((
                uuid,
                content.unwrap_or_default(),
                modified.unwrap_or(0.0),
                flagged.unwrap_or(0) != 0,
            ))
        })
        .map_err(|e| format!("Failed to iterate Drafts: {e}"))?;

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in rows {
        let (uuid, content, modified, flagged) =
            item.map_err(|e| format!("Failed to read Draft row: {e}"))?;
        if !seen.insert(uuid.clone()) {
            continue;
        }
        let title = draft_title(&content).to_owned();
        let open_url = format!("drafts://open?uuid={}", sdk::encode_component(&uuid));
        out.push(DraftRow {
            uuid,
            title,
            content,
            modified,
            flagged,
            open_url,
        });
    }
    Ok(out)
}

fn draft_title(content: &str) -> &str {
    let first_line = content.lines().next().unwrap_or("");
    let trimmed_hashes = first_line.trim_start_matches('#');
    if trimmed_hashes.len() < first_line.len() {
        if let Some(title) = trimmed_hashes.strip_prefix(' ') {
            return title;
        }
    }
    first_line
}

fn read_draft_content(uuid: &str) -> Result<String, String> {
    let conn = Connection::open_with_flags(
        drafts_db_path()?,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed to open Drafts database: {e}"))?;
    conn.query_row(
        "SELECT COALESCE(ZCONTENT, '') FROM ZMANAGEDDRAFT
         WHERE ZUUID = ?1 AND ZFOLDER != 10000 ORDER BY ZCHANGED_AT DESC LIMIT 1",
        [uuid],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| format!("Failed to read Draft: {e}"))?
    .ok_or_else(|| "Draft is no longer available".into())
}

pub fn query_all_actions_from_db(db_path: &std::path::Path) -> Result<Vec<DraftActionRow>, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed to open Drafts database: {e}"))?;

    let mut stmt = conn
        .prepare("SELECT ZUUID, ZACTIONDATA FROM ZMANAGEDACTIONGROUP WHERE ZHIDDEN != 1")
        .map_err(|e| format!("Failed to query Drafts action groups: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            let uuid: String = row.get(0)?;
            let action_data: Option<String> = row.get(1)?;
            Ok((uuid, action_data.unwrap_or_default()))
        })
        .map_err(|e| format!("Failed to read action groups: {e}"))?;

    let mut seen_groups = HashSet::new();
    let mut out = Vec::new();
    for item in rows {
        let (group_uuid, raw_json) = item.map_err(|e| format!("Action group row error: {e}"))?;
        if !seen_groups.insert(group_uuid) {
            continue;
        }
        if let Ok(parsed) = serde_json::from_str::<Vec<DraftActionRow>>(&raw_json) {
            out.extend(parsed);
        }
    }
    Ok(out)
}

pub fn query_latest_actions_from_db(
    db_path: &std::path::Path,
) -> Result<Vec<DraftActionRow>, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed to open Drafts database: {e}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT name, uuid, executedAt FROM ( \
                SELECT ZACTION_NAME as name, ZACTION_UUID as uuid, ZEXECUTED_AT as executedAt, \
                       ROW_NUMBER() OVER (PARTITION BY ZACTION_UUID ORDER BY ZEXECUTED_AT DESC) as rn \
                FROM ZMANAGEDACTIONREQUEST WHERE ZHIDDEN != 1 \
            ) WHERE rn = 1 ORDER BY executedAt DESC",
        )
        .map_err(|e| format!("Failed to query latest actions: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            let name: Option<String> = row.get(0)?;
            let uuid: Option<String> = row.get(1)?;
            let executed_at: Option<f64> = row.get(2)?;
            Ok((
                name.unwrap_or_default(),
                uuid.unwrap_or_default(),
                executed_at,
            ))
        })
        .map_err(|e| format!("Failed to read latest actions: {e}"))?;

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in rows {
        let (name, uuid, executed_at) =
            item.map_err(|e| format!("Latest action row error: {e}"))?;
        if uuid.is_empty() || !seen.insert(uuid.clone()) {
            continue;
        }
        out.push(DraftActionRow {
            uuid,
            name,
            action_description: None,
            executed_at,
        });
    }
    Ok(out)
}

pub fn query_workspaces_from_db(db_path: &std::path::Path) -> Result<Vec<WorkspaceRow>, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed to open Drafts database: {e}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT ZVALUE FROM ZMANAGEDSTORAGE WHERE ZTYPE = 'workspace' ORDER BY ZSORT_INDEX ASC",
        )
        .map_err(|e| format!("Failed to query workspaces: {e}"))?;

    let rows = stmt
        .query_map([], |row| row.get::<_, Option<String>>(0))
        .map_err(|e| format!("Failed to read workspaces: {e}"))?;

    let mut seen_names = HashSet::new();
    let mut out = Vec::new();
    for item in rows {
        let Some(raw) = item.map_err(|e| format!("Workspace row error: {e}"))? else {
            continue;
        };
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            let name = val["name"].as_str().unwrap_or_default().to_string();
            let key = val["key"]
                .as_str()
                .filter(|k| !k.is_empty())
                .unwrap_or(&name)
                .to_string();
            if !name.is_empty() && seen_names.insert(name.clone()) {
                out.push(WorkspaceRow { key, name });
            }
        }
    }
    Ok(out)
}

async fn ensure_drafts_installed(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx.host("host.apps.list", json!({})).await?;
    let apps = reply
        .as_array()
        .ok_or("Failed to inspect installed applications")?;
    let installed = apps
        .iter()
        .any(|app| app["bundleId"].as_str() == Some(DRAFTS_BUNDLE_ID));
    if !installed {
        return Err(format!(
            "Drafts is not installed. Install it from {DRAFTS_DOWNLOAD_URL}"
        ));
    }
    Ok(())
}

async fn ensure_db_consent(ctx: &ExtensionContext) -> Result<(), String> {
    let store = read_store(ctx).await?;
    if store.db_consent {
        return Ok(());
    }
    let accepted = confirm(
        ctx,
        "Drafts Database Access",
        "The commands will access Drafts' internal database with read-only access. This is harmless, but if Drafts is updated and the database changes, it might cause issues in the extension.",
        "Accept",
    )
    .await?;
    if !accepted {
        pop_to_root(ctx, true).await;
        return Err("Database access not given".into());
    }
    update_store(ctx, |s| {
        s.db_consent = true;
        Ok(())
    })
    .await?;
    Ok(())
}

async fn open_drafts_url(ctx: &ExtensionContext, url: &str) -> Result<(), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        crate::fixture_log(&json!({
            "kind": "drafts_open_url",
            "url": url,
        }))?;
    }
    let reply = sdk::open(ctx, url).await?;
    checked(reply, "Failed to open Drafts URL")?;
    Ok(())
}

async fn create_draft_applescript(content: &str, tags: &[String]) -> Result<(), String> {
    #[cfg(feature = "fixture")]
    if crate::fixture_mode() {
        return crate::fixture_log(&json!({
            "kind": "drafts_create_applescript",
            "content": content,
            "tags": tags,
        }));
    }

    let script = if tags.is_empty() {
        "on run argv\ntell application \"Drafts\"\nmake new draft with properties {content:(item 1 of argv), flagged:false}\nend tell\nend run"
    } else {
        "on run argv\nset draftContent to item 1 of argv\nset draftTags to items 2 thru -1 of argv\ntell application \"Drafts\"\nmake new draft with properties {content:draftContent, flagged:false, tags:draftTags}\nend tell\nend run"
    };

    let mut args = Vec::with_capacity(1 + tags.len());
    args.push(content);
    for t in tags {
        args.push(t.as_str());
    }
    run_osascript(None, script, &args, 15)
        .await
        .map_err(|_| "Failed to create Draft".to_string())?;
    Ok(())
}

fn form_tags_from_values(values: &Value) -> Vec<String> {
    let mut tags = Vec::new();
    if let Some(raw) = values["tags"].as_str() {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                tags.push(trimmed.to_string());
            }
        }
    }
    if let Some(arr) = values["recentTags"].as_array() {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                tags.push(s.to_string());
            }
        }
    }
    tags
}

async fn handle_create_draft_form(
    ctx: &ExtensionContext,
    open_after: bool,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_drafts_installed(ctx).await?;
    }
    if operation == ACTION && text(route, "verb") == "submit" {
        let values = &payload["formValues"];
        let content = values["content"].as_str().unwrap_or_default();
        if content.is_empty() {
            return Err("Input Error: no content provided".into());
        }
        let tags = form_tags_from_values(values);
        let typed_tags: Vec<String> = values["tags"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        dispatch.claim()?;
        if !typed_tags.is_empty() {
            update_store(ctx, move |s| {
                s.recent_tags = merge_recent_tags(&s.recent_tags, &typed_tags);
                Ok(())
            })
            .await?;
        }
        if open_after {
            let mut query_parts: Vec<String> = tags
                .iter()
                .map(|t| format!("tag={}", sdk::encode_component(t)))
                .collect();
            query_parts.push(format!("text={}", sdk::encode_component(content)));
            let url = format!("drafts://x-callback-url/create?{}", query_parts.join("&"));
            open_drafts_url(ctx, &url).await?;
            pop_to_root(ctx, true).await;
            hide_window(ctx).await;
            return Ok(sdk::no_view("Created and Opened Draft"));
        } else {
            create_draft_applescript(content, &tags).await?;
            pop_to_root(ctx, true).await;
            hide_window(ctx).await;
            return Ok(sdk::no_view("Created Draft 👍"));
        }
    }

    let store = read_store(ctx).await?;
    let mut view = View::default();
    let title = if open_after {
        "Create and Open Draft"
    } else {
        "Create Draft"
    };
    view.submit(title, "submit", Value::Null);

    let mut content_field = field("Form.TextArea", "content", "Content", json!(""), true);
    content_field["props"]["placeholder"] = json!("Enter content");
    content_field["props"]["autoFocus"] = json!(true);

    let tag_choices = store
        .recent_tags
        .iter()
        .map(|t| (t.clone(), t.clone()))
        .collect::<Vec<_>>();
    let mut recent_field = tag_picker_field("recentTags", "Recent Tags", &[], tag_choices);
    recent_field["props"]["placeholder"] = json!("Press Enter to search and select recent tags");

    let mut tags_field = field("Form.TextField", "tags", "tags", json!(""), false);
    tags_field["props"]["placeholder"] = json!("Enter comma separated tags");

    Ok(view.form(
        state,
        title,
        vec![content_field, recent_field, tags_field],
        None,
    ))
}

async fn handle_create_from_source(
    ctx: &ExtensionContext,
    from_selection: bool,
    open_after: bool,
) -> CoreResult {
    ensure_drafts_installed(ctx).await?;
    let content = if from_selection {
        hide_window(ctx).await;
        let result = ctx
            .host("host.selection.read", json!({"kind": "text"}))
            .await
            .map(|reply| text_reply(&reply));
        match result {
            Ok(content) if !content.is_empty() => content,
            _ => {
                show_window(ctx).await;
                return Err("no text selected".into());
            }
        }
    } else {
        let reply = ctx
            .host("host.clipboard.read", json!({"format": "text"}))
            .await?;
        let text = text_reply(&reply);
        if text.is_empty() {
            return Err("Clipboard is empty".into());
        }
        text
    };

    if open_after {
        let url = format!(
            "drafts://x-callback-url/create?text={}",
            sdk::encode_component(&content)
        );
        open_drafts_url(ctx, &url).await?;
        pop_to_root(ctx, true).await;
        hide_window(ctx).await;
        Ok(sdk::no_view("Created and Opened Draft"))
    } else {
        create_draft_applescript(&content, &[]).await?;
        pop_to_root(ctx, true).await;
        hide_window(ctx).await;
        Ok(sdk::no_view("Created Draft 👍"))
    }
}

async fn create_quicklink_host(ctx: &ExtensionContext, name: &str, link: &str) -> CoreResult {
    let reply = ctx
        .host(
            "host.quicklinks.create",
            json!({"name": name, "link": link}),
        )
        .await?;
    if reply["status"] == "cancelled" {
        return Ok(sdk::unchanged());
    }
    checked(reply, "Failed to create Quicklink")?;
    let mut res = sdk::unchanged();
    toast(&mut res, "success", "Created Quicklink", name);
    Ok(res)
}

async fn quicklink(
    ctx: &ExtensionContext,
    state: &mut Value,
    name: &str,
    link: &str,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if !link.contains("{input}") {
        dispatch.claim()?;
        return create_quicklink_host(ctx, name, link).await;
    }
    let mut view = View::default();
    view.submit(
        "Create Quicklink",
        "quicklink-submit",
        json!({"name": name, "link": link}),
    );
    let back = view.action("Back", "quicklink-back", Value::Null);
    let input = field(
        "Form.TextArea",
        "input",
        "Text to save in this Quicklink",
        json!(""),
        false,
    );
    Ok(view.form(state, name, vec![input], Some(back)))
}

async fn handle_workspace_list(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_drafts_installed(ctx).await?;
    }
    let mut notice: Option<String> = None;
    if operation == ACTION {
        match text(route, "verb") {
            "open" => {
                let name = route["value"].as_str().ok_or("Missing workspace name")?;
                let url = format!(
                    "drafts://x-callback-url/workspace?name={}",
                    sdk::encode_component(name)
                );
                open_drafts_url(ctx, &url).await?;
                pop_to_root(ctx, true).await;
                hide_window(ctx).await;
                return Ok(sdk::no_view(&format!("Opened Workspace {name}")));
            }
            "quicklink" => {
                let name = route["value"]["name"].as_str().ok_or("Missing workspace")?;
                let link = format!(
                    "drafts://x-callback-url/workspace?name={}",
                    sdk::encode_component(name)
                );
                return quicklink(
                    ctx,
                    state,
                    &format!("Open Workspace {name}"),
                    &link,
                    dispatch,
                )
                .await;
            }
            "remove" => {
                let name = route["value"]
                    .as_str()
                    .ok_or("Missing workspace")?
                    .to_owned();
                dispatch.claim()?;
                update_store(ctx, move |s| {
                    let index = s
                        .stored_workspaces
                        .iter()
                        .position(|entry| entry == &name)
                        .ok_or("Workspace was already removed")?;
                    s.stored_workspaces.remove(index);
                    Ok(())
                })
                .await?;
                notice = Some("Removed Workspace".to_string());
            }
            "push-add" => {
                state["subview"] = json!("add");
            }
            "back" => {
                state["subview"] = Value::Null;
            }
            "submit-add" => {
                let name = payload["formValues"]["workspaceName"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if name.is_empty() {
                    return Err("Workspace Name must not be empty!".into());
                }
                dispatch.claim()?;
                update_store(ctx, move |s| {
                    s.stored_workspaces.push(name.clone());
                    Ok(())
                })
                .await?;
                state["subview"] = Value::Null;
                notice = Some("Added Workspace".to_string());
            }
            _ => return Err("Unsupported workspace action".into()),
        }
    }

    if state["subview"] == "add" {
        let mut view = View::default();
        view.submit("Add Workspace", "submit-add", Value::Null);
        let back_id = view.action("Back", "back", Value::Null);
        let name_field = field(
            "Form.TextField",
            "workspaceName",
            "Add Workspace",
            json!(""),
            true,
        );
        return Ok(view.form(state, "Add Workspace", vec![name_field], Some(back_id)));
    }

    let store = read_store(ctx).await?;
    let mut view = View::default();
    let add_id = view.action("Add Workspace", "push-add", Value::Null);
    view.shortcut("a", &["opt"]);

    let mut rows = vec![row(
        "deprecated-warning",
        "Deprecated Command",
        "Please use the Command 'Find Workspace' instead.",
        vec![add_id.clone()],
        vec![],
        None,
        None,
    )];
    for (idx, name) in store.stored_workspaces.iter().enumerate() {
        let open_id = view.action("Open Workspace", "open", json!(name));
        let ql_id = view.action(
            &format!("Create Quicklink to open Workspace \"{name}\""),
            "quicklink",
            json!({"name": name}),
        );
        let rm_id = view.destructive("Remove Workspace", "remove", json!(name));
        view.shortcut("d", &["opt"]);
        rows.push(row(
            &format!("ws-{idx}"),
            name,
            "",
            vec![open_id, ql_id, rm_id, add_id.clone()],
            vec![],
            None,
            None,
        ));
    }
    let root = list(
        "Search Workspaces...",
        text(state, "query"),
        rows,
        "No (matching) Workspace Configured!",
        Some("Configure Workspaces you want to open from Tezbar"),
        None,
        Some("Open Drafts Workspace"),
        false,
        false,
    );
    let mut reply = view.finish(state, "Open Drafts Workspace", root);
    if let Some(title) = notice {
        toast(&mut reply, "success", &title, "");
    }
    Ok(reply)
}

async fn handle_action_runner_list(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_drafts_installed(ctx).await?;
    }
    let mut notice: Option<String> = None;
    if operation == ACTION {
        match text(route, "verb") {
            "run-no-input" => {
                let name = route["value"].as_str().ok_or("Missing action name")?;
                let url = format!(
                    "drafts://x-callback-url/runAction?text=&action={}",
                    sdk::encode_component(name)
                );
                dispatch.claim()?;
                open_drafts_url(ctx, &url).await?;
                pop_to_root(ctx, true).await;
                hide_window(ctx).await;
                return Ok(sdk::no_view(&format!("Ran Drafts action {name}")));
            }
            "push-run" => {
                state["subview"] = json!({"kind": "run", "actionName": route["value"]});
            }
            "submit-run" => {
                let name = route["value"].as_str().ok_or("Missing action name")?;
                let content = payload["formValues"]["content"]
                    .as_str()
                    .unwrap_or_default();
                let url = format!(
                    "drafts://x-callback-url/create?text={}&action={}",
                    sdk::encode_component(content),
                    sdk::encode_component(name)
                );
                dispatch.claim()?;
                open_drafts_url(ctx, &url).await?;
                pop_to_root(ctx, true).await;
                hide_window(ctx).await;
                return Ok(sdk::no_view(&format!("Ran Drafts action {name}")));
            }
            "push-add" => {
                state["subview"] = json!({"kind": "add"});
            }
            "back" => {
                state["subview"] = Value::Null;
            }
            "submit-add" => {
                let name = payload["formValues"]["actionName"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if name.is_empty() {
                    return Err("Action Name must not be empty!".into());
                }
                let requires_input = payload["formValues"]["requiresInput"]
                    .as_bool()
                    .unwrap_or(true);
                dispatch.claim()?;
                update_store(ctx, move |s| {
                    s.stored_actions.push(StoredAction {
                        action_name: name.clone(),
                        requires_input,
                    });
                    Ok(())
                })
                .await?;
                state["subview"] = Value::Null;
                notice = Some("Added Action".to_string());
            }
            "quicklink" => {
                let name = route["value"]["actionName"]
                    .as_str()
                    .ok_or("Missing action")?;
                let requires_input = route["value"]["requiresInput"].as_bool().unwrap_or(false);
                let link = if requires_input {
                    format!(
                        "drafts://x-callback-url/runAction?action={}&text={{input}}",
                        sdk::encode_component(name)
                    )
                } else {
                    format!(
                        "drafts://x-callback-url/runAction?action={}",
                        sdk::encode_component(name)
                    )
                };
                return quicklink(ctx, state, &format!("Run Action {name}"), &link, dispatch).await;
            }
            "remove" => {
                let action: StoredAction =
                    serde_json::from_value(route["value"].clone()).map_err(|e| e.to_string())?;
                dispatch.claim()?;
                update_store(ctx, move |s| {
                    let index = s
                        .stored_actions
                        .iter()
                        .position(|entry| entry == &action)
                        .ok_or("Action was already removed")?;
                    s.stored_actions.remove(index);
                    Ok(())
                })
                .await?;
                notice = Some("Removed Action".to_string());
            }
            _ => return Err("Unsupported action-runner operation".into()),
        }
    }

    if state["subview"]["kind"] == "add" {
        let mut view = View::default();
        view.submit("Add Action", "submit-add", Value::Null);
        let back_id = view.action("Back", "back", Value::Null);
        let name_field = field(
            "Form.TextField",
            "actionName",
            "Add Action",
            json!(""),
            true,
        );
        let mut req_field = field(
            "Form.Checkbox",
            "requiresInput",
            "ask for input",
            json!(true),
            false,
        );
        req_field["props"]["label"] =
            json!("if checked the action will ask for a text input when you run it");
        return Ok(view.form(
            state,
            "Add Action",
            vec![name_field, req_field],
            Some(back_id),
        ));
    }
    if state["subview"]["kind"] == "run" {
        let action_name = state["subview"]["actionName"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut view = View::default();
        view.submit("Run Action", "submit-run", json!(action_name));
        let back_id = view.action("Back", "back", Value::Null);
        let mut content_field = field("Form.TextArea", "content", "Input", json!(""), false);
        content_field["props"]["placeholder"] = json!("Enter input for Action");
        return Ok(view.form(
            state,
            &format!("Run {action_name}"),
            vec![content_field],
            Some(back_id),
        ));
    }

    let store = read_store(ctx).await?;
    let mut view = View::default();
    let add_id = view.action("Add Action", "push-add", Value::Null);
    view.shortcut("a", &["opt"]);

    let rows: Vec<Value> = store
        .stored_actions
        .iter()
        .enumerate()
        .map(|(idx, act)| {
            let run_id = if act.requires_input {
                view.action("Run Action with Input", "push-run", json!(act.action_name))
            } else {
                view.action(
                    "Run Action without Input",
                    "run-no-input",
                    json!(act.action_name),
                )
            };
            let ql_id = view.action(
                &format!("Create Quicklink to run Action \"{}\"", act.action_name),
                "quicklink",
                json!({"actionName": act.action_name, "requiresInput": act.requires_input}),
            );
            let rm_id = view.destructive("Remove Action", "remove", json!(act));
            view.shortcut("d", &["opt"]);
            row(
                &format!("act-{idx}"),
                &act.action_name,
                if act.requires_input {
                    "With Input"
                } else {
                    "Without Input"
                },
                vec![run_id, ql_id, rm_id, add_id.clone()],
                vec![],
                None,
                None,
            )
        })
        .collect();

    let root = list(
        "Search Actions...",
        text(state, "query"),
        rows,
        "No Actions Configured!",
        Some("Configure Quick Actions you want to run from Tezbar"),
        None,
        Some("Run Draft Action"),
        false,
        false,
    );
    let mut reply = view.finish(state, "Run Draft Action", root);
    if let Some(title) = notice {
        toast(&mut reply, "success", &title, "");
    }
    Ok(reply)
}

async fn handle_drafts_list_options(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_drafts_installed(ctx).await?;
    }
    let mut notice: Option<String> = None;
    if operation == ACTION {
        match text(route, "verb") {
            "push-add" => state["subview"] = json!({"kind": "add"}),
            "push-append" => state["subview"] = json!({"kind": "modify", "draft": route["value"]}),
            "back" => state["subview"] = Value::Null,
            "submit-add" => {
                let values = &payload["formValues"];
                let title = values["title"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let uuid = values["uuid"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if title.is_empty() {
                    return Err("Title must not be empty!".into());
                }
                if uuid.is_empty() {
                    return Err("UUID must not be empty!".into());
                }
                let prefix = values["prefix"].as_str().unwrap_or_default().to_string();
                let prefer_prepend = values["preferesPrepend"].as_bool().unwrap_or(false);
                dispatch.claim()?;
                update_store(ctx, move |s| {
                    s.stored_drafts.push(StoredDraft {
                        title: title.clone(),
                        uuid,
                        prefix,
                        prefer_prepend,
                    });
                    Ok(())
                })
                .await?;
                state["subview"] = Value::Null;
                notice = Some("Added Draft".to_string());
            }
            "submit-modify" => {
                let d = &route["value"];
                let uuid = d["uuid"].as_str().ok_or("Missing UUID")?;
                let prefix = d["prefix"].as_str().unwrap_or_default();
                let prepend = d["preferPrepend"].as_bool().unwrap_or(false);
                let content = payload["formValues"]["content"]
                    .as_str()
                    .unwrap_or_default();
                let base = if prepend {
                    "drafts://x-callback-url/prepend?"
                } else {
                    "drafts://x-callback-url/append?"
                };
                let full_text = format!("{prefix}{content}");
                let url = format!(
                    "{base}uuid={}&text={}",
                    sdk::encode_component(uuid),
                    sdk::encode_component(&full_text)
                );
                dispatch.claim()?;
                open_drafts_url(ctx, &url).await?;
                pop_to_root(ctx, true).await;
                hide_window(ctx).await;
                return Ok(sdk::no_view("Updated Draft"));
            }
            "quicklink" => {
                let d = &route["value"];
                let title = d["title"].as_str().ok_or("Missing title")?;
                let uuid = d["uuid"].as_str().ok_or("Missing uuid")?;
                let prefix = d["prefix"].as_str().unwrap_or_default();
                let prepend = d["preferPrepend"].as_bool().unwrap_or(false);
                let base = if prepend {
                    "drafts://x-callback-url/prepend?"
                } else {
                    "drafts://x-callback-url/append?"
                };
                let link = format!(
                    "{base}uuid={}&text={}{{input}}",
                    sdk::encode_component(uuid),
                    sdk::encode_component(prefix)
                );
                let ql_title = if prepend {
                    format!("Prepend to Draft \"{title}\"")
                } else {
                    format!("Append to Draft \"{title}\"")
                };
                return quicklink(ctx, state, &ql_title, &link, dispatch).await;
            }
            "remove" => {
                let draft: StoredDraft =
                    serde_json::from_value(route["value"].clone()).map_err(|e| e.to_string())?;
                dispatch.claim()?;
                update_store(ctx, move |s| {
                    let index = s
                        .stored_drafts
                        .iter()
                        .position(|entry| entry == &draft)
                        .ok_or("Draft was already removed")?;
                    s.stored_drafts.remove(index);
                    Ok(())
                })
                .await?;
                notice = Some("Removed Draft".to_string());
            }
            _ => return Err("Unsupported drafts-list-options action".into()),
        }
    }

    if state["subview"]["kind"] == "add" {
        let mut view = View::default();
        view.submit("Add Draft", "submit-add", Value::Null);
        let back_id = view.action("Back", "back", Value::Null);
        let mut f_title = field(
            "Form.TextField",
            "title",
            "Title for the Draft",
            json!(""),
            true,
        );
        f_title["props"]["placeholder"] = json!("user defined title for the Draft");
        let mut f_uuid = field(
            "Form.TextField",
            "uuid",
            "UUID of the Draft",
            json!(""),
            true,
        );
        f_uuid["props"]["placeholder"] = json!("paste the uuid of the Draft");
        let mut f_prefix = field("Form.TextField", "prefix", "prefix", json!(""), false);
        f_prefix["props"]["placeholder"] = json!("prefixed text");
        let mut f_prepend = field(
            "Form.Checkbox",
            "preferesPrepend",
            "Prepend to Draft",
            json!(false),
            false,
        );
        f_prepend["props"]["label"] = json!("if checked the text will be prepended to this Draft");
        return Ok(view.form(
            state,
            "Add Draft",
            vec![f_title, f_uuid, f_prefix, f_prepend],
            Some(back_id),
        ));
    }
    if state["subview"]["kind"] == "modify" {
        let d = state["subview"]["draft"].clone();
        let title = d["title"].as_str().unwrap_or_default();
        let prepend = d["preferPrepend"].as_bool().unwrap_or(false);
        let action_label = if prepend {
            format!("Prepend to Draft \"{title}\"")
        } else {
            format!("Append to Draft \"{title}\"")
        };
        let mut view = View::default();
        view.submit(&action_label, "submit-modify", d);
        let back_id = view.action("Back", "back", Value::Null);
        let f_content = field("Form.TextArea", "content", "Text", json!(""), false);
        return Ok(view.form(state, &action_label, vec![f_content], Some(back_id)));
    }

    let store = read_store(ctx).await?;
    let mut view = View::default();
    let add_id = view.action("Add Draft", "push-add", Value::Null);
    let rows: Vec<Value> = store
        .stored_drafts
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let push_title = if d.prefer_prepend {
                "Prepend to Draft"
            } else {
                "Append to Draft"
            };
            let d_val = serde_json::to_value(d).unwrap_or(Value::Null);
            let push_id = view.action(push_title, "push-append", d_val.clone());
            let ql_title = if d.prefer_prepend {
                format!("Create Quicklink to Prepend to Draft \"{}\"", d.title)
            } else {
                format!("Create Quicklink to Append to Draft \"{}\"", d.title)
            };
            let ql_id = view.action(&ql_title, "quicklink", d_val.clone());
            let rm_id = view.destructive("Remove Draft", "remove", d_val);
            row(
                &format!("opt-{idx}"),
                &d.title,
                &d.uuid,
                vec![push_id, ql_id, rm_id, add_id.clone()],
                vec![],
                None,
                None,
            )
        })
        .collect();

    let root = list(
        "Search Drafts you want to append / prepend text to",
        text(state, "query"),
        rows,
        "No Drafts Configured!",
        Some("Configure Quick Drafts you want to append / prepend text to from Tezbar"),
        None,
        Some("Search Drafts"),
        false,
        false,
    );
    let mut reply = view.finish(state, "Append/Prepend to Draft", root);
    if let Some(title) = notice {
        toast(&mut reply, "success", &title, "");
    }
    Ok(reply)
}

async fn handle_quicklink_helper(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_drafts_installed(ctx).await?;
    }
    if operation == ACTION && text(route, "verb") == "quicklink" {
        let name = route["value"]["name"].as_str().ok_or("Missing name")?;
        let link = route["value"]["link"].as_str().ok_or("Missing link")?;
        return quicklink(ctx, state, name, link, dispatch).await;
    }

    let bullets = QUICKLINK_DEFINITIONS
        .iter()
        .map(|(_, desc, _)| format!("- {desc}"))
        .collect::<Vec<_>>()
        .join("\n");
    let markdown = format!(
        "# Drafts Quicklink Helper\n\nThis is a helper action to easily create Quicklinks for Drafts.\n\nYou can add Quicklinks to do the following things:\n{bullets}\n"
    );

    let mut view = View::default();
    for (title, _, link) in QUICKLINK_DEFINITIONS {
        view.action(
            &format!("Create Quicklink to {title}"),
            "quicklink",
            json!({"name": title, "link": link}),
        );
    }
    let root = node(
        "Detail",
        json!({"markdown": markdown, "navigationTitle": "Create Drafts Quicklink"}),
        vec![],
    );
    Ok(view.finish(state, "Create Drafts Quicklink", root))
}

async fn handle_quicklink_open_draft_creator(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_drafts_installed(ctx).await?;
    }
    let title = state["arguments"]["title"]
        .as_str()
        .unwrap_or_default()
        .trim();
    let uuid = state["arguments"]["uuid"]
        .as_str()
        .unwrap_or_default()
        .trim();
    if title.is_empty() || uuid.is_empty() {
        return Err("Provide both title and uuid arguments".into());
    }
    let ql_title = format!("Open Draft: {title}");
    let url = format!("drafts://open?uuid={}", sdk::encode_component(uuid));

    if operation == ACTION && text(route, "verb") == "quicklink" {
        return quicklink(ctx, state, &ql_title, &url, dispatch).await;
    }

    let markdown = format!(
        "# Create Quicklink \"{ql_title}\"\n\nThis helper command creates a Quicklink to open the Draft \"{title}\" by using Drafts URL scheme and the UUID of the Draft you provided.\n\nProceed with Enter to create the Quicklink."
    );
    let mut view = View::default();
    view.action("Create Quicklink", "quicklink", Value::Null);
    let root = node(
        "Detail",
        json!({"markdown": markdown, "navigationTitle": "Create Open Draft Quicklink"}),
        vec![],
    );
    Ok(view.finish(state, "Create Open Draft Quicklink", root))
}

fn excerpt(value: &str, limit: usize, suffix: &str) -> String {
    if value.len() <= limit {
        return value.to_owned();
    }
    let mut end = limit - suffix.len();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &value[..end])
}

fn find_page<'a, T>(
    state: &mut Value,
    key: &str,
    operation: &str,
    items: &'a [T],
) -> (usize, &'a [T]) {
    let last_page = items.len().saturating_sub(1) / FIND_PAGE_SIZE;
    let page = if operation == crate::SEARCH {
        0
    } else {
        state[key]
            .as_u64()
            .unwrap_or_default()
            .min(last_page as u64) as usize
    };
    state[key] = json!(page);
    let start = page * FIND_PAGE_SIZE;
    (page, &items[start..items.len().min(start + FIND_PAGE_SIZE)])
}

fn find_paging(view: &mut View, rows: &mut Vec<Value>, page: usize, total: usize) {
    for (label, target) in [
        ("Previous Page", page.checked_sub(1)),
        (
            "Next Page",
            ((page + 1) * FIND_PAGE_SIZE < total).then_some(page + 1),
        ),
    ] {
        if let Some(target) = target {
            let id = view.action(label, "page", json!(target));
            rows.push(row(&id, label, "", vec![id.clone()], vec![], None, None));
        }
    }
}

fn add_favorite_action(view: &mut View, draft_url: &str, action: &DraftActionRow) -> String {
    let url = format!("{draft_url}&action={}", sdk::encode_component(&action.name));
    view.action(
        &excerpt(&action.name, FIND_LABEL_BYTES, "…"),
        "run-favorite",
        json!(url),
    )
}

async fn handle_find_drafts(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_db_consent(ctx).await?;
    }
    let mut notice: Option<String> = None;
    if operation == ACTION {
        match text(route, "verb") {
            "open" => {
                let url = route["value"].as_str().ok_or("Missing URL")?;
                open_drafts_url(ctx, url).await?;
                return Ok(sdk::unchanged());
            }
            "run-favorite" => {
                let url = route["value"].as_str().ok_or("Missing action URL")?;
                dispatch.claim()?;
                open_drafts_url(ctx, url).await?;
                return Ok(sdk::unchanged());
            }
            verb @ ("copy" | "copy-content" | "copy-link") => {
                let uuid = route["value"].as_str().ok_or("Missing UUID")?;
                let content = match verb {
                    "copy-content" => read_draft_content(uuid)?,
                    "copy-link" => format!(
                        "[{}](drafts://open?uuid={})",
                        draft_title(&read_draft_content(uuid)?),
                        sdk::encode_component(uuid),
                    ),
                    _ => uuid.to_owned(),
                };
                checked(
                    sdk::copy(ctx, &content).await?,
                    "Failed to copy to clipboard",
                )?;
                let mut res = sdk::unchanged();
                toast(&mut res, "success", "Copied to Clipboard", "");
                return Ok(res);
            }
            "quicklink" => {
                let name = route["value"]["name"].as_str().ok_or("Missing name")?;
                let link = route["value"]["link"].as_str().ok_or("Missing link")?;
                return quicklink(ctx, state, name, link, dispatch).await;
            }
            "favorite" => {
                let uuid = route["value"].as_str().ok_or("Missing uuid")?.to_string();
                dispatch.claim()?;
                let (_, added) = update_store(ctx, move |s| {
                    if let Some(pos) = s.favorite_drafts.iter().position(|x| x == &uuid) {
                        s.favorite_drafts.remove(pos);
                        Ok(false)
                    } else {
                        s.favorite_drafts.push(uuid);
                        Ok(true)
                    }
                })
                .await?;
                notice = Some(if added {
                    "Added to Favorites".to_string()
                } else {
                    "Removed from Favorites".to_string()
                });
            }
            "page" => {
                let key = if state["favoriteDraft"].is_string() {
                    "favoritePage"
                } else {
                    "draftPage"
                };
                state[key] = route["value"].clone();
            }
            "favorite-actions" => {
                state["favoriteDraft"] = route["value"].clone();
                state["draftQuery"] = state["query"].take();
                state["query"] = json!("");
                state["favoritePage"] = json!(0);
            }
            "back-to-drafts" => {
                state["favoriteDraft"] = Value::Null;
                state["query"] = state["draftQuery"].take();
            }
            _ => return Err("Unsupported find-drafts action".into()),
        }
    }

    let db_path = drafts_db_path()?;
    let store = read_store(ctx).await?;

    let latest_actions = query_latest_actions_from_db(&db_path).unwrap_or_default();
    let fav_with_input: Vec<DraftActionRow> = latest_actions
        .into_iter()
        .filter(|a| store.favorite_actions.get(&a.uuid) == Some(&true))
        .collect();

    let mut view = View::default();
    let query = text(state, "query").trim().to_lowercase();
    let mut rows = Vec::new();
    if let Some(url) = state["favoriteDraft"].as_str().map(str::to_owned) {
        let matching: Vec<_> = fav_with_input
            .iter()
            .filter(|a| query.is_empty() || a.name.to_lowercase().contains(&query))
            .collect();
        let (page, actions) = find_page(state, "favoritePage", operation, &matching);
        let back = view.action("Back to Drafts", "back-to-drafts", Value::Null);
        rows.push(row(
            &back,
            "Back to Drafts",
            "",
            vec![back.clone()],
            vec![],
            None,
            None,
        ));
        for action in actions {
            let id = add_favorite_action(&mut view, &url, action);
            let label = excerpt(&action.name, FIND_LABEL_BYTES, "…");
            rows.push(row(&id, &label, "", vec![id.clone()], vec![], None, None));
        }
        find_paging(&mut view, &mut rows, page, matching.len());
        let root = list(
            "Search Favorited Actions",
            text(state, "query"),
            rows,
            "No Actions Found",
            None,
            None,
            Some("Run Favorited Action"),
            false,
            true,
        );
        return Ok(view.finish(state, "Run Favorited Action", root));
    }

    let fav_set: HashSet<&str> = store.favorite_drafts.iter().map(String::as_str).collect();
    let mut drafts = query_drafts_from_db(&db_path)?;
    drafts.retain(|d| {
        query.is_empty()
            || d.title.to_lowercase().contains(&query)
            || d.content.to_lowercase().contains(&query)
    });
    drafts.sort_by_key(|d| !fav_set.contains(d.uuid.as_str()));
    let (page, page_drafts) = find_page(state, "draftPage", operation, &drafts);
    for d in page_drafts {
        let is_fav = fav_set.contains(d.uuid.as_str());
        let label = excerpt(&d.title, FIND_LABEL_BYTES, "…");
        let mut action_ids = Vec::new();
        action_ids.push(view.action("Open Draft", "open", json!(d.open_url)));
        action_ids.push(view.action(
            if is_fav { "Unfavorite" } else { "Favorite" },
            "favorite",
            json!(d.uuid),
        ));
        view.shortcut("f", &["cmd"]);
        action_ids.push(view.action("Copy Content", "copy-content", json!(d.uuid)));
        view.shortcut("c", &["cmd"]);
        action_ids.push(view.action("Copy MD Title Link", "copy-link", json!(d.uuid)));
        view.shortcut("c", &["cmd", "shift"]);
        action_ids.push(view.action("Copy UUID", "copy", json!(d.uuid)));
        action_ids.push(view.action(
            &format!("Create Quicklink to open {label}"),
            "quicklink",
            json!({"name": format!("Open Draft {}", d.title), "link": d.open_url}),
        ));
        for action in fav_with_input.iter().take(INLINE_FAVORITES) {
            action_ids.push(add_favorite_action(&mut view, &d.open_url, action));
            view.section_name("Run favorited Action on Draft...");
        }
        if fav_with_input.len() > INLINE_FAVORITES {
            action_ids.push(view.action(
                "More Favorited Actions",
                "favorite-actions",
                json!(d.open_url),
            ));
            view.section_name("Run favorited Action on Draft...");
        }

        let preview = excerpt(&d.content, FIND_PREVIEW_BYTES, "\n\n…");
        let detail = node("List.Item.Detail", json!({"markdown": preview}), vec![]);
        let mut accessories = vec![json!({
            "tag": format_cocoa_date(Some(d.modified)),
            "tooltip": "last modified",
        })];
        if is_fav {
            accessories.push(json!({"tag": "★"}));
        }
        rows.push(row(
            &excerpt(&d.uuid, FIND_LABEL_BYTES, "…"),
            &label,
            "",
            action_ids,
            accessories,
            Some(detail),
            None,
        ));
    }
    find_paging(&mut view, &mut rows, page, drafts.len());

    let root = list(
        "Search Drafts...",
        text(state, "query"),
        rows,
        "No Drafts Found",
        Some("No matching drafts in DraftStore.sqlite."),
        None,
        Some("Find Draft"),
        true,
        true,
    );
    let mut reply = view.finish(state, "Find Draft", root);
    if let Some(title) = notice {
        toast(&mut reply, "success", &title, "");
    }
    Ok(reply)
}

async fn handle_find_actions(
    ctx: &ExtensionContext,
    latest_only: bool,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_db_consent(ctx).await?;
    }
    let mut notice: Option<String> = None;
    if operation == ACTION {
        match text(route, "verb") {
            "run-direct" => {
                let url = route["value"].as_str().ok_or("Missing action URL")?;
                dispatch.claim()?;
                open_drafts_url(ctx, url).await?;
                return Ok(sdk::unchanged());
            }
            "push-run" => {
                state["subview"] = json!({"kind": "run", "name": route["value"]});
            }
            "back" => {
                state["subview"] = Value::Null;
            }
            "submit-run" => {
                let name = route["value"].as_str().ok_or("Missing action name")?;
                let additional = payload["formValues"]["additionalText"]
                    .as_str()
                    .unwrap_or_default();
                let url = format!(
                    "drafts://runAction?action={}&text={}",
                    sdk::encode_component(name),
                    sdk::encode_component(additional)
                );
                dispatch.claim()?;
                open_drafts_url(ctx, &url).await?;
                pop_to_root(ctx, true).await;
                state["subview"] = Value::Null;
                return Ok(sdk::no_view(&format!("Ran Action {name}")));
            }
            "favorite" => {
                let uuid = route["value"]["uuid"]
                    .as_str()
                    .ok_or("Missing uuid")?
                    .to_string();
                let with_input = route["value"]["withInput"].as_bool().unwrap_or(true);
                dispatch.claim()?;
                let (_, msg) = update_store(ctx, move |s| {
                    if s.favorite_actions.remove(&uuid).is_some() {
                        Ok("Removed from Favorites".to_string())
                    } else {
                        s.favorite_actions.insert(uuid, with_input);
                        Ok(format!(
                            "Added to Favorites ({} input)",
                            if with_input { "with" } else { "without" }
                        ))
                    }
                })
                .await?;
                notice = Some(msg);
            }
            "quicklink" => {
                let name = route["value"]["name"].as_str().ok_or("Missing name")?;
                let link = route["value"]["link"].as_str().ok_or("Missing link")?;
                return quicklink(ctx, state, name, link, dispatch).await;
            }
            _ => return Err("Unsupported find-actions operation".into()),
        }
    }

    if state["subview"]["kind"] == "run" {
        let name = state["subview"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut view = View::default();
        view.submit("Run Action with Text", "submit-run", json!(name));
        let back_id = view.action("Back", "back", Value::Null);
        let mut f = field(
            "Form.TextArea",
            "additionalText",
            "Additional Text",
            json!(""),
            false,
        );
        f["props"]["placeholder"] = json!("Enter additional text to pass...");
        return Ok(view.form(state, &format!("Run {name}"), vec![f], Some(back_id)));
    }

    let db_path = drafts_db_path()?;
    let mut actions = if latest_only {
        query_latest_actions_from_db(&db_path)?
    } else {
        query_all_actions_from_db(&db_path)?
    };
    let store = read_store(ctx).await?;
    actions.sort_by_key(|a| !store.favorite_actions.contains_key(&a.uuid));

    let query = text(state, "query").trim().to_lowercase();
    let mut view = View::default();
    let mut rows = Vec::new();
    for act in actions {
        let desc = act.action_description.as_deref().unwrap_or_default();
        if !query.is_empty()
            && !act.name.to_lowercase().contains(&query)
            && !desc.to_lowercase().contains(&query)
        {
            continue;
        }
        let fav = store.favorite_actions.get(&act.uuid).copied();
        let mut action_ids = Vec::new();
        let run_no_input_url = format!(
            "drafts://runAction?action={}&text=",
            sdk::encode_component(&act.name)
        );
        match fav {
            Some(false) => {
                action_ids.push(view.action("Run Action", "run-direct", json!(run_no_input_url)));
            }
            Some(true) => {
                action_ids.push(view.action("Run Action with Input", "push-run", json!(act.name)));
            }
            None => {
                action_ids.push(view.action("Run Action with Input", "push-run", json!(act.name)));
                view.section_name("Run Action...");
                action_ids.push(view.action("Run Action", "run-direct", json!(run_no_input_url)));
                view.section_name("Run Action...");
            }
        }
        if fav.is_some() {
            action_ids.push(view.action(
                "Unfavorite",
                "favorite",
                json!({"uuid": act.uuid, "withInput": true}),
            ));
            view.shortcut("f", &["cmd"]);
        } else {
            action_ids.push(view.action(
                "Run with Input",
                "favorite",
                json!({"uuid": act.uuid, "withInput": true}),
            ));
            view.section_name("Favorite");
            view.shortcut("f", &["cmd"]);
            action_ids.push(view.action(
                "Run without Input",
                "favorite",
                json!({"uuid": act.uuid, "withInput": false}),
            ));
            view.section_name("Favorite");
        }
        action_ids.push(view.action(
            "Create Quicklink Run with no Input",
            "quicklink",
            json!({
                "name": format!("Run {}", act.name),
                "link": format!("drafts://runAction?action={}&text=", sdk::encode_component(&act.name)),
            }),
        ));
        view.section_name("Create Quicklink to Run Action...");
        action_ids.push(view.action(
            "Create Quicklink Run with Input",
            "quicklink",
            json!({
                "name": format!("Run {} with Input", act.name),
                "link": format!("drafts://runAction?action={}&text={{input}}", sdk::encode_component(&act.name)),
            }),
        ));
        view.section_name("Create Quicklink to Run Action...");

        let mut accessories = Vec::new();
        if fav.is_some() {
            accessories.push(json!({"tag": "★"}));
        }
        if latest_only {
            accessories.push(json!({
                "tag": format_cocoa_date(act.executed_at),
                "tooltip": "last executed",
            }));
        }
        let detail = (!latest_only).then(|| {
            node(
                "List.Item.Detail",
                json!({"markdown": format!("# {}\n\n{}", act.name, desc)}),
                vec![],
            )
        });
        rows.push(row(
            &act.uuid,
            &act.name,
            "",
            action_ids,
            accessories,
            detail,
            None,
        ));
    }

    let title = if latest_only {
        "Find Latest Action"
    } else {
        "Find Action"
    };
    let placeholder = if latest_only {
        "Search latest Actions..."
    } else {
        "Search Actions..."
    };
    let root = list(
        placeholder,
        text(state, "query"),
        rows,
        "No Actions Found",
        Some("No matching actions in DraftStore.sqlite."),
        None,
        Some(title),
        !latest_only,
        true,
    );
    let mut reply = view.finish(state, title, root);
    if let Some(t) = notice {
        toast(&mut reply, "success", &t, "");
    }
    Ok(reply)
}

async fn handle_find_workspace(
    ctx: &ExtensionContext,
    operation: &str,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if operation == RUN {
        ensure_db_consent(ctx).await?;
    }
    let mut notice: Option<String> = None;
    if operation == ACTION {
        match text(route, "verb") {
            "open" => {
                let url = route["value"].as_str().ok_or("Missing URL")?;
                open_drafts_url(ctx, url).await?;
                return Ok(sdk::unchanged());
            }
            "favorite" => {
                let key = route["value"].as_str().ok_or("Missing key")?.to_string();
                dispatch.claim()?;
                let (_, added) = update_store(ctx, move |s| {
                    if let Some(pos) = s.favorite_workspaces.iter().position(|x| x == &key) {
                        s.favorite_workspaces.remove(pos);
                        Ok(false)
                    } else {
                        s.favorite_workspaces.push(key);
                        Ok(true)
                    }
                })
                .await?;
                notice = Some(if added {
                    "Added to Favorites".to_string()
                } else {
                    "Removed from Favorites".to_string()
                });
            }
            "quicklink" => {
                let name = route["value"]["name"].as_str().ok_or("Missing name")?;
                let link = route["value"]["link"].as_str().ok_or("Missing link")?;
                return quicklink(ctx, state, name, link, dispatch).await;
            }
            _ => return Err("Unsupported find-workspace action".into()),
        }
    }

    let db_path = drafts_db_path()?;
    let mut workspaces = query_workspaces_from_db(&db_path)?;
    let store = read_store(ctx).await?;
    let fav_set: HashSet<&str> = store
        .favorite_workspaces
        .iter()
        .map(String::as_str)
        .collect();
    workspaces.sort_by_key(|w| !fav_set.contains(w.key.as_str()));

    let query = text(state, "query").trim().to_lowercase();
    let mut view = View::default();
    let mut rows = Vec::new();
    for w in workspaces {
        if !query.is_empty() && !w.name.to_lowercase().contains(&query) {
            continue;
        }
        let is_fav = fav_set.contains(w.key.as_str());
        let url = format!("drafts://workspace?name={}", sdk::encode_component(&w.name));
        let open_id = view.action("Open Workspace", "open", json!(url));
        let fav_id = view.action(
            if is_fav { "Unfavorite" } else { "Favorite" },
            "favorite",
            json!(w.key),
        );
        view.shortcut("f", &["cmd"]);
        let ql_id = view.action(
            &format!("Create Quicklink to open Workspace {}", w.name),
            "quicklink",
            json!({"name": format!("Open Workspace {}", w.name), "link": url}),
        );
        let accessories = if is_fav {
            vec![json!({"tag": "★"})]
        } else {
            vec![]
        };
        rows.push(row(
            &w.key,
            &w.name,
            "",
            vec![open_id, fav_id, ql_id],
            accessories,
            None,
            None,
        ));
    }

    let root = list(
        "Search Workspaces",
        text(state, "query"),
        rows,
        "No Workspaces Found",
        Some("No matching workspaces in DraftStore.sqlite."),
        None,
        Some("Find Workspace"),
        false,
        true,
    );
    let mut reply = view.finish(state, "Find Workspace", root);
    if let Some(t) = notice {
        toast(&mut reply, "success", &t, "");
    }
    Ok(reply)
}

async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    dispatch: &Dispatch<'_>,
) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("Drafts requires macOS".into());
    }
    if !matches!(operation, RUN | ACTION | REFRESH | crate::SEARCH) {
        return Ok(sdk::unchanged());
    }
    if operation != RUN
        && matches!(
            command,
            "open-new-draft"
                | "create-draft-from-clipboard-and-open"
                | "create-draft-from-clipboard-background"
                | "create-draft-from-selection-and-open"
                | "create-draft-from-selection-background"
                | "open-drafts-dictate"
                | "capture"
        )
    {
        return Ok(sdk::unchanged());
    }

    let (operation, feedback) = match (operation, text(route, "verb")) {
        (ACTION, "quicklink-submit") => {
            let name = route["value"]["name"]
                .as_str()
                .ok_or("Missing quicklink name")?;
            let template = route["value"]["link"]
                .as_str()
                .ok_or("Missing quicklink URL")?;
            let link = template.replace(
                "{input}",
                &sdk::encode_component(text(&payload["formValues"], "input")),
            );
            dispatch.claim()?;
            let reply = create_quicklink_host(ctx, name, &link).await?;
            (REFRESH, reply.get("effects").cloned())
        }
        (ACTION, "quicklink-back") => (REFRESH, None),
        _ => (operation, None),
    };

    let mut reply = match command {
        "create-draft-and-open" => {
            handle_create_draft_form(ctx, true, operation, payload, state, route, dispatch).await
        }
        "create-draft-background" => {
            handle_create_draft_form(ctx, false, operation, payload, state, route, dispatch).await
        }
        "open-new-draft" => {
            ensure_drafts_installed(ctx).await?;
            open_drafts_url(ctx, "drafts://create?text=").await?;
            pop_to_root(ctx, true).await;
            hide_window(ctx).await;
            Ok(sdk::no_view("Opened New Draft"))
        }
        "create-draft-from-clipboard-and-open" => handle_create_from_source(ctx, false, true).await,
        "create-draft-from-clipboard-background" => {
            handle_create_from_source(ctx, false, false).await
        }
        "create-draft-from-selection-and-open" => handle_create_from_source(ctx, true, true).await,
        "create-draft-from-selection-background" => {
            handle_create_from_source(ctx, true, false).await
        }
        "open-drafts-dictate" => {
            ensure_drafts_installed(ctx).await?;
            open_drafts_url(ctx, "drafts://x-callback-url/dictate?").await?;
            pop_to_root(ctx, true).await;
            hide_window(ctx).await;
            Ok(sdk::no_view("Opened Drafts Dictation"))
        }
        "workspace-list" => {
            handle_workspace_list(ctx, operation, payload, state, route, dispatch).await
        }
        "action-runner-list" => {
            handle_action_runner_list(ctx, operation, payload, state, route, dispatch).await
        }
        "drafts-list-options" => {
            handle_drafts_list_options(ctx, operation, payload, state, route, dispatch).await
        }
        "quicklink-helper" => handle_quicklink_helper(ctx, operation, state, route, dispatch).await,
        "quicklink-open-draft-creator" => {
            handle_quicklink_open_draft_creator(ctx, operation, state, route, dispatch).await
        }
        "capture" => {
            let content = state["arguments"]["content"].as_str().unwrap_or_default();
            if content.is_empty() {
                return Err("Draft content argument is required".into());
            }
            create_draft_applescript(content, &[]).await?;
            pop_to_root(ctx, true).await;
            Ok(sdk::no_view("Created Draft 👍"))
        }
        "find-drafts" => handle_find_drafts(ctx, operation, state, route, dispatch).await,
        "find-actions" => {
            handle_find_actions(ctx, false, operation, payload, state, route, dispatch).await
        }
        "find-latest-actions" => {
            handle_find_actions(ctx, true, operation, payload, state, route, dispatch).await
        }
        "find-workspace" => handle_find_workspace(ctx, operation, state, route, dispatch).await,
        _ => Err("Unknown Drafts command".into()),
    }?;
    if let Some(effects) = feedback {
        reply["effects"] = effects;
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn recent_tags_preserve_order_and_limit() {
        let existing = vec!["work".into(), "old".into(), "idea".into()];
        let added = vec!["idea".into(), "new".into()];
        assert_eq!(
            merge_recent_tags(&existing, &added),
            vec!["idea", "new", "work", "old"]
        );
    }

    #[test]
    fn reads_drafts_actions_latest_and_workspaces_from_sqlite() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("DraftStore.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ZMANAGEDDRAFT (ZUUID TEXT, ZCONTENT TEXT, ZCREATED_AT REAL, ZCHANGED_AT REAL, ZFLAGGED INTEGER, ZFOLDER INTEGER);
             INSERT INTO ZMANAGEDDRAFT VALUES ('D1', '# Hello World\nBody line', 100.0, 200.0, 1, 0);
             INSERT INTO ZMANAGEDDRAFT VALUES ('D2', 'Trashed Draft', 100.0, 300.0, 0, 10000);
             CREATE TABLE ZMANAGEDACTIONGROUP (ZUUID TEXT, ZNAME TEXT, ZHIDDEN INTEGER, ZVISIBILITY INTEGER, ZCREATED_AT REAL, ZMODIFIED_AT REAL, ZSORT_INDEX INTEGER, ZACTIONDATA TEXT, ZCHANGE_TAG TEXT);
             INSERT INTO ZMANAGEDACTIONGROUP VALUES ('AG1', 'Main', 0, 0, 0, 0, 0, '[{\"uuid\":\"A1\",\"name\":\"Copy MD\",\"actionDescription\":\"Copy as markdown\"}]', '1');
             CREATE TABLE ZMANAGEDACTIONREQUEST (ZACTION_NAME TEXT, ZACTION_UUID TEXT, ZEXECUTED_AT REAL, ZHIDDEN INTEGER);
             INSERT INTO ZMANAGEDACTIONREQUEST VALUES ('Copy MD', 'A1', 500.0, 0);
             CREATE TABLE ZMANAGEDSTORAGE (ZTYPE TEXT, ZVALUE TEXT, ZSORT_INDEX INTEGER);
             INSERT INTO ZMANAGEDSTORAGE VALUES ('workspace', '{\"key\":\"W1\",\"name\":\"Inbox\"}', 0);",
        )
        .unwrap();

        let drafts = query_drafts_from_db(&db_path).unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].uuid, "D1");
        assert_eq!(drafts[0].title, "Hello World");

        let actions = query_all_actions_from_db(&db_path).unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].name, "Copy MD");

        let latest = query_latest_actions_from_db(&db_path).unwrap();
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].uuid, "A1");

        let ws = query_workspaces_from_db(&db_path).unwrap();
        assert_eq!(ws.len(), 1);
        assert_eq!(ws[0].name, "Inbox");
    }
}
