//! discord.js docs: classes, functions and types of the discord.js packages with their members.
//! The data comes from the repository behind discord.js.org.
use crate::{
    docs::{self, Listing, Step},
    markdown,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const WEBSITE: &str = "https://discord.js.org/docs";
const VERSIONS: &str = "https://api.github.com/repos/discordjs/docs/contents";
const FILES: &str = "https://raw.githubusercontent.com/discordjs/docs/main";
const RPC: &str = "https://raw.githubusercontent.com/discordjs/RPC/docs/master.json";
const RPC_SITE: &str = "https://github.com/discordjs/RPC";
const LIMIT: usize = 24 * 1024 * 1024;
/// Key of the saved choice of a package.
const SOURCE: &str = "doc-source";
const SOURCES: [(&str, &str); 6] = [
    ("stable", "Stable Branch"),
    ("main", "Dev Branch"),
    ("collection", "Collection"),
    ("builders", "Builders"),
    ("voice", "Voice"),
    ("rpc", "RPC"),
];
const SECTIONS: [(&str, &str); 7] = [
    ("Class", "Classes"),
    ("Function", "Functions"),
    ("Enum", "Enums"),
    ("Variable", "Variables"),
    ("Interface", "Interfaces"),
    ("TypeAlias", "Types"),
    ("Namespace", "Namespaces"),
];

// --- Comments --------------------------------------------------------------------------------

/// A comment split at its `@` tags. The first part, without a tag, is the description.
fn comment(raw: &str) -> Vec<(String, String)> {
    let raw = raw.trim().trim_start_matches("/**").trim_end_matches("*/");
    let mut parts = vec![(String::new(), String::new())];
    let mut code = false;
    for line in raw.lines() {
        let line = line.trim_start();
        let line = line.strip_prefix('*').map_or(line, |line| line.strip_prefix(' ').unwrap_or(line));
        let tag = line.strip_prefix('@').filter(|_| !code);
        if let Some(tag) = tag {
            let (name, rest) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
            parts.push((name.to_owned(), rest.to_owned()));
        } else if let Some((_, text)) = parts.last_mut() {
            text.push('\n');
            text.push_str(line);
        }
        code ^= line.trim_start().starts_with("```");
    }
    parts.iter_mut().for_each(|(_, text)| *text = links(text.trim()));
    parts
}

/// Writes `{@link target | label}` as Markdown and drops the boxes around notes.
fn links(text: &str) -> String {
    let mut rest = text;
    let mut out = String::with_capacity(text.len());
    while let Some((before, after)) = rest.split_once("{@") {
        out.push_str(before);
        let Some((inside, after)) = after.split_once('}') else {
            out.push_str("{@");
            rest = after;
            continue;
        };
        let target = inside.split_once(char::is_whitespace).map_or("", |(_, target)| target.trim());
        let (target, label) = target.split_once('|').map_or((target, target), |(a, b)| (a.trim(), b.trim()));
        match web::safe_link(target) {
            Some(url) => out.push_str(&format!("[{}]({url})", label.replace(['[', ']'], ""))),
            // "discord.js#(Client:class)" is only useful as a name.
            None => {
                let name: String = label.chars().filter(|c| !matches!(c, '(' | ')' | '`')).collect();
                let name = name.split(':').next().unwrap_or_default();
                out.push_str(&format!("`{}`", name.rsplit('#').next().unwrap_or(name)));
            }
        }
        rest = after;
    }
    out.push_str(rest);
    ["<info>", "</info>", "<warn>", "</warn>"].iter().fold(out, |text, tag| text.replace(tag, ""))
}

// --- Data ------------------------------------------------------------------------------------

/// The code of some of the pieces that make up a declaration.
fn code(item: &Value, range: &Value) -> String {
    let at = |key: &str| range[key].as_u64().unwrap_or(0) as usize;
    let pieces = docs::list(&item["ex"]).get(at("st")..at("en")).unwrap_or_default();
    pieces.iter().map(|piece| ui::text(piece, "t")).collect()
}

/// What is known about one class, function, member and so on, in the same form for every source.
fn describe(item: &Value) -> Value {
    let whole: String = docs::list(&item["ex"]).iter().map(|piece| ui::text(piece, "t")).collect();
    let mut signature = whole.trim();
    for word in ["export ", "declare ", "public "] {
        signature = signature.strip_prefix(word).unwrap_or(signature);
    }
    let parts = comment(ui::text(item, "d"));
    let all = |tag: &str| parts.iter().filter(|(name, _)| name == tag).map(|(_, text)| text.as_str()).collect::<Vec<_>>();
    let one = |tag: &str| all(tag).join("\n\n");
    let comments = all("param");
    let params = docs::list(&item["ps"]).iter().map(|param| {
        let name = ui::text(param, "pn");
        let text = comments.iter().find_map(|text| text.strip_prefix(name)?.strip_prefix(' '));
        json!({"name": name, "type": code(item, &param["ptr"]), "optional": param["op"] == true,
            "text": text.unwrap_or_default().trim_start_matches(['-', ' '])})
    });
    let range = if item["prtr"].is_object() { &item["prtr"] } else { &item["rtr"] };
    let deprecated = parts.iter().any(|(name, _)| name == "deprecated");
    json!({
        "code": ui::bounded(signature, 6000),
        "text": (format!("{}\n\n{}", one(""), one("remarks")).trim()),
        "params": params.collect::<Vec<_>>(),
        "type": code(item, range),
        "returns": one("returns"),
        "examples": all("example"),
        "see": all("see"),
        "default": one("defaultValue"),
        "deprecated": deprecated.then(|| one("deprecated")),
    })
}

fn member(item: &Value) -> Option<Value> {
    let (kind, name) = match ui::text(item, "k") {
        "Constructor" => ("Method", "constructor"),
        "Method" | "MethodSignature" | "Function" => ("Method", ui::text(item, "n")),
        "Property" | "PropertySignature" | "EnumMember" | "Variable" => ("Property", ui::text(item, "n")),
        "Event" => ("Event", ui::text(item, "n")),
        _ => return None,
    };
    let shown = !name.is_empty() && !name.starts_with('_') && item["pr"] != true;
    shown.then(|| {
        let mut found = describe(item);
        found["title"] = name.into();
        found["kind"] = kind.into();
        found
    })
}

/// Adds an item, or its declaration when the same one is known already, as for overloads.
fn add(items: &mut Vec<Value>, item: Value) {
    let same = |known: &&mut Value| known["title"] == item["title"] && known["kind"] == item["kind"];
    let Some(known) = items.iter_mut().find(same) else { return items.push(item) };
    let code = format!("{}\n{}", ui::text(known, "code"), ui::text(&item, "code"));
    if known["text"] == "" && item["text"] != "" {
        *known = item;
    }
    known["code"] = ui::bounded(&code, 6000).into();
}

fn members(items: &[Value]) -> Vec<Value> {
    let mut found = vec![];
    items.iter().filter_map(member).for_each(|item| add(&mut found, item));
    order(&mut found);
    found
}

/// Properties by name, then methods, then events.
fn order(members: &mut [Value]) {
    let place = |m: &Value| ["Property", "Method", "Event"].iter().position(|kind| m["kind"] == *kind);
    members.sort_by_cached_key(|m| (place(m), ui::text(m, "title").to_lowercase()));
}

fn entries(data: &Value, site: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for item in docs::list(&data["ms"][0]["ms"]) {
        let (kind, name) = (ui::text(item, "k"), ui::text(item, "n"));
        let known = SECTIONS.iter().find(|(id, _)| *id == kind);
        let Some((_, section)) = known.filter(|_| !name.is_empty() && !name.starts_with('_')) else { continue };
        let mut entry = describe(item);
        entry["title"] = name.into();
        entry["kind"] = kind.into();
        entry["section"] = (*section).into();
        entry["url"] = format!("{site}/{}:{kind}", docs::encode(name)).into();
        entry["members"] = members(docs::list(&item["ms"])).into();
        add(&mut found, entry);
    }
    join_classes(found)
}

/// An interface with the name of a class only describes more of that class.
fn join_classes(found: Vec<Value>) -> Vec<Value> {
    let (classes, mut rest): (Vec<Value>, Vec<Value>) = found.into_iter().partition(|e| e["kind"] == "Class");
    let mut classes: std::collections::BTreeMap<String, Value> =
        classes.into_iter().map(|class| (ui::text(&class, "title").to_owned(), class)).collect();
    rest.retain_mut(|entry| {
        let class = classes.get_mut(ui::text(entry, "title")).filter(|_| entry["kind"] == "Interface");
        let Some(class) = class else { return true };
        let mut all = docs::list(&class["members"]).to_vec();
        docs::list(&entry["members"]).iter().cloned().for_each(|member| add(&mut all, member));
        order(&mut all);
        class["members"] = all.into();
        false
    });
    let mut found: Vec<Value> = classes.into_values().chain(rest).collect();
    let place = |e: &Value| SECTIONS.iter().position(|(kind, _)| e["kind"] == *kind);
    found.sort_by_cached_key(|e| (place(e), ui::text(e, "title").to_lowercase()));
    found
}

/// The RPC package has its docs in an older form, where types are nested lists of words.
fn rpc_type(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(rpc_type).collect(),
        _ => String::new(),
    }
}

