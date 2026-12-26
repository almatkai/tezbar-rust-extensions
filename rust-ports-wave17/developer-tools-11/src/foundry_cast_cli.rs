//! Foundry Cast: forms for the commands of `cast`, whose result goes to the clipboard.
//!
//! `cast` gets a list of arguments, never a line for a shell, and never a private key.
mod table;
mod wallet;

use crate::kit::{self, line, text, After, App, Errors, Fault, Page, Row, View};
use crate::net::part;
use crate::places;
use crate::process::Job;
use serde_json::{json, Value};
use std::path::PathBuf;
use table::{Entry, Kind, Node, Way, ENTRIES, NEW_WALLET, VANITY, VERIFY};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const NETWORKS: [(&str, &str, &str); 4] = [("1", "Mainnet", "eth"), ("137", "Polygon", "polygon"), ("10", "Optimism", "opt"), ("42161", "Arbitrum", "arb")];
/// Windows starts no program with a longer command line.
const LONGEST: usize = 30_000;

struct Cast;

fn known(name: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|entry| entry.name == name)
}

/// The address of a node. It holds the key, so it is given to `cast` in the environment.
fn node(network: &str, key: &str) -> String {
    let host = NETWORKS.iter().find(|(id, ..)| *id == network).unwrap_or(&NETWORKS[0]).2;
    format!("https://{host}-mainnet.g.alchemy.com/v2/{}", part(key))
}

fn program() -> Result<PathBuf, Fault> {
    let usual = places::home().join(".foundry").join("bin").join(if cfg!(windows) { "cast.exe" } else { "cast" });
    places::find("cast", &[usual]).ok_or_else(|| {
        Fault::titled("cast Not Found", "This extension needs Foundry, with its program cast in the folder .foundry/bin of your home folder. Install Foundry, then try again.")
            .with("Open Foundry Installation", "open", "https://book.getfoundry.sh/getting-started/installation")
    })
}

/// Splits like a shell does, but nothing in the text means anything beyond that.
fn words(raw: &str) -> Result<Vec<String>, String> {
    let (mut all, mut word, mut quote) = (vec![], None::<String>, None);
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => all.extend(word.take()),
            (None | Some('"'), '\\') if chars.peek().is_some_and(|c| matches!(c, '"' | '\'' | '\\' | ' ')) => word.get_or_insert_default().extend(chars.next()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    all.extend(word);
    if quote.is_some() { Err("A quote is not closed".into()) } else { Ok(all) }
}

/// The value of a field, or nothing when it was left empty.
fn value<'a>(payload: &'a Value, field: &table::Field) -> Option<&'a str> {
    let raw = text(&payload["formValues"], field.id);
    let raw = if matches!(field.kind, Kind::Exact | Kind::Area) { raw } else { raw.trim() };
    Some(raw).filter(|raw| !raw.is_empty())
}

/// The arguments for `cast`: the command, its flags, and after a `--` the plain values, so that no
/// value can become a flag.
fn arguments(entry: &Entry, payload: &Value) -> Result<Vec<String>, Errors> {
    let Way::Cast(command) = entry.way else { return Ok(vec![]) };
    let (mut args, mut plain, mut errors): (Vec<String>, Vec<String>, Errors) = (command.iter().map(|word| (*word).to_owned()).collect(), vec![], vec![]);
    for field in entry.fields {
        if field.kind == Kind::Tick {
            args.extend(kit::ticked(payload, field.id).then(|| field.flag.to_owned()));
            continue;
        }
        let Some(value) = value(payload, field) else { continue };
        if value.contains('\0') {
            errors.push((field.id.into(), "This holds a character that cannot be passed on".into()));
        } else if field.kind == Kind::Words {
            match words(value) {
                Ok(words) => plain.extend(words),
                Err(error) => errors.push((field.id.into(), error)),
            }
        } else if field.flag.is_empty() {
            plain.push(value.to_owned());
        } else {
            args.push(format!("{}={value}", field.flag));
        }
    }
    if !plain.is_empty() {
        args.push("--".into());
        args.append(&mut plain);
    }
    if let Some(field) = entry.fields.first().filter(|_| args.iter().map(String::len).sum::<usize>() > LONGEST) {
        errors.push((field.id.into(), "This is too long for one call of cast".into()));
    }
    if errors.is_empty() { Ok(args) } else { Err(errors) }
}

/// The output without what `cast` says around it.
fn cleaned(entry: &Entry, output: &str) -> String {
    let lines = output.lines().filter(|line| !(entry.name == VANITY && line.starts_with("Starting to generate")));
    let output = lines.collect::<Vec<_>>().join("\n");
    output.trim().trim_start_matches("Computed Address: ").to_owned()
}

fn seconds(entry: &Entry) -> u64 {
    match entry.name {
        VANITY | "Create2" => 240,
        _ => 60,
    }
}

