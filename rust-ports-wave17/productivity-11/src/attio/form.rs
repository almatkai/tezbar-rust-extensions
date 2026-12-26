//! The form for a new record or for changing one, made from the attributes of its object.
//!
//! Values of kinds that the form cannot show, such as locations and lists of linked records, are
//! left alone: a change sends only the attributes that were changed.
use super::api::{self, Client};
use super::records;
use super::value;
use crate::kit::{self, array, text, After, Errors, Fault, Page, Row, View};
use crate::net::part;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tezbar_extension_sdk::ExtensionContext;

const PLAIN: [&str; 12] = ["text", "number", "currency", "checkbox", "date", "timestamp", "rating", "select", "status", "email-address", "phone-number", "domain"];

/// Whether the form can show an attribute.
fn usable(attribute: &Value, new: bool) -> bool {
    let kind = text(attribute, "type");
    let single = attribute["many"] != true;
    attribute["writable"] == true && (PLAIN.contains(&kind) || (matches!(kind, "personal-name" | "actor-reference") && (new || single)) || (kind == "record-reference" && single))
}

fn is_new(screen: &Value) -> bool {
    text(screen, "id").is_empty()
}

/// The attribute has to be filled in, and Attio does not do it.
fn needed(attribute: &Value) -> bool {
    attribute["required"] == true && attribute["default"] != true
}

pub async fn load(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    // A form that was emptied after saving starts anew.
    let round = json!(screen["round"].as_u64().unwrap_or(0));
    if screen["ready"] == round {
        return Ok(());
    }
    let client = Arc::new(Client::open(payload, api::CHANGE_RECORDS).await?);
    let slug = text(screen, "slug").to_owned();
    screen["object"] = records::find_object(&client, &slug).await?;
    let new = is_new(screen);
    let (all, members, objects) = tokio::join!(client.attributes(&slug), client.members(), client.objects());
    let (all, objects) = (all?, objects?);
    let mut fields: Vec<Value> = all.iter().filter(|one| usable(one, new)).cloned().collect();
    for field in fields.iter_mut().filter(|one| one["type"] == "record-reference") {
        let allowed = array(&field["allowed"]).to_vec();
        let into = objects.iter().filter(|one| allowed.is_empty() || allowed.contains(&one["id"]["object_id"])).map(|one| one["api_slug"].clone());
        field["into"] = into.collect();
    }
    let ask = |field: &Value| {
        let (client, object, slug, kind) = (client.clone(), slug.clone(), text(field, "slug").to_owned(), text(field, "type").to_owned());
        async move { client.choices(&object, &slug, &kind).await.map(|choices| (slug, json!(choices))) }
    };
    let lists = fields.iter().filter(|one| one["type"] == "select" || one["type"] == "status").map(ask).collect();
    let mut choices = Map::new();
    for list in kit::side_by_side(lists, 4).await {
        let (slug, list) = list.ok_or_else(Fault::unknown)??;
        choices.insert(slug, list);
    }
    let mut links = json!({});
    if !new {
        // The record as it is now, not as the list knew it.
        let record = client.record(&slug, text(screen, "id")).await?;
        for field in fields.iter().filter(|one| one["type"] == "record-reference") {
            let name = text(field, "slug");
            let link = &record["values"][name][0];
            let (object, id) = (text(link, "target_object"), text(link, "target_record_id"));
            if !id.is_empty() {
                let title = client.record(object, id).await.map_or_else(|_| value::short(id), |linked| value::title(&linked, object));
                links[name] = json!({"object": object, "id": id, "title": title});
            }
        }
        screen["record"] = record;
    }
    screen["links"] = links;
    screen["hidden"] = json!(all.len() - fields.len());
    screen["fields"] = json!(fields);
    screen["choices"] = Value::Object(choices);
    screen["mayName"] = json!(client.may(api::MEMBERS));
    screen["members"] = json!(members?);
    screen["ready"] = round;
    Ok(())
}

