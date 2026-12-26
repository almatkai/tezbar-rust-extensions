//! MultiForce: opens the Salesforce orgs that the user is logged in to.
//!
//! The original carries Salesforce's own library, which shares its log-ins with the Salesforce CLI.
//! Here the installed CLI does that work, so no access token is ever read or kept by this port. The
//! one-time address that opens an org goes straight to the browser and is never shown.
use crate::kit::{self, text, After, App, Errors, Fault, Page, Row, View};
use crate::places;
use crate::process::{Job, Trouble};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const STORE: &str = "orgs";
const HOME: &str = "/lightning/page/home";
const SETUP: &str = "/lightning/setup/SetupOneHome/home";
const CUSTOM: &str = "Custom";
const MISC: &str = "Miscellaneous Orgs";
const NEW_SECTION: &str = "New Section";
const COLOR: &str = "#0000FF";
const DOWNLOAD: &str = "https://developer.salesforce.com/tools/salesforcecli";
/// Seconds for the log-in in the browser. The app itself gives up after five minutes.
const LOGIN: u64 = 280;

struct MultiForce;

/// Runs the Salesforce CLI and returns the `result` of its JSON.
async fn sf(args: &[String], seconds: u64) -> Result<Value, Fault> {
    let find = || (places::program("sf"), places::home());
    let (program, home) = kit::aside_work(find).await?;
    let program = program.ok_or_else(|| {
        Fault::titled("Salesforce CLI Needed", "MultiForce uses the Salesforce CLI (the program sf), which was not found on this computer. Install it, then refresh.").with("Get the Salesforce CLI", "open", DOWNLOAD)
    })?;
    let output = Job::new(&program, args, &home).set("SF_DISABLE_LOG_FILE", "true").seconds(seconds).run().await?;
    let mut answer = answer(&output.stdout);
    if output.success && answer.is_object() && answer["status"].as_i64().unwrap_or(0) == 0 {
        return Ok(answer["result"].take());
    }
    let said = kit::line(text(&answer, "message"));
    Err(Fault::titled("Salesforce CLI", if said.is_empty() { format!("The Salesforce CLI failed: {}", output.reason()) } else { said }))
}

/// The JSON in the output. A notice may stand in front of it.
fn answer(output: &str) -> Value {
    let start = output.find('{').unwrap_or(output.len());
    serde_json::from_str(&output[start..]).unwrap_or_default()
}

fn args(words: &[&str], more: &[String]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).chain(more.iter().cloned()).chain(["--json".to_owned()]).collect()
}

/// The orgs in `org list auth`, with the last day of those that `org list` knows to expire.
fn orgs_of(auth: &Value, all: Option<&Value>) -> Vec<Value> {
    let mut ends: HashMap<&str, &str> = HashMap::new();
    for org in all.map(|all| kit::array(&all["scratchOrgs"])).unwrap_or_default() {
        ends.insert(text(org, "username"), text(org, "expirationDate"));
    }
    let mut found = vec![];
    for org in kit::array(auth).iter().take(5000) {
        let username = text(org, "username");
        if username.is_empty() {
            continue;
        }
        let alias = text(org, "alias").split(',').map(str::trim).find(|alias| !alias.is_empty()).unwrap_or(username);
        let mut row = json!({"username": username, "alias": alias, "instanceUrl": text(org, "instanceUrl")});
        if all.is_some() {
            row["expirationDate"] = json!(ends.get(username).filter(|end| date(end).is_some()));
        }
        found.push(row);
    }
    sorted(found)
}

/// What the Salesforce CLI is logged in to.
async fn known() -> Result<Vec<Value>, Fault> {
    let (auth, all) = (args(&["org", "list", "auth"], &[]), args(&["org", "list", "--all", "--skip-connection-status"], &[]));
    let (auth, all) = tokio::join!(sf(&auth, 60), sf(&all, 60));
    // Without the second list only the days until an org expires are missing.
    Ok(orgs_of(&auth?, all.ok().as_ref()))
}

