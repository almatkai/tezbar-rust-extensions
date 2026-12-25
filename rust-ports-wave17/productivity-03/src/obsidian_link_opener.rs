//! Obsidian Link Opener: the web links in the properties of your Obsidian notes as a bookmark list.
use crate::{
    places,
    shared::{self, blocking, list, now, preference, row, say, show, step, Step},
};
use serde_json::{json, Map, Value};
use std::{
    cmp::Reverse,
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// `{"path"}`: the chosen vault.
const VAULT: &str = "vault";
/// `{"vault", "at", "files": {note: [stamp, note or null]}}`
const INDEX: &str = "index";
/// `{vault: {note: {"count", "last"}}}`
const USAGE: &str = "usage";
const MOST_FILES: usize = 100_000;
const MOST_ROWS: usize = 100;
const WEEK: f64 = 7.0 * 24.0 * 3600.0;
const LISTING: &str = "links";

// ---- Vaults ----

struct Vault {
    name: String,
    path: PathBuf,
    /// When Obsidian opened it last, in milliseconds.
    opened: i64,
}

fn vault(path: PathBuf, opened: i64) -> Option<Vault> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    (path.is_absolute() && path.join(".obsidian").is_dir()).then_some(Vault { name, path, opened })
}

/// The vaults that Obsidian knows, the latest first, then those in usual places.
fn vaults() -> Vec<Vault> {
    let known = places::settings().and_then(|dir| fs::read(dir.join("obsidian/obsidian.json")).ok()).unwrap_or_default();
    let known: Value = serde_json::from_slice(&known).unwrap_or_default();
    let known = known["vaults"].as_object().into_iter().flat_map(Map::values);
    let mut found: Vec<Vault> = known.filter_map(|raw| vault(raw["path"].as_str()?.into(), raw["ts"].as_i64().unwrap_or(0))).collect();
    found.sort_by_key(|vault| Reverse(vault.opened));
    let home = places::home().unwrap_or_default();
    for usual in ["Documents/Obsidian", "Obsidian", "obsidian-vault", "notes", "Documents/notes"] {
        let path = usual.split('/').fold(home.clone(), |path, part| path.join(part));
        let same = |other: &Vault| fs::canonicalize(&other.path).ok() == fs::canonicalize(&path).ok();
        if !found.iter().any(same) {
            found.extend(vault(path, 0));
        }
    }
    found
}

// ---- Notes ----

/// The properties at the top of a note, between two lines of dashes.
fn front(text: &str) -> Option<&str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n"))?;
    let mut end = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return rest.get(..end);
        }
        end += line.len();
    }
    None
}

/// `{"title", "aliases", "links": [[property, address]]}`, or nothing for a note without web links.
fn read_note(name: &str, text: &str) -> Option<Value> {
    let properties: serde_yaml::Value = serde_yaml::from_str(front(text)?).ok()?;
    let properties = properties.as_mapping()?;
    let named = |key: &str| properties.get(key).and_then(serde_yaml::Value::as_str).map(|text| ui::clean_line(text, 300));
    let links = properties.iter().filter_map(|(key, value)| Some((ui::clean_line(key.as_str()?, 100), web::safe_link(value.as_str()?)?)));
    let mut links: Vec<(String, String)> = links.take(50).collect();
    links.sort_by_key(|(property, _)| (property != "homepage", property.to_lowercase()));
    let aliases: Vec<String> = match properties.get("aliases") {
        Some(serde_yaml::Value::Sequence(all)) => {
            all.iter().filter_map(|alias| Some(ui::clean_line(alias.as_str()?, 300))).take(20).collect()
        }
        Some(one) => one.as_str().map(|alias| ui::clean_line(alias, 300)).into_iter().collect(),
        None => vec![],
    };
    let title = [named("title"), named("name")].into_iter().flatten().find(|title| !title.is_empty());
    let title = title.unwrap_or_else(|| name.to_owned());
    (!links.is_empty()).then(|| json!({"title": title, "aliases": aliases, "links": links}))
}

