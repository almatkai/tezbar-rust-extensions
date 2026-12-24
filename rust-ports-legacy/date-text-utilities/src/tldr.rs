use crate::{ui, ACTION, LOAD_MORE, REFRESH, RUN, SEARCH};
use reqwest::{header::LOCATION, redirect, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use zip::ZipArchive;

pub const STORE_NAME: &str = "tldr";
const CACHE_KEY: &str = "tldrCache";
const PLATFORM_FILTER_KEY: &str = "selectedPlatform";
const CACHE_DURATION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const PAGE_SIZE: usize = 100;
const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 12 * 1024 * 1024;
const MAX_PAGE_BYTES: usize = 512 * 1024;
const MAX_ZIP_RECORDS: usize = 25_000;
const MAX_PAGES: usize = 20_000;
const MAX_REDIRECTS: usize = 5;
const FETCH_DEADLINE: Duration = Duration::from_secs(100);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

pub const PLATFORMS: &[&str] = &[
    "common", "linux", "osx", "windows", "android", "freebsd", "netbsd", "openbsd", "sunos",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TldrPage {
    pub name: String,
    pub platform: String,
    pub language: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CacheData {
    pages: Vec<TldrPage>,
    #[serde(rename = "lastUpdated")]
    last_updated: i64,
    #[serde(default = "default_lang")]
    language: String,
}

enum CacheLookup {
    Fresh(Vec<TldrPage>),
    Stale(Vec<TldrPage>),
    Missing,
}

fn default_lang() -> String {
    "en".to_string()
}

pub fn build_client() -> Result<Client, String> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .user_agent("tezbar-tldr-extension/0.1")
        .build()
        .map_err(|_| "Could not initialize HTTP client".into())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(feature = "fixture-network")]
fn is_numeric_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

#[cfg(feature = "fixture-network")]
fn fixture_origin() -> Result<Option<Url>, String> {
    let Ok(raw) = std::env::var("TEZBAR_TLDR_FIXTURE_ORIGIN") else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(trimmed).map_err(|_| "Invalid TLDR fixture origin")?;
    if !is_numeric_loopback(&url)
        || url.scheme() != "http"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "TEZBAR_TLDR_FIXTURE_ORIGIN must be a numeric loopback HTTP origin with an explicit port"
                .into(),
        );
    }
    Ok(Some(url))
}

#[cfg(not(feature = "fixture-network"))]
fn fixture_origin() -> Result<Option<Url>, String> {
    Ok(None)
}

fn validate_language(language: &str) -> Result<String, String> {
    let trimmed = language.trim();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("Invalid TLDR language preference".into());
    }
    Ok(match trimmed {
        "pt" => "pt_BR".to_string(),
        other => other.to_string(),
    })
}

fn validate_prod_url(url: &Url) -> Result<(), String> {
    if url.scheme() != "https" {
        return Err("TLDR archive URL must use HTTPS".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("TLDR archive URL must not contain credentials".into());
    }
    if let Some(port) = url.port() {
        if port != 443 {
            return Err("TLDR archive URL uses a disallowed port".into());
        }
    }
    let host = url.host_str().ok_or("TLDR archive URL missing host")?;
    let allowed = match host {
        "github.com" => url.path().starts_with("/tldr-pages/tldr/releases/"),
        "release-assets.githubusercontent.com"
        | "objects.githubusercontent.com"
        | "github-releases.githubusercontent.com" => true,
        _ => false,
    };
    if !allowed {
        return Err(format!("Disallowed TLDR redirect destination: {host}"));
    }
    Ok(())
}

fn validate_fixture_url(url: &Url, origin: &Url) -> Result<(), String> {
    if url.scheme() != origin.scheme()
        || url.host() != origin.host()
        || url.port_or_known_default() != origin.port_or_known_default()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Disallowed TLDR fixture redirect destination".into());
    }
    Ok(())
}

fn validate_archive_url(url: &Url, fixture: Option<&Url>) -> Result<(), String> {
    match fixture {
        Some(origin) => validate_fixture_url(url, origin),
        None => validate_prod_url(url),
    }
}