/// Sorted by alias; of two entries for one user the later one stays.
fn sorted(orgs: Vec<Value>) -> Vec<Value> {
    let mut orgs: Vec<Value> = orgs.into_iter().filter(|org| !text(org, "username").is_empty()).collect();
    let mut seen = HashSet::new();
    orgs.reverse();
    orgs.retain(|org| seen.insert(text(org, "username").to_owned()));
    orgs.reverse();
    orgs.sort_by_cached_key(|org| text(org, "alias").to_lowercase());
    orgs
}

fn differ(known: &[Value], stored: &[Value]) -> bool {
    let aliases = |orgs: &[Value]| orgs.iter().map(|org| text(org, "alias").to_owned()).collect::<HashSet<_>>();
    known.len() != stored.len() || aliases(known) != aliases(stored)
}

/// The stored orgs that the CLI still knows, with its newer facts, and those that are new.
fn combined(stored: &[Value], known: &[Value]) -> Vec<Value> {
    let merged = known.iter().map(|new| {
        let old = stored.iter().find(|old| old["username"] == new["username"]).and_then(Value::as_object);
        let mut org = old.cloned().unwrap_or_default();
        org.extend(new.as_object().into_iter().flatten().map(|(name, value)| (name.clone(), value.clone())));
        Value::Object(org)
    });
    sorted(merged.collect())
}

async fn stored(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(sorted(kit::array(&sdk::read_store(ctx, STORE).await?["orgs"]).to_vec()))
}

/// Changes the stored orgs and returns them.
async fn change(ctx: &ExtensionContext, edit: impl FnOnce(Vec<Value>) -> Vec<Value> + Send + 'static) -> Result<Vec<Value>, Fault> {
    let edit = move |store: &mut Value| {
        let orgs = sorted(edit(sorted(kit::array(&store["orgs"]).to_vec())));
        *store = json!({"orgs": orgs});
        Ok(())
    };
    sdk::update_store(ctx, STORE, edit).await?;
    stored(ctx).await
}

/// Puts `org` in the place of the one with the same user name.
async fn put(ctx: &ExtensionContext, org: Value) -> Result<Vec<Value>, Fault> {
    let edit = move |mut orgs: Vec<Value>| {
        orgs.retain(|other| other["username"] != org["username"]);
        orgs.push(org);
        orgs
    };
    change(ctx, edit).await
}

/// Results of the comparison with the CLI: for every session the number of its last check.
type Checks = HashMap<String, (u64, Vec<Value>)>;

fn checks() -> MutexGuard<'static, Checks> {
    static CHECKS: OnceLock<Mutex<Checks>> = OnceLock::new();
    kit::lock(CHECKS.get_or_init(Mutex::default))
}

/// Compares with the CLI in the background, because that takes seconds. Returns the number of the check.
fn compare(ctx: &ExtensionContext, session: &str) -> Result<u64, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let (session, shared) = (session.to_owned(), ctx.clone());
    ctx.spawn(async move {
        // Without an answer the stored orgs are shown as they are.
        if let Ok(orgs) = known().await {
            checks().insert(session, (number, orgs));
            let _ = shared.invalidate();
        }
    })?;
    Ok(number)
}

/// What the CLI knows, if that differs from what is on screen.
fn changes(screen: &Value) -> Option<Vec<Value>> {
    let checks = checks();
    let (number, orgs) = checks.get(text(screen, "session"))?;
    (screen["check"] == *number && differ(orgs, kit::array(&screen["rows"]))).then(|| orgs.clone())
}

fn name(org: &Value) -> &str {
    if text(org, "label").is_empty() { text(org, "alias") } else { text(org, "label") }
}

fn section(org: &Value) -> &str {
    if text(org, "section").is_empty() { MISC } else { text(org, "section") }
}

fn date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()
}

/// A warning about a scratch org that ends within a week.
fn ending(raw: &str, today: NaiveDate) -> Option<Value> {
    let days = date(raw)?.signed_duration_since(today).num_days();
    match days {
        ..=0 => Some(kit::tag("Scratch org has expired", "red")),
        1..=7 => Some(kit::tag(format!("Scratch org expires in {days} day{}", if days == 1 { "" } else { "s" }), "yellow")),
        _ => None,
    }
}

