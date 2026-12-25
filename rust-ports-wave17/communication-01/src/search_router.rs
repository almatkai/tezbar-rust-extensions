//! Search Router: `!g cats` opens the right search page directly, without a redirect service.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use engines::{Builtin, Registry, MARK};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod engines;

const SHOWN: usize = 20;
const URLS: usize = 8;
const CUSTOM: &str = "engines";
const SETTINGS: &str = "settings";
const FILTERS: [(&str, &str); 3] = [("all", "All Engines"), ("custom", "Custom Only"), ("builtin", "Built-in Only")];
const PREFIX_WARNING: &str = "The prefix in the settings cannot be used, so ! is used instead. A prefix has no spaces, and @ is reserved for sites.";

/// The prefix of engine triggers, and whether the one in the settings had to be replaced.
fn prefix(preferences: &Value) -> (String, bool) {
    let wanted = preferences["engineTriggerPrefix"].as_str().unwrap_or("!").trim();
    if wanted == "@" || wanted.chars().any(|c| c.is_whitespace() || c.is_control()) || wanted.len() > 20 {
        ("!".into(), true)
    } else {
        (wanted.to_owned(), false)
    }
}

struct Plan {
    engine: Value,
    query: String,
    /// A trigger that no engine has. A newer list may know it.
    unknown: bool,
}

/// Which engine a query is for, and what is left of the query for it.
fn plan(raw: &str, prefix: &str, registry: &Registry) -> Plan {
    let mut words: Vec<&str> = raw.split_whitespace().collect();
    let first = words.first().copied().unwrap_or_default();
    let explicit = if prefix == "!" { None } else { first.strip_prefix(prefix).filter(|key| !key.is_empty()) };
    let bang = words.iter().position(|word| word.len() > 1 && word.starts_with('!'));
    let banged = bang.and_then(|at| registry.find(&words[at][1..]));
    let mut unknown = None;
    let engine = match explicit.and_then(|key| registry.find(key)) {
        // A written “!bang” says more than a first word that only happens to be a trigger.
        Some(engine) if !prefix.is_empty() || banged.is_none() => {
            words.remove(0);
            Some(engine)
        }
        _ => {
            if let Some(at) = bang {
                let word = words.remove(at);
                unknown = banged.is_none().then(|| word[1..].to_lowercase());
            }
            banged
        }
    };
    // `@gh` narrows the search to that site. E-mail addresses and unknown names stay as they are.
    let site = words.iter().enumerate().find_map(|(at, word)| Some((at, registry.find(word.strip_prefix('@')?)?)));
    let narrowed = site.map(|(at, engine)| {
        words.remove(at);
        format!("site:{}", engines::site(engine))
    });
    let mut parts: Vec<&str> = unknown.as_deref().into_iter().chain(words).collect();
    parts.extend(narrowed.as_deref());
    Plan { engine: engine.unwrap_or_else(|| registry.default_engine()).clone(), query: parts.join(" "), unknown: unknown.is_some() }
}

/// The addresses to open for a query. Without a query it is the start page of the site.
fn targets(engine: &Value, query: &str) -> Vec<String> {
    let addresses = engines::urls(engine);
    if query.trim().is_empty() {
        let start = addresses.first().and_then(|url| url::Url::parse(url).ok()).map(|url| url.origin().ascii_serialization());
        return start.into_iter().collect();
    }
    let encoded = sdk::encode_component(query.trim()).replace("%2F", "/");
    addresses.iter().map(|url| url.replace(MARK, &encoded)).collect()
}

/// Opens the pages. The message is there only when there were several.
async fn go(ctx: &ExtensionContext, engine: &Value, query: &str) -> Result<After, Fault> {
    let pages = targets(engine, query);
    if pages.is_empty() {
        return Err(Fault::titled("Not Opened", "This search engine has no valid address."));
    }
    for page in &pages {
        ui::open_url(ctx, page).await.map_err(|error| Fault::titled("Not Opened", if page.len() > 4000 { "This query is too long for an address.".into() } else { error }))?;
    }
    kit::hide(ctx).await;
    Ok(if pages.len() > 1 { After::Said("Opened".into(), format!("{} pages for {}", pages.len(), ui::clean_line(query, 100))) } else { After::Stay })
}

