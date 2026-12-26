//! Collections, environments and the history of rhttp, and where they are kept. The shapes are those
//! of the original, so a collection copied there can be imported here and the other way round.
//!
//! The values of secret variables and the cookies are in `secrets`, never in the store.
use crate::{kit::{self, Fault}, secrets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tezbar_extension_sdk::ExtensionContext;

pub const STORE: &str = "rhttp";
const HISTORY: &str = "rhttp-history";
const SECRETS: &str = "environments";
/// Entries of the history, and bytes of all their answers together.
const KEPT: usize = 100;
const KEPT_BYTES: usize = 8 * 1024 * 1024;
/// What is taken from the clipboard.
pub const PASTE: usize = 5 * 1024 * 1024;
pub const MASK: &str = "********";

pub const METHODS: [(&str, &str); 6] = [("GET", "blue"), ("POST", "green"), ("PUT", "purple"), ("PATCH", "yellow"), ("DELETE", "red"), ("GRAPHQL", "orange")];

pub fn color(method: &str) -> &'static str {
    METHODS.iter().find(|(name, _)| *name == method).map_or("primary-text", |(_, color)| color)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pair {
    pub key: String,
    pub value: String,
}

/// Takes a value out of an answer and keeps it in a variable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    /// "BODY_JSON" or "HEADER".
    pub source: String,
    pub source_path: String,
    pub variable_key: String,
    /// "ENVIRONMENT", or anything else for this chain only.
    pub storage: String,
}

/// Another request that runs first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Before {
    pub id: String,
    pub request_id: String,
    pub enabled: bool,
}

