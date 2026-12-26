//! What the shared file of links says: placeholders, rows and mistakes. No I/O.
//!
//! Somebody else may have written the file. Every text that is put together has an upper limit,
//! no function calls itself, and the work stops after some seconds.
use crate::kit::{array, id, strings, text};
use serde_json::{json, Map, Value};
use std::{borrow::Cow, collections::{HashMap, HashSet}, rc::Rc, time::{Duration, Instant}};
use tezbar_port_kit::ui;

/// Longer addresses are cut just above this length, and then refused when they are opened.
pub const URL_LIMIT: usize = 4096;
const PLACEHOLDERS: usize = 1000;
const TEMPLATES: usize = 1000;
const ROWS: usize = 5000;
const TEXT: usize = 4 * 1024 * 1024;
const ISSUES: usize = 200;
const PATIENCE: Duration = Duration::from_secs(5);
const UNTITLED: &str = "Untitled";

/// The file as JSON, or what is wrong with it.
pub fn parse(raw: &str) -> Result<Value, String> {
    if raw.trim().is_empty() {
        return Err("The configuration file is empty.".into());
    }
    let root: Value = serde_json::from_str(raw).map_err(|error| format!("The configuration file is not valid JSON (line {}, column {}).", error.line(), error.column()))?;
    if ["groups", "urls", "templates"].iter().any(|section| !root[*section].is_object()) {
        return Err("The configuration file lacks a required section. It needs “groups”, “urls” and “templates”.".into());
    }
    Ok(root)
}

fn entries(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value.as_object().into_iter().flat_map(Map::iter).map(|(key, value)| (key.as_str(), value))
}

fn or<'a>(value: &'a str, other: &'a str) -> &'a str {
    if value.is_empty() { other } else { value }
}

/// The next `${name}` from `at` on: where it starts, where it ends, and the name.
fn placeholder(raw: &str, mut at: usize) -> Option<(usize, usize, &str)> {
    loop {
        let start = at + raw[at..].find("${")?;
        let body = start + 2;
        let end = body + raw[body..].find(['{', '}'])?;
        if end > body && raw[end..].starts_with('}') {
            return Some((start, end + 1, &raw[body..end]));
        }
        at = body;
    }
}

/// The names of all placeholders in a text, each once.
fn names(raw: &str) -> Vec<&str> {
    let (mut all, mut known, mut at) = (vec![], HashSet::new(), 0);
    while let Some((_, end, name)) = placeholder(raw, at) {
        at = end;
        if known.insert(name) {
            all.push(name);
        }
    }
    all
}

/// Puts values into a text. Unknown placeholders stay as they are.
fn fill(raw: &str, values: &HashMap<String, String>) -> String {
    let (mut filled, mut at) = (String::new(), 0);
    while filled.len() <= URL_LIMIT {
        let Some((start, end, name)) = placeholder(raw, at) else {
            filled.push_str(&raw[at..]);
            break;
        };
        filled.push_str(&raw[at..start]);
        filled.push_str(values.get(name).map_or(&raw[start..end], String::as_str));
        at = end;
    }
    let mut length = URL_LIMIT + 4;
    if filled.len() > length {
        while !filled.is_char_boundary(length) {
            length -= 1;
        }
        filled.truncate(length);
    }
    filled
}

type Given<'a> = Vec<(&'a str, Cow<'a, str>)>;

fn given(value: &Value) -> Given<'_> {
    let known = entries(value).filter_map(|(name, value)| match value {
        Value::String(text) => Some((name, Cow::Borrowed(text.as_str()))),
        Value::Number(number) => Some((name, Cow::Owned(number.to_string()))),
        _ => None,
    });
    known.take(PLACEHOLDERS).collect()
}

