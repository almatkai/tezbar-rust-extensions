//! Doppler: one-time links for secrets, and the projects, configs, secrets and logs of a workplace.
use crate::kit::{self, array, confirm, copy, note, refresh, text, typed, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.doppler.com";
const SHARE_SITE: &str = "https://share.doppler.com";
const NO_TOKEN: &str = "Add a Doppler access token in the settings of Search Projects. Doppler creates personal tokens under Tokens in the workplace menu.";
const PAGE: usize = 100;
/// A project has far fewer configs than this.
const MAX_CONFIG_PAGES: usize = 10;
const VIEWS: &[(&str, &str)] = &[
    ("1", "1 view"),
    ("2", "2 views"),
    ("3", "3 views"),
    ("5", "5 views"),
    ("10", "10 views"),
    ("20", "20 views"),
    ("50", "50 views"),
    ("-1", "Any number of views"),
];
const DAYS: &[(&str, &str)] = &[("1", "1 day"), ("2", "2 days"), ("3", "3 days"), ("7", "1 week"), ("14", "2 weeks"), ("30", "1 month"), ("90", "3 months")];

struct Doppler {
    token: Result<String, Fault>,
}

/// The chosen option and its title, or the first one for anything unknown.
fn choice<'a>(options: &[(&'a str, &'a str)], value: &str) -> (&'a str, &'a str) {
    options.iter().find(|(id, _)| *id == value).or(options.first()).copied().unwrap_or_default()
}

fn dropdown(id: &str, title: &str, options: &[(&str, &str)], last: &str) -> Value {
    let pairs: Vec<Value> = options.iter().map(|(id, title)| json!([id, title])).collect();
    kit::field("Dropdown", id, title, json!({"options": pairs, "defaultValue": choice(options, last).0}))
}


/// The project page of the Doppler website, when the workplace is known.
fn site(workplace: &str, path: &[&str], log: &str) -> Option<String> {
    if workplace.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://dashboard.doppler.com/workplace").ok()?;
    url.path_segments_mut().ok()?.push(workplace).extend(path);
    if !log.is_empty() {
        url.query_pairs_mut().append_pair("id", log);
    }
    Some(url.into())
}

fn slim_secret(name: &str, secret: &Value) -> Value {
    let mut kept = json!({"name": name, "note": text(secret, "note"), "visibility": text(secret, "rawVisibility")});
    let kind = &secret["computedValueType"];
    kept["type"] = json!(kind["type"].as_str().or(kind["type_"].as_str()).unwrap_or_default());
    for part in ["raw", "computed"] {
        kept[part] = secret[part].as_str().map_or(Value::Null, |value| json!(value));
    }
    kept
}

