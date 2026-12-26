//! The two menu bar items: the projects with their services, and the newest deployments.
use super::api;
use crate::{
    kit::{self, text},
    tray::{Menu, Slot, Source, ENTRIES},
};
use std::time::Duration;

/// So many services are named in the menu of one project.
const SERVICES: usize = 20;
/// So many projects are looked at.
const PROJECTS: usize = 60;

pub struct Projects;
pub struct Deployments;

impl Source for Projects {
    const KEY: &'static str = "menu-bar-projects";
    const NAME: &'static str = "Zeabur Projects";
    const EVERY: Duration = Duration::from_secs(600);

    fn slot() -> &'static Slot {
        static SLOT: Slot = Slot::new();
        &SLOT
    }

    async fn build(token: &str) -> Result<Menu, String> {
        let projects = api::projects(token).await?;
        let jobs = projects.iter().take(PROJECTS).map(|project| {
            let (token, id) = (token.to_owned(), text(project, "id").to_owned());
            async move { api::service_names(&token, &id).await }
        });
        let services = kit::gather(jobs.collect()).await;
        let mut menu = Menu::named("Your Zeabur projects");
        menu.link("Open Dashboard", "https://zeabur.com/projects");
        menu.separator();
        menu.label("Projects");
        if projects.is_empty() {
            menu.label("No projects found");
        }
        for (place, (project, found)) in projects.iter().zip(services).enumerate() {
            let (id, env) = (text(project, "id"), text(project, "env"));
            let mut inner = Menu::default();
            inner.link("Open Project", &api::project_url(id));
            inner.separator();
            match found {
                Some(Ok(found)) if found.is_empty() => inner.label("No services"),
                Some(Ok(found)) => {
                    for (service, name) in found.iter().take(SERVICES) {
                        inner.link(name, &api::service_url(id, service, env));
                    }
                    if found.len() > SERVICES {
                        inner.label(&format!("and {} more", found.len() - SERVICES));
                    }
                }
                _ => inner.label("The services could not be loaded"),
            }
            if menu.len() + inner.len() + 2 > ENTRIES {
                menu.link(&format!("{} More Projects…", projects.len() - place), "https://zeabur.com/projects");
                break;
            }
            menu.submenu(text(project, "name"), inner);
        }
        Ok(menu)
    }
}

impl Source for Deployments {
    const KEY: &'static str = "menu-bar-deployment";
    const NAME: &'static str = "Zeabur Deployments";
    const EVERY: Duration = Duration::from_secs(300);

    fn slot() -> &'static Slot {
        static SLOT: Slot = Slot::new();
        &SLOT
    }

    async fn build(token: &str) -> Result<Menu, String> {
        let projects: Vec<_> = api::projects(token).await?.into_iter().filter(|project| !text(project, "env").is_empty()).take(PROJECTS).collect();
        let jobs = projects.iter().map(|project| {
            let (token, id) = (token.to_owned(), text(project, "id").to_owned());
            async move { api::service_names(&token, &id).await }
        });
        let mut places = vec![];
        for (project, found) in projects.iter().zip(kit::gather(jobs.collect()).await) {
            for (service, name) in found.and_then(Result::ok).unwrap_or_default() {
                places.push((project, service, name));
            }
        }
        let jobs = places.iter().take(200).map(|(project, service, _)| {
            let (token, service, env) = (token.to_owned(), service.clone(), text(project, "env").to_owned());
            async move { api::recent(&token, &service, &env).await }
        });
        let mut rows = vec![];
        let answers = kit::gather(jobs.collect()).await;
        // A service without any answer is left out, but nothing at all is a problem to report.
        let failed = answers.iter().flatten().find_map(|answer| answer.as_ref().err()).cloned();
        for ((project, service, name), found) in places.iter().zip(answers) {
            for deployment in found.and_then(Result::ok).unwrap_or_default() {
                let Some(at) = kit::moment(&deployment["at"]) else { continue };
                let status = text(&deployment, "status").to_lowercase();
                let title = format!("{} {name} · {} · {} · {status}", mark(&status), text(project, "name"), api::ago(&deployment["at"]));
                rows.push((at, title, api::deployment_url(text(project, "id"), service, text(&deployment, "id"), text(project, "env"))));
            }
        }
        if let Some(fault) = failed.filter(|_| rows.is_empty()) {
            return Err(fault.into());
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.0));
        let mut menu = Menu::named("Recent Zeabur deployments");
        menu.label("Recent Deployments");
        if rows.is_empty() {
            menu.label("No deployments found");
        }
        for (_, title, url) in rows.iter().take(10) {
            menu.link(title, url);
        }
        Ok(menu)
    }
}

/// A sign for the state of a deployment, because the entries have no colours.
pub fn mark(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "running" => "✓",
        "pending" | "building" | "deploying" => "…",
        "failed" | "crashed" => "✗",
        "canceled" | "removed" => "−",
        _ => "○",
    }
}
