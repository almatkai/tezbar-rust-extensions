use super::*;
use std::fs::{self, OpenOptions};

const PACKAGE_TYPES: &[&str] = &[
    "library",
    "executable",
    "tool",
    "build-tool-plugin",
    "command-plugin",
    "macro",
    "empty",
];
const PLATFORMS: &[&str] = &["ios", "macos", "tvos"];
const TEMPLATES: &[&str] = &["blank", "starter"];

fn field(kind: &str, id: &str, title: &str, value: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"defaultValue":value,"isRequired":required}),
        vec![],
    )
}
fn dropdown(id: &str, title: &str, values: &[&str]) -> Value {
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"defaultValue":values[0]}),
        values
            .iter()
            .map(|value| {
                node(
                    "Form.Dropdown.Item",
                    json!({"value":value,"title":value}),
                    vec![],
                )
            })
            .collect(),
    )
}
fn form(title: &str, actions: Vec<String>, fields: Vec<Value>) -> Value {
    node(
        "Form",
        json!({"navigationTitle":title,"actionIds":actions}),
        fields,
    )
}

pub(super) fn add_package(state: &mut Value) -> Value {
    let path = text(state, "selected").to_owned();
    let mut view = View::default();
    let submit = view.submit(
        "Open Package Picker in Xcode",
        "submit-package",
        json!(path),
    );
    let back = view.action("Choose Another Project", "reset-selected", "");
    view.finish(
        TITLE,
        form(
            "Add Swift Package",
            vec![submit, back],
            vec![
                node(
                    "Form.Description",
                    json!({"title":"Project","text":path}),
                    vec![],
                ),
                field("Form.TextField", "url", "Package URL", "", true),
            ],
        ),
        state,
    )
}

pub(super) fn creation(command: &str, state: &mut Value) -> Value {
    let (title, fields) = match command {
        "create-swift-package" => (
            "Create Swift Package",
            vec![
                field("Form.TextField", "name", "Name", "", true),
                field("Form.TextField", "location", "Folder", "~/Desktop", true),
                dropdown("type", "Package Type", PACKAGE_TYPES),
            ],
        ),
        "create-swift-playground" => {
            let location = state["preferences"]["playgroundDefaultLocation"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("~/Desktop");
            (
                "Create Swift Playground",
                vec![
                    field("Form.TextField", "name", "Name", "", true),
                    field("Form.TextField", "location", "Folder", location, true),
                    dropdown("platform", "Platform", PLATFORMS),
                    dropdown("template", "Template", TEMPLATES),
                ],
            )
        }
        _ => (
            "Create Code Snippet",
            vec![
                field("Form.TextField", "name", "Title", "", true),
                field("Form.TextField", "summary", "Summary", "", false),
                field("Form.TextField", "prefix", "Completion Prefix", "", false),
                dropdown(
                    "language",
                    "Language",
                    &["Swift", "Objective-C", "C", "C++"],
                ),
                field("Form.TextArea", "content", "Code", "", true),
            ],
        ),
    };
    let mut view = View::default();
    let submit = view.submit(title, "create", json!({"kind":command}));
    view.finish(TITLE, form(title, vec![submit], fields), state)
}

pub(super) fn package_url(raw: &str) -> Result<&str, String> {
    let raw = validated(raw.trim(), 2048)?;
    let url =
        url::Url::parse(raw).map_err(|_| "Enter an HTTPS, HTTP, SSH or Git repository URL")?;
    if !matches!(url.scheme(), "https" | "http" | "ssh" | "git")
        || url.host_str().is_none()
        || url.password().is_some()
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("Enter an HTTPS, HTTP, SSH or Git repository URL".into());
    }
    Ok(raw)
}

fn name(values: &Value) -> Result<&str, String> {
    let name = validated(text(values, "name").trim(), 120)?;
    if name.is_empty()
        || name.starts_with('.')
        || name.starts_with('-')
        || name.chars().any(|c| c.is_control() || "/\\:".contains(c))
    {
        return Err("Enter a valid name without path separators".into());
    }
    Ok(name)
}
fn location(values: &Value) -> Result<PathBuf, String> {
    let root = absolute(validated(text(values, "location").trim(), 4096)?)?;
    let location = root
        .canonicalize()
        .map_err(|e| format!("Cannot open destination folder: {e}"))?;
    if !location.is_dir() {
        return Err("Destination is not a folder".into());
    }
    Ok(location)
}
fn choice<'a>(values: &'a Value, key: &str, choices: &[&'a str]) -> Result<&'a str, String> {
    let selected = values[key].as_str().unwrap_or(choices[0]);
    if !choices.contains(&selected) {
        return Err(format!("Invalid {key}"));
    }
    Ok(selected)
}
fn new_directory(path: &Path) -> Result<(), String> {
    fs::create_dir(path).map_err(|e| format!("Cannot create {}: {e}", path.display()))
}
fn new_file(path: &Path) -> Result<std::fs::File, String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("Cannot create {}: {e}", path.display()))
}
fn put(path: &Path, content: &str) -> Result<(), String> {
    use std::io::Write;
    new_file(path)?
        .write_all(content.as_bytes())
        .map_err(|e| e.to_string())
}

