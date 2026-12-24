use crate::text;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk as sdk;

pub struct List {
    revision: u64,
    query: String,
    routes: Map<String, Value>,
    actions: Vec<Value>,
    rows: Vec<Value>,
}

impl List {
    pub fn new(state: &Value) -> Self {
        Self {
            revision: state["revision"].as_u64().unwrap_or_default() + 1,
            query: text(state, "query").to_lowercase(),
            routes: Map::new(),
            actions: Vec::new(),
            rows: Vec::new(),
        }
    }

    pub fn row(
        &mut self,
        title: &str,
        subtitle: &str,
        keywords: &str,
        actions: Vec<(&str, Value)>,
    ) {
        if self.rows.len() >= 100
            || ![title, subtitle, keywords]
                .iter()
                .any(|item| item.to_lowercase().contains(&self.query))
        {
            return;
        }
        let ids = actions
            .into_iter()
            .map(|(title, route)| self.action(title, route))
            .collect::<Vec<_>>();
        self.rows.push(json!({"type":"List.Item","props":{
            "id":format!("row-{}",self.rows.len()),"title":title,"subtitle":subtitle,"actionIds":ids
        }}));
    }

    fn action(&mut self, title: &str, route: Value) -> String {
        let id = format!("list-{}-{}", self.revision, self.actions.len());
        self.actions
            .push(json!({"id":id,"kind":"Action","title":title}));
        self.routes.insert(id.clone(), route);
        id
    }

    pub fn finish(
        mut self,
        title: &str,
        state: &mut Value,
        empty: &str,
        actions: Vec<(&str, Value)>,
    ) -> Value {
        if self.rows.is_empty() {
            let label = if self.query.is_empty() {
                empty
            } else {
                "No matching results"
            };
            let ids = actions
                .into_iter()
                .map(|(title, route)| self.action(title, route))
                .collect::<Vec<_>>();
            // Beta.24 has an action bar on list rows even when the result set is empty.
            self.rows.push(
                json!({"type":"List.Item","props":{"id":"empty","title":label,"actionIds":ids}}),
            );
        }
        state["routes"] = Value::Object(self.routes);
        state["revision"] = json!(self.revision);
        sdk::view(
            title,
            json!({"type":"List","props":{
            "searchBarPlaceholder":"Search…","searchText":state["query"],"filtering":false,"__hasServerSearch":true
        },"children":self.rows}),
            self.actions,
        )
    }
}

pub fn route(state: &Value, payload: &Value) -> Result<Value, String> {
    state["routes"]
        .get(text(payload, "actionId"))
        .cloned()
        .ok_or_else(|| "This action is no longer available".into())
}

pub fn form(
    state: &mut Value,
    title: &str,
    label: &str,
    value: &str,
    textarea: bool,
    submit: Value,
    cancel: Value,
) -> Value {
    let revision = state["revision"].as_u64().unwrap_or_default() + 1;
    let save_id = format!("save-{revision}");
    let back_id = format!("back-{revision}");
    state["revision"] = json!(revision);
    state["routes"] = json!({(&save_id):submit,(&back_id):cancel});
    sdk::view(
        title,
        json!({"type":"Form","props":{"actionIds":[save_id,back_id]},"children":[
            {"type":if textarea {"Form.TextArea"} else {"Form.TextField"},
             "props":{"id":"value","title":label,"defaultValue":value}}
        ]}),
        vec![
            json!({"id":save_id,"kind":"submit-form","title":"Save"}),
            json!({"id":back_id,"kind":"Action","title":"Back"}),
        ],
    )
}

pub fn changed(state: &mut Value, payload: &Value) {
    state["query"] = json!(text(payload, "searchText")
        .chars()
        .take(512)
        .collect::<String>());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_replaces_list_routes_and_uses_beta24_submit_kind() {
        let mut state = json!({});
        let mut list = List::new(&state);
        list.row(
            "Synthetic Pane",
            "",
            "",
            vec![("Rename", json!({"kind":"rename"}))],
        );
        let view = list.finish("Fixture", &mut state, "", vec![]);
        let list_id = view["actions"][0]["id"].clone();
        let form = form(
            &mut state,
            "Rename",
            "Alias",
            "Synthetic Pane",
            false,
            json!({"kind":"save"}),
            json!({"kind":"back"}),
        );
        assert!(route(&state, &json!({"actionId":list_id})).is_err());
        assert_eq!(form["actions"][0]["kind"], "submit-form");
        assert_eq!(
            route(&state, &json!({"actionId":form["actions"][0]["id"]})).unwrap(),
            json!({"kind":"save"})
        );
    }
}
