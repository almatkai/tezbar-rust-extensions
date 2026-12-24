//! Google Contacts through the People API. The address book stays in memory while the command is
//! open and is never written to disk.
use crate::google::{self, App, Fail, Gate};
use crate::shared::{self, ACTION, DISPOSE, MORE, REFRESH, SEARCH};
use chrono::NaiveDate;
use reqwest::Method;
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{Body, Request};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const APP: App = App {
    title: "Google Contacts",
    preference: "googleClientId",
    scope: "https://www.googleapis.com/auth/contacts",
    api: "People API",
    purpose: "Tezbar shows your Google contacts and changes them when you ask for it.",
};
const API: &str = "https://people.googleapis.com/v1";
const FIELDS: &str =
    "names,emailAddresses,phoneNumbers,photos,organizations,addresses,biographies,birthdays,memberships,metadata";
const STARRED: &str = "contactGroups/starred";
const MINE: &str = "contactGroups/myContacts";
const PAGES: usize = 30;
const STEP: usize = 100;
const MOST: usize = 300;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "quick-add-contact" {
        // The app also calls the command when it ends the session; that must not act a second time.
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return quick_add(ctx, payload).await;
    }
    let route = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &route {
        if let Some(reply) = shared::common(ctx, verb, data).await {
            return reply;
        }
    }
    let kept = ui::text(state, "cache").to_owned();
    let gate = google::gate(ctx, &APP, op, payload, state).await;
    if op == DISPOSE || state["cache"].is_null() {
        books(|all| all.remove(&kept));
    }
    match gate {
        Gate::Reply(reply) => return reply,
        Gate::Open if command == "create-contact" => {
            *state = json!({"alone": true});
            return Ok(open_form(ctx, payload, state, None).await);
        }
        Gate::Open => {
            let or = |name: &str, other: &str| Some(shared::pref(payload, name)).filter(|v| !v.is_empty()).unwrap_or(other.into());
            *state = json!({"view": or("defaultView", "detail"), "sort": or("sortBy", "first"), "group": "", "shown": STEP});
            return Ok(reload(ctx, payload, state).await);
        }
        Gate::Pass => {}
    }
    let alone = state["alone"] == true;
    match (op, route) {
        // A form that is being filled in stays.
        (REFRESH, _) if state["screen"] == "form" => Ok(sdk::unchanged()),
        (REFRESH, _) if alone => Ok(open_form(ctx, payload, state, None).await),
        (REFRESH, _) => Ok(reload(ctx, payload, state).await),
        (SEARCH, _) if !alone && state["screen"] != "form" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText").trim(), 500));
            state["shown"] = json!(STEP);
            Ok(draw(ctx, payload, state).await)
        }
        (MORE, _) if state["screen"] == "list" => {
            state["shown"] = json!((shown(state) + STEP).min(MOST));
            Ok(draw(ctx, payload, state).await)
        }
        (ACTION, Some((verb, data))) => act(ctx, &verb, &data, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let resource = ui::text(data, "id");
    match verb {
        "save" => save(ctx, payload, state).await,
        "again" => Ok(open_form(ctx, payload, state, None).await),
        "refresh" if state["alone"] == true => Ok(open_form(ctx, payload, state, None).await),
        "refresh" => Ok(reload(ctx, payload, state).await),
        "new" => Ok(open_form(ctx, payload, state, None).await),
        "edit" => {
            let path = person_path(resource)?;
            let address = format!("{API}/{path}?personFields={FIELDS}");
            match google::send(ctx, &APP, payload, || Request::get(address.as_str())).await {
                Ok(person) => Ok(open_form(ctx, payload, state, Some(person)).await),
                Err(fail) => stopped(fail, state),
            }
        }
        "star" => star(ctx, resource, data["on"] == true, payload, state).await,
        "delete" => delete(ctx, resource, ui::text(data, "name"), payload, state).await,
        "mail" | "call" => {
            let target = contact_link(verb, data.as_str().unwrap_or_default()).ok_or("This entry cannot be opened in another app")?;
            ui::checked(sdk::open(ctx, &target).await?, "Tezbar could not open an app for this")?;
            Ok(sdk::unchanged())
        }
        "view" | "sort" => {
            // The dropdown reports its value, the action carries it.
            let chosen = data.as_str().unwrap_or_else(|| shared::changed(payload));
            if ["list", "detail", "grid", "first", "last"].contains(&chosen) {
                state[verb] = json!(chosen);
            }
            Ok(draw(ctx, payload, state).await)
        }
        "labels" => {
            state["screen"] = json!("labels");
            Ok(draw(ctx, payload, state).await)
        }
        "label" => {
            state["group"] = data.clone();
            state["shown"] = json!(STEP);
            state["screen"] = json!("list");
            Ok(draw(ctx, payload, state).await)
        }
        _ => {
            state["screen"] = json!("list");
            Ok(draw(ctx, payload, state).await)
        }
    }
}

fn stopped(fail: Fail, state: &mut Value) -> CoreResult {
    match fail {
        Fail::SignIn => Ok(google::expired(&APP, state)),
        Fail::Other(failure) => Err(failure.notice()),
    }
}

// ---------------------------------------------------------------- the address book

#[derive(Default, Clone)]
struct Person {
    id: String,
    name: String,
    given: String,
    family: String,
    /// (kind, value) pairs, the main one first.
    emails: Vec<(String, String)>,
    phones: Vec<(String, String)>,
    addresses: Vec<(String, String)>,
    company: String,
    job: String,
    notes: String,
    birthday: String,
    groups: Vec<String>,
    photo: String,
    name_words: Vec<String>,
    other_words: Vec<String>,
    digits: Vec<String>,
}

#[derive(Default, Clone)]
struct Book {
    people: Vec<Person>,
    /// (resource name, title) of the user's own labels.
    groups: Vec<(String, String)>,
}

static BOOKS: Mutex<Option<HashMap<String, Arc<Book>>>> = Mutex::new(None);

fn books<T>(change: impl FnOnce(&mut HashMap<String, Arc<Book>>) -> T) -> T {
    let mut guard = BOOKS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change(guard.get_or_insert_with(HashMap::new))
}

