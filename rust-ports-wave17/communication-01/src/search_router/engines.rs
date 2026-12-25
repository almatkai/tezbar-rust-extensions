//! The search engines: Kagi's public list of bangs, a few built-in ones for the time before that
//! list was loaded, and the user's own.
use crate::kit::{self, text};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web::Request;
use tokio::sync::Mutex;

/// Where the query goes in an address.
pub const MARK: &str = "{{{s}}}";
pub const DAY: i64 = 24 * 3600;
const LIST: &str = "https://raw.githubusercontent.com/kagisearch/bangs/main/data/bangs.json";
const KAGI: &str = "https://raw.githubusercontent.com/kagisearch/bangs/main/data/kagi_bangs.json";
const STORE: &str = "bangs";
const LIMIT: usize = 12 * 1024 * 1024;
/// A shorter answer is not the list.
const FEWEST: usize = if cfg!(feature = "fixture-network") { 3 } else { 1000 };

const SMALL: [(&str, &str, &str, &[&str]); 14] = [
    ("g", "Google", "https://www.google.com/search?q={{{s}}}", &["google"]),
    ("ddg", "DuckDuckGo", "https://duckduckgo.com/?q={{{s}}}", &["duckduckgo"]),
    ("b", "Bing", "https://www.bing.com/search?q={{{s}}}", &["bing"]),
    ("k", "Kagi", "https://kagi.com/search?q={{{s}}}", &["kagi"]),
    ("yt", "YouTube", "https://www.youtube.com/results?search_query={{{s}}}", &["youtube"]),
    ("w", "Wikipedia", "https://en.wikipedia.org/w/index.php?search={{{s}}}", &["wiki", "wikipedia"]),
    ("gm", "Google Maps", "https://www.google.com/maps/search/{{{s}}}", &["maps"]),
    ("gi", "Google Images", "https://www.google.com/search?tbm=isch&q={{{s}}}", &["images"]),
    ("gh", "GitHub", "https://github.com/search?q={{{s}}}", &["github"]),
    ("so", "Stack Overflow", "https://stackoverflow.com/search?q={{{s}}}", &["stackoverflow"]),
    ("r", "Reddit", "https://www.reddit.com/search/?q={{{s}}}", &["reddit"]),
    ("a", "Amazon", "https://www.amazon.com/s?k={{{s}}}", &["amazon"]),
    ("mdn", "MDN Web Docs", "https://developer.mozilla.org/en-US/search?q={{{s}}}", &[]),
    ("npm", "npm", "https://www.npmjs.com/search?q={{{s}}}", &[]),
];

pub fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|url| Some(url.host_str()?.to_owned())).unwrap_or_default()
}

/// The site an engine finds things on, which may differ from the site that searches.
pub fn site(engine: &Value) -> &str {
    Some(text(engine, "ad")).filter(|site| !site.is_empty()).unwrap_or_else(|| text(engine, "d"))
}

pub fn urls(engine: &Value) -> Vec<String> {
    kit::array(&engine["urls"]).iter().filter_map(|url| Some(url.as_str()?.to_owned())).collect()
}

/// Whether an entry of the user's file can be used.
pub fn usable(engine: &Value) -> bool {
    !text(engine, "t").is_empty() && !text(engine, "s").is_empty() && !urls(engine).is_empty()
}

pub fn check_address(url: &str) -> Result<(), &'static str> {
    if url.is_empty() {
        return Err("Enter an address");
    }
    if !url.contains(MARK) {
        return Err("Write {{{s}}} where the query goes");
    }
    let example = url.replace(MARK, "test");
    tezbar_port_kit::web::safe_link(&example).map(|_| ()).ok_or("Enter a full address that starts with https://")
}

/// An entry of Kagi's list in the form this port keeps, or `None` for one it cannot use.
fn entry(raw: &Value) -> Option<Value> {
    let (name, trigger, template) = (raw["s"].as_str()?, raw["t"].as_str()?, raw["u"].as_str()?);
    // Kagi writes its own pages without the address of the site.
    let url = if template.starts_with('/') { format!("https://kagi.com{template}") } else { template.to_owned() };
    if trigger.is_empty() || trigger.chars().any(char::is_whitespace) || check_address(&url).is_err() {
        return None;
    }
    let mut kept = json!({"s": name, "t": trigger, "d": raw["d"].as_str().unwrap_or_default(), "urls": [url]});
    for key in ["ad", "ts", "c", "sc"] {
        if !raw[key].is_null() {
            kept[key] = raw[key].clone();
        }
    }
    Some(kept)
}

