//! The MCP servers in `config.toml`: list, details, form and import.
use super::{
    config::{self, Config, Problem},
    secrets::{self, Vault},
    shown, Places,
};
use crate::shared;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "MCP Servers";

/// Text that goes into a form in place of what is typed there.
struct Fill {
    typed: String,
    text: String,
}

pub async fn act(ctx: &ExtensionContext, payload: &Value, places: &Places, state: &mut Value, (verb, data): (&str, &Value)) -> CoreResult {
    let name = data.as_str().unwrap_or_default();
    match verb {
        "json" => {
            let (text, hidden) = as_json(name, &one(places, name).await?);
            ui::copy_text(ctx, &text, if hidden { "Copied. Keys were left out." } else { "Copied" }).await
        }
        "validate" => {
            let found = config::problems(name, &one(places, name).await?);
            Ok(if found.is_empty() { ui::toast("No validation issues", "", true) } else { ui::toast("Validation issues", &found.join(" "), false) })
        }
        "delete" => {
            let mut config = read(places).await?;
            let detail = format!("The server is removed from {}.{}", shown(&places.config), kept(places));
            if !shared::confirm(ctx, &format!("Delete {}?", shared::line(name)), &detail, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            config.remove(name)?;
            write(config, places).await?;
            Ok(shared::say(draw(places, state, None).await?, "MCP server deleted", true))
        }
        "create-config" => {
            let config = read(places).await?;
            if config.is_new() {
                let detail = format!("An empty configuration for Codex is written to {}.", shown(&places.config));
                if !shared::confirm(ctx, "Create config.toml?", &detail, "Create").await? {
                    return Ok(sdk::unchanged());
                }
                write(config, places).await?;
            }
            Ok(shared::say(draw(places, state, None).await?, "Created config.toml", true))
        }
        "save" => save(ctx, payload, places, state).await,
        "import" => import(ctx, payload, places, state).await,
        "paste" => {
            let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
            let text = reply.as_str().or(reply["text"].as_str()).unwrap_or_default().trim();
            if text.is_empty() {
                return Err("Clipboard is empty".into());
            }
            if text.len() as u64 > super::LIMIT {
                return Err("The text on the clipboard is too long".into());
            }
            let fill = Fill { typed: shared::typed(payload, "json").to_owned(), text: text.to_owned() };
            draw(places, state, Some(fill)).await
        }
        _ => draw(places, state, None).await,
    }
}

/// The configuration to change; an empty one when there is no file yet.
async fn read(places: &Places) -> Result<Config, String> {
    let path = places.config.clone();
    shared::blocking(move || Config::read_or_new(&path)).await
}

async fn write(config: Config, places: &Places) -> Result<(), String> {
    let backup = places.backup;
    shared::blocking(move || config.save(backup)).await
}

async fn one(places: &Places, name: &str) -> Result<Value, String> {
    read(places).await?.server(name).ok_or_else(|| format!("{} is no longer in config.toml", shared::line(name)))
}

fn kept(places: &Places) -> &'static str {
    if places.backup { " The old file is kept as a copy next to it." } else { "" }
}

/// The server as other programs write it, and whether something was left out.
fn as_json(name: &str, server: &Value) -> (String, bool) {
    let (server, vault) = secrets::hidden(server);
    let all = json!({"mcpServers": {name: server}});
    (serde_json::to_string_pretty(&all).unwrap_or_default(), !vault.is_empty())
}

// ---- Form ----

/// What the form shows for a server.
struct Form {
    command: String,
    args: String,
    env: String,
    cwd: String,
    enabled: bool,
}

/// How a server is put into the form. Arguments that do not fit on one line each are shown as JSON.
struct Stored {
    form: Form,
    json: bool,
    vault: Vault,
}

impl Stored {
    fn new(server: &Value, json: bool) -> Self {
        let args = shared::list(&server["args"]);
        let fits = |arg: &Value| arg.as_str().is_some_and(|arg| !arg.is_empty() && arg.trim() == arg && !arg.contains(['\n', '\r']));
        let json = json || !args.iter().all(fits);
        let (hidden, vault) = secrets::hidden(server);
        let args = match shared::list(&hidden["args"]) {
            [] => String::new(),
            args if json => serde_json::to_string_pretty(args).unwrap_or_default(),
            args => args.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
        };
        let env = hidden["env"].as_object().into_iter().flatten();
        let env: Vec<String> = env.map(|(name, value)| format!("{name}={}", value.as_str().map_or(value.to_string(), str::to_owned))).collect();
        let text = |name: &str| ui::text(&hidden, name).to_owned();
        let form = Form { command: text("command"), args, env: env.join("\n"), cwd: text("cwd"), enabled: server["enabled"] != false };
        Self { form, json, vault }
    }

