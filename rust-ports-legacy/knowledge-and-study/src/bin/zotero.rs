use reqwest::Client;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_knowledge_and_study_ports::{
    copy, detail, dropdown, node, open, row, text, toast,
    ui::{body, failure, local_client, markup_text, selected, Screen},
    web_url,
};
use url::Url;

const TITLE: &str = "Search Zotero";
const PAGE: usize = 30;

struct Library {
    group: Option<u64>,
    port: u16,
}

impl Library {
    fn from_preferences(prefs: &Value) -> Result<Self, String> {
        let group = text(prefs, "groupId").trim();
        let group = if group.is_empty() {
            None
        } else {
            Some(
                group
                    .parse::<u64>()
                    .ok()
                    .filter(|id| *id > 0)
                    .ok_or("Enter a numeric Zotero group ID")?,
            )
        };
        #[cfg(feature = "fixture")]
        let port = std::env::var("TEZBAR_ZOTERO_FIXTURE_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .ok_or("Fixture port required")?;
        #[cfg(not(feature = "fixture"))]
        let port = 23119;
        Ok(Self { group, port })
    }

    fn uri(&self, verb: &str, key: &str) -> String {
        let library = self
            .group
            .map_or("library".into(), |id| format!("groups/{id}"));
        format!("zotero://{verb}/{library}/items/{key}")
    }

    async fn get(
        &self,
        client: &Client,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<String, String> {
        let scope = self
            .group
            .map_or("users/0".into(), |id| format!("groups/{id}"));
        let response = client
            .get(format!("http://127.0.0.1:{}/api/{scope}/{path}", self.port))
            .header("Zotero-API-Version", "3")
            .query(params)
            .send()
            .await
            .map_err(|_| "Start Zotero and enable its Local API in Settings в†’ Advanced")?;
        if response.status().as_u16() == 403 {
            return Err("Enable local application access in Zotero Settings в†’ Advanced".into());
        }
        if !response.status().is_success() {
            return Err(format!(
                "Zotero returned HTTP {}",
                response.status().as_u16()
            ));
        }
        body(response, 4 * 1024 * 1024).await
    }

    async fn array(
        &self,
        client: &Client,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Vec<Value>, String> {
        serde_json::from_str(&self.get(client, path, params).await?)
            .map_err(|_| "Zotero returned an invalid item or collection list".into())
    }
}

fn valid_key(key: &str) -> bool {
    key.len() == 8
        && key
            .bytes()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
}

fn citation_key(data: &Value) -> &str {
    let key = text(data, "citationKey");
    if !key.is_empty() {
        return key;
    }
    text(data, "extra")
        .lines()
        .find_map(|line| {
            let (name, key) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("Citation Key")
                .then_some(key.trim())
        })
        .unwrap_or("")
}

async fn results(library: &Library, client: &Client, state: &mut Value) -> CoreResult {
    state["screen"] = json!("results");
    let query = text(state, "query");
    let offset = state["offset"].as_u64().unwrap_or(0);
    let collection = text(state, "collection");
    let path = if valid_key(collection) {
        format!("collections/{collection}/items/top")
    } else {
        "items/top".into()
    };
    let found = library
        .array(
            client,
            &path,
            &[
                ("q", query),
                ("qmode", "everything"),
                ("limit", "30"),
                ("start", &offset.to_string()),
            ],
        )
        .await?;
    let mut screen = Screen::default();
    let mut global = vec![screen.button("Refresh", "refresh", Value::Null)];
    if offset > 0 {
        global.push(screen.button("Previous Page", "page", json!(offset - PAGE as u64)));
    }
    if found.len() == PAGE {
        global.push(screen.button("Next Page", "page", json!(offset + PAGE as u64)));
    }
    let collection_options = state["collections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let key = text(item, "key");
            valid_key(key).then_some((key, text(&item["data"], "name")))
        });
    let choices: Vec<_> = std::iter::once(("", "All Collections"))
        .chain(collection_options)
        .collect();
    let filter = screen.button("Choose Collection", "collection", Value::Null);
    let mut rows = Vec::new();
    for item in found.into_iter().take(PAGE) {
        let key = text(&item, "key");
        let data = &item["data"];
        let title = text(data, "title");
        if !valid_key(key) || title.is_empty() {
            continue;
        }
        let creators = text(&item["meta"], "creatorSummary");
        let year = text(&item["meta"], "parsedDate")
            .split('-')
            .next()
            .unwrap_or("");
        let citekey = citation_key(data);
        let actions = [
            screen.button("Open in Zotero", "open", json!(library.uri("select", key))),
            screen.button("PDF Attachments", "attachments", json!(item)),
            screen.button("Copy Reference", "bib", json!(key)),
            screen.button("Copy BibTeX Entry", "bibtex", json!(key)),
            screen.button(
                "Copy Citation Key",
                "citation-key",
                json!({"key":key,"citekey":citekey}),
            ),
            screen.button(
                "Copy Zotero Link",
                "copy",
                json!(library.uri("select", key)),
            ),
        ];
        let mut actions = actions.to_vec();
        if let Some(url) = web_url(text(data, "url")) {
            actions.push(screen.button("Open Original Link", "open", json!(url.as_str())));
            actions.push(screen.button("Copy Original Link", "copy", json!(url.as_str())));
        }
        let doi = text(data, "DOI");
        if !doi.is_empty() {
            actions.push(screen.button("Copy DOI", "copy", json!(doi)));
        }
        actions.push(screen.button("Copy Title", "copy", json!(title)));
        rows.push(row(
            key,
            title,
            creators,
            &actions,
            vec![detail(
                "",
                &[("Year", year), ("DOI", doi), ("Citation Key", citekey)],
            )],
        ));
    }
    if rows.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No matching Zotero items"}),
            vec![],
        ));
    }
    let props = json!({"navigationTitle":TITLE,"searchText":query,"filtering":false,"__hasServerSearch":true,
        "isShowingDetail":true,"searchBarPlaceholder":"Search Zotero","actionIds":global,
        "searchBarAccessory":dropdown(&filter, collection, &choices)});
    Ok(screen.show(state, TITLE, node("List", props, rows)))
}

