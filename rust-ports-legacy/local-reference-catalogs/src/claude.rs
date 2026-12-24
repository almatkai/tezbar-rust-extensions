use crate::{node, section, transfer, View};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const DATA: &[&str] = &[
    include_str!("../claude-code-cheatsheet/upstream/src/data/basic-commands.json"),
    include_str!("../claude-code-cheatsheet/upstream/src/data/cli-flags.json"),
    include_str!("../claude-code-cheatsheet/upstream/src/data/slash-commands.json"),
    include_str!("../claude-code-cheatsheet/upstream/src/data/thinking-keywords.json"),
    include_str!("../claude-code-cheatsheet/upstream/src/data/settings.json"),
    include_str!("../claude-code-cheatsheet/upstream/src/data/environment.json"),
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    id: String,
    title: String,
    #[serde(default)]
    commands: Vec<Command>,
    #[serde(default)]
    thinking_keywords: Vec<Keyword>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    id: String,
    name: String,
    description: String,
    usage: String,
    example: Option<String>,
    alternative: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    deprecated: bool,
    #[serde(default)]
    warning: bool,
    #[serde(default)]
    is_new: bool,
}

#[derive(Deserialize)]
struct Keyword {
    keyword: String,
    description: String,
    budget: String,
    tokens: u32,
    example: Option<String>,
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Command(&'a Command),
    Keyword(&'a Keyword),
}

impl Entry<'_> {
    fn id(self) -> String {
        match self {
            Self::Command(c) => c.id.clone(),
            Self::Keyword(k) => format!("keyword:{}", k.keyword),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Command(c) => &c.name,
            Self::Keyword(k) => &k.keyword,
        }
    }

    fn transfer_text(&self) -> &str {
        match self {
            Self::Command(c) => &c.usage,
            Self::Keyword(k) => &k.keyword,
        }
    }

    fn description(&self) -> &str {
        match self {
            Self::Command(c) => &c.description,
            Self::Keyword(k) => &k.description,
        }
    }

    fn matches(self, query: &str) -> bool {
        self.name().to_lowercase().contains(query)
            || self.description().to_lowercase().contains(query)
            || match self {
                Self::Command(c) => c.tags.iter().any(|tag| tag.to_lowercase().contains(query)),
                Self::Keyword(k) => k.budget.to_lowercase().contains(query),
            }
    }

    fn example(&self) -> Option<&str> {
        match self {
            Self::Command(c) => c.example.as_deref().filter(|s| *s != c.usage),
            Self::Keyword(k) => k.example.as_deref(),
        }
    }

    fn markdown(self) -> String {
        let mut markdown = format!("# {}\n\n{}", self.name(), self.description());
        match self {
            Self::Command(c) => {
                markdown.push_str(&format!("\n\n## Usage\n\n```\n{}\n```", c.usage));
                if c.deprecated {
                    let alternative = c
                        .alternative
                        .as_deref()
                        .unwrap_or("See current Claude Code documentation.");
                    markdown.push_str(&format!("\n\n**Deprecated.** {alternative}"));
                }
                if c.warning {
                    markdown.push_str("\n\n**Caution.** Review this command before use.");
                }
                if !c.tags.is_empty() {
                    markdown.push_str(&format!("\n\n**Tags** · {}", c.tags.join(", ")));
                }
            }
            Self::Keyword(k) => {
                markdown.push_str(&format!(
                    "\n\n**Budget** · {} ({} tokens)",
                    k.budget, k.tokens
                ));
            }
        }
        if let Some(example) = self.example() {
            markdown.push_str(&format!("\n\n## Example\n\n```\n{example}\n```"));
        }
        markdown
    }
}

impl Section {
    fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        self.commands
            .iter()
            .map(Entry::Command)
            .chain(self.thinking_keywords.iter().map(Entry::Keyword))
    }
}

fn catalog() -> &'static [Section] {
    static SECTIONS: OnceLock<Vec<Section>> = OnceLock::new();
    SECTIONS.get_or_init(|| {
        DATA.iter()
            .map(|section| {
                serde_json::from_str(section).expect("bundled Claude Code reference is valid")
            })
            .collect()
    })
}

fn entry_by_id(id: &str) -> Option<Entry<'static>> {
    catalog()
        .iter()
        .flat_map(Section::entries)
        .find(|entry| entry.id() == id)
}

fn transfer_actions(view: &mut View, entry: Entry<'_>, detail: bool) -> Vec<String> {
    let (copy, paste) = match (entry, detail) {
        (Entry::Command(_), true) => ("Copy Usage", "Paste Usage"),
        (Entry::Command(_), false) => ("Copy to Clipboard", "Paste Command"),
        (Entry::Keyword(_), _) => ("Copy Keyword", "Paste Keyword"),
    };
    let id = entry.id();
    let mut actions = vec![
        view.action(copy, "Action.CopyToClipboard", "copy", id.as_str()),
        view.shortcut_action(paste, "Action.Paste", "paste", &id, &["cmd", "shift"], "p"),
    ];
    if detail && entry.example().is_some() {
        let modifiers = &["cmd", "shift", "opt"];
        actions.push(view.shortcut_action(
            "Copy Example",
            "Action.CopyToClipboard",
            "copy-example",
            &id,
            modifiers,
            "c",
        ));
        actions.push(view.shortcut_action(
            "Paste Example",
            "Action.Paste",
            "paste-example",
            &id,
            modifiers,
            "p",
        ));
    }
    actions
}

