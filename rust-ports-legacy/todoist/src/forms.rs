use crate::{
    api::Account,
    view::{enabled, id, list, string, Action, View},
};
use chrono::NaiveDate;
use serde_json::{json, Map, Value};

pub(crate) fn field(key: &str, title: &str, value: &str, required: bool, multiline: bool) -> Value {
    let kind = if multiline {
        "Form.TextArea"
    } else {
        "Form.TextField"
    };
    json!({"type":kind,"props":{"id":key,"title":title,"defaultValue":value,"required":required}})
}

fn dropdown(key: &str, title: &str, default: &str, items: Vec<Value>) -> Value {
    json!({"type":"Form.Dropdown","props":{"id":key,"title":title,"defaultValue":default},"children":items})
}

fn option(title: &str, value: &str) -> Value {
    json!({"type":"Form.Dropdown.Item","props":{"title":title,"value":value}})
}

pub(crate) async fn destinations(account: &Account<'_>) -> Result<(Vec<Value>, Value), String> {
    let (projects, sections) = tokio::try_join!(
        account.pages("projects", &[]),
        account.pages("sections", &[])
    )?;
    let mut choices = vec![option("Inbox (default)", "inbox")];
    let mut lookup = Map::new();
    for project in projects
        .iter()
        .filter(|p| !enabled(p, "is_archived", false))
    {
        let project_id = id(string(project, "id"))?;
        let name = string(project, "name");
        let key = format!("project:{project_id}");
        choices.push(option(name, &key));
        lookup.insert(key, json!({"project_id":project_id}));
        for section in sections
            .iter()
            .filter(|s| string(s, "project_id") == project_id && !enabled(s, "is_archived", false))
        {
            let section_id = id(string(section, "id"))?;
            let key = format!("section:{section_id}");
            let title = format!("{name} / {}", string(section, "name"));
            choices.push(option(&title, &key));
            lookup.insert(
                key,
                json!({"project_id":project_id,"section_id":section_id}),
            );
        }
    }
    Ok((choices, Value::Object(lookup)))
}

pub(crate) fn task_form(
    view: &mut View,
    task_id: Option<String>,
    task: &Value,
    choices: Vec<Value>,
    destinations: Value,
) -> String {
    let labels = list(&task["labels"])
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let priority = task["priority"].as_u64().unwrap_or(1).to_string();
    let due = string(&task["due"], "string");
    let deadline = string(&task["deadline"], "date");
    view.children.extend([
        field("content", "Task", string(task, "content"), true, false),
        field(
            "description",
            "Description",
            string(task, "description"),
            false,
            true,
        ),
        field("due_string", "Due date", due, false, false),
        field(
            "deadline_date",
            "Deadline (YYYY-MM-DD)",
            deadline,
            false,
            false,
        ),
        dropdown(
            "priority",
            "Priority",
            &priority,
            vec![
                option("P4 (normal)", "1"),
                option("P3", "2"),
                option("P2", "3"),
                option("P1 (urgent)", "4"),
            ],
        ),
        field("labels", "Labels (comma-separated)", &labels, false, false),
    ]);
    if task_id.is_none() {
        view.children
            .push(dropdown("destination", "Destination", "inbox", choices));
    }
    let title = if task_id.is_some() {
        "Save Task"
    } else {
        "Create Task"
    };
    view.submit(
        title,
        Action::SaveTask {
            id: task_id,
            initial: json!({
                "content":task["content"],"description":task["description"],
                "due_string":due,"deadline_date":deadline,"priority":priority,"labels":labels
            }),
            destinations,
        },
    )
}

pub(crate) fn move_form(
    view: &mut View,
    id: String,
    mut choices: Vec<Value>,
    destinations: Value,
) -> String {
    choices[0] = option("Choose a project or section", "select");
    view.children
        .push(dropdown("destination", "Destination", "select", choices));
    view.submit("Move Task", Action::MoveTask { id, destinations })
}

pub(crate) fn project_form(view: &mut View, projects: &[Value]) -> Result<String, String> {
    let mut choices = vec![option("No parent", "none")];
    let mut parents = Vec::new();
    for project in projects.iter().filter(|p| {
        !enabled(p, "inbox_project", false)
            && !enabled(p, "is_archived", false)
            && p["workspace_id"].is_null()
    }) {
        let key = id(string(project, "id"))?;
        choices.push(option(string(project, "name"), key));
        parents.push(key.to_owned());
    }
    view.children.extend([
        field("name", "Project name", "", true, false),
        field("description", "Description", "", false, true),
        dropdown("parent_id", "Parent project", "none", choices),
        dropdown("view_style", "View", "list", vec![option("List","list"), option("Board","board")]),
        json!({"type":"Form.Checkbox","props":{"id":"is_favorite","label":"Add to favorites","defaultValue":false}}),
    ]);
    Ok(view.submit("Create Project", Action::SaveProject { parents }))
}

