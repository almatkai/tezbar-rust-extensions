//! Elixir: the functions, macros, types and callbacks of the standard library, from hexdocs.pm.
//!
//! The list is made from the search index of the documentation. A short form of it is kept, so the
//! network is needed once a day at most; a single entry is read from its page when it is opened.
use crate::kit::{self, text, After, App, Choice, Fault, Page, Row, View};
use crate::{html, net::Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://hexdocs.pm/elixir/";
const STORE: &str = "index";
/// Seconds until the index is compared with the published one again.
const FRESH: i64 = 24 * 3600;

/// The modules that the original offers, in its order.
const MODULES: [&str; 72] = [
    "Kernel", "Kernel.SpecialForms", "Atom", "Base", "Date", "DateTime", "Duration", "Exception", "Float", "Function", "Integer", "Module",
    "NaiveDateTime", "Record", "Regex", "String", "Time", "Tuple", "URI", "Version", "Version.Requirement", "Access", "Date.Range", "Enum",
    "Keyword", "List", "Map", "MapSet", "Range", "Stream", "File", "File.Stat", "File.Stream", "IO", "IO.ANSI", "IO.Stream", "OptionParser",
    "Path", "Port", "StringIO", "System", "Calendar", "Calendar.ISO", "Calendar.TimeZoneDatabase", "Calendar.UTCOnlyTimeZoneDatabase", "Agent",
    "Application", "Config", "Config.Provider", "Config.Reader", "DynamicSupervisor", "GenServer", "Node", "PartitionSupervisor", "Process",
    "Registry", "Supervisor", "Task", "Task.Supervisor", "Collectable", "Enumerable", "Inspect", "Inspect.Algebra", "Inspect.Opts", "List.Chars",
    "Protocol", "String.Chars", "Code", "Code.Fragment", "Kernel.ParallelCompiler", "Macro", "Macro.Env",
];

/// The kinds of entries in the order of the list, with the color of their tag.
const KINDS: [(&str, &str); 4] = [("Function", "#A855F7"), ("Macro", "#EF4444"), ("Type", "#EAB308"), ("Callback", "#22C55E")];

struct Elixir;

fn service() -> Service {
    Service { name: "hexdocs.pm", reason: |_| None, secret: String::new() }
}

fn kind(raw: &str) -> Option<&'static str> {
    match raw {
        "function" => Some("Function"),
        "macro" => Some("Macro"),
        "type" | "opaque" => Some("Type"),
        "callback" | "macrocallback" => Some("Callback"),
        _ => None,
    }
}

/// The first sentence, without the marks of Markdown.
fn summary(doc: &str) -> String {
    let first = doc.split("\n\n").next().unwrap_or_default();
    let first = first.split_once(".\n").map_or(first, |(first, _)| first);
    let first = kit::line(&first.replace('`', ""));
    if first.is_empty() || first.ends_with(['.', '!', '?', ':']) { first } else { format!("{first}.") }
}

/// Every entry of the known modules, in the order of `MODULES` and `KINDS`. Parts of a text, such as
/// its examples, are entries of their own in the index; their titles do not begin with a module.
fn entries(index: &Value) -> Vec<Value> {
    let mut found: Vec<(usize, usize, Value)> = vec![];
    for item in kit::array(&index["items"]) {
        let (title, place) = (text(item, "title"), text(item, "ref"));
        let Some(kind) = kind(text(item, "type")) else { continue };
        let Some((module, anchor)) = place.split_once(".html#") else { continue };
        let Some(at) = MODULES.iter().position(|known| *known == module) else { continue };
        let Some(name) = title.strip_prefix(module).and_then(|rest| rest.strip_prefix('.')) else { continue };
        if name.is_empty() || name.contains(char::is_whitespace) || anchor.contains(char::is_whitespace) || place.len() > 300 {
            continue;
        }
        let order = KINDS.iter().position(|(other, _)| *other == kind).unwrap_or(0);
        found.push((at, order, json!({"module": module, "name": kit::line(name), "kind": kind, "about": summary(text(item, "doc")), "ref": place})));
    }
    found.sort_by_key(|(at, order, _)| (*at, *order));
    found.into_iter().map(|(_, _, entry)| entry).take(10_000).collect()
}