    /// The server with what was changed in the form, and the names of the changed settings.
    /// Everything else stays exactly as it is.
    fn apply(&self, server: &Value, typed: &Form) -> Result<(Value, Vec<&'static str>), String> {
        let mut fields = server.as_object().cloned().unwrap_or_default();
        let mut changed = vec![];
        let mut set = |name: &'static str, value: Option<Value>| {
            changed.push(name);
            match value {
                Some(value) => drop(fields.insert(name.into(), value)),
                None => drop(fields.shift_remove(name)),
            }
        };
        let line = |text: &str| Ok::<_, String>(Some(text.trim()).filter(|text| !text.is_empty()).map(|text| self.vault.restore(text)).transpose()?.map(Value::from));
        if typed.command.trim() != self.form.command.trim() {
            set("command", line(&typed.command)?);
        }
        if typed.args.trim() != self.form.args.trim() {
            let args = args(&typed.args, self.json)?.iter().map(|arg| self.vault.restore(arg)).collect::<Result<Vec<_>, _>>()?;
            set("args", (!args.is_empty()).then(|| json!(args)));
        }
        if typed.env.trim() != self.form.env.trim() {
            let mut env = Map::new();
            for (name, value) in variables(&typed.env)? {
                env.insert(name, json!(self.vault.restore(&value)?));
            }
            set("env", (!env.is_empty()).then_some(Value::Object(env)));
        }
        if typed.cwd.trim() != self.form.cwd.trim() {
            set("cwd", line(&typed.cwd)?);
        }
        if typed.enabled != self.form.enabled {
            set("enabled", Some(json!(typed.enabled)));
        }
        Ok((Value::Object(fields), changed))
    }
}

fn args(text: &str, json: bool) -> Result<Vec<String>, String> {
    if json && !text.trim().is_empty() {
        return serde_json::from_str(text).map_err(|_| "Args must be a JSON array of strings, such as [\"-y\", \"package\"]".into());
    }
    Ok(text.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect())
}

/// `KEY=value` lines. A message names only the line, because the value can be a key.
fn variables(text: &str) -> Result<Vec<(String, String)>, String> {
    let lines = text.lines().enumerate().map(|(at, line)| (at + 1, line.trim())).filter(|(_, line)| !line.is_empty());
    lines
        .map(|(at, line)| match line.split_once('=').map(|(name, value)| (name.trim(), value.trim())) {
            Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), value.to_owned())),
            _ => Err(format!("Line {at} of Env must look like KEY=value")),
        })
        .collect()
}

async fn save(ctx: &ExtensionContext, payload: &Value, places: &Places, state: &mut Value) -> CoreResult {
    let screen = shared::top(state);
    let (mode, old) = (ui::text(&screen, "mode"), ui::text(&screen, "name"));
    let mut config = read(places).await?;
    let known: Vec<String> = config.servers().into_iter().map(|(name, _)| name).collect();
    let server = match mode {
        "create" => json!({}),
        _ => {
            let same = |server: &Value| shared::mark(&server.to_string()) == ui::text(&screen, "mark");
            config.server(old).filter(same).ok_or("This server was changed in config.toml meanwhile. Go back and open it again.")?
        }
    };
    let name = shared::entered(payload, "name");
    if name.is_empty() {
        return Err("Name is required".into());
    }
    if known.iter().any(|known| known.eq_ignore_ascii_case(&name) && !(mode == "edit" && known == old)) {
        return Err("Name already exists".into());
    }
    let text = |id: &str| shared::typed(payload, id).to_owned();
    let typed = Form { command: text("command"), args: text("args"), env: text("env"), cwd: text("cwd"), enabled: payload["formValues"]["enabled"] != false };
    let (mut server, changed) = Stored::new(&server, places.json).apply(&server, &typed)?;
    if mode == "create" {
        server["enabled"] = json!(typed.enabled);
    }
    let problems = config::problems(&name, &server);
    if !problems.is_empty() {
        return Err(problems.join(" "));
    }
    let edit = mode == "edit";
    if edit && changed.is_empty() && name == old {
        shared::pop(state);
        return Ok(shared::say(draw(places, state, None).await?, "Nothing was changed", true));
    }
    let what = match (edit, name == old) {
        (false, _) => "A new server is added to".to_owned(),
        (true, true) => format!("The settings {} are changed in", changed.join(", ")),
        (true, false) if changed.is_empty() => format!("{} is renamed in", shared::line(old)),
        (true, false) => format!("{} is renamed, and the settings {} are changed, in", shared::line(old), changed.join(", ")),
    };
    let copy = if config.is_new() { "" } else { kept(places) };
    let detail = format!("{what} {}.{copy}", shown(&places.config));
    if !shared::confirm(ctx, &format!("Save {name}?"), &detail, "Save").await? {
        return Ok(sdk::unchanged());
    }
    if edit {
        config.change(old, &name, &server)?;
    } else {
        config.put(&name, &server)?;
    }
    write(config, places).await?;
    shared::pop(state);
    Ok(shared::say(draw(places, state, None).await?, "MCP server saved", true))
}

