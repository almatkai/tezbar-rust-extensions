//! Jenkins: saved servers with their folders, jobs and builds.
use crate::{
    api::{self, segment, under, Api},
    kit::{self, array, id, note, tag, text, words, After, App, Fault, Page, Row, View},
    secret,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

struct Jenkins;

struct Server {
    api: Api,
    /// The user accepted certificates that cannot be checked.
    lax: bool,
}

/// Sends a request without checking the certificate, for servers with a certificate of their own.
async fn unchecked(request: web::Request) -> Result<web::Reply, String> {
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(request.timeout)
        .build()
        .map_err(|_| "Could not start the HTTP client")?;
    let mut builder = client.request(request.method, request.url);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    let mut response = builder.send().await.map_err(|e| {
        if e.is_timeout() { "The service took too long to answer" } else { "Could not reach the service. Check your connection." }
    })?;
    let (status, headers, mut body) = (response.status().as_u16(), response.headers().clone(), vec![]);
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while reading the response")? {
        if body.len() + chunk.len() > request.limit {
            return Err("The service response is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(web::Reply { status, headers, body })
}

impl Server {
    fn new(url: &str, user: &str, token: &str, lax: bool) -> Self {
        let mut headers = vec![("Accept", "application/json".to_owned())];
        if !token.is_empty() {
            headers.push(("Authorization", format!("Basic {}", STANDARD.encode(format!("{user}:{token}")))));
        }
        Self { api: Api::new("Jenkins", url, token, headers).without_settings(), lax }
    }

    async fn ask(&self, method: Method, path: &str) -> Result<web::Reply, Fault> {
        let change = method != Method::GET;
        let request = self.api.request(method, path);
        // Test builds send everything to a local server without encryption.
        let sent = if self.lax && !cfg!(feature = "fixture-network") { unchecked(request).await } else { request.send().await };
        let reply = sent.map_err(|error| {
            let fault = self.api.unreachable(&error, change);
            let hint = " If its certificate is your own, allow unsafe HTTPS for this server.";
            Fault { message: fault.message.clone() + if self.lax || !self.api.base.starts_with("https") { "" } else { hint }, ..fault }
        })?;
        if reply.ok() { Ok(reply) } else { Err(self.api.refused(&reply)) }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.api.answer(self.ask(Method::GET, path).await?)
    }
}

/// What a list may know about a server: everything but the token.
fn public(server: &Value) -> Value {
    json!({"id": server["id"], "name": server["name"], "url": server["url"], "username": server["username"],
           "unsafeHttps": server["unsafeHttps"], "version": server["version"], "hasToken": !text(server, "token").is_empty()})
}

async fn saved(ctx: &ExtensionContext, key: &str) -> Result<Value, Fault> {
    let found = kit::kept(ctx, "servers").await?.into_iter().find(|s| text(s, "id") == key);
    found.ok_or_else(|| Fault::titled("Server Not Found", "This server was deleted from the list."))
}

async fn connect(ctx: &ExtensionContext, key: &str) -> Result<Server, Fault> {
    let server = saved(ctx, key).await?;
    let sealed = text(&server, "token");
    let token = match sealed {
        "" => String::new(),
        _ => secret::unseal(sealed).ok_or_else(|| Fault::titled("Token Not Readable", "The saved token cannot be read on this computer. Update the server and enter the token again."))?,
    };
    Ok(Server::new(text(&server, "url"), text(&server, "username"), &token, server["unsafeHttps"] == true))
}

/// `job/A/job/B/`. Names of branches arrive encoded and are encoded once more, as Jenkins expects.
fn path(jobs: &[Value]) -> String {
    jobs.iter().filter_map(Value::as_str).map(|job| format!("job/{}/", segment(job))).collect()
}

/// Whether there are jobs below and not builds.
fn folder(class: &str) -> bool {
    let short = class.rsplit('.').next().unwrap_or_default();
    matches!(short, "Folder" | "WorkflowMultiBranchProject" | "OrganizationFolder" | "MultiBranchProject")
}

/// The color that Jenkins gives a job, in words.
fn health(color: &str) -> (&'static str, &'static str) {
    if color.ends_with("_anime") {
        return ("Building", "blue");
    }
    match color {
        "blue" | "green" => ("Successful", "green"),
        "red" => ("Failed", "red"),
        "yellow" => ("Unstable", "yellow"),
        "aborted" => ("Aborted", "secondaryText"),
        "disabled" => ("Disabled", "secondaryText"),
        "notbuilt" => ("Not built", "secondaryText"),
        _ => ("", "secondaryText"),
    }
}

fn origin(raw: &str) -> Option<String> {
    Url::parse(raw).ok().map(|u| u.origin().ascii_serialization())
}

impl Jenkins {
    fn server_list(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |s| format!("{} {}", text(s, "name"), text(s, "url")));
        let add = json!({"kind": "server"});
        let rows: Vec<Value> = window.rows.iter().map(|server| {
            let (key, name, url) = (text(server, "id"), text(server, "name"), text(server, "url"));
            let actions = vec![
                view.action("Show Jobs", "push", json!({"kind": "jobs", "server": key, "url": url, "title": name, "path": []})),
                view.action("Search This Server", "push", json!({"kind": "search", "server": key, "url": url, "title": name})),
                view.action("Open in Browser", "open", url),
                kit::copy(view, "Copy URL", url, "URL copied"),
                view.action("Add Server", "push", add.clone()),
                view.action("Update Server", "push", json!({"kind": "server", "server": server})),
                kit::danger(view, "Delete Server", "delete", json!({"id": key, "name": name})),
            ];
            let version = text(server, "version");
            let accessories = vec![tag(if server["unsafeHttps"] == true { "Unsafe HTTPS" } else { "" }, "orange"), note(if version.is_empty() { String::new() } else { format!("Jenkins {version}") })];
            Row { id: key, title: name, subtitle: url, icon: kit::icon("square", "blue"), accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let add = [view.action("Add Server", "push", add)];
            vec![window.nothing("No Jenkins Server", "Add a server to see its jobs and builds.", &add)]
        } else {
            vec![kit::section("Servers", window.total, rows)]
        };
        Page::new("Jenkins", window.list("Search servers", children, json!({})))
    }

    fn job_list(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |j| text(j, "name").to_owned());
        let (server, base, here) = (text(screen, "server"), text(screen, "url"), array(&screen["path"]));
        let rows: Vec<Value> = window.rows.iter().map(|job| {
            let (name, class) = (text(job, "name"), text(job, "_class"));
            let mut below = here.to_vec();
            below.push(json!(name));
            let url = format!("{base}/{}", path(&below));
            let title = format!("{} / {name}", text(screen, "title"));
            let next = |kind: &str| json!({"kind": kind, "server": server, "url": base, "title": title, "path": below});
            let (label, color) = health(text(job, "color"));
            let actions = if folder(class) {
                vec![view.action("Show Jobs", "push", next("jobs")), view.action("Open in Browser", "open", url.as_str())]
            } else {
                vec![
                    view.action("Show Builds", "push", next("builds")),
                    view.action("Open in Browser", "open", url.as_str()),
                    view.action("Build Job", "build", json!({"name": name, "path": below})),
                ]
            };
            let actions = [actions, vec![kit::copy(view, "Copy URL", &url, "URL copied"), kit::refresh(view)]].concat();
            let icon = if folder(class) { kit::icon("folder", "blue") } else { kit::icon("circle", color) };
            Row {
                id: name,
                title: &shown(name),
                subtitle: class.rsplit('.').next().unwrap_or_default(),
                icon,
                accessories: vec![tag(label, color)],
                actions,
                ..Row::default()
            }
            .build()
        }).collect();
        let children = if rows.is_empty() {
            let refresh = [kit::refresh(view)];
            vec![window.nothing("No Jobs", "There is no job here, or this account may not see it.", &refresh)]
        } else {
            vec![kit::section("Jobs", window.total, rows)]
        };
        Page::new(text(screen, "title"), window.list("Search jobs", children, json!({})))
    }

    fn build_list(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |b| format!("#{} {}", id(&b["number"]), text(b, "result")));
        let base = format!("{}/{}", text(screen, "url"), path(array(&screen["path"])));
        let rows: Vec<Value> = window.rows.iter().map(|build| {
            let number = id(&build["number"]);
            let url = format!("{base}{number}/");
            let result = if build["building"] == true { "BUILDING" } else { text(build, "result") };
            let (icon, color) = match result {
                "SUCCESS" => ("checkmark", "green"),
                "FAILURE" => ("xmark", "red"),
                "UNSTABLE" => ("warning", "yellow"),
                "BUILDING" => ("clock", "blue"),
                _ => ("circle", "secondaryText"),
            };
            let actions = vec![
                view.action("Open in Browser", "open", url.as_str()),
                view.action("Open Console Output", "open", format!("{url}console")),
                kit::copy(view, "Copy URL", &url, "URL copied"),
                kit::refresh(view),
            ];
            let at = kit::moment(build["timestamp"].as_f64().unwrap_or(0.0) / 1000.0);
            let accessories = vec![tag(words(&result.to_lowercase()), color), note(at)];
            Row { id: &number, title: &format!("#{number}"), icon: kit::icon(icon, color), accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let refresh = [kit::refresh(view)];
            vec![window.nothing("No Builds", "This job has not been built yet.", &refresh)]
        } else {
            vec![kit::section("Builds", window.total, rows)]
        };
        Page::new(text(screen, "title"), window.list("Search builds", children, json!({})))
    }

    fn found_list(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::found(screen);
        let base = text(screen, "url");
        let rows: Vec<Value> = window.rows.iter().enumerate().map(|(index, hit)| {
            let name = text(hit, "name");
            let link = text(hit, "url");
            let url = if link.is_empty() { format!("{base}/search/?q={}", segment(name)) } else { under(base, link) };
            let actions = vec![view.action("Open in Browser", "open", url.as_str()), kit::copy(view, "Copy URL", &url, "URL copied"), kit::refresh(view)];
            Row { id: &index.to_string(), title: name, icon: kit::icon("link", "blue"), actions, ..Row::default() }.build()
        }).collect();
        let children = if !rows.is_empty() {
            vec![kit::section("Results", window.total, rows)]
        } else if text(screen, "query").is_empty() {
            vec![ui::empty("List.EmptyView", "Search Jenkins", "Type the name of a job, a view, a build or a person.", &[])]
        } else {
            let refresh = [kit::refresh(view)];
            vec![window.nothing("", "", &refresh)]
        };
        Page::new(format!("Search {}", text(screen, "title")), window.list("Search this server", children, json!({})))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let old = &screen["server"];
        let keep = if old["hasToken"] == true { "Leave empty to keep the saved token" } else { "API token of your Jenkins account" };
        let plain = |field: &str| json!(text(old, field));
        let fields = vec![
            kit::field("TextField", "name", "Name", screen, plain("name"), json!({"placeholder": "My Jenkins"})),
            kit::field("TextField", "url", "URL", screen, plain("url"), json!({"placeholder": "https://jenkins.example.com"})),
            kit::field("TextField", "username", "Username", screen, plain("username"), json!({})),
            kit::field("PasswordField", "token", "Token", screen, json!(""), json!({"placeholder": keep})),
            kit::field("Checkbox", "unsafeHttps", "Unsafe HTTPS", screen, json!(old["unsafeHttps"] == true), json!({"label": "Do not check the certificate. Others on the network could read your token."})),
        ];
        let title = if old.is_object() { "Update Server" } else { "Add Server" };
        let submit = view.submit(title, "save", Value::Null);
        Page::new(title, kit::form(fields, vec![submit]))
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (name, user, mut token) = (text(form, "name").trim(), text(form, "username").trim(), text(form, "token").trim().to_owned());
        let address = api::address(text(form, "url"), "Jenkins");
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        if address.is_err() {
            errors.push(("url", "Enter the whole address, starting with http:// or https://".to_owned()));
        }
        if !token.is_empty() && user.is_empty() {
            errors.push(("username", "Enter the user name that the token belongs to".to_owned()));
        }
        let old = screen["server"].clone();
        let url = address.unwrap_or_default();
        if token.is_empty() && old["hasToken"] == true && !user.is_empty() {
            // The saved token goes to no other server and is used for no other account.
            if origin(text(&old, "url")) != origin(&url) || text(&old, "username") != user {
                errors.push(("token", "Enter the token again, because the server or the user is new".to_owned()));
            } else {
                token = secret::unseal(text(&saved(ctx, text(&old, "id")).await?, "token")).unwrap_or_default();
            }
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let lax = form["unsafeHttps"] == true;
        let server = Server::new(&url, user, &token, lax);
        let reply = server.ask(Method::GET, "api/json?tree=nodeName").await?;
        let version = reply.header("x-jenkins").map(|v| ui::clean_line(v, 40));
        server.api.answer(reply)?;
        let sealed = match token.as_str() {
            "" => String::new(),
            token => secret::seal(token).ok_or_else(|| Fault::titled("Not Saved", "The token could not be encrypted on this computer."))?,
        };
        let key = Some(text(&old, "id")).filter(|k| !k.is_empty()).map_or_else(|| chrono::Utc::now().timestamp_micros().to_string(), str::to_owned);
        let entry = json!({"id": key, "name": name, "url": url, "username": user, "token": sealed, "unsafeHttps": lax, "version": version});
        kit::keep(ctx, "servers", move |list| match list.iter_mut().find(|s| s["id"] == entry["id"]) {
            Some(old) => *old = entry,
            None => list.push(entry),
        })
        .await?;
        Ok(After::Done(if old.is_object() { "Server updated" } else { "Server added" }.into(), ui::clean_line(name, 200)))
    }
}

/// Branch names are encoded: `feature%2Fx`.
fn shown(name: &str) -> String {
    let form = format!("n={}", name.replace('+', "%2B").replace('&', "%26"));
    let decoded = url::form_urlencoded::parse(form.as_bytes()).next().map(|(_, value)| value.into_owned());
    decoded.unwrap_or_else(|| name.to_owned())
}

impl App for Jenkins {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "kind") == "search"
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let below = format!("{}api/json", path(array(&screen["path"])));
        let list = |answer: &Value, name: &str| answer[name].as_array().cloned().ok_or_else(|| Fault::from("Jenkins sent something that could not be read."));
        match text(screen, "kind") {
            "" => screen["rows"] = kit::kept(ctx, "servers").await?.iter().map(public).collect(),
            "jobs" => {
                let answer = connect(ctx, text(screen, "server")).await?.get(&format!("{below}?tree=jobs[name,color]")).await?;
                screen["rows"] = json!(list(&answer, "jobs")?);
            }
            "builds" => {
                let answer = connect(ctx, text(screen, "server")).await?.get(&format!("{below}?tree=builds[number,result,building,timestamp]")).await?;
                screen["rows"] = json!(list(&answer, "builds")?);
            }
            "search" => {
                screen["rows"] = json!([]);
                if !text(screen, "query").is_empty() {
                    let answer = connect(ctx, text(screen, "server")).await?.get(&format!("search/suggest?query={}", segment(text(screen, "query")))).await?;
                    screen["rows"] = json!(list(&answer, "suggestions")?);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "jobs" => self.job_list(screen, view),
            "builds" => self.build_list(screen, view),
            "search" => self.found_list(screen, view),
            "server" => self.form(screen, view),
            _ => self.server_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = ui::clean_line(text(&data, "name"), 200);
        match verb {
            "save" => self.save(ctx, payload, screen).await,
            "build" => {
                let name = shown(&name);
                if !kit::confirm(ctx, "Build this job?", &format!("Jenkins starts \"{name}\" without parameters."), "Build Job").await? {
                    return Ok(After::Stay);
                }
                let server = connect(ctx, text(screen, "server")).await?;
                let sent = server.ask(Method::POST, &format!("{}build", path(array(&data["path"])))).await;
                sent.map_err(|fault| {
                    if !fault.message.contains("HTTP 400") {
                        return fault;
                    }
                    Fault::titled("Parameters Needed", "This job needs parameters. Open it in the browser to start it.")
                })?;
                Ok(After::Said("Build requested".into(), name))
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete this server?", &format!("\"{name}\" and its token will be deleted from this computer. Jenkins itself stays as it is."), "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::keep(ctx, "servers", move |list| list.retain(|s| s["id"] != data["id"])).await?;
                Ok(After::Changed("Server deleted".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Jenkins, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_keep_branch_names_whole() {
        assert_eq!(path(&[json!("Папка"), json!("feature%2Fx"), json!("..")]), "job/%D0%9F%D0%B0%D0%BF%D0%BA%D0%B0/job/feature%252Fx/job/%20/");
        assert_eq!(path(&[]), "");
        assert_eq!(["feature%2Fx", "a+b & c", "сборка", "50%"].map(shown), ["feature/x", "a+b & c", "сборка", "50%"]);
    }

    #[test]
    fn folders_and_jobs_are_told_apart() {
        assert!(folder("com.cloudbees.hudson.plugins.folder.Folder") && folder("jenkins.branch.OrganizationFolder"));
        assert!(!folder("hudson.model.FreeStyleProject") && !folder(""));
        assert_eq!((health("red_anime").0, health("blue").0, health("").0), ("Building", "Successful", ""));
    }

    #[test]
    fn lists_never_hold_the_token() {
        let shown = public(&json!({"id": "1", "token": "sealed", "username": "u"}));
        assert!(shown["hasToken"] == true && !shown.to_string().contains("sealed"));
        assert_ne!(origin("https://a.example/x"), origin("http://a.example/x"));
        assert_eq!(origin("https://a.example/x"), origin("https://a.example:443"));
    }
}
