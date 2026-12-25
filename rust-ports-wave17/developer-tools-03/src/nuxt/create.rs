//! New files in a Nuxt project, from built-in templates or those of the person.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LARGEST: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Component,
    Page,
    Api,
    Layout,
    Composable,
}

const KINDS: [Kind; 5] = [Kind::Component, Kind::Page, Kind::Api, Kind::Layout, Kind::Composable];

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Kind::Component => "component",
            Kind::Page => "page",
            Kind::Api => "api",
            Kind::Layout => "layout",
            Kind::Composable => "composable",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::Component => "Component",
            Kind::Page => "Page",
            Kind::Api => "API Route",
            Kind::Layout => "Layout",
            Kind::Composable => "Composable",
        }
    }

    /// The folder in the project and among the templates of the person.
    fn folder(self) -> &'static str {
        match self {
            Kind::Component => "components",
            Kind::Page => "pages",
            Kind::Api => "api",
            Kind::Layout => "layouts",
            Kind::Composable => "composables",
        }
    }

    fn ending(self) -> &'static str {
        if matches!(self, Kind::Api | Kind::Composable) { "ts" } else { "vue" }
    }

    fn of(id: &str) -> Option<Self> {
        KINDS.into_iter().find(|kind| kind.id() == id)
    }
}

/// `my button` as `MyButton`.
fn pascal(name: &str) -> String {
    let parts = name.split(|c: char| !c.is_alphanumeric()).filter(|part| !part.is_empty());
    parts.map(|part| part.chars().take(1).flat_map(char::to_uppercase).chain(part.chars().skip(1)).collect::<String>()).collect()
}

/// `MyPage` as `my-page`. The brackets and dots of routes stay.
fn kebab(part: &str) -> String {
    let mut out = String::new();
    let mut last = ' ';
    for c in part.trim().chars() {
        if c.is_ascii_uppercase() && last.is_ascii_lowercase() {
            out.push('-');
        }
        out.push(if c.is_whitespace() || c == '_' { '-' } else { c.to_ascii_lowercase() });
        last = c;
    }
    out
}

/// The file below its folder, without the ending.
fn file_stem(kind: Kind, name: &str) -> Result<String, String> {
    let wrong = || "The name may have letters, digits, spaces, - and _. Pages and API routes can also use / . [ ]".to_owned();
    match kind {
        Kind::Component | Kind::Composable => {
            let mut name = pascal(name);
            if kind == Kind::Composable {
                let short = name.strip_prefix("Use").filter(|rest| rest.is_empty() || rest.starts_with(char::is_uppercase)).map(str::to_owned);
                name = format!("use{}", short.unwrap_or(name));
            }
            let starts_well = name.starts_with(|c: char| c.is_ascii_alphabetic()) && name != "use";
            if starts_well && name.chars().all(|c| c.is_ascii_alphanumeric()) && name.len() <= 100 { Ok(name) } else { Err(wrong()) }
        }
        _ => {
            let parts: Vec<String> = name.trim().trim_matches('/').split('/').map(kebab).collect();
            let fine = |part: &String| !part.is_empty() && !part.starts_with('.') && !part.ends_with('.') && part.len() <= 100 && part.chars().all(|c| c.is_ascii_alphanumeric() || "-.[]".contains(c));
            let nested = kind != Kind::Layout || parts.len() == 1;
            if parts.iter().all(fine) && nested && parts.len() <= 10 { Ok(parts.join("/")) } else { Err(wrong()) }
        }
    }
}