/// Reads only the start of the file; the properties have to end within 64 KB.
fn load_note(path: &Path) -> Option<Value> {
    let mut start = Vec::with_capacity(4096);
    let mut file = fs::File::open(path).ok()?;
    file.by_ref().take(4096).read_to_end(&mut start).ok()?;
    if front(&String::from_utf8_lossy(&start)).is_none() {
        if !start.starts_with(b"---") && !start.starts_with("\u{feff}---".as_bytes()) {
            return None;
        }
        file.take(64 * 1024).read_to_end(&mut start).ok()?;
    }
    read_note(&path.file_stem()?.to_string_lossy(), &String::from_utf8_lossy(&start))
}

/// Whether one of the folders or names excluded in Obsidian occurs in the path of a note.
fn ignored(path: &str, filters: &[String]) -> bool {
    let path = format!("/{path}/");
    filters.iter().any(|filter| path.contains(&format!("/{filter}/")))
}

/// "Excluded files" of the vault. Obsidian writes patterns as `/\.Name/`.
fn filters(vault: &Path) -> Vec<String> {
    let settings = fs::read(vault.join(".obsidian/app.json")).ok();
    let settings: Value = settings.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let own = list(&settings["userIgnoreFilters"]).iter().filter_map(Value::as_str);
    own.map(|filter| filter.replace('\\', "").trim_matches('/').to_owned()).filter(|filter| !filter.is_empty()).collect()
}

/// Reads the vault. Notes that did not change since `old` are taken from there.
fn scan(vault: &Path, old: &Value) -> Result<Value, String> {
    fs::read_dir(vault).map_err(|_| "The folder of the vault could not be opened. Choose the vault again.")?;
    let (filters, mut files, mut folders) = (filters(vault), Map::new(), vec![(vault.to_owned(), String::new(), 0)]);
    while let Some((folder, place, depth)) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if place.is_empty() { name.clone() } else { format!("{place}/{name}") };
            // Links are not followed, so a folder cannot contain itself.
            let Ok(kind) = entry.file_type() else { continue };
            if matches!(name.as_str(), "node_modules" | ".obsidian" | ".trash") || ignored(&path, &filters) {
                continue;
            }
            if kind.is_dir() && depth < 40 {
                folders.push((entry.path(), path, depth + 1));
                continue;
            }
            let is_note = kind.is_file() && name.to_lowercase().ends_with(".md");
            let Some(about) = entry.metadata().ok().filter(|_| is_note) else { continue };
            if files.len() >= MOST_FILES {
                return Err(format!("This vault has more than {MOST_FILES} notes, which is too many for this extension"));
            }
            let changed = about.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
            let stamp = format!("{}-{}", changed.as_millis(), about.len());
            let before = &old["files"][&path];
            let note = if before[0] == stamp.as_str() { before[1].clone() } else { load_note(&entry.path()).into() };
            files.insert(path, json!([stamp, note]));
        }
    }
    Ok(json!({"vault": vault.to_string_lossy(), "at": now(), "files": files}))
}

/// Minutes that the index stays valid.
fn lifetime(payload: &Value) -> i64 {
    preference(payload, "cacheTTL").parse::<f64>().ok().filter(|m| *m >= 0.0).unwrap_or(5.0).min(100_000.0) as i64
}

enum Load {
    /// The saved index while it is recent.
    Recent,
    /// Looks at every file, but reads only those that changed.
    Again,
    /// Reads everything.
    Rebuild,
}

async fn index(ctx: &ExtensionContext, payload: &Value, vault: &str, load: Load) -> CoreResult {
    let mut old = sdk::read_store(ctx, INDEX).await.unwrap_or_default();
    if old["vault"] != vault || matches!(load, Load::Rebuild) {
        old = Value::Null;
    }
    let age = now() - old["at"].as_i64().unwrap_or(0);
    if matches!(load, Load::Recent) && old.is_object() && (0..lifetime(payload) * 60).contains(&age) {
        return Ok(old);
    }
    let folder = PathBuf::from(vault);
    let fresh = blocking(move || scan(&folder, &old)).await?;
    let kept = fresh.clone();
    // Without a saved index the next start is slower, nothing else.
    let _ = sdk::update_store(ctx, INDEX, move |saved| {
        *saved = kept;
        Ok(())
    })
    .await;
    Ok(fresh)
}

