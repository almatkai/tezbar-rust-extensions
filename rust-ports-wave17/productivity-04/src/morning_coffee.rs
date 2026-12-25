//! Morning Coffee: a list of websites that open together.
use crate::{
    browsers,
    kit::{self, Panel, Step, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "websites";
const LIST: &str = "items";
const MOST: usize = 50;

fn addresses(saved: &[Value]) -> Vec<String> {
    saved.iter().map(|site| ui::text(site, "url").to_owned()).filter(|url| !url.is_empty()).collect()
}

/// Adds the address, or puts it in the place of the site with `id`.
fn store(sites: &mut Vec<Value>, url: String, id: &str, fresh: String) -> Result<(), String> {
    if sites.iter().any(|site| site["url"] == url.as_str() && site["id"] != id) {
        return Err("This website is already in the list".into());
    }
    let full = sites.len() >= MOST;
    match sites.iter_mut().find(|site| site["id"] == id) {
        Some(site) => *site = json!({"id": id, "url": url}),
        None if !id.is_empty() => return Err("That website is no longer in the list".into()),
        None if full => return Err(format!("The list can hold {MOST} websites")),
        None => sites.push(json!({"id": fresh, "url": url})),
    }
    Ok(())
}

fn list_view(state: &mut Value, sites: &[Value]) -> Value {
    let mut view = View::default();
    let add = view.act("Add Website", "push", json!({"screen": "form", "id": ""}));
    if sites.is_empty() {
        return kit::notice(state, view, "No Websites Yet", "Add the websites you want to open together.", &[add]);
    }
    let query = kit::query(state);
    let mut rows = vec![];
    for site in sites.iter().filter(|site| kit::matches(&query, &[ui::text(site, "url")])) {
        let (id, url) = (ui::text(site, "id"), ui::text(site, "url"));
        let actions = [
            view.act("Edit Website", "push", json!({"screen": "form", "id": id})),
            add.clone(),
            view.act("Open All Websites", "open-all", Value::Null),
            view.act("Open This Website", "open", url),
            view.danger("Delete Website", "delete", id),
        ];
        rows.push(kit::row(id, url, "", "raycast-link-16", &[], &actions));
    }
    if rows.is_empty() {
        return kit::notice(state, view, "No Matching Websites", "Try another part of the address.", &[add]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your websites"}), rows);
    kit::finish(state, view, "Organize Websites", root)
}

fn form_view(state: &mut Value, sites: &[Value], id: &str) -> Value {
    let mut view = View::default();
    let old = sites.iter().find(|site| !id.is_empty() && site["id"] == id).map(|site| ui::text(site, "url"));
    let title = if old.is_some() { "Edit Website" } else { "Add Website" };
    let actions = [view.send(title, "save", id)];
    let fields = vec![kit::field("TextField", "url", "Address", old.unwrap_or("https://"), "https://example.com")];
    kit::finish(state, view, title, kit::form(&actions, fields))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let sites = kit::read_list(ctx, STORE, LIST).await?;
    let screen = kit::top(state);
    Ok(if screen["screen"] == "form" { form_view(state, &sites, ui::text(&screen, "id")) } else { list_view(state, &sites) })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "index" {
        return if op == "extension:run-command" { open_all(ctx).await } else { Ok(sdk::unchanged()) };
    }
    let (verb, data) = match kit::step(ctx, op, payload, state, json!({"screen": "list", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "open-all" => open_all(ctx).await,
        "save" => {
            let (url, fresh) = (kit::web_address(&kit::entered(payload, "url"))?, kit::new_id()?);
            kit::change_list(ctx, STORE, LIST, move |sites| store(sites, url, &id, fresh)).await??;
            kit::pop(state);
            Ok(kit::say(show(ctx, state).await?, "Website saved"))
        }
        "delete" => {
            let sites = kit::read_list(ctx, STORE, LIST).await?;
            let site = sites.iter().find(|site| site["id"] == id.as_str()).ok_or("That website is no longer in the list")?;
            if !kit::confirm(ctx, "Delete this website?", ui::text(site, "url"), "Delete").await? {
                return Ok(sdk::unchanged());
            }
            kit::change_list(ctx, STORE, LIST, move |sites| sites.retain(|site| site["id"] != id.as_str())).await?;
            Ok(kit::say(show(ctx, state).await?, "Website deleted"))
        }
        _ => show(ctx, state).await,
    }
}

async fn open_all(ctx: &ExtensionContext) -> CoreResult {
    let links = addresses(&kit::read_list(ctx, STORE, LIST).await?);
    if links.is_empty() {
        return Ok(ui::hud("You have not added any websites yet. Open Organize Websites to add some."));
    }
    browsers::open_all(ctx, &links, "").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_website_is_kept_once_and_changed_in_place() {
        let mut sites = vec![];
        store(&mut sites, "https://a.b/".into(), "", "1".into()).unwrap();
        store(&mut sites, "https://c.d/".into(), "", "2".into()).unwrap();
        assert!(store(&mut sites, "https://a.b/".into(), "", "3".into()).is_err());
        assert!(store(&mut sites, "https://a.b/".into(), "2", "3".into()).is_err());
        store(&mut sites, "https://e.f/".into(), "1", "3".into()).unwrap();
        assert_eq!(addresses(&sites), ["https://e.f/", "https://c.d/"]);
        assert!(store(&mut sites, "https://g.h/".into(), "gone", "3".into()).is_err());
        assert!(addresses(&[json!(1), json!({"url": 2})]).is_empty());
        for n in 0..60 {
            let _ = store(&mut sites, format!("https://x.y/{n}"), "", n.to_string());
        }
        assert_eq!(sites.len(), MOST);
    }
}