fn archive_endpoint(asset_lang: &str) -> Result<(Url, Option<Url>), String> {
    let fixture = fixture_origin()?;
    let url = if let Some(origin) = &fixture {
        origin
            .join(&format!(
                "tldr-pages/tldr/releases/latest/download/tldr-pages.{asset_lang}.zip"
            ))
            .map_err(|_| "Invalid TLDR fixture path")?
    } else {
        Url::parse(&format!(
            "https://github.com/tldr-pages/tldr/releases/latest/download/tldr-pages.{asset_lang}.zip"
        ))
        .map_err(|_| "Invalid TLDR archive URL")?
    };
    validate_archive_url(&url, fixture.as_ref())?;
    Ok((url, fixture))
}

async fn read_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{label} returned HTTP {}", status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(format!("{label} response exceeded size limit"));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read {label} response"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} response exceeded size limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

enum HopResult {
    Success(Vec<u8>),
    Redirect(String),
}

async fn send_hop_with_retry(
    client: &Client,
    url: &Url,
    deadline: Instant,
) -> Result<HopResult, String> {
    let mut last_err = String::new();
    for attempt in 0..3u32 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(if last_err.is_empty() {
                "TLDR archive download timed out".into()
            } else {
                last_err
            });
        }
        match client
            .get(url.clone())
            .timeout(remaining.min(REQUEST_TIMEOUT))
            .send()
            .await
        {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if matches!(code, 301 | 302 | 303 | 307 | 308) {
                    let location = resp
                        .headers()
                        .get(LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or("TLDR redirect missing Location header")?
                        .to_string();
                    return Ok(HopResult::Redirect(location));
                }
                if resp.status().is_success() {
                    let bytes = read_bounded(resp, MAX_ARCHIVE_BYTES, "TLDR archive").await?;
                    return Ok(HopResult::Success(bytes));
                }
                last_err = format!("TLDR archive returned HTTP {code}");
                if code < 500 && code != 429 {
                    return Err(last_err);
                }
            }
            Err(_) => {
                last_err = "Could not reach TLDR archive".into();
            }
        }
        if attempt < 2 {
            let delay = Duration::from_millis(150 * (1u64 << attempt));
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(last_err);
            };
            tokio::time::sleep(delay.min(remaining)).await;
        }
    }
    Err(last_err)
}

async fn fetch_archive_bytes(client: &Client, language: &str) -> Result<Vec<u8>, String> {
    let asset_lang = validate_language(language)?;
    let (mut current_url, fixture) = archive_endpoint(&asset_lang)?;
    let deadline = Instant::now() + FETCH_DEADLINE;
    let mut redirects = 0usize;

    loop {
        validate_archive_url(&current_url, fixture.as_ref())?;
        match send_hop_with_retry(client, &current_url, deadline).await? {
            HopResult::Success(bytes) => return Ok(bytes),
            HopResult::Redirect(location) => {
                if redirects >= MAX_REDIRECTS {
                    return Err("TLDR archive download exceeded redirect limit".into());
                }
                let next_url = current_url
                    .join(&location)
                    .map_err(|_| "TLDR redirect returned invalid URL")?;
                validate_archive_url(&next_url, fixture.as_ref())?;
                current_url = next_url;
                redirects += 1;
            }
        }
    }
}

fn parse_safe_entry_path<'a>(file: &'a zip::read::ZipFile<'_>) -> Option<(&'a str, &'a str)> {
    if file.is_dir() || file.is_symlink() {
        return None;
    }
    file.enclosed_name()?;
    let raw = file.name();
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control())
    {
        return None;
    }
    let mut parts = raw.split('/');
    let platform = parts.next()?;
    let filename = parts.next()?;
    if parts.next().is_some() || !PLATFORMS.contains(&platform) {
        return None;
    }
    if filename == "." || filename == ".." {
        return None;
    }
    let stem = filename.strip_suffix(".md")?;
    if stem.is_empty() || stem == ".." {
        return None;
    }
    Some((platform, stem))
}

