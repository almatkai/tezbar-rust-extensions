use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{unchanged, ExtensionContext};
use uuid::Uuid;

pub(crate) fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub(crate) fn input<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a str, String> {
    let text = string(value, key);
    if text.chars().count() > max || text.contains('\0') {
        return Err(format!(
            "{key} exceeds the supported length or contains a NUL character."
        ));
    }
    Ok(text)
}

pub(crate) fn title<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    let title = input(value, key, 500)?.trim();
    if title.is_empty() {
        return Err("Enter a title.".into());
    }
    Ok(title)
}

pub(crate) fn date(value: &str) -> Result<Option<chrono::NaiveDate>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| "Enter dates as YYYY-MM-DD.")?;
    if date.to_string() != value {
        return Err("Enter dates as YYYY-MM-DD.".into());
    }
    Ok(Some(date))
}

pub(crate) fn field(id: &str, title: &str, value: &str, required: bool, multiline: bool) -> Value {
    let kind = if multiline {
        "Form.TextArea"
    } else {
        "Form.TextField"
    };
    json!({"type":kind,"props":{"id":id,"title":title,"defaultValue":value,"required":required}})
}

pub(crate) fn dropdown(id: &str, title: &str, value: &str, choices: &[(&str, &str)]) -> Value {
    let children: Vec<_> = choices
        .iter()
        .map(|(id, name)| json!({"type":"Form.Dropdown.Item","props":{"value":id,"title":name}}))
        .collect();
    json!({"type":"Form.Dropdown","props":{"id":id,"title":title,"defaultValue":value},"children":children})
}

pub(crate) fn invoke<A: DeserializeOwned>(payload: &Value, state: &Value) -> Result<A, String> {
    serde_json::from_value(state["actions"][string(payload, "actionId")].clone())
        .map_err(|_| "This action has expired. Reload the command and try again.".into())
}

pub(crate) async fn confirmed(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
) -> Result<bool, String> {
    let response = ctx
        .host(
            "host.dialog.confirm",
            json!({"title":title,"message":message}),
        )
        .await?;
    Ok(response["response"].as_u64() == Some(1))
}

pub(crate) fn idle(operation: &str) -> Option<Value> {
    match operation {
        "extension:dispose-session" | "extension:search-text-changed" | "extension:load-more" => {
            Some(unchanged())
        }
        _ => None,
    }
}

pub(crate) struct Screen {
    generation: Uuid,
    actions: Vec<Value>,
    intents: Map<String, Value>,
    pub(crate) children: Vec<Value>,
}

impl Screen {
    pub(crate) fn new() -> Self {
        Self {
            generation: Uuid::new_v4(),
            actions: Vec::new(),
            intents: Map::new(),
            children: Vec::new(),
        }
    }

    pub(crate) fn action(&mut self, label: &str, intent: impl Serialize) -> String {
        self.add(label, "action", intent)
    }

    pub(crate) fn submit(&mut self, label: &str, intent: impl Serialize) -> String {
        self.add(label, "submit-form", intent)
    }

    fn add(&mut self, label: &str, kind: &str, intent: impl Serialize) -> String {
        let id = format!("{}-{}", self.generation, self.actions.len());
        self.intents.insert(id.clone(), json!(intent));
        self.actions
            .push(json!({"id":id,"title":label,"kind":kind}));
        id
    }

    pub(crate) fn row(&mut self, title: &str, subtitle: &str, actions: &[String]) {
        let title: String = title.chars().take(500).collect();
        let subtitle: String = subtitle.chars().take(750).collect();
        self.children.push(json!({
            "type":"List.Item","props":{
                "id":self.children.len().to_string(),"title":title,"subtitle":subtitle,"actionIds":actions
            }
        }));
    }

    pub(crate) fn menu_item(&mut self, title: &str, action: Option<&str>) {
        let title: String = title.chars().take(180).collect();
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

    pub(crate) fn list(self, state: &mut Value, title: &str, placeholder: &str) -> Value {
        self.finish(
            state,
            title,
            "List",
            json!({"searchBarPlaceholder":placeholder}),
        )
    }

    pub(crate) fn form(self, state: &mut Value, title: &str, submit: &str) -> Value {
        self.finish(state, title, "Form", json!({"actionIds":[submit]}))
    }

    pub(crate) fn form_with_back(
        self,
        state: &mut Value,
        title: &str,
        submit: &str,
        back: &str,
    ) -> Value {
        self.finish(
            state,
            title,
            "Form",
            json!({"actionIds":[submit,back],"backActionId":back}),
        )
    }
}
