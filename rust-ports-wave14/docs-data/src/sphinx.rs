//! Search in a Python library's Sphinx reference: its public symbol inventory (`objects.inv`)
//! gives the list, and the symbol's page gives the documentation. NumPy, pandas and Polars
//! differ only in the `Library` they pass here.
use crate::html::{self, Converter, Element, Node};
use crate::shared::{self, Memory, Place, ACT, DAY, REFRESH, RUN, SEARCH};
use flate2::read::ZlibDecoder;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SHOWN: usize = 30;
const SHOWN_AT_FIRST: usize = 100;
const INVENTORY_LIMIT: u64 = 24 * 1024 * 1024;
const PAGE_LIMIT: usize = 8 * 1024 * 1024;
const DOCUMENT_LIMIT: usize = 150 * 1024;

pub struct Library {
    pub title: &'static str,
    pub package: &'static str,
    /// The usual import name, such as `np`.
    pub alias: &'static str,
    /// Where the current documentation lives, with a slash at the end.
    pub base: &'static str,
    pub repository: &'static str,
    /// The preference that chooses between the site and a downloaded folder.
    pub source_preference: &'static str,
    /// Whether links to the site point at the symbol inside its page.
    pub anchors: bool,
    /// Names that stand for a variable, with the usual name of that variable.
    pub variables: &'static [(&'static str, &'static str)],
}

struct Symbol {
    name: String,
    /// The name without the package.
    short: String,
    role: String,
    path: String,
}

struct Settings {
    local: bool,
    folder: String,
    short_prefix: bool,
    hide_api: bool,
}

impl Settings {
    fn read(library: &Library, payload: &Value) -> Self {
        let preferences = &payload["preferences"];
        let chosen = |name: &str| preferences[name].as_bool().unwrap_or(true);
        Self {
            local: preferences[library.source_preference] == "local",
            folder: ui::text(preferences, "localDocsDirectory").trim().to_owned(),
            short_prefix: chosen("useShortPrefix"),
            hide_api: !library.variables.is_empty() && chosen("hideApiItems"),
        }
    }
}

static INDEX: Memory<Vec<Symbol>> = Memory::new();

