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
    pub fn bind(&mut self, title: &str, verb: &str, data: Value, kind: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"data":data}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    pub fn action(&mut self, title: &str, verb: &str, data: Value) -> String {
        self.bind(title, verb, data, "action")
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

    pub fn form(
        mut self,
        state: &mut Value,
        title: &str,
        fields: Vec<Value>,
        label: &str,
        verb: &str,
    ) -> Value {
        let submit = self.bind(label, verb, Value::Null, "submit-form");
        self.actions.rotate_right(1);
        self.globals.insert(0, submit);
        self.render(state, title, "Form", json!({}), fields)
    }

    fn render(
        self,
        state: &mut Value,
        title: &str,
        kind: &str,
        mut props: Value,
        children: Vec<Value>,
    ) -> Value {
        props["actionIds"] = json!(self.globals);
        if let Some(back) = self.back {
            props["backActionId"] = json!(back);
        }
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, node(kind, props, children), self.actions)
    }
}

pub fn field(id: &str, title: &str, value: &str, kind: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"defaultValue":value,"required":required}),
        vec![],
    )
}

pub fn input(id: &str, title: &str, value: &str, required: bool) -> Value {
    field(id, title, value, "Form.TextField", required)
}

pub fn area(id: &str, title: &str, value: &str, required: bool) -> Value {
    field(id, title, value, "Form.TextArea", required)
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

pub fn error_toast(message: &str) -> Value {
    let mut result = sdk::unchanged();
    result["effects"] =
        json!([{"kind":"toast","style":"failure","title":"Action failed","message":message}]);
    result
}

pub fn links(view: &mut View, label: &str, url: &url::Url) -> Vec<String> {
    vec![
        view.action(label, "open", json!(url.as_str())),
        view.action("Copy URL", "copy", json!(url.as_str())),
    ]
}

pub fn dropdown(id: &str, title: &str, value: &str, options: Vec<(String, String)>) -> Value {
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"defaultValue":value}),
        options
            .into_iter()
            .map(|(value, title)| {
                node(
                    "Form.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    )
}
