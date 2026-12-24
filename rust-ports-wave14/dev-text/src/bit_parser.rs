//! Bit Parser: shows which bits of a number are set, with optional names for them.
use crate::shared;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const BASES: &[(&str, &str)] = &[("auto", "Auto Detect"), ("10", "Decimal"), ("16", "Hexadecimal"), ("2", "Binary")];
const WIDTHS: &[(&str, &str)] = &[("8", "8 bit"), ("16", "16 bit"), ("32", "32 bit"), ("64", "64 bit")];
const ORDERS: &[(&str, &str)] = &[("high-first", "High Bit First (down to bit0)"), ("low-first", "Low Bit First (up from bit0)")];

fn form_values(value: &str) -> Value {
    json!({"value": value, "base": "auto", "width": "16", "order": "high-first", "map": ""})
}

struct Bits {
    value: u64,
    width: u32,
    low_first: bool,
    names: HashMap<u32, String>,
}

fn number(raw: &str, base: &str) -> Result<u128, String> {
    let text: String = raw.chars().filter(|c| !c.is_whitespace() && *c != '_').collect::<String>().to_lowercase();
    if text.is_empty() {
        return Err("Enter a value".into());
    }
    let negative = text.strip_prefix('-').is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    if negative && base != "16" && base != "2" {
        return Err("Negative values are not supported".into());
    }
    let (digits, radix, problem) = match base {
        "16" => (text.strip_prefix("0x").unwrap_or(&text), 16, "Enter a valid hexadecimal value"),
        "2" => (text.strip_prefix("0b").unwrap_or(&text), 2, "Enter a valid binary value"),
        "10" => (text.as_str(), 10, "Enter a valid decimal value"),
        _ => {
            let problem = "Enter a decimal value, or start hex with 0x and binary with 0b";
            match (text.strip_prefix("0x"), text.strip_prefix("0b")) {
                (Some(digits), _) => (digits, 16, problem),
                (_, Some(digits)) => (digits, 2, problem),
                _ => (text.as_str(), 10, problem),
            }
        }
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return Err(problem.into());
    }
    // Only a number beyond every width can fail here.
    Ok(u128::from_str_radix(digits, radix).unwrap_or(u128::MAX))
}

/// A line such as `3=Overheated`, `bit 3: Overheated` or `3 Overheated`.
fn label(line: &str) -> Option<(u32, String)> {
    let line = line.trim();
    let named = line.get(..3).is_some_and(|start| start.eq_ignore_ascii_case("bit"));
    let line = if named { line.get(3..)?.trim_start() } else { line };
    let (bit, rest) = line.split_at(line.find(|c: char| !c.is_ascii_digit())?);
    let name = rest.trim_start();
    let name = name.strip_prefix([':', '=', ',', '，', '、', '-']).unwrap_or(name).trim_start();
    // Without anything between them, as in `7x`, this is no label.
    (name.len() < rest.len() && !name.is_empty()).then_some((bit.parse().ok()?, ui::clean_line(name, 300)))
}

fn read(values: &Value) -> Result<Bits, String> {
    let width: u32 = ui::text(values, "width").parse().ok().filter(|w| [8, 16, 32, 64].contains(w)).unwrap_or(16);
    let value = number(ui::text(values, "value"), ui::text(values, "base"))?;
    let most = u64::MAX >> (64 - width);
    let value = u64::try_from(value).ok().filter(|value| *value <= most);
    let value = value.ok_or_else(|| format!("The value does not fit in {width} bits. The largest is {}.", hex(most, width)))?;
    let names = ui::text(values, "map").lines().filter_map(label).collect();
    Ok(Bits { value, width, low_first: values["order"] == "low-first", names })
}

fn hex(value: u64, width: u32) -> String {
    format!("0x{value:0size$X}", size = width as usize / 4)
}

