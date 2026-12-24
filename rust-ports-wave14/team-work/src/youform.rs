//! Youform: forms, their blocks and the answers people sent.
use crate::kit::{self, array, aside, icon, id, note, refresh, show, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::cmp::Reverse;
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://app.youform.com/api";
const DASHBOARD: &str = "https://app.youform.com/dashboard";
/// Remembers whether the form list shows its side panel.
const STORE: &str = "view";

struct Youform {
    preferences: Value,
}

fn form_icon(form: &Value) -> Value {
    if !form["deleted_at"].is_null() {
        icon("trash", "red")
    } else if !form["closed"].is_null() && form["closed"] != false && form["closed"] != 0 {
        icon("xmark", "red")
    } else if form["published_at"].is_null() {
        icon("dot", "blue")
    } else if !form["close_by_date"].is_null() || !form["close_by_submissions"].is_null() {
        icon("dot", "yellow")
    } else {
        icon("dot", "green")
    }
}

fn block_title(block: &Value) -> String {
    ["display_name", "title", "shadow_title", "question", "shadow_question"]
        .iter()
        .map(|key| show(&block[key]))
        .find(|title| !title.is_empty())
        .unwrap_or_default()
}

fn block_icon(kind: &str) -> &'static str {
    match kind {
        "contact" => "person",
        "phone" => "phone",
        "number" => "hashtag",
        "url" => "link",
        "checkbox" => "check",
        "date" | "scheduler" => "calendar",
        "address" => "pin",
        "star_rating" => "star",
        "signature" => "pencil",
        "file_upload" => "upload",
        "payment" => "credit-card",
        _ => "document",
    }
}

/// The answers of a submission, in the order of the form where the block is known.
fn pairs(form: &Value, submission: &Value) -> Vec<(String, String)> {
    let mut blocks: Vec<&Value> = array(&form["fields"]["blocks"]).iter().chain(array(&form["draft_fields"]["blocks"])).collect();
    let mut found = vec![];
    if let Some(data) = submission["data"].as_object() {
        let mut left: Vec<&String> = data.keys().collect();
        blocks.retain(|block| {
            let key = id(&block["id"]);
            let known = left.iter().position(|name| **name == key);
            known.map(|at| left.remove(at)).is_some()
        });
        for block in blocks {
            let key = id(&block["id"]);
            let title = block_title(block);
            found.push((if title.is_empty() { key.clone() } else { title }, kit::readable(&data[&key])));
        }
        found.extend(left.into_iter().map(|key| (key.clone(), kit::readable(&data[key]))));
    }
    found
}

impl Youform {
    async fn page(&self, path: &str, screen: &mut Value) -> Result<(), Fault> {
        let token = kit::setting(&self.preferences, "api_token", "API Token", "You find it in the settings of your Youform account.")?;
        let url = format!("{API}/{path}?page={}", kit::page_number(screen));
        let reply = kit::read(|| web::Request::get(&url).bearer(&token).header("Accept", "application/json").limit(12 * 1024 * 1024)).await?;
        let body = kit::answer(reply, &[&token])?;
        let rows = kit::listed(&body, "/data/data")?;
        let (now, last) = (body["data"]["current_page"].as_u64().unwrap_or(1), body["data"]["last_page"].as_u64().unwrap_or(1));
        screen["more"] = if now < last { json!(now + 1) } else { Value::Null };
        kit::collect(screen, rows);
        Ok(())
    }

    fn draw_forms(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let details = screen["details"] == true;
        let mut children = vec![];
        for form in array(&screen["rows"]) {
            let slug = enc(&id(&form["slug"]));
            let small = json!({"slug": form["slug"], "name": form["name"], "fields": form["fields"], "draft_fields": form["draft_fields"]});
            let mut actions = vec![view.action("Blocks", "push", json!({"name": "blocks", "form": small.clone()}))];
            actions.push(view.action("Submissions", "push", json!({"name": "submissions", "form": small})));
            actions.push(view.action(if details { "Hide Details" } else { "Show Details" }, "toggle", Value::Null));
            actions.push(view.action("Open in Dashboard", "open", format!("https://app.youform.com/form/{slug}/build")));
            kit::key(view, "o");
            actions.push(again.clone());
            let description = show(&form["description"]);
            let responses = match form["submissions_count"].as_u64().unwrap_or(0) {
                0 => "No responses".into(),
                1 => "1 response".into(),
                count => format!("{count} responses"),
            };
            let mut item = Row {
                id: &format!("form-{}", id(&form["id"])),
                title: text(form, "name"),
                subtitle: if details { "" } else { &description },
                icon: form_icon(form),
                accessories: if details { vec![] } else { vec![note(responses.clone()), note(kit::stamp(text(form, "updated_at")))] },
                actions,
                ..Row::default()
            }
            .build();
            if details {
                let design = &form["design"];
                aside(&mut item, &kit::prose(text(form, "description")), &[
                    ("Responses", responses),
                    ("Updated", kit::stamp(text(form, "updated_at"))),
                    ("User ID", show(&form["user_id"])),
                    ("Workspace ID", show(&form["workspace_id"])),
                    ("Font", show(&design["font"])),
                    ("Corners", show(&design["corner"])),
                    ("Text color", show(&design["text-color"])),
                    ("Rating color", show(&design["rating-color"])),
                    ("Background color", show(&design["background-color"])),
                    ("Background image", show(&design["background-image-url"])),
                    ("Button color", show(&design["button-background-color"])),
                    ("Button text color", show(&design["button-text-color"])),
                ]);
            }
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            let actions = [view.action("Create Form", "open", DASHBOARD), view.action("Invite Team", "open", DASHBOARD), again];
            children = kit::rows_or(children, "No Forms Yet", "This workspace has no forms. Create one in the Youform dashboard.", &actions);
        }
        let mut props = kit::paged("Search forms", screen);
        props["isShowingDetail"] = json!(details && any);
        Page::new("Forms", kit::list(children, props))
    }