async fn attachments(
    library: &Library,
    client: &Client,
    state: &mut Value,
    item: &Value,
) -> CoreResult {
    let key = text(item, "key");
    let candidates = if text(&item["data"], "itemType") == "attachment" {
        vec![item.clone()]
    } else {
        library
            .array(
                client,
                &format!("items/{key}/children"),
                &[("itemType", "attachment")],
            )
            .await?
    };
    let mut screen = Screen::default();
    let back = screen.button("Back to Results", "refresh", Value::Null);
    let mut rows = Vec::new();
    for file in candidates.into_iter().take(80) {
        let key = text(&file, "key");
        let data = &file["data"];
        if !valid_key(key) || text(data, "contentType") != "application/pdf" {
            continue;
        }
        let uri = library.uri("open-pdf", key);
        let actions = [
            screen.button("Open PDF in Zotero", "open", json!(uri)),
            screen.button("Open PDF in System Viewer", "pdf-open", json!(key)),
            screen.button("Copy PDF Path", "pdf-path", json!(key)),
            screen.button("Copy PDF Link", "copy", json!(uri)),
            back.clone(),
        ];
        rows.push(row(
            key,
            text(data, "title"),
            text(data, "filename"),
            &actions,
            vec![],
        ));
    }
    if rows.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No PDF attachments"}),
            vec![],
        ));
    }
    state["screen"] = json!("attachments");
    Ok(screen.show(
        state,
        "PDF Attachments",
        node("List", json!({"actionIds":[back]}), rows),
    ))
}

