use crate::{acknowledged, text, Submissions};
use reqwest::{Client, Method, Url};
use serde_json::{json, Value};
use std::{collections::HashSet, path::Path, time::Duration};
use tezbar_extension_sdk::{
    no_view, unchanged, view, BoxFuture, CoreResult, Extension, ExtensionContext,
};
use uuid::Uuid;

const ORIGIN: &str = "https://api.raindrop.io/";
const COMMANDS: &[&str] = &[
    "latest_bookmarks",
    "search",
    "add",
    "save_browser_tab",
    "quick_add",
];
const LIMIT: usize = 2 * 1024 * 1024;
const CHECK_SAVE: &str =
    "Check Raindrop.io before submitting again. The request may have saved some bookmarks.";

pub struct Adapter {
    client: Client,
    origin: Url,
    submitted: Submissions,
}

impl Adapter {
    pub fn production() -> Result<Self, String> {
        Self::new(Url::parse(ORIGIN).unwrap(), true)
    }

    #[cfg(feature = "qa")]
    pub fn loopback(origin: &str) -> Result<Self, String> {
        let url = Url::parse(origin).map_err(|_| "Invalid fixture URL")?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("The fixture requires a numeric loopback HTTP origin.".into());
        }
        Self::new(url, false)
    }

    fn new(origin: Url, https: bool) -> Result<Self, String> {
        let client = Client::builder()
            .https_only(https)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "Could not initialize the Raindrop.io client.")?;
        Ok(Self {
            client,
            origin,
            submitted: Submissions::default(),
        })
    }

    async fn request(
        &self,
        prefs: &Value,
        method: Method,
        url: Url,
        body: Option<Value>,
    ) -> CoreResult {
        let token = token(prefs)?;
        let mut request = self.client.request(method, url).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| "Could not reach Raindrop.io.")?;
        match response.status().as_u16() {
            200..=299 => {}
            401 | 403 => return Err("Raindrop.io denied access. Check your access token.".into()),
            429 => return Err("Raindrop.io rate limit reached. Try again later.".into()),
            status => return Err(format!("Raindrop.io returned HTTP {status}.")),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Raindrop.io response was interrupted.")?
        {
            if bytes.len() + chunk.len() > LIMIT {
                return Err("Raindrop.io response was too large.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Raindrop.io returned invalid JSON.")?;
        if value["result"] == false {
            return Err("Raindrop.io rejected the request.".into());
        }
        Ok(value)
    }

    fn endpoint(&self, resource: &str) -> Url {
        self.origin.join(&format!("rest/v1/{resource}")).unwrap()
    }

    async fn collections(
        &self,
        prefs: &Value,
        listing: bool,
    ) -> Result<Vec<(i64, String)>, String> {
        let mut options = if listing {
            vec![
                (0, "All Bookmarks".to_owned()),
                (-1, "Unsorted".to_owned()),
                (-99, "Trash".to_owned()),
            ]
        } else {
            vec![(-1, "Unsorted".to_owned())]
        };
        let json = self
            .request(prefs, Method::GET, self.endpoint("collections/all"), None)
            .await?;
        let rows = items(&json)?;
        let mut ids = HashSet::new();
        ids.extend(options.iter().map(|(id, _)| *id));
        for row in rows.iter().take(300) {
            if let Some(id) = row["_id"].as_i64().filter(|id| *id > 0 && ids.insert(*id)) {
                options.push((id, truncate(text(row, "title"), 120)));
            }
        }
        Ok(options)
    }

    async fn bookmarks(
        &self,
        prefs: &Value,
        collection: i64,
        query: &str,
    ) -> Result<Vec<Value>, String> {
        let search = if prefs["titleOnly"] == true && !query.is_empty() {
            format!(
                "title:\"{}\"",
                query.replace('\\', "\\\\").replace('"', "\\\"")
            )
        } else {
            query.to_owned()
        };
        let sort = match text(prefs, "sortBy") {
            s @ ("-sort" | "created" | "title" | "-title" | "domain" | "-domain" | "score") => s,
            _ => "-created",
        };
        let mut results = Vec::new();
        let mut ids = HashSet::new();
        for page in 0..if prefs["fetchAllResults"] == true {
            4
        } else {
            1
        } {
            let mut url = self.endpoint(&format!("raindrops/{collection}"));
            url.query_pairs_mut()
                .append_pair("sort", sort)
                .append_pair("search", &search)
                .append_pair("perpage", "50")
                .append_pair("page", &page.to_string());
            let json = self.request(prefs, Method::GET, url, None).await?;
            let rows = items(&json)?;
            for row in rows.iter().take(50) {
                let Some(id) = row["_id"].as_i64().filter(|id| *id > 0 && ids.insert(*id)) else {
                    continue;
                };
                let link = text(row, "link");
                if web_url(link).is_err() {
                    continue;
                }
                let title = text(row, "title");
                let subtitle = match text(prefs, "additionalItemToDisplayInList") {
                    key @ ("domain" | "excerpt" | "note") => text(row, key),
                    "none" => "",
                    _ => link,
                };
                let date = match text(prefs, "displayDate") {
                    "created" => text(row, "created"),
                    "none" => "",
                    _ => text(row, "lastUpdate"),
                };
                let tags = match text(prefs, "tagsDisplay") {
                    "all" => 12,
                    "none" | "0" => 0,
                    "2" => 2,
                    _ => 1,
                };
                let mut accessories = Vec::new();
                if !date.is_empty() {
                    accessories.push(json!({"text":truncate(date, 10)}));
                }
                for tag in row["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(tags)
                {
                    accessories.push(json!({"tag":{"value":truncate(tag, 64)}}));
                }
                results.push(json!({"id":id.to_string(),"title":truncate(if title.is_empty() {link} else {title}, 180),
                    "link":link,"subtitle":truncate(subtitle, 200),"accessories":accessories}));
            }
            if rows.len() < 50 {
                break;
            }
        }
        Ok(results)
    }

    async fn save(&self, prefs: &Value, bookmarks: Vec<Value>, new_collection: &str) -> CoreResult {
        let mut bookmarks = bookmarks;
        if !new_collection.is_empty() {
            let json = self
                .request(
                    prefs,
                    Method::POST,
                    self.endpoint("collection"),
                    Some(json!({"title":new_collection})),
                )
                .await
                .map_err(|error| {
                    format!("{error} Check whether the collection was created before trying again.")
                })?;
            let id = json["item"]["_id"].as_i64().filter(|id| *id > 0)
                .ok_or("Raindrop.io did not confirm the collection. Check your collections before trying again.")?;
            for bookmark in &mut bookmarks {
                bookmark["collection"] = json!({"$id":id});
            }
        }
        let expected = bookmarks.len();
        let json = self
            .request(
                prefs,
                Method::POST,
                self.endpoint("raindrops"),
                Some(json!({"items":bookmarks})),
            )
            .await
            .map_err(|error| format!("{error} {CHECK_SAVE}"))?;
        if json["result"] != true
            || items(&json).map_or(true, |rows| {
                rows.len() != expected
                    || rows
                        .iter()
                        .any(|r| !r["_id"].as_i64().is_some_and(|id| id > 0))
            })
        {
            return Err(format!(
                "Raindrop.io did not confirm every bookmark. {CHECK_SAVE}"
            ));
        }
        Ok(no_view(if expected == 1 {
            "Bookmark saved."
        } else {
            "Bookmarks saved."
        }))
    }
}

fn token(prefs: &Value) -> Result<&str, String> {
    let token = text(prefs, "token").trim();
    if token.is_empty() || token.len() > 1024 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Set a valid Raindrop.io Access Token in extension preferences.".into());
    }
    Ok(token)
}

fn truncate(s: &str, count: usize) -> String {
    s.chars().take(count).collect()
}

fn items(response: &Value) -> Result<&Vec<Value>, String> {
    response["items"]
        .as_array()
        .ok_or("Raindrop.io did not return an items list.".into())
}

fn web_url(link: &str) -> Result<Url, String> {
    if link.len() > 2048 || link.chars().any(char::is_control) {
        return Err("Enter a web URL of up to 2,048 bytes.".into());
    }
    let url = Url::parse(link).map_err(|_| "Enter a complete HTTP or HTTPS URL.")?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Use HTTP or HTTPS links without embedded credentials.".into());
    }
    Ok(url)
}

