//! NuGet: finds .NET packages and copies the command or line that adds one to a project.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SEARCH: &str = "https://azuresearch-usnc.nuget.org/query";
const PAGES: &str = "https://www.nuget.org/packages/";
/// Some packages have thousands of versions.
const VERSIONS: usize = 300;

struct Packages;

/// Ids and versions become part of commands, so nothing but the characters NuGet allows is let in.
fn token(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    (!text.is_empty() && text.len() <= 128 && text.chars().all(|c| c.is_alphanumeric() || "-_.+".contains(c))).then(|| text.to_owned())
}

fn words(value: &Value) -> Vec<String> {
    match value {
        // One author can come as a plain text.
        Value::String(_) => vec![kit::line(value)],
        _ => kit::array(value).iter().take(50).map(kit::line).filter(|word| !word.is_empty()).collect(),
    }
}

fn slim(package: &Value) -> Option<Value> {
    let (id, version) = (token(&package["id"])?, token(&package["version"])?);
    let versions: Vec<String> = kit::array(&package["versions"]).iter().rev().filter_map(|entry| token(&entry["version"])).take(VERSIONS).collect();
    let title = Some(kit::line(&package["title"])).filter(|title| !title.is_empty()).unwrap_or_else(|| id.clone());
    Some(json!({
        "id": id, "version": version, "title": title, "icon": kit::line(&package["iconUrl"]), "project": kit::line(&package["projectUrl"]),
        "about": ui::bounded(package["description"].as_str().unwrap_or_default(), 20_000),
        "authors": words(&package["authors"]).join(", "), "tags": words(&package["tags"]),
        "downloads": package["totalDownloads"].as_u64().unwrap_or(0), "versions": versions,
    }))
}

fn command(style: &str, package: &Value) -> String {
    let (id, version) = (kit::text(package, "id"), kit::text(package, "version"));
    match style {
        "package-manager" => format!("Install-Package {id} -Version {version}"),
        "package-reference" => format!("<PackageReference Include=\"{id}\" Version=\"{version}\" />"),
        // The setting says "Packet", the program is called paket.
        "packet-cli" => format!("paket add {id} --version {version}"),
        _ => format!("dotnet add package {id} --version {version}"),
    }
}

fn picture(package: &Value) -> Value {
    kit::picture_or(kit::text(package, "icon"), kit::icon("⬡", "#3b82f6"))
}

impl Packages {
    fn page(&self, package: &Value, view: &mut View) -> (String, Value) {
        let (title, id) = (kit::text(package, "title"), kit::text(package, "id"));
        let (add, site) = (kit::text(package, "command"), format!("{PAGES}{id}"));
        let mut actions = vec![
            kit::copy(view, "Copy Install Command", add, "Install command copied"),
            view.action("Paste Install Command", "paste", add),
            kit::open(view, "View on NuGet", &site),
        ];
        let project = tezbar_port_kit::web::safe_link(kit::text(package, "project"));
        if let Some(project) = &project {
            actions.push(kit::open(view, "Open Project Website", project));
        }
        let tags = kit::array(&package["tags"]).iter().map(|tag| (kit::line(tag), String::new())).collect();
        let mut facts = vec![
            Fact::Label("Package", id.into()),
            Fact::Label("Authors", kit::text(package, "authors").into()),
            Fact::Label("Downloads", kit::grouped(package["downloads"].as_u64().unwrap_or(0))),
            Fact::Tags("Tags", tags),
            Fact::Line,
            Fact::Link("About".into(), "View on NuGet".into(), site.clone()),
            Fact::Link("Project".into(), "Open website".into(), project.unwrap_or_default()),
            Fact::Line,
        ];
        for (at, version) in kit::array(&package["versions"]).iter().map(kit::line).enumerate() {
            let label = if at == 0 { "Versions" } else { "" };
            facts.push(Fact::Link(label.into(), version.clone(), format!("{site}/{}", encode_component(&version))));
        }
        let about = ui::escape_markdown(kit::text(package, "about"));
        (title.into(), kit::detail(&format!("# {}\n\n{about}", ui::escape_markdown(title)), facts, actions))
    }
}

impl App for Packages {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"search": "remote", "query": ""})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["package"].is_object() {
            return Ok(());
        }
        let query = encode_component(kit::text(screen, "query"));
        let early = kit::setting(payload, "nuget-channel") == Some("preview");
        let answer = kit::fetch(&format!("{SEARCH}?q={query}&prerelease={early}&semVerLevel=2.0.0"), "NuGet").await?;
        let found = answer["data"].as_array().ok_or_else(|| kit::unreadable("NuGet"))?;
        screen["rows"] = found.iter().take(100).filter_map(slim).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["package"].is_object() {
            return self.page(&screen["package"], view);
        }
        let mut items = vec![];
        for package in kit::array(&screen["rows"]) {
            let actions = vec![
                view.action("Show Details", "details", package.clone()),
                view.action("Copy Install Command", "copy-command", package.clone()),
                view.action("Paste Install Command", "paste-command", package.clone()),
            ];
            let extras = vec![format!("⇩ {}", kit::compact(package["downloads"].as_u64().unwrap_or(0))), kit::text(package, "version").into()];
            items.push(Row { id: kit::text(package, "id"), title: kit::text(package, "title"), icon: picture(package), extras, actions, ..Row::default() }.build());
        }
        if items.is_empty() {
            let refresh = kit::refresh(view);
            items.push(kit::nothing("No Packages Found", "NuGet knows no package for this text.", &[refresh]));
        }
        ("NuGet".into(), kit::list(items, kit::props(screen, "Search NuGet packages", false)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, mut data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        let line = command(kit::setting(payload, "command-to-copy").unwrap_or_default(), &data);
        match verb {
            "details" => {
                if let Some(package) = data.as_object_mut() {
                    package.insert("command".into(), json!(line));
                }
                Ok(After::Push(json!({"package": data})))
            }
            "copy-command" => {
                kit::copy_text(ctx, &line).await?;
                Ok(After::Said("Install command copied".into()))
            }
            "paste-command" => kit::paste(ctx, &line).await.map(|()| After::Stay).map_err(Fault::from),
            "paste" => kit::paste(ctx, data.as_str().unwrap_or_default()).await.map(|()| After::Stay).map_err(Fault::from),
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Packages, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_has_its_command() {
        let package = json!({"id": "A.B", "version": "1.0-rc.1"});
        for (style, line) in [
            ("package-manager", "Install-Package A.B -Version 1.0-rc.1"),
            ("dotnet-cli", "dotnet add package A.B --version 1.0-rc.1"),
            ("package-reference", "<PackageReference Include=\"A.B\" Version=\"1.0-rc.1\" />"),
            ("packet-cli", "paket add A.B --version 1.0-rc.1"),
            ("", "dotnet add package A.B --version 1.0-rc.1"),
        ] {
            assert_eq!(command(style, &package), line);
        }
    }

    #[test]
    fn a_hostile_id_never_becomes_a_command() {
        for bad in [json!(null), json!({"id": "a; rm", "version": "1"}), json!({"id": "a", "version": "1\n2"}), json!({"id": "a", "version": 1}), json!([])] {
            assert!(slim(&bad).is_none(), "{bad}");
        }
        let package = slim(&json!({"id": "a", "version": "2", "authors": "One", "tags": {"x": 1}, "versions": [{"version": "1"}, {"version": "2"}, 5]})).unwrap();
        assert_eq!((&package["authors"], &package["title"], &package["versions"]), (&json!("One"), &json!("a"), &json!(["2", "1"])));
    }
}
