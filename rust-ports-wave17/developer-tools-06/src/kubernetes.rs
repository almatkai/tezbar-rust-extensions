//! Lists the objects of a Kubernetes cluster. Like the original it only reads: nothing here deletes,
//! scales, restarts or switches a context.
mod api;
mod config;
mod kinds;

use crate::kit::{self, lock, text, After, App, Fault, Page, View};
use kinds::Kind;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "namespaces";
const APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
/// All YAML of one drawing together. A view may hold 2 MB.
const YAML_SPACE: usize = 1_200_000;

/// The loaded objects of the open screens. They can be many megabytes, too many for the session state.
static LOADED: Mutex<BTreeMap<u64, Arc<Vec<Value>>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn keep(items: Vec<Value>) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    lock(&LOADED).insert(id, Arc::new(items));
    id
}

fn loaded(screen: &Value) -> Arc<Vec<Value>> {
    screen["data"].as_u64().and_then(|id| lock(&LOADED).get(&id).cloned()).unwrap_or_default()
}

/// The numbers of the lists that the screens of a session use.
fn used(state: &Value) -> HashSet<u64> {
    kit::array(&state["stack"]).iter().filter_map(|screen| screen["data"].as_u64()).collect()
}

struct Kubernetes<'a> {
    kind: &'static Kind,
    available: &'a str,
}

fn uid(item: &Value) -> String {
    let metadata = &item["metadata"];
    match text(metadata, "uid") {
        "" => format!("{}/{}", text(metadata, "namespace"), text(metadata, "name")),
        uid => uid.to_owned(),
    }
}

fn yaml(kind: &Kind, item: &Value, managed: bool, applied: bool) -> String {
    let mut whole = item.clone();
    kit::set(&mut whole, "apiVersion", kind.version);
    kit::set(&mut whole, "kind", kind.name);
    if let Some(metadata) = whole.get_mut("metadata").and_then(Value::as_object_mut) {
        if !managed {
            metadata.remove("managedFields");
        }
        if !applied {
            if let Some(annotations) = metadata.get_mut("annotations").and_then(Value::as_object_mut) {
                annotations.remove(APPLIED);
            }
        }
    }
    serde_yaml::to_string(&whole).unwrap_or_else(|_| "This object cannot be written as YAML.".into())
}

/// The namespace to begin with: the last choice, the one of the kubeconfig, or the first.
fn first_namespace(all: &[String], saved: Option<&str>, configured: &str) -> String {
    let exists = |name: &str| all.iter().any(|one| one == name);
    match saved {
        Some(saved) if saved.is_empty() || exists(saved) => saved.to_owned(),
        _ if exists(configured) => configured.to_owned(),
        _ => all.first().cloned().unwrap_or_default(),
    }
}

