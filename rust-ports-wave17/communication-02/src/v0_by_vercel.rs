//! v0 by Vercel: chats, messages, projects, billing and key profiles through the v0 API.
mod api;
mod show;
mod words;

use crate::kit::{self, entered, text, After, App, Fault, Page, View};
use api::{part, Access};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// v0 gives at most this many chats at once.
const PAGE: usize = 60;
const MOST_CHATS: usize = 300;
const LONGEST_MESSAGE: usize = 10_000;
const MOST_ATTACHMENTS: usize = 10;

struct V0<'a> {
    command: &'a str,
    preferences: &'a Value,
}

/// The variables in `KEY=VALUE` lines.
fn variables(raw: &str) -> Result<Vec<Value>, String> {
    let mut found = vec![];
    for (index, line) in raw.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
        // The line itself may be a secret, so only its number is told.
        let (key, value) = line.split_once('=').ok_or_else(|| format!("Line {} has no “=”", index + 1))?;
        let key = key.trim();
        if key.is_empty() || key.chars().count() > 255 || value.chars().count() > 1000 {
            return Err(format!("Line {} needs a name of up to 255 and a value of up to 1000 characters", index + 1));
        }
        found.push(json!({"key": key, "value": value}));
    }
    Ok(found)
}

/// Favourites first, then the latest change first.
fn sort(chats: &mut [Value]) {
    chats.sort_by(|a, b| {
        let rank = |chat: &Value| (chat["favorite"] == true, text(chat, "updatedAt").to_owned());
        rank(b).cmp(&rank(a))
    });
}

/// What the lists need of a chat.
fn chat(raw: &Value) -> Option<Value> {
    let id = kit::id(&raw["id"]);
    let version = &raw["latestVersion"];
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "name": ui::clean_line(text(raw, "name"), 300), "privacy": raw["privacy"], "favorite": raw["favorite"],
            "updatedAt": raw["updatedAt"], "projectId": kit::id(&raw["projectId"]), "version": kit::id(&version["id"]),
            "status": version["status"], "demo": web::safe_link(text(version, "demoUrl")),
        })
    })
}

/// Id and name of projects or scopes.
fn names(answer: &Value) -> Vec<Value> {
    let named = |entry: &Value| {
        let (id, name) = (kit::id(&entry["id"]), ui::clean_line(text(entry, "name"), 200));
        (!id.is_empty()).then(|| json!({"id": id, "name": if name.is_empty() { "Untitled".to_owned() } else { name }}))
    };
    kit::array(&answer["data"]).iter().filter_map(named).take(500).collect()
}

fn made(answer: &Value) -> Result<String, Fault> {
    let id = kit::id(&answer["id"]);
    if id.is_empty() { Err(Fault::titled("Unreadable Answer", "v0 did not say what it made. Look into your chats and projects before you try again.")) } else { Ok(id) }
}

