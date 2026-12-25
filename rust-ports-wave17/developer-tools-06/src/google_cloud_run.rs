//! Shows the newest revisions of a Cloud Run service and moves all of its traffic to one of them.
use crate::kit::{self, array, text, After, App, Fault, Page, View};
use crate::process::{self, Trouble};
use crate::places;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "choice";
const READ: u64 = 60;
/// Tezbar ends the whole call after five minutes, and the question before it takes time too.
const MOVE: u64 = 170;

struct CloudRun<'a> {
    path: &'a str,
    region: &'a str,
}

/// The program behind the path from the settings.
fn gcloud(raw: &str) -> Result<PathBuf, Fault> {
    let path = places::expand(raw);
    let missing = |message: String| Fault::setup("Google Cloud CLI Not Found", message);
    if path.components().count() < 2 {
        let name = if raw.trim().is_empty() { "gcloud".into() } else { path.display().to_string() };
        return places::program(&name).ok_or_else(|| missing(format!("“{name}” is not on the search path. Install the Google Cloud CLI, or give its full path in the settings.")));
    }
    let path = if path.is_dir() { path.join("gcloud") } else { path };
    // Beside gcloud.cmd lies a script of the same name that only runs in a Unix shell.
    let runnable = !cfg!(windows) || path.extension().is_some();
    let choices = [runnable.then(|| path.clone()), cfg!(windows).then(|| path.with_extension("cmd"))];
    choices
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
        .ok_or_else(|| missing(format!("There is no program at {}. Check the path in the settings.", path.display())))
}

/// Names go into the arguments of a command, so only those that Google allows are taken.
fn proper(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.len() <= 200 && name.chars().all(|c| c.is_ascii_alphanumeric() || "-._:".contains(c))
}

fn name(item: &Value) -> Option<&str> {
    Some(text(&item["metadata"], "name")).filter(|name| proper(name))
}

/// The share of the traffic and the tags of a revision; `None` when it is not named at all.
fn traffic(service: &Value, revision: &str) -> Option<(u64, Vec<String>)> {
    let named: Vec<&Value> = array(&service["traffic"]).iter().filter(|one| text(one, "revisionName") == revision).collect();
    let share = named.iter().filter_map(|one| one["percent"].as_u64()).fold(0, u64::saturating_add);
    let tags = named.iter().map(|one| text(one, "tag").to_owned()).filter(|tag| !tag.is_empty()).collect();
    (!named.is_empty()).then_some((share, tags))
}

fn failed(what: &str, output: &process::Output) -> Fault {
    let reason = output.reason();
    let low = reason.to_lowercase();
    if ["gcloud auth login", "active account", "reauthentication", "refreshing your current auth"].iter().any(|sign| low.contains(sign)) {
        return Fault::new("Not Signed In", format!("The Google Cloud CLI is not signed in. Run “gcloud auth login” in a terminal, then refresh. It said: {reason}"));
    }
    Fault::new(what, reason)
}