fn parse_archive_pages(archive_bytes: &[u8], language: &str) -> Result<Vec<TldrPage>, String> {
    if archive_bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("TLDR archive exceeded size limit".into());
    }
    let mut archive = ZipArchive::new(Cursor::new(archive_bytes))
        .map_err(|_| "TLDR archive is invalid or corrupted")?;
    if archive.len() > MAX_ZIP_RECORDS {
        return Err("TLDR archive exceeded record limit".into());
    }

    let mut total_expanded = 0usize;
    let mut pages = Vec::new();
    for idx in 0..archive.len() {
        let mut file = archive
            .by_index(idx)
            .map_err(|_| "TLDR archive contains unreadable entry")?;
        let Some((platform, name)) = parse_safe_entry_path(&file) else {
            continue;
        };
        let platform = platform.to_string();
        let name = name.to_string();

        let remaining_total = MAX_EXPANDED_BYTES.saturating_sub(total_expanded);
        if remaining_total == 0
            || file.size() > MAX_PAGE_BYTES as u64
            || file.size() > remaining_total as u64
        {
            return Err("TLDR archive exceeded uncompressed size limit".into());
        }
        let entry_cap = MAX_PAGE_BYTES.min(remaining_total);
        let mut content_bytes = Vec::with_capacity((file.size() as usize).min(entry_cap));
        (&mut file)
            .take((entry_cap + 1) as u64)
            .read_to_end(&mut content_bytes)
            .map_err(|_| "TLDR archive contains corrupted entry")?;
        if content_bytes.len() > entry_cap {
            return Err("TLDR archive exceeded uncompressed size limit".into());
        }
        total_expanded += content_bytes.len();

        let Ok(content) = String::from_utf8(content_bytes) else {
            continue;
        };
        if pages.len() >= MAX_PAGES {
            return Err("TLDR archive exceeded page limit".into());
        }
        pages.push(TldrPage {
            name,
            platform,
            language: language.to_string(),
            content,
        });
    }

    if pages.is_empty() {
        return Err("TLDR archive contained no valid pages".into());
    }
    pages.sort_by(|a, b| a.name.cmp(&b.name).then(a.platform.cmp(&b.platform)));
    pages.dedup_by(|a, b| a.name == b.name && a.platform == b.platform);
    Ok(pages)
}

async fn fetch_all_pages(client: &Client, language: &str) -> Result<Vec<TldrPage>, String> {
    let archive_bytes = fetch_archive_bytes(client, language).await?;
    parse_archive_pages(&archive_bytes, language)
}

pub fn render_markdown(page: &TldrPage) -> String {
    let mut md = format!("# {}\n\n**Platform:** {}\n\n", page.name, page.platform);
    for line in page.content.lines() {
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('>') {
            md.push_str(rest.trim());
            md.push_str("\n\n");
        } else if line.starts_with('-') {
            md.push_str(line);
            md.push('\n');
        } else if line.starts_with('`') {
            md.push('\n');
            md.push_str(line);
            md.push('\n');
        } else if !line.trim().is_empty() {
            md.push_str(line);
            md.push('\n');
        }
    }
    md
}

