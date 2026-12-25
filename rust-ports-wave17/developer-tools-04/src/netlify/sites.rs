//! Sites with their deploys, deployed branches and build hooks.
use super::api::{segment, Netlify, APP};
use crate::kit::{self, array, field, given, id, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::{self, Body}};

const PAGE: usize = 100;
const DEPLOYS: usize = 50;
const HOOKS: &str = "https://api.netlify.com/build_hooks/";

/// The part of a site the extension uses.
pub fn brief(site: &Value) -> Value {
    let live = &site["published_deploy"];
    let build = &site["build_settings"];
    let first = |names: [&str; 2]| names.into_iter().map(|name| text(site, name)).find(|value| !value.is_empty()).unwrap_or_default().to_owned();
    json!({
        "id": first(["id", "site_id"]), "name": text(site, "name"), "url": first(["ssl_url", "url"]), "admin": format!("{APP}/sites/{}", segment(text(site, "name"))),
        "account": first(["account_id", "account_slug"]), "team": text(site, "account_name"), "picture": text(site, "screenshot_url"),
        "repo": text(build, "repo_url"), "branch": text(build, "repo_branch"), "framework": text(live, "framework"),
        "live": id(&live["id"]), "published": text(live, "published_at"), "locked": live["locked"] == true,
    })
}

pub async fn favorites(netlify: &Netlify) -> Result<Vec<String>, Fault> {
    Ok(kit::strings(&netlify.get("/user", &[]).await?["favorite_sites"]))
}

/// One page of the sites of a team.
pub async fn fetch(netlify: &Netlify, team: &str, query: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
    let (page, size) = (page.to_string(), PAGE.to_string());
    let pairs = [("name", query), ("filter", "all"), ("sort_by", "updated_at"), ("page", &page), ("per_page", &size), ("include_favorites", "true")];
    let (answer, more) = netlify.page(&format!("/{}/sites", segment(team)), &pairs[usize::from(query.is_empty())..]).await?;
    Ok((array(&answer).iter().map(brief).collect(), more))
}