/// The name of the file with the index, as the search page of the documentation gives it.
fn index_file(page: &str) -> Option<String> {
    const START: &str = "dist/search_data-";
    let rest = page.split_once(START)?.1;
    let hash: String = rest.chars().take_while(char::is_ascii_alphanumeric).take(64).collect();
    (!hash.is_empty() && rest.get(hash.len()..)?.starts_with(".js")).then(|| format!("{START}{hash}.js"))
}

/// The index out of its script: `searchData={...}`.
fn index(script: &str) -> Option<Value> {
    let start = script.find('{')?;
    serde_json::Deserializer::from_str(script.get(start..)?).into_iter::<Value>().next()?.ok()
}

async fn fetch(known: &str) -> Result<Option<(String, Vec<Value>)>, Fault> {
    let service = service();
    let page = service.page(|| web::Request::get(format!("{SITE}search.html")).follow()).await?;
    let file = index_file(&page).ok_or_else(|| service.strange())?;
    if file == known {
        return Ok(None);
    }
    let script = service.page(|| web::Request::get(format!("{SITE}{file}")).limit(24_000_000).timeout(40).follow()).await?;
    let rows = kit::aside_work(move || index(&script).map(|index| entries(&index)).unwrap_or_default()).await?;
    if rows.is_empty() { Err(service.strange()) } else { Ok(Some((file, rows))) }
}

/// All entries: the kept ones, renewed when a newer index is out. Without a connection the kept
/// ones are good enough.
async fn all(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let old = kit::array(&kept["rows"]).to_vec();
    let now = chrono::Utc::now().timestamp();
    let age = now.saturating_sub(kept["checked"].as_i64().unwrap_or(0));
    if !old.is_empty() && (0..FRESH).contains(&age) {
        return Ok(old);
    }
    let known = if old.is_empty() { "" } else { text(&kept, "file") };
    let (fields, rows) = match fetch(known).await {
        Ok(Some((file, rows))) => (json!({"file": file, "checked": now, "rows": rows}), rows),
        Ok(None) => (json!({"file": known, "checked": now, "rows": old}), old),
        Err(_) if !old.is_empty() => return Ok(old),
        Err(fault) => return Err(fault),
    };
    // Failing to keep it only means that it is fetched again.
    let keep = move |store: &mut Value| {
        *store = fields;
        Ok(())
    };
    let _ = sdk::update_store(ctx, STORE, keep).await;
    Ok(rows)
}

/// The specification and the text of one entry, as Markdown.
fn read(page: &str, place: &str) -> Option<String> {
    let base = Url::parse(SITE).ok()?.join(place).ok()?;
    let anchor = place.split_once('#')?.1;
    let page = html::page(page);
    let section = html::all(page.root_element(), "section.detail").into_iter().find(|section| section.value().id() == Some(anchor))?;
    let specs: Vec<String> = html::all(section, ".specs pre").iter().map(|spec| spec.text().collect::<String>()).map(|spec| format!("```elixir\n{}\n```", kit::plain(&spec, 20_000).trim().replace("```", ""))).collect();
    let mut out = String::new();
    if !specs.is_empty() {
        out = format!("## Specs\n\n{}\n\n", specs.join("\n\n"));
    }
    let converter = html::Converter { base: &base };
    let is_specs = |part: &ego_tree::NodeRef<scraper::Node>| part.value().as_element().is_some_and(|element| element.classes().any(|class| class == "specs"));
    let parts = html::first(section, "section.docstring").into_iter().flat_map(|text| text.children()).filter(|part| !is_specs(part));
    let body = parts.map(|part| converter.page(part)).filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    out.push_str("## Documentation\n\n");
    out.push_str(if body.is_empty() { "*No documentation available.*" } else { &body });
    Some(out)
}

fn full_name(entry: &Value) -> String {
    format!("{}.{}", text(entry, "module"), text(entry, "name"))
}

/// `Enum.map/2` is called as `Enum.map()`.
fn call(entry: &Value) -> String {
    let name = text(entry, "name");
    format!("{}.{}()", text(entry, "module"), name.rsplit_once('/').map_or(name, |(name, _)| name))
}