/// A color as `#RRGGBB`, the only form the app draws, from any form that the user may enter.
fn painted(raw: &str) -> Option<String> {
    let digits = raw.strip_prefix('#').filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))?;
    match digits.len() {
        3 | 4 => Some(digits.chars().take(3).fold("#".to_owned(), |color, digit| format!("{color}{digit}{digit}"))),
        6 | 8 => Some(format!("#{}", digits.get(..6)?)),
        _ => None,
    }
}

fn open_action(view: &mut View, org: &Value, path: &str) -> String {
    let (title, letter) = match path {
        HOME => ("Open Home", "h"),
        SETUP => ("Open Setup", "s"),
        _ => ("Open", ""),
    };
    let id = view.action(title, "org", json!({"org": org, "path": path}));
    if !letter.is_empty() {
        kit::key(view, letter);
    }
    id
}

fn row(org: &Value, prefix: &str, add: &str, again: &str, view: &mut View) -> Value {
    let path = text(org, "openToPath");
    let edit = |view: &mut View| {
        let id = view.action("Edit", "push", json!({"kind": "edit", "org": org}));
        kit::key(view, "return");
        id
    };
    let mut actions = vec![open_action(view, org, path), edit(view)];
    actions.extend([HOME, SETUP].into_iter().filter(|other| *other != path).map(|other| open_action(view, org, other)));
    actions.push(add.to_owned());
    actions.push(kit::danger(view, "Delete", "delete", org.clone()));
    kit::shortcut(view, &["ctrl"], "x");
    actions.push(again.to_owned());
    let alias = text(org, "alias");
    let title = if text(org, "label").is_empty() { alias.to_owned() } else { format!("{} ({alias})", text(org, "label")) };
    let color = painted(text(org, "color")).unwrap_or_else(|| COLOR.into());
    let accessories = ending(text(org, "expirationDate"), chrono::Local::now().date_naive()).into_iter().collect();
    Row { id: &format!("{prefix}-{}", text(org, "username")), title: &title, icon: kit::tinted("☁", &color), accessories, actions, ..Row::default() }.build()
}

fn list(screen: &Value, view: &mut View) -> Page {
    let add = view.action("Add", "push", json!({"kind": "add"}));
    kit::key(view, "n");
    let again = kit::refresh(view);
    let changed = changes(screen).is_some();
    if kit::array(&screen["rows"]).is_empty() && !changed {
        let markdown = "# Welcome to MultiForce\n\nOpen your Salesforce orgs from here.\n\nNo org is known yet. Press **Enter** to add the first one.";
        return Page::new("MultiForce", kit::detail(markdown, &[], vec![add, again]));
    }
    let (rows, more) = kit::matching(screen, |org| format!("{} {}", text(org, "label"), text(org, "alias")));
    let mut items = vec![];
    if changed {
        let resolve = view.action("Resolve", "resolve", Value::Null);
        items.push(Row { id: "changes", title: "Org Changes Available", subtitle: "Some of your orgs are out of sync with Salesforce.", icon: kit::tinted("⚠", "#EAB308"), actions: vec![resolve, again.clone()], ..Row::default() }.build());
    }
    let mut recent: Vec<&Value> = rows.iter().copied().filter(|org| org["lastViewedAt"].as_i64().is_some_and(|at| at > 0)).collect();
    recent.sort_by_key(|org| std::cmp::Reverse(org["lastViewedAt"].as_i64()));
    let recent: Vec<Value> = recent.into_iter().take(3).map(|org| row(org, "recent", &add, &again, view)).collect();
    if !recent.is_empty() {
        items.push(ui::section("Recently Used", recent));
    }
    let mut sections: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for org in rows {
        let item = row(org, "org", &add, &again, view);
        sections.entry(section(org)).or_default().push(item);
    }
    items.extend(sections.into_iter().map(|(title, rows)| ui::section(&kit::line(title), rows)));
    let items = kit::rows_or(items, "No Orgs Found", "Nothing here matches the search.", &[add, again]);
    Page::new("MultiForce", kit::list(items, kit::searched("Search orgs", screen, more)))
}

