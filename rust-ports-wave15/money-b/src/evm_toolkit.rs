//! EVM Toolkit: opens the address, transaction or block on the clipboard in the right web tool.
//! Clipboard text is never repeated in a message, because it can be anything.
use crate::kit::{self, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const TITLE: &str = "EVM Toolkit";
/// The kit opens links of up to this many bytes.
const LONGEST_LINK: usize = 4096;

/// How the web tools name one network. An empty name means the tool does not support it.
struct Network {
    id: &'static str,
    name: &'static str,
    explorer: &'static str,
    deth: &'static str,
    metasleuth: &'static str,
    bubblemaps: &'static str,
}

const fn network(
    id: &'static str,
    name: &'static str,
    explorer: &'static str,
    [deth, metasleuth, bubblemaps]: [&'static str; 3],
) -> Network {
    Network { id, name, explorer, deth, metasleuth, bubblemaps }
}

const NETWORKS: [Network; 24] = [
    network("1", "Mainnet", "etherscan.io", ["etherscan", "eth", "eth"]),
    network("8453", "Base", "basescan.org", ["basescan", "base", "base"]),
    network("42161", "Arbitrum", "arbiscan.io", ["arbiscan", "arbitrum", ""]),
    network("137", "Polygon", "polygonscan.com", ["polygonscan", "polygon", "polygon"]),
    network("10", "Optimism", "optimistic.etherscan.io", ["optimistic.etherscan", "optimism", ""]),
    network("56", "BSC", "bscscan.com", ["bscscan", "bsc", "bsc"]),
    network("59144", "Linea", "lineascan.build", ["", "linea", ""]),
    network("57073", "Ink", "explorer.inkonchain.com", ["", "", ""]),
    network("42170", "Arbitrum Nova", "nova.arbiscan.io", ["", "", ""]),
    network("324", "zkSync", "explorer.zksync.io", ["", "", ""]),
    network("43114", "Avalanche", "snowtrace.io", ["snowtrace", "avalanche", "avalanche"]),
    network("100", "Gnosis", "gnosisscan.io", ["gnosisscan", "", ""]),
    network("534352", "Scroll", "scrollscan.com", ["", "", ""]),
    network("42220", "Celo", "celoscan.io", ["", "", ""]),
    network("5000", "Mantle", "mantlescan.xyz", ["", "mantle", ""]),
    network("81457", "Blast", "blastscan.io", ["blastscan", "", ""]),
    network("146", "Sonic", "sonicscan.org", ["sonicscan", "", ""]),
    network("130", "Unichain", "unichain.blockscout.com", ["", "", ""]),
    network("747", "Flow", "evm.flowscan.io", ["", "", ""]),
    network("480", "World Chain", "worldscan.org", ["", "", ""]),
    network("33139", "ApeChain", "apescan.io", ["", "", ""]),
    network("2741", "Abstract", "abscan.org", ["", "", ""]),
    network("999", "HyperEVM", "hyperscan.com", ["", "", ""]),
    network("34443", "Mode", "explorer.mode.network", ["", "", ""]),
];

struct Tool {
    command: &'static str,
    title: &'static str,
    summary: &'static str,
    group: &'static str,
}

const fn tool(command: &'static str, title: &'static str, summary: &'static str, group: &'static str) -> Tool {
    Tool { command, title, summary, group }
}

const TOOLS: [Tool; 10] = [
    tool("explorer", "Open Explorer", "Address, transaction or block in the block explorer", "Explore"),
    tool("code", "Open Code", "Source code of a contract in a web editor", "Explore"),
    tool("repository", "Open Editor", "GitHub repository in a web editor", "Explore"),
    tool("arkham", "Open Arkham Intel", "Who is behind an address", "Intel"),
    tool("metasleuth", "Open MetaSleuth Intel", "Where the money of an address goes", "Intel"),
    tool("bubblemaps", "Open Bubblemaps Intel", "Who holds a token", "Intel"),
    tool("debank", "Open DeBank Profile", "Portfolio of an address", "Profiles"),
    tool("zerion", "Open Zerion Profile", "Portfolio of an address", "Profiles"),
    tool("simulate", "Simulate Transaction", "Try a transaction in Tenderly without sending it", "Tools"),
    tool("eip", "Open EIP", "Ethereum Improvement Proposal by number", "Reference"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Address,
    Transaction,
    Block,
}

fn hex(text: &str) -> Option<&str> {
    text.strip_prefix("0x").filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn detect(text: &str) -> Option<Kind> {
    match hex(text).map(str::len) {
        Some(40) => Some(Kind::Address),
        Some(64) => Some(Kind::Transaction),
        Some(_) => None,
        None => {
            let block = (1..=20).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
            block.then_some(Kind::Block)
        }
    }
}

/// The name this tool uses for a network, or an empty text.
fn alias(tool: &str, network: &Network) -> &'static str {
    match tool {
        "explorer" | "simulate" => network.id,
        "code" => network.deth,
        "metasleuth" => network.metasleuth,
        "bubblemaps" => network.bubblemaps,
        _ => "",
    }
}

/// Choices are network numbers, except where upstream saved the tool's own names.
fn find(tool: &str, choice: &str) -> Option<&'static Network> {
    NETWORKS.iter().find(|network| network.id == choice || !choice.is_empty() && alias(tool, network) == choice)
}

/// The chosen network, else the default one, else Mainnet when the tool lacks the default.
fn chosen(tool: &str, choice: &str, payload: &Value) -> Result<&'static Network, String> {
    if !matches!(choice, "" | "default") {
        return find(tool, choice).ok_or_else(|| "Choose a network from the list".into());
    }
    let preferred = find("explorer", kit::preference(payload, "defaultNetwork")).unwrap_or(&NETWORKS[0]);
    let missing = matches!(tool, "metasleuth" | "bubblemaps") && alias(tool, preferred).is_empty();
    Ok(if missing { &NETWORKS[0] } else { preferred })
}

/// `github.com/owner/name/...` in the editor at `github.dev`.
fn editor(text: &str) -> Option<String> {
    let full = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let mut url = url::Url::parse(&web::safe_link(&full)?).ok()?;
    let github = matches!(url.host_str(), Some("github.com" | "www.github.com"));
    let named = url.path_segments()?.filter(|part| !part.is_empty()).count() >= 2;
    if !github || !named || url.port().is_some() {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_host(Some("github.dev")).ok()?;
    Some(url.into())
}

fn link(tool: &str, input: &str, network: &Network) -> Result<String, String> {
    let kind = detect(input);
    let address = || match kind {
        Some(Kind::Address) => Ok(input),
        _ => Err("An address is 0x and 40 hexadecimal characters".to_owned()),
    };
    let name = alias(tool, network);
    Ok(match tool {
        "explorer" => {
            let kind = kind.ok_or("This is not an address, a transaction hash or a block number")?;
            let part = match kind {
                Kind::Address => "address",
                Kind::Transaction => "tx",
                Kind::Block if network.id == "324" => "batch",
                Kind::Block => "block",
            };
            format!("https://{}/{part}/{input}", network.explorer)
        }
        "code" if name.is_empty() => return Err(format!("deth.net does not show code from {}", network.name)),
        "code" => format!("https://{name}.deth.net/address/{}", address()?),
        "arkham" => format!("https://intel.arkm.com/explorer/address/{}", address()?),
        "metasleuth" => format!("https://metasleuth.io/result/{name}/{}", address()?),
        "bubblemaps" => format!("https://v2.bubblemaps.io/map?address={}&chain={name}", address()?),
        "debank" => format!("https://debank.com/profile/{}", address()?),
        "zerion" => format!("https://app.zerion.io/{}/overview", address()?),
        "eip" => {
            let digits = input.trim_start_matches('0');
            if !(1..=5).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err("An EIP number has up to five digits, such as 1559".into());
            }
            format!("https://eips.ethereum.org/EIPS/eip-{digits}")
        }
        "repository" => editor(input).ok_or("This is not a link to a GitHub repository")?,
        _ => return Err("Unknown command".into()),
    })
}

/// Problems by field, or the Tenderly page with everything filled in.
fn simulation(values: &Value, network: &Network) -> Result<String, Value> {
    const ADDRESS: &str = "An address is 0x and 40 hexadecimal characters";
    let value = |id: &str| ui::text(values, id).trim();
    let is_address = |text: &str| detect(text) == Some(Kind::Address);
    let mut errors = json!({});
    if !is_address(value("to")) {
        errors["to"] = json!(ADDRESS);
    }
    if hex(value("calldata")).is_none_or(|digits| digits.len() % 2 != 0) {
        errors["calldata"] = json!("Calldata is 0x and pairs of hexadecimal characters");
    }
    if !value("from").is_empty() && !is_address(value("from")) {
        errors["from"] = json!(ADDRESS);
    }
    // Kept as text: an amount in wei does not fit into ordinary numbers.
    if value("value").len() > 78 || !value("value").bytes().all(|b| b.is_ascii_digit()) {
        errors["value"] = json!("An amount in wei has only digits");
    }
    let mut query = vec![
        ("contractAddress", value("to")),
        ("rawFunctionInput", value("calldata")),
        ("network", network.id),
    ];
    query.extend([("from", value("from")), ("value", value("value"))].into_iter().filter(|(_, text)| !text.is_empty()));
    let query: Vec<String> = query.iter().map(|(name, text)| format!("{name}={text}")).collect();
    let link = format!("https://dashboard.tenderly.co/simulator/new?{}", query.join("&"));
    if errors == json!({}) && link.len() > LONGEST_LINK {
        errors["calldata"] = json!("This calldata is too long for a link. Paste it into Tenderly by hand.");
    }
    if errors == json!({}) { Ok(link) } else { Err(errors) }
}

fn hub(state: &mut Value) -> Value {
    state["tool"] = Value::Null;
    let mut view = View::default();
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for tool in &TOOLS {
        let open = view.action(tool.title, "tool", tool.command);
        let row = ui::list_item(tool.command, tool.title, tool.summary, None, vec![open]);
        match sections.last_mut().filter(|(name, _)| *name == tool.group) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((tool.group, vec![row])),
        }
    }
    let sections = sections.into_iter().map(|(name, rows)| ui::section(name, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search commands"}), sections);
    kit::finish(view, state, TITLE, root)
}

fn networks(tool: &str, values: &Value) -> Value {
    let options =
        NETWORKS.iter().filter(|n| !alias(tool, n).is_empty()).map(|n| kit::option(n.id, n.name)).collect();
    ui::node("Form.Dropdown", json!({"id": "network", "title": "Network", "value": ui::text(values, "network")}), options)
}

/// The form of one tool, filled from `state.values`, with `errors` by field.
fn form(state: &mut Value, errors: &Value) -> Value {
    let command = ui::text(state, "tool").to_owned();
    let values = state["values"].clone();
    let mut view = View::default();
    let text = |kind: &str, id: &str, title: &str, hint: &str| {
        let props = json!({"id": id, "title": title, "placeholder": hint, "value": ui::text(&values, id)});
        ui::node(kind, kit::with_error(props, errors[id].as_str()), vec![])
    };
    let title = TOOLS.iter().find(|tool| tool.command == command).map_or(TITLE, |tool| tool.title);
    let fields = if command == "simulate" {
        vec![
            text("Form.TextField", "to", "Target Address", "0x…"),
            text("Form.TextArea", "calldata", "Calldata", "0x…"),
            networks(&command, &values),
            ui::node("Form.Separator", json!({}), vec![]),
            text("Form.TextField", "from", "From Address", "0x… (optional)"),
            text("Form.TextField", "value", "Value (wei)", "0 (optional)"),
        ]
    } else {
        let (label, hint) = match command.as_str() {
            "explorer" => ("Address, Transaction or Block", "0x… or a block number"),
            "repository" => ("Repository", "https://github.com/owner/name"),
            "eip" => ("EIP Number", "1559"),
            _ => ("Address", "0x…"),
        };
        let mut fields = vec![text("Form.TextField", "input", label, hint)];
        if matches!(command.as_str(), "explorer" | "code" | "metasleuth" | "bubblemaps") {
            fields.push(networks(&command, &values));
        }
        fields
    };
    let submit = view.submit(if command == "simulate" { "Open Simulation" } else { title }, "open", Value::Null);
    let mut props = json!({"navigationTitle": title, "actionIds": [submit]});
    if state["hub"] == true {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    kit::finish(view, state, title, ui::node("Form", props, fields))
}

/// Opens the form of a tool with whatever on the clipboard fits it.
async fn start_form(ctx: &ExtensionContext, state: &mut Value, tool: &str, payload: &Value) -> CoreResult {
    // The form is useful without the clipboard too.
    let text = kit::clipboard(ctx).await.unwrap_or_default();
    let network = chosen(tool, "", payload)?;
    // Code is shown for some networks only: start with one the list has.
    let network = if alias(tool, network).is_empty() { &NETWORKS[0] } else { network };
    let mut values = json!({"network": network.id});
    if tool != "simulate" {
        if link(tool, &text, network).is_ok() {
            values["input"] = json!(text);
        }
    } else if detect(&text) == Some(Kind::Address) {
        values["to"] = json!(text);
    } else if hex(&text).is_some_and(|digits| !matches!(digits.len(), 0 | 64)) {
        // 64 characters are a transaction hash or, worse, a private key.
        values["calldata"] = json!(ui::bounded(&text, 100_000));
    }
    state["tool"] = json!(tool);
    state["values"] = values;
    Ok(form(state, &json!({})))
}

async fn submit(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    for id in ["input", "network", "to", "calldata", "from", "value"] {
        state["values"][id] = json!(ui::bounded(kit::field(payload, id).trim(), 100_000));
    }
    let tool = ui::text(state, "tool").to_owned();
    let values = &state["values"];
    let network = chosen(&tool, ui::text(values, "network"), payload)?;
    let link = if tool == "simulate" {
        simulation(values, network)
    } else {
        link(&tool, ui::text(values, "input"), network).map_err(|reason| json!({"input": reason}))
    };
    match link {
        Ok(link) => {
            ui::open_url(ctx, &link).await?;
            kit::hide(ctx).await;
            Ok(kit::noticed(form(state, &json!({})), "Opened in the browser", true))
        }
        Err(errors) => Ok(form(state, &errors)),
    }
}

/// The commands without a window take the clipboard, except for the EIP number.
async fn open(ctx: &ExtensionContext, tool: &str, payload: &Value) -> CoreResult {
    let network = chosen(tool, kit::argument(payload, "network"), payload)?;
    let input = if tool == "eip" { kit::argument(payload, "eip").to_owned() } else { kit::clipboard(ctx).await? };
    if input.is_empty() {
        return Err("The clipboard has no text. Copy an address or link first.".into());
    }
    let from = if tool == "eip" { "" } else { "Clipboard: " };
    let link = link(tool, &input, network).map_err(|reason| format!("{from}{reason}"))?;
    ui::open_url(ctx, &link).await?;
    kit::hide(ctx).await;
    Ok(sdk::no_view("Opened in the browser"))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match (command, op) {
        ("toolkit", RUN) => {
            *state = json!({"hub": true, "values": {}});
            Ok(hub(state))
        }
        ("simulate", RUN) => {
            *state = json!({"values": {}});
            start_form(ctx, state, "simulate", payload).await
        }
        ("toolkit" | "simulate", ACT) => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "tool" => start_form(ctx, state, data.as_str().unwrap_or_default(), payload).await,
                "open" => submit(ctx, state, payload).await,
                _ if state["hub"] == true && (verb == "back" || state["tool"].is_null()) => Ok(hub(state)),
                _ => Ok(form(state, &json!({}))),
            }
        }
        (_, RUN) => open(ctx, command, payload).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";

    fn on(id: &str) -> &'static Network {
        find("explorer", id).unwrap()
    }

    #[test]
    fn input_kinds_are_told_apart() {
        let hash = format!("0x{}", "a1".repeat(32));
        assert_eq!(detect(ADDRESS), Some(Kind::Address));
        assert_eq!(detect(&hash), Some(Kind::Transaction));
        assert_eq!(detect("19000000"), Some(Kind::Block));
        let long = "1".repeat(9000);
        for bad in ["", "0x", "0x12", "d8dA6BF26964aF9D7eEd9e03E53415D37aA96045", "-1", "1.5", "١٢", "0xж", &long] {
            assert_eq!(detect(bad), None, "{bad}");
        }
    }

    #[test]
    fn links_lead_to_each_tool() {
        let main = on("1");
        for (tool, expected) in [
            ("explorer", format!("https://etherscan.io/address/{ADDRESS}")),
            ("code", format!("https://etherscan.deth.net/address/{ADDRESS}")),
            ("arkham", format!("https://intel.arkm.com/explorer/address/{ADDRESS}")),
            ("metasleuth", format!("https://metasleuth.io/result/eth/{ADDRESS}")),
            ("bubblemaps", format!("https://v2.bubblemaps.io/map?address={ADDRESS}&chain=eth")),
            ("debank", format!("https://debank.com/profile/{ADDRESS}")),
            ("zerion", format!("https://app.zerion.io/{ADDRESS}/overview")),
        ] {
            assert_eq!(link(tool, ADDRESS, main).unwrap(), expected);
            assert!(link(tool, "hello", main).is_err());
        }
        assert_eq!(link("explorer", "5", main).unwrap(), "https://etherscan.io/block/5");
        assert_eq!(link("explorer", "5", on("324")).unwrap(), "https://explorer.zksync.io/batch/5");
        assert_eq!(link("eip", "1559", main).unwrap(), "https://eips.ethereum.org/EIPS/eip-1559");
        assert_eq!(link("eip", "0020", main).unwrap(), "https://eips.ethereum.org/EIPS/eip-20");
        for bad in ["", "0", "abc", "123456", "../1"] {
            assert!(link("eip", bad, main).is_err(), "{bad}");
        }
        assert!(link("code", ADDRESS, on("5000")).unwrap_err().contains("Mantle"));
    }

    #[test]
    fn only_github_repositories_open_in_the_editor() {
        for good in ["https://github.com/a/b/blob/main/x.rs#L3", "github.com/a/b/blob/main/x.rs#L3"] {
            assert_eq!(editor(good).unwrap(), "https://github.dev/a/b/blob/main/x.rs#L3");
        }
        for bad in [
            "https://github.com/a",
            "https://github.com.evil.example/a/b",
            "https://evil.example/github.com/a/b",
            "https://user:pass@github.com/a/b",
            "javascript:alert(1)//github.com/a/b",
            "",
            "🙂",
        ] {
            assert!(editor(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn networks_follow_the_setting() {
        let payload = |id: &str| json!({"preferences": {"defaultNetwork": id}});
        let pick = |tool: &str, choice: &str, id: &str| chosen(tool, choice, &payload(id)).map(|n| n.id);
        assert_eq!(pick("explorer", "default", "8453"), Ok("8453"));
        assert_eq!(pick("explorer", "10", "8453"), Ok("10"));
        assert_eq!(pick("explorer", "", "nonsense"), Ok("1"));
        assert_eq!(pick("metasleuth", "bsc", "1"), Ok("56"));
        assert_eq!(pick("bubblemaps", "", "10"), Ok("1"));
        assert_eq!(pick("code", "", "5000"), Ok("5000"));
        assert!(pick("explorer", "77", "1").is_err());
    }

    #[test]
    fn simulations_keep_every_digit() {
        let wei = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        let link = simulation(&json!({"to": ADDRESS, "calldata": "0xa9059cbb", "value": wei}), on("10")).unwrap();
        assert!(link.contains("network=10") && link.ends_with(&format!("value={wei}")) && !link.contains("from"));
        let errors =
            simulation(&json!({"to": "x", "calldata": "0x123", "from": "0x1", "value": "1.5"}), on("1")).unwrap_err();
        assert_eq!(errors.as_object().unwrap().len(), 4);
        let long = json!({"to": ADDRESS, "calldata": format!("0x{}", "00".repeat(3000))});
        assert!(simulation(&long, on("1")).unwrap_err()["calldata"].as_str().unwrap().contains("too long"));
    }
}