impl Doppler {
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        let mut url = Url::parse(&format!("{API}/v3/{path}")).map_err(|_| "Invalid address")?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let token = self.token.clone()?;
        kit::read(web::Request::get(url).bearer(&token).timeout(20), &token).await
    }

    async fn load_projects(&self, screen: &mut Value) -> Result<(), Fault> {
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let number = page.to_string();
        let query = [("page", number.as_str()), ("per_page", "100")];
        let (projects, workplace) = tokio::join!(self.get("projects", &query), async {
            // Only needed for links to the website, and some tokens may not read it.
            if page > 1 { None } else { self.get("workplace", &[]).await.ok() }
        });
        let rows = kit::rows(&projects?["projects"])?;
        if let Some(workplace) = workplace {
            screen["workplace"] = json!(kit::id(&workplace["workplace"]["id"]));
        }
        screen["more"] = json!(rows.len() == PAGE);
        screen["page"] = json!(page);
        kit::collect(screen, rows);
        Ok(())
    }

    async fn load_configs(&self, screen: &mut Value) -> Result<(), Fault> {
        let project = text(screen, "project").to_owned();
        let configs = async {
            let mut found = vec![];
            for page in 1..=MAX_CONFIG_PAGES {
                let answer = self.get("configs", &[("project", &project), ("page", &page.to_string()), ("per_page", "100")]).await?;
                let rows = kit::rows(&answer["configs"])?;
                let full = rows.len() == PAGE;
                found.extend(rows);
                if !full {
                    break;
                }
            }
            Ok::<_, Fault>(found)
        };
        let filter = [("project", project.as_str())];
        let (environments, configs) = tokio::join!(self.get("environments", &filter), configs);
        screen["environments"] = json!(kit::rows(&environments?["environments"])?);
        screen["rows"] = json!(configs?);
        Ok(())
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let workplace = text(screen, "workplace");
        let mut rows = vec![];
        for (index, project) in array(&screen["rows"]).iter().enumerate() {
            let name = text(project, "name");
            let next = json!({"kind": "configs", "project": name, "workplace": workplace});
            let mut actions = vec![view.action("View Configs", "push", next)];
            actions.extend(site(workplace, &["projects", name], "").map(|link| view.action("Open in Doppler", "open", link)));
            actions.push(again.clone());
            let mut item = kit::row(&format!("p{index}"), name, "", vec![note(kit::stamp(text(project, "created_at")))], actions);
            let about = ui::escape_markdown(&ui::bounded(text(project, "description"), 5000));
            kit::aside(&mut item, &about, &[("ID", kit::id(&project["id"])), ("Slug", kit::id(&project["slug"]))]);
            rows.push(item);
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Projects", "This token cannot see any project.", &[again]));
        }
        let mut props = json!({"searchBarPlaceholder": "Search projects", "isShowingDetail": !array(&screen["rows"]).is_empty()});
        props["pagination"] = json!({"hasMore": screen["more"] == true});
        ("Projects".into(), kit::list(rows, props))
    }

    fn draw_configs(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let (project, workplace) = (text(screen, "project"), text(screen, "workplace"));
        let mut sections = vec![];
        for (place, environment) in array(&screen["environments"]).iter().enumerate() {
            let title = text(environment, "name");
            // Newest last, and the root config that the others branch from at the top.
            let mut configs: Vec<&Value> = array(&screen["rows"]).iter().filter(|c| kit::id(&c["environment"]) == kit::id(&environment["id"])).collect();
            configs.reverse();
            configs.sort_by_key(|config| config["root"] != true);
            let mut rows = vec![];
            for (index, config) in configs.into_iter().enumerate() {
                let name = text(config, "name");
                let next = |kind: &str| json!({"kind": kind, "project": project, "config": name, "workplace": workplace});
                let mut actions = vec![view.action("View Secrets", "push", next("secrets")), view.action("View Logs", "push", next("logs"))];
                let link = site(workplace, &["projects", project, "configs", name], "");
                actions.extend(link.map(|link| view.action("Open in Doppler", "open", link)));
                actions.push(again.clone());
                let shown = if config["root"] == true { name.to_owned() } else { format!("↳ {name}") };
                let lock = if config["locked"] == true { "Locked" } else { "" };
                let mut item = kit::row(&format!("c{place}-{index}"), &shown, "", vec![note(lock), note(kit::stamp(text(config, "created_at")))], actions);
                item["props"]["keywords"] = json!([title, name]);
                rows.push(item);
            }
            if !rows.is_empty() {
                sections.push(ui::section(title, rows));
            }
        }
        if sections.is_empty() {
            sections.push(ui::empty("List.EmptyView", "No Configs", "This project has no configs this token can see.", &[again]));
        }
        (format!("{project}: Configs"), kit::list(sections, json!({"searchBarPlaceholder": "Search environments and configs"})))
    }

    fn draw_secrets(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let (project, config) = (text(screen, "project"), text(screen, "config"));
        let reveal = screen["reveal"] == true;
        let toggle = view.action(if reveal { "Hide Values" } else { "Show Values" }, "reveal", json!(!reveal));
        let all = view.action("Copy All Secrets as JSON", "download", Value::Null);
        let mut rows = vec![];
        for (index, secret) in array(&screen["rows"]).iter().enumerate() {
            let name = text(secret, "name");
            let mut actions = vec![];
            for (part, title) in [("raw", "Copy Raw Secret"), ("computed", "Copy Computed Secret")] {
                if secret[part].is_string() {
                    actions.push(view.action(title, "copy-secret", json!({"index": index, "part": part})));
                }
            }
            actions.push(copy(view, "Copy Secret Name", name, "Name copied"));
            let form = json!({"kind": "note", "project": project, "config": config, "secret": name, "note": text(secret, "note")});
            actions.extend([view.action("Edit Note", "push", form), toggle.clone(), all.clone(), again.clone()]);
            let part = |part: &str| match secret[part].as_str() {
                Some(_) if !reveal => "Hidden. Choose **Show Values** to see it.".to_owned(),
                Some(value) => kit::fenced(&ui::bounded(value, 5000)),
                None => "Doppler does not give this value to your token.".to_owned(),
            };
            let markdown = format!("## Raw\n\n{}\n\n## Computed\n\n{}", part("raw"), part("computed"));
            let mut item = kit::row(&format!("s{index}"), name, text(secret, "type"), vec![], actions);
            kit::aside(&mut item, &markdown, &[("Note", text(secret, "note").into()), ("Visibility", text(secret, "visibility").into())]);
            rows.push(item);
        }
        let props = json!({"searchBarPlaceholder": "Search secrets", "isShowingDetail": !rows.is_empty()});
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Secrets", "This config is empty.", &[again]));
        }
        (format!("{project}, {config}: Secrets"), kit::list(rows, props))
    }

    fn draw_logs(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let (project, config, workplace) = (text(screen, "project"), text(screen, "config"), text(screen, "workplace"));
        let mut rows = vec![];
        for (index, log) in array(&screen["rows"]).iter().enumerate() {
            let id = kit::id(&log["id"]);
            let link = site(workplace, &["projects", project, "configs", config, "logs"], &id);
            let mut actions: Vec<String> = link.map(|link| view.action("Open in Doppler", "open", link)).into_iter().collect();
            actions.push(again.clone());
            let mut item = kit::row(&format!("l{index}"), text(log, "text"), "", vec![note(kit::stamp(text(log, "created_at")))], actions);
            let user = [text(&log["user"], "username"), text(&log["user"], "name")].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
            let undone = if log["rollback"] == true { "Yes" } else { "No" };
            let body = ui::escape_markdown(&ui::bounded(text(log, "text"), 5000));
            kit::aside(&mut item, &body, &[("User", user.into()), ("Rollback", undone.into()), ("ID", id)]);
            rows.push(item);
        }
        let mut props = json!({"searchBarPlaceholder": "Search logs", "isShowingDetail": !rows.is_empty()});
        props["pagination"] = json!({"hasMore": screen["more"] == true});
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Activity", "Doppler has no recent changes for this config.", &[again]));
        }
        (format!("{project}, {config}: Logs"), kit::list(rows, props))
    }

    fn draw_share(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Share Secret".to_owned();
        if screen["kind"] == "shared" {
            let actions = vec![
                copy(view, "Copy Link", text(screen, "link"), "Link copied"),
                view.action("Share Another Secret", "again", Value::Null),
                view.action("Open Doppler Share", "open", SHARE_SITE),
            ];
            let body = format!("# The link is ready\n\nIt works for **{}** or **{}**. Anyone who has it can read the secret.", text(screen, "views"), text(screen, "days"));
            return (title, kit::page(&body, actions));
        }
        let actions = vec![view.submit("Share Secret", "share", Value::Null), view.action("Open Doppler Share", "open", SHARE_SITE)];
        let mut fields = vec![];
        if !text(screen, "hint").is_empty() {
            fields.push(kit::describe("", text(screen, "hint")));
        }
        fields.push(kit::field("TextArea", "secret", "Secret", json!({"placeholder": "Password, key or other private text", "required": true, "defaultValue": text(screen, "secret")})));
        fields.push(dropdown("expireViews", "Expires After", VIEWS, text(screen, "views")));
        fields.push(dropdown("expireDays", "Or After", DAYS, text(screen, "days")));
        (title.clone(), kit::form(&title, fields, actions))
    }

    /// Asks, uploads the secret and copies the link.
    async fn share(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let secret = text(&payload["formValues"], "secret").to_owned();
        if secret.trim().is_empty() {
            return Err("Enter the secret to share".into());
        }
        let (views, days) = (choice(VIEWS, typed(payload, "expireViews")), choice(DAYS, typed(payload, "expireDays")));
        let size = kit::plural(secret.chars().count(), "character");
        let question = format!("{size} go to Doppler, which makes a link that works for {} or {}. Anyone with the link can read the secret.", views.1, days.1);
        if !confirm(ctx, "Share this secret?", &question, "Share Secret").await? {
            return Ok(After::Reply(sdk::unchanged()));
        }
        let number = |value: &str| value.parse::<i64>().unwrap_or(1);
        let body = json!({"secret": secret, "expire_views": number(views.0), "expire_days": number(days.0)});
        let answer = kit::write(web::Request::post(format!("{API}/v1/share/secrets/plain"), body).timeout(20), &secret).await?;
        let link = web::safe_link(text(&answer, "authenticated_url")).ok_or("Doppler did not return a link")?;
        let last = json!({"views": views.0, "days": days.0});
        let _ = sdk::update_store(ctx, "share", move |store| {
            *store = last;
            Ok(())
        })
        .await;
        let said = match ui::copy_text(ctx, &link, "").await {
            Ok(_) => "Link copied",
            Err(_) => "The link is ready, but it could not be copied",
        };
        Ok(After::Swap(json!({"kind": "shared", "link": link, "views": views.1, "days": days.1}), said.into()))
    }
}

