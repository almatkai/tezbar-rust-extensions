//! The test information of an app: what Apple's reviewers and the testers are told.
use super::{api::Apple, builds::partly, testers::valid_email};
use crate::kit::{self, field, given, id, text, After, Fault, Page, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_port_kit::web;

/// The three records behind the form: path, type and their fields.
const PARTS: [(&str, &str, &[&str]); 3] = [
    ("/betaAppLocalizations", "betaAppLocalizations", &["description", "feedbackEmail", "marketingUrl", "privacyPolicyUrl"]),
    ("/betaAppReviewDetails", "betaAppReviewDetails", &["contactFirstName", "contactLastName", "contactPhone", "contactEmail", "demoAccountRequired", "demoAccountName", "demoAccountPassword", "notes"]),
    ("/betaLicenseAgreements", "betaLicenseAgreements", &["agreementText"]),
];

pub async fn load(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let app = text(&screen["app"], "id").to_owned();
    let query = [("filter[app]", app.as_str()), ("limit", "40")];
    let (texts, review, license) = tokio::join!(apple.get(PARTS[0].0, &query), apple.get(PARTS[1].0, &query), apple.get(PARTS[2].0, &query));
    let mut records = vec![];
    for (found, (_, _, names)) in [texts?, review?, license?].into_iter().zip(PARTS) {
        let row = found.data.into_iter().next().unwrap_or_default();
        let mut fields: serde_json::Map<String, Value> = names.iter().map(|name| ((*name).to_owned(), row["attributes"][*name].clone())).collect();
        // The password is not shown. Whether there is one decides if a new one must be typed.
        let password = fields.remove("demoAccountPassword").is_some_and(|value| value.as_str().is_some_and(|word| !word.is_empty()));
        records.push(json!({"id": id(&row["id"]), "locale": row["attributes"]["locale"], "fields": fields, "password": password}));
    }
    screen["records"] = json!(records);
    Ok(())
}

fn now<'a>(screen: &'a Value, name: &str) -> &'a Value {
    let index = PARTS.iter().position(|(_, _, names)| names.contains(&name)).unwrap_or(0);
    &screen["records"][index]["fields"][name]
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let of = |kind: &str, name: &str, title: &str, extra: Value| {
        let value = now(screen, name);
        field(kind, name, title, screen, if value.is_null() { json!("") } else { value.clone() }, extra)
    };
    let mut fields = vec![];
    let language = text(&screen["records"][0], "locale");
    if !language.is_empty() {
        fields.push(kit::describe("For Testers", &format!("The texts below are those for {language}.")));
    }
    fields.push(of("TextArea", "description", "Beta App Description", json!({})));
    fields.push(of("TextField", "feedbackEmail", "Feedback Email", json!({})));
    fields.push(of("TextField", "marketingUrl", "Marketing URL", json!({"placeholder": "https://"})));
    fields.push(of("TextField", "privacyPolicyUrl", "Privacy Policy URL", json!({"placeholder": "https://"})));
    fields.push(kit::describe("For Beta Review", "Apple's reviewers use this to reach you and to sign in to the app."));
    fields.push(of("TextField", "contactFirstName", "First Name", json!({})));
    fields.push(of("TextField", "contactLastName", "Last Name", json!({})));
    fields.push(of("TextField", "contactPhone", "Phone", json!({"placeholder": "+44 844 209 0611"})));
    fields.push(of("TextField", "contactEmail", "Email", json!({})));
    let needed = screen["sign_in"].as_bool().unwrap_or(now(screen, "demoAccountRequired") == true);
    let pick = view.callback("sign-in", Value::Null);
    fields.push(field("Checkbox", "demoAccountRequired", "Sign-In", screen, json!(needed), json!({"value": needed, "actionId": pick, "label": "Reviewers have to sign in"})));
    if needed {
        fields.push(of("TextField", "demoAccountName", "User Name", json!({})));
        let info = if screen["records"][1]["password"] == true { "A password is saved. Leave this empty to keep it." } else { "" };
        fields.push(kit::field("PasswordField", "demoAccountPassword", "Password", &json!({"errors": screen["errors"]}), json!(""), json!({"info": info})));
    }
    fields.push(of("TextArea", "notes", "Review Notes", json!({})));
    fields.push(of("TextArea", "agreementText", "License Agreement", json!({"info": "Without a text, Apple's standard agreement applies."})));
    let ids = vec![view.submit("Save Test Information", "save-info", Value::Null), kit::refresh(view)];
    Page::new(format!("Test Information: {}", text(&screen["app"], "name")), kit::form(fields, ids))
}

