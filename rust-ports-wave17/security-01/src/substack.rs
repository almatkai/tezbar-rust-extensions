//! Substack: searches posts and people, and writes newsletter drafts from Markdown with the user's
//! own accounts.
mod body;
mod drafts;

use crate::shared::{self, aside, change_top, choice, entered, field, labels, list, pop, push, row, show, top, Step, ASIDE};
use drafts::{Account, Book, Draft, Trouble};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://substack.com/api/v1";
const SHOWN: usize = 100;
/// A long newsletter has a tenth of this.
const LARGEST: usize = 1_000_000;
const LANGUAGES: [(&str, &str); 26] = [
    ("", "All Languages"),
    ("ar", "Arabic"),
    ("zh", "Chinese"),
    ("cs", "Czech"),
    ("nl", "Dutch"),
    ("en", "English"),
    ("fr", "French"),
    ("de", "German"),
    ("el", "Greek"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("la", "Latin"),
    ("no", "Norwegian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("es", "Spanish"),
    ("sv", "Swedish"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("vi", "Vietnamese"),
];

fn day(time: &str, format: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(time).map(|t| t.with_timezone(&chrono::Local).format(format).to_string()).unwrap_or_default()
}

// ---- Posts and people ----

fn address(path: &str, pairs: &[(&str, &str)]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.extend_pairs(pairs.iter().filter(|(_, value)| !value.is_empty()));
    format!("{API}/{path}?{}", query.finish())
}

/// What is shown of a post. The three services that list posts name some things differently.
fn post(raw: &Value, handle: &str) -> Option<Value> {
    let title = show(&raw["title"]);
    let slug = show(&raw["slug"]);
    let home = match drafts::publication(handle) {
        Ok(name) if !slug.is_empty() => format!("https://{name}.substack.com/p/{slug}"),
        _ => String::new(),
    };
    let links = [ui::text(raw, "canonical_url"), ui::text(raw, "url"), &home];
    let link = links.into_iter().find_map(tezbar_port_kit::web::safe_link).unwrap_or_default();
    let author = &raw["publishedBylines"][0];
    let text = [ui::text(raw, "truncated_body_text"), ui::text(raw, "truncated_body")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    (!title.is_empty()).then(|| {
        json!({
            "key": format!("{}_{slug}", show(&raw["id"])), "title": title, "subtitle": show(&raw["subtitle"]), "link": link, "time": ui::text(raw, "post_date"),
            "image": shared::picture(&raw["cover_image"]), "text": shared::clip(&ui::bounded(text, 8000), 2000), "likes": show(&raw["reactions"]["❤"]),
            "author": show(&author["name"]), "handle": show(&author["handle"]),
        })
    })
}

fn person(raw: &Value) -> Option<Value> {
    let name = show(&raw["name"]);
    let handle = show(&raw["handle"]);
    let shown = if name.is_empty() { &handle } else { &name };
    (!shown.is_empty()).then(|| {
        json!({
            "key": show(&raw["id"]), "title": shown, "handle": handle, "image": shared::picture(&raw["photo_url"]),
            "text": shared::clip(&ui::bounded(ui::text(raw, "bio"), 8000), 2000), "posts": raw["hasPosts"] != false,
            "readers": show(&raw["subscriberCount"]),
        })
    })
}

/// The first of each, because the search repeats some.
fn unique(all: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for one in all {
        if out.len() < SHOWN && !out.iter().any(|known| known["key"] == one["key"]) {
            out.push(one);
        }
    }
    out
}

async fn posts_of(handle: &str, id: &str) -> Result<Vec<Value>, String> {
    if let Ok(name) = drafts::publication(handle) {
        // A publication with this name has all of its posts here. Many people have none.
        let all = Request::get(format!("https://{name}.substack.com/api/v1/publication/client-search-cache")).follow().limit(16 * 1024 * 1024).send().await;
        if let Some(all) = all.ok().filter(|reply| reply.ok()).and_then(|reply| reply.json().ok()).filter(|all| !list(&all["posts"]).is_empty()) {
            return Ok(unique(list(&all["posts"]).iter().filter_map(|raw| post(raw, handle))));
        }
    }
    let all = Request::get(address("profile/posts", &[("profile_user_id", id), ("offset", "0"), ("limit", "20")])).json().await?;
    Ok(unique(list(&all["posts"]).iter().filter_map(|raw| post(raw, ""))))
}

async fn found(screen: &Value, people: bool) -> Result<Vec<Value>, String> {
    if screen["person"].is_string() {
        return posts_of(ui::text(screen, "handle"), ui::text(screen, "person")).await;
    }
    let query = show(&screen["q"]);
    let (path, more) = if people { ("profile/search", "") } else { ("post/search", "true") };
    let pairs = [("page", "0"), ("query", query.as_str()), ("includePlatformResults", more), ("language", ui::text(screen, "language"))];
    let all = Request::get(address(path, &pairs)).json().await?;
    let raw = all["results"].as_array().ok_or("Substack sent an answer that Tezbar does not understand")?;
    Ok(unique(raw.iter().filter_map(|raw| if people { person(raw) } else { post(raw, "") })))
}

fn post_row(view: &mut ui::View, one: &Value, details: bool, toggle: &str) -> Value {
    let text = |key| ui::text(one, key);
    let mut actions = vec![toggle.to_owned()];
    if !text("link").is_empty() {
        let mut links = view.link_actions("Open on Substack", "Copy Link", text("link"));
        links.append(&mut actions);
        actions = links;
    }
    if drafts::publication(text("handle")).is_ok() {
        actions.push(view.action("Open Author on Substack", "open", format!("https://substack.com/@{}", text("handle"))));
    }
    let facts = if details { vec![] } else { vec![day(text("time"), "%b %e, %Y")] };
    let mut made = row(text("key"), text("title"), if details { "" } else { text("subtitle") }, "📰", &facts, &actions);
    if details {
        let mut page = format!("## {}\n\n", ui::escape_markdown(text("title")));
        if !text("subtitle").is_empty() {
            page.push_str(&format!("> {}\n\n", ui::escape_markdown(text("subtitle"))));
        }
        if !text("image").is_empty() {
            page.push_str(&format!("![Cover]({})\n\n", text("image")));
        }
        page.push_str(&ui::escape_markdown(text("text")));
        let author = [text("author").to_owned(), if text("handle").is_empty() { String::new() } else { format!("@{}", text("handle")) }].join(" ");
        aside(&mut made, &page, labels(ASIDE, &[("Author", author.trim().to_owned()), ("Published", day(text("time"), "%Y-%m-%d %H:%M")), ("Likes", text("likes").to_owned())]));
    }
    made
}

fn person_row(view: &mut ui::View, one: &Value, details: bool, toggle: &str) -> Value {
    let text = |key| ui::text(one, key);
    let mut actions = vec![];
    if one["posts"] == true {
        actions.push(view.action("Show Posts", "push", json!({"person": text("key"), "handle": text("handle"), "name": text("title")})));
    }
    let at = if text("handle").is_empty() { String::new() } else { format!("@{}", text("handle")) };
    if drafts::publication(text("handle")).is_ok() {
        actions.extend(view.link_actions("Open on Substack", "Copy Link", &format!("https://substack.com/{at}")));
    }
    actions.push(toggle.to_owned());
    let icon = if text("image").is_empty() { "👤" } else { text("image") };
    let readers = if text("readers").is_empty() { String::new() } else { format!("{} subscribers", text("readers")) };
    let mut made = row(text("key"), text("title"), if details { "" } else { &at }, icon, &if details { vec![] } else { vec![readers] }, &actions);
    if details {
        let mut page = format!("## {}\n\n", ui::escape_markdown(text("title")));
        if !text("image").is_empty() {
            page.push_str(&format!("![Photo]({})\n\n", text("image")));
        }
        page.push_str(&ui::escape_markdown(text("text")));
        aside(&mut made, &page, labels(ASIDE, &[("Handle", at), ("Subscribers", text("readers").to_owned())]));
    }
    made
}

async fn search(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value, people: bool) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": "", "language": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => return Ok(sdk::unchanged()),
        Step::Show { fresh } => fresh,
    };
    let screen = top(state);
    let of = screen["person"].is_string();
    let title = if of { format!("Posts of {}", ui::text(&screen, "name")) } else if people { "Search Profiles".into() } else { "Search Posts".to_owned() };
    let mut view = ui::View::default();
    let languages = |view: &mut ui::View| {
        let chosen = ui::text(&screen, "language").to_owned();
        (!people && !of).then(|| shared::menu(view, "Language", &chosen, "set", json!({"$": "language"}), &shared::options(&LANGUAGES)))
    };
    if !of && show(&screen["q"]).is_empty() {
        let accessory = languages(&mut view);
        let hint = if people { "Type the name of a writer or a publication." } else { "Type words to find posts on all of Substack." };
        return Ok(shared::notice(state, view, "Search Substack", hint, &[], accessory));
    }
    // Showing details needs no new request.
    let wanted = json!([screen["person"], screen["q"], screen["language"]]);
    if fresh || state["found"]["for"] != wanted {
        match found(&screen, people && !of).await {
            Ok(rows) => state["found"] = json!({"for": wanted, "rows": rows}),
            Err(reason) => return Ok(shared::failed(state, "Substack did not answer", &reason)),
        }
    }
    let rows = list(&state["found"]["rows"]).to_vec();
    let accessory = languages(&mut view);
    let again = view.action("Refresh", "refresh", Value::Null);
    if rows.is_empty() {
        let hint = if of { "Substack lists no public posts here." } else { "Try other words." };
        return Ok(shared::notice(state, view, "Nothing found", hint, &[again], accessory));
    }
    let details = screen["details"] == true;
    let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "set", json!({"details": !details}));
    let made: Vec<Value> = rows.iter().map(|one| if people && !of { person_row(&mut view, one, details, &toggle) } else { post_row(&mut view, one, details, &toggle) }).collect();
    let mut props = json!({"isShowingDetail": details});
    if !of {
        props["searchBarPlaceholder"] = json!(if people { "Search profiles on Substack" } else { "Search posts on Substack" });
    }
    if let Some(accessory) = accessory {
        props["searchBarAccessory"] = accessory;
    }
    let mut reply = shared::finish(state, view, &title, ui::node("List", props, made));
    if of {
        // These rows are all here, so the app can search them.
        reply["root"]["props"]["filtering"] = json!(true);
        reply["root"]["props"]["__hasServerSearch"] = json!(false);
    }
    Ok(reply)
}

// ---- Accounts ----

async fn launch(ctx: &ExtensionContext, command: &str) -> CoreResult {
    ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": {}})).await?;
    Ok(sdk::unchanged())
}

/// The page for somebody without an account.
fn no_account(state: &mut Value, text: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Manage Accounts", "launch", "manage-accounts"),
        view.action("Refresh", "refresh", Value::Null),
    ];
    shared::notice(state, view, "A Substack account is needed", text, &actions, None)
}

