//! Tools for people who build on Starknet. Transactions are only written down here: this program
//! never signs or sends one and never asks for a key.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;

mod contract;
mod literal;
mod numbers;
mod pages;
mod tools;

use contract::Types;

const SERVICE: &str = "The Starknet node";
const BOOK: &str = "https://raw.githubusercontent.com/cairo-book/cairo-book/main/";
const ECOSYSTEM: &str = "https://raw.githubusercontent.com/419Labs/starknet-ecosystem.com/main/";
const NETWORKS: [(&str, &str); 2] = [("SN_MAIN", "https://starknet-rpc.publicnode.com"), ("SN_SEPOLIA", "https://starknet-sepolia-rpc.publicnode.com")];
/// The contract and the network entered last.
const STORE: &str = "builder";
const PAGE: usize = 100;

struct Charged;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Charged, ctx, command, op, payload, state).await
}

/// Sends one request, or a list of them, to a public node.
async fn ask(network: &str, body: Value) -> Result<Value, Fault> {
    let url = NETWORKS.iter().find(|(id, _)| *id == network).map(|(_, url)| *url).ok_or("Choose a network")?;
    let reply = kit::read(|| web::Request::post(url, body.clone()).limit(24 * 1024 * 1024).timeout(40)).await?;
    kit::judge(&reply, SERVICE)
}

fn question(id: usize, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": format!("starknet_{method}"), "params": params})
}

/// The result of an answer, or the words of the node.
fn result(mut answer: Value) -> Result<Value, Fault> {
    let error = &answer["error"];
    if error.is_object() {
        let more = &error["data"];
        let more = if more["revert_error"].is_string() { text(more, "revert_error") } else { more.as_str().unwrap_or_default() };
        let message = format!("{}. {}", ui::clean_line(text(error, "message"), 300), ui::clean_line(more, 500));
        return Err(Fault::titled("The Network Refused This", message.trim()));
    }
    match answer.get_mut("result").map(Value::take) {
        Some(result) if !result.is_null() => Ok(result),
        _ => Err(kit::unreadable(SERVICE)),
    }
}

async fn node(network: &str, method: &str, params: Value) -> Result<Value, Fault> {
    result(ask(network, question(1, method, params)).await?)
}

/// Runs a reading function. Nothing on the network changes.
async fn call(network: &str, address: &str, entrypoint: &str, calldata: &[String]) -> Result<Vec<BigUint>, Fault> {
    let request = json!({"contract_address": address, "entry_point_selector": numbers::hex(&numbers::selector(entrypoint)), "calldata": calldata});
    let felts = node(network, "call", json!([request, "latest"])).await?;
    felts.as_array().and_then(|felts| felts.iter().map(|felt| numbers::parse(felt.as_str()?)).collect()).ok_or_else(|| kit::unreadable(SERVICE))
}

async fn abi_of(network: &str, method: &str, id: &str) -> Result<Value, Fault> {
    let class = node(network, method, json!(["latest", id])).await?;
    contract::compact(&class["abi"]).ok_or_else(|| Fault::titled("No Description", "This contract does not say which functions it has."))
}

/// The class a proxy hands its calls to. The names and places are those the original looks at.
async fn behind(network: &str, address: &str, own: &Value) -> Result<Option<Value>, Fault> {
    let reads = |name: &str| kit::array(&own["functions"]).iter().any(|function| function["name"] == name && function["read"] == true);
    for (name, method) in [("implementation", "getClassAt"), ("get_implementation_hash", "getClass"), ("getImplementationHash", "getClass"), ("get_implementation", "getClass")] {
        if reads(name) {
            let found = call(network, address, name, &[]).await?;
            let found = found.first().ok_or_else(|| kit::unreadable(SERVICE))?;
            return abi_of(network, method, &numbers::hex(found)).await.map(Some);
        }
    }
    for (name, method) in [("Proxy_implementation_address", "getClassAt"), ("Proxy_implementation_hash", "getClass")] {
        let found = node(network, "getStorageAt", json!([address, numbers::hex(&numbers::selector(name)), "latest"])).await?;
        if let Some(found) = found.as_str().and_then(numbers::parse).filter(|found| *found != BigUint::ZERO) {
            return abi_of(network, method, &numbers::hex(&found)).await.map(Some);
        }
    }
    Ok(None)
}

async fn page(url: &str, service: &str) -> Result<String, Fault> {
    kit::body(&kit::read(|| web::Request::get(url)).await?, service)
}