impl CloudRun<'_> {
    async fn gcloud(&self, what: &str, args: &[String], seconds: u64) -> Result<Vec<u8>, Fault> {
        let quiet = [("CLOUDSDK_CORE_DISABLE_PROMPTS", "1"), ("CLOUDSDK_CORE_DISABLE_COLOR", "1"), ("CLOUDSDK_COMPONENT_MANAGER_DISABLE_UPDATE_CHECK", "1")];
        let quiet = quiet.map(|(name, value)| (name.to_owned(), value.to_owned()));
        match process::run(&gcloud(self.path)?, args, &quiet, seconds).await {
            Ok(output) if output.success => Ok(output.stdout),
            Ok(output) => Err(failed(what, &output)),
            Err(trouble) => Err(Fault::new(what, String::from(trouble))),
        }
    }

    async fn items(&self, what: &str, args: &[String]) -> Result<Vec<Value>, Fault> {
        let answer = self.gcloud(what, args, READ).await?;
        let answer: Value = serde_json::from_slice(&answer).map_err(|_| Fault::new(what, "The Google Cloud CLI did not answer with a list. Check the path in the settings."))?;
        answer.as_array().cloned().ok_or_else(|| Fault::new(what, "The Google Cloud CLI did not answer with a list."))
    }

    async fn services(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let answer = self.gcloud("Project Not Found", &["config", "get-value", "project"].map(str::to_owned), READ).await?;
        let project = ui::clean_line(&String::from_utf8_lossy(&answer), 300);
        if !proper(&project) {
            return Err(Fault::new("No Project Chosen", "The Google Cloud CLI has no project. Run “gcloud config set project PROJECT_ID” in a terminal, then refresh."));
        }
        let args = ["run", "services", "list", &format!("--project={project}"), &format!("--region={}", self.region), "--format=json(metadata.name,status.traffic)"].map(str::to_owned);
        let services: Vec<Value> = self
            .items("Services Not Loaded", &args)
            .await?
            .iter()
            .filter_map(|service| Some(json!({"name": name(service)?, "traffic": service["status"]["traffic"]})))
            .collect();
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let wanted = [text(screen, "service"), text(&saved, "service")].into_iter().find(|wanted| services.iter().any(|one| one["name"] == *wanted));
        let service = wanted.or(services.first().map(|one| text(one, "name"))).unwrap_or_default().to_owned();
        kit::set(screen, "project", project);
        kit::set(screen, "service", service);
        kit::set(screen, "services", services);
        Ok(())
    }
}

fn chosen(screen: &Value) -> &Value {
    let service = text(screen, "service");
    array(&screen["services"]).iter().find(|one| one["name"] == service).unwrap_or(&Value::Null)
}

impl App for CloudRun<'_> {
    fn home(&self) -> Value {
        json!({"kind": "revisions", "search": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !proper(self.region) {
            return Err(Fault::setup("No Region Chosen", "Choose the region of your Cloud Run services in the settings."));
        }
        if screen["picked"].take() != true {
            self.services(ctx, screen).await?;
        }
        let service = text(screen, "service").to_owned();
        let mut revisions = vec![];
        if !service.is_empty() {
            let (project, region) = (format!("--project={}", text(screen, "project")), format!("--region={}", self.region));
            let args = ["run", "revisions", "list", "--limit=25", &format!("--service={service}"), &project, &region, "--format=json(metadata.name)"].map(str::to_owned);
            let found = self.items("Revisions Not Loaded", &args).await?;
            revisions.extend(found.iter().filter_map(name).map(str::to_owned));
        }
        kit::set(screen, "revisions", revisions);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (service, query) = (chosen(screen), text(screen, "query"));
        let mut rows: Vec<Value> = vec![];
        for revision in kit::strings(&screen["revisions"]).iter().filter(|revision| kit::matches(query, revision)) {
            let current = traffic(service, revision);
            let (glyph, tint) = match &current {
                None => ("✕", "secondaryText"),
                Some((100.., _)) => ("✓", "green"),
                Some(_) => ("✓", "primaryText"),
            };
            let mut facts = vec![];
            if let Some((share, tags)) = current {
                facts.extend(tags.into_iter().map(kit::tag));
                facts.push(kit::note(format!("{share}% of traffic")));
            }
            let actions = vec![view.action("Migrate Traffic", "migrate", revision.as_str()), view.action("Copy Revision Name", "copy", revision.as_str()), kit::refresh(view)];
            rows.push(kit::row(revision, revision, kit::icon(glyph, tint), facts, actions));
        }
        let place = format!("{} · {}", text(screen, "project"), self.region);
        let services = array(&screen["services"]);
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            rows.push(if services.is_empty() {
                ui::empty("List.EmptyView", "No Services", &format!("There is no Cloud Run service in {place}. The region can be changed in the settings."), &ids)
            } else {
                kit::nothing(screen, "No Revisions", "This service has no revision yet.", &ids)
            });
        }
        let mut root = kit::list(screen, "Search revisions…", false, rows);
        if !services.is_empty() {
            let names = services.iter().map(|one| text(one, "name")).map(|name| (name, name));
            let dropdown = view.dropdown("Select Service", text(screen, "service"), "service", names);
            kit::prop(&mut root, "searchBarAccessory", dropdown);
        }
        Page::new(format!("Cloud Run · {place}"), root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "service" => {
                let service = text(&payload["formValues"], "value").to_owned();
                if !array(&screen["services"]).iter().any(|one| one["name"] == service.as_str()) {
                    return Ok(After::Redraw);
                }
                kit::remember(ctx, STORE, "service".into(), json!(service)).await?;
                kit::set(screen, "service", service);
                kit::set(screen, "picked", true);
                Ok(After::Reload)
            }
            "migrate" => self.migrate(ctx, data.as_str().unwrap_or_default(), screen).await,
            _ => Ok(After::Stay),
        }
    }
}