async fn cast(entry: &Entry, args: &[String], payload: &Value) -> Result<String, Fault> {
    let mut job = Job::new(&program()?, args, &places::home()).seconds(seconds(entry));
    let mut key = String::new();
    if entry.node != Node::None {
        key = kit::token(payload, "AlchemyAPIKey", "Alchemy API Key", "Make a key in the Alchemy dashboard and enter it in the extension settings.")?;
        let network = if entry.node == Node::Chosen { kit::entry(payload, "network") } else { "1" };
        job = job.set("ETH_RPC_URL", node(network, &key));
    }
    let output = job.run().await?;
    if !output.success {
        // A failed call names the address of the node.
        let mut reason = output.reason();
        for secret in [&key, &part(&key)] {
            if !secret.is_empty() {
                reason = reason.replace(secret.as_str(), "•••");
            }
        }
        return Err(Fault::titled(if entry.name == VERIFY { "Not Verified" } else { "cast Failed" }, reason));
    }
    let output = cleaned(entry, &output.stdout());
    if output.is_empty() { Err(Fault::titled("cast Failed", "It gave no result.")) } else { Ok(output) }
}

fn overview(screen: &Value, view: &mut View) -> Page {
    let query = text(screen, "query");
    let fitting = ENTRIES.iter().filter(|entry| kit::fits(query, &format!("{} {} {}", entry.group, entry.name, entry.about)));
    let rows = fitting.map(|entry| {
        let main = if entry.name == NEW_WALLET { view.action("Create and Copy", "new", Value::Null) } else { view.action("Open Command", "push", json!({"view": "form", "name": entry.name})) };
        let actions = vec![main, view.action("View Docs", "open", docs(entry))];
        (entry.group.to_owned(), Row { id: entry.name, title: entry.name, subtitle: entry.about, actions, ..Row::default() }.build())
    });
    let children = kit::rows_or(kit::sections(rows), "No Commands", "No command matches.", &[]);
    Page::new("Foundry Cast", kit::list(children, kit::searched("Search commands", screen, false)))
}

fn docs(entry: &Entry) -> String {
    format!("https://book.getfoundry.sh/reference/cast/{}", entry.doc)
}

fn form(entry: &Entry, screen: &Value, view: &mut View) -> Page {
    let build = |field: &table::Field| {
        let (kind, default, extra) = match field.kind {
            Kind::Tick => ("Checkbox", json!(false), json!({"label": field.title})),
            Kind::Area => ("TextArea", json!(""), json!({"placeholder": field.hint})),
            Kind::Secret => ("PasswordField", json!(""), json!({"placeholder": field.hint})),
            _ => ("TextField", json!(""), json!({"placeholder": field.hint})),
        };
        kit::field(kind, field.id, if field.kind == Kind::Tick { "" } else { field.title }, screen, default, extra)
    };
    let mut fields: Vec<Value> = entry.fields.iter().map(build).collect();
    if entry.node == Node::Chosen {
        let networks: Vec<Value> = NETWORKS.iter().map(|(id, title, _)| json!([id, title])).collect();
        fields.push(kit::field("Dropdown", "network", "Network", screen, json!("1"), json!({"options": networks})));
    }
    let mut about = vec![format!("{}.", entry.about)];
    about.extend(entry.fields.iter().filter(|field| !field.about.is_empty()).map(|field| format!("{}{}: {}", field.title, if field.needed { "" } else { " (optional)" }, field.about)));
    fields.push(kit::describe("", &about.join("\n")));
    let mut actions = vec![view.submit("Run", "run", Value::Null), view.action("View Docs", "open", docs(entry))];
    let result = text(screen, "result");
    if !result.is_empty() {
        fields.push(kit::describe("Result", &kit::plain(result, 4000)));
        actions.push(kit::copy(view, &format!("Copy {} to Clipboard", entry.thing), result, "Copied to clipboard"));
    }
    Page::new(entry.name, kit::form(fields, actions))
}

async fn sign(ctx: &ExtensionContext, screen: &mut Value, payload: &Value) -> Result<Option<String>, Fault> {
    let message = text(&payload["formValues"], "message");
    let key = match wallet::key(text(&payload["formValues"], "privateKey")) {
        Ok(key) => key,
        Err(error) => return kit::check(screen, vec![("privateKey".into(), error)]).map(|()| None),
    };
    let signature = match wallet::sign(&key, message) {
        Ok(signature) => signature,
        Err(error) => return kit::check(screen, vec![("message".into(), error)]).map(|()| None),
    };
    let question = format!("A signature can give others rights in your name. Sign only what you understand.\n\nWallet: {}\n\n{}", wallet::address(&key), kit::plain(message, 1000));
    Ok(kit::confirm(ctx, "Sign this message?", &question, "Sign").await?.then_some(signature))
}