fn chosen(screen: &Value) -> &'static str {
    KINDS.iter().map(|(kind, _)| *kind).find(|kind| *kind == text(screen, "type")).unwrap_or("All")
}

fn row(entry: &Value, view: &mut View) -> Value {
    let kind = text(entry, "kind");
    let color = KINDS.iter().find(|(other, _)| *other == kind).map_or("#A855F7", |(_, color)| color);
    let show = view.action("Show", "push", json!({"kind": "entry", "entry": entry}));
    let actions = vec![show, view.action("Open in Browser", "open", format!("{SITE}{}", text(entry, "ref")))];
    Row {
        id: &format!("{kind}:{}", text(entry, "ref")),
        title: &full_name(entry),
        subtitle: text(entry, "about"),
        icon: kit::glyph("ƒ"),
        accessories: vec![kit::tag(kind, color)],
        actions,
    }
    .build()
}

/// Entries in sections that are named after the module or, inside one module, after the kind.
fn listing(screen: &Value, view: &mut View) -> Page {
    let wanted = chosen(screen);
    let module = text(screen, "module");
    let query = text(screen, "query");
    let (rows, more) = kit::chosen(screen, |entry| (wanted == "All" || text(entry, "kind") == wanted) && kit::fits(query, &full_name(entry)));
    let group = if module.is_empty() { "module" } else { "kind" };
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for entry in rows {
        let name = text(entry, group);
        let drawn = row(entry, view);
        match sections.last_mut().filter(|(last, _)| *last == name) {
            Some((_, rows)) => rows.push(drawn),
            None => sections.push((name, vec![drawn])),
        }
    }
    let children = sections.into_iter().map(|(name, rows)| ui::section(name, rows)).collect();
    let children = kit::rows_or(children, "Nothing Found", "Try a shorter name, or choose All beside the search field.", &[]);
    Page::new(if module.is_empty() { "Elixir Functions" } else { module }, kit::list(children, kit::searched("Search functions…", screen, more)))
}

fn modules(screen: &Value, view: &mut View) -> Page {
    let query = text(screen, "query");
    let mut items = vec![];
    for module in MODULES.iter().filter(|module| kit::fits(query, module)) {
        let show = view.action("Show", "push", json!({"kind": "module", "module": module, "local": true}));
        let actions = vec![show, view.action("Open in Browser", "open", format!("{SITE}{module}.html"))];
        items.push(Row { id: module, title: module, icon: kit::glyph("◈"), actions, ..Row::default() }.build());
    }
    let items = kit::rows_or(items, "No Module Found", "Try a shorter name.", &[]);
    Page::new("Elixir Modules", kit::list(items, kit::searched("Search modules…", screen, false)))
}