pub async fn load(netlify: &Netlify, team: &Value, screen: &mut Value) -> Result<(), Fault> {
    let next = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
    if screen["searching"] != true && next == 1 {
        // Favorites are an extra: without an answer no star is shown.
        screen["stars"] = json!(favorites(netlify).await.unwrap_or_default());
    }
    let (found, more) = fetch(netlify, text(team, "slug"), text(screen, "query"), next).await?;
    let mut rows = if next == 1 { vec![] } else { array(&screen["rows"]).to_vec() };
    rows.extend(found.into_iter().filter(|site| !array(&screen["rows"]).iter().any(|row| next > 1 && row["id"] == site["id"])));
    let stars = array(&screen["stars"]);
    rows.sort_by_key(|site| !stars.contains(&site["id"]));
    (screen["rows"], screen["page"], screen["more"]) = (json!(rows), json!(next), json!(more));
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let stars = array(&screen["stars"]);
    // The service has searched already.
    let rows: Vec<(String, Value)> = array(&screen["rows"])
        .iter()
        .take(kit::shown(screen))
        .map(|site| {
            let star = stars.contains(&site["id"]);
            let push = |kind: &str| kit::listing(kind, json!({"site": site}));
            let (url, admin, repo) = (text(site, "url"), text(site, "admin"), text(site, "repo"));
            let mut ids = vec![view.action("Show Deploys", "push", push("deploys")), view.action("Show Environment Variables", "push", push("env")), view.action("Show Deployed Branches", "push", push("branches")), view.action("Show Build Hooks", "push", push("hooks")), view.action("Show Agent Runs", "push", push("runs"))];
            ids.push(view.action("Trigger Deploy", "deploy", json!({"site": site, "clean": false})));
            ids.push(view.action("Clear Cache and Deploy", "deploy", json!({"site": site, "clean": true})));
            ids.push(kit::danger(view, "Roll Back to Previous Deploy", "rollback", site.clone()));
            kit::link(view, &mut ids, "Open in Netlify", admin);
            kit::link(view, &mut ids, "Open Site", url);
            kit::link(view, &mut ids, "Open Repository", repo);
            ids.push(view.action(if star { "Remove from Favorites" } else { "Add to Favorites" }, "star", json!({"id": site["id"], "on": !star})));
            ids.push(kit::copy(view, "Copy Site ID", text(site, "id"), "Copied the site ID"));
            ids.push(kit::copy(view, "Copy Address", url, "Copied the address"));
            ids.push(kit::refresh(view));
            let mut row = Row { id: text(site, "id"), title: text(site, "name"), subtitle: "", icon: if star { kit::icon("star", "yellow") } else { kit::icon("globe", "blue") }, accessories: vec![], actions: ids }.build();
            let picture = web::safe_link(text(site, "picture")).map(|link| format!("![]({})", link.replace(['(', ')'], ""))).unwrap_or_default();
            let facts = [
                ("Address", url.trim_start_matches("https://").to_owned()), ("Team", text(site, "team").to_owned()), ("Repository", repo.trim_start_matches("https://").to_owned()),
                ("Branch", text(site, "branch").to_owned()), ("Framework", text(site, "framework").to_owned()),
                ("Published", match kit::moment(text(site, "published"), kit::MINUTE) { at if at.is_empty() => "Never".into(), at => at }),
            ];
            kit::aside(&mut row, &picture, &facts);
            ((if star { "Favorites" } else { "Sites" }).to_owned(), row)
        })
        .collect();
    let hidden = rows.len() < array(&screen["rows"]).len();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![kit::refresh(view), view.action("Create a Site in Netlify", "open", format!("{APP}/start"))];
        children.push(kit::nothing(screen, "No Sites", "This team has no sites yet.", &ids));
    }
    let mut root = kit::searchable(screen, "Search sites by name", hidden, children);
    root["props"]["isShowingDetail"] = json!(true);
    Page::new("Sites", root)
}

pub async fn star(netlify: &Netlify, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let site = id(&data["id"]);
    // Read the list again: it may have been changed elsewhere, and it is replaced as a whole.
    let mut stars = favorites(netlify).await?;
    stars.retain(|one| *one != site);
    if data["on"] == true {
        stars.push(site);
    }
    netlify.send(Method::PUT, "/user", &[], json!({"favorite_sites": stars})).await?;
    screen["stars"] = json!(stars);
    let mut rows = array(&screen["rows"]).to_vec();
    rows.sort_by_key(|row| !stars.iter().any(|one| row["id"] == one.as_str()));
    screen["rows"] = json!(rows);
    Ok(After::Said(if data["on"] == true { "Added to Favorites" } else { "Removed from Favorites" }.into(), String::new()))
}

// --- deploys ----------------------------------------------------------------------------------

/// The state of a deploy as people know it. A canceled build is an error for Netlify.
fn state(deploy: &Value) -> &str {
    match text(deploy, "state") {
        "error" if text(deploy, "error").to_lowercase().split(|c: char| !c.is_alphabetic()).any(|word| matches!(word, "canceled" | "cancelled")) => "canceled",
        "new" | "enqueued" => "queued",
        "uploading" | "uploaded" | "preparing" | "prepared" | "processing" | "retrying" => "building",
        other => other,
    }
}

fn state_color(state: &str) -> &'static str {
    match state {
        "ready" => "green",
        "error" | "rejected" => "red",
        "building" => "yellow",
        "queued" | "pending_review" => "orange",
        _ => "secondarytext",
    }
}