async fn invoke(
    ctx: &ExtensionContext,
    client: &Client,
    library: &Library,
    prefs: &Value,
    state: &mut Value,
    payload: &Value,
    operation: &str,
    target: Value,
) -> CoreResult {
    let value = target.as_str().unwrap_or("");
    match operation {
        "refresh" | "page" | "collection" => {
            if operation == "page" {
                state["offset"] = target;
            }
            if operation == "collection" {
                let key = text(&payload["formValues"], "value");
                let found = state["collections"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|item| text(item, "key") == key);
                if !key.is_empty() && (!valid_key(key) || !found) {
                    return Err("Unknown collection".into());
                }
                state["collection"] = json!(key);
                state["offset"] = json!(0);
            }
            if operation == "refresh" {
                state["collections"] = json!(library
                    .array(client, "collections", &[("limit", "100")])
                    .await
                    .unwrap_or_default());
            }
            return results(library, client, state).await;
        }
        "attachments" => return attachments(library, client, state, &target).await,
        "open" => {
            open(ctx, value).await?;
            return Ok(sdk::unchanged());
        }
        "copy" => copy(ctx, value).await?,
        "bib" | "bibtex" => {
            let style = prefs["csl_style"].as_str().unwrap_or("ieee");
            let result = library
                .get(
                    client,
                    &format!("items/{value}"),
                    &[("format", operation), ("style", style)],
                )
                .await?;
            let clipboard = if operation == "bib" {
                markup_text(&result)
            } else {
                result
            };
            if clipboard.trim().is_empty() {
                return Err("Zotero returned an empty reference".into());
            }
            copy(ctx, &clipboard).await?;
        }
        "citation-key" => {
            let mut key = text(&target, "citekey").to_owned();
            if key.is_empty() {
                let item = text(&target, "key");
                let bibtex = library
                    .get(client, &format!("items/{item}"), &[("format", "bibtex")])
                    .await?;
                key = bibtex
                    .split_once('{')
                    .and_then(|(_, rest)| rest.split_once(','))
                    .map(|(name, _)| name.trim().to_owned())
                    .filter(|name| !name.is_empty() && !name.contains(char::is_whitespace))
                    .ok_or("No citation key found")?;
            }
            copy(ctx, &key).await?;
        }
        "pdf-open" | "pdf-path" => {
            let local_url = library
                .get(client, &format!("items/{value}/file/view/url"), &[])
                .await?;
            let url =
                Url::parse(local_url.trim()).map_err(|_| "Zotero returned an invalid PDF URL")?;
            let path = url
                .to_file_path()
                .map_err(|_| "Zotero did not return a local PDF path")?;
            let path = path
                .to_str()
                .ok_or("Zotero returned a non-Unicode PDF path")?;
            if operation == "pdf-open" {
                open(ctx, path).await?;
            } else if prefs["quote_pdf_path"] == true {
                copy(ctx, &format!("\"{path}\"")).await?;
            } else {
                copy(ctx, path).await?;
            }
        }
        _ => return Err("Unknown Zotero action".into()),
    }
    Ok(toast(sdk::unchanged(), true, "Done"))
}

struct Zotero;
impl Extension for Zotero {
    fn id(&self) -> &'static str {
        "com.tezbar.native.zotero"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["commandSearchZotero"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let prefs = &payload["preferences"];
            let client = local_client()?;
            let library = match Library::from_preferences(prefs) {
                Ok(library) => library,
                Err(error) => return Ok(failure(TITLE, &error)),
            };
            match operation {
                "extension:run-command" => {
                    *state = json!({"collections":library.array(&client, "collections", &[("limit","100")]).await.unwrap_or_default()});
                    match results(&library, &client, state).await {
                        Ok(view) => Ok(view),
                        Err(error) => Ok(failure(TITLE, &error.to_string())),
                    }
                }
                "extension:search-text-changed" if state["screen"] == "results" => {
                    state["query"] = json!(text(payload, "searchText")
                        .chars()
                        .take(500)
                        .collect::<String>());
                    state["offset"] = json!(0);
                    results(&library, &client, state).await
                }
                "extension:invoke-action" => {
                    let (operation, target) = selected(state, payload)?;
                    invoke(
                        ctx, &client, &library, prefs, state, payload, &operation, target,
                    )
                    .await
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(Zotero).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
