//! Texts the user keeps for later: paste, copy, edit.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "items";
const LONGEST: usize = 200_000;

struct Items;

fn item_form(screen: &Value, view: &mut View) -> Page {
    let item = &screen["item"];
    let new = item["id"].is_null();
    let fields = vec![
        kit::field("TextField", "title", "Title", screen, item["title"].clone(), json!({"placeholder": "What you will find it by"})),
        kit::field("TextArea", "detail", "Detail", screen, item["detail"].clone(), json!({"placeholder": "The text to save", "enableMarkdown": true})),
    ];
    let save = view.submit(if new { "Create Item" } else { "Save Item" }, "save", Value::Null);
    Page::new(if new { "New Item" } else { "Edit Item" }, kit::form(fields, vec![save]))
}

fn create(view: &mut View, title: &str) -> String {
    let id = view.action("Create New Item", "push", json!({"kind": "form", "item": {"title": title, "detail": ""}}));
    kit::key(view, "n");
    id
}

impl App for Items {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "list", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "list" {
            screen["rows"] = kit::saved(ctx, STORE).await?.into();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" {
            return item_form(screen, view);
        }
        let (found, more) = kit::matching(screen, |item| format!("{}\n{}", text(item, "title"), text(item, "detail")));
        let mut rows = vec![];
        for item in found {
            let (id, detail) = (text(item, "id"), text(item, "detail"));
            let mut actions = vec![view.action("Paste to Current App", "paste", detail), kit::copy(view, "Copy to Clipboard", detail, "Copied")];
            actions.push(create(view, ""));
            actions.push(view.action("Edit", "push", json!({"kind": "form", "item": item})));
            kit::key(view, "e");
            actions.push(kit::danger(view, "Delete", "delete", id));
            let mut row = Row { id, title: text(item, "title"), icon: kit::glyph("▤", "blue"), actions, ..Row::default() }.build();
            kit::aside(&mut row, detail, &[]);
            rows.push(row);
        }
        let details = !rows.is_empty();
        if rows.is_empty() {
            let query = text(screen, "query").trim();
            let new = create(view, query);
            let (title, message) = if query.is_empty() {
                ("Nothing Saved Yet", "Create an item for a text you use often.".to_owned())
            } else {
                ("No Matching Item", format!("Nothing you saved contains “{}”. You can create it now.", ui::clean_line(query, 100)))
            };
            rows.push(ui::empty("List.EmptyView", title, &message, &[new]));
        }
        let mut props = kit::local("Search your saved items", more);
        props["isShowingDetail"] = json!(details);
        Page::new("Saved Items", kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let title = ui::clean_line(kit::entry(payload, "title"), 500);
                let detail = ui::bounded(text(&payload["formValues"], "detail"), LONGEST);
                let mut errors = vec![];
                if title.is_empty() {
                    errors.push(("title", "Enter a title".to_owned()));
                }
                if detail.trim().is_empty() {
                    errors.push(("detail", "Enter the text to save".to_owned()));
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                let known = screen["item"]["id"].as_str().map(str::to_owned);
                let said = if known.is_some() { "Item Saved" } else { "Item Created" };
                let shown = title.clone();
                kit::change(ctx, STORE, move |rows| {
                    let Some(id) = known else {
                        rows.push(json!({"id": new_id()?, "title": title, "detail": detail}));
                        return Ok(());
                    };
                    let row = rows.iter_mut().find(|row| row["id"] == id.as_str()).ok_or("This item was deleted in the meantime")?;
                    *row = json!({"id": id, "title": title, "detail": detail});
                    Ok(())
                })
                .await?;
                Ok(After::Done(said.into(), shown))
            }
            "delete" => {
                let id = data.as_str().unwrap_or_default().to_owned();
                let title = array(&screen["rows"]).iter().find(|row| row["id"] == id.as_str()).map(|row| text(row, "title")).unwrap_or_default().to_owned();
                if !kit::confirm(ctx, "Delete This Item?", &format!("“{title}” will be gone for good."), "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, move |rows| {
                    rows.retain(|row| row["id"] != id.as_str());
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Item Deleted".into(), title))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random number")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Items, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_list_fits_into_a_view() {
        let rows: Vec<Value> = (0..150).map(|n| json!({"id": n.to_string(), "title": "т".repeat(500), "detail": "🚀 ".repeat(20_000)})).collect();
        let mut view = View::default();
        let page = Items.draw(&json!({"kind": "list", "local": true, "rows": rows}), &mut view);
        assert_eq!(array(&page.root["children"]).len(), kit::ROWS);
        assert!(page.root.to_string().len() < 2 * 1024 * 1024 && page.root["props"]["pagination"]["hasMore"] == true);
    }
}
