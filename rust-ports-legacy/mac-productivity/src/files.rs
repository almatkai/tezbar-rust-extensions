use super::*;
use std::{
    fs,
    io::{self, Read, Write},
};

pub const COMMANDS: &[&str] = &[
    "new-file-now",
    "new-file-with-template",
    "add-file-template",
];
const DOCUMENTS: &[(&str, &str)] = &[
    ("txt", "Text"),
    ("rtf", "RTF"),
    ("md", "Markdown"),
    ("docx", "Word"),
    ("pptx", "PowerPoint"),
    ("xlsx", "Excel"),
];
const CODE: &[(&str, &str)] = &[
    ("java", "Java"),
    ("js", "JavaScript"),
    ("ts", "TypeScript"),
    ("json", "JSON"),
    ("xml", "XML"),
    ("css", "CSS"),
    ("html", "HTML"),
    ("svg", "SVG"),
];
const SCRIPTS: &[(&str, &str)] = &[
    ("applescript", "AppleScript"),
    ("groovy", "Groovy"),
    ("lua", "Lua"),
    ("pl", "Perl"),
    ("php", "PHP"),
    ("py", "Python"),
    ("rb", "Ruby"),
    ("sh", "Shell"),
];
const LIMIT: u64 = 32 * 1024 * 1024;
const FINDER_DIR: &str = r#"if application "Finder" is running then
tell application "Finder"
    if (count of Finder windows) > 0 then return POSIX path of ((insertion location) as alias)
end tell
end if"#;

async fn destination(prefs: &Value) -> Result<PathBuf, String> {
    if prefs["useFinderDirectory"] != false {
        if let Ok(value) = system("/usr/bin/osascript", &["-e", FINDER_DIR]).await {
            if let Ok(dir) = path(value.trim_end_matches('\n')) {
                if dir.is_dir() {
                    return Ok(dir);
                }
            }
        }
    }
    let setting = text(prefs, "defaultDirectory");
    let dir = path(if setting.is_empty() {
        "~/Desktop"
    } else {
        setting
    })?;
    if !dir.is_dir() {
        return Err("The default destination directory does not exist".into());
    }
    Ok(dir)
}

fn valid_name(value: &str) -> Result<&str, String> {
    if value.trim().is_empty()
        || value == "."
        || value == ".."
        || value.len() > 240
        || value
            .chars()
            .any(|c| c == '/' || c == ':' || c.is_control())
    {
        return Err("Enter a single valid file name".into());
    }
    Ok(value)
}

fn save(
    dir: &Path,
    filename: &str,
    mut content: impl Read,
    increment: bool,
) -> Result<PathBuf, String> {
    valid_name(filename)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let size = io::copy(&mut content.by_ref().take(LIMIT + 1), staged.as_file_mut())
        .map_err(|e| e.to_string())?;
    if size > LIMIT {
        return Err("Template exceeds the 32 MiB limit".into());
    }
    staged.flush().map_err(|e| e.to_string())?;
    for suffix in 1..=1000 {
        let target = if suffix == 1 {
            dir.join(filename)
        } else if let Some((stem, ext)) = filename
            .rsplit_once('.')
            .filter(|(stem, _)| !stem.is_empty())
        {
            dir.join(format!("{stem} {suffix}.{ext}"))
        } else {
            dir.join(format!("{filename} {suffix}"))
        };
        match staged.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists && increment => {
                staged = err.file
            }
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
                return Err("A file with this name already exists".into())
            }
            Err(err) => return Err(err.error.to_string()),
        }
    }
    Err("Could not find an unused file name".into())
}

fn templates(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("templates")
}

fn custom_template(directory: &Path, filename: &str) -> Result<fs::File, String> {
    let source = directory.join(valid_name(filename)?);
    if !source.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err("Select an existing regular file".into());
    }
    fs::File::open(source).map_err(|e| e.to_string())
}

fn built_in(ext: &str, content: &str) -> &'static [u8] {
    match ext {
        "rtf" if content.is_empty() => br"{\rtf1\ansi }",
        "docx" => include_bytes!("../easy-new-file/resources/blank.docx"),
        "pptx" => include_bytes!("../easy-new-file/resources/blank.pptx"),
        "xlsx" => include_bytes!("../easy-new-file/resources/blank.xlsx"),
        _ => b"",
    }
}

async fn create(
    ctx: &ExtensionContext,
    prefs: &Value,
    filename: &str,
    content: impl Read + Send,
    after: &str,
    increment: bool,
) -> CoreResult {
    let dir = destination(prefs).await?;
    let saved = save(&dir, filename, content, increment)?;
    let target = saved.to_str().ok_or("The saved path is not Unicode")?;
    let result = match after {
        "open" => open(ctx, target).await,
        "show" => effect(ctx, "host.shell.reveal", json!({"path":target})).await,
        _ => Ok(Value::Null),
    };
    let label = format!("Created {}", name(&saved));
    Ok(sdk::no_view(&if result.is_err() {
        format!("{label}. Could not {after} it.")
    } else {
        label
    }))
}

