//! CIDR Conversion: a block to its address range, and an address range to blocks.
use crate::shared;
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

struct Block {
    address: Ipv4Addr,
    prefix: u32,
}

fn address(text: &str) -> Result<Ipv4Addr, String> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return Err("An IPv4 address has four numbers, such as 10.0.0.1".into());
    }
    let mut bytes = [0u8; 4];
    for (byte, part) in bytes.iter_mut().zip(parts) {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Each part of the address must be a number".into());
        }
        *byte = part.parse().map_err(|_| "Each part of the address must be between 0 and 255")?;
    }
    Ok(bytes.into())
}

impl Block {
    fn parse(text: &str) -> Result<Self, String> {
        let (ip, prefix) = text.split_once('/').ok_or("Add the prefix length, such as /24")?;
        let address = address(ip.trim())?;
        let prefix = prefix.trim();
        let valid = !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit());
        let prefix = prefix.parse().ok().filter(|n| valid && *n <= 32);
        Ok(Self { address, prefix: prefix.ok_or("The prefix length must be between 0 and 32")? })
    }

    /// The host bits, set to 1.
    fn wildcard(&self) -> u32 {
        u32::MAX.checked_shr(self.prefix).unwrap_or(0)
    }

    fn details(&self) -> Vec<(&'static str, &'static str, Value)> {
        let wildcard = self.wildcard();
        let first = u32::from(self.address) & !wildcard;
        let last = first | wildcard;
        let ip = |number: u32| json!(Ipv4Addr::from(number).to_string());
        vec![
            ("range", "Range", json!(format!("{}/{}", self.address, self.prefix))),
            ("netmask", "Netmask", ip(!wildcard)),
            ("wildcardBits", "Wildcard Bits", ip(wildcard)),
            ("firstIp", "First IP", ip(first)),
            ("firstIpInt", "First IP (Decimal)", json!(first)),
            ("lastIp", "Last IP", ip(last)),
            ("lastIpInt", "Last IP (Decimal)", json!(last)),
            ("totalHost", "Total Addresses", json!(u64::from(wildcard) + 1)),
        ]
    }
}

/// The fewest blocks that cover exactly these addresses.
fn blocks(from: Ipv4Addr, to: Ipv4Addr) -> Result<Vec<String>, String> {
    let (mut next, last) = (u64::from(u32::from(from)), u64::from(u32::from(to)));
    if next > last {
        return Err("The last address comes before the first one".into());
    }
    let mut found = vec![];
    while next <= last {
        let aligned = if next == 0 { 32 } else { next.trailing_zeros().min(32) };
        let fits = (last - next + 1).ilog2();
        let bits = aligned.min(fits);
        let start = Ipv4Addr::from(u32::try_from(next).unwrap_or(u32::MAX));
        found.push(format!("{start}/{}", 32 - bits));
        next += 1 << bits;
    }
    Ok(found)
}

fn details(state: &mut Value, text: &str) -> Value {
    let text = text.trim();
    let mut view = View::default();
    let children = match Block::parse(text) {
        _ if text.is_empty() => vec![ui::empty("List.EmptyView", "Enter a CIDR Block", "For example 192.168.1.0/24", &[])],
        Err(error) => vec![ui::empty("List.EmptyView", "This is not a CIDR block yet", &error, &[])],
        Ok(block) => {
            let details = block.details();
            let all: serde_json::Map<String, Value> = details.iter().map(|(key, _, value)| ((*key).into(), value.clone())).collect();
            let copy_all = view.action("Copy All Info", "copy", Value::Object(all).to_string());
            let row = |(key, name, value): &(&str, &str, Value)| {
                let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                let copy = view.action(&format!("Copy {name}"), "copy", value.as_str());
                ui::list_item(key, name, &value, None, vec![copy, copy_all.clone()])
            };
            details.iter().map(row).collect()
        }
    };
    let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "IPv4 block, such as 10.0.0.0/8"});
    shared::finish(view, state, "CIDR to IP Range", ui::node("List", props, children))
}

fn form(state: &mut Value, errors: [Option<String>; 2]) -> Value {
    let mut view = View::default();
    let calculate = view.submit("Calculate", "calculate", Value::Null);
    let rows = [("beginIPField", "IP From", "First address, such as 10.0.0.0"), ("endIPField", "IP To", "Last address, such as 10.0.1.255")];
    let fields = rows.into_iter().zip(errors).map(|((id, title, hint), error)| {
        let mut props = json!({"id": id, "title": title, "placeholder": hint, "value": ui::text(&state["values"], id)});
        if let Some(error) = error {
            props["error"] = json!(error);
        }
        ui::node("Form.TextField", props, vec![])
    });
    let root = ui::node("Form", json!({"navigationTitle": "IP Range to CIDR", "actionIds": [calculate]}), fields.collect());
    shared::finish(view, state, "IP Range to CIDR", root)
}