fn rpc_member(item: &Value, kind: &str) -> Option<Value> {
    let name = ui::text(item, "name");
    if name.is_empty() || name.starts_with('_') || item["access"] == "private" {
        return None;
    }
    let params: Vec<Value> = docs::list(&item["params"])
        .iter()
        .map(|p| json!({"name": p["name"], "type": rpc_type(&p["type"]), "optional": p["optional"] == true, "text": links(ui::text(p, "description"))}))
        .collect();
    let list: Vec<String> = params
        .iter()
        .map(|p| format!("{}{}: {}", ui::text(p, "name"), if p["optional"] == true { "?" } else { "" }, ui::text(p, "type")))
        .collect();
    let kind_of = rpc_type(if kind == "Property" { &item["type"] } else { &item["returns"] });
    let code = match kind {
        "Property" => format!("{name}: {kind_of}"),
        _ if kind_of.is_empty() => format!("{name}({})", list.join(", ")),
        _ => format!("{name}({}): {kind_of}", list.join(", ")),
    };
    Some(json!({
        "title": name, "kind": kind, "code": code, "text": links(ui::text(item, "description")), "params": params,
        "type": kind_of, "returns": "", "examples": docs::list(&item["examples"]), "see": docs::list(&item["see"]),
        "default": "", "deprecated": (item["deprecated"] == true).then_some(""),
    }))
}