const NONE_YET: &str = "Drafts belong to your publication. Add its connection in Manage Accounts.";

fn account_form(state: &mut Value, old: &Account) -> Value {
    let mut view = ui::View::default();
    let save = view.submit("Save Account", "save", old.id.as_str());
    let kept = if old.id.is_empty() { "" } else { "Leave empty to keep the saved value" };
    let address = if old.publication.is_empty() { String::new() } else { format!("{}.substack.com", old.publication) };
    let fields = vec![
        field("TextField", "publication", "Publication", &address, "name.substack.com"),
        field("PasswordField", "session", "Cookie substack.sid", "", if kept.is_empty() { "The value of the cookie" } else { kept }),
        field("PasswordField", "connect", "Cookie connect.sid (Optional)", "", if old.connect.is_empty() { "Only if your account has one" } else { kept }),
        field("TextField", "label", "Name in Tezbar (Optional)", &old.label, "The publication, when empty"),
        shared::remark("Where to find it", "Substack has no keys for programs. Sign in at substack.com in your browser, open its developer tools, and copy the value of the cookie substack.sid. It gives full access to your account until you sign out, so Tezbar keeps it encrypted on this computer."),
    ];
    shared::finish(state, view, if old.id.is_empty() { "Add Account" } else { "Edit Account" }, shared::form(&[save], fields))
}

