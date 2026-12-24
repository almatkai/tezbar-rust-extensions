use crate::{
    confirm, dropdown_field, field, list, node, now_ms, opt_text, row, section, tag_picker_field,
    text, View, ACTION, REFRESH, RUN,
};
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "index",
    "create",
    "manage-tags",
    "search",
    "export",
    "import-notes",
    "sync",
];

const STORE_NAME: &str = "quick-notes";
pub const MAX_IMPORT_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_IMPORT_FILES: usize = 500;
pub const MAX_SYNC_FILES: usize = 1_000;
pub const MAX_STORE_NOTES: usize = 1_000;
pub const MAX_TAGS: usize = 500;
const MAX_VISIBLE_NOTES: usize = 200;
const MAX_NOTE_PREVIEW_BYTES: usize = 4 * 1024;
const NOTE_ROWS_JSON_BUDGET: usize = 1024 * 1024;
const MAX_TITLE_CHARS: usize = 100;
const MAX_TAG_CHARS: usize = 100;

const TAG_COLORS: &[(&str, &str)] = &[
    ("red", "#ff5c5c"),
    ("orange", "#f59256"),
    ("amber", "#eac03a"),
    ("yellow", "#d3c620"),
    ("lime", "#82c517"),
    ("green", "#04bf68"),
    ("turquoise", "#00c7c7"),
    ("sky", "#00b3ff"),
    ("blue", "#4785ff"),
    ("indigo", "#7b56ff"),
    ("purple", "#a64dff"),
    ("pink", "#ff2ea8"),
];

const NOTE_ICONS: &[&str] = &[
    "Document",
    "Text",
    "Pencil",
    "Bookmark",
    "Book",
    "CheckCircle",
    "Star",
    "LightBulb",
    "Code",
    "List",
    "Calendar",
    "Clock",
    "Tag",
    "Terminal",
    "Folder",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub is_draft: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub managed_dir: Option<String>,
    #[serde(default)]
    pub managed_file: Option<String>,
    #[serde(default)]
    pub managed_sha256: Option<String>,
    #[serde(default)]
    pub readonly_source: Option<String>,
    #[serde(default)]
    pub extra_frontmatter: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotesStore {
    #[serde(default)]
    notes: Vec<Note>,
    #[serde(default)]
    tags: Vec<Tag>,
    #[serde(default = "default_sort")]
    sort: String,
    #[serde(default)]
    show_info_panel: bool,
}

impl Default for NotesStore {
    fn default() -> Self {
        Self {
            notes: Vec::new(),
            tags: Vec::new(),
            sort: default_sort(),
            show_info_panel: false,
        }
    }
}

fn default_sort() -> String {
    "updated".to_string()
}

fn load_store(raw: &Value) -> NotesStore {
    serde_json::from_value(raw.clone()).unwrap_or_default()
}

// Quick Notes coordinates its Markdown journal with storage.json's atomic replace.
static NOTES_LOCK: Mutex<()> = Mutex::new(());

fn notes_store_path(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join(STORE_NAME).join("storage.json")
}

fn read_store_at(path: &Path) -> Result<NotesStore, String> {
    let raw: Value = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(NotesStore::default()),
        Err(e) => return Err(e.to_string()),
    };
    if !raw.is_object() {
        return Err("Storage must be a JSON object".into());
    }
    Ok(load_store(&raw))
}

async fn read_notes_store(ctx: &ExtensionContext) -> Result<NotesStore, String> {
    let path = notes_store_path(ctx);
    tokio::task::spawn_blocking(move || {
        let _lock = NOTES_LOCK.lock().map_err(|e| e.to_string())?;
        read_store_at(&path)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn write_store_at(path: &Path, store: &NotesStore) -> Result<(), String> {
    let parent = path.parent().ok_or("Missing storage folder")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut temp = NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer(temp.as_file_mut(), store).map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.to_string())?;
    // The replacement is visible now. A later directory fsync error must not undo
    // Markdown for the store that readers can already see.
    #[cfg(unix)]
    if let Err(e) = fs::File::open(parent).and_then(|dir| dir.sync_all()) {
        eprintln!("Quick Notes could not sync the storage folder: {e}");
    }
    Ok(())
}

async fn update_notes_store_with<F, T>(
    ctx: &ExtensionContext,
    f: F,
) -> Result<(NotesStore, T), String>
where
    F: FnOnce(&mut NotesStore, &mut FileTransaction) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let path = notes_store_path(ctx);
    tokio::task::spawn_blocking(move || update_notes_store_at(&path, f))
        .await
        .map_err(|e| e.to_string())?
}

fn update_notes_store_at<T>(
    path: &Path,
    f: impl FnOnce(&mut NotesStore, &mut FileTransaction) -> Result<T, String>,
) -> Result<(NotesStore, T), String> {
    let _lock = NOTES_LOCK.lock().map_err(|e| e.to_string())?;
    let mut store = read_store_at(path)?;
    let mut files = FileTransaction::default();
    let result = f(&mut store, &mut files).and_then(|result| {
        write_store_at(path, &store)?;
        Ok(result)
    });
    match result {
        Ok(result) => {
            files.finish(&store);
            Ok((store, result))
        }
        Err(error) => Err(files.rollback(error)),
    }
}

async fn update_notes_store<F>(ctx: &ExtensionContext, f: F) -> Result<NotesStore, String>
where
    F: FnOnce(&mut NotesStore) -> Result<(), String> + Send + 'static,
{
    let (store, ()) = update_notes_store_with(ctx, |store, _| f(store)).await?;
    Ok(store)
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in w[..16].iter_mut().enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (acc, val) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *acc = acc.wrapping_add(val);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn tint_color(name: Option<&str>) -> Option<&'static str> {
    let name = name?;
    TAG_COLORS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, hex)| *hex)
}

fn default_tag_color(index: usize) -> &'static str {
    TAG_COLORS[index % TAG_COLORS.len()].0
}

fn normalize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips only leading blank lines so indentation (e.g., 4-space code blocks) on the first
/// non-empty content line is preserved.
fn strip_leading_blank_lines(text: &str) -> &str {
    let mut rest = text;
    while let Some(pos) = rest.find('\n') {
        if rest[..pos].trim().is_empty() {
            rest = &rest[pos + 1..];
        } else {
            break;
        }
    }
    rest
}

pub fn slugify_title(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in title.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    let stem = out.to_ascii_uppercase();
    if out.is_empty()
        || matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    {
        return "untitled-note".into();
    }
    out
}

fn quote_yaml(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "\\r")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

fn unquote_yaml(value: &str) -> String {
    let t = value.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let mut out = String::new();
        let mut chars = t[1..t.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    match next {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        _ => out.push(next),
                    }
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].replace("''", "'");
    }
    t.to_owned()
}

fn parse_yaml_inline_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .unwrap_or(trimmed)
        .strip_suffix(']')
        .unwrap_or(trimmed);
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;
    for ch in inner.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && quote == Some('"') {
            cur.push(ch);
            escape = true;
            continue;
        }
        match quote {
            Some(q) if ch == q => {
                cur.push(ch);
                quote = None;
            }
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                cur.push(ch);
                quote = Some(ch);
            }
            None if ch == ',' => {
                let v = normalize_single_line(&unquote_yaml(&cur));
                if !v.is_empty() {
                    items.push(v);
                }
                cur.clear();
            }
            None => cur.push(ch),
        }
    }
    let tail = normalize_single_line(&unquote_yaml(&cur));
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn format_local_dt(ms: i64, fmt: &str) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.with_timezone(&Local).format(fmt).to_string())
        .unwrap_or_else(|| "1970-01-01 00:00:00".into())
}

fn parse_frontmatter_date(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp_millis());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        if let Some(dt) = Local.from_local_datetime(&ndt).single() {
            return Some(dt.timestamp_millis());
        }
    }
    if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
            if let Some(dt) = Local.from_local_datetime(&ndt).single() {
                return Some(dt.timestamp_millis());
            }
        }
    }
    None
}

pub fn serialize_note_to_markdown(note: &Note) -> String {
    let mut lines = vec![
        "---".to_string(),
        format!("title: {}", quote_yaml(&note.title)),
        format!(
            "date: {}",
            format_local_dt(note.created_at_ms, "%Y-%m-%d %H:%M:%S")
        ),
    ];
    if let Some(icon) = note.icon.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("icon: {}", quote_yaml(icon)));
    }
    if !note.tags.is_empty() {
        let tag_items: Vec<String> = note.tags.iter().map(|t| quote_yaml(t)).collect();
        lines.push(format!("tags: [{}]", tag_items.join(", ")));
    }
    for extra in &note.extra_frontmatter {
        lines.push(extra.clone());
    }
    lines.push("---".to_string());
    lines.push(String::new());
    let body = strip_leading_blank_lines(&note.body);
    let first_line = body.lines().next().unwrap_or("").trim_end();
    let heading = if first_line == format!("# {}", note.title) {
        String::new()
    } else {
        format!("# {}\n\n", note.title)
    };
    let trailing = if body.is_empty() || body.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{}\n{}{}{}", lines.join("\n"), heading, body, trailing)
}

#[derive(Default, Debug)]
pub struct ParsedMarkdown {
    pub title: Option<String>,
    pub icon: Option<String>,
    pub tags: Option<Vec<String>>,
    pub created_at_ms: Option<i64>,
    pub extra_frontmatter: Vec<String>,
    pub body: String,
    pub has_frontmatter: bool,
}