pub fn extract_first_example(content: &str) -> String {
    let Some(start) = content.find('`') else {
        return String::new();
    };
    let rest = &content[start + 1..];
    let Some(end) = rest.find('`') else {
        return String::new();
    };
    let raw = &rest[..end];
    let mut replaced = String::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i..].starts_with("{{") {
            if let Some(close) = raw[i + 2..].find("}}") {
                replaced.push_str("<placeholder>");
                i += 2 + close + 2;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        replaced.push(ch);
        i += ch.len_utf8();
    }
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn load_cache_entry(store: &Value, language: &str, current_ms: i64) -> CacheLookup {
    let Some(raw) = store.get(CACHE_KEY) else {
        return CacheLookup::Missing;
    };
    let Ok(cache) = serde_json::from_value::<CacheData>(raw.clone()) else {
        return CacheLookup::Missing;
    };
    if cache.language != language || cache.pages.is_empty() {
        return CacheLookup::Missing;
    }
    let age = current_ms.saturating_sub(cache.last_updated);
    if age < CACHE_DURATION_MS {
        CacheLookup::Fresh(cache.pages)
    } else {
        CacheLookup::Stale(cache.pages)
    }
}

fn load_any_cached_pages(store: &Value, language: &str) -> Option<Vec<TldrPage>> {
    match load_cache_entry(store, language, now_ms()) {
        CacheLookup::Fresh(pages) | CacheLookup::Stale(pages) => Some(pages),
        CacheLookup::Missing => None,
    }
}

async fn refresh_cache(
    ctx: &ExtensionContext,
    client: &Client,
    language: &str,
) -> Result<Vec<TldrPage>, String> {
    let pages = fetch_all_pages(client, language).await?;
    let cache = CacheData {
        pages: pages.clone(),
        last_updated: now_ms(),
        language: language.to_string(),
    };
    sdk::update_store(ctx, STORE_NAME, move |store| {
        store[CACHE_KEY] = json!(cache);
        Ok(())
    })
    .await?;
    Ok(pages)
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "search" {
        return Err("Unknown command".into());
    }

    let language = ui::pref_str(&state["preferences"], "language", "en").to_string();
    let preferred_platform = ui::pref_str(&state["preferences"], "platform", "osx").to_string();
    let mut effects = Vec::new();

    if operation == RUN {
        let store = sdk::read_store(ctx, STORE_NAME).await?;
        let selected_platform = store
            .get(PLATFORM_FILTER_KEY)
            .and_then(Value::as_str)
            .filter(|p| *p == "all" || PLATFORMS.contains(p))
            .unwrap_or("all")
            .to_string();
        state["selectedPlatform"] = json!(selected_platform);
        state["limit"] = json!(PAGE_SIZE);

        let pages = match load_cache_entry(&store, &language, now_ms()) {
            CacheLookup::Fresh(cached) => cached,
            CacheLookup::Stale(stale) => match refresh_cache(ctx, client, &language).await {
                Ok(fresh) => fresh,
                Err(err) => {
                    effects.push(ui::toast("failure", "Failed to update", Some(&err)));
                    stale
                }
            },
            CacheLookup::Missing => match refresh_cache(ctx, client, &language).await {
                Ok(fresh) => fresh,
                Err(err) => {
                    effects.push(ui::toast("failure", "Failed to update", Some(&err)));
                    Vec::new()
                }
            },
        };
        state["pages"] = json!(pages);
    } else if operation == SEARCH {
        state["limit"] = json!(PAGE_SIZE);
    } else if operation == LOAD_MORE {
        let limit = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64) + PAGE_SIZE as u64;
        state["limit"] = json!(limit);
    } else if operation == REFRESH {
        let store = sdk::read_store(ctx, STORE_NAME).await?;
        if let Some(cached) = load_any_cached_pages(&store, &language) {
            state["pages"] = json!(cached);
        }
    } else if operation == ACTION {
        let verb = ui::text(route, "verb");
        let value = &route["value"];
        match verb {
            "select-platform" => {
                let platform = payload["formValues"]["value"]
                    .as_str()
                    .or_else(|| value.as_str())
                    .ok_or("Missing platform filter")?
                    .to_string();
                if platform != "all" && !PLATFORMS.contains(&platform.as_str()) {
                    return Err("Unknown platform".into());
                }
                state["selectedPlatform"] = json!(platform);
                state["limit"] = json!(PAGE_SIZE);
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    store[PLATFORM_FILTER_KEY] = json!(platform);
                    Ok(())
                })
                .await?;
            }
            "view-page" => {
                let name = value["name"].as_str().ok_or("Missing page name")?;
                let platform = value["platform"].as_str().ok_or("Missing platform")?;
                state["detail"] = json!({"name": name, "platform": platform});
            }
            "back" => {
                state["detail"] = Value::Null;
            }
            "switch-platform" => {
                let platform = value.as_str().ok_or("Missing platform")?;
                state["detail"]["platform"] = json!(platform);
            }
            "copy" => {
                let text = value.as_str().ok_or("Missing clipboard text")?;
                ui::copy_text(ctx, text).await?;
                let mut reply = sdk::unchanged();
                reply["effects"] = json!([ui::toast("success", "Copied to Clipboard", Some(text))]);
                return Ok(reply);
            }
            "update-cache" => match refresh_cache(ctx, client, &language).await {
                Ok(fresh) => {
                    let count = fresh.len();
                    state["pages"] = json!(fresh);
                    state["limit"] = json!(PAGE_SIZE);
                    state["detail"] = Value::Null;
                    effects.push(ui::toast(
                        "success",
                        &format!("Updated {count} pages"),
                        None,
                    ));
                }
                Err(err) => {
                    if pages_from_state(state).is_empty() {
                        let store = sdk::read_store(ctx, STORE_NAME).await?;
                        if let Some(cached) = load_any_cached_pages(&store, &language) {
                            state["pages"] = json!(cached);
                        }
                    }
                    effects.push(ui::toast("failure", "Failed to update", Some(&err)));
                }
            },
            "clear-cache" => {
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    if let Some(obj) = store.as_object_mut() {
                        obj.remove(CACHE_KEY);
                    }
                    Ok(())
                })
                .await?;
                state["pages"] = json!([]);
                state["detail"] = Value::Null;
                effects.push(ui::toast("success", "Cache cleared", None));
            }
            _ => return Err("Unknown action".into()),
        }
    }

    if state["detail"].is_object() {
        return render_detail(state, &preferred_platform, effects);
    }
    render_list(state, &preferred_platform, effects)
}