async fn customs(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let saved = sdk::read_store(ctx, CUSTOM).await.map_err(|_| Fault::titled("Unreadable Data", "The file with your own search engines cannot be read."))?;
    Ok(kit::array(&saved["list"]).iter().filter(|engine| engines::usable(engine)).cloned().collect())
}

async fn registry(ctx: &ExtensionContext, builtin: std::sync::Arc<Builtin>) -> Result<Registry, Fault> {
    let settings = sdk::read_store(ctx, SETTINGS).await.unwrap_or_default();
    Ok(Registry { custom: customs(ctx).await?, builtin, default: text(&settings, "default").to_owned() })
}

async fn search(ctx: &ExtensionContext, query: &str, prefix: &str) -> Result<After, Fault> {
    let builtin = engines::saved(ctx).await;
    let mut chosen = plan(query, prefix, &registry(ctx, builtin.clone()).await?);
    if chosen.unknown && builtin.older_than(engines::DAY) {
        if let Ok(newer) = engines::download(ctx).await {
            chosen = plan(query, prefix, &registry(ctx, newer).await?);
        }
    }
    go(ctx, &chosen.engine, &chosen.query).await
}

struct Router {
    command: Command,
    prefix: String,
    warning: bool,
}

#[derive(PartialEq)]
enum Command {
    Search,
    Browse,
    Add,
}

