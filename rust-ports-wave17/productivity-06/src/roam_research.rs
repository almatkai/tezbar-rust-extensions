//! Roam Research: search, random notes and captures for the graphs of the user. This file holds the
//! screens; requests are in `roam_api`, templates and the outbox in `roam_notes`.
use crate::{
    kit::{self, entered, entered_line, Panel, Step, View},
    roam_api::{self as api, uid, Graph},
    roam_notes::{self as notes, Note, Outcome, Templates},
    stamp,
};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PREVIEW: usize = 5000;
/// How many pages a form offers. Any other page can be typed.
const OFFERED: usize = 500;
const DAILY: &str = "Daily Notes Page";
const DATES: &str = "https://day.js.org/docs/en/display/format";
const HELP: &str = "Start with \"- \", or only the text itself is added. For a block inside a block, use two more spaces.\n{content} the text, {tags} the tags, {time} the time (HH:mm), {today} a link to today's page, {date:FORMAT} a date in your own format.\nExamples:\n- {time} {content} {tags}\n- {{[[TODO]]}} {content} {tags}";
const NO_ACCESS: &str = "Roam lets this token neither read nor write. Check the token.";
const GUIDE: &str = "# Roam Research in Tezbar

Each graph is connected with its own API token. Add a graph first; after that these commands work:

- **Search Note** finds pages and blocks, in one graph or in all of them.
- **Random Note** shows a block that others refer to.
- **Quick Capture** adds a text with a template of your choice.
- **Instant Capture** adds a text at once, with one fixed template.
- **Manage Capture Templates** sets the page, the parent block, the tags and the form of a capture.
- **Capture Outbox** lists what was captured. **Sync Outbox** sends what could not be delivered.

Instant Capture uses the template that is marked for it. With one graph and one template it needs no mark.

Encrypted graphs take captures through an append-only token. Search and Random Note cannot read them.
";

// ---- Text ----

/// Where a word occurs, whatever its case.
fn find_word(text: &str, word: &str) -> Option<(usize, usize)> {
    let word = word.to_lowercase();
    text.char_indices().filter(|_| !word.is_empty()).find_map(|(start, _)| {
        let mut seen = String::new();
        for (at, c) in text[start..].char_indices() {
            seen.extend(c.to_lowercase());
            if seen == word {
                return Some((start, start + at + c.len_utf8()));
            }
            if !word.starts_with(&seen) {
                return None;
            }
        }
        None
    })
}

fn is_page(block: &Value) -> bool {
    !ui::text(block, ":node/title").is_empty()
}

fn own_text(block: &Value) -> &str {
    let text = ui::text(block, ":block/string");
    if text.is_empty() { ui::text(block, ":node/title") } else { text }
}

/// A block below the path that leads to it.
fn block_markdown(block: &Value, searched: &str, most: usize) -> String {
    let full = own_text(block);
    let mut text = kit::clip(full, most.min(PREVIEW));
    if let Some(code) = text.strip_prefix("```") {
        // Roam keeps a code block as one text: the language, the code and the closing mark.
        text = kit::code_block(code.trim_end().trim_end_matches("```"));
    } else {
        text = text.replace("{{[[TODO]]}}", "- [ ]").replace("{{[[DONE]]}}", "- [x]");
        for reference in kit::list(&block[":block/refs"]).iter().take(50) {
            let said = ui::text(reference, ":block/string");
            if !said.is_empty() {
                text = text.replace(&format!("(({}))", uid(reference)), &format!("(({}))", kit::clip(said, 500)));
            }
        }
        for word in searched.split_whitespace().take(10) {
            if let Some((start, end)) = find_word(&text, word) {
                text = format!("{}***{}***{}", &text[..start], &text[start..end], &text[end..]);
            }
        }
    }
    if full.chars().nth(most.min(PREVIEW)).is_some() {
        text.push_str("\n\n*The text is longer. Open it in Roam to read the rest.*");
    }
    if is_page(block) {
        return format!("Page: [[{text}]]");
    }
    let (mut path, mut above) = (vec![], &block[":block/_children"][0]);
    while above.is_object() && path.len() < 100 {
        path.push(ui::escape_markdown(&kit::clip(&kit::line(own_text(above)), 200)));
        above = &above[":block/_children"][0];
    }
    path.reverse();
    format!("{}\n\n---\n\n{text}", path.join("  >  "))
}

fn rights(graph: &Graph) -> &'static str {
    match (graph.read, graph.append) {
        (true, true) => "Full Access",
        (true, false) => "Read Only",
        (false, true) => "Append Only",
        (false, false) => "No Access",
    }
}

fn welcome(graph: &Graph) -> String {
    let mut text = format!("# Graph \"{}\" is connected\n\nIts token gives you: **{}**.\n\n", graph.name, rights(graph));
    if graph.read {
        text.push_str("- **Search Note** and **Random Note** can read this graph.\n");
    } else {
        text.push_str("- **Search Note** and **Random Note** are not available: the token may not read, as is usual for encrypted graphs.\n");
    }
    if graph.append {
        text.push_str("- **Quick Capture** and **Instant Capture** can add notes. Set their form in **Manage Capture Templates**.\n");
    } else {
        text.push_str("- **Quick Capture** and **Instant Capture** need a token that may edit or append. Create one in Roam and add the graph again.\n");
    }
    text
}

/// The address of a graph, or of a page or block in it.
fn address(graph: &str, uid: &str, app: bool) -> String {
    let page = if uid.is_empty() { String::new() } else { format!("/page/{}", kit::encode(uid)) };
    format!("{}#/app/{graph}{page}", if app { "roam://" } else { "https://roamresearch.com/" })
}

fn open_actions(view: &mut View, payload: &Value, graph: &str, uid: &str) -> Vec<String> {
    let browser = view.act("Open in Browser", "open", address(graph, uid, false));
    let app = view.act("Open in App", "app", address(graph, uid, true));
    if kit::preference(payload, "openIn") == "desktop-app" { vec![app, browser] } else { vec![browser, app] }
}

// ---- Graphs ----

fn no_graph(state: &mut Value, title: &str, text: &str) -> Value {
    let mut view = View::default();
    let actions = [view.act("Add New Graph", "push", json!({"screen": "add"}))];
    kit::notice(state, view, title, text, &actions)
}

/// The graphs as rows with one action, for choosing.
fn choice_rows(view: &mut View, names: &[&str], action: &str, verb: &str) -> Vec<Value> {
    names.iter().map(|name| kit::row(name, name, "", "Folder", &[], &[view.act(action, verb, *name)])).collect()
}

fn graphs_view(state: &mut Value, graphs: &[Graph]) -> Value {
    let mut view = View::default();
    let mut rows = vec![];
    for (at, graph) in graphs.iter().enumerate() {
        let name = graph.name.as_str();
        let mut actions = vec![view.act("Available Commands", "push", json!({"screen": "graph", "graph": name}))];
        if at > 0 {
            actions.push(view.act("Move Up", "move-graph", json!({"graph": name, "down": false})));
        }
        if at + 1 < graphs.len() {
            actions.push(view.act("Move Down", "move-graph", json!({"graph": name, "down": true})));
        }
        actions.push(view.act("Recheck Permissions & Refresh Caches", "recheck", name));
        actions.push(view.danger("Remove Graph", "remove-graph", name));
        rows.push(kit::row(name, name, "", "Folder", &[rights(graph)], &actions));
    }
    rows.push(kit::row("+guide", "Getting Started", "", "Document", &[], &[view.act("Getting Started", "push", json!({"screen": "guide"}))]));
    rows.push(kit::row("+add", "Add New Graph", "", "Plus", &[], &[view.act("Add New Graph", "push", json!({"screen": "add"}))]));
    kit::finish(state, view, "Roam Research", ui::node("List", json!({}), rows))
}