/// The order in which the values can be worked out, or a circle such as `a -> b -> a`.
fn order(all: &Given) -> Result<Vec<usize>, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark { New, Open, Done }
    let at: HashMap<&str, usize> = all.iter().enumerate().map(|(index, (name, _))| (*name, index)).collect();
    let needs = |index: usize| -> Vec<usize> { names(&all[index].1).iter().filter_map(|name| at.get(name).copied()).collect() };
    let (mut marks, mut done) = (vec![Mark::New; all.len()], vec![]);
    for first in 0..all.len() {
        if marks[first] != Mark::New {
            continue;
        }
        marks[first] = Mark::Open;
        let mut path = vec![(first, needs(first), 0)];
        while let Some((node, needed, next)) = path.last_mut() {
            let Some(other) = needed.get(*next).copied() else {
                marks[*node] = Mark::Done;
                done.push(*node);
                path.pop();
                continue;
            };
            *next += 1;
            match marks[other] {
                Mark::Done => {}
                Mark::New => {
                    marks[other] = Mark::Open;
                    path.push((other, needs(other), 0));
                }
                Mark::Open => {
                    let circle = path.iter().map(|(node, ..)| *node).skip_while(|node| *node != other).chain([other]);
                    return Err(ui::clean_line(&circle.map(|node| all[node].0).collect::<Vec<_>>().join(" -> "), 1000));
                }
            }
        }
    }
    Ok(done)
}

/// All values with the placeholders inside them filled in. A local value replaces a global one.
fn resolve(global: &Value, local: &Value) -> Result<HashMap<String, String>, String> {
    let mut all = given(global);
    let at: HashMap<&str, usize> = all.iter().enumerate().map(|(index, (name, _))| (*name, index)).collect();
    for (name, value) in given(local) {
        match at.get(name) {
            Some(index) => all[*index].1 = value,
            None => all.push((name, value)),
        }
    }
    let mut values = HashMap::new();
    for index in order(&all)? {
        let value = fill(&all[index].1, &values);
        values.insert(all[index].0.to_owned(), value);
    }
    Ok(values)
}

/// Circles among the placeholders of one place. They block the whole extension.
pub fn circles(root: &Value) -> Vec<Value> {
    let began = Instant::now();
    let groups = entries(&root["groups"]).map(|(key, group)| ("Group", format!("groups.{key}"), key, &group["templatePlaceholders"]));
    let urls = entries(&root["urls"]).map(|(key, url)| ("URL", format!("urls.{key}"), key, &url["templatePlaceholders"]));
    let places = std::iter::once(("Global", "globalPlaceholders".to_owned(), "globalPlaceholders", &root["globalPlaceholders"])).chain(groups).chain(urls);
    let found = places.take_while(|_| began.elapsed() < PATIENCE).filter_map(|(kind, path, name, placeholders)| {
        let circle = order(&given(placeholders)).err()?;
        Some(json!({"kind": kind, "path": path, "name": name, "circle": circle}))
    });
    found.take(ISSUES).collect()
}

/// The words by which a row is found.
fn words(all: &[&str], tags: &[String], url: &str) -> Vec<String> {
    let host = url::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    let mut found: Vec<String> = vec![];
    let split = all.iter().flat_map(|text| std::iter::once(*text).chain(text.split(|c: char| c.is_whitespace() || "-)(".contains(c))));
    let numeric = host.parse::<std::net::IpAddr>().is_ok();
    let parts = host.split('.').filter(|_| !numeric);
    for word in split.chain(tags.iter().map(String::as_str)).chain([host.as_str()]).chain(parts) {
        let word = ui::clean_line(word, 200);
        if !word.is_empty() && found.len() < 60 && !found.contains(&word) {
            found.push(word);
        }
    }
    found
}

fn tags(value: &Value) -> Vec<String> {
    strings(value).iter().take(20).map(|tag| ui::clean_line(tag, 100)).filter(|tag| !tag.is_empty()).collect()
}

/// One address, before it is a row.
struct Link<'a> {
    title: String,
    url: String,
    tags: Vec<String>,
    words: Vec<&'a str>,
    icon: &'a str,
    app: &'a str,
}

