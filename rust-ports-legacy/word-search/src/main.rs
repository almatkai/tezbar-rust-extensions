use reqwest::{Client, Url};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const COMMANDS: &[&str] = &[
    "word-synonym-search",
    "word-antonym-search",
    "word-rhyme-search",
    "word-spell",
    "word-adjective-search",
    "word-missing-letters-search",
    "word-sound-like-search",
    "word-suggest",
];
const TITLES: &[&str] = &[
    "Search Word Synonym",
    "Search Word Antonym",
    "Search Word Rhyme",
    "Spell a Word",
    "Search Word Adjective",
    "Search Word with Missing Letters",
    "Search Word That Sounds Like",
    "Suggest a Word",
];
const PARAMS: &[&str] = &["ml", "rel_ant", "rel_rhy", "sp", "rel_jjb", "sp", "sl", "s"];
const VOCABULARIES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Spanish"),
    ("enwiki", "Wikipedia (English)"),
];
const STORAGE: &str = "word-search";
const MAX_BODY: usize = 4 * 1024 * 1024;

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn max_results(prefs: &Value) -> usize {
    text(prefs, "maxResults")
        .trim()
        .parse::<i64>()
        .unwrap_or(50)
        .clamp(1, 1000) as usize
}

fn capitalize(input: &str) -> String {
    let mut chars = input.chars();
    let Some(initial) = chars.next() else {
        return String::new();
    };
    initial.to_uppercase().chain(chars).collect()
}

fn words(payload: &Value, limit: usize, capitalize_results: bool) -> Vec<Value> {
    let mut seen = HashSet::new();
    items(payload)
        .filter_map(|entry| {
            let word = text(entry, "word").trim();
            if word.is_empty() || word.chars().count() > 180 || word.chars().any(char::is_control) {
                return None;
            }
            let word = if capitalize_results {
                capitalize(word)
            } else {
                word.into()
            };
            if !seen.insert(word.clone()) {
                return None;
            }
            let definitions: Vec<String> = items(&entry["defs"])
                .filter_map(Value::as_str)
                .map(|line| {
                    line.split_once('\t')
                        .map_or(line, |(_, definition)| definition)
                })
                .filter(|definition| !definition.trim().is_empty())
                .take(5)
                .map(|definition| {
                    definition
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(280)
                        .collect()
                })
                .collect();
            let parts: Vec<_> = [
                ("n", "Noun"),
                ("v", "Verb"),
                ("adj", "Adjective"),
                ("adv", "Adverb"),
            ]
            .into_iter()
            .filter(|(tag, _)| items(&entry["tags"]).any(|part| part == *tag))
            .map(|(_, title)| title)
            .collect();
            Some(json!({"word":word,"definitions":definitions,"parts":parts}))
        })
        .take(limit)
        .collect()
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn route(&mut self, operation: &str, result: &Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes.insert(id.clone(), json!([operation, result]));
        id
    }

    fn action(&mut self, operation: &str, title: &str, result: &Value) -> String {
        let id = self.route(operation, result);
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        id
    }

    fn row(&mut self, entry: &Value, history: bool, copy_first: bool, details: bool) -> Value {
        let word = text(entry, "word");
        let copy = self.action("copy", "Copy Word to Clipboard", entry);
        let paste = self.action("paste", "Paste Word in Active App", entry);
        let mut actions = if copy_first {
            vec![copy, paste]
        } else {
            vec![paste, copy]
        };
        actions.push(self.action(
            "details",
            if details {
                "Hide Definitions"
            } else {
                "Show Definitions"
            },
            &Value::Null,
        ));
        if history {
            actions.push(self.action("remove", "Remove from History", entry));
        }
        let definitions: Vec<_> = items(&entry["definitions"])
            .filter_map(Value::as_str)
            .collect();
        let mut props = json!({"id":format!("{}:{word}", if history { "history" } else { "result" }),"title":word,
            "subtitle":definitions.first().copied().unwrap_or_default(), "actionIds":actions});
        if details {
            let parts = items(&entry["parts"])
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let mut body = format!("    {word}\n\n");
            if !parts.is_empty() {
                body.push_str(&format!("{parts}\n\n"));
            }
            if definitions.is_empty() {
                body.push_str("No definitions found.");
            }
            for definition in definitions {
                body.push_str(&format!("    {definition}\n\n"));
            }
            props["detail"] = node("List.Item.Detail", json!({"markdown":body}), vec![]);
        }
        node("List.Item", props, vec![])
    }
}

