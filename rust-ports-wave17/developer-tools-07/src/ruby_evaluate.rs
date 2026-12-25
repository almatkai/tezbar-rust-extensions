//! Runs a line of Ruby that the user typed and shows what it gives.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::{places, process};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The code comes as an argument, so no quoting can change what it means.
const RUNNER: &str = "puts eval(ARGV.shift, TOPLEVEL_BINDING, 'code')";
const LONGEST: usize = 100_000;
const DOWNLOADS: &str = "https://www.ruby-lang.org/en/downloads/";

struct Ruby;

/// What the code printed and gave back, or what Ruby said is wrong with it.
async fn evaluate(code: &str, seconds: u64) -> Result<String, Fault> {
    let ruby = places::program("ruby").ok_or_else(|| {
        Fault::titled("Ruby Is Not Installed", "Install Ruby, then try again. If it is installed, make sure it is in the PATH.").with("Get Ruby", "open", DOWNLOADS)
    })?;
    // `-E` is the UTF-8 that the original asks for with LANG, which Windows does not know.
    let job = process::Job::new(&ruby, &["-E", "UTF-8:UTF-8", "-e", RUNNER, "--", code]).set("LC_ALL", "en_US.UTF-8").set("LANG", "en_US.UTF-8");
    let done = job.folder(&std::env::temp_dir()).seconds(seconds).keep(LONGEST).run().await;
    let done = match done {
        Err(process::Trouble::Late(seconds)) => return Err(Fault::titled("Stopped", format!("The code was still running after {seconds} seconds, so it was ended."))),
        other => other?,
    };
    let mut result = if done.stdout.is_empty() { done.stderr } else { done.stdout }.trim_end().to_owned();
    if done.cut {
        result.push_str("\n… (the rest was too long)");
    }
    Ok(result)
}

fn block(code: &str, result: &str) -> String {
    kit::fenced(&format!("{code}\n#=> {result}"), "rb")
}

fn copies(view: &mut View, code: &str, result: &str) -> Vec<String> {
    let mut ids = vec![];
    if !result.is_empty() {
        ids.push(kit::copy(view, "Copy Result to Clipboard", result, "Result Copied"));
    }
    ids.push(kit::copy(view, "Copy Code to Clipboard", code, "Code Copied"));
    ids
}

impl App for Ruby {
    fn home(&self, payload: &Value) -> Value {
        // Only the setting for it runs code while the user types.
        let fast = payload["preferences"]["fastEvaluation"] == true;
        json!({"fast": fast, "server": fast, "local": !fast})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let code = text(screen, "query").trim().to_owned();
        if code.is_empty() || screen["fast"] == false {
            return Ok(());
        }
        // Half a line of code is often an endless loop or a question, so typing gives less time.
        screen["result"] = Value::Null;
        screen["result"] = evaluate(&code, if screen["fast"] == true { 5 } else { 15 }).await?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let code = text(screen, "query").trim();
        let result = text(screen, "result");
        if screen["fast"].is_null() {
            let actions = copies(view, code, result);
            return Page::new("Evaluation", kit::detail(&block(code, result), &[], actions));
        }
        let mut rows = vec![];
        if !code.is_empty() {
            let row = if screen["fast"] == true {
                let actions = copies(view, code, result);
                let title = if result.is_empty() { "(nothing)" } else { result };
                let mut row = Row { id: "result", title, icon: kit::glyph("♦", "red"), actions, ..Row::default() }.build();
                kit::aside(&mut row, &block(code, &ui::bounded(result, 15_000)), &[]);
                row
            } else {
                let show = view.action("Show Evaluation", "push", json!({"query": code}));
                let copy = kit::copy(view, "Copy Code to Clipboard", code, "Code Copied");
                let title = format!("Evaluate: {code}");
                Row { id: "evaluate", title: &title, icon: kit::glyph("♦", "red"), accessories: vec![kit::note("⏎ to evaluate")], actions: vec![show, copy], ..Row::default() }.build()
            };
            rows.push(row);
        }
        let details = screen["fast"] == true && !rows.is_empty();
        let mut props = kit::local("Type some Ruby code", false);
        props["isShowingDetail"] = json!(details);
        let hint = if screen["fast"] == true { "It runs while you type." } else { "It runs when you press Enter." };
        Page::new("Evaluate Ruby Code", kit::list(kit::rows_or(rows, "Type Some Ruby Code", hint, &[]), props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Ruby, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_stays_in_its_block() {
        assert_eq!(block("1 + 1", "2"), "```rb\n1 + 1\n#=> 2\n```");
        assert_eq!(block("'```'", "```"), "````rb\n'```'\n#=> ```\n````");
    }
}