    fn draw_blocks(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let form = &screen["form"];
        let build = format!("https://app.youform.com/form/{}/build", enc(&id(&form["slug"])));
        let open = view.action("Open in Dashboard", "open", build);
        let mut children = vec![];
        for (title, key) in [("Fields", "fields"), ("Draft Fields", "draft_fields")] {
            let mut rows = vec![];
            for (index, block) in array(&form[key]["blocks"]).iter().enumerate() {
                let kind = text(block, "type");
                let name = format!("{}. {}", show(&block["position"]), block_title(block));
                let mut item = Row { id: &format!("{key}-{index}"), title: &name, icon: icon(block_icon(kind), "SecondaryText"), actions: vec![open.clone()], ..Row::default() }.build();
                let values: Vec<(&str, String)> = block.as_object().into_iter().flatten().map(|(name, value)| (name.as_str(), kit::readable(value))).collect();
                aside(&mut item, "", &values);
                rows.push(item);
            }
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        let any = !children.is_empty();
        let children = kit::rows_or(children, "No Blocks", "This form has no blocks yet.", &[open, again]);
        Page::new(format!("Blocks of {}", show(&form["name"])), kit::list(children, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search blocks"})))
    }

    fn draw_submissions(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let form = &screen["form"];
        let share = format!("https://app.youform.com/forms/{}", enc(&id(&form["slug"])));
        let copy = kit::copy(view, "Copy Share URL", &share, "Share URL copied");
        let open = view.action("Open Form", "open", share);
        let mut children = vec![];
        for submission in array(&screen["rows"]) {
            let when = kit::stamp(text(submission, "created_at"));
            let title = if when.is_empty() { format!("Submission {}", id(&submission["id"])) } else { when };
            let answers = pairs(form, submission);
            let mut item = Row {
                id: &format!("submission-{}", id(&submission["id"])),
                title: &title,
                icon: icon("clock", "SecondaryText"),
                keywords: answers.iter().take(20).map(|(_, answer)| kit::short(answer)).collect(),
                actions: vec![copy.clone(), open.clone(), again.clone()],
                ..Row::default()
            }
            .build();
            aside(&mut item, &kit::answers(&answers), &[]);
            children.push(item);
        }
        let any = !children.is_empty();
        let children = kit::rows_or(children, "No Submissions Yet", "Share the form to collect answers.", &[copy, open, again]);
        let mut props = kit::paged("Search submissions", screen);
        props["isShowingDetail"] = json!(any);
        Page::new(format!("Submissions of {}", show(&form["name"])), kit::list(children, props))
    }
}

impl App for Youform {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "forms"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "forms" => {
                screen["details"] = json!(sdk::read_store(ctx, STORE).await.unwrap_or_default()["details"] == true);
                self.page("forms", screen).await
            }
            "submissions" => {
                self.page(&format!("forms/{}/submissions", enc(&id(&screen["form"]["slug"]))), screen).await?;
                if let Some(rows) = screen["rows"].as_array_mut() {
                    rows.sort_by_key(|row| Reverse(kit::when(text(row, "created_at"))));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "blocks" => Self::draw_blocks(screen, view),
            "submissions" => Self::draw_submissions(screen, view),
            _ => Self::draw_forms(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "toggle" {
            let details = screen["details"] != true;
            sdk::update_store(ctx, STORE, move |store| {
                *store = json!({"details": details});
                Ok(())
            })
            .await?;
            screen["details"] = json!(details);
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Youform { preferences: payload["preferences"].clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_follow_the_form_and_unknown_ones_stay() {
        let form = json!({"fields": {"blocks": [{"id": "b", "title": "", "question": "Имя"}, {"id": "a", "display_name": "Age"}]}});
        let submission = json!({"data": {"a": 7, "b": "Анна", "gone": ["x", "y"]}});
        assert_eq!(pairs(&form, &submission), [("Имя", "Анна"), ("Age", "7"), ("gone", "x, y")].map(|(q, a)| (q.to_owned(), a.to_owned())));
        assert!(pairs(&Value::Null, &json!({"data": null})).is_empty());
    }

    #[test]
    fn the_icon_tells_the_state() {
        let tint = |form: Value| form_icon(&form)["tintColor"].clone();
        assert_eq!(tint(json!({"published_at": "x"})), "green");
        assert_eq!(tint(json!({"published_at": "x", "close_by_submissions": 5})), "yellow");
        assert_eq!(tint(json!({})), "blue");
        assert_eq!(tint(json!({"published_at": "x", "closed": 1})), "red");
        assert_eq!(tint(json!({"deleted_at": "x"})), "red");
    }
}