async fn import(ctx: &ExtensionContext, payload: &Value, places: &Places, state: &mut Value) -> CoreResult {
    let text = shared::typed(payload, "json");
    if text.trim().is_empty() {
        return Err("JSON is required".into());
    }
    let found = config::from_text(text)?;
    let many = found.len() > 1;
    let mut problems = vec![];
    for (name, server) in &found {
        let own = config::problems(name, server).into_iter();
        problems.extend(own.map(|problem| if many { format!("{}: {problem}", shared::line(name)) } else { problem }));
    }
    if !problems.is_empty() {
        return Err(shared::clip(&problems.join(" "), 400));
    }
    let mut config = read(places).await?;
    let taken: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).filter(|name| config.server(name).is_some()).collect();
    let names = |names: &[&str]| shared::clip(&names.join(", "), 400);
    let place = format!("{}.{}", shown(&places.config), if config.is_new() { "" } else { kept(places) });
    let all: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
    let (title, detail, button) = match taken.as_slice() {
        [] => (format!("Import {}?", shared::count(found.len(), "MCP server")), format!("{} is added to {place}", names(&all)), "Import"),
        [name] => (format!("Overwrite {name}?"), format!("The settings it has now are replaced in {place}"), "Overwrite"),
        taken => (format!("Overwrite {} servers?", taken.len()), format!("The settings of {} are replaced in {place}", names(taken)), "Overwrite"),
    };
    if !shared::confirm(ctx, &title, &detail, button).await? {
        return Ok(sdk::unchanged());
    }
    for (name, server) in &found {
        config.put(name, server)?;
    }
    write(config, places).await?;
    shared::pop(state);
    let said = if many { format!("Imported {} MCP servers", found.len()) } else { "Imported MCP server".into() };
    Ok(shared::say(draw(places, state, None).await?, &said, true))
}

// ---- Screens ----

async fn draw(places: &Places, state: &mut Value, fill: Option<Fill>) -> CoreResult {
    let screen = shared::top(state);
    if screen["s"] == "import" {
        return Ok(draw_import(state, fill));
    }
    let path = places.config.clone();
    let config = shared::blocking(move || Ok(Config::read(&path))).await?;
    let name = ui::text(&screen, "name");
    Ok(match (ui::text(&screen, "s"), config) {
        ("form", config) => {
            let config = config.ok();
            let known: Vec<String> = config.iter().flat_map(Config::servers).map(|(name, _)| name).collect();
            let server = config.and_then(|config| config.server(name));
            if server.is_none() && screen["mode"] != "create" {
                return Ok(shared::failed(state, TITLE, "The server is no longer in config.toml"));
            }
            draw_form(state, places, &known, &server.unwrap_or_else(|| json!({})))
        }
        ("server", Ok(config)) => match config.server(name) {
            Some(server) => draw_server(state, name, &server),
            None => shared::failed(state, TITLE, "The server is no longer in config.toml"),
        },
        (_, Ok(config)) => draw_servers(state, &config),
        (_, Err(problem)) => draw_problem(state, places, &problem),
    })
}