/// A chapter with the code it shows, which the book keeps in files of their own.
async fn chapter(file: &str) -> Result<String, Fault> {
    let source = page(&format!("{BOOK}src/{file}"), "The Cairo Book").await?;
    let base = url::Url::parse(&format!("{BOOK}src/{file}")).map_err(|_| "This chapter has no address")?;
    let mut tasks = JoinSet::new();
    for name in pages::listings(&source) {
        // A page cannot make this program read from another place.
        if let Some(url) = base.join(&name).ok().map(String::from).filter(|url| url.starts_with(BOOK)) {
            tasks.spawn(async move { (name, page(&url, "The Cairo Book").await.ok()) });
        }
    }
    let mut files = HashMap::new();
    while let Some(done) = tasks.join_next().await {
        if let Ok((name, Some(code))) = done {
            files.insert(name, code);
        }
    }
    Ok(pages::chapter(&source, &files))
}

async fn stats() -> Result<Value, Fault> {
    let newest = node("SN_MAIN", "getBlockWithReceipts", json!(["latest"])).await?;
    let number = newest["block_number"].as_u64().ok_or_else(|| kit::unreadable(SERVICE))?;
    let earlier: Vec<Value> = (number.saturating_sub(10)..number).zip(1..).map(|(block, id)| question(id, "getBlockWithReceipts", json!([{"block_number": block}]))).collect();
    let mut blocks = vec![newest];
    if !earlier.is_empty() {
        let Value::Array(answers) = ask("SN_MAIN", earlier.into()).await? else { return Err(kit::unreadable(SERVICE)) };
        for answer in answers {
            blocks.push(result(answer)?);
        }
    }
    let rows = pages::stats(&blocks).ok_or_else(|| kit::unreadable(SERVICE))?;
    Ok(rows.into_iter().map(|(title, value)| json!([title, value])).collect())
}

fn converter(screen: &Value, view: &mut View) -> (String, Value) {
    let rows = numbers::convert(text(screen, "typed"));
    let children = if rows.is_empty() {
        vec![kit::nothing(screen, "Type a Value", "A text, a number or a hexadecimal number: hello, 448378203247 or 0x68656c6c6f", &[])]
    } else {
        let row = |(title, value): &(&str, String)| {
            let actions = vec![kit::copy(view, &format!("Copy {title}"), value, "Copied")];
            Row { id: title, title, subtitle: &kit::cut(value, 200), actions, ..Row::default() }.build()
        };
        rows.iter().map(row).collect()
    };
    ("Starknet Converter".into(), kit::collection(screen, children, kit::props(screen, "hello, 0x68656c6c6f, 448378203247", false)))
}

fn book(screen: &Value, view: &mut View) -> (String, Value) {
    let query = text(screen, "query");
    let found = kit::array(&screen["chapters"]).iter().filter(|chapter| kit::matches(query, &kit::show(&chapter[0])));
    let mut children = vec![];
    for chapter in found {
        let (title, file) = (kit::show(&chapter[0]), kit::show(&chapter[1]));
        let actions = vec![view.action("Read Chapter", "push", json!({"kind": "chapter", "title": title, "file": file})), view.action("Open in Browser", "open", online(&file)), kit::refresh(view)];
        children.push(Row { id: &file, title: &title, icon: kit::icon("document", "secondarytext"), actions, ..Row::default() }.build());
    }
    if children.is_empty() {
        let refresh = kit::refresh(view);
        children.push(kit::nothing(screen, "No Chapters", "No chapter of the Cairo Book has this title.", &[refresh]));
    }
    ("Cairo Book".into(), kit::collection(screen, children, kit::props(screen, "Search chapters", false)))
}

fn online(file: &str) -> String {
    format!("https://www.starknet.io/cairo-book/{}.html", file.trim_end_matches(".md"))
}

