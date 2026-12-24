use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const MDN: &str = "https://developer.mozilla.org";
const BCD: &str = "https://bcd.developer.mozilla.org/bcd/api/v0/current";
const MAX_BODY: usize = 4 * 1024 * 1024;
const LANGUAGES: [(&str, &str); 9] = [
    ("en-US", "English (US)"),
    ("es", "Español"),
    ("fr", "Français"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("pt-BR", "Português (Brasil)"),
    ("ru", "Русский"),
    ("zh-CN", "简体中文"),
    ("zh-TW", "繁體中文"),
];

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn locale(input: &str) -> Option<&str> {
    LANGUAGES
        .iter()
        .find(|(id, _)| *id == input)
        .map(|(id, _)| *id)
}

fn search_url(origin: &str, query: &str, locale: &str) -> Url {
    let mut url = Url::parse(&format!("{origin}/api/v1/search")).expect("fixed HTTP origin");
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("sort", "best")
        .append_pair("locale", locale);
    url
}

fn document_url(path: &str) -> Option<Url> {
    let url = Url::parse(MDN).ok()?.join(path).ok()?;
    if url.origin() != Url::parse(MDN).ok()?.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().contains("/docs/")
        || url.path().len() > 1024
    {
        return None;
    }
    let mut url = url;
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

fn source_url(path: &str) -> Option<String> {
    let url = Url::parse(path).ok()?;
    if url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.username().is_empty()
        && url.password().is_none()
        && (url.path().starts_with("/mdn/content/blob/")
            || url.path().starts_with("/mdn/translated-content/blob/"))
    {
        return Some(url.into());
    }
    None
}

async fn fetch(client: &Client, url: Url) -> Result<Value, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Could not reach MDN")?;
    if !response.status().is_success() {
        return Err(format!("MDN returned HTTP {}", response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the MDN response")?
    {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err("MDN response is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Could not read MDN response JSON".into())
}

fn search_results(payload: &Value) -> Vec<Value> {
    let mut seen = HashSet::new();
    payload["documents"].as_array().into_iter().flatten().filter_map(|row| {
        let title = field(row, "title").trim();
        let url = document_url(field(row, "mdn_url"))?;
        if title.is_empty() || !seen.insert(url.clone()) {
            return None;
        }
        Some(json!({"title":title,"path":url.path(),"url":url.as_str(),"summary":field(row,"summary").trim()}))
    }).take(30).collect()
}

fn baseline_support(doc: &Value) -> Vec<(String, String)> {
    doc["baseline"]["support"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(browser, version)| {
            let version = match version {
                Value::String(version) => format!("Added {version}"),
                Value::Bool(false) => "No".into(),
                _ => return None,
            };
            Some((browser.clone(), version))
        })
        .collect()
}

fn support_matrix(payload: &Value) -> Vec<(String, String)> {
    let Some(entries) = payload["data"]["__compat"]["support"].as_object() else {
        return Vec::new();
    };
    entries
        .iter()
        .map(|(browser, support)| {
            let label = payload["browsers"][browser]["name"]
                .as_str()
                .unwrap_or(browser)
                .to_owned();
            let statements = support
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(support));
            let versions = statements
                .iter()
                .filter_map(|statement| {
                    if statement == "mirror" {
                        return Some("Same as upstream".into());
                    }
                    match &statement["version_added"] {
                        Value::String(version) => Some(format!("Added {version}")),
                        Value::Bool(false) => Some("No".into()),
                        Value::Bool(true) => Some("Yes".into()),
                        _ => None,
                    }
                })
                .collect::<Vec<String>>();
            let version = if versions.is_empty() {
                "Unknown".into()
            } else {
                versions.join(", ")
            };
            (label, version)
        })
        .collect()
}

fn markdown(doc: &Value, title: &str, support: Vec<(String, String)>) -> String {
    let mut markdown = format!("# {title}\n\n");
    if let Some(baseline) = doc["baseline"]["baseline"].as_str() {
        let label = match baseline {
            "high" => "Widely available",
            "low" => "Newly available",
            _ => "Limited availability",
        };
        markdown.push_str(&format!("**Baseline:** {label}\n\n"));
    }
    if !support.is_empty() {
        markdown.push_str("## Browser compatibility\n\n");
        for (browser, version) in support {
            markdown.push_str(&format!("- **{browser}:** {version}\n"));
        }
        markdown.push('\n');
    }
    for section in doc["body"].as_array().into_iter().flatten() {
        let content = &section["value"];
        let html = field(content, "content");
        if html.is_empty() {
            continue;
        }
        if let Some(heading) = content["title"].as_str() {
            markdown.push_str(&format!("## {heading}\n\n"));
        }
        let body = html2md::parse_html(html).replace("](/", &format!("]({MDN}/"));
        markdown.push_str(&body);
        markdown.push_str("\n\n");
    }
    markdown
}

fn button(id: &str, title: &str) -> Value {
    json!({"id":id,"kind":"Action","title":title})
}

fn render(state: &Value, open_first: bool) -> Value {
    let generation = state["generation"].as_u64().unwrap_or(0);
    let mut actions = Vec::new();
    let mut nodes = Vec::new();
    for (index, row) in state["results"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let open = format!("{generation}:{index}:open");
        let read = format!("{generation}:{index}:read");
        let copy = format!("{generation}:{index}:copy");
        let reload = format!("{generation}:{index}:reload");
        let ids = if open_first {
            [&open, &read, &copy, &reload]
        } else {
            [&read, &open, &copy, &reload]
        };
        actions.extend([
            button(&open, "Open in Browser"),
            button(&read, "Read Document"),
            button(&copy, "Copy URL"),
            button(&reload, "Reload Search Results"),
        ]);
        nodes.push(json!({
            "type":"List.Item",
            "props":{"id":row["path"],"title":row["title"],"actionIds":ids},
            "children":[{"type":"List.Item.Detail","props":{"markdown":row["summary"]}}]
        }));
    }
    if nodes.is_empty() {
        let title = if field(state, "query").is_empty() {
            "Search MDN Web Docs"
        } else {
            "No matching documentation"
        };
        nodes.push(json!({"type":"List.EmptyView","props":{"title":title}}));
    }
    let languages: Vec<_> = LANGUAGES.iter().map(|(value, title)| {
        json!({"type":"List.Dropdown.Item","props":{"value":value,"title":title}})
    }).collect();
    sdk::view(
        "Search MDN",
        json!({
            "type":"List",
            "props":{
                "searchBarPlaceholder":"Search MDN…","searchText":state["query"],"filtering":false,
                "__hasServerSearch":true,"isShowingDetail":true,
                "searchBarAccessory":{"type":"List.Dropdown","props":{"actionId":"language","value":state["language"]},"children":languages}
            },
            "children":nodes,
        }),
        actions,
    )
}

struct Mdn(Client);

impl Mdn {
    async fn update(
        &self,
        state: &mut Value,
        query: &str,
        language: &str,
        open_first: bool,
    ) -> CoreResult {
        if query.len() > 4096 {
            return Err("Search text is too long".into());
        }
        let query = query.trim();
        let results = if query.is_empty() {
            Vec::new()
        } else {
            search_results(&fetch(&self.0, search_url(MDN, query, language)).await?)
        };
        let generation = state["generation"].as_u64().unwrap_or(0) + 1;
        *state =
            json!({"query":query,"language":language,"results":results,"generation":generation});
        Ok(render(state, open_first))
    }

    async fn read(&self, state: &mut Value, index: usize) -> CoreResult {
        let row = &state["results"][index];
        let title = field(row, "title");
        let doc_url = Url::parse(&format!("{MDN}{}/index.json", field(row, "path")))
            .map_err(|_| "Invalid MDN article path")?;
        let payload = fetch(&self.0, doc_url).await?;
        let doc = payload["doc"]
            .as_object()
            .ok_or("MDN returned no article")?;
        let doc = Value::Object(doc.clone());
        let mut support = baseline_support(&doc);
        if let Some(key) = doc["browserCompat"][0]
            .as_str()
            .filter(|key| key.len() < 200)
        {
            let endpoint = Url::parse(&format!("{BCD}/{}.json", sdk::encode_component(key)))
                .map_err(|_| "Invalid browser compatibility key")?;
            if let Ok(payload) = fetch(&self.0, endpoint).await {
                let rows = support_matrix(&payload);
                if !rows.is_empty() {
                    support = rows;
                }
            }
        }
        let mut buttons = vec![
            button("article-open", "Open in Browser"),
            button("article-reload", "Reload Document"),
            button("article-back", "Back to Results"),
        ];
        let source = source_url(field(&doc["source"], "github_url"));
        if source.is_some() {
            buttons.insert(1, button("article-source", "Source on GitHub"));
        }
        let root = json!({"type":"Detail","props":{
            "markdown":markdown(&doc, title, support),
            "backActionId":"article-back"
        }});
        let view = sdk::view(title, root, buttons);
        state["article"] = json!({"index":index,"source":source});
        Ok(view)
    }
}

async fn effect(ctx: &ExtensionContext, url: &str, copy: bool) -> CoreResult {
    let reply = if copy {
        sdk::copy(ctx, url).await?
    } else {
        sdk::open(ctx, url).await?
    };
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the MDN action".into());
    }
    Ok(sdk::unchanged())
}

impl Extension for Mdn {
    fn id(&self) -> &'static str {
        "com.tezbar.native.search-mdn"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &payload["preferences"];
            let open_first = prefs["defaultAction"] == "open";
            let language = locale(field(state, "language"))
                .or_else(|| locale(field(prefs, "language")))
                .unwrap_or("en-US")
                .to_owned();
            let query = field(state, "query").to_owned();
            match operation {
                "extension:run-command" | "extension:search-text-changed" => {
                    self.update(state, field(payload, "searchText"), &language, open_first)
                        .await
                }
                "extension:invoke-action" => {
                    let action = field(payload, "actionId");
                    if action == "language" {
                        let language = locale(field(&payload["formValues"], "value"))
                            .ok_or("Invalid MDN language")?;
                        return self.update(state, &query, language, open_first).await;
                    }
                    if let Some(index) = state["article"]["index"].as_u64().map(|n| n as usize) {
                        return match action {
                            "article-open" => {
                                effect(ctx, field(&state["results"][index], "url"), false).await
                            }
                            "article-source" => {
                                let source = state["article"]["source"]
                                    .as_str()
                                    .ok_or("MDN source is unavailable")?;
                                effect(ctx, source, false).await
                            }
                            "article-reload" => self.read(state, index).await,
                            "article-back" => {
                                state["article"] = Value::Null;
                                Ok(render(state, open_first))
                            }
                            _ => Err("Action is no longer available".into()),
                        };
                    }
                    let mut parts = action.split(':');
                    let generation = parts.next().and_then(|part| part.parse::<u64>().ok());
                    let index = parts
                        .next()
                        .and_then(|part| part.parse::<usize>().ok())
                        .ok_or("Action is no longer available")?;
                    if generation != state["generation"].as_u64()
                        || state["results"].get(index).is_none()
                        || parts.clone().count() != 1
                    {
                        return Err("Action is no longer available".into());
                    }
                    let url = field(&state["results"][index], "url");
                    match parts.next() {
                        Some("read") => self.read(state, index).await,
                        Some("open") => effect(ctx, url, false).await,
                        Some("copy") => effect(ctx, url, true).await,
                        Some("reload") => self.update(state, &query, &language, open_first).await,
                        _ => Err("Unknown MDN action".into()),
                    }
                }
                "extension:refresh-session" | "extension:dispose-session" => Ok(sdk::unchanged()),
                _ => Err("Unsupported Search MDN operation".into()),
            }
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .user_agent("Tezbar Search MDN")
        .build()
        .map_err(|err| err.to_string())?;
    tezbar_visible_replies::serve(Mdn(client)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_preserves_order_and_only_accepts_mdn_documents() {
        let fixture = json!({"documents":[
            {"title":"Promise","mdn_url":"/en-US/docs/Web/JavaScript/Reference/Global_Objects/Promise","summary":"Resolve or reject"},
            {"title":"Duplicate","mdn_url":"/en-US/docs/Web/JavaScript/Reference/Global_Objects/Promise#examples"},
            {"title":"Wrong origin","mdn_url":"https://example.com/en-US/docs/test"},
            {"title":"Injected credentials","mdn_url":"https://user@developer.mozilla.org/en-US/docs/test"},
            {"title":"No title","mdn_url":""},
            {"title":"Fetch","mdn_url":"/fr/docs/Web/API/Fetch_API"}
        ]});
        let rows = search_results(&fixture);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["title"], "Promise");
        assert_eq!(
            rows[1]["url"],
            "https://developer.mozilla.org/fr/docs/Web/API/Fetch_API"
        );
        let url = search_url(MDN, "Promise & Fetch", "fr");
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            [
                ("q".into(), "Promise & Fetch".into()),
                ("sort".into(), "best".into()),
                ("locale".into(), "fr".into())
            ]
        );
    }

    #[test]
    fn rendered_article_has_prose_reference_links_and_compatibility() {
        let doc = json!({
            "baseline":{"baseline":"high","support":{"chrome":"32","safari":false}},
            "body":[{"value":{"title":"Examples","content":"<p>Use <a href=\"/en-US/docs/Web/API/Fetch_API\">Fetch</a>.</p>"}}]
        });
        let matrix = json!({
            "data":{"__compat":{"support":{"chrome":{"version_added":"32"},"safari":"mirror"}}},
            "browsers":{"chrome":{"name":"Chrome"},"safari":{"name":"Safari"}}
        });
        let page = markdown(&doc, "Promise", support_matrix(&matrix));
        assert!(page.contains("# Promise"));
        assert!(page.contains("Widely available"));
        assert!(page.contains("**Chrome:** Added 32"));
        assert!(page.contains("**Safari:** Same as upstream"));
        assert!(
            page.contains("[Fetch](https://developer.mozilla.org/en-US/docs/Web/API/Fetch_API)")
        );
        assert_eq!(
            baseline_support(&doc),
            vec![
                ("chrome".into(), "Added 32".into()),
                ("safari".into(), "No".into())
            ]
        );
        assert!(
            source_url("https://github.com/mdn/content/blob/main/files/en-us/index.md").is_some()
        );
        assert!(source_url("https://github.com/elsewhere/content/blob/main/index.md").is_none());
    }
}