async fn render(
    ctx: &ExtensionContext,
    index: usize,
    prefs: &Value,
    state: &mut Value,
) -> CoreResult {
    let mut view = View::default();
    let query = text(state, "query");
    let copy_first = prefs["defaultAction"] == "copy";
    let stored = sdk::read_store(ctx, STORAGE).await?;
    let details = stored["details"] == true;
    let mut sections = Vec::new();
    if index != 7 && prefs["disableHistory"] != true {
        let lower = query.to_lowercase();
        let history: Vec<_> = items(&stored["history"])
            .filter(|item| text(item, "word").to_lowercase().contains(&lower))
            .map(|item| view.row(item, true, copy_first, details))
            .collect();
        if !history.is_empty() {
            sections.push(node("List.Section", json!({"title":"History"}), history));
        }
    }
    let results: Vec<_> = items(&state["results"])
        .map(|entry| view.row(entry, false, copy_first, details))
        .collect();
    if !results.is_empty() {
        sections.push(node("List.Section", json!({"title":"Results"}), results));
    }
    let issue = text(state, "error");
    if !issue.is_empty() || sections.is_empty() {
        let title = if !issue.is_empty() {
            issue
        } else if !query.is_empty() {
            "No results found"
        } else {
            TITLES[index]
        };
        let description = if query.is_empty() && index == 5 {
            "Use ? for each unknown letter, for example sp??e."
        } else {
            ""
        };
        sections.push(node(
            "List.EmptyView",
            json!({"title":title,"description":description}),
            vec![],
        ));
    }
    let mut props = json!({"searchText":query,"searchBarPlaceholder":TITLES[index],"__hasServerSearch":true,
        "filtering":false,"isShowingDetail":details && !query.is_empty()});
    if index >= 6 {
        let vocabulary = text(state, "vocabulary");
        let options = VOCABULARIES
            .iter()
            .map(|(value, title)| {
                node(
                    "List.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect();
        props["searchBarAccessory"] = node(
            "List.Dropdown",
            json!({"tooltip":"Vocabulary","value":vocabulary,
            "actionId":view.route("vocabulary",&Value::Null)}),
            options,
        );
    }
    state["actions"] = Value::Object(view.routes);
    Ok(sdk::view(
        TITLES[index],
        node("List", props, sections),
        view.actions,
    ))
}

struct WordSearch {
    origin: Url,
    client: Client,
}

impl WordSearch {
    fn new() -> Result<Self, String> {
        let origin = Url::parse("https://api.datamuse.com/").expect("fixed Datamuse origin");
        #[cfg(feature = "fixture-network")]
        let origin = if let Ok(fixture) = std::env::var("TEZBAR_DATAMUSE_FIXTURE") {
            let url = Url::parse(&fixture).map_err(|_| "Invalid Datamuse fixture origin")?;
            if url.scheme() != "http"
                || url.host_str() != Some("127.0.0.1")
                || url.port().is_none()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Datamuse fixture requires a numeric loopback origin".into());
            }
            url
        } else {
            origin
        };
        let client = Client::builder()
            .https_only(origin.scheme() == "https")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { origin, client })
    }

    async fn fetch(
        &self,
        index: usize,
        query: &str,
        vocabulary: &str,
        prefs: &Value,
    ) -> CoreResult {
        let suggest = index == 7;
        let mut url = self
            .origin
            .join(if suggest { "sug" } else { "words" })
            .expect("fixed Datamuse path");
        let limit = max_results(prefs);
        {
            let mut parameters = url.query_pairs_mut();
            parameters
                .append_pair(PARAMS[index], query)
                .append_pair("max", &limit.to_string());
            if !suggest {
                parameters.append_pair("md", "dp");
            }
            if index >= 6 && vocabulary != "en" {
                parameters.append_pair("v", vocabulary);
            }
        }
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| "Could not reach Datamuse")?;
        if !response.status().is_success() {
            return Err(format!(
                "Datamuse returned HTTP {}",
                response.status().as_u16()
            ));
        }
        let mut content = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the Datamuse response")?
        {
            if content.len() + chunk.len() > MAX_BODY {
                return Err("Datamuse response exceeds the size limit".into());
            }
            content.extend_from_slice(&chunk);
        }
        let payload: Value =
            serde_json::from_slice(&content).map_err(|_| "Datamuse returned invalid JSON")?;
        if !payload.is_array() {
            return Err("Datamuse returned an unexpected response".into());
        }
        let capitalize_results = prefs["capitalizeResults"] == true
            && query.chars().next().is_some_and(char::is_uppercase);
        Ok(json!(words(&payload, limit, capitalize_results)))
    }

    async fn search(&self, index: usize, prefs: &Value, state: &mut Value, input: &str) {
        let query = input.trim().chars().take(256).collect::<String>();
        state["query"] = json!(query);
        match if query.is_empty() {
            Ok(json!([]))
        } else {
            self.fetch(index, &query, text(state, "vocabulary"), prefs)
                .await
        } {
            Ok(results) => {
                state["results"] = results;
                state["error"] = Value::Null;
            }
            Err(issue) => {
                state["results"] = json!([]);
                state["error"] = json!(issue);
            }
        }
    }
}

