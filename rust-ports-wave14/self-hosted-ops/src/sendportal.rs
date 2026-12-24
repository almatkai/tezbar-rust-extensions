//! SendPortal: subscribers and templates of one workspace.
use crate::{
    api::{self, segment, Api},
    html_text,
    kit::{self, array, id, stamp, text, After, App, Fault, Page, Row, View},
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NAME: &str = "SendPortal";
/// Pages of tags read for the form.
const TAG_PAGES: u64 = 20;

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let base = api::address(text(preferences, "sendportal_url"), NAME)?;
    let key = api::key(preferences, "sendportal_api_key", NAME, "API key")?;
    Ok(Api::new(NAME, base, "Authorization", key))
}

struct SendPortal {
    api: Result<Api, Fault>,
    templates: bool,
}

/// The number of the page after this one.
fn next_page(answer: &Value) -> Option<u64> {
    if answer["links"]["next"].is_null() {
        return None;
    }
    answer["meta"]["current_page"].as_u64()?.checked_add(1)
}

fn rows_of(answer: &Value) -> Result<&[Value], Fault> {
    answer["data"].as_array().map(Vec::as_slice).ok_or_else(|| Fault {
        settings: true,
        ..Fault::titled("Unexpected Answer", "This does not look like the SendPortal API. Check the address in the settings.")
    })
}

fn full_name(subscriber: &Value) -> String {
    format!("{} {}", text(subscriber, "first_name"), text(subscriber, "last_name")).trim().to_owned()
}

/// What a template looks like as text. Its HTML can be long, so only this is kept.
fn readable(template: &Value) -> Value {
    let page = html_text::from_html(text(template, "content"));
    json!({
        "id": template["id"], "name": template["name"], "created_at": template["created_at"], "updated_at": template["updated_at"],
        "markdown": ui::bounded(&page.markdown, 10_000),
    })
}

/// A plausible address: something, one `@`, a domain. The server decides the rest.
fn is_email(raw: &str) -> bool {
    raw.split_once('@').is_some_and(|(name, domain)| {
        !name.is_empty() && !domain.is_empty() && !domain.contains('@') && !raw.contains(char::is_whitespace)
    })
}

