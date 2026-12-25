//! VueUse Functions: the function list that VueUse publishes, with links to the documentation.
use crate::{
    files::{self, Public},
    kit::{self, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LIST: Public = Public {
    name: "vueuse.json",
    url: "https://cdn.jsdelivr.net/npm/@vueuse/metadata/index.json",
    limit: 4 * 1024 * 1024,
    days: 3,
    good: |text| !functions(text).is_empty(),
};

struct Functions;

/// The public functions, as they are shown. Entries without a page of their own are left out.
fn functions(raw: &str) -> Vec<Value> {
    let data: Value = serde_json::from_str(raw).unwrap_or_default();
    let entry = |function: &Value| {
        let name = ui::clean_line(text(function, "name"), 100);
        let page = [text(function, "docs"), text(function, "external")].into_iter().find_map(web::safe_link)?;
        if name.is_empty() || function["internal"] == true {
            return None;
        }
        Some(json!({
            "name": name, "page": page, "package": ui::clean_line(text(function, "package"), 40),
            "about": ui::clean_line(text(function, "description"), 300),
            "group": ui::clean_line(text(function, "category"), 60),
            "alias": kit::strings(&function["alias"]).join(", "),
            "old": function["deprecated"] == true,
        }))
    };
    kit::array(&data["functions"]).iter().filter_map(entry).collect()
}

impl App for Functions {
    fn home(&self, _: &Value) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        // Typing only filters; Refresh is the one way to ask the server again.
        let again = screen["again"].take() == true;
        if again || screen["all"].is_null() {
            screen["all"] = Value::Array(functions(&files::public(ctx, &LIST, again).await?));
        }
        Ok(())
    }

    fn frame(&self, screen: &Value, _: &mut View) -> Value {
        kit::searched(screen, "Search VueUse functions")
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let fits = |f: &&Value| kit::matches(query, &["name", "about", "group", "package", "alias"].map(|part| text(f, part)));
        let mut groups: Vec<(&str, Vec<Value>)> = vec![];
        for function in kit::array(&screen["all"]).iter().filter(fits) {
            let (name, page, group) = (text(function, "name"), text(function, "page"), text(function, "group"));
            let actions = vec![view.action("Open Documentation", "open", page), kit::copy(view, "Copy Link", page, "Link Copied"), again(view)];
            let old = if function["old"] == true { "Deprecated" } else { "" };
            let item = kit::row(name, name, text(function, "about"), "raycast-code", &[old, text(function, "package")], actions);
            match groups.iter_mut().find(|(known, _)| *known == group) {
                Some((_, items)) => items.push(item),
                None => groups.push((group, vec![item])),
            }
        }
        let mut children: Vec<Value> = groups.into_iter().map(|(group, items)| ui::section(group, items)).collect();
        if children.is_empty() {
            let ids = [again(view)];
            children.push(ui::empty("List.EmptyView", "No Matching Function", "Try part of the name or of the description.", &ids));
        }
        ("VueUse Functions".into(), ui::node("List", self.frame(screen, view), children))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "again" {
            screen["again"] = json!(true);
            return Ok(After::Reload);
        }
        Ok(After::Redraw)
    }
}

fn again(view: &mut View) -> String {
    let id = view.action("Refresh", "again", Value::Null);
    kit::key(view, &["cmd"], "r");
    id
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Functions, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_published_list_is_read_defensively() {
        let raw = json!({"functions": [
            {"name": "useMouse", "package": "core", "docs": "https://vueuse.org/core/useMouse/", "category": "Sensors", "description": "reactive\nmouse", "alias": ["x", 1]},
            {"name": "useHead", "external": "https://github.com/vueuse/head#api"},
            {"name": "utils"}, {"name": "hidden", "docs": "https://vueuse.org/a", "internal": true},
            {"name": "bad", "docs": "javascript:alert(1)"}, {"docs": "https://vueuse.org/b"}, null, 5
        ]});
        let found = functions(&raw.to_string());
        assert_eq!(found.iter().map(|f| text(f, "name")).collect::<Vec<_>>(), ["useMouse", "useHead"]);
        assert_eq!((text(&found[0], "about"), text(&found[0], "alias")), ("reactive mouse", "x"));
        for bad in ["", "{", "[]", "null", "{\"functions\": 1}"] {
            assert!(functions(bad).is_empty(), "{bad}");
        }
    }
}