/// A dropdown that decides which other fields the form has.
fn deciding(id: &str, title: &str, screen: &Value, default: &str, options: Value, info: &str, view: &mut View) -> (String, Value) {
    let chosen = screen["values"][id].as_str().unwrap_or(default).to_owned();
    let extra = json!({"options": options, "value": chosen, "info": info, "actionId": kit::live(view, id)});
    let field = kit::field("Dropdown", id, title, screen, json!(default), extra);
    (chosen, field)
}

/// The fields that the forms for adding and for changing an org share.
fn shared(screen: &Value, org: &Value, view: &mut View) -> Vec<Value> {
    let hint = |placeholder: &str, info: &str| json!({"placeholder": placeholder, "info": info});
    let path = text(org, "openToPath");
    let (standard, own) = if path.is_empty() || [HOME, SETUP].contains(&path) { (if path.is_empty() { HOME } else { path }, "") } else { (CUSTOM, path) };
    let color = if text(org, "color").is_empty() { COLOR } else { text(org, "color") };
    let mut fields = vec![
        kit::field("TextField", "label", "Label", screen, json!(text(org, "label")), hint("My Org", "A name for this org in the list.")),
        kit::field("TextField", "color", "Color", screen, json!(color), hint(COLOR, "The color of the cloud beside this org, as a HEX value.")),
    ];
    let paths = json!([[HOME, "Lightning Home"], [SETUP, "Setup Home"], [CUSTOM, CUSTOM]]);
    let (chosen, field) = deciding("openToPath", "Open To", screen, standard, paths, "The page that opens after the log-in.", view);
    fields.push(field);
    if chosen == CUSTOM {
        let info = "The page to open, without the address of the org.";
        fields.push(kit::field("TextField", "customPath", "Custom Path", screen, json!(own), hint("/lightning/o/Account/list?filterName=__Recent", info)));
    }
    let mut names = vec![MISC];
    for name in kit::array(&screen["sections"]).iter().filter_map(Value::as_str).chain([NEW_SECTION]) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let names = names.into_iter().map(|name| json!([name, name])).collect();
    let (chosen, field) = deciding("section", "Section", screen, section(org), names, "Groups the orgs in the list.", view);
    fields.push(field);
    if chosen == NEW_SECTION {
        fields.push(kit::field("TextField", "newSectionName", "New Section Name", screen, json!(""), hint("", "It can be chosen for other orgs, too.")));
    }
    fields
}

fn add_form(screen: &Value, view: &mut View) -> Page {
    let types = json!([["sandbox", "Sandbox"], ["custom", "Custom"], ["prod", "Production"], ["dev", "Developer Hub"]]);
    let (kind, field) = deciding("type", "Org Type", screen, "sandbox", types, "Choose Custom for an org with an address of its own.", view);
    let mut fields = vec![kit::describe("Add an Org", "When you submit this form, Salesforce asks you to log in in the browser. Finish that within four minutes."), field];
    let hint = |placeholder: &str, info: &str| json!({"placeholder": placeholder, "info": info});
    if kind == "custom" {
        fields.push(kit::field("TextField", "url", "Custom URL", screen, json!(""), hint("https://my-custom-org.sandbox.my.salesforce.com", "The address where you log in to this org.")));
    }
    fields.push(kit::field("TextField", "alias", "Org Alias", screen, json!(""), hint("my-development-org", "Tells your orgs apart, also in the Salesforce CLI and in VS Code.")));
    fields.extend(shared(screen, &Value::Null, view));
    Page::new("Add an Org", kit::form(fields, vec![view.submit("Add", "add", Value::Null)]))
}

fn edit_form(screen: &Value, view: &mut View) -> Page {
    let org = &screen["org"];
    let mut fields = vec![
        kit::describe("Org URL", &kit::line(text(org, "instanceUrl"))),
        kit::describe("Username", &kit::line(text(org, "username"))),
        kit::describe("Org Alias", &kit::line(text(org, "alias"))),
    ];
    if let Some(end) = date(text(org, "expirationDate")) {
        fields.push(kit::describe("Expiration Date", &end.format("%A, %-d %B %Y").to_string()));
    }
    fields.extend(shared(screen, org, view));
    Page::new(format!("Update {}", kit::line(name(org))), kit::form(fields, vec![view.submit("Save", "save", Value::Null)]))
}