impl App for Elixir {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": if text(payload, "command") == "search-modules" { "modules" } else { "all" }, "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "modules" => return Ok(()),
            "entry" => {
                let place = text(&screen["entry"], "ref").to_owned();
                let file = place.split_once('#').map_or(place.as_str(), |(file, _)| file).to_owned();
                let page = service().page(|| web::Request::get(format!("{SITE}{file}")).limit(12_000_000).timeout(25).follow()).await?;
                let body = kit::aside_work(move || read(&page, &place)).await?;
                screen["body"] = json!(body.ok_or_else(|| Fault::titled("Not Found", "This entry is no longer on its page in the documentation."))?);
                return Ok(());
            }
            _ => {}
        }
        if screen["type"].is_null() {
            screen["type"] = json!(kit::remembered(ctx, "type").await.unwrap_or_default());
        }
        let mut rows = all(ctx).await?;
        if text(screen, "kind") == "module" {
            rows.retain(|entry| entry["module"] == screen["module"]);
        }
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "modules" => modules(screen, view),
            "entry" => {
                let entry = &screen["entry"];
                let (name, call) = (full_name(entry), call(entry));
                let actions = vec![
                    kit::copy(view, "Copy Function Call", &call, "Function call copied"),
                    view.action("Paste Function Call", "paste", call.as_str()),
                    view.action("Open in Browser", "open", format!("{SITE}{}", text(entry, "ref"))),
                ];
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(&name), text(screen, "body"));
                Page::new(name, kit::detail(&markdown, &[], actions))
            }
            _ => listing(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        if matches!(text(screen, "kind"), "modules" | "entry") {
            return None;
        }
        let options = kit::options(&[("All", "All"), ("Function", "Function"), ("Macro", "Macro"), ("Type", "Type"), ("Callback", "Callback")]);
        Some(Choice { tooltip: "Select Function Type", key: "type", selected: chosen(screen), reload: false, keep: Some("type") }.build(view, &options))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Elixir, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_entries_of_known_modules_are_listed() {
        let item = |kind: &str, title: &str, place: &str| json!({"type": kind, "title": title, "ref": place, "doc": "Adds `a`.\nMore"});
        let index = json!({"items": [
            item("callback", "Exception.message/1", "Exception.html#c:message/1"),
            item("function", "Exception.message/1", "Exception.html#message/1"),
            item("function", "Examples - Exception.message/1", "Exception.html#message/1-examples"),
            item("function", "Kernel.</2", "Kernel.html#%3C/2"),
            item("macro", "Kernel.SpecialForms.__CALLER__/0", "Kernel.SpecialForms.html#__CALLER__/0"),
            item("module", "Kernel", "Kernel.html"), item("function", "Mix.env/0", "Mix.html#env/0"), item("opaque", "MapSet.t/1", "MapSet.html#t:t/1"),
            json!(null), json!({"type": 5}),
        ]});
        let rows = entries(&index);
        let shown: Vec<String> = rows.iter().map(|row| format!("{} {}", text(row, "kind"), full_name(row))).collect();
        assert_eq!(shown, ["Function Kernel.</2", "Macro Kernel.SpecialForms.__CALLER__/0", "Function Exception.message/1", "Callback Exception.message/1", "Type MapSet.t/1"]);
        assert_eq!((text(&rows[0], "about"), text(&rows[0], "ref")), ("Adds a.", "Kernel.html#%3C/2"));
        assert!(entries(&json!([])).is_empty());
    }

    #[test]
    fn the_index_is_found_and_read() {
        assert_eq!(index_file("<script src=\"dist/search_data-AB12.js\">").as_deref(), Some("dist/search_data-AB12.js"));
        for bad in ["", "dist/search_data-.js", "dist/search_data-../../x.js", "dist/search_data-AB"] {
            assert_eq!(index_file(bad), None, "{bad}");
        }
        assert_eq!(index("searchData={\"items\":[1]};x()"), Some(json!({"items": [1]})));
        assert_eq!((index("searchData={\"items\":"), index("")), (None, None));
    }

    #[test]
    fn calls_have_no_arity() {
        let entry = |name: &str| json!({"module": "Kernel", "name": name});
        assert_eq!([call(&entry("abs/1")), call(&entry("//2")), call(&entry("t"))], ["Kernel.abs()", "Kernel./()", "Kernel.t()"]);
    }

    #[test]
    fn one_entry_is_read_from_its_page() {
        let page = r##"<section class="detail" id="abs/1"><p>no</p></section><section class="detail" id="%3C/2"><h1>x</h1><section class="docstring">
            <div class="specs"><pre><span>@spec</span> term() &lt; term()</pre></div><p>Less-than <a href="Float.html#x">op</a>.</p><h2><span>Examples</span></h2><pre><code>iex&gt; 1</code></pre></section></section>
            <section class="detail" id="t:t/0"><section class="docstring"></section></section>"##;
        assert_eq!(
            read(page, "Kernel.html#%3C/2").unwrap(),
            "## Specs\n\n```elixir\n@spec term() < term()\n```\n\n## Documentation\n\nLess-than [op](https://hexdocs.pm/elixir/Float.html#x).\n\n## Examples\n\n```\niex> 1\n```"
        );
        assert!(read(page, "Kernel.html#t:t/0").unwrap().ends_with("*No documentation available.*"));
        assert_eq!(read(page, "Kernel.html#gone/1"), None);
    }
}
