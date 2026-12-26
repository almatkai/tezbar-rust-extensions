//! The search of the .NET API browser on Microsoft Learn.
use crate::kit::{self, text, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const LEARN: &str = "https://learn.microsoft.com";

fn sign(kind: &str) -> Value {
    let (name, tint) = match kind {
        "Constructor" | "Method" => ("▣", "purple"),
        "Event" => ("⚡", "yellow"),
        "Class" | "Struct" => ("◆", "orange"),
        "Enum" => ("☰", "orange"),
        "Namespace" => ("code", "green"),
        "Property" | "Field" => ("code", "purple"),
        _ => ("code", "secondary"),
    };
    kit::icon(name, tint)
}

/// The name without its namespace, for kinds that are still clear without it.
fn short<'a>(name: &'a str, kind: &str) -> &'a str {
    let Some(last) = name.rfind('.').filter(|at| *at > 10) else { return name };
    let after = |at: usize| name.get(at + 1..).unwrap_or(name);
    match kind {
        "Class" | "Struct" | "Constructor" | "Delegate" | "Enum" => after(last),
        "Method" | "Property" | "Event" => after(name.get(..last).and_then(|front| front.rfind('.')).unwrap_or(last)),
        _ => name,
    }
}

struct Browser;

impl App for Browser {
    fn home(&self, _command: &str, payload: &Value) -> Value {
        json!({"search": "remote", "short": payload["preferences"]["truncate"] != false})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").to_owned();
        screen["rows"] = json!([]);
        if query.is_empty() {
            return Ok(());
        }
        let url = kit::address(&format!("{LEARN}/api/apibrowser/dotnet/search"), &[("search", &query), ("api-version", "0.2"), ("locale", "en-us")]);
        let reply = kit::read(|| Request::get(&url).follow()).await?;
        // The service takes only what can be part of a name, and says 400 to anything else.
        if reply.status == 400 {
            return Ok(());
        }
        screen["rows"] = kit::rows(&kit::judge(&reply, "Microsoft Learn")?["results"], "Microsoft Learn")?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, found) in kit::array(&screen["rows"]).iter().enumerate() {
            let (name, kind, path) = (text(found, "displayName"), text(found, "itemType"), text(found, "url"));
            let title = if screen["short"] == true { short(name, kind) } else { name };
            let actions = if path.starts_with('/') { vec![kit::open(view, "Open in Browser", &format!("{LEARN}{path}"))] } else { vec![] };
            rows.push(Row { id: &format!("{index} {name}"), title, subtitle: text(found, "description"), icon: sign(kind), extras: vec![kind.into()], actions }.build());
        }
        let root = if !rows.is_empty() {
            ui::node("List.Section", json!({"title": "Results", "subtitle": rows.len().to_string()}), rows)
        } else if text(screen, "query").is_empty() {
            kit::nothing("Search the .NET API Catalog", "Type the name of a type or a member, such as string.join.", &[])
        } else {
            kit::nothing("Nothing Found", "Names have letters, digits, dots and angle brackets.", &[])
        };
        (".NET API Browser".into(), kit::list(vec![root], kit::props(screen, "Search .NET API Catalog packages...", false)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Browser, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_their_namespace() {
        for (name, kind, expected) in [
            ("System.Collections.Generic.List<T>", "Class", "List<T>"),
            ("System.String.Join(Char)", "Method", "String.Join(Char)"),
            ("System.String", "Class", "System.String"),
            ("System.Collections.Generic", "Namespace", "System.Collections.Generic"),
            ("Пространство.Имя", "Method", "Имя"),
            ("System.Text.Json.", "Class", ""),
            ("", "Class", ""),
        ] {
            assert_eq!(short(name, kind), expected, "{name}");
        }
    }
}