async fn picked_text(ctx: &ExtensionContext, method: &str, params: Value) -> String {
    let value = ctx.host(method, params).await.unwrap_or_default();
    value
        .as_str()
        .or(value["text"].as_str())
        .unwrap_or_default()
        .to_owned()
}

async fn automatic_text(ctx: &ExtensionContext, mode: &str) -> String {
    let selected = ("host.selection.read", json!({"kind":"text"}));
    let clipboard = ("host.clipboard.read", json!({"format":"text"}));
    let order = match mode {
        "selectedFirst" => [selected, clipboard],
        "clipboardFirst" => [clipboard, selected],
        _ => return String::new(),
    };
    for (method, params) in order {
        let value = picked_text(ctx, method, params).await;
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn builtins(prefs: &Value) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    [
        ("showDocument", DOCUMENTS),
        ("showCode", CODE),
        ("showScript", SCRIPTS),
    ]
    .into_iter()
    .filter(|(key, _)| prefs[*key] != false)
    .flat_map(|(_, items)| items.iter().copied())
}

fn template_form(state: &mut Value) -> Value {
    let (kind, id) = (
        text(&state["template"], "kind"),
        text(&state["template"], "id"),
    );
    let mut fields = Vec::new();
    if kind == "custom" {
        fields.push(field(
            "Form.TextField",
            "name",
            "File Name",
            json!(id),
            false,
        ));
    } else {
        fields.push(dropdown(
            "type",
            "File Type",
            if id.is_empty() { "txt" } else { id },
            builtins(&state["prefs"]).map(|(ext, title)| (ext.to_owned(), title.to_owned())),
        ));
        fields.push(field(
            "Form.TextField",
            "name",
            "File Name",
            json!(""),
            false,
        ));
        fields.push(field(
            "Form.TextArea",
            "content",
            "Content",
            json!(""),
            false,
        ));
    }
    let mut view = View::default();
    view.button("Back to Templates", "back", "");
    let title = if state["quickFallback"] == true {
        "New File Now"
    } else {
        "New File with Template"
    };
    view.form(state, title, "Create File", "create-template", fields)
}

fn render_templates(ctx: &ExtensionContext, state: &mut Value) -> Value {
    if state["template"].is_object() || state["prefs"]["layout"] == "Form" {
        return template_form(state);
    }
    let prefs = &state["prefs"];
    let query = text(state, "query");
    let lower = query.to_lowercase();
    let grid = if prefs["layout"] == "List" {
        None
    } else {
        Some(
            text(prefs, "columns")
                .parse::<u64>()
                .unwrap_or(8)
                .clamp(1, 8),
        )
    };
    let kind = if grid.is_some() {
        "Grid.Item"
    } else {
        "List.Item"
    };
    let mut view = View::default();
    let mut rows = Vec::new();
    let mut custom = fs::read_dir(templates(ctx))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect::<Vec<_>>();
    custom.sort_unstable();
    for (kind_id, id, label, subtitle) in custom
        .iter()
        .map(|file| ("custom", file.as_str(), file.as_str(), "Custom template"))
        .chain(builtins(prefs).map(|(ext, title)| ("builtin", ext, title, ext)))
    {
        if !format!("{label} {id}").to_lowercase().contains(&lower) {
            continue;
        }
        let data = json!({"kind":kind_id,"id":id});
        let actions = vec![
            view.button("Create File", "create-direct", data.clone()),
            view.button("Create with Details", "choose-template", data),
        ];
        rows.push(row(
            kind,
            &format!("{kind_id}-{id}"),
            label,
            subtitle,
            actions,
        ));
        if rows.len() >= 100 {
            break;
        }
    }
    let root = collection(
        grid,
        query,
        "Search templates",
        rows,
        "No matching templates",
    );
    let title = if state["quickFallback"] == true {
        "New File Now"
    } else {
        "New File with Template"
    };
    view.finish(state, title, root)
}

fn add_form(state: &mut Value) -> Value {
    View::default().form(
        state,
        "Add File Template",
        "Add File Template",
        "add",
        vec![
            field(
                "Form.TextField",
                "file",
                "File Path",
                state["selected"].clone(),
                true,
            ),
            field("Form.TextField", "name", "Template Name", json!(""), false),
        ],
    )
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command == "new-file-now" && op == RUN {
        let prefs = &state["prefs"];
        let args = &payload["argumentValues"];
        let input_name = text(args, "fileName");
        let input_body = text(args, "fileContent");
        if input_name.is_empty()
            && input_body.is_empty()
            && pref(prefs, "nullArgumentsAction", "createWithTemplate") == "createWithTemplate"
        {
            state["quickFallback"] = json!(true);
        } else {
            let body = if input_body.is_empty() {
                automatic_text(ctx, pref(prefs, "defaultFileContent", "selectedFirst")).await
            } else {
                input_body.to_owned()
            };
            let default = pref(prefs, "defaultFileType", "txt");
            let ext = input_name.trim_start_matches('.');
            let ext_label = builtins(&Value::Null).find(|(candidate, _)| *candidate == ext);
            let filename = if input_name.is_empty() {
                let short = body
                    .chars()
                    .filter(|c| !c.is_control() && !"/:".contains(*c))
                    .take(10)
                    .map(|c| if c == '.' { '_' } else { c })
                    .collect::<String>();
                let label = if short.trim().is_empty() {
                    "New File"
                } else {
                    short.trim()
                };
                format!("{label}.{default}")
            } else if input_name.starts_with('.') || ext_label.is_some() {
                format!(
                    "{}.{ext}",
                    ext_label.map(|(_, label)| label).unwrap_or("New File")
                )
            } else if input_name.contains('.') {
                input_name.to_owned()
            } else {
                format!("{input_name}.{default}")
            };
            return create(
                ctx,
                prefs,
                &filename,
                body.as_bytes(),
                pref(prefs, "createdAction", "show"),
                true,
            )
            .await;
        }
    }
    if command == "new-file-now" && state["quickFallback"] != true {
        return Ok(sdk::unchanged());
    }
    let prefs = &state["prefs"];
    let values = &payload["formValues"];
    match (command, op, text(route, "verb")) {
        ("add-file-template", RUN, _) => {
            let reply = ctx.host("host.selection.read", json!({"kind":"files","includeDirectories":false,"fallbackToCurrentDirectory":false}))
                .await.unwrap_or_default();
            let first = reply.as_array().and_then(|files| files.first());
            state["selected"] = json!(first
                .and_then(|value| value.as_str().or(value["path"].as_str()))
                .unwrap_or_default());
            Ok(add_form(state))
        }
        ("add-file-template", ACTION, "add") => {
            let source = path(text(values, "file"))?;
            let directory = source.parent().ok_or("Select an existing file")?;
            let file = custom_template(directory, name(&source))?;
            let label = text(values, "name");
            let full_name = if label.trim().is_empty() {
                name(&source).to_owned()
            } else if let Some(ext) = source.extension().and_then(|ext| ext.to_str()) {
                format!("{}.{ext}", valid_name(label)?)
            } else {
                valid_name(label)?.to_owned()
            };
            let store = templates(ctx);
            fs::create_dir_all(&store).map_err(|e| e.to_string())?;
            save(&store, &full_name, file, false)?;
            Ok(sdk::no_view("Template added"))
        }
        ("add-file-template", _, _) => Ok(add_form(state)),
        (_, ACTION, "choose-template") => {
            state["template"] = route["value"].clone();
            Ok(template_form(state))
        }
        (_, ACTION, "back") => {
            state["template"] = Value::Null;
            Ok(render_templates(ctx, state))
        }
        (_, ACTION, "create-direct" | "create-template") => {
            let template = if route["verb"] == "create-direct" {
                &route["value"]
            } else {
                &state["template"]
            };
            let id = text(template, "id");
            let label = text(values, "name");
            let action = pref(prefs, "createdActions", "open");
            if template["kind"] == "custom" {
                let file = custom_template(&templates(ctx), id)?;
                let filename = if label.trim().is_empty() || label == id {
                    id.to_owned()
                } else if let Some(ext) = Path::new(id).extension().and_then(|ext| ext.to_str()) {
                    format!("{}.{ext}", valid_name(label)?)
                } else {
                    valid_name(label)?.to_owned()
                };
                return create(
                    ctx,
                    prefs,
                    &filename,
                    file,
                    action,
                    label.trim().is_empty() || label == id,
                )
                .await;
            }
            let ext = pref(values, "type", id);
            let (_, default) = builtins(prefs)
                .find(|(candidate, _)| *candidate == ext)
                .ok_or("Choose a file type")?;
            let filename = format!(
                "{}.{ext}",
                if label.trim().is_empty() {
                    default
                } else {
                    valid_name(label)?
                }
            );
            let content = text(values, "content");
            let special = built_in(ext, content);
            let bytes = if special.is_empty() {
                content.as_bytes()
            } else {
                special
            };
            create(
                ctx,
                prefs,
                &filename,
                bytes,
                action,
                label.trim().is_empty(),
            )
            .await
        }
        _ => Ok(render_templates(ctx, state)),
    }
}