fn deploy(raw: &Value) -> Value {
    json!({
        "id": id(&raw["id"]), "title": text(raw, "title"), "branch": text(raw, "branch"), "context": text(raw, "context"), "state": text(raw, "state"), "error": text(raw, "error_message"),
        "review": id(&raw["review_id"]), "review_url": text(raw, "review_url"), "commit": text(raw, "commit_ref"), "commit_url": text(raw, "commit_url"), "person": text(raw, "committer"),
        "created": text(raw, "created_at"), "published": text(raw, "published_at"),
        "url": if text(raw, "context") == "production" { [text(&raw["links"], "permalink"), text(raw, "deploy_ssl_url")].into_iter().find(|url| !url.is_empty()).unwrap_or_default() } else { text(raw, "deploy_ssl_url") },
    })
}

pub async fn load_deploys(netlify: &Netlify, screen: &mut Value) -> Result<(), Fault> {
    let path = format!("/sites/{}", segment(text(&screen["site"], "id")));
    let next = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
    if next == 1 {
        screen["site"] = brief(&netlify.get(&path, &[]).await?);
    }
    let (answer, more) = netlify.page(&format!("{path}/deploys"), &[("page", &next.to_string()), ("per_page", &DEPLOYS.to_string())]).await?;
    let mut rows = if next == 1 { vec![] } else { array(&screen["rows"]).to_vec() };
    // A new deploy moves the others to the next page: do not list them twice.
    for one in array(&answer).iter().map(deploy) {
        if !rows.iter().any(|row| row["id"] == one["id"]) {
            rows.push(one);
        }
    }
    (screen["rows"], screen["page"], screen["more"]) = (json!(rows), json!(next), json!(more));
    Ok(())
}

pub fn draw_deploys(screen: &Value, view: &mut View) -> Page {
    let site = &screen["site"];
    let filter = text(screen, "filter");
    let words = |deploy: &&Value| {
        let review = text(deploy, "review");
        let parts = ["title", "id", "branch", "person", "error", "commit"].map(|key| text(deploy, key));
        format!("{}\n{}\n{}", parts.join("\n"), state(deploy), if review.is_empty() { String::new() } else { format!("#{review}") })
    };
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter().filter(|deploy| filter.is_empty() || text(deploy, "context") == filter), words);
    let mut children: Vec<Value> = rows.into_iter().map(|deploy| deploy_row(view, site, deploy)).collect();
    if children.is_empty() {
        let ids = vec![view.action("Trigger Deploy", "deploy", json!({"site": site, "clean": false})), kit::refresh(view)];
        let message = if screen["more"] == true { "None of the deploys loaded so far fits. Older ones can be seen in Netlify." } else { "This site has no such deploy." };
        children.push(kit::nothing(screen, "No Deploys", message, &ids));
    }
    let mut root = kit::searchable(screen, "Search by title, branch, person, state or #number", hidden, children);
    let contexts = [("", "All Deploys"), ("production", "Production"), ("deploy-preview", "Deploy Previews"), ("branch-deploy", "Branch Deploys")];
    root["props"]["searchBarAccessory"] = view.dropdown("Kind of Deploy", filter, "filter", contexts.into_iter());
    Page::new(format!("Deploys: {}", text(site, "name")), root)
}

