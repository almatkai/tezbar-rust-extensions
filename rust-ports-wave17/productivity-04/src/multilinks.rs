//! Multilinks: groups of links that open together in a browser of choice.
use crate::{
    browsers,
    kit::{self, Panel, Step, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "links";
const LIST: &str = "items";
const MOST_LINKS: usize = 50;

fn links_of(group: &Value) -> Vec<String> {
    kit::list(&group["links"]).iter().filter_map(|link| Some(link.as_str()?.to_owned())).collect()
}

/// One link per line.
fn read_links(raw: &str) -> Result<Vec<String>, String> {
    let lines = raw.lines().map(str::trim).filter(|line| !line.is_empty());
    let links = lines.map(kit::web_address).collect::<Result<Vec<_>, _>>()?;
    match links.len() {
        0 => Err("Add at least one link".into()),
        n if n > MOST_LINKS => Err(format!("{MOST_LINKS} links can be opened at once")),
        _ => Ok(links),
    }
}

fn read_form(payload: &Value) -> Result<Value, String> {
    let name = kit::entered_line(payload, "name");
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let links = read_links(&kit::entered(payload, "links"))?;
    Ok(json!({"name": name, "links": links, "browser": kit::entered_line(payload, "browser")}))
}

/// Adds the group, or puts it in the place of the one with `id`.
fn store(groups: &mut Vec<Value>, mut group: Value, id: &str, fresh: String) -> Result<(), String> {
    let place = groups.iter().position(|old| !id.is_empty() && old["id"] == id);
    if place.is_none() && !id.is_empty() {
        return Err("That multilink no longer exists".into());
    }
    group["id"] = json!(if place.is_some() { id } else { &fresh });
    match place.and_then(|place| groups.get_mut(place)) {
        Some(old) => *old = group,
        None => groups.push(group),
    }
    Ok(())
}

fn browser_name(group: &Value) -> &str {
    let browser = ui::text(group, "browser");
    if browser.is_empty() { "Default browser" } else { browser }
}

fn list_view(state: &mut Value, groups: &[Value]) -> Value {
    let mut view = View::default();
    let create = view.act("Create Multilink", "push", json!({"screen": "form", "id": ""}));
    if groups.is_empty() {
        return kit::notice(state, view, "No Multilinks Yet", "Create one to open several links at once.", &[create]);
    }
    let query = kit::query(state);
    let mut rows = vec![];
    for group in groups.iter().filter(|group| kit::matches(&query, &[ui::text(group, "name")])).take(kit::MAX_ROWS) {
        let id = ui::text(group, "id");
        let actions = [
            view.act("Open Links", "open-group", id),
            view.act("Edit", "push", json!({"screen": "form", "id": id})),
            create.clone(),
            view.danger("Delete", "delete", id),
        ];
        let links = kit::count(links_of(group).len(), "link");
        rows.push(kit::row(id, &kit::line(ui::text(group, "name")), &links, "raycast-link-16", &[browser_name(group)], &actions));
    }
    if rows.is_empty() {
        return kit::notice(state, view, "No Matching Multilinks", "Try another part of the name.", &[create]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search multilinks"}), rows);
    kit::finish(state, view, "Multilinks", root)
}

fn links_field(links: &[String]) -> Value {
    kit::field("TextArea", "links", "Links", &links.join("\n"), "One link per line")
}

/// A browser that is saved but gone stays in the menu, so that saving does not change it silently.
async fn browser_field(ctx: &ExtensionContext, saved: &str) -> Value {
    let found = browsers::installed(ctx).await.unwrap_or_default();
    let gone = format!("{saved} (not found)");
    let mut options = vec![("", "Default Browser")];
    options.extend(found.iter().map(|(label, _)| (*label, *label)));
    if !options.iter().any(|(value, _)| *value == saved) {
        options.push((saved, &gone));
    }
    kit::choice("browser", "Open With", saved, &options)
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let screen = kit::top(state);
    let mut view = View::default();
    if screen["screen"] == "now" {
        let actions = [view.send("Open Links", "open-now", Value::Null)];
        let fields = vec![links_field(&[]), browser_field(ctx, "").await];
        return Ok(kit::finish(state, view, "Open Multilink", kit::form(&actions, fields)));
    }
    let groups = kit::read_list(ctx, STORE, LIST).await?;
    if screen["screen"] != "form" {
        return Ok(list_view(state, &groups));
    }
    let id = ui::text(&screen, "id");
    let old = groups.iter().find(|group| !id.is_empty() && group["id"] == id);
    let title = if old.is_some() { "Update Multilink" } else { "Create Multilink" };
    let actions = [view.send(title, "save", id)];
    let old = old.unwrap_or(&Value::Null);
    let fields = vec![
        kit::field("TextField", "name", "Name", ui::text(old, "name"), "Morning reading"),
        links_field(&links_of(old)),
        browser_field(ctx, ui::text(old, "browser")).await,
    ];
    Ok(kit::finish(state, view, title, kit::form(&actions, fields)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let listing = json!({"screen": "list", "q": ""});
    let root = match command {
        "create-link" => json!({"screen": "form", "id": ""}),
        "open-multilink" => json!({"screen": "now"}),
        _ => listing.clone(),
    };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "open-now" => {
            let links = read_links(&kit::entered(payload, "links"))?;
            browsers::open_all(ctx, &links, &kit::entered_line(payload, "browser")).await
        }
        "save" => {
            let (group, fresh) = (read_form(payload)?, kit::new_id()?);
            kit::change_list(ctx, STORE, LIST, move |groups| store(groups, group, &id, fresh)).await??;
            kit::restart(state, listing);
            Ok(kit::say(show(ctx, state).await?, "Multilink saved"))
        }
        "open-group" | "delete" => {
            let groups = kit::read_list(ctx, STORE, LIST).await?;
            let group = groups.iter().find(|group| group["id"] == id.as_str()).ok_or("That multilink no longer exists")?;
            if verb == "open-group" {
                return browsers::open_all(ctx, &links_of(group), ui::text(group, "browser")).await;
            }
            let question = format!("Delete \"{}\"?", kit::line(ui::text(group, "name")));
            if !kit::confirm(ctx, &question, "The saved list of links is removed.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            kit::change_list(ctx, STORE, LIST, move |groups| groups.retain(|group| group["id"] != id.as_str())).await?;
            Ok(kit::say(show(ctx, state).await?, "Multilink deleted"))
        }
        _ => show(ctx, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_read_line_by_line() {
        assert_eq!(read_links(" a.b/1\r\n\n https://пример.рф \n").unwrap(), ["https://a.b/1", "https://xn--e1afmkfd.xn--p1ai/"]);
        assert!(read_links("a.b\nmailto:x@y.z").unwrap_err().contains("mailto"));
        assert!(read_links(" \n").is_err());
        assert!(read_links(&"a.b\n".repeat(51)).is_err());
    }

    #[test]
    fn a_group_is_changed_in_place() {
        let mut groups = vec![];
        store(&mut groups, json!({"name": "Утро ☕"}), "", "1".into()).unwrap();
        store(&mut groups, json!({"name": "b"}), "", "2".into()).unwrap();
        store(&mut groups, json!({"name": "c"}), "1", "3".into()).unwrap();
        assert_eq!(groups, [json!({"name": "c", "id": "1"}), json!({"name": "b", "id": "2"})]);
        assert!(store(&mut groups, json!({"name": "d"}), "gone", "4".into()).is_err());
        assert!(links_of(&json!({"links": [1, "a", null]})) == ["a"]);
        assert_eq!((browser_name(&Value::Null), browser_name(&json!({"browser": "Arc"}))), ("Default browser", "Arc"));
    }
}
