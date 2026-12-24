//! Conventional Comments: two forms whose result is pasted into the app behind the launcher.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const REFERENCE: &str = "https://conventionalcomments.org/";
const STORE: &str = "commit-form";
const LABELS: &[(&str, &str)] = &[
    ("suggestion", "Suggestion"),
    ("question", "Question"),
    ("praise", "Praise"),
    ("nitpick", "Nitpick"),
    ("issue", "Issue"),
    ("thought", "Thought"),
    ("chore", "Chore"),
];

const FORMATS: &[(&str, &str)] = &[
    ("{emoji}{scope} {description}", "♻️ (scope) description"),
    ("{emoji}{scope}: {description}", "♻️ (scope): description"),
    ("{emoji}{type}{scope}: {description}", "♻️ refactor(scope): description"),
    ("{type}{scope}: {description}", "refactor(scope): description"),
];

/// Commit types with their gitmoji. The everyday ones come first.
const TYPES: &[(&str, &str, &str)] = &[
    ("feat", "✨", "a new feature"),
    ("fix", "🐛", "a bug fix"),
    ("docs", "📝", "documentation"),
    ("style", "🎨", "code layout and structure"),
    ("refactor", "♻️", "code change without new behaviour"),
    ("perf", "⚡️", "faster code"),
    ("test", "✅", "tests"),
    ("build", "🔨", "build and development scripts"),
    ("ci", "👷", "continuous integration"),
    ("chore", "💽️", "upkeep outside source and tests"),
    ("revert", "⏪️", "undo an earlier change"),
    ("access", "♿️", "accessibility"),
    ("analytics", "📈", "analytics and tracking"),
    ("animation", "💫", "animations"),
    ("arch", "🏗️", "architecture"),
    ("assets", "🍱", "assets"),
    ("beer", "🍻", "written late at night"),
    ("breaking", "💥", "a breaking change"),
    ("catch", "🥅", "error handling"),
    ("clean", "🗑️", "deprecated code"),
    ("compat", "👽️", "changes in an outside API"),
    ("concurrency", "🧵", "threads and concurrency"),
    ("config", "🔧", "configuration"),
    ("contrib-add", "👥", "contributors"),
    ("data", "🧐", "data exploration"),
    ("db", "🗃️", "database"),
    ("dep-add", "➕", "add a dependency"),
    ("dep-rm", "➖", "remove a dependency"),
    ("dep-up", "📦️", "packages and compiled files"),
    ("deploy", "🚀", "deployment"),
    ("docs-code", "💡", "comments in code"),
    ("downgrade", "⬇️", "older dependency versions"),
    ("dx", "🧑‍💻", "developer experience"),
    ("egg", "🥚", "an easter egg"),
    ("experiment", "⚗️", "an experiment"),
    ("fix-ci", "💚", "repair a failing build"),
    ("flags", "🚩", "feature flags"),
    ("healthcheck", "🩺", "health checks"),
    ("hotfix", "🚑️", "an urgent fix"),
    ("i18n", "🌐", "languages and regions"),
    ("ignore", "🙈", "ignored files"),
    ("inf", "🧱", "infrastructure"),
    ("init", "🎉", "start of a project"),
    ("iphone", "📱", "responsive design"),
    ("license", "📄", "licence"),
    ("lint", "🚨", "compiler and linter warnings"),
    ("log-add", "🔊", "add logs"),
    ("log-rm", "🔇", "remove logs"),
    ("logic", "👔", "business logic"),
    ("merge", "🔀", "merge branches"),
    ("mock", "🤡", "mocks"),
    ("mv", "🚚", "move or rename"),
    ("offline", "✈️", "offline support"),
    ("patch", "🩹", "a small fix"),
    ("poo", "💩", "code to improve later"),
    ("prune", "🔥", "remove code or files"),
    ("pushpin", "📌", "pin dependency versions"),
    ("release", "🔖", "release and version tags"),
    ("rip", "⚰️", "remove dead code"),
    ("roles", "🛂", "roles and permissions"),
    ("rollforward", "⏩️", "roll forward to a version"),
    ("run-build", "🚀️", "trigger a build"),
    ("secrets", "🔐", "secrets"),
    ("security", "🔒️", "security and privacy"),
    ("seed", "🌱", "seed files"),
    ("seo", "🔍️", "search engines"),
    ("snapshot", "📸", "snapshots"),
    ("sponsor", "💸", "sponsorship and money"),
    ("test-fail", "🧪", "a failing test"),
    ("texts", "💬", "texts in the interface"),
    ("types", "🏷️", "types"),
    ("typo", "✏️", "typing mistakes"),
    ("ui", "💄", "interface and styles"),
    ("upgrade", "⬆️", "newer dependency versions"),
    ("ux", "🚸", "ease of use"),
    ("validation", "🦺", "validation"),
    ("wip", "🚧", "work in progress"),
];