impl Default for Before {
    fn default() -> Self {
        Self { id: String::new(), request_id: String::new(), enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    pub method: String,
    pub url: String,
    pub title: String,
    pub body_type: String,
    pub body: String,
    pub params: String,
    pub query: String,
    pub variables: String,
    pub headers: Vec<Pair>,
    pub response_actions: Vec<Rule>,
    pub pre_request_actions: Vec<Before>,
}

impl Default for Request {
    fn default() -> Self {
        let empty = String::new;
        Self {
            id: empty(), method: "GET".into(), url: empty(), title: empty(), body_type: "NONE".into(), body: empty(), params: empty(), query: empty(), variables: empty(),
            headers: vec![], response_actions: vec![], pre_request_actions: vec![],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Collection {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub title: String,
    pub requests: Vec<Request>,
    pub headers: Vec<Pair>,
    pub last_active_environment_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Variable {
    pub value: String,
    pub is_secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub variables: BTreeMap<String, Variable>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Data {
    pub collections: Vec<Collection>,
    pub collection: Option<String>,
    pub environments: Vec<Environment>,
    pub environment: Option<String>,
    /// How the requests of a collection are sorted.
    pub sort: BTreeMap<String, String>,
    pub history_off: bool,
}

type Hidden = BTreeMap<String, BTreeMap<String, String>>;

pub fn uuid() -> Result<String, String> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    let hex: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok([&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-"))
}

/// Pairs in the body of a form request.
pub fn pairs(body: &str) -> Option<Vec<Pair>> {
    serde_json::from_str(body).ok()
}

impl Request {
    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() { &self.url } else { &self.title }
    }

    /// What keeps the request from being saved or sent, with the field of the form.
    pub fn problems(&self) -> Vec<(&'static str, String)> {
        let mut found = vec![];
        if !METHODS.iter().any(|(name, _)| *name == self.method) {
            found.push(("method", "This method is not supported".into()));
        }
        if self.url.trim().is_empty() {
            found.push(("url", "Enter an address".into()));
        }
        let filled = !self.body.trim().is_empty();
        match self.body_type.as_str() {
            "NONE" => {}
            "JSON" if filled && serde_json::from_str::<serde::de::IgnoredAny>(&self.body).is_err() => found.push(("body", "The body must be valid JSON".into())),
            "FORM_DATA" if filled && pairs(&self.body).is_none() => found.push(("body", "The body must be a JSON list such as [{\"key\": \"name\", \"value\": \"text\"}]".into())),
            "JSON" | "FORM_DATA" => {}
            _ => found.push(("bodyType", "This body type is not supported".into())),
        }
        found
    }
}

impl Collection {
    fn new(title: &str) -> Result<Self, String> {
        Ok(Self { id: uuid()?, title: title.into(), ..Self::default() })
    }

    /// Checks a collection somebody else wrote and gives it ids of its own.
    fn adopted(mut self) -> Result<Self, String> {
        if self.title.trim().is_empty() {
            return Err("The collection has no title.".into());
        }
        if self.requests.len() > 1000 || self.headers.len() > 200 {
            return Err("The collection is too large: at most 1000 requests and 200 headers.".into());
        }
        for (number, request) in self.requests.iter().enumerate() {
            let large = request.headers.len() > 200 || request.response_actions.len() > 100 || request.pre_request_actions.len() > 50;
            let problem = request.problems().into_iter().find(|(field, _)| *field != "url").map(|(_, problem)| problem);
            if let Some(problem) = problem.or_else(|| large.then(|| "It has too many headers or actions".into())) {
                return Err(format!("Request {}: {problem}.", number + 1));
            }
        }
        self.id = uuid()?;
        let mut known = HashMap::new();
        for request in &mut self.requests {
            let id = uuid()?;
            known.insert(std::mem::replace(&mut request.id, id.clone()), id);
        }
        for request in &mut self.requests {
            request.pre_request_actions.retain(|before| !before.request_id.is_empty() && known.contains_key(&before.request_id));
            for before in &mut request.pre_request_actions {
                before.id = uuid()?;
                before.request_id = known[&before.request_id].clone();
            }
            for rule in &mut request.response_actions {
                rule.id = uuid()?;
            }
        }
        Ok(self)
    }

    /// The text for the clipboard. Its own id and the environment mean nothing elsewhere.
    pub fn exported(&self) -> Result<String, String> {
        let copy = Self { id: String::new(), last_active_environment_id: None, ..self.clone() };
        serde_json::to_string_pretty(&copy).map_err(|error| error.to_string())
    }
}

/// JSON from the clipboard as the thing it should be, or why it is not.
fn pasted<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    if text.trim().is_empty() {
        return Err("The clipboard has no text.".into());
    }
    if text.len() > PASTE {
        return Err("The text on the clipboard is larger than 5 MB.".into());
    }
    serde_json::from_str(text).map_err(|error| format!("The clipboard does not hold what is needed here: line {}, column {}.", error.line(), error.column()))
}

pub fn import_collection(text: &str) -> Result<Collection, String> {
    pasted::<Collection>(text)?.adopted()
}

pub fn import_environments(text: &str) -> Result<Vec<Environment>, String> {
    let mut all: Vec<Environment> = pasted(text)?;
    if all.is_empty() || all.len() > 200 || all.iter().any(|one| one.variables.len() > 2000) {
        return Err("The list must have between 1 and 200 environments, with at most 2000 variables each.".into());
    }
    if all.iter().any(|one| one.name.trim().is_empty()) {
        return Err("Every environment needs a name.".into());
    }
    let mut seen = HashSet::new();
    for one in &mut all {
        if one.id.len() != 36 || !seen.insert(one.id.clone()) {
            one.id = uuid()?;
        }
    }
    Ok(all)
}

impl Data {
    fn read(store: &Value) -> Result<Self, Fault> {
        Self::deserialize(store).map_err(|_| Fault::damaged(STORE))
    }

    pub fn current(&self) -> Option<&Collection> {
        self.find(self.collection.as_deref()?)
    }

    pub fn find(&self, id: &str) -> Option<&Collection> {
        self.collections.iter().find(|one| one.id == id)
    }

    /// The collection with this request.
    pub fn owner(&self, request: &str) -> Option<&Collection> {
        self.collections.iter().find(|one| one.requests.iter().any(|each| each.id == request))
    }

    pub fn active(&self) -> Option<&Environment> {
        let id = self.environment.as_deref()?;
        self.environments.iter().find(|one| one.id == id)
    }

    /// Collections and environments exist from the first start on.
    fn complete(&mut self) -> Result<(), String> {
        if self.collections.is_empty() {
            let first = Collection::new("default")?;
            self.collection = Some(first.id.clone());
            self.collections.push(first);
        }
        if self.environments.is_empty() {
            let first = Environment { id: uuid()?, name: "default".into(), ..Default::default() };
            self.environment = Some(first.id.clone());
            self.environments.push(first);
        }
        Ok(())
    }

    /// The requests of a collection as its sort order wants them.
    pub fn sorted(&self, collection: &Collection) -> Vec<Request> {
        let mut all = collection.requests.clone();
        let name = |one: &Request| one.name().to_lowercase();
        match self.sort.get(&collection.id).map_or("manual", String::as_str) {
            "name-asc" => all.sort_by_key(name),
            "name-desc" => all.sort_by_key(|one| std::cmp::Reverse(name(one))),
            "method" => all.sort_by_key(|one| METHODS.iter().position(|(method, _)| *method == one.method)),
            "url" => all.sort_by_key(|one| one.url.to_lowercase()),
            _ => {}
        }
        all
    }

    pub fn collection_mut(&mut self, id: &str) -> Result<&mut Collection, String> {
        self.collections.iter_mut().find(|one| one.id == id).ok_or_else(|| "This collection does not exist any more.".into())
    }

    fn environment_mut(&mut self, id: &str) -> Result<&mut Environment, String> {
        self.environments.iter_mut().find(|one| one.id == id).ok_or_else(|| "This environment does not exist any more.".into())
    }

    pub fn add_collection(&mut self, mut new: Collection) -> Result<(), String> {
        if new.id.is_empty() {
            new.id = uuid()?;
        }
        self.collection = Some(new.id.clone());
        self.collections.push(new);
        Ok(())
    }

    pub fn remove_collection(&mut self, id: &str) -> Result<(), String> {
        self.collections.retain(|one| one.id != id);
        self.sort.remove(id);
        if self.collection.as_deref() == Some(id) {
            self.collection = None;
        }
        self.complete()
    }

    pub fn move_request(&mut self, id: &str, to: &str) -> Result<(), String> {
        self.find(to).ok_or("This collection does not exist any more.")?;
        let from = self.owner(id).ok_or("This request does not exist any more.")?.id.clone();
        let from = self.collection_mut(&from)?;
        let at = from.requests.iter().position(|one| one.id == id).ok_or("This request does not exist any more.")?;
        let request = from.requests.remove(at);
        self.collection_mut(to)?.requests.push(request);
        Ok(())
    }
}

/// The variables of the active environment, with those of a chain over them.
#[derive(Debug, Clone, Default)]
pub struct Variables {
    known: BTreeMap<String, Variable>,
    /// Secret variables whose value cannot be read on this computer.
    lost: BTreeSet<String>,
}

impl Variables {
    pub fn with(mut self, passing: &BTreeMap<String, String>) -> Self {
        for (key, value) in passing {
            self.lost.remove(key);
            self.known.insert(key.clone(), Variable { value: value.clone(), is_secret: false });
        }
        self
    }

    fn replace(&self, text: &str, masked: bool) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find("{{") {
            let (before, tail) = rest.split_at(at);
            out.push_str(before);
            let found = tail[2..].find("}}").and_then(|end| {
                let name = tail[2..2 + end].trim();
                let word = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
                let value = self.known.get(name).filter(|one| word && !one.value.is_empty())?;
                Some((if masked && value.is_secret { MASK } else { &value.value }, 2 + end + 2))
            });
            // An unknown name stays as it was typed.
            let (value, used) = found.unwrap_or(("{", 1));
            out.push_str(value);
            rest = &tail[used..];
        }
        out + rest
    }

    pub fn fill(&self, text: &str) -> String {
        self.replace(text, false)
    }

    /// Like `fill`, for the screen and the history: secret values are covered.
    pub fn shown(&self, text: &str) -> String {
        self.replace(text, true)
    }

    /// The first unreadable secret that the text needs.
    pub fn missing(&self, text: &str) -> Option<&str> {
        self.lost.iter().find(|name| text.split("{{").skip(1).any(|part| part.split("}}").next().is_some_and(|inner| inner.trim() == **name))).map(String::as_str)
    }

    /// Covers secret values in a text that came back from a server. Very short ones would match
    /// everywhere and are left.
    pub fn cover(&self, text: &str) -> String {
        let secrets = self.known.values().filter(|one| one.is_secret && one.value.chars().count() >= 4);
        secrets.fold(text.to_owned(), |text, secret| text.replace(&secret.value, MASK))
    }

    pub fn uses_secret(&self, text: &str) -> bool {
        self.fill(text) != self.shown(text)
    }
}

/// Everything, read once. Secret variables have their value.
pub struct Vault {
    pub data: Data,
    /// The saved secret values cannot be read.
    pub locked: bool,
    lost: BTreeSet<String>,
}

impl Vault {
    pub fn variables(&self) -> Variables {
        Variables { known: self.data.active().map(|one| one.variables.clone()).unwrap_or_default(), lost: self.lost.clone() }
    }
}

async fn hidden(ctx: &ExtensionContext) -> Result<Hidden, String> {
    let text = secrets::load(ctx, SECRETS).await?;
    if text.is_empty() { Ok(Hidden::new()) } else { serde_json::from_str(&text).map_err(|_| "The saved secret values are damaged.".into()) }
}

async fn hide(ctx: &ExtensionContext, all: &Hidden) -> Result<(), String> {
    if all.values().all(BTreeMap::is_empty) {
        return secrets::remove(ctx, SECRETS).await;
    }
    secrets::save(ctx, SECRETS, &serde_json::to_string(all).map_err(|error| error.to_string())?).await
}

pub async fn open(ctx: &ExtensionContext) -> Result<Vault, Fault> {
    let mut data = Data::read(&kit::saved(ctx, STORE).await?)?;
    if data.collections.is_empty() || data.environments.is_empty() {
        data = edit(ctx, |data| data.complete().map(|()| data.clone())).await?;
    }
    let secret = data.environments.iter().any(|one| one.variables.values().any(|variable| variable.is_secret));
    let hidden = if secret { hidden(ctx).await } else { Ok(Hidden::new()) };
    let locked = hidden.is_err();
    let (hidden, mut lost) = (hidden.unwrap_or_default(), BTreeSet::new());
    let active = data.environment.clone().unwrap_or_default();
    for one in &mut data.environments {
        for (key, variable) in one.variables.iter_mut().filter(|(_, variable)| variable.is_secret) {
            match hidden.get(&one.id).and_then(|all| all.get(key)) {
                Some(value) => variable.value.clone_from(value),
                None if one.id == active && locked => {
                    lost.insert(key.clone());
                }
                None => {}
            }
        }
    }
    Ok(Vault { data, locked, lost })
}

/// Changes the store. The values of secret variables are not in it: `work` sees them empty.
pub async fn edit<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Data) -> Result<T, String> + Send + 'static) -> Result<T, Fault> {
    let work = move |store: &mut Value| {
        let mut data = Data::read(store).map_err(|fault| fault.message)?;
        let result = work(&mut data)?;
        *store = serde_json::to_value(&data).map_err(|error| error.to_string())?;
        Ok(result)
    };
    kit::change(ctx, STORE, work).await
}

/// Secret values and the store change together, so one change waits for the other.
static ORDER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Saves a variable. Without `secret` it stays as secret as it was.
pub async fn set_variable(ctx: &ExtensionContext, environment: &str, key: &str, value: &str, secret: Option<bool>) -> Result<(), Fault> {
    let _one = ORDER.lock().await;
    let data = Data::read(&kit::saved(ctx, STORE).await?)?;
    let there = data.environments.iter().find(|one| one.id == environment).ok_or("This environment does not exist any more.")?;
    let was = there.variables.get(key).is_some_and(|one| one.is_secret);
    let secret = secret.unwrap_or(was);
    if secret {
        // The value first: a variable without it would be of no use.
        let mut all = hidden(ctx).await?;
        all.entry(environment.into()).or_default().insert(key.into(), value.into());
        hide(ctx, &all).await?;
    }
    let (id, name) = (environment.to_owned(), key.to_owned());
    let new = Variable { value: if secret { String::new() } else { value.into() }, is_secret: secret };
    edit(ctx, move |data| {
        data.environment_mut(&id)?.variables.insert(name, new);
        Ok(())
    })
    .await?;
    if was && !secret { forget(ctx, environment, Some(key)).await } else { Ok(()) }
}

/// Drops the secret value of a variable, or all of an environment.
async fn forget(ctx: &ExtensionContext, environment: &str, key: Option<&str>) -> Result<(), Fault> {
    let mut all = hidden(ctx).await?;
    match (key, all.get_mut(environment)) {
        (Some(key), Some(one)) => drop(one.remove(key)),
        (None, Some(_)) => drop(all.remove(environment)),
        _ => return Ok(()),
    }
    Ok(hide(ctx, &all).await?)
}

pub async fn remove_variable(ctx: &ExtensionContext, environment: &str, key: &str) -> Result<(), Fault> {
    let _one = ORDER.lock().await;
    let (id, name) = (environment.to_owned(), key.to_owned());
    let secret = edit(ctx, move |data| Ok(data.environment_mut(&id)?.variables.remove(&name).is_some_and(|one| one.is_secret))).await?;
    if secret { forget(ctx, environment, Some(key)).await } else { Ok(()) }
}

/// Makes an environment, or renames the one with this id. The new one becomes the active one.
pub async fn save_environment(ctx: &ExtensionContext, id: Option<String>, name: &str) -> Result<(), Fault> {
    let name = name.to_owned();
    edit(ctx, move |data| {
        if data.environments.iter().any(|one| one.name.to_lowercase() == name.to_lowercase() && Some(&one.id) != id.as_ref()) {
            return Err(format!("There is an environment “{name}” already."));
        }
        match id {
            Some(id) => data.environment_mut(&id)?.name = name,
            None => {
                let new = Environment { id: uuid()?, name, ..Default::default() };
                data.environment = Some(new.id.clone());
                data.environments.push(new);
            }
        }
        Ok(())
    })
    .await
}

pub async fn remove_environment(ctx: &ExtensionContext, id: &str) -> Result<(), Fault> {
    let _one = ORDER.lock().await;
    let gone = id.to_owned();
    let secret = edit(ctx, move |data| {
        let secret = data.environment_mut(&gone)?.variables.values().any(|one| one.is_secret);
        data.environments.retain(|one| one.id != gone);
        if data.environment.as_ref() == Some(&gone) {
            data.environment = None;
        }
        data.complete()?;
        Ok(secret)
    })
    .await?;
    if secret { forget(ctx, id, None).await } else { Ok(()) }
}

pub async fn replace_environments(ctx: &ExtensionContext, mut new: Vec<Environment>) -> Result<(), Fault> {
    let _one = ORDER.lock().await;
    let mut all = Hidden::new();
    for one in &mut new {
        for (key, variable) in one.variables.iter_mut().filter(|(_, variable)| variable.is_secret) {
            all.entry(one.id.clone()).or_default().insert(key.clone(), std::mem::take(&mut variable.value));
        }
    }
    // The old environments still need their values if the store cannot be written.
    let mut both = hidden(ctx).await.unwrap_or_default();
    both.extend(all.clone());
    hide(ctx, &both).await?;
    edit(ctx, move |data| {
        data.environments = new;
        if data.active().is_none() {
            data.environment = data.environments.first().map(|one| one.id.clone());
        }
        Ok(())
    })
    .await?;
    Ok(hide(ctx, &all).await?)
}

/// Gives up secret values that cannot be read.
pub async fn give_up(ctx: &ExtensionContext) -> Result<(), Fault> {
    let _one = ORDER.lock().await;
    Ok(secrets::remove(ctx, SECRETS).await?)
}

pub async fn history(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(kit::array(&kit::saved(ctx, HISTORY).await?["entries"]).to_vec())
}

/// Changes the entries, the newest first. Old ones go when there are too many or they are too large.
pub async fn edit_history(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), Fault> {
    let work = move |store: &mut Value| {
        let mut all = kit::array(&store["entries"]).to_vec();
        work(&mut all);
        let mut used = 0;
        all.truncate(KEPT);
        all.retain(|entry| {
            used += entry["response"]["body"].as_str().map_or(0, str::len);
            used <= KEPT_BYTES
        });
        *store = json!({"entries": all});
        Ok(())
    };
    kit::change(ctx, HISTORY, work).await
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn known(all: &[(&str, &str, bool)]) -> Variables {
        Variables { known: all.iter().map(|(key, value, secret)| ((*key).into(), Variable { value: (*value).into(), is_secret: *secret })).collect(), lost: BTreeSet::from(["gone".into()]) }
    }

    #[test]
    fn names_in_braces_are_replaced() {
        let all = known(&[("host", "a.example", false), ("token", "s3cret-ключ", true), ("none", "", false)]);
        assert_eq!(all.fill("https://{{host}}/{{ token }}?{{none}}&{{who}}&{{a b}}{{{host}}}"), "https://a.example/s3cret-ключ?{{none}}&{{who}}&{{a b}}{a.example}");
        assert_eq!(all.shown("{{token}} {{host"), "******** {{host");
        assert_eq!(all.cover("x s3cret-ключ y"), "x ******** y");
        assert!(all.uses_secret("{{token}}") && !all.uses_secret("{{host}}"));
        assert_eq!((all.missing("a {{ gone }}"), all.missing("gone {{host}}")), (Some("gone"), None));
        let all = all.with(&BTreeMap::from([("token".into(), "new".into()), ("gone".into(), "here".into())]));
        assert_eq!((all.shown("{{token}}{{gone}}"), all.missing("{{gone}}")), ("newhere".into(), None));
        assert_eq!(all.fill("{{}}{{"), "{{}}{{");
    }

    #[test]
    fn a_collection_travels_through_the_clipboard() {
        let text = r#"{"title":"Моя API","lastActiveEnvironmentId":null,"headers":[{"key":"Accept","value":"*/*"}],"requests":[
            {"id":"a","method":"POST","url":"{{base}}/login","bodyType":"JSON","body":"{\"a\":1}","responseActions":[{"id":"r","source":"BODY_JSON","sourcePath":"token","variableKey":"t"}]},
            {"id":"b","method":"GET","url":"/x","headers":[],"preRequestActions":[{"id":"p","requestId":"a"},{"id":"q","requestId":"elsewhere","enabled":false}]}]}"#;
        let one = import_collection(text).unwrap();
        let [first, second] = &one.requests[..] else { panic!("{one:?}") };
        assert!(one.id.len() == 36 && first.id.len() == 36 && first.id != second.id);
        assert_eq!(second.pre_request_actions, [Before { id: second.pre_request_actions[0].id.clone(), request_id: first.id.clone(), enabled: true }]);
        let sent = one.exported().unwrap();
        assert!(!sent.contains(&one.id));
        let again = import_collection(&sent).unwrap();
        assert_eq!((again.requests.len(), &again.title, again.requests[0].body.as_str()), (2, &one.title, "{\"a\":1}"));
    }

    #[test]
    fn a_bad_collection_is_refused() {
        for bad in ["", "nope", "[]", "{}", "{\"title\":\" \"}", "{\"title\":\"a\",\"requests\":[{\"method\":\"TRACE\"}]}", "{\"title\":\"a\",\"requests\":[{\"bodyType\":\"JSON\",\"body\":\"{\"}]}", "{\"title\":\"a\",\"requests\":[{\"url\":5}]}"] {
            assert!(import_collection(bad).is_err(), "{bad}");
        }
        // Unknown entries are skipped, however deep they are.
        let deep = import_collection(&format!("{{\"title\":\"a\",\"x\":{}{}}}", "[".repeat(100_000), "]".repeat(100_000)));
        assert!(deep.is_err() || deep.is_ok_and(|one| one.requests.is_empty()));
        assert!(import_collection(&format!("{{\"title\":\"a\",\"requests\":[{}{{}}]}}", "{},".repeat(1000))).unwrap_err().contains("1000"));
        assert!(import_collection(&" ".repeat(PASTE + 1)).is_err());
    }

    #[test]
    fn environments_are_checked() {
        let text = r#"[{"id":"x","name":"Dev","variables":{"a":{"value":"1"},"b":{"value":"2","isSecret":true}}},{"id":"x","name":"Prod","variables":{}}]"#;
        let all = import_environments(text).unwrap();
        assert!(all[0].id != all[1].id && all[0].variables["b"].is_secret && !all[0].variables["a"].is_secret);
        for bad in ["[]", "{}", "[{\"name\":\"\"}]", "[{\"name\":\"a\",\"variables\":{\"a\":1}}]"] {
            assert!(import_environments(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn collections_change_as_expected() {
        let mut data = Data::default();
        data.complete().unwrap();
        let first = data.current().unwrap().id.clone();
        let of = |id: &str, method: &str, title: &str, url: &str| Request { id: id.into(), method: method.into(), title: title.into(), url: url.into(), ..Default::default() };
        data.collection_mut(&first).unwrap().requests = vec![of("1", "GRAPHQL", "б", "/2"), of("2", "GET", "", "/3"), of("3", "PUT", "А", "/1")];
        let ids = |data: &Data, by: &str| {
            let mut data = data.clone();
            data.sort.insert(first.clone(), by.into());
            data.sorted(data.current().unwrap()).iter().map(|one| one.id.clone()).collect::<String>()
        };
        assert_eq!(["manual", "name-asc", "name-desc", "method", "url", "?"].map(|by| ids(&data, by)), ["123", "231", "132", "231", "312", "123"]);
        data.add_collection(Collection { title: "Zwei".into(), ..Default::default() }).unwrap();
        let second = data.collection.clone().unwrap();
        data.move_request("2", &second).unwrap();
        assert!(data.owner("2").unwrap().id == second && data.move_request("9", &second).is_err() && data.move_request("1", "no").is_err());
        data.remove_collection(&second).unwrap();
        assert_eq!((data.collections.len(), &data.collection), (1, &None));
        data.remove_collection(&first).unwrap();
        assert!(data.current().is_some_and(|one| one.title == "default" && one.id != first));
    }

    #[test]
    fn requests_are_checked_before_they_are_sent() {
        let of = |kind: &str, body: &str| Request { url: "x".into(), body_type: kind.into(), body: body.into(), ..Default::default() }.problems().first().map(|(field, _)| *field);
        assert_eq!([of("NONE", "{"), of("JSON", " "), of("JSON", "[1]"), of("JSON", "{"), of("FORM_DATA", "[{\"key\":\"a\",\"value\":\"b\"}]"), of("FORM_DATA", "{\"a\":\"b\"}"), of("XML", "")], [None, None, None, Some("body"), None, Some("body"), Some("bodyType")]);
        assert_eq!(Request::default().problems()[0].0, "url");
        let id = uuid().unwrap();
        assert!(id.len() == 36 && id.as_bytes()[14] == b'4' && id != uuid().unwrap());
    }
}