/// Applies a change that Google has confirmed. Its lists can lag behind for minutes.
fn amend(state: &Value, change: impl FnOnce(&mut Book)) {
    books(|all| {
        if let Some(book) = all.get_mut(ui::text(state, "cache")) {
            change(Arc::make_mut(book));
        }
    });
}

fn pairs(person: &Value, field: &str, value: &str) -> Vec<(String, String)> {
    let mut entries: Vec<&Value> =
        shared::list(&person[field]).iter().filter(|entry| !ui::text(entry, value).trim().is_empty()).collect();
    entries.sort_by_key(|entry| Reverse(entry["metadata"]["primary"] == true));
    let kind = |entry: &Value| {
        let named = ui::text(entry, "formattedType");
        ui::clean_line(if named.is_empty() { ui::text(entry, "type") } else { named }, 100)
    };
    entries.into_iter().map(|entry| (kind(entry), ui::clean_line(ui::text(entry, value), 1000))).collect()
}

fn read_person(person: &Value) -> Option<Person> {
    let id = person_path(ui::text(person, "resourceName")).ok()?;
    let (name, company) = (&person["names"][0], &person["organizations"][0]);
    let line = |value: &Value, field: &str| ui::clean_line(ui::text(value, field), 1000);
    let (given, family) = (line(name, "givenName"), line(name, "familyName"));
    let emails = pairs(person, "emailAddresses", "value");
    let phones = pairs(person, "phoneNumbers", "value");
    let first = |list: &[(String, String)]| list.first().map(|(_, value)| value.clone()).unwrap_or_default();
    let shown = [line(name, "displayName"), format!("{given} {family}").trim().to_owned(), line(company, "name"), first(&emails), first(&phones)]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "Unnamed contact".into());
    let photo = shared::list(&person["photos"]).iter().find(|photo| photo["default"] != true);
    let others = emails.iter().map(|(_, value)| value.clone());
    let others = others.chain(shared::list(&person["organizations"]).iter().map(|one| line(one, "name")));
    Some(Person {
        name_words: [&shown, &given, &line(name, "middleName"), &family].into_iter().flat_map(|part| words(part)).collect(),
        other_words: others.flat_map(|part| words(&part)).collect(),
        digits: phones.iter().map(|(_, value)| only_digits(value)).filter(|digits| !digits.is_empty()).collect(),
        id,
        name: shown,
        given,
        family,
        emails,
        phones,
        addresses: pairs(person, "addresses", "formattedValue"),
        company: line(company, "name"),
        job: line(company, "title"),
        notes: ui::bounded(ui::text(&person["biographies"][0], "value"), 20_000),
        birthday: birthday_text(&person["birthdays"][0]),
        groups: memberships(person).map(str::to_owned).collect(),
        photo: photo.map(|photo| ui::text(photo, "url")).filter(|url| url.starts_with("https://")).unwrap_or_default().to_owned(),
    })
}

fn memberships(person: &Value) -> impl Iterator<Item = &str> {
    shared::list(&person["memberships"])
        .iter()
        .filter_map(|one| one["contactGroupMembership"]["contactGroupResourceName"].as_str())
}

/// `people/c123` as Google writes it, and nothing that could lead to another address.
fn person_path(resource: &str) -> Result<String, String> {
    let id = resource.strip_prefix("people/").unwrap_or_default();
    if id.is_empty() || id.len() > 200 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
        return Err("Google gave this contact an unknown kind of id".into());
    }
    Ok(resource.to_owned())
}

async fn load_groups(ctx: &ExtensionContext, payload: &Value) -> Result<Vec<(String, String)>, Fail> {
    let address = format!("{API}/contactGroups?pageSize=1000&groupFields=name,groupType,memberCount");
    let answer = google::send(ctx, &APP, payload, || Request::get(address.as_str())).await?;
    let own = shared::list(&answer["contactGroups"]).iter().filter(|group| group["groupType"] == "USER_CONTACT_GROUP");
    let mut groups: Vec<(String, String)> = own
        .map(|group| (ui::text(group, "resourceName").to_owned(), ui::clean_line(ui::text(group, "name"), 200)))
        .filter(|(id, name)| !id.is_empty() && !name.is_empty())
        .collect();
    groups.sort_by_key(|(_, name)| fold(name));
    Ok(groups)
}

async fn load_book(ctx: &ExtensionContext, payload: &Value) -> Result<Book, Fail> {
    let (mut people, mut page) = (vec![], String::new());
    for _ in 0..PAGES {
        let address = format!("{API}/people/me/connections?personFields={FIELDS}&pageSize=1000{page}");
        let request = || Request::get(address.as_str()).limit(32 * 1024 * 1024).timeout(40);
        let answer = google::send(ctx, &APP, payload, request).await?;
        people.extend(shared::list(&answer["connections"]).iter().filter_map(read_person));
        match ui::text(&answer, "nextPageToken") {
            "" => break,
            next => page = format!("&pageToken={}", sdk::encode_component(next)),
        }
    }
    Ok(Book { people, groups: load_groups(ctx, payload).await? })
}

async fn reload(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let old = ui::text(state, "cache").to_owned();
    books(|all| all.remove(&old));
    state["cache"] = Value::Null;
    draw(ctx, payload, state).await
}