fn deploy_row(view: &mut View, site: &Value, deploy: &Value) -> Value {
    let number = text(deploy, "id");
    let (now, live) = (state(deploy), !number.is_empty() && deploy["id"] == site["live"]);
    let page = format!("{}/deploys/{}", text(site, "admin"), segment(number));
    let mut ids = vec![view.action(if now == "pending_review" { "Review in Netlify" } else { "Open Deploy Log" }, "open", page)];
    kit::link(view, &mut ids, "Open Deploy", text(deploy, "url"));
    kit::link(view, &mut ids, "Open Pull Request", text(deploy, "review_url"));
    kit::link(view, &mut ids, "Open Commit", text(deploy, "commit_url"));
    if now == "ready" && text(deploy, "context") == "production" && !live {
        ids.push(view.action("Publish This Deploy", "publish", deploy.clone()));
    }
    if live && site["locked"] == true {
        ids.push(view.action("Unlock and Publish Automatically", "unlock", deploy.clone()));
    } else if live {
        ids.push(view.action("Lock to Stop Automatic Publishing", "lock", deploy.clone()));
    }
    if matches!(now, "queued" | "building") {
        ids.push(kit::danger(view, "Cancel Deploy", "cancel-deploy", deploy.clone()));
    }
    ids.push(view.action("Trigger Deploy", "deploy", json!({"site": site, "clean": false})));
    ids.push(view.action("Clear Cache and Deploy", "deploy", json!({"site": site, "clean": true})));
    ids.push(kit::copy(view, "Copy Deploy ID", number, "Copied the deploy ID"));
    ids.push(kit::refresh(view));
    let review = text(deploy, "review");
    let title = match (text(deploy, "title"), text(deploy, "error")) {
        ("", "") => format!("{} deploy", kit::title_case(text(deploy, "context"))),
        ("", error) => error.to_owned(),
        (title, _) => title.to_owned(),
    };
    let branch = text(deploy, "branch");
    let subtitle = if review.is_empty() { branch.to_owned() } else { format!("#{review} {branch}") };
    let mark = if live && site["locked"] == true { "Live, Locked" } else if live { "Live" } else { "" };
    let accessories = vec![kit::note(text(deploy, "person")), kit::note(kit::moment(text(deploy, "created"), kit::MINUTE)), tag(mark, "blue"), tag(kit::title_case(now), state_color(now))];
    Row { id: number, title: &title, subtitle: &subtitle, icon: kit::icon("circle-filled", state_color(now)), accessories, actions: ids }.build()
}

async fn live_deploy(netlify: &Netlify, site: &str) -> Result<String, Fault> {
    Ok(text(&brief(&netlify.get(&format!("/sites/{}", segment(site)), &[]).await?), "live").to_owned())
}

pub async fn trigger(netlify: &Netlify, data: &Value, screen: &Value) -> Result<After, Fault> {
    let site = &data["site"];
    let clean: &[(&str, &str)] = if data["clean"] == true { &[("clear_cache", "true")] } else { &[] };
    netlify.send(Method::POST, &format!("/sites/{}/builds", segment(text(site, "id"))), clean, json!({})).await?;
    let (title, message) = ("Deploy Started", format!("{} is being built", text(site, "name")));
    if screen["kind"] == "deploys" { kit::changed(title, message) } else { Ok(After::Said(title.into(), message)) }
}

pub async fn rollback(netlify: &Netlify, ctx: &ExtensionContext, site: &Value) -> Result<After, Fault> {
    let (name, number) = (text(site, "name"), text(site, "id"));
    if !kit::confirm(ctx, &format!("Roll back {name}?"), "The previous production deploy becomes live at once, for all visitors.", "Roll Back").await? {
        return Ok(After::Stay);
    }
    let before = live_deploy(netlify, number).await?;
    netlify.send(Method::PUT, &format!("/sites/{}/rollback", segment(number)), &[], Value::Null).await?;
    // Netlify also says yes when there was nothing to go back to.
    if live_deploy(netlify, number).await? == before {
        return Err(Fault::titled("Not Rolled Back", "The same deploy is still live. There may be no earlier one."));
    }
    kit::changed("Rolled Back", format!("The previous deploy of {name} is live"))
}