async fn accounts(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut done = "";
    if let Step::Verb(verb, data) = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        let id = data.as_str().unwrap_or_default().to_owned();
        match verb.as_str() {
            "save" => {
                let text = |name| entered(payload, name);
                drafts::save_account(ctx, Account { id, label: text("label"), publication: text("publication"), session: text("session"), connect: text("connect") }).await?;
                pop(state);
                done = "Account saved";
            }
            "default" => {
                drafts::choose_account(ctx, id).await?;
                done = "Default account changed";
            }
            "remove" => {
                let label = drafts::book(ctx).await?.find(&id).map(|account| account.label.clone()).ok_or("This account was already removed")?;
                let text = "Tezbar forgets its session cookies and the list of drafts made with it. Nothing changes in Substack.";
                if !shared::confirm(ctx, &format!("Remove the account {label}?"), text, "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                drafts::remove_account(ctx, id).await?;
                done = "Account removed";
            }
            _ => return Ok(sdk::unchanged()),
        }
    }
    let book = drafts::book(ctx).await?;
    if let Some(id) = top(state)["edit"].as_str() {
        return Ok(account_form(state, &book.find(id).cloned().unwrap_or_default()));
    }
    let mut view = ui::View::default();
    let add = view.action("Add Account", "push", json!({"edit": ""}));
    let reply = if book.accounts.is_empty() {
        shared::notice(state, view, "No accounts yet", "Add the connection to your publication to write drafts from here.", &[add], None)
    } else {
        let usual = book.first("").map(|account| account.id.clone()).unwrap_or_default();
        let rows = book.accounts.iter().map(|account| {
            let mut actions = vec![view.action("Edit Account", "push", json!({"edit": account.id}))];
            if account.id != usual {
                actions.push(view.action("Set as Default", "default", account.id.as_str()));
            }
            actions.extend([add.clone(), view.action("Remove Account", "remove", account.id.as_str())]);
            let facts = if account.id == usual { vec!["Default".to_owned()] } else { vec![] };
            row(&account.id, &account.label, &format!("{}.substack.com", account.publication), "👤", &facts, &actions)
        });
        let rows = rows.collect();
        shared::finish(state, view, "Manage Accounts", ui::node("List", json!({"searchBarPlaceholder": "Search accounts"}), rows))
    };
    Ok(if done.is_empty() { reply } else { shared::say(reply, done) })
}