fn graph_view(state: &mut Value, graph: &Graph) -> Value {
    let (mut view, name) = (View::default(), graph.name.as_str());
    let mut entries = vec![("Getting Started", "Document", json!({"screen": "welcome", "graph": name}))];
    if graph.read {
        entries.push(("Search", "MagnifyingGlass", json!({"screen": "find", "graph": name, "q": ""})));
    }
    if graph.append {
        entries.push(("Quick Capture", "Upload", json!({"screen": "templates-for", "graph": name, "content": ""})));
    }
    if graph.read {
        entries.push(("Random Block", "Star", json!({"screen": "random", "graph": name})));
    }
    entries.push(("Manage Capture Templates", "Document", json!({"screen": "templates"})));
    let mut rows: Vec<Value> = entries.into_iter().map(|(title, icon, screen)| kit::row(title, title, "", icon, &[], &[view.act(title, "push", screen)])).collect();
    let (recheck, remove) = (view.act("Recheck Permissions & Refresh Caches", "recheck", name), view.danger("Remove Graph", "remove-graph", name));
    rows.push(kit::row("recheck", "Recheck Permissions & Refresh Caches", "", "Gear", &[], &[recheck]));
    rows.push(kit::row("remove", "Remove Graph", "", "Trash", &[], &[remove]));
    kit::finish(state, view, name, ui::node("List", json!({}), rows))
}

fn page_view(state: &mut Value, title: &str, markdown: &str) -> Value {
    let mut view = View::default();
    let done = view.act("Done", "home", Value::Null);
    kit::finish(state, view, title, kit::detail(markdown, vec![], &[done]))
}

fn add_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let number = kit::form_number(state);
    let add = view.send("Add Graph", "add", number);
    let fields = vec![
        kit::field("TextField", &kit::slot(state, "name"), "Graph Name", "", "my-graph"),
        kit::field("PasswordField", &kit::slot(state, "token"), "API Token", "", "roam-graph-token-…"),
        kit::remark("", "This is a token of the graph, not your password. In Roam, open the graph, then Settings, Graph, API Tokens, New API Token. The access \"read & edit\" allows everything, \"read-only\" allows search, and \"append-only\" allows captures; encrypted graphs have only the last one.\nTo test the token, one line is added to the page \"Tezbar\" of the graph."),
    ];
    kit::finish(state, view, "Add Graph", kit::form(&[add], fields))
}

fn checked_graph(payload: &Value, state: &Value, known: &[Graph]) -> Result<Graph, String> {
    let (name, token) = (entered(payload, &kit::slot(state, "name")), entered(payload, &kit::slot(state, "token")));
    let reason = if name.is_empty() {
        "Enter the name of the graph"
    } else if name.contains('@') {
        "Enter the name of the graph, not your email address"
    } else if name.contains("://") {
        "Enter only the name of the graph, not its address"
    } else if !api::valid_name(&name) {
        "The name of a graph has only letters, digits, dashes and underscores"
    } else if known.iter().any(|graph| graph.name == name) {
        "This graph is already set up"
    } else if !token.starts_with("roam-graph-token-") || token.len() > 2000 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        "The token of a graph starts with \"roam-graph-token-\""
    } else {
        return Ok(Graph { name, token, read: true, append: true });
    };
    Err(reason.into())
}

fn log_line(what: &str) -> String {
    let now = Local::now();
    format!("{what} from Tezbar on {} at {}", stamp::daily_title(now.date_naive()), now.format("%H:%M"))
}

// ---- Reading ----

async fn all_view(state: &mut Value, payload: &Value, graphs: &[Graph]) -> Value {
    let query = kit::query(state).trim().to_owned();
    let hide = kit::checked(payload, "hideCodeBlocksInSearch");
    type Hits = Option<Result<Vec<Value>, String>>;
    let mut found: Vec<(usize, Hits)> = (0..graphs.len()).map(|at| (at, None)).collect();
    if query.chars().count() >= 2 {
        let mut searches = tokio::task::JoinSet::new();
        for (at, graph) in graphs.iter().cloned().enumerate() {
            let query = query.clone();
            searches.spawn(async move { (at, api::search(&graph, &query, hide).await) });
        }
        while let Some(done) = searches.join_next().await {
            if let Ok((at, result)) = done {
                found[at].1 = Some(result);
            }
        }
        // The graph with the most results comes first, one that failed comes last.
        found.sort_by_key(|(_, result)| std::cmp::Reverse(result.as_ref().and_then(|result| result.as_ref().ok()).map(Vec::len)));
    }
    let mut view = View::default();
    let mut rows = vec![];
    for (at, result) in found {
        let name = graphs[at].name.as_str();
        let (subtitle, facts) = match result {
            None => (String::new(), vec![]),
            Some(Err(reason)) => (reason, vec!["Failed".to_owned()]),
            Some(Ok(hits)) => {
                let (pages, more) = (hits.iter().filter(|hit| is_page(hit)).count(), if hits.len() >= 100 { "+" } else { "" });
                (String::new(), vec![kit::count(pages, "page"), kit::count(hits.len() - pages, "block") + more])
            }
        };
        let facts: Vec<&str> = facts.iter().map(String::as_str).collect();
        let search = view.act("Search Graph", "push", json!({"screen": "find", "graph": name, "q": query}));
        rows.push(kit::row(name, name, &subtitle, "MagnifyingGlass", &facts, &[search]));
    }
    let props = json!({"searchBarPlaceholder": "Select a graph, or type to search all of them"});
    kit::finish(state, view, "Search across Graphs", ui::node("List", props, rows))
}

fn block_row(view: &mut View, graph: &str, block: &Value, full: &Value, searched: &str, room: usize) -> Value {
    let look = view.act("Quick Look", "push", json!({"screen": "block", "graph": graph, "uid": uid(block)}));
    let title = kit::line(own_text(block));
    let page = is_page(block);
    let mut row = kit::row(uid(block), if title.is_empty() { "Empty Block" } else { &title }, "", if page { "Document" } else { "" }, &[if page { "Page" } else { "" }], &[look]);
    kit::aside(&mut row, &block_markdown(full, searched, room), vec![]);
    row
}

async fn find_view(state: &mut Value, payload: &Value, graph: &Graph) -> Value {
    let query = kit::query(state).trim().to_owned();
    let title = format!("Search Graph {}", graph.name);
    let mut view = View::default();
    if query.chars().count() < 2 {
        return kit::notice(state, view, "Type at Least Two Characters", "", &[]);
    }
    let hits = match api::search(graph, &query, kit::checked(payload, "hideCodeBlocksInSearch")).await {
        Ok(hits) if hits.is_empty() => return kit::notice(state, view, "Nothing Found", "", &[]),
        Ok(hits) => hits,
        Err(reason) => {
            let again = view.act("Try Again", "again", Value::Null);
            return kit::notice(state, view, "The Search Failed", &reason, &[again]);
        }
    };
    let uids: Vec<&str> = hits.iter().map(uid).collect();
    let full = api::blocks(graph, &uids).await;
    let mut rows = vec![];
    for hit in hits.iter().take(kit::MAX_ROWS) {
        let whole = match &full {
            Ok(full) => {
                // A block that belongs to no page any more is not shown.
                let whole = full.iter().find(|block| uid(block) == uid(hit));
                let Some(whole) = whole.filter(|block| is_page(block) || block[":block/_children"].is_array()) else { continue };
                whole
            }
            Err(_) => hit,
        };
        rows.push(block_row(&mut view, &graph.name, hit, whole, &query, kit::room(hits.len())));
    }
    if rows.is_empty() {
        return kit::notice(state, View::default(), "Nothing Found", "", &[]);
    }
    let props = json!({"searchBarPlaceholder": "Search pages and blocks", "isShowingDetail": true});
    let reply = kit::finish(state, view, &title, ui::node("List", props, rows));
    match full {
        Ok(_) => reply,
        Err(reason) => kit::warn(reply, &format!("The details could not be loaded. {reason}")),
    }
}