impl Router {
    fn editor(engine: &Value) -> Value {
        let custom = engine["custom"] == true;
        let mut addresses = engines::urls(engine);
        addresses.truncate(URLS);
        let values = json!({
            "name": text(engine, "s"), "trigger": text(engine, "t"), "category": text(engine, "c"), "subcategory": text(engine, "sc"),
        });
        json!({"page": "edit", "editing": if custom { text(engine, "t") } else { "" }, "urls": addresses.len().max(1), "first": values, "addresses": addresses})
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let (editing, first) = (!text(screen, "editing").is_empty(), &screen["first"]);
        let count = screen["urls"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(1).clamp(1, URLS);
        let mut fields = vec![];
        if self.warning {
            fields.push(kit::describe("Prefix", PREFIX_WARNING));
        }
        let value = |name: &str| first[name].clone();
        let field = |id: &str, title: &str, default: Value, hint: &str| kit::field("TextField", id, title, screen, if default.is_null() { json!("") } else { default }, json!({"placeholder": hint}));
        fields.push(field("name", "Name", value("name"), "My Wiki"));
        fields.push(field("trigger", "Trigger", value("trigger"), &format!("wiki, used as {}wiki", self.prefix)));
        for index in 0..count {
            let title = if count == 1 { "Search Address".to_owned() } else { format!("Search Address {}", index + 1) };
            fields.push(field(&format!("url_{index}"), &title, screen["addresses"][index].clone(), "https://example.com/search?q={{{s}}}"));
        }
        fields.push(kit::describe("", "The query takes the place of {{{s}}}. All addresses of an engine open together, each in its own tab."));
        fields.push(field("category", "Category", value("category"), "Optional"));
        fields.push(field("subcategory", "Subcategory", value("subcategory"), "Optional"));
        let mut actions = vec![view.submit(if editing { "Save Search Engine" } else { "Add Search Engine" }, "save", Value::Null)];
        if count < URLS {
            actions.push(view.submit("Add Another Address", "more", count + 1));
            kit::key(view, "n");
        }
        if count > 1 {
            actions.push(view.submit("Remove Last Address", "more", count - 1));
        }
        Page::new(if editing { "Edit Search Engine" } else { "Add Search Engine" }, kit::form(fields, actions))
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let editing = text(screen, "editing").to_owned();
        let builtin = engines::saved(ctx).await;
        let count = screen["urls"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(1).clamp(1, URLS);
        let ids: Vec<String> = (0..count).map(|index| format!("url_{index}")).collect();
        let mut errors: Vec<(&str, String)> = vec![];
        let name = ui::clean_line(text(form, "name"), 200);
        if name.is_empty() {
            errors.push(("name", "Enter a name".into()));
        }
        let typed = text(form, "trigger").trim();
        let trigger = typed.strip_prefix('!').unwrap_or(typed).to_lowercase();
        let plain = !trigger.is_empty() && trigger.len() <= 60 && trigger.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if !plain && builtin.find(&trigger).is_none() {
            errors.push(("trigger", "Use letters, digits, - and _, or the trigger of a built-in engine".into()));
        } else if trigger != editing && customs(ctx).await?.iter().any(|engine| text(engine, "t") == trigger) {
            errors.push(("trigger", "One of your engines already has this trigger".into()));
        }
        let mut addresses = vec![];
        for id in &ids {
            let url = text(form, id).trim();
            match engines::check_address(url) {
                Ok(()) => addresses.push(url.to_owned()),
                Err(reason) => errors.push((id, reason.into())),
            }
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let category = ui::clean_line(text(form, "category"), 100);
        let engine = json!({
            "s": name, "t": trigger, "urls": addresses, "d": engines::host(&addresses[0]), "custom": true,
            "c": if category.is_empty() { "Online Services".to_owned() } else { category }, "sc": ui::clean_line(text(form, "subcategory"), 100),
        });
        let (before, now) = (if editing.is_empty() { trigger.clone() } else { editing.clone() }, trigger.clone());
        kit::change(ctx, CUSTOM, move |store| {
            let mut list: Vec<Value> = kit::array(&store["list"]).iter().filter(|known| text(known, "t") != before && text(known, "t") != now).cloned().collect();
            list.push(engine);
            list.sort_by(|a, b| text(a, "t").cmp(text(b, "t")));
            *store = json!({"list": list});
            Ok(())
        })
        .await?;
        let settings = sdk::read_store(ctx, SETTINGS).await.unwrap_or_default();
        if !editing.is_empty() && text(&settings, "default") == editing {
            kit::remember(ctx, SETTINGS, "default", json!(trigger)).await?;
        }
        let said = if editing.is_empty() { "Search Engine Added" } else { "Search Engine Saved" };
        if self.command == Command::Add {
            // The form is the whole command: leave it empty for another engine.
            *screen = Self::editor(&Value::Null);
            return Ok(After::Said(said.into(), format!("{}{trigger}", self.prefix)));
        }
        Ok(After::Done(said.into(), format!("{}{trigger}", self.prefix)))
    }

    fn rows(&self, registry: &Registry, query: &str, filter: &str) -> Vec<Value> {
        let cleaned = query.strip_prefix(self.prefix.as_str()).unwrap_or(query).replace('!', "");
        let default = registry.default_engine();
        let found = registry.browse(cleaned.trim(), filter, SHOWN);
        let row = |engine: &Value| {
            let (custom, trigger) = (engine["custom"] == true, text(engine, "t"));
            let hidden = !custom && registry.custom.iter().any(|own| text(own, "t").eq_ignore_ascii_case(trigger));
            let note = if custom {
                registry.builtin.find(trigger).map_or_else(|| "Custom".to_owned(), |under| format!("Replaces {}", ui::clean_line(text(under, "s"), 60)))
            } else if hidden {
                "Replaced by yours".to_owned()
            } else {
                String::new()
            };
            json!({"engine": engine, "aliases": registry.aliases(engine), "hidden": hidden, "note": note, "default": std::ptr::eq(engine, default)})
        };
        found.into_iter().map(row).collect()
    }

    fn browse(&self, screen: &Value, view: &mut View) -> Page {
        let filter = text(screen, "filter");
        let mut rows = vec![];
        for entry in kit::array(&screen["rows"]) {
            let (engine, hidden) = (&entry["engine"], entry["hidden"] == true);
            let (name, trigger) = (ui::clean_line(text(engine, "s"), 200), text(engine, "t"));
            let shortcut = format!("{}{trigger}", self.prefix);
            let aliases: Vec<&str> = kit::array(&entry["aliases"]).iter().filter_map(Value::as_str).collect();
            let mut actions = vec![view.action(&format!("Search with {name}"), "push", json!({"page": "one", "server": true, "query": "", "engine": engine}))];
            if !hidden {
                actions.push(view.action("Set as Default", "default", engine.clone()));
            }
            actions.push(view.action("Add Search Engine", "push", Self::editor(&Value::Null)));
            kit::key(view, "n");
            if engine["custom"] == true {
                actions.push(view.action("Edit Search Engine", "push", Self::editor(engine)));
                kit::key(view, "e");
                actions.push(kit::danger(view, "Delete Search Engine", "delete", json!({"name": name, "trigger": trigger})));
            } else if !hidden {
                actions.push(view.action("Create Own Version", "push", Self::editor(engine)));
            }
            if !hidden {
                actions.push(kit::copy(view, "Copy Trigger", &shortcut, "Copied the trigger"));
            }
            for alias in aliases.iter().take(12) {
                let alias = format!("{}{alias}", self.prefix);
                actions.push(kit::copy(view, &format!("Copy {alias}"), &alias, "Copied the trigger"));
            }
            actions.push(kit::copy(view, "Copy Domain", engines::site(engine), "Copied the domain"));
            actions.push(kit::refresh(view));
            let also: String = aliases.iter().take(2).map(|alias| format!("  {}{alias}", self.prefix)).collect();
            let count = kit::array(&engine["urls"]).len();
            rows.push(
                Row {
                    id: &format!("{}{trigger}", if engine["custom"] == true { "custom-" } else { "" }),
                    title: &name,
                    subtitle: &format!("{shortcut}{also}{}", if aliases.len() > 2 { " …" } else { "" }),
                    accessories: vec![
                        kit::note(text(entry, "note")),
                        kit::note(if count > 1 { format!("{count} addresses") } else { String::new() }),
                        kit::note(engines::site(engine)),
                        if entry["default"] == true { kit::tag("Default", "green") } else { Value::Null },
                    ],
                    actions,
                    ..Row::default()
                }
                .build(),
            );
        }
        let mut title = format!("{} engines", kit::show(&screen["total"]));
        if screen["offline"] == true {
            title += ". The public list could not be loaded; refresh to try again.";
        }
        if self.warning {
            title = PREFIX_WARNING.to_owned();
        }
        let children = if rows.is_empty() {
            let ids = [view.action("Add Search Engine", "push", Self::editor(&Value::Null)), kit::refresh(view)];
            let (title, hint) = if filter == "custom" { ("No Custom Engines", "Add an engine with your own trigger and address.") } else { ("Nothing Found", "Try another name, trigger or domain.") };
            vec![ui::empty("List.EmptyView", title, hint, &ids)]
        } else {
            vec![ui::section(&title, rows)]
        };
        let choices = view.dropdown("Show", filter, "filter", FILTERS.iter().copied());
        Page::new("Search Engines", kit::list(children,json!({"searchBarPlaceholder": "Name, trigger or domain", "searchBarAccessory": choices})))
    }

    fn start(&self, screen: &Value, view: &mut View) -> Page {
        let mut fields = vec![];
        if self.warning {
            fields.push(kit::describe("Prefix", PREFIX_WARNING));
        }
        let mark = &self.prefix;
        fields.push(kit::field("TextField", "query", "Query", screen, screen["query"].clone(), json!({"placeholder": format!("{mark}yt guitar lessons")})));
        let examples: Vec<String> = kit::array(&screen["examples"]).iter().map(|pair| format!("{mark}{} {}", kit::show(&pair[0]), kit::show(&pair[1]))).collect();
        fields.push(kit::describe("Examples", &examples.join("\n")));
        let plain = if mark.is_empty() { "The first word is read as a trigger if an engine has it." } else { "Without a trigger, the default engine searches." };
        fields.push(kit::describe("How It Works", &format!("{plain}\nA trigger can also be written as !g anywhere in the query.\nAdd @gh to search only within that site.\nA trigger alone opens the site.")));
        let actions = vec![view.submit("Search the Web", "search", Value::Null)];
        Page::new("Search the Web", kit::form(fields, actions))
    }
}

impl App for Router {
    fn home(&self, payload: &Value) -> Value {
        match self.command {
            Command::Search => {
                let given = ui::clean_line(text(&payload["argumentValues"], "query"), 2000);
                let given = if given.is_empty() { ui::clean_line(text(payload, "searchText"), 2000) } else { given };
                json!({"page": "start", "query": given})
            }
            Command::Browse => json!({"page": "browse", "server": true, "query": ""}),
            Command::Add => Self::editor(&Value::Null),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "page") {
            "start" => {
                let registry = registry(ctx, engines::saved(ctx).await).await?;
                let samples = [("g", "northern lights"), ("yt", "guitar lessons"), ("w", "Almaty"), ("gh", "markdown parser")];
                screen["examples"] = samples.iter().filter_map(|(key, query)| Some(json!([key, format!("{query}   →   {}", text(registry.find(key)?, "s"))]))).collect();
                Ok(())
            }
            "browse" => {
                let searching = screen["searching"] == true;
                if screen["filter"].is_null() {
                    let settings = sdk::read_store(ctx, SETTINGS).await.unwrap_or_default();
                    let kept = FILTERS.iter().find(|(id, _)| settings["filter"] == *id).map_or("all", |(id, _)| id);
                    screen["filter"] = json!(kept);
                }
                let mut builtin = engines::saved(ctx).await;
                // Opening looks once a week, Refresh always, typing never.
                if screen["forced"] == true || (!searching && screen["opened"] != true && builtin.older_than(7 * engines::DAY)) {
                    let newer = engines::download(ctx).await;
                    screen["offline"] = json!(newer.is_err());
                    builtin = newer.unwrap_or(builtin);
                }
                screen["opened"] = json!(true);
                let registry = registry(ctx, builtin).await?;
                screen["total"] = json!(registry.custom.len() + registry.builtin.len());
                let rows = self.rows(&registry, text(screen, "query"), text(screen, "filter"));
                screen["rows"] = json!(rows);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "page") {
            "browse" => self.browse(screen, view),
            "one" => {
                let (engine, query) = (&screen["engine"], text(screen, "query"));
                let name = ui::clean_line(text(engine, "s"), 200);
                let actions = vec![view.action(&format!("Search with {name}"), "one", Value::Null)];
                let title = if query.is_empty() { format!("Open {name}") } else { format!("Search for “{query}”") };
                let row = Row { id: "go", title: &title, subtitle: engines::site(engine), icon: kit::icon("globe", "blue"), actions, ..Row::default() };
                Page::new(&*name, kit::list(vec![row.build()], json!({"searchBarPlaceholder": format!("Search with {name}")})))
            }
            "edit" => self.form(screen, view),
            _ => self.start(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "search" => {
                kit::typed(screen, payload);
                search(ctx, text(&payload["formValues"], "query"), &self.prefix).await
            }
            "one" => go(ctx, &screen["engine"], text(screen, "query")).await,
            "more" => {
                kit::typed(screen, payload);
                screen["urls"] = data;
                Ok(After::Redraw)
            }
            "save" => self.save(ctx, payload, screen).await,
            "filter" => {
                let chosen = FILTERS.iter().find(|(id, _)| payload["formValues"]["value"] == *id).map_or("all", |(id, _)| id);
                screen["filter"] = json!(chosen);
                // Not worth a failure: the choice only does not come back next time.
                let _ = kit::remember(ctx, SETTINGS, "filter", json!(chosen)).await;
                let registry = registry(ctx, engines::saved(ctx).await).await?;
                let rows = self.rows(&registry, text(screen, "query"), chosen);
                screen["rows"] = json!(rows);
                Ok(After::Redraw)
            }
            "default" => {
                kit::remember(ctx, SETTINGS, "default", json!(text(&data, "t"))).await?;
                let registry = registry(ctx, engines::saved(ctx).await).await?;
                let rows = self.rows(&registry, text(screen, "query"), text(screen, "filter"));
                screen["rows"] = json!(rows);
                Ok(After::Said("Default Engine".into(), ui::clean_line(text(&data, "s"), 200)))
            }
            "delete" => {
                let (name, trigger) = (text(&data, "name"), text(&data, "trigger").to_owned());
                if !kit::confirm(ctx, &format!("Delete “{name}”?"), &format!("The trigger {}{trigger} stops working.", self.prefix), "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, CUSTOM, move |store| {
                    let list: Vec<Value> = kit::array(&store["list"]).iter().filter(|known| text(known, "t") != trigger).cloned().collect();
                    *store = json!({"list": list});
                    Ok(())
                })
                .await?;
                let registry = registry(ctx, engines::saved(ctx).await).await?;
                let rows = self.rows(&registry, text(screen, "query"), text(screen, "filter"));
                screen["rows"] = json!(rows);
                Ok(After::Said("Deleted".into(), name.to_owned()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (prefix, warning) = prefix(&payload["preferences"]);
    let command = match command {
        "search" => Command::Search,
        "add-custom-search-engine" => Command::Add,
        _ => Command::Browse,
    };
    let router = Router { command, prefix, warning };
    let reply = kit::serve(&router, ctx, op, payload, state).await?;
    if op != "extension:run-command" || router.command != Command::Search {
        return Ok(reply);
    }
    // A query typed in the launcher is searched at once. The form stays for the next one.
    let query = text(&router.home(payload), "query").to_owned();
    if query.is_empty() {
        return Ok(reply);
    }
    Ok(match search(ctx, &query, &router.prefix).await {
        Ok(After::Said(title, message)) => kit::with_toast(reply, &title, &message, true),
        Ok(_) => reply,
        Err(fault) => kit::with_toast(reply, &fault.title, &fault.message, false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> Registry {
        let custom = json!({"s": "Свой", "t": "gh", "d": "git.example", "urls": ["https://git.example/?q={{{s}}}", "https://b.example/{{{s}}}"], "custom": true});
        Registry { custom: vec![custom], builtin: std::sync::Arc::new(Builtin::small()), default: "ddg".into() }
    }

    fn planned(query: &str, prefix: &str) -> (String, String) {
        let plan = plan(query, prefix, &own());
        (text(&plan.engine, "t").to_owned(), plan.query)
    }

    #[test]
    fn a_trigger_picks_the_engine() {
        for (query, prefix, engine, rest) in [
            ("!yt guitar lessons", "!", "yt", "guitar lessons"),
            ("cats !G", "!", "g", "cats"),
            ("cats  and !w dogs", "!", "w", "cats and dogs"),
            ("plain words", "!", "ddg", "plain words"),
            ("!nope cats", "!", "ddg", "nope cats"),
            ("Almaty !", "!", "ddg", "Almaty !"),
            (";yt cats", ";", "yt", "cats"),
            (";yt cats !g", ";", "yt", "cats !g"),
            ("yt cats", "", "yt", "cats"),
            ("yt cats !g", "", "g", "yt cats"),
            ("!yt", "!", "yt", ""),
            ("", "!", "ddg", ""),
            ("Привет 🙂 !w", "!", "w", "Привет 🙂"),
        ] {
            assert_eq!(planned(query, prefix), (engine.into(), rest.into()), "{query:?} with {prefix:?}");
        }
        assert!(plan("!nope x", "!", &own()).unknown && !plan("!g x", "!", &own()).unknown);
    }

    #[test]
    fn an_at_sign_narrows_to_a_site() {
        assert_eq!(planned("parser @gh fast", "!").1, "parser fast site:git.example");
        assert_eq!(planned("a@b.example @nobody", "!").1, "a@b.example @nobody");
        assert_eq!(planned("!yt cats @w", "!"), ("yt".into(), "cats site:en.wikipedia.org".into()));
    }

    #[test]
    fn addresses_are_filled_in() {
        let registry = own();
        assert_eq!(targets(registry.find("GH").unwrap(), "a b/ц&"), ["https://git.example/?q=a%20b/%D1%86%26", "https://b.example/a%20b/%D1%86%26"]);
        assert_eq!(targets(registry.find("yt").unwrap(), " "), ["https://www.youtube.com"]);
    }

    #[test]
    fn a_bad_prefix_is_replaced() {
        let read = |value: Value| prefix(&json!({"engineTriggerPrefix": value}));
        assert_eq!(read(json!(" ; ")), (";".into(), false));
        assert_eq!(read(json!("")), (String::new(), false));
        assert_eq!(read(Value::Null), ("!".into(), false));
        for bad in ["@", "a b"] {
            assert_eq!(read(json!(bad)), ("!".into(), true));
        }
    }
}
