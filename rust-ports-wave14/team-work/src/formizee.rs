//! Formizee: forms (endpoints), submissions and API keys.
use crate::kit::{self, array, aside, field, icon, id, note, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const EXPIRIES: [(&str, &str); 8] = [
    ("1-day", "1 Day"),
    ("7-days", "7 Days"),
    ("30-days", "30 Days"),
    ("60-days", "60 Days"),
    ("90-days", "90 Days"),
    ("180-days", "180 Days"),
    ("1-year", "1 Year"),
    ("never", "Never"),
];

struct Formizee {
    preferences: Value,
    command: String,
}

fn length_error(what: &str, value: &str) -> Option<String> {
    (!(4..=64).contains(&value.chars().count())).then(|| format!("The {what} must have 4 to 64 characters"))
}

fn slug_error(slug: &str) -> Option<String> {
    let valid = slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-.".contains(c));
    length_error("slug", slug).or_else(|| (!valid).then(|| "Use only small letters a to z, digits, dots and dashes".into()))
}

fn emails(raw: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|s| !s.is_empty()).map(str::to_owned).collect();
    match list.iter().find(|address| !kit::is_email(address)) {
        Some(bad) => Err(format!("{} is not an email address", ui::clean_line(bad, 100))),
        None => Ok(list),
    }
}