pub struct Builtin {
    at: i64,
    engines: Vec<Value>,
    primary:HashMap<String, usize>,
    aliases: HashMap<String, usize>,
}

impl Builtin {
    fn new(engines: Vec<Value>, at: i64) -> Self {
        let (mut primary, mut aliases) = (HashMap::new(), HashMap::new());
        for (index, engine) in engines.iter().enumerate() {
            primary.entry(text(engine, "t").to_lowercase()).or_insert(index);
        }
        for (index, engine) in engines.iter().enumerate() {
            for alias in kit::array(&engine["ts"]).iter().filter_map(Value::as_str).map(str::to_lowercase) {
                if !primary.contains_key(&alias) {
                    aliases.entry(alias).or_insert(index);
                }
            }
        }
        Self { at, engines, primary, aliases }
    }

    pub fn small() -> Self {
        let engine = |(trigger, name, url, aliases): &(&str, &str, &str, &[&str])| json!({"s": name, "t": trigger, "d": host(&url.replace(MARK, "")), "urls": [url], "ts": aliases});
        Self::new(SMALL.iter().map(engine).collect(), 0)
    }

    pub fn len(&self) -> usize {
        self.engines.len()
    }

    pub fn older_than(&self, seconds: i64) -> bool {
        let age = chrono::Utc::now().timestamp().saturating_sub(self.at);
        !(0..=seconds).contains(&age)
    }

    fn primary(&self, trigger: &str) -> Option<&Value> {
        self.engines.get(*self.primary.get(&trigger.to_lowercase())?)
    }

    /// By trigger or alias.
    pub fn find(&self, trigger: &str) -> Option<&Value> {
        self.primary(trigger).or_else(|| self.engines.get(*self.aliases.get(&trigger.to_lowercase())?))
    }
}

pub struct Registry {
    pub custom: Vec<Value>,
    pub builtin: Arc<Builtin>,
    /// The trigger of the default engine, as saved.
    pub default: String,
}

impl Registry {
    fn own(&self, trigger: &str) -> Option<&Value> {
        self.custom.iter().find(|engine| text(engine, "t") == trigger.to_lowercase())
    }

    /// The user's engines come first, also for the aliases of a built-in engine they replace.
    pub fn find(&self, trigger: &str) -> Option<&Value> {
        self.own(trigger).or_else(|| {
            let builtin = self.builtin.find(trigger)?;
            Some(self.own(text(builtin, "t")).unwrap_or(builtin))
        })
    }

    pub fn default_engine(&self) -> &Value {
        let by_trigger = |trigger: &str| self.own(trigger).or_else(|| self.builtin.primary(trigger));
        by_trigger(&self.default).or_else(|| by_trigger("g")).or_else(|| self.builtin.engines.first()).unwrap_or(&Value::Null)
    }

    /// The other triggers that lead to this very engine.
    pub fn aliases(&self, engine: &Value) -> Vec<String> {
        let Some(builtin) = self.builtin.primary(text(engine, "t")) else { return vec![] };
        let names = kit::array(&builtin["ts"]).iter().filter_map(Value::as_str);
        names.filter(|alias| self.find(alias).is_some_and(|found| std::ptr::eq(found, engine))).map(str::to_owned).collect()
    }

    /// The best matches, own engines first among equals.
    pub fn browse(&self, query: &str, filter: &str, limit: usize) -> Vec<&Value> {
        let own = self.custom.iter().filter(|_| filter != "builtin");
        let hidden = |engine: &Value| filter == "all" && self.own(text(engine, "t")).is_some();
        let builtin = self.builtin.engines.iter().filter(|engine| filter != "custom" && !hidden(engine));
        let mut found: Vec<(u32, &Value)> = own.chain(builtin).filter_map(|engine| Some((rank(engine, query)?, engine))).collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().take(limit).map(|(_, engine)| engine).collect()
    }
}

/// How well an engine fits what was typed; smaller is better.
fn rank(engine: &Value, query: &str) -> Option<u32> {
    let query = query.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let (trigger, name) = (text(engine, "t").to_lowercase(), text(engine, "s").to_lowercase());
    let aliases: Vec<String> = kit::array(&engine["ts"]).iter().filter_map(Value::as_str).map(str::to_lowercase).collect();
    let sites = [text(engine, "ad").to_lowercase(), text(engine, "d").to_lowercase()];
    let tests = [
        trigger == query,
        aliases.contains(&query),
        name == query,
        name.starts_with(&query),
        trigger.starts_with(&query),
        aliases.iter().any(|alias| alias.starts_with(&query)),
        name.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(&query)),
        name.contains(&query),
        sites.iter().any(|site| site.contains(&query)),
        query.split_whitespace().all(|word| name.contains(word) || sites.iter().any(|site| site.contains(word))),
    ];
    tests.iter().position(|fits| *fits).and_then(|place| u32::try_from(place + 1).ok())
}

