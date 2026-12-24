use crate::{array, text};
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

pub struct View<'a> {
    state: &'a mut Value,
    actions: Vec<Value>,
    globals: Vec<String>,
    back: Option<String>,
    revision: u64,
}

impl<'a> View<'a> {
    pub fn new(state: &'a mut Value) -> Self {
        let revision = state["revision"]
            .as_u64()
            .unwrap_or_default()
            .wrapping_add(1);
        state["revision"] = json!(revision);
        state["actions"] = json!({});
        Self {
            state,
            actions: vec![],
            globals: vec![],
            back: None,
            revision,
        }
    }

    pub fn bind(&mut self, title: &str, verb: &str, data: Value, kind: &str) -> String {
        let id = format!("{}:{}", self.revision, self.actions.len());
        self.state["actions"][&id] = json!({"verb":verb,"data":data});
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    pub fn global(&mut self, title: &str, verb: &str, data: Value) -> String {
        let id = self.bind(title, verb, data, "action");
        if verb == "back" {
            self.back = Some(id.clone());
        }
        self.globals.push(id.clone());
        id
    }

    pub fn row(&mut self, title: &str, subtitle: &str, verb: &str, data: Value) -> Value {
        let label = match verb {
            "choose-project" | "choose-create" | "issue-project" => "Choose Project",
            "choose-type" => "Choose Issue Type",
            "choose-filter" => "Run Filter",
            "epic-group" => "Show Group Epics",
            _ => "Show Details",
        };
        let id = self.bind(label, verb, data, "action");
        node(
            "List.Item",
            json!({"id":id,"title":clean(title,250),"subtitle":clean(subtitle,160),"actionIds":[id]}),
            vec![],
        )
    }

    pub fn list(
        mut self,
        title: &str,
        search: Option<(&str, &str)>,
        rows: Vec<Value>,
        next: &str,
    ) -> Value {
        if !next.is_empty() {
            self.global("Next Page", "page", json!(next));
        }
        self.global("Refresh", "refresh", Value::Null);
        self.global("Configure Account", "setup", Value::Null);
        let (query, placeholder) = search.unwrap_or(("", "Filter results"));
        let mut props = json!({"searchText":query,"searchBarPlaceholder":placeholder,
            "filtering":search.is_none(),"__hasServerSearch":search.is_some(),"throttle":search.is_some(),
            "actionIds":self.globals});
        if let Some(back) = self.back {
            props["backActionId"] = json!(back);
        }
        let rows = if rows.is_empty() {
            vec![node(
                "List.EmptyView",
                json!({"title":"No results"}),
                vec![],
            )]
        } else {
            rows
        };
        sdk::view(title, node("List", props, rows), self.actions)
    }

    pub fn detail(mut self, title: &str, markdown: &str, back: bool) -> Value {
        let back_id = back.then(|| self.global("Back", "back", Value::Null));
        let mut props = json!({"markdown":markdown,"actionIds":self.globals});
        if let Some(id) = back_id {
            props["backActionId"] = json!(id);
        }
        sdk::view(title, node("Detail", props, vec![]), self.actions)
    }

    pub fn form(mut self, title: &str, children: Vec<Value>, label: &str, verb: &str) -> Value {
        let submit = self.bind(label, verb, Value::Null, "submit-form");
        // beta.24 chooses a Form's primary action from the array order.
        self.actions.rotate_right(1);
        self.globals.insert(0, submit);
        let back = self.global("Back", "back", Value::Null);
        sdk::view(
            title,
            node(
                "Form",
                json!({"actionIds":self.globals,"backActionId":back}),
                children,
            ),
            self.actions,
        )
    }
}

pub fn field(id: &str, title: &str, value: &str, kind: &str, required: bool) -> Value {
    let mut props = json!({"id":id,"title":title,"required":required});
    if !value.is_empty() {
        props["defaultValue"] = json!(value);
    }
    node(kind, props, vec![])
}

pub fn input(id: &str, title: &str, value: &str, required: bool) -> Value {
    field(id, title, value, "Form.TextField", required)
}

pub fn dropdown(id: &str, title: &str, value: &str, options: &[(String, String)]) -> Value {
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"required":!options.iter().any(|(id,_)| id.is_empty()),"defaultValue":value}),
        options
            .iter()
            .map(|(id, title)| {
                node(
                    "Form.Dropdown.Item",
                    json!({"title":title,"value":id}),
                    vec![],
                )
            })
            .collect(),
    )
}

pub fn clean(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

// Details contain provider-supplied plain text. Escape it before handing it to the host renderer.
pub fn markdown(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars().take(8000) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '~' | '|' | '!'
            | '+' | '-' | '.' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("  \n"),
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn heading(title: &str, content: &str) -> String {
    format!("# {}\n\n{}", markdown(title), markdown(content))
}

pub fn adf(value: &str) -> Value {
    let paragraphs: Vec<_> = value
        .lines()
        .map(|line| {
            let content = if line.is_empty() {
                json!([])
            } else {
                json!([{"type":"text","text":line}])
            };
            json!({"type":"paragraph","content":content})
        })
        .collect();
    json!({"type":"doc","version":1,"content":paragraphs})
}

pub fn adf_text(node: &Value) -> String {
    fn visit(node: &Value, out: &mut String, depth: u8) {
        if depth > 25 || out.len() > 8000 {
            return;
        }
        if let Some(value) = node.as_str() {
            out.push_str(&value.chars().take(8000).collect::<String>());
            return;
        }
        if text(node, "type") == "text" {
            visit(&node["text"], out, depth + 1);
        }
        for child in array(node, "content") {
            visit(child, out, depth + 1);
        }
        if matches!(
            text(node, "type"),
            "paragraph" | "heading" | "hardBreak" | "listItem"
        ) {
            out.push('\n');
        }
    }
    let mut result = String::new();
    visit(node, &mut result, 0);
    result
}

pub fn toast(mut result: Value, success: bool, title: &str, message: &str) -> Value {
    result["effects"] = json!([{"kind":"toast","style":if success {"success"} else {"failure"},
        "title":title,"message":message}]);
    result
}