impl SendPortal {
    fn kind(&self) -> &'static str {
        if self.templates { "templates" } else { "subscribers" }
    }

    fn row(&self, row: &Value, view: &mut View) -> Value {
        let key = id(&row["id"]);
        let title = text(row, if self.templates { "name" } else { "email" });
        let route = segment(&key);
        let page = if self.templates { format!("templates/{route}/edit") } else { format!("subscribers/{route}") };
        let address = self.api.as_ref().map(|api| api.page(&page)).unwrap_or_default();
        let mut actions = vec![view.action("Open in SendPortal", "open", address)];
        if !self.templates {
            actions.push(kit::copy(view, "Copy Email", title, "Email copied"));
        }
        actions.push(self.create(view));
        actions.push(kit::danger(view, if self.templates { "Delete Template" } else { "Delete Subscriber" }, "delete", json!({"id": key, "title": title})));
        actions.push(kit::refresh(view));
        if self.templates {
            let mut item = Row { id: &key, title, icon: kit::icon("document-16", "primaryText"), actions, ..Row::default() }.build();
            let markdown = text(row, "markdown");
            kit::aside(&mut item, if markdown.is_empty() { "This template has no text." } else { markdown },
                &[("Created", stamp(text(row, "created_at"))), ("Updated", stamp(text(row, "updated_at")))]);
            return item;
        }
        let (state, colour) = if row["unsubscribed_at"].is_null() { ("Subscribed", "green") } else { ("Unsubscribed", "red") };
        Row {
            id: &key,
            title,
            subtitle: &full_name(row),
            icon: kit::icon("person-16", "primaryText"),
            accessories: vec![kit::tag(state, colour), kit::note(stamp(text(row, "created_at")))],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn create(&self, view: &mut View) -> String {
        view.action(if self.templates { "New Template" } else { "New Subscriber" }, "push", json!({"form": true}))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        if self.templates {
            let fields = vec![
                kit::field("TextField", "name", "Template Name", screen, json!(""), json!({"required": true})),
                kit::field("TextArea", "content", "Content", screen, json!(""), json!({"required": true, "placeholder": "<p>Hello</p>{{content}}"})),
            ];
            let submit = view.submit("Save Template", "save", Value::Null);
            return Page::new("New Template", kit::form(fields, vec![submit]));
        }
        let mut fields = vec![
            kit::field("TextField", "email", "Email", screen, json!(""), json!({"required": true})),
            kit::field("TextField", "first_name", "First Name", screen, json!(""), json!({})),
            kit::field("TextField", "last_name", "Last Name", screen, json!(""), json!({})),
        ];
        // The app shows the value of a chosen tag, so the name is the value.
        let tags: Vec<Value> = array(&screen["tags"]).iter().map(|t| json!([t["name"], t["name"]])).collect();
        if !tags.is_empty() {
            fields.push(kit::field("TagPicker", "tags", "Tags", screen, json!([]), json!({"options": tags})));
        }
        fields.push(kit::field("Checkbox", "subscribed", "Status", screen, json!(true), json!({"label": "Subscribed"})));
        let submit = view.submit("Save Subscriber", "save", Value::Null);
        Page::new("New Subscriber", kit::form(fields, vec![submit]))
    }
}

impl App for SendPortal {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        if screen["form"] == true {
            if self.templates {
                return Ok(());
            }
            let (mut tags, mut page) = (vec![], Some(1));
            while let Some(number) = page.filter(|n| *n <= TAG_PAGES) {
                let answer = api.get(&format!("api/v1/tags?page={number}")).await?;
                tags.extend(rows_of(&answer)?.iter().map(|t| json!({"id": t["id"], "name": t["name"]})));
                page = next_page(&answer);
            }
            screen["tags"] = Value::Array(tags);
            return Ok(());
        }
        let page = if screen["appending"] == true { screen["next"].as_u64().unwrap_or(1) } else { 1 };
        let request = api.request(Method::GET, &format!("api/v1/{}?page={page}", self.kind())).limit(16 * 1024 * 1024);
        let answer = api.read(request).await?;
        let rows = rows_of(&answer)?;
        let rows = if self.templates { rows.iter().map(readable).collect() } else { rows.to_vec() };
        kit::collect(screen, rows);
        let next = next_page(&answer);
        screen["next"] = json!(next);
        screen["more"] = json!(next.is_some());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["form"] == true {
            return self.form(screen, view);
        }
        let filter = Some(text(screen, "filter")).filter(|f| !f.is_empty()).unwrap_or("all");
        let wanted = array(&screen["rows"]).iter().filter(|row| match filter {
            "subscribed" => row["unsubscribed_at"].is_null(),
            "unsubscribed" => !row["unsubscribed_at"].is_null(),
            _ => true,
        });
        let window = kit::window(screen, wanted, |r| format!("{} {} {}", text(r, "email"), text(r, "name"), full_name(r)));
        let rows: Vec<Value> = window.rows.iter().map(|row| self.row(row, view)).collect();
        let (title, search) = if self.templates { ("Templates", "Search templates") } else { ("Subscribers", "Search subscribers") };
        let mut extra = json!({"isShowingDetail": self.templates && !rows.is_empty()});
        if !self.templates {
            extra["searchBarAccessory"] = kit::choice(view, "Filter", "filter", filter, "set",
                &[("all", "All"), ("subscribed", "Subscribed"), ("unsubscribed", "Unsubscribed")]);
        }
        let more = screen["more"] == true;
        let children = if window.is_empty() {
            let mut ids = vec![self.create(view), kit::refresh(view)];
            if more {
                ids.insert(0, view.action("Look Further", "more", Value::Null));
            }
            let message = if more { "Only the rows loaded so far were searched. Look Further loads more." } else { "Add the first one here or in SendPortal." };
            vec![if more { ui::empty("List.EmptyView", "Nothing Found Yet", message, &ids) } else { window.nothing("Nothing Here", message, &ids) }]
        } else {
            let heading = if more { format!("{title} (more below)") } else { title.to_owned() };
            vec![kit::section(&heading, window.total, rows)]
        };
        Page::new(title, window.list(search, children, extra))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let form = &payload["formValues"];
        let value = |name: &str| text(form, name).trim();
        match verb {
            "more" => {
                screen["appending"] = json!(true);
                self.load(ctx, screen).await?;
                Ok(After::Redraw)
            }
            "delete" => {
                let title = text(&data, "title");
                let message = if self.templates { "This cannot be undone." } else { "The subscriber and their history are removed for good." };
                if !kit::confirm(ctx, &format!("Delete {title}?"), message, "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &format!("api/v1/{}/{}", self.kind(), segment(text(&data, "id"))), None).await?;
                Ok(After::Changed(format!("Deleted {title}"), String::new()))
            }
            "save" => {
                let (body, title) = if self.templates {
                    let (name, content) = (value("name"), text(form, "content"));
                    let mut errors = vec![];
                    if name.is_empty() {
                        errors.push(("name", "Enter a name".to_owned()));
                    }
                    if content.trim().is_empty() {
                        errors.push(("content", "Enter the content".to_owned()));
                    }
                    if !errors.is_empty() {
                        return Err(kit::invalid(screen, payload, &errors));
                    }
                    (json!({"name": name, "content": content}), name)
                } else {
                    let email = value("email");
                    if !is_email(email) {
                        return Err(kit::invalid(screen, payload, &[("email", "Enter an email address".into())]));
                    }
                    let chosen = array(&form["tags"]);
                    let tags: Vec<&Value> = array(&screen["tags"]).iter().filter(|t| chosen.contains(&t["name"])).map(|t| &t["id"]).collect();
                    let mut body = json!({"email": email, "first_name": value("first_name"), "last_name": value("last_name"), "tags": tags});
                    if form["subscribed"] == false {
                        body["unsubscribed_at"] = json!(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
                    }
                    (body, email)
                };
                kit::typed(screen, payload);
                api.write(Method::POST, &format!("api/v1/{}", self.kind()), Some(body)).await?;
                Ok(After::Done(format!("Created {title}"), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = SendPortal { api: connect(&payload["preferences"]), templates: command == "templates" };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_follows_the_server() {
        assert_eq!(next_page(&json!({"links": {"next": "https://x/?page=3"}, "meta": {"current_page": 2}})), Some(3));
        assert_eq!(next_page(&json!({"links": {"next": null}, "meta": {"current_page": 2}})), None);
        assert_eq!(next_page(&json!([])), None);
        assert!(rows_of(&json!({"message": "x"})).is_err());
    }

    #[test]
    fn templates_become_short_text() {
        let shown = readable(&json!({"id": 1, "name": "n", "content": format!("<h1>Привет</h1><script>evil()</script><p>{}</p>", "д".repeat(20_000))}));
        assert!(text(&shown, "markdown").contains("Привет") && !shown.to_string().contains("evil"));
        assert!(text(&shown, "markdown").len() <= 10_000);
        assert_eq!(text(&readable(&json!({"content": null})), "markdown"), "");
    }

    #[test]
    fn names_and_addresses() {
        assert_eq!(full_name(&json!({"first_name": null, "last_name": "Ли"})), "Ли");
        assert!(is_email("a+b@пример.рф"));
        for bad in ["", "a", "@b", "a@", "a@b@c", "a b@c.d"] {
            assert!(!is_email(bad), "{bad}");
        }
    }
}