pub struct Rows<'a> {
    root: &'a Value,
    began: Instant,
    size: usize,
    global: Result<Rc<HashMap<String, String>>, String>,
    pub all: Vec<Value>,
}

impl<'a> Rows<'a> {
    pub fn new(root: &'a Value) -> Self {
        let global = resolve(&root["globalPlaceholders"], &Value::Null).map(Rc::new);
        Self { root, began: Instant::now(), size: 0, global, all: vec![] }
    }

    /// Whether the file asks for more than this extension shows.
    pub fn full(&self) -> bool {
        self.all.len() >= ROWS || self.size >= TEXT || self.began.elapsed() > PATIENCE
    }

    fn values(&self, entity: &Value) -> Result<Rc<HashMap<String, String>>, String> {
        if entity["templatePlaceholders"].is_object() {
            return resolve(&self.root["globalPlaceholders"], &entity["templatePlaceholders"]).map(Rc::new);
        }
        self.global.clone()
    }

    fn add(&mut self, section: &str, link: Link) {
        if self.full() {
            return;
        }
        let words = words(&link.words, &link.tags, &link.url);
        self.size += link.url.len() + link.title.len() + words.iter().map(String::len).sum::<usize>() + 200;
        let number = self.all.len();
        self.all.push(json!({
            "row": "url", "id": format!("url-{number}"), "section": section, "title": ui::clean_line(&link.title, 300), "url": link.url,
            "tags": link.tags, "words": words, "icon": ui::bounded(link.icon, 1000), "app": ui::clean_line(link.app, 500),
        }));
    }

