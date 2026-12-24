//! Reads the one-file edition of the CoCart docs into pages, hooks and error codes.
use crate::shared;
use serde_json::{json, Value};
use serde_yaml::Value as Yaml;
use std::collections::BTreeMap;
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

pub const SITE: &str = "https://docs.cocartapi.com";
const LIMIT: usize = 8 * 1024 * 1024;

/// Path beginnings and the category they stand for. The first match counts.
const PLACES: [(&str, &str); 35] = [
    ("/api-reference/v2/cart", "Cart"),
    ("/api-reference/v2/variation", "Cart"),
    ("/api-reference/v2/products", "Products"),
    ("/api-reference/v2/sessions", "Sessions"),
    ("/api-reference/v2/store", "Store"),
    ("/api-reference/v2/user", "User"),
    ("/api-reference/v1/cart/plus", "Cart (Plus)"),
    ("/api-reference/v1/cart", "Cart"),
    ("/api-reference/v1/products", "Products"),
    ("/api-reference/v1/user", "User"),
    ("/api-reference/v1/error", "Error Codes"),
    ("/api-reference/v2/error", "Error Codes"),
    ("/api-reference/jwt", "JWT"),
    ("/api-reference/plugins", "Plugins"),
    ("/api-reference", "API Reference"),
    ("/getting-started/jwt", "JWT Setup"),
    ("/getting-started", "Getting Started"),
    ("/tutorials", "Tutorials"),
    ("/documentation/developers/jwt/actions", "JWT Action Hooks"),
    ("/documentation/developers/jwt/filters", "JWT Filters"),
    ("/documentation/developers/jwt", "JWT Developers"),
    ("/documentation/developers/actions", "Action Hooks"),
    ("/documentation/developers/filters", "Filters"),
    ("/documentation/developers/functions", "Functions"),
    ("/documentation/developers", "Developers"),
    ("/documentation", "Documentation"),
    ("/knowledge-base/troubleshoot", "Troubleshooting"),
    ("/knowledge-base", "Knowledge Base"),
    ("/cli-reference", "CLI Reference"),
    ("/breaking-changes", "Breaking Changes"),
    ("/overview", "Overview"),
    ("/updates/overview", "Overview"),
    ("/updates", "Updates"),
    ("/plugins", "Plugins"),
    ("/resources", "Resources"),
];

pub const HOOKS: [&str; 5] = ["Action Hooks", "Filters", "Functions", "JWT Action Hooks", "JWT Filters"];

fn category(path: &str) -> &'static str {
    PLACES.iter().find(|(start, _)| path.starts_with(start)).map_or("Other", |(_, name)| name)
}

fn version(path: &str) -> &'static str {
    ["v1", "v2", "pre-release"].into_iter().find(|v| path.split('/').any(|part| part == *v)).unwrap_or("shared")
}

/// Title, path and text of every page. The file repeats pages; the longest copy is kept.
fn split(file: &str) -> Vec<(String, String, String)> {
    let lines: Vec<&str> = file.lines().collect();
    let starts: Vec<usize> = (1..lines.len()).filter(|i| lines[*i].starts_with("Source: https://") && lines[i - 1].starts_with("# ")).collect();
    let mut order: Vec<String> = vec![];
    let mut pages: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (n, at) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(lines.len(), |next| next - 1);
        let url = lines[*at].trim_start_matches("Source: ").trim();
        let Some(path) = url.strip_prefix(SITE).filter(|path| path.starts_with('/') && web::safe_link(url).is_some()) else { continue };
        let text = lines[(at + 1).min(end)..end].join("\n").trim().to_owned();
        let title = ui::clean_line(lines[at - 1].trim_start_matches('#'), 200);
        match pages.get(path) {
            Some((_, known)) if known.len() >= text.len() => {}
            known => {
                if known.is_none() {
                    order.push(path.to_owned());
                }
                pages.insert(path.to_owned(), (title, text));
            }
        }
    }
    order.into_iter().filter_map(|path| pages.remove(&path).map(|(title, text)| (title, path, text))).collect()
}

/// Endpoint pages hold one line that names a method in an OpenAPI file, then a description.
struct Stub<'a> {
    file: &'a str,
    method: &'a str,
    path: &'a str,
    rest: &'a str,
}