/// The loaded address book. It is read again when this process was started anew.
async fn book(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<Arc<Book>, Fail> {
    if let Some(book) = books(|all| all.get(ui::text(state, "cache")).cloned()) {
        return Ok(book);
    }
    let book = Arc::new(load_book(ctx, payload).await?);
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Could not keep the contacts in memory".to_owned())?;
    let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    books(|all| all.insert(id.clone(), book.clone()));
    state["cache"] = json!(id);
    Ok(book)
}

// ---------------------------------------------------------------- sorting and searching

/// Lower case without accents. Letters that are letters of their own keep their marks.
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.to_lowercase().nfc() {
        match letter {
            'й' | 'ї' | 'ў' => out.push(letter),
            'ł' => out.push('l'),
            'đ' => out.push('d'),
            'ø' => out.push('o'),
            'ı' => out.push('i'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'þ' => out.push_str("th"),
            _ => out.extend(std::iter::once(letter).nfd().filter(|c| !is_combining_mark(*c))),
        }
    }
    out
}

fn words(text: &str) -> Vec<String> {
    fold(text).split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

fn only_digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// Folded text in which numbers sort by their value.
fn natural(text: &str) -> String {
    let (mut out, mut number) = (String::new(), String::new());
    for letter in fold(text).chars().chain(['\0']) {
        if letter.is_ascii_digit() {
            number.push(letter);
            continue;
        }
        if !number.is_empty() {
            out.push_str(&format!("{number:0>12}"));
            number.clear();
        }
        out.push(letter);
    }
    out
}

fn sort_name(person: &Person, by_last: bool) -> String {
    let (main, other) = if by_last { (&person.family, &person.given) } else { (&person.given, &person.family) };
    if main.is_empty() { person.name.clone() } else { format!("{main} {other}") }
}

fn letter(person: &Person, by_last: bool) -> String {
    let first = fold(&sort_name(person, by_last)).chars().next().filter(|c| c.is_alphabetic());
    first.map_or("#".into(), |c| c.to_uppercase().collect())
}

/// How well a contact fits, 0 is best. Every word of the query has to start a word of the name,
/// an address or the company, or be part of a phone number.
fn rank(person: &Person, query: &str, tokens: &[String]) -> Option<u8> {
    let begins = |list: &[String], token: &String| list.iter().any(|word| word.starts_with(token.as_str()));
    let in_phone = |digits: &str| digits.len() >= 3 && person.digits.iter().any(|phone| phone.contains(digits));
    let in_name = tokens.iter().all(|token| begins(&person.name_words, token));
    let anywhere = tokens.iter().all(|token| {
        let number = token.bytes().all(|b| b.is_ascii_digit()) && in_phone(token);
        begins(&person.name_words, token) || begins(&person.other_words, token) || number
    });
    if words(&person.name).join(" ").starts_with(&tokens.join(" ")) {
        Some(0)
    } else if tokens.iter().all(|token| person.name_words.contains(token)) {
        Some(1)
    } else if in_name {
        Some(2)
    } else {
        let phone = query.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || "+().-".contains(c));
        (anywhere || (phone && in_phone(&only_digits(query)))).then_some(3)
    }
}

fn select<'a>(book: &'a Book, group: &str, by_last: bool, query: &str) -> Vec<&'a Person> {
    let mut people: Vec<&Person> =
        book.people.iter().filter(|person| group.is_empty() || person.groups.iter().any(|one| one == group)).collect();
    people.sort_by_cached_key(|person| (letter(person, by_last) == "#", natural(&sort_name(person, by_last))));
    if query.is_empty() {
        return people;
    }
    let tokens = words(query);
    if tokens.is_empty() {
        return vec![];
    }
    let mut ranked: Vec<(u8, &Person)> =
        people.into_iter().filter_map(|person| Some((rank(person, query, &tokens)?, person))).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, person)| person).collect()
}

// ---------------------------------------------------------------- the list

fn shown(state: &Value) -> usize {
    state["shown"].as_u64().map_or(STEP, |count| count as usize)
}

async fn draw(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    match book(ctx, payload, state).await {
        Ok(book) if state["screen"] == "labels" => labels(&book, state),
        Ok(book) => list(&book, state),
        Err(Fail::SignIn) => google::expired(&APP, state),
        Err(Fail::Other(failure)) => {
            state["screen"] = json!("failed");
            shared::failed(state, APP.title, &failure.text, false)
        }
    }
}

fn list(book: &Book, state: &mut Value) -> Value {
    state["screen"] = json!("list");
    let look = ui::text(state, "view").to_owned();
    let (group, query) = (ui::text(state, "group").to_owned(), ui::text(state, "query").to_owned());
    let by_last = state["sort"] == "last";
    let kind = if look == "grid" { "Grid" } else { "List" };
    let people = select(book, &group, by_last, &query);
    let count = shown(state);
    let mut view = View::default();
    let common = common_actions(&mut view, &look, by_last);
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for person in people.iter().take(count) {
        let row = row(&mut view, person, book, &look, &common);
        let title = if query.is_empty() { letter(person, by_last) } else { "Results".into() };
        match sections.last_mut().filter(|(last, _)| *last == title) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((title, vec![row])),
        }
    }
    let mut children: Vec<Value> = sections
        .into_iter()
        .map(|(title, rows)| node(&format!("{kind}.Section"), json!({"title": title}), rows))
        .collect();
    if children.is_empty() {
        let (title, text) = match (book.people.is_empty(), query.is_empty()) {
            (true, _) => ("No contacts yet", "Your Google address book is empty. Create the first contact here."),
            (_, true) => ("Nobody has this label", "Choose another label with Filter by Label."),
            _ => ("No contacts found", "Search by name, email, company or phone number."),
        };
        children.push(ui::empty(&format!("{kind}.EmptyView"), title, text, &common));
    }
    let mut root = node(
        kind,
        json!({
            "searchBarPlaceholder": "Search by name, email, company or number",
            "__hasServerSearch": true,
            "filtering": false,
            "pagination": {"hasMore": people.len() > count && count < MOST},
        }),
        children,
    );
    match look.as_str() {
        "grid" => root["props"]["columns"] = json!(5),
        "detail" => root["props"]["isShowingDetail"] = json!(true),
        _ => {}
    }
    let looks = [("detail", "Detail"), ("list", "List"), ("grid", "Grid")];
    let mut chooser = view.dropdown("View", &look, "view", looks.into_iter());
    if kind == "Grid" {
        chooser["type"] = json!("Grid.Dropdown");
        for item in chooser["children"].as_array_mut().into_iter().flatten() {
            item["type"] = json!("Grid.Dropdown.Item");
        }
    }
    root["props"]["searchBarAccessory"] = chooser;
    let label = book.groups.iter().find(|(id, _)| *id == group).map(|(_, name)| name.as_str());
    let title = match label.or((group == STARRED).then_some("Starred")) {
        Some(label) => format!("{} – {label}", APP.title),
        None if people.len() > MOST && count >= MOST => format!("{} – first {MOST} of {}, search for the others", APP.title, people.len()),
        None => APP.title.into(),
    };
    view.finish(state, &title, root)
}