/// The choices of a dropdown. The empty one is always there, because the app would otherwise choose
/// the first for the user.
fn dropdown(field: &Value, screen: &Value, now: &str, choices: Vec<(String, String)>) -> Value {
    let mut options = kit::options(&[("", if needed(field) { "Choose…" } else { "—" })]);
    options.extend(choices);
    if !now.is_empty() && !options.iter().any(|(value, _)| value == now) {
        // An archived choice, or a member that is gone, which only has an id.
        options.push((now.into(), if field["type"] == "actor-reference" { value::short(now) } else { kit::line(now) }));
    }
    kit::field("Dropdown", text(field, "slug"), text(field, "title"), screen, json!(now), json!({"options": options}))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    if screen["kind"] == "pick" {
        return pick(screen, view);
    }
    let new = is_new(screen);
    let singular = text(&screen["object"], "singular");
    let submit = if new { format!("Create {singular}") } else { "Save Changes".into() };
    let mut actions = vec![view.submit(&submit, "save", Value::Null)];
    let mut fields = vec![];
    if let Some(title) = screen["last"]["title"].as_str() {
        fields.push(kit::describe("Created", title));
        actions.push(view.action("Open the Last One in Attio", "open", text(&screen["last"], "url")));
    }
    for field in array(&screen["fields"]) {
        let (slug, title) = (text(field, "slug"), text(field, "title"));
        let values = &screen["record"]["values"][slug];
        let now = value::typed(field, values);
        let hint = if needed(field) { "Required" } else { "" };
        match text(field, "type") {
            "personal-name" => {
                let name = &values[0];
                fields.push(kit::input(&format!("{slug}:first"), "First Name", screen, text(name, "first_name"), hint));
                fields.push(kit::input(&format!("{slug}:last"), "Last Name", screen, text(name, "last_name"), ""));
                if let Some(error) = screen["errors"][slug].as_str() {
                    fields.push(kit::describe("", error));
                }
            }
            "actor-reference" if screen["mayName"] != true => {
                fields.push(kit::describe(title, "Choosing a member needs the access user_management:read on your token."));
            }
            "actor-reference" => {
                let mut members: Vec<(String, String)> = screen["members"].as_object().into_iter().flatten().map(|(id, name)| (id.clone(), name.as_str().unwrap_or_default().to_owned())).collect();
                members.sort_by_key(|(_, name)| name.to_lowercase());
                fields.push(dropdown(field, screen, now.as_str().unwrap_or_default(), members));
            }
            "record-reference" => {
                let link = &screen["links"][slug];
                let shown = if link.is_object() { text(link, "title").to_owned() } else { format!("—{}", if hint.is_empty() { "" } else { " (required)" }) };
                fields.push(kit::describe(title, &shown));
                if let Some(error) = screen["errors"][slug].as_str() {
                    fields.push(kit::describe("", &format!("{title}: {error}")));
                }
                actions.push(view.submit(&format!("Choose {title}…"), "pick", json!({"slug": slug, "title": title, "into": field["into"]})));
                if link.is_object() {
                    actions.push(view.submit(&format!("Remove {title}"), "unlink", slug));
                }
            }
            "checkbox" => {
                let ticked = if new { field["ticked"] == true } else { now == true };
                fields.push(kit::field("Checkbox", slug, "", screen, json!(ticked), json!({"label": title})));
            }
            "date" => fields.push(kit::field("DatePicker", slug, title, screen, now, json!({"placeholder": "2026-03-05"}))),
            "timestamp" => fields.push(kit::field("DatePicker", slug, title, screen, now, json!({"placeholder": "2026-03-05 14:30"}))),
            "select" | "status" => {
                let choices = array(&screen["choices"][slug]).iter().filter_map(Value::as_str);
                if field["many"] == true {
                    let mut options: Vec<[&str; 2]> = choices.map(|choice| [choice, choice]).collect();
                    // An archived choice that the record has stays possible.
                    options.extend(array(&now).iter().filter_map(Value::as_str).filter(|one| !array(&screen["choices"][slug]).iter().any(|known| known == one)).map(|one| [one, one]));
                    fields.push(kit::field("TagPicker", slug, title, screen, now.clone(), json!({"options": options})));
                } else {
                    let choices = choices.map(|choice| (choice.to_owned(), kit::line(choice))).collect();
                    fields.push(dropdown(field, screen, now.as_str().unwrap_or_default(), choices));
                }
            }
            kind => {
                let currency = field["currency"].as_str().filter(|_| kind == "currency");
                let title = currency.map_or(title.to_owned(), |code| format!("{title} ({})", kit::line(code)));
                let many = if field["many"] == true { "Separate several with commas" } else { "" };
                let hint = [hint, many].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(". ");
                fields.push(kit::input(slug, &title, screen, now.as_str().unwrap_or_default(), &hint));
            }
        }
    }
    if !new && screen["hidden"].as_u64().unwrap_or(0) > 0 {
        fields.push(kit::describe("", "Open the record in Attio to see and change its other attributes."));
    }
    Page::new(if new { format!("New {singular}") } else { format!("Edit {singular}") }, kit::form(fields, actions))
}