/// The page of one block. `first` are actions before those that every block has.
fn block_view(state: &mut Value, payload: &Value, graph: &str, block: &Value, another: bool) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    if another {
        actions.push(view.act("Another Random Block", "another", Value::Null));
    }
    actions.extend(open_actions(&mut view, payload, graph, uid(block)));
    let references = kit::list(&block[":block/_refs"]).len();
    if references > 0 {
        let screen = json!({"screen": "references", "graph": graph, "uid": uid(block), "q": ""});
        actions.push(view.act(&format!("Show Linked References ({references})"), "push", screen));
    }
    let time = |name: &str| kit::local_time(block[name].as_i64().unwrap_or(i64::MAX));
    let facts = kit::labels("Detail", &[
        ("Type", if is_page(block) { "Page" } else { "Block" }.into()),
        ("Linked References", references.to_string()),
        ("Edited", time(":edit/time")),
        ("Created", time(":create/time")),
    ]);
    let title = if another { "Random Note" } else { "Note" };
    kit::finish(state, view, title, kit::detail(&block_markdown(block, "", PREVIEW), facts, &actions))
}

async fn references_view(state: &mut Value, graph: &Graph) -> CoreResult {
    let screen = kit::top(state);
    let blocks = if screen["blocks"].is_array() {
        screen["blocks"].clone()
    } else {
        let mut blocks = api::references(graph, ui::text(&screen, "uid")).await?;
        blocks.truncate(500);
        kit::change_top(state, &json!({"blocks": blocks}));
        Value::Array(blocks)
    };
    let typed = kit::query(state).trim().to_owned();
    let query = if typed.chars().count() < 2 { "" } else { typed.as_str() };
    let shown: Vec<&Value> = kit::list(&blocks).iter().filter(|block| kit::matches(query, &[own_text(block)])).take(kit::MAX_ROWS).collect();
    let mut view = View::default();
    if shown.is_empty() {
        return Ok(kit::notice(state, view, "Nothing Found", "", &[]));
    }
    let rows = shown.iter().map(|block| block_row(&mut view, &graph.name, block, block, query, kit::room(shown.len()))).collect();
    let props = json!({"searchBarPlaceholder": "Filter the references", "isShowingDetail": true});
    Ok(kit::finish(state, view, "Linked References", ui::node("List", props, rows)))
}

async fn random_view(state: &mut Value, payload: &Value, graph: &Graph) -> Value {
    if !kit::top(state)["blocks"].is_array() {
        match api::random(graph).await {
            Ok(blocks) => kit::change_top(state, &json!({"blocks": blocks, "at": 0})),
            Err(reason) => {
                let mut view = View::default();
                let again = view.act("Try Again", "again", Value::Null);
                return kit::message(state, view, "No Random Note", &reason, &[again]);
            }
        }
    }
    let screen = kit::top(state);
    let at = screen["at"].as_u64().and_then(|at| usize::try_from(at).ok()).unwrap_or(0);
    match kit::list(&screen["blocks"]).get(at) {
        Some(block) => block_view(state, payload, &graph.name, block, true),
        None => kit::message(state, View::default(), "No Random Note", "This graph has no block that another one refers to.", &[]),
    }
}

/// Another place in a list, chosen by chance.
fn another(length: usize, now: usize) -> Result<usize, String> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    let others = length.saturating_sub(1).max(1);
    let step = usize::try_from(u32::from_le_bytes(bytes)).unwrap_or(0) % others + 1;
    Ok((now + step) % length.max(1))
}

// ---- Capturing ----

fn template_facts<'a>(template: &'a Value, instant: &str) -> [&'a str; 2] {
    let graph = ui::text(template, "graph");
    [if !instant.is_empty() && template["id"] == instant { "Instant Capture" } else { "" }, if graph.is_empty() { "All Graphs" } else { graph }]
}

fn target(template: &Value) -> &str {
    Some(ui::text(template, "page")).filter(|page| !page.is_empty()).unwrap_or(DAILY)
}

fn capture_view(state: &mut Value, graphs: &[Graph], templates: &Templates) -> Value {
    if graphs.is_empty() {
        return no_graph(state, "Add a Graph First", "Quick Capture needs a graph of Roam Research.");
    }
    if !graphs.iter().any(|graph| graph.append) {
        return no_graph(state, "No Graph Takes Captures", "Add a graph with a token that may edit or append.");
    }
    let mut view = View::default();
    let next = view.act("Continue", "continue", Value::Null);
    let (mut first, mut rows) = (vec![next], vec![]);
    if let Some((template, graph)) = templates.resolve(graphs) {
        let now = view.act("Capture with Defaults", "capture-now", Value::Null);
        first.push(now.clone());
        let title = format!("Capture to {} with the template \"{}\"", graph.name, ui::text(&template, "name"));
        rows.push(kit::row("now", &title, "", "Upload", &[], &[now]));
    }
    rows.insert(0, kit::row("next", "Continue after typing above", "Select a template and a graph", "ArrowRight", &[], &first));
    kit::finish(state, view, "Quick Capture", ui::node("List", json!({"searchBarPlaceholder": "Type what you want to capture"}), rows))
}

/// The templates that fit, for a text or for one graph.
fn choose_template(state: &mut Value, templates: &Templates) -> Value {
    let screen = kit::top(state);
    let (only, filled) = (ui::text(&screen, "graph"), !ui::text(&screen, "content").is_empty());
    let mut view = View::default();
    let mut rows = vec![];
    for template in fitting(templates, only) {
        let mut actions = vec![view.act("Select", "template", template.clone())];
        if filled {
            actions.push(view.act("Capture", "capture", template.clone()));
        }
        rows.push(kit::row(ui::text(&template, "id"), ui::text(&template, "name"), target(&template), "Document", &template_facts(&template, &templates.instant), &actions));
    }
    kit::finish(state, view, "Select Template", ui::node("List", json!({}), rows))
}

/// The templates that can be used with a graph; every one without a graph.
fn fitting(templates: &Templates, graph: &str) -> Vec<Value> {
    let mut all = templates.all();
    all.retain(|template| graph.is_empty() || ["", graph].contains(&ui::text(template, "graph")));
    if all.is_empty() { vec![notes::builtin()] } else { all }
}

fn choose_graph(state: &mut Value, graphs: &[Graph]) -> Value {
    let filled = !ui::text(&kit::top(state), "content").is_empty();
    let mut view = View::default();
    let mut rows = vec![];
    for graph in graphs.iter().filter(|graph| graph.append) {
        let mut actions = vec![view.act("Select", "form", graph.name.as_str())];
        if filled {
            actions.push(view.act("Capture", "capture-in", graph.name.as_str()));
        }
        rows.push(kit::row(&graph.name, &graph.name, "", "Folder", &[], &actions));
    }
    kit::finish(state, view, "Select Graph", ui::node("List", json!({}), rows))
}

/// The graph a template goes to, or `None` when the user has to choose.
fn graph_of(template: &Value, only: &str, graphs: &[Graph]) -> Result<Option<Graph>, String> {
    let wanted = Some(ui::text(template, "graph")).filter(|name| !name.is_empty()).unwrap_or(only);
    if !wanted.is_empty() {
        let graph = graphs.iter().find(|graph| graph.name == wanted).cloned();
        return graph.map(Some).ok_or_else(|| format!("The graph \"{wanted}\" is not set up here"));
    }
    let mut open = graphs.iter().filter(|graph| graph.append);
    let first = open.next().ok_or("No graph takes captures. Add one with a token that may edit or append.")?;
    Ok(if open.next().is_none() { Some(first.clone()) } else { None })
}

