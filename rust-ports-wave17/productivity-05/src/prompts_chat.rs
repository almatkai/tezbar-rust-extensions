//! Prompts.chat: the community's library of prompts. It is loaded as a whole once and then works
//! without a network.
use crate::{
    kit::{self, Panel, Step, View, ASIDE},
    task::{self, Phase},
};
use library::{Library, Prompt};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod library;
mod run;

const STANDARD: &str = "https://prompts.chat";
const KINDS: [(&str, &str); 7] = [
    ("TEXT", "Text"),
    ("IMAGE", "Image"),
    ("VIDEO", "Video"),
    ("AUDIO", "Audio"),
    ("SKILL", "Skill"),
    ("TASTE", "Taste"),
    ("STRUCTURED", "Structured"),
];
/// The most text a page shows. Copying and running use all of it.
const MOST_SHOWN: usize = 60_000;
/// The most rows a list grows to; the app takes views of up to 2 MB.
const MOST_ROWS: usize = 500;

/// The address of the site from the settings.
fn base(payload: &Value) -> Result<String, String> {
    let given = kit::preference(payload, "baseUrl");
    let given = if given.is_empty() { STANDARD } else { &given };
    let link = web::safe_link(given).filter(|link| !link.contains(['?', '#']));
    link.map(|link| link.trim_end_matches('/').to_owned()).ok_or_else(|| "The Base URL in the extension settings is not a web address".into())
}

fn page(library: &Library, prompt: &Prompt) -> String {
    format!("{}/{}/{}", library.base, sdk::encode_component(&prompt.author), sdk::encode_component(&prompt.slug))
}

fn kind(prompt: &Prompt) -> &str {
    KINDS.iter().find(|(id, _)| *id == prompt.kind).map_or(prompt.kind.as_str(), |(_, title)| title)
}

// ---- Loading ----

/// Starts loading, unless it runs already.
fn download(ctx: &ExtensionContext, payload: &Value) -> Result<(), String> {
    let base = base(payload)?;
    task::start(ctx, payload, |ctx, run| async move {
        let count = library::load(&ctx, &base).await?;
        run.change(|now| now.text = format!("{count} prompts are ready"));
        Ok(())
    })
    .map(|_| ())
}