fn ecosystem(screen: &Value, view: &mut View) -> (String, Value) {
    let query = text(screen, "query");
    let hay = |project: &Value| format!("{} {}", text(project, "name"), kit::array(&project["tags"]).iter().map(kit::show).collect::<Vec<_>>().join(" "));
    let found: Vec<&Value> = kit::array(&screen["projects"]).iter().filter(|project| kit::matches(query, &hay(project))).collect();
    let limit = kit::shown(screen, PAGE);
    let row = |project: &&Value| {
        let project = *project;
        let (id, name, image) = (text(project, "id"), text(project, "name"), text(project, "image"));
        let home = web::safe_link(text(project, "website")).unwrap_or_else(|| format!("https://www.starknet-ecosystem.com/projects/{}", sdk::encode_component(id)));
        let actions = vec![view.action("Open in Browser", "open", home), kit::refresh(view)];
        let icon = match image {
            "" => kit::icon("globe", "secondarytext"),
            image => json!({"source": format!("{ECOSYSTEM}public/logos/{}", sdk::encode_component(image)), "mask": "circle"}),
        };
        let yes = |name| (if project[name] == true { "Yes" } else { "No" }).to_owned();
        let link = |title, name| Fact::Link(title, text(project, name).into(), text(project, name).into());
        let facts = vec![
            Fact::Label("Mainnet live", yes("main")),
            Fact::Label("Testnet live", yes("test")),
            Fact::Tags("Tags", kit::array(&project["tags"]).iter().map(kit::show).collect()),
            Fact::Line,
            link("Website", "website"),
            link("X", "twitter"),
            link("Telegram", "telegram"),
            link("Discord", "discord"),
        ];
        let mut item = Row { id, title: name, icon, actions, ..Row::default() }.build();
        let about = format!("## {}\n\n{}", ui::escape_markdown(&ui::clean_line(name, 200)), ui::escape_markdown(&ui::bounded(text(project, "description"), 5000)));
        kit::aside(&mut item, &about, facts);
        item
    };
    let children: Vec<Value> = if found.is_empty() {
        let refresh = kit::refresh(view);
        vec![kit::nothing(screen, "No Projects", "No project of the Starknet ecosystem matches this search.", &[refresh])]
    } else {
        found.iter().take(limit).map(row).collect()
    };
    let props = kit::also(kit::props(screen, "Search projects and tags", found.len() > limit), "isShowingDetail", !found.is_empty());
    ("Starknet Ecosystem".into(), kit::collection(screen, children, props))
}

fn figures(screen: &Value, view: &mut View) -> (String, Value) {
    let query = text(screen, "query");
    let mut children = vec![];
    for row in kit::array(&screen["stats"]).iter().filter(|row| kit::matches(query, &kit::show(&row[0]))) {
        let (title, value) = (kit::show(&row[0]), kit::show(&row[1]));
        let actions = vec![view.action("Open Starkscan", "open", "https://starkscan.co/"), kit::copy(view, "Copy Value", &value, "Copied"), kit::refresh(view)];
        children.push(Row { id: &title, title: &title, extras: vec![value], actions, ..Row::default() }.build());
    }
    let children = if children.is_empty() { vec![kit::nothing(screen, "Nothing Found", "No figure has this name.", &[])] } else { vec![ui::section("The newest blocks of Starknet", children)] };
    ("Starknet Stats".into(), kit::collection(screen, children, kit::props(screen, "Search figures", false)))
}

fn utilities(screen: &Value, view: &mut View) -> (String, Value) {
    let query = text(screen, "query");
    let mut children: Vec<Value> = vec![];
    for section in ["Hash", "Stark", "U256", "Constants"] {
        let mut rows = vec![];
        for tool in tools::TOOLS.iter().filter(|tool| tool.section == section && kit::matches(query, tool.title)) {
            let actions = vec![view.action("Open Command", "push", json!({"kind": "tool", "id": tool.id}))];
            rows.push(Row { id: tool.id, title: tool.title, icon: kit::icon("terminal", "secondarytext"), actions, ..Row::default() }.build());
        }
        if !rows.is_empty() {
            children.push(ui::section(section, rows));
        }
    }
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Tools", "No tool has this name.", &[]));
    }
    ("Starknet Utils".into(), kit::collection(screen, children, kit::props(screen, "Search tools", false)))
}

fn tool_of(screen: &Value) -> &'static tools::Tool {
    tools::TOOLS.iter().find(|tool| screen["id"] == tool.id).unwrap_or(&tools::TOOLS[0])
}

