//! Trovu: `w berlin` opens the Wikipedia article about Berlin.
//!
//! The shortcuts come from trovu.net and, when the user names a GitHub account, from the files
//! `config.yml` and `shortcuts.yml` in its repository `trovu-data-user`. All of it is data of
//! strangers: it is read within limits, and only ordinary web pages are opened.
mod address;
mod engine;
mod yaml;

use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use engine::{Engine, Query, Shortcut};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "Trovu";
const STORE: &str = "shortcuts";
const PAGE: usize = 50;
/// Dictionaries that the original leaves out too, because they are large.
const LEFT_OUT: [&str; 2] = ["dpl", "dcm"];
/// The user's namespaces, with those they point to, and how often a file may ask for more files.
const MOST_NAMESPACES: usize = 20;
const MOST_ROUNDS: usize = 10;
const FILE: usize = 512 * 1024;

struct Trovu;

/// The loaded shortcuts. They are too many for the session state, which is copied for every call.
struct Loaded {
    data: Value,
    engine: Engine,
}

static LOADED: Mutex<Option<Arc<Loaded>>> = Mutex::new(None);

fn loaded() -> Option<Arc<Loaded>> {
    LOADED.lock().ok()?.clone()
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Trovu, ctx, command, op, payload, state).await
}

/// The settings that decide what is loaded: `[language, country, github]`.
fn choice(payload: &Value) -> Value {
    json!([kit::setting(payload, "language"), kit::setting(payload, "country"), kit::setting(payload, "github")])
}