// ---- Create Draft ----

/// The page about a draft that exists in Substack, but not as it should.
fn review(state: &mut Value, screen: &Value) -> Value {
    let link = ui::text(screen, "link");
    let mut view = ui::View::default();
    let actions = view.link_actions("Open Draft in Substack", "Copy Link to Draft", link);
    let text = if screen["review"] == true {
        format!("# Look at this draft\n\nThe draft is in Substack, but Tezbar could not confirm its content: {}\n\nOpen it and check the text before you save or create it again.", ui::escape_markdown(ui::text(screen, "reason")))
    } else {
        "# Draft saved\n\nSubstack has the whole draft. Review and publish it there.".into()
    };
    shared::finish(state, view, "Substack Draft", shared::detail(&text, vec![], &actions))
}

fn trouble(state: &mut Value, account: &Account, trouble: Trouble) -> Result<(), String> {
    let id = trouble.draft.ok_or(trouble.reason.clone())?;
    push(state, json!({"review": true, "reason": trouble.reason, "link": account.editor(id)}));
    Ok(())
}

/// The text of a draft as it was entered. It is never cut, because the rest would be lost.
fn whole(payload: &Value, name: &str) -> Result<String, String> {
    let text = ui::text(&payload["formValues"], name).replace("\r\n", "\n");
    if text.len() > LARGEST { Err("This text is too long for a draft".into()) } else { Ok(text) }
}

async fn create(ctx: &ExtensionContext, payload: &Value, state: &mut Value, book: &Book) -> Result<(), String> {
    let account = book.find(&entered(payload, "account")).ok_or("Choose an account first")?;
    let title = entered(payload, "title");
    if title.is_empty() {
        return Err("Enter a title for the draft".into());
    }
    let subtitle = entered(payload, "subtitle");
    let mut text = whole(payload, "markdown")?;
    if let Some(file) = shared::picked(payload, "file") {
        if !text.trim().is_empty() {
            return Err("Enter the text or choose a file, not both".into());
        }
        text = shared::blocking(move || {
            let size = std::fs::metadata(&file).map_err(|_| "The Markdown file could not be read")?.len();
            if usize::try_from(size).is_ok_and(|size| size > LARGEST) {
                return Err("This file is too long for a draft".into());
            }
            std::fs::read_to_string(&file).map_err(|_| "The Markdown file could not be read as text".into())
        })
        .await?;
    }
    change_top(state, &json!({"account": account.id}));
    match drafts::create(ctx, account, &title, &subtitle, &text).await {
        Ok(id) => {
            let link = account.editor(id);
            change_top(state, &json!({"title": "", "subtitle": "", "markdown": ""}));
            // The next page has this link as well.
            let _ = ui::open_url(ctx, &link).await;
            push(state, json!({"review": false, "link": link}));
        }
        Err(problem) => {
            change_top(state, &json!({"title": title, "subtitle": subtitle, "markdown": text}));
            trouble(state, account, problem)?;
        }
    }
    Ok(())
}

