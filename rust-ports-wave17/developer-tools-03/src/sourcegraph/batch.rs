//! Batch changes and what can be done with their changesets.
use super::{
    client::{Fault, Source},
    when, with_result, Step,
};
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const CHANGES: &str = "query BatchChanges { batchChanges(first: 100) { nodes { id url name description state updatedAt namespace { id namespaceName } creator { username displayName } changesetsStats { total merged open closed failed unpublished draft } } } }";
const CHANGESETS: &str = "query Changesets($namespace: ID!, $name: String!) { batchChange(namespace: $namespace, name: $name) { changesets(first: 200) { nodes { __typename id state updatedAt ... on ExternalChangeset { repository { name } externalURL { url serviceKind } externalID title reviewState checkState } } } } }";
const MERGE: &str = "mutation Merge($batchChange: ID!, $changeset: ID!, $squash: Boolean!) { mergeChangesets(batchChange: $batchChange, changesets: [$changeset], squash: $squash) { id } }";
const PUBLISH: &str = "mutation Publish($batchChange: ID!, $changeset: ID!) { publishChangesets(batchChange: $batchChange, changesets: [$changeset]) { id } }";
const RETRY: &str = "mutation Retry($changeset: ID!) { reenqueueChangeset(changeset: $changeset) { id } }";

/// `READY_TO_MERGE` as `ready to merge`.
fn words(value: &Value) -> String {
    ui::clean_line(value.as_str().unwrap_or_default(), 60).replace('_', " ").to_lowercase()
}

fn page(source: &Source, address: &str) -> String {
    web::safe_link(&source.link(address)).unwrap_or_else(|| source.link("/batch-changes"))
}

fn count(stats: &Value) -> String {
    let parts = ["open", "merged", "closed", "draft", "unpublished", "failed"].into_iter().filter_map(|name| {
        let number = stats[name].as_u64().filter(|number| *number > 0)?;
        Some(format!("{number} {name}"))
    });
    let parts: Vec<String> = parts.collect();
    if parts.is_empty() { "no changesets".into() } else { parts.join(", ") }
}

async fn changes(source: &Source, state: &mut Value) -> Result<Value, Fault> {
    let data = source.graphql(CHANGES, json!({})).await?;
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    view.shortcut(&refresh, "r", false);
    let create = view.act("Create in Browser", "open", source.link("/batch-changes/create"));
    let mut rows = vec![];
    for (index, change) in kit::list(&data["batchChanges"]["nodes"]).iter().enumerate() {
        let name = format!("{} / {}", ui::clean_line(ui::text(&change["namespace"], "namespaceName"), 200), ui::clean_line(ui::text(change, "name"), 300));
        let author = [ui::text(&change["creator"], "displayName"), ui::text(&change["creator"], "username")].into_iter().find(|name| !name.is_empty()).unwrap_or("unknown");
        let url = page(source, ui::text(change, "url"));
        let subject = json!({"id": change["id"], "namespace": change["namespace"]["id"], "name": change["name"], "title": name, "url": url});
        let ids = vec![
            view.act("View Changesets", "changesets", subject),
            view.act("Open in Browser", "open", url.clone()),
            view.act("Copy Link", "copy", url),
            refresh.clone(),
            create.clone(),
        ];
        let subtitle = format!("{}, by {}", words(&change["state"]), ui::clean_line(author, 200));
        let mut row = ui::list_item(&format!("change-{index}"), &name, &subtitle, None, ids);
        row["props"]["accessories"] = json!([{"text": count(&change["changesetsStats"])}, {"text": when(&change["updatedAt"])}]);
        rows.push(row);
    }
    let mut children = vec![];
    if !rows.is_empty() {
        children.push(ui::section("Batch Changes", rows));
    }
    let make = ui::list_item("create", "Create a Batch Change", "Opens the browser", None, vec![create, refresh]);
    children.push(ui::section(if children.is_empty() { "No batch changes yet" } else { "More" }, vec![make]));
    let title = format!("Batch Changes on {}", source.name());
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter batch changes"}), children);
    Ok(view.finish(state, &title, root))
}

fn name_of(changeset: &Value) -> String {
    let title = ui::clean_line(ui::text(changeset, "title"), 300);
    if title.is_empty() { "Changeset without a title".into() } else { title }
}

