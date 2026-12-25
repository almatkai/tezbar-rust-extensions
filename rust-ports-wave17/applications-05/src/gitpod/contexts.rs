//! Finding something on GitHub and opening it in a workspace.
use super::{github, github::GitHub, github::Search, ona, ona::Ona, recent, since, workspaces};
use crate::kit::{self, array, index, note, tag, text, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const EMPTY: &str = "gitpod-io/empty";
/// The settings of a repository, and the last filter.
const CHOICES: &str = "choices";

pub fn home() -> Value {
    kit::screen("repositories", json!({"server": true}))
}

// --- Loading ----------------------------------------------------------------------------------

async fn remember_filter(ctx: &ExtensionContext, filter: &str) -> Result<(), String> {
    let filter = json!(filter);
    sdk::update_store(ctx, CHOICES, move |store| {
        store["filter"] = filter;
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn load_repositories(ctx: &ExtensionContext, prefs: &Value, screen: &mut Value) -> Result<(), Fault> {
    let hub = GitHub::new(prefs)?;
    screen["shared"]["recent"] = recent::all(ctx).await;
    if screen["filter"].is_null() {
        let choices = kit::recall(ctx, CHOICES).await;
        (screen["filter"], screen["shared"]["workspaces"]) = (json!(text(&choices, "filter")), choices["workspaces"].clone());
    }
    let words = format!("{} {} fork:true", text(screen, "filter"), text(screen, "query"));
    let unknown = !screen["shared"]["viewer"].is_object();
    let (found, viewer) = hub.repositories(words.trim(), unknown).await.map_err(|fault| {
        // The remembered owner may be gone or closed to this token: there has to be a way back.
        let everything = kit::screen("repositories", json!({"server": true, "filter": "", "reset": true}));
        if text(screen, "filter").is_empty() { fault } else { fault.with_screen("Search All Repositories", everything) }
    })?;
    if screen["reset"].take() == true {
        remember_filter(ctx, "").await?;
    }
    screen["found"] = json!({"repositories": found});
    if unknown {
        screen["shared"]["viewer"] = viewer;
    }
    Ok(())
}

pub async fn load_repository(ctx: &ExtensionContext, prefs: &Value, screen: &mut Value) -> Result<(), Fault> {
    let full = text(&screen["repo"], "full").to_owned();
    if screen["opened"] != true {
        screen["opened"] = json!(true);
        let known = recent::found(ctx, &full).await;
        if known.is_object() {
            // Shown at once; the next refresh of Tezbar replaces it.
            (screen["found"], screen["live"]) = (known, json!(true));
            return Ok(());
        }
    }
    screen["live"] = json!(false);
    let search = Search::parse(text(screen, "query"));
    let me = text(&screen["shared"]["viewer"], "login").to_owned();
    let found = GitHub::new(prefs)?.contexts(&screen["repo"], &me, &search).await?;
    screen["found"] = found.clone();
    if text(screen, "query").trim().is_empty() {
        recent::keep_found(ctx, &full, found).await?;
    }
    Ok(())
}

// --- Rows -------------------------------------------------------------------------------------

/// The editor settings for a repository: its own, or those of the extension.
fn wanted<'a>(prefs: &'a Value, screen: &'a Value, repository: &str) -> &'a Value {
    let own = &screen["shared"]["workspaces"][repository];
    if own.is_object() { own } else { prefs }
}

fn size(prefs: &Value, screen: &Value, repository: &str) -> Value {
    let wanted = wanted(prefs, screen, repository);
    let (letter, name) = if text(wanted, "preferredEditorClass") == "g1-large" { ("L", "Large") } else { ("S", "Standard") };
    let editor = match text(wanted, "preferredEditor") {
        "code" => "VS Code Browser",
        "ssh" => "SSH",
        _ => "VS Code Desktop",
    };
    json!({"text": letter, "tooltip": format!("Editor: {editor}, class: {name}")})
}

struct Drawer<'a> {
    prefs: &'a Value,
    screen: &'a Value,
    /// The rows come from the list of recent items.
    recent: bool,
    preview: bool,
}

impl Drawer<'_> {
    fn list(&self, kind: &str) -> &[Value] {
        array(if self.recent { &self.screen["shared"]["recent"][kind] } else { &self.screen["found"][kind] })
    }

    fn rows(&self, view: &mut View, kind: &str, skip: impl Fn(&Value) -> bool) -> Vec<Value> {
        let place = if self.recent { "recent" } else { "found" };
        let chosen = self.list(kind).iter().enumerate().filter(|(_, item)| !skip(item));
        chosen
            .map(|(at, item)| {
                let (data, id) = (json!({"from": place, "kind": kind, "at": at}), format!("{place}-{kind}-{at}"));
                match kind {
                    "repositories" => self.repository(view, item, &id, &data),
                    "branches" => self.branch(view, item, &id, &data),
                    _ => self.ticket(view, item, &id, &data, kind == "pulls"),
                }
            })
            .collect()
    }

    /// What every row offers after its own actions.
    fn others(&self, view: &mut View, what: &str, data: &Value) -> Vec<String> {
        let mut actions = vec![];
        if self.recent {
            actions.push(view.action("Remove from Recents", "forget", data.clone()));
            kit::key(view, "d");
        } else {
            actions.push(view.action(&format!("Add {what} to Recents"), "remember", data.clone()));
            kit::key(view, "r");
        }
        actions
    }

    fn context_actions(&self, view: &mut View, what: &str, look: &str, data: &Value) -> Vec<String> {
        let mut actions = vec![view.action(&format!("Open {what} in Gitpod"), "launch", data.clone())];
        kit::key(view, "g");
        actions.push(view.action(&format!("{look} {what} in GitHub"), "github", data.clone()));
        actions.extend(self.others(view, what, data));
        if !self.recent {
            let verb = if self.preview { "Hide" } else { "Show" };
            actions.push(view.action(&format!("{verb} {what} Preview"), "preview", !self.preview));
            actions.push(view.action("Refresh", "refresh", Value::Null));
        }
        actions
    }

    fn repository(&self, view: &mut View, repo: &Value, id: &str, data: &Value) -> Value {
        let mut actions = vec![view.action("Get In", "enter", data.clone()), view.action("Open Repo in GitHub", "github", data.clone())];
        actions.extend(self.others(view, "Repo", data));
        actions.push(view.action("Trigger Workspace", "launch", data.clone()));
        kit::key(view, "g");
        actions.push(view.action("Refresh", "refresh", Value::Null));
        let number = |key: &str| usize::try_from(repo[key].as_u64().unwrap_or(0)).unwrap_or(usize::MAX);
        let mut accessories = vec![
            tag(text(repo, "release"), "raycast-green"),
            note(kit::plural(number("issues"), "issue")),
            note(kit::plural(number("pulls"), "PR")),
            size(self.prefs, self.screen, text(repo, "full")),
        ];
        if repo["gitpod"] == true {
            accessories.push(tag(".gitpod.yml", "raycast-orange"));
        }
        let stars = if number("stars") > 0 { format!("★ {}", number("stars")) } else { String::new() };
        let icon = json!({"source": text(repo, "avatar"), "mask": "circle"});
        kit::Row { id, title: text(repo, "name"), subtitle: &stars, icon, accessories, actions }.build()
    }

    fn branch(&self, view: &mut View, branch: &Value, id: &str, data: &Value) -> Value {
        let actions = self.context_actions(view, "Branch", "Open", data);
        let (name, home, repo) = (text(branch, "name"), text(branch, "repo"), &self.screen["repo"]);
        let status = distance(branch);
        let accessories = if self.preview { vec![] } else { vec![note(status.clone()), size(self.prefs, self.screen, home)] };
        let subtitle = if self.preview { "" } else if self.recent { home } else { text(repo, "main") };
        let mut row = kit::Row { id, title: name, subtitle, icon: kit::icon("⎇", "raycast-secondary-text"), accessories, actions }.build();
        if self.preview {
            let (owner, short) = (ui::escape_markdown(text(repo, "owner")), ui::escape_markdown(text(repo, "name")));
            let mut facts = vec![kit::fact("Branch Name", name, 400), kit::fact("Parent Branch", text(repo, "main"), 400)];
            facts.push(kit::fact("Branch Status", if status.is_empty() { "Could not be compared" } else { &status }, 200));
            kit::aside(&mut row, &format!("![Owner]({})\n# {owner}\n{short}", text(repo, "avatar")), facts);
        }
        row
    }

    /// A pull request or an issue.
    fn ticket(&self, view: &mut View, ticket: &Value, id: &str, data: &Value, pull: bool) -> Value {
        let actions = self.context_actions(view, if pull { "PR" } else { "Issue" }, "View", data);
        let (glyph, color) = match text(ticket, "state") {
            "Merged" | "Completed" => ("◉", "raycast-purple"),
            "Closed" => ("◉", "raycast-red"),
            "Draft" | "Not planned" => ("◌", "raycast-secondary-text"),
            _ => ("◎", "raycast-green"),
        };
        let mut accessories = vec![];
        if !self.preview {
            let checks = text(ticket, "checks");
            let review = text(ticket, "review");
            accessories.push(tag(checks, match checks { "Checks passed" => "raycast-green", "Checks failed" => "raycast-red", _ => "raycast-secondary-text" }));
            accessories.push(tag(review, match review { "Approved" => "raycast-green", "Changes requested" => "raycast-red", _ => "raycast-orange" }));
            let comments = usize::try_from(ticket["comments"].as_u64().unwrap_or(0)).unwrap_or(usize::MAX);
            accessories.push(note(if comments > 0 { kit::plural(comments, "comment") } else { String::new() }));
        }
        let author = ui::clean_line(text(ticket, "author"), 100);
        accessories.extend([note(since(text(ticket, "updated"))), size(self.prefs, self.screen, text(ticket, "repo")), note(if author.is_empty() { author } else { format!("@{author}") })]);
        let number = format!("#{}", ticket["number"]);
        let mut icon = kit::icon(glyph, color);
        icon["tooltip"] = ticket["state"].clone();
        let mut row = kit::Row { id, title: text(ticket, "title"), subtitle: &number, icon, accessories, actions }.build();
        if self.preview {
            kit::aside(&mut row, &format!("## {}\n\n{}", ui::escape_markdown(text(ticket, "title")), text(ticket, "body")), vec![]);
        }
        row
    }
}

fn distance(branch: &Value) -> String {
    let count = |key: &str| branch[key].as_u64().unwrap_or(0);
    match (count("ahead"), count("behind")) {
        _ if branch["compared"] != true => String::new(),
        (0, 0) => "Identical".into(),
        (ahead, 0) => format!("{ahead} ahead"),
        (0, behind) => format!("{behind} behind"),
        (ahead, behind) => format!("{ahead} ahead, {behind} behind"),
    }
}

fn section(title: &str, count: String, rows: Vec<Value>) -> Value {
    let mut section = ui::section(title, rows);
    section["props"]["subtitle"] = json!(count);
    section
}

/// A repository fits when its owner is one of `user:a org:b`, or when there is no filter.
fn belongs(filter: &str, owner: &str) -> bool {
    let mut owners = filter.split_whitespace().filter_map(|part| part.split_once(':')).map(|(_, login)| login).peekable();
    owners.peek().is_none() || owners.any(|login| login.eq_ignore_ascii_case(owner))
}

// --- Views ------------------------------------------------------------------------------------

pub fn draw_repositories(prefs: &Value, screen: &Value, view: &mut View) -> Page {
    let (query, filter) = (text(screen, "query"), text(screen, "filter"));
    let mut start = vec![view.action("Start an Empty Workspace", "empty", Value::Null), view.action("Configure Workspace", "configure", Value::Null)];
    kit::key(view, "e");
    start.push(view.action("Refresh", "refresh", Value::Null));
    let accessories = vec![size(prefs, screen, EMPTY)];
    let mut children = vec![kit::Row { id: "empty", title: "Empty Workspace", icon: kit::icon("＋", "raycast-orange"), accessories, actions: start, ..kit::Row::default() }.build()];

    let recent = Drawer { prefs, screen, recent: true, preview: false };
    if query.is_empty() {
        let rows: Vec<Value> = ["branches", "pulls", "issues"].iter().flat_map(|kind| recent.rows(view, kind, |_| false)).collect();
        if !rows.is_empty() {
            children.push(section("Recent Contexts", rows.len().to_string(), rows));
        }
    }
    let rows = recent.rows(view, "repositories", |repo| !belongs(filter, text(repo, "owner")) || !kit::matches(query, text(repo, "full")));
    if !rows.is_empty() {
        children.push(section("Recent Repositories", rows.len().to_string(), rows));
    }
    let found = Drawer { recent: false, ..recent };
    let known = array(&screen["shared"]["recent"]["repositories"]);
    let rows = found.rows(view, "repositories", |repo| known.iter().any(|one| one["id"] == repo["id"]));
    if !rows.is_empty() {
        children.push(section(if query.is_empty() { "Found Repositories" } else { "Search Results" }, rows.len().to_string(), rows));
    }
    let mut root = kit::searchable(screen, "Search in public and private repositories", false, children);
    root["props"]["searchBarAccessory"] = filters(screen, view);
    Page::new("Open in Gitpod", root)
}

fn filters(screen: &Value, view: &mut View) -> Value {
    let viewer = &screen["shared"]["viewer"];
    let (login, organizations) = (text(viewer, "login"), kit::strings(&viewer["organizations"]));
    let mut options = vec![(String::new(), "All Repositories".to_owned())];
    if !login.is_empty() {
        let others: String = organizations.iter().map(|name| format!(" org:{name}")).collect();
        options.push((format!("user:{login}{others}"), "My Repositories".into()));
        if !organizations.is_empty() {
            options.push((format!("user:{login}"), login.into()));
        }
        options.extend(organizations.into_iter().map(|name| (format!("org:{name}"), name)));
    }
    view.dropdown("Filter Repositories", text(screen, "filter"), "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str())))
}

pub fn draw_repository(prefs: &Value, screen: &Value, view: &mut View) -> Page {
    let preview = screen["preview"] == true;
    let drawer = Drawer { prefs, screen, recent: false, preview };
    let mut children = vec![];
    for (kind, title, one) in [("branches", "Branches", "Branch"), ("pulls", "Pull Requests", "Pull Request"), ("issues", "Issues", "Issue")] {
        let rows = drawer.rows(view, kind, |_| false);
        if !rows.is_empty() {
            let count = if kind == "branches" && rows.len() != 1 { format!("{} Branches", rows.len()) } else { kit::plural(rows.len(), one) };
            children.push(section(title, count, rows));
        }
    }
    if children.is_empty() {
        let refresh = kit::refresh(view);
        children.push(kit::nothing(screen, "Nothing Found", "This repository has no branches, open pull requests or issues that you can see.", &[refresh]));
    }
    let hint = "Filter `/me` for your stuff, `/b` for branches, `/p` for pull requests, `/i` for issues";
    let mut root = kit::searchable(screen, hint, false, children);
    root["props"]["isShowingDetail"] = json!(preview);
    Page::new(text(&screen["repo"], "full"), root)
}

pub fn draw_configure(prefs: &Value, screen: &Value, view: &mut View) -> Page {
    let now = wanted(prefs, screen, EMPTY);
    let choice = |id: &str, title: &str, options: Value| {
        let first = options[0][0].clone();
        let known = array(&options).iter().any(|option| option[0] == now[id]);
        kit::field("Dropdown", id, title, screen, if known { now[id].clone() } else { first }, json!({"options": options}))
    };
    let fields = vec![
        choice("preferredEditor", "Preferred Editor", json!([["code-desktop", "VS Code Desktop"], ["code", "VS Code Browser"]])),
        kit::field("Checkbox", "useLatest", "", screen, json!(now["useLatest"] == true), json!({"label": "Latest Release (Unstable)"})),
        choice("preferredEditorClass", "Workspace Class", json!([["g1-standard", "Standard"], ["g1-large", "Large"]])),
        kit::describe("", "Used for workspaces that are started with an access token. Without one, Gitpod asks in the browser."),
    ];
    let save = view.submit("Set Repository Preferences", "save", Value::Null);
    Page::new(EMPTY, kit::form(fields, vec![save]))
}

// --- Actions ----------------------------------------------------------------------------------

fn picked(screen: &Value, data: &Value) -> Result<(String, Value), Fault> {
    let kind = text(data, "kind");
    let list = if data["from"] == "recent" { &screen["shared"]["recent"][kind] } else { &screen["found"][kind] };
    let item = index(&data["at"]).and_then(|at| array(list).get(at)).ok_or("This row is gone. Refresh the list and try again.")?;
    Ok((kind.to_owned(), item.clone()))
}

fn address_of(kind: &str, item: &Value) -> Result<String, Fault> {
    let found = match kind {
        "repositories" => github::address(text(item, "full"), std::iter::empty()),
        "branches" => github::address(text(item, "repo"), std::iter::once("tree").chain(text(item, "name").split('/'))),
        _ => Some(text(item, "url").to_owned()),
    };
    found.ok_or_else(|| "This has no address on GitHub.".into())
}

/// Starts a workspace, or opens the page of Gitpod that does when there is no access token.
async fn launch(ctx: &ExtensionContext, prefs: &Value, screen: &Value, url: &str, repository: &str) -> Result<After, Fault> {
    if ona::has_token(prefs) {
        let class = text(wanted(prefs, screen, repository), "preferredEditorClass");
        Ona::new(prefs)?.create(url, class).await?;
        return Ok(After::Push(workspaces::home()));
    }
    ui::open_url(ctx, &format!("{}/#{url}", ona::website(prefs)?)).await?;
    kit::said("Launching Your Workspace", "Choose where it runs in the browser")
}

fn named(kind: &str, item: &Value) -> String {
    match kind {
        "repositories" => format!("“{}”", text(item, "full")),
        "branches" => format!("“{}”", text(item, "name")),
        "pulls" => format!("PR #{}", item["number"]),
        _ => format!("Issue #{}", item["number"]),
    }
}

pub async fn act(ctx: &ExtensionContext, prefs: &Value, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "filter" => {
            let filter = ui::clean_line(kit::given(payload, "value"), 4000);
            screen["filter"] = json!(filter);
            remember_filter(ctx, &filter).await?;
            return Ok(After::Reload);
        }
        "preview" => {
            screen["preview"] = data.clone();
            return Ok(After::Redraw);
        }
        "empty" => return launch(ctx, prefs, screen, "https://github.com/gitpod-io/empty", EMPTY).await,
        "configure" => return Ok(After::Push(kit::screen("configure", json!({})))),
        "save" => return save(ctx, payload, screen).await,
        _ => {}
    }
    let (kind, item) = picked(screen, data)?;
    if verb == "forget" {
        screen["shared"]["recent"] = recent::forget(ctx, &kind, item.clone()).await?;
        return kit::said("Removed from Recents", named(&kind, &item));
    }
    let url = address_of(&kind, &item)?;
    screen["shared"]["recent"] = recent::visit(ctx, &kind, item.clone()).await?;
    match verb {
        "enter" => Ok(After::Push(kit::screen("repository", json!({"server": true, "repo": item})))),
        "remember" => kit::said("Added to Recents", named(&kind, &item)),
        "github" => {
            ui::open_url(ctx, &url).await?;
            Ok(After::Redraw)
        }
        _ => {
            let repository = text(&item, if kind == "repositories" { "full" } else { "repo" });
            launch(ctx, prefs, screen, &url, repository).await
        }
    }
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let one_of = |id: &str, known: [&str; 2]| known.into_iter().find(|value| *value == kit::given(payload, id)).unwrap_or(known[0]).to_owned();
    let chosen = json!({
        "preferredEditor": one_of("preferredEditor", ["code-desktop", "code"]),
        "preferredEditorClass": one_of("preferredEditorClass", ["g1-standard", "g1-large"]),
        "useLatest": payload["formValues"]["useLatest"] == true,
    });
    let all = kit::change(ctx, CHOICES, move |store| {
        if !store["workspaces"].is_object() {
            store["workspaces"] = json!({});
        }
        store["workspaces"][EMPTY] = chosen;
        Ok(store["workspaces"].clone())
    })
    .await?;
    screen["shared"]["workspaces"] = all;
    kit::done("Preferences Saved", "Used for the next empty workspace")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_names_owners() {
        assert!(belongs("", "x") && belongs("user:me org:Acme", "acme") && belongs("user:me", "me"));
        assert!(!belongs("user:me org:acme", "acm") && !belongs("org:acme", "me"));
    }

    #[test]
    fn a_branch_says_how_far_it_is() {
        let of = |ahead: u64, behind: u64| distance(&json!({"compared": true, "ahead": ahead, "behind": behind}));
        assert_eq!([of(0, 0), of(2, 0), of(0, 3), of(1, 1)], ["Identical", "2 ahead", "3 behind", "1 ahead, 1 behind"]);
        assert_eq!(distance(&json!({})), "");
    }

    #[test]
    fn rows_that_are_gone_are_an_error() {
        let screen = json!({"found": {"branches": [{"name": "fix/ü", "repo": "a/b"}]}});
        let (kind, item) = picked(&screen, &json!({"from": "found", "kind": "branches", "at": 0})).unwrap();
        assert_eq!(address_of(&kind, &item).unwrap(), "https://github.com/a/b/tree/fix/%C3%BC");
        assert!(picked(&screen, &json!({"from": "recent", "kind": "branches", "at": 0})).is_err() && picked(&screen, &json!(null)).is_err());
        assert!(address_of("branches", &json!({"repo": "../x", "name": "y"})).is_err());
    }
}
