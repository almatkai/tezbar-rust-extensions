use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use tezbar_extension_sdk::ExtensionContext;

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

pub fn action(id: &str, title: &str, kind: &str) -> Value {
    json!({"id":id,"title":title,"kind":kind})
}

pub fn row(id: &str, title: &str, subtitle: &str, actions: &[&str]) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

pub fn picker(id: &str, title: &str, files: bool, dirs: bool, multiple: bool) -> Value {
    node(
        "Form.FilePicker",
        json!({"id":id,"title":title,"defaultValue":[],
        "allowMultipleSelection":multiple,"canChooseFiles":files,"canChooseDirectories":dirs}),
        vec![],
    )
}

pub fn dropdown(id: &str, title: &str, default: &str, options: &[(&str, &str)]) -> Value {
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"defaultValue":default}),
        options
            .iter()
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

pub fn field(id: &str, title: &str, default: &str) -> Value {
    node(
        "Form.TextField",
        json!({"id":id,"title":title,"defaultValue":default}),
        vec![],
    )
}

pub fn description(message: &str) -> Value {
    node("Form.Description", json!({"text":message}), vec![])
}

pub fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

pub fn input_paths(values: &Value, limit: usize) -> Result<Vec<PathBuf>, String> {
    let list = values.as_array().ok_or("Choose a file or folder first.")?;
    if list.is_empty() || list.len() > limit {
        return Err(match limit {
            1 => "Choose one file.".into(),
            _ => format!("Choose between 1 and {limit} files or folders."),
        });
    }
    list.iter()
        .map(|value| {
            let raw = value.as_str().ok_or("Expected a path.")?;
            let path = Path::new(raw);
            if raw.len() > 4096
                || raw.chars().any(char::is_control)
                || !path.is_absolute()
                || path.components().any(|part| part == Component::ParentDir)
            {
                return Err("Choose an absolute path without parent traversal.".into());
            }
            let name = path
                .file_name()
                .ok_or("Choose an item below a directory.")?;
            let parent =
                fs::canonicalize(path.parent().ok_or("Path has no parent.")?).map_err(io_error)?;
            Ok(parent.join(name))
        })
        .collect()
}

pub fn open_regular(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err("Choose a regular file.".into());
    }
    Ok(file)
}

pub async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    button: &str,
    destructive: bool,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title":title,"message":message,
        "buttons":["Cancel",button],"destructive":destructive}),
        )
        .await?;
    Ok(reply["response"].as_i64() == Some(1) || reply["confirmed"] == true)
}

pub async fn cancellation_point(ctx: &ExtensionContext) -> Result<(), String> {
    tokio::select! {
        biased;
        _ = ctx.cancelled() => Err("Operation cancelled".into()),
        _ = tokio::task::yield_now() => Ok(()),
    }
}