impl App for Doppler {
    fn home(&self, command: &str) -> Value {
        json!({"kind": match command {
            "search-projects" => "projects",
            "clipboardSecret" => "clipboard",
            _ => "share",
        }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let place = [text(screen, "project").to_owned(), text(screen, "config").to_owned()];
        let place = [("project", place[0].as_str()), ("config", place[1].as_str())];
        match text(screen, "kind") {
            "projects" => self.load_projects(screen).await,
            "configs" => self.load_configs(screen).await,
            "secrets" => {
                let answer = self.get("configs/config/secrets", &place).await?;
                let secrets = answer["secrets"].as_object().ok_or("Doppler answered in a format this extension does not know")?;
                screen["rows"] = secrets.iter().map(|(name, secret)| slim_secret(name, secret)).collect();
                Ok(())
            }
            "logs" => {
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
                let number = page.to_string();
                let answer = self.get("configs/config/logs", &[place[0], place[1], ("page", &number), ("per_page", "100")]).await?;
                let rows = kit::rows(&answer["logs"])?;
                screen["more"] = json!(rows.len() == PAGE);
                screen["page"] = json!(page);
                kit::collect(screen, rows);
                Ok(())
            }
            kind @ ("share" | "clipboard") => {
                let clipboard = kind == "clipboard";
                if clipboard {
                    match kit::read_text(ctx, false).await {
                        Ok(copied) if !copied.trim().is_empty() => screen["secret"] = json!(copied),
                        Ok(_) => screen["hint"] = json!("The clipboard has no text."),
                        Err(reason) => screen["hint"] = json!(reason),
                    }
                }
                let last = sdk::read_store(ctx, "share").await.unwrap_or_default();
                screen["views"] = json!(text(&last, "views"));
                screen["days"] = json!(text(&last, "days"));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "projects" => self.draw_projects(screen, view),
            "configs" => self.draw_configs(screen, view),
            "secrets" => self.draw_secrets(screen, view),
            "logs" => self.draw_logs(screen, view),
            "note" => {
                let title = format!("Note for {}", text(screen, "secret"));
                let actions = vec![view.submit("Save Note", "note", Value::Null)];
                let field = kit::field("TextField", "note", "Note", json!({"placeholder": "What this secret is for", "defaultValue": text(screen, "note")}));
                (title.clone(), kit::form(&title, vec![field], actions))
            }
            _ => self.draw_share(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "share" => self.share(ctx, payload).await,
            "again" => Ok(After::Swap(json!({"kind": "share"}), String::new())),
            "reveal" => {
                screen["reveal"] = data;
                Ok(After::Redraw)
            }
            "copy-secret" => {
                let index = data["index"].as_u64().unwrap_or(u64::MAX) as usize;
                let value = screen["rows"][index][text(&data, "part")].as_str().ok_or("This value is not available")?;
                Ok(After::Reply(ui::copy_text(ctx, value, "Secret copied").await?))
            }
            "download" => {
                let query = [("project", text(screen, "project")), ("config", text(screen, "config")), ("format", "json")];
                let secrets = self.get("configs/config/secrets/download", &query).await?;
                let count = secrets.as_object().ok_or("Doppler did not return the secrets")?.len();
                let said = format!("{} copied as JSON", kit::plural(count, "secret"));
                Ok(After::Reply(ui::copy_text(ctx, &secrets.to_string(), &said).await?))
            }
            "note" => {
                let mut body = json!({"note": typed(payload, "note")});
                for name in ["project", "config", "secret"] {
                    body[name] = screen[name].clone();
                }
                let token = self.token.clone()?;
                let request = web::Request::new(Method::POST, format!("{API}/v3/configs/config/secrets/note")).bearer(&token);
                kit::write(request.body(web::Body::Json(body)).timeout(20), &token).await?;
                Ok(After::Done("Note saved".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let doppler = Doppler { token: kit::key(payload, "access_token", NO_TOKEN) };
    kit::serve(&doppler, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn website_links_need_a_workplace() {
        assert_eq!(site("", &["projects"], ""), None);
        assert_eq!(site("w1", &["projects", "a b/c"], "7").as_deref(), Some("https://dashboard.doppler.com/workplace/w1/projects/a%20b%2Fc?id=7"));
    }

    #[test]
    fn restricted_values_stay_unknown() {
        let kept = slim_secret("KEY", &json!({"raw": null, "computed": "v", "computedValueType": {"type": "string"}, "rawVisibility": "restricted"}));
        assert_eq!(kept, json!({"name": "KEY", "note": "", "visibility": "restricted", "type": "string", "raw": null, "computed": "v"}));
        assert_eq!(slim_secret("KEY", &json!(null))["raw"], Value::Null);
    }

    #[test]
    fn unknown_choices_become_the_first_one() {
        assert_eq!(choice(VIEWS, "-1").1, "Any number of views");
        assert_eq!(choice(DAYS, "999").0, "1");
    }
}
