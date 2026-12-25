//! A Git branch name made from a sentence, with the kind of work in front.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const KINDS: [(&str, &str); 4] = [("", "No Prefix"), ("bug", "Bug"), ("chore", "Chore"), ("feature", "Feature")];
const LONGEST: usize = 100;

/// Lower-case letters, digits, dashes and slashes, in the way Git accepts them. Empty when the
/// text has no usable character.
fn branch(kind: &str, sentence: &str) -> String {
    let mapped: String = sentence.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '/' { c } else { '-' }).collect();
    let part = |raw: &str| raw.split('-').filter(|word| !word.is_empty()).collect::<Vec<_>>().join("-");
    let mut name = mapped.split('/').map(part).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/");
    // Only ASCII is left, so every byte is a character.
    name.truncate(LONGEST);
    let name = name.trim_end_matches(['-', '/']);
    if name.is_empty() || kind.is_empty() { name.to_owned() } else { format!("{kind}/{name}") }
}

struct Generator;

impl App for Generator {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kinds: Vec<Value> = KINDS.iter().map(|(value, title)| json!([value, title])).collect();
        let mut fields = vec![
            kit::field("Dropdown", "type_of_branch", "Type of Branch", screen, json!(""), json!({"options": kinds})),
            kit::field("TextField", "branch_name", "What Is It About?", screen, json!(""), json!({"required": true, "placeholder": "Fix the login page on phones"})),
        ];
        let made = text(screen, "made");
        if !made.is_empty() {
            fields.push(kit::describe("Copied", made));
        }
        let copy = view.submit("Copy Branch Name", "make", Value::Null);
        Page::new("Git Branch Name", kit::form(fields, vec![copy]))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let kind = KINDS.iter().find(|(value, _)| *value == text(form, "type_of_branch")).map_or("", |(value, _)| value);
        let name = branch(kind, text(form, "branch_name"));
        if name.is_empty() {
            screen["made"] = Value::Null;
            return Err(kit::invalid(screen, payload, &[("branch_name", "Use some Latin letters or digits; a branch name is made from those".into())]));
        }
        kit::typed(screen, payload);
        ui::checked(sdk::copy(ctx, &name).await?, "Tezbar could not write to the clipboard")?;
        screen["made"] = json!(name);
        Ok(After::Said("Branch Name Copied".into(), name))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Generator, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_become_branch_names() {
        for (kind, sentence, expected) in [
            ("bug", "Fix the Login page!!", "bug/fix-the-login-page"),
            ("", "  --Already-a--branch-- ", "already-a-branch"),
            ("feature", "JIRA-12/Add ünïcode & more", "feature/jira-12/add-n-code-more"),
            ("chore", "a//b/ /c", "chore/a/b/c"),
            ("chore", "Привет 👋", ""),
            ("bug", "", ""),
            ("", "Исправить bug 7 😀", "bug-7"),
        ] {
            assert_eq!(branch(kind, sentence), expected, "{sentence}");
        }
        let long = branch("feature", &"word ".repeat(100_000));
        assert!(long.len() <= LONGEST + 8 && !long.ends_with('-'), "{long}");
    }
}