fn pages_from_state(state: &Value) -> Vec<TldrPage> {
    serde_json::from_value::<Vec<TldrPage>>(state["pages"].clone()).unwrap_or_default()
}

fn render_detail(
    state: &mut Value,
    preferred_platform: &str,
    effects: Vec<Value>,
) -> CoreResult {
    let name = ui::text(&state["detail"], "name").to_string();
    let target_platform = ui::text(&state["detail"], "platform").to_string();
    let pages = pages_from_state(state);
    let variants: Vec<TldrPage> = pages.into_iter().filter(|p| p.name == name).collect();
    if variants.is_empty() {
        state["detail"] = Value::Null;
        return render_list(state, preferred_platform, effects);
    }
    let selected = variants
        .iter()
        .find(|p| p.platform == target_platform)
        .or_else(|| variants.iter().find(|p| p.platform == preferred_platform))
        .or_else(|| variants.iter().find(|p| p.platform == "common"))
        .unwrap_or(&variants[0]);

    let mut view = ui::View::default();
    view.set_back("Back", "back", Value::Null);

    let first_example = extract_first_example(&selected.content);
    let mut actions = vec![
        view.action("Copy First Example", "copy", json!(first_example)),
        view.action_full(
            "Copy All Content",
            "Action",
            None,
            None,
            Some((ui::shortcut_shift_mods(), "c")),
            "copy",
            json!(selected.content),
        ),
    ];

    if variants.len() > 1 {
        for v in &variants {
            actions.push(view.action_full(
                &format!("Switch Platform: {}", v.platform),
                "Action",
                Some("Switch Platform"),
                None,
                None,
                "switch-platform",
                json!(v.platform),
            ));
        }
    }

    let mut meta_children = vec![
        ui::node(
            "Detail.Metadata.Label",
            json!({"title": "Command", "text": selected.name}),
            vec![],
        ),
        ui::node(
            "Detail.Metadata.Label",
            json!({"title": "Platform", "text": selected.platform}),
            vec![],
        ),
        ui::node(
            "Detail.Metadata.Label",
            json!({"title": "Language", "text": selected.language}),
            vec![],
        ),
    ];
    if variants.len() > 1 {
        let tags: Vec<Value> = variants
            .iter()
            .map(|v| {
                ui::node(
                    "Detail.Metadata.TagList.Item",
                    json!({"text": v.platform}),
                    vec![],
                )
            })
            .collect();
        meta_children.push(ui::node(
            "Detail.Metadata.TagList",
            json!({"title": "Available Platforms"}),
            tags,
        ));
    }

    let metadata = ui::node("Detail.Metadata", json!({}), meta_children);
    let md = render_markdown(selected);
    Ok(view.finish_with_effects(
        state,
        &selected.name,
        "Detail",
        json!({
            "navigationTitle": selected.name,
            "markdown": md,
            "actionIds": actions,
            "metadata": metadata
        }),
        vec![metadata],
        effects,
    ))
}