async fn swift_init(
    ctx: &ExtensionContext,
    destination: &Path,
    args: &[&str],
) -> Result<(), String> {
    #[cfg(feature = "protocol-fixtures")]
    if fixture("enabled").is_some() {
        let dir = destination.to_str().ok_or("Non-UTF-8 destination")?;
        let mut values = vec![dir];
        values.extend_from_slice(args);
        append_effect(ctx, "swift", &values)?;
        return put(&destination.join("Package.swift"), "// fixture package\n");
    }
    let _ = ctx;
    process("/usr/bin/swift", args, Some(destination), 18).await?;
    Ok(())
}

pub(super) async fn create(
    ctx: &ExtensionContext,
    command: &str,
    values: &Value,
    dispatch: &Dispatch<'_>,
) -> Result<String, String> {
    let name = name(values)?;
    let path = match command {
        "create-swift-package" => {
            let location = location(values)?;
            let kind = choice(values, "type", PACKAGE_TYPES)?;
            let path = location.join(name);
            if path.symlink_metadata().is_ok() {
                return Err("A file or folder with that name already exists".into());
            }
            dispatch.claim()?;
            new_directory(&path)?;
            swift_init(
                ctx,
                &path,
                &["package", "init", "--name", name, "--type", kind],
            )
            .await?;
            path.join("Package.swift")
        }
        "create-swift-playground" => {
            let location = location(values)?;
            let platform = choice(values, "platform", PLATFORMS)?;
            let template = choice(values, "template", TEMPLATES)?;
            let path = location.join(format!("{name}.playground"));
            if path.symlink_metadata().is_ok() {
                return Err("A file or folder with that name already exists".into());
            }
            dispatch.claim()?;
            new_directory(&path)?;
            let source = match (template, platform) {
                ("blank", _) => "// Write Swift code here.\n",
                (_, "macos") => "import Cocoa\n\nlet greeting = \"Hello, playground\"\n",
                _ => "import UIKit\n\nlet greeting = \"Hello, playground\"\n",
            };
            put(&path.join("Contents.swift"), source)?;
            put(
                &path.join("contents.xcplayground"),
                &format!("<playground version='7.0' target-platform='{platform}'/>\n"),
            )?;
            path
        }
        "create-code-snippet" => {
            let content = validated(text(values, "content"), 64 * 1024)?;
            if content.trim().is_empty() {
                return Err("Enter the code to save".into());
            }
            let summary = validated(text(values, "summary"), 1024)?;
            let prefix = validated(text(values, "prefix"), 256)?;
            let language = match choice(values, "language", &["Swift", "Objective-C", "C", "C++"])?
            {
                "Objective-C" => "Xcode.SourceCodeLanguage.Objective-C",
                "C" => "Xcode.SourceCodeLanguage.C",
                "C++" => "Xcode.SourceCodeLanguage.C-Plus-Plus",
                _ => "Xcode.SourceCodeLanguage.Swift",
            };
            let folder = snippet_dir()?;
            let id = process("/usr/bin/uuidgen", &[], None, 3).await?;
            let id = id.trim();
            if id.len() != 36 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                return Err("Could not allocate a snippet identifier".into());
            }
            let snippet = json!({
                "IDECodeSnippetIdentifier":id,"IDECodeSnippetTitle":name,"IDECodeSnippetSummary":summary,
                "IDECodeSnippetContents":content,"IDECodeSnippetCompletionPrefix":prefix,
                "IDECodeSnippetCompletionScopes":["All"],"IDECodeSnippetLanguage":language,
                "IDECodeSnippetUserSnippet":true,"IDECodeSnippetVersion":2
            });
            dispatch.claim()?;
            fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            let path = folder.join(format!("{id}.codesnippet"));
            plist::to_writer_xml(new_file(&path)?, &snippet).map_err(|e| e.to_string())?;
            return Ok("Created Xcode code snippet".into());
        }
        _ => return Err("Unknown Xcode creation command".into()),
    };
    let display = path.to_string_lossy();
    let opened = match xcode_app(ctx).await {
        Ok(app) => open_in_app(ctx, &display, &app).await,
        Err(error) => Err(error),
    };
    Ok(match opened {
        Ok(()) => format!("Created and opened {display}"),
        Err(error) => format!("Created {display}. Xcode could not open it: {error}"),
    })
}