pub(crate) fn input<'a>(values: &'a Value, key: &str, max: usize) -> Result<&'a str, String> {
    let text = string(values, key).trim();
    if text.chars().count() > max {
        return Err(format!("A field exceeds its {max}-character limit."));
    }
    Ok(text)
}

pub(crate) fn required<'a>(
    values: &'a Value,
    key: &str,
    max: usize,
    error: &str,
) -> Result<&'a str, String> {
    let text = input(values, key, max)?;
    if text.is_empty() {
        Err(error.into())
    } else {
        Ok(text)
    }
}

pub(crate) fn task_body(
    fields: &Value,
    initial: &Value,
    destinations: &Value,
    edit: bool,
) -> Result<Value, String> {
    let mut body = Map::new();
    for (key, value) in [
        (
            "content",
            required(fields, "content", 500, "Enter a task name.")?,
        ),
        ("description", input(fields, "description", 16000)?),
        ("due_string", input(fields, "due_string", 1024)?),
        ("deadline_date", input(fields, "deadline_date", 10)?),
        ("priority", input(fields, "priority", 1)?),
        ("labels", input(fields, "labels", 2048)?),
    ] {
        if edit && value == string(initial, key).trim() {
            continue;
        }
        let value = match key {
            "priority" => json!(match value {
                "" if !edit => 1,
                "1" => 1,
                "2" => 2,
                "3" => 3,
                "4" => 4,
                _ => return Err("Select a Todoist priority.".into()),
            }),
            "labels" => json!(value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()),
            "deadline_date" if value.is_empty() && edit => Value::Null,
            "deadline_date" if !value.is_empty() => {
                let date = NaiveDate::parse_from_str(value, "%Y-%m-%d")
                    .map_err(|_| "Enter the deadline as YYYY-MM-DD.")?;
                if date.to_string() != value {
                    return Err("Enter the deadline as YYYY-MM-DD.".into());
                }
                json!(value)
            }
            "due_string" if value.is_empty() && edit => json!("no date"),
            _ if value.is_empty() && !edit => continue,
            _ => json!(value),
        };
        body.insert(key.into(), value);
    }
    let destination = string(fields, "destination");
    if !edit && !matches!(destination, "" | "inbox") {
        body.extend(
            destinations[destination]
                .as_object()
                .ok_or("Choose a destination from the form.")?
                .clone(),
        );
    }
    Ok(Value::Object(body))
}

pub(crate) fn project_body(fields: &Value, parents: &[String]) -> Result<Value, String> {
    let name = required(fields, "name", 120, "Enter a project name.")?;
    let description = input(fields, "description", 4096)?;
    let style = match string(fields, "view_style") {
        "" | "list" => "list",
        "board" => "board",
        _ => return Err("Choose a project view from the form.".into()),
    };
    let mut body = json!({
        "name":name, "description":description, "view_style":style,
        "is_favorite":enabled(fields, "is_favorite", false),
    });
    let parent = string(fields, "parent_id");
    if !matches!(parent, "" | "none") {
        if !parents.iter().any(|id| id == parent) {
            return Err("Choose a parent project from the form.".into());
        }
        body["parent_id"] = json!(parent);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_create_omits_an_explicit_project() {
        let fields = json!({"content":"  Write report  ", "destination":"inbox"});
        assert_eq!(
            task_body(&fields, &Value::Null, &Value::Null, false).unwrap(),
            json!({"content":"Write report","priority":1,"labels":[]})
        );
    }

    #[test]
    fn editing_keeps_unchanged_recurring_due_string() {
        let initial = json!({
            "content":"Read","description":"Old", "due_string":"every day",
            "deadline_date":"2026-12-20","priority":"1","labels":"reading"
        });
        let mut fields = initial.clone();
        fields["description"] = json!("");
        fields["deadline_date"] = json!("");
        assert_eq!(
            task_body(&fields, &initial, &Value::Null, true).unwrap(),
            json!({"description":"","deadline_date":null})
        );
    }

    #[test]
    fn validates_dates_and_priorities_before_posting() {
        for fields in [
            json!({"content":"Read","deadline_date":"2026-02-29"}),
            json!({"content":"Read","priority":"5"}),
            json!({"content":" ","priority":"1"}),
        ] {
            assert!(task_body(&fields, &Value::Null, &Value::Null, false).is_err());
        }
    }

    #[test]
    fn project_parent_must_be_in_rendered_choices() {
        let fields = json!({"name":"Example","parent_id":"P2"});
        assert!(project_body(&fields, &["P1".into()]).is_err());
        assert_eq!(
            project_body(&fields, &["P2".into()]).unwrap()["parent_id"],
            "P2"
        );
    }
}