/// The shared fields of a form, checked, as facts of an org.
fn read(payload: &Value) -> (Value, Errors) {
    let mut errors: Errors = vec![];
    let mut wrong = |field: &str, message: &str| errors.push((field.into(), message.into()));
    let color = kit::entry(payload, "color");
    if painted(color).is_none() {
        wrong("color", "A valid HEX color is required, such as #0000FF");
    }
    let (chosen, own) = (kit::entry(payload, "openToPath"), kit::entry(payload, "customPath"));
    let path = if chosen == CUSTOM { own } else { chosen };
    if chosen == CUSTOM && (!own.starts_with('/') || own.starts_with("//") || own.contains(char::is_control)) {
        wrong("customPath", "Enter a path that starts with one slash, such as /lightning/page/home");
    } else if chosen != CUSTOM && ![HOME, SETUP].contains(&chosen) {
        wrong("openToPath", "Choose a page");
    }
    let (chosen, new) = (kit::entry(payload, "section"), kit::entry(payload, "newSectionName"));
    let group = if chosen == NEW_SECTION { new } else { chosen };
    if group.is_empty() {
        wrong(if chosen == NEW_SECTION { "newSectionName" } else { "section" }, "Name the section");
    }
    let facts = json!({"label": kit::line(kit::entry(payload, "label")), "color": color, "openToPath": path, "section": kit::line(group)});
    (facts, errors)
}

/// Where to log in. None leaves it to the CLI.
fn login_address(kind: &str, own: &str) -> Result<Option<String>, &'static str> {
    match kind {
        "sandbox" => Ok(Some("https://test.salesforce.com".into())),
        "prod" => Ok(Some("https://login.salesforce.com".into())),
        "dev" => Ok(None),
        "custom" => {
            let good = |url: &Url| url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty() && url.password().is_none();
            Url::parse(own).ok().filter(good).map(|url| Some(url.as_str().trim_end_matches('/').to_owned())).ok_or("Enter an address that starts with https://")
        }
        _ => Err("Choose the type of the org"),
    }
}

async fn add(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let (facts, mut errors) = read(payload);
    let alias = kit::entry(payload, "alias").to_owned();
    if alias.is_empty() || alias.contains([',', '"', '\'']) || alias.contains(char::is_control) || alias.len() > 200 {
        errors.push(("alias".into(), "Enter an alias without commas or quotation marks".into()));
    } else if stored(ctx).await?.iter().any(|org| text(org, "alias") == alias) {
        errors.push(("alias".into(), "This alias is already used".into()));
    }
    let kind = kit::entry(payload, "type");
    let address = login_address(kind, kit::entry(payload, "url")).unwrap_or_else(|error| {
        errors.push((if kind == "custom" { "url" } else { "type" }.into(), error.into()));
        None
    });
    kit::check(screen, errors)?;
    let mut words = vec![format!("--alias={alias}")];
    words.extend(address.map(|address| format!("--instance-url={address}")));
    let done = sf(&args(&["org", "login", "web"], &words), LOGIN).await.map_err(|fault| match Fault::from(Trouble::Late(LOGIN)) == fault {
        true => Fault::titled("Not Logged In", "The log-in in the browser was not finished in time. Try again."),
        false => fault,
    })?;
    let username = text(&done, "username");
    if username.is_empty() {
        return Err(Fault::titled("Unexpected Answer", "The Salesforce CLI did not say who is logged in. Refresh the list to see whether the org is there."));
    }
    // Everything else in the answer, such as its tokens, is dropped here.
    let mut org = json!({"username": username, "alias": alias, "instanceUrl": text(&done, "instanceUrl")});
    for (fact, value) in facts.as_object().into_iter().flatten() {
        org[fact] = value.clone();
    }
    let shown = name(&org).to_owned();
    put(ctx, org).await?;
    Ok(After::Done("Org Added".into(), shown))
}