    /// The addresses that templates make for a group or a URL. `before` stands in front of the title.
    fn generated(&mut self, section: &str, entity: &'a Value, icon: &'a str, before: &str, more: &[&'a str]) {
        let Ok(values) = self.values(entity) else { return };
        for key in applied(self.root, entity) {
            let template = &self.root["templates"][key];
            let raw = text(template, "templateUrl");
            if raw.is_empty() || self.full() {
                continue;
            }
            let title = or(text(template, "title"), UNTITLED);
            let mut words = more.to_vec();
            words.push(title);
            let link = Link { title: format!("{before}{title}"), url: fill(raw, &values), tags: tags(&template["tags"]), words, icon: or(text(template, "icon"), icon), app: text(template, "openIn") };
            self.add(section, link);
        }
    }

    pub fn home(&mut self, flat: bool) {
        let root = self.root;
        for (key, group) in entries(&root["groups"]) {
            if self.full() {
                return;
            }
            if flat {
                // A group with a circle keeps the addresses that need no placeholder of it.
                let _ = self.group(key, true);
                continue;
            }
            let (title, tags) = (or(text(group, "title"), key), tags(&group["tags"]));
            let words = words(&[key, title], &tags, "");
            self.size += title.len() + 500;
            self.all.push(json!({
                "row": "group", "id": format!("group-{}", self.all.len()), "section": "Groups", "key": key, "title": ui::clean_line(title, 300),
                "tags": tags, "words": words, "icon": ui::bounded(text(group, "icon"), 1000),
            }));
        }
        for (key, url) in entries(&root["urls"]) {
            if self.full() {
                return;
            }
            let Ok(values) = self.values(url) else { continue };
            let title = or(text(url, "title"), key);
            let link = Link { title: title.into(), url: fill(text(url, "url"), &values), tags: tags(&url["tags"]), words: vec![key, title], icon: text(url, "icon"), app: text(url, "openIn") };
            self.add("All URLs", link);
            self.generated("All URLs", url, text(url, "icon"), &format!("{title} - "), &[]);
        }
    }

    /// The addresses of one group: linked ones, its own ones, and those from templates.
    pub fn group(&mut self, key: &'a str, flat: bool) -> Result<(), String> {
        let root = self.root;
        let group = &root["groups"][key];
        let name = or(text(group, "title"), key);
        let before = if flat { format!("{name} → ") } else { String::new() };
        let section = |own: &'static str| if flat { "All Group URLs" } else { own };
        let shared = if flat { tags(&group["tags"]) } else { vec![] };
        let around: Vec<&str> = if flat { vec![key, name] } else { vec![] };
        let result = self.values(group);
        let values = result.clone().unwrap_or_default();
        let link = |key: &'a str, url: &'a Value| {
            let title = or(text(url, "title"), key);
            let all = [shared.clone(), tags(&url["tags"])].concat();
            Link { title: format!("{before}{title}"), url: fill(text(url, "url"), &values), tags: all, words: [&[key, title], around.as_slice()].concat(), icon: text(url, "icon"), app: text(url, "openIn") }
        };
        for key in array(&group["linkedUrls"]).iter().filter_map(Value::as_str) {
            let url = &root["urls"][key];
            if url.is_object() && !self.full() {
                self.add(section("Linked URLs"), link(key, url));
                let before = if flat { format!("{before}{} - ", or(text(url, "title"), key)) } else { String::new() };
                self.generated(section("Linked URLs"), url, text(url, "icon"), &before, &around);
            }
        }
        result?;
        for (key, url) in entries(&group["otherUrls"]) {
            self.add(section("Other URLs"), link(key, url));
        }
        self.generated(section("Generated From Templates"), group, "", &before, &around);
        Ok(())
    }
}

/// The templates of a group or URL, its own and those of its template groups.
fn applied<'a>(root: &'a Value, entity: &'a Value) -> Vec<&'a str> {
    let groups = array(&entity["appliedTemplateGroups"]).iter().filter_map(Value::as_str);
    let from_groups = groups.flat_map(|key| array(&root["templateGroups"][key]["appliedTemplates"]));
    array(&entity["appliedTemplates"]).iter().chain(from_groups).filter_map(Value::as_str).take(TEMPLATES).collect()
}

fn code(raw: &str) -> String {
    format!("`{}`", ui::clean_line(raw, 1000).replace('`', "'").replace('|', "\\|"))
}

fn table(title: &str, rows: &[(&str, Cow<str>)]) -> String {
    let rows: String = rows.iter().take(ISSUES).map(|(name, value)| format!("| {} | {} |\n", code(name), code(value))).collect();
    if rows.is_empty() { rows } else { format!("### {title}\n\n| Placeholder | Value |\n| --- | --- |\n{rows}\n") }
}

/// Everything about one group, as Markdown.
pub fn about(root: &Value, key: &str) -> String {
    let group = &root["groups"][key];
    let title = or(text(group, "title"), key);
    let bold = |raw: &str| format!("**{}**", ui::escape_markdown(&ui::clean_line(raw, 300)));
    let tagged = |value: &Value| tags(value).iter().map(|tag| code(tag)).collect::<Vec<_>>().join(" ");
    let (linked, own) = (strings(&group["linkedUrls"]), entries(&group["otherUrls"]).count());
    let (templates, sets) = (strings(&group["appliedTemplates"]), strings(&group["appliedTemplateGroups"]));
    let counts = [("Total URLs", linked.len() + own), ("Templates", templates.len()), ("Template Groups", sets.len()), ("Tags", tags(&group["tags"]).len())];
    let counts: Vec<String> = counts.iter().filter(|(_, count)| *count > 0).map(|(name, count)| format!("**{name}:** {count}")).collect();
    let mut page = format!("# {}\n\n{}\n\n", ui::escape_markdown(&ui::clean_line(title, 300)), counts.join(" • "));
    let entry = |number: usize, key: &str, url: &Value| {
        let tags = tagged(&url["tags"]);
        let tags = if tags.is_empty() { tags } else { format!("  \n   Tags: {tags}") };
        format!("{number}. {}  \n   {}{tags}\n", bold(or(text(url, "title"), key)), code(text(url, "url")))
    };
    let mut part = |title: &str, body: String| {
        if !body.is_empty() {
            page.push_str(&format!("### {title}\n\n{body}\n"));
        }
    };
    part("Linked URLs", linked.iter().take(ISSUES).enumerate().map(|(index, key)| match &root["urls"][key.as_str()] {
        Value::Null => format!("{}. {} *(not found)*\n", index + 1, bold(key)),
        url => entry(index + 1, key, url),
    }).collect());
    part("Other URLs", entries(&group["otherUrls"]).take(ISSUES).enumerate().map(|(index, (key, url))| entry(index + 1, key, url)).collect());
    part("Applied Templates", templates.iter().take(ISSUES).map(|key| match &root["templates"][key.as_str()] {
        Value::Null => format!("- {}\n", code(key)),
        template => format!("- {}  \n  {}\n", bold(or(text(template, "title"), key)), code(text(template, "templateUrl"))),
    }).collect());
    part("Applied Template Groups", sets.iter().take(ISSUES).map(|key| match &root["templateGroups"][key.as_str()] {
        Value::Null => format!("- {}\n", code(key)),
        set => format!("- {} ({} templates)\n", bold(key), array(&set["appliedTemplates"]).len()),
    }).collect());
    part("Tags", tagged(&group["tags"]));
    part("Search Keywords", format!("> {}\n", ui::escape_markdown(&words(&[key, title], &tags(&group["tags"]), "").into_iter().take(10).collect::<Vec<_>>().join(", "))));
    let needed: HashSet<&str> = applied(root, group).iter().flat_map(|key| names(text(&root["templates"][*key], "templateUrl"))).collect();
    let local = given(&group["templatePlaceholders"]);
    let mut global = given(&root["globalPlaceholders"]);
    global.retain(|(name, _)| needed.contains(name) && !local.iter().any(|(own, _)| own == name));
    page + &table("Template Placeholders (Local)", &local) + &table("Template Placeholders (Global)", &global)
}

#[derive(Default)]
pub struct Issues {
    pub errors: Vec<Value>,
    pub warnings: Vec<Value>,
}

impl Issues {
    fn add(&mut self, error: bool, location: String, message: String, hint: String) {
        let list = if error { &mut self.errors } else { &mut self.warnings };
        if list.len() < ISSUES {
            list.push(json!({"error": error, "location": ui::clean_line(&location, 300), "message": ui::clean_line(&message, 500), "hint": ui::clean_line(&hint, 500)}));
        }
    }