fn bookmarks_from(values: &Value, collection: i64, quick: bool) -> Result<Vec<Value>, String> {
    let input = text(values, "link").trim();
    if input.len() > 32768 {
        return Err("The URL list is too long.".into());
    }
    let links: Vec<_> = if quick {
        vec![input]
    } else {
        input
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
            .filter(|s| !s.is_empty())
            .collect()
    };
    if links.is_empty() || links.len() > 100 {
        return Err("Enter between 1 and 100 bookmark URLs.".into());
    }
    let tags: Vec<_> = text(values, "tags")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let title = text(values, "title").trim();
    let note = text(values, "note").trim();
    if tags.len() > 30
        || tags.iter().any(|t| t.len() > 100)
        || title.len() > 500
        || note.len() > 8000
    {
        return Err("Shorten the bookmark title, note, or tags.".into());
    }
    links
        .into_iter()
        .map(|link| {
            let link = web_url(link)?.to_string();
            let mut item =
                json!({"link":link,"collection":{"$id":collection},"tags":tags,"pleaseParse":{}});
            if !title.is_empty() {
                item["title"] = json!(title);
            }
            if !note.is_empty() {
                item["note"] = json!(note);
            }
            Ok(item)
        })
        .collect()
}

fn saved_collection(dir: &Path) -> Option<i64> {
    use std::io::Read;
    let file = std::fs::File::open(dir.join("bookmark-collection")).ok()?;
    let mut s = String::new();
    file.take(24).read_to_string(&mut s).ok()?;
    s.trim().parse().ok()
}