async fn open(ctx: &ExtensionContext, org: &Value, path: &str, screen: &mut Value) -> Result<After, Fault> {
    let target = if path.is_empty() { HOME } else { path };
    let words = [format!("--target-org={}", text(org, "username")), format!("--path={target}"), "--url-only".to_owned()];
    let done = sf(&args(&["org", "open"], &words), 90).await?;
    let good = |url: &Url| url.scheme() == "https" && url.host_str().is_some();
    let url = Url::parse(text(&done, "url")).ok().filter(good).ok_or_else(|| Fault::titled("Unexpected Answer", "The Salesforce CLI gave no address to open."))?;
    let opened = sdk::open(ctx, url.as_str()).await.map_err(|_| "Tezbar could not open the browser")?;
    ui::checked(opened, "Tezbar could not open the browser")?;
    let (username, now) = (org["username"].clone(), chrono::Utc::now().timestamp_millis());
    let edit = move |mut orgs: Vec<Value>| {
        for org in orgs.iter_mut().filter(|org| org["username"] == username) {
            org["lastViewedAt"] = json!(now);
        }
        orgs
    };
    // The browser is open already; losing the note only changes the order of the list.
    if let Ok(orgs) = change(ctx, edit).await {
        screen["rows"] = orgs.into();
    }
    let place = match path {
        HOME => " Home",
        SETUP => " Setup",
        _ => "",
    };
    Ok(After::Said("Opened in Browser".into(), format!("{}{place}", kit::line(name(org)))))
}

async fn delete(ctx: &ExtensionContext, org: &Value) -> Result<After, Fault> {
    let shown = kit::line(name(org));
    let message = "Deleting will log you out in MultiForce, VS Code, and the Salesforce CLI. You can always add this org again later.";
    if !kit::confirm(ctx, &format!("Delete {shown}?"), message, "Delete").await? {
        return Ok(After::Stay);
    }
    let words = [format!("--target-org={}", text(org, "username")), "--no-prompt".to_owned()];
    sf(&args(&["org", "logout"], &words), 60).await.map_err(|fault| Fault { title: "Failed to Delete".into(), message: format!("{} Refresh the list to compare it with the Salesforce CLI.", fault.message), ..fault })?;
    let username = org["username"].clone();
    let edit = move |mut orgs: Vec<Value>| {
        orgs.retain(|other| other["username"] != username);
        orgs
    };
    change(ctx, edit).await?;
    Ok(After::Changed("Org Deleted".into(), shown))
}

