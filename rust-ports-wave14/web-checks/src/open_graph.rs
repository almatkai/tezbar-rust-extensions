//! Open Graph: the social preview of a web page, its images, a basic check and exports.
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

use crate::{
    html,
    shared::{self, list, Message, Step},
};

const TITLE: &str = "Preview Open Graph";
const INVALID: &str = "Enter a web address, such as https://example.com";
/// Tags and images kept of one page.
const MOST: usize = 200;

/// The web address in what the user typed. A missing scheme means https.
fn address(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() || input.len() > 4096 || input.contains(char::is_whitespace) {
        return None;
    }
    let full = if input.starts_with("//") {
        format!("https:{input}")
    } else if input.contains("://") {
        input.to_owned()
    } else {
        // "localhost:3000" has a port, "mailto:x" has another scheme.
        let port = input.split_once(':').map(|(_, rest)| rest.starts_with(|c: char| c.is_ascii_digit()));
        if port == Some(false) && !input.starts_with('[') && !input.split(':').next()?.contains(['/', '?']) {
            return None;
        }
        format!("https://{input}")
    };
    web_address(&full, None)
}

fn web_address(raw: &str, base: Option<&Url>) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let url = match base {
        Some(base) => base.join(raw).ok()?,
        None => Url::parse(raw).ok()?,
    };
    tezbar_port_kit::web::safe_link(url.as_str())
}

/// Clipboard text that is most likely meant as an address.
fn resembles_address(text: &str) -> bool {
    let text = text.trim();
    let host = text.split(['/', '?', '#']).next().unwrap_or_default();
    text.starts_with("http://")
        || text.starts_with("https://")
        || text.starts_with("//")
        || host == "localhost"
        || host.starts_with("localhost:")
        || (host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !host.contains(['@', ':', '\\']))
}

fn size(raw: &str) -> Option<u64> {
    raw.parse().ok().filter(|n| *n > 0)
}

/// Title, description, social tags and images of a page.
fn read(page: &str, address: &str) -> Value {
    let tags = html::tags(page);
    let own = Url::parse(address).ok();
    let base = tags.iter().find(|tag| tag.name == "base").and_then(|tag| tag.get("href"));
    let base = base.and_then(|href| Url::parse(&web_address(href, own.as_ref())?).ok()).or(own);
    let title = tags.iter().find(|tag| tag.name == "title");
    let title = title.and_then(|tag| page.get(tag.end..tag.text_end)).map(html::unescape).unwrap_or_default();
    let mut description = String::new();
    let mut social: Vec<Value> = vec![];
    let mut images: Vec<Value> = vec![];
    // The latest image of each kind: the tags after it describe it.
    let mut latest: [Option<usize>; 2] = [None, None];
    for meta in tags.iter().filter(|tag| tag.name == "meta") {
        let name = |key: &str| meta.get(key).map(|text| text.trim().to_lowercase()).unwrap_or_default();
        let content = ui::bounded(meta.get("content").unwrap_or_default().trim(), 4000);
        let (property, plain) = (name("property"), name("name"));
        if plain == "description" && description.is_empty() {
            description.clone_from(&content);
        }
        let mut names = vec![property];
        if names[0] != plain {
            names.push(plain);
        }
        for name in names {
            let kind = usize::from(!name.starts_with("og:"));
            if (kind == 1 && !name.starts_with("twitter:")) || social.len() >= MOST {
                continue;
            }
            social.push(json!({"name": name, "content": content}));
            if matches!(name.as_str(), "og:image" | "og:image:url" | "twitter:image" | "twitter:image:src") {
                let resolved = web_address(&content, base.as_ref());
                // `og:image:url` right after `og:image` repeats the same picture.
                let same = latest[kind].is_some_and(|at| images[at]["resolvedUrl"] == json!(resolved));
                if !same || !name.ends_with(":url") {
                    latest[kind] = Some(images.len());
                    images.push(json!({"source": (["og", "twitter"][kind]), "url": content, "resolvedUrl": resolved}));
                }
            } else if let Some(at) = latest[kind] {
                let image = &mut images[at];
                match name.rsplit_once(":image:").map(|(_, part)| part) {
                    Some(part @ ("width" | "height")) if image[part].is_null() => image[part] = json!(size(&content)),
                    Some("alt") if image["alt"].is_null() => image["alt"] = json!(content),
                    _ => {}
                }
            }
        }
    }
    json!({
        "title": ui::clean_line(&title, 2000),
        "description": description,
        "tags": social,
        "images": images,
    })
}

