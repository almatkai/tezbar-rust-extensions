use crate::{Action, SessionState};
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;

pub const ROWS: usize = 50;

pub struct View {
    generation: u64,
    revision: u64,
    pub bindings: Vec<Action>,
    actions: Vec<Value>,
    globals: Vec<String>,
    back: Option<String>,
}

impl View {
    pub(crate) fn new(session: &mut SessionState, can_go_back: bool) -> Self {
        session.revision += 1;
        let mut view = Self {
            generation: session.generation,
            revision: session.revision,
            bindings: vec![],
            actions: vec![],
            globals: vec![],
            back: None,
        };
        if can_go_back {
            view.back = Some(view.global("Back", Action::Back));
        }
        view
    }

    pub fn callback(&mut self, action: Action) -> String {
        let id = format!("{}:{}:{}", self.generation, self.revision, self.bindings.len());
        self.bindings.push(action);
        id
    }

    fn bind(&mut self, title: &str, action: Action, kind: &str) -> String {
        let id = self.callback(action);
        self.actions
            .push(json!({"id": id, "title": title, "kind": kind}));
        id
    }

    pub fn global(&mut self, title: &str, action: Action) -> String {
        let id = self.bind(title, action, "action");
        self.globals.push(id.clone());
        id
    }

    pub fn row(&mut self, title: &str, subtitle: &str, label: &str, action: Action) -> Value {
        self.row_actions(title, subtitle, vec![], vec![(label.to_owned(), action)])
    }

    pub fn row_actions(
        &mut self,
        title: &str,
        subtitle: &str,
        accessories: Vec<Value>,
        actions: Vec<(String, Action)>,
    ) -> Value {
        let row_id = format!("{}:{}:row:{}", self.generation, self.revision, self.bindings.len());
        let action_ids: Vec<String> = actions
            .into_iter()
            .map(|(label, action)| self.bind(&label, action, "action"))
            .collect();
        let mut props = json!({
            "id": row_id,
            "title": clean(title, 180),
            "subtitle": clean(subtitle, 120),
            "actionIds": action_ids,
        });
        if !accessories.is_empty() {
            props["accessories"] = Value::Array(accessories);
        }
        node("List.Item", props, vec![])
    }

    pub fn search_dropdown(
        &mut self,
        tooltip: &str,
        selected: &str,
        options: &[(String, String)],
        action: Action,
    ) -> Value {
        let cb = self.callback(action);
        let children = options
            .iter()
            .map(|(value, title)| {
                node(
                    "List.Dropdown.Item",
                    json!({"value": value, "title": clean(title, 100)}),
                    vec![],
                )
            })
            .collect();
        node(
            "List.Dropdown",
            json!({"tooltip": tooltip, "value": selected, "actionId": cb}),
            children,
        )
    }

    pub fn list(self, title: &str, rows: Vec<Value>, search: Option<&str>, empty: &str) -> Value {
        let placeholder = if search.is_some() {
            "Search"
        } else {
            "Filter this page"
        };
        self.list_with(
            title,
            rows,
            placeholder,
            search,
            search.is_some(),
            None,
            empty,
            "",
        )
    }

    pub fn list_with(
        self,
        title: &str,
        items: Vec<Value>,
        placeholder: &str,
        search: Option<&str>,
        server_search: bool,
        accessory: Option<Value>,
        empty_title: &str,
        empty_desc: &str,
    ) -> Value {
        self.list_with_bindings(
            title,
            items,
            placeholder,
            search,
            server_search,
            accessory,
            empty_title,
            empty_desc,
        )
        .0
    }

    pub fn list_with_bindings(
        self,
        title: &str,
        items: Vec<Value>,
        placeholder: &str,
        search: Option<&str>,
        server_search: bool,
        accessory: Option<Value>,
        empty_title: &str,
        empty_desc: &str,
    ) -> (Value, Vec<Action>) {
        let mut props = self.props();
        props["searchBarPlaceholder"] = json!(placeholder);
        props["searchText"] = json!(search.unwrap_or_default());
        props["filtering"] = json!(!server_search);
        props["__hasServerSearch"] = json!(server_search);
        props["throttle"] = json!(server_search);
        if let Some(acc) = accessory {
            props["searchBarAccessory"] = acc;
        }
        let children = if items.is_empty() {
            let mut empty_props = json!({"title": empty_title});
            if !empty_desc.is_empty() {
                empty_props["description"] = json!(empty_desc);
            }
            vec![node("List.EmptyView", empty_props, vec![])]
        } else {
            items
        };
        let rendered = sdk::view(title, node("List", props, children), self.actions);
        (rendered, self.bindings)
    }

    pub fn detail(self, title: &str, content: &str) -> Value {
        let body = format!("# {}\n\n{}", markdown(title), markdown(content));
        self.detail_markdown(title, &body)
    }