/// Goes on with a template: to its form, or first to the choice of a graph.
fn with_template(state: &mut Value, template: &Value, graphs: &[Graph], only: &str, content: &str) -> Result<(), String> {
    let screen = match graph_of(template, only, graphs)? {
        Some(graph) => json!({"screen": "capture-form", "graph": graph.name, "template": template, "content": content}),
        None => json!({"screen": "graph-for", "template": template, "content": content}),
    };
    kit::push(state, screen);
    Ok(())
}

/// What the pages of a graph add to a form.
struct Pages {
    known: Vec<(String, String)>,
    used: Vec<String>,
    problem: String,
}

impl Pages {
    async fn load(ctx: &ExtensionContext, graph: &Graph) -> Self {
        let used = api::used_pages(ctx, &graph.name).await;
        let (known, problem) = if graph.read {
            api::pages(ctx, graph).await.map_or_else(|reason| (vec![], reason), |known| (known, String::new()))
        } else {
            (vec![], String::new())
        };
        Pages { known, used, problem }
    }

    /// Titles to choose from: those of `first`, the ones used last, and the ones edited last.
    fn titles(&self, first: &[String]) -> Vec<String> {
        let recent = self.known.iter().take(OFFERED).map(|(_, title)| title.clone());
        notes::unique(first.iter().cloned().chain(self.used.iter().cloned()).chain(recent).collect())
    }
}

/// The fields for where a note goes. With the pages of the graph they can be picked, without them typed.
fn target_fields(state: &Value, template: &Value, pages: &Pages) -> Vec<Value> {
    let id = |name: &str| kit::slot(state, name);
    let (page, tags) = (ui::text(template, "page"), notes::tags(template, false, Local::now()));
    let mut fields = vec![];
    let picks = !pages.known.is_empty() || !pages.used.is_empty();
    if picks {
        let titles = pages.titles(&[page.to_owned()]);
        let mut options = vec![("", "Daily Notes Page (default)")];
        options.extend(titles.iter().map(|title| (title.as_str(), title.as_str())));
        fields.push(kit::choice(&id("page"), "Append to Page", page, &options));
    }
    let (label, hint) = if picks { ("Or Another Page", "Its name; it is created if it does not exist") } else { ("Page", "Empty for the Daily Notes Page") };
    fields.push(kit::field("TextField", &id("page-name"), label, if picks { "" } else { page }, hint));
    fields.push(kit::field("TextField", &id("nest"), "Nest under", ui::text(template, "nest"), "A parent block, if you want one"));
    if pages.known.is_empty() {
        fields.push(kit::field("TextField", &id("tag-names"), "Tags", &tags.join(", "), "Work, Personal"));
    } else {
        let titles: Vec<(String, String)> = pages.titles(&tags).into_iter().map(|title| (title.clone(), title)).collect();
        fields.push(kit::tags(&id("tags"), "Tags", &tags, &titles));
    }
    if !pages.problem.is_empty() {
        fields.push(kit::remark("Pages", &format!("The pages of the graph could not be loaded: {}", pages.problem)));
    }
    fields
}

/// What these fields hold, as a part of a template.
fn read_target(state: &Value, payload: &Value) -> Value {
    let id = |name: &str| kit::slot(state, name);
    let typed = entered_line(payload, &id("page-name"));
    let page = if typed.is_empty() { entered(payload, &id("page")) } else { typed };
    let mut tags = kit::picked(payload, &id("tags"));
    tags.extend(entered_line(payload, &id("tag-names")).split(',').map(|tag| tag.trim().to_owned()));
    json!({"page": page, "nest": entered_line(payload, &id("nest")), "tags": notes::unique(tags)})
}

/// The text of a template field, where spaces at the start of a line count.
fn entered_template(state: &Value, payload: &Value) -> String {
    ui::bounded(ui::text(&payload["formValues"], &kit::slot(state, "text")), 20_000).replace("\r\n", "\n").trim_end().to_owned()
}

async fn form_view(ctx: &ExtensionContext, state: &mut Value, payload: &Value, graph: &Graph) -> Value {
    if !graph.append {
        return no_graph(state, "This Graph Takes No Captures", "Its token may only read. Remove the graph and add it again with a token that may edit or append.");
    }
    let pages = Pages::load(ctx, graph).await;
    let number = kit::form_number(state);
    let screen = kit::top(state);
    let template = &screen["template"];
    let mut view = View::default();
    let mut actions = vec![view.send("Capture", "capture-form", number)];
    actions.extend(open_actions(&mut view, payload, &graph.name, ""));
    actions.push(view.act("View Date Formats", "open", DATES));
    actions.push(view.act("Manage Templates", "push", json!({"screen": "templates"})));
    let id = |name: &str| kit::slot(state, name);
    let mut fields = vec![
        kit::field("TextArea", &id("content"), "Content", ui::text(&screen, "content"), ""),
        kit::remark("", "The fields below count only for this note. The template itself is changed in Manage Capture Templates."),
    ];
    fields.extend(target_fields(state, template, &pages));
    fields.push(kit::checkbox(&id("today"), "Today", "Tag today's page when the note goes to another one", kit::checked(payload, "quickCaptureTagTodayDnp")));
    fields.push(kit::field("TextArea", &id("text"), "Content Template", ui::text(template, "text"), ""));
    fields.push(kit::remark("", HELP));
    kit::finish(state, view, &format!("Quick Capture to {}", graph.name), kit::form(&actions, fields))
}

/// Captures a text as a template says.
async fn capture(ctx: &ExtensionContext, graph: &Graph, content: &str, template: &Value, today: bool) -> Result<Outcome, String> {
    if !graph.append {
        return Err(format!("The token of the graph \"{}\" may not add notes", graph.name));
    }
    let of = |name: &str| ui::text(template, name).to_owned();
    let note = Note { content: content.to_owned(), template: of("text"), name: of("name"), page: of("page"), nest: of("nest"), tags: notes::tags(template, today, Local::now()) };
    let outcome = notes::capture(ctx, graph, note).await?;
    if outcome == Outcome::Sent && !of("page").is_empty() {
        // The list of used pages is a convenience; the note itself is delivered.
        let _ = api::use_page(ctx, &graph.name, &of("page")).await;
    }
    Ok(outcome)
}

/// What to tell about a capture, and whether it went well.
fn told(outcome: &Outcome, graph: &str, template: &Value) -> (String, bool) {
    match outcome {
        Outcome::Sent if ui::text(template, "page").is_empty() => (format!("Added to the daily note in {graph}"), true),
        Outcome::Sent => (format!("Appended to [[{}]] in {graph}", ui::text(template, "page")), true),
        Outcome::Waits(reason) => (format!("Saved to the outbox for {graph}. Send it later with Sync Outbox. {reason}"), false),
        Outcome::Unsure(reason) => (format!("Roam did not confirm the note, but may have it. Look into {graph} before you send it again from the Capture Outbox. {reason}"), false),
        Outcome::Refused(reason) => (format!("The note was not added. {reason}"), false),
    }
}

async fn capture_here(ctx: &ExtensionContext, state: &mut Value, payload: &Value, graph: &Graph, content: &str, template: &Value, today: bool) -> CoreResult {
    if content.is_empty() {
        return Err("Type what you want to capture first".into());
    }
    let outcome = capture(ctx, graph, content, template, today).await?;
    let (text, well) = told(&outcome, &graph.name, template);
    if !matches!(outcome, Outcome::Refused(_)) {
        // The note is in good hands. An empty first screen leaves nothing to send a second time.
        kit::home(state);
        if kit::top(state)["q"].is_string() {
            kit::change_top(state, &json!({"q": ""}));
        }
    }
    let reply = show(ctx, state, payload).await?;
    Ok(if well { kit::say(reply, &text) } else { kit::warn(reply, &text) })
}

// ---- Templates ----