fn remember_collection(dir: &Path, id: i64) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{id}")?;
    file.persist(dir.join("bookmark-collection"))?;
    Ok(())
}

fn collection_id(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn collection_options(state: &Value, item_type: &str) -> Vec<Value> {
    state["collections"].as_array().into_iter().flatten().filter_map(|row| {
        Some(json!({"type":item_type,"props":{"value":row[0].as_i64()?.to_string(),"title":row[1]}}))
    }).collect()
}

fn collection_exists(state: &Value, id: i64) -> bool {
    state["collections"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|pair| pair[0] == id)
}

fn list_view(state: &mut Value, command: &str, message: Option<&str>) -> Value {
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    let mut targets = serde_json::Map::new();
    let query = text(state, "query").to_lowercase();
    for bookmark in state["rows"].as_array().into_iter().flatten() {
        if command == "latest_bookmarks" && !text(bookmark, "title").to_lowercase().contains(&query)
        {
            continue;
        }
        let open = Uuid::new_v4().to_string();
        let copy = Uuid::new_v4().to_string();
        targets.insert(open.clone(), json!({"kind":"open","link":bookmark["link"]}));
        targets.insert(copy.clone(), json!({"kind":"copy","link":bookmark["link"]}));
        actions.push(json!({"id":open,"title":"Open Bookmark","kind":"open"}));
        actions.push(json!({"id":copy,"title":"Copy Bookmark URL","kind":"copy"}));
        rows.push(json!({"type":"List.Item","props":{"id":bookmark["id"],"title":bookmark["title"],
            "subtitle":bookmark["subtitle"],"accessories":bookmark["accessories"],"actionIds":[open,copy]}}));
    }
    if rows.is_empty() {
        rows.push(json!({"type":"List.EmptyView","props":{"title":message.unwrap_or("No bookmarks found")}}));
    }
    actions
        .push(json!({"id":state["dropdown"],"title":"Choose Collection","kind":"list-dropdown"}));
    state["actions"] = Value::Object(targets);
    let selected = state["collection"].as_i64().unwrap_or(0).to_string();
    let dropdown = json!({"type":"List.Dropdown","props":{"id":"collection","value":selected,"actionId":state["dropdown"]},
        "children":collection_options(state, "List.Dropdown.Item")});
    let mut result = view(
        "Raindrop.io",
        json!({"type":"List","props":{"searchBarPlaceholder":if command == "search" {"Search bookmarks using Raindrop.io operators"} else {"Filter bookmarks by title"},
        "searchText":state["query"],"searchBarAccessory":dropdown,"__hasServerSearch":true,"filtering":false},"children":rows}),
        actions,
    );
    if let Some(message) = message {
        result["message"] = json!(message);
    }
    result
}

fn form_view(state: &Value, message: Option<&str>, finished: bool) -> Value {
    let mut fields = Vec::new();
    for (kind, id, title) in [
        ("Form.TextField", "link", "URL or URLs"),
        ("Form.TextField", "title", "Title"),
        ("Form.TextArea", "note", "Note"),
        ("Form.TextField", "tags", "Tags (comma-separated)"),
        (
            "Form.TextField",
            "newCollection",
            "New collection name (optional)",
        ),
    ] {
        fields.push(json!({"type":kind,"props":{"id":id,"title":title,"defaultValue":text(&state["draft"], id)}}));
    }
    fields.insert(2, json!({"type":"Form.Dropdown","props":{"id":"collection","title":"Collection","defaultValue":"-1"},
        "children":collection_options(state, "Form.Dropdown.Item")}));
    if let Some(message) = message {
        fields.insert(
            0,
            json!({"type":"Form.Description","props":{"text":message}}),
        );
    }
    if finished {
        fields.retain(|f| f["type"] == "Form.Description");
    }
    let actions = if finished {
        vec![]
    } else {
        vec![json!({"id":state["submit"],"title":"Save Bookmarks","kind":"submit-form"})]
    };
    view(
        "Raindrop.io",
        json!({"type":"Form","props":{},"children":fields}),
        actions,
    )
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.raindrop-io"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        p: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &p["preferences"];
            let session = text(p, "sessionId");
            if op == "extension:dispose-session" {
                self.submitted.dispose(session);
                return Ok(unchanged());
            }
            if command == "quick_add" && op == "extension:run-command" {
                let input = text(&p["argumentValues"], "url");
                let input = if input.trim().is_empty() {
                    text(p, "fallbackText")
                } else {
                    input
                };
                let items = bookmarks_from(&json!({"link":input}), -1, true)?;
                token(prefs)?;
                return self.save(prefs, items, "").await;
            }
            if matches!(command, "add" | "save_browser_tab") {
                return match op {
                    "extension:run-command" => {
                        let options = self.collections(prefs, false).await;
                        let (collections, error) = match options {
                            Ok(options) => (options, None),
                            Err(e) => (vec![(-1, "Unsorted".into())], Some(e)),
                        };
                        let mut url = text(&p["launchContext"], "url").to_owned();
                        let hint = if command == "save_browser_tab" && web_url(&url).is_err() {
                            let clipboard = ctx
                                .host("host.clipboard.read", json!({"format":"text"}))
                                .await
                                .unwrap_or(Value::Null);
                            let candidate = clipboard
                                .as_str()
                                .unwrap_or_else(|| text(&clipboard, "text"))
                                .trim();
                            if web_url(candidate).is_ok() {
                                url = candidate.into();
                            }
                            Some("Review the URL, or paste the current tab's address.")
                        } else {
                            None
                        };
                        *state = json!({"collections":collections,"submit":Uuid::new_v4().to_string(),
                            "draft":{"link":url,"title":text(&p["launchContext"],"title")}});
                        Ok(form_view(state, error.as_deref().or(hint), false))
                    }
                    "extension:invoke-action"
                        if state["submit"].is_string() && p["actionId"] == state["submit"] =>
                    {
                        let values = &p["formValues"];
                        let collection = collection_id(&values["collection"]).unwrap_or(-1);
                        let new_collection = text(values, "newCollection").trim();
                        let checked = token(prefs).and_then(|_| {
                            if !collection_exists(state, collection) || new_collection.len() > 200 {
                                return Err(
                                    "Select a collection or enter a shorter collection name."
                                        .into(),
                                );
                            }
                            bookmarks_from(values, collection, false)
                        });
                        let bookmarks = match checked {
                            Ok(bookmarks) => bookmarks,
                            Err(message) => return Ok(form_view(state, Some(&message), false)),
                        };
                        let result = if self.submitted.claim(session, text(state, "submit")) {
                            self.save(prefs, bookmarks, new_collection).await
                        } else {
                            Err(CHECK_SAVE.into())
                        };
                        state["submit"] = Value::Null;
                        state["draft"] = Value::Null;
                        let message = match &result {
                            Ok(result) => text(result, "message"),
                            Err(error) => error,
                        };
                        Ok(form_view(state, Some(message), true))
                    }
                    _ => Ok(unchanged()),
                };
            }
            if !matches!(command, "latest_bookmarks" | "search") {
                return Ok(unchanged());
            }
            let mut warning = None;
            match op {
                "extension:run-command" => {
                    let collections = match self.collections(prefs, true).await {
                        Ok(options) => options,
                        Err(error) => {
                            warning = Some(error);
                            vec![(0, "All Bookmarks".into())]
                        }
                    };
                    let last = if prefs["useLastCollection"] == true {
                        saved_collection(&ctx.paths.data_dir).unwrap_or(0)
                    } else {
                        0
                    };
                    let collection = if collections.iter().any(|(id, _)| *id == last) {
                        last
                    } else {
                        0
                    };
                    *state = json!({"collections":collections,"collection":collection,"query":"","dropdown":Uuid::new_v4().to_string()});
                }
                "extension:search-text-changed" => {
                    let query = text(p, "searchText");
                    if query.len() > 1024 || query.chars().any(char::is_control) {
                        return Ok(list_view(
                            state,
                            command,
                            Some("Enter a shorter single-line search."),
                        ));
                    }
                    state["query"] = json!(query);
                    if command == "latest_bookmarks" {
                        return Ok(list_view(state, command, None));
                    }
                }
                "extension:invoke-action"
                    if state["dropdown"].is_string() && p["actionId"] == state["dropdown"] =>
                {
                    let Some(id) = collection_id(&p["formValues"]["value"])
                        .filter(|id| collection_exists(state, *id))
                    else {
                        return Ok(unchanged());
                    };
                    state["collection"] = json!(id);
                    if let Some(query) = p["formValues"]["searchText"]
                        .as_str()
                        .filter(|s| s.len() <= 1024 && !s.chars().any(char::is_control))
                    {
                        state["query"] = json!(query);
                    }
                    if prefs["useLastCollection"] == true
                        && remember_collection(&ctx.paths.data_dir, id).is_err()
                    {
                        warning = Some("Could not remember this collection.".into());
                    }
                }
                "extension:invoke-action" => {
                    let target = &state["actions"][text(p, "actionId")];
                    let result = match text(target, "kind") {
                        "open" => tezbar_extension_sdk::open(ctx, text(target, "link")).await,
                        "copy" => tezbar_extension_sdk::copy(ctx, text(target, "link")).await,
                        _ => return Ok(unchanged()),
                    };
                    if result.as_ref().is_ok_and(acknowledged) {
                        return Ok(unchanged());
                    }
                    return Ok(list_view(
                        state,
                        command,
                        Some("The desktop action was not confirmed."),
                    ));
                }
                "extension:refresh-session" => {}
                _ => return Ok(unchanged()),
            }
            let collection = state["collection"].as_i64().unwrap_or(0);
            let query = if command == "search" {
                text(state, "query")
            } else {
                ""
            };
            match self.bookmarks(prefs, collection, query).await {
                Ok(rows) => state["rows"] = json!(rows),
                Err(error) => {
                    state["rows"] = Value::Null;
                    warning = Some(error);
                }
            }
            Ok(list_view(state, command, warning.as_deref()))
        })
    }
}