/// Publish, lock, unlock and cancel.
pub async fn change_deploy(netlify: &Netlify, ctx: &ExtensionContext, verb: &str, deploy: &Value, screen: &Value) -> Result<After, Fault> {
    let site = &screen["site"];
    let (name, number) = (text(site, "name"), segment(text(deploy, "id")));
    let label = match text(deploy, "title") { "" => text(deploy, "id"), title => title };
    let (title, message, button, done) = match verb {
        "publish" => (format!("Publish this deploy of {name}?"), format!("“{label}” becomes live at once, for all visitors."), "Publish", "Published the Deploy"),
        "lock" => (format!("Lock {name} to this deploy?"), "New deploys are still built, but they do not become live until you unlock the site.".to_owned(), "Lock", "Locked the Deploy"),
        "unlock" => (format!("Unlock {name}?"), "The next successful production deploy becomes live by itself.".to_owned(), "Unlock", "Unlocked the Site"),
        _ => (format!("Cancel this deploy of {name}?"), format!("The build of “{label}” stops."), "Cancel Deploy", "Canceled the Deploy"),
    };
    if !kit::confirm(ctx, &title, &message, button).await? {
        return Ok(After::Stay);
    }
    if verb == "lock" && live_deploy(netlify, text(site, "id")).await? != text(deploy, "id") {
        return Err(Fault::titled("Not Locked", "Another deploy has become live meanwhile. Refresh and look again."));
    }
    let path = match verb {
        "publish" => format!("/sites/{}/deploys/{number}/restore", segment(text(site, "id"))),
        "cancel-deploy" => format!("/deploys/{number}/cancel"),
        verb => format!("/deploys/{number}/{verb}"),
    };
    netlify.send(Method::POST, &path, &[], json!({})).await?;
    kit::changed(done, "")
}

// --- branches ----------------------------------------------------------------------------------------

pub async fn load_branches(netlify: &Netlify, screen: &mut Value) -> Result<(), Fault> {
    let answer = netlify.get(&format!("/sites/{}/deployed-branches", segment(text(&screen["site"], "id"))), &[]).await?;
    screen["rows"] = array(&answer).iter().map(|one| json!({"id": id(&one["id"]), "name": text(one, "name"), "url": match text(one, "ssl_url") { "" => text(one, "url"), url => url }})).collect();
    Ok(())
}

pub fn draw_branches(screen: &Value, view: &mut View) -> Page {
    let site = &screen["site"];
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |one| text(one, "name").to_owned());
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|one| {
            let (name, url) = (text(one, "name"), text(one, "url"));
            let mut ids = vec![];
            kit::link(view, &mut ids, "Open Branch", url);
            ids.push(kit::copy(view, "Copy Address", url, "Copied the address"));
            ids.push(kit::refresh(view));
            Row { id: name, title: name, subtitle: url.trim_start_matches("https://"), icon: kit::icon("branch", "purple"), accessories: vec![], actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        let ids = vec![kit::refresh(view), view.action("Open Branch Settings", "open", format!("{}/configuration/deploys", text(site, "admin")))];
        children.push(kit::nothing(screen, "No Deployed Branches", "Only the production branch of this site is deployed.", &ids));
    }
    Page::new(format!("Branches: {}", text(site, "name")), kit::searchable(screen, "Search branches", hidden, children))
}

// --- build hooks ----------------------------------------------------------------------------------------

fn hooks_path(screen: &Value) -> String {
    format!("/sites/{}/build_hooks", segment(text(&screen["site"], "id")))
}

pub async fn load_hooks(netlify: &Netlify, screen: &mut Value) -> Result<(), Fault> {
    let answer = netlify.get(&hooks_path(screen), &[]).await?;
    screen["rows"] = array(&answer).iter().map(|hook| json!({"id": id(&hook["id"]), "title": text(hook, "title"), "branch": text(hook, "branch"), "url": text(hook, "url"), "created": text(hook, "created_at")})).collect();
    Ok(())
}

