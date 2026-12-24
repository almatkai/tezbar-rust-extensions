use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Route {
    Home(String),
    Search,
    Projects,
    Labels,
    Filters,
    Project(String),
    TaskList {
        key: String,
        title: String,
        value: String,
    },
    Task {
        id: String,
        completed: bool,
    },
    Comments {
        key: String,
        id: String,
    },
    TaskForm(Option<String>),
    MoveTask(String),
    CommentForm {
        key: String,
        id: String,
    },
    ProjectForm,
    CreatedTask,
    CreatedProject,
    Menu,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Action {
    Navigate(Route),
    Back,
    Refresh,
    Settings,
    Open {
        kind: String,
        id: String,
    },
    SaveTask {
        id: Option<String>,
        initial: Value,
        destinations: Value,
    },
    SaveProject {
        parents: Vec<String>,
    },
    MoveTask {
        id: String,
        destinations: Value,
    },
    SaveComment {
        key: String,
        id: String,
    },
    Complete {
        id: String,
        reopen: bool,
    },
    DeleteTask(String),
    Focus(String),
    Unfocus,
}

pub(crate) fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub(crate) fn enabled(value: &Value, key: &str, fallback: bool) -> bool {
    value[key].as_bool().unwrap_or(fallback)
}

pub(crate) fn id(value: &str) -> Result<&str, String> {
    if value.is_empty()
        || value.len() > 128
        || value.starts_with("tmp-")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Todoist returned an invalid item ID.".into());
    }
    Ok(value)
}

pub(crate) fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(crate) fn shorten(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

pub(crate) struct View {
    ids: String,
    pub(crate) actions: Vec<Value>,
    pub(crate) intents: serde_json::Map<String, Value>,
    pub(crate) children: Vec<Value>,
}

impl View {
    pub(crate) fn new() -> Self {
        Self {
            ids: Uuid::new_v4().to_string(),
            actions: Vec::new(),
            intents: serde_json::Map::new(),
            children: Vec::new(),
        }
    }

    pub(crate) fn action(&mut self, title: &str, action: Action) -> String {
        self.add(title, "action", action)
    }

    pub(crate) fn submit(&mut self, title: &str, action: Action) -> String {
        self.add(title, "submit-form", action)
    }

    fn add(&mut self, title: &str, kind: &str, action: Action) -> String {
        let id = format!("{}:{}", self.ids, self.actions.len());
        self.intents.insert(id.clone(), json!(action));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    pub(crate) fn row(&mut self, title: &str, subtitle: &str, actions: &[String]) {
        self.children.push(json!({
            "type":"List.Item",
            "props":{"id":self.children.len().to_string(),"title":shorten(title, 500),
                     "subtitle":shorten(subtitle, 750),"actionIds":actions}
        }));
    }

    pub(crate) fn nav(&mut self, title: &str, subtitle: &str, target: Route) {
        let action = self.action(title, Action::Navigate(target));
        self.row(title, subtitle, &[action]);
    }

    pub(crate) fn menu_item(&mut self, title: &str, action: Option<&str>) {
        self.children
            .push(json!({"type":"MenuBarExtra.Item","props":{"title":title,"actionId":action}}));
    }

    pub(crate) fn finish(self, state: &mut Value, title: &str, kind: &str, props: Value) -> Value {
        state["actions"] = json!(self.intents);
        tezbar_extension_sdk::view(
            title,
            json!({"type":kind,"props":props,"children":self.children}),
            self.actions,
        )
    }
}
