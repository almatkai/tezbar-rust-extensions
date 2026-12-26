//! GROQ Tools: formats a query, or the query inside the address of a request to Sanity.
use crate::{
    groq,
    kit::{self, field, form, text, After, App, Call, Fact, Fault, Page, View},
};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

/// What an address says besides its query: https://<project>.api(cdn).sanity.io/v<version>/data/query/<dataset>?query=…
fn from_address(raw: &str) -> Option<(String, Value)> {
    let url = Url::parse(raw.trim()).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    let query = url.query_pairs().find(|(name, _)| name == "query")?.1.into_owned();
    let host: Vec<&str> = url.host_str()?.split('.').collect();
    let path: Vec<&str> = url.path_segments()?.collect();
    let part = |at: usize| path.get(at).copied().unwrap_or_default();
    let mut details = json!({"projectId": host[0], "cdn": host.get(1) == Some(&"apicdn"), "apiVersion": part(0), "dataset": part(3)});
    if let Some((_, perspective)) = url.query_pairs().find(|(name, _)| name == "perspective") {
        details["perspective"] = json!(perspective);
    }
    let parameters: Map<String, Value> =
        url.query_pairs().filter_map(|(name, value)| Some((name.strip_prefix('$')?.to_owned(), json!(value.replace('"', ""))))).collect();
    let parameters = if parameters.is_empty() { Value::Null } else { parameters.into() };
    Some((query, json!({"details": details, "parameters": parameters})))
}

/// The formatted text with what the address said, or the problem.
fn format(input: &str) -> Value {
    let (result, more) = match groq::format(input) {
        Err(problem) => match from_address(input) {
            Some((query, more)) => (groq::format(&query), more),
            None => (Err(problem), Value::Null),
        },
        good => (good, Value::Null),
    };
    match result {
        Ok(formatted) => json!({"text": formatted, "details": more["details"], "parameters": more["parameters"]}),
        Err(problem) => json!({"problem": problem.message, "begin": problem.begin, "end": problem.end}),
    }
}

struct GroqTools {
    from_clipboard: bool,
}

fn show(screen: &mut Value, input: &str) {
    screen["input"] = json!(input);
    screen["result"] = if input.trim().is_empty() { Value::Null } else { format(input) };
}

impl App for GroqTools {
    fn home(&self, _call: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let input = if self.from_clipboard { kit::clipboard(call.ctx).await? } else { ui::bounded(text(&call.payload["argumentValues"], "input"), kit::MAX_TEXT) };
        show(screen, &input);
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let result = &screen["result"];
        if result.is_null() {
            let actions = vec![view.submit("Format", "format", Value::Null), view.action("Clear Input", "clear", Value::Null)];
            kit::danger(view);
            let hint = json!({"placeholder": "GROQ query or URL", "info": "A GROQ query, or the address of a request to Sanity that contains one."});
            return Page::new("Format GROQ", form(vec![field("TextArea", "input", "Input", screen, screen["input"].clone(), hint)], actions));
        }
        if let Some(problem) = result["problem"].as_str() {
            let place = |name: &str| result[name].as_u64().map(|at| at.to_string()).unwrap_or_default();
            let facts = vec![Fact::label("Begin", place("begin")), Fact::label("End", place("end"))];
            let actions = vec![view.action("Edit Input", "edit", Value::Null)];
            return Page::new("Not a GROQ Query", kit::detail(&format!("# Not a GROQ Query\n\n{}", ui::escape_markdown(problem)), facts, actions));
        }
        let formatted = text(result, "text");
        let mut actions = vec![view.action("Copy GROQ to Clipboard", "copy", formatted)];
        let (details, parameters) = (&result["details"], &result["parameters"]);
        let mut facts = vec![];
        let pretty = |value: &Value| serde_json::to_string_pretty(value).unwrap_or_default();
        if details.is_object() {
            actions.push(view.action("Copy Details to Clipboard", "copy", pretty(details)));
            facts.extend([
                Fact::label("Project ID", text(details, "projectId")),
                Fact::label("Dataset", text(details, "dataset")),
                Fact::label("CDN", if details["cdn"] == true { "Yes" } else { "No" }),
                Fact::label("API Version", text(details, "apiVersion")),
                Fact::label("Perspective", text(details, "perspective")),
            ]);
        }
        if let Some(parameters) = parameters.as_object() {
            actions.push(view.action("Copy Parameters to Clipboard", "copy", pretty(&result["parameters"])));
            facts.push(Fact::Line);
            facts.extend(parameters.iter().map(|(name, value)| Fact::label(&format!("${name}"), value.as_str().unwrap_or_default())));
        }
        actions.push(view.action("Edit Input", "edit", Value::Null));
        Page::new("Formatted GROQ", kit::detail(&kit::fence(formatted, "json"), facts, actions))
    }

    async fn act(&self, call: Call<'_>, verb: &str, _data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "format" => {
                let input = call.field("input");
                if input.len() > kit::MAX_TEXT {
                    return Err(Fault::titled("Query Too Long", "Format a shorter part of it."));
                }
                if input.trim().is_empty() {
                    return Err(kit::invalid(call, screen, &["input"], &[("input", "Enter a GROQ query or an address".into())]));
                }
                *screen = json!({});
                show(screen, input);
                if screen["result"]["problem"].is_string() {
                    return Ok(After::Warned("This cannot be formatted".into()));
                }
            }
            "edit" => screen["result"] = Value::Null,
            "clear" => *screen = json!({"input": ""}),
            _ => {}
        }
        Ok(After::Redraw)
    }
}

/// Replaces the selected query by its formatted form. Nothing is pasted when it cannot be read.
async fn in_place(ctx: &ExtensionContext) -> CoreResult {
    let selected = kit::selection(ctx).await?;
    if selected.trim().is_empty() {
        return Err("Select a GROQ query first".into());
    }
    let result = format(&selected);
    if let Some(problem) = result["problem"].as_str() {
        return Err(format!("{problem} (character {})", result["begin"]));
    }
    kit::paste(ctx, text(&result, "text")).await?;
    Ok(sdk::no_view("Formatted GROQ"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "format-groq-in-place" {
        return kit::serve(&GroqTools { from_clipboard: command == "format-groq-from-clipboard" }, ctx, op, payload, state).await;
    }
    if op == "extension:run-command" { in_place(ctx).await } else { Ok(sdk::unchanged()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_tells_more_than_the_query() {
        let result = format("https://abc123.apicdn.sanity.io/v2021-10-21/data/query/production?query=*%5B_type%3D%3D%24type%5D&%24type=%22post%22&perspective=published");
        assert_eq!(result["text"], "*[_type == $type]\n");
        assert_eq!(result["details"], json!({"projectId": "abc123", "cdn": true, "apiVersion": "v2021-10-21", "dataset": "production", "perspective": "published"}));
        assert_eq!(result["parameters"], json!({"type": "post"}));
        let plain = format("https://abc123.api.sanity.io/v1/data/query/production?query=a%20b");
        assert_eq!((&plain["begin"], plain["text"].is_null()), (&json!(2), true));
        assert_eq!(format("https://a.example/")["begin"], 5);
        assert_eq!(format("http://a?query=*")["details"]["dataset"], "");
        assert!(format("*")["details"].is_null());
    }
}