static LOADED: Mutex<Option<Arc<Builtin>>> = Mutex::const_new(None);

/// The list as last loaded, without a request.
pub async fn saved(ctx: &ExtensionContext) -> Arc<Builtin> {
    let mut loaded = LOADED.lock().await;
    if let Some(known) = loaded.as_ref() {
        return known.clone();
    }
    let mut store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let engines: Vec<Value> = match store["list"].take() {
        Value::Array(list) => list.into_iter().filter(usable).collect(),
        _ => vec![],
    };
    let builtin = Arc::new(if engines.len() < FEWEST { Builtin::small() } else { Builtin::new(engines, store["at"].as_i64().unwrap_or(0)) });
    *loaded = Some(builtin.clone());
    builtin
}

/// Loads the public list and keeps it.
pub async fn download(ctx: &ExtensionContext) -> Result<Arc<Builtin>, String> {
    let get = |url| async move { kit::judge(kit::read(|| Request::get(url).limit(LIMIT)).await?, "GitHub").map_err(String::from) };
    let (main, kagi) = tokio::join!(get(LIST), get(KAGI));
    let (main, kagi) = (main?, kagi.unwrap_or_default());
    let engines: Vec<Value> = kit::array(&main).iter().chain(kit::array(&kagi)).filter_map(entry).collect();
    if engines.len() < FEWEST {
        return Err("GitHub sent an unexpected list of search engines.".into());
    }
    let now = chrono::Utc::now().timestamp();
    let kept = json!({"at": now, "list": engines});
    sdk::update_store(ctx, STORE, move |store| {
        *store = kept;
        Ok(())
    })
    .await?;
    let builtin = Arc::new(Builtin::new(engines, now));
    *LOADED.lock().await = Some(builtin.clone());
    Ok(builtin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Registry {
        let list = json!([
            {"s": "Alpha", "d": "a.example", "t": "a", "ts": ["al", "B"], "u": "https://a.example/{{{s}}}"},
            {"s": "Beta Search", "d": "kagi.com", "ad": "b.example", "t": "b", "u": "/search?q={{{s}}}+site:b.example"},
            {"s": "By pattern", "d": "c.example", "t": "c", "u": "https://c.example/$1"},
            {"s": 5}, null,
        ]);
        let engines = kit::array(&list).iter().filter_map(entry).collect();
        let custom = vec![json!({"s": "Mine", "t": "a", "urls": ["https://m.example/{{{s}}}"], "custom": true})];
        Registry { custom, builtin: Arc::new(Builtin::new(engines, 0)), default: "gone".into() }
    }

    #[test]
    fn the_public_list_is_read() {
        let registry = registry();
        assert_eq!(registry.builtin.len(), 2);
        assert_eq!(urls(registry.find("B").unwrap()), ["https://kagi.com/search?q={{{s}}}+site:b.example"]);
        assert_eq!(site(registry.find("b").unwrap()), "b.example");
    }

    #[test]
    fn own_engines_replace_built_in_ones() {
        let registry = registry();
        assert_eq!((text(registry.find("a").unwrap(), "s"), text(registry.find("AL").unwrap(), "s")), ("Mine", "Mine"));
        assert_eq!(registry.aliases(&registry.custom[0]), ["al"]);
        assert_eq!(text(registry.default_engine(), "s"), "Alpha");
        let names = |query: &str, filter: &str| registry.browse(query, filter, 9).into_iter().map(|e| text(e, "s").to_owned()).collect::<Vec<_>>();
        assert_eq!(names("", "all"), ["Mine", "Beta Search"]);
        assert_eq!(names("", "builtin"), ["Alpha", "Beta Search"]);
        assert_eq!(names("sear", "all"), ["Beta Search"]);
        assert_eq!(names("b.example", "all"), ["Beta Search"]);
        assert!(names("ничего", "all").is_empty() && names("beta", "custom").is_empty());
    }

    #[test]
    fn addresses_are_checked() {
        assert!(check_address("https://a.example/?q={{{s}}}").is_ok());
        for bad in ["", "https://a.example/", "a.example/{{{s}}}", "javascript:{{{s}}}", "file:///{{{s}}}"] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
        assert!(Builtin::small().engines.iter().all(|engine| usable(engine) && !text(engine, "d").is_empty()));
    }
}