impl Formizee {
    async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        let key = kit::setting(&self.preferences, "api_key", "API Key", "Create one in the settings of your Formizee workspace.")?;
        let request = || {
            let request = web::Request::new(method.clone(), format!("https://api.formizee.com/v1/{path}")).bearer(&key).header("Accept", "application/json");
            if body.is_null() { request } else { request.body(web::Body::Json(body.clone())) }
        };
        let reply = if method == Method::GET { kit::read(request).await? } else { kit::write(request()).await? };
        kit::answer(reply, &[&key])
    }

    /// Asks, deletes once and shows the list again.
    async fn delete(&self, ctx: &ExtensionContext, kind: &str, data: &Value, path: String) -> Result<After, Fault> {
        let name = text(data, "name");
        let lost = if kind == "Form" { "Its submissions are lost too. This cannot be undone." } else { "This cannot be undone." };
        if !kit::confirm(ctx, &format!("Delete {} “{name}”?", kind.to_lowercase()), lost, "Delete Permanently").await? {
            return Ok(After::Stay);
        }
        self.call(Method::DELETE, &path, Value::Null).await?;
        Ok(After::Changed(format!("{kind} Deleted"), name.to_owned()))
    }

    fn draw_forms(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let new = view.action("Create New Form", "push", json!({"name": "new-form"}));
        kit::key(view, "n");
        let children = array(&screen["rows"])
            .iter()
            .map(|form| {
                let target = json!({"id": id(&form["id"]), "name": show(&form["name"])});
                let actions = vec![
                    view.action("Submissions", "push", json!({"name": "submissions", "form": target.clone()})),
                    new.clone(),
                    again.clone(),
                    kit::danger(view, "Delete Form", "delete-form", target),
                ];
                Row {
                    id: &format!("form-{}", id(&form["id"])),
                    title: text(form, "name"),
                    subtitle: text(form, "slug"),
                    icon: icon("document", kit::tint(text(form, "color"))),
                    accessories: vec![tag(if form["isEnabled"] == false { "Disabled" } else { "" }, "SecondaryText")],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Forms", "Create your first form.", &[new, again]);
        Page::new("Forms", kit::list(children, json!({"searchBarPlaceholder": "Search forms"})))
    }

    fn draw_keys(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let new = view.action("New Key", "push", json!({"name": "new-key"}));
        kit::key(view, "n");
        let children = array(&screen["rows"])
            .iter()
            .map(|key| {
                let when = |name: &str, empty: &str| {
                    let at = kit::stamp(text(key, name));
                    if at.is_empty() { empty.to_owned() } else { at }
                };
                let target = json!({"id": id(&key["id"]), "name": show(&key["name"])});
                Row {
                    id: &format!("key-{}", id(&key["id"])),
                    title: text(key, "name"),
                    icon: icon("key", "SecondaryText"),
                    accessories: vec![note(format!("Last access: {}", when("lastAccess", "never"))), note(format!("Expires: {}", when("expiresAt", "never")))],
                    actions: vec![new.clone(), again.clone(), kit::danger(view, "Delete Key", "delete-key", target)],
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Keys", "Create an API key for another program.", &[new, again]);
        Page::new("API Keys", kit::list(children, json!({"searchBarPlaceholder": "Search keys"})))
    }

    fn draw_submissions(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children = vec![];
        for row in array(&screen["rows"]) {
            let key = id(&row["id"]);
            let pairs: Vec<(String, String)> = row["data"].as_object().into_iter().flatten().map(|(name, value)| (name.clone(), kit::readable(value))).collect();
            let content = if pairs.is_empty() { kit::prose(&kit::readable(&row["data"])) } else { kit::answers(&pairs) };
            let actions = vec![again.clone(), kit::danger(view, "Delete Submission", "delete-submission", json!({"id": key, "name": key}))];
            let mut item = Row {
                id: &format!("submission-{key}"),
                title: &key,
                icon: icon("text", "SecondaryText"),
                accessories: vec![tag(if row["isRead"] == false { "New" } else { "" }, "blue"), tag(if row["isSpam"] == true { "Spam" } else { "" }, "red")],
                keywords: pairs.iter().take(20).map(|(_, answer)| kit::short(answer)).collect(),
                actions,
                ..Row::default()
            }
            .build();
            aside(&mut item, &content, &[("Read", show(&row["isRead"])), ("Spam", show(&row["isSpam"])), ("Location", show(&row["location"]))]);
            children.push(item);
        }
        let any = !children.is_empty();
        let docs = view.action("See Docs", "open", "https://docs.formizee.com/");
        let children = kit::rows_or(children, "No Submissions Yet", "The documentation explains how to connect a form.", &[docs, again]);
        let mut props = kit::paged("Search submissions", screen);
        props["isShowingDetail"] = json!(any);
        Page::new(format!("Submissions of {}", show(&screen["form"]["name"])), kit::list(children, props))
    }

    async fn create_form(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let values = &payload["formValues"];
        let (name, slug) = (text(values, "name").trim(), text(values, "slug").trim());
        let targets = emails(text(values, "targetEmails"));
        let errors: Vec<(&str, String)> =
            [("name", length_error("name", name)), ("slug", slug_error(slug)), ("targetEmails", targets.as_ref().err().cloned())]
                .into_iter()
                .filter_map(|(field, error)| Some((field, error?)))
                .collect();
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let body = json!({"name": name, "slug": slug, "targetEmails": targets.unwrap_or_default()});
        self.call(Method::POST, "endpoint", body).await?;
        Ok(After::Done("Form Created".into(), name.to_owned()))
    }

    async fn create_key(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let values = &payload["formValues"];
        let (name, expires) = (text(values, "name").trim(), text(values, "expiresAt"));
        if let Some(error) = length_error("name", name) {
            return Err(kit::invalid(screen, payload, &[("name", error)]));
        }
        if !EXPIRIES.iter().any(|(value, _)| *value == expires) {
            return Err(kit::invalid(screen, payload, &[("expiresAt", "Choose when the key expires".into())]));
        }
        self.call(Method::POST, "key", json!({"name": name, "expiresAt": expires})).await?;
        Ok(After::Done("Key Created".into(), "Formizee does not send the key itself to this extension".into()))
    }
}

impl App for Formizee {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "search-forms" => screen["rows"] = kit::listed(&self.call(Method::GET, "endpoints", Value::Null).await?, "/endpoints")?.into(),
            "search-keys" => screen["rows"] = kit::listed(&self.call(Method::GET, "keys", Value::Null).await?, "/keys")?.into(),
            "submissions" => {
                let page = kit::page_number(screen);
                let path = format!("submissions/{}?page={page}", enc(text(&screen["form"], "id")));
                let body = self.call(Method::GET, &path, Value::Null).await?;
                let rows = kit::listed(&body, "/submissions")?;
                let more = !rows.is_empty() && page < body["_metadata"]["totalPages"].as_u64().unwrap_or(1);
                screen["more"] = if more { json!(page + 1) } else { Value::Null };
                kit::collect(screen, rows);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "submissions" => Self::draw_submissions(screen, view),
            "search-keys" => Self::draw_keys(screen, view),
            "new-form" => {
                let save = view.submit("Create Form", "create-form", Value::Null);
                let fields = vec![
                    field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Contact form", "required": true})),
                    field("TextField", "slug", "Slug", screen, json!(""), json!({"placeholder": "contact-form", "info": "The name of the form in addresses, unique in your workspace", "required": true})),
                    field("TextField", "targetEmails", "Target emails", screen, json!(""), json!({"placeholder": "anna@example.com, ben@example.com", "info": "Who gets an email for a new submission"})),
                ];
                Page::new("New Form", kit::form(fields, vec![save]))
            }
            "new-key" => {
                let save = view.submit("Create API Key", "create-key", Value::Null);
                let options: Vec<Value> = EXPIRIES.iter().map(|(value, title)| json!([value, title])).collect();
                let fields = vec![
                    field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Website", "required": true})),
                    field("Dropdown", "expiresAt", "Expires", screen, json!(EXPIRIES[0].0), json!({"options": options})),
                    kit::describe("Good to know", "The Formizee API does not return the text of a new key. If you need to copy a key, create it on the Formizee website."),
                ];
                Page::new("New Key", kit::form(fields, vec![save]))
            }
            _ => Self::draw_forms(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let target = enc(text(&data, "id"));
        match verb {
            "create-form" => self.create_form(payload, screen).await,
            "create-key" => self.create_key(payload, screen).await,
            "delete-form" => self.delete(ctx, "Form", &data, format!("endpoint/{target}")).await,
            "delete-key" => self.delete(ctx, "Key", &data, format!("key/{target}")).await,
            "delete-submission" => {
                let path = format!("submission/{}/{target}", enc(text(&screen["form"], "id")));
                self.delete(ctx, "Submission", &data, path).await
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Formizee { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_follow_the_rules_of_the_service() {
        assert_eq!(slug_error("contact-form.2"), None);
        for bad in ["abc", "Contact", "форма", "a b c d", &"a".repeat(65)] {
            assert!(slug_error(bad).is_some(), "{bad}");
        }
        assert_eq!(length_error("name", "Имя1"), None);
    }

    #[test]
    fn target_emails_are_split_and_checked() {
        assert_eq!(emails(" a@b.co, c@d.co;\ne@f.co ").unwrap(), ["a@b.co", "c@d.co", "e@f.co"]);
        assert_eq!(emails("").unwrap(), Vec::<String>::new());
        assert!(emails("a@b.co, nobody").unwrap_err().contains("nobody"));
    }
}