fn rpc_entries(data: &Value) -> Vec<Value> {
    let read = |class: &Value| {
        let mut entry = rpc_member(class, "Class")?;
        let mut members = vec![];
        for (key, kind) in [("props", "Property"), ("methods", "Method"), ("events", "Event")] {
            members.extend(docs::list(&class[key]).iter().filter_map(|item| rpc_member(item, kind)));
        }
        order(&mut members);
        entry["code"] = format!("class {}", ui::text(class, "name")).into();
        entry["section"] = "Classes".into();
        entry["url"] = RPC_SITE.into();
        entry["members"] = members.into();
        Some(entry)
    };
    docs::list(&data["classes"]).iter().filter_map(read).collect()
}

/// "14.9.0.api.json" and "14.26.3.api.json" are compared as numbers. Previews do not count.
fn newest(files: &Value) -> Option<String> {
    let version = |file: &Value| {
        let name = ui::text(file, "name").strip_suffix(".api.json")?;
        let numbers: Vec<u32> = name.split('.').map(str::parse).collect::<Result<_, _>>().ok()?;
        (numbers.len() == 3).then(|| (numbers, name.to_owned()))
    };
    docs::list(files).iter().filter_map(version).max().map(|(_, name)| name)
}

async fn load(source: &str) -> Result<Vec<Value>, String> {
    let (package, version) = match source {
        "rpc" => ("rpc", String::new()),
        "main" => ("discord.js", "main".to_owned()),
        _ => {
            let package = if source == "stable" { "discord.js" } else { source };
            let files = docs::get_json(&format!("{VERSIONS}/{package}"), 1024 * 1024).await?;
            (package, newest(&files).ok_or("The list of versions has changed and could not be read")?)
        }
    };
    let file = if source == "rpc" { RPC.to_owned() } else { format!("{FILES}/{package}/{version}.api.json") };
    let text = docs::get(&file, LIMIT).await?;
    let site = format!("{WEBSITE}/packages/{package}/{version}");
    // Seven megabytes take a moment to read.
    let work = move || {
        let data = serde_json::from_str(&text).map_err(|_| "The server returned invalid JSON".to_owned())?;
        Ok::<_, String>(if site.ends_with("/rpc/") { rpc_entries(&data) } else { entries(&data, &site) })
    };
    let found = tokio::task::spawn_blocking(work).await.map_err(|_| "The documentation could not be read")??;
    if found.is_empty() {
        return Err("The documentation has changed and could not be read".into());
    }
    Ok(found)
}