async fn update_history(ctx: &ExtensionContext, entry: Value, remove: bool) -> Result<(), String> {
    sdk::update_store(ctx, STORAGE, move |store| {
        let word = text(&entry, "word");
        let mut history: Vec<_> = items(&store["history"])
            .filter(|old| text(old, "word") != word)
            .cloned()
            .collect();
        if !remove {
            history.insert(0, entry);
        }
        history.truncate(200);
        store["history"] = json!(history);
        Ok(())
    })
    .await
    .map(|_| ())
}

impl Extension for WordSearch {
    fn id(&self) -> &'static str {
        "com.tezbar.native.word-search"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let index = COMMANDS
                .iter()
                .position(|item| *item == command)
                .ok_or("Unknown Word Search command")?;
            let prefs = &payload["preferences"];
            match operation {
                "extension:run-command" => {
                    let store = sdk::read_store(ctx, STORAGE).await?;
                    let vocabulary = text(&store, "vocabulary");
                    state["vocabulary"] =
                        json!(if VOCABULARIES.iter().any(|(id, _)| *id == vocabulary) {
                            vocabulary
                        } else {
                            "en"
                        });
                    if prefs["disableHistory"] == true && !store["history"].is_null() {
                        sdk::update_store(ctx, STORAGE, |value| {
                            value["history"] = Value::Null;
                            Ok(())
                        })
                        .await?;
                    }
                    let fallback = text(payload, "fallbackText").trim();
                    let selection = match text(prefs, "useSelectionHere") {
                        "true" => true,
                        "false" => false,
                        _ => prefs["useSelection"] == true,
                    };
                    let query = if fallback.is_empty() && selection {
                        let reply = ctx
                            .host("host.selection.read", json!({"kind":"text"}))
                            .await
                            .unwrap_or_default();
                        reply
                            .as_str()
                            .unwrap_or_else(|| text(&reply, "text"))
                            .to_owned()
                    } else {
                        fallback.to_owned()
                    };
                    self.search(index, prefs, state, &query).await;
                }
                "extension:search-text-changed" => {
                    self.search(index, prefs, state, text(payload, "searchText"))
                        .await
                }
                "extension:invoke-action" => {
                    let route = state["actions"]
                        .get(text(payload, "actionId"))
                        .cloned()
                        .ok_or("This result is no longer available")?;
                    match route[0].as_str().unwrap_or_default() {
                        "copy" | "paste" => {
                            let word = text(&route[1], "word");
                            let reply = if route[0] == "copy" {
                                sdk::copy(ctx, word).await?
                            } else {
                                ctx.host("host.clipboard.pasteText", json!({"text":word}))
                                    .await?
                            };
                            if reply == false || reply["ok"] == false || reply["success"] == false {
                                return Err(
                                    "Could not send the word to the active app or clipboard".into(),
                                );
                            }
                            if prefs["disableHistory"] != true {
                                update_history(ctx, route[1].clone(), false).await?;
                            }
                            if route[0] == "paste" {
                                return Ok(sdk::unchanged());
                            }
                        }
                        "remove" => update_history(ctx, route[1].clone(), true).await?,
                        "details" => {
                            sdk::update_store(ctx, STORAGE, |value| {
                                value["details"] = json!(value["details"] != true);
                                Ok(())
                            })
                            .await?;
                        }
                        "vocabulary" => {
                            let value = text(&payload["formValues"], "value");
                            let (id, _) = VOCABULARIES
                                .iter()
                                .find(|(id, _)| *id == value)
                                .ok_or("Unknown vocabulary")?;
                            sdk::update_store(ctx, STORAGE, move |store| {
                                store["vocabulary"] = json!(id);
                                Ok(())
                            })
                            .await?;
                            state["vocabulary"] = json!(id);
                            let query = text(state, "query").to_owned();
                            self.search(index, prefs, state, &query).await;
                        }
                        _ => return Err("Unknown Word Search action".into()),
                    }
                }
                "extension:refresh-session" | "extension:dispose-session" => {
                    return Ok(sdk::unchanged())
                }
                _ => return Err("Unsupported Word Search operation".into()),
            }
            render(ctx, index, prefs, state).await
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(WordSearch::new()?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_datamuse_definitions_and_keeps_result_order() {
        let results = words(
            &json!([{"word":"étude","tags":["n","ignored"],"defs":["n\tPractice"]},
            {"word":"étude"},{"word":"exam"}]),
            10,
            true,
        );
        assert_eq!(
            results,
            vec![
                json!({"word":"Étude","parts":["Noun"],"definitions":["Practice"]}),
                json!({"word":"Exam","parts":[],"definitions":[]})
            ]
        );
    }

    #[test]
    fn bounds_requested_results() {
        assert_eq!(max_results(&json!({"maxResults":"10k"})), 50);
        assert_eq!(max_results(&json!({"maxResults":"1001"})), 1000);
        assert_eq!(max_results(&json!({"maxResults":"0"})), 1);
    }
}