async fn changesets(source: &Source, state: &mut Value) -> Result<Value, Fault> {
    let change = state["change"].clone();
    let data = source.graphql(CHANGESETS, json!({"namespace": change["namespace"], "name": change["name"]})).await?;
    if data["batchChange"].is_null() {
        return Err("This batch change no longer exists.".into());
    }
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    view.shortcut(&refresh, "r", false);
    let whole = view.act("Open Batch Change in Browser", "open", change["url"].clone());
    let (mut published, mut unpublished) = (vec![], vec![]);
    for (index, changeset) in kit::list(&data["batchChange"]["changesets"]["nodes"]).iter().enumerate() {
        let (now, title) = (ui::text(changeset, "state"), name_of(changeset));
        let place = [ui::text(&changeset["repository"], "name"), ui::text(changeset, "externalID")].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("#");
        let subject = json!({"id": changeset["id"], "title": title, "place": place, "review": words(&changeset["reviewState"])});
        let mut ids = vec![];
        let url = web::safe_link(ui::text(&changeset["externalURL"], "url"));
        if let Some(url) = &url {
            ids.push(view.act("Open Changeset in Browser", "open", url.clone()));
        }
        match now {
            "OPEN" => ids.push(view.act("Merge Changeset", "merge-form", subject)),
            "UNPUBLISHED" => ids.push(view.act("Publish Changeset", "publish", subject)),
            "FAILED" => ids.push(view.act("Retry Changeset", "retry", subject)),
            _ => {}
        }
        if let Some(url) = url {
            ids.push(view.act("Copy Link", "copy", url));
        }
        ids.extend([whole.clone(), refresh.clone()]);
        let mut row = ui::list_item(&format!("changeset-{index}"), &title, &place, None, ids);
        let notes = [words(&changeset["state"]), words(&changeset["reviewState"]), words(&changeset["checkState"])];
        let notes: Vec<Value> = notes.iter().zip(["", "review: ", "checks: "]).filter(|(text, _)| !text.is_empty()).map(|(text, name)| json!({"text": format!("{name}{text}")})).collect();
        row["props"]["accessories"] = json!(notes);
        if now == "UNPUBLISHED" { unpublished.push(row) } else { published.push(row) }
    }
    let mut children = vec![];
    for (title, rows) in [("Published", published), ("Not Published", unpublished)] {
        if !rows.is_empty() {
            children.push(ui::section(title, rows));
        }
    }
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No changesets", "This batch change has not made any yet.", &[refresh, whole]));
    }
    let back = view.hook("back", Value::Null);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter changesets", "backActionId": back}), children);
    Ok(view.finish(state, ui::text(&change, "title"), root))
}

fn merge_form(state: &mut Value) -> Value {
    let changeset = state["merging"].clone();
    let mut view = View::default();
    let ids = [view.send("Merge Changeset", "merge", changeset["id"].clone())];
    let about = |title: &str, name: &str| ui::node("Form.Description", json!({"title": title, "text": ui::text(&changeset, name)}), vec![]);
    let review = if ui::text(&changeset, "review").is_empty() { "unknown" } else { ui::text(&changeset, "review") };
    let fields = vec![
        about("Changeset", "place"),
        about("Title", "title"),
        ui::node("Form.Description", json!({"title": "Review", "text": review}), vec![]),
        ui::node("Form.Checkbox", json!({"id": "squash", "label": "Squash the commits into one", "defaultValue": true}), vec![]),
    ];
    let back = view.hook("back", Value::Null);
    let root = ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields);
    view.finish(state, "Merge Changeset", root)
}

pub async fn handle(ctx: &ExtensionContext, source: &Source, step: &Step<'_>, state: &mut Value) -> Result<Value, Fault> {
    let mut notice = "";
    match step.verb {
        "start" | "refresh" => {}
        "changesets" => state["change"] = step.data.clone(),
        "merge-form" => state["merging"] = step.data.clone(),
        "back" => {
            let screen = if state["merging"].is_object() { "merging" } else { "change" };
            state[screen] = Value::Null;
        }
        "merge" => {
            let squash = step.payload["formValues"]["squash"].as_bool().unwrap_or(true);
            let title = ui::text(&state["merging"], "title").to_owned();
            let body = format!("“{title}” in {} is merged on its code host{}.", ui::text(&state["merging"], "place"), if squash { " as one commit" } else { "" });
            if !kit::confirm(ctx, "Merge this changeset?", &body, "Merge").await? {
                return Ok(sdk::unchanged());
            }
            source.graphql(MERGE, json!({"batchChange": state["change"]["id"], "changeset": step.data, "squash": squash})).await?;
            state["merging"] = Value::Null;
            notice = "The changeset is being merged";
        }
        "publish" | "retry" => {
            let publish = step.verb == "publish";
            let (title, button) = if publish { ("Publish this changeset?", "Publish") } else { ("Retry this changeset?", "Retry") };
            let result = if publish { "gets a pull request on its code host" } else { "is sent to its code host again" };
            let body = format!("“{}” in {} {result}.", ui::text(step.data, "title"), ui::text(step.data, "place"));
            if !kit::confirm(ctx, title, &body, button).await? {
                return Ok(sdk::unchanged());
            }
            if publish {
                source.graphql(PUBLISH, json!({"batchChange": state["change"]["id"], "changeset": step.data["id"]})).await?;
                notice = "The changeset is being published";
            } else {
                source.graphql(RETRY, json!({"changeset": step.data["id"]})).await?;
                notice = "The changeset is being tried again";
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    if state["merging"].is_object() {
        return Ok(merge_form(state));
    }
    if !state["change"].is_object() {
        return changes(source, state).await;
    }
    let reply = changesets(source, state).await;
    with_result(state, reply, notice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_read_like_words() {
        assert_eq!(words(&json!("CHANGES_REQUESTED")), "changes requested");
        assert_eq!(words(&Value::Null), "");
        assert_eq!(count(&json!({"open": 2, "merged": 0, "failed": 1})), "2 open, 1 failed");
        assert_eq!(count(&json!("?")), "no changesets");
        assert_eq!((name_of(&json!({"title": "  "})).as_str(), name_of(&json!({"title": "Правка 👋"})).as_str()), ("Changeset without a title", "Правка 👋"));
    }

    #[test]
    fn pages_of_the_server_only() {
        let source = Source::new(&json!({"customInstance": "a.example"}), false).unwrap();
        assert_eq!(page(&source, "/users/x/batch-changes/y"), "https://a.example/users/x/batch-changes/y");
        assert_eq!(page(&source, "https://user:pass@b.example"), "https://a.example/batch-changes");
    }
}