fn built_in(kind: Kind, stem: &str) -> String {
    let name = pascal(stem);
    match kind {
        Kind::Component => format!("<script setup lang=\"ts\">\ndefineProps<{{\n  label?: string\n}}>()\n</script>\n\n<template>\n  <div>\n    <slot>{{{{ label ?? '{name}' }}}}</slot>\n  </div>\n</template>\n"),
        Kind::Page => format!("<script setup lang=\"ts\">\nuseHead({{ title: '{name}' }})\n</script>\n\n<template>\n  <main>\n    <h1>{name}</h1>\n  </main>\n</template>\n"),
        Kind::Api => format!("export default defineEventHandler(async (event) => {{\n  return {{ route: '{stem}', method: event.method }}\n}})\n"),
        Kind::Layout => "<template>\n  <div>\n    <slot />\n  </div>\n</template>\n".into(),
        Kind::Composable => format!("export function {stem}() {{\n  const value = ref<string | null>(null)\n\n  return {{ value }}\n}}\n"),
    }
}

/// The templates of the person as `(kind, name)`.
fn templates(root: &Path) -> Vec<(Kind, String)> {
    let mut all = vec![];
    for kind in KINDS {
        let entries = std::fs::read_dir(root.join(kind.folder())).into_iter().flatten().flatten().map(|entry| entry.path());
        let fits = |path: &PathBuf| path.is_file() && path.extension().is_some_and(|ending| ending == kind.ending());
        let mut names: Vec<String> = entries.filter(fits).filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned())).collect();
        names.sort();
        all.extend(names.into_iter().take(100).map(|name| (kind, name)));
    }
    all
}

/// `None` for the built-in template.
fn content(kind: Kind, templates_root: Option<&Path>, chosen: &str) -> Result<Option<String>, String> {
    let name = match chosen.split_once(':') {
        None => "default",
        Some((of, name)) if of == kind.id() => name,
        Some((of, _)) => {
            let title = Kind::of(of).map_or("Another", Kind::title);
            return Err(format!("This template is for the file type {title}"));
        }
    };
    let Some(root) = templates_root else { return Ok(None) };
    if name.contains(['/', '\\']) || name.starts_with('.') {
        return Err("This template no longer exists".into());
    }
    let file = root.join(kind.folder()).join(format!("{name}.{}", kind.ending()));
    match std::fs::metadata(&file) {
        Ok(info) if info.len() > LARGEST => Err("This template is larger than 1 MB".into()),
        Ok(_) => std::fs::read_to_string(&file).map(Some).map_err(|_| "This template cannot be read".into()),
        Err(_) if name == "default" => Ok(None),
        Err(_) => Err("This template no longer exists".into()),
    }
}

/// Where the pages and components of the project are. Before Nuxt 4 that was the project folder.
fn source(project: &Path) -> PathBuf {
    let app = project.join("app");
    let older = ["app.vue", "pages", "components", "layouts", "composables"].iter().any(|name| project.join(name).exists());
    if !app.is_dir() && older { project.to_owned() } else { app }
}

fn is_nuxt(project: &Path) -> bool {
    let config = ["ts", "js", "mjs", "mts"].iter().any(|ending| project.join(format!("nuxt.config.{ending}")).is_file());
    config || std::fs::read_to_string(project.join("package.json")).is_ok_and(|text| text.contains("\"nuxt\""))
}

fn write(kind: Kind, project: &Path, name: &str, template: Option<String>) -> Result<PathBuf, String> {
    if !project.is_absolute() || !project.is_dir() {
        return Err("Choose the folder of your Nuxt project".into());
    }
    if !is_nuxt(project) {
        return Err("This folder is not a Nuxt project: it has no nuxt.config file and no nuxt in package.json".into());
    }
    let stem = file_stem(kind, name)?;
    let folder = if kind == Kind::Api { project.join("server/api") } else { source(project).join(kind.folder()) };
    let file = folder.join(format!("{stem}.{}", kind.ending()));
    let parent = file.parent().unwrap_or(&folder);
    std::fs::create_dir_all(parent).map_err(|_| "The folder for the file cannot be created")?;
    // A link inside the project must not lead the new file out of it.
    let inside = std::fs::canonicalize(project).and_then(|root| Ok(std::fs::canonicalize(parent)?.starts_with(root)));
    if !inside.unwrap_or(false) {
        return Err("The folder for the file is outside the project".into());
    }
    let mut made = std::fs::OpenOptions::new().write(true).create_new(true).open(&file).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => format!("{stem}.{} already exists. Nothing was changed.", kind.ending()),
        _ => "The file cannot be created".into(),
    })?;
    let text = template.unwrap_or_else(|| built_in(kind, &stem));
    made.write_all(text.as_bytes()).map_err(|_| "The file could not be written completely")?;
    Ok(file)
}

