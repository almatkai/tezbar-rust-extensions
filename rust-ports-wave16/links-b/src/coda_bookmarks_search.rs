//! Coda Bookmarks Search: the rows of a Coda table with the columns `name` and `url`.
use crate::kit::{self, array, copy, refresh, text, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const MISSING: &str = "Add your Coda API token, the document ID and the table ID in the extension settings. Coda creates tokens in the account settings.";
const NO_COLUMNS: &str = "This table has no links. It needs the columns \"name\" and \"url\". Check the table ID in the extension settings.";
const STORE: &str = "bookmarks";
/// 100 rows each.
const MAX_PAGES: usize = 50;

struct Access {
    token: String,
    doc: String,
    table: String,
}

struct Coda {
    access: Result<Access, Fault>,
}

/// The value of a column, whatever the case of its name.
fn column<'a>(row: &'a Value, name: &str) -> &'a str {
    let mut columns = row["values"].as_object().into_iter().flatten();
    columns.find(|(title, _)| title.trim().eq_ignore_ascii_case(name)).and_then(|(_, value)| value.as_str()).unwrap_or_default()
}

fn bookmark(row: &Value) -> Option<Value> {
    let url = kit::typed_url(column(row, "url"))?;
    Some(json!({"id": kit::id(&row["id"]), "name": ui::clean_line(column(row, "name"), 300), "url": url}))
}

impl Access {
    async fn page(&self, next: &str) -> Result<Value, Fault> {
        let mut url = Url::parse("https://coda.io/apis/v1/docs").map_err(|_| "Invalid address")?;
        if let Ok(mut path) = url.path_segments_mut() {
            path.extend([self.doc.as_str(), "tables", self.table.as_str(), "rows"]);
        }
        url.query_pairs_mut().extend_pairs([("limit", "100"), ("sortBy", "natural"), ("useColumnNames", "true")]);
        if !next.is_empty() {
            url.query_pairs_mut().append_pair("pageToken", next);
        }
        let reply = web::Request::get(url).bearer(&self.token).timeout(20).send().await?;
        if reply.status == 404 {
            return Err(Fault::setup("Coda could not find this document or table. Check both IDs in the extension settings."));
        }
        kit::answer(reply, &self.token)
    }

    async fn bookmarks(&self) -> Result<Vec<Value>, Fault> {
        let (mut found, mut next, mut rows) = (vec![], String::new(), 0);
        for _ in 0..MAX_PAGES {
            let page = self.page(&next).await?;
            let items = kit::rows(&page["items"])?;
            rows += items.len();
            found.extend(items.iter().filter_map(bookmark));
            let token = text(&page, "nextPageToken");
            if token.is_empty() || token == next {
                break;
            }
            next = token.to_owned();
        }
        if found.is_empty() && rows > 0 {
            return Err(Fault::setup(NO_COLUMNS));
        }
        Ok(found)
    }

    fn place(&self) -> String {
        format!("{}/{}", self.doc, self.table)
    }

    /// The last list that Coda sent for this table, and when.
    async fn saved(&self, ctx: &ExtensionContext) -> Option<Value> {
        let store = sdk::read_store(ctx, STORE).await.ok()?;
        (text(&store, "place") == self.place() && !array(&store["items"]).is_empty()).then_some(store)
    }
}

impl App for Coda {
    fn home(&self, _command: &str) -> Value {
        json!({"server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !kit::only_searching(screen) {
            let access = self.access.as_ref().map_err(Clone::clone)?;
            match access.bookmarks().await {
                Ok(items) => {
                    let kept = json!({"place": access.place(), "items": items, "at": chrono::Local::now().to_rfc3339()});
                    screen["all"] = json!(items);
                    screen["note"] = Value::Null;
                    // The copy only helps when Coda cannot be reached, so the list works without it.
                    let _ = sdk::update_store(ctx, STORE, move |store| {
                        *store = kept;
                        Ok(())
                    })
                    .await;
                }
                Err(fault) if fault.settings => return Err(fault),
                Err(fault) => {
                    let Some(saved) = access.saved(ctx).await else { return Err(fault) };
                    screen["note"] = json!(format!("Saved copy from {}. {}", kit::stamp(text(&saved, "at")), fault.message));
                    screen["all"] = saved["items"].clone();
                }
            }
        }
        kit::narrow(screen, |row, query| kit::contains(query, &[text(row, "name"), text(row, "url")]));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let row = |(index, item): (usize, &Value), view: &mut View| {
            let url = text(item, "url");
            let name = Some(text(item, "name")).filter(|name| !name.is_empty()).unwrap_or(url);
            let actions = vec![view.action("Open in Browser", "open", url), copy(view, "Copy URL", url, "Address copied"), again.clone()];
            kit::row(&format!("b{index}"), name, url, vec![], actions)
        };
        let rows: Vec<Value> = array(&screen["rows"]).iter().enumerate().map(|item| row(item, view)).collect();
        let children = if rows.is_empty() {
            let (title, body) = match text(screen, "query") {
                "" => ("No Bookmarks", "This table has no rows yet."),
                _ => ("No Bookmarks Found", "Try other words."),
            };
            vec![ui::empty("List.EmptyView", title, body, &[again])]
        } else {
            let title = screen["note"].as_str().unwrap_or("Bookmarks");
            vec![ui::section(title, rows)]
        };
        ("Search Bookmarks".into(), kit::list(children, kit::searched("Search bookmarks", screen["more"] == true)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let access = || {
        Ok(Access {
            token: kit::key(payload, "apiToken", MISSING)?,
            doc: kit::setting(payload, "docId", MISSING)?,
            table: kit::setting(payload, "tableId", MISSING)?,
        })
    };
    kit::serve(&Coda { access: access() }, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_found_in_any_case_and_bad_links_are_left_out() {
        let kept = bookmark(&json!({"id": "i-1", "values": {"Name": " Привет 🙂\n", "URL": "example.com/a"}})).unwrap();
        assert_eq!(kept, json!({"id": "i-1", "name": "Привет 🙂", "url": "https://example.com/a"}));
        for bad in [json!({}), json!({"values": {"url": 5}}), json!({"values": {"url": "javascript:alert(1)"}}), json!({"values": {"url": ""}})] {
            assert_eq!(bookmark(&bad), None, "{bad}");
        }
    }
}