/// The list in which a linked record is looked for.
fn pick(screen: &Value, view: &mut View) -> Page {
    let title = text(screen, "title");
    let mut rows = vec![];
    for hit in array(&screen["rows"]) {
        let mut links = screen["links"].clone();
        links[text(screen, "slug")] = json!({"object": hit["object"], "id": hit["id"], "title": hit["hit"]});
        let actions = vec![view.action("Choose", "choose", json!({"links": links})), kit::refresh(view)];
        rows.push(Row { id: text(hit, "id"), title: text(hit, "hit"), subtitle: text(hit, "object"), icon: records::icon(text(hit, "object")), actions, ..Row::default() }.build());
    }
    let empty = if text(screen, "query").trim().is_empty() { ("Find a Record", "Type a part of its name.") } else { ("No Matches", "Try another part of the name.") };
    let again = [kit::refresh(view)];
    Page::new(format!("Choose {title}"), kit::list(kit::rows_or(rows, empty.0, empty.1, &again), kit::searched("Search by name", screen, false)))
}

pub async fn load_pick(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let client = Client::open(payload, api::RECORDS).await?;
    let into: Vec<&str> = array(&screen["into"]).iter().filter_map(Value::as_str).collect();
    screen["rows"] = json!(records::search(&client, text(screen, "query"), &into).await?);
    Ok(())
}

/// The same choices in another order are the same.
fn same(before: &Value, after: &Value) -> bool {
    let sorted = |list: &Value| {
        let mut list: Vec<String> = array(list).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        list.sort();
        list
    };
    match (before, after) {
        (Value::Bool(before), after) => *before == (*after == true || *after == "true"),
        (Value::Array(_), _) | (_, Value::Array(_)) => sorted(before) == sorted(after),
        _ => before.as_str().unwrap_or_default().trim() == after.as_str().unwrap_or_default().trim(),
    }
}