    fn error(&mut self, location: String, message: String, hint: String) {
        self.add(true, location, message, hint);
    }

    fn warning(&mut self, location: String, message: String, hint: &str) {
        self.add(false, location, message, hint.into());
    }

    /// Placeholders that a group or URL needs but nobody defines, and defined ones nobody needs.
    fn placeholders(&mut self, root: &Value, entity: &Value, place: &str, global: &Given) {
        if !entity["templatePlaceholders"].is_object() {
            return;
        }
        let local = given(&entity["templatePlaceholders"]);
        let own: HashSet<&str> = local.iter().map(|(name, _)| *name).collect();
        let everywhere: HashSet<&str> = global.iter().map(|(name, _)| *name).collect();
        let mut needed: Vec<&str> = applied(root, entity).iter().flat_map(|key| names(text(&root["templates"][*key], "templateUrl"))).collect();
        needed.extend(global.iter().filter(|(name, _)| !own.contains(name)).chain(&local).flat_map(|(_, value)| names(value)));
        needed.extend(entries(&entity["otherUrls"]).flat_map(|(_, url)| names(text(url, "url"))));
        let mut known = HashSet::new();
        needed.retain(|name| known.insert(*name));
        let place = format!("{place}.templatePlaceholders");
        for name in needed.iter().filter(|name| !own.contains(*name) && !everywhere.contains(*name)) {
            self.error(place.clone(), format!("Template requires placeholder \"{name}\" but it's not defined"), format!("Add \"{name}\" to templatePlaceholders or globalPlaceholders."));
        }
        let unused: Vec<&str> = local.iter().map(|(name, _)| *name).filter(|name| !known.contains(name)).collect();
        if !unused.is_empty() {
            self.warning(place, format!("Unused placeholders: {}", unused.join(", ")), "Remove placeholders that nothing uses.");
        }
    }