fn result(state: &mut Value, found: &[String]) -> Value {
    let mut view = View::default();
    let back = view.action("Edit Range", "back", Value::Null);
    let actions = [view.action("Copy Result", "copy", found.join("\n")), back.clone()];
    let count = if found.len() == 1 { "1 block".to_owned() } else { format!("{} blocks", found.len()) };
    let range = format!("{} to {}", ui::text(&state["values"], "beginIPField").trim(), ui::text(&state["values"], "endIPField").trim());
    let lines: Vec<String> = found.iter().map(|block| format!("- {block}")).collect();
    let markdown = format!("## {count}\n\n{}\n\n{}", ui::escape_markdown(&range), lines.join("\n"));
    let props = json!({"navigationTitle": "IP Range to CIDR", "markdown": markdown, "actionIds": actions, "backActionId": back});
    shared::finish(view, state, "IP Range to CIDR", ui::node("Detail", props, vec![]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let range = command == "ip-range-to-cidr";
    match op {
        "extension:run-command" if range => {
            *state = json!({"values": {}});
            Ok(form(state, [None, None]))
        }
        "extension:run-command" => {
            let text = ui::text(&payload["argumentValues"], "cidrStr").to_owned();
            let mut reply = details(state, &text);
            // Only the first view may set the search text; later ones would undo typing.
            reply["root"]["props"]["searchText"] = json!(text);
            state["text"] = json!(text);
            Ok(reply)
        }
        "extension:search-text-changed" if !range => {
            let text = ui::text(payload, "searchText").to_owned();
            state["text"] = json!(text);
            Ok(details(state, &text))
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to the clipboard").await,
                "calculate" => {
                    shared::keep_values(state, &payload["formValues"], &["beginIPField", "endIPField"]);
                    let read = |id| address(ui::text(&state["values"], id).trim());
                    match (read("beginIPField"), read("endIPField")) {
                        (Ok(from), Ok(to)) => match blocks(from, to) {
                            Ok(found) => Ok(result(state, &found)),
                            Err(error) => Ok(form(state, [None, Some(error)])),
                        },
                        (from, to) => Ok(form(state, [from.err(), to.err()])),
                    }
                }
                _ if range => Ok(form(state, [None, None])),
                _ => {
                    let text = ui::text(state, "text").to_owned();
                    Ok(details(state, &text))
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail(text: &str) -> Vec<String> {
        let shown = |(_, _, value): (&str, &str, Value)| value.to_string().trim_matches('"').to_owned();
        Block::parse(text).unwrap().details().into_iter().map(shown).collect()
    }

    #[test]
    fn a_block_has_its_range() {
        assert_eq!(detail("192.168.1.77/24"), ["192.168.1.77/24", "255.255.255.0", "0.0.0.255", "192.168.1.0", "3232235776", "192.168.1.255", "3232236031", "256"]);
        assert_eq!(detail("0.0.0.0/0")[5..], ["255.255.255.255", "4294967295", "4294967296"]);
        assert_eq!(detail("10.0.0.1/32")[1..4], ["255.255.255.255", "0.0.0.0", "10.0.0.1"]);
        for bad in ["", "10.0.0.0", "10.0.0/8", "10.0.0.256/8", "10.0.0.0/33", "10.0.0.0/", "10.0.0.0/+8", "a.b.c.d/8", "👋/8", "1.1.1.1/8/9", "1..1.1/8", "99999999999.1.1.1/1"] {
            assert!(Block::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_range_becomes_the_fewest_blocks() {
        let run = |from: &str, to: &str| blocks(address(from).unwrap(), address(to).unwrap());
        assert_eq!(run("10.0.0.0", "10.0.1.255").unwrap(), ["10.0.0.0/23"]);
        assert_eq!(run("10.0.0.1", "10.0.0.6").unwrap(), ["10.0.0.1/32", "10.0.0.2/31", "10.0.0.4/31", "10.0.0.6/32"]);
        assert_eq!(run("0.0.0.0", "255.255.255.255").unwrap(), ["0.0.0.0/0"]);
        assert_eq!(run("0.0.0.0", "0.0.0.2").unwrap(), ["0.0.0.0/31", "0.0.0.2/32"]);
        assert_eq!(run("255.255.255.255", "255.255.255.255").unwrap(), ["255.255.255.255/32"]);
        assert_eq!(run("0.0.0.1", "255.255.255.254").unwrap().len(), 62);
        assert!(run("10.0.0.2", "10.0.0.1").is_err());
    }
}