pub fn parse_markdown_note(content: &str) -> ParsedMarkdown {
    let normalized = content.replace("\r\n", "\n");
    let mut parsed = ParsedMarkdown::default();
    let mut rest = normalized.as_str();

    if let Some(after_open) = normalized
        .strip_prefix("---\n")
        .or_else(|| normalized.strip_prefix("--- \n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm_block = &after_open[..end_idx];
            let tail = &after_open[end_idx + 4..];
            if tail.is_empty() || tail.starts_with('\n') || tail.starts_with(" \n") {
                parsed.has_frontmatter = true;
                rest = tail
                    .trim_start_matches(' ')
                    .strip_prefix('\n')
                    .unwrap_or(tail);
                let fm_lines: Vec<&str> = fm_block.split('\n').collect();
                let mut i = 0usize;
                while i < fm_lines.len() {
                    let line = fm_lines[i];
                    let is_top_level = !line.starts_with([' ', '\t', '-']);
                    if is_top_level {
                        if let Some((k, v)) = line.split_once(':') {
                            let key = k.trim();
                            let val = v.trim();
                            match key {
                                "title" => {
                                    parsed.title = Some(normalize_single_line(&unquote_yaml(val)));
                                    i += 1;
                                    continue;
                                }
                                "icon" => {
                                    parsed.icon = Some(normalize_single_line(&unquote_yaml(val)));
                                    i += 1;
                                    continue;
                                }
                                "date" => {
                                    parsed.created_at_ms = parse_frontmatter_date(val);
                                    i += 1;
                                    continue;
                                }
                                "tags" => {
                                    if val.is_empty() {
                                        let mut block_tags = Vec::new();
                                        i += 1;
                                        while i < fm_lines.len() {
                                            let t = fm_lines[i].trim_start();
                                            if let Some(item) = t.strip_prefix('-') {
                                                let tag =
                                                    normalize_single_line(&unquote_yaml(item));
                                                if !tag.is_empty() {
                                                    block_tags.push(tag);
                                                }
                                                i += 1;
                                            } else {
                                                break;
                                            }
                                        }
                                        parsed.tags = Some(block_tags);
                                        continue;
                                    } else {
                                        parsed.tags = Some(parse_yaml_inline_list(val));
                                        i += 1;
                                        continue;
                                    }
                                }
                                _ => {
                                    parsed.extra_frontmatter.push(line.to_string());
                                    i += 1;
                                    while i < fm_lines.len()
                                        && (fm_lines[i].starts_with([' ', '\t', '-'])
                                            || fm_lines[i].trim().is_empty())
                                    {
                                        parsed.extra_frontmatter.push(fm_lines[i].to_string());
                                        i += 1;
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                    parsed.extra_frontmatter.push(line.to_string());
                    i += 1;
                }
            }
        }
    }

    let mut body = strip_leading_blank_lines(rest)
        .trim_end_matches(['\r', '\n'])
        .to_string();
    if let Some(title) = parsed.title.as_deref() {
        let heading = format!("# {title}");
        if let Some(first_end) = body.find('\n') {
            if body[..first_end].trim_end() == heading {
                body = strip_leading_blank_lines(&body[first_end + 1..]).to_string();
            }
        } else if body.trim_end() == heading {
            body.clear();
        }
    }
    parsed.body = body;
    parsed
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn is_macos_system_root_link(ancestor: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        let expected = if ancestor == Path::new("/tmp") {
            Some(Path::new("private/tmp"))
        } else if ancestor == Path::new("/var") {
            Some(Path::new("private/var"))
        } else if ancestor == Path::new("/etc") {
            Some(Path::new("private/etc"))
        } else {
            None
        };
        if let Some(target) = expected {
            return fs::read_link(ancestor).ok().as_deref() == Some(target);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = ancestor;
    false
}

/// Rejects symlinks anywhere along `path` (from root downward), allowing only macOS's
/// built-in `/tmp`, `/var`, and `/etc` root symlinks to `/private/...`.
fn reject_symlink_ancestors(path: &Path) -> Result<(), String> {
    let ancestors: Vec<&Path> = path.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        #[cfg(windows)]
        if matches!(ancestor.components().next(), Some(Component::Prefix(_)))
            && ancestor.components().count() <= 2
        {
            continue;
        }
        let meta = match fs::symlink_metadata(ancestor) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(format!("Path does not exist: {}", ancestor.display()))
            }
            Err(e) => return Err(format!("Metadata check failed: {e}")),
        };
        if meta.file_type().is_symlink() {
            if is_macos_system_root_link(ancestor) {
                continue;
            }
            return Err(format!(
                "Refusing symlinked path component: {}",
                ancestor.display()
            ));
        }
        if ancestor != path && !meta.is_dir() {
            return Err(format!(
                "Ancestor is not a directory: {}",
                ancestor.display()
            ));
        }
    }
    Ok(())
}

fn resolve_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Folder path is required".into());
    }
    let path = PathBuf::from(trimmed);
    reject_symlink_ancestors(&path)?;
    let meta = fs::symlink_metadata(&path).map_err(|_| format!("Invalid Folder: {trimmed}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("Invalid Folder: {trimmed}"));
    }
    fs::canonicalize(&path).map_err(|e| format!("Invalid Folder {trimmed}: {e}"))
}

fn validate_managed_filename(name: &str) -> Result<&str, String> {
    if name.is_empty() || name.contains('\0') || name.contains('/') || name.contains('\\') {
        return Err("Invalid managed filename".into());
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return Err("Managed filename must be a single path component".into()),
    }
    if !name.to_ascii_lowercase().ends_with(".md") {
        return Err("Managed filename must end with .md".into());
    }
    Ok(name)
}

#[cfg(unix)]
struct DirGuard {
    fd: std::os::fd::OwnedFd,
    canon_dir: PathBuf,
    dev: u64,
    ino: u64,
    staging: std::cell::OnceCell<std::sync::Arc<PrivateStage>>,
}

#[cfg(unix)]
impl DirGuard {
    fn open_component_nofollow(
        parent_fd: Option<std::os::fd::RawFd>,
        name: &str,
    ) -> Result<std::os::fd::OwnedFd, String> {
        use std::ffi::CString;
        use std::os::fd::FromRawFd;
        let c_name = CString::new(name).map_err(|_| "Path component contains NUL".to_string())?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let raw_fd = unsafe {
            match parent_fd {
                Some(pfd) => libc::openat(pfd, c_name.as_ptr(), flags),
                None => libc::open(c_name.as_ptr(), flags),
            }
        };
        if raw_fd < 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!(
                "Refusing unsafe or symlinked directory {name}: {err}"
            ));
        }
        Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(raw_fd) })
    }

    /// Walks from `/` component-by-component using `openat(..., O_DIRECTORY | O_NOFOLLOW)`
    /// so no ancestor or leaf symlink can be traversed or swapped during open.
    fn open(canon_dir: &Path) -> Result<Self, String> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;

        reject_symlink_ancestors(canon_dir)?;
        let mut comps = canon_dir.components().peekable();
        if !matches!(comps.peek(), Some(Component::RootDir)) {
            return Err("Canonical directory must be absolute".into());
        }
        let _ = comps.next();
        let mut fd = Self::open_component_nofollow(None, "/")?;
        for comp in comps {
            match comp {
                Component::Normal(seg) => {
                    let s = seg
                        .to_str()
                        .ok_or_else(|| "Non-UTF-8 directory component".to_string())?;
                    fd = Self::open_component_nofollow(Some(fd.as_raw_fd()), s)?;
                }
                _ => return Err("Unexpected component in canonical directory".into()),
            }
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
            return Err(format!(
                "Failed to stat directory handle: {}",
                std::io::Error::last_os_error()
            ));
        }
        let lstat =
            fs::symlink_metadata(canon_dir).map_err(|e| format!("Directory check failed: {e}"))?;
        let dev = st.st_dev as u64;
        let ino = st.st_ino as u64;
        if (dev, ino) != (lstat.dev(), lstat.ino()) {
            return Err("Directory changed while opening".into());
        }
        Ok(Self {
            fd,
            canon_dir: canon_dir.to_path_buf(),
            dev,
            ino,
            staging: Default::default(),
        })
    }

    fn verify_dir_identity(&self) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;

        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(self.fd.as_raw_fd(), &mut st) } != 0 {
            return Err("Directory handle check failed".into());
        }
        let lstat = fs::symlink_metadata(&self.canon_dir)
            .map_err(|e| format!("Directory check failed: {e}"))?;
        if (st.st_dev as u64, st.st_ino as u64) != (self.dev, self.ino)
            || (lstat.dev(), lstat.ino()) != (self.dev, self.ino)
        {
            return Err("Refusing directory replacement during operation".into());
        }
        Ok(())
    }

    fn stat_nofollow(&self, filename: &str) -> Result<Option<(u64, u64)>, String> {
        use std::ffi::CString;
        use std::os::fd::AsRawFd;

        validate_managed_filename(filename)?;
        let c_name = CString::new(filename).map_err(|_| "Filename contains NUL".to_string())?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                self.fd.as_raw_fd(),
                c_name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOENT) {
                return Ok(None);
            }
            return Err(format!("Stat failed for {filename}: {err}"));
        }
        let kind = st.st_mode & libc::S_IFMT;
        if kind == libc::S_IFLNK {
            return Err(format!("Refusing symlinked file: {filename}"));
        }
        if kind != libc::S_IFREG {
            return Err(format!("Target path is not a regular file: {filename}"));
        }
        Ok(Some((st.st_dev as u64, st.st_ino as u64)))
    }

    fn open_regular_nofollow(
        dir_fd: std::os::fd::RawFd,
        filename: &str,
    ) -> Result<(fs::File, u64, u64), String> {
        use std::ffi::CString;
        use std::os::fd::{FromRawFd, OwnedFd};
        use std::os::unix::fs::MetadataExt;

        validate_managed_filename(filename)?;
        let c_name = CString::new(filename).map_err(|_| "Filename contains NUL".to_string())?;
        let raw_fd = unsafe {
            libc::openat(
                dir_fd,
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if raw_fd < 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("Cannot open {filename}: {err}"));
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let file = fs::File::from(owned);
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err(format!("Target path is not a regular file: {filename}"));
        }
        Ok((file, meta.dev(), meta.ino()))
    }

    fn read_verified_file(&self, filename: &str) -> Result<(Vec<u8>, u64, u64), String> {
        use std::os::fd::AsRawFd;
        Self::read_at(self.fd.as_raw_fd(), filename)
    }

    fn read_at(dir_fd: std::os::fd::RawFd, filename: &str) -> Result<(Vec<u8>, u64, u64), String> {
        let (file, dev, ino) = Self::open_regular_nofollow(dir_fd, filename)?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if meta.len() > MAX_IMPORT_BYTES {
            return Err(format!(
                "Markdown file exceeds {} byte limit",
                MAX_IMPORT_BYTES
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_IMPORT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_IMPORT_BYTES {
            return Err(format!(
                "Markdown file exceeds {} byte limit",
                MAX_IMPORT_BYTES
            ));
        }
        Ok((bytes, dev, ino))
    }

    fn stage_entry(&self) -> Result<DirTempFile, String> {
        if self.staging.get().is_none() {
            let stage = std::sync::Arc::new(PrivateStage::new(self)?);
            let _ = self.staging.set(stage);
        }
        let filename = format!("{}.md", uuid::Uuid::new_v4().simple());
        Ok(DirTempFile {
            dir: self.staging.get().unwrap().clone(),
            name: unix_filename(&filename)?,
            remove_on_drop: false,
        })
    }

    fn stage_temp_in_dir(&self, content: &[u8]) -> Result<DirTempFile, String> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        self.verify_dir_identity()?;
        let mut staged = self.stage_entry()?;
        let raw_fd = unsafe {
            libc::openat(
                staged.dir.fd.as_raw_fd(),
                staged.name.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if raw_fd < 0 {
            return Err(format!(
                "Failed to stage Markdown: {}",
                std::io::Error::last_os_error()
            ));
        }
        staged.remove_on_drop = true;
        let mut file = fs::File::from(unsafe { OwnedFd::from_raw_fd(raw_fd) });
        file.write_all(content)
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("Failed to write staged Markdown: {e}"))?;
        Ok(staged)
    }

    fn capture_verified(
        &self,
        filename: &str,
        expected: &(u64, u64, String),
    ) -> Result<DirTempFile, String> {
        use std::os::fd::AsRawFd;

        let name = unix_filename(filename)?;
        self.verify_dir_identity()?;
        let mut captured = self.stage_entry()?;
        // Keep the live inode open across the move so its number cannot be reused.
        let (_live, dev, ino) = Self::open_regular_nofollow(self.fd.as_raw_fd(), filename)?;
        if (dev, ino) != (expected.0, expected.1) {
            return Err(format!(
                "Managed file {filename} changed on disk; run Sync with Folder first"
            ));
        }
        // Verify the private entry after the move, before allowing it to be discarded.
        let rc = unsafe {
            libc::renameat(
                self.fd.as_raw_fd(),
                name.as_ptr(),
                captured.dir.fd.as_raw_fd(),
                captured.name.as_ptr(),
            )
        };
        if rc != 0 {
            return Err(format!(
                "Cannot stage {filename}: {}",
                std::io::Error::last_os_error()
            ));
        }
        match Self::read_at(captured.dir.fd.as_raw_fd(), captured.name.to_str().unwrap()) {
            Ok((bytes, dev, ino))
                if (dev, ino) == (expected.0, expected.1) && sha256_hex(&bytes) == expected.2 =>
            {
                captured.remove_on_drop = true;
                Ok(captured)
            }
            _ => {
                captured.restore(filename)?;
                Err(format!(
                    "Managed file {filename} changed on disk; run Sync with Folder first"
                ))
            }
        }
    }

    fn dispose_verified(&self, filename: &str, expected: &FileIdentity) -> Result<(), String> {
        drop(self.capture_verified(filename, expected)?);
        Ok(())
    }
}

#[cfg(unix)]
fn unix_filename(filename: &str) -> Result<std::ffi::CString, String> {
    validate_managed_filename(filename)?;
    std::ffi::CString::new(filename).map_err(|_| "Filename contains NUL".into())
}

#[cfg(unix)]
struct PrivateStage {
    parent: std::os::fd::OwnedFd,
    fd: std::os::fd::OwnedFd,
    path: PathBuf,
    name: std::ffi::CString,
}

#[cfg(unix)]
impl PrivateStage {
    fn new(guard: &DirGuard) -> Result<Self, String> {
        use std::os::fd::AsRawFd;

        let parent = guard.fd.try_clone().map_err(|e| e.to_string())?;
        let name = format!(".qn-stage-{}", uuid::Uuid::new_v4().simple());
        let c_name = std::ffi::CString::new(name.as_str()).unwrap();
        let rc = unsafe { libc::mkdirat(parent.as_raw_fd(), c_name.as_ptr(), 0o700) };
        if rc != 0 {
            return Err(format!(
                "Failed to create staging folder: {}",
                std::io::Error::last_os_error()
            ));
        }
        let fd = DirGuard::open_component_nofollow(Some(parent.as_raw_fd()), &name)?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0
            || st.st_uid != unsafe { libc::geteuid() }
            || st.st_mode & 0o777 != 0o700
        {
            return Err("Refusing unsafe staging folder".into());
        }
        Ok(Self {
            parent,
            fd,
            path: guard.canon_dir.join(name),
            name: c_name,
        })
    }
}

#[cfg(unix)]
struct DirTempFile {
    dir: std::sync::Arc<PrivateStage>,
    name: std::ffi::CString,
    remove_on_drop: bool,
}

#[cfg(unix)]
impl DirTempFile {
    fn identity(&self, sha: String) -> Result<FileIdentity, String> {
        use std::os::fd::AsRawFd;
        let (_, dev, ino) =
            DirGuard::open_regular_nofollow(self.dir.fd.as_raw_fd(), self.name.to_str().unwrap())?;
        Ok((dev, ino, sha))
    }

    fn install(&self, filename: &str) -> Result<(), String> {
        use std::os::fd::AsRawFd;

        let name = unix_filename(filename)?;
        let rc = unsafe {
            libc::linkat(
                self.dir.fd.as_raw_fd(),
                self.name.as_ptr(),
                self.dir.parent.as_raw_fd(),
                name.as_ptr(),
                0,
            )
        };
        if rc != 0 {
            return Err(format!(
                "Cannot install {filename}: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn recovery_path(&mut self) -> String {
        self.remove_on_drop = false;
        self.dir
            .path
            .join(self.name.to_str().unwrap())
            .display()
            .to_string()
    }

    fn restore(&mut self, filename: &str) -> Result<(), String> {
        use std::os::fd::AsRawFd;

        let name = unix_filename(filename)?;
        let from = self.dir.fd.as_raw_fd();
        let to = self.dir.parent.as_raw_fd();
        #[cfg(target_os = "macos")]
        let rc = unsafe {
            libc::renameatx_np(
                from,
                self.name.as_ptr(),
                to,
                name.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::renameat2(
                from,
                self.name.as_ptr(),
                to,
                name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let rc = unsafe { libc::linkat(from, self.name.as_ptr(), to, name.as_ptr(), 0) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let recovery = self.recovery_path();
            return Err(format!(
                "Could not restore {filename}: {err}. Preserved at {recovery}"
            ));
        }
        // On platforms using linkat the private link still needs to be removed.
        self.remove_on_drop = cfg!(not(any(target_os = "macos", target_os = "linux")));
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for DirTempFile {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;

        if self.remove_on_drop {
            unsafe { libc::unlinkat(self.dir.fd.as_raw_fd(), self.name.as_ptr(), 0) };
        }
    }
}

#[cfg(unix)]
impl Drop for PrivateStage {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;

        let fd = self.fd.as_raw_fd();
        let parent = self.parent.as_raw_fd();
        unsafe {
            // rmdir leaves a nonempty recovery directory in place.
            let mut opened: libc::stat = std::mem::zeroed();
            let mut named: libc::stat = std::mem::zeroed();
            if libc::fstat(fd, &mut opened) == 0
                && libc::fstatat(
                    parent,
                    self.name.as_ptr(),
                    &mut named,
                    libc::AT_SYMLINK_NOFOLLOW,
                ) == 0
                && (opened.st_dev, opened.st_ino) == (named.st_dev, named.st_ino)
            {
                libc::unlinkat(parent, self.name.as_ptr(), libc::AT_REMOVEDIR);
            }
        }
    }
}

#[cfg(windows)]
struct DirGuard {
    canon_dir: PathBuf,
}

#[cfg(windows)]
type DirTempFile = NamedTempFile;

#[cfg(windows)]
impl DirGuard {
    fn open(canon_dir: &Path) -> Result<Self, String> {
        reject_symlink_ancestors(canon_dir)?;
        let meta =
            fs::symlink_metadata(canon_dir).map_err(|e| format!("Directory check failed: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("Refusing non-directory or symlinked folder".into());
        }
        Ok(Self {
            canon_dir: canon_dir.to_path_buf(),
        })
    }

    fn verify_dir_identity(&self) -> Result<(), String> {
        reject_symlink_ancestors(&self.canon_dir)?;
        let meta = fs::symlink_metadata(&self.canon_dir)
            .map_err(|e| format!("Directory check failed: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("Refusing directory replacement during operation".into());
        }
        Ok(())
    }

    fn check_target(&self, filename: &str) -> Result<PathBuf, String> {
        validate_managed_filename(filename)?;
        let target = self.canon_dir.join(filename);
        let parent = target.parent().ok_or("Missing parent directory")?;
        if fs::canonicalize(parent).map_err(|e| e.to_string())? != self.canon_dir {
            return Err("Refusing cross-path file replacement".into());
        }
        match fs::symlink_metadata(&target) {
            Ok(m) if m.file_type().is_symlink() => {
                Err(format!("Refusing symlinked file: {filename}"))
            }
            Ok(m) if !m.is_file() => Err(format!("Target path is not a regular file: {filename}")),
            Ok(_) | Err(_) => Ok(target),
        }
    }

    fn stat_nofollow(&self, filename: &str) -> Result<Option<(u64, u64)>, String> {
        let target = self.check_target(filename)?;
        match fs::symlink_metadata(&target) {
            Ok(_) => Ok(Some((0, 0))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn read_verified_file(&self, filename: &str) -> Result<(Vec<u8>, u64, u64), String> {
        self.verify_dir_identity()?;
        let target = self.check_target(filename)?;
        let lstat = fs::symlink_metadata(&target).map_err(|e| e.to_string())?;
        if lstat.file_type().is_symlink() || !lstat.is_file() {
            return Err("Refusing symlink or non-regular file".into());
        }
        if lstat.len() > MAX_IMPORT_BYTES {
            return Err(format!(
                "Markdown file exceeds {} byte limit",
                MAX_IMPORT_BYTES
            ));
        }
        let file = fs::File::open(&target).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_IMPORT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_IMPORT_BYTES {
            return Err(format!(
                "Markdown file exceeds {} byte limit",
                MAX_IMPORT_BYTES
            ));
        }
        Ok((bytes, 0, 0))
    }

    fn stage_temp_in_dir(&self, content: &[u8]) -> Result<DirTempFile, String> {
        self.verify_dir_identity()?;
        let mut staged = NamedTempFile::new_in(&self.canon_dir)
            .map_err(|e| format!("Failed to stage file: {e}"))?;
        staged
            .write_all(content)
            .map_err(|e| format!("Failed to write staged file: {e}"))?;
        staged
            .as_file()
            .sync_all()
            .map_err(|e| format!("Failed to sync staged file: {e}"))?;
        Ok(staged)
    }

    fn persist_staged(
        &self,
        staged: DirTempFile,
        filename: &str,
        expected: Option<(u64, u64, String)>,
    ) -> Result<bool, String> {
        self.verify_dir_identity()?;
        let target = self.check_target(filename)?;
        match expected {
            None => {
                staged
                    .persist_noclobber(&target)
                    .map_err(|e| format!("Failed to commit new file: {}", e.error))?;
                Ok(true)
            }
            Some((_, _, exp_sha)) => {
                let (bytes, _, _) = self.read_verified_file(filename)?;
                if sha256_hex(&bytes) != exp_sha {
                    return Err(format!(
                        "Managed file {filename} changed on disk; run Sync with Folder first"
                    ));
                }
                staged
                    .persist(&target)
                    .map_err(|e| format!("Failed to update managed file: {}", e.error))?;
                Ok(false)
            }
        }
    }

    fn dispose_verified(&self, filename: &str, expected: &FileIdentity) -> Result<(), String> {
        self.verify_dir_identity()?;
        let target = self.check_target(filename)?;
        let (bytes, _, _) = self.read_verified_file(filename)?;
        if sha256_hex(&bytes) != expected.2 {
            return Err(format!(
                "Refusing to dispose modified or replaced file: {filename}"
            ));
        }
        #[cfg(any(test, feature = "fixture-desktop"))]
        {
            fs::remove_file(&target).map_err(|e| e.to_string())
        }
        #[cfg(not(any(test, feature = "fixture-desktop")))]
        {
            trash::delete(&target).map_err(|e| e.to_string())
        }
    }
}

fn read_bounded_markdown_file(path: &Path) -> Result<(String, PathBuf), String> {
    let raw_str = path.to_string_lossy();
    if raw_str.trim().is_empty() || raw_str.contains('\0') {
        return Err("Invalid file path".into());
    }
    reject_symlink_ancestors(path)?;
    let canon = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let parent = canon.parent().ok_or("Missing parent directory")?;
    let file_name = canon
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid filename")?;
    let guard = DirGuard::open(parent)?;
    let (bytes, _, _) = guard.read_verified_file(file_name)?;
    let content =
        String::from_utf8(bytes).map_err(|_| "Markdown file must be valid UTF-8".to_string())?;
    Ok((content, canon))
}

fn short_note_id(id: &str) -> String {
    let short: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if short.is_empty() {
        "note".to_string()
    } else {
        short
    }
}

fn managed_name_matches_note(filename: &str, note: &Note) -> bool {
    let slug = slugify_title(&note.title);
    let sid = short_note_id(&note.id);
    if filename == format!("{slug}.md") {
        return true;
    }
    if let Some(stem) = filename.strip_suffix(".md") {
        if stem == format!("{slug}-{sid}") || stem.starts_with(&format!("{slug}-{sid}-")) {
            return true;
        }
    }
    false
}

fn deterministic_unique_filename(
    guard: &DirGuard,
    note: &Note,
    claimed: &HashSet<String>,
) -> Result<String, String> {
    let slug = slugify_title(&note.title);
    let sid = short_note_id(&note.id);
    let first = format!("{slug}.md");
    if !claimed.contains(&first) && guard.stat_nofollow(&first)?.is_none() {
        return Ok(first);
    }
    let second = format!("{slug}-{sid}.md");
    if !claimed.contains(&second) && guard.stat_nofollow(&second)?.is_none() {
        return Ok(second);
    }
    for n in 2..=10_000usize {
        let cand = format!("{slug}-{sid}-{n}.md");
        if !claimed.contains(&cand) && guard.stat_nofollow(&cand)?.is_none() {
            return Ok(cand);
        }
    }
    Err("Could not allocate a unique managed filename".into())
}

struct PlannedWrite {
    filename: String,
    content: String,
    expected_existing_sha256: Option<String>,
}

type FileIdentity = (u64, u64, String);

fn verified_identity(guard: &DirGuard, filename: &str, sha: &str) -> Result<FileIdentity, String> {
    let (bytes, dev, ino) = guard.read_verified_file(filename)?;
    if sha256_hex(&bytes) != sha {
        return Err(format!(
            "Managed file {filename} changed on disk; run Sync with Folder first"
        ));
    }
    Ok((dev, ino, sha.to_owned()))
}

struct StagedWrite {
    staged: DirTempFile,
    filename: String,
    expected: Option<FileIdentity>,
    replacement_sha: String,
    #[cfg(windows)]
    backup_bytes: Option<Vec<u8>>,
}

struct StagedBatch {
    writes: Vec<StagedWrite>,
    guard: DirGuard,
}

struct CommittedWrite {
    filename: String,
    replacement: FileIdentity,
    #[cfg(unix)]
    _staged: DirTempFile, // Keep the replacement inode alive even if the public name disappears.
    #[cfg(unix)]
    original: Option<DirTempFile>,
    #[cfg(windows)]
    backup_bytes: Option<Vec<u8>>,
}

struct CommittedBatch {
    guard: DirGuard,
    writes: Vec<CommittedWrite>,
    cleanup: Vec<OldManagedCleanup>,
}

#[derive(Default)]
struct FileTransaction {
    batches: Vec<CommittedBatch>,
}

impl FileTransaction {
    fn finish(self, store: &NotesStore) {
        for batch in self.batches {
            for item in batch.cleanup {
                let still_owned = store.notes.iter().any(|note| {
                    note.managed_dir.as_deref() == batch.guard.canon_dir.to_str()
                        && note.managed_file.as_deref() == Some(item.filename.as_str())
                });
                if !still_owned {
                    if let Err(e) = batch.guard.dispose_verified(&item.filename, &item.expected) {
                        eprintln!("Quick Notes kept an old Markdown file: {e}");
                    }
                }
            }
        }
    }

    fn rollback(self, mut error: String) -> String {
        for batch in self.batches.into_iter().rev() {
            for entry in batch.writes.into_iter().rev() {
                if let Err(e) = entry.rollback(&batch.guard) {
                    error.push_str(&format!(". Rollback: {e}"));
                }
            }
        }
        error
    }
}

impl StagedBatch {
    fn prepare(guard: DirGuard, planned: Vec<PlannedWrite>) -> Result<Self, String> {
        let mut writes = Vec::with_capacity(planned.len());
        for item in planned {
            #[cfg(windows)]
            let mut backup_bytes = None;
            let expected = match item.expected_existing_sha256 {
                None => {
                    if guard.stat_nofollow(&item.filename)?.is_some() {
                        return Err(format!(
                            "Refusing to overwrite existing file: {}",
                            item.filename
                        ));
                    }
                    None
                }
                Some(sha) => {
                    let (bytes, dev, ino) = guard.read_verified_file(&item.filename)?;
                    if sha256_hex(&bytes) != sha {
                        return Err(format!(
                            "Managed file {} changed on disk; run Sync with Folder first",
                            item.filename
                        ));
                    }
                    #[cfg(windows)]
                    {
                        backup_bytes = Some(bytes);
                    }
                    Some((dev, ino, sha))
                }
            };
            let staged = guard.stage_temp_in_dir(item.content.as_bytes())?;
            writes.push(StagedWrite {
                staged,
                filename: item.filename,
                expected,
                replacement_sha: sha256_hex(item.content.as_bytes()),
                #[cfg(windows)]
                backup_bytes,
            });
        }
        Ok(Self { writes, guard })
    }

    fn commit(
        self,
        files: &mut FileTransaction,
        cleanup: Vec<OldManagedCleanup>,
    ) -> Result<(), String> {
        files.batches.push(CommittedBatch {
            guard: self.guard,
            writes: Vec::new(),
            cleanup,
        });
        let batch = files.batches.last_mut().unwrap();
        for item in self.writes {
            batch.writes.push(item.install(&batch.guard)?);
        }
        Ok(())
    }
}

#[cfg(unix)]
impl StagedWrite {
    fn install(self, guard: &DirGuard) -> Result<CommittedWrite, String> {
        let replacement = self.staged.identity(self.replacement_sha)?;
        let mut original = self
            .expected
            .as_ref()
            .map(|expected| guard.capture_verified(&self.filename, expected))
            .transpose()?;
        if let Err(error) = guard
            .verify_dir_identity()
            .and_then(|()| self.staged.install(&self.filename))
        {
            if let Some(backup) = &mut original {
                if let Err(recovery) = backup.restore(&self.filename) {
                    return Err(format!("{error}. {recovery}"));
                }
            }
            return Err(error);
        }
        Ok(CommittedWrite {
            filename: self.filename,
            replacement,
            _staged: self.staged,
            original,
        })
    }
}

#[cfg(unix)]
impl CommittedWrite {
    fn rollback(mut self, guard: &DirGuard) -> Result<(), String> {
        let mut replacement = match guard.capture_verified(&self.filename, &self.replacement) {
            Ok(replacement) => replacement,
            Err(error) => {
                if let Some(original) = &mut self.original {
                    let recovery = original.recovery_path();
                    return Err(format!("{error}. Original preserved at {recovery}"));
                }
                return Err(error);
            }
        };
        if let Some(original) = &mut self.original {
            if let Err(error) = original.restore(&self.filename) {
                return match replacement.restore(&self.filename) {
                    Ok(()) => Err(error),
                    Err(recovery) => Err(format!("{error}. {recovery}")),
                };
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl StagedWrite {
    fn install(self, guard: &DirGuard) -> Result<CommittedWrite, String> {
        guard.persist_staged(self.staged, &self.filename, self.expected)?;
        Ok(CommittedWrite {
            filename: self.filename,
            replacement: (0, 0, self.replacement_sha),
            backup_bytes: self.backup_bytes,
        })
    }
}

#[cfg(windows)]
impl CommittedWrite {
    fn rollback(self, guard: &DirGuard) -> Result<(), String> {
        verified_identity(guard, &self.filename, &self.replacement.2)?;
        if let Some(bytes) = self.backup_bytes {
            let staged = guard.stage_temp_in_dir(&bytes)?;
            guard.persist_staged(staged, &self.filename, Some(self.replacement))?;
        } else {
            fs::remove_file(guard.check_target(&self.filename)?).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct OldManagedCleanup {
    filename: String,
    expected: FileIdentity,
}

fn prepare_export(canon_dir: &Path, notes: &[Note]) -> Result<StagedBatch, String> {
    let guard = DirGuard::open(canon_dir)?;
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|&a, &b| {
        notes[a]
            .created_at_ms
            .cmp(&notes[b].created_at_ms)
            .then_with(|| notes[a].id.cmp(&notes[b].id))
    });
    let mut claimed = HashSet::new();
    let mut planned = Vec::with_capacity(order.len());
    for idx in order {
        let note = &notes[idx];
        let filename = deterministic_unique_filename(&guard, note, &claimed)?;
        let content = serialize_note_to_markdown(note);
        claimed.insert(filename.clone());
        planned.push(PlannedWrite {
            filename,
            content,
            expected_existing_sha256: None,
        });
    }
    StagedBatch::prepare(guard, planned)
}

/// Plans and stages managed exports inside `canon_dir` and updates `store` metadata BEFORE
/// either `store.json` or any target `.md` file is committed on disk.
fn prepare_managed_exports(
    guard: DirGuard,
    store: &mut NotesStore,
    target_note_ids: Option<&HashSet<String>>,
    skip_already_synced_ids: Option<&HashSet<String>>,
) -> Result<(StagedBatch, Vec<OldManagedCleanup>), String> {
    let canon_dir_str = guard.canon_dir.to_string_lossy().into_owned();
    let mut claimed: HashSet<String> = store
        .notes
        .iter()
        .filter(|n| n.managed_dir.as_deref() == Some(canon_dir_str.as_str()))
        .filter_map(|n| n.managed_file.clone())
        .collect();

    let mut order: Vec<usize> = (0..store.notes.len()).collect();
    order.sort_by(|&a, &b| {
        store.notes[a]
            .created_at_ms
            .cmp(&store.notes[b].created_at_ms)
            .then_with(|| store.notes[a].id.cmp(&store.notes[b].id))
    });

    let mut planned = Vec::new();
    let mut old_to_cleanup = Vec::new();
    for idx in order {
        let note_id = store.notes[idx].id.clone();
        if let Some(filter) = target_note_ids {
            if !filter.contains(&note_id) {
                continue;
            }
        } else if store.notes[idx].readonly_source.is_some()
            && store.notes[idx].managed_dir.as_deref() != Some(canon_dir_str.as_str())
        {
            // Keep unmanaged read-only imports strictly read-only until edited inside Quick Notes.
            continue;
        }
        if let Some(skip) = skip_already_synced_ids {
            if skip.contains(&note_id) {
                continue;
            }
        }

        let current_managed = match (
            store.notes[idx].managed_dir.as_deref(),
            store.notes[idx].managed_file.as_deref(),
        ) {
            (Some(d), Some(f)) if d == canon_dir_str => {
                validate_managed_filename(f)?;
                Some((f.to_string(), store.notes[idx].managed_sha256.clone()))
            }
            _ => None,
        };

        let content = serialize_note_to_markdown(&store.notes[idx]);
        let new_sha = sha256_hex(content.as_bytes());
        if let Some((ref existing_name, ref existing_sha)) = current_managed {
            if managed_name_matches_note(existing_name, &store.notes[idx]) {
                let expected_existing_sha256 = if guard.stat_nofollow(existing_name)?.is_some() {
                    let Some(sha) = existing_sha.clone() else {
                        return Err(format!(
                            "Managed file {existing_name} lacks integrity fingerprint; run Sync with Folder"
                        ));
                    };
                    Some(sha)
                } else {
                    None
                };
                store.notes[idx].managed_sha256 = Some(new_sha);
                planned.push(PlannedWrite {
                    filename: existing_name.clone(),
                    content,
                    expected_existing_sha256,
                });
                continue;
            }
        }

        let new_filename = deterministic_unique_filename(&guard, &store.notes[idx], &claimed)?;
        claimed.insert(new_filename.clone());
        store.notes[idx].managed_dir = Some(canon_dir_str.clone());
        store.notes[idx].managed_file = Some(new_filename.clone());
        store.notes[idx].managed_sha256 = Some(new_sha);
        planned.push(PlannedWrite {
            filename: new_filename.clone(),
            content,
            expected_existing_sha256: None,
        });
        if let Some((old_name, Some(old_sha))) = current_managed {
            if old_name != new_filename {
                if let Ok(expected) = verified_identity(&guard, &old_name, &old_sha) {
                    old_to_cleanup.push(OldManagedCleanup {
                        filename: old_name,
                        expected,
                    });
                }
            }
        }
    }

    let staged = StagedBatch::prepare(guard, planned)?;
    Ok((staged, old_to_cleanup))
}

fn sort_notes(notes: &mut [&Note], sort: &str) {
    match sort {
        "created" => notes.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms)),
        "alphabetical" => {
            notes.sort_by(|a, b| slugify_title(&a.title).cmp(&slugify_title(&b.title)))
        }
        _ => notes.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms)),
    }
}

fn h1_title(body: &str) -> Option<String> {
    body.lines()
        .next()
        .and_then(|l| l.trim().strip_prefix("# "))
        .map(normalize_single_line)
        .filter(|s| !s.is_empty())
}

fn clamp_title(raw: &str) -> String {
    let clean = normalize_single_line(raw);
    if clean.chars().count() <= MAX_TITLE_CHARS {
        return clean;
    }
    clean.chars().take(MAX_TITLE_CHARS).collect()
}

fn unique_title(base: &str, taken: &mut HashSet<String>) -> String {
    let base = clamp_title(base);
    let base = if base.is_empty() {
        "Untitled note".to_string()
    } else {
        base
    };
    if taken.insert(base.clone()) {
        return base;
    }
    let mut i = 1;
    loop {
        let suffix = format!(" ({i})");
        let max_prefix = MAX_TITLE_CHARS.saturating_sub(suffix.chars().count());
        let prefix: String = base.chars().take(max_prefix).collect();
        let candidate = format!("{prefix}{suffix}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        i += 1;
    }
}

fn unique_timestamp(mut ts: i64, taken: &mut HashSet<i64>) -> i64 {
    while !taken.insert(ts) {
        ts += 1;
    }
    ts
}

fn register_tag_if_missing(store: &mut NotesStore, name: &str) {
    let clean = normalize_single_line(name);
    if clean.is_empty() || clean.chars().count() > MAX_TAG_CHARS {
        return;
    }
    let lower = clean.to_lowercase();
    if !store.tags.iter().any(|t| t.name.to_lowercase() == lower) && store.tags.len() < MAX_TAGS {
        store.tags.push(Tag {
            name: clean,
            color: default_tag_color(store.tags.len()).into(),
        });
    }
}

fn note_preview(body: &str) -> String {
    if body.len() <= MAX_NOTE_PREVIEW_BYTES {
        return body.to_owned();
    }
    const SUFFIX: &str = "\n\n? Preview truncated";
    let end = body.floor_char_boundary(MAX_NOTE_PREVIEW_BYTES - SUFFIX.len());
    format!("{}{SUFFIX}", &body[..end])
}

fn build_note_row(view: &mut View, note: &Note, store: &NotesStore, has_file_loc: bool) -> Value {
    let mut action_ids = vec![
        view.action("Edit Note", "open-edit-note", &note.id[..]),
        view.action("Copy Note", "copy-note", &note.id[..]),
    ];
    if has_file_loc {
        action_ids.push(view.action("Open Note Externally", "open-external", &note.id[..]));
    }
    action_ids.push(view.action("New Note", "open-create-note", Value::Null));
    for tag in &store.tags {
        let has = note.tags.iter().any(|t| t == &tag.name);
        let label = if has {
            format!("Remove Tag: {}", tag.name)
        } else {
            format!("Apply Tag: {}", tag.name)
        };
        action_ids.push(view.action(
            &label,
            "toggle-tag",
            json!({"noteId": note.id, "tag": tag.name}),
        ));
    }
    action_ids.push(view.action("New Tag", "open-create-tag", Value::Null));
    action_ids.push(view.action(
        if store.show_info_panel {
            "Hide Info Panel"
        } else {
            "Toggle Info Panel"
        },
        "toggle-info",
        Value::Null,
    ));
    for (key, title) in [
        ("updated", "Sort: Updated At"),
        ("created", "Sort: Created At"),
        ("alphabetical", "Sort: Alphabetical"),
        ("tags", "Sort: Tags"),
    ] {
        action_ids.push(view.action(title, "set-sort", key));
    }
    action_ids.push(view.destructive("Delete Note", "delete-note", &note.id[..]));

    let preview = note_preview(&note.body);
    let detail = if store.show_info_panel {
        let mut meta_children = Vec::new();
        if !note.tags.is_empty() {
            let tag_items: Vec<Value> = note
                .tags
                .iter()
                .map(|t| {
                    let color = store
                        .tags
                        .iter()
                        .find(|st| &st.name == t)
                        .and_then(|st| tint_color(Some(&st.color)));
                    let mut props = json!({"text": t});
                    if let Some(c) = color {
                        props["color"] = json!(c);
                    }
                    node("List.Item.Detail.Metadata.TagList.Item", props, vec![])
                })
                .collect();
            meta_children.push(node(
                "List.Item.Detail.Metadata.TagList",
                json!({"title": "Tags"}),
                tag_items,
            ));
        }
        meta_children.push(node(
            "List.Item.Detail.Metadata.Label",
            json!({"title": "Word Count", "text": word_count(&note.body).to_string()}),
            vec![],
        ));
        meta_children.push(node(
            "List.Item.Detail.Metadata.Label",
            json!({"title": "Created At", "text": format_local_dt(note.created_at_ms, "%B %-d, %Y @ %H:%M")}),
            vec![],
        ));
        meta_children.push(node(
            "List.Item.Detail.Metadata.Label",
            json!({"title": "Updated At", "text": format_local_dt(note.updated_at_ms, "%B %-d, %Y @ %H:%M")}),
            vec![],
        ));
        let meta = node("List.Item.Detail.Metadata", json!({}), meta_children);
        node("List.Item.Detail", json!({"markdown": preview}), vec![meta])
    } else {
        node("List.Item.Detail", json!({"markdown": preview}), vec![])
    };

    let updated_text = format_local_dt(note.updated_at_ms, "%b %-d %H:%M");
    let icon = note.icon.as_deref().map(|i| json!(i));
    row(
        &note.id,
        &note.title,
        "",
        action_ids,
        vec![json!({"text": updated_text})],
        Some(detail),
        icon,
    )
}

fn render_notes_list(state: &mut Value, store: &NotesStore) -> CoreResult {
    let query = text(state, "query").to_owned();
    let filter_tag = text(state, "filterTag").to_owned();
    let has_file_loc = opt_text(&state["preferences"], "fileLocation").is_some();

    let needle = query.trim().to_lowercase();
    let mut filtered: Vec<&Note> = store
        .notes
        .iter()
        .filter(|n| filter_tag.is_empty() || n.tags.iter().any(|t| t == &filter_tag))
        .filter(|n| {
            needle.is_empty()
                || n.title.to_lowercase().contains(&needle)
                || n.body.to_lowercase().contains(&needle)
                || n.tags.iter().any(|t| t.to_lowercase().contains(&needle))
        })
        .collect();
    sort_notes(&mut filtered, &store.sort);
    let total_matching = filtered.len();
    let mut view = View::default();
    let mut sections = Vec::new();
    let mut visible_ids = HashSet::new();
    let mut rows_left = MAX_VISIBLE_NOTES;
    let mut bytes_left = NOTE_ROWS_JSON_BUDGET;
    let mut truncated = false;
    let mut add_section = |title: &str, notes: Vec<&Note>| -> Result<(), String> {
        let mut rows = Vec::new();
        for note in notes {
            if rows_left == 0 || bytes_left == 0 {
                truncated = true;
                break;
            }
            let first_action = view.actions.len();
            let mut item = build_note_row(&mut view, note, store, has_file_loc);
            if store.sort == "tags" && !note.is_draft {
                item["props"]["id"] = json!([&note.id, title].join(":"));
            }
            let cost = serde_json::to_vec(&item).map_err(|e| e.to_string())?.len()
                + serde_json::to_vec(&view.actions[first_action..])
                    .map_err(|e| e.to_string())?
                    .len();
            if cost > bytes_left {
                for action in view.actions.drain(first_action..) {
                    view.routes.remove(text(&action, "id"));
                }
                truncated = true;
                bytes_left = 0;
                break;
            }
            bytes_left -= cost;
            rows_left -= 1;
            visible_ids.insert(note.id.clone());
            rows.push(item);
        }
        if !rows.is_empty() {
            let subtitle = rows.len().to_string();
            sections.push(section(title, &subtitle, rows));
        }
        Ok(())
    };

    add_section(
        "Drafts",
        filtered.iter().copied().filter(|n| n.is_draft).collect(),
    )?;
    let published: Vec<&Note> = filtered.into_iter().filter(|n| !n.is_draft).collect();
    if store.sort == "tags" {
        for tag in store
            .tags
            .iter()
            .filter(|tag| filter_tag.is_empty() || tag.name == filter_tag)
        {
            let tagged = published
                .iter()
                .copied()
                .filter(|n| n.tags.iter().any(|t| t == &tag.name))
                .collect();
            add_section(&tag.name, tagged)?;
        }
        let ungrouped = published
            .iter()
            .copied()
            .filter(|n| {
                !n.tags
                    .iter()
                    .any(|name| store.tags.iter().any(|tag| tag.name == *name))
            })
            .collect();
        add_section("No Tags", ungrouped)?;
    } else {
        let title = match store.sort.as_str() {
            "created" => "Sorting by Created At",
            "alphabetical" => "Sorting Alphabetically",
            _ => "Sorting by Updated At",
        };
        add_section(title, published)?;
    }

    if sections.is_empty() {
        view.action("New Note", "open-create-note", Value::Null);
    }

    let accessory = if !store.tags.is_empty() {
        let dropdown_action = view.action("Filter by Tag", "filter-tag", Value::Null);
        let mut items = vec![node(
            "List.Dropdown.Item",
            json!({"title": "All Notes", "value": ""}),
            vec![],
        )];
        for tag in &store.tags {
            items.push(node(
                "List.Dropdown.Item",
                json!({"title": tag.name, "value": tag.name}),
                vec![],
            ));
        }
        Some(node(
            "List.Dropdown",
            json!({"tooltip": "Tags", "value": filter_tag, "actionId": dropdown_action}),
            items,
        ))
    } else {
        None
    };

    let placeholder = if truncated || visible_ids.len() < total_matching {
        format!(
            "Search for a Note (Showing {} of {total_matching})",
            visible_ids.len()
        )
    } else {
        "Search for a Note".to_string()
    };

    let mut root = list(
        &placeholder,
        &query,
        sections,
        "No notes yet — create a new note",
        None,
        accessory,
    );
    if total_matching != 0 {
        root["props"]["isShowingDetail"] = json!(true);
    }
    Ok(view.finish(state, "Quick Notes", root))
}

fn render_note_form(
    state: &mut Value,
    store: &NotesStore,
    editing: Option<&Note>,
    prefill_title: &str,
    prefill_body: &str,
) -> CoreResult {
    let values = NoteFormValues {
        title: editing.map_or(prefill_title, |n| &n.title).to_owned(),
        icon: editing
            .and_then(|n| n.icon.as_deref())
            .unwrap_or("Document")
            .to_owned(),
        body: editing.map_or(prefill_body, |n| &n.body).to_owned(),
        tags: editing.map_or_else(Vec::new, |n| n.tags.clone()),
    };
    Ok(render_note_form_values(state, store, editing, &values))
}

#[derive(Clone)]
struct NoteFormValues {
    title: String,
    icon: String,
    body: String,
    tags: Vec<String>,
}

fn render_note_form_values(
    state: &mut Value,
    store: &NotesStore,
    editing: Option<&Note>,
    values: &NoteFormValues,
) -> Value {
    let mut view = View::default();
    let token = issue_submit_token(state);
    let route = json!({"token": token, "noteId": editing.map(|n| &n.id)});
    view.submit("Save Note", "submit-note", route.clone());
    view.submit("Save as Draft", "save-draft", route);
    view.action("Create Tag", "open-create-tag", Value::Null);
    view.action("Back to Notes", "back-notes", Value::Null);

    let mut title_field = field(
        "Form.TextField",
        "title",
        "Title",
        json!(values.title),
        true,
    );
    title_field["props"]["placeholder"] = json!("Note Title");

    let icon_choices = NOTE_ICONS
        .iter()
        .map(|name| ((*name).to_string(), (*name).to_string()));
    let icon_field = dropdown_field("icon", "Icon", &values.icon, icon_choices);

    let mut body_field = field("Form.TextArea", "note", "Note", json!(values.body), false);
    body_field["props"]["placeholder"] = json!("Enter Markdown");

    let tag_choices = store.tags.iter().map(|t| (t.name.clone(), t.name.clone()));
    let tags_field = tag_picker_field("tags", "Tags", &values.tags, tag_choices);

    let form_title = if editing.is_some_and(|n| !n.is_draft) {
        "Edit Note"
    } else {
        "Create Note"
    };
    view.form(
        state,
        form_title,
        vec![title_field, icon_field, body_field, tags_field],
    )
}

fn render_tags_list(state: &mut Value, store: &NotesStore) -> CoreResult {
    let query = text(state, "query").to_owned();
    let needle = query.trim().to_lowercase();
    let mut view = View::default();

    let matching: Vec<&Tag> = store
        .tags
        .iter()
        .filter(|t| needle.is_empty() || t.name.to_lowercase().contains(&needle))
        .collect();

    let rows: Vec<Value> = matching
        .iter()
        .map(|tag| {
            let count = store
                .notes
                .iter()
                .filter(|n| n.tags.iter().any(|nt| nt == &tag.name))
                .count();
            let actions = vec![
                view.action("Edit Tag", "open-edit-tag", &tag.name[..]),
                view.action("Create Tag", "open-create-tag", Value::Null),
                view.destructive("Delete Tag", "delete-tag", &tag.name[..]),
            ];
            let acc = vec![json!({
                "text": format!("{count} note{}", if count == 1 { "" } else { "s" })
            })];
            let icon = tint_color(Some(&tag.color))
                .map(|c| json!({"source": "resources/dot.png", "tintColor": c}));
            row(&tag.name, &tag.name, "", actions, acc, None, icon)
        })
        .collect();

    if rows.is_empty() {
        view.action("Create Tag", "open-create-tag", Value::Null);
    }
    let root = list(
        "Search Tags",
        &query,
        rows,
        "No tags yet — create a new tag",
        None,
        None,
    );
    Ok(view.finish(state, "Manage Tags", root))
}

fn render_tag_form(state: &mut Value, store: &NotesStore, editing: Option<&str>) -> CoreResult {
    let existing = editing.and_then(|name| store.tags.iter().find(|t| t.name == name));
    let mut view = View::default();
    view.submit(
        if existing.is_some() {
            "Save Tag"
        } else {
            "Create Tag"
        },
        "submit-tag",
        existing.map(|t| t.name.as_str()).unwrap_or(""),
    );
    view.action("Back", "back-tags", Value::Null);

    let mut name_field = field(
        "Form.TextField",
        "name",
        "Name",
        json!(existing.map(|t| t.name.as_str()).unwrap_or("")),
        true,
    );
    name_field["props"]["placeholder"] = json!("Tag Name");

    let color_val = existing
        .map(|t| t.color.as_str())
        .unwrap_or_else(|| default_tag_color(store.tags.len()));
    let color_choices = TAG_COLORS
        .iter()
        .map(|(name, _)| ((*name).to_string(), (*name).to_string()));
    let color_field = dropdown_field("color", "Color", color_val, color_choices);

    Ok(view.form(
        state,
        if existing.is_some() {
            "Edit Tag"
        } else {
            "Create Tag"
        },
        vec![name_field, color_field],
    ))
}

// The SDK stages and may discard session state after an action has performed IO.
static SUBMIT_TOKENS: std::sync::LazyLock<Mutex<HashSet<uuid::Uuid>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

pub(crate) fn revoke_submit_token(state: &Value) {
    if let Ok(token) = uuid::Uuid::parse_str(text(state, "submitToken")) {
        SUBMIT_TOKENS.lock().unwrap().remove(&token);
    }
}

fn issue_submit_token(state: &mut Value) -> String {
    revoke_submit_token(state);
    let token = uuid::Uuid::new_v4();
    SUBMIT_TOKENS.lock().unwrap().insert(token);
    let token = token.to_string();
    state["submitToken"] = json!(token);
    token
}

fn claim_submit_token<T>(
    token: &str,
    validate: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let token = uuid::Uuid::parse_str(token).map_err(|_| "Action is no longer available")?;
    let mut tokens = SUBMIT_TOKENS.lock().unwrap();
    if !tokens.contains(&token) {
        return Err("Action is no longer available".into());
    }
    let validated = validate()?;
    tokens.remove(&token);
    Ok(validated)
}

fn render_export_form(
    state: &mut Value,
    store: &NotesStore,
    retry_folder: Option<&Path>,
) -> CoreResult {
    let mut view = View::default();
    let token = issue_submit_token(state);
    view.submit("Export Notes", "submit-export", json!(token));
    let mut fields = Vec::new();
    if store.notes.is_empty() {
        fields.push(node(
            "Form.Description",
            json!({"text": "No notes to export. Create a new note before exporting."}),
            vec![],
        ));
    }
    let mut picker = field(
        "Form.FilePicker",
        "folders",
        "Choose Export Folder",
        json!([]),
        false,
    );
    picker["props"]["allowMultipleSelection"] = json!(false);
    picker["props"]["canChooseDirectories"] = json!(true);
    picker["props"]["canChooseFiles"] = json!(false);
    fields.push(picker);
    let mut path_field = field(
        "Form.TextField",
        "folderPath",
        "Or Enter Folder Path",
        json!(retry_folder
            .and_then(Path::to_str)
            .or_else(|| opt_text(&state["preferences"], "fileLocation"))
            .unwrap_or("")),
        false,
    );
    path_field["props"]["placeholder"] = json!("/path/to/export/folder");
    fields.push(path_field);
    Ok(view.form(state, "Export Notes", fields))
}

fn render_import_form(state: &mut Value) -> CoreResult {
    let mut view = View::default();
    view.submit("Import Notes", "submit-import", Value::Null);
    let mut picker = field(
        "Form.FilePicker",
        "files",
        "Choose Markdown Files",
        json!([]),
        false,
    );
    picker["props"]["allowMultipleSelection"] = json!(true);
    picker["props"]["canChooseFiles"] = json!(true);
    picker["props"]["canChooseDirectories"] = json!(false);
    let mut text_field = field(
        "Form.TextField",
        "filePaths",
        "Or Enter File Paths",
        json!(""),
        false,
    );
    text_field["props"]["placeholder"] = json!("Comma-separated .md file paths");
    Ok(view.form(state, "Import Notes", vec![picker, text_field]))
}

fn import_files(
    store: &mut NotesStore,
    files: &[String],
) -> Result<(usize, usize, usize, Vec<String>), String> {
    if files.len() > MAX_IMPORT_FILES {
        return Err(format!(
            "Import batch exceeds maximum of {MAX_IMPORT_FILES} files"
        ));
    }
    let md_files: Vec<&String> = files
        .iter()
        .filter(|p| p.trim().to_ascii_lowercase().ends_with(".md"))
        .collect();
    if md_files.is_empty() {
        return Err("Only .md files can be imported".into());
    }
    if store.notes.len() + md_files.len() > MAX_STORE_NOTES {
        return Err(format!("Store cannot exceed {MAX_STORE_NOTES} notes"));
    }

    let mut taken_titles: HashSet<String> = store.notes.iter().map(|n| n.title.clone()).collect();
    let mut taken_dates: HashSet<i64> = store.notes.iter().map(|n| n.created_at_ms).collect();
    let mut imported = 0usize;
    let mut failed = 0usize;
    let skipped = files.len() - md_files.len();
    let mut imported_ids = Vec::new();
    let now = now_ms();

    for raw_path in md_files {
        let path = Path::new(raw_path.trim());
        let Ok((content, canon_path)) = read_bounded_markdown_file(path) else {
            failed += 1;
            continue;
        };
        let parsed = parse_markdown_note(&content);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(normalize_single_line)
            .filter(|s| !s.is_empty());
        let base_title = stem
            .or_else(|| h1_title(&parsed.body))
            .unwrap_or_else(|| "Untitled note".into());
        let title = unique_title(&base_title, &mut taken_titles);
        let base_ts = parsed.created_at_ms.unwrap_or(now);
        let created_at_ms = unique_timestamp(base_ts, &mut taken_dates);
        let note_tags: Vec<String> = parsed
            .tags
            .unwrap_or_default()
            .into_iter()
            .filter(|t| !t.is_empty() && t.chars().count() <= MAX_TAG_CHARS)
            .collect();
        for t in &note_tags {
            register_tag_if_missing(store, t);
        }
        let id = uuid::Uuid::new_v4().to_string();
        imported_ids.push(id.clone());
        store.notes.push(Note {
            id,
            title,
            icon: Some(
                parsed
                    .icon
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Document".into()),
            ),
            body: parsed.body,
            tags: note_tags,
            is_draft: false,
            created_at_ms,
            updated_at_ms: now,
            managed_dir: None,
            managed_file: None,
            managed_sha256: None,
            readonly_source: Some(canon_path.to_string_lossy().to_string()),
            extra_frontmatter: parsed.extra_frontmatter,
        });
        imported += 1;
    }

    if imported == 0 {
        return Err("Import failed: could not read the selected Markdown files".into());
    }
    Ok((imported, skipped, failed, imported_ids))
}

/// Explicit bounded manual 2-way sync for managed notes + safe read-only import for unmanaged .md files.
/// Preserves custom frontmatter keys and indented code blocks, never overwrites or deletes unmanaged
/// files, rejects symlinks and cross-path replacement, and stages exports before store/file commits.
fn sync_with_folder(
    store: &mut NotesStore,
    canon_dir: &Path,
    files: &mut FileTransaction,
) -> Result<(usize, usize), String> {
    let guard = DirGuard::open(canon_dir)?;
    let entries = fs::read_dir(canon_dir).map_err(|e| format!("Error reading directory: {e}"))?;
    let mut md_names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("Error reading directory entry: {e}"))?;
        let path = entry.path();
        let name_is_md = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if !name_is_md {
            continue;
        }
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Refusing symlinked Markdown file: {}",
                path.display()
            ));
        }
        if meta.is_file() {
            if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                validate_managed_filename(fname)?;
                md_names.push(fname.to_string());
                if md_names.len() > MAX_SYNC_FILES {
                    return Err(format!(
                        "Folder contains more than {MAX_SYNC_FILES} Markdown files; manual sync is bounded to {MAX_SYNC_FILES} files"
                    ));
                }
            }
        }
    }
    md_names.sort();

    let canon_dir_str = canon_dir.to_string_lossy().to_string();
    let existing_md_names: HashSet<String> = md_names.iter().cloned().collect();
    let mut taken_titles: HashSet<String> = store.notes.iter().map(|n| n.title.clone()).collect();
    let mut taken_dates: HashSet<i64> = store.notes.iter().map(|n| n.created_at_ms).collect();
    let mut synced_from_disk_ids = HashSet::new();
    let mut updated_count = 0usize;
    let mut added_count = 0usize;
    let now = now_ms();

    for file_name in md_names {
        let (bytes, _, _) = guard.read_verified_file(&file_name)?;
        let disk_sha = sha256_hex(&bytes);
        let content = String::from_utf8(bytes)
            .map_err(|_| format!("Markdown file {file_name} must be valid UTF-8"))?;
        let canon_file_str = canon_dir.join(&file_name).to_string_lossy().to_string();
        let file_stem = Path::new(&file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(normalize_single_line)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Untitled note".into());

        if let Some(idx) = store.notes.iter().position(|n| {
            n.managed_dir.as_deref() == Some(canon_dir_str.as_str())
                && n.managed_file.as_deref() == Some(file_name.as_str())
        }) {
            // Preserve in-app drafts and avoid lossless-breaking reparse when disk file is unchanged.
            if store.notes[idx].managed_sha256.as_deref() == Some(disk_sha.as_str()) {
                if managed_name_matches_note(&file_name, &store.notes[idx])
                    || store.notes[idx].is_draft
                {
                    synced_from_disk_ids.insert(store.notes[idx].id.clone());
                }
                if !store.notes[idx].is_draft {
                    updated_count += 1;
                }
                continue;
            }
            let parsed = parse_markdown_note(&content);
            let old_title = store.notes[idx].title.clone();
            store.notes[idx].body = parsed.body;
            store.notes[idx].is_draft = false;
            if parsed.has_frontmatter {
                if let Some(tags) = parsed.tags {
                    store.notes[idx].tags = tags
                        .into_iter()
                        .filter(|t| !t.is_empty() && t.chars().count() <= MAX_TAG_CHARS)
                        .collect();
                }
                if let Some(icon) = parsed.icon.filter(|s| !s.is_empty()) {
                    store.notes[idx].icon = Some(icon);
                }
                if let Some(new_title) = parsed
                    .title
                    .as_deref()
                    .map(clamp_title)
                    .filter(|t| !t.is_empty())
                {
                    if new_title != old_title && !taken_titles.contains(&new_title) {
                        taken_titles.remove(&old_title);
                        taken_titles.insert(new_title.clone());
                        store.notes[idx].title = new_title;
                    }
                }
                store.notes[idx].extra_frontmatter = parsed.extra_frontmatter;
            }
            store.notes[idx].managed_sha256 = Some(disk_sha);
            store.notes[idx].updated_at_ms = now;
            if managed_name_matches_note(&file_name, &store.notes[idx]) {
                synced_from_disk_ids.insert(store.notes[idx].id.clone());
            }
            updated_count += 1;
        } else if let Some(idx) = store
            .notes
            .iter()
            .position(|n| n.readonly_source.as_deref() == Some(canon_file_str.as_str()))
        {
            // Once promoted to a managed copy, never overwrite saved edits from the old unmanaged source.
            if store.notes[idx].managed_file.is_some() {
                continue;
            }
            let parsed = parse_markdown_note(&content);
            store.notes[idx].body = parsed.body;
            if parsed.has_frontmatter {
                if let Some(tags) = parsed.tags {
                    store.notes[idx].tags = tags
                        .into_iter()
                        .filter(|t| !t.is_empty() && t.chars().count() <= MAX_TAG_CHARS)
                        .collect();
                }
                if let Some(icon) = parsed.icon.filter(|s| !s.is_empty()) {
                    store.notes[idx].icon = Some(icon);
                }
                store.notes[idx].extra_frontmatter = parsed.extra_frontmatter;
            }
            store.notes[idx].updated_at_ms = now;
            updated_count += 1;
        } else {
            if store.notes.len() >= MAX_STORE_NOTES {
                return Err(format!("Store cannot exceed {MAX_STORE_NOTES} notes"));
            }
            let parsed = parse_markdown_note(&content);
            let base_title = parsed
                .title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| file_stem.clone());
            let title = unique_title(&base_title, &mut taken_titles);
            let created_at_ms =
                unique_timestamp(parsed.created_at_ms.unwrap_or(now), &mut taken_dates);
            let tags: Vec<String> = parsed
                .tags
                .unwrap_or_default()
                .into_iter()
                .filter(|t| !t.is_empty() && t.chars().count() <= MAX_TAG_CHARS)
                .collect();
            store.notes.push(Note {
                id: uuid::Uuid::new_v4().to_string(),
                title,
                icon: Some(
                    parsed
                        .icon
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Document".into()),
                ),
                body: parsed.body,
                tags,
                is_draft: false,
                created_at_ms,
                updated_at_ms: now,
                managed_dir: None,
                managed_file: None,
                managed_sha256: None,
                readonly_source: Some(canon_file_str),
                extra_frontmatter: parsed.extra_frontmatter,
            });
            added_count += 1;
        }
    }

    let all_note_tags: Vec<String> = store
        .notes
        .iter()
        .flat_map(|n| n.tags.iter().cloned())
        .collect();
    for t in all_note_tags {
        register_tag_if_missing(store, &t);
    }

    let (staged, old_to_cleanup) =
        prepare_managed_exports(guard, store, None, Some(&synced_from_disk_ids))?;
    let mut all_md_after = existing_md_names;
    for n in &store.notes {
        if n.managed_dir.as_deref() == Some(canon_dir_str.as_str()) {
            if let Some(ref f) = n.managed_file {
                all_md_after.insert(f.clone());
            }
        }
    }
    if all_md_after.len() > MAX_SYNC_FILES {
        return Err(format!(
            "Folder sync is bounded to {MAX_SYNC_FILES} total Markdown files"
        ));
    }
    staged.commit(files, old_to_cleanup)?;
    Ok((updated_count, added_count))
}

fn resolve_autosave_dir(prefs: &Value) -> Result<Option<PathBuf>, String> {
    let Some(loc) = opt_text(prefs, "fileLocation") else {
        return Ok(None);
    };
    Ok(Some(resolve_dir(loc)?))
}

fn save_note_at(
    path: &Path,
    token: &str,
    target_id: Option<String>,
    values: NoteFormValues,
    save_as_draft: bool,
    autosave_dir: Option<PathBuf>,
) -> Result<NotesStore, (bool, String)> {
    let mut claimed = false;
    update_notes_store_at(path, |store, files| {
        let NoteFormValues {
            title,
            icon,
            body,
            tags,
        } = values;
        let edit_index = claim_submit_token(token, || {
            if store
                .notes
                .iter()
                .any(|n| n.title == title && Some(&n.id) != target_id.as_ref())
            {
                return Err("Title must be unique".into());
            }
            match target_id {
                Some(id) => store
                    .notes
                    .iter()
                    .position(|n| n.id == id)
                    .map(Some)
                    .ok_or_else(|| "Note no longer exists".into()),
                None if store.notes.len() >= MAX_STORE_NOTES => {
                    Err(format!("Store cannot exceed {MAX_STORE_NOTES} notes"))
                }
                None => Ok(None),
            }
        })?;
        claimed = true;

        let now = now_ms();
        let saved_id = if let Some(index) = edit_index {
            let note = &mut store.notes[index];
            note.title = title;
            note.icon = Some(icon);
            note.body = body;
            note.tags = tags;
            note.is_draft = save_as_draft;
            note.updated_at_ms = now;
            note.id.clone()
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            store.notes.push(Note {
                id: id.clone(),
                title,
                icon: Some(icon),
                body,
                tags,
                is_draft: save_as_draft,
                created_at_ms: now,
                updated_at_ms: now,
                managed_dir: None,
                managed_file: None,
                managed_sha256: None,
                readonly_source: None,
                extra_frontmatter: Vec::new(),
            });
            id
        };
        if let (Some(dir), false) = (autosave_dir, save_as_draft) {
            let filter = HashSet::from([saved_id]);
            let (staged, old) =
                prepare_managed_exports(DirGuard::open(&dir)?, store, Some(&filter), None)?;
            staged.commit(files, old)?;
        }
        Ok(())
    })
    .map(|(store, ())| store)
    .map_err(|error| (claimed, error))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command == "sync" {
        if operation != RUN && operation != REFRESH {
            return Ok(sdk::unchanged());
        }
        let loc = opt_text(&state["preferences"], "fileLocation").ok_or(
            "No Auto Save Location Set: configure Auto Save Location in Quick Notes preferences",
        )?;
        let canon_dir = resolve_dir(loc)?;
        let sync_dir = canon_dir.clone();
        let (_, (updated, added)) = update_notes_store_with(ctx, move |store, files| {
            sync_with_folder(store, &sync_dir, files)
        })
        .await?;
        return Ok(sdk::no_view(&format!(
            "Notes Synced ({updated} updated, {added} imported)"
        )));
    }

    if operation == RUN {
        state["screen"] = match command {
            "create" => json!("create-note"),
            "manage-tags" => json!("manage-tags"),
            "export" => json!("export"),
            "import-notes" => json!("import"),
            "search" => {
                state["query"] = json!(text(&payload["argumentValues"], "text"));
                state["filterTag"] = json!(text(&payload["argumentValues"], "tag"));
                json!("notes")
            }
            "index" => json!("notes"),
            _ => return Err("Unknown Quick Notes command".into()),
        };
    }

    if operation == ACTION {
        let verb = text(route, "verb");
        let rval = &route["value"];
        let form = &payload["formValues"];
        match verb {
            "open-create-note" => {
                state["screen"] = json!("create-note");
                state["editingNoteId"] = Value::Null;
            }
            "open-edit-note" => {
                state["screen"] = json!("edit-note");
                state["editingNoteId"] = rval.clone();
            }
            "back-notes" => {
                state["screen"] = json!("notes");
                state["editingNoteId"] = Value::Null;
            }
            "open-create-tag" => {
                state["returnScreen"] = state["screen"].clone();
                state["screen"] = json!("create-tag");
                state["editingTag"] = Value::Null;
            }
            "open-edit-tag" => {
                state["returnScreen"] = state["screen"].clone();
                state["screen"] = json!("edit-tag");
                state["editingTag"] = rval.clone();
            }
            "back-tags" => {
                let target = state["returnScreen"]
                    .as_str()
                    .filter(|s| *s == "notes" || *s == "manage-tags")
                    .unwrap_or("manage-tags")
                    .to_owned();
                state["screen"] = json!(target);
            }
            "copy-note" => {
                let note_id = rval.as_str().unwrap_or_default();
                let store = read_notes_store(ctx).await?;
                let note = store
                    .notes
                    .iter()
                    .find(|n| n.id == note_id)
                    .ok_or("Note no longer exists")?;
                ctx.host("host.clipboard.write", json!({"text": note.body}))
                    .await?;
                return Ok(sdk::unchanged());
            }
            "open-external" => {
                let note_id = rval.as_str().unwrap_or_default();
                let loc = opt_text(&state["preferences"], "fileLocation")
                    .ok_or("No Auto Save Location Set: configure a folder in extension settings")?;
                let canon_dir = resolve_dir(loc)?;
                let canon_dir_str = canon_dir.to_string_lossy().to_string();
                let store = read_notes_store(ctx).await?;
                let note = store
                    .notes
                    .iter()
                    .find(|n| n.id == note_id)
                    .ok_or("Note no longer exists")?;
                let fname = match (note.managed_dir.as_deref(), note.managed_file.as_deref()) {
                    (Some(d), Some(f)) if d == canon_dir_str => {
                        validate_managed_filename(f)?;
                        f
                    }
                    _ => {
                        return Err(
                            "Note File Not Found: save the note or run Sync with Folder first"
                                .into(),
                        )
                    }
                };
                let guard = DirGuard::open(&canon_dir)?;
                let (bytes, _, _) = guard.read_verified_file(fname).map_err(|_| {
                    "Note File Not Found: save the note or run Sync with Folder first".to_string()
                })?;
                let expected_sha = note.managed_sha256.as_deref().ok_or(
                    "Managed note file lacks integrity fingerprint; run Sync with Folder first",
                )?;
                if sha256_hex(&bytes) != expected_sha {
                    return Err(
                        "Managed note file changed on disk; run Sync with Folder first".into(),
                    );
                }
                guard.verify_dir_identity()?;
                let path = canon_dir.join(fname);
                ctx.host("host.shell.open", json!({"target": path.to_string_lossy()}))
                    .await?;
                return Ok(sdk::unchanged());
            }
            "filter-tag" => {
                let chosen = form["value"]
                    .as_str()
                    .or_else(|| payload["value"].as_str())
                    .unwrap_or_default();
                state["filterTag"] = json!(chosen);
            }
            "toggle-info" => {
                update_notes_store(ctx, |store| {
                    store.show_info_panel = !store.show_info_panel;
                    Ok(())
                })
                .await?;
            }
            "set-sort" => {
                let mode = rval.as_str().unwrap_or("updated").to_owned();
                if !matches!(
                    mode.as_str(),
                    "updated" | "created" | "alphabetical" | "tags"
                ) {
                    return Err("Invalid sort option".into());
                }
                update_notes_store(ctx, move |store| {
                    store.sort = mode;
                    Ok(())
                })
                .await?;
            }
            "toggle-tag" => {
                let note_id = text(rval, "noteId").to_owned();
                let tag_name = text(rval, "tag").to_owned();
                let autosave_dir = resolve_autosave_dir(&state["preferences"])?;
                let sync_dir = autosave_dir.clone();
                update_notes_store_with(ctx, move |store, files| {
                    let note = store
                        .notes
                        .iter_mut()
                        .find(|n| n.id == note_id)
                        .ok_or("Note no longer exists")?;
                    if let Some(pos) = note.tags.iter().position(|t| t == &tag_name) {
                        note.tags.remove(pos);
                    } else {
                        note.tags.push(tag_name);
                    }
                    note.updated_at_ms = now_ms();
                    if let Some(ref dir) = sync_dir {
                        let filter = HashSet::from([note_id]);
                        let (staged, old) = prepare_managed_exports(
                            DirGuard::open(dir)?,
                            store,
                            Some(&filter),
                            None,
                        )?;
                        staged.commit(files, old)?;
                    }
                    Ok(())
                })
                .await?;
            }
            "submit-note" | "save-draft" => {
                let save_as_draft = verb == "save-draft";
                let raw_title = form["title"].as_str().unwrap_or_default();
                if raw_title.contains('\0') {
                    return Err("Invalid note title".into());
                }
                let title = normalize_single_line(raw_title);
                if title.is_empty() {
                    return Err("Title is required".into());
                }
                if title.chars().count() > MAX_TITLE_CHARS {
                    return Err(format!(
                        "Title must be {MAX_TITLE_CHARS} characters or fewer"
                    ));
                }
                let icon = opt_text(form, "icon")
                    .map(normalize_single_line)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Document".into());
                let body = form["note"].as_str().unwrap_or_default().to_owned();
                let tags: Vec<String> = form["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(normalize_single_line)
                    .filter(|s| !s.is_empty() && s.chars().count() <= MAX_TAG_CHARS)
                    .collect();
                let values = NoteFormValues {
                    title,
                    icon,
                    body,
                    tags,
                };
                let target_id = rval["noteId"].as_str().map(str::to_owned);
                let token = text(rval, "token").to_owned();
                let autosave_dir = resolve_autosave_dir(&state["preferences"])?;
                let path = notes_store_path(ctx);
                let result = tokio::task::spawn_blocking({
                    let values = values.clone();
                    let target_id = target_id.clone();
                    move || {
                        save_note_at(
                            &path,
                            &token,
                            target_id,
                            values,
                            save_as_draft,
                            autosave_dir,
                        )
                    }
                })
                .await
                .map_err(|e| e.to_string())?;
                let new_store = match result {
                    Ok(store) => store,
                    Err((false, error)) => return Err(error),
                    Err((true, error)) => {
                        // The transaction rolled back. A retry gets a new token and keeps the form input.
                        let store = read_notes_store(ctx).await?;
                        let editing = match target_id {
                            Some(id) => Some(
                                store
                                    .notes
                                    .iter()
                                    .find(|n| n.id == id)
                                    .ok_or("Note no longer exists")?,
                            ),
                            None => None,
                        };
                        let mut reply = render_note_form_values(state, &store, editing, &values);
                        reply["message"] = json!(error);
                        return Ok(reply);
                    }
                };
                state["actions"] = json!({});
                state["submitToken"] = Value::Null;
                let toast = if save_as_draft {
                    "Draft Saved"
                } else {
                    "Note Saved"
                };
                if command == "create" {
                    return Ok(sdk::no_view(toast));
                }
                state["screen"] = json!("notes");
                state["editingNoteId"] = Value::Null;
                let mut reply = render_notes_list(state, &new_store)?;
                reply["message"] = json!(toast);
                return Ok(reply);
            }
            "delete-note" => {
                let note_id = rval.as_str().unwrap_or_default().to_owned();
                let old_store = read_notes_store(ctx).await?;
                let title = old_store
                    .notes
                    .iter()
                    .find(|n| n.id == note_id)
                    .map(|n| n.title.clone())
                    .ok_or("Note no longer exists")?;
                if !confirm(
                    ctx,
                    &format!("Delete \"{title}\"?"),
                    "This action cannot be undone.",
                    "Delete",
                )
                .await?
                {
                    return Ok(sdk::unchanged());
                }
                let autosave_dir = resolve_autosave_dir(&state["preferences"])?;
                let (new_store, ()) = update_notes_store_with(ctx, move |store, files| {
                    let pos = store
                        .notes
                        .iter()
                        .position(|n| n.id == note_id)
                        .ok_or("Note no longer exists")?;
                    let removed = store.notes.remove(pos);
                    if let (Some(dir), Some(filename), Some(sha)) =
                        (autosave_dir, removed.managed_file, removed.managed_sha256)
                    {
                        if removed.managed_dir.as_deref() == dir.to_str() {
                            let guard = DirGuard::open(&dir)?;
                            if let Ok(expected) = verified_identity(&guard, &filename, &sha) {
                                files.batches.push(CommittedBatch {
                                    guard,
                                    writes: Vec::new(),
                                    cleanup: vec![OldManagedCleanup { filename, expected }],
                                });
                            }
                        }
                    }
                    Ok(())
                })
                .await?;
                let mut reply = render_notes_list(state, &new_store)?;
                reply["message"] = json!("Note Deleted");
                return Ok(reply);
            }
            "delete-all-notes" | "delete-all-tags" => {
                return Err("Bulk deletion is disabled; delete individual items instead".into());
            }
            "submit-tag" => {
                let raw_name = form["name"].as_str().unwrap_or_default();
                if raw_name.contains('\0') {
                    return Err("Invalid tag name".into());
                }
                let name = normalize_single_line(raw_name);
                if name.is_empty() {
                    return Err("Tag is required".into());
                }
                if name.chars().count() > MAX_TAG_CHARS {
                    return Err(format!("Tag must be {MAX_TAG_CHARS} characters or fewer"));
                }
                let color = opt_text(form, "color")
                    .filter(|c| TAG_COLORS.iter().any(|(n, _)| n == c))
                    .unwrap_or("blue")
                    .to_owned();
                let old_name = rval.as_str().unwrap_or_default().to_owned();
                let autosave_dir = resolve_autosave_dir(&state["preferences"])?;
                let sync_dir = autosave_dir.clone();
                let (new_store, ()) = update_notes_store_with(ctx, move |store, files| {
                    let lower = name.to_lowercase();
                    if store
                        .tags
                        .iter()
                        .any(|t| t.name.to_lowercase() == lower && t.name != old_name)
                    {
                        return Err("Tag already exists".into());
                    }
                    let mut touched = HashSet::new();
                    if !old_name.is_empty() {
                        if old_name != name {
                            for note in &mut store.notes {
                                let mut changed = false;
                                for nt in &mut note.tags {
                                    if *nt == old_name {
                                        *nt = name.clone();
                                        changed = true;
                                    }
                                }
                                if changed && note.managed_file.is_some() {
                                    touched.insert(note.id.clone());
                                }
                            }
                        }
                        let tag = store
                            .tags
                            .iter_mut()
                            .find(|t| t.name == old_name)
                            .ok_or("Tag no longer exists")?;
                        tag.name = name;
                        tag.color = color;
                    } else {
                        if store.tags.len() >= MAX_TAGS {
                            return Err(format!("Cannot exceed {MAX_TAGS} tags"));
                        }
                        store.tags.push(Tag { name, color });
                    }
                    if let (Some(ref dir), false) = (&sync_dir, touched.is_empty()) {
                        let (staged, old) = prepare_managed_exports(
                            DirGuard::open(dir)?,
                            store,
                            Some(&touched),
                            None,
                        )?;
                        staged.commit(files, old)?;
                    }
                    Ok(())
                })
                .await?;
                let next_screen = state["returnScreen"]
                    .as_str()
                    .filter(|s| *s == "notes" || *s == "manage-tags")
                    .unwrap_or("manage-tags")
                    .to_owned();
                state["screen"] = json!(next_screen);
                state["editingTag"] = Value::Null;
                let mut reply = if next_screen == "notes" {
                    render_notes_list(state, &new_store)?
                } else {
                    render_tags_list(state, &new_store)?
                };
                reply["message"] = json!("Tag Saved");
                return Ok(reply);
            }
            "delete-tag" => {
                let tag_name = rval.as_str().unwrap_or_default().to_owned();
                if !confirm(
                    ctx,
                    &format!("Delete tag \"{tag_name}\"?"),
                    "This tag will be removed from all notes.",
                    "Delete",
                )
                .await?
                {
                    return Ok(sdk::unchanged());
                }
                let autosave_dir = resolve_autosave_dir(&state["preferences"])?;
                let sync_dir = autosave_dir.clone();
                let (new_store, ()) = update_notes_store_with(ctx, move |store, files| {
                    store.tags.retain(|t| t.name != tag_name);
                    let mut touched = HashSet::new();
                    for note in &mut store.notes {
                        let before = note.tags.len();
                        note.tags.retain(|t| t != &tag_name);
                        if note.tags.len() != before && note.managed_file.is_some() {
                            touched.insert(note.id.clone());
                        }
                    }
                    if let (Some(ref dir), false) = (&sync_dir, touched.is_empty()) {
                        let (staged, old) = prepare_managed_exports(
                            DirGuard::open(dir)?,
                            store,
                            Some(&touched),
                            None,
                        )?;
                        staged.commit(files, old)?;
                    }
                    Ok(())
                })
                .await?;
                let mut reply = render_tags_list(state, &new_store)?;
                reply["message"] = json!("Tag Deleted");
                return Ok(reply);
            }
            "submit-export" => {
                let store = read_notes_store(ctx).await?;
                if store.notes.is_empty() {
                    return Err("No Notes to Export".into());
                }
                let folder = form["folders"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| opt_text(form, "folderPath"))
                    .ok_or("Choose an export folder")?;
                let canon_dir = resolve_dir(folder)?;
                claim_submit_token(rval.as_str().unwrap_or_default(), || Ok(()))?;
                let result = prepare_export(&canon_dir, &store.notes).and_then(|staged| {
                    let count = staged.writes.len();
                    let mut files = FileTransaction::default();
                    staged
                        .commit(&mut files, Vec::new())
                        .map_err(|e| files.rollback(e))?;
                    Ok(count)
                });
                match result {
                    Ok(count) => {
                        state["actions"] = json!({});
                        state["submitToken"] = Value::Null;
                        return Ok(sdk::no_view(&format!(
                            "Exported {count} note(s) to {}",
                            canon_dir.display()
                        )));
                    }
                    Err(e) => {
                        let mut reply = render_export_form(state, &store, Some(&canon_dir))?;
                        reply["message"] = json!(e);
                        return Ok(reply);
                    }
                }
            }
            "submit-import" => {
                let mut paths: Vec<String> = form["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                if let Some(raw) = opt_text(form, "filePaths") {
                    for part in raw.split([',', '\n', ';']) {
                        let t = part.trim();
                        if !t.is_empty() {
                            paths.push(t.to_owned());
                        }
                    }
                }
                if paths.is_empty() {
                    return Err("Choose at least one .md file to import".into());
                }
                let autosave_dir = resolve_autosave_dir(&state["preferences"])?;
                let sync_dir = autosave_dir.clone();
                let (_, (imported, skipped, failed)) =
                    update_notes_store_with(ctx, move |store, files| {
                        let (imported, skipped, failed, imported_ids) =
                            import_files(store, &paths)?;
                        if let Some(ref dir) = sync_dir {
                            let filter: HashSet<String> = imported_ids.into_iter().collect();
                            let (staged, old) = prepare_managed_exports(
                                DirGuard::open(dir)?,
                                store,
                                Some(&filter),
                                None,
                            )?;
                            staged.commit(files, old)?;
                        }
                        Ok((imported, skipped, failed))
                    })
                    .await?;
                let mut msg = format!(
                    "{imported} Note{} Imported",
                    if imported == 1 { "" } else { "s" }
                );
                if skipped > 0 || failed > 0 {
                    msg.push_str(&format!(" ({skipped} skipped, {failed} failed)"));
                }
                return Ok(sdk::no_view(&msg));
            }
            _ => return Err("Unsupported Quick Notes action".into()),
        }
    }

    let store = read_notes_store(ctx).await?;
    if !matches!(
        text(state, "screen"),
        "create-note" | "edit-note" | "export"
    ) {
        revoke_submit_token(state);
        state["submitToken"] = Value::Null;
    }
    match text(state, "screen") {
        "create-note" => {
            let prefill_title = text(&state["arguments"], "title").to_owned();
            let prefill_body = text(&state["arguments"], "note").to_owned();
            render_note_form(state, &store, None, &prefill_title, &prefill_body)
        }
        "edit-note" => {
            let target_id = text(state, "editingNoteId");
            let editing = store
                .notes
                .iter()
                .find(|n| n.id == target_id)
                .ok_or("Note no longer exists")?;
            render_note_form(state, &store, Some(editing), "", "")
        }
        "manage-tags" => render_tags_list(state, &store),
        "create-tag" => render_tag_form(state, &store, None),
        "edit-tag" => {
            let editing_tag = state["editingTag"].as_str().map(str::to_owned);
            render_tag_form(state, &store, editing_tag.as_deref())
        }
        "export" => render_export_form(state, &store, None),
        "import" => render_import_form(state),
        _ => render_notes_list(state, &store),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tezbar_extension_sdk::{ExtensionPaths, TestContext};

    fn qn_ctx(dir: &Path) -> TestContext {
        TestContext::new(
            ExtensionPaths {
                package_dir: dir.to_path_buf(),
                data_dir: dir.to_path_buf(),
                temp_dir: dir.to_path_buf(),
            },
            &["clipboard.write", "shell.open", "dialog.confirm"],
        )
    }

    #[cfg(unix)]
    fn planned(filename: &str, content: &str, previous: Option<&str>) -> PlannedWrite {
        PlannedWrite {
            filename: filename.into(),
            content: content.into(),
            expected_existing_sha256: previous.map(|text| sha256_hex(text.as_bytes())),
        }
    }

    #[cfg(unix)]
    #[test]
    fn late_batch_conflict_restores_original_inode_and_removes_own_new_file() {
        use std::os::unix::fs::MetadataExt;

        let temp = tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let original = dir.join("first.md");
        fs::write(&original, "original").unwrap();
        let inode = fs::metadata(&original).unwrap().ino();
        let batch = StagedBatch::prepare(
            DirGuard::open(&dir).unwrap(),
            vec![
                planned("first.md", "replacement", Some("original")),
                planned("second.md", "new note", None),
                planned("occupied.md", "must never appear", None),
            ],
        )
        .unwrap();
        fs::write(dir.join("occupied.md"), "external").unwrap();
        let mut files = FileTransaction::default();
        let err = batch.commit(&mut files, Vec::new()).unwrap_err();
        assert!(err.contains("occupied.md"), "{err}");
        assert_eq!(fs::read_to_string(&original).unwrap(), "replacement");
        assert!(dir.join("second.md").is_file());
        assert_eq!(files.rollback(err.clone()), err);
        assert_eq!(fs::read_to_string(&original).unwrap(), "original");
        assert_eq!(fs::metadata(&original).unwrap().ino(), inode);
        assert!(!dir.join("second.md").exists());
        assert_eq!(
            fs::read_to_string(dir.join("occupied.md")).unwrap(),
            "external"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn leaf_substitutions_survive_update_disposal_and_rollback() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let note = dir.join("note.md");
        fs::write(&note, "original").unwrap();
        let guard = DirGuard::open(&dir).unwrap();
        let disposal = verified_identity(&guard, "note.md", &sha256_hex(b"original")).unwrap();
        let batch = StagedBatch::prepare(guard, vec![planned("note.md", "edit", Some("original"))])
            .unwrap();

        // A same-bytes replacement proves that content equality alone is insufficient.
        fs::rename(&note, dir.join("original.md")).unwrap();
        fs::write(&note, "original").unwrap();
        assert!(batch.guard.dispose_verified("note.md", &disposal).is_err());
        assert_eq!(fs::read_to_string(&note).unwrap(), "original");
        let mut files = FileTransaction::default();
        let error = batch.commit(&mut files, Vec::new()).unwrap_err();
        assert!(files.rollback(error).contains("changed on disk"));
        assert_eq!(fs::read_to_string(&note).unwrap(), "original");

        let batch = StagedBatch::prepare(
            DirGuard::open(&dir).unwrap(),
            vec![
                planned("new.md", "created", None),
                planned("note.md", "updated", Some("original")),
            ],
        )
        .unwrap();
        let mut files = FileTransaction::default();
        batch.commit(&mut files, Vec::new()).unwrap();
        fs::rename(dir.join("new.md"), dir.join("moved-new.md")).unwrap();
        fs::write(dir.join("new.md"), "created").unwrap();
        fs::rename(&note, dir.join("moved-update.md")).unwrap();
        symlink(dir.join("original.md"), &note).unwrap();
        let error = files.rollback("injected failure".into());
        assert!(error.contains("Original preserved at"), "{error}");
        assert!(fs::symlink_metadata(&note).unwrap().is_symlink());
        assert_eq!(
            fs::read_to_string(dir.join("original.md")).unwrap(),
            "original"
        );
        assert_eq!(fs::read_to_string(dir.join("new.md")).unwrap(), "created");
        let recovery = error
            .split("Original preserved at ")
            .nth(1)
            .unwrap()
            .split(". Rollback: ")
            .next()
            .unwrap();
        assert_eq!(fs::read_to_string(recovery).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn an_occupant_arriving_after_capture_blocks_install_and_restore() {
        let temp = tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let note = dir.join("note.md");
        fs::write(&note, "original").unwrap();
        let guard = DirGuard::open(&dir).unwrap();
        let staged = guard.stage_temp_in_dir(b"proposed").unwrap();
        let expected = verified_identity(&guard, "note.md", &sha256_hex(b"original")).unwrap();
        let mut original = guard.capture_verified("note.md", &expected).unwrap();
        fs::write(&note, "arriving occupant").unwrap();

        assert!(staged.install("note.md").is_err());
        let error = original.restore("note.md").unwrap_err();
        let (_, recovery) = error.split_once("Preserved at ").unwrap();
        drop(original);
        drop(staged);
        drop(guard);
        assert_eq!(fs::read_to_string(recovery).unwrap(), "original");
        assert_eq!(fs::read_to_string(&note).unwrap(), "arriving occupant");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn store_persist_failure_after_markdown_commit_rolls_back_files() {
        let data = tempdir().unwrap();
        let export = tempdir().unwrap();
        let dir = export.path().canonicalize().unwrap();
        let ctx = qn_ctx(data.path());
        let path = notes_store_path(&ctx.context);
        let before = NotesStore {
            sort: "created".into(),
            ..NotesStore::default()
        };
        write_store_at(&path, &before).unwrap();
        let saved_path = path.with_extension("before");
        let (path_for_fault, saved_for_fault) = (path.clone(), saved_path.clone());
        let note = dir.join("note.md");
        fs::write(&note, "before").unwrap();

        let result = update_notes_store_with(&ctx.context, move |store, files| {
            store.sort = "alphabetical".into();
            let batch = StagedBatch::prepare(
                DirGuard::open(&dir).unwrap(),
                vec![
                    planned("note.md", "after", Some("before")),
                    planned("new.md", "new", None),
                ],
            )?;
            batch.commit(files, Vec::new())?;
            assert_eq!(fs::read_to_string(dir.join("note.md")).unwrap(), "after");
            assert!(dir.join("new.md").is_file());
            // Force the real temp-file persist to fail at the store destination.
            fs::rename(&path_for_fault, &saved_for_fault).unwrap();
            fs::create_dir(&path_for_fault).unwrap();
            Ok(())
        })
        .await;
        assert!(result.is_err());
        assert!(path.is_dir());
        assert_eq!(read_store_at(&saved_path).unwrap().sort, "created");
        assert_eq!(fs::read_to_string(&note).unwrap(), "before");
        assert!(!note.with_file_name("new.md").exists());
    }

    #[tokio::test]
    async fn export_fence_survives_discarded_session_state_and_allows_fresh_form() {
        let data = tempdir().unwrap();
        let export = tempdir().unwrap();
        let dir = export.path().canonicalize().unwrap();
        let ctx = qn_ctx(data.path());
        let store = NotesStore {
            notes: vec![Note {
                id: "fixture".into(),
                title: "Note".into(),
                body: "fixture text".into(),
                icon: None,
                tags: vec![],
                is_draft: false,
                created_at_ms: 1,
                updated_at_ms: 1,
                managed_dir: None,
                managed_file: None,
                managed_sha256: None,
                readonly_source: None,
                extra_frontmatter: vec![],
            }],
            ..NotesStore::default()
        };
        write_store_at(&notes_store_path(&ctx.context), &store).unwrap();
        let mut state = json!({"screen": "export"});
        render_export_form(&mut state, &store, None).unwrap();
        let route = state["actions"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .clone();
        let payload = json!({"formValues": {"folderPath": dir}});
        let mut staged = state.clone();
        assert_eq!(
            handle(
                &ctx.context,
                "export",
                ACTION,
                &payload,
                &mut staged,
                &route
            )
            .await
            .unwrap()["mode"],
            "no-view"
        );
        assert!(
            handle(&ctx.context, "export", ACTION, &payload, &mut state, &route)
                .await
                .unwrap_err()
                .contains("no longer available")
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        render_export_form(&mut state, &store, None).unwrap();
        let fresh = state["actions"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .clone();
        assert_eq!(
            handle(&ctx.context, "export", ACTION, &payload, &mut state, &fresh)
                .await
                .unwrap()["mode"],
            "no-view"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn cancelled_persisted_note_save_rejects_both_actions_from_the_old_form() {
        use crate::Port;
        use std::{
            sync::{mpsc, Arc},
            task::{Context, Wake, Waker},
            time::Duration,
        };
        use tezbar_extension_sdk::Extension;

        struct WorkerFinished(mpsc::Sender<()>);

        impl Wake for WorkerFinished {
            fn wake(self: Arc<Self>) {
                let _ = self.0.send(());
            }
        }

        let port = Port::QuickNotes;
        for first in ["Save Note", "Save as Draft"] {
            let temp = tempdir().unwrap();
            let ctx = qn_ctx(temp.path());
            let mut state = json!({});
            let form = port
                .handle(&ctx.context, "create", RUN, &json!({}), &mut state)
                .await
                .unwrap();
            let action_id = |title: &str| {
                form["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|action| action["title"] == title)
                    .unwrap()["id"]
                    .as_str()
                    .unwrap()
            };
            let payload =
                json!({"actionId": action_id(first), "formValues": {"title": "Committed"}});
            let mut staged = state.clone();
            let mut action = port.handle(&ctx.context, "create", ACTION, &payload, &mut staged);
            let (finished, completion) = mpsc::channel();
            let waker = Waker::from(Arc::new(WorkerFinished(finished)));
            // Force the first poll to stop at the real blocking transaction. Its wake
            // arrives after the worker completes, while the staged response stays unpolled.
            {
                let _lock = NOTES_LOCK.lock().unwrap();
                assert!(action
                    .as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending());
            }
            completion.recv_timeout(Duration::from_secs(10)).unwrap();
            let path = notes_store_path(&ctx.context);
            let saved = read_store_at(&path).unwrap().notes;
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].title, "Committed");
            assert_eq!(saved[0].is_draft, first == "Save as Draft");
            drop(action);
            drop(staged);

            for title in ["Save Note", "Save as Draft"] {
                let replay =
                    json!({"actionId": action_id(title), "formValues": {"title": "Replay"}});
                assert!(port
                    .handle(&ctx.context, "create", ACTION, &replay, &mut state)
                    .await
                    .unwrap_err()
                    .contains("no longer available"));
            }
            assert_eq!(read_store_at(&path).unwrap().notes, saved);

            let fresh = port
                .handle(&ctx.context, "create", RUN, &json!({}), &mut state)
                .await
                .unwrap();
            let fresh_id = fresh["actions"][0]["id"].clone();
            for (title, error) in [
                ("", "Title is required"),
                ("Committed", "Title must be unique"),
            ] {
                let invalid = json!({"actionId": fresh_id, "formValues": {"title": title}});
                assert_eq!(
                    port.handle(&ctx.context, "create", ACTION, &invalid, &mut state)
                        .await
                        .unwrap_err(),
                    error
                );
            }
            let retry = json!({"actionId": fresh_id, "formValues": {"title": "Fresh"}});
            assert_eq!(
                port.handle(&ctx.context, "create", ACTION, &retry, &mut state)
                    .await
                    .unwrap()["mode"],
                "no-view"
            );
            assert!(state["actions"].as_object().unwrap().is_empty());
            let notes = read_store_at(&path).unwrap().notes;
            assert_eq!(notes.len(), 2);
            assert_eq!(notes[0], saved[0]);
            assert_eq!(notes[1].title, "Fresh");
        }
    }

    #[cfg(unix)]
    #[test]
    fn byte_identical_replacement_before_preflight_remains_managed() {
        let temp = tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let note = dir.join("note.md");
        fs::write(&note, "original").unwrap();
        fs::rename(&note, dir.join("moved.md")).unwrap();
        fs::write(&note, "original").unwrap();

        let batch = StagedBatch::prepare(
            DirGuard::open(&dir).unwrap(),
            vec![planned("note.md", "updated", Some("original"))],
        )
        .unwrap();
        let mut files = FileTransaction::default();
        batch.commit(&mut files, Vec::new()).unwrap();
        files.finish(&NotesStore::default());
        assert_eq!(fs::read_to_string(&note).unwrap(), "updated");
        assert_eq!(
            fs::read_to_string(dir.join("moved.md")).unwrap(),
            "original"
        );
    }

    #[test]
    fn sha256_matches_nist_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn frontmatter_preserves_custom_keys_and_indented_code_blocks() {
        let raw = "---\ntitle: \"Indented Code\"\ndate: 2023-11-14 22:13:20\nicon: \"Code\"\ntags:\n  - rust\nauthor: alice\nmeta:\n  - one\n  - two\n---\n\n# Indented Code\n\n    fn main() {\n        println!(\"hi\");\n    }\n";
        let parsed = parse_markdown_note(raw);
        assert!(parsed.has_frontmatter);
        assert_eq!(parsed.title.as_deref(), Some("Indented Code"));
        assert_eq!(parsed.tags.as_ref().unwrap(), &vec!["rust"]);
        assert_eq!(
            parsed.extra_frontmatter,
            vec!["author: alice", "meta:", "  - one", "  - two"]
        );
        assert_eq!(
            parsed.body,
            "    fn main() {\n        println!(\"hi\");\n    }"
        );

        let note = Note {
            id: "n1".into(),
            title: parsed.title.unwrap(),
            icon: parsed.icon,
            body: parsed.body.clone(),
            tags: parsed.tags.unwrap(),
            is_draft: false,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_100_000,
            managed_dir: None,
            managed_file: None,
            managed_sha256: None,
            readonly_source: None,
            extra_frontmatter: parsed.extra_frontmatter,
        };
        let md = serialize_note_to_markdown(&note);
        assert!(md.contains("author: alice\nmeta:\n  - one\n  - two\n---"));
        assert!(md.contains("\n    fn main() {\n"));
        let reparsed = parse_markdown_note(&md);
        assert_eq!(reparsed.body, note.body);
        assert_eq!(reparsed.extra_frontmatter, note.extra_frontmatter);
    }

    #[test]
    fn slugify_guards_reserved_and_traversal() {
        assert_eq!(slugify_title("../../etc/passwd"), "etc-passwd");
        assert_eq!(slugify_title("CON"), "untitled-note");
        assert_eq!(slugify_title("NUL"), "untitled-note");
        assert_eq!(slugify_title("   "), "untitled-note");
        assert_eq!(slugify_title("My Quick Note!"), "my-quick-note");
    }

    #[test]
    fn export_preserves_unrelated_markdown_and_assigns_deterministic_unique_names() {
        let dir = tempdir().unwrap();
        let canon = resolve_dir(&dir.path().to_string_lossy()).unwrap();
        let unrelated = canon.join("my-note.md");
        fs::write(&unrelated, "# Unrelated\n\nDo not overwrite me").unwrap();

        let n1 = Note {
            id: "11111111-aaaa-bbbb-cccc-000000000001".into(),
            title: "My Note".into(),
            icon: Some("Document".into()),
            body: "Body 1".into(),
            tags: vec![],
            is_draft: false,
            created_at_ms: 100,
            updated_at_ms: 100,
            managed_dir: None,
            managed_file: None,
            managed_sha256: None,
            readonly_source: None,
            extra_frontmatter: Vec::new(),
        };
        let n2 = Note {
            id: "22222222-aaaa-bbbb-cccc-000000000002".into(),
            title: "My Note?".into(),
            icon: Some("Document".into()),
            body: "Body 2".into(),
            tags: vec![],
            is_draft: false,
            created_at_ms: 200,
            updated_at_ms: 200,
            managed_dir: None,
            managed_file: None,
            managed_sha256: None,
            readonly_source: None,
            extra_frontmatter: Vec::new(),
        };

        let staged = prepare_export(&canon, &[n2, n1]).unwrap();
        let count = staged.writes.len();
        staged
            .commit(&mut FileTransaction::default(), Vec::new())
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            fs::read_to_string(&unrelated).unwrap(),
            "# Unrelated\n\nDo not overwrite me"
        );
        assert!(canon.join("my-note-11111111.md").is_file());
        assert!(canon.join("my-note-22222222.md").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_ancestors_as_well_as_leaf_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().unwrap();
        let real_parent = dir.path().join("real-parent");
        let real_sub = real_parent.join("sub");
        fs::create_dir_all(&real_sub).unwrap();
        let real_md = real_sub.join("note.md");
        fs::write(&real_md, "# Real\n\nContent").unwrap();

        let alias = dir.path().join("alias");
        symlink(&real_parent, &alias).unwrap();

        // Ancestor symlink `alias/sub` must be rejected by resolve_dir
        assert!(resolve_dir(&alias.join("sub").to_string_lossy()).is_err());
        // Ancestor symlink `alias/sub/note.md` must be rejected by import
        let mut store = NotesStore::default();
        assert!(import_files(
            &mut store,
            &[alias.join("sub").join("note.md").to_string_lossy().into()]
        )
        .is_err());

        // Leaf symlink in sync dir must be rejected
        let sync_dir = dir.path().join("sync");
        fs::create_dir(&sync_dir).unwrap();
        symlink(&real_md, sync_dir.join("leak.md")).unwrap();
        let canon_sync = resolve_dir(&sync_dir.to_string_lossy()).unwrap();
        assert!(
            sync_with_folder(&mut store, &canon_sync, &mut FileTransaction::default()).is_err()
        );
    }

    #[tokio::test]
    async fn editing_readonly_sync_note_does_not_get_overwritten_on_next_sync() {
        let dir = tempdir().unwrap();
        let sync_dir = dir.path().join("sync");
        fs::create_dir(&sync_dir).unwrap();
        let unmanaged = sync_dir.join("draft-note.md");
        fs::write(
            &unmanaged,
            "---\ntitle: \"Draft Note\"\n---\n\nOriginal unmanaged body\n",
        )
        .unwrap();

        let t = qn_ctx(dir.path());
        let mut s = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": ""
        });

        // 1. Manual sync imports unmanaged draft-note.md read-only.
        let r1 = t
            .run(handle(
                &t.context,
                "sync",
                RUN,
                &json!({}),
                &mut s,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(r1["message"], "Notes Synced (0 updated, 1 imported)");
        let store = t.run(read_notes_store(&t.context)).await.unwrap();
        let note_id = store.notes[0].id.clone();

        // 2. User edits imported note in Tezbar -> writes managed draft-note-<id>.md without touching draft-note.md.
        let mut es = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": "",
            "screen": "edit-note",
            "editingNoteId": note_id
        });
        let ef = t
            .run(handle(
                &t.context,
                "index",
                REFRESH,
                &json!({}),
                &mut es,
                &Value::Null,
            ))
            .await
            .unwrap();
        let save_id = ef["actions"][0]["id"].as_str().unwrap().to_string();
        let save_route = es["actions"][&save_id].clone();
        t.run(handle(
            &t.context,
            "index",
            ACTION,
            &json!({"actionId": save_id, "formValues": {"title": "Draft Note", "note": "Edited in Tezbar", "icon": "Document", "tags": []}}),
            &mut es,
            &save_route,
        ))
        .await
        .unwrap();
        let managed_copy = sync_dir.join(format!("draft-note-{}.md", short_note_id(&note_id)));
        assert!(managed_copy.is_file());
        assert!(fs::read_to_string(&managed_copy)
            .unwrap()
            .contains("Edited in Tezbar"));

        // 3. Subsequent sync MUST preserve "Edited in Tezbar" and NOT overwrite it from draft.md or duplicate.
        let r2 = t
            .run(handle(
                &t.context,
                "sync",
                RUN,
                &json!({}),
                &mut s,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(r2["message"], "Notes Synced (1 updated, 0 imported)");
        let after = t.run(read_notes_store(&t.context)).await.unwrap();
        assert_eq!(after.notes.len(), 1);
        assert_eq!(after.notes[0].body, "Edited in Tezbar");
        assert!(fs::read_to_string(&unmanaged)
            .unwrap()
            .contains("Original unmanaged body"));
    }

    #[tokio::test]
    async fn replaced_managed_file_is_neither_overwritten_nor_trashed() {
        let dir = tempdir().unwrap();
        let sync_dir = dir.path().join("sync");
        fs::create_dir(&sync_dir).unwrap();

        let t = qn_ctx(dir.path());
        let mut s = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": ""
        });
        let form = t
            .run(handle(
                &t.context,
                "create",
                RUN,
                &json!({}),
                &mut s,
                &Value::Null,
            ))
            .await
            .unwrap();
        let save_id = form["actions"][0]["id"].as_str().unwrap().to_string();
        let route = s["actions"][&save_id].clone();
        t.run(handle(
            &t.context,
            "create",
            ACTION,
            &json!({"actionId": save_id, "formValues": {"title": "Alpha", "note": "V1", "icon": "Document", "tags": []}}),
            &mut s,
            &route,
        ))
        .await
        .unwrap();

        let alpha_path = sync_dir.join("alpha.md");
        let original = fs::read(&alpha_path).unwrap();
        // An external editor replaces the managed file's contents.
        fs::write(&alpha_path, "# Unrelated Replacement\n\nHands off!").unwrap();

        let store = t.run(read_notes_store(&t.context)).await.unwrap();
        let note_id = store.notes[0].id.clone();

        // Attempt to edit without syncing -> MUST refuse to overwrite unrelated replacement!
        let mut es = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": "",
            "screen": "edit-note",
            "editingNoteId": note_id
        });
        let ef = t
            .run(handle(
                &t.context,
                "index",
                REFRESH,
                &json!({}),
                &mut es,
                &Value::Null,
            ))
            .await
            .unwrap();
        let sid = ef["actions"][0]["id"].as_str().unwrap().to_string();
        let sroute = es["actions"][&sid].clone();
        let failed_form = t
            .run(handle(
                &t.context,
                "index",
                ACTION,
                &json!({"actionId": sid, "formValues": {"title": "Alpha", "note": "V2", "icon": "Document", "tags": []}}),
                &mut es,
                &sroute,
            ))
            .await
            .unwrap();
        assert!(failed_form["message"]
            .as_str()
            .unwrap()
            .contains("changed on disk"));
        let retry_id = failed_form["actions"][0]["id"].as_str().unwrap();
        assert_ne!(retry_id, sid);
        let retry = es["actions"][retry_id].clone();
        assert_ne!(retry["value"]["token"], sroute["value"]["token"]);
        let payload = json!({"formValues": {"title": "Alpha", "note": "V2"}});
        assert!(
            handle(&t.context, "index", ACTION, &payload, &mut es, &sroute)
                .await
                .unwrap_err()
                .contains("no longer available")
        );
        assert_eq!(
            fs::read_to_string(&alpha_path).unwrap(),
            "# Unrelated Replacement\n\nHands off!"
        );

        fs::write(&alpha_path, original).unwrap();
        let updated = handle(&t.context, "index", ACTION, &payload, &mut es, &retry)
            .await
            .unwrap();
        assert_eq!(updated["message"], "Note Saved");
        let notes = read_store_at(&notes_store_path(&t.context)).unwrap().notes;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, note_id);
        assert_eq!(notes[0].body, "V2");
        fs::write(&alpha_path, "# Unrelated Replacement\n\nHands off!").unwrap();

        // Deleting the note in Tezbar MUST NOT trash the unrelated replacement file at alpha.md!
        t.reply(Ok(json!({"response": 1})));
        let mut ls = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": "",
            "screen": "notes"
        });
        let lv = t
            .run(handle(
                &t.context,
                "index",
                REFRESH,
                &json!({}),
                &mut ls,
                &Value::Null,
            ))
            .await
            .unwrap();
        let del_id = lv["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["title"] == "Delete Note")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let del_route = ls["actions"][&del_id].clone();
        t.run(handle(
            &t.context,
            "index",
            ACTION,
            &json!({"actionId": del_id}),
            &mut ls,
            &del_route,
        ))
        .await
        .unwrap();
        assert_eq!(
            fs::read_to_string(&alpha_path).unwrap(),
            "# Unrelated Replacement\n\nHands off!"
        );
    }

    #[tokio::test]
    async fn draft_workflow_and_store_sync_limits_work() {
        let dir = tempdir().unwrap();
        let t = qn_ctx(dir.path());
        let mut s = json!({
            "preferences": {},
            "arguments": {},
            "launchContext": {},
            "query": ""
        });
        let form = t
            .run(handle(
                &t.context,
                "create",
                RUN,
                &json!({}),
                &mut s,
                &Value::Null,
            ))
            .await
            .unwrap();
        let draft_id = form["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["title"] == "Save as Draft")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let draft_route = s["actions"][&draft_id].clone();
        let res = t
            .run(handle(
                &t.context,
                "create",
                ACTION,
                &json!({"actionId": draft_id, "formValues": {"title": "WIP Draft", "note": "Scratchpad", "icon": "Document", "tags": []}}),
                &mut s,
                &draft_route,
            ))
            .await
            .unwrap();
        assert_eq!(res["message"], "Draft Saved");

        let mut idx_state = json!({
            "preferences": {},
            "arguments": {},
            "launchContext": {},
            "query": ""
        });
        let list_view = t
            .run(handle(
                &t.context,
                "index",
                RUN,
                &json!({}),
                &mut idx_state,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(list_view["root"]["children"][0]["props"]["title"], "Drafts");
    }

    #[tokio::test]
    async fn draft_edit_on_managed_note_survives_sync_and_total_files_stay_bounded() {
        let dir = tempdir().unwrap();
        let sync_dir = dir.path().join("sync");
        fs::create_dir(&sync_dir).unwrap();
        let t = qn_ctx(dir.path());
        let mut s = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": ""
        });
        let form = t
            .run(handle(
                &t.context,
                "create",
                RUN,
                &json!({}),
                &mut s,
                &Value::Null,
            ))
            .await
            .unwrap();
        let save_id = form["actions"][0]["id"].as_str().unwrap().to_string();
        let save_route = s["actions"][&save_id].clone();
        t.run(handle(
            &t.context,
            "create",
            ACTION,
            &json!({"actionId": save_id, "formValues": {"title": "Published", "note": "V1", "icon": "Document", "tags": []}}),
            &mut s,
            &save_route,
        ))
        .await
        .unwrap();

        // Save an in-app draft edit over the published note; disk file still has V1.
        let store = t.run(read_notes_store(&t.context)).await.unwrap();
        let note_id = store.notes[0].id.clone();
        let mut es = json!({
            "preferences": {"fileLocation": sync_dir.to_string_lossy()},
            "arguments": {},
            "launchContext": {},
            "query": "",
            "screen": "edit-note",
            "editingNoteId": note_id
        });
        let ef = t
            .run(handle(
                &t.context,
                "index",
                REFRESH,
                &json!({}),
                &mut es,
                &Value::Null,
            ))
            .await
            .unwrap();
        let dft_id = ef["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["title"] == "Save as Draft")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let dft_route = es["actions"][&dft_id].clone();
        t.run(handle(
            &t.context,
            "index",
            ACTION,
            &json!({"actionId": dft_id, "formValues": {"title": "Published", "note": "Draft V2", "icon": "Document", "tags": []}}),
            &mut es,
            &dft_route,
        ))
        .await
        .unwrap();

        // Running sync MUST preserve the in-app draft edit instead of overwriting with V1.
        t.run(handle(
            &t.context,
            "sync",
            RUN,
            &json!({}),
            &mut s,
            &Value::Null,
        ))
        .await
        .unwrap();
        let after = t.run(read_notes_store(&t.context)).await.unwrap();
        assert!(after.notes[0].is_draft);
        assert_eq!(after.notes[0].body, "Draft V2");

        // Total markdown files (unmanaged + managed) cannot exceed MAX_SYNC_FILES even when store.notes <= MAX_STORE_NOTES.
        let bound_dir = dir.path().join("bounded");
        fs::create_dir(&bound_dir).unwrap();
        let canon_bound = resolve_dir(&bound_dir.to_string_lossy()).unwrap();
        for i in 0..999 {
            fs::write(canon_bound.join(format!("u-{i:04}.md")), "body").unwrap();
        }
        let mut big_store = NotesStore::default();
        // One edited note that retains readonly_source in canon_bound AND owns a managed copy there (total 999 notes, 1000 files).
        let managed_content =
            "---\ntitle: \"Promoted\"\ndate: 2023-11-14 22:13:20\n---\n\n# Promoted\n\nBody\n";
        fs::write(canon_bound.join("promoted.md"), managed_content).unwrap();
        big_store.notes.push(Note {
            id: "promoted-1".into(),
            title: "Promoted".into(),
            icon: Some("Document".into()),
            body: "Body".into(),
            tags: vec![],
            is_draft: false,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
            managed_dir: Some(canon_bound.to_string_lossy().to_string()),
            managed_file: Some("promoted.md".into()),
            managed_sha256: Some(sha256_hex(managed_content.as_bytes())),
            readonly_source: Some(canon_bound.join("u-0000.md").to_string_lossy().to_string()),
            extra_frontmatter: vec![],
        });
        // Add 1 local unsynced note: total notes = 1000 (<= MAX_STORE_NOTES), but total files = 1001 (> MAX_SYNC_FILES).
        big_store.notes.push(Note {
            id: "extra-1".into(),
            title: "Extra Managed".into(),
            icon: Some("Document".into()),
            body: "b".into(),
            tags: vec![],
            is_draft: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            managed_dir: None,
            managed_file: None,
            managed_sha256: None,
            readonly_source: None,
            extra_frontmatter: vec![],
        });
        assert!(sync_with_folder(
            &mut big_store,
            &canon_bound,
            &mut FileTransaction::default()
        )
        .is_err());
        assert!(!canon_bound.join("extra-managed.md").exists());
    }
}
