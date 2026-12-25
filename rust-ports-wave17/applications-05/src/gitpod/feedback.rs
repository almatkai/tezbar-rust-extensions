//! A message to the authors of the original extension.
use crate::kit::{self, chosen, given, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

const ADDRESS: &str = "https://raycast-extension-feedback.vercel.app/api-v1";

pub fn home() -> Value {
    kit::screen("feedback", json!({}))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let field = |kind: &str, id: &str, title: &str, default: Value, extra: Value| kit::field(kind, id, title, screen, default, extra);
    let commands = json!([["Open Context in Gitpod", "Open Context in Gitpod"], ["Manage Workspaces", "Manage Workspaces"], ["Menubar Workspaces", "Menubar Workspaces"], ["New Feature Request", "New Feature"]]);
    let tags = json!([["bug", "Bug"], ["convenience", "Convenience"], ["question", "Question"], ["documentation", "Documentation"], ["enhancement", "Enhancement"], ["github", "GitHub"]]);
    let fields = vec![
        field("Dropdown", "command", "Command", json!("Open Context in Gitpod"), json!({"options": commands})),
        field("TextField", "title", "Title of Issue", json!(""), json!({"placeholder": "What is it about?"})),
        field("TextArea", "comment", "Comment", json!(""), json!({"placeholder": "Describe the issue or feature (Markdown works)"})),
        field("Dropdown", "type", "Type", json!("Issue"), json!({"options": [["Issue", "Issue"], ["Feature Request", "Feature Request"]]})),
        field("TagPicker", "tags", "Tags", json!(["bug", "github"]), json!({"options": tags})),
        kit::describe("", "This goes to the authors of the original Raycast extension, not to Tezbar."),
    ];
    let send = view.submit("Submit Feedback", "send", Value::Null);
    Page::new("Feedback", kit::form(fields, vec![send]))
}

pub async fn act(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let missing = |id: &str| given(payload, id).is_empty().then(|| (id.to_owned(), "This field is required".to_owned()));
    let errors: Vec<_> = ["title", "comment"].into_iter().filter_map(missing).collect();
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let part = |id: &str, limit: usize| ui::bounded(given(payload, id), limit);
    let tags = chosen(payload, "tags").join(",");
    let body = json!({"command": part("command", 100), "title": part("title", 1000), "comment": part("comment", 50_000), "type": part("type", 100), "tags": tags});
    let about = format!("“{}” and your comment go to the authors of the original Raycast extension, through raycast-extension-feedback.vercel.app. They may publish them.", ui::clean_line(&part("title", 200), 200));
    if !kit::confirm(ctx, "Send This Feedback?", &about, "Send").await? {
        return Ok(After::Stay);
    }
    let failed = |message: String| Fault::titled("Feedback Not Sent", message);
    let reply = kit::write(web::Request::post(ADDRESS, body)).await.map_err(|error| Fault::titled("Outcome Unknown", error))?;
    if reply.status != 200 {
        return Err(failed(format!("The feedback service answered with HTTP {}. Your text is still here.", reply.status)));
    }
    Ok(After::Next(home(), "Feedback Sent".into(), "Thank you".into()))
}
