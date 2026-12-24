//! Paperform: forms, their submissions, and switching a form on or off.
use crate::kit::{self, answer, array, id, Fault, After, App, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const API: &str = "https://api.paperform.co/v1";
const PAGE: usize = 100;
const KEYS: (&str, &str) = ("Open Developer Page", "https://paperform.co/account/developer");

struct Paperform {
    key: String,
    business: bool,
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let set = &payload["preferences"];
    let app = Paperform { key: text(set, "apiKey").trim().to_owned(), business: set["businessApi"] == true };
    kit::serve(&app, ctx, op, payload, state).await
}

/// The API wraps its lists in different ways, depending on the endpoint and the plan.
fn rows(reply: &Value, name: &str) -> Vec<Value> {
    let places = [reply, &reply["data"], &reply["data"][name], &reply[name], &reply["results"][name], &reply["results"]["form"][name]];
    places.iter().find_map(|place| place.as_array()).cloned().unwrap_or_default()
}

fn about<'a>(reply: &'a Value, name: &str) -> &'a Value {
    let places = [&reply[name], &reply["data"][name], &reply["results"][name]];
    places.into_iter().find(|value| !value.is_null()).unwrap_or(&Value::Null)
}

fn first<'a>(value: &'a Value, names: &[&str]) -> &'a str {
    names.iter().map(|name| text(value, name).trim()).find(|s| !s.is_empty()).unwrap_or_default()
}

fn form_title(form: &Value) -> String {
    let title = first(form, &["name", "title", "slug"]);
    if title.is_empty() { id(&form["id"]) } else { ui::clean_line(title, 300) }
}

fn form_slug(form: &Value) -> String {
    let slug = first(form, &["custom_slug", "slug"]);
    if slug.is_empty() { id(&form["id"]) } else { slug.to_owned() }
}

fn closed(form: &Value) -> bool {
    if form["disabled"] == true || form["disabled"] == 1 {
        return true;
    }
    for name in ["is_live", "live", "is_published", "published", "is_active", "active"] {
        match &form[name] {
            Value::Bool(live) => return !live,
            Value::String(word) => match word.to_lowercase().as_str() {
                "true" | "live" | "published" | "active" => return false,
                "false" | "draft" | "archived" | "inactive" => return true,
                _ => {}
            },
            _ => {}
        }
    }
    matches!(text(form, "status").to_lowercase().as_str(), "draft" | "archived" | "inactive")
}

fn matches(form: &Value, query: &str) -> bool {
    let query = query.to_lowercase();
    ["name", "title", "slug", "custom_slug"].iter().any(|name| {
        let value = text(form, name).to_lowercase();
        value.contains(&query) || value.replace(['-', '_'], " ").contains(&query)
    }) || id(&form["id"]) == query
}

/// Pinned forms first, then the newest, each form once.
fn order(forms: Vec<Value>, pins: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut forms: Vec<Value> = forms.into_iter().filter(|form| seen.insert(id(&form["id"]))).collect();
    forms.sort_by_cached_key(|form| {
        let created = kit::when(first(form, &["created_at_utc", "created_at"])).map_or(0, |t| t.timestamp());
        (!pins.contains(&json!(id(&form["id"]))), -created)
    });
    forms
}

fn said(raw: &Value) -> String {
    match raw {
        Value::Array(list) => list.iter().map(said).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(fields) => fields.get("value").map_or_else(|| raw.to_string(), said),
        Value::String(text) => text.trim().to_owned(),
        other => kit::show(other),
    }
}

fn answers(submission: &Value) -> &Value {
    ["answers", "data", "submission"].iter().map(|name| &submission[*name]).find(|v| v.is_object()).unwrap_or(&Value::Null)
}

fn label(field: &Value) -> &str {
    first(field, &["label", "title"])
}