async fn draft(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        drafts::import(ctx, payload).await?;
    }
    if let Step::Verb(verb, data) = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        match verb.as_str() {
            "create" => create(ctx, payload, state, &drafts::book(ctx).await?).await?,
            "launch" => return launch(ctx, data.as_str().unwrap_or_default()).await,
            _ => return Ok(sdk::unchanged()),
        }
    }
    let screen = top(state);
    if screen["link"].is_string() {
        return Ok(review(state, &screen));
    }
    let book = drafts::book(ctx).await?;
    if book.accounts.is_empty() {
        return Ok(no_account(state, NONE_YET));
    }
    let text = |key| ui::text(&screen, key);
    let mut view = ui::View::default();
    let actions = [
        view.submit("Create Draft", "create", Value::Null),
        view.action("List My Drafts", "launch", "list-my-drafts"),
        view.action("Manage Accounts", "launch", "manage-accounts"),
    ];
    let mut names = vec![("", "Choose an Account")];
    names.extend(book.accounts.iter().map(|account| (account.id.as_str(), account.label.as_str())));
    let chosen = book.first(text("account")).map(|account| account.id.as_str()).unwrap_or_default();
    let fields = vec![
        choice("account", "Account", chosen, &names),
        field("TextField", "title", "Title", text("title"), "Title of the newsletter"),
        field("TextField", "subtitle", "Subtitle", text("subtitle"), "Optional"),
        field("TextArea", "markdown", "Text", text("markdown"), "Markdown"),
        ui::node("Form.FilePicker", json!({"id": "file", "title": "Or a Markdown File", "allowMultipleSelection": false, "canChooseDirectories": false}), vec![]),
        shared::remark("What works", "Headings, bold, italics, links, lists, quotes, lines, inline code, and pictures from https:// addresses in a paragraph of their own. The draft is not published."),
    ];
    Ok(shared::finish(state, view, "Create Draft", shared::form(&actions, fields)))
}

// ---- List My Drafts ----

async fn edit(ctx: &ExtensionContext, payload: &Value, state: &mut Value, book: &Book) -> Result<(), String> {
    let screen = top(state);
    let account = book.find(ui::text(&screen, "account")).ok_or("This account was removed in the meantime")?;
    let old: Draft = serde_json::from_value(state["draft"].clone()).map_err(|_| "Reload the draft before you save")?;
    let title = entered(payload, "title");
    if title.is_empty() {
        return Err("Enter a title for the draft".into());
    }
    let before = markdown(&old);
    let mut body = old.body.clone();
    if before.is_some() && payload["formValues"]["markdown"].is_string() {
        let now = whole(payload, "markdown")?;
        if before.as_deref().map(str::trim) != Some(now.trim()) {
            body = body::from_markdown(&now)?.to_string();
        }
    }
    let saved = drafts::save(ctx, account, &old, &title, &entered(payload, "subtitle"), &body).await;
    pop(state);
    state["draft"] = Value::Null;
    state["drafts"] = Value::Null;
    saved.or_else(|problem| trouble(state, account, problem))
}

fn markdown(draft: &Draft) -> Option<String> {
    body::to_markdown(&serde_json::from_str(&draft.body).ok()?).filter(|text| text.len() <= LARGEST)
}