impl V0<'_> {
    async fn access(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<Access, Fault> {
        let access = Access::new(ctx, self.preferences, None).await?;
        if screen["scope"].is_null() {
            screen["scope"] = json!(access.scope);
        }
        Ok(access)
    }

    /// Projects and scopes only help to choose; without them the screen still works.
    async fn lists(access: &Access, screen: &mut Value) {
        let scope = text(screen, "scope").to_owned();
        let (projects, scopes) = tokio::join!(access.get("/projects", &scope), access.get("/user/scopes", ""));
        screen["projects"] = projects.map(|answer| names(&answer)).unwrap_or_default().into();
        screen["scopes"] = scopes.map(|answer| names(&answer)).unwrap_or_default().into();
    }

    async fn load_chats(&self, access: &Access, screen: &mut Value) -> Result<(), Fault> {
        let scope = text(screen, "scope").to_owned();
        let project = text(screen, "project").to_owned();
        if screen["appending"] != true {
            screen["offset"] = json!(0);
        }
        let offset = screen["offset"].as_u64().unwrap_or_default();
        let path = if project.is_empty() { format!("/chats?limit={PAGE}&offset={offset}") } else { format!("/projects/{}", part(&project)) };
        let answer = if screen["appending"] == true {
            access.get(&path, &scope).await?
        } else {
            let (answer, ()) = tokio::join!(access.get(&path, &scope), Self::lists(access, screen));
            answer?
        };
        let page = kit::array(&answer[if project.is_empty() { "data" } else { "chats" }]);
        let mut chats = if screen["appending"] == true { kit::objects(&screen["chats"]) } else { vec![] };
        for new in page.iter().filter_map(chat) {
            // The pages shift when a chat is added meanwhile.
            if chats.len() < MOST_CHATS && !chats.iter().any(|known| known["id"] == new["id"]) {
                chats.push(new);
            }
        }
        sort(&mut chats);
        screen["more"] = json!(project.is_empty() && page.len() >= PAGE && chats.len() < MOST_CHATS);
        screen["offset"] = json!(offset + page.len() as u64);
        screen["chats"] = chats.into();
        Ok(())
    }

    async fn load_chat(&self, access: &Access, screen: &mut Value) -> Result<(), Fault> {
        let (id, scope) = (part(text(screen, "id")), text(screen, "scope").to_owned());
        let (path, extra) = (format!("/chats/{id}"), format!("/chats/{id}/metadata"));
        let (answer, extra) = tokio::join!(access.get(&path, &scope), access.get(&extra, &scope));
        let answer = match answer {
            // A new chat may take a moment to appear.
            Err(fault) if fault.title == "Not Found" && screen["fresh"].as_u64().is_some_and(|tries| tries < 3) => {
                screen["fresh"] = json!(screen["fresh"].as_u64().unwrap_or_default() + 1);
                return Ok(());
            }
            other => other?,
        };
        screen["fresh"] = Value::Null;
        let version = &answer["latestVersion"];
        let mut room = 1_200_000usize;
        let mut files = vec![];
        for file in kit::array(&version["files"]).iter().take(kit::ROWS) {
            let content = text(file, "content");
            let shown = crate::body::cut(content, room.min(40_000));
            room -= shown.len();
            files.push(json!({"name": ui::clean_line(text(file, "name"), 300), "content": shown, "cut": shown.len() < content.len()}));
        }
        let mut messages: Vec<Value> = kit::objects(&answer["messages"]);
        messages.sort_by(|a, b| text(b, "createdAt").cmp(text(a, "createdAt")));
        let message = |raw: &Value| {
            let content = crate::body::cut(text(raw, "content"), 200_000);
            json!({"id": kit::id(&raw["id"]), "content": content, "at": raw["createdAt"], "user": raw["role"] == "user", "type": raw["type"]})
        };
        screen["total"] = json!(messages.len());
        screen["messages"] = messages.iter().take(kit::ROWS).map(message).collect();
        screen["name"] = json!(ui::clean_line(text(&answer, "name"), 300));
        screen["demo"] = json!(web::safe_link(text(version, "demoUrl")));
        screen["files"] = files.into();
        let extra = extra.unwrap_or_default();
        screen["about"] = json!({"Project": extra["project"]["name"], "Git Branch": extra["git"]["branch"], "Git Commit": extra["git"]["commit"], "Deployment ID": extra["deployment"]["id"]});
        Ok(())
    }

    /// Message, model and files of the forms, checked.
    async fn message(&self, payload: &Value, screen: &mut Value) -> Result<Value, Fault> {
        let message = entered(payload, "message").to_owned();
        let paths = kit::files(payload, "attachments");
        let mut errors = vec![];
        if message.is_empty() {
            errors.push(("message", "Enter a message".to_owned()));
        } else if message.chars().count() > LONGEST_MESSAGE {
            errors.push(("message", "v0 takes at most 10,000 characters".to_owned()));
        }
        if paths.len() > MOST_ATTACHMENTS {
            errors.push(("attachments", format!("Choose at most {MOST_ATTACHMENTS} files")));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let mut body = json!({"message": message, "responseMode": "async"});
        let model = entered(payload, "modelId");
        if !model.is_empty() {
            body["modelConfiguration"] = json!({"modelId": model});
        }
        if !paths.is_empty() {
            body["attachments"] = api::attachments(paths).await?.into();
        }
        Ok(body)
    }

    /// Sends something new. `None` when the user decided not to send it again.
    async fn create(&self, ctx: &ExtensionContext, screen: &mut Value, path: &str, body: Value) -> Result<Option<Value>, Fault> {
        let access = self.access(ctx, screen).await?;
        if !kit::sendable(ctx, screen).await? {
            return Ok(None);
        }
        let answer = access.send(Method::POST, path, text(screen, "scope"), body).await;
        kit::sent(screen, answer).map(Some)
    }

    async fn new_chat(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mut body = self.message(payload, screen).await?;
        screen["scope"] = json!(entered(payload, "scopeId"));
        body["chatPrivacy"] = json!(entered(payload, "chatPrivacy"));
        for (field, name) in [("system", "system"), ("projectId", "projectId")] {
            if !entered(payload, field).is_empty() {
                body[name] = json!(entered(payload, field));
            }
        }
        let Some(answer) = self.create(ctx, screen, "/chats", body).await? else { return Ok(After::Redraw) };
        let next = json!({"kind": "chat", "id": made(&answer)?, "scope": screen["scope"], "fresh": 0});
        Ok(After::Replace(next, "Chat Created".into(), "v0 is working on it.".into()))
    }

    async fn add_message(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let body = self.message(payload, screen).await?;
        let path = format!("/chats/{}/messages", part(text(screen, "id")));
        if self.create(ctx, screen, &path, body).await?.is_none() {
            return Ok(After::Redraw);
        }
        let said = ("Message Sent".to_owned(), "v0 is working on it.".to_owned());
        if screen["below"] == "chat" {
            return Ok(After::Done(said.0, said.1));
        }
        Ok(After::Replace(json!({"kind": "chat", "id": screen["id"], "scope": screen["scope"]}), said.0, said.1))
    }

    /// Starts a chat from files, a repository, a registry or an archive.
    async fn initialize(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let source = text(screen, "source").to_owned();
        let name = ui::clean_line(entered(payload, "name"), 300);
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        let paths = kit::files(payload, "files");
        let url = web::safe_link(entered(payload, "url")).filter(|url| url.starts_with("http"));
        if source == "files" && paths.is_empty() {
            errors.push(("files", "Choose at least one file or folder".to_owned()));
        } else if source != "files" && url.is_none() {
            errors.push(("url", "Enter a full web address".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let mut body = json!({"name": name, "chatPrivacy": entered(payload, "chatPrivacy"), "type": source});
        if !entered(payload, "projectId").is_empty() {
            body["projectId"] = json!(entered(payload, "projectId"));
        }
        if source == "files" {
            let found = api::source(paths).await?;
            if found.files.is_empty() {
                return Err(Fault::titled("Nothing to Send", "There is no text file among the chosen files and folders."));
            }
            let mut question = format!("{} ({}) will be sent to v0.", kit::count(found.files.len(), "file"), kit::size(found.bytes));
            if found.skipped > 0 {
                question.push_str(&format!(" Left out, because it is not text: {}.", kit::count(found.skipped, "file")));
            }
            let mut names: Vec<&str> = found.files.iter().map(|file| text(file, "name")).collect();
            // Hidden files such as `.env` often hold secrets, so nobody should miss them.
            names.sort_by_key(|name| !name.split('/').any(|part| part.starts_with('.')));
            let rest = names.len().saturating_sub(12);
            let names: Vec<String> = names.iter().take(12).map(|name| kit::short(name, 80)).collect();
            let rest = if rest > 0 { format!("\nand {} more", kit::count(rest, "file")) } else { String::new() };
            if !kit::confirm(ctx, "Upload These Files?", &format!("{question}\n\n{}{rest}", names.join("\n")), "Upload").await? {
                return Ok(After::Redraw);
            }
            body["files"] = found.files.into();
        } else {
            body[&source] = json!({"url": url});
            if source == "repo" && !entered(payload, "branch").is_empty() {
                body["repo"]["branch"] = json!(entered(payload, "branch"));
            }
        }
        let Some(answer) = self.create(ctx, screen, "/chats/init", body).await? else { return Ok(After::Redraw) };
        let next = json!({"kind": "chat", "id": made(&answer)?, "scope": screen["scope"], "fresh": 0});
        Ok(After::Replace(next, "Chat Initialized".into(), name))
    }

    async fn create_project(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = ui::clean_line(entered(payload, "name"), 2000);
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        for (field, value, most) in [("name", name.as_str(), 255), ("description", entered(payload, "description"), 1000), ("instructions", entered(payload, "instructions"), 2000)] {
            if value.chars().count() > most {
                errors.push((field, format!("At most {most} characters")));
            }
        }
        let variables = variables(entered(payload, "environmentSecrets")).unwrap_or_else(|error| {
            errors.push(("environmentSecrets", error));
            vec![]
        });
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        // Made before, but not assigned: it must not be made twice.
        if screen["made"].is_null() {
            let mut body = json!({"name": name});
            for field in ["description", "instructions"] {
                if !entered(payload, field).is_empty() {
                    body[field] = json!(entered(payload, field));
                }
            }
            if !variables.is_empty() {
                body["environmentVariables"] = variables.into();
            }
            let Some(answer) = self.create(ctx, screen, "/projects", body).await? else { return Ok(After::Redraw) };
            screen["made"] = json!(made(&answer)?);
        }
        if screen["chat"].is_object() {
            let project = text(screen, "made").to_owned();
            return self.assign(ctx, screen, &project).await;
        }
        if screen["below"] == "projects" {
            return Ok(After::Done("Project Created".into(), name));
        }
        Ok(After::Replace(json!({"kind": "projects", "scope": screen["scope"]}), "Project Created".into(), name))
    }

    async fn assign(&self, ctx: &ExtensionContext, screen: &mut Value, project: &str) -> Result<After, Fault> {
        let access = self.access(ctx, screen).await?;
        let body = json!({"chatId": screen["chat"]["id"]});
        let answer = access.send(Method::POST, &format!("/projects/{}/assign", part(project)), text(screen, "scope"), body).await?;
        if answer["assigned"] != true {
            return Err(Fault::titled("Not Assigned", "v0 did not assign the project to this chat."));
        }
        Ok(After::Done("Project Assigned".into(), text(&screen["chat"], "name").to_owned()))
    }

    /// Changes to one chat of a list.
    async fn change(&self, ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = part(text(data, "id"));
        let name = show::name(data).to_owned();
        let access = self.access(ctx, screen).await?;
        let scope = text(screen, "scope").to_owned();
        match verb {
            "fork" => {
                let body = json!({"versionId": data["version"]});
                let Some(answer) = self.create(ctx, screen, &format!("/chats/{id}/fork"), body).await? else { return Ok(After::Redraw) };
                Ok(After::Push(json!({"kind": "chat", "id": made(&answer)?, "scope": scope, "fresh": 0})))
            }
            "favorite" => {
                let on = data["favorite"] != true;
                access.send(Method::PUT, &format!("/chats/{id}/favorite"), &scope, json!({"isFavorite": on})).await?;
                Ok(After::Changed(if on { "Chat Favorited" } else { "Chat Unfavorited" }.into(), name))
            }
            "privacy" => {
                let privacy = entered(payload, "privacy");
                kit::typed(screen, payload);
                let open = matches!(privacy, "public" | "unlisted") && text(data, "privacy") != privacy;
                if open && !kit::confirm(ctx, "Let Others See This Chat?", &format!("Everyone with the link will be able to see “{name}”."), "Change Privacy").await? {
                    return Ok(After::Redraw);
                }
                access.send(Method::PATCH, &format!("/chats/{id}"), &scope, json!({"privacy": privacy})).await?;
                Ok(After::Done("Privacy Updated".into(), kit::title_case(privacy)))
            }
            _ => {
                if !kit::confirm(ctx, "Delete This Chat?", &format!("“{name}” will be removed from your history. This cannot be undone."), "Delete").await? {
                    return Ok(After::Redraw);
                }
                access.send(Method::DELETE, &format!("/chats/{id}"), &scope, Value::Null).await?;
                Ok(After::Changed("Chat Deleted".into(), name))
            }
        }
    }

    async fn profile(&self, ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(data, "id").to_owned();
        let name = ui::clean_line(entered(payload, "name"), 200);
        let find = |all: &mut Vec<Value>, id: &str| all.iter().position(|profile| profile["id"] == id).ok_or("This profile was deleted meanwhile");
        if matches!(verb, "profile-add" | "profile-rename") && name.is_empty() {
            return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
        }
        match verb {
            "profile-active" => {
                api::edit(ctx, move |all, active| {
                    find(all, &id)?;
                    *active = id;
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Active Profile Switched".into(), text(data, "name").into()))
            }
            "profile-add" => {
                let key = entered(payload, "keySecret").to_owned();
                if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
                    return Err(kit::invalid(screen, payload, &[("keySecret", "Enter the API key".into())]));
                }
                let id = kit::random_hex(16)?;
                let shown = name.clone();
                api::edit(ctx, move |all, _| {
                    all.push(json!({"id": id, "name": name, "apiKey": key}));
                    Ok(())
                })
                .await?;
                Ok(After::Done("Profile Added".into(), shown))
            }
            "profile-rename" => {
                let shown = name.clone();
                api::edit(ctx, move |all, _| {
                    let at = find(all, &id)?;
                    all[at]["name"] = json!(name);
                    Ok(())
                })
                .await?;
                Ok(After::Done("Profile Renamed".into(), shown))
            }
            "profile-scope" => {
                let scope = entered(payload, "scopeId").to_owned();
                let label = kit::array(&screen["scopes"]).iter().find(|known| known["id"] == scope).map(|known| text(known, "name").to_owned());
                let shown = label.clone().unwrap_or("No default scope".into());
                api::edit(ctx, move |all, _| {
                    let at = find(all, &id)?;
                    all[at]["defaultScope"] = json!(scope);
                    all[at]["defaultScopeName"] = json!(label);
                    Ok(())
                })
                .await?;
                Ok(After::Done("Default Scope Saved".into(), shown))
            }
            _ => {
                let name = text(data, "name").to_owned();
                if id == api::DEFAULT || !kit::confirm(ctx, "Delete This Profile?", &format!("“{name}” and its API key will be removed from this computer."), "Delete").await? {
                    return Ok(After::Redraw);
                }
                api::edit(ctx, move |all, active| {
                    all.retain(|profile| profile["id"] != id);
                    if *active == id {
                        *active = all.first().map(|first| text(first, "id").to_owned()).unwrap_or_default();
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Profile Deleted".into(), name))
            }
        }
    }
}

impl App for V0<'_> {
    fn home(&self, _payload: &Value) -> Value {
        match self.command {
            "view-chats" => json!({"kind": "chats"}),
            "new-chat" => json!({"kind": "new-chat"}),
            "create-project" => json!({"kind": "new-project"}),
            "view-projects" => json!({"kind": "projects"}),
            "view-billing" => json!({"kind": "billing"}),
            _ => json!({"kind": "profiles"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        match kind.as_str() {
            "profiles" => {
                let (profiles, active) = api::profiles(ctx).await?;
                (screen["profiles"], screen["active"]) = (profiles.into(), json!(active));
                return Ok(());
            }
            "profile-scope" => {
                let access = Access::new(ctx, self.preferences, Some(text(&screen["profile"], "id"))).await?;
                screen["scopes"] = names(&access.get("/user/scopes", "").await?).into();
                return Ok(());
            }
            // These show what they were given.
            "message" | "files" | "about" | "privacy" | "profile-add" | "profile-rename" => return Ok(()),
            _ => {}
        }
        let access = self.access(ctx, screen).await?;
        match kind.as_str() {
            "chats" => self.load_chats(&access, screen).await?,
            "chat" => self.load_chat(&access, screen).await?,
            "new-chat" | "initialize" => Self::lists(&access, screen).await,
            "projects" => {
                let scope = text(screen, "scope").to_owned();
                let (projects, scopes) = tokio::join!(access.get("/projects", &scope), access.get("/user/scopes", ""));
                screen["projects"] = names(&projects?).into();
                screen["scopes"] = scopes.map(|answer| names(&answer)).unwrap_or_default().into();
            }
            "assign" => {
                let projects = names(&access.get("/projects", text(screen, "scope")).await?);
                if projects.is_empty() {
                    screen["kind"] = json!("new-project");
                }
                screen["projects"] = projects.into();
            }
            "billing" => {
                let (billing, plan) = tokio::join!(access.get("/user/billing", ""), access.get("/user/plan", ""));
                screen["missing"] = json!(billing.as_ref().err().or(plan.as_ref().err()).map(|fault| fault.message.clone()));
                if let (Err(fault), Err(_)) = (&billing, &plan) {
                    return Err(fault.clone());
                }
                (screen["billing"], screen["plan"]) = (billing.unwrap_or_default(), plan.unwrap_or_default());
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        show::page(screen, view)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "scope" => {
                screen["scope"] = json!(kit::choice(payload));
                Ok(After::Reload)
            }
            "filter" => {
                screen["filter"] = json!(kit::choice(payload));
                Ok(After::Redraw)
            }
            "message" => {
                let message = kit::array(&screen["messages"]).iter().find(|message| message["id"] == data).cloned().unwrap_or_default();
                Ok(After::Push(json!({"kind": "message", "message": message, "about": screen["about"]})))
            }
            "files" => Ok(After::Push(json!({"kind": "files", "files": screen["files"]}))),
            "source" => {
                kit::typed(screen, payload);
                screen["source"] = data;
                Ok(After::Redraw)
            }
            "swap" => Ok(After::Replace(data, String::new(), String::new())),
            "new-chat" => self.new_chat(ctx, payload, screen).await,
            "add-message" => self.add_message(ctx, payload, screen).await,
            "initialize" => self.initialize(ctx, payload, screen).await,
            "create-project" => self.create_project(ctx, payload, screen).await,
            "assign" => {
                let project = entered(payload, "projectId").to_owned();
                if project.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("projectId", "Choose a project".into())]));
                }
                kit::typed(screen, payload);
                self.assign(ctx, screen, &project).await
            }
            "fork" | "favorite" | "privacy" | "delete" => self.change(ctx, verb, &data, payload, screen).await,
            _ => self.profile(ctx, verb, &data, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&V0 { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_are_read_line_by_line() {
        assert_eq!(variables("A=1\n\n B =x=y\nC=").unwrap(), [json!({"key": "A", "value": "1"}), json!({"key": "B", "value": "x=y"}), json!({"key": "C", "value": ""})]);
        let error = variables("A=1\nhunter2").unwrap_err();
        assert!(error.contains("Line 2") && !error.contains("hunter2"));
        assert!(variables("=x").is_err() && variables(&format!("A={}", "ж".repeat(1001))).is_err());
    }

    #[test]
    fn odd_chats_are_survived_and_sorted() {
        let raw = json!([
            {"id": "old", "updatedAt": "2026-01-01T00:00:00Z"},
            {"id": "new", "updatedAt": "2026-06-01T00:00:00Z", "latestVersion": {"id": "v", "demoUrl": "javascript:x"}},
            {"id": "star", "favorite": true, "name": "S\u{7}\ntar"}, 5, {"name": "no id"}, {"id": "odd", "latestVersion": 7, "updatedAt": 9},
        ]);
        let mut chats: Vec<Value> = kit::array(&raw).iter().filter_map(chat).collect();
        sort(&mut chats);
        let ids: Vec<&str> = chats.iter().map(|chat| text(chat, "id")).collect();
        assert_eq!(ids, ["star", "new", "old", "odd"]);
        assert_eq!((text(&chats[0], "name"), &chats[1]["demo"]), ("S tar", &Value::Null));
        assert_eq!(names(&json!({"data": [{"id": "p"}, {"name": "x"}, 1]})), [json!({"id": "p", "name": "Untitled"})]);
        assert!(made(&json!({"object": "chat"})).is_err());
    }
}