fn stub(text: &str) -> Option<Stub<'_>> {
    let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
    let mut words = line.split_whitespace();
    let (file, method, path) = (words.next()?, words.next()?, words.next()?);
    let file_ok = [".yaml", ".yml", ".json"].iter().any(|end| file.ends_with(end))
        && !file.contains("..")
        && file.chars().all(|c| c.is_ascii_alphanumeric() || "/-_.".contains(c));
    let ok = file_ok && words.next().is_none() && path.starts_with('/') && ["get", "post", "put", "patch", "delete"].contains(&method);
    ok.then_some(Stub { file, method, path, rest })
}

enum Tag<'a> {
    /// The `<` is ordinary text.
    None,
    /// The tag goes on in the next line.
    Open,
    /// What is between the angle brackets.
    Whole(&'a str),
}

/// Reads the tag that `text`, which starts with `<`, begins with.
fn tag(text: &str) -> Tag<'_> {
    let inner = &text[1..];
    let name = inner.strip_prefix('/').unwrap_or(inner);
    let length = name.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(name.len());
    let after = name[length..].chars().next();
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) || after.is_some_and(|c| !(c == '>' || c == '/' || c.is_whitespace())) {
        return Tag::None;
    }
    let (mut quote, mut braces) = (None, 0usize);
    for (i, c) in inner.char_indices() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"') => quote = Some('"'),
            (None, '{') => braces += 1,
            (None, '}') => braces = braces.saturating_sub(1),
            (None, '>') if braces == 0 => return Tag::Whole(&inner[..i]),
            _ => {}
        }
    }
    Tag::Open
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let value = tag.split_once(&format!(" {name}=\""))?.1.split('"').next()?;
    Some(ui::clean_line(value, 300)).filter(|value| !value.is_empty())
}

/// What a tag becomes in plain Markdown.
fn replacement(tag: &str) -> String {
    let name = tag.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).next().unwrap_or_default();
    match name {
        "Update" => {
            let parts: Vec<String> = ["label", "description"].iter().filter_map(|key| attribute(tag, key)).collect();
            format!("\n\n## {}\n\n", parts.join(" · "))
        }
        "Accordion" | "Step" | "Tab" | "Card" | "View" => match (attribute(tag, "title"), attribute(tag, "href")) {
            (Some(title), Some(href)) => format!("\n\n**[{title}]({})**\n\n", absolute(&href)),
            (Some(title), None) => format!("\n\n**{title}**\n\n"),
            _ => String::new(),
        },
        "ParamField" | "ResponseField" => {
            let name = ["path", "query", "body", "header", "name"].iter().find_map(|key| attribute(tag, key));
            let name = name.map(|name| format!("`{name}` ")).unwrap_or_default();
            let kind = attribute(tag, "type").map(|kind| format!("({kind}) ")).unwrap_or_default();
            format!("\n- {name}{kind}")
        }
        "br" => "\n".into(),
        _ => String::new(),
    }
}

fn absolute(href: &str) -> String {
    if href.starts_with('/') && !href.starts_with("//") { format!("{SITE}{href}") } else { href.to_owned() }
}

fn unfinished(line: &str) -> bool {
    let mut code = false;
    line.char_indices().any(|(i, c)| {
        code ^= c == '`';
        c == '<' && !code && matches!(tag(&line[i..]), Tag::Open)
    })
}