async fn run(ctx: &ExtensionContext, entry: &Entry, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload, &["privateKey"]);
    screen["result"] = Value::Null;
    let missing = entry.fields.iter().filter(|field| field.needed && value(payload, field).is_none());
    kit::check(screen, missing.map(|field| (field.id.to_owned(), format!("Fill in: {}", field.title))).collect())?;
    let result = match entry.way {
        Way::Address => match wallet::key(text(&payload["formValues"], "privateKey")) {
            Ok(key) => wallet::address(&key),
            Err(error) => return kit::check(screen, vec![("privateKey".into(), error)]).map(|()| After::Redraw),
        },
        Way::Sign => match sign(ctx, screen, payload).await? {
            Some(signature) => signature,
            None => return Ok(After::Redraw),
        },
        Way::Cast(_) => {
            let args = match arguments(entry, payload) {
                Ok(args) => args,
                Err(errors) => return kit::check(screen, errors).map(|()| After::Redraw),
            };
            let question = "The search can take minutes and uses most of the processor. It is stopped after four minutes, or when this window closes.";
            if entry.name == VANITY && !kit::confirm(ctx, "Search for a wallet?", question, "Search").await? {
                return Ok(After::Redraw);
            }
            cast(entry, &args, payload).await?
        }
    };
    kit::keep(ctx, &result).await?;
    if entry.name == VANITY {
        return kit::said("Wallet Copied", "Its private key is in the clipboard. Keep it in a safe place.");
    }
    if entry.name == VERIFY {
        screen["result"] = json!(result);
        return kit::said("Signature is valid!", line(&result));
    }
    // A very long one is only copied.
    if result.len() < 200_000 {
        screen["result"] = json!(result);
    }
    kit::said("Copied to Clipboard", format!("The {} is in the clipboard.", entry.thing))
}

impl App for Cast {
    fn home(&self, _: &Value) -> Value {
        json!({"view": "overview", "local": true})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let uses = known(text(screen, "name")).is_some_and(|entry| matches!(entry.way, Way::Cast(_)));
        if uses { program().map(drop) } else { Ok(()) }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match known(text(screen, "name")) {
            Some(entry) => form(entry, screen, view),
            None => overview(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match (verb, known(text(screen, "name"))) {
            ("run", Some(entry)) => run(ctx, entry, payload, screen).await,
            ("new", _) => {
                let entry = known(NEW_WALLET).ok_or_else(Fault::unknown)?;
                let made = cast(entry, &arguments(entry, payload).unwrap_or_default(), payload).await?;
                kit::keep(ctx, &made).await?;
                kit::said("Wallet Copied", "Its private key is in the clipboard. Keep it in a safe place.")
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Cast, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(name: &str, values: Value) -> Result<Vec<String>, Errors> {
        arguments(known(name).unwrap(), &json!({"formValues": values}))
    }

    #[test]
    fn values_never_become_flags() {
        assert_eq!(args("Balance", json!({"address": " --rpc-url=x "})).unwrap(), ["balance", "--ether", "--", "--rpc-url=x"]);
        assert_eq!(args("Block Info", json!({"blockNumber": "", "json": true})).unwrap(), ["block", "--json"]);
        assert_eq!(args("Compute Address", json!({"address": "0x1", "nonce": "-1"})).unwrap(), ["compute-address", "--nonce=-1", "--", "0x1"]);
        assert_eq!(args("Keccak", json!({"value": " a; rm "})).unwrap(), ["keccak", "--", " a; rm "]);
        assert_eq!(args("ABI Encode Calldata", json!({"sig": "f(string,uint256)", "args": "'a b' 410"})).unwrap(), ["calldata", "--", "f(string,uint256)", "a b", "410"]);
        assert!(args("ABI Encode Calldata", json!({"sig": "f()", "args": "'a"})).is_err());
        assert!(args("Keccak", json!({"value": "a".repeat(LONGEST)})).is_err());
        assert!(args("Keccak", json!({"value": "a\0"})).is_err());
    }

    #[test]
    fn words_are_split_like_in_a_shell() {
        assert_eq!(words(r#"0x1  "a b"c '' \" "x\"y" '\' \n"#).unwrap(), ["0x1", "a bc", "", "\"", "x\"y", "\\", "\\n"]);
        assert_eq!(words("  ").unwrap(), Vec::<String>::new());
        assert!(words("\"a").is_err());
    }

    #[test]
    fn every_command_has_its_own_name_and_the_right_network() {
        let mut names: Vec<&str> = ENTRIES.iter().map(|entry| entry.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ENTRIES.len());
        assert_eq!(node("10", "k/1"), "https://opt-mainnet.g.alchemy.com/v2/k%2F1");
        assert_eq!(node("?", "k"), "https://eth-mainnet.g.alchemy.com/v2/k");
    }

    #[test]
    fn only_the_result_is_kept() {
        assert_eq!(cleaned(known("Compute Address").unwrap(), "Computed Address: 0xAB\n"), "0xAB");
        assert_eq!(cleaned(known(VANITY).unwrap(), "Starting to generate vanity address...\nSuccessfully found\nAddress: 0x1\n"), "Successfully found\nAddress: 0x1");
    }
}