// --- Screens ---------------------------------------------------------------------------------

/// The first line of a description, without its Markdown.
fn summary(item: &Value) -> String {
    let line = ui::text(item, "text").lines().next().unwrap_or_default();
    let mut out = String::new();
    let mut rest = line;
    // "[label](address)" keeps its label.
    while let Some((before, after)) = rest.split_once("](") {
        let (text, label) = before.rsplit_once('[').unwrap_or((before, ""));
        out.push_str(text);
        out.push_str(label);
        rest = after.split_once(')').map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    ui::clean_line(&out.replace(['`', '*'], ""), 200)
}

fn document(item: &Value) -> (String, Vec<Value>) {
    let fence = |text: &str| format!("```ts\n{}\n```", text.replace("```", ""));
    let mut parts = vec![fence(ui::text(item, "code"))];
    if let Some(reason) = item["deprecated"].as_str() {
        parts.push(format!("**Deprecated.** {reason}"));
    }
    let text = ui::text(item, "text");
    parts.push(if text.is_empty() { "No description.".into() } else { text.into() });
    let params = docs::list(&item["params"]);
    if !params.is_empty() {
        parts.push("## Parameters".into());
        let line = |p: &Value| {
            let kind = ui::text(p, "type").replace('`', "");
            let optional = if p["optional"] == true { ", optional" } else { "" };
            format!("- `{}` (`{kind}`{optional}) {}", ui::text(p, "name"), ui::text(p, "text").replace('\n', "\n  "))
        };
        parts.push(params.iter().map(line).collect::<Vec<_>>().join("\n"));
    }
    if item["returns"] != "" {
        parts.push(format!("## Returns\n\n{}", ui::text(item, "returns")));
    }
    for example in docs::list(&item["examples"]).iter().filter_map(Value::as_str) {
        parts.push("## Example".into());
        parts.push(if example.contains("```") { example.into() } else { fence(example) });
    }
    let see: Vec<&str> = docs::list(&item["see"]).iter().filter_map(Value::as_str).collect();
    if !see.is_empty() {
        parts.push(format!("## See also\n\n{}", see.join("\n\n")));
    }
    let mut facts = vec![docs::fact("Kind", ui::text(item, "kind").trim_end_matches("Alias"))];
    let label = if item["kind"] == "Method" || item["kind"] == "Function" { "Returns" } else { "Type" };
    for (label, key) in [(label, "type"), ("Default", "default")] {
        let text = ui::clean_line(&ui::text(item, key).replace('`', ""), 300);
        if !text.is_empty() {
            facts.push(docs::fact(label, &text));
        }
    }
    (markdown::clean(&parts.join("\n\n"), &|target| web::safe_link(target)), facts)
}

fn find<'a>(items: &'a Value, name: &Value, kind: &Value) -> Option<&'a Value> {
    docs::list(items).iter().find(|item| item["title"] == *name && item["kind"] == *kind)
}

