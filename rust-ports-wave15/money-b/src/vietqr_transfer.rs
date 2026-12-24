//! VietQR Transfer: a QR code that fills in a bank transfer in Vietnamese banking apps.
use crate::kit::{self, ACT, RUN};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const BANKS: &str = "https://api.vietqr.io/v2/banks";
const IMAGE: &str = "https://img.vietqr.io/image";
const TITLE: &str = "Generate Transfer QR";
const FIELDS: [&str; 5] = ["bank", "account", "amount", "memo", "template"];
const TEMPLATES: [(&str, &str); 3] =
    [("compact", "QR code with logos"), ("qr_only", "QR code only"), ("print", "With transfer details")];
const IMAGE_LIMIT: usize = 2 * 1024 * 1024;

fn digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

fn bank(raw: &Value) -> Option<Value> {
    let (bin, name) = (ui::text(raw, "bin"), ui::clean_line(ui::text(raw, "shortName"), 100));
    let usable = (1..=12).contains(&bin.len()) && digits(bin) && !name.is_empty();
    usable.then(|| json!({"bin": bin, "name": name}))
}

async fn fetch_banks() -> Result<Vec<Value>, String> {
    let reply = web::Request::get(BANKS).json().await?;
    let banks: Vec<Value> = kit::list(&reply["data"]).iter().filter_map(bank).take(500).collect();
    if banks.is_empty() {
        return Err("VietQR did not send its list of banks. Try again later.".into());
    }
    Ok(banks)
}

fn bank_name<'a>(state: &'a Value, bin: &str) -> Option<&'a str> {
    kit::list(&state["banks"]).iter().find(|bank| bank["bin"] == bin).map(|bank| ui::text(bank, "name"))
}

/// Problems by field.
fn problems(state: &Value) -> Value {
    let values = &state["values"];
    let value = |id: &str| ui::text(values, id);
    let mut errors = json!({});
    if bank_name(state, value("bank")).is_none() {
        errors["bank"] = json!("Choose a bank");
    }
    if !(1..=19).contains(&value("account").len()) || !digits(value("account")) {
        errors["account"] = json!("An account number has up to 19 digits");
    }
    if value("amount").len() > 13 || !digits(value("amount")) {
        errors["amount"] = json!("The amount is a whole number of dong, digits only");
    }
    if !TEMPLATES.iter().any(|(id, _)| *id == value("template")) {
        errors["template"] = json!("Choose a style");
    }
    errors
}

fn image_link(values: &Value) -> String {
    let value = |id: &str| ui::text(values, id);
    let amount = value("amount").trim_start_matches('0');
    format!(
        "{IMAGE}/{}-{}-{}.png?amount={}&addInfo={}",
        value("bank"),
        value("account"),
        value("template"),
        if amount.is_empty() { "0" } else { amount },
        sdk::encode_component(value("memo")),
    )
}

/// The service redirects the .png address to an SVG drawing.
fn mime(body: &[u8]) -> Option<&'static str> {
    if body.starts_with(b"\x89PNG") {
        return Some("image/png");
    }
    let start = body.get(..body.len().min(400))?;
    start.windows(4).any(|part| part == b"<svg").then_some("image/svg+xml")
}

async fn fetch_image(link: &str) -> Result<String, String> {
    let reply = web::Request::get(link).follow().limit(IMAGE_LIMIT).send().await?;
    if reply.status == 404 {
        return Err("VietQR cannot make a code for this bank".into());
    }
    let reply = reply.success()?;
    let mime = mime(&reply.body).ok_or("VietQR did not send a picture. Try again later.")?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(&reply.body)))
}

fn form(state: &mut Value, errors: &Value) -> Value {
    let values = state["values"].clone();
    let mut view = View::default();
    let field = |kind: &str, id: &str, title: &str, more: Value, options: Vec<Value>| {
        let mut props = json!({"id": id, "title": title, "value": ui::text(&values, id)});
        for (name, value) in more.as_object().into_iter().flatten() {
            props[name] = value.clone();
        }
        ui::node(kind, kit::with_error(props, errors[id].as_str()), options)
    };
    let banks = kit::list(&state["banks"])
        .iter()
        .map(|bank| kit::option(ui::text(bank, "bin"), ui::text(bank, "name")))
        .collect();
    let templates = TEMPLATES.iter().map(|(id, title)| kit::option(id, title)).collect();
    let text = "Form.TextField";
    let fields = vec![
        field("Form.Dropdown", "bank", "Bank", json!({}), banks),
        field(text, "account", "Account Number", json!({"placeholder": "Digits only", "required": true}), vec![]),
        field(text, "amount", "Amount (VND)", json!({"placeholder": "Optional"}), vec![]),
        field(text, "memo", "Transfer Content", json!({"placeholder": "Optional"}), vec![]),
        field("Form.Dropdown", "template", "Style", json!({}), templates),
    ];
    let submit = view.submit("Generate QR Code", "generate", Value::Null);
    let root = ui::node("Form", json!({"navigationTitle": TITLE, "actionIds": [submit]}), fields);
    kit::finish(view, state, TITLE, root)
}