/// The actions that do not belong to one contact.
fn common_actions(view: &mut View, look: &str, by_last: bool) -> Vec<String> {
    let new = view.action("Create Contact", "new", Value::Null);
    let labels = view.action("Filter by Label", "labels", Value::Null);
    let sort = match by_last {
        true => view.action("Sort by First Name", "sort", "first"),
        false => view.action("Sort by Last Name", "sort", "last"),
    };
    let (title, next) = match look {
        "list" => ("Switch to Detail View", "detail"),
        "detail" => ("Switch to Grid View", "grid"),
        _ => ("Switch to List View", "list"),
    };
    let switch = view.action(title, "view", next);
    let refresh = view.action("Refresh Contacts", "refresh", Value::Null);
    shared::shortcut(view, &new, "n", &["cmd"]);
    shared::shortcut(view, &sort, "s", &["cmd", "shift"]);
    shared::shortcut(view, &switch, "l", &["cmd", "shift"]);
    shared::shortcut(view, &refresh, "r", &["cmd"]);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let leave = view.action("Sign Out", "google-out", Value::Null);
    vec![new, labels, sort, switch, refresh, settings, leave]
}

/// `mailto:` or `tel:` for a value out of the address book, reduced to harmless characters.
fn contact_link(verb: &str, value: &str) -> Option<String> {
    if verb == "mail" {
        let fits = is_email(value) && value.len() <= 320;
        return fits.then(|| format!("mailto:{}", sdk::encode_component(value).replace("%40", "@")));
    }
    let number: String = value.chars().filter(|c| c.is_ascii_digit() || "+*#".contains(*c)).take(40).collect();
    number.bytes().any(|b| b.is_ascii_digit()).then(|| format!("tel:{}", number.replace('#', "%23")))
}

fn row(view: &mut View, person: &Person, book: &Book, look: &str, common: &[String]) -> Value {
    let starred = person.groups.iter().any(|group| group == STARRED);
    let this = json!({"id": person.id, "name": person.name});
    let edit = view.action("Edit Contact", "edit", this.clone());
    shared::shortcut(view, &edit, "e", &["cmd"]);
    let page = person.id.replacen("people/", "https://contacts.google.com/person/", 1);
    let web = view.action("Open in Google Contacts", "open", page);
    shared::shortcut(view, &web, "o", &["cmd"]);
    let star_title = if starred { "Unstar Contact" } else { "Star Contact" };
    let star = view.action(star_title, "star", json!({"id": person.id, "on": !starred}));
    shared::shortcut(view, &star, "f", &["cmd", "shift"]);
    let mut ids = vec![edit, web, star];
    let (email, phone) = (person.emails.first(), person.phones.first());
    if let Some((_, value)) = email.filter(|(_, value)| contact_link("mail", value).is_some()) {
        let mail = view.action("Compose Email", "mail", value.as_str());
        shared::shortcut(view, &mail, "e", &["cmd", "shift"]);
        ids.push(mail);
    }
    if let Some((_, value)) = phone.filter(|(_, value)| contact_link("call", value).is_some()) {
        let call = view.action("Call", "call", value.as_str());
        shared::shortcut(view, &call, "c", &["cmd", "shift"]);
        ids.push(call);
    }
    ids.push(view.action("Copy Name", "copy", person.name.as_str()));
    for (what, list) in [("Copy Email", &person.emails), ("Copy Phone", &person.phones)] {
        for (kind, value) in list.iter().take(6) {
            let title = if kind.is_empty() { what.to_owned() } else { format!("{what} ({kind})") };
            ids.push(view.action(&title, "copy", value.as_str()));
        }
    }
    ids.extend(common.iter().cloned());
    let delete = view.action("Delete Contact", "delete", this);
    shared::destructive(view, &delete);
    ids.push(delete);
    let picture = if person.photo.is_empty() { json!("person") } else { json!({"source": person.photo, "mask": "circle"}) };
    if look == "grid" {
        let subtitle = if starred { "★" } else { "" };
        let props = json!({"id": person.id, "title": person.name, "subtitle": subtitle, "content": picture, "actionIds": ids});
        return node("Grid.Item", props, vec![]);
    }
    let detailed = look == "detail";
    let mut row = ui::list_item(&person.id, &person.name, if detailed { "" } else { &person.company }, None, ids);
    row["props"]["icon"] = picture;
    if detailed {
        row["children"] = json!([panel(person, book, starred)]);
        return row;
    }
    let texts = [email, phone].into_iter().flatten().map(|(_, value)| json!({"text": value}));
    let marks: Vec<Value> = starred.then(|| json!({"text": "★"})).into_iter().chain(texts).collect();
    row["props"]["accessories"] = json!(marks);
    row
}