impl Kubernetes<'_> {
    /// Finds the namespaces and the one to show. A failure is a warning: the list may still work.
    async fn namespaces(&self, ctx: &ExtensionContext, cluster: &api::Cluster, connection: &config::Connection, screen: &mut Value) {
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let saved = saved[&connection.context].as_str();
        let mut warning = None;
        let mut all = api::chosen_namespaces(self.available, &connection.context).unwrap_or_else(|wrong| {
            warning = Some(wrong);
            vec![]
        });
        if all.is_empty() {
            let kind = kinds::named("Namespace").unwrap_or(self.kind);
            match cluster.list(kind, "", "").await {
                Ok(items) => all = api::names(&items),
                Err(refused) if refused.status == 403 => {
                    warning.get_or_insert(format!("You may not list the namespaces. Name them for the context “{}” under “Available Namespaces” in the settings.", connection.context));
                }
                Err(refused) => {
                    warning.get_or_insert(format!("The namespaces could not be listed: {}", refused.fault.message));
                }
            }
        }
        let current = if all.is_empty() {
            let name = saved.or(Some(connection.namespace.as_str()).filter(|name| !name.is_empty())).unwrap_or("default").to_owned();
            all.extend(Some(name.clone()).filter(|name| !name.is_empty()));
            name
        } else {
            first_namespace(&all, saved, &connection.namespace)
        };
        kit::set(screen, "namespaces", all);
        kit::set(screen, "current", current);
        if let Some(warning) = warning {
            kit::set(screen, "warning", warning);
        }
    }

    fn actions(&self, kind: &Kind, screen: &Value, item: &Value, view: &mut View) -> Vec<String> {
        let (id, shown) = (uid(item), screen["yaml"] == true);
        let mut ids = vec![];
        if let Some((target, selector)) = kinds::related(kind.name, item) {
            let next = selector.map(|selector| {
                let (namespace, context) = (text(&item["metadata"], "namespace"), text(screen, "context"));
                json!({"kind": "list", "resource": target, "search": true, "namespace": namespace, "selector": selector, "context": context})
            });
            ids.push(view.action(&format!("Show {target}"), "related", json!({"target": target, "screen": next})));
        }
        ids.push(view.action(if shown { "Hide YAML" } else { "Show YAML" }, "yaml", Value::Null));
        kit::key(view, &["cmd"], "y");
        ids.push(view.action("Copy Name to Clipboard", "copy", text(&item["metadata"], "name")));
        kit::key(view, &["cmd"], "c");
        if shown {
            for (field, title, key) in [("managed", "Managed Fields", "m"), ("applied", "Last Applied Configuration", "l")] {
                let on = has(screen, field, &id);
                ids.push(view.action(&format!("{} {title}", if on { "Hide" } else { "Show" }), "toggle", json!({"field": field, "uid": id})));
                kit::key(view, &["cmd"], key);
            }
            ids.push(view.action("Open Whole YAML", "push", json!({"kind": "yaml", "resource": kind.name, "data": screen["data"], "uid": id, "managed": screen["managed"], "applied": screen["applied"]})));
        }
        ids.push(kit::refresh(view));
        ids
    }

    fn draw_list(&self, kind: &Kind, screen: &Value, view: &mut View) -> Page {
        let (items, query, now) = (loaded(screen), text(screen, "query"), chrono::Utc::now());
        let found: Vec<&Value> = items.iter().filter(|item| query.is_empty() || kit::matches(query, &kinds::words(kind.name, item))).collect();
        let (count, limit, with_yaml) = (found.len(), kit::shown(screen), screen["yaml"] == true);
        let space = (YAML_SPACE / count.min(limit).max(1)).min(100_000);
        let current = text(screen, "current");
        let mut groups: Vec<(&str, Vec<Value>)> = vec![];
        for item in found.into_iter().take(limit) {
            let id = uid(item);
            let actions = self.actions(kind, screen, item, view);
            let facts = if with_yaml { vec![] } else { kinds::facts(kind.name, item, now) };
            let mut row = kit::row(&id, text(&item["metadata"], "name"), kit::icon("⎈", "blue"), facts.into_iter().map(kit::tag).collect(), actions);
            if with_yaml {
                let whole = yaml(kind, item, has(screen, "managed", &id), has(screen, "applied", &id));
                let mut part = ui::bounded(&whole, space);
                if part.len() < whole.len() {
                    part.push_str("\n# Cut here. “Open Whole YAML” shows the rest.");
                }
                kit::aside(&mut row, &kit::fenced(&part, "yaml"), &[]);
            }
            let namespace = if kind.namespaced && current.is_empty() { text(&item["metadata"], "namespace") } else { "" };
            match groups.last_mut().filter(|(last, _)| *last == namespace) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((namespace, vec![row])),
            }
        }
        let mut children: Vec<Value> = groups.into_iter().flat_map(|(title, rows)| if title.is_empty() { rows } else { vec![ui::section(title, rows)] }).collect();
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children.push(kit::nothing(screen, "No Results Found", &format!("The cluster has no {} here.", kind.plural), &ids));
        }
        let selector = Some(text(screen, "selector")).filter(|selector| !selector.is_empty()).map(|selector| format!(" <{selector}>")).unwrap_or_default();
        let mut root = kit::list(screen, &format!("Search {}…", kind.plural), count > limit, children);
        kit::prop(&mut root, "isShowingDetail", with_yaml && count > 0);
        if screen["namespaces"].is_array() {
            let mut names = vec![(String::new(), "All Namespaces".to_owned())];
            names.extend(kit::strings(&screen["namespaces"]).into_iter().map(|name| (name.clone(), name)));
            let dropdown = view.dropdown("Select Namespace", current, "namespace", names.iter().map(|(value, title)| (value.as_str(), title.as_str())));
            kit::prop(&mut root, "searchBarAccessory", dropdown);
        }
        Page::new(format!("{}{selector} ({count}) · Context: {}", kind.name, text(screen, "context")), root)
    }
}

fn has(screen: &Value, field: &str, uid: &str) -> bool {
    kit::array(&screen[field]).iter().any(|one| one == uid)
}

