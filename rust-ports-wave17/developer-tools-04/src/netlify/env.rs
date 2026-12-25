//! The environment variables of a site.
use super::api::{segment, Netlify};
use crate::kit::{self, array, field, given, id, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

const CONTEXTS: [(&str, &str); 4] = [("production", "Production"), ("deploy-preview", "Deploy Previews"), ("branch-deploy", "Branch Deploys"), ("dev", "Local Development")];
const SCOPES: [(&str, &str); 4] = [("builds", "Builds"), ("functions", "Functions"), ("runtime", "Runtime"), ("post-processing", "Post Processing")];

fn path(site: &Value, key: &str) -> String {
    let base = format!("/accounts/{}/env", segment(text(site, "account")));
    if key.is_empty() { base } else { format!("{base}/{}", segment(key)) }
}

/// The parts of a variable that can be changed here. A secret value never comes back.
fn variable(raw: &Value) -> Value {
    let values: Vec<Value> = array(&raw["values"]).iter().map(|one| json!({"context": one["context"], "context_parameter": one["context_parameter"], "value": one["value"]})).collect();
    json!({"key": text(raw, "key"), "scopes": kit::strings(&raw["scopes"]), "is_secret": raw["is_secret"] == true, "values": values, "updated": text(raw, "updated_at")})
}

/// All values are known, so they can be sent back unchanged.
fn editable(one: &Value) -> bool {
    one["is_secret"] != true && array(&one["values"]).iter().all(|value| value["value"].is_string())
}

pub async fn load(netlify: &Netlify, screen: &mut Value) -> Result<(), Fault> {
    let site = &screen["site"];
    let mut rows: Vec<Value> = array(&netlify.get(&path(site, ""), &[("site_id", text(site, "id"))]).await?).iter().map(variable).collect();
    rows.sort_by_key(|one| text(one, "key").to_lowercase());
    screen["rows"] = json!(rows);
    Ok(())
}

fn context_name(value: &Value) -> String {
    let context = text(value, "context");
    match text(value, "context_parameter") {
        "" if context == "all" => "All Contexts".into(),
        "" => CONTEXTS.iter().find(|(id, _)| *id == context).map_or_else(|| kit::title_case(context), |(_, title)| (*title).into()),
        parameter => format!("{}: {parameter}", kit::title_case(context)),
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let site = &screen["site"];
    let new = json!({"kind": "env-form", "site": site});
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |one| text(one, "key").to_owned());
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|one| {
            let key = text(one, "key");
            let mut ids = vec![];
            if editable(one) {
                ids.push(view.action("Edit Variable", "push", json!({"kind": "env-form", "site": site, "variable": one})));
            }
            ids.push(kit::copy(view, "Copy Name", key, "Copied the name"));
            let values = array(&one["values"]);
            if let Some(value) = values.first().and_then(|value| value["value"].as_str()).filter(|_| values.len() == 1 && one["is_secret"] != true) {
                ids.push(kit::copy(view, "Copy Value", value, "Copied the value"));
            }
            ids.push(view.action("New Variable", "push", new.clone()));
            ids.push(view.action("Open in Netlify", "open", format!("{}/configuration/env#{}", text(site, "admin"), segment(key))));
            ids.push(kit::danger(view, "Delete Variable", "delete-env", json!(key)));
            ids.push(kit::refresh(view));
            let mut row = Row { id: key, title: key, subtitle: "", icon: if one["is_secret"] == true { kit::icon("key", "orange") } else { kit::icon("code", "blue") }, accessories: vec![tag(if one["is_secret"] == true { "Secret" } else { "" }, "orange")], actions: ids }.build();
            let names: Vec<(String, String)> = values
                .iter()
                .map(|value| (context_name(value), match value["value"].as_str() {
                    Some(_) if one["is_secret"] == true => "Hidden".to_owned(),
                    Some("") => "(empty)".to_owned(),
                    Some(value) => value.to_owned(),
                    None => "Hidden".to_owned(),
                }))
                .collect();
            let mut facts: Vec<(&str, String)> = names.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
            let scopes = kit::strings(&one["scopes"]);
            facts.push(("Scopes", SCOPES.iter().filter(|(id, _)| scopes.iter().any(|scope| scope == id)).map(|(_, title)| *title).collect::<Vec<_>>().join(", ")));
            facts.push(("Changed", kit::moment(text(one, "updated"), kit::MINUTE)));
            kit::aside(&mut row, "", &facts);
            row
        })
        .collect();
    if children.is_empty() {
        let ids = vec![view.action("New Variable", "push", new), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Environment Variables", "This site has no variables of its own.", &ids));
    }
    let mut root = kit::searchable(screen, "Search variables", hidden, children);
    root["props"]["isShowingDetail"] = json!(true);
    Page::new(format!("Environment: {}", text(site, "name")), root)
}

fn slot(context: &str, secret: bool) -> String {
    // Secret fields have ids of their own: their text is never kept.
    format!("{}{context}", if secret { "secret-" } else { "value-" })
}

fn find<'a>(one: &'a Value, context: &str) -> &'a Value {
    array(&one["values"]).iter().find(|value| value["context"] == context && value["context_parameter"].as_str().unwrap_or_default().is_empty()).map_or(&Value::Null, |value| &value["value"])
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let one = &screen["variable"];
    let new = one.is_null();
    let secret = screen["secret"] == true;
    let all = !find(one, "all").is_null();
    let each = secret || screen["each"].as_bool().unwrap_or(!new && !all);
    let mut fields = vec![];
    if new {
        fields.push(field("TextField", "key", "Name", screen, json!(""), json!({"required": true, "placeholder": "API_URL"})));
        let pick = view.callback("env-secret", Value::Null);
        fields.push(field("Checkbox", "is_secret", "Secret", screen, json!(secret), json!({"value": secret, "actionId": pick, "label": "Hide the value after saving", "info": "Nobody can read a secret value again, only replace it on the web."})));
    } else {
        fields.push(kit::describe("Name", text(one, "key")));
    }
    let scopes = kit::strings(&one["scopes"]);
    let options: Vec<Value> = SCOPES.iter().filter(|(id, _)| !secret || *id != "post-processing").map(|(id, title)| json!([id, title])).collect();
    let chosen: Vec<&Value> = options.iter().map(|option| &option[0]).filter(|id| scopes.is_empty() || scopes.iter().any(|scope| **id == scope.as_str())).collect();
    fields.push(field("TagPicker", if secret { "scopes-secret" } else { "scopes" }, "Scopes", screen, json!(chosen), json!({"options": options, "info": "A choice of scopes needs a paid plan."})));
    if !secret {
        let pick = view.callback("env-each", Value::Null);
        let value = if each { "each" } else { "all" };
        fields.push(field("Dropdown", "mode", "Values", screen, json!(value), json!({"value": value, "actionId": pick, "options": [["all", "The Same Everywhere"], ["each", "One per Deploy Context"]]})));
    }
    if each {
        for (context, title) in CONTEXTS {
            // Local development must stay readable, so a secret has no hidden value there.
            let kind = if secret && context != "dev" { "PasswordField" } else { "TextField" };
            let now = find(one, context).as_str().or(find(one, "all").as_str()).unwrap_or_default();
            let place = if secret { json!({"errors": screen["errors"]}) } else { screen.clone() };
            fields.push(kit::field(kind, &slot(context, secret), title, &place, json!(now), json!({})));
        }
        fields.push(kit::describe("Empty Values", "A context without a value does not get the variable, unless it had an empty value before."));
    } else {
        fields.push(field("TextField", &slot("all", false), "Value", screen, json!(find(one, "all").as_str().unwrap_or_default()), json!({})));
    }
    let ids = vec![view.submit(if new { "Create Variable" } else { "Save Variable" }, "save-env", Value::Null)];
    Page::new(if new { "New Variable" } else { "Edit Variable" }, kit::form(fields, ids))
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_') && key.len() <= 200
}