fn tag<'a>(graph: &'a Value, name: &str) -> &'a str {
    let found = list(&graph["tags"]).iter().find(|tag| tag["name"] == name && tag["content"] != "");
    found.map(|tag| ui::text(tag, "content")).unwrap_or_default()
}

fn first<'a>(graph: &'a Value, key: &str) -> &'a str {
    let options = [tag(graph, &format!("og:{key}")), tag(graph, &format!("twitter:{key}")), ui::text(graph, key)];
    options.into_iter().find(|text| !text.is_empty()).unwrap_or_default()
}

fn main_image(graph: &Value) -> Option<&Value> {
    let usable = || list(&graph["images"]).iter().filter(|image| image["resolvedUrl"].is_string());
    usable().find(|image| image["source"] == "og").or_else(|| usable().next())
}

/// What is wrong with the four properties every Open Graph page needs.
fn problems(graph: &Value) -> Vec<String> {
    let mut out = vec![];
    for name in ["og:title", "og:type", "og:image", "og:url"] {
        let mut content = tag(graph, name);
        if content.is_empty() && name == "og:image" {
            content = tag(graph, "og:image:url");
        }
        if content.is_empty() {
            out.push(format!("{name} is missing"));
        } else if matches!(name, "og:image" | "og:url") && web_address(content, None).is_none() {
            out.push(format!("{name} has to be a complete web address"));
        }
    }
    out
}

fn picture(image: &Value) -> String {
    let link = image["resolvedUrl"].as_str().and_then(shared::markdown_target);
    let alt = ui::text(image, "alt");
    let shown = match link {
        // The app shows pictures only from secure addresses.
        Some(link) if link.starts_with("https:") => {
            format!("![{}]({link})", ui::escape_markdown(if alt.is_empty() { "Preview image" } else { alt }))
        }
        Some(link) => format!("The image is not on a secure address: [open it]({link})"),
        None => "The address of the image is empty or not valid.".into(),
    };
    let side = |key: &str| image[key].as_u64().map_or("?".into(), |n| n.to_string());
    let mut out = shown;
    if image["width"].is_u64() || image["height"].is_u64() {
        out.push_str(&format!("\n\n{} × {} pixels, according to the page", side("width"), side("height")));
    }
    if !alt.is_empty() {
        out.push_str(&format!("\n\n{}", ui::escape_markdown(alt)));
    }
    out
}

fn export(graph: &Value, requested: &str, address: &str, format: &str) -> String {
    let tags = list(&graph["tags"]);
    match format {
        "html" => {
            let quoted = |text: &str| {
                text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
            };
            let rows: Vec<String> = tags
                .iter()
                .map(|tag| {
                    let name = ui::text(tag, "name");
                    let key = if name.starts_with("og:") { "property" } else { "name" };
                    format!("<meta {key}=\"{}\" content=\"{}\">", quoted(name), quoted(ui::text(tag, "content")))
                })
                .collect();
            rows.join("\n")
        }
        "markdown" => {
            let title = first(graph, "title");
            let title = if title.is_empty() { "Social metadata" } else { title };
            let mut out = format!("# {}\n\n{address}\n", ui::escape_markdown(title));
            if !first(graph, "description").is_empty() {
                out.push_str(&format!("\n{}\n", ui::escape_markdown(first(graph, "description"))));
            }
            out.push_str("\n| Tag | Content |\n| --- | --- |");
            for tag in tags {
                let content = ui::escape_markdown(ui::text(tag, "content")).replace('\n', "<br>");
                out.push_str(&format!("\n| {} | {content} |", ui::escape_markdown(ui::text(tag, "name"))));
            }
            out
        }
        _ => {
            let mut all = graph.clone();
            all["requestedUrl"] = json!(requested);
            all["finalUrl"] = json!(address);
            serde_json::to_string_pretty(&all).unwrap_or_default()
        }
    }
}