fn field<'a>(payload: &'a Value, id: &str) -> &'a str {
    ui::text(&payload["formValues"], id).trim()
}

fn comment(label: &str, subject: &str, content: &str) -> String {
    let head = format!("**{label}**: {subject}");
    if content.is_empty() {
        head
    } else {
        format!("{head}\n{content}")
    }
}

struct Commit<'a> {
    kind: &'a str,
    scope: &'a str,
    description: &'a str,
    body: &'a str,
    /// What stops working, for a breaking change.
    breaking: Option<&'a str>,
    format: &'a str,
}

impl Commit<'_> {
    fn header(&self) -> Option<String> {
        let (kind, emoji, _) = TYPES.iter().find(|(kind, ..)| *kind == self.kind)?;
        // Without a scope or type the emoji stands directly before the colon.
        let spaced = !self.scope.is_empty() || self.format.contains("{type}");
        let (mut out, mut rest) = (String::new(), self.format);
        while let Some((before, after)) = rest.split_once('{') {
            let (token, after) = after.split_once('}')?;
            out.push_str(before);
            match token {
                "emoji" => {
                    out.push_str(emoji);
                    out.push_str(if spaced { " " } else { "" });
                }
                "type" => out.push_str(kind),
                "scope" if self.scope.is_empty() => {}
                "scope" => out.push_str(&format!("({})", self.scope)),
                "description" => out.push_str(self.description),
                _ => return None,
            }
            rest = after;
        }
        Some(out + rest)
    }

    fn message(&self) -> Option<String> {
        let mut parts = vec![self.header()?];
        if !self.body.is_empty() {
            parts.push(self.body.to_owned());
        }
        if let Some(breaking) = self.breaking {
            let mark = if self.format.contains("{emoji}") { "💥️ " } else { "" };
            parts.push(format!("BREAKING CHANGE: {mark}{breaking}"));
        }
        Some(parts.join("\n\n"))
    }
}

fn option(value: &str, title: &str) -> Value {
    ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])
}

fn input(kind: &str, id: &str, title: &str, hint: &str, required: bool) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "placeholder": hint, "required": required}), vec![])
}

fn comment_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [
        view.submit("Paste Comment", "comment", Value::Null),
        view.action("Open Reference Website", "reference", Value::Null),
    ];
    let labels = LABELS.iter().map(|(value, title)| option(value, title)).collect();
    let fields = vec![
        ui::node("Form.Dropdown", json!({"id": "label", "title": "Label", "defaultValue": LABELS[0].0}), labels),
        ui::node("Form.Separator", json!({}), vec![]),
        input("Form.TextField", "subject", "Subject", "The point in one line", true),
        input("Form.TextArea", "content", "Content", "Details, reasons or an example", false),
    ];
    kit::settled(view.finish(state, "Conventional Comment", ui::node("Form", json!({"actionIds": actions}), fields)))
}

async fn commit_form(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let format = FORMATS.iter().map(|(value, _)| *value).find(|value| saved["format"] == *value).unwrap_or(FORMATS[0].0);
    let mut view = View::default();
    let actions = [view.submit("Paste Commit Message", "commit", Value::Null)];
    let toggle = view.callback("breaking", Value::Null);
    let types = TYPES.iter().map(|(kind, emoji, about)| option(kind, &format!("{emoji}  {kind}: {about}"))).collect();
    let formats = FORMATS.iter().map(|(value, title)| option(value, title)).collect();
    let mut fields = vec![
        ui::node("Form.Dropdown", json!({"id": "ccType", "title": "Commit Type", "defaultValue": TYPES[0].0}), types),
        input("Form.TextField", "ccScope", "Scope", "Part of the project, if it helps", false),
        input("Form.TextField", "ccDescription", "Description", "What this commit does", true),
        input("Form.TextArea", "ccBody", "Body", "Why, and anything worth knowing", false),
        ui::node(
            "Form.Checkbox",
            json!({"id": "ccBreakingChange", "title": "Breaking Change", "label": "Existing use stops working", "actionId": toggle}),
            vec![],
        ),
    ];
    if state["breaking"] == true {
        fields.push(input("Form.TextField", "ccBreakingChangeInfo", "Breaking Change Info", "What stops working", true));
    }
    fields.push(ui::node("Form.Dropdown", json!({"id": "ccFormat", "title": "Format", "defaultValue": format}), formats));
    kit::settled(view.finish(state, "Conventional Commit", ui::node("Form", json!({"actionIds": actions}), fields)))
}