/// The values to send, and the names of contexts that lose their own value.
fn values(old: &Value, payload: &Value, each: bool, secret: bool) -> (Vec<Value>, Vec<String>) {
    let typed = |context: &str| payload["formValues"][slot(context, secret)].as_str().unwrap_or_default().to_owned();
    if !each {
        let lost = array(&old["values"]).iter().filter(|value| value["context"] != "all").map(context_name).collect();
        return (vec![json!({"context": "all", "value": typed("all")})], lost);
    }
    let mut new: Vec<Value> = CONTEXTS
        .iter()
        .map(|(context, _)| (*context, typed(context)))
        .filter(|(context, value)| !value.is_empty() || find(old, context) == "")
        .map(|(context, value)| json!({"context": context, "value": value}))
        .collect();
    // Values this form does not show, such as those of single branches, go back as they were.
    let shown = |value: &Value| value["context"] == "all" || (value["context_parameter"].as_str().unwrap_or_default().is_empty() && CONTEXTS.iter().any(|(context, _)| value["context"] == *context));
    new.extend(array(&old["values"]).iter().filter(|value| !shown(value)).map(|value| {
        let mut value = value.clone();
        if let Some(fields) = value.as_object_mut() {
            fields.retain(|_, field| !field.is_null());
        }
        value
    }));
    (new, vec![])
}