fn is_github_user(name: &str) -> bool {
    (1..=39).contains(&name.len()) && !name.starts_with('-') && !name.ends_with('-') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn user_file(user: &str, file: &str) -> String {
    format!("https://raw.githubusercontent.com/{user}/trovu-data-user/master/{file}.yml")
}

/// The file at an address that somebody wrote into a configuration: https only, and small.
async fn user_yaml(address: String) -> Result<Value, Fault> {
    let reply = kit::read(|| web::Request::get(&address).limit(FILE)).await?;
    let raw = kit::body(&reply, "GitHub")?;
    kit::blocking(move || yaml::read(&raw)).await?.ok_or_else(|| Fault::titled("Unreadable File", "The file is not valid YAML, or it is too large or nested too deeply."))
}

/// The shortcuts of a file under valid keys such as "g 1".
fn shortcuts(raw: &Value) -> Map<String, Value> {
    let valid = |key: &str| key.len() <= 200 && key.split_once(' ').is_some_and(|(word, count)| !word.is_empty() && !count.is_empty() && count.len() <= 2 && count.bytes().all(|b| b.is_ascii_digit()));
    raw.as_object().into_iter().flatten().filter(|(key, _)| valid(key)).filter_map(|(key, value)| Some((key.clone(), engine::tidy(value)?))).collect()
}

/// What the user's `config.yml` says, and nothing else of it.
struct Config {
    language: Option<String>,
    country: Option<String>,
    keyword: Option<String>,
    namespaces: Option<Vec<Value>>,
}

fn config(raw: &Value) -> Config {
    let word = |name: &str| raw[name].as_str().map(|value| value.trim().to_lowercase());
    Config {
        language: word("language").filter(|code| engine::is_language(code)),
        country: word("country").filter(|code| engine::is_country(code)),
        keyword: word("defaultKeyword").filter(|word| !word.is_empty() && word.len() <= 100 && !word.contains(char::is_whitespace)),
        namespaces: raw["namespaces"].as_array().map(|all| all.iter().take(100).cloned().collect()),
    }
}

/// Name, own shortcuts and address of an entry under `namespaces`.
type Entry = (String, Option<Map<String, Value>>, Option<String>);

fn namespace(raw: &Value, user: &str) -> Option<Entry> {
    let short = |name: &str| (!name.is_empty() && name.len() <= 100 && !name.contains(|c: char| c.is_whitespace() || c.is_control())).then(|| name.to_owned());
    if let Some(name) = raw.as_str() {
        // Old namespaces of the site no longer exist.
        return short(name).filter(|name| !name.starts_with("old-")).map(|name| (name, None, None));
    }
    let github = raw["github"].as_str().map(|name| if name == "." { user } else { name });
    let name = short(raw["name"].as_str().or(github)?)?;
    let own = raw["shortcuts"].is_object().then(|| shortcuts(&raw["shortcuts"]));
    let address = raw["url"].as_str().map(str::to_owned).or_else(|| github.filter(|name| is_github_user(name)).map(|name| user_file(name, "shortcuts")));
    Some((name, own, address))
}

/// A namespace that only has a name belongs to the GitHub account of that name. The names of
/// languages and of the left-out dictionaries mean the site, never an account.
fn by_name(name: String) -> Option<(String, String)> {
    let account = is_github_user(&name) && !engine::is_language(&name) && !LEFT_OUT.contains(&name.as_str());
    account.then(|| (name.clone(), user_file(&name, "shortcuts")))
}

/// Loads the user's namespaces and those that their includes point to.
async fn user_namespaces(first: Vec<(String, String)>, all: &mut Map<String, Value>) -> Vec<String> {
    let mut waiting = first;
    let mut asked: HashSet<String> = HashSet::new();
    let mut missing = vec![];
    for _ in 0..MOST_ROUNDS {
        let mut running = tokio::task::JoinSet::new();
        for (name, address) in waiting.drain(..) {
            if asked.len() < MOST_NAMESPACES && !all.contains_key(&name) && asked.insert(name.clone()) {
                running.spawn(async move { (name, user_yaml(address).await) });
            }
        }
        while let Some(done) = running.join_next().await {
            let Ok((name, answer)) = done else { continue };
            let Ok(raw) = answer else {
                missing.push(name);
                continue;
            };
            let found = shortcuts(&raw);
            waiting.extend(engine::needed(&found).into_iter().filter_map(by_name));
            all.insert(name, found.into());
        }
        waiting.retain(|(name, _)| !all.contains_key(name) && !asked.contains(name));
        if waiting.is_empty() {
            break;
        }
    }
    missing.sort();
    missing
}

/// Fetches everything anew.
async fn fetch(payload: &Value) -> Result<Value, Fault> {
    let user = kit::setting(payload, "github");
    if user.is_some_and(|user| !is_github_user(user)) {
        return Err(Fault::setup("Check the GitHub Name", "The settings need only the name of your GitHub account, without an address."));
    }
    let site = async {
        let reply = kit::read(|| web::Request::get("https://trovu.net/data.json").limit(12 * 1024 * 1024)).await?;
        kit::judge(&reply, SERVICE)
    };
    let own = async {
        match user {
            None => Ok(None),
            Some(user) => user_yaml(user_file(user, "config")).await.map(Some),
        }
    };
    let (site, own) = tokio::join!(site, own);
    let site = site?;
    let own = own.map_err(|fault| match fault.status {
        404 => Fault::setup("No Trovu Files", format!("The GitHub account {} has no public repository trovu-data-user with a config.yml.", user.unwrap_or_default())),
        _ => fault,
    })?;
    let mut all: Map<String, Value> = Map::new();
    for (name, raw) in site["shortcuts"].as_object().ok_or_else(|| kit::unreadable(SERVICE))? {
        if !LEFT_OUT.contains(&name.as_str()) {
            all.insert(name.clone(), shortcuts(raw).into());
        }
    }
    let default = |name: &str| site["config"][name].as_str().map(str::to_owned);
    let set = |name: &str, good: fn(&str) -> bool| kit::setting(payload, name).filter(|code| good(code)).map(str::to_owned);
    let (mut language, mut country) = (set("language", engine::is_language), set("country", engine::is_country));
    let mut names = Some(site["config"]["namespaces"].clone()).filter(Value::is_array).unwrap_or_else(|| json!(["o", "<$language>", ".<$country>"]));
    let mut keyword = default("defaultKeyword");
    let mut missing = vec![];
    if let (Some(user), Some(raw)) = (user, own) {
        let config = config(&raw);
        // With an account the two settings of the extension do not count, as in the original.
        (language, country) = (config.language, config.country);
        keyword = config.keyword.or(keyword);
        if let Some(entries) = config.namespaces {
            let mut order = vec![];
            let mut wanted = vec![];
            for (name, own, address) in entries.iter().filter_map(|entry| namespace(entry, user)) {
                order.push(json!(name));
                if let Some(own) = own {
                    wanted.extend(engine::needed(&own).into_iter().filter_map(by_name));
                    all.insert(name, own.into());
                } else if let Some(address) = address {
                    wanted.push((name, address));
                } else {
                    wanted.extend(by_name(name));
                }
            }
            names = order.into();
            missing = user_namespaces(wanted, &mut all).await;
        }
    }
    Ok(json!({
        "choice": choice(payload), "at": kit::now().format("%Y-%m-%d %H:%M").to_string(),
        "language": language.or(default("language")).unwrap_or_else(|| "en".into()), "country": country.or(default("country")).unwrap_or_else(|| "us".into()),
        "keyword": keyword, "namespaces": names, "shortcuts": all, "missing": missing,
        "cities": site["types"]["city"], "weekdays": site["types"]["date"]["days_of_the_week"],
    }))
}

/// Makes the shortcuts ready: from memory, from the disk, or from the network.
///
/// Like the original it loads them once and again only when the settings change or the user asks.
async fn prepare(ctx: &ExtensionContext, payload: &Value, anew: bool) -> Result<(), Fault> {
    let wanted = choice(payload);
    if !anew {
        if loaded().is_some_and(|loaded| loaded.data["choice"] == wanted) {
            return Ok(());
        }
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if saved["choice"] == wanted && saved["shortcuts"].is_object() {
            return keep(saved).await;
        }
    }
    let data = fetch(payload).await?;
    let copy = data.clone();
    sdk::update_store(ctx, STORE, move |store| {
        *store = copy;
        Ok(())
    })
    .await?;
    keep(data).await
}

async fn keep(data: Value) -> Result<(), Fault> {
    let ready = kit::blocking(move || {
        let engine = Engine::new(&data, None, kit::now());
        Arc::new(Loaded { data, engine })
    })
    .await?;
    *LOADED.lock().map_err(|_| "Close the command and open it again")? = Some(ready);
    Ok(())
}

/// A query as a link to Trovu's own page, which answers it in the browser.
fn page(loaded: &Loaded, query: &str) -> String {
    let choice = &loaded.data["choice"];
    let who = match choice[2].as_str() {
        Some(user) => format!("github={}", sdk::encode_component(user)),
        None => format!("country={}&language={}", loaded.engine.country, loaded.engine.language),
    };
    format!("https://trovu.net/process/index.html?#{who}&query={}", sdk::encode_component(query))
}

/// A query inside a markdown link.
fn example(loaded: &Loaded, query: &str) -> String {
    format!("[`{}`]({})", query.replace('`', "'"), kit::bracket(&page(loaded, query)))
}

fn suggestion(shortcut: &Shortcut, loaded: &Loaded, common: &[String], view: &mut View) -> Value {
    let Shortcut { namespace, keyword, count, title, .. } = shortcut;
    let mut actions = common.to_vec();
    // Namespaces of the site have short names; only they are on GitHub.
    if namespace.chars().count() <= 3 {
        let search = format!("{keyword} {count} path:data/shortcuts/{namespace}.yml");
        actions.push(view.action("Edit Shortcut", "open", kit::address("https://github.com/trovu/trovu/search", &[("q", &search)])));
        let problem = format!("Problem with shortcut `{namespace}.{keyword} {count}`");
        actions.push(view.action("Report Problem", "open", kit::address("https://github.com/trovu/trovu/issues/new", &[("title", &problem)])));
    }
    let signs = format!("{title}{}{}", if shortcut.is("is-affiliate") { " 🤝" } else { "" }, if shortcut.is("needs-userscript") { " 🧩" } else { "" });
    let id = format!("{namespace}.{keyword} {count}");
    let tint = if shortcut.reachable { "green" } else { "secondarytext" };
    let mut item = Row {
        id: &id,
        title: keyword,
        subtitle: &shortcut.arguments,
        icon: kit::icon(if shortcut.reachable { "checkmark" } else { "minus" }, tint),
        extras: vec![signs, namespace.clone()],
        actions,
        ..Row::default()
    }
    .build();
    let call = shortcut.call();
    let mut markdown = format!("## {}\n\n`{}`\n\n", ui::escape_markdown(title), format!("{call} {}", shortcut.arguments).trim().replace('`', "'"));
    if !shortcut.description.is_empty() {
        markdown.push_str(&format!("{}\n\n", ui::escape_markdown(&shortcut.description)));
    }
    for (arguments, about) in &shortcut.examples {
        markdown.push_str(&format!("- {} {}\n", example(loaded, format!("{call} {arguments}").trim()), ui::escape_markdown(about)));
    }
    let mut facts = vec![Fact::Label("Address", shortcut.url.clone()), Fact::Tags("Tags", shortcut.tags.clone())];
    for (tag, title) in [("needs-userscript", "🧩 Needs a userscript"), ("is-affiliate", "🤝 Affiliate link")] {
        if shortcut.is(tag) {
            facts.push(Fact::Link(title, "What this means".into(), format!("https://trovu.net/docs/shortcuts/tags/#{tag}")));
        }
    }
    kit::aside(&mut item, &markdown, facts);
    item
}

/// What the list shows before anything is typed.
fn help(loaded: &Loaded, view: &mut View) -> Vec<Value> {
    let docs = view.action("Open the Documentation", "open", "https://trovu.net/docs/");
    let reload = view.action("Reload Shortcuts", "reload", Value::Null);
    let try_it = |examples: &[(&str, &str)]| examples.iter().map(|(query, about)| format!("- {} {about}\n", example(loaded, query))).collect::<String>();
    let mut welcome = format!(
        "# Trovu\n\nType a shortcut and what you look for, then press Enter:\n\n{}\nA letter or a word is enough to see fitting shortcuts.\n\n{} shortcuts, loaded {}.",
        try_it(&[("g berlin", "asks Google"), ("w berlin", "opens the Wikipedia article"), ("fr.w berlin", "opens the French article"), ("gd london, liverpool", "shows the way from one city to another")]),
        loaded.engine.shortcuts.len(),
        text(&loaded.data, "at"),
    );
    let missing: Vec<String> = kit::array(&loaded.data["missing"]).iter().map(|name| ui::escape_markdown(&kit::show(name))).collect();
    if !missing.is_empty() {
        welcome.push_str(&format!("\n\n**Not found or not readable:** the shortcuts of {}.", missing.join(", ")));
    }
    let pages = [
        ("welcome", "Welcome", welcome),
        ("namespaces", "Namespaces", "# Namespaces\n\nEvery shortcut lives in a namespace: `de` for a language, `.de` for a country, `leo` for a dictionary, `o` for everything else.\n\nYour language, your country and `o` are searched by themselves. Put any other one in front of the shortcut: `de.w berlin`, `.de.a tee`.\n\nType `ns:de` to see only the shortcuts of one namespace.".into()),
        ("tags", "Tags", "# Tags\n\nTags describe what a shortcut is for. Type `tag:video` or `tag:web-search` to see only such shortcuts, or `url:github` to look for a part of the address.".into()),
        ("advanced", "Your Own Shortcuts", "# Your own shortcuts\n\nTrovu can read shortcuts and settings from a public GitHub repository of yours, called `trovu-data-user`. The [documentation](https://trovu.net/docs/users/advanced/) shows how to set it up. Then put your GitHub name into the extension settings.\n\nSend the query `reload` to fetch all shortcuts again, for example after a change. GitHub can need a few minutes until it shows new files.".into()),
    ];
    pages
        .into_iter()
        .map(|(id, title, markdown)| {
            let mut item = Row { id, title, icon: kit::icon("document", "secondarytext"), actions: vec![docs.clone(), reload.clone()], ..Row::default() }.build();
            kit::aside(&mut item, &markdown, vec![]);
            item
        })
        .collect()
}

impl App for Trovu {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": true, "details": true})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, _screen: &mut Value) -> Result<(), Fault> {
        prepare(ctx, payload, false).await
    }

    fn draw(&self, screen: &Value, _payload: &Value, view: &mut View) -> (String, Value) {
        let typed = text(screen, "query");
        let details = screen["details"] == true;
        let mut rows = vec![];
        let mut more = false;
        match loaded() {
            None => {
                let refresh = kit::refresh(view);
                rows.push(kit::nothing(screen, "No Shortcuts", "Load the shortcuts again.", &[refresh]));
            }
            Some(loaded) if typed.is_empty() => rows = help(&loaded, view),
            Some(loaded) => {
                let common = [
                    view.action("Send Query", "send", Value::Null),
                    view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null),
                ];
                let found = loaded.engine.suggest(typed);
                more = found.len() > kit::shown(screen, PAGE);
                rows = found.iter().take(kit::shown(screen, PAGE)).map(|shortcut| suggestion(shortcut, &loaded, &common, view)).collect();
                if rows.is_empty() {
                    rows.push(Row { id: "send", title: "Press Enter to send the query", icon: kit::icon("arrowright", "secondarytext"), actions: common.to_vec(), ..Row::default() }.build());
                }
            }
        }
        let props = kit::props(screen, "Type a shortcut, for example: w berlin", more);
        ("Trovu".into(), kit::collection(screen, rows, kit::also(props, "isShowingDetail", details || typed.is_empty())))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "details" {
            screen["details"] = json!(screen["details"] != true);
            return Ok(After::Redraw);
        }
        let query = Query::parse(text(screen, "query"));
        if verb == "reload" || query.is_reload() {
            prepare(ctx, payload, true).await?;
            return Ok(After::Said("Loaded the shortcuts again".into()));
        }
        prepare(ctx, payload, false).await?;
        let loaded = loaded().ok_or("Load the shortcuts again")?;
        let address = kit::blocking(move || {
            let now = kit::now();
            // A namespace in front of the shortcut also changes the language or the country.
            Engine::new(&loaded.data, Some(&query), now).call(&query, &loaded.data, now)
        })
        .await?
        .map_err(|problem| Fault::titled("Not Opened", problem))?;
        ui::open_url(ctx, &address).await?;
        Ok(After::Stay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configuration_is_read_with_care() {
        let found = config(&json!({"language": "DE", "country": "../x", "defaultKeyword": "g", "namespaces": ["o"], "debug": true}));
        assert_eq!((found.language.as_deref(), found.country, found.keyword.as_deref(), found.namespaces.unwrap().len()), (Some("de"), None, Some("g"), 1));
        assert!(config(&json!("x")).namespaces.is_none());
    }

    #[test]
    fn namespaces_point_to_files() {
        let address = |raw: Value| namespace(&raw, "ada").map(|(name, _, address)| (name, address.unwrap_or_default()));
        let file = |user: &str| format!("https://raw.githubusercontent.com/{user}/trovu-data-user/master/shortcuts.yml");
        assert_eq!(address(json!({"github": "."})), Some(("ada".into(), file("ada"))));
        assert_eq!(address(json!({"github": "bob", "name": "b"})), Some(("b".into(), file("bob"))));
        assert_eq!(address(json!({"url": "https://x.example/s.yml", "name": "x"})), Some(("x".into(), "https://x.example/s.yml".into())));
        assert_eq!(address(json!({"github": "../../evil"})), Some(("../../evil".into(), String::new())));
        assert_eq!(address(json!("old-x")), None);
        assert_eq!(address(json!({"url": "https://x.example"})), None);
        assert!(namespace(&json!({"name": "me", "shortcuts": {"x 0": "https://x.example"}}), "ada").unwrap().1.unwrap().contains_key("x 0"));
        for bad in ["", "a b", "a/b", "-a", "a-", "ы", &"a".repeat(40)] {
            assert!(!is_github_user(bad), "{bad}");
        }
    }

    #[test]
    fn keys_need_a_word_and_a_number() {
        let kept = shortcuts(&json!({"g 1": "https://a.example/<q>", "g": "https://a.example", "g x": "https://a.example", " 1": "https://a.example", "h 0": 5}));
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["g 1"]);
        assert!(shortcuts(&json!([1])).is_empty());
    }
}