fn templates_view(state: &mut Value, templates: &Templates, graphs: &[Graph]) -> Value {
    let mut view = View::default();
    let fresh = json!({"screen": "template", "template": {"id": "", "text": ui::text(&notes::builtin(), "text")}});
    let create = view.act("Create New Template", "push", fresh);
    let mut rows = vec![];
    for (at, template) in templates.saved.iter().enumerate() {
        let (id, name, graph) = (ui::text(template, "id"), ui::text(template, "name"), ui::text(template, "graph"));
        let instant = !templates.instant.is_empty() && id == templates.instant;
        let there = graph.is_empty() || graphs.iter().any(|known| known.name == graph);
        let mut actions = vec![view.act("Edit Template", "push", json!({"screen": "template", "template": template, "instant": instant}))];
        if instant {
            actions.push(view.act("Remove as Instant Capture Template", "instant", ""));
        } else if there && !graph.is_empty() {
            actions.push(view.act("Set as Instant Capture Template", "instant", id));
        }
        if at > 0 {
            actions.push(view.act("Move Up", "move-template", json!({"id": id, "down": false})));
        }
        if at + 1 < templates.saved.len() {
            actions.push(view.act("Move Down", "move-template", json!({"id": id, "down": true})));
        }
        actions.push(create.clone());
        actions.push(view.danger("Delete Template", "delete-template", json!({"id": id, "name": name})));
        let [mark, scope] = template_facts(template, &templates.instant);
        rows.push(kit::row(id, name, target(template), "Document", &[mark, scope, if there { "" } else { "Graph Not Found" }], &actions));
    }
    if rows.is_empty() {
        let template = notes::builtin();
        rows.push(kit::row(notes::BUILTIN, ui::text(&template, "name"), DAILY, "Document", &["All Graphs", "Built-in"], std::slice::from_ref(&create)));
    }
    rows.push(kit::row("+create", "Create New Template", "", "Plus", &[], &[create]));
    kit::finish(state, view, "Capture Templates", ui::node("List", json!({}), rows))
}

async fn template_view(ctx: &ExtensionContext, state: &mut Value, graphs: &[Graph]) -> Value {
    let number = kit::form_number(state);
    let screen = kit::top(state);
    let template = &screen["template"];
    let (id, name) = (ui::text(template, "id"), ui::text(template, "graph"));
    let graph = graphs.iter().find(|graph| graph.name == name);
    let pages = match graph {
        Some(graph) => Pages::load(ctx, graph).await,
        None => Pages { known: vec![], used: vec![], problem: String::new() },
    };
    let mut view = View::default();
    let mut actions = vec![view.send(if id.is_empty() { "Create Template" } else { "Save Template" }, "save-template", number)];
    if id == notes::BUILTIN {
        actions.push(view.act("Reset to Default", "reset-template", number));
    } else if graphs.iter().any(|graph| graph.append) {
        actions.push(view.send("Change Scope", "scope", number));
    }
    actions.push(view.act("View Date Formats", "open", DATES));
    let slot = |name: &str| kit::slot(state, name);
    let mut fields = vec![
        kit::field("TextField", &slot("name"), "Template Name", ui::text(template, "name"), "Daily Capture"),
        kit::remark("Scope", if name.is_empty() { "All Graphs" } else { name }),
    ];
    if graph.is_some() {
        fields.push(kit::checkbox(&slot("instant"), "Instant Capture", "Use this template for Instant Capture", screen["instant"] == true));
    }
    fields.extend(target_fields(state, template, &pages));
    fields.push(kit::field("TextArea", &slot("text"), "Content Template", ui::text(template, "text"), ""));
    fields.push(kit::remark("", HELP));
    let title = if id.is_empty() { "New Capture Template".into() } else { format!("Edit \"{}\"", ui::text(template, "name")) };
    kit::finish(state, view, &title, kit::form(&actions, fields))
}

/// The template as it stands in the form.
fn drafted(state: &Value, payload: &Value) -> Value {
    let screen = kit::top(state);
    let of = |name: &str| ui::text(&screen["template"], name).to_owned();
    let target = read_target(state, payload);
    json!({
        "id": of("id"), "graph": of("graph"), "name": entered_line(payload, &kit::slot(state, "name")),
        "page": target["page"], "nest": target["nest"], "tags": target["tags"], "text": entered_template(state, payload),
    })
}