async fn draw_edit(state: &mut Value, book: &Book, fresh: bool) -> CoreResult {
    let screen = top(state);
    let account = book.find(ui::text(&screen, "account")).ok_or("This account was removed in the meantime")?;
    let id = screen["edit"].as_i64().unwrap_or(0);
    let mut view = ui::View::default();
    if fresh || state["draft"]["id"] != id {
        match drafts::load(account, id).await {
            Ok(draft) => state["draft"] = json!(draft),
            Err(reason) => {
                let actions = [view.action("Open Draft in Substack", "open", account.editor(id)), view.action("Reload Draft", "refresh", Value::Null)];
                return Ok(shared::notice(state, view, "This draft could not be loaded", &reason, &actions, None));
            }
        }
    }
    let draft: Draft = serde_json::from_value(state["draft"].clone()).map_err(|_| "This draft could not be loaded")?;
    let actions = [
        view.submit("Save Changes", "save", Value::Null),
        view.action("Open Draft in Substack", "open", account.editor(id)),
        view.action("Reload Draft", "refresh", Value::Null),
    ];
    let mut fields = vec![
        shared::remark("Account", &format!("{} ({}.substack.com)", account.label, account.publication)),
        field("TextField", "title", "Title", &draft.title, "Title of the newsletter"),
        field("TextField", "subtitle", "Subtitle", &draft.subtitle, "Optional"),
    ];
    fields.push(match markdown(&draft) {
        Some(text) => field("TextArea", "markdown", "Text", &text, "Markdown"),
        None => shared::remark("Text", "This draft has parts that Markdown cannot show, so its text can only be edited in Substack. Saving here changes the title and the subtitle and leaves the text as it is."),
    });
    Ok(shared::finish(state, view, "Edit Draft", shared::form(&actions, fields)))
}

fn draft_row(view: &mut ui::View, account: &Account, one: &Value, facts: Vec<String>) -> Value {
    let id = one["id"].as_i64().unwrap_or(0);
    let mut actions = view.link_actions("Open Draft in Substack", "Copy Link to Draft", &account.editor(id));
    actions.insert(1, view.action("Edit Draft", "edit", json!({"edit": id, "account": account.id})));
    actions.extend([view.action("Create Draft", "launch", "create-substack-draft"), view.action("Refresh", "refresh", Value::Null)]);
    row(&id.to_string(), ui::text(one, "title"), ui::text(one, "subtitle"), "📝", &facts, &actions)
}

/// Loads the first or the next page. Returns why that was not possible.
async fn load(state: &mut Value, account: &Account, more: bool) -> Option<String> {
    let offset = if more { state["drafts"]["next"].as_i64()? } else { 0 };
    match drafts::page(account, offset).await {
        Err(reason) => Some(reason),
        Ok((mut rows, next)) => {
            let mut all = if more { list(&state["drafts"]["rows"]).to_vec() } else { vec![] };
            // A draft that was changed meanwhile moves between the pages.
            rows.retain(|new| !all.iter().any(|old| old["id"] == new["id"]));
            all.append(&mut rows);
            state["drafts"] = json!({"for": account.id, "rows": all, "next": next});
            None
        }
    }
}