fn tool(screen: &Value, view: &mut View) -> (String, Value) {
    let tool = tool_of(screen);
    let answer = text(screen, "answer");
    let decimal = numbers::parse(answer).map(|number| number.to_string());
    let mut actions = vec![];
    if !tool.inputs.is_empty() {
        actions.push(view.submit("Calculate", "calculate", Value::Null));
    }
    if !answer.is_empty() {
        actions.push(kit::copy(view, "Copy Output", answer, "Copied"));
    }
    if let Some(decimal) = &decimal {
        actions.push(kit::copy(view, "Copy as Decimal", decimal, "Copied"));
    }
    if tool.inputs.is_empty() {
        if tool.id == "random" {
            actions.push(view.action("Generate Another", "refresh", Value::Null));
        }
        let shown = decimal.map_or_else(|| pretty(answer), |decimal| format!("{answer}\n{decimal}"));
        return (tool.title.into(), ui::node("Detail", json!({"markdown": kit::code_block(&shown), "actionIds": actions}), vec![]));
    }
    let mut fields = tools::fields(tool, screen);
    if !answer.is_empty() {
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(kit::describe("Output", answer));
        fields.extend(decimal.map(|decimal| kit::describe("Decimal", &decimal)));
    }
    (tool.title.into(), kit::form(fields, actions))
}

fn pretty(raw: &str) -> String {
    serde_json::from_str::<Value>(raw).ok().and_then(|value| serde_json::to_string_pretty(&value).ok()).unwrap_or_else(|| raw.into())
}

fn builder(screen: &Value, view: &mut View) -> (String, Value) {
    let actions = vec![view.submit("Show Functions", "contract", Value::Null)];
    let hint = json!({"placeholder": "0x49d36570d4e46f48e99674bd3fcc84644ddd6b96f7c741b1562b82f9e004dc7", "required": true});
    let networks = json!({"options": NETWORKS.map(|(id, _)| [id, id])});
    let known = NETWORKS.iter().map(|(id, _)| *id).find(|id| screen["network"] == *id).unwrap_or(NETWORKS[0].0);
    let fields = vec![
        kit::field("TextField", "contractAddress", "Contract Address", screen, json!(text(screen, "address")), hint),
        kit::field("Dropdown", "network", "Network", screen, json!(known), networks),
        kit::field("Checkbox", "implementationContract", "", screen, json!(screen["implementation"] == true), json!({"label": "Automatically fetch implementation contract"})),
        kit::describe("", "Functions that read are called. For functions that write, the transaction is only prepared: it is neither signed nor sent."),
    ];
    ("Transaction Builder".into(), kit::form(fields, actions))
}

fn signature(function: &Value) -> String {
    let brief = |kind: &str| kind.rsplit("::").next().unwrap_or(kind).trim_end_matches('>').to_owned();
    let all: Vec<String> = contract::inputs(function).iter().map(|input| format!("{}: {}", text(input, "name"), brief(text(input, "type")))).collect();
    kit::cut(&all.join(", "), 120)
}

fn functions(screen: &Value, view: &mut View) -> (String, Value) {
    let query = text(screen, "query");
    let all = kit::array(&screen["abi"]["functions"]);
    let found: Vec<(usize, &Value)> = all.iter().enumerate().filter(|(_, function)| kit::matches(query, text(function, "name"))).collect();
    let limit = kit::shown(screen, PAGE);
    let mut children = vec![];
    for (section, reads) in [("Write", false), ("Read", true)] {
        let mut rows = vec![];
        for (index, function) in found.iter().filter(|(_, function)| (function["read"] == true) == reads).take(limit) {
            let actions = vec![view.action("Fill In Values", "function", *index), kit::copy(view, "Copy Name", text(function, "name"), "Copied"), kit::refresh(view)];
            let icon = if reads { kit::icon("document", "green") } else { kit::icon("code", "orange") };
            rows.push(Row { id: &index.to_string(), title: text(function, "name"), subtitle: &signature(function), icon, actions, ..Row::default() }.build());
        }
        if !rows.is_empty() {
            children.push(ui::section(section, rows));
        }
    }
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Functions", "This contract has no function with such a name.", &[]));
    }
    ("Functions".into(), kit::collection(screen, children, kit::props(screen, "Search functions", found.len() > limit)))
}

fn values(screen: &Value, view: &mut View) -> (String, Value) {
    let function = &screen["function"];
    let reads = function["read"] == true;
    let actions = vec![view.submit(if reads { "Call Contract" } else { "Build Transaction" }, "call", Value::Null)];
    let field = |(index, input): (usize, &&Value)| {
        let kind = ui::clean_line(text(input, "type"), 200);
        let widget = if contract::is_simple(&kind) { "TextField" } else { "TextArea" };
        kit::field(widget, &format!("argument_{index}"), &ui::clean_line(text(input, "name"), 100), screen, json!(""), json!({"placeholder": kind, "info": kind, "required": true}))
    };
    let mut fields: Vec<Value> = contract::inputs(function).iter().enumerate().map(field).collect();
    if fields.is_empty() {
        fields.push(kit::describe("", "This function needs no values."));
    }
    (ui::clean_line(text(function, "name"), 100), kit::form(fields, actions))
}