async fn paste(ctx: &ExtensionContext, text: &str, done: &str) -> CoreResult {
    kit::effect(ctx, "host.clipboard.pasteText", json!({"text": text})).await?;
    Ok(ui::hud(done))
}

async fn paste_comment(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let (label, subject) = (field(payload, "label"), field(payload, "subject"));
    if !LABELS.iter().any(|(value, _)| *value == label) {
        return Ok(ui::toast("Choose a label", "", false));
    }
    if subject.is_empty() {
        return Ok(ui::toast("Subject is required", "Fill it in and try again.", false));
    }
    paste(ctx, &comment(label, subject, field(payload, "content")), "Comment pasted").await
}

async fn paste_commit(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let missing = |what: &str| Ok(ui::toast(what, "Fill it in and try again.", false));
    let breaking = payload["formValues"]["ccBreakingChange"] == true;
    let commit = Commit {
        kind: field(payload, "ccType"),
        scope: field(payload, "ccScope"),
        description: field(payload, "ccDescription"),
        body: field(payload, "ccBody"),
        breaking: breaking.then(|| field(payload, "ccBreakingChangeInfo")),
        format: field(payload, "ccFormat"),
    };
    if commit.description.is_empty() {
        return missing("Description is required");
    }
    if commit.breaking == Some("") {
        return missing("Breaking change info is required");
    }
    if !FORMATS.iter().any(|(value, _)| *value == commit.format) {
        return missing("Choose a format");
    }
    let (Some(header), Some(message)) = (commit.header(), commit.message()) else {
        return missing("Choose a commit type");
    };
    let format = commit.format.to_owned();
    // The format is only a convenience: losing it must not stop the paste.
    let _ = sdk::update_store(ctx, STORE, move |saved| {
        saved["format"] = json!(format);
        Ok(())
    })
    .await;
    paste(ctx, &message, &ui::clean_line(&header, 200)).await
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let verb = match op {
        "extension:run-command" => {
            state["breaking"] = json!(false);
            String::new()
        }
        "extension:invoke-action" => ui::route(state, payload).map(|(verb, _)| verb).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    match verb.as_str() {
        "reference" => return ui::open_url(ctx, REFERENCE).await,
        "comment" => return paste_comment(ctx, payload).await,
        "commit" => return paste_commit(ctx, payload).await,
        "breaking" => state["breaking"] = json!(payload["formValues"]["value"] == true),
        _ => {}
    }
    Ok(match command {
        "commit" => commit_form(ctx, state).await,
        _ => comment_form(state),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(scope: &str, format: usize) -> Commit<'_> {
        Commit { kind: "fix", scope, description: "Исправить {type}", body: "", breaking: None, format: FORMATS[format].0 }
    }

    #[test]
    fn every_format_with_and_without_a_scope() {
        let headers = |scope: &str| (0..4).filter_map(|i| commit(scope, i).header()).collect::<Vec<_>>();
        assert_eq!(headers("api"), [
            "🐛 (api) Исправить {type}",
            "🐛 (api): Исправить {type}",
            "🐛 fix(api): Исправить {type}",
            "fix(api): Исправить {type}",
        ]);
        assert_eq!(headers(""), [
            "🐛 Исправить {type}",
            "🐛: Исправить {type}",
            "🐛 fix: Исправить {type}",
            "fix: Исправить {type}",
        ]);
    }

    #[test]
    fn body_and_breaking_change_are_separate_paragraphs() {
        let full = Commit { body: "Why", breaking: Some("Old API"), ..commit("", 3) };
        assert_eq!(full.message().unwrap(), "fix: Исправить {type}\n\nWhy\n\nBREAKING CHANGE: Old API");
        let emoji = Commit { breaking: Some("x"), ..commit("", 0) };
        assert!(emoji.message().unwrap().ends_with("\n\nBREAKING CHANGE: 💥️ x"));
    }

    #[test]
    fn unknown_types_and_formats_are_refused() {
        assert_eq!(Commit { kind: "nope", ..commit("", 0) }.message(), None);
        assert_eq!(Commit { format: "{bad} {", ..commit("", 0) }.message(), None);
    }

    #[test]
    fn types_are_unique() {
        let names: std::collections::HashSet<_> = TYPES.iter().map(|t| t.0).collect();
        assert_eq!(names.len(), TYPES.len());
    }

    #[test]
    fn an_empty_comment_body_leaves_no_blank_line() {
        assert_eq!(comment("issue", "Broken", ""), "**issue**: Broken");
        assert_eq!(comment("issue", "Broken", "a\nb"), "**issue**: Broken\na\nb");
    }
}