/// Who sent it, judged by the names of the fields.
fn sender(submission: &Value, fields: &[Value]) -> String {
    let given = answers(submission);
    let find = |wanted: &dyn Fn(&str, &str, &str) -> bool| {
        fields
            .iter()
            .filter(|f| wanted(&label(f).to_lowercase(), &text(f, "key").to_lowercase(), text(f, "type")))
            .map(|f| ui::clean_line(&said(&given[text(f, "key")]), 200))
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    };
    let email = find(&|label, _, kind| kind == "email" || label.contains("email"));
    let whole = find(&|label, key, _| {
        label == "name" || matches!(key, "name" | "full_name") || (label.contains("name") && (label.contains("full") || label.contains("your")))
    });
    let name = if whole.is_empty() {
        let given = find(&|label, key, _| (label.contains("first") && label.contains("name")) || matches!(key, "first_name" | "firstname"));
        let family = find(&|label, key, _| {
            (label.contains("last") && label.contains("name")) || label.contains("surname") || matches!(key, "last_name" | "lastname" | "surname")
        });
        format!("{given} {family}").trim().to_owned()
    } else {
        whole
    };
    match (name.is_empty(), email.is_empty()) {
        (false, false) => format!("{name} <{email}>"),
        (false, true) => name,
        (true, false) => email,
        (true, true) => id(&submission["id"]),
    }
}

fn sent_at(submission: &Value) -> &str {
    first(submission, &["created_at_utc", "created_at", "createdAt"])
}

fn describe(submission: &Value, fields: &[Value], max: usize) -> String {
    let mut parts: Vec<(String, String)> = vec![("Submitted".into(), kit::stamp(sent_at(submission)))];
    let charge = &submission["charge"];
    let total = kit::number(&charge["total_cents"]).map(|cents| cents / 100.0).or_else(|| kit::number(&charge["total"]));
    if let Some(total) = total.filter(|total| *total > 0.0) {
        let currency = text(&charge["charge"], "currency");
        parts.push(("Total Charged".into(), kit::money(total, if currency.is_empty() { "USD" } else { currency })));
    }
    for (key, value) in answers(submission).as_object().into_iter().flatten() {
        let value = said(value);
        // Paperform adds an empty score to every form that has no scoring.
        if key.eq_ignore_ascii_case("score") && value == "No" {
            continue;
        }
        let name = fields.iter().find(|f| text(f, "key") == key).map(label).filter(|l| !l.is_empty()).unwrap_or(key);
        parts.push((name.trim_matches(['*', ' ']).to_owned(), value));
    }
    let device = &submission["device"];
    for name in ["source", "medium", "campaign", "term", "content"] {
        parts.push((format!("UTM {}", kit::title_case(name)), text(device, &format!("utm_{name}")).to_owned()));
    }
    let used: Vec<&str> = ["type", "device", "platform", "browser"].iter().map(|name| text(device, name)).filter(|s| !s.is_empty()).collect();
    parts.push(("Device".into(), used.join(", ")));
    let mut out = String::new();
    for (name, value) in parts.iter().filter(|(_, value)| !value.is_empty()) {
        let value = ui::escape_markdown(&ui::bounded(value, 20_000)).replace('\n', "\n> ");
        out.push_str(&format!("**{}**\n\n> {value}\n\n", ui::escape_markdown(&ui::clean_line(name, 300))));
    }
    if out.len() > max { format!("{}\n\n…", ui::bounded(&out, max)) } else { out }
}

fn submission_actions(view: &mut View, screen: &Value, submission: &Value, full: bool) -> Vec<String> {
    let url = format!(
        "https://paperform.co/submissions/{}/inbox?selected_submission_id={}",
        kit::enc(text(screen, "slug")),
        kit::enc(&id(&submission["id"]))
    );
    let mut ids = vec![view.action("Open in Browser", "open", url.as_str())];
    if !full {
        let next = json!({"kind": "submission", "slug": screen["slug"], "submission": submission, "fields": screen["fields"]});
        ids.push(view.action("View Full Details", "push", next));
    }
    if let Some(customer) = web::safe_link(text(&submission["charge"]["customer"], "url")) {
        ids.push(view.action("Open Stripe Customer", "open", customer));
    }
    ids.push(kit::copy(view, "Copy Submission URL", &url, "Copied Submission URL"));
    ids
}

