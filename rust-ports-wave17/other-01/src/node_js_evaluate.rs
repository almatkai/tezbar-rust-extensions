//! Node.js Evaluate: runs what the user types with the Node.js of this computer.
//!
//! Each run is a new process that is stopped after a few seconds. The code goes to it as text on
//! its input, never as an argument.
use crate::kit::{self, copy, text, After, App, Fault, View};
use crate::tools::{self, Setup};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LIMIT: Duration = Duration::from_secs(8);
const MISSING: &str = "This extension runs your code with Node.js, which was not found on this computer. Install it from nodejs.org, then press Refresh.";
/// What is shown; everything up to the limit of the program below can be copied.
const SHOWN: usize = 20_000;

/// Reads the code and answers with one line of JSON. An expression gives its value, statements
/// give the value of the last one, and a promise is awaited.
const PROGRAM: &str = r#"
const vm = require('vm'), util = require('util');
globalThis.require = require;
const write = process.stdout.write.bind(process.stdout), logs = [];
let size = 0, sent = false;
const keep = line => { size += line.length; if (size < 100000) logs.push(line); };
for (const name of ['log', 'info', 'debug', 'warn', 'error', 'dir']) console[name] = (...all) => keep(util.format(...all));
process.stdout.write = process.stderr.write = data => { keep(String(data).replace(/\n$/, '')); return true; };
const send = answer => { if (sent) return; sent = true; write('\n' + JSON.stringify({ ...answer, logs: logs.join('\n') }) + '\n', () => process.exit(0)); };
const fail = error => send({ error: error instanceof Error || (error && error.name && error.message) ? `${error.name}: ${error.message}` : util.inspect(error) });
process.on('uncaughtException', fail);
process.on('unhandledRejection', fail);
const kind = value => value === null ? 'null' : typeof value !== 'object' ? typeof value : (value.constructor && value.constructor.name) || 'object';
const compile = code => {
  let first;
  const forms = ['(' + code + '\n)', code, '(async () => (' + code + '\n))()', '(async () => {' + code + '\n})()'];
  for (const form of forms) {
    try { return new vm.Script(form, { filename: 'code' }); }
    catch (error) { if (form === code) first = error; }
  }
  throw first;
};
let code = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', part => { code += part; });
process.stdin.on('end', async () => {
  try {
    const value = await compile(code).runInThisContext();
    const shown = typeof value === 'string' ? value : util.inspect(value, { depth: 6, maxArrayLength: 1000, maxStringLength: 100000, breakLength: 80 });
    send({ type: kind(value), value: shown.slice(0, 1000000) });
  } catch (error) { fail(error); }
});
"#;

struct Evaluate {
    fast: bool,
}

/// The answer of the program: the last line that is a JSON object.
fn answer(output: &tools::Output) -> Result<Value, String> {
    let found = output.stdout.lines().rev().find_map(|line| serde_json::from_str::<Value>(line).ok().filter(Value::is_object));
    found.ok_or_else(|| format!("Node.js stopped without an answer: {}", output.reason("no reason was given")))
}

async fn evaluate(code: &str) -> Result<Value, Fault> {
    let node = tools::find("node", &tools::folders()).ok_or(MISSING)?;
    // One line, because a start script on Windows cannot be given more.
    let program = PROGRAM.replace('\n', " ");
    let setup = Setup { env: vec![("NO_COLOR".into(), "1".into())], input: code.as_bytes().to_vec() };
    let result = tools::run(&node, &["-e", &program], setup, LIMIT).await;
    Ok(match result.and_then(|output| answer(&output)) {
        Ok(answer) => answer,
        Err(why) => json!({"error": why}),
    })
}

impl App for Evaluate {
    fn home(&self, _command: &str) -> Value {
        json!({"server": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let code = text(screen, "query").trim().to_owned();
        if code.is_empty() {
            screen["result"] = Value::Null;
            if tools::find("node", &tools::folders()).is_none() {
                return Err(MISSING.into());
            }
        } else if self.fast {
            screen["result"] = evaluate(&code).await?;
            screen["ran"] = json!(code);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let code = text(screen, "query").trim();
        let result = &screen["result"];
        let mut props = kit::searched("Type JavaScript", false);
        let root = if code.is_empty() {
            let hint = if self.fast { "The result appears while you type." } else { "Press Enter to run the code." };
            kit::list(vec![ui::empty("List.EmptyView", "Type Some JavaScript", hint, &[])], props)
        } else if result.is_object() && text(screen, "ran") == code {
            props["isShowingDetail"] = json!(true);
            kit::list(vec![self.outcome(code, result, view)], props)
        } else {
            let actions = vec![view.action("Run Code", "run", Value::Null), copy(view, "Copy Code", code, "Code copied")];
            let mut row = kit::row("code", code, "Press Enter to run", vec![], actions);
            row["props"]["icon"] = json!("Code");
            kit::list(vec![row], props)
        };
        ("Evaluate Code".into(), root)
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let code = text(screen, "query").trim().to_owned();
        if verb == "run" && !code.is_empty() {
            screen["result"] = evaluate(&code).await?;
            screen["ran"] = json!(code);
        }
        Ok(After::Redraw)
    }
}

impl Evaluate {
    fn outcome(&self, code: &str, result: &Value, view: &mut View) -> Value {
        let failed = result["error"].is_string();
        let value = if failed { text(result, "error") } else { text(result, "value") };
        let logs = text(result, "logs");
        let mut actions = vec![copy(view, if failed { "Copy Error" } else { "Copy Result" }, value, "Copied")];
        if !logs.is_empty() {
            actions.push(copy(view, "Copy Console Output", logs, "Console output copied"));
        }
        actions.extend([view.action("Run Again", "run", Value::Null), copy(view, "Copy Code", code, "Code copied")]);
        let kind = if failed { "Error" } else { text(result, "type") };
        let first = value.lines().next().unwrap_or_default();
        let title = if first.trim().is_empty() { "(empty)" } else { first };
        let mut row = kit::row("result", title, "", vec![kit::tag(kind, if failed { "red" } else { "blue" })], actions);
        row["props"]["icon"] = json!(if failed { "Warning" } else { "Checkmark" });
        let mut body = kit::fenced(&ui::bounded(value, SHOWN));
        if !logs.is_empty() {
            body += &format!("\n\n**Console**\n\n{}", kit::fenced(&ui::bounded(logs, SHOWN)));
        }
        kit::aside(&mut row, &body, &[("Type", kind.to_owned()), ("Code", code.to_owned())]);
        row
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Evaluate { fast: payload["preferences"]["fastEvaluation"] == true };
    kit::serve(&app, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_the_last_object() {
        let output = |stdout: &str, stderr: &str| tools::Output { ok: true, stdout: stdout.into(), stderr: stderr.into() };
        assert_eq!(answer(&output("noise\n{\"value\":\"1\"}\n", "")).unwrap()["value"], "1");
        assert!(answer(&output("42\n", "out of memory\n")).unwrap_err().ends_with("out of memory"));
    }

    #[test]
    fn the_program_fits_on_one_line() {
        assert!(!PROGRAM.contains("//") && !PROGRAM.contains('\r'), "A comment would hide the rest");
    }
}