async fn my_drafts(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (mut fresh, mut more, mut done) = (false, false, "");
    match shared::step(ctx, op, payload, state, json!({"account": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(verb, data) => match verb.as_str() {
            "more" => more = true,
            "edit" => {
                state["draft"] = Value::Null;
                push(state, data);
            }
            "save" => {
                edit(ctx, payload, state, &drafts::book(ctx).await?).await?;
                done = if top(state)["review"] == true { "" } else { "Draft saved in Substack" };
            }
            "launch" => return launch(ctx, data.as_str().unwrap_or_default()).await,
            _ => return Ok(sdk::unchanged()),
        },
    }
    let screen = top(state);
    if screen["link"].is_string() {
        return Ok(review(state, &screen));
    }
    let book = drafts::book(ctx).await?;
    if screen["edit"].is_i64() {
        return draw_edit(state, &book, fresh).await;
    }
    if book.accounts.is_empty() {
        return Ok(no_account(state, NONE_YET));
    }
    let mut view = ui::View::default();
    let chosen = book.first(ui::text(&screen, "account"));
    let mut names: Vec<(String, String)> = book.accounts.iter().map(|account| (account.id.clone(), account.label.clone())).collect();
    if chosen.is_none() {
        names.insert(0, (String::new(), "Choose an Account".into()));
    }
    let menu = shared::menu(&mut view, "Account", chosen.map(|a| a.id.as_str()).unwrap_or_default(), "set", json!({"$": "account"}), &names);
    let Some(account) = chosen else {
        let manage = view.action("Manage Accounts", "launch", "manage-accounts");
        return Ok(shared::notice(state, view, "Choose an account", "Its drafts are shown here. Set a default account in Manage Accounts to skip this.", &[manage], Some(menu)));
    };
    let known = state["drafts"]["for"] == account.id;
    let problem = if fresh || more || !known { load(state, account, more && known).await } else { None };
    // An older list of another account must not appear under this one.
    let rows = if state["drafts"]["for"] == account.id { list(&state["drafts"]["rows"]).to_vec() } else { vec![] };
    let links: Vec<&drafts::Link> = book.links.iter().filter(|link| link.account == account.id).collect();
    let mut made = vec![];
    for one in &rows {
        let unsure = links.iter().any(|link| one["id"] == link.id && !link.checked);
        let facts = vec![if unsure { "Needs review".to_owned() } else { String::new() }, day(ui::text(one, "changed"), "%b %e, %Y %H:%M")];
        made.push(draft_row(&mut view, account, one, facts));
    }
    let made_here = links.iter().filter(|link| !rows.iter().any(|one| one["id"] == link.id)).map(|link| {
        let facts = vec![if link.checked { "Saved" } else { "Needs review" }.to_owned()];
        draft_row(&mut view, account, &json!({"id": link.id, "title": if link.title.is_empty() { "Untitled draft" } else { &link.title }}), facts)
    });
    let made_here: Vec<Value> = made_here.collect();
    if let (true, Some(reason)) = (made.is_empty() && made_here.is_empty(), &problem) {
        let actions = [view.action("Refresh", "refresh", Value::Null), view.action("Manage Accounts", "launch", "manage-accounts")];
        return Ok(shared::notice(state, view, "The drafts could not be loaded", reason, &actions, Some(menu)));
    }
    if made.is_empty() && made_here.is_empty() {
        let actions = [view.action("Create Draft", "launch", "create-substack-draft"), view.action("Refresh", "refresh", Value::Null)];
        return Ok(shared::notice(state, view, "No drafts", "This account has no unpublished newsletters.", &actions, Some(menu)));
    }
    let sections = vec![ui::section("Unpublished drafts", made), ui::section("Made with Tezbar, not in the list above", made_here)];
    let props = json!({"searchBarPlaceholder": "Search drafts", "searchBarAccessory": menu, "pagination": {"hasMore": state["drafts"]["next"].is_i64()}});
    let reply = shared::finish(state, view, "My Drafts", ui::node("List", props, sections));
    Ok(match problem {
        Some(reason) => shared::warn(reply, &reason),
        None if !done.is_empty() => shared::say(reply, done),
        None => reply,
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "search-substack-profiles" => search(ctx, op, payload, state, true).await,
        "create-substack-draft" => draft(ctx, op, payload, state).await,
        "manage-accounts" => accounts(ctx, op, payload, state).await,
        "list-my-drafts" => my_drafts(ctx, op, payload, state).await,
        _ => search(ctx, op, payload, state, false).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posts_of_every_service_are_understood() {
        let found = post(&json!({"id": 5, "slug": "a-b", "title": "Привет", "canonical_url": "https://x.com/p/a-b", "reactions": {"❤": 12}, "publishedBylines": [{"name": "N", "handle": "nn"}]}), "").unwrap();
        assert_eq!([&found["key"], &found["link"], &found["likes"], &found["handle"]], ["5_a-b", "https://x.com/p/a-b", "12", "nn"]);
        assert_eq!(post(&json!({"slug": "a", "title": "T"}), "name").unwrap()["link"], "https://name.substack.com/p/a");
        assert_eq!(post(&json!({"slug": "a", "title": "T", "url": "javascript:x"}), "").unwrap()["link"], "");
        for bad in [json!(null), json!({"title": ""}), json!([1])] {
            assert_eq!(post(&bad, "name"), None);
            assert_eq!(person(&bad), None);
        }
        assert_eq!(person(&json!({"id": 1, "handle": "only"})).unwrap()["title"], "only");
    }

    #[test]
    fn repeated_results_appear_once() {
        let all = [json!({"key": "1"}), json!({"key": "2"}), json!({"key": "1"})];
        assert_eq!(unique(all.into_iter()).len(), 2);
    }
}