pub async fn handle(
    ctx: &ExtensionContext,
    library: &'static Library,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let settings = Settings::read(library, payload);
    let mut force = false;
    match op {
        RUN => *state = json!({"query": shared::typed(payload), "open": null}),
        SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["open"] = Value::Null;
        }
        REFRESH => force = true,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                match verb.as_str() {
                    "show" => state["open"] = data,
                    "back" => state["open"] = Value::Null,
                    "refresh" => force = true,
                    "signature" => return copy_signature(ctx, library, &settings, ui::text(&data, "name")).await,
                    _ => {
                        if let Some(done) = shared::common(ctx, &verb, &data).await {
                            return done;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    let open = state["open"].as_str().map(str::to_owned);
    match open {
        Some(name) => Ok(show(ctx, library, &settings, &name, force, state).await),
        None => Ok(search(ctx, library, &settings, force, state).await),
    }
}

// ---------------------------------------------------------------- The list

fn role_icon(role: &str) -> &'static str {
    match role {
        "class" | "exception" => "Box",
        "module" => "Folder",
        "attribute" | "property" | "data" => "Tag",
        _ => "Code",
    }
}

async fn search(ctx: &ExtensionContext, library: &Library, settings: &Settings, force: bool, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let placeholder = format!("Search the {} API", library.title);
    let rows = match index(ctx, library, settings, force).await {
        Err(reason) => {
            let extra = help_actions(&mut view, library);
            vec![shared::trouble(&mut view, &format!("{} docs are not available", library.title), &reason, &extra)]
        }
        Ok(loaded) => {
            let visible: Vec<&Symbol> =
                loaded.data.iter().filter(|s| !(settings.hide_api && s.short.to_lowercase().starts_with("api"))).collect();
            let found = matches(library, &visible, &query);
            let mut sections = vec![];
            if let Some(reason) = &loaded.notice {
                sections.push(shared::stale_row(&mut view, reason));
            }
            if found.is_empty() {
                let refresh = view.action("Refresh", "refresh", Value::Null);
                sections.push(ui::empty("List.EmptyView", "No matching symbols", "Try a shorter name, or part of it.", &[refresh]));
            } else {
                let title = if query.is_empty() {
                    format!("{} symbols, type to search", visible.len())
                } else {
                    "Results".to_owned()
                };
                let rows = found.iter().map(|symbol| row(&mut view, library, settings, symbol)).collect();
                sections.push(ui::section(&title, rows));
            }
            sections
        }
    };
    let root = shared::search_list("List", &query, &placeholder, rows);
    view.finish(state, &format!("{} Docs", library.title), root)
}

fn help_actions(view: &mut ui::View, library: &Library) -> Vec<String> {
    vec![
        view.action("Open Settings", "settings", Value::Null),
        view.action("Open Documentation Site", "open", library.base),
        view.action("Open Repository", "open", library.repository),
    ]
}

fn row(view: &mut ui::View, library: &Library, settings: &Settings, symbol: &Symbol) -> Value {
    let url = browser_url(library, symbol);
    let name = shown_name(library, settings, &symbol.name);
    let ids = vec![
        view.action("View Full Documentation", "show", symbol.name.as_str()),
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Copy URL", "copy", url),
        view.action("Copy Item Name", "copy", name.as_str()),
        view.action("Copy Signature", "signature", json!({"name": symbol.name})),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut row = ui::list_item(&symbol.name, &name, &symbol.name, Some(&symbol.role), ids);
    row["props"]["icon"] = json!(role_icon(&symbol.role));
    row
}

fn browser_url(library: &Library, symbol: &Symbol) -> String {
    let path = if library.anchors { symbol.path.as_str() } else { symbol.path.split('#').next().unwrap_or_default() };
    Url::parse(library.base).and_then(|base| base.join(path)).map_or_else(|_| library.base.to_owned(), Into::into)
}

/// What the user typed as the start of a symbol, so that `pd.` and `df.` find what they stand for.
fn normalised(library: &Library, query: &str) -> String {
    let mut text = query.trim().to_lowercase();
    for prefix in [library.package, library.alias] {
        if let Some(rest) = text.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('.')) {
            text = rest.to_owned();
            break;
        }
    }
    for (name, variable) in library.variables {
        if let Some(rest) = text.strip_prefix(variable).and_then(|rest| rest.strip_prefix('.')) {
            return format!("{}.{rest}", name.to_lowercase());
        }
    }
    text
}

fn score(symbol: &Symbol, query: &str) -> Option<i64> {
    let (short, name) = (symbol.short.to_lowercase(), symbol.name.to_lowercase());
    let extra = short.chars().count() as i64 - query.chars().count() as i64;
    let base = if short == query {
        120
    } else if short.starts_with(query) {
        100 - extra.min(30)
    } else if short.contains(query) {
        // The last part of a name is what people remember.
        if short.rsplit('.').next().is_some_and(|last| last == query) { 90 } else { 70 }
    } else if name.contains(query) {
        60
    } else if query.split_whitespace().all(|word| name.contains(word)) {
        40
    } else {
        return None;
    };
    Some(base - 5 * short.matches('.').count() as i64)
}

fn matches<'a>(library: &Library, symbols: &[&'a Symbol], query: &str) -> Vec<&'a Symbol> {
    let query = normalised(library, query);
    if query.is_empty() {
        return symbols.iter().copied().take(SHOWN_AT_FIRST).collect();
    }
    let mut found: Vec<(i64, &Symbol)> = symbols.iter().filter_map(|s| Some((score(s, &query)?, *s))).collect();
    // The list is already sorted by name, and this sort keeps that order between equals.
    found.sort_by_key(|(score, _)| -score);
    found.into_iter().take(SHOWN).map(|(_, symbol)| symbol).collect()
}

// ---------------------------------------------------------------- The inventory

fn has_header(bytes: &[u8]) -> bool {
    bytes.starts_with(b"# Sphinx inventory version 2")
}