    pub fn detail_markdown(self, title: &str, raw_markdown: &str) -> Value {
        self.detail_markdown_bindings(title, raw_markdown).0
    }

    pub fn detail_markdown_bindings(
        self,
        title: &str,
        raw_markdown: &str,
    ) -> (Value, Vec<Action>) {
        let mut props = self.props();
        props["markdown"] = json!(raw_markdown);
        let rendered = sdk::view(title, node("Detail", props, vec![]), self.actions);
        (rendered, self.bindings)
    }

    pub fn form(
        self,
        title: &str,
        fields: Vec<Value>,
        label: &str,
        action: Action,
    ) -> Value {
        self.form_with_bindings(title, fields, label, action).0
    }

    pub fn form_with_bindings(
        mut self,
        title: &str,
        fields: Vec<Value>,
        label: &str,
        action: Action,
    ) -> (Value, Vec<Action>) {
        let submit = self.bind(label, action, "submit-form");
        // beta.24 renders the first action as the form's submit button.
        self.actions.rotate_right(1);
        self.globals.insert(0, submit);
        let rendered = sdk::view(title, node("Form", self.props(), fields), self.actions);
        (rendered, self.bindings)
    }

    fn props(&self) -> Value {
        let mut props = json!({"actionIds": self.globals});
        if let Some(back) = &self.back {
            props["backActionId"] = json!(back);
        }
        props
    }
}

pub fn section(title: &str, subtitle: &str, rows: Vec<Value>) -> Value {
    let mut props = json!({"title": clean(title, 120)});
    if !subtitle.is_empty() {
        props["subtitle"] = json!(clean(subtitle, 80));
    }
    node("List.Section", props, rows)
}

pub fn accessory_text(text: &str) -> Value {
    json!({"text": clean(text, 60)})
}

pub fn accessory_tag(text: &str) -> Value {
    json!({"tag": clean(text, 40)})
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub fn field(id: &str, title: &str, kind: &str, required: bool) -> Value {
    node(kind, json!({"id": id, "title": title, "required": required}), vec![])
}

pub fn field_with(
    id: &str,
    title: &str,
    kind: &str,
    placeholder: &str,
    required: bool,
    default_value: Option<&str>,
) -> Value {
    let mut props = json!({
        "id": id,
        "title": title,
        "placeholder": placeholder,
        "required": required,
    });
    if let Some(val) = default_value {
        props["defaultValue"] = json!(val);
    }
    node(kind, props, vec![])
}

pub fn description(text: &str) -> Value {
    node("Form.Description", json!({"text": clean(text, 400)}), vec![])
}

pub fn dropdown(id: &str, title: &str, options: &[(&str, &str)]) -> Value {
    let owned: Vec<(String, String)> = options
        .iter()
        .map(|(v, t)| ((*v).to_owned(), (*t).to_owned()))
        .collect();
    let selected = owned.first().map(|(v, _)| v.as_str()).unwrap_or("");
    dropdown_with(id, title, selected, &owned, None)
}

pub fn dropdown_with(
    id: &str,
    title: &str,
    selected: &str,
    options: &[(String, String)],
    on_change: Option<String>,
) -> Value {
    let fallback;
    let items: &[(String, String)] = if options.is_empty() {
        fallback = vec![("".to_owned(), "None available".to_owned())];
        &fallback
    } else {
        options
    };
    let effective = if items.iter().any(|(v, _)| v == selected) {
        selected
    } else {
        items[0].0.as_str()
    };
    let mut props = json!({
        "id": id,
        "title": title,
        "defaultValue": effective,
    });
    if let Some(cb) = on_change {
        props["value"] = json!(effective);
        props["actionId"] = json!(cb);
    }
    node(
        "Form.Dropdown",
        props,
        items
            .iter()
            .map(|(value, title)| {
                node(
                    "Form.Dropdown.Item",
                    json!({"value": value, "title": clean(title, 120)}),
                    vec![],
                )
            })
            .collect(),
    )
}

pub fn clean(text: &str, limit: usize) -> String {
    text.chars().filter(|ch| !ch.is_control()).take(limit).collect()
}

pub fn markdown(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().take(6000) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("  \n"),
            c if c.is_control() => (),
            c => {
                if c.is_ascii_punctuation() {
                    out.push('\\');
                }
                out.push(c);
            }
        }
    }
    out
}

pub fn html_to_text(html: &str) -> String {
    let with_breaks = html
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("</p>", "\n")
        .replace("</li>", "\n")
        .replace("<li>", "- ");
    let mut plain = String::with_capacity(with_breaks.len());
    let mut in_tag = false;
    for ch in with_breaks.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }
    plain
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_owned()
}

pub fn toast(title: &str, message: &str, success: bool) -> Value {
    with_toast(sdk::unchanged(), title, message, success)
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = json!([{
        "kind": "toast",
        "style": if success { "success" } else { "failure" },
        "title": title,
        "message": message,
    }]);
    reply
}