fn templates_root(state: &Value) -> Option<PathBuf> {
    let set = ui::text(&state["preferences"], "customTemplatesPath").trim();
    (!set.is_empty()).then(|| kit::expand(set))
}

pub async fn form(_ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let root = templates_root(state);
    let missing = root.as_ref().is_some_and(|root| !root.is_dir());
    let own = kit::blocking(move || Ok(root.map(|root| templates(&root)).unwrap_or_default())).await?;
    let mut view = View::default();
    let submit = view.send("Create File", "create", Value::Null);
    let kinds: Vec<(String, String)> = KINDS.iter().map(|kind| (kind.id().into(), kind.title().into())).collect();
    let chosen = Kind::of(ui::text(&state["context"], "type")).unwrap_or(Kind::Component);
    let mut options = vec![("default".to_owned(), "Default".to_owned())];
    options.extend(own.iter().filter(|(_, name)| name != "default").map(|(kind, name)| (format!("{}:{name}", kind.id()), format!("{name} ({})", kind.title()))));
    let project = ui::text(&state["context"], "projectPath");
    let start: Vec<&str> = [project].into_iter().filter(|path| !path.is_empty()).collect();
    let hint = if missing {
        "The templates folder in the extension settings was not found."
    } else if own.is_empty() {
        "Your own templates: choose a folder in the extension settings, with .vue files in components, pages and layouts, and .ts files in api and composables."
    } else {
        "A template named default in your templates folder replaces the built-in one."
    };
    let fields = vec![
        kit::choice("type", "File Type", chosen.id(), &kinds),
        kit::choice("template", "Template", "default", &options),
        ui::node("Form.TextField", json!({"id": "name", "title": "Name", "placeholder": "UserCard, blog/[slug], users"}), vec![]),
        ui::node(
            "Form.FilePicker",
            json!({"id": "projectPath", "title": "Project Folder", "allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false, "defaultValue": start}),
            vec![],
        ),
        ui::node("Form.Description", json!({"text": hint}), vec![]),
    ];
    let root = ui::node("Form", json!({"actionIds": [submit]}), fields);
    Ok(view.finish(state, "Quick Create", root))
}

pub async fn submit(state: &mut Value, payload: &Value) -> CoreResult {
    let kind = Kind::of(kit::field(payload, "type")).ok_or("Choose a file type")?;
    let chosen = kit::field(payload, "template").to_owned();
    let mut name = kit::field(payload, "name").trim().to_owned();
    if name.is_empty() {
        name = chosen.split_once(':').map(|(_, name)| name.to_owned()).ok_or("Enter a name")?;
    }
    let picked = &payload["formValues"]["projectPath"];
    let project = PathBuf::from(picked.as_str().or_else(|| picked[0].as_str()).unwrap_or_default());
    let (root, folder) = (templates_root(state), project.clone());
    let file = kit::blocking(move || {
        let template = content(kind, root.as_deref(), &chosen)?;
        write(kind, &folder, &name, template)
    })
    .await?;
    // The next file usually belongs to the same project.
    state["context"] = json!({"type": kind.id(), "projectPath": project});
    let path = file.to_string_lossy().into_owned();
    let mut view = View::default();
    let actions = vec![
        view.act("Open File", "open-file", path.clone()),
        view.act("Show in Folder", "show-file", path.clone()),
        view.act("Copy Path", "copy", path.clone()),
        view.act("Create Another File", "again", Value::Null),
    ];
    let back = view.hook("again", Value::Null);
    let markdown = format!("# {} created\n\n{}", kind.title(), kit::fenced(&path));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    Ok(kit::with_notice(view.finish(state, "Quick Create", root), &format!("{} created", kind.title()), true))
}

pub async fn open(ctx: &ExtensionContext, verb: &str, path: &Value) -> CoreResult {
    let reply = if verb == "open-file" { ctx.host("host.shell.open", json!({"target": path})).await? } else { ctx.host("host.shell.reveal", json!({"path": path})).await? };
    ui::checked(reply, "Tezbar could not open the file")?;
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_rules_of_nuxt() {
        let stem = |kind, name| file_stem(kind, name).unwrap();
        assert_eq!(stem(Kind::Component, "user card"), "UserCard");
        assert_eq!(stem(Kind::Component, "blog/post-list"), "BlogPostList");
        assert_eq!(stem(Kind::Page, "/blog/MyPosts/[slug]"), "blog/my-posts/[slug]");
        assert_eq!(stem(Kind::Page, "[...all]"), "[...all]");
        assert_eq!(stem(Kind::Api, "users.get"), "users.get");
        assert_eq!(stem(Kind::Layout, "My Admin"), "my-admin");
        for name in ["useCounter", "counter", "use-counter", "Counter"] {
            assert_eq!(stem(Kind::Composable, name), "useCounter", "{name}");
        }
        assert_eq!(stem(Kind::Composable, "user"), "useUser");
    }

    #[test]
    fn names_never_leave_the_folder() {
        for name in ["", " ", "..", "../a", "a/../../b", "a//b", ".env", "C:\\a", "a\\b", "Привет", "👋", "a:b"] {
            assert!(file_stem(Kind::Page, name).is_err(), "{name}");
        }
        for (kind, name) in [(Kind::Component, "7up"), (Kind::Component, "👋"), (Kind::Composable, "use"), (Kind::Layout, "a/b")] {
            assert!(file_stem(kind, name).is_err(), "{name}");
        }
        assert!(file_stem(Kind::Component, &"a".repeat(500)).is_err());
    }

    #[test]
    fn files_go_where_the_project_has_them() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        assert!(write(Kind::Page, root, "a", None).unwrap_err().contains("not a Nuxt project"));
        std::fs::write(root.join("nuxt.config.ts"), "").unwrap();
        assert_eq!(write(Kind::Page, root, "blog/a", None).unwrap(), root.join("app/pages/blog/a.vue"));
        assert!(write(Kind::Page, root, "blog/a", Some("other".into())).unwrap_err().contains("already exists"));
        assert_eq!(write(Kind::Api, root, "users", None).unwrap(), root.join("server/api/users.ts"));
        let older = tempfile::tempdir().unwrap();
        std::fs::write(older.path().join("package.json"), "{\"devDependencies\":{\"nuxt\":\"3\"}}").unwrap();
        std::fs::create_dir(older.path().join("pages")).unwrap();
        assert_eq!(write(Kind::Component, older.path(), "a", None).unwrap(), older.path().join("components/A.vue"));
    }

    #[test]
    fn own_templates_replace_the_built_in_ones() {
        let folder = tempfile::tempdir().unwrap();
        for (file, text) in [("components/card.vue", "card"), ("components/default.vue", "mine"), ("components/a.ts", "x"), ("api/list.ts", "list")] {
            let path = folder.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let root = Some(folder.path());
        assert_eq!(templates(folder.path()), [(Kind::Component, "card".into()), (Kind::Component, "default".into()), (Kind::Api, "list".into())]);
        assert_eq!(content(Kind::Component, root, "component:card").unwrap().as_deref(), Some("card"));
        assert_eq!(content(Kind::Component, root, "default").unwrap().as_deref(), Some("mine"));
        assert_eq!(content(Kind::Page, root, "default").unwrap(), None);
        assert!(content(Kind::Page, root, "component:card").unwrap_err().contains("Component"));
        assert!(content(Kind::Component, root, "component:../../x").is_err());
        assert!(built_in(Kind::Component, "UserCard").contains("{{ label ?? 'UserCard' }}"));
    }
}