fn row(view: &mut View, entry: Entry<'_>) -> Value {
    let mut actions = transfer_actions(view, entry, false);
    let id = entry.id();
    actions.push(view.action("Show Details", "Action.Push", "show", id.as_str()));
    let mut accessories = Vec::new();
    match entry {
        Entry::Command(c) => {
            for (present, text, color) in [
                (c.deprecated, "Deprecated", "Red"),
                (c.warning, "Caution", "Orange"),
                (c.is_new, "New", "Green"),
            ] {
                if present {
                    accessories.push(json!({"tag":{"value":text,"color":color}}));
                }
            }
        }
        Entry::Keyword(k) => accessories.push(json!({"text":format!("{} tokens", k.tokens)})),
    }
    node(
        "List.Item",
        json!({
            "id":id,"title":entry.name(),"subtitle":entry.description(),
            "actionIds":actions,"accessories":accessories
        }),
        vec![],
    )
}

fn render(state: &mut Value) -> Value {
    let mut view = View::default();
    if let Some(entry) = state["detail"].as_str().and_then(entry_by_id) {
        let back = view.register("back", Value::Null);
        let actions = transfer_actions(&mut view, entry, true);
        let root = node(
            "Detail",
            json!({
                "markdown":entry.markdown(),"backActionId":back,"actionIds":actions
            }),
            vec![],
        );
        return view.finish(entry.name(), root, state);
    }

    let category = state["category"].as_str().unwrap_or("all");
    let query = state["query"].as_str().unwrap_or("").trim().to_lowercase();
    let mut categories = vec![node(
        "List.Dropdown.Item",
        json!({"title":"All Categories","value":"all"}),
        vec![],
    )];
    let mut children = Vec::new();
    for group in catalog() {
        categories.push(node(
            "List.Dropdown.Item",
            json!({"title":group.title,"value":group.id}),
            vec![],
        ));
        if category == "all" || category == group.id {
            let rows: Vec<_> = group
                .entries()
                .filter(|entry| entry.matches(&query))
                .map(|entry| row(&mut view, entry))
                .collect();
            if !rows.is_empty() {
                children.push(section(&group.title, rows));
            }
        }
    }
    if children.is_empty() {
        children.push(node(
            "List.EmptyView",
            json!({"title":"No matching commands or keywords"}),
            vec![],
        ));
    }
    let dropdown = node(
        "List.Dropdown",
        json!({
            "tooltip":"Select category","value":category,"actionId":view.register("category", Value::Null)
        }),
        categories,
    );
    let root = node(
        "List",
        json!({
            "filtering":false,"__hasServerSearch":true,"searchText":state["query"],
            "searchBarPlaceholder":"Search commands and keywords","searchBarAccessory":dropdown
        }),
        children,
    );
    view.finish("Claude Code Cheatsheet", root, state)
}

pub async fn handle(
    ctx: &ExtensionContext,
    state: &mut Value,
    route: &Value,
    payload: &Value,
) -> CoreResult {
    let value = route["value"].as_str().unwrap_or("");
    match route["verb"].as_str() {
        Some(verb @ ("copy" | "paste" | "copy-example" | "paste-example")) => {
            let entry = entry_by_id(value).ok_or("Reference entry not found")?;
            let text = if verb.ends_with("-example") {
                entry
                    .example()
                    .ok_or("This reference entry has no example")?
            } else {
                entry.transfer_text()
            };
            transfer(ctx, text, verb.starts_with("paste")).await?;
            return Ok(sdk::unchanged());
        }
        Some("show") => state["detail"] = json!(value),
        Some("back") => state["detail"] = Value::Null,
        Some("category") => {
            let selected = payload["value"]
                .as_str()
                .or_else(|| payload["formValues"]["value"].as_str())
                .ok_or("Choose a category")?;
            if selected != "all" && !catalog().iter().any(|group| group.id == selected) {
                return Err("Unknown category".into());
            }
            state["category"] = json!(selected);
        }
        None => {}
        Some(_) => return Err("Unknown action".into()),
    }
    Ok(render(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_exact_bundled_categories_and_unique_entry_ids() {
        assert_eq!(
            catalog().iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            [
                "basic",
                "flag",
                "slash",
                "thinking",
                "settings",
                "environment"
            ]
        );
        let ids: Vec<_> = catalog()
            .iter()
            .flat_map(Section::entries)
            .map(Entry::id)
            .collect();
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), unique.len());
        let mut state = json!({"query":"anthropic_api_key","category":"environment"});
        let view = render(&mut state);
        assert_eq!(
            view["root"]["children"][0]["children"][0]["props"]["title"],
            "ANTHROPIC_API_KEY"
        );
    }
}