fn address(entry: &Value, member: Option<&str>) -> String {
    let url = ui::text(entry, "url");
    match member.filter(|_| url != RPC_SITE) {
        Some(name) => format!("{url}#{}", docs::encode(name)),
        None => url.to_owned(),
    }
}

/// Names the item of a screen. The screens look it up again, so a session stays small.
fn target(source: &str, entry: &Value, member: Option<&Value>) -> Value {
    let mut target = json!({"source": source, "name": entry["title"], "kind": entry["kind"]});
    if let Some(member) = member {
        target["member"] = member["title"].clone();
        target["memberKind"] = member["kind"].clone();
    }
    target
}

fn show_document(state: &mut Value, data: Result<&Value, &str>) -> Value {
    let screen = state["screen"].clone();
    let entry = data.and_then(|data| {
        find(data, &screen["name"], &screen["kind"]).ok_or("This page is no longer part of the documentation")
    });
    let item = entry.and_then(|entry| match screen["member"].as_str() {
        None => Ok((entry, entry)),
        Some(_) => find(&entry["members"], &screen["member"], &screen["memberKind"])
            .map(|member| (entry, member))
            .ok_or("This page is no longer part of the documentation"),
    });
    let name = [ui::text(&screen, "name"), ui::text(&screen, "member")].join(".");
    let name = name.trim_end_matches('.');
    let mut view = ui::View::default();
    match item {
        Ok((entry, item)) => {
            let (text, facts) = document(item);
            let mut actions = view.link_actions("Open in Browser", "Copy URL", &address(entry, screen["member"].as_str()));
            actions.push(view.action("Copy Declaration", "copy", ui::text(item, "code")));
            let text = format!("# {}\n\n{text}", ui::escape_markdown(name));
            docs::show_page(view, state, name, &ui::bounded(&text, 500_000), actions, facts)
        }
        Err(reason) => {
            let actions = vec![view.action("Refresh", "refresh", Value::Null), view.action("Open Website", "open", WEBSITE)];
            let text = docs::failure_text("Could not load the documentation", reason);
            docs::show_page(view, state, name, &text, actions, vec![])
        }
    }
}

fn row(view: &mut ui::View, source: &str, entry: &Value, member: Option<&Value>) -> Value {
    let item = member.unwrap_or(entry);
    let (title, kind) = (ui::text(item, "title"), ui::text(item, "kind"));
    let mut actions = vec![view.action("See Info", "info", target(source, entry, member))];
    if !docs::list(&item["members"]).is_empty() {
        actions.insert(0, view.action("See Members", "members", target(source, entry, None)));
    }
    actions.extend(view.link_actions("Open in Browser", "Copy URL", &address(entry, member.map(|_| title))));
    let label = match member {
        Some(_) => ui::clean_line(ui::text(item, "type"), 40),
        None => kind.trim_end_matches("Alias").to_owned(),
    };
    ui::list_item(&format!("{kind} {title}"), title, &summary(item), Some(&label), actions)
}

