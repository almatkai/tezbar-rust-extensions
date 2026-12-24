//! Hands notes, notebooks and tags to the UpNote app through its own links.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Windows passes a link of another program on as a command line and refuses longer ones.
const LONGEST: usize = if cfg!(windows) { 2000 } else { 200_000 };

fn link(action: &str, pairs: &[(&str, &str)]) -> String {
    let given: Vec<(&str, &str)> = pairs.iter().copied().filter(|(_, value)| !value.is_empty()).collect();
    let base = format!("upnote://x-callback-url/{action}");
    if given.is_empty() { base } else { kit::address(&base, &given) }
}

/// The app keeps what was typed as long as a field has the same id. After sending, the form starts
/// again with new ids.
fn named(screen: &Value, field: &str) -> String {
    format!("{field}{}", screen["sent"].as_u64().unwrap_or_default())
}

struct UpNote<'a> {
    command: &'a str,
}

impl UpNote<'_> {
    async fn note(ctx: &ExtensionContext, form: &Value, screen: &Value) -> Result<After, Fault> {
        let get = |field: &str| text(form, &named(screen, field));
        let yes = |field: &str| if form[named(screen, field)] == true { "true" } else { "" };
        let (title, body, notebook) = (get("title").trim(), get("textarea"), get("notebook").trim());
        let rest = [("notebook", notebook), ("new_window", yes("new_window"))];
        let whole = link("note/new", &[&[("title", title), ("text", body), ("markdown", yes("markdown"))][..], &rest].concat());
        if whole.len() <= LONGEST {
            kit::launch(ctx, &whole).await?;
            return Ok(After::Said("Sent to UpNote".into(), String::new()));
        }
        let short = link("note/new", &[&[("title", title)][..], &rest].concat());
        if short.len() > LONGEST {
            return Err(Fault::titled("Too Long", "The title or the notebook name is too long to hand over."));
        }
        ui::checked(sdk::copy(ctx, body).await?, "Tezbar could not write to the clipboard")?;
        kit::launch(ctx, &short).await?;
        Ok(After::Said("Paste the Text in UpNote".into(), "It is too long to hand over, so it is on the clipboard.".into()))
    }
}

impl App for UpNote<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"sent": 0})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let id = |field: &str| named(screen, field);
        let one = |field: &str, title: &str, hint: &str| kit::field("TextField", &id(field), title, screen, json!(""), json!({"required": true, "placeholder": hint}));
        let (title, submit, fields) = match self.command {
            "view-tag" => ("View Tag", "Show Notes with Tag", vec![one("tag", "Tag", "work")]),
            "create-notebook" => ("Create Notebook", "Create Notebook", vec![one("title", "Title", "My Notebook")]),
            _ => {
                let fields = vec![
                    kit::describe("", "Leave everything empty to open UpNote with a new note."),
                    kit::field("TextField", &id("title"), "Title", screen, json!(""), json!({"placeholder": "Title of the note"})),
                    kit::field("TextArea", &id("textarea"), "Text", screen, json!(""), json!({"placeholder": "Text of the note"})),
                    kit::field("Checkbox", &id("markdown"), "Format", screen, json!(true), json!({"label": "The text is Markdown"})),
                    kit::field("TextField", &id("notebook"), "Notebook", screen, json!(""), json!({"placeholder": "My Notebook", "info": "Exactly the name of an existing notebook"})),
                    kit::field("Checkbox", &id("new_window"), "Window", screen, json!(false), json!({"label": "Open in a new window"})),
                ];
                ("Create Note", "Create Note", fields)
            }
        };
        let submit = view.submit(submit, "send", Value::Null);
        Page::new(title, kit::form(fields, vec![submit]))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "send" {
            return Ok(After::Redraw);
        }
        kit::typed(screen, payload);
        let form = &payload["formValues"];
        let after = if self.command == "create-note" {
            Self::note(ctx, form, screen).await?
        } else {
            let (field, action) = if self.command == "view-tag" { ("tag", "tag/view") } else { ("title", "notebook/new") };
            let name = named(screen, field);
            let value = text(form, &name).trim();
            let value = if field == "tag" { value.trim_start_matches('#') } else { value };
            let link = link(action, &[(field, value)]);
            if value.is_empty() || link.len() > LONGEST {
                let error = if value.is_empty() { "Enter a name" } else { "This name is too long" };
                return Err(kit::invalid(screen, payload, &[(name.as_str(), error.into())]));
            }
            kit::launch(ctx, &link).await?;
            After::Said("Sent to UpNote".into(), String::new())
        };
        // What was sent is not offered a second time.
        *screen = json!({"sent": screen["sent"].as_u64().unwrap_or_default() + 1});
        Ok(after)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&UpNote { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_encoded() {
        assert_eq!(link("tag/view", &[("tag", "дом & 😀")]), "upnote://x-callback-url/tag/view?tag=%D0%B4%D0%BE%D0%BC%20%26%20%F0%9F%98%80");
        assert_eq!(link("note/new", &[("title", ""), ("text", "a\nb")]), "upnote://x-callback-url/note/new?text=a%0Ab");
        assert_eq!(link("note/new", &[("title", "")]), "upnote://x-callback-url/note/new");
    }
}