/// Replaces the tags of a line outside code spans, and counts how deep the next line is.
fn plain(line: &str, depth: &mut usize) -> String {
    let (mut out, mut code, mut rest) = (String::new(), false, line);
    while let Some(c) = rest.chars().next() {
        code ^= c == '`';
        if c == '<' && !code {
            if let Tag::Whole(inner) = tag(rest) {
                let component = inner.trim_start_matches('/').starts_with(|c: char| c.is_ascii_uppercase());
                if inner.starts_with('/') {
                    *depth = depth.saturating_sub(usize::from(component));
                } else {
                    *depth += usize::from(component && !inner.ends_with('/'));
                    out.push_str(&replacement(inner));
                }
                rest = &rest[inner.len() + 2..];
                continue;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out.replace("](/", &format!("]({SITE}/"))
}

/// The page as ordinary Markdown: no components, and indentation only where it means something.
pub fn markdown(text: &str) -> String {
    let (mut out, mut depth, mut fenced) = (String::with_capacity(text.len()), 0usize, false);
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let indent = line.len() - line.trim_start_matches(' ').len();
        let body = &line[indent.min(depth * 2)..];
        if let Some(options) = body.trim_start().strip_prefix("```") {
            fenced = !fenced;
            out.push_str("```");
            if fenced {
                out.push_str(options.split_whitespace().next().unwrap_or_default());
            }
            out.push('\n');
            continue;
        }
        if fenced {
            out.push_str(body);
            out.push('\n');
            continue;
        }
        let mut whole = body.to_owned();
        for _ in 0..20 {
            if !unfinished(&whole) {
                break;
            }
            let Some(next) = lines.next() else { break };
            whole = format!("{whole} {}", next.trim());
        }
        let whole = plain(&whole, &mut depth);
        for part in whole.split('\n').map(str::trim_end) {
            if !part.is_empty() {
                out.push_str(part);
                out.push('\n');
            } else if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
    }
    out.trim().to_owned()
}

/// The first paragraph, for the line under a title.
fn summary(markdown: &str) -> String {
    let skip = ["#", "```", "|", "-", "*", "`", ">", "!", "["];
    let line = markdown.lines().map(str::trim).find(|line| !line.is_empty() && !skip.iter().any(|start| line.starts_with(start)));
    ui::clean_line(line.unwrap_or_default(), 300)
}

// ---- OpenAPI ------------------------------------------------------------------------------------

struct Spec(Yaml);

impl Spec {
    /// Follows references inside the file.
    fn resolve<'a>(&'a self, mut value: &'a Yaml) -> &'a Yaml {
        for _ in 0..8 {
            let Some(target) = value.get("$ref").and_then(Yaml::as_str).and_then(|r| r.strip_prefix("#/")) else { break };
            match target.split('/').try_fold(&self.0, |at, key| at.get(key)) {
                Some(found) => value = found,
                None => break,
            }
        }
        value
    }

    fn fields(&self, schema: &Yaml, depth: usize, level: usize, out: &mut Vec<String>) {
        // A schema may refer to itself.
        if level > 12 {
            return;
        }
        let schema = self.resolve(schema);
        for part in schema.get("allOf").and_then(Yaml::as_sequence).into_iter().flatten() {
            self.fields(part, depth, level + 1, out);
        }
        if let Some(items) = schema.get("items") {
            self.fields(items, depth, level + 1, out);
        }
        let required: Vec<&str> = schema.get("required").and_then(Yaml::as_sequence).into_iter().flatten().filter_map(Yaml::as_str).collect();
        for (name, field) in schema.get("properties").and_then(Yaml::as_mapping).into_iter().flatten() {
            let Some(name) = name.as_str().filter(|_| out.len() < 120) else { continue };
            let field = self.resolve(field);
            out.push(format!("{}{}", "  ".repeat(depth), bullet(name, field, None, required.contains(&name))));
            if depth < 2 {
                self.fields(field, depth + 1, level + 1, out);
            }
        }
    }

    fn content<'a>(&'a self, holder: &'a Yaml) -> Option<&'a Yaml> {
        let content = self.resolve(holder).get("content")?.as_mapping()?;
        content.values().find_map(|kind| kind.get("schema"))
    }

    fn endpoint(&self, stub: &Stub) -> String {
        let mut out = format!("`{} {}`\n\n{}\n", stub.method.to_uppercase(), stub.path, markdown(stub.rest));
        let Some(route) = self.0.get("paths").and_then(|paths| paths.get(stub.path)) else { return out };
        let Some(call) = route.get(stub.method) else { return out };
        let mut section = |title: &str, lines: Vec<String>| {
            if !lines.is_empty() {
                out.push_str(&format!("\n## {title}\n\n{}\n", lines.join("\n")));
            }
        };
        let parameters = [route, call].into_iter().filter_map(|holder| holder.get("parameters")?.as_sequence()).flatten();
        let parameters = parameters.map(|p| self.resolve(p)).filter_map(|p| {
            let place = p.get("in").and_then(Yaml::as_str);
            let required = p.get("required").and_then(Yaml::as_bool).unwrap_or(false);
            Some(bullet(p.get("name")?.as_str()?, p, place, required))
        });
        section("Parameters", parameters.take(120).collect());
        let mut body = vec![];
        if let Some(schema) = call.get("requestBody").and_then(|holder| self.content(holder)) {
            self.fields(schema, 0, 0, &mut body);
        }
        section("Request Body", body);
        let mut answer = vec![];
        let replies = call.get("responses");
        let good = ["200", "201"].iter().find_map(|code| {
            let number = code.parse::<u64>().ok()?;
            replies?.get(*code).or_else(|| replies?.get(Yaml::from(number)))
        });
        if let Some(schema) = good.and_then(|holder| self.content(holder)) {
            self.fields(schema, 0, 0, &mut answer);
        }
        section("Response", answer);
        out
    }
}

fn bullet(name: &str, field: &Yaml, place: Option<&str>, required: bool) -> String {
    let kind = |value: &Yaml| value.get("type").and_then(Yaml::as_str).map(str::to_owned);
    let mut notes: Vec<String> = kind(field).or_else(|| field.get("schema").and_then(kind)).into_iter().collect();
    notes.extend(place.map(str::to_owned));
    if required {
        notes.push("required".into());
    }
    let about = ui::clean_line(field.get("description").and_then(Yaml::as_str).unwrap_or_default(), 300);
    let notes = if notes.is_empty() { String::new() } else { format!(" ({})", notes.join(", ")) };
    format!("- {}{notes}{}{about}", shared::code(name), if about.is_empty() { "" } else { ": " })
}

// ---- Hooks and error codes ----------------------------------------------------------------------

/// The name on a line that is only a code span, with or without heading marks.
fn hook_name(line: &str) -> Option<&str> {
    let name = line.trim_start_matches('#').trim().strip_prefix('`')?.strip_suffix('`')?;
    let bare = name.strip_suffix("()").unwrap_or(name);
    (bare.len() > 3 && bare.len() < 200 && bare.chars().all(|c| c.is_ascii_alphanumeric() || "_{}$-".contains(c))).then_some(name)
}

/// The first PHP block.
fn php(text: &str) -> Option<String> {
    let code = text.split_once("```php")?.1.split_once('\n')?.1.split("\n```").next()?;
    Some(ui::bounded(code.trim_end(), 8000))
}

fn hooks(category: &str, url: &str, text: &str) -> Vec<Value> {
    let mut found: Vec<(&str, Vec<&str>)> = vec![];
    let mut fenced = false;
    for line in text.lines() {
        fenced ^= line.trim_start().starts_with("```");
        match hook_name(line).filter(|_| !fenced) {
            Some(name) => found.push((name, vec![])),
            // Headings group hooks; the next hook follows.
            None if !fenced && line.starts_with('#') => {}
            None => {
                if let Some((_, lines)) = found.last_mut() {
                    lines.push(line);
                }
            }
        }
    }
    let item = |(name, lines): (&str, Vec<&str>)| {
        let raw = lines.join("\n");
        let raw = raw.trim().trim_end_matches("***").trim();
        let since = raw.split_once("available since v").map(|(_, rest)| rest.split(|c: char| !(c.is_ascii_digit() || c == '.')).next().unwrap_or_default());
        // The page says "Made available since …" in a box above some descriptions.
        let text = markdown(raw);
        let about = text.lines().filter(|line| !line.contains("available since")).collect::<Vec<_>>().join("\n");
        json!({
            "id": format!("{category}/{name}"), "title": name, "group": category, "desc": summary(&about), "text": text,
            "url": format!("{url}#{}", name.trim_end_matches("()").to_lowercase()), "tag": since.filter(|v| !v.is_empty()).map(|v| format!("v{v}")),
            "code": php(raw), "source": "hooks",
        })
    };
    found.into_iter().map(item).collect()
}

/// Rows such as `| 404 | `cocart_x` | Message |`.
fn errors(url: &str, text: &str) -> Vec<Value> {
    let row = |line: &str| {
        let mut cells = line.trim().strip_prefix('|')?.split('|').map(str::trim);
        let status: u16 = cells.next()?.trim_matches('`').parse().ok().filter(|status| (100..600).contains(status))?;
        let code = ui::clean_line(cells.next()?.trim_matches('`'), 200);
        let message = ui::clean_line(cells.next()?, 600);
        (!code.is_empty()).then(|| {
            json!({
                "id": format!("{status}/{code}"), "title": code, "group": format!("HTTP {status}"), "status": status, "desc": message, "url": url, "source": "errors",
                "text": format!("**HTTP {status}**\n\n{}", ui::escape_markdown(&message)),
            })
        })
    };
    text.lines().filter_map(row).collect()
}

// ---- All of it ----------------------------------------------------------------------------------

fn build(file: &str, specs: &BTreeMap<String, Spec>) -> Result<Value, String> {
    let (mut docs, mut all_hooks, mut all_errors) = (vec![], vec![], vec![]);
    for (title, path, raw) in split(file) {
        let (category, url) = (category(&path), format!("{SITE}{path}"));
        if HOOKS.contains(&category) {
            all_hooks.extend(hooks(category, &url, &raw));
        }
        if category == "Error Codes" || path.contains("/error") {
            all_errors.extend(errors(&url, &raw));
        }
        let stub = stub(&raw);
        let text = match &stub {
            Some(stub) => specs.get(stub.file).map_or_else(|| Spec(Yaml::Null).endpoint(stub), |spec| spec.endpoint(stub)),
            None => markdown(&raw),
        };
        let about = stub.as_ref().map_or_else(|| summary(&text), |stub| summary(&markdown(stub.rest)));
        docs.push(json!({
            "id": path, "title": title, "group": category, "version": version(&path), "url": url, "desc": about,
            "tag": stub.as_ref().map(|stub| stub.method.to_uppercase()), "endpoint": stub.as_ref().map(|stub| stub.path),
            "source": if path.starts_with("/api-reference") { "endpoints" } else { "docs" }, "text": ui::bounded(&text, 120_000),
        }));
    }
    if docs.is_empty() {
        return Err("The CoCart website returned no pages".into());
    }
    Ok(json!({"docs": docs, "hooks": distinct(all_hooks), "errors": distinct(all_errors)}))
}

/// The website lists some codes twice. Equal entries are dropped, others get an id of their own.
fn distinct(items: Vec<Value>) -> Vec<Value> {
    let mut kept: Vec<Value> = vec![];
    for mut item in items {
        let same = kept.iter().filter(|known| known["title"] == item["title"] && known["group"] == item["group"]);
        let (count, equal) = same.fold((0, false), |(count, equal), known| (count + 1, equal || known["text"] == item["text"]));
        if equal {
            continue;
        }
        if count > 0 {
            item["id"] = json!(format!("{}/{}", ui::text(&item, "id"), count + 1));
        }
        kept.push(item);
    }
    kept
}

async fn spec(file: String) -> Option<(String, Spec)> {
    let reply = Request::get(format!("{SITE}/{file}")).limit(LIMIT).timeout(30).send().await.ok()?.success().ok()?;
    // JSON is YAML too.
    let parsed = tokio::task::spawn_blocking(move || serde_yaml::from_slice(&reply.body).ok()).await.ok()??;
    Some((file, Spec(parsed)))
}

pub async fn load() -> Result<Value, String> {
    let file = Request::get(format!("{SITE}/llms-full.txt")).limit(LIMIT).timeout(40).send().await?.success()?.text();
    let mut names: Vec<String> = file.lines().filter_map(|line| stub(line).map(|stub| stub.file.to_owned())).collect();
    names.sort();
    names.dedup();
    let mut jobs = tokio::task::JoinSet::new();
    for name in names.into_iter().take(8) {
        jobs.spawn(spec(name));
    }
    // An API description that cannot be read leaves its pages with the short text.
    let mut specs = BTreeMap::new();
    while let Some(done) = jobs.join_next().await {
        specs.extend(done.ok().flatten());
    }
    tokio::task::spawn_blocking(move || build(&file, &specs)).await.map_err(|_| "The CoCart docs could not be read")?
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# Get cart\nSource: https://docs.cocartapi.com/api-reference/v2/cart/get-cart\n\napi-reference/v2/spec.yaml get /cart/{key}\nReturns the cart.\n\n\n# Error Codes\nSource: https://docs.cocartapi.com/api-reference/v1/error-codes\n\nAll codes.\n\n| HTTP Code | Error Code | Error Message |\n| --- | --- | --- |\n| 404 | `cocart_x` | Нет 😀 |\n| 99 | `bad` | x |\n\n# Filters\nSource: https://docs.cocartapi.com/documentation/developers/filters\n\n# Security\n\n`cocart_allow_origin`\n\nChanges the origin.\n\n<Info>\n  Made available since v2.5.1\n</Info>\n\n```php theme={\"system\"}\nadd_filter( 'cocart_allow_origin', 'x' );\n```\n\n***\n\n### `cocart_other()`\n\n# Filters\nSource: https://docs.cocartapi.com/documentation/developers/filters\n\nshort\n\n# Elsewhere\nSource: https://example.com/x\n\nno\n";
    const SPEC: &str = "paths:\n  /cart/{key}:\n    parameters:\n      - $ref: '#/components/parameters/Key'\n    get:\n      responses:\n        200:\n          content:\n            application/json:\n              schema: {$ref: '#/components/schemas/Cart'}\ncomponents:\n  parameters:\n    Key: {name: key, in: path, required: true, description: The key, schema: {type: string}}\n  schemas:\n    Cart:\n      properties:\n        items: {type: array, items: {$ref: '#/components/schemas/Cart'}}\n        total: {type: string, description: Sum}\n";

    #[test]
    fn the_file_becomes_pages_hooks_and_codes() {
        let specs = BTreeMap::from([("api-reference/v2/spec.yaml".to_owned(), Spec(serde_yaml::from_str(SPEC).unwrap()))]);
        let all = build(FILE, &specs).unwrap();
        let docs = shared::list(&all["docs"]);
        assert_eq!(docs.iter().map(|doc| ui::text(doc, "group")).collect::<Vec<_>>(), ["Cart", "Error Codes", "Filters"]);
        assert_eq!((&docs[0]["tag"], &docs[0]["version"], &docs[0]["desc"]), (&json!("GET"), &json!("v2"), &json!("Returns the cart.")));
        let text = ui::text(&docs[0], "text");
        assert!(text.contains("- `key` (string, path, required): The key") && text.contains("- `items` (array)\n  - `items`") && text.contains("- `total` (string): Sum"), "{text}");
        assert_eq!(all["errors"].as_array().unwrap().len(), 1);
        assert_eq!((&all["errors"][0]["title"], &all["errors"][0]["desc"]), (&json!("cocart_x"), &json!("Нет 😀")));
        assert_eq!(all["hooks"].as_array().unwrap().len(), 2);
        let hook = &all["hooks"][0];
        assert_eq!((&hook["desc"], &hook["tag"], &hook["code"]), (&json!("Changes the origin."), &json!("v2.5.1"), &json!("add_filter( 'cocart_allow_origin', 'x' );")));
        assert_eq!(hook["url"], "https://docs.cocartapi.com/documentation/developers/filters#cocart_allow_origin");
        assert!(build("<html>", &specs).is_err() && build("", &specs).is_err());
    }

    #[test]
    fn repeated_codes_have_their_own_ids() {
        let rows = "| 400 | `a` | One |\n| 400 | `a` | One |\n| 400 | `a` | Two |\n| 404 | `a` | One |";
        let ids: Vec<_> = distinct(errors("https://e.com", rows)).iter().map(|item| ui::text(item, "id").to_owned()).collect();
        assert_eq!(ids, ["400/a", "400/a/2", "404/a"]);
    }

    #[test]
    fn components_become_markdown() {
        let mdx = "<Update label=\"Май 😀\" description=\"v1\">\n  ## New\n\n  See [this](/a) and `<JWT>`.\n\n  <Card\n    title=\"More\"\n    href=\"/b\"\n  />\n\n  ```js theme={x}\n  if (a) {\n    <Cart />\n  }\n  ```\n</Update>\n<ParamField query=\"q\" type=\"string\">\n  Text\n</ParamField>\n1 < 2 <https://e.com>";
        let expected = "## Май 😀 · v1\n\n## New\n\nSee [this](https://docs.cocartapi.com/a) and `<JWT>`.\n\n**[More](https://docs.cocartapi.com/b)**\n\n```js\nif (a) {\n  <Cart />\n}\n```\n\n- `q` (string)\nText\n\n1 < 2 <https://e.com>";
        assert_eq!(markdown(mdx), expected);
        for odd in ["<", "</", "<A", "<A b=\"", "`", "```", "😀<Б>", ""] {
            markdown(odd);
        }
    }

    #[test]
    fn paths_have_categories() {
        for (path, expected) in [
            ("/api-reference/v1/cart/plus/get-fees", ("Cart (Plus)", "v1")),
            ("/api-reference/v2/user/login", ("User", "v2")),
            ("/documentation/developers/jwt/filters", ("JWT Filters", "shared")),
            ("/updates/overview", ("Overview", "shared")),
            ("/updates/pre-release/x", ("Updates", "pre-release")),
            ("/x", ("Other", "shared")),
        ] {
            assert_eq!((category(path), version(path)), expected, "{path}");
        }
        for bad in ["a.yaml get", "../a.yaml get /x", "a.yaml steal /x", "text", "", "a.yaml get /x extra"] {
            assert!(stub(bad).is_none(), "{bad}");
        }
    }
}