fn check(payload: &Value, needed: bool, has_password: bool) -> Vec<(&'static str, String)> {
    let mut errors = vec![];
    for name in ["feedbackEmail", "contactEmail"] {
        let value = given(payload, name);
        if !value.is_empty() && !valid_email(value) {
            errors.push((name, "This is not an email address".to_owned()));
        }
    }
    for name in ["marketingUrl", "privacyPolicyUrl"] {
        let value = given(payload, name);
        if !value.is_empty() && web::safe_link(value).is_none() {
            errors.push((name, "Enter a full address that starts with https://".to_owned()));
        }
    }
    if needed && given(payload, "demoAccountName").is_empty() {
        errors.push(("demoAccountName", "Reviewers need a user name to sign in".to_owned()));
    }
    if needed && !has_password && given(payload, "demoAccountPassword").is_empty() {
        errors.push(("demoAccountPassword", "Reviewers need a password to sign in".to_owned()));
    }
    errors
}

/// The fields of one record that differ from what is saved.
fn changes(payload: &Value, saved: &Value, names: &[&str]) -> serde_json::Map<String, Value> {
    let mut changes = serde_json::Map::new();
    for name in names {
        let typed = &payload["formValues"][*name];
        if typed.is_null() {
            continue;
        }
        match *name {
            "demoAccountRequired" => {
                if *typed != saved["fields"][*name] && !(saved["fields"][*name].is_null() && *typed == false) {
                    changes.insert((*name).to_owned(), typed.clone());
                }
            }
            "demoAccountPassword" => {
                if typed.as_str().is_some_and(|word| !word.is_empty()) {
                    changes.insert((*name).to_owned(), typed.clone());
                }
            }
            _ => {
                let value = given(payload, name);
                if value != text(&saved["fields"], name).trim() {
                    changes.insert((*name).to_owned(), if value.is_empty() { Value::Null } else { json!(value) });
                }
            }
        }
    }
    changes
}

pub async fn save(apple: &Apple, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let needed = kit::ticked(payload, "demoAccountRequired");
    let errors = check(payload, needed, screen["records"][1]["password"] == true);
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let mut done = vec![];
    for (index, (path, kind, names)) in PARTS.into_iter().enumerate() {
        let saved = screen["records"][index].clone();
        let changes = changes(payload, &saved, names);
        if changes.is_empty() {
            continue;
        }
        let what = ["the texts for testers", "the review details", "the license agreement"][index];
        let number = text(&saved, "id");
        let result = if number.is_empty() {
            Err(Fault::titled("Nothing to Change", format!("App Store Connect has no record for {what} of this app yet. Fill it in on the web once.")))
        } else {
            apple.send(Method::PATCH, &format!("{path}/{number}"), json!({"data": {"type": kind, "id": number, "attributes": changes}})).await
        };
        if let Err(fault) = result {
            return partly(&done, fault);
        }
        for (name, value) in changes {
            if name == "demoAccountPassword" {
                screen["records"][index]["password"] = json!(true);
            } else {
                screen["records"][index]["fields"][name] = value;
            }
        }
        done.push(format!("saved {what}"));
    }
    if done.is_empty() {
        return Ok(After::Said("Nothing to Change".into(), String::new()));
    }
    kit::done("Saved the Test Information", done.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_are_sent() {
        let saved = json!({"fields": {"contactEmail": "a@a.example", "notes": null, "demoAccountRequired": null, "demoAccountName": "u"}});
        let names = PARTS[1].2;
        let form = |values: Value| json!({"formValues": values});
        assert!(changes(&form(json!({"contactEmail": "a@a.example ", "notes": "", "demoAccountRequired": false, "demoAccountPassword": ""})), &saved, names).is_empty());
        let sent = changes(&form(json!({"contactEmail": "", "notes": "Привет", "demoAccountRequired": true, "demoAccountPassword": " p "})), &saved, names);
        assert_eq!(json!(sent), json!({"contactEmail": null, "notes": "Привет", "demoAccountRequired": true, "demoAccountPassword": " p "}));
    }

    #[test]
    fn the_form_is_checked() {
        let wrong = |values: Value, needed: bool, password: bool| check(&json!({"formValues": values}), needed, password).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(wrong(json!({"feedbackEmail": "x", "marketingUrl": "a.example"}), true, false), ["feedbackEmail", "marketingUrl", "demoAccountName", "demoAccountPassword"]);
        assert!(wrong(json!({"demoAccountName": "u"}), true, true).is_empty() && wrong(json!({}), false, false).is_empty());
    }
}