impl Bits {
    fn order(&self) -> Vec<u32> {
        if self.low_first { (0..self.width).collect() } else { (0..self.width).rev().collect() }
    }

    fn on(&self, bit: u32) -> bool {
        (self.value >> bit) & 1 == 1
    }

    fn named(&self, bit: u32) -> String {
        match self.names.get(&bit) {
            Some(name) => format!("bit{bit}: {name}"),
            None => format!("bit{bit}"),
        }
    }

    fn binary(&self) -> String {
        let four = |i: u32| format!("{:04b}", (self.value >> (4 * i)) & 15);
        (0..self.width / 4).rev().map(four).collect::<Vec<_>>().join(" ")
    }

    fn report(&self) -> String {
        let set: Vec<String> = self.order().into_iter().filter(|bit| self.on(*bit)).map(|bit| self.named(bit)).collect();
        let set = if set.is_empty() { "No bits are set".to_owned() } else { set.join("\n") };
        format!("DEC: {}\nHEX: {}\nBIN: {}\n\n{set}", self.value, hex(self.value, self.width), self.binary())
    }
}

fn form(state: &mut Value) -> Value {
    let values = state["values"].clone();
    let mut view = View::default();
    let actions = [
        view.submit("Parse Bits", "parse", Value::Null),
        view.submit("Paste from Clipboard", "clipboard", Value::Null),
        view.submit("Use Example", "example", Value::Null),
    ];
    let field = |kind: &str, id: &str, mut props: Value, rows: &[(&str, &str)]| {
        props["id"] = json!(id);
        props["value"] = values[id].clone();
        ui::node(kind, props, shared::options("Form.Dropdown.Item", rows))
    };
    let mut value = json!({"title": "Value", "placeholder": "0x8103, 33027 or 0b100101"});
    if let Some(error) = state["error"].as_str() {
        value["error"] = json!(error);
    }
    let labels = json!({"title": "Bit Labels (Optional)", "placeholder": "One per line, such as:\n0=Door open\n8=Link lost"});
    let fields = vec![
        field("Form.TextField", "value", value, &[]),
        field("Form.Dropdown", "base", json!({"title": "Number Base"}), BASES),
        field("Form.Dropdown", "width", json!({"title": "Bit Width"}), WIDTHS),
        field("Form.Dropdown", "order", json!({"title": "Bit Order"}), ORDERS),
        field("Form.TextArea", "map", labels, &[]),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Parse Bits", "actionIds": actions}), fields);
    shared::finish(view, state, "Parse Bits", root)
}

fn results(state: &mut Value, bits: &Bits) -> Value {
    let mut view = View::default();
    let report = bits.report();
    let copy_all = view.action("Copy Full Report", "copy", report.as_str());
    let paste_all = view.action("Paste Full Report", "paste", report.as_str());
    let back = view.action("Back to Input", "back", Value::Null);
    let whole = vec![copy_all.clone(), paste_all, back.clone()];
    let mut row = |bit: u32, group: &str| {
        let line = format!("{} = {}", bits.named(bit), u8::from(bits.on(bit)));
        let actions = vec![
            view.action("Copy This Bit", "copy", line.as_str()),
            view.action("Paste This Bit", "paste", line.as_str()),
            copy_all.clone(),
            back.clone(),
        ];
        let name = bits.names.get(&bit).map(String::as_str).unwrap_or_default();
        let mut row = ui::list_item(&format!("{group}-{bit}"), &format!("bit{bit}"), name, None, actions);
        let status = if bits.on(bit) { "ON" } else { "OFF" };
        row["props"]["accessories"] = json!([{"text": status}, {"text": hex(1 << bit, bits.width)}]);
        row
    };
    let mut set: Vec<Value> = bits.order().into_iter().filter(|bit| bits.on(*bit)).map(|bit| row(bit, "set")).collect();
    let all = bits.order().into_iter().map(|bit| row(bit, "all")).collect();
    let title = format!("Bits Set to 1 ({})", set.len());
    if set.is_empty() {
        set.push(ui::list_item("none", "No Bits Are Set", "", None, whole.clone()));
    }
    let decimal = format!("DEC {}", bits.value);
    let summary = ui::list_item("value", &hex(bits.value, bits.width), &decimal, Some(&bits.binary()), whole);
    let props = json!({"navigationTitle": "Bit Parser Results", "searchBarPlaceholder": "Search bits or labels", "backActionId": back});
    let sections = vec![ui::section("Value", vec![summary]), ui::section(&title, set), ui::section("All Bits", all)];
    shared::finish(view, state, "Bit Parser Results", ui::node("List", props, sections))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    for id in ["value", "base", "width", "order", "map"] {
        if payload["formValues"][id].is_string() {
            state["values"][id] = payload["formValues"][id].clone();
        }
    }
    state["error"] = Value::Null;
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "copy" => return ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "paste" => return shared::paste(ctx, text).await,
        "example" => state["values"] = form_values("0x8103"),
        "clipboard" => {
            let text = ui::clean_line(&shared::clipboard(ctx).await?, 400);
            if text.is_empty() {
                return Err("The clipboard has no text. Copy a value first.".into());
            }
            state["values"]["value"] = json!(text);
        }
        "parse" => match read(&state["values"]) {
            Ok(bits) => return Ok(results(state, &bits)),
            Err(error) => state["error"] = json!(error),
        },
        _ => {}
    }
    Ok(form(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"values": form_values(ui::text(&payload["argumentValues"], "value").trim())});
            Ok(form(state))
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_in_every_base() {
        for (text, base, value) in [("0x81_03", "auto", 0x8103), ("0B101", "auto", 5), (" 33 027 ", "auto", 33027), ("ff", "16", 255), ("0b11", "2", 3), ("010", "10", 10)] {
            assert_eq!(number(text, base), Ok(value), "{text}");
        }
        for (text, base) in [("", "auto"), ("ff", "auto"), ("0x", "auto"), ("12", "2"), ("-5", "auto"), ("0x1", "10"), ("ю", "16"), ("-é", "10"), ("+5", "auto")] {
            assert!(number(text, base).is_err(), "{text}");
        }
        assert_eq!(number(&"9".repeat(500), "10"), Ok(u128::MAX));
    }

    #[test]
    fn labels_accept_several_spellings() {
        let text = "0=Стоп\nbit 1: Over\nBit2-Low\n3 Four 4\n4，五\n\n=x\n5\n7x\n99999999999=a\né\n6=";
        let found: Vec<_> = text.lines().filter_map(label).collect();
        let expected = [(0, "Стоп"), (1, "Over"), (2, "Low"), (3, "Four 4"), (4, "五")];
        assert_eq!(found, expected.map(|(bit, name)| (bit, name.to_owned())));
    }

    #[test]
    fn a_report_lists_the_set_bits_in_order() {
        let report = |values: &Value| read(values).map(|bits| bits.report());
        let mut values = form_values("0x8103");
        values["map"] = json!("8=Link");
        assert_eq!(report(&values).unwrap(), "DEC: 33027\nHEX: 0x8103\nBIN: 1000 0001 0000 0011\n\nbit15\nbit8: Link\nbit1\nbit0");
        values["order"] = json!("low-first");
        assert!(report(&values).unwrap().ends_with("bit0\nbit1\nbit8: Link\nbit15"));
        values["width"] = json!("8");
        assert!(report(&values).unwrap_err().contains("0xFF"));
        let mut large = form_values(&u64::MAX.to_string());
        large["width"] = json!("64");
        assert!(report(&large).unwrap().contains("HEX: 0xFFFFFFFFFFFFFFFF"));
        large["value"] = json!("0x10000000000000000");
        assert!(report(&large).is_err());
        assert!(report(&form_values("0")).unwrap().ends_with("No bits are set"));
    }
}