impl App for MultiForce {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "list", "local": true, "session": payload["sessionId"]})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let mut orgs = stored(ctx).await?;
        if text(screen, "kind") != "list" {
            let mut sections: Vec<&str> = orgs.iter().map(section).collect();
            sections.sort_unstable();
            sections.dedup();
            screen["sections"] = json!(sections);
            return Ok(());
        }
        screen["check"] = Value::Null;
        if orgs.is_empty() {
            // Nothing to show yet, so wait for the CLI and take over what it knows.
            let found = known().await?;
            if !found.is_empty() {
                orgs = change(ctx, move |stored| combined(&stored, &found)).await?;
            }
        } else {
            screen["check"] = json!(compare(ctx, text(screen, "session"))?);
        }
        screen["rows"] = orgs.into();
        Ok(())
    }

    fn tick(&self, _: &Value, screen: &Value) -> bool {
        // A form must not be drawn again while somebody fills it in; the list below gets its turn later.
        text(screen, "kind") == "list" && !screen["fault"].is_object() && changes(screen).is_some()
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "add" => add_form(screen, view),
            "edit" => edit_form(screen, view),
            _ => list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            // The dropdowns that decide about other fields.
            "type" | "openToPath" | "section" => {
                screen["values"][verb] = payload["formValues"]["value"].clone();
                Ok(After::Redraw)
            }
            "org" => open(ctx, &data["org"], text(&data, "path"), screen).await,
            "add" => add(ctx, payload, screen).await,
            "save" => {
                kit::typed(screen, payload);
                let (facts, errors) = read(payload);
                kit::check(screen, errors)?;
                let username = screen["org"]["username"].clone();
                let edit = move |mut orgs: Vec<Value>| {
                    for org in orgs.iter_mut().filter(|org| org["username"] == username) {
                        for (fact, value) in facts.as_object().into_iter().flatten() {
                            org[fact] = value.clone();
                        }
                    }
                    orgs
                };
                change(ctx, edit).await?;
                Ok(After::Done("Org Saved".into(), kit::line(text(&screen["org"], "alias"))))
            }
            "delete" => delete(ctx, &data).await,
            "resolve" => {
                let known = changes(screen).ok_or_else(Fault::unknown)?;
                let orgs = change(ctx, move |stored| combined(&stored, &known)).await?;
                screen["rows"] = orgs.into();
                Ok(After::Said("Orgs Updated".into(), "The list matches the Salesforce CLI again".into()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        checks().remove(text(&state["stack"][0], "session"));
        return Ok(sdk::unchanged());
    }
    kit::serve(&MultiForce, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_become_six_digits() {
        let read = ["#0f0", "#0f08", "#12aBcd", "#12aBcd80"].map(|raw| painted(raw).unwrap_or_default());
        assert_eq!(read, ["#00ff00", "#00ff00", "#12aBcd", "#12aBcd"]);
        for bad in ["", "#", "red", "#12", "#12345", "#gggggg", "0000ff", "#ааа"] {
            assert_eq!(painted(bad), None, "{bad}");
        }
    }

    #[test]
    fn scratch_orgs_warn_within_a_week() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let tag = |raw: &str| ending(raw, today).map(|tag| (text(&tag["tag"], "value").to_owned(), text(&tag["tag"], "color").to_owned()));
        assert_eq!(tag("2026-03-01"), Some(("Scratch org has expired".into(), "red".into())));
        assert_eq!(tag("2026-03-02"), Some(("Scratch org expires in 1 day".into(), "yellow".into())));
        assert_eq!(tag("2026-03-08").unwrap().0, "Scratch org expires in 7 days");
        for none in ["2026-03-09", "", "soon", "2026-13-01", "дата дата"] {
            assert_eq!(tag(none), None, "{none}");
        }
    }

    #[test]
    fn the_lists_of_the_cli_become_orgs() {
        let auth = json!([{"alias": "b, bb", "username": "b@x.test", "instanceUrl": "https://b.test", "accessToken": "secret"}, {"username": "a@x.test"}, {"alias": "ghost"}, 5]);
        let all = json!({"scratchOrgs": [{"username": "b@x.test", "expirationDate": "2026-03-09"}, {"username": "a@x.test", "expirationDate": "never"}]});
        let orgs = orgs_of(&auth, Some(&all));
        assert_eq!(orgs, [
            json!({"username": "a@x.test", "alias": "a@x.test", "instanceUrl": "", "expirationDate": null}),
            json!({"username": "b@x.test", "alias": "b", "instanceUrl": "https://b.test", "expirationDate": "2026-03-09"}),
        ]);
        assert!(orgs_of(&auth, None)[0].get("expirationDate").is_none());
        assert!(orgs_of(&json!("x"), Some(&json!([]))).is_empty());
    }

    #[test]
    fn resolving_keeps_what_the_user_chose() {
        let stored = [json!({"username": "a", "alias": "old", "label": "Мой", "color": "#fff", "expirationDate": "2026-03-09"}), json!({"username": "gone", "alias": "g"})];
        let known = [json!({"username": "a", "alias": "new", "instanceUrl": "u"}), json!({"username": "c", "alias": "c"})];
        assert!(differ(&known, &stored));
        let both = combined(&stored, &known);
        assert_eq!(both, [json!({"username": "c", "alias": "c"}), json!({"username": "a", "alias": "new", "label": "Мой", "color": "#fff", "instanceUrl": "u", "expirationDate": "2026-03-09"})]);
        assert!(!differ(&known, &both));
    }

    #[test]
    fn addresses_and_answers() {
        assert_eq!(login_address("dev", ""), Ok(None));
        assert_eq!(login_address("custom", "https://a.my.salesforce.com/").unwrap().as_deref(), Some("https://a.my.salesforce.com"));
        for bad in ["", "http://a.test", "https://me@a.test", "a.test"] {
            assert!(login_address("custom", bad).is_err(), "{bad}");
        }
        assert_eq!(answer("Warning: old version\n{\"status\": 0}")["status"], 0);
        assert!(answer("").is_null() && answer("нет").is_null() && answer("{").is_null());
    }
}