fn draw_problem(state: &mut Value, places: &Places, problem: &Problem) -> Value {
    let mut view = View::default();
    let (title, text, first) = match problem {
        Problem::Missing => ("config.toml not found", format!("There is no {}. Create it to manage MCP servers.", shown(&places.config)), view.action("Create Config.toml", "create-config", Value::Null)),
        Problem::Invalid(reason) => ("Invalid TOML", reason.clone(), view.action("Open Config.toml", "config", Value::Null)),
        Problem::Unreadable(_) => ("config.toml could not be read", problem.text(), view.action("Open Config.toml", "config", Value::Null)),
    };
    let actions = [first, view.action("Open Doctor", "doctor", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    shared::notice(state, view, title, &text, &actions)
}

fn draw_servers(state: &mut Value, config: &Config) -> Value {
    let mut view = View::default();
    let add = view.action("Add MCP Server", "push", json!({"s": "form", "mode": "create"}));
    let import = view.action("Import from JSON", "push", json!({"s": "import"}));
    let open = view.action("Open Config.toml", "config", Value::Null);
    let doctor = view.action("Open Doctor", "doctor", Value::Null);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let servers = config.servers();
    if servers.is_empty() {
        return shared::notice(state, view, "No MCP servers found", "Add the first server or import it.", &[add, import, open, doctor, refresh]);
    }
    let rows = servers.iter().map(|(name, server)| {
        let (hidden, _) = secrets::hidden(server);
        let first = if hidden["command"].is_string() { &hidden["command"] } else { &hidden["url"] };
        let words: Vec<&str> = std::iter::once(first).chain(shared::list(&hidden["args"])).filter_map(Value::as_str).collect();
        let on = server["enabled"] != false;
        let mut actions = vec![view.action("View Details", "push", json!({"s": "server", "name": name})), view.action("Copy JSON", "json", name.as_str())];
        shared::shortcut(&mut view, &["cmd"], "c");
        actions.push(view.action("Edit", "push", json!({"s": "form", "mode": "edit", "name": name})));
        actions.extend([add.clone(), import.clone()]);
        actions.push(view.action("Duplicate", "push", json!({"s": "form", "mode": "duplicate", "name": name})));
        actions.push(view.action("Delete", "delete", name.as_str()));
        shared::danger(&mut view);
        actions.push(view.action("Validate", "validate", name.as_str()));
        actions.extend([open.clone(), doctor.clone(), refresh.clone()]);
        let note = if on { "Enabled" } else { "Disabled" };
        let mut row = shared::row(name, &shared::line(name), &shared::line(&words.join(" ")), if on { "Checkmark" } else { "XMark" }, &[note.into()], &actions);
        shared::tint(&mut row, if on { "green" } else { "red" });
        row
    });
    let rows = rows.collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search MCP servers", "actionIds": [add, import, open, doctor, refresh]}), rows);
    shared::finish(state, view, TITLE, root)
}

fn draw_server(state: &mut Value, name: &str, server: &Value) -> Value {
    let mut view = View::default();
    let actions = [
        view.action("Copy JSON", "json", name),
        view.action("Edit", "push", json!({"s": "form", "mode": "edit", "name": name})),
        view.action("Open Config.toml", "config", Value::Null),
    ];
    let (text, hidden) = as_json(name, server);
    let note = if hidden { "\n\nKeys and environment values are not shown. They are in config.toml." } else { "" };
    let root = shared::detail(&format!("{}{note}", shared::fence("json", &text)), vec![], &actions);
    shared::finish(state, view, &shared::line(name), root)
}

fn draw_form(state: &mut Value, places: &Places, known: &[String], server: &Value) -> Value {
    let screen = shared::top(state);
    if !screen["mark"].is_string() {
        shared::change_top(state, &json!({"mark": shared::mark(&server.to_string())}));
    }
    let (mode, old) = (ui::text(&screen, "mode"), ui::text(&screen, "name"));
    let name = if mode == "duplicate" { config::copy_name(known, old) } else { old.to_owned() };
    let Stored { form, json, vault } = Stored::new(server, places.json);
    let mut view = View::default();
    let save = view.submit("Save", "save", Value::Null);
    let mut enabled = shared::field("Checkbox", "enabled", "", "", "");
    enabled["props"] = json!({"id": "enabled", "label": "Enabled", "defaultValue": form.enabled});
    let mut fields = vec![
        shared::required(shared::field("TextField", "name", "Name", &name, "playwright")),
        shared::field("TextField", "command", "Command", &form.command, "npx"),
        shared::field("TextArea", "args", "Args", &form.args, if json { "[\"arg1\", \"arg2\"]" } else { "One argument on each line" }),
        shared::field("TextArea", "env", "Env", &form.env, "KEY=value"),
        shared::field("TextField", "cwd", "Cwd", &form.cwd, "/path/to/project"),
        enabled,
    ];
    if server["url"].is_string() {
        fields.insert(1, shared::remark("Address", "This server is reached at an address, so it needs no command. Change the address in config.toml."));
    }
    if json && !places.json {
        fields.push(shared::remark("", "Args is shown as JSON, because one of the arguments is empty or has spaces at its end or more than one line."));
    }
    if !vault.is_empty() {
        fields.push(shared::remark("Hidden Values", "Marks such as ‹hidden 1› stand for stored keys. Leave a mark to keep its value, or type a new value in its place."));
    }
    let title = if mode == "edit" { "Edit MCP Server" } else { "Add MCP Server" };
    shared::finish(state, view, title, shared::form(&[save], fields))
}

fn draw_import(state: &mut Value, fill: Option<Fill>) -> Value {
    let mut view = View::default();
    let actions = [view.submit("Import", "import", Value::Null), view.submit("Paste from Clipboard", "paste", Value::Null)];
    let example = "{\"mcpServers\": {\"playwright\": {\"command\": \"npx\", \"args\": [\"-y\", \"@playwright/mcp\"]}}}";
    let mut field = shared::field("TextArea", "json", "JSON", "", example);
    if let Some(fill) = fill {
        shared::replace_text(&mut field, &fill.typed, &fill.text);
    }
    shared::finish(state, view, "Import MCP Server from JSON", shared::form(&actions, vec![field]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(stored: &Stored) -> Form {
        let form = &stored.form;
        Form { command: form.command.clone(), args: form.args.clone(), env: form.env.clone(), cwd: form.cwd.clone(), enabled: form.enabled }
    }

    #[test]
    fn a_form_changes_only_what_was_typed() {
        let server = json!({"command": "npx", "args": ["-y", "--token", "hunter2"], "env": {"A": "s1", "B": "s2", "PORT": 5}, "startup_timeout_sec": 9});
        let stored = Stored::new(&server, false);
        assert_eq!((stored.form.args.as_str(), stored.form.env.as_str()), ("-y\n--token\n‹hidden 1›", "A=‹hidden 2›\nB=‹hidden 3›\nPORT=‹hidden 4›"));
        assert_eq!(stored.apply(&server, &typed(&stored)).unwrap(), (server.clone(), vec![]));

        let mut form = typed(&stored);
        form.args = "--token\n‹hidden 1›\nновый аргумент".into();
        form.env = "B=‹hidden 3›\nC=a=b".into();
        form.cwd = " /work ".into();
        form.enabled = false;
        let (new, changed) = stored.apply(&server, &form).unwrap();
        assert_eq!(changed, ["args", "env", "cwd", "enabled"]);
        let expected = json!({"command": "npx", "args": ["--token", "hunter2", "новый аргумент"], "env": {"B": "s2", "C": "a=b"}, "startup_timeout_sec": 9, "cwd": "/work", "enabled": false});
        assert_eq!(new, expected);

        form.args = "‹hidden 7›".into();
        assert!(stored.apply(&server, &form).is_err());
        form.args = String::new();
        form.env = "\n\nsecret-line".into();
        let reason = stored.apply(&server, &form).unwrap_err();
        assert!(reason.contains("Line 3") && !reason.contains("secret-line"));
    }

    #[test]
    fn arguments_that_need_it_are_shown_as_json() {
        let server = json!({"command": "sh", "args": ["-c", "a\nb", ""]});
        let stored = Stored::new(&server, false);
        assert!(stored.json);
        let mut form = typed(&stored);
        assert_eq!(stored.apply(&server, &form).unwrap().1, [""; 0]);
        form.args = "[\"x\", \"  y\"]".into();
        assert_eq!(stored.apply(&server, &form).unwrap().0["args"], json!(["x", "  y"]));
        for bad in ["[1]", "x", "{}"] {
            assert!(args(bad, true).is_err(), "{bad}");
        }
        assert_eq!((args(" ", true), args(" a \n\n b c", false)), (Ok(vec![]), Ok(vec!["a".into(), "b c".into()])));
    }

    #[test]
    fn copied_json_has_no_keys() {
        let (text, hidden) = as_json("a", &json!({"command": "x", "env": {"K": "hunter2"}}));
        assert!(hidden && !text.contains("hunter2") && text.contains("\"mcpServers\""));
        assert!(!as_json("a", &json!({"command": "x"})).1);
    }
}