impl Paperform {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = kit::read(|| web::Request::get(format!("{API}{path}")).bearer(&self.key)).await?;
        answer(reply, "Paperform", "Create an API key on the Paperform developer page and set it in the extension settings.")
            .map_err(|fault| if fault.settings { Fault { link: Some(Box::new((KEYS.0.into(), KEYS.1.into()))), ..fault } } else { fault })
    }

    fn form_row(&self, view: &mut View, form: &Value, pinned: bool) -> Value {
        let (title, slug, form_id) = (form_title(form), form_slug(form), id(&form["id"]));
        let part = kit::enc(&slug);
        let links = &form["additional_urls"];
        let or = |given: &str, fallback: String| web::safe_link(given).unwrap_or(fallback);
        let public = or(text(form, "url"), format!("https://{slug}.paperform.co"));
        let mut ids = vec![
            view.action("Open Submissions", "push", json!({"kind": "submissions", "slug": slug, "title": title})),
            view.action("Open Submissions Page", "open", or(text(links, "submissions_url"), format!("https://paperform.co/submissions/{part}"))),
            view.action(if pinned { "Unpin Form" } else { "Pin Form" }, "pin", form_id.as_str()),
            view.action("View Form", "open", public.as_str()),
            view.action("Edit Form", "open", or(text(links, "edit_url"), format!("https://paperform.co/edit/{part}"))),
        ];
        if let Some(url) = web::safe_link(text(links, "duplicate_url")) {
            ids.push(view.action("Duplicate Form", "open", url));
        }
        let off = form["disabled"] == true;
        if self.business {
            let change = json!({"id": form_id, "title": title, "disable": !off});
            ids.push(if off { view.action("Enable Submissions", "switch", change) } else { kit::danger(view, "Disable Submissions", "switch", change) });
        }
        ids.push(kit::copy(view, "Copy Form URL", &public, "Copied Form URL"));
        ids.push(kit::copy(view, "Copy Form ID", &slug, "Copied Form ID"));
        ids.push(kit::refresh(view));
        let closed = closed(form);
        let mut accessories = vec![];
        if pinned {
            accessories.push(kit::tag("Pinned", "yellow"));
        }
        if closed {
            accessories.push(kit::tag("Closed", "red"));
        }
        if let Some(count) = form["submission_count"].as_u64() {
            accessories.push(kit::note(if count == 1 { "1 submission".into() } else { format!("{count} submissions") }));
        }
        accessories.push(kit::date(first(form, &["updated_at_utc", "updated_at"])));
        Row {
            id: &form_id,
            title: &title,
            subtitle: &slug,
            icon: if closed { kit::icon("Minus", "red") } else { kit::picture(text(form, "cover_image_url"), "Document") },
            accessories,
            actions: ids,
            ..Row::default()
        }
        .build()
    }
}