pub async fn save(netlify: &Netlify, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (site, old) = (screen["site"].clone(), screen["variable"].clone());
    let new = old.is_null();
    let secret = new && kit::ticked(payload, "is_secret");
    let key = if new { given(payload, "key").to_owned() } else { text(&old, "key").to_owned() };
    let each = secret || given(payload, "mode") == "each";
    let (values, lost) = values(&old, payload, each, secret);
    let scopes = kit::chosen(payload, if secret { "scopes-secret" } else { "scopes" });
    let mut errors = vec![];
    if !valid_key(&key) {
        errors.push(("key", "Use letters, digits and _ only, and do not begin with a digit".to_owned()));
    }
    if scopes.is_empty() {
        errors.push((if secret { "scopes-secret" } else { "scopes" }, "Choose at least one scope".into()));
    }
    let first = slot(CONTEXTS[0].0, secret);
    if values.is_empty() {
        errors.push((first.as_str(), "Enter a value for at least one context".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let mut body = json!({"key": key, "is_secret": secret, "values": values});
    // Free plans refuse a choice of scopes, also when it is the full one.
    let everything = SCOPES.len() - usize::from(secret);
    if scopes.len() < everything || secret {
        body["scopes"] = json!(scopes);
    }
    let query = [("site_id", text(&site, "id"))];
    if new {
        netlify.send(Method::POST, &path(&site, ""), &query, json!([body])).await?;
        return kit::done("Created the Variable", format!("{key} is used from the next deploy on"));
    }
    if !lost.is_empty() && !kit::confirm(ctx, &format!("Use one value for {key}?"), &format!("These contexts lose their own value: {}.", lost.join(", ")), "Use One Value").await? {
        return Ok(After::Stay);
    }
    // The whole variable is replaced: do not overwrite what somebody else changed meanwhile.
    let mut now = variable(&netlify.get(&path(&site, &key), &query).await?);
    let mut before = old.clone();
    (now["updated"], before["updated"]) = (Value::Null, Value::Null);
    if now != before {
        return Err(Fault::titled("Changed Elsewhere", "Somebody else changed this variable. Go back, refresh the list and edit it again."));
    }
    netlify.send(Method::PUT, &path(&site, &key), &query, body).await?;
    kit::done("Saved the Variable", format!("{key} is used from the next deploy on"))
}

pub async fn delete(netlify: &Netlify, ctx: &ExtensionContext, key: &Value, screen: &Value) -> Result<After, Fault> {
    let (site, key) = (&screen["site"], id(key));
    if !kit::confirm(ctx, &format!("Delete the variable {key}?"), "All its values are lost. Deploys built from now on do not have it. This cannot be undone.", "Delete Variable").await? {
        return Ok(After::Stay);
    }
    netlify.send(Method::DELETE, &path(site, &key), &[("site_id", text(site, "id"))], Value::Null).await?;
    kit::changed("Deleted the Variable", key)
}

pub fn choose(verb: &str, payload: &Value, screen: &mut Value) -> bool {
    let value = &payload["formValues"]["value"];
    match verb {
        "env-secret" => screen["secret"] = json!(value == true),
        "env-each" => screen["each"] = json!(value == "each"),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old() -> Value {
        json!({"values": [{"context": "production", "context_parameter": null, "value": "p"}, {"context": "dev", "context_parameter": null, "value": ""}, {"context": "branch", "context_parameter": "test", "value": "b"}]})
    }

    #[test]
    fn values_that_are_not_shown_are_kept() {
        let form = json!({"formValues": {"value-production": "п", "value-deploy-preview": "", "value-branch-deploy": "x", "value-dev": "", "value-all": "one"}});
        let (new, lost) = values(&old(), &form, true, false);
        assert_eq!(json!(new), json!([{"context": "production", "value": "п"}, {"context": "branch-deploy", "value": "x"}, {"context": "dev", "value": ""}, {"context": "branch", "context_parameter": "test", "value": "b"}]));
        assert!(lost.is_empty());
        let (new, lost) = values(&old(), &form, false, false);
        assert_eq!((json!(new), lost.len()), (json!([{"context": "all", "value": "one"}]), 3));
        assert!(values(&Value::Null, &json!({}), true, true).0.is_empty());
    }

    #[test]
    fn names_and_hidden_values() {
        assert!(valid_key("_A1") && !valid_key("1A") && !valid_key("") && !valid_key("A-B") && !valid_key("Я"));
        assert!(editable(&old()) && !editable(&json!({"values": [{"value": null}]})) && !editable(&json!({"is_secret": true, "values": []})));
    }
}