// ---- Order ----

/// How much a note is used: grows with every use and fades within weeks.
fn frecency(usage: &Value, now: i64) -> f64 {
    let (Some(count), Some(last)) = (usage["count"].as_f64(), usage["last"].as_i64()) else { return 0.0 };
    let age = now.saturating_sub(last).max(0) as f64;
    (-age / WEEK).exp() * (count.max(0.0) + 1.0).log2()
}

/// Notes with a similar score stay in alphabetical order.
fn bucket(score: f64) -> usize {
    if score == 0.0 { 0 } else { 1 + [0.1, 0.5, 1.0, 2.0].iter().filter(|limit| score >= **limit).count() }
}

/// Sorts "Note 9" before "Note 10".
fn natural(text: &str) -> String {
    let (mut out, mut number) = (String::new(), String::new());
    for c in text.to_lowercase().chars().chain(['\0']) {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        if !number.is_empty() {
            out.push_str(&format!("{:0>20}", std::mem::take(&mut number)));
        }
        out.push(c);
    }
    out
}

struct Link<'a> {
    note: &'a str,
    about: &'a Value,
    place: usize,
    property: &'a str,
    url: &'a str,
    score: f64,
}

/// All links, sorted by use of their note and then by its title.
fn links<'a>(index: &'a Value, usage: &Value, by_use: bool) -> Vec<Link<'a>> {
    let now = now();
    let mut notes: Vec<(f64, &'a String, &'a Value)> = index["files"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, file)| file[1].is_object())
        .map(|(path, file)| (if by_use { frecency(&usage[path], now) } else { 0.0 }, path, &file[1]))
        .collect();
    notes.sort_by_cached_key(|(score, _, note)| (Reverse(bucket(*score)), natural(ui::text(note, "title"))));
    let mut all = vec![];
    for (score, note, about) in notes {
        for (place, link) in list(&about["links"]).iter().enumerate() {
            let text = |part: usize| link[part].as_str().unwrap_or_default();
            all.push(Link { note, about, place, property: text(0), url: text(1), score });
        }
    }
    all
}

/// How well a link fits the search; nothing when it does not.
fn rank(link: &Link, query: &str) -> Option<f64> {
    let within = |text: &str, start: f64, inside: f64| {
        let text = text.to_lowercase();
        if text.starts_with(query) {
            start
        } else if text.contains(query) {
            inside
        } else {
            0.0
        }
    };
    let title = ui::text(link.about, "title");
    let aliases = list(&link.about["aliases"]).iter().filter_map(Value::as_str);
    let alias = aliases.map(|alias| within(alias, 90.0, 45.0)).fold(0.0, f64::max);
    let score = within(title, 100.0, 50.0) + alias + within(link.property, 80.0, 40.0) + within(link.url, 20.0, 20.0);
    let exact = title.to_lowercase() == query || link.property.to_lowercase() == query;
    (score > 0.0).then_some(score + if exact { 200.0 } else { 0.0 } + link.score * 0.1)
}

/// A symbol for the usual names of link properties.
fn icon(property: &str) -> &'static str {
    match property.to_lowercase().as_str() {
        "homepage" => "🏠",
        "docs" | "documentation" | "medium" | "notion" | "blog" => "📄",
        "help" | "guide" => "❓",
        "wiki" | "wikipedia" => "📖",
        "webapp" | "website" | "dashboard" => "🌐",
        "youtube" | "loom" | "zoom" | "video" => "🎬",
        "github" | "gitlab" | "repo" | "repository" | "codepen" | "codesandbox" | "playground" | "stackoverflow" => "💻",
        "figma" | "dribbble" | "behance" => "🎨",
        "shop" | "store" | "marketplace" => "🛒",
        "changelog" | "change log" | "release-notes" | "release notes" => "📣",
        "producthunt" => "🚀",
        "awesome" => "⭐",
        "twitter" | "linkedin" | "reddit" | "discord" | "slack" | "telegram" | "whatsapp" | "signal" | "forum" | "hackernews" => "💬",
        _ => "🔗",
    }
}

// ---- Screens ----