/// The values to send, and the titles of attributes that lose theirs.
fn collect(screen: &Value, payload: &Value) -> Result<(Map<String, Value>, Vec<String>), Errors> {
    let new = is_new(screen);
    let form = &payload["formValues"];
    let (mut values, mut cleared, mut errors) = (Map::new(), vec![], Errors::new());
    for field in array(&screen["fields"]) {
        let slug = text(field, "slug");
        let known = &screen["record"]["values"][slug];
        let (changed, sent) = match text(field, "type") {
            "personal-name" => {
                let part = |name: &str| kit::entry(payload, &format!("{slug}:{name}"));
                let (first, last) = (part("first"), part("last"));
                (first != text(&known[0], "first_name").trim() || last != text(&known[0], "last_name").trim(), Ok(value::person(first, last)))
            }
            "record-reference" => {
                let link = &screen["links"][slug];
                let (object, id) = (text(link, "object"), text(link, "id"));
                (id != text(&known[0], "target_record_id"), Ok(if id.is_empty() { vec![] } else { vec![json!({"target_object": object, "target_record_id": id})] }))
            }
            // The form did not show it.
            _ if form[slug].is_null() => (false, Ok(vec![])),
            "checkbox" if new => {
                let ticked = kit::ticked(payload, slug);
                // Left as it was shown, Attio fills in its default.
                let as_shown = ticked == (field["ticked"] == true);
                (!as_shown || needed(field), Ok(vec![json!(ticked)]))
            }
            _ => (!same(&value::typed(field, known), &form[slug]), value::wire(field, &form[slug])),
        };
        match sent {
            Err(error) if new || changed => errors.push((slug.into(), error)),
            Ok(sent) if sent.is_empty() && (if new { needed(field) } else { changed && field["required"] == true }) => errors.push((slug.into(), format!("{} is required", text(field, "title")))),
            Ok(sent) if changed => {
                if sent.is_empty() {
                    cleared.push(text(field, "title").to_owned());
                }
                if !new || !sent.is_empty() {
                    values.insert(slug.into(), sent.into());
                }
            }
            _ => {}
        }
    }
    if errors.is_empty() { Ok((values, cleared)) } else { Err(errors) }
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (values, cleared) = match collect(screen, payload) {
        Ok(found) => found,
        Err(errors) => return kit::check(screen, errors).map(|()| After::Stay),
    };
    let (slug, singular) = (text(screen, "slug").to_owned(), text(&screen["object"], "singular").to_owned());
    if is_new(screen) {
        if values.is_empty() {
            return Err(Fault::titled("Nothing to Create", "Fill in at least one field."));
        }
        let client = Client::open(payload, api::CHANGE_RECORDS).await?;
        let made = client.send("POST", &format!("objects/{}/records", part(&slug)), Some(json!({"data": {"values": values}}))).await?;
        let title = api::slim(&made).map(|record| {
            let title = value::title(&record, &slug);
            screen["last"] = json!({"title": title, "url": record["url"]});
            title
        });
        return Ok(After::Done(format!("{singular} Created"), title.unwrap_or_default()));
    }
    let title = value::title(&screen["record"], &slug);
    if values.is_empty() {
        return Ok(After::Done("Nothing Changed".into(), title));
    }
    if !cleared.is_empty() && !kit::confirm(ctx, &format!("Clear {} of “{title}”?", kit::count(cleared.len(), "value")), &cleared.join(", "), "Clear").await? {
        return Ok(After::Redraw);
    }
    let client = Client::open(payload, api::CHANGE_RECORDS).await?;
    // PUT replaces the given attributes and leaves all others; PATCH would add to lists.
    client.send("PUT", &format!("objects/{}/records/{}", part(&slug), part(text(screen, "id"))), Some(json!({"data": {"values": values}}))).await?;
    Ok(After::Done(format!("{singular} Saved"), title))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    if verb == "choose" {
        return Ok(After::Give(1, data, None));
    }
    kit::typed(screen, payload);
    match verb {
        "save" => save(ctx, payload, screen).await,
        "pick" => Ok(After::Push(json!({"kind": "pick", "server": true, "slug": data["slug"], "title": data["title"], "into": data["into"], "links": screen["links"]}))),
        "unlink" => {
            screen["links"][data.as_str().unwrap_or_default()] = Value::Null;
            Ok(After::Redraw)
        }
        _ => Err(Fault::unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(slug: &str, kind: &str, more: Value) -> Value {
        let mut field = json!({"slug": slug, "title": slug, "type": kind, "required": false, "many": false, "writable": true, "default": false, "ticked": null});
        for (name, value) in more.as_object().unwrap() {
            field[name.as_str()] = value.clone();
        }
        field
    }

    fn sent(screen: &Value, form: Value) -> Result<Value, Errors> {
        collect(screen, &json!({"formValues": form})).map(|(values, _)| Value::Object(values))
    }

    #[test]
    fn a_change_sends_only_what_changed() {
        let screen = json!({"id": "r", "links": {"company": {"object": "companies", "id": "c1"}}, "record": {"values": {
                "name": [{"first_name": "Анна", "last_name": "Ли"}], "company": [{"target_object": "companies", "target_record_id": "c1"}],
                "tags": [{"option": {"title": "B"}}, {"option": {"title": "A"}}], "vip": [{"value": true}], "at": [{"value": "2026-03-05T12:00:30.500Z"}], "size": [{"value": 5}],
            }},
            "fields": [field("name", "personal-name", json!({})), field("company", "record-reference", json!({})), field("tags", "select", json!({"many": true})), field("vip", "checkbox", json!({})),
                field("at", "timestamp", json!({})), field("size", "number", json!({"required": true})), field("owner", "actor-reference", json!({}))]});
        let mut form = json!({"name:first": "Анна", "name:last": "Ли", "tags": ["A", "B"], "vip": true, "at": value::minutes("2026-03-05T12:00:30.500Z"), "size": "5"});
        assert_eq!(sent(&screen, form.clone()), Ok(json!({})));
        form["vip"] = json!(false);
        form["tags"] = json!([]);
        let (values, cleared) = collect(&screen, &json!({"formValues": form})).unwrap();
        assert_eq!((Value::Object(values), cleared), (json!({"vip": [false], "tags": []}), vec!["tags".to_owned()]));
        form["size"] = json!("");
        assert_eq!(sent(&screen, form).unwrap_err()[0].1, "size is required");
        let mut screen = screen;
        screen["links"]["company"] = Value::Null;
        assert_eq!(sent(&screen, json!({"name:first": "Анна", "name:last": "Ли"})), Ok(json!({"company": []})));
    }

    #[test]
    fn a_new_record_leaves_defaults_to_attio() {
        let screen = json!({"fields": [field("vip", "checkbox", json!({"default": true, "ticked": true})), field("stage", "status", json!({"required": true, "default": true})),
            field("owner", "actor-reference", json!({"required": true})), field("mails", "email-address", json!({"many": true}))]});
        let form = |vip: bool, owner: &str| json!({"vip": vip, "stage": "", "owner": owner, "mails": "a@x.test, b@x.test"});
        assert_eq!(sent(&screen, form(true, "m1")), Ok(json!({"owner": [{"referenced_actor_type": "workspace-member", "referenced_actor_id": "m1"}], "mails": ["a@x.test", "b@x.test"]})));
        assert_eq!(sent(&screen, form(false, "m1")).unwrap()["vip"], json!([false]));
        assert_eq!(sent(&screen, form(true, "")).unwrap_err()[0].0, "owner");
    }

    #[test]
    fn the_form_leaves_out_what_it_cannot_show() {
        assert!(usable(&field("a", "text", json!({})), false));
        assert!(!usable(&field("a", "text", json!({"writable": false})), true));
        assert!(!usable(&field("a", "record-reference", json!({"many": true})), true));
        assert!(!usable(&field("a", "actor-reference", json!({"many": true})), false));
        assert!(!usable(&field("a", "location", json!({})), true));
    }
}
