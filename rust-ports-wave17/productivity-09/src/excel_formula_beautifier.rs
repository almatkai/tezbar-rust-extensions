//! Lays out a long spreadsheet formula, from the clipboard or from a form, and explains its functions.
mod formula;
mod functions;

use crate::kit::{self, text, After, App, Fact, Fault, View};
use formula::Formula;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Functions explained beside one formula.
const EXPLAINED: usize = 40;

struct Beautifier;

fn wrong(message: String) -> Fault {
    Fault::titled("Not a Valid Formula", message)
}

/// What the user typed, always with an equals sign.
fn typed(payload: &Value) -> Option<String> {
    // The field changes its name when the form is cleared.
    let values = payload["formValues"].as_object()?;
    let (_, value) = values.iter().find(|(name, _)| name.starts_with("formula"))?;
    let formula = value.as_str()?.trim();
    (!formula.is_empty()).then(|| format!("={}", formula.strip_prefix('=').unwrap_or(formula)))
}

fn facts(screen: &Value) -> Vec<Fact> {
    let used: Vec<(&str, u64)> = kit::array(&screen["functions"]).iter().filter_map(|row| Some((row[0].as_str()?, row[1].as_u64()?))).collect();
    let tags = used.iter().map(|(name, times)| if *times > 1 { format!("{name} ×{times}") } else { (*name).to_owned() });
    let mut facts = vec![Fact::Tags("Functions Used", tags.collect())];
    for (name, _) in used.into_iter().take(EXPLAINED) {
        // The titles in the panel are fixed texts, so the name goes in front of the explanation.
        facts.push(Fact::Line);
        let Some(help) = functions::help(name) else {
            facts.push(Fact::Label("Function", format!("{name}: no help for this one")));
            continue;
        };
        facts.push(Fact::Label("Function", format!("{name}: {}", help.about)));
        facts.push(Fact::Tags("Category", vec![help.category.into()]));
        facts.push(Fact::Label("Syntax", help.syntax(name)));
        facts.push(Fact::Label("Example", help.example(name)));
    }
    facts
}

fn draw_form(screen: &Value, view: &mut View) -> Value {
    let (round, result) = (screen["round"].as_u64().unwrap_or(0), text(screen, "beautiful"));
    let mut fields = vec![kit::field(
        "TextArea",
        &format!("formula-{round}"),
        "Formula",
        json!(""),
        json!({"placeholder": "=IF(B2>0,SUM(C2:C9)*1.2,IFERROR(D2/E2,0))"}),
    )];
    let mut actions = vec![view.submit("Beautify", "beautify", Value::Null)];
    if !result.is_empty() {
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        // A new name for every result, because the app keeps what stands in a field it knows.
        fields.push(kit::field("TextArea", &format!("beautified-{}", screen["result"]), "Beautified Formula", json!(result), json!({})));
        actions.push(kit::copy(view, "Copy Beautified Formula", result, "Beautified formula copied"));
    }
    actions.push(view.submit("Copy Original Formula", "copy-typed", Value::Null));
    actions.push(view.action("Clear", "clear", Value::Null));
    kit::form(fields, actions)
}

impl App for Beautifier {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        json!({"form": command == "excel-beautifier-form"})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["form"] == true {
            return Ok(());
        }
        let copied = kit::clipboard(ctx).await;
        if copied.trim().is_empty() {
            return Err(Fault::titled("No Text in the Clipboard", "Copy a formula, then refresh."));
        }
        let formula = Formula::read(&copied).map_err(wrong)?;
        screen["beautiful"] = json!(formula.beautiful());
        screen["functions"] = json!(formula.functions());
        screen["bare"] = json!(!copied.trim_start().starts_with('='));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["form"] == true {
            return ("Beautify a Formula".into(), draw_form(screen, view));
        }
        let formula = text(screen, "beautiful");
        let mut markdown = format!("# Beautified Formula\n\n{}", kit::fenced(formula));
        if screen["bare"] == true {
            markdown.push_str("\nThe copied text does not start with \"=\". It was read as a formula all the same.\n");
        }
        let actions = vec![kit::copy(view, "Copy Beautified Formula", formula, "Beautified formula copied"), kit::refresh(view)];
        ("Beautified Formula".into(), kit::detail(&markdown, facts(screen), actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "beautify" => {
                screen["beautiful"] = Value::Null;
                let formula = typed(payload).ok_or_else(|| Fault::titled("No Formula", "Type or paste a formula first."))?;
                screen["beautiful"] = json!(Formula::read(&formula).map_err(wrong)?.beautiful());
                screen["result"] = json!(screen["result"].as_u64().unwrap_or(0) + 1);
                Ok(After::Said("Formula beautified".into()))
            }
            "copy-typed" => {
                let formula = typed(payload).ok_or_else(|| Fault::titled("No Formula", "Type or paste a formula first."))?;
                kit::copy_text(ctx, &formula).await?;
                Ok(After::Said("Original formula copied".into()))
            }
            "clear" => {
                *screen = json!({"form": true, "round": screen["round"].as_u64().unwrap_or(0) + 1, "result": screen["result"]});
                Ok(After::Redraw)
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Beautifier, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_formulas_get_their_equals_sign() {
        let read = |value: Value| typed(&json!({"formValues": {"beautified-1": "=OLD", "formula-2": value}}));
        assert_eq!(read(json!(" SUM(A1) ")).as_deref(), Some("=SUM(A1)"));
        assert_eq!(read(json!("=SUM(A1)")).as_deref(), Some("=SUM(A1)"));
        assert_eq!((read(json!("  ")), read(json!(3)), typed(&json!({}))), (None, None, None));
    }

    #[test]
    fn functions_are_explained() {
        let formula = Formula::read("=SOMME(A1)+SUM(SUM(1),2)").unwrap();
        let screen = json!({"functions": formula.functions()});
        let count = |wanted: &str| facts(&screen).iter().filter(|fact| matches!(fact, Fact::Label("Function", text) if text.starts_with(wanted))).count();
        assert_eq!((count("SUM: Adds"), count("SOMME: no help")), (1, 1));
        assert!(matches!(&facts(&screen)[0], Fact::Tags(_, tags) if tags == &["SUM ×2", "SOMME"]));
    }
}