/// The screen while there is nothing to show yet.
fn no_library(state: &mut Value, phase: Option<&Phase>) -> Value {
    let mut view = View::default();
    match phase {
        Some(Phase::Working) => {
            let actions = [view.act("Cancel", "stop", Value::Null)];
            let mut reply = kit::notice(state, view, "Loading Prompts", "The whole library is loaded once. This can take a minute.", &actions);
            if let Some(props) = reply["root"]["props"].as_object_mut() {
                props.insert("isLoading".into(), json!(true));
            }
            reply
        }
        Some(Phase::Failed(fault)) => {
            let actions = [view.act("Try Again", "download", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            kit::notice(state, view, "The Prompts Could Not Be Loaded", &fault.text, &actions)
        }
        _ => {
            let actions = [view.act("Download All Prompts", "download", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            kit::notice(state, view, "No Prompts Yet", "Download the library once, about 25 MB. Then it works offline.", &actions)
        }
    }
}

fn status(state: &mut Value, base: &str, library: Option<&Library>, phase: Option<&Phase>) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    let (now, busy) = match phase {
        Some(Phase::Working) => {
            actions.push(view.act("Cancel", "stop", Value::Null));
            ("The prompts are being loaded. This can take a minute.".to_owned(), true)
        }
        Some(Phase::Failed(fault)) => (format!("**The prompts could not be loaded.** {}", ui::escape_markdown(&fault.text)), false),
        _ if library.is_some() => ("The prompts are on this computer. Search and browse them without a network.".into(), false),
        _ => ("Download the library once, about 25 MB. Then all commands work without a network.".into(), false),
    };
    if !busy {
        actions.push(view.act(if library.is_some() { "Download Again" } else { "Download All Prompts" }, "download", Value::Null));
    }
    if library.is_some() && !busy {
        actions.push(view.danger("Clear Cache", "clear", Value::Null));
    }
    actions.push(view.act("Open Website", "open", base));
    let count = library.map_or(0, |library| library.prompts.len());
    let loaded = library.map_or_else(|| "Never".into(), |library| kit::local_time(library.loaded));
    let facts = [("Prompts", count.to_string()), ("Last Download", loaded), ("Source", base.to_owned())];
    let mut root = kit::detail(&format!("# Prompt Library\n\n{now}"), kit::labels("Detail", &facts), &actions);
    if let Some(props) = root["props"].as_object_mut() {
        props.insert("isLoading".into(), json!(busy));
    }
    kit::finish(state, view, "Download Prompts", root)
}

// ---- Lists ----

fn prompt_actions(view: &mut View, library: &Library, prompt: &Prompt) -> Vec<String> {
    let (id, link) = (prompt.id.as_str(), page(library, prompt));
    vec![
        view.act("Run Prompt", "run", id),
        view.act("Copy Prompt", "copy-prompt", id),
        view.act("Open in Browser", "open", link.as_str()),
        view.act("Copy URL", "copy", link),
    ]
}

fn row(view: &mut View, library: &Library, prompt: &Prompt, room: usize) -> Value {
    let mut actions = prompt_actions(view, library, prompt);
    actions.insert(1, view.act("View Details", "push", json!({"screen": "detail", "id": prompt.id})));
    actions.push(view.act("Refresh Prompts", "download", Value::Null));
    let votes = format!("▲ {}", prompt.votes);
    let mut row = kit::row(&prompt.id, &prompt.title, &format!("@{}", prompt.author), "", &[kind(prompt), &votes], &actions);
    let about = if prompt.description.is_empty() { String::new() } else { format!("{}\n\n", kit::plain(&kit::clip(&prompt.description, room.min(600) / 2))) };
    let text = kit::code_block(&kit::clip(&prompt.content, room));
    kit::aside(&mut row, &format!("{about}{text}"), kit::labels(ASIDE, &[("Category", prompt.category.clone()), ("Tags", prompt.tags.join(", "))]));
    row
}

/// The part of a long list that is drawn. The app asks for more at its end.
fn paged(state: &Value, all: usize) -> (usize, Value) {
    let shown = kit::top(state)["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(kit::MAX_ROWS);
    let more = all > shown && shown < MOST_ROWS;
    (shown, json!({"__hasMore": more, "pagination": {"hasMore": more}, "isShowingDetail": true}))
}

fn list(state: &mut Value, title: &str, library: &Library, found: &[&Prompt], menu: Option<(View, Value)>) -> Value {
    let (mut view, accessory) = menu.map_or((View::default(), None), |(view, node)| (view, Some(node)));
    let (shown, mut props) = paged(state, found.len());
    let room = (300_000 / shown.max(1)).min(2500);
    let rows: Vec<Value> = found.iter().take(shown).map(|prompt| row(&mut view, library, prompt, room)).collect();
    let rows = if rows.is_empty() { vec![ui::empty("List.EmptyView", "No Matching Prompts", "Try another word or filter.", &[])] } else { rows };
    if let Some(props) = props.as_object_mut() {
        props.insert("searchBarPlaceholder".into(), json!("Search prompts"));
        if let Some(node) = accessory {
            props.insert("searchBarAccessory".into(), node);
        }
    }
    kit::finish(state, view, title, ui::node("List", props, vec![ui::section(&kit::count(found.len(), "prompt"), rows)]))
}

fn search(state: &mut Value, library: &Library) -> Value {
    let query = kit::query(state);
    if query.trim().chars().count() < 2 {
        let text = format!("Search {} by title, text, author, category or tag.", kit::count(library.prompts.len(), "prompt"));
        return kit::notice(state, View::default(), "Type to Search", &text, &[]);
    }
    let found: Vec<&Prompt> = library.search(&query).collect();
    list(state, "Search Prompts", library, &found, None)
}

fn browse(state: &mut Value, library: &Library) -> Value {
    let screen = kit::top(state);
    let (sort, only) = (ui::text(&screen, "sort"), ui::text(&screen, "kind"));
    let mut found: Vec<&Prompt> = library.search(ui::text(&screen, "q")).filter(|prompt| only.is_empty() || prompt.kind == only).collect();
    match sort {
        "recent" => {}
        "author" => found.sort_by_key(|prompt| prompt.author.to_lowercase()),
        _ => found.sort_by_key(|prompt| std::cmp::Reverse(prompt.votes)),
    }
    let mut view = View::default();
    // One menu has two questions, so a mark shows both answers.
    let mark = |on: bool, title: &str| if on { format!("✓ {title}") } else { title.to_owned() };
    let sort = if sort.is_empty() { "upvotes" } else { sort };
    let sorts = [("upvotes", "Most Upvoted"), ("recent", "Most Recent"), ("author", "By Author")];
    let mut options: Vec<(String, String)> = sorts.iter().map(|(id, title)| (format!("sort:{id}"), mark(*id == sort, title))).collect();
    options.push(("type:".into(), mark(only.is_empty(), "All Types")));
    options.extend(KINDS.iter().map(|(id, title)| (format!("type:{id}"), mark(*id == only, title))));
    let options: Vec<(&str, &str)> = options.iter().map(|(value, title)| (value.as_str(), title.as_str())).collect();
    let menu = kit::menu(&mut view, "Sort and filter", &format!("sort:{sort}"), "filter", &options);
    list(state, "Browse Prompts", library, &found, Some((view, menu)))
}

fn categories(state: &mut Value, library: &Library) -> Value {
    let (mut view, query) = (View::default(), kit::query(state));
    let mut rows = vec![];
    for (name, slug, count) in library.categories().into_iter().filter(|(name, _, _)| kit::matches(&query, &[name])).take(500) {
        let actions = [view.act("View Prompts", "push", json!({"screen": "category", "slug": slug, "name": name, "q": ""}))];
        rows.push(kit::row(slug, name, &kit::count(count, "prompt"), "📁", &[], &actions));
    }
    if rows.is_empty() {
        return kit::notice(state, view, "No Matching Categories", "Try another word.", &[]);
    }
    kit::finish(state, view, "Categories", ui::node("List", json!({"searchBarPlaceholder": "Search categories"}), rows))
}

fn category(state: &mut Value, library: &Library) -> Value {
    let screen = kit::top(state);
    let mut found: Vec<&Prompt> = library.search(ui::text(&screen, "q")).filter(|prompt| prompt.category_slug == ui::text(&screen, "slug")).collect();
    found.sort_by_key(|prompt| std::cmp::Reverse(prompt.votes));
    list(state, ui::text(&screen, "name"), library, &found, None)
}

// ---- One prompt ----

fn detail(state: &mut Value, library: &Library, prompt: &Prompt) -> Value {
    let mut view = View::default();
    let mut actions = prompt_actions(&mut view, library, prompt);
    if kit::top(state)["screen"] == "random" {
        actions.push(view.act("Another Prompt", "another", Value::Null));
    }
    let mut text = format!("# {}\n\n", ui::escape_markdown(&prompt.title));
    if !prompt.description.is_empty() {
        text += &format!("{}\n\n", kit::plain(&prompt.description));
    }
    text += &kit::code_block(&kit::clip(&prompt.content, MOST_SHOWN));
    if prompt.content.chars().nth(MOST_SHOWN).is_some() {
        text += "\n\n*The end is not shown. Copying takes the whole prompt.*";
    }
    let author = if prompt.author_name.is_empty() { format!("@{}", prompt.author) } else { format!("{} (@{})", prompt.author_name, prompt.author) };
    let facts = [("Author", author), ("Type", kind(prompt).to_owned()), ("Votes", prompt.votes.to_string()), ("Category", prompt.category.clone()), ("Tags", prompt.tags.join(", "))];
    kit::finish(state, view, &prompt.title, kit::detail(&text, kit::labels("Detail", &facts), &actions))
}

fn fill_form(state: &mut Value, prompt: &Prompt) -> Value {
    let mut view = View::default();
    let actions = [view.send("Run Prompt", "filled", Value::Null), view.send("Copy Filled Prompt", "copy-filled", Value::Null)];
    let mut fields = vec![kit::remark("Prompt", &prompt.title)];
    for (at, (name, usual)) in run::variables(&prompt.content).into_iter().enumerate() {
        // The names come from the prompt, so the fields are numbered.
        fields.push(kit::field("TextField", &format!("value-{}-{at}", prompt.id), &kit::line(name), usual, &format!("Enter {}", kit::line(name))));
    }
    fields.push(kit::remark("Text", &kit::clip(&prompt.content, 4000)));
    kit::finish(state, view, "Fill In the Prompt", kit::form(&actions, fields))
}

fn filled(payload: &Value, prompt: &Prompt) -> String {
    let given = |at: usize| ui::text(&payload["formValues"], &format!("value-{}-{at}", prompt.id)).to_owned();
    let values: Vec<(&str, String)> = run::variables(&prompt.content).into_iter().enumerate().map(|(at, (name, _))| (name, given(at))).collect();
    run::fill(&prompt.content, &values)
}

fn services(state: &mut Value, library: &Library, prompt: &Prompt) -> Value {
    let (mut view, query) = (View::default(), kit::query(state));
    let link = page(library, prompt);
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for (at, service) in run::SERVICES.iter().enumerate() {
        let fits = match service.group {
            run::IMAGE => prompt.kind == "IMAGE",
            run::VIDEO => prompt.kind == "VIDEO",
            _ => true,
        };
        if !fits || !kit::matches(&query, &[service.name]) {
            continue;
        }
        let actions = [
            view.act(&format!("Run with {}", service.name), "service", at),
            view.act("Copy Prompt", "copy-ready", Value::Null),
            view.act("View on prompts.chat", "open", link.as_str()),
        ];
        let note = if matches!(service.entry, run::Entry::Paste(_)) { "copies the prompt" } else { "fills in the prompt" };
        let row = kit::row(&format!("service-{at}"), service.name, "", "", &[note], &actions);
        match sections.iter_mut().find(|(group, _)| *group == service.group) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((service.group, vec![row])),
        }
    }
    if sections.is_empty() {
        return kit::notice(state, view, "No Matching Services", "Try another word.", &[]);
    }
    let rows = sections.into_iter().map(|(title, rows)| ui::section(title, rows)).collect();
    kit::finish(state, view, &format!("Run: {}", prompt.title), ui::node("List", json!({"searchBarPlaceholder": "Search services"}), rows))
}

/// The text that is run: the filled one, or the prompt as it is.
fn ready_text(state: &Value, prompt: &Prompt) -> String {
    kit::top(state)["text"].as_str().map_or_else(|| prompt.content.clone(), str::to_owned)
}

async fn start(ctx: &ExtensionContext, state: &Value, prompt: &Prompt, at: &Value) -> CoreResult {
    let service = at.as_u64().and_then(|at| run::SERVICES.get(usize::try_from(at).ok()?)).ok_or("This service is not known")?;
    let text = ready_text(state, prompt);
    let (address, copy) = run::target(service, prompt, &text);
    if copy {
        ui::checked(sdk::copy(ctx, &text).await?, "The prompt could not be copied")?;
    }
    ui::checked(sdk::open(ctx, &address).await?, &format!("{} could not be opened", service.name))?;
    Ok(if copy { ui::hud(&format!("Prompt copied. Paste it into {}.", service.name)) } else { ui::hud(&format!("Opened in {}", service.name)) })
}

// ---- The command ----

fn any(library: &Library, not: &str) -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    let others: Vec<&Prompt> = library.prompts.iter().filter(|prompt| prompt.id != not).collect();
    let count = u64::try_from(others.len()).unwrap_or(1).max(1);
    let at = usize::try_from(u64::from_le_bytes(bytes) % count).unwrap_or_default();
    Ok(others.get(at).map_or_else(|| not.to_owned(), |prompt| prompt.id.clone()))
}

/// Says once how a refresh ended while a list was on the screen.
fn told(reply: Value, run: Option<&task::Run>) -> Value {
    let Some(run) = run else { return reply };
    let now = run.snapshot();
    let reply = match now.phase {
        Phase::Working | Phase::Stopped => return reply,
        _ if now.extra["told"] == true => return reply,
        Phase::Done => kit::say(reply, &now.text),
        Phase::Failed(fault) => {
            let mut reply = reply;
            reply["effects"] = json!([{"kind": "toast", "style": "failure", "title": format!("The prompts could not be loaded. {}", fault.text)}]);
            reply
        }
    };
    run.add("told", true);
    reply
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let base = match base(payload) {
        Ok(base) => base,
        Err(reason) => return Ok(kit::needs_settings(state, &reason, "The usual address is https://prompts.chat.")),
    };
    // The task first: once it is done, its prompts are there.
    let run = task::run(payload);
    let phase = run.as_ref().map(|run| run.snapshot().phase);
    let library = library::kept(ctx, &base).await;
    let screen = kit::top(state);
    let name = ui::text(&screen, "screen");
    if name == "download" {
        return Ok(status(state, &base, library.as_deref(), phase.as_ref()));
    }
    let Some(library) = library else { return Ok(no_library(state, phase.as_ref())) };
    let prompt = || library.find(ui::text(&screen, "id")).cloned().ok_or("This prompt is no longer in the library");
    let shown = match name {
        "browse" => browse(state, &library),
        "categories" => categories(state, &library),
        "category" => category(state, &library),
        "detail" => detail(state, &library, &library::whole(&library, &prompt()?.id).await?),
        "random" => {
            let id = match prompt() {
                Ok(prompt) => prompt.id,
                Err(_) => any(&library, "")?,
            };
            kit::change_top(state, &json!({"id": id}));
            detail(state, &library, &library::whole(&library, &id).await?)
        }
        "fill" => fill_form(state, &library::whole(&library, &prompt()?.id).await?),
        "services" => services(state, &library, &prompt()?),
        _ => search(state, &library),
    };
    Ok(told(shown, run.as_deref()))
}

fn root(command: &str) -> Value {
    match command {
        "browse-prompts" => json!({"screen": "browse", "q": "", "live": true}),
        "random-prompt" => json!({"screen": "random", "live": true}),
        "download-prompts" => json!({"screen": "download", "live": true}),
        "browse-categories" => json!({"screen": "categories", "q": "", "live": true}),
        _ => json!({"screen": "search", "q": "", "live": true}),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:load-more" {
        let shown = kit::top(state)["shown"].as_u64().unwrap_or(100);
        kit::change_top(state, &json!({"shown": shown.saturating_add(100).min(500)}));
        return show(ctx, payload, state).await;
    }
    let (verb, data) = match kit::step(ctx, op, payload, state, root(command)).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => {
            if op == "extension:search-text-changed" {
                kit::change_top(state, &json!({"shown": kit::MAX_ROWS}));
            }
            return show(ctx, payload, state).await;
        }
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "download" => {
            download(ctx, payload)?;
            // The lists stay as they are meanwhile, so the start is said aloud.
            return Ok(kit::say(show(ctx, payload, state).await?, "Loading the prompts"));
        }
        "stop" => {
            if let Some(run) = task::run(payload) {
                run.stop().await;
            }
            return show(ctx, payload, state).await;
        }
        "clear" => {
            if !kit::confirm(ctx, "Delete the downloaded prompts?", "You can download them again at any time.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            task::forget(payload);
            library::clear(ctx).await?;
            return Ok(kit::say(show(ctx, payload, state).await?, "Prompts deleted"));
        }
        "filter" => {
            let choice = kit::chosen(payload).unwrap_or_default();
            let change = match choice.split_once(':') {
                Some(("type", kind)) => json!({"kind": kind, "shown": kit::MAX_ROWS}),
                Some((_, sort)) => json!({"sort": sort, "shown": kit::MAX_ROWS}),
                None => json!({}),
            };
            kit::change_top(state, &change);
            return show(ctx, payload, state).await;
        }
        _ => {}
    }
    // Everything else is about one prompt.
    let library: Arc<Library> = library::kept(ctx, &base(payload)?).await.ok_or("The prompts were deleted. Download them again.")?;
    let id = match verb.as_str() {
        "run" | "copy-prompt" => data.as_str().unwrap_or_default().to_owned(),
        _ => ui::text(&kit::top(state), "id").to_owned(),
    };
    if verb == "another" {
        kit::change_top(state, &json!({"id": any(&library, &id)?}));
        return show(ctx, payload, state).await;
    }
    let prompt = library::whole(&library, &id).await?;
    match verb.as_str() {
        "run" if run::variables(&prompt.content).is_empty() => kit::push(state, json!({"screen": "services", "id": id, "text": prompt.content, "q": ""})),
        "run" => kit::push(state, json!({"screen": "fill", "id": id})),
        "filled" => kit::push(state, json!({"screen": "services", "id": id, "text": filled(payload, &prompt), "q": ""})),
        "copy-prompt" => return ui::copy_text(ctx, &prompt.content, "Prompt copied").await,
        "copy-filled" => return ui::copy_text(ctx, &filled(payload, &prompt), "Prompt copied").await,
        "copy-ready" => return ui::copy_text(ctx, &ready_text(state, &prompt), "Prompt copied").await,
        "service" => return start(ctx, state, &prompt, &data).await,
        _ => {}
    }
    show(ctx, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_comes_from_the_settings() {
        let of = |text: &str| base(&json!({"preferences": {"baseUrl": text}}));
        assert_eq!((of(""), of("https://prompts.chat/")), (Ok(STANDARD.into()), Ok(STANDARD.into())));
        assert_eq!(of("http://10.0.0.2:3000/x/"), Ok("http://10.0.0.2:3000/x".into()));
        for bad in ["prompts", "ftp://a.b", "https://a.b/?q=1", "javascript:alert(1)"] {
            assert!(of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn another_prompt_is_another_one() {
        let prompt = |id: &str| Prompt { id: id.into(), ..Prompt::default() };
        let library = Library { prompts: vec![prompt("a"), prompt("b")], ..Library::default() };
        assert!((0..20).all(|_| any(&library, "a").unwrap() == "b"));
        assert!(["a", "b"].contains(&any(&library, "").unwrap().as_str()));
        assert_eq!(any(&Library::default(), "x").unwrap(), "x");
    }
}