async fn index(
    ctx: &ExtensionContext,
    library: &'_ Library,
    settings: &Settings,
    force: bool,
) -> Result<shared::Loaded<Vec<Symbol>>, String> {
    let source = if settings.local { &settings.folder } else { "online" };
    let key = format!("{}|{}|{source}", library.package, ctx.paths.data_dir.display());
    INDEX
        .load(&key, force, async {
            let (bytes, notice) = if settings.local {
                (read_local(&settings.folder, "objects.inv").await?, None)
            } else {
                let request = web::Request::get(format!("{}objects.inv", library.base)).follow().timeout(30);
                let place = Place { folder: "inventory", name: library.package, max_age: DAY };
                match shared::fetch(ctx, place, force, request, has_header).await {
                    Ok(stored) => (stored.bytes, stored.notice),
                    Err(reason) if settings.folder.is_empty() => return Err(reason),
                    Err(reason) => match read_local(&settings.folder, "objects.inv").await {
                        Ok(bytes) => (bytes, Some(format!("{reason} The local docs folder is used instead."))),
                        Err(_) => return Err(reason),
                    },
                }
            };
            let package = library.package.to_owned();
            let symbols = tokio::task::spawn_blocking(move || inventory(&bytes, &package))
                .await
                .map_err(|_| "The symbol list could not be read")??;
            Ok((symbols, notice))
        })
        .await
}

/// Four text lines, then compressed lines of `name role priority path display name`.
fn inventory(bytes: &[u8], package: &str) -> Result<Vec<Symbol>, String> {
    if !has_header(bytes) {
        return Err("The symbol list (objects.inv) has an unknown format".into());
    }
    let mut body = bytes;
    for _ in 0..4 {
        let end = body.iter().position(|b| *b == b'\n').ok_or("The symbol list (objects.inv) is damaged")?;
        body = &body[end + 1..];
    }
    let mut raw = Vec::new();
    ZlibDecoder::new(body)
        .take(INVENTORY_LIMIT)
        .read_to_end(&mut raw)
        .map_err(|_| "The symbol list (objects.inv) is damaged")?;
    let mut symbols = BTreeMap::new();
    for line in String::from_utf8_lossy(&raw).lines() {
        if let Some(symbol) = symbol(line, package) {
            symbols.entry(symbol.short.to_lowercase()).or_insert(symbol);
        }
    }
    if symbols.is_empty() {
        return Err("The symbol list (objects.inv) has no entries for this library".into());
    }
    Ok(symbols.into_values().collect())
}

fn symbol(line: &str, package: &str) -> Option<Symbol> {
    let mut parts = line.split_whitespace();
    let (name, role, _, path) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let role = role.strip_prefix("py:")?;
    if !matches!(role, "function" | "method" | "attribute" | "data" | "class" | "property" | "module" | "exception") {
        return None;
    }
    let short = name.strip_prefix(package)?.strip_prefix('.')?;
    if name.len() > 300 || short.split('.').any(|part| part.is_empty() || part.starts_with('_')) {
        return None;
    }
    let path = match path.strip_suffix('$') {
        Some(start) => format!("{start}{name}"),
        None => path.to_owned(),
    };
    Some(Symbol { name: name.into(), short: short.into(), role: role.into(), path })
}

// ---------------------------------------------------------------- Downloaded docs

/// Reads a file of a downloaded documentation folder, never anything outside it.
async fn read_local(folder: &str, path: &str) -> Result<Vec<u8>, String> {
    if folder.is_empty() {
        return Err("Choose the Local Docs Directory in the extension settings.".into());
    }
    let (folder, path) = (PathBuf::from(folder), path.to_owned());
    tokio::task::spawn_blocking(move || {
        let root = local_root(&folder).ok_or("The Local Docs Directory has no \"stable\" folder with an objects.inv file.")?;
        let file = inside(&root, &path).ok_or("This page has an unusable address")?;
        let mut bytes = vec![];
        std::fs::File::open(file)
            .and_then(|file| file.take(PAGE_LIMIT as u64).read_to_end(&mut bytes))
            .map_err(|_| "The Local Docs Directory does not contain this page.")?;
        Ok(bytes)
    })
    .await
    .map_err(|_| "The local docs could not be read")?
}