impl App for Kubernetes<'_> {
    fn home(&self) -> Value {
        json!({"kind": "list", "resource": self.kind.name, "search": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") != "list" {
            return Ok(());
        }
        let kind = kinds::named(text(screen, "resource")).unwrap_or(self.kind);
        // A list opened from another one stays with its cluster, whatever kubectl does meanwhile.
        let connection = config::load(if screen["selector"].is_string() { text(screen, "context").to_owned() } else { String::new() }).await?;
        kit::set(screen, "context", connection.context.as_str());
        let cluster = api::connect(&connection).await?;
        if kind.namespaced && !screen["namespace"].is_string() && screen["picked"].take() != true {
            self.namespaces(ctx, &cluster, &connection, screen).await;
        }
        let namespace = screen["namespace"].as_str().unwrap_or(text(screen, "current"));
        let items = cluster.list(kind, namespace, text(screen, "selector")).await.map_err(|refused| refused.fault)?;
        kit::set(screen, "data", keep(items));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = kinds::named(text(screen, "resource")).unwrap_or(self.kind);
        if text(screen, "kind") == "list" {
            return self.draw_list(kind, screen, view);
        }
        let wanted = text(screen, "uid");
        let items = loaded(screen);
        let Some(item) = items.iter().find(|item| uid(item) == wanted) else {
            return Page::new("YAML", kit::detail("This object is no longer loaded. Go back and refresh.", vec![]));
        };
        let whole = yaml(kind, item, has(screen, "managed", wanted), has(screen, "applied", wanted));
        let ids = vec![view.action("Copy YAML", "copy", ui::bounded(&whole, 700_000))];
        Page::new(format!("{} {}", kind.name, text(&item["metadata"], "name")), kit::detail(&kit::fenced(&ui::bounded(&whole, 700_000), "yaml"), ids))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "namespace" => {
                let name = text(&payload["formValues"], "value").to_owned();
                kit::remember(ctx, STORE, text(screen, "context").to_owned(), json!(name)).await?;
                kit::set(screen, "current", name);
                kit::set(screen, "picked", true);
                kit::set(screen, "shown", kit::ROWS);
                Ok(After::Reload)
            }
            "yaml" => {
                let on = screen["yaml"] != true;
                kit::set(screen, "yaml", on);
                Ok(After::Redraw)
            }
            "toggle" => {
                let (field, id) = (text(&data, "field"), text(&data, "uid"));
                let mut all = kit::strings(&screen[field]);
                let before = all.len();
                all.retain(|one| one != id);
                if all.len() == before {
                    all.push(id.to_owned());
                }
                kit::set(screen, field, all);
                Ok(After::Redraw)
            }
            "related" if data["screen"].is_object() => Ok(After::Push(data["screen"].clone())),
            "related" => Err(Fault::new(&format!("No Matching {}", text(&data, "target")), "This object selects none.")),
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = kinds::of_command(command).ok_or("Unknown command")?;
    let before = used(state);
    let reply = kit::serve(&Kubernetes { kind, available: text(&payload["preferences"], "availableNamespaces") }, ctx, op, payload, state).await;
    let after = if op == "extension:dispose-session" { HashSet::new() } else { used(state) };
    let mut loaded = lock(&LOADED);
    for gone in before.difference(&after) {
        loaded.remove(gone);
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_namespace_is_a_sensible_one() {
        let all = ["cert".to_owned(), "shop".to_owned()];
        for (saved, configured, expected) in [
            (None, "", "cert"), (None, "shop", "shop"), (None, "gone", "cert"), (Some("cert"), "shop", "cert"), (Some("gone"), "shop", "shop"), (Some(""), "shop", ""),
        ] {
            assert_eq!(first_namespace(&all, saved, configured), expected);
        }
        assert_eq!(first_namespace(&[], None, "x"), "");
    }

    #[test]
    fn yaml_hides_what_is_noise() {
        let item = json!({"metadata": {"name": "веб", "managedFields": [{"manager": "kubectl"}], "annotations": {APPLIED: "{old}", "team": "a"}}, "data": {"a": "x: 1\ny"}});
        let pod = kinds::named("ConfigMap").unwrap();
        let plain = yaml(pod, &item, false, false);
        assert!(plain.starts_with("apiVersion: v1\n") && plain.contains("kind: ConfigMap") && plain.contains("name: веб") && plain.contains("team: a"), "{plain}");
        assert!(!plain.contains("kubectl"), "{plain}");
        let whole = yaml(pod, &item, true, true);
        assert!(whole.contains("manager: kubectl") && whole.contains(APPLIED));
        assert!(yaml(pod, &json!(5), false, false).starts_with('5'));
    }
}