fn result(state: &mut Value, picture: &str) -> Value {
    let values = &state["values"];
    let bank = bank_name(state, ui::text(values, "bank")).unwrap_or_default().to_owned();
    let (account, memo) = (ui::text(values, "account").to_owned(), ui::text(values, "memo").to_owned());
    let amount = ui::text(values, "amount").trim_start_matches('0').to_owned();
    let link = image_link(values);
    let mut view = View::default();
    let actions = [
        view.action("Copy QR Image Link", "copy", link.as_str()),
        view.action("Open in Browser", "open", link),
        view.action("Edit Details", "edit", Value::Null),
    ];
    let back = view.callback("edit", Value::Null);
    let mut rows = vec![kit::label("Detail", "Bank", &bank), kit::label("Detail", "Account Number", &account)];
    let amount = if amount.is_empty() { "Not set".into() } else { format!("{} ₫", kit::group(&amount, '.')) };
    rows.push(kit::label("Detail", "Amount", &amount));
    if !memo.is_empty() {
        rows.push(kit::label("Detail", "Transfer Content", &memo));
    }
    let markdown = format!("![Transfer QR code]({picture})\n\nScan this code with a banking app. Check the name it shows before you pay.");
    let props = json!({"markdown": markdown, "actionIds": actions, "backActionId": back});
    let mut root = ui::node("Detail", props, vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    kit::finish(view, state, "Transfer QR Code", root)
}

async fn start(state: &mut Value) -> Value {
    match fetch_banks().await {
        Ok(banks) => {
            state["values"] = json!({"bank": banks[0]["bin"], "template": "compact"});
            state["banks"] = json!(banks);
            form(state, &json!({}))
        }
        Err(reason) => kit::trouble(state, TITLE, "Could not load the banks", &reason, kit::Also::Nothing),
    }
}

async fn generate(state: &mut Value, payload: &Value) -> CoreResult {
    for id in FIELDS {
        let raw = ui::clean_line(kit::field(payload, id), 400);
        // People paste account numbers and amounts in groups.
        let grouped = matches!(id, "account" | "amount");
        state["values"][id] = json!(if grouped { raw.replace([' ', '.', ','], "") } else { raw });
    }
    let errors = problems(state);
    if errors != json!({}) {
        return Ok(form(state, &errors));
    }
    match fetch_image(&image_link(&state["values"])).await {
        Ok(picture) => Ok(result(state, &picture)),
        Err(reason) => Ok(kit::noticed(form(state, &json!({})), &reason, false)),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"banks": [], "values": {}});
            Ok(start(state).await)
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "generate" => generate(state, payload).await,
                "copy" => ui::copy_text(ctx, text, "Link copied").await,
                "open" => ui::open_url(ctx, text).await,
                _ if kit::list(&state["banks"]).is_empty() => Ok(start(state).await),
                _ => Ok(form(state, &json!({}))),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(account: &str, amount: &str) -> Value {
        json!({
            "banks": [{"bin": "970436", "name": "Vietcombank"}],
            "values": {"bank": "970436", "account": account, "amount": amount, "memo": "tiền cà phê & bánh", "template": "compact"},
        })
    }

    #[test]
    fn the_link_carries_every_detail() {
        assert_eq!(
            image_link(&state("0123456789", "050000")["values"]),
            "https://img.vietqr.io/image/970436-0123456789-compact.png?amount=50000&addInfo=ti%E1%BB%81n%20c%C3%A0%20ph%C3%AA%20%26%20b%C3%A1nh"
        );
        assert!(image_link(&state("1", "")["values"]).contains("amount=0&"));
    }

    #[test]
    fn wrong_values_are_named() {
        assert_eq!(problems(&state("0123456789", "")), json!({}));
        for bad in ["", "12a", "../x", "١٢", &"1".repeat(20)] {
            assert!(problems(&state(bad, ""))["account"].is_string(), "{bad}");
        }
        for bad in ["-5", "1e3", &"9".repeat(14)] {
            assert!(problems(&state("1", bad))["amount"].is_string(), "{bad}");
        }
        assert_eq!(problems(&json!({"values": {}})).as_object().unwrap().len(), 3);
    }

    #[test]
    fn only_pictures_are_shown() {
        assert_eq!(mime(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(mime(b"<?xml version=\"1.0\"?><svg>"), Some("image/svg+xml"));
        assert_eq!(mime(b"<html>"), None);
        assert_eq!(mime(b""), None);
    }

    #[test]
    fn unusable_banks_are_dropped() {
        assert!(bank(&json!({"bin": "970436", "shortName": "VCB"})).is_some());
        for bad in [json!({"bin": "97/..", "shortName": "x"}), json!({"bin": "1"}), json!(null)] {
            assert!(bank(&bad).is_none());
        }
    }
}
