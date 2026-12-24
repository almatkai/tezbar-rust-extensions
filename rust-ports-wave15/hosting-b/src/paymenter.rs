//! Paymenter: the invoices, tickets and users of a hosting business.
use crate::kit::{self, array, copy, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Body;

/// Pages of a hundred rows that are read at most.
const PAGES: usize = 20;

struct Paymenter {
    preferences: Value,
    command: String,
}

fn color(status: &str) -> &'static str {
    match status {
        "open" | "paid" => "green",
        "closed" | "cancelled" => "red",
        "replied" => "blue",
        "pending" => "orange",
        _ => "secondary",
    }
}

fn full_name(user: &Value) -> String {
    format!("{} {}", show(&user["first_name"]), show(&user["last_name"])).trim().to_owned()
}

fn check_user(form: &Value) -> Vec<(&'static str, String)> {
    let mut errors = vec![];
    for (field, label) in [("first_name", "first name"), ("last_name", "last name")] {
        if text(form, field).trim().is_empty() {
            errors.push((field, format!("Enter a {label}")));
        }
    }
    let email = text(form, "email").trim();
    if !email.contains('@') || email.contains(char::is_whitespace) {
        errors.push(("email", "Enter an email address".into()));
    }
    if text(form, "password").chars().count() < 8 {
        errors.push(("password", "Use at least 8 characters".into()));
    }
    errors
}

impl Paymenter {
    fn api(&self) -> Result<Api, Fault> {
        let base = kit::server(&self.preferences, "paymenter_url", "Paymenter address")?;
        let key = kit::setting(&self.preferences, "api_key", "Paymenter API key", None)?;
        Ok(Api { base, authorization: format!("Bearer {key}"), own: true })
    }

    /// The first actions of a row: its page in the browser, and its text to copy.
    fn actions(&self, view: &mut View, path: &str, (title, value): (&str, &str), common: &[String]) -> Vec<String> {
        let mut actions = vec![];
        if let Ok(api) = self.api() {
            actions.push(view.action("Open in Paymenter", "open", format!("{}/admin/{path}", api.base)));
            kit::key(view, "o");
        }
        actions.push(copy(view, title, value, "Copied"));
        actions.extend_from_slice(common);
        actions
    }

    fn row(&self, entry: &Value, view: &mut View, common: &[String]) -> Value {
        let (id, data) = (kit::id(&entry["id"]), &entry["attributes"]);
        let safe = kit::part(&id).unwrap_or_default();
        let created = kit::stamp(text(data, "created_at"));
        let status = text(data, "status");
        let state = tag(kit::words(status), color(status));
        match self.command.as_str() {
            "invoices" => {
                let actions = self.actions(view, &format!("invoice/invoices/{safe}/edit"), ("Copy Invoice Number", &id), common);
                let due = kit::stamp(text(data, "due_at"));
                let due = if due.is_empty() { due } else { format!("Due {due}") };
                let (title, currency) = (format!("Invoice {id}"), show(&data["currency_code"]));
                Row { id: &id, title: &title, subtitle: &currency, icon: icon("receipt", "blue"), accessories: vec![note(due), state], actions, ..Row::default() }.build()
            }
            "tickets" => {
                let subject = text(data, "subject");
                // The list of tickets is the one address that every version has.
                let actions = self.actions(view, "tickets", ("Copy Subject", subject), common);
                let accessories = vec![note(show(&data["department"])), note(kit::words(text(data, "priority"))), state];
                Row { id: &id, title: subject, subtitle: &created, icon: icon("headphones", "blue"), accessories, actions, ..Row::default() }.build()
            }
            _ => {
                let email = text(data, "email");
                let actions = self.actions(view, &format!("users/{safe}/edit"), ("Copy Email Address", email), common);
                Row { id: &id, title: email, subtitle: &full_name(data), icon: icon("person", "blue"), accessories: vec![note(created)], actions, ..Row::default() }.build()
            }
        }
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let field = |kind: &str, id: &str, title: &str| kit::field(kind, id, title, screen, json!(""), json!({"required": true}));
        let fields = vec![
            field("TextField", "first_name", "First Name"),
            field("TextField", "last_name", "Last Name"),
            field("TextField", "email", "Email"),
            field("PasswordField", "password", "Password"),
        ];
        let actions = vec![view.submit("Create User", "create", Value::Null)];
        Page::new("New User", kit::form(fields, actions))
    }
}

impl App for Paymenter {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "list"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "name") == "form" {
            return Ok(());
        }
        let (rows, cut) = self.api()?.pages(&format!("/api/v1/admin/{}", self.command), "per_page=100", PAGES).await?;
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "form" {
            return Self::draw_form(screen, view);
        }
        let mut common = vec![];
        if self.command == "users" {
            common.push(view.action("New User", "push", json!({"name": "form"})));
            kit::key(view, "n");
        }
        common.push(refresh(view));
        let window = kit::window(screen, array(&screen["rows"]), |e| {
            let data = &e["attributes"];
            let shown = ["subject", "status", "priority", "department", "currency_code", "email", "first_name", "last_name"];
            format!("{} {}", kit::id(&e["id"]), shown.map(|name| show(&data[name])).join(" "))
        });
        let mut rows: Vec<Value> = window.rows.iter().map(|e| self.row(e, view, &common)).collect();
        let title = kit::words(&self.command);
        if rows.is_empty() {
            rows.push(window.nothing(&format!("No {title}"), "There is nothing here yet.", &common));
        }
        Page::new(title, window.list(&format!("Search {}", self.command), rows, json!({})))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create" {
            return Ok(After::Redraw);
        }
        let form = &payload["formValues"];
        let errors = check_user(form);
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let email = text(form, "email").trim();
        let user = json!({
            "first_name": text(form, "first_name").trim(), "last_name": text(form, "last_name").trim(),
            "email": email, "password": text(form, "password"),
        });
        self.api()?.write(Method::POST, "/api/v1/admin/users", Body::Json(user)).await?;
        Ok(After::Done("User Created".into(), email.into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Paymenter { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_user_needs_everything() {
        let good = json!({"first_name": "Анна", "last_name": "Q", "email": "a@b.c", "password": "пароль78"});
        assert!(check_user(&good).is_empty());
        assert_eq!(check_user(&json!({})).len(), 4);
        for (field, value) in [("password", "short"), ("email", "nobody"), ("email", "a @b"), ("last_name", " ")] {
            let mut form = good.clone();
            form[field] = json!(value);
            assert_eq!(check_user(&form).first().map(|e| e.0), Some(field));
        }
    }

    #[test]
    fn names_may_be_missing() {
        assert_eq!(full_name(&json!({"first_name": null, "last_name": "Ли"})), "Ли");
        assert_eq!(full_name(&Value::Null), "");
    }
}