fn panel(person: &Person, book: &Book, starred: bool) -> Value {
    let mut text = format!("## {}", ui::escape_markdown(&person.name));
    for line in [&person.company, &person.job].into_iter().filter(|line| !line.is_empty()) {
        text.push_str(&format!("\n\n{}", ui::escape_markdown(line)));
    }
    let row = |title: &str, value: &str| {
        (!value.is_empty()).then(|| node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": value}), vec![]))
    };
    let mut rows: Vec<Value> = row("Starred", if starred { "Yes" } else { "" }).into_iter().collect();
    for (other, list) in [("Phone", &person.phones), ("Email", &person.emails), ("Address", &person.addresses)] {
        rows.extend(list.iter().take(6).filter_map(|(kind, value)| row(if kind.is_empty() { other } else { kind }, value)));
    }
    rows.extend(row("Birthday", &person.birthday));
    rows.extend(row("Notes", &shared::shorten(&person.notes, 600)));
    let names: Vec<&str> =
        book.groups.iter().filter(|(id, _)| person.groups.contains(id)).map(|(_, name)| name.as_str()).collect();
    rows.extend(row("Labels", &names.join(", ")));
    let mut panel = node("List.Item.Detail", json!({"markdown": text}), vec![]);
    if !rows.is_empty() {
        panel["metadata"] = node("List.Item.Detail.Metadata", json!({}), rows);
    }
    panel
}

fn labels(book: &Book, state: &mut Value) -> Value {
    let mut view = View::default();
    let back = view.action("Back to Contacts", "back", Value::Null);
    let query = fold(ui::text(state, "query"));
    let all = [(String::new(), "All Contacts".to_owned()), (STARRED.to_owned(), "Starred".to_owned())];
    let mut rows = vec![];
    for (id, name) in all.iter().chain(&book.groups).filter(|(_, name)| fold(name).contains(&query)) {
        let people = book.people.iter().filter(|person| id.is_empty() || person.groups.contains(id)).count();
        let show = view.action("Show Contacts", "label", id.as_str());
        let row_id = if id.is_empty() { "all" } else { id };
        let mut row = ui::list_item(row_id, name, "", None, vec![show, back.clone()]);
        let current = (state["group"] == id.as_str()).then(|| json!({"tag": "Current"}));
        let marks: Vec<Value> = current.into_iter().chain([json!({"text": people.to_string()})]).collect();
        row["props"]["accessories"] = json!(marks);
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No such label", "Clear the search to see all labels.", std::slice::from_ref(&back)));
    }
    let props = json!({"searchBarPlaceholder": "Search labels", "__hasServerSearch": true, "filtering": false, "backActionId": back});
    view.finish(state, "Filter by Label", node("List", props, rows))
}

// ---------------------------------------------------------------- changes

async fn star(ctx: &ExtensionContext, resource: &str, on: bool, payload: &Value, state: &mut Value) -> CoreResult {
    let id = person_path(resource)?;
    let field = if on { "resourceNamesToAdd" } else { "resourceNamesToRemove" };
    let body = json!({ field: [id] });
    let request = || Request::post(format!("{API}/{STARRED}/members:modify"), body.clone());
    if let Err(fail) = google::send(ctx, &APP, payload, request).await {
        return stopped(fail, state);
    }
    amend(state, |book| {
        if let Some(person) = book.people.iter_mut().find(|person| person.id == id) {
            person.groups.retain(|group| group != STARRED);
            if on {
                person.groups.push(STARRED.into());
            }
        }
    });
    let reply = draw(ctx, payload, state).await;
    Ok(shared::with_toast(reply, true, if on { "Contact starred" } else { "Star removed" }))
}

async fn delete(ctx: &ExtensionContext, resource: &str, name: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let id = person_path(resource)?;
    let message = format!("{} is deleted from your Google contacts on all devices.", shared::shorten(name, 100));
    if !shared::confirm(ctx, "Delete this contact?", &message, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    let request = || Request::new(Method::DELETE, format!("{API}/{id}:deleteContact"));
    match google::send(ctx, &APP, payload, request).await {
        // Somebody else may have deleted it already.
        Err(Fail::Other(failure)) if failure.status == 404 => {}
        Err(fail) => return stopped(fail, state),
        Ok(_) => {}
    }
    amend(state, |book| book.people.retain(|person| person.id != id));
    let reply = draw(ctx, payload, state).await;
    Ok(shared::with_toast(reply, true, "Contact deleted"))
}

async fn quick_add(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let value = |name: &str| ui::clean_line(ui::text(&payload["argumentValues"], name), 1000);
    let (first, last, email) = (value("firstName"), value("lastName"), value("email"));
    if first.is_empty() {
        return Err("Enter a first name".into());
    }
    if !email.is_empty() && !is_email(&email) {
        return Err("The email address does not look right. Nothing was added.".into());
    }
    let name = format!("{first} {last}").trim().to_owned();
    let known = has_namesake(ctx, payload, &name, (&first, &last)).await;
    let mut body = json!({"names": [{"givenName": first}], "memberships": [member(MINE)]});
    if !last.is_empty() {
        body["names"][0]["familyName"] = json!(last);
    }
    if !email.is_empty() {
        body["emailAddresses"] = json!([{"value": email}]);
    }
    let known = match known {
        Ok(known) => known,
        Err(Fail::SignIn) => return Err("Open Search Contacts first and sign in with Google there".into()),
        // The check is a service; without it the contact is added all the same.
        Err(Fail::Other(_)) => false,
    };
    match create(ctx, payload, &body).await {
        Ok(_) if known => Ok(sdk::no_view(&format!("Added {name}. A contact with this name already existed."))),
        Ok(_) => Ok(sdk::no_view(&format!("Added {name}"))),
        Err(Fail::SignIn) => Err("Open Search Contacts first and sign in with Google there".into()),
        Err(Fail::Other(failure)) => Err(failure.notice()),
    }
}

async fn has_namesake(ctx: &ExtensionContext, payload: &Value, name: &str, parts: (&str, &str)) -> Result<bool, Fail> {
    // Google asks for an empty search first, which brings its index up to date.
    let mut answer = Value::Null;
    for query in ["", name] {
        let query = sdk::encode_component(query);
        let address = format!("{API}/people:searchContacts?query={query}&pageSize=30&readMask=names");
        answer = google::send(ctx, &APP, payload, || Request::get(address.as_str())).await?;
    }
    let wanted = (fold(parts.0), fold(parts.1));
    let mut names = shared::list(&answer["results"]).iter().map(|result| &result["person"]["names"][0]);
    Ok(names.any(|name| (fold(ui::text(name, "givenName")), fold(ui::text(name, "familyName"))) == wanted))
}

async fn create(ctx: &ExtensionContext, payload: &Value, body: &Value) -> Result<Value, Fail> {
    let address = format!("{API}/people:createContact?personFields={FIELDS}");
    google::send(ctx, &APP, payload, || Request::post(address.as_str(), body.clone())).await
}

// ---------------------------------------------------------------- the form

const PLAIN: [&str; 11] =
    ["firstName", "lastName", "email", "phone", "company", "jobTitle", "address", "birthday", "notes", "email2", "phone2"];

/// The texts of the form for a contact, in the order of `PLAIN`.
fn form_values(person: &Value) -> [String; 11] {
    let at = |field: &str, index: usize, name: &str| ui::text(&person[field][index], name).trim().to_owned();
    [
        at("names", 0, "givenName"),
        at("names", 0, "familyName"),
        at("emailAddresses", 0, "value"),
        at("phoneNumbers", 0, "value"),
        at("organizations", 0, "name"),
        at("organizations", 0, "title"),
        at("addresses", 0, "formattedValue"),
        birthday_text(&person["birthdays"][0]),
        at("biographies", 0, "value"),
        at("emailAddresses", 1, "value"),
        at("phoneNumbers", 1, "value"),
    ]
}

async fn open_form(ctx: &ExtensionContext, payload: &Value, state: &mut Value, person: Option<Value>) -> Value {
    let groups = if state["alone"] == true {
        load_groups(ctx, payload).await
    } else {
        book(ctx, payload, state).await.map(|book| book.groups.clone())
    };
    let groups = match groups {
        Ok(groups) => groups,
        Err(Fail::SignIn) => return google::expired(&APP, state),
        Err(Fail::Other(failure)) => {
            state["screen"] = json!("failed");
            return shared::failed(state, "Create Contact", &failure.text, false);
        }
    };
    state["screen"] = json!("form");
    state["groups"] = json!(groups);
    let person = person.unwrap_or_default();
    let new = person.is_null();
    let values = form_values(&person);
    let chosen: Vec<String> = groups
        .iter()
        .filter(|(id, _)| memberships(&person).any(|one| one == id))
        .map(|(_, name)| name.clone())
        .collect();
    state["edit"] = person;
    let titles = ["First Name", "Last Name", "Email", "Phone", "Company", "Job Title", "Address", "Birthday", "Notes", "Email 2", "Phone 2"];
    let hints = ["", "", "name@example.com", "+1 555 010 0000", "", "", "Street, city, country", "YYYY-MM-DD or MM-DD", "", "", ""];
    let mut fields: Vec<Value> = (0..PLAIN.len())
        .map(|i| {
            let kind = if matches!(PLAIN[i], "notes" | "address") { "Form.TextArea" } else { "Form.TextField" };
            let field = shared::input(kind, PLAIN[i], titles[i], &values[i], hints[i]);
            if i == 0 { shared::required(field) } else { field }
        })
        .collect();
    if !groups.is_empty() {
        let names: Vec<String> = groups.into_iter().map(|(_, name)| name).collect();
        fields.push(shared::tags("labels", "Labels", &chosen, &names));
    }
    let mut view = View::default();
    view.submit(if new { "Create Contact" } else { "Update Contact" }, "save", Value::Null);
    let mut root = node("Form", json!({}), fields);
    if state["alone"] != true {
        let back = view.action("Back Without Saving", "back", Value::Null);
        root["props"]["backActionId"] = json!(back);
    }
    view.finish(state, if new { "Create Contact" } else { "Edit Contact" }, root)
}

fn is_email(text: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "<>,;:\"".contains(c);
    text.split_once('@').is_some_and(|(name, host)| {
        let parts: Vec<&str> = host.split('.').collect();
        !name.is_empty() && parts.len() > 1 && parts.iter().all(|part| !part.is_empty()) && !host.contains('@') && !text.contains(odd)
    })
}

fn birthday_text(entry: &Value) -> String {
    let part = |name: &str| entry["date"][name].as_u64().filter(|number| *number > 0);
    match (part("year"), part("month"), part("day")) {
        (Some(year), Some(month), Some(day)) => format!("{year:04}-{month:02}-{day:02}"),
        (None, Some(month), Some(day)) => format!("{month:02}-{day:02}"),
        _ => ui::clean_line(ui::text(entry, "text"), 100),
    }
}

fn birthday(text: &str) -> Result<Value, String> {
    let wrong = || "Enter the birthday as YYYY-MM-DD or MM-DD".to_owned();
    // A leap year accepts 29 February for birthdays without a year.
    let has_year = text.matches('-').count() == 2;
    let full = if has_year { text.to_owned() } else { format!("2000-{text}") };
    let date = NaiveDate::parse_from_str(&full, "%Y-%m-%d").map_err(|_| wrong())?;
    let (year, month, day) = (date.format("%Y").to_string(), date.format("%m").to_string(), date.format("%d").to_string());
    let number = |text: String| text.parse::<u32>().map_err(|_| wrong());
    let mut value = json!({"month": number(month)?, "day": number(day)?});
    if has_year {
        let year = number(year)?;
        if !(1000..=9999).contains(&year) {
            return Err(wrong());
        }
        value["year"] = json!(year);
    }
    Ok(json!([{"date": value}]))
}

fn member(group: &str) -> Value {
    json!({"contactGroupMembership": {"contactGroupResourceName": group}})
}

/// Replaces the first two entries of a list and leaves the others as they are.
fn two(old: &Value, new: [&str; 2]) -> Value {
    let mut entries = shared::list(old).to_vec();
    for (index, text) in new.into_iter().enumerate() {
        match entries.get_mut(index) {
            Some(entry) if ui::text(entry, "value").trim() == text => {}
            Some(entry) => {
                let kind = entry["type"].clone();
                *entry = json!({"value": text});
                if kind.is_string() {
                    entry["type"] = kind;
                }
            }
            None if text.is_empty() => {}
            None => entries.push(json!({"value": text})),
        }
    }
    entries.retain(|entry| !ui::text(entry, "value").trim().is_empty());
    json!(entries)
}

/// Sets the texts of the first entry of a field and keeps its other parts. An entry in which
/// nothing is left is removed.
fn first(old: &Value, drop: &[&str], texts: &[(&str, &str)]) -> Value {
    let mut entry = old[0].as_object().cloned().unwrap_or_default();
    for name in drop {
        entry.remove(*name);
    }
    for (name, text) in texts {
        if text.is_empty() {
            entry.remove(*name);
        } else {
            entry.insert((*name).into(), json!(text));
        }
    }
    let mut entries = shared::list(old).to_vec();
    let empty = !entry.values().any(|value| value.as_str().is_some_and(|text| !text.is_empty()));
    match (entries.is_empty(), empty) {
        (true, true) => {}
        (true, false) => entries.push(Value::Object(entry)),
        (false, true) => {
            entries.remove(0);
        }
        (false, false) => entries[0] = Value::Object(entry),
    }
    json!(entries)
}

/// The fields that differ from the contact `old`, in the form Google wants them.
fn changes(old: &Value, new: &[String; 11], labels: &[String], own: &[String]) -> Result<BTreeMap<&'static str, Value>, String> {
    let before = form_values(old);
    let differs = |indexes: &[usize]| indexes.iter().any(|i| before[*i] != new[*i]);
    if new[0].is_empty() {
        return Err("Enter a first name".into());
    }
    for index in [2, 9] {
        if differs(&[index]) && !new[index].is_empty() && !is_email(&new[index]) {
            return Err(format!("\"{}\" is not an email address", shared::shorten(&new[index], 60)));
        }
    }
    let mut out = BTreeMap::new();
    if differs(&[0, 1]) {
        let drop = ["displayName", "displayNameLastFirst", "unstructuredName", "metadata"];
        out.insert("names", first(&old["names"], &drop, &[("givenName", &new[0]), ("familyName", &new[1])]));
    }
    if differs(&[2, 9]) {
        out.insert("emailAddresses", two(&old["emailAddresses"], [&new[2], &new[9]]));
    }
    if differs(&[3, 10]) {
        out.insert("phoneNumbers", two(&old["phoneNumbers"], [&new[3], &new[10]]));
    }
    if differs(&[4, 5]) {
        out.insert("organizations", first(&old["organizations"], &["metadata"], &[("name", &new[4]), ("title", &new[5])]));
    }
    if differs(&[6]) {
        // Street and city would no longer fit the new text.
        let mut entries = shared::list(&old["addresses"]).to_vec();
        let kind = entries.first().map(|entry| entry["type"].clone()).filter(Value::is_string);
        entries = entries.into_iter().skip(1).collect();
        if !new[6].is_empty() {
            let mut entry = json!({"formattedValue": new[6]});
            if let Some(kind) = kind {
                entry["type"] = kind;
            }
            entries.insert(0, entry);
        }
        out.insert("addresses", json!(entries));
    }
    if differs(&[7]) {
        out.insert("birthdays", if new[7].is_empty() { json!([]) } else { birthday(&new[7])? });
    }
    if differs(&[8]) {
        let entry = json!([{"value": new[8], "contentType": "TEXT_PLAIN"}]);
        out.insert("biographies", if new[8].is_empty() { json!([]) } else { entry });
    }
    let current: Vec<&str> = memberships(old).collect();
    let mut wanted: Vec<&str> = current.iter().copied().filter(|id| !own.iter().any(|one| one == id)).collect();
    wanted.extend(labels.iter().map(String::as_str));
    if wanted.is_empty() || (old.is_null() && !wanted.contains(&MINE)) {
        wanted.push(MINE);
    }
    if wanted.len() != current.len() || wanted.iter().any(|id| !current.contains(id)) {
        out.insert("memberships", wanted.into_iter().map(member).collect());
    }
    Ok(out)
}

async fn save(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let old = state["edit"].clone();
    let new = PLAIN.map(|name| ui::bounded(&shared::typed(payload, name), 20_000));
    let groups: Vec<(String, String)> = serde_json::from_value(state["groups"].clone()).unwrap_or_default();
    let names = shared::picked(payload, "labels");
    let labels: Vec<String> = groups.iter().filter(|(_, name)| names.contains(name)).map(|(id, _)| id.clone()).collect();
    let own: Vec<String> = groups.into_iter().map(|(id, _)| id).collect();
    let changes = changes(&old, &new, &labels, &own)?;
    let alone = state["alone"] == true;
    if changes.is_empty() {
        state["screen"] = json!("list");
        let reply = draw(ctx, payload, state).await;
        return Ok(shared::with_toast(reply, true, "Nothing was changed"));
    }
    let mask: Vec<&str> = changes.keys().copied().collect();
    let mut body = json!(changes);
    let answer = if old.is_null() {
        create(ctx, payload, &body).await
    } else {
        body["etag"] = old["etag"].clone();
        let sources = shared::list(&old["metadata"]["sources"]).iter().filter(|source| source["type"] == "CONTACT");
        let sources: Vec<Value> =
            sources.map(|source| json!({"type": "CONTACT", "id": source["id"], "etag": source["etag"]})).collect();
        if !sources.is_empty() {
            body["metadata"] = json!({"sources": sources});
        }
        let id = person_path(ui::text(&old, "resourceName"))?;
        let address = format!("{API}/{id}:updateContact?updatePersonFields={}&personFields={FIELDS}", mask.join(","));
        google::send(ctx, &APP, payload, || Request::new(Method::PATCH, address.as_str()).body(Body::Json(body.clone()))).await
    };
    let saved = match answer {
        Ok(saved) => saved,
        Err(Fail::Other(failure)) if failure.status == 400 && failure.body.to_string().contains("etag") => {
            return Err("The contact was changed somewhere else meanwhile. Go back and open it again.".into());
        }
        Err(fail) => return stopped(fail, state),
    };
    let person = read_person(&saved);
    let title = if old.is_null() { "Contact created" } else { "Contact updated" };
    if alone {
        state["screen"] = json!("done");
        let name = format!("{} {}", new[0], new[1]);
        let text = format!("# Contact created\n\n{} is in your Google contacts.", ui::escape_markdown(name.trim()));
        let mut actions = vec![("Create Another Contact", "again", Value::Null)];
        if let Some(person) = person {
            actions.push(("Open in Google Contacts", "open", json!(person.id.replacen("people/", "https://contacts.google.com/person/", 1))));
        }
        return Ok(shared::done(state, title, &text, &actions));
    }
    if let Some(person) = person {
        amend(state, |book| match book.people.iter_mut().find(|one| one.id == person.id) {
            Some(known) => *known = person,
            None => book.people.push(person),
        });
    }
    state["edit"] = Value::Null;
    state["screen"] = json!("list");
    let reply = draw(ctx, payload, state).await;
    Ok(shared::with_toast(reply, true, title))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str, given: &str, family: &str, email: &str, phone: &str) -> Value {
        json!({
            "resourceName": format!("people/{id}"),
            "names": [{"givenName": given, "familyName": family, "displayName": format!("{given} {family}").trim()}],
            "emailAddresses": [{"value": email}], "phoneNumbers": [{"value": phone, "type": "mobile"}],
        })
    }

    fn book() -> Book {
        let people = [
            person("1", "José", "Álvarez", "jose@example.com", "+34 600 123 456"),
            person("2", "Йосиф", "Ёлкин", "", "8 (701) 555-01-02"),
            person("3", "Anna", "Smith", "a.smith@acme.example", ""),
            person("4", "Annabel", "10", "", ""),
            person("5", "Annabel", "9", "", ""),
            person("6", "🎉", "", "party@example.com", ""),
        ];
        Book { people: people.iter().filter_map(read_person).collect(), groups: vec![] }
    }

    fn found(query: &str) -> Vec<String> {
        select(&book(), "", false, query).iter().map(|person| person.id.replace("people/", "")).collect()
    }

    #[test]
    fn contacts_are_sorted_and_grouped() {
        assert_eq!(found(""), ["3", "5", "4", "1", "2", "6"]);
        let book = book();
        let by_last: Vec<String> = select(&book, "", true, "").iter().map(|person| letter(person, true)).collect();
        assert_eq!(by_last, ["A", "S", "Е", "#", "#", "#"]);
        assert!(select(&book, STARRED, false, "").is_empty());
    }

    #[test]
    fn search_ignores_accents_and_ranks_names_first() {
        assert_eq!(found("jose alv"), ["1"]);
        assert_eq!(found("ALVAREZ"), ["1"]);
        assert_eq!(found("елкин"), ["2"]);
        assert_eq!(found("anna"), ["3", "5", "4"]);
        assert_eq!(found("acme"), ["3"]);
        assert_eq!(found("7015"), ["2"]);
        assert_eq!(found("701 555"), ["2"]);
        assert_eq!(found("+7 (701) 55"), Vec::<String>::new());
        assert_eq!(found("(600) 123-45"), ["1"]);
        assert!(found("🎉").is_empty());
        assert!(found(&"д".repeat(5000)).is_empty());
    }

    #[test]
    fn broken_contacts_do_no_harm() {
        assert!(read_person(&json!({})).is_none());
        assert!(read_person(&json!({"resourceName": "people/../me"})).is_none());
        let empty = read_person(&json!({"resourceName": "people/c1", "names": "x", "photos": [{"url": "http://a"}]})).unwrap();
        assert_eq!((empty.name.as_str(), empty.photo.as_str()), ("Unnamed contact", ""));
    }

    #[test]
    fn birthdays_are_read_and_written() {
        assert_eq!(birthday("1990-02-03").unwrap(), json!([{"date": {"year": 1990, "month": 2, "day": 3}}]));
        assert_eq!(birthday("02-29").unwrap(), json!([{"date": {"month": 2, "day": 29}}]));
        for bad in ["1990-02-30", "13-01", "завтра", "-", "0-1-1", "1-2-3-4"] {
            assert!(birthday(bad).is_err(), "{bad}");
        }
        assert_eq!(birthday_text(&json!({"date": {"month": 2, "day": 3}})), "02-03");
        assert_eq!(birthday_text(&json!({"text": "spring"})), "spring");
    }

    #[test]
    fn links_carry_nothing_but_the_address() {
        assert_eq!(contact_link("mail", "a+b@example.com").as_deref(), Some("mailto:a%2Bb@example.com"));
        assert_eq!(contact_link("mail", "a@example.com?attach=x").as_deref(), Some("mailto:a@example.com%3Fattach%3Dx"));
        assert_eq!(contact_link("mail", "nobody"), None);
        assert_eq!(contact_link("call", "+7 (701) 555 / calc").as_deref(), Some("tel:+7701555"));
        assert_eq!(contact_link("call", "none"), None);
        for bad in ["", "a", "a@b", "a@@b.c", "a b@c.d", "@b.c", "a@.c"] {
            assert!(!is_email(bad), "{bad}");
        }
    }

    #[test]
    fn only_changed_fields_are_sent_and_extras_survive() {
        let old = json!({
            "names": [{"givenName": "Ann", "middleName": "Q", "familyName": "Lee", "displayName": "Ann Q Lee"}],
            "emailAddresses": [{"value": "a@example.com", "type": "work"}, {"value": "b@example.com"}, {"value": "c@example.com"}],
            "memberships": [member("contactGroups/a"), member(STARRED)],
        });
        let own = ["contactGroups/a".to_owned(), "contactGroups/b".to_owned()];
        let mut new = form_values(&old);
        let same = changes(&old, &new, &own[..1], &own).unwrap();
        assert!(same.is_empty());
        new[1] = "Ли".into();
        new[2] = "x@example.com".into();
        new[9] = String::new();
        let changed = changes(&old, &new, &own[1..], &own).unwrap();
        assert_eq!(changed["names"], json!([{"givenName": "Ann", "middleName": "Q", "familyName": "Ли"}]));
        assert_eq!(changed["emailAddresses"], json!([{"value": "x@example.com", "type": "work"}, {"value": "c@example.com"}]));
        assert_eq!(changed["memberships"], json!([member(STARRED), member("contactGroups/b")]));
        assert_eq!(changed.len(), 3);
    }

    #[test]
    fn a_new_contact_joins_the_address_book() {
        let mut new: [String; 11] = Default::default();
        assert!(changes(&Value::Null, &new, &[], &[]).unwrap_err().contains("first name"));
        new[0] = "Мария".into();
        new[4] = "Acme".into();
        let body = changes(&Value::Null, &new, &[], &[]).unwrap();
        assert_eq!(body["names"], json!([{"givenName": "Мария"}]));
        assert_eq!(body["organizations"], json!([{"name": "Acme"}]));
        assert_eq!(body["memberships"], json!([member(MINE)]));
        new[2] = "nope".into();
        assert!(changes(&Value::Null, &new, &[], &[]).is_err());
    }
}