impl CloudRun<'_> {
    async fn migrate(&self, ctx: &ExtensionContext, revision: &str, screen: &Value) -> Result<After, Fault> {
        let (service, project) = (text(screen, "service"), text(screen, "project"));
        if traffic(chosen(screen), revision).is_some_and(|(share, _)| share >= 100) {
            return Ok(After::Said(format!("{revision} already gets all traffic")));
        }
        let question = format!("Project: {project}\nRegion: {}\nService: {service}\nRevision: {revision}\n\nThis revision will get 100% of the live traffic, and all others none.", self.region);
        if !kit::confirm(ctx, &format!("Migrate traffic of {service}?"), &question, "Migrate Traffic").await? {
            return Ok(After::Stay);
        }
        let args = ["run", "services", "update-traffic", service, &format!("--project={project}"), &format!("--region={}", self.region), &format!("--to-revisions={revision}=100"), "--quiet"];
        let output = process::run(Path::new(&gcloud(self.path)?), &args, &[], MOVE).await.map_err(|trouble| match trouble {
            Trouble::Late(seconds) => Fault::new("No Answer Yet", format!("Google Cloud did not finish within {seconds} seconds. The traffic may still have moved: refresh before you try again.")),
            Trouble::Start(why) => Fault::new("Traffic Not Migrated", why),
        })?;
        if !output.success {
            return Err(failed("Traffic Not Migrated", &output));
        }
        Ok(After::Changed(format!("Traffic of {service} migrated to {revision}")))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let settings = &payload["preferences"];
    let app = CloudRun { path: text(settings, "gcloudPath"), region: text(settings, "region").trim() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_of_a_revision_is_added_up() {
        let service = json!({"traffic": [{"revisionName": "a", "percent": 60}, {"revisionName": "a", "tag": "blue"}, {"revisionName": "b", "tag": "green"}, 5]});
        assert_eq!(traffic(&service, "a"), Some((60, vec!["blue".into()])));
        assert_eq!(traffic(&service, "b"), Some((0, vec!["green".into()])));
        assert_eq!((traffic(&service, "c"), traffic(&Value::Null, "a")), (None, None));
    }

    #[test]
    fn only_real_names_reach_the_command() {
        assert!(proper("web-00012-abc") && proper("example.com:project"));
        for bad in ["", "--region=x", "a b", "имя", "a&b", "a=1", "(unset)"] {
            assert!(!proper(bad), "{bad}");
        }
    }

    #[test]
    fn the_program_is_found_or_the_settings_are_named() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join(if cfg!(windows) { "gcloud.cmd" } else { "gcloud" });
        std::fs::write(&file, "").unwrap();
        std::fs::write(temp.path().join("gcloud"), "").unwrap();
        for raw in [temp.path().join("gcloud"), temp.path().to_path_buf(), file.clone()] {
            assert_eq!(gcloud(&raw.display().to_string()).unwrap(), file);
        }
        assert!(gcloud(&temp.path().join("нет").display().to_string()).unwrap_err().settings);
    }

    #[test]
    fn a_missing_sign_in_is_told_apart() {
        let output = |said: &str| process::Output { success: false, stdout: vec![], stderr: said.into() };
        assert_eq!(failed("X", &output("ERROR: You do not currently have an active account selected.")).title, "Not Signed In");
        assert_eq!(failed("X", &output("ERROR: denied")), Fault::new("X", "ERROR: denied"));
    }
}
