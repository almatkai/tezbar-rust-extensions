//! Conventional Commits: prefixes to paste, and a short description of the format.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const PREFIXES: &[(&str, &str, &str)] = &[
    ("feat", "Feature", "Adds something new"),
    ("fix", "Bug Fix", "Repairs something broken"),
    ("docs", "Documentation", "Touches only the documentation"),
    ("style", "Style", "Formatting that does not change what the code does"),
    ("refactor", "Code Refactoring", "Reorganized code without a new feature or a fix"),
    ("perf", "Performance Improvements", "Makes the code faster or lighter"),
    ("test", "Tests", "Adds or corrects tests"),
    ("build", "Build", "Build tools or dependencies"),
    ("ci", "Continuous Integration", "Pipeline configuration and scripts"),
    ("chore", "Chore", "Upkeep outside the source and the tests"),
    ("revert", "Revert", "Takes back an earlier commit"),
];
const SPECIFICATION: &str = "https://www.conventionalcommits.org/en/v1.0.0/";
const TEMPLATE: &str = "<type>(<scope>): <description>\n\n<body>\n\n<footer>";
const GUIDE: &str = "# Commit Message Structure

A commit message starts with a type, so that people and release tools can see at once what kind of change it is.

```
<type>[(scope)][!]: <description>

[body]

[footers]
```

- **Type**: `feat` for a feature, `fix` for a bug fix, or another agreed word such as `docs` or `chore`.
- **Scope**: the part of the code, in parentheses. Optional.
- **Description**: one short line about the change.
- **Body**: more detail after an empty line. Optional.
- **Footers**: lines such as `Refs: #42` after another empty line. Optional.

## Version numbers

With semantic versioning, `fix` raises the patch number, `feat` the minor number, and a breaking change the major number.

## Breaking changes

Put `!` before the colon, or add a `BREAKING CHANGE:` footer. Any type can carry one.

```
feat(api)!: require a token for every request

BREAKING CHANGE: anonymous requests now get status 401
```

## More examples

```
fix(parser): accept empty lines at the end of a file
```

```
revert: use the old cache again

Refs: 1a2b3c4
```
";

fn prefixes(state: &mut Value) -> Value {
    let mut view = View::default();
    let rows = PREFIXES
        .iter()
        .map(|(prefix, title, about)| {
            let text = format!("{prefix}: ");
            let actions = vec![view.action("Paste Prefix", "paste", text.as_str()), view.action("Copy Prefix", "copy", text.as_str())];
            let mut row = ui::list_item(prefix, title, about, None, actions);
            row["props"]["accessories"] = json!([{"tag": format!("{prefix}:")}]);
            row["props"]["keywords"] = json!([prefix]);
            row
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search commit types"}), rows);
    shared::finish(view, state, "Conventional Commits", root)
}

fn guide(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.action("Copy Template", "copy", TEMPLATE), view.action("Open Specification", "open", SPECIFICATION)];
    let root = ui::node("Detail", json!({"navigationTitle": "Commit Message Structure", "markdown": GUIDE, "actionIds": actions}), vec![]);
    shared::finish(view, state, "Commit Message Structure", root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let action = match op {
        "extension:run-command" => None,
        "extension:invoke-action" => ui::route(state, payload),
        _ => return Ok(sdk::unchanged()),
    };
    let (verb, data) = action.unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "paste" => shared::paste(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "open" => ui::open_url(ctx, text).await,
        _ if command == "commit-message-structure" => Ok(guide(state)),
        _ => Ok(prefixes(state)),
    }
}