    fn references(&mut self, root: &Value, entity: &Value, place: &str) {
        for key in array(&entity["appliedTemplates"]).iter().filter_map(Value::as_str).filter(|key| !root["templates"][*key].is_object()) {
            self.error(format!("{place}.appliedTemplates"), format!("References non-existent template \"{key}\""), format!("Add the template \"{key}\" to templates or remove it here."));
        }
        let sets = array(&entity["appliedTemplateGroups"]).iter().filter_map(Value::as_str);
        for key in sets.filter(|key| root["templateGroups"].is_object() && !root["templateGroups"][*key].is_object()) {
            self.error(format!("{place}.appliedTemplateGroups"), format!("References non-existent template group \"{key}\""), format!("Add the template group \"{key}\" to templateGroups or remove it here."));
        }
    }
}

/// Mistakes in the file that do not stop it from being used.
pub fn issues(root: &Value) -> Issues {
    let began = Instant::now();
    let mut all = Issues::default();
    let global = given(&root["globalPlaceholders"]);
    let mut used: HashSet<&str> = global.iter().flat_map(|(_, value)| names(value)).collect();
    for (key, template) in entries(&root["templates"]).filter(|(_, template)| !template.is_null()) {
        let (place, raw) = (format!("templates.{key}"), text(template, "templateUrl"));
        if raw.is_empty() {
            all.error(place, format!("Template \"{key}\" is missing templateUrl"), "Add a templateUrl to the template.".into());
            continue;
        }
        if text(template, "title").is_empty() {
            all.warning(place.clone(), format!("Template \"{key}\" has no title"), "Add a title, so that its links have a name.");
        }
        let names = names(raw);
        if names.is_empty() {
            all.warning(place, format!("Template \"{key}\" has no placeholders"), "Without a placeholder every link of the template is the same.");
        }
        used.extend(names);
    }
    let groups = entries(&root["groups"]).map(|(key, group)| (true, key, group));
    let urls = entries(&root["urls"]).map(|(key, url)| (false, key, url));
    for (is_group, key, entity) in groups.chain(urls).filter(|(.., entity)| !entity.is_null()) {
        if began.elapsed() > PATIENCE {
            return all;
        }
        let place = format!("{}.{key}", if is_group { "groups" } else { "urls" });
        if !is_group && text(entity, "url").is_empty() {
            all.error(place.clone(), format!("URL \"{key}\" has no URL property"), "Add a url to this entry.".into());
        }
        all.placeholders(root, entity, &place, &global);
        for linked in array(&entity["linkedUrls"]).iter().filter_map(Value::as_str).filter(|linked| is_group && !root["urls"][*linked].is_object()) {
            all.error(format!("{place}.linkedUrls"), format!("Group \"{key}\" references non-existent URL \"{linked}\""), format!("Add the URL \"{linked}\" to urls or remove it from linkedUrls."));
        }
        for (other, url) in entries(&entity["otherUrls"]).filter(|(_, url)| is_group && !url.is_null()) {
            if text(url, "url").is_empty() {
                all.error(format!("{place}.otherUrls.{other}"), format!("Other URL \"{other}\" in group \"{key}\" has no URL"), "Add a url to this entry.".into());
            }
            used.extend(names(text(url, "url")));
        }
        all.references(root, entity, &place);
        used.extend(names(text(entity, "url")));
        used.extend(entries(&entity["templatePlaceholders"]).flat_map(|(_, value)| names(value.as_str().unwrap_or_default())));
    }
    for (key, set) in entries(&root["templateGroups"]) {
        for template in array(&set["appliedTemplates"]).iter().filter_map(Value::as_str).filter(|template| !root["templates"][*template].is_object()) {
            all.error(format!("templateGroups.{key}.appliedTemplates"), format!("Template group \"{key}\" references non-existent template \"{template}\""), format!("Add the template \"{template}\" to templates or remove it here."));
        }
    }
    let unused: Vec<&str> = global.iter().map(|(name, _)| *name).filter(|name| !used.contains(name)).collect();
    if !unused.is_empty() {
        all.warning("globalPlaceholders".into(), format!("Unused global placeholders: {}", unused.join(", ")), "Remove global placeholders that nothing uses.");
    }
    all
}

/// The tags shown on a row: two in order, and a mark when there are more.
pub fn shown_tags(row: &Value) -> Vec<String> {
    let mut all: Vec<String> = array(&row["tags"]).iter().map(id).collect();
    all.sort_by_key(|tag| tag.to_lowercase());
    let more = all.len() > 2;
    all.truncate(2);
    all.extend(more.then(|| "…".to_owned()));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team() -> Value {
        json!({
            "globalPlaceholders": {"domain": "corp.example", "base": "https://grafana.${domain}", "region": "us", "port": 80},
            "groups": {
                "shop": {
                    "title": "Магазин", "tags": ["b", "a", "c"], "linkedUrls": ["repo", "gone"],
                    "otherUrls": {"stage": {"url": "https://stage.${domain}:${port}/${unknown}", "openIn": "Chrome"}},
                    "templatePlaceholders": {"id": "shop-1", "region": "eu"}, "appliedTemplateGroups": ["tools"], "appliedTemplates": ["code"],
                },
                "bare": null,
            },
            "urls": {"repo": {"title": "Repo", "url": "https://git.${domain}/r", "tags": ["git"], "appliedTemplates": ["code"], "templatePlaceholders": {"id": "repo-9"}}},
            "templates": {"board": {"title": "Board", "templateUrl": "${base}/d/${id}?r=${region}"}, "code": {"templateUrl": "vscode://file/${id}", "openIn": "com.microsoft.VSCode"}},
            "templateGroups": {"tools": {"appliedTemplates": ["board"]}},
        })
    }

    fn links(rows: &Rows) -> Vec<String> {
        rows.all.iter().map(|row| format!("{}|{}|{}", text(row, "section"), text(row, "title"), text(row, "url"))).collect()
    }

    #[test]
    fn a_shared_file_becomes_rows() {
        let root = team();
        let mut rows = Rows::new(&root);
        rows.home(false);
        assert_eq!(links(&rows), ["Groups|Магазин|", "Groups|bare|", "All URLs|Repo|https://git.corp.example/r", "All URLs|Repo - Untitled|vscode://file/repo-9"]);
        assert_eq!((&rows.all[2]["words"], &rows.all[3]["app"]), (&json!(["repo", "Repo", "git", "git.corp.example", "corp", "example"]), &json!("com.microsoft.VSCode")));
        let mut rows = Rows::new(&root);
        rows.group("shop", false).unwrap();
        assert_eq!(links(&rows), [
            "Linked URLs|Repo|https://git.corp.example/r", "Linked URLs|Untitled|vscode://file/repo-9",
            "Other URLs|stage|https://stage.corp.example:80/${unknown}",
            "Generated From Templates|Untitled|vscode://file/shop-1", "Generated From Templates|Board|https://grafana.corp.example/d/shop-1?r=eu",
        ]);
        let mut rows = Rows::new(&root);
        rows.home(true);
        assert_eq!(links(&rows)[..3], ["All Group URLs|Магазин → Repo|https://git.corp.example/r", "All Group URLs|Магазин → Repo - Untitled|vscode://file/repo-9", "All Group URLs|Магазин → stage|https://stage.corp.example:80/${unknown}"]);
        assert_eq!(shown_tags(&rows.all[0]), ["a", "b", "…"]);
        let page = about(&root, "shop");
        for part in ["# Магазин", "**Total URLs:** 3", "gone** *(not found)*", "| `region` | `eu` |", "| `base` | `https://grafana.${domain}` |", "**tools** (1 templates)"] {
            assert!(page.contains(part), "{part} is missing in {page}");
        }
        assert!(!page.contains("`us`"));
    }

    #[test]
    fn mistakes_are_named() {
        let found = issues(&team());
        let all = |list: &[Value]| list.iter().map(|issue| format!("{}: {}", text(issue, "location"), text(issue, "message"))).collect::<Vec<_>>();
        assert_eq!(all(&found.errors), [
            "groups.shop.templatePlaceholders: Template requires placeholder \"unknown\" but it's not defined",
            "groups.shop.linkedUrls: Group \"shop\" references non-existent URL \"gone\"",
        ]);
        assert_eq!(all(&found.warnings), ["templates.code: Template \"code\" has no title"]);
        let found = issues(&json!({"groups": {"g": {"otherUrls": {"o": {}}, "appliedTemplates": ["x"], "appliedTemplateGroups": ["y"], "templatePlaceholders": {"z": "1"}}}, "urls": {"u": {}}, "templates": {"t": {}, "s": {"title": "S", "templateUrl": "a"}}, "templateGroups": {"h": {"appliedTemplates": ["w"]}}, "globalPlaceholders": {"q": "1"}}));
        assert_eq!((found.errors.len(), found.warnings.len()), (6, 3), "{:?} {:?}", all(&found.errors), all(&found.warnings));
    }

    #[test]
    fn circles_are_found_wherever_they_are() {
        let root = json!({"groups": {"g": {"templatePlaceholders": {"x": "${y}", "y": "a${z}", "z": "${y}"}}}, "urls": {"u": {"templatePlaceholders": {"me": "${me}"}}}, "templates": {}, "globalPlaceholders": {"a": "${b}", "b": "1"}});
        let found = circles(&root);
        assert_eq!(found.iter().map(|c| (text(c, "path"), text(c, "circle"))).collect::<Vec<_>>(), [("groups.g", "y -> z -> y"), ("urls.u", "me -> me")]);
        // A local value can close a circle with a global one.
        let mixed = json!({"groups": {"g": {"templatePlaceholders": {"b": "${a}"}, "otherUrls": {"o": {"url": "https://a.example"}}}}, "urls": {}, "templates": {}, "globalPlaceholders": {"a": "${b}", "b": "1"}});
        assert!(circles(&mixed).is_empty());
        assert_eq!(Rows::new(&mixed).group("g", false).unwrap_err(), "a -> b -> a");
    }

    #[test]
    fn a_hostile_file_costs_little() {
        let began = Instant::now();
        // Doubling values, a very long chain, and thousands of links that use them.
        let mut global: Map<String, Value> = (0..900).map(|n| (format!("p{n}"), json!(format!("${{p{}}}${{p{}}}", n + 1, n + 1)))).collect();
        global.insert("p900".into(), json!("x"));
        let urls: Map<String, Value> = (0..3000).map(|n| (format!("u{n}"), json!({"url": "https://a.example/${p0}", "templatePlaceholders": {"k": "v"}, "appliedTemplates": vec!["t"; 50]}))).collect();
        let root = json!({"groups": {}, "urls": urls, "templates": {"t": {"templateUrl": "${p1}"}}, "globalPlaceholders": global});
        let mut rows = Rows::new(&root);
        rows.home(false);
        assert!(rows.full() && rows.all.iter().all(|row| text(row, "url").len() <= URL_LIMIT + 4));
        let _ = (issues(&root), circles(&root));
        assert!(began.elapsed() < Duration::from_secs(25));
        for odd in ["${", "${}", "${a", "$", "${{a}}", "${a${b}", "Ж${é}"] {
            assert!(fill(odd, &HashMap::from([("b".to_owned(), "1".to_owned())])).len() <= odd.len(), "{odd}");
        }
        for bad in ["", " ", "[]", "{", "{\"groups\": {}, \"urls\": {}}", "{\"groups\": [], \"urls\": {}, \"templates\": {}}", &"[".repeat(100_000)] {
            assert!(parse(bad).is_err());
        }
    }
}