async fn vaults_view(state: &mut Value, current: &str) -> CoreResult {
    let found = blocking(|| Ok(vaults())).await?;
    let (mut view, query) = (ui::View::default(), shared::query(state));
    let home = places::home().unwrap_or_default();
    let mut rows = vec![];
    for (place, vault) in found.iter().enumerate() {
        let path = vault.path.to_string_lossy();
        if !shared::matches(&query, &[&vault.name, &path]) {
            continue;
        }
        let short = vault.path.strip_prefix(&home).map_or_else(|_| path.to_string(), |rest| format!("~/{}", rest.to_string_lossy()));
        let opened = chrono::DateTime::from_timestamp_millis(vault.opened).filter(|_| (1..5_000_000_000_000).contains(&vault.opened));
        let opened = opened.map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string()).unwrap_or_default();
        let mark = if path == current { "✓ Selected" } else { "" };
        let actions = [view.action("Select This Vault", "select", path.as_ref()), view.action("Refresh", "refresh", Value::Null)];
        rows.push(row(&format!("vault-{place}"), &vault.name, &short, "raycast-folder-16", &[mark.into(), opened], &actions));
    }
    if rows.is_empty() {
        let actions = [view.action("Refresh", "refresh", Value::Null)];
        let text = if found.is_empty() { "Open a vault in Obsidian once, then refresh." } else { "No vault matches your search." };
        return Ok(shared::notice(state, view, "No Vaults Found", text, &actions, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search vaults"}), rows);
    Ok(shared::finish(state, view, "Select Vault", root))
}

/// Refresh, and the way to another vault.
fn common(view: &mut ui::View) -> [String; 2] {
    let vaults = json!({"screen": "vaults", "q": ""});
    [view.action("Refresh", "refresh", Value::Null), view.action("Select Different Vault", "push", vaults)]
}

fn links_view(state: &mut Value, index: &Value, usage: &Value, by_use: bool) -> Value {
    let (mut view, query) = (ui::View::default(), shared::query(state).to_lowercase());
    let common = common(&mut view);
    let mut found = links(index, usage, by_use);
    if !query.is_empty() {
        let mut ranked: Vec<(f64, Link)> = found.into_iter().filter_map(|link| Some((rank(&link, &query)?, link))).collect();
        ranked.sort_by(|(a, _), (b, _)| b.total_cmp(a));
        found = ranked.into_iter().map(|(_, link)| link).collect();
    }
    if found.is_empty() {
        let (title, text) = if query.is_empty() {
            ("No Links Found", "No note of this vault has a web address in its properties.")
        } else {
            ("No Results Found", "Try another word from a title, a property or an address.")
        };
        return shared::notice(state, view, title, text, &common, None);
    }
    let total = found.len();
    let mut rows = vec![];
    for link in found.iter().take(MOST_ROWS) {
        let open = |url: &str| json!({"url": url, "note": link.note});
        let mut actions = vec![view.action("Open in Browser", "open-link", open(link.url)), view.action("Copy URL", "copy", link.url)];
        let all = list(&link.about["links"]);
        for (_, other) in all.iter().enumerate().filter(|(place, _)| *place != link.place).take(12) {
            let url = other[1].as_str().unwrap_or_default();
            actions.push(view.action(&format!("Open {}", show(&other[0])), "open-link", open(url)));
        }
        actions.extend(common.iter().cloned());
        let first = link.place == 0;
        let title = if first { format!("{} • {}", ui::text(link.about, "title"), link.property) } else { format!("↳ {}", link.property) };
        let count = if first && all.len() > 1 { format!("{} URLs", all.len()) } else { String::new() };
        rows.push(row(&format!("{}-{}", link.note, link.place), &title, link.url, icon(link.property), &[count], &actions));
    }
    let heading = if total > MOST_ROWS { format!("First {MOST_ROWS} of {total} links") } else { shared::count(total, "link") };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search by title, property or address"}), vec![ui::section(&heading, rows)]);
    shared::finish(state, view, "Open Link", root)
}

fn stats(index: &Value, took: Duration) -> Value {
    let (mut notes, mut links, mut folders) = (0, 0, BTreeSet::from([""]));
    for (path, file) in index["files"].as_object().into_iter().flatten() {
        let mut place = path.as_str();
        while let Some((folder, _)) = place.rsplit_once('/') {
            folders.insert(folder);
            place = folder;
        }
        let count = list(&file[1]["links"]).len();
        notes += usize::from(count > 0);
        links += count;
    }
    json!({"notes": notes, "links": links, "folders": folders.len(), "seconds": format!("{:.2}", took.as_secs_f64())})
}

fn stats_view(state: &mut Value, stats: &Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Link Browser", "push", json!({"screen": LISTING, "q": ""})),
        view.action("Refresh Again", "refresh", Value::Null),
    ];
    let facts = [("Links", "links"), ("Notes with links", "notes"), ("Folders with notes", "folders"), ("Seconds", "seconds")];
    let facts: Vec<(&str, String)> = facts.into_iter().map(|(title, key)| (title, show(&stats[key]))).collect();
    let text = "# Index rebuilt\n\nEvery note of the vault was read again.";
    let root = shared::detail(text, shared::labels("Detail", &facts), &actions);
    shared::finish(state, view, "Refresh Index", root)
}

async fn chosen_vault(ctx: &ExtensionContext) -> Result<String, String> {
    Ok(ui::text(&sdk::read_store(ctx, VAULT).await?, "path").to_owned())
}

async fn render(ctx: &ExtensionContext, payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let (screen, vault) = (shared::top(state), chosen_vault(ctx).await?);
    let kind = ui::text(&screen, "screen");
    if kind == "vaults" || vault.is_empty() {
        // Without a vault every command starts with this choice, and typing has to filter it.
        shared::change_top(state, &json!({"q": shared::query(state)}));
        return vaults_view(state, &vault).await;
    }
    if kind == "stats" && screen["stats"].is_object() && !fresh {
        return Ok(stats_view(state, &screen["stats"]));
    }
    let started = Instant::now();
    let load = match kind {
        "stats" => Load::Rebuild,
        _ if fresh => Load::Again,
        _ => Load::Recent,
    };
    let index = match index(ctx, payload, &vault, load).await {
        Ok(index) => index,
        Err(reason) => {
            let mut view = ui::View::default();
            let actions = common(&mut view);
            return Ok(shared::notice(state, view, "Could Not Read the Vault", &reason, &actions, None));
        }
    };
    if kind == "stats" {
        let stats = stats(&index, started.elapsed());
        shared::change_top(state, &json!({"stats": stats}));
        return Ok(stats_view(state, &stats));
    }
    let usage = sdk::read_store(ctx, USAGE).await.unwrap_or_default();
    Ok(links_view(state, &index, &usage[&vault], payload["preferences"]["useFrecency"] != false))
}

/// Counts a use of a note, and forgets notes that were not used for a month.
async fn record(ctx: &ExtensionContext, vault: String, note: String) -> Result<(), String> {
    let saved = sdk::update_store(ctx, USAGE, move |saved| {
        let now = now();
        let mut notes = saved[&vault].as_object().cloned().unwrap_or_default();
        notes.retain(|_, usage| usage["last"].as_i64().is_some_and(|last| now - last < 30 * 24 * 3600));
        let count = notes.get(&note).and_then(|usage| usage["count"].as_i64()).unwrap_or(0).saturating_add(1);
        notes.insert(note, json!({"count": count, "last": now}));
        if let Some(saved) = saved.as_object_mut() {
            saved.insert(vault, notes.into());
        }
        Ok(())
    });
    saved.await.map(drop)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "select-vault" => json!({"screen": "vaults", "q": ""}),
        "refresh-index" => json!({"screen": "stats"}),
        _ => json!({"screen": LISTING, "q": ""}),
    };
    let (verb, data) = match step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => return render(ctx, payload, state, fresh).await,
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "open-link" => {
            let reply = ui::open_url(ctx, ui::text(&data, "url")).await?;
            let counted = record(ctx, chosen_vault(ctx).await?, ui::text(&data, "note").to_owned()).await;
            counted.map(|()| reply).map_err(|_| "The link is open, but this use could not be saved for the order of the list".into())
        }
        "select" => {
            let wanted = data.as_str().unwrap_or_default().to_owned();
            let found = blocking(|| Ok(vaults())).await?;
            let vault = found.iter().find(|vault| vault.path.to_string_lossy() == wanted.as_str()).ok_or("That vault no longer exists")?;
            sdk::update_store(ctx, VAULT, move |saved| {
                *saved = json!({"path": wanted});
                Ok(())
            })
            .await?;
            if let Some(state) = state.as_object_mut() {
                state.insert("nav".into(), json!([{"screen": LISTING, "q": ""}]));
            }
            Ok(say(render(ctx, payload, state, false).await?, &format!("Now using {}", vault.name)))
        }
        _ => render(ctx, payload, state, false).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_become_links() {
        let text = "---\r\ntitle: Проект 🚀\r\ngithub: https://github.com/a/b\r\nhomepage: https://пример.рф\r\nmail: mailto:a@b.c\r\nstars: 5\r\naliases: [Один, 2, Two]\r\n---\r\nlink: https://body.example\r\n";
        let note = read_note("file", text).unwrap();
        assert_eq!(note["title"], "Проект 🚀");
        assert_eq!(note["aliases"], json!(["Один", "Two"]));
        assert_eq!(note["links"][0][0], "homepage");
        assert_eq!(note["links"][1], json!(["github", "https://github.com/a/b"]));
        assert_eq!(note["links"].as_array().unwrap().len(), 2);
        assert_eq!(read_note("Имя", "\u{feff}---\nurl: http://a.b\naliases: x\n---").unwrap()["title"], "Имя");
        for none in ["", "---", "---\nurl: https://a.b\n", "text\n---\nurl: https://a.b\n---\n", "---\n: [\n---\n", "---\n- a\n---\n", "---\nurl: no\n---\n"] {
            assert_eq!(read_note("n", none), None, "{none:?}");
        }
    }

    #[test]
    fn excluded_folders_are_skipped() {
        let filters = ["logseq".to_owned(), "a/b".into()];
        assert!(ignored("x/logseq/y.md", &filters) && ignored("a/b/c.md", &filters));
        assert!(!ignored("x/logseq2/y.md", &filters) && !ignored("a/c/b.md", &filters));
    }

    #[test]
    fn used_notes_come_first_and_numbers_are_ordered() {
        let note = |title: &str| json!(["s", {"title": title, "aliases": [], "links": [["url", "https://a.b/"]]}]);
        let index = json!({"files": {"1": note("Note 10"), "2": note("note 9"), "3": note("Ёлка"), "4": ["s", null]}});
        let titles = |usage: Value, by_use| {
            links(&index, &usage, by_use).iter().map(|link| ui::text(link.about, "title").to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(titles(json!({}), true), ["note 9", "Note 10", "Ёлка"]);
        let used = json!({"3": {"count": 3, "last": now()}});
        assert_eq!(titles(used.clone(), true), ["Ёлка", "note 9", "Note 10"]);
        assert_eq!(titles(used, false), ["note 9", "Note 10", "Ёлка"]);
        assert_eq!([0.0, 0.05, 0.3, 0.7, 1.5, 9.0].map(bucket), [0, 1, 2, 3, 4, 5]);
        assert!(frecency(&json!({"count": 1, "last": 0}), WEEK as i64) < 0.4);
        assert_eq!(frecency(&json!("odd"), 5), 0.0);
    }

    #[test]
    fn titles_rank_above_addresses() {
        let index = json!({"files": {
            "a": ["", {"title": "Rust", "aliases": ["Ржавчина"], "links": [["docs", "https://x.y/"]]}],
            "b": ["", {"title": "Crates", "aliases": [], "links": [["url", "https://rust.example/"]]}]}});
        let all = links(&index, &Value::Null, true);
        let rank = |query: &str| all.iter().map(|link| rank(link, query).unwrap_or(0.0)).collect::<Vec<_>>();
        assert_eq!(rank("rust"), [20.0, 300.0]);
        assert_eq!(rank("ржав"), [0.0, 90.0]);
        assert_eq!(rank("docs"), [0.0, 280.0]);
    }
}