fn show_members(state: &mut Value, source: &str, data: Result<&Value, &str>, warning: Option<String>) -> Value {
    let screen = state["screen"].clone();
    let view = ui::View::default();
    let title = ui::text(&screen, "name");
    let listing = Listing {
        title,
        placeholder: "Search properties, methods and events",
        nothing: "No members",
        back: true,
        warning,
        ..Listing::default()
    };
    let entry = data.and_then(|data| {
        find(data, &screen["name"], &screen["kind"]).ok_or("This page is no longer part of the documentation")
    });
    let entry = match entry {
        Ok(entry) => entry,
        Err(reason) => return docs::show_failure(view, state, listing, reason, WEBSITE),
    };
    let mut rows = docs::list(&entry["members"]).to_vec();
    for member in &mut rows {
        let section = match ui::text(member, "kind") {
            "Property" => "Properties",
            "Method" => "Methods",
            _ => "Events",
        };
        member["section"] = section.into();
    }
    docs::show_list(view, state, listing, &rows, |view, member| row(view, source, entry, Some(member)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, mut screen) => {
            match verb.as_str() {
                "source" => docs::choose(ctx, state, SOURCE, payload).await?,
                "members" => docs::push(state, screen),
                "info" => {
                    screen["page"] = true.into();
                    docs::push(state, screen);
                }
                _ => return Ok(sdk::unchanged()),
            }
            false
        }
    };
    let source = match state["screen"]["source"].as_str() {
        Some(source) => source.to_owned(),
        None => docs::choice(ctx, state, SOURCE, "stable").await,
    };
    let source = SOURCES.iter().find(|(id, _)| *id == source).map_or("stable", |(id, _)| id);
    let loaded = docs::cached(ctx, &format!("docs-{source}"), force, load(source)).await;
    let (data, warning) = match &loaded {
        Ok(loaded) => (Ok(&*loaded.data), loaded.warning.clone()),
        Err(reason) => (Err(reason.as_str()), None),
    };
    if state["screen"]["page"] == true {
        return Ok(show_document(state, data));
    }
    if state["screen"].is_object() {
        return Ok(show_members(state, source, data, warning));
    }
    let mut view = ui::View::default();
    let listing = Listing {
        title: "Discord.js Documentation",
        placeholder: "Search classes, functions and types",
        nothing: "Nothing here",
        dropdown: Some(view.dropdown("Package", source, "source", SOURCES.into_iter())),
        warning,
        ..Listing::default()
    };
    Ok(match data {
        Ok(data) => docs::show_list(view, state, listing, docs::list(data), |view, entry| row(view, source, entry, None)),
        Err(reason) => docs::show_failure(view, state, listing, reason, WEBSITE),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(words: &[&str]) -> Value {
        words.iter().map(|word| json!({"k": "Content", "t": word})).collect()
    }

    #[test]
    fn comments_are_split_at_their_tags() {
        let raw = "/**\n * Bans. <warn>Careful</warn>\n *\n * @param options - How\n * @example\n * ```js\n * @decorator\n * x()\n * ```\n * @see\n *\n * {@link https://a.example/x | the \u{43c}\u{438}\u{440}}\n */\n";
        let parts = comment(raw);
        let short: Vec<_> = parts.iter().map(|(tag, text)| (tag.as_str(), text.as_str())).collect();
        let expected = [
            ("", "Bans. Careful"),
            ("param", "options - How"),
            ("example", "```js\n@decorator\nx()\n```"),
            ("see", "[the \u{43c}\u{438}\u{440}](https://a.example/x)"),
        ];
        assert_eq!(short, expected);
        assert_eq!(comment(""), [(String::new(), String::new())]);
        assert_eq!(links("{@link discord-api-types#(PermissionFlagsBits:undefined).Ban} {@link A} {@x"), "`PermissionFlagsBits` `A` {@x");
    }

    #[test]
    fn a_class_is_read_with_its_members() {
        let ban = |text: &str, option: &str| {
            json!({"k": "Method", "n": "ban", "d": text, "ex": tokens(&["public ban(", "options", ": ", option, "): ", "void", ";"]),
                "ps": [{"pn": "options", "ptr": {"st": 3, "en": 4}, "op": true}], "rtr": {"st": 5, "en": 6}})
        };
        let list = json!([
            ban("", "A"),
            ban("/** Bans\n * @param options - How\n * @deprecated */", "B"),
            {"k": "Property", "n": "id", "ex": tokens(&["id: ", "string"]), "prtr": {"st": 1, "en": 2}},
            {"k": "Property", "n": "_secret"}, {"k": "Method", "n": "hidden", "pr": true}, {"k": "New", "n": "x"}, {}
        ]);
        let data = json!({"ms": [{"ms": [
            {"k": "Function", "n": "a", "ex": tokens(&["export declare function a()"])},
            {"k": "Interface", "n": "Member", "ms": [{"k": "PropertySignature", "n": "extra"}]},
            {"k": "Class", "n": "Member", "ms": list},
            {"k": "Class", "n": "_Hidden"}, {"k": "Other", "n": "y"}, null
        ]}]});
        let found = entries(&data, "https://s.example");
        let titles: Vec<_> = found.iter().map(|e| (ui::text(e, "section"), ui::text(e, "title"))).collect();
        assert_eq!(titles, [("Classes", "Member"), ("Functions", "a")]);
        assert_eq!((&found[0]["url"], &found[1]["code"]), (&json!("https://s.example/Member:Class"), &json!("function a()")));
        let inside = docs::list(&found[0]["members"]);
        assert_eq!(inside.iter().map(|m| ui::text(m, "title")).collect::<Vec<_>>(), ["extra", "id", "ban"]);
        let ban = &inside[2];
        assert_eq!(ban["code"], "ban(options: A): void;\nban(options: B): void;");
        assert_eq!(ban["params"], json!([{"name": "options", "type": "B", "optional": true, "text": "How"}]));
        assert_eq!((&ban["text"], &ban["type"], &ban["deprecated"]), (&json!("Bans"), &json!("void"), &json!("")));
        let (text, facts) = document(ban);
        assert!(text.contains("**Deprecated.**") && text.contains("- `options` (`B`, optional) How"), "{text}");
        assert_eq!(facts.len(), 2);
        assert!(entries(&Value::Null, "").is_empty());
        // A range outside of the declaration gives nothing.
        assert_eq!(code(&json!({"ex": tokens(&["a"])}), &json!({"st": 5, "en": 2})), "");
    }

    #[test]
    fn the_older_form_is_read() {
        let data = json!({"classes": [{"name": "Client", "description": "Hub", "props": [
                {"name": "user", "type": [[["User"]]]}, {"name": "raw", "access": "private"}],
            "methods": [{"name": "login", "params": [{"name": "o", "optional": true, "type": [[["Options"]]]}],
                "returns": [[["Promise", "<"], ["Client", ">"]]], "examples": ["x()"]}]}]});
        let found = rpc_entries(&data);
        let codes: Vec<_> = docs::list(&found[0]["members"]).iter().map(|m| ui::text(m, "code")).collect();
        assert_eq!(codes, ["user: User", "login(o?: Options): Promise<Client>"]);
        assert!(document(&found[0]["members"][1]).0.contains("```ts\nx()\n```"));
    }

    #[test]
    fn the_newest_version_wins() {
        let files = json!(["14.9.0.api.json", "14.26.3.api.json", "main.api.json", "15.0.0-dev.1.api.json", "14.99.0.json", ""]);
        let files: Value = docs::list(&files).iter().map(|name| json!({"name": name})).collect();
        assert_eq!(newest(&files).as_deref(), Some("14.26.3"));
        assert!(newest(&json!({"message": "no"})).is_none());
    }

    #[test]
    fn summaries_are_plain() {
        assert_eq!(summary(&json!({"text": "Uses `x` and [the **guide**](https://a.example)!\nMore"})), "Uses x and the guide!");
        assert_eq!(summary(&json!({"text": "a](b"})), "a");
        assert_eq!(summary(&json!({})), "");
    }
}
