use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk as sdk;

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

#[derive(Default)]
pub struct View {
    routes: Map<String, Value>,
    actions: Vec<Value>,
    globals: Vec<String>,
    back: Option<String>,
}

impl View {
    pub fn action(&mut self, title: &str, verb: &str, data: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"data":data}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":"action"}));
        id
    }

    pub fn global(&mut self, title: &str, verb: &str, data: Value) {
        let id = self.action(title, verb, data);
        if verb == "back" {
            self.back = Some(id.clone());
        }
        self.globals.push(id);
    }

    pub fn row(&mut self, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
        node(
            "List.Item",
            json!({"id":actions.first(),"title":clean(title,180),
            "subtitle":clean(subtitle,140),"actionIds":actions}),
            vec![],
        )
    }

    pub fn list(
        self,
        state: &mut Value,
        title: &str,
        query: Option<&str>,
        mut rows: Vec<Value>,
        empty: &str,
    ) -> Value {
        if rows.is_empty() {
            rows.push(node("List.EmptyView", json!({"title":empty}), vec![]));
        }
        self.render(state, title, "List", json!({
            "searchText":query,"searchBarPlaceholder":"Search",
            "filtering":query.is_none(),"__hasServerSearch":query.is_some(),"throttle":query.is_some()
        }), rows)
    }

    pub fn detail(self, state: &mut Value, title: &str, content: &str) -> Value {
        self.render(
            state,
            title,
            "Detail",
            json!({"markdown":markdown(content)}),
            vec![],
        )
    }

    pub fn render(
        self,
        state: &mut Value,
        title: &str,
        kind: &str,
        mut props: Value,
        children: Vec<Value>,
    ) -> Value {
        let mut ids = props["actionIds"].as_array().cloned().unwrap_or_default();
        ids.extend(self.globals.iter().map(|id| json!(id)));
        if !ids.is_empty() {
            props["actionIds"] = json!(ids);
        }
        if let Some(back) = self.back {
            props["backActionId"] = json!(back);
        }
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, node(kind, props, children), self.actions)
    }
}

pub fn clean(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(limit)
        .collect()
}

pub fn markdown(text: &str) -> String {
    let mut out = String::new();
    for character in text.chars().take(32_000) {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '~' | '|' | '!'
            | '+' | '-' | '.' => {
                out.push('\\');
                out.push(character);
            }
            '\n' => out.push_str("  \n"),
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}