fn outcome(screen: &Value, view: &mut View) -> (String, Value) {
    let copies = kit::array(&screen["copies"]).iter();
    let actions: Vec<String> = copies.map(|copy| kit::copy(view, &kit::show(&copy[0]), copy[1].as_str().unwrap_or_default(), "Copied")).collect();
    let markdown = format!("{}\n\n{}", kit::code_block(text(screen, "text")), text(screen, "note"));
    (text(screen, "title").into(), ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

/// Reads with a function, or writes down what a wallet would have to send.
async fn invoke(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let field = |index: usize| format!("argument_{index}");
    let function = screen["function"].clone();
    let name = text(&function, "name");
    let given = |index: usize| ui::bounded(text(&payload["formValues"], &field(index)), 1_000_000);
    let calldata = match Types::new(&screen["abi"]).calldata(&function, given) {
        Ok(felts) => felts,
        Err(errors) => {
            let errors: Vec<(String, String)> = errors.into_iter().map(|(index, error)| (field(index), error)).collect();
            return Err(kit::invalid(screen, payload, &errors));
        }
    };
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = Value::Null;
    let address = text(screen, "address");
    if function["read"] != true {
        let calldata: Vec<String> = calldata.iter().map(|felt| felt.to_biguint().to_string()).collect();
        let transaction = json!({"contractAddress": address, "entrypoint": name, "calldata": calldata});
        let shown = serde_json::to_string_pretty(&transaction).unwrap_or_default();
        return Ok(After::Push(json!({
            "kind": "outcome", "title": "Transaction", "text": shown,
            "note": "This transaction was not signed or sent. Copy it into your wallet, account library or multicall tool.",
            "copies": [["Copy Transaction", transaction.to_string()], ["Copy Calldata", json!(calldata).to_string()]],
        })));
    }
    let calldata: Vec<String> = calldata.iter().map(|felt| numbers::hex(&felt.to_biguint())).collect();
    let felts = call(text(screen, "network"), address, name, &calldata).await?;
    let answer = Types::new(&screen["abi"]).answer(&function, &felts)?;
    let title = ui::clean_line(name, 100);
    let Some(number) = answer.as_str().and_then(numbers::parse) else {
        let shown = answer.as_str().map_or_else(|| serde_json::to_string_pretty(&answer).unwrap_or_default(), str::to_owned);
        return Ok(After::Push(json!({"kind": "outcome", "title": title, "text": shown, "copies": [["Copy Output", shown]]})));
    };
    let (hex, felt) = (numbers::hex(&number), number.to_string());
    let string = numbers::decode(&hex);
    let shown = format!("Hex     {hex}\nString  {}\nFelt    {felt}", ui::clean_line(&string, 400));
    Ok(After::Push(json!({"kind": "outcome", "title": title, "text": shown, "copies": [["Copy Hex", hex], ["Copy String", string], ["Copy Felt", felt]]})))
}

impl App for Charged {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        let kind = match command {
            "starknetConverterCommand" => "converter",
            "cairoBookCommand" => "book",
            "starknetEcosystemSearchCommand" => "ecosystem",
            "starknetStatsCommand" => "stats",
            "starknetUtilsCommand" => "utilities",
            "starknetTransactionBuilderCommand" => return json!({"kind": "builder"}),
            _ => return json!({"kind": "chads"}),
        };
        json!({"kind": kind, "search": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        match kind.as_str() {
            "book" => {
                let chapters = pages::chapters(&page(&format!("{BOOK}src/SUMMARY.md"), "The Cairo Book").await?);
                if chapters.is_empty() {
                    return Err(kit::unreadable("The Cairo Book"));
                }
                screen["chapters"] = chapters.into();
            }
            "chapter" => screen["markdown"] = json!(chapter(text(screen, "file")).await?),
            "ecosystem" => {
                let source = page(&format!("{ECOSYSTEM}data/ecosystem.ts"), "The Starknet ecosystem list").await?;
                screen["projects"] = pages::projects(&source).ok_or_else(|| kit::unreadable("The Starknet ecosystem list"))?.into();
            }
            "stats" => screen["stats"] = stats().await?,
            "chads" => {
                return Err(Fault::titled(
                    "This List Is Gone",
                    "The names came from api.getcharged.dev, the server of the original extension. Its domain no longer exists, and there is no other source for the list.",
                ));
            }
            "tool" if tool_of(screen).inputs.is_empty() => screen["answer"] = json!(tools::run(tool_of(screen).id, &Value::Null).map_err(first)?),
            "builder" => {
                let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
                for name in ["address", "network", "implementation"] {
                    screen[name] = saved[name].clone();
                }
            }
            "functions" => {
                let (network, address) = (text(screen, "network").to_owned(), text(screen, "address").to_owned());
                let own = abi_of(&network, "getClassAt", &address).await?;
                let inner = if screen["implementation"] == true { behind(&network, &address, &own).await? } else { None };
                screen["abi"] = inner.unwrap_or(own);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _payload: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "converter" => converter(screen, view),
            "book" => book(screen, view),
            "chapter" => {
                let actions = vec![view.action("Open in Browser", "open", online(text(screen, "file"))), kit::refresh(view)];
                (text(screen, "title").into(), ui::node("Detail", json!({"markdown": ui::bounded(text(screen, "markdown"), 400_000), "actionIds": actions}), vec![]))
            }
            "ecosystem" => ecosystem(screen, view),
            "stats" => figures(screen, view),
            "utilities" => utilities(screen, view),
            "tool" => tool(screen, view),
            "functions" => functions(screen, view),
            "values" => values(screen, view),
            "outcome" => outcome(screen, view),
            _ => builder(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "calculate" => {
                screen["answer"] = Value::Null;
                let (id, values) = (tool_of(screen).id, payload["formValues"].clone());
                match kit::blocking(move || tools::run(id, &values)).await? {
                    Ok(answer) => screen["answer"] = json!(answer),
                    Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
                }
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            "contract" => {
                let form = &payload["formValues"];
                let address = text(form, "contractAddress").trim().to_owned();
                if let Err(error) = numbers::number(&address) {
                    return Err(kit::invalid(screen, payload, &[("contractAddress".into(), error)]));
                }
                let network = text(form, "network").to_owned();
                let implementation = form["implementationContract"] == true;
                screen["values"] = form.clone();
                screen["errors"] = Value::Null;
                let choice = json!({"address": address, "network": network, "implementation": implementation});
                let next = json!({"kind": "functions", "search": true, "address": address, "network": network, "implementation": implementation});
                sdk::update_store(ctx, STORE, move |store| {
                    *store = choice;
                    Ok(())
                })
                .await?;
                Ok(After::Push(next))
            }
            "function" => {
                let index = data.as_u64().and_then(|index| usize::try_from(index).ok());
                let abi = &screen["abi"];
                let function = index.and_then(|index| abi["functions"].get(index)).ok_or("This function is gone. Load the contract again.")?;
                Ok(After::Push(json!({
                    "kind": "values", "address": screen["address"], "network": screen["network"], "function": function,
                    "abi": {"structs": abi["structs"], "enums": abi["enums"]},
                })))
            }
            "call" => invoke(payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

fn first(errors: Vec<(String, String)>) -> Fault {
    errors.into_iter().next().map(|(_, error)| error).unwrap_or_default().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_of_the_node_are_shown() {
        assert_eq!(result(json!({"result": ["0x1"]})).unwrap(), json!(["0x1"]));
        let fault = result(json!({"error": {"code": 40, "message": "Contract error", "data": {"revert_error": "Out of\ngas"}}})).unwrap_err();
        assert_eq!(fault.message, "Contract error. Out of gas");
        assert_eq!(result(json!({"error": {"message": "Contract not found"}})).unwrap_err().message, "Contract not found.");
        for strange in [json!(null), json!([]), json!({"result": null}), json!("x")] {
            assert!(result(strange).is_err());
        }
    }

    #[test]
    fn functions_have_a_short_signature() {
        let function = json!({"inputs": [{"name": "to", "type": "core::starknet::contract_address::ContractAddress"}, {"name": "all", "type": "core::array::Array::<core::felt252>"}]});
        assert_eq!(signature(&function), "to: ContractAddress, all: felt252");
        assert_eq!(online("ch01-01.md"), "https://www.starknet.io/cairo-book/ch01-01.html");
    }
}
