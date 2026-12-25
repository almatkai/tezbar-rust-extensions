//! Open positions at Resend and the application for one.
use super::{or, part, Api, SITE};
use crate::kit::{self, entered, text, After, Fault, Page, Row, View};
use reqwest::{multipart, Method};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Body};

const LARGEST: u64 = 10 * 1024 * 1024;
const KINDS: [(&str, &str); 4] =
    [("pdf", "application/pdf"), ("doc", "application/msword"), ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"), ("txt", "text/plain")];
/// These have a place of their own in the form.
const OWN: [&str; 3] = ["name", "email", "resume"];

fn page_of(id: &str) -> String {
    format!("{SITE}/careers/{}", part(id))
}

/// The questions of a position besides name, e-mail and resume.
fn questions(position: &Value) -> Vec<Value> {
    let fits = |field: &&Value| !text(field, "path").is_empty() && !OWN.contains(&text(field, "path"));
    kit::array(&position["fields"]).iter().filter(fits).take(100).cloned().collect()
}

/// The answers one can choose from, if there are any.
fn choices(question: &Value) -> Vec<(&str, &str)> {
    let listed: Vec<(&str, &str)> = kit::array(&question["selectable_values"]).iter().map(|option| (text(option, "value"), text(option, "label"))).collect();
    if listed.is_empty() && question["type"] == "Boolean" { vec![("true", "Yes"), ("false", "No")] } else { listed }
}

fn supported(question: &Value) -> bool {
    let kind = text(question, "type");
    kind != "File" && (!choices(question).is_empty() || ["String", "Text", "LongText", "Email", "Number", "Location", "Phone", "Url", "URL"].contains(&kind))
}

/// Whether a required question can only be answered on the website.
fn blocked(position: &Value) -> bool {
    questions(position).iter().any(|question| question["required"] == true && !supported(question))
}

pub async fn load(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    match text(screen, "kind") {
        "careers" => {
            let answer = api.get("/careers").await.map_err(|fault| fault.link("View Careers in Browser", &format!("{SITE}/careers")))?;
            screen["positions"] = kit::objects(&answer["data"]).into_iter().take(kit::ROWS).collect();
        }
        // The answers belong to the questions that were loaded first.
        "apply" if screen["position"].is_null() => {
            let id = text(screen, "id").to_owned();
            let position = api.get(&format!("/careers/{}", part(&id))).await.map_err(|fault| fault.link("Apply in Browser", &page_of(&id)))?;
            if !position["title"].is_string() {
                return Err(Fault::titled("Unreadable Answer", "Resend sent something that is not a position."));
            }
            screen["position"] = position;
        }
        _ => {}
    }
    Ok(())
}

// --- views --------------------------------------------------------------------------------------

fn positions(screen: &Value, view: &mut View) -> Page {
    let region = text(screen, "region");
    let mut rows = vec![];
    for position in kit::array(&screen["positions"]) {
        let place = text(position, "location");
        if !region.is_empty() && !place.trim().eq_ignore_ascii_case(region) {
            continue;
        }
        let id = &kit::id(&position["id"]);
        let mut actions = vec![view.action("Apply to Job", "push", json!({"kind": "apply", "id": id})), view.action("View Job in Browser", "open", page_of(id))];
        kit::key(view, "o");
        actions.push(kit::copy(view, "Copy Position ID", id, "ID copied"));
        actions.push(kit::refresh(view));
        let keywords = ["department", "team", "location"].iter().map(|field| text(position, field).to_owned()).filter(|word| !word.is_empty()).collect();
        let accessories = vec![kit::tag(text(position, "department"), "blue")];
        rows.push(Row { id, title: text(position, "title"), subtitle: place, accessories, keywords, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let hint = if region.is_empty() { "Look again some other time." } else { "Choose another region, or all positions." };
        let actions = [kit::refresh(view), view.action("View Careers in Browser", "open", format!("{SITE}/careers"))];
        rows.push(ui::empty("List.EmptyView", "No Open Positions", hint, &actions));
    }
    let regions = view.dropdown("Filter by Region", region, "region", [("", "All Positions"), ("americas", "Americas"), ("europe", "Europe")].into_iter());
    Page::new("Careers", kit::list(rows, json!({"searchBarPlaceholder": "Search positions at Resend", "searchBarAccessory": regions})))
}

/// The form field of a question.
fn slot(index: usize) -> String {
    format!("answer_{index}")
}

fn form(screen: &Value, view: &mut View) -> Page {
    let position = &screen["position"];
    let blocked = blocked(position);
    let mut actions = vec![];
    if !blocked {
        actions.push(view.submit("Review Application", "review", Value::Null));
    }
    actions.push(view.action("Apply in Browser", "open", page_of(text(screen, "id"))));
    let about: Vec<String> = ["title", "location", "compensation"].iter().map(|field| ui::clean_line(text(position, field), 300)).filter(|word| !word.is_empty()).collect();
    let mut fields = vec![kit::describe("Position", &about.join(" · "))];
    if blocked {
        fields.push(kit::describe("", "This position has required questions that cannot be answered here. Use “Apply in Browser”."));
    }
    fields.push(kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Your full name"})));
    fields.push(kit::field("TextField", "email", "Email", screen, json!(""), json!({"placeholder": "Your e-mail address"})));
    fields.push(kit::field("FilePicker", "resume", "Resume", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseFiles": true, "canChooseDirectories": false})));
    fields.push(kit::describe("", "The resume has to be a PDF, DOC, DOCX or TXT file of up to 10 MB."));
    for (index, question) in questions(position).iter().enumerate() {
        let words = [text(question, "title"), text(question, "description")].map(|part| ui::bounded(part, 4000)).join("\n\n");
        fields.push(kit::describe(&format!("Question {}", index + 1), words.trim()));
        let title = if question["required"] == true { "Answer *" } else { "Answer (optional)" };
        if !supported(question) {
            fields.push(kit::describe(title, "This question can only be answered in the browser."));
            continue;
        }
        let choices = choices(question);
        fields.push(if !choices.is_empty() {
            let options: Vec<Value> = std::iter::once(json!(["", "Choose an Answer"])).chain(choices.iter().take(500).map(|(value, label)| json!([value, or(label, value)]))).collect();
            kit::field("Dropdown", &slot(index), title, screen, json!(""), json!({"options": options}))
        } else {
            let kind = if ["Text", "LongText"].contains(&text(question, "type")) { "TextArea" } else { "TextField" };
            let hint = if question["type"] == "Location" { "A country, for example Canada" } else { "" };
            kit::field(kind, &slot(index), title, screen, json!(""), json!({"placeholder": hint}))
        });
    }
    Page::new(format!("Apply to {}", or(text(position, "title"), "a Position")), kit::form(fields, actions))
}

/// What will be sent, as title and value.
fn summary(screen: &Value) -> Vec<(String, String)> {
    let position = &screen["position"];
    let mut rows: Vec<(String, String)> = vec![
        ("Position".into(), text(position, "title").into()),
        ("Location".into(), or(text(position, "location"), "Not specified").into()),
        ("Applicant".into(), text(screen, "name").into()),
        ("Email".into(), text(screen, "email").into()),
        ("Resume".into(), text(screen, "resume").into()),
    ];
    let questions = questions(position);
    for answer in kit::array(&screen["answers"]) {
        if let Some(question) = questions.iter().find(|question| question["path"] == answer["path"]) {
            let value = text(answer, "value");
            let shown = choices(question).iter().find(|(known, _)| *known == value).map_or(value, |(_, label)| or(label, value));
            rows.push((text(question, "title").into(), shown.into()));
        }
    }
    rows
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let title = text(&screen["position"], "title");
    let id = text(screen, "id");
    match text(screen, "kind") {
        "careers" => positions(screen, view),
        "apply" => form(screen, view),
        "review" => {
            let parts: Vec<String> = summary(screen).iter().map(|(title, value)| format!("### {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(value))).collect();
            let actions = vec![view.action("Submit Application", "submit", Value::Null), view.action("View Job in Browser", "open", page_of(id))];
            let markdown = format!("# Review Your Application\n\nWhen you submit, Resend gets these answers and your resume. Go back to change something.\n\n{}", parts.join("\n\n"));
            Page::new("Review Application", kit::detail(&markdown, &[], actions))
        }
        _ => {
            let actions = vec![view.action("View Job in Browser", "open", page_of(id))];
            Page::new("Application Submitted", kit::detail(&format!("# Application Submitted\n\nResend has your application for {}.", ui::escape_markdown(title)), &[], actions))
        }
    }
}

// --- applying -----------------------------------------------------------------------------------

/// The answers in the form, or what is wrong with them by field.
fn answers(position: &Value, payload: &Value) -> Result<Vec<Value>, Vec<(String, String)>> {
    let (mut found, mut errors) = (vec![], vec![]);
    for (index, question) in questions(position).iter().enumerate().filter(|(_, question)| supported(question)) {
        let value = entered(payload, &slot(index));
        if value.is_empty() {
            if question["required"] == true {
                errors.push((slot(index), "This answer is required".to_owned()));
            }
            continue;
        }
        let choices = choices(question);
        let problem = match text(question, "type") {
            _ if !choices.is_empty() => (!choices.iter().any(|(known, _)| *known == value)).then_some("Choose one of the answers"),
            "Number" => (!value.parse::<f64>().is_ok_and(f64::is_finite)).then_some("Enter a number"),
            "Email" => (!kit::valid_address(value)).then_some("Enter an e-mail address"),
            _ => None,
        };
        match problem {
            Some(problem) => errors.push((slot(index), problem.to_owned())),
            None => found.push(json!({"path": question["path"], "value": value})),
        }
    }
    if errors.is_empty() { Ok(found) } else { Err(errors) }
}

/// Name, media type and content of the resume.
async fn resume(path: String) -> Result<(String, &'static str, Vec<u8>), String> {
    let work = move || {
        let path = Path::new(&path);
        let end = path.extension().and_then(|end| end.to_str()).unwrap_or_default().to_ascii_lowercase();
        let (_, kind) = KINDS.iter().find(|(known, _)| *known == end).ok_or("Choose a PDF, DOC, DOCX or TXT file")?;
        let about = path.metadata().ok().filter(|about| about.is_file()).ok_or("The resume could not be read")?;
        if about.len() == 0 {
            return Err("The resume is empty".into());
        }
        if about.len() > LARGEST {
            return Err(format!("The resume has {}. At most 10 MB are possible", kit::size(about.len())));
        }
        let bytes = std::fs::read(path).map_err(|_| "The resume could not be read")?;
        Ok((path.file_name().unwrap_or_default().to_string_lossy().into_owned(), *kind, bytes))
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading the resume was interrupted")?
}

async fn review(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (name, email) = (ui::clean_line(entered(payload, "name"), 300), entered(payload, "email").to_owned());
    let mut errors = vec![];
    if name.is_empty() {
        errors.push(("name".to_owned(), "Enter your name".to_owned()));
    }
    if !kit::valid_address(&email) {
        errors.push(("email".into(), "Enter your e-mail address".into()));
    }
    let file = match kit::files(payload, "resume").as_slice() {
        [path] => Some(path.clone()),
        _ => None,
    };
    let shown = match &file {
        Some(path) => resume(path.clone()).await.map(|(name, _, bytes)| format!("{name} ({})", kit::size(bytes.len() as u64))),
        None => Err("Choose one file".into()),
    };
    if let Err(error) = &shown {
        errors.push(("resume".into(), error.clone()));
    }
    let answers = answers(&screen["position"], payload).unwrap_or_else(|wrong| {
        errors.extend(wrong);
        vec![]
    });
    if !errors.is_empty() {
        let errors: Vec<(&str, String)> = errors.iter().map(|(field, error)| (field.as_str(), error.clone())).collect();
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    Ok(After::Push(json!({
        "kind": "review", "id": screen["id"], "position": screen["position"], "name": name, "email": email, "file": file, "resume": shown.unwrap_or_default(), "answers": answers,
    })))
}

async fn submit(ctx: &ExtensionContext, api: &Api, screen: &mut Value) -> Result<After, Fault> {
    let path = format!("/careers/{}", part(text(screen, "id")));
    let title = text(&screen["position"], "title").to_owned();
    if api.get(&path).await?["fields"] != screen["position"]["fields"] {
        return Err(Fault::titled("The Questions Changed", "Resend changed this position meanwhile. Open it again and check your answers."));
    }
    let (name, kind, bytes) = resume(text(screen, "file").to_owned()).await?;
    if !kit::sendable(ctx, screen).await? || !kit::confirm(ctx, "Submit This Application?", &format!("Your answers and {name} go to Resend for “{title}”."), "Submit").await? {
        return Ok(After::Redraw);
    }
    let mut form = multipart::Form::new().text("name", text(screen, "name").to_owned()).text("email", text(screen, "email").to_owned());
    for answer in kit::array(&screen["answers"]) {
        form = form.text(text(answer, "path").to_owned(), text(answer, "value").to_owned());
    }
    let file = multipart::Part::bytes(bytes).file_name(name).mime_str(kind).map_err(|_| "The resume could not be prepared")?;
    let answer = api.send(Method::POST, &path, Body::Multipart(form.part("resume", file))).await.and_then(|answer| {
        let doubt = Fault { unsure: true, ..Fault::titled("Not Confirmed", "") };
        if answer["success"] == true { Ok(()) } else { Err(doubt) }
    });
    kit::sent(screen, answer).map_err(|fault| if fault.unsure { Fault { title: "Not Confirmed".into(), message: "Resend did not confirm the application. It may have arrived: check your e-mail before you submit it again.".into(), ..fault } } else { fault })?;
    Ok(After::Replace(json!({"kind": "submitted", "id": screen["id"], "position": {"title": title}}), "Application Submitted".into(), title))
}

pub async fn act(ctx: &ExtensionContext, api: &Api, verb: &str, _data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "region" => {
            screen["region"] = json!(kit::choice(payload));
            Ok(After::Redraw)
        }
        "review" => review(payload, screen).await,
        _ => submit(ctx, api, screen).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position() -> Value {
        json!({"title": "Engineer", "fields": [
            {"path": "name", "title": "Name", "type": "String", "required": true},
            {"path": "why", "title": "Why?", "type": "LongText", "required": true},
            {"path": "years", "title": "Years", "type": "Number", "required": false},
            {"path": "remote", "title": "Remote?", "type": "Boolean", "required": false},
            {"path": "from", "title": "From", "type": "ValueSelect", "selectable_values": [{"label": "A friend", "value": "friend"}]},
            {"path": "photo", "title": "Photo", "type": "File", "required": false}, 7,
        ]})
    }

    #[test]
    fn answers_are_checked() {
        let position = position();
        let form = json!({"formValues": {"answer_0": "Because", "answer_1": "5", "answer_2": "true", "answer_3": "friend"}});
        let found = answers(&position, &form).unwrap();
        assert_eq!(found.len(), 4);
        let screen = json!({"position": position, "answers": found, "name": "Ann"});
        assert!(summary(&screen).contains(&("From".into(), "A friend".into())) && summary(&screen).contains(&("Remote?".into(), "Yes".into())));
        let errors = answers(&position, &json!({"formValues": {"answer_1": "many", "answer_2": "maybe", "answer_3": "x"}})).unwrap_err();
        assert_eq!(errors.iter().map(|(field, _)| field.as_str()).collect::<Vec<_>>(), ["answer_0", "answer_1", "answer_2", "answer_3"]);
        assert!(!blocked(&position) && blocked(&json!({"fields": [{"path": "x", "type": "Riddle", "required": true}]})));
    }

    #[tokio::test]
    async fn only_real_resumes_are_taken() {
        let folder = tempfile::tempdir().unwrap();
        let make = |name: &str, content: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, content).unwrap();
            path.to_string_lossy().into_owned()
        };
        assert_eq!(resume(make("cv.PDF", "x")).await.unwrap(), ("cv.PDF".into(), "application/pdf", b"x".to_vec()));
        for (name, content) in [("cv.exe", "x"), ("cv.txt", ""), ("cv", "x")] {
            assert!(resume(make(name, content)).await.is_err(), "{name}");
        }
        assert!(resume("missing.pdf".into()).await.is_err());
    }
}