async fn load(url: &str, fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(url, fresh, async {
        let (reply, address) = shared::page(url, true).await?;
        if !reply.ok() {
            return Err(format!("The website answered with HTTP {}", reply.status));
        }
        let kind = reply.header("content-type").unwrap_or_default().to_lowercase();
        if !kind.is_empty() && !kind.contains("text/html") && !kind.contains("application/xhtml+xml") {
            return Err("This address is not a web page".into());
        }
        let graph = read(&html::decode(&reply.body, &kind), &address);
        Ok(json!({"address": address, "graph": graph}))
    })
    .await
}

fn form(state: &mut Value, screen: &Value) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Preview Open Graph", "submit", Value::Null);
    let mut field = json!({"id": "url", "title": "URL", "placeholder": "https://example.com", "value": screen["value"]});
    if screen["error"].is_string() {
        field["error"] = screen["error"].clone();
    }
    let about = json!({"text": "Shows the Open Graph and Twitter Card tags of a web page."});
    let children = vec![ui::node("Form.TextField", field, vec![]), ui::node("Form.Description", about, vec![])];
    shared::finish(state, view, TITLE, ui::node("Form", json!({"actionIds": [submit]}), children))
}

fn preview(state: &mut Value, url: &str, page: &Value) -> Value {
    let (graph, address) = (&page["graph"], ui::text(page, "address"));
    let (title, description) = (first(graph, "title"), first(graph, "description"));
    let image = main_image(graph);
    let picture_link = image.map(|image| ui::text(image, "resolvedUrl"));
    let host = Url::parse(address).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    let mut text = vec![
        image.map_or("The page names no usable preview image.".into(), picture),
        format!("## {}", ui::escape_markdown(if title.is_empty() { "Untitled page" } else { title })),
        ui::escape_markdown(if description.is_empty() { "No description." } else { description }),
        ui::escape_markdown(&host),
    ];
    let tags = list(&graph["tags"]);
    if tags.is_empty() {
        text.push("The page has no Open Graph or Twitter Card tags. Its ordinary title and description are shown.".into());
    }
    let mut view = ui::View::default();
    let mut actions = vec![];
    for (label, text) in [("Copy Title", title), ("Copy Description", description), ("Copy Image URL", picture_link.unwrap_or_default())] {
        if !text.is_empty() {
            actions.push(view.action(label, "copy", text));
        }
    }
    actions.push(view.action("Open Page in Browser", "open", address));
    if let Some(link) = picture_link {
        actions.push(view.action("Open Image in Browser", "open", link));
    }
    let images = list(&graph["images"]).len();
    if images > 0 {
        actions.push(view.action("Browse Images", "push", json!({"url": url, "show": "images"})));
    }
    actions.push(view.action("Validate Open Graph", "push", json!({"url": url, "show": "check"})));
    for (label, format) in [("Copy All as JSON", "json"), ("Copy All as Markdown", "markdown"), ("Copy as HTML Meta Tags", "html")] {
        actions.push(view.action(label, "export", json!([url, format])));
    }
    actions.push(view.action("Edit URL", "edit", url));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    for tag in tags.iter().filter(|tag| tag["content"] != "").take(60) {
        actions.push(view.action(&format!("Copy {}", ui::clean_line(ui::text(tag, "name"), 60)), "copy", tag["content"].clone()));
    }
    let problems = problems(graph).len();
    let check = match problems {
        0 => "Passed the basic checks".to_owned(),
        1 => "1 problem".to_owned(),
        n => format!("{n} problems"),
    };
    let or_none = |key: &str| {
        let text = ui::clean_line(ui::text(graph, key), 600);
        if text.is_empty() { "Not declared".to_owned() } else { text }
    };
    let mut facts = vec![shared::link("Detail", "Page", address, address)];
    if url != address {
        facts.push(shared::link("Detail", "Requested", url, url));
    }
    facts.push(shared::fact("Detail", "Validation", &check));
    facts.push(shared::fact("Detail", "Images", &images.to_string()));
    facts.push(shared::line("Detail"));
    facts.push(shared::fact("Detail", "Page title", &or_none("title")));
    facts.push(shared::fact("Detail", "Page description", &or_none("description")));
    for prefix in ["og:", "twitter:"] {
        for (index, tag) in tags.iter().filter(|tag| ui::text(tag, "name").starts_with(prefix)).enumerate() {
            if index == 0 {
                facts.push(shared::line("Detail"));
            }
            let content = ui::clean_line(ui::text(tag, "content"), 600);
            let content = if content.is_empty() { "Empty" } else { &content };
            facts.push(shared::fact("Detail", &ui::clean_line(ui::text(tag, "name"), 100), content));
        }
    }
    let mut root = ui::node("Detail", json!({"markdown": text.join("\n\n"), "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::finish(state, view, "Social Preview", root)
}

fn images(state: &mut Value, graph: &Value) -> Value {
    const TITLE: &str = "Preview Images";
    let mut view = ui::View::default();
    let rows: Vec<Value> = list(&graph["images"])
        .iter()
        .enumerate()
        .map(|(index, image)| {
            let actions = match image["resolvedUrl"].as_str() {
                Some(link) => view.link_actions("Open Image in Browser", "Copy Image URL", link),
                None => vec![],
            };
            let source = if image["source"] == "og" { "Open Graph" } else { "Twitter" };
            let url = shared::short(&ui::clean_line(ui::text(image, "url"), 400), 30);
            let row = shared::row(&format!("image-{index}"), &format!("{source} image {}", index + 1), &url, "🖼️", &[], &actions);
            shared::with_detail(row, Some(picture(image)), vec![])
        })
        .collect();
    if rows.is_empty() {
        let message = Message { heading: "No images", text: "The page no longer names an image." };
        return shared::notice(state, view, TITLE, message, &[]);
    }
    shared::finish(state, view, TITLE, ui::node("List", json!({"isShowingDetail": true}), rows))
}

fn check(state: &mut Value, graph: &Value) -> Value {
    let problems = problems(graph);
    let result = if problems.is_empty() {
        "All four required properties are there, and their addresses are complete.".to_owned()
    } else {
        problems.iter().map(|problem| format!("- {}", ui::escape_markdown(problem))).collect::<Vec<_>>().join("\n")
    };
    let text = format!(
        "# Open Graph check\n\n{result}\n\nLooks at `og:title`, `og:type`, `og:image` and `og:url`. \
         It does not test whether the image loads, or the rules of single platforms."
    );
    let view = ui::View::default();
    shared::finish(state, view, "Open Graph Check", ui::node("Detail", json!({"markdown": text}), vec![]))
}

async fn show(state: &mut Value, fresh: bool) -> Value {
    let screen = shared::top(state);
    let Some(url) = screen["url"].as_str() else { return form(state, &screen) };
    let page = match load(url, fresh).await {
        Ok(page) => page,
        Err(reason) => {
            let mut view = ui::View::default();
            let actions = [
                view.action("Refresh", "refresh", Value::Null),
                view.action("Edit URL", "edit", url),
                view.action("Open Page in Browser", "open", url),
            ];
            let text = format!("{reason}\n\n{url}");
            return shared::notice(state, view, TITLE, Message { heading: "Could not load the page", text: &text }, &actions);
        }
    };
    match ui::text(&screen, "show") {
        "images" => images(state, &page["graph"]),
        "check" => check(state, &page["graph"]),
        _ => preview(state, url, &page),
    }
}

/// The first screen: the page of `input`, or a form that says what is wrong with it.
fn start(input: &str) -> Value {
    match address(input) {
        Some(url) => json!({"url": url}),
        None if input.trim().is_empty() => json!({"value": ""}),
        None => json!({"value": ui::bounded(input.trim(), 4096), "error": INVALID}),
    }
}

/// The address in the frontmost browser window. macOS only: Windows has no public way to ask
/// a browser for the address of its tab.
#[cfg(target_os = "macos")]
async fn browser_address() -> Result<String, String> {
    // Only running browsers are asked, because a question starts the others, and each by itself,
    // because one that is not installed fails. -1743: the user has not allowed the question.
    const SCRIPT: &str = r#"
function run() {
    ObjC.import("AppKit");
    const names = ["Google Chrome", "Brave Browser", "Microsoft Edge", "Arc", "Vivaldi", "Chromium", "Safari"];
    const front = ObjC.unwrap($.NSWorkspace.sharedWorkspace.frontmostApplication.localizedName);
    names.sort((a, b) => (b === front) - (a === front));
    for (const name of names) {
        try {
            const app = Application(name);
            if (!app.running() || app.windows.length === 0) continue;
            const window = app.windows[0];
            const url = (name === "Safari" ? window.currentTab : window.activeTab).url();
            if (url) return url;
        } catch (error) {
            if (error.errorNumber === -1743) throw error;
        }
    }
    return "";
}"#;
    let run = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"))
        .args(["-l", "JavaScript", "-e", SCRIPT])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(8), run).await;
    let output = output.map_err(|_| "The browser did not answer")?.map_err(|_| "Could not ask the browser")?;
    if !output.status.success() {
        return Err("macOS did not let Tezbar ask the browser. Allow it in System Settings, Privacy & Security, Automation.".into());
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    address(&text).ok_or_else(|| "No web page is open in Safari or a Chromium browser".into())
}

async fn from_browser(ctx: &ExtensionContext) -> CoreResult {
    #[cfg(target_os = "macos")]
    {
        let url = browser_address().await?;
        ctx.host("host.window.launchCommand", json!({"commandName": "open-graph", "launchContext": {"url": url}})).await?;
        Ok(sdk::no_view("Opening the preview"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ctx;
        Err("Tezbar cannot read the address of a browser tab on Windows. Copy the address and run Preview Open Graph.".into())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "open-graph-extension" {
        return if op == shared::RUN { from_browser(ctx).await } else { Ok(sdk::unchanged()) };
    }
    let mut root = Value::Null;
    if op == shared::RUN {
        let given = [&payload["argumentValues"]["url"], &payload["launchContext"]["url"]];
        let given = given.into_iter().filter_map(Value::as_str).find(|url| !url.trim().is_empty());
        root = match given {
            Some(url) => start(url),
            None => {
                // The clipboard is only a suggestion; without it the form is shown.
                let text = shared::clipboard(ctx).await.unwrap_or_default();
                start(if resembles_address(&text) && address(&text).is_some() { &text } else { "" })
            }
        };
    }
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "edit" => state["nav"] = json!([{"value": data}]),
                "submit" => {
                    let typed = ui::text(&payload["formValues"], "url");
                    let mut next = start(typed);
                    if next["url"].is_null() {
                        next["error"] = json!(INVALID);
                    }
                    state["nav"] = json!([next]);
                }
                _ => {
                    let url = data[0].as_str().unwrap_or_default();
                    let page = load(url, false).await?;
                    let text = export(&page["graph"], url, ui::text(&page, "address"), data[1].as_str().unwrap_or_default());
                    if text.is_empty() {
                        return Err("The page has no social tags to copy".into());
                    }
                    return ui::copy_text(ctx, &text, "Copied").await;
                }
            }
            false
        }
    };
    Ok(show(state, fresh).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_are_completed_or_refused() {
        for (input, expected) in [
            (" example.com ", "https://example.com/"),
            ("//example.com/a", "https://example.com/a"),
            ("http://localhost:3000/x", "http://localhost:3000/x"),
            ("localhost:3000", "https://localhost:3000/"),
            ("example.com:8080/a:b?c", "https://example.com:8080/a:b?c"),
            ("example.com/a:b", "https://example.com/a:b"),
            ("пример.рф", "https://xn--e1afmkfd.xn--p1ai/"),
        ] {
            assert_eq!(address(input).as_deref(), Some(expected), "{input}");
        }
        for bad in ["", "a b.com", "javascript:alert(1)", "mailto:a@b.c", "file:///x", "ftp://a.b", "https://u:p@a.b", "https://"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_likely_clipboard_text_is_used() {
        for good in ["https://a.b", "example.com/x", "localhost:3000", "//a.b"] {
            assert!(resembles_address(good), "{good}");
        }
        for bad in ["", "hello", "me@example.com", "c:\\a.txt", "Конец.", "...", "a: b.c"] {
            assert!(!resembles_address(bad), "{bad}");
        }
    }

    const PAGE: &str = r#"<head><base href="/base/"><title> Из &amp; page </title>
        <meta name="description" content="Plain">
        <meta property="OG:Title" content="Заголовок 😀"><meta property="og:type" content="website">
        <meta property="og:image" content="a.png"><meta property="og:image:url" content="a.png">
        <meta property="og:image:width" content="1200"><meta property="og:image:height" content="-1">
        <meta property="og:image:alt" content="A | b">
        <meta property="og:image" content="https://c.d/2.png"><meta property="og:image:width" content="10">
        <meta name="twitter:image" content="javascript:x"><meta property="og:url" content="/relative">
        <!-- <meta property="og:type" content="comment"> --></head>"#;

    #[test]
    fn tags_and_images_are_read() {
        let graph = read(PAGE, "https://a.b/page");
        assert_eq!((first(&graph, "title"), first(&graph, "description")), ("Заголовок 😀", "Plain"));
        assert_eq!(ui::text(&graph, "title"), "Из & page");
        let images = list(&graph["images"]);
        assert_eq!(images.len(), 3, "{images:?}");
        assert_eq!(images[0], json!({"source": "og", "url": "a.png", "resolvedUrl": "https://a.b/base/a.png",
                                     "width": 1200, "height": null, "alt": "A | b"}));
        assert_eq!((&images[1]["width"], &images[2]["resolvedUrl"]), (&json!(10), &Value::Null));
        assert_eq!(main_image(&graph).unwrap()["url"], "a.png");
    }

    #[test]
    fn required_properties_are_checked() {
        let graph = read(PAGE, "https://a.b/page");
        assert_eq!(problems(&graph), ["og:image has to be a complete web address", "og:url has to be a complete web address"]);
        assert_eq!(problems(&json!({})).len(), 4);
        let good = read("<meta property=og:title content=a><meta property=og:type content=b><meta property=og:image:url content=https://a.b/c><meta property=og:url content=https://a.b>", "https://a.b");
        assert!(problems(&good).is_empty());
    }

    #[test]
    fn exports_are_escaped() {
        let graph = read("<meta property='og:title' content='a \"b\" <c> | &amp;'>", "https://a.b");
        assert_eq!(export(&graph, "", "", "html"), "<meta property=\"og:title\" content=\"a &quot;b&quot; &lt;c&gt; | &amp;\">");
        assert!(export(&graph, "", "https://a.b/", "markdown").contains("| og:title | a \"b\" \\<c\\> \\| \\& |"));
        let all: Value = serde_json::from_str(&export(&graph, "https://r", "https://f", "json")).unwrap();
        assert_eq!((&all["requestedUrl"], &all["finalUrl"]), (&json!("https://r"), &json!("https://f")));
    }

    #[test]
    fn pictures_need_a_secure_address() {
        assert!(picture(&json!({"resolvedUrl": "https://a.b/x(1).png"})).starts_with("![Preview image](https://a.b/x%281%29.png)"));
        assert!(picture(&json!({"resolvedUrl": "http://a.b/x.png"})).contains("[open it](http://a.b/x.png)"));
        assert!(picture(&json!({})).contains("not valid"));
    }

    #[test]
    fn pages_without_tags_are_fine() {
        for page in ["", "<", "plain text", "<meta>", "<title>"] {
            let graph = read(page, "https://a.b");
            assert!(main_image(&graph).is_none() && first(&graph, "title").is_empty());
        }
    }
}