async fn save_template(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> Result<String, String> {
    let mut template = drafted(state, payload);
    let name = ui::text(&template, "name").to_owned();
    if name.is_empty() || ui::text(&template, "text").trim().is_empty() {
        return Err(if name.is_empty() { "Enter a name for the template" } else { "Enter a content template" }.into());
    }
    let fresh = ui::text(&template, "id").is_empty();
    if let Some(template) = template.as_object_mut().filter(|_| fresh) {
        template.insert("id".into(), json!(kit::new_id()?));
    }
    let id = ui::text(&template, "id").to_owned();
    let taken = |other: &Value| other["id"] != id.as_str() && ui::text(other, "name").to_lowercase() == name.to_lowercase();
    if Templates::load(ctx, payload).await?.saved.iter().any(taken) {
        return Err("Another template has this name".into());
    }
    let instant = !ui::text(&template, "graph").is_empty() && payload["formValues"][kit::slot(state, "instant").as_str()] == true;
    store_template(ctx, template, Some(instant)).await?;
    kit::pop(state);
    Ok(if fresh { format!("Created \"{name}\"") } else { format!("Updated \"{name}\"") })
}

async fn store_template(ctx: &ExtensionContext, template: Value, instant: Option<bool>) -> Result<(), String> {
    let change = move |saved: &mut Vec<Value>, chosen: &mut String| {
        let id = ui::text(&template, "id").to_owned();
        match instant {
            Some(true) => chosen.clone_from(&id),
            Some(false) if *chosen == id => chosen.clear(),
            _ => {}
        }
        match saved.iter_mut().find(|old| old["id"] == id.as_str()) {
            Some(old) => *old = template,
            None => saved.push(template),
        }
    };
    notes::change(ctx, change).await
}

// ---- Quicklinks ----

const OTHER: &str = "+other";

async fn quicklink_view(ctx: &ExtensionContext, state: &mut Value, payload: &Value, graphs: &[Graph]) -> Value {
    let screen = kit::top(state);
    let name = screen["graph"].as_str().or(graphs.first().map(|graph| graph.name.as_str())).unwrap_or(OTHER).to_owned();
    kit::change_top(state, &json!({"graph": name}));
    let number = kit::form_number(state);
    let mut view = View::default();
    let mut actions = vec![view.send("Create Graph Quicklink", "quicklink", number)];
    if !graphs.is_empty() {
        actions.push(view.act("Use Another Graph", "push", json!({"screen": "quicklink-graphs"})));
    }
    let id = |name: &str| kit::slot(state, name);
    let mut fields = vec![];
    let graph = graphs.iter().find(|graph| graph.name == name);
    match graph {
        Some(graph) => fields.push(kit::remark("Graph", &graph.name)),
        None => fields.push(kit::field("TextField", &id("name"), "Graph Name", "", "my-graph")),
    }
    let place = kit::preference(payload, "openIn");
    fields.push(kit::choice(&id("place"), "Open In", if place.is_empty() { "web" } else { &place }, &[("web", "Default Browser"), ("desktop-app", "Roam Desktop App")]));
    if let Some(graph) = graph.filter(|graph| graph.read) {
        let pages = Pages::load(ctx, graph).await;
        if pages.problem.is_empty() {
            let mut options = vec![("", "Daily Notes Page (default)")];
            options.extend(pages.known.iter().take(OFFERED).map(|(uid, title)| (uid.as_str(), title.as_str())));
            fields.push(kit::choice(&id("page"), "Page", "", &options));
            fields.push(kit::field("TextField", &id("page-name"), "Or Another Page", "", "Its exact name"));
        } else {
            fields.push(kit::remark("Pages", &format!("The pages of the graph could not be loaded: {}", pages.problem)));
        }
    }
    kit::finish(state, view, "Create Graph Quicklink", kit::form(&actions, fields))
}

/// The name and the address of the quicklink in the form.
async fn quicklink(ctx: &ExtensionContext, state: &Value, payload: &Value) -> Result<(String, String), String> {
    let id = |name: &str| kit::slot(state, name);
    let mut graph = ui::text(&kit::top(state), "graph").to_owned();
    let (mut page, typed) = (entered(payload, &id("page")), entered_line(payload, &id("page-name")));
    let mut title = String::new();
    if graph == OTHER {
        graph = entered(payload, &id("name"));
        if !api::valid_name(&graph) {
            return Err("Enter the name of the graph. It has only letters, digits, dashes and underscores.".into());
        }
    } else if !page.is_empty() || !typed.is_empty() {
        let pages = api::pages(ctx, &api::graph(ctx, &graph).await?).await?;
        let wanted = |(uid, title): &&(String, String)| if typed.is_empty() { *uid == page } else { title.to_lowercase() == typed.to_lowercase() };
        let found = pages.iter().find(wanted).ok_or_else(|| format!("The graph has no page called \"{typed}\""))?;
        (page, title) = found.clone();
    }
    let suffix = if title.is_empty() { String::new() } else { format!("'s page \"{}\"", kit::clip(&kit::line(&title), 100)) };
    let app = entered(payload, &id("place")) == "desktop-app";
    Ok((kit::clip(&format!("Open Roam Graph \"{graph}\"{suffix}"), 200), address(&graph, &page, app)))
}

// ---- The outbox ----

const STATES: [(&str, &str, &str); 4] = [("pending", "Pending", "Clock"), ("unsure", "Not Confirmed", "Warning"), ("failed", "Failed", "XMark"), ("synced", "Synced", "Checkmark")];

fn place(note: &Value) -> String {
    let daily = ui::text(&note["page"], "daily-note-page");
    match chrono::NaiveDate::parse_from_str(daily, "%m-%d-%Y") {
        Ok(day) => stamp::daily_title(day),
        Err(_) => note["page"].as_str().unwrap_or(daily).to_owned(),
    }
}

fn outbox_view(state: &mut Value, notes: &[Value]) -> Value {
    let filter = Some(ui::text(&kit::top(state), "filter").to_owned()).filter(|filter| !filter.is_empty()).unwrap_or("all".into());
    let mut view = View::default();
    let mut options = vec![("all", "All")];
    options.extend(STATES.iter().map(|(value, title, _)| (*value, *title)));
    let menu = kit::menu(&mut view, "Filter by Status", &filter, "filter", &options);
    let all = [view.act("Retry All Pending", "retry-all", Value::Null), view.danger("Clear Synced History", "clear", Value::Null)];
    let (mut sections, mut left) = (vec![], kit::MAX_ROWS);
    for (status, label, icon) in STATES.iter().filter(|(status, ..)| filter == "all" || filter == *status) {
        let rows: Vec<&Value> = notes.iter().filter(|note| note["status"] == *status).collect();
        let mut shown = vec![];
        for note in rows.iter().take(left) {
            let (id, content) = (ui::text(note, "id"), ui::text(note, "content"));
            let mut actions = vec![];
            if *status != "synced" {
                actions.push(view.act("Retry", "retry", id));
            }
            actions.push(view.act("Copy Content", "copy-note", id));
            actions.push(view.danger("Delete", "delete-note", id));
            actions.extend(all.iter().cloned());
            let time = |name: &str| kit::local_time(note[name].as_i64().unwrap_or(i64::MAX));
            let mut row = kit::row(id, &kit::clip(&kit::line(content), 80), "", icon, &[&time("created")], &actions);
            let mut path = vec![ui::text(note, "graph").to_owned(), place(note), ui::text(note, "nest").to_owned()];
            path.retain(|step| !step.is_empty());
            let path: Vec<String> = path.iter().map(|step| format!("**{}**", ui::escape_markdown(&kit::line(step)))).collect();
            let markdown = format!("{}\n\n---\n\n{}", path.join("  >  "), kit::code_block(&kit::clip(ui::text(note, "text"), 3000)));
            let retries = note["retries"].as_i64().filter(|number| *number > 0).map(|number| number.to_string()).unwrap_or_default();
            let facts = kit::labels(kit::ASIDE, &[
                ("Status", (*label).to_owned()),
                ("Captured", time("created")),
                ("Last Updated", time("updated")),
                ("Template", ui::text(note, "template").to_owned()),
                ("Retries", retries),
                ("Error", ui::text(note, "error").to_owned()),
            ]);
            kit::aside(&mut row, &markdown, facts);
            shown.push(row);
        }
        left -= shown.len();
        if !shown.is_empty() {
            sections.push(ui::node("List.Section", json!({"title": label, "subtitle": rows.len().to_string()}), shown));
        }
    }
    if sections.is_empty() {
        let text = if filter == "all" { "Notes appear here after a capture." } else { "Try another filter." };
        sections.push(ui::empty("List.EmptyView", "No Captures", text, &[]));
    }
    let mut root = ui::node("List", json!({"isShowingDetail": true}), sections);
    root["props"]["searchBarAccessory"] = menu;
    kit::finish(state, view, "Capture Outbox", root)
}

/// Sends one note again. Where the first try got no answer, the graph is asked first, and then the user.
async fn retry(ctx: &ExtensionContext, id: &str) -> Result<Option<(String, bool)>, String> {
    let all = notes::outbox(ctx).await?;
    let note = all.iter().find(|note| note["id"] == id).ok_or("This note is not in the outbox any more")?;
    let graph = api::graph(ctx, ui::text(note, "graph")).await?;
    if note["status"] == "unsure" {
        if notes::arrived(ctx, &graph, note).await {
            return Ok(Some(("The note is already in Roam".into(), true)));
        }
        let text = "Roam did not answer when this note was sent, but may have saved it. Look into the graph first: sending it again can add it twice.";
        if !kit::confirm(ctx, "Send this note again?", text, "Send Again").await? {
            return Ok(None);
        }
    }
    let outcome = notes::retry(ctx, &graph, note).await?;
    Ok(Some(told(&outcome, &graph.name, &json!({"page": note["page"].as_str().unwrap_or_default()}))))
}

// ---- Commands ----

fn root(command: &str) -> Value {
    match command {
        "random" => json!({"screen": "random-graphs"}),
        "search" => json!({"screen": "search", "q": ""}),
        "new-graph" => json!({"screen": "add"}),
        "quick-capture" => json!({"screen": "capture", "q": ""}),
        "manage-templates" => json!({"screen": "templates"}),
        "create-graph-quicklink" => json!({"screen": "quicklink"}),
        "outbox-view" => json!({"screen": "outbox"}),
        _ => json!({"screen": "graphs"}),
    }
}

async fn show(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    let screen = kit::top(state);
    let graphs = api::graphs(ctx).await?;
    let named = || api::graph(ctx, ui::text(&screen, "graph"));
    let readable: Vec<Graph> = graphs.iter().filter(|graph| graph.read).cloned().collect();
    Ok(match ui::text(&screen, "screen") {
        "graph" => graph_view(state, &named().await?),
        "guide" => page_view(state, "Getting Started", GUIDE),
        "welcome" => page_view(state, "Getting Started", &welcome(&named().await?)),
        "add" => add_view(state),
        "search" | "random-graphs" if readable.is_empty() => {
            let title = if graphs.is_empty() { "Add a Graph First" } else { "No Graph Can Be Read" };
            no_graph(state, title, "Add a graph with a token that may read.")
        }
        "search" if readable.len() == 1 => find_view(state, payload, &readable[0]).await,
        "search" => all_view(state, payload, &readable).await,
        "find" => find_view(state, payload, &named().await?).await,
        "block" => {
            let blocks = api::blocks(&named().await?, &[ui::text(&screen, "uid")]).await?;
            let block = blocks.first().ok_or("This block is not in the graph any more")?;
            block_view(state, payload, ui::text(&screen, "graph"), block, false)
        }
        "references" => references_view(state, &named().await?).await?,
        "random-graphs" if readable.len() == 1 => random_view(state, payload, &readable[0]).await,
        "random-graphs" => {
            let mut view = View::default();
            let names: Vec<&str> = readable.iter().map(|graph| graph.name.as_str()).collect();
            let rows = choice_rows(&mut view, &names, "Random Block", "random");
            kit::finish(state, view, "Random Note", ui::node("List", json!({}), rows))
        }
        "random" => random_view(state, payload, &named().await?).await,
        "capture" => capture_view(state, &graphs, &Templates::load(ctx, payload).await?),
        "templates-for" => {
            let templates = Templates::load(ctx, payload).await?;
            let only = ui::text(&screen, "graph");
            match fitting(&templates, only).as_slice() {
                // One template leaves nothing to choose, so its form takes the place of the list.
                [template] if !only.is_empty() => {
                    kit::change_top(state, &json!({"screen": "capture-form", "template": template}));
                    form_view(ctx, state, payload, &named().await?).await
                }
                _ => choose_template(state, &templates),
            }
        }
        "graph-for" => choose_graph(state, &graphs),
        "capture-form" => form_view(ctx, state, payload, &named().await?).await,
        "templates" => templates_view(state, &Templates::load(ctx, payload).await?, &graphs),
        "template" => template_view(ctx, state, &graphs).await,
        "scope" => {
            let mut view = View::default();
            let mut rows = vec![kit::row("+all", "All Graphs", "", "Globe", &[], &[view.act("Select", "set-scope", "")])];
            let names: Vec<&str> = graphs.iter().filter(|graph| graph.append).map(|graph| graph.name.as_str()).collect();
            rows.extend(choice_rows(&mut view, &names, "Select", "set-scope"));
            kit::finish(state, view, "Scope of the Template", ui::node("List", json!({}), rows))
        }
        "quicklink" => quicklink_view(ctx, state, payload, &graphs).await,
        "quicklink-graphs" => {
            let mut view = View::default();
            let names: Vec<&str> = graphs.iter().map(|graph| graph.name.as_str()).collect();
            let mut rows = choice_rows(&mut view, &names, "Select", "quicklink-graph");
            rows.push(kit::row(OTHER, "Another Graph", "Type its name", "Plus", &[], &[view.act("Select", "quicklink-graph", OTHER)]));
            kit::finish(state, view, "Select Graph", ui::node("List", json!({}), rows))
        }
        "outbox" => outbox_view(state, &notes::outbox(ctx).await?),
        _ => graphs_view(state, &graphs),
    })
}

/// Captures the text of the command without a view.
async fn instant(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let content = ui::bounded(ui::text(&payload["argumentValues"], "text"), kit::MAX_TEXT);
    if content.trim().is_empty() {
        return Err("There is nothing to capture. Type a text first.".into());
    }
    let resolved = Templates::load(ctx, payload).await?.resolve(&api::graphs(ctx).await?);
    let (template, graph) = resolved.ok_or("No template is set for Instant Capture. In Manage Capture Templates, mark a template that belongs to one graph.")?;
    let outcome = capture(ctx, &graph, &content, &template, kit::checked(payload, "quickCaptureTagTodayDnp")).await?;
    let (text, well) = told(&outcome, &graph.name, &template);
    if well { Ok(sdk::no_view(&text)) } else { Err(text) }
}

async fn sync(ctx: &ExtensionContext) -> CoreResult {
    let tally = notes::sync(ctx, &api::graphs(ctx).await?).await?;
    let mut parts = vec![];
    for (number, what) in [(tally.synced, "sent"), (tally.pending, "still waiting"), (tally.failed, "not delivered, see the Capture Outbox")] {
        if number > 0 {
            parts.push(format!("{} {what}", kit::count(number, "note")));
        }
    }
    Ok(sdk::no_view(&if parts.is_empty() { "Nothing is waiting in the outbox".to_owned() } else { parts.join(", ") }))
}

/// Does what an action asks for. The answer is a notice for the screen that is shown next.
async fn act(ctx: &ExtensionContext, state: &mut Value, payload: &Value, verb: &str, data: &Value) -> Result<Option<(String, bool)>, String> {
    let name = data.as_str().unwrap_or_default();
    let done = |text: &str| Ok(Some((text.to_owned(), true)));
    match verb {
        "home" => kit::home(state),
        "add" => {
            let mut graph = checked_graph(payload, state, &api::graphs(ctx).await?)?;
            api::detect(&mut graph, &log_line("Graph connected")).await?;
            if !graph.read && !graph.append {
                return Err(format!("{NO_ACCESS} The name of the graph may also be wrong."));
            }
            api::save_graph(ctx, &graph).await?;
            kit::renew(state);
            kit::push(state, json!({"screen": "welcome", "graph": graph.name}));
        }
        "move-graph" => api::move_graph(ctx, ui::text(data, "graph"), data["down"] == true).await?,
        "recheck" => {
            let mut graph = api::graph(ctx, name).await?;
            api::detect(&mut graph, &log_line("Permissions checked")).await?;
            api::save_graph(ctx, &graph).await?;
            api::forget_pages(ctx, name).await?;
            kit::home(state);
            let good = graph.read || graph.append;
            return Ok(Some((if good { format!("{name}: {}", rights(&graph)) } else { NO_ACCESS.into() }, good)));
        }
        "remove-graph" => {
            if !kit::confirm(ctx, "Remove this graph from Tezbar?", &format!("The graph \"{name}\" itself stays in Roam."), "Remove").await? {
                return Ok(None);
            }
            api::remove_graph(ctx, name).await?;
            kit::home(state);
            return done("Graph removed");
        }
        "random" => kit::push(state, json!({"screen": "random", "graph": name})),
        "another" => {
            let screen = kit::top(state);
            let now = screen["at"].as_u64().and_then(|at| usize::try_from(at).ok()).unwrap_or(0);
            kit::change_top(state, &json!({"at": another(kit::list(&screen["blocks"]).len(), now)?}));
        }
        "continue" => {
            let content = kit::query(state).trim().to_owned();
            if content.is_empty() {
                return Err("Type what you want to capture first".into());
            }
            let all = Templates::load(ctx, payload).await?.all();
            match all.as_slice() {
                [template] => with_template(state, template, &api::graphs(ctx).await?, "", &content)?,
                _ => kit::push(state, json!({"screen": "templates-for", "graph": "", "content": content})),
            }
        }
        "template" => {
            let screen = kit::top(state);
            with_template(state, data, &api::graphs(ctx).await?, ui::text(&screen, "graph"), ui::text(&screen, "content"))?;
        }
        "form" => {
            let screen = kit::top(state);
            kit::push(state, json!({"screen": "capture-form", "graph": name, "template": screen["template"], "content": screen["content"]}));
        }
        "save-template" => return save_template(ctx, state, payload).await.map(|text| Some((text, true))),
        "reset-template" => {
            store_template(ctx, notes::builtin(), None).await?;
            kit::pop(state);
            return done("The template is back to its default");
        }
        "scope" => {
            let instant = payload["formValues"][kit::slot(state, "instant").as_str()] == true;
            kit::change_top(state, &json!({"template": drafted(state, payload), "instant": instant, "form": null}));
            kit::push(state, json!({"screen": "scope"}));
        }
        "set-scope" => {
            kit::pop(state);
            let mut template = kit::top(state)["template"].clone();
            if let Some(template) = template.as_object_mut().filter(|template| template["graph"] != name) {
                // Pages and tags belong to the graph they were chosen in.
                template.extend([("graph".to_owned(), json!(name)), ("page".to_owned(), json!("")), ("tags".to_owned(), json!([]))]);
            }
            kit::change_top(state, &json!({"template": template}));
        }
        "instant" => {
            let id = name.to_owned();
            notes::change(ctx, move |_, instant| *instant = id).await?;
            return done(if name.is_empty() { "Instant Capture has no template now" } else { "Instant Capture uses this template" });
        }
        "move-template" => {
            let (id, down) = (ui::text(data, "id").to_owned(), data["down"] == true);
            notes::change(ctx, move |saved, _| api::shift(saved, |row| row["id"] == id.as_str(), down)).await?;
        }
        "delete-template" => {
            if !kit::confirm(ctx, "Delete this template?", ui::text(data, "name"), "Delete").await? {
                return Ok(None);
            }
            let id = ui::text(data, "id").to_owned();
            let delete = move |saved: &mut Vec<Value>, instant: &mut String| {
                saved.retain(|row| row["id"] != id.as_str());
                if *instant == id {
                    instant.clear();
                }
            };
            notes::change(ctx, delete).await?;
            return done("Template deleted");
        }
        "quicklink-graph" => {
            kit::pop(state);
            kit::change_top(state, &json!({"graph": name, "form": null}));
        }
        "quicklink" => {
            let (name, link) = quicklink(ctx, state, payload).await?;
            let reply = ctx.host("host.quicklinks.create", json!({"name": name, "link": link})).await?;
            return if reply["status"] == "created" { done("Quicklink created") } else { Ok(None) };
        }
        "filter" => kit::change_top(state, &json!({"filter": kit::chosen(payload)})),
        "retry" => return retry(ctx, name).await,
        "retry-all" => {
            let tally = notes::sync(ctx, &api::graphs(ctx).await?).await?;
            return Ok(Some((format!("{} sent, {} waiting, {} not delivered", tally.synced, tally.pending, tally.failed), tally.pending + tally.failed == 0)));
        }
        "delete-note" => {
            if !kit::confirm(ctx, "Delete this note from the outbox?", "What is already in Roam stays there.", "Delete").await? {
                return Ok(None);
            }
            let id = name.to_owned();
            notes::change_outbox(ctx, move |notes| notes.retain(|note| note["id"] != id.as_str())).await?;
            return done("Deleted");
        }
        "clear" => {
            if !kit::confirm(ctx, "Clear the synced history?", "The notes in Roam stay there.", "Clear").await? {
                return Ok(None);
            }
            notes::change_outbox(ctx, |notes| notes.retain(|note| note["status"] != "synced")).await?;
            return done("Cleared the synced history");
        }
        _ => {}
    }
    Ok(None)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(command, "instant-capture-default-graph" | "outbox-retry") {
        return match op {
            "extension:run-command" if command == "outbox-retry" => sync(ctx).await,
            "extension:run-command" => instant(ctx, payload).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    let (verb, data) = match kit::step(ctx, op, payload, state, root(command)).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, state, payload).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let screen = kit::top(state);
    let (content, today) = (ui::text(&screen, "content"), kit::checked(payload, "quickCaptureTagTodayDnp"));
    match verb.as_str() {
        "app" => return kit::launch(ctx, data.as_str().unwrap_or_default(), "Tezbar could not open the Roam app").await,
        "copy-note" => {
            let all = notes::outbox(ctx).await?;
            let note = all.iter().find(|note| note["id"] == data).ok_or("This note is not in the outbox any more")?;
            return ui::copy_text(ctx, ui::text(note, "content"), "Copied").await;
        }
        "capture-now" => {
            let resolved = Templates::load(ctx, payload).await?.resolve(&api::graphs(ctx).await?);
            let (template, graph) = resolved.ok_or("No template is set for Instant Capture")?;
            let content = kit::query(state).trim().to_owned();
            return capture_here(ctx, state, payload, &graph, &content, &template, today).await;
        }
        "capture" => match graph_of(&data, ui::text(&screen, "graph"), &api::graphs(ctx).await?)? {
            Some(graph) => return capture_here(ctx, state, payload, &graph, content, &data, today).await,
            None => kit::push(state, json!({"screen": "graph-for", "template": data, "content": content})),
        },
        "capture-in" => {
            let graph = api::graph(ctx, data.as_str().unwrap_or_default()).await?;
            return capture_here(ctx, state, payload, &graph, content, &screen["template"], today).await;
        }
        "capture-form" => {
            let graph = api::graph(ctx, ui::text(&screen, "graph")).await?;
            let mut template = drafted(state, payload);
            if let Some(template) = template.as_object_mut() {
                template.insert("name".into(), screen["template"]["name"].clone());
            }
            let today = payload["formValues"][kit::slot(state, "today").as_str()] == true;
            let content = entered(payload, &kit::slot(state, "content"));
            return capture_here(ctx, state, payload, &graph, &content, &template, today).await;
        }
        _ => {}
    }
    let told = act(ctx, state, payload, &verb, &data).await?;
    let reply = show(ctx, state, payload).await?;
    Ok(match told {
        Some((text, true)) => kit::say(reply, &text),
        Some((text, false)) => kit::warn(reply, &text),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_words_are_marked() {
        assert_eq!(find_word("Привет, Мир", "мир"), Some((14, 20)));
        assert_eq!((find_word("abc", "x"), find_word("abc", ""), find_word("aab", "ab")), (None, None, Some((1, 3))));
        let block = json!({":block/uid": "b", ":block/string": "See ((r1)) and Tea", ":block/refs": [{":block/uid": "r1", ":block/string": "the pot"}],
            ":block/_children": [{":block/string": "Drinks", ":block/_children": [{":node/title": "Kitchen"}]}]});
        assert_eq!(block_markdown(&block, "tea", 5000), "Kitchen  >  Drinks\n\n---\n\nSee ((the pot)) and ***Tea***");
    }

    #[test]
    fn blocks_of_every_kind_are_shown() {
        assert_eq!(block_markdown(&json!({":node/title": "Tea"}), "", 5000), "Page: [[Tea]]");
        let code = block_markdown(&json!({":block/string": "```rust\nlet a = 1;```"}), "let", 5000);
        assert!(code.ends_with("```\nrust\nlet a = 1;\n```"), "{code}");
        assert!(block_markdown(&json!({":block/string": "{{[[TODO]]}} call"}), "", 5000).ends_with("- [ ] call"));
        let long = block_markdown(&json!({":block/string": "я".repeat(9000)}), "", 100);
        assert!(long.contains("The text is longer") && long.chars().count() < 200);
        assert_eq!(block_markdown(&Value::Null, "", 5), "\n\n---\n\n");
    }

    #[test]
    fn addresses_lead_to_a_graph_or_a_page() {
        assert_eq!(address("g", "", false), "https://roamresearch.com/#/app/g");
        assert_eq!(address("g", "08-01-2026", true), "roam://#/app/g/page/08-01-2026");
        assert_eq!(address("g", "a/b", false), "https://roamresearch.com/#/app/g/page/a%2Fb");
    }

    #[test]
    fn another_block_is_never_the_same() {
        for now in 0..5 {
            let next = another(5, now).unwrap();
            assert!(next < 5 && next != now);
        }
        assert_eq!((another(1, 0).unwrap(), another(0, 0).unwrap()), (0, 0));
    }

    #[test]
    fn days_in_the_outbox_have_the_name_of_their_page() {
        assert_eq!(place(&json!({"page": {"daily-note-page": "08-01-2026"}})), "August 1st, 2026");
        assert_eq!(place(&json!({"page": "Ideas"})), "Ideas");
        assert_eq!(place(&Value::Null), "");
    }
}