/// `stable` can be a folder, or a small text file naming the folder it stands for (a link that
/// was unpacked on Windows). The chosen folder may also be the docs folder itself.
fn local_root(folder: &Path) -> Option<PathBuf> {
    let stable = folder.join("stable");
    let mut candidates = vec![stable.clone()];
    if std::fs::metadata(&stable).is_ok_and(|m| m.is_file() && m.len() < 1024) {
        let target = std::fs::read_to_string(&stable).ok()?;
        candidates.extend(inside(folder, target.trim().trim_end_matches('/')));
    }
    candidates.push(folder.to_owned());
    candidates.into_iter().find(|root| root.join("objects.inv").is_file())
}

fn inside(root: &Path, address: &str) -> Option<PathBuf> {
    let path = percent_decoded(address.split(['#', '?']).next()?)?;
    let mut full = root.to_owned();
    for part in path.split('/') {
        if part.is_empty() || part.starts_with('.') || part.contains(['\\', ':', '\0']) {
            return None;
        }
        full.push(part);
    }
    Some(full)
}

fn percent_decoded(text: &str) -> Option<String> {
    let mut out = vec![];
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let (high, low) = (char::from(bytes.next()?).to_digit(16)?, char::from(bytes.next()?).to_digit(16)?);
            out.push((high * 16 + low) as u8);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------- One symbol

struct Document {
    signature: String,
    markdown: String,
}

fn is_page(bytes: &[u8]) -> bool {
    let start = &bytes[..bytes.len().min(4096)];
    let start = String::from_utf8_lossy(start).to_ascii_lowercase();
    start.contains("<html") || start.contains("<!doctype html")
}

async fn document(
    ctx: &ExtensionContext,
    library: &Library,
    settings: &Settings,
    symbol: &Symbol,
    force: bool,
) -> Result<(Document, Option<String>), String> {
    let file = symbol.path.split('#').next().unwrap_or_default();
    let (bytes, notice) = if settings.local {
        (read_local(&settings.folder, file).await?, None)
    } else {
        let address = format!("{}{file}", library.base);
        let request = web::Request::get(&address).follow().timeout(30).limit(PAGE_LIMIT);
        let place = Place { folder: "pages", name: &address, max_age: 7 * DAY };
        match shared::fetch(ctx, place, force, request, is_page).await {
            Ok(stored) => (stored.bytes, stored.notice),
            Err(reason) if settings.folder.is_empty() => return Err(reason),
            Err(reason) => match read_local(&settings.folder, file).await {
                Ok(bytes) => (bytes, Some(format!("{reason} The local docs folder is used instead."))),
                Err(_) => return Err(reason),
            },
        }
    };
    let (name, package, url) = (symbol.name.clone(), library.package, browser_url(library, symbol));
    let read = move || read_page(&String::from_utf8_lossy(&bytes), &name, package, &url);
    let document = tokio::task::spawn_blocking(read)
        .await
        .map_err(|_| "The page could not be read")?
        .ok_or("The page has no documentation for this name")?;
    Ok((document, notice))
}

async fn find(ctx: &ExtensionContext, library: &Library, settings: &Settings, name: &str) -> Result<Arc<Vec<Symbol>>, String> {
    let symbols = index(ctx, library, settings, false).await?.data;
    if symbols.iter().any(|s| s.name == name) {
        Ok(symbols)
    } else {
        Err("This name is no longer in the documentation".into())
    }
}

async fn show(
    ctx: &ExtensionContext,
    library: &Library,
    settings: &Settings,
    name: &str,
    force: bool,
    state: &mut Value,
) -> Value {
    let title = shown_name(library, settings, name);
    let symbols = match find(ctx, library, settings, name).await {
        Ok(symbols) => symbols,
        Err(reason) => return shared::trouble_page(ui::View::default(), state, &title, &reason, library.base),
    };
    let Some(symbol) = symbols.iter().find(|s| s.name == name) else {
        return shared::trouble_page(ui::View::default(), state, &title, "This name is gone", library.base);
    };
    let url = browser_url(library, symbol);
    let (document, notice) = match document(ctx, library, settings, symbol, force).await {
        Ok(found) => found,
        Err(reason) => return shared::trouble_page(ui::View::default(), state, &title, &reason, &url),
    };
    let signature = wrapped(&shown_name(library, settings, &document.signature));
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(&title));
    if let Some(notice) = &notice {
        markdown.push_str(&format!("> {}\n\n", ui::escape_markdown(notice)));
    }
    if !signature.is_empty() {
        markdown.push_str(&format!("{}\n\n", shared::code_block("python", &signature)));
    }
    markdown.push_str(&document.markdown);
    let mut view = ui::View::default();
    let mut ids = vec![
        view.action("Open in Browser", "open", url.as_str()),
        view.action("Copy URL", "copy", url.as_str()),
        view.action("Copy Item Name", "copy", title.as_str()),
    ];
    if !signature.is_empty() {
        ids.push(view.action("Copy Signature", "copy", signature));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    let metadata = vec![
        shared::label("Detail", "Name", &symbol.name),
        shared::label("Detail", "Kind", &symbol.role),
        shared::link("Detail", "Source", &format!("{} documentation", library.title), &url),
    ];
    let root = shared::page(&mut view, shared::cut(markdown, DOCUMENT_LIMIT), ids, metadata);
    view.finish(state, &title, root)
}

async fn copy_signature(ctx: &ExtensionContext, library: &Library, settings: &Settings, name: &str) -> CoreResult {
    let symbols = find(ctx, library, settings, name).await?;
    let symbol = symbols.iter().find(|s| s.name == name).ok_or("This name is gone")?;
    let (document, _) = document(ctx, library, settings, symbol, false).await?;
    if document.signature.is_empty() {
        return Err("The documentation gives no signature for this name".into());
    }
    let signature = wrapped(&shown_name(library, settings, &document.signature));
    ui::copy_text(ctx, &signature, "Signature copied").await
}

fn read_page(html: &str, name: &str, package: &str, url: &str) -> Option<Document> {
    let page = html::parse(html);
    let base = Url::parse(url).ok();
    let converter = Converter { base: base.as_ref(), images: false };
    if let Some(entry) = page.find(&|e| e.name == "dl" && e.elements().any(|dt| dt.name == "dt" && dt.attribute("id") == name)) {
        return Some(read_entry(entry, name, package, &converter));
    }
    // A module page describes itself in its section, without a signature.
    let anchor = format!("module-{name}");
    let holds = |e: &Element| e.elements().any(|child| child.attribute("id") == anchor);
    let section = page.find(&|e| matches!(e.name.as_str(), "section" | "article" | "main") && (e.attribute("id") == anchor || holds(e)));
    if let Some(section) = section {
        let blocks = converter.blocks(section);
        return Some(Document { signature: String::new(), markdown: blocks.join("\n\n") });
    }
    let first = page.find(&|e| e.name == "dl" && e.has_class("py"))?;
    Some(read_entry(first, name, package, &converter))
}

fn read_entry(entry: &Element, name: &str, package: &str, converter: &Converter) -> Document {
    let mut signature = String::new();
    let mut markdown = String::new();
    let mut mine = false;
    for part in entry.elements() {
        if part.name == "dt" {
            let id = part.attribute("id");
            // Several names can share one description, so only the first signature is a fallback.
            if signature.is_empty() || id == name {
                signature = clean_signature(part, name, package);
                mine = true;
            }
        } else if part.name == "dd" && mine {
            markdown = description(part, converter);
            break;
        }
    }
    Document { signature, markdown }
}

/// The body of an entry. Parameter lists become bullet points; the rest is converted as it is.
fn description(body: &Element, converter: &Converter) -> String {
    let mut blocks = vec![];
    let mut plain = Element::default();
    let settle = |plain: &mut Element, blocks: &mut Vec<String>| {
        blocks.extend(converter.blocks(plain));
        plain.children.clear();
    };
    for child in &body.children {
        match child {
            Node::Element(e) if e.name == "dl" && e.has_class("field-list") => {
                settle(&mut plain, &mut blocks);
                fields(e, converter, &mut blocks);
            }
            Node::Element(e) => {
                settle(&mut plain, &mut blocks);
                blocks.extend(converter.element(e));
            }
            Node::Text(text) => plain.children.push(Node::Text(text.clone())),
        }
    }
    settle(&mut plain, &mut blocks);
    blocks.join("\n\n")
}

fn fields(list: &Element, converter: &Converter, blocks: &mut Vec<String>) {
    for part in list.elements() {
        if part.name == "dt" {
            blocks.push(format!("## {}", ui::escape_markdown(part.line().trim_end_matches(':').trim())));
            continue;
        }
        let Some(inner) = part.elements().find(|e| e.name == "dl") else {
            blocks.extend(converter.blocks(part));
            continue;
        };
        let mut lines: Vec<String> = vec![];
        for item in inner.elements() {
            if item.name == "dt" {
                lines.push(format!("- {}", field_name(item)));
            } else {
                let text = converter.blocks(item).join("\n\n");
                if let Some(line) = lines.last_mut().filter(|_| !text.is_empty()) {
                    line.push_str("\n\n");
                    line.push_str(&text);
                }
            }
        }
        let indented = lines.iter().map(|line| line.replace('\n', "\n  ").replace("\n  \n", "\n\n"));
        blocks.push(indented.collect::<Vec<_>>().join("\n"));
    }
}

fn field_name(term: &Element) -> String {
    let kind = term.find(&|e| e.has_class("classifier")).map(Element::line).unwrap_or_default();
    let name = term.find(&|e| e.name == "strong").map_or_else(|| term.line(), Element::line);
    match (name.is_empty(), kind.is_empty()) {
        (_, true) => format!("**{}**", ui::escape_markdown(&name)),
        (true, false) => shared::code_span(&kind),
        _ => format!("**{}** {}", ui::escape_markdown(&name), shared::code_span(&kind)),
    }
}

fn signature_text(element: &Element, out: &mut String) {
    for child in &element.children {
        match child {
            Node::Text(text) => out.push_str(text),
            Node::Element(e) if e.has_class("headerlink") || e.has_class("viewcode-link") => {}
            Node::Element(e) => signature_text(e, out),
        }
    }
}

/// The signature on one line, starting with the full name.
fn clean_signature(term: &Element, name: &str, package: &str) -> String {
    let mut text = String::new();
    signature_text(term, &mut text);
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(at) = text.find(" = <") {
        // The value of a ufunc or constant, not part of how it is called.
        if !text[..at].contains('(') || text[..at].ends_with(')') {
            text.truncate(at);
        }
    }
    let text = text.trim_end_matches(['#', '\u{b6}', ' ']).replace("( ", "(").replace(",)", ")").replace(", )", ")").replace(" )", ")");
    let (words, rest) = text.split_at(keywords(&text));
    let short = name.strip_prefix(package).and_then(|rest| rest.strip_prefix('.')).unwrap_or(name);
    let last = short.rsplit('.').next().unwrap_or(short);
    for start in [name, short, last] {
        if let Some(tail) = rest.strip_prefix(start).filter(|t| !t.starts_with(|c: char| c.is_alphanumeric() || c == '_')) {
            return format!("{words}{name}{tail}");
        }
    }
    text
}

/// The length of leading words such as `class` or `property`.
fn keywords(text: &str) -> usize {
    let mut length = 0;
    while let Some(word) = ["class ", "property ", "classmethod ", "static ", "exception ", "abstract ", "async ", "final "]
        .iter()
        .find(|word| text[length..].starts_with(**word))
    {
        length += word.len();
    }
    length
}

/// A long signature with one parameter on each line.
fn wrapped(signature: &str) -> String {
    let Some(open) = signature.find('(').filter(|_| signature.chars().count() > 88) else {
        return signature.to_owned();
    };
    let mut out = format!("{}\n    ", &signature[..=open]);
    let (mut depth, mut quote, mut skip_space) = (0_i32, None, false);
    let rest = &signature[open + 1..];
    for (at, c) in rest.char_indices() {
        if std::mem::take(&mut skip_space) && c == ' ' {
            continue;
        }
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')') if depth == 0 => {
                out.push_str(",\n");
                out.push_str(&rest[at..]);
                return out;
            }
            (None, ')' | ']' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push_str(",\n    ");
                skip_space = true;
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    signature.to_owned()
}

/// Writes names the way they appear in code: `np.` for `numpy.`, and `df.` for a data frame.
fn shown_name(library: &Library, settings: &Settings, text: &str) -> String {
    if !settings.short_prefix {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let length = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        if length == 0 {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let word = &rest[..length];
        rest = &rest[length..];
        if out.ends_with('.') {
            out.push_str(word);
        } else if word == library.package && rest.starts_with('.') {
            let member = library.variables.iter().find_map(|(name, variable)| {
                let tail = rest.strip_prefix('.')?.strip_prefix(name)?;
                tail.starts_with('.').then_some((*variable, tail))
            });
            match member {
                Some((variable, tail)) => {
                    out.push_str(variable);
                    rest = tail;
                }
                None => out.push_str(library.alias),
            }
        } else {
            let variable = library.variables.iter().find(|(name, _)| {
                word.eq_ignore_ascii_case(name) || word.strip_suffix('s').is_some_and(|w| w.eq_ignore_ascii_case(name))
            });
            out.push_str(variable.map_or(word, |(_, variable)| variable));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    static PANDAS: &Library = &crate::pandas_documentation_search::LIBRARY;
    static POLARS: &Library = &crate::polars_documentation_search::LIBRARY;
    static NUMPY: &Library = &crate::numpy_documentation_search::LIBRARY;

    fn settings(short_prefix: bool) -> Settings {
        Settings { local: false, folder: String::new(), short_prefix, hide_api: true }
    }

    fn packed(lines: &str) -> Vec<u8> {
        let mut out = b"# Sphinx inventory version 2\n# Project: x\n# Version: 1\n# rest is zlib\n".to_vec();
        let mut encoder = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
        encoder.write_all(lines.as_bytes()).unwrap();
        out.extend(encoder.finish().unwrap());
        out
    }

    #[test]
    fn the_inventory_keeps_public_symbols() {
        let symbols = inventory(
            &packed(
                "pandas.DataFrame.merge py:method 1 reference/api/pandas.DataFrame.merge.html#$ -\n\
                 pandas._private.x py:function 1 a.html#$ -\npandas.DataFrame.__init__ py:method 1 a.html#$ -\n\
                 other.thing py:function 1 a.html#$ -\nindex std:doc -1 index.html Home page\nbroken\n\
                 pandas.DataFrame.merge py:method 1 second.html#$ -\npandas.concat py:function 1 reference/x.html -\n",
            ),
            "pandas",
        )
        .unwrap();
        assert_eq!(symbols.iter().map(|s| s.short.as_str()).collect::<Vec<_>>(), ["concat", "DataFrame.merge"]);
        assert_eq!(symbols[1].path, "reference/api/pandas.DataFrame.merge.html#pandas.DataFrame.merge");
        assert_eq!(symbols[1].role, "method");
        for bad in [&b""[..], b"<html>", b"# Sphinx inventory version 2\n", b"# Sphinx inventory version 2\n\n\n\nnot zlib"] {
            assert!(inventory(bad, "pandas").is_err());
        }
        assert!(inventory(&packed(""), "pandas").is_err());
    }

    fn named(names: &[&str]) -> Vec<Symbol> {
        let symbol = |name: &&str| Symbol {
            name: format!("pandas.{name}"),
            short: (*name).into(),
            role: "method".into(),
            path: "a.html#x".into(),
        };
        names.iter().map(symbol).collect()
    }

    #[test]
    fn the_best_match_comes_first() {
        let symbols = named(&["concat", "DataFrame.join", "DataFrame.merge", "merge", "merge_asof", "Series.str.join"]);
        let all: Vec<&Symbol> = symbols.iter().collect();
        let find = |query: &str| matches(PANDAS, &all, query).iter().map(|s| s.short.as_str()).collect::<Vec<_>>();
        assert_eq!(find("merge"), ["merge", "merge_asof", "DataFrame.merge"]);
        assert_eq!(find("df.jo"), ["DataFrame.join"]);
        assert_eq!(find("pd.merge")[0], "merge");
        assert_eq!(find("S.str"), ["Series.str.join"]);
        assert_eq!(find("join series"), ["Series.str.join"]);
        assert!(find("привет 🙂").is_empty() && find(&"x".repeat(5000)).is_empty());
        assert_eq!(find("").len(), 6);
    }

    #[test]
    fn names_use_the_common_aliases() {
        let on = settings(true);
        for (library, text, expected) in [
            (NUMPY, "numpy.fft.fft(a, out=numpy.array)", "np.fft.fft(a, out=np.array)"),
            (PANDAS, "pandas.DataFrame.merge(right: DataFrame)", "df.merge(right: df)"),
            (PANDAS, "pandas.DataFrame(data)", "pd.DataFrame(data)"),
            (PANDAS, "pandas.Series.str.join", "s.str.join"),
            (PANDAS, "pandas.array(arrays)", "pd.array(arr)"),
            (POLARS, "polars.LazyFrame.join(other: LazyFrame)", "lf.join(other: lf)"),
            (POLARS, "polars.col", "pl.col"),
        ] {
            assert_eq!(shown_name(library, &on, text), expected);
        }
        assert_eq!(shown_name(PANDAS, &settings(false), "pandas.DataFrame.x"), "pandas.DataFrame.x");
    }

    const PAGE: &str = r##"<!doctype html><html><body><dl class="py method">
      <dt class="sig sig-object py" id="polars.DataFrame.join"><span>DataFrame.</span><span>join</span>(
        <dl><dd><em>other: DataFrame</em>,</dd> <dd><em>how: str = 'inner'</em>,</dd></dl>) &#8594; DataFrame<a><span class="viewcode-link">[source]</span></a><a class="headerlink">#</a></dt>
      <dd><p>Join <code>a|b</code> &lt;frames&gt;.</p>
        <dl class="field-list"><dt>Parameters<span>:</span></dt><dd><dl>
          <dt><strong>other</strong><span class="classifier">DataFrame</span></dt><dd><p>Right side.</p><p>Second.</p></dd>
          <dt><strong>how</strong></dt><dd><p>Strategy.</p></dd></dl></dd>
          <dt>Returns:</dt><dd><dl><dt>DataFrame</dt><dd><p>Joined.</p></dd></dl></dd></dl>
        <p class="rubric">Examples</p><div class="highlight"><pre><span>&gt;&gt;&gt; </span>df.join(x)
</pre></div></dd></dl></body></html>"##;

    #[test]
    fn a_page_is_read() {
        let page = read_page(PAGE, "polars.DataFrame.join", "polars", "https://a.example/x.html").unwrap();
        assert_eq!(page.signature, "polars.DataFrame.join(other: DataFrame, how: str = 'inner') \u{2192} DataFrame");
        assert_eq!(
            page.markdown,
            "Join `a|b` \\<frames\\>\\.\n\n## Parameters\n\n- **other** `DataFrame`\n\n  Right side\\.\n\n  Second\\.\n- **how**\n\n  Strategy\\.\n\n\
             ## Returns\n\n- **DataFrame**\n\n  Joined\\.\n\n### Examples\n\n```\n>>> df.join(x)\n```"
        );
        assert!(read_page("<html>nothing", "polars.x", "polars", "https://a.example").is_none());
    }

    #[test]
    fn long_signatures_are_wrapped() {
        let long = format!("pd.f(a, b=(1, 2), c='x, y', {}) -> int", "d".repeat(80));
        assert_eq!(wrapped(&long), format!("pd.f(\n    a,\n    b=(1, 2),\n    c='x, y',\n    {},\n) -> int", "d".repeat(80)));
        assert_eq!(wrapped("pd.f(a)"), "pd.f(a)");
        let broken = format!("f({}", "(".repeat(200));
        assert_eq!(wrapped(&broken), broken);
    }

    #[test]
    fn local_paths_stay_inside_the_folder() {
        let root = Path::new("docs");
        assert_eq!(inside(root, "a/b%20c.html#x"), Some(root.join("a").join("b c.html")));
        for bad in ["../x", "/etc/passwd", "a/../../x", "a\\b", "c:/x", "%2e%2e/x", "a%2F..%2Fx", "", "%zz"] {
            assert!(inside(root, bad).is_none(), "{bad}");
        }
    }
}