pub fn draw_hooks(screen: &Value, view: &mut View) -> Page {
    let site = &screen["site"];
    let new = json!({"kind": "new-hook", "site": site});
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |hook| format!("{} {}", text(hook, "title"), text(hook, "branch")));
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|hook| {
            let ids = vec![
                view.action("Trigger Build", "run-hook", hook.clone()),
                kit::copy(view, "Copy Address", text(hook, "url"), "Copied the address"),
                view.action("New Build Hook", "push", new.clone()),
                kit::danger(view, "Delete Build Hook", "delete-hook", hook.clone()),
                kit::refresh(view),
            ];
            Row { id: text(hook, "id"), title: text(hook, "title"), subtitle: text(hook, "branch"), icon: kit::icon("link", "blue"), accessories: vec![kit::note(kit::moment(text(hook, "created"), kit::DAY))], actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        let ids = vec![view.action("New Build Hook", "push", new), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Build Hooks", "A build hook is an address that starts a build when another program calls it.", &ids));
    }
    Page::new(format!("Build Hooks: {}", text(site, "name")), kit::searchable(screen, "Search build hooks", hidden, children))
}

pub fn draw_new_hook(screen: &Value, view: &mut View) -> Page {
    let branch = match text(&screen["site"], "branch") { "" => "main", branch => branch };
    let fields = vec![field("TextField", "title", "Name", screen, json!(""), json!({"required": true, "placeholder": "Content update"})), field("TextField", "branch", "Branch to Build", screen, json!(branch), json!({"required": true}))];
    let ids = vec![view.submit("Create Build Hook", "save-hook", Value::Null)];
    Page::new("New Build Hook", kit::form(fields, ids))
}

pub async fn save_hook(netlify: &Netlify, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (title, branch) = (ui::clean_line(given(payload, "title"), 200), given(payload, "branch").to_owned());
    let missing: Vec<(&str, String)> = [("title", &title), ("branch", &branch)].into_iter().filter(|(_, value)| value.is_empty()).map(|(id, _)| (id, "Fill this in".to_owned())).collect();
    if !missing.is_empty() {
        return Err(kit::invalid(screen, payload, &missing));
    }
    kit::typed(screen, payload);
    netlify.send(Method::POST, &hooks_path(screen), &[], json!({"title": title, "branch": branch})).await?;
    kit::done("Created the Build Hook", title)
}

pub async fn delete_hook(netlify: &Netlify, ctx: &ExtensionContext, hook: &Value, screen: &Value) -> Result<After, Fault> {
    let title = text(hook, "title");
    if !kit::confirm(ctx, &format!("Delete the build hook {title}?"), "Programs that call its address can no longer start builds. This cannot be undone.", "Delete").await? {
        return Ok(After::Stay);
    }
    netlify.send(Method::DELETE, &format!("{}/{}", hooks_path(screen), segment(text(hook, "id"))), &[], Value::Null).await?;
    kit::changed("Deleted the Build Hook", title)
}

/// Calls the address of the hook, as another program would. The token is not part of it.
pub async fn run_hook(hook: &Value) -> Result<After, Fault> {
    let url = text(hook, "url");
    if !url.starts_with(HOOKS) {
        return Err("Netlify gave an unexpected address for this hook".into());
    }
    super::api::judge(kit::write(web::Request::post(url, json!({})).body(Body::Json(json!({})))).await?)?;
    Ok(After::Said("Build Started".into(), format!("On the branch {}", text(hook, "branch"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploys_have_a_plain_state() {
        let of = |state_name: &str, error: &str| state(&json!({"state": state_name, "error": error})).to_owned();
        assert_eq!((of("error", "Canceled build"), of("error", "Build was CANCELLED."), of("error", "uncanceledx")), ("canceled".into(), "canceled".into(), "error".into()));
        assert_eq!((of("enqueued", ""), of("processing", ""), of("ready", ""), of("pending_review", "")), ("queued".into(), "building".into(), "ready".into(), "pending_review".into()));
    }

    #[test]
    fn production_deploys_open_their_own_address() {
        let raw = json!({"id": "d", "context": "production", "links": {"permalink": "https://d--a.netlify.app"}, "deploy_ssl_url": "https://main--a.netlify.app", "review_id": 12});
        assert_eq!((&deploy(&raw)["url"], &deploy(&raw)["review"]), (&json!("https://d--a.netlify.app"), &json!("12")));
        assert_eq!(deploy(&json!({"context": "production", "deploy_ssl_url": "https://x.example"}))["url"], "https://x.example");
        assert_eq!(brief(&json!({"id": "1", "name": "Мой сайт", "url": "http://a.example"}))["admin"], "https://app.netlify.com/sites/%D0%9C%D0%BE%D0%B9%20%D1%81%D0%B0%D0%B9%D1%82");
    }
}