fn render_list(
    state: &mut Value,
    preferred_platform: &str,
    effects: Vec<Value>,
) -> CoreResult {
    let pages = pages_from_state(state);
    let selected_platform = ui::text(state, "selectedPlatform").to_string();
    let selected_platform = if selected_platform.is_empty() {
        "all".to_string()
    } else {
        selected_platform
    };
    let query = ui::text(state, "query").to_string();
    let q_lower = query.trim().to_lowercase();
    let limit = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64) as usize;

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for page in &pages {
        *counts.entry(page.platform.as_str()).or_insert(0) += 1;
    }

    let mut grouped: BTreeMap<String, Vec<&TldrPage>> = BTreeMap::new();
    for page in &pages {
        if selected_platform != "all" && page.platform != selected_platform {
            continue;
        }
        if !q_lower.is_empty()
            && !page.name.to_lowercase().contains(&q_lower)
            && !page.content.to_lowercase().contains(&q_lower)
        {
            continue;
        }
        grouped.entry(page.name.clone()).or_default().push(page);
    }

    let mut view = ui::View::default();
    let dropdown_action = view.action("Filter by Platform", "select-platform", Value::Null);
    let update_action = view.action_full(
        "Update Cache",
        "Action",
        Some("Cache"),
        None,
        Some((ui::shortcut_mods(), "r")),
        "update-cache",
        Value::Null,
    );
    let clear_action = view.action_full(
        "Clear Cache",
        "Action",
        Some("Cache"),
        Some("destructive"),
        Some((ui::shortcut_shift_mods(), "backspace")),
        "clear-cache",
        Value::Null,
    );

    let platform_items: Vec<Value> = PLATFORMS
        .iter()
        .map(|p| {
            let count = counts.get(p).copied().unwrap_or(0);
            ui::node(
                "List.Dropdown.Item",
                json!({
                    "title": format!("{p} ({count})"),
                    "value": p,
                    "icon": "Folder"
                }),
                vec![],
            )
        })
        .collect();

    let accessory = ui::node(
        "List.Dropdown",
        json!({
            "tooltip": "Filter by Platform",
            "value": selected_platform,
            "actionId": dropdown_action
        }),
        vec![
            ui::node(
                "List.Dropdown.Item",
                json!({"title": "All Platforms", "value": "all", "icon": "Globe"}),
                vec![],
            ),
            ui::node(
                "List.Dropdown.Section",
                json!({"title": "Platforms"}),
                platform_items,
            ),
        ],
    );

    let mut grouped: Vec<_> = grouped.into_iter().collect();
    if !q_lower.is_empty() {
        grouped.sort_by_cached_key(|(name, _)| {
            let name = name.to_ascii_lowercase();
            if name == q_lower {
                0
            } else if name.starts_with(&q_lower) {
                1
            } else if name.contains(&q_lower) {
                2
            } else {
                3
            }
        });
    }
    let total_groups = grouped.len();
    let has_more = total_groups > limit;
    let mut rows = Vec::new();
    for (name, variants) in grouped.into_iter().take(limit) {
        let main_page = variants
            .iter()
            .copied()
            .find(|p| p.platform == preferred_platform)
            .or_else(|| variants.iter().copied().find(|p| p.platform == "common"))
            .unwrap_or(variants[0]);

        let view_id = view.action(
            "View Page",
            "view-page",
            json!({"name": name, "platform": main_page.platform}),
        );
        let copy_id = view.action_full(
            "Copy Name",
            "Action",
            None,
            None,
            Some((ui::shortcut_mods(), "c")),
            "copy",
            json!(name),
        );
        let accessories = if variants.len() > 1 {
            json!([{"text": format!("{} platforms", variants.len())}])
        } else {
            json!([])
        };

        rows.push(ui::node(
            "List.Item",
            json!({
                "id": format!("{name}:{}", main_page.platform),
                "title": name,
                "subtitle": main_page.platform,
                "icon": "Terminal",
                "accessories": accessories,
                "actionIds": [view_id, copy_id, update_action.clone(), clear_action.clone()]
            }),
            vec![],
        ));
    }

    if rows.is_empty() {
        rows.push(ui::node(
            "List.EmptyView",
            json!({
                "title": "No pages found",
                "description": "Try updating the cache or searching for a different command",
                "icon": "MagnifyingGlass",
                "actionIds": [update_action, clear_action]
            }),
            vec![],
        ));
    }

    Ok(view.finish_with_effects(
        state,
        "Search TLDR Pages",
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": "Search TLDR pages...",
            "filtering": false,
            "__hasServerSearch": true,
            "__hasMore": has_more,
            "pagination": {"hasMore": has_more},
            "throttle": true,
            "searchBarAccessory": accessory
        }),
        rows,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    #[test]
    fn exact_command_is_visible_ahead_of_content_matches() {
        let mut pages: Vec<_> = (0..PAGE_SIZE + 20)
            .map(|index| TldrPage {
                name: format!("fixture-{index:03}"),
                platform: "common".into(),
                language: "en".into(),
                content: "Related to tar".into(),
            })
            .collect();
        pages.push(TldrPage {
            name: "tar".into(),
            platform: "common".into(),
            language: "en".into(),
            content: "Archive files".into(),
        });
        let view = render_list(&mut json!({"pages":pages,"query":"tar"}), "common", Vec::new()).unwrap();
        assert_eq!(view["root"]["children"][0]["props"]["title"], "tar");
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            if name.ends_with('/') {
                writer.add_directory(*name, opts).unwrap();
            } else {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
        }
        writer.finish().unwrap();
        buf.into_inner()
    }

    #[test]
    fn renders_tldr_markdown_and_extracts_placeholder_example() {
        let page = TldrPage {
            name: "tar".into(),
            platform: "common".into(),
            language: "en".into(),
            content: "# tar\n\n> Archiving utility.\n> More information: <https://example.com>.\n\n- Create an archive:\n\n`tar cf {{target.tar}} {{file1}}`\n".into(),
        };
        let md = render_markdown(&page);
        assert!(md.starts_with("# tar\n\n**Platform:** common"));
        assert!(!md.contains("# tar\n\n# tar"));
        assert!(md.contains("Archiving utility."));
        assert_eq!(
            extract_first_example(&page.content),
            "tar cf <placeholder> <placeholder>"
        );
    }

    #[test]
    fn validates_prod_urls_and_rejects_disallowed_redirects() {
        for allowed in [
            "https://github.com/tldr-pages/tldr/releases/latest/download/tldr-pages.en.zip",
            "https://github.com/tldr-pages/tldr/releases/download/v2.3/tldr-pages.en.zip",
            "https://release-assets.githubusercontent.com/github-production-release-asset/15019962/abc",
            "https://objects.githubusercontent.com/github-production-release-asset/15019962/abc",
            "https://github-releases.githubusercontent.com/15019962/abc",
        ] {
            let url = Url::parse(allowed).unwrap();
            assert!(validate_prod_url(&url).is_ok(), "should allow {allowed}");
        }

        for blocked in [
            "http://github.com/tldr-pages/tldr/releases/latest/download/tldr-pages.en.zip",
            "https://evil.example/tldr-pages.en.zip",
            "https://github.com/other/repo/releases/download/v1/tldr-pages.en.zip",
            "https://gist.githubusercontent.com/user/123/raw/tldr.zip",
            "https://user:pass@objects.githubusercontent.com/abc",
            "https://objects.githubusercontent.com:8443/abc",
            "https://127.0.0.1/tldr-pages.en.zip",
        ] {
            let url = Url::parse(blocked).unwrap();
            assert!(validate_prod_url(&url).is_err(), "should reject {blocked}");
        }
    }

    #[test]
    fn validates_language_and_maps_pt() {
        assert_eq!(validate_language("en").unwrap(), "en");
        assert_eq!(validate_language("pt").unwrap(), "pt_BR");
        assert_eq!(validate_language("pt_BR").unwrap(), "pt_BR");
        assert!(validate_language("").is_err());
        assert!(validate_language("../en").is_err());
        assert!(validate_language("en?foo=1").is_err());
    }

    #[test]
    fn parses_official_zip_shape_and_skips_unsafe_paths() {
        let zip_bytes = make_zip(&[
            ("common/", b""),
            ("common/tar.md", b"# tar\n\n`tar cf {{a}}`\n"),
            ("osx/tar.md", b"# tar\n\n`tar xf {{a}}`\n"),
            ("linux/ls.md", b"# ls\n\n`ls -la`\n"),
            ("LICENSE.md", b"MIT"),
            ("common/../../escape.md", b"# escape\n"),
            ("../evil.md", b"# evil\n"),
            ("common/nested/sub.md", b"# nested\n"),
            ("dos/dir.md", b"# dir\n"),
            ("common/.md", b"# empty stem\n"),
        ]);
        let pages = parse_archive_pages(&zip_bytes, "en").unwrap();
        let keys: Vec<(&str, &str)> = pages
            .iter()
            .map(|p| (p.platform.as_str(), p.name.as_str()))
            .collect();
        assert_eq!(keys, vec![("linux", "ls"), ("common", "tar"), ("osx", "tar")]);
    }

    #[test]
    fn rejects_invalid_traversal_only_and_oversize_archives() {
        assert!(parse_archive_pages(b"not a zip archive", "en").is_err());

        let traversal_only = make_zip(&[
            ("common/../../escape.md", b"# escape\n"),
            ("LICENSE.md", b"MIT"),
            ("common/nested/page.md", b"# nested\n"),
        ]);
        assert!(parse_archive_pages(&traversal_only, "en").is_err());

        let huge_page = vec![b'a'; MAX_PAGE_BYTES + 1];
        let huge_entry_zip = make_zip(&[("common/huge.md", &huge_page)]);
        assert!(parse_archive_pages(&huge_entry_zip, "en").is_err());

        let chunk = vec![b'b'; 400 * 1024];
        let mut many_pages = Vec::new();
        let mut owned_names = Vec::new();
        for i in 0..32 {
            owned_names.push(format!("common/p{i}.md"));
        }
        for name in &owned_names {
            many_pages.push((name.as_str(), chunk.as_slice()));
        }
        let expanded_over_zip = make_zip(&many_pages);
        assert!(parse_archive_pages(&expanded_over_zip, "en").is_err());

        let mut buf = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..=MAX_ZIP_RECORDS {
            writer.start_file(format!("common/r{i}.md"), opts).unwrap();
        }
        writer.finish().unwrap();
        assert!(parse_archive_pages(&buf.into_inner(), "en").is_err());
    }

    #[test]
    fn cache_lookup_distinguishes_fresh_stale_and_missing() {
        let now = 1_700_000_000_000i64;
        let sample = vec![TldrPage {
            name: "tar".into(),
            platform: "common".into(),
            language: "en".into(),
            content: "# tar\n".into(),
        }];
        let fresh_store = json!({
            CACHE_KEY: {
                "pages": sample,
                "lastUpdated": now - 1000,
                "language": "en"
            }
        });
        assert!(matches!(
            load_cache_entry(&fresh_store, "en", now),
            CacheLookup::Fresh(_)
        ));
        assert!(matches!(
            load_cache_entry(&fresh_store, "es", now),
            CacheLookup::Missing
        ));

        let stale_store = json!({
            CACHE_KEY: {
                "pages": sample,
                "lastUpdated": now - CACHE_DURATION_MS - 1,
                "language": "en"
            }
        });
        assert!(matches!(
            load_cache_entry(&stale_store, "en", now),
            CacheLookup::Stale(_)
        ));
    }
}