impl App for Paperform {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "forms", "server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("Add Your API Key", "Create an API key on the Paperform developer page and set it in the extension settings.", Some(KEYS)));
        }
        let skip = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
        match text(screen, "kind") {
            "forms" => {
                screen["pins"] = kit::recall(ctx, "pinned-forms").await;
                let query = text(screen, "query").to_owned();
                let mut path = format!("/forms?limit={PAGE}&skip={skip}");
                if !query.is_empty() {
                    path.push_str(&format!("&search={}", kit::enc(&query)));
                }
                let reply = self.get(&path).await?;
                let found = rows(&reply, "forms");
                screen["more"] = json!(about(&reply, "has_more").as_bool().unwrap_or(found.len() == PAGE) && !found.is_empty());
                kit::collect(screen, found);
                if query.is_empty() {
                    screen["all"] = screen["rows"].clone();
                    screen["total"] = about(&reply, "total").clone();
                }
            }
            "submissions" => {
                let slug = kit::enc(text(screen, "slug"));
                let reply = self.get(&format!("/forms/{slug}/submissions?limit={PAGE}&skip={skip}")).await?;
                let found = rows(&reply, "submissions");
                screen["more"] = json!(about(&reply, "has_more").as_bool().unwrap_or(found.len() == PAGE) && !found.is_empty());
                kit::collect(screen, found);
                if !screen["fields"].is_array() {
                    // Only the names of the questions come from here; the answers are complete without.
                    screen["fields"] = self.get(&format!("/forms/{slug}/fields")).await.map_or(Value::Null, |reply| json!(rows(&reply, "fields")));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "submissions" => {
                let title = format!("Submissions · {}", text(screen, "title"));
                let mut found = array(&screen["rows"]).to_vec();
                found.sort_by_cached_key(|s| -kit::when(sent_at(s)).map_or(0, |t| t.timestamp()));
                let mut seen = std::collections::HashSet::new();
                found.retain(|s| seen.insert(id(&s["id"])));
                if found.is_empty() {
                    let again = kit::refresh(view);
                    return Page::new(title, kit::list(vec![ui::empty("List.EmptyView", "No Submissions Yet", "Answers to this form appear here.", &[again])], json!({})));
                }
                let items = found
                    .iter()
                    .map(|submission| {
                        let markdown = describe(submission, array(&screen["fields"]), 3000);
                        let mut item = Row {
                            id: &id(&submission["id"]),
                            title: &sender(submission, array(&screen["fields"])),
                            keywords: vec![ui::bounded(&markdown, 1000)],
                            actions: submission_actions(view, screen, submission, false),
                            ..Row::default()
                        }
                        .build();
                        kit::aside(&mut item, &markdown, &[]);
                        item
                    })
                    .collect();
                Page::new(title, kit::list(items, json!({"isShowingDetail": true, "searchBarPlaceholder": "Search submissions"})))
            }
            "submission" => {
                let (submission, fields) = (&screen["submission"], array(&screen["fields"]));
                let ids = submission_actions(view, screen, submission, true);
                Page::new(sender(submission, fields), kit::detail(&describe(submission, fields, 300_000), &[], ids))
            }
            _ => {
                let query = text(screen, "query");
                let pins = array(&screen["pins"]);
                let mut forms = array(&screen["rows"]).to_vec();
                if !query.is_empty() {
                    forms.extend(array(&screen["all"]).iter().filter(|form| matches(form, query)).cloned());
                }
                let forms = order(forms, pins);
                let items = if forms.is_empty() {
                    let again = kit::refresh(view);
                    let (title, hint) = if query.is_empty() { ("No Forms Yet", "Forms you create in Paperform appear here.") } else { ("No Matching Forms", "Try another title or slug.") };
                    vec![ui::empty("List.EmptyView", title, hint, &[again])]
                } else {
                    forms.iter().map(|form| self.form_row(view, form, pins.contains(&json!(id(&form["id"]))))).collect()
                };
                let hint = screen["total"].as_u64().filter(|n| *n > 1).map_or_else(|| "Search forms by title or slug".into(), |n| format!("Search {n} forms by title or slug"));
                Page::new("Paperform", kit::list(items, json!({"searchBarPlaceholder": hint})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "pin" => {
                let mut pins = array(&screen["pins"]).to_vec();
                match pins.iter().position(|pin| *pin == data) {
                    Some(index) => drop(pins.remove(index)),
                    None => pins.push(data),
                }
                kit::remember(ctx, "pinned-forms", &json!(pins)).await?;
                screen["pins"] = json!(pins);
                Ok(After::Redraw)
            }
            "switch" => {
                let (title, disable) = (text(&data, "title"), data["disable"] == true);
                let (question, effect, button) = if disable {
                    ("Disable submissions?", "will stop accepting answers until you enable it again.", "Disable")
                } else {
                    ("Enable submissions?", "will accept answers from anyone who has the link.", "Enable")
                };
                if !kit::confirm(ctx, question, &format!("“{title}” {effect}"), button).await? {
                    return Ok(After::Stay);
                }
                let mut request = web::Request::new(reqwest::Method::PUT, format!("{API}/forms/{}", kit::enc(text(&data, "id")))).bearer(&self.key);
                request.body = web::Body::Json(json!({"disabled": disable}));
                let reply = kit::write(request).await?;
                if reply.status == 403 {
                    return Err(Fault::titled("Business API Needed", "Paperform allows this change only with Business API access."));
                }
                answer(reply, "Paperform", "Check the API key in the extension settings.")?;
                Ok(After::Changed(if disable { "Submissions Disabled" } else { "Submissions Enabled" }.into(), title.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_found_in_every_wrapping() {
        for reply in [json!([1]), json!({"data": [1]}), json!({"data": {"forms": [1]}}), json!({"forms": [1]}), json!({"results": {"forms": [1]}}), json!({"results": {"form": {"forms": [1]}}})] {
            assert_eq!(rows(&reply, "forms"), [json!(1)], "{reply}");
        }
        assert!(rows(&json!({"error": "x"}), "forms").is_empty());
        assert_eq!(about(&json!({"results": {"has_more": false}}), "has_more"), &json!(false));
    }

    #[test]
    fn the_sender_is_named() {
        let fields = [json!({"key": "a", "label": "First Name"}), json!({"key": "b", "title": "Last name"}), json!({"key": "c", "type": "email"})];
        let sent = |answers: Value| sender(&json!({"id": 7, "answers": answers}), &fields);
        assert_eq!(sent(json!({"a": "Айгуль", "b": {"value": "Ким"}, "c": "a@example.com"})), "Айгуль Ким <a@example.com>");
        assert_eq!(sent(json!({"c": "a@example.com"})), "a@example.com");
        assert_eq!(sent(json!(null)), "7");
    }

    #[test]
    fn a_submission_reads_well_and_cannot_break_markdown() {
        let submission = json!({"created_at_utc": "2024-05-01 10:00:00", "answers": {"q": "# hi\n[x](y)", "score": false, "l": ["a", {"value": "b"}]},
            "charge": {"total_cents": 1250, "charge": {"currency": "eur"}}, "device": {"utm_source": "news", "browser": "Firefox"}});
        let shown = describe(&submission, &[json!({"key": "q", "label": "**Question**"})], 10_000);
        for part in ["**Question**\n\n> \\# hi\n> \\[x\\]\\(y\\)", "€12\\.50", "> a, b", "**UTM Source**", "Firefox"] {
            assert!(shown.contains(part), "{part} in {shown}");
        }
        assert!(!shown.contains("score"));
        assert!(describe(&json!({"answers": {"q": "\u{1F600}".repeat(9000)}}), &[], 3000).len() < 3100);
    }

    #[test]
    fn pinned_forms_come_first() {
        let forms = vec![json!({"id": 1, "created_at": "2024-01-01"}), json!({"id": 2, "created_at": "2024-03-01"}), json!({"id": "3"}), json!({"id": 1})];
        let ids: Vec<String> = order(forms, &[json!("3")]).iter().map(|f| id(&f["id"])).collect();
        assert_eq!(ids, ["3", "2", "1"]);
        assert!(matches(&json!({"slug": "summer-camp"}), "Summer camp"));
        assert!(closed(&json!({"status": "Draft"})) && !closed(&json!({"live": true})) && !closed(&json!({})));
    }
}