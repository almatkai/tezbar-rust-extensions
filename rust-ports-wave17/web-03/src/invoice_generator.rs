//! A form for an invoice. The service invoice-generator.com turns it into a PDF, which is saved
//! as a new file in the Downloads folder.
use crate::kit::{self, text, After, App, Fault, View};
use crate::moment;
use chrono::{Local, NaiveDate, TimeZone};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "Invoice Generator";
const MANIFEST: &str = include_str!("../invoice-generator/extension.json");
/// More lines than this do not belong in a form.
const MOST_ROWS: u64 = 50;

struct Invoice;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Invoice, ctx, command, op, payload, state).await
}

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message).link("Get an API Key", "https://invoice-generator.com/developers")
}

/// The choices of a dropdown setting, which the form offers again.
fn choices(setting: &str) -> Vec<(String, String)> {
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap_or_default();
    let found = kit::array(&manifest["preferences"]).iter().find(|p| p["name"] == setting).map(|p| p["data"].clone()).unwrap_or_default();
    kit::array(&found).iter().map(|choice| (text(choice, "value").to_owned(), text(choice, "title").to_owned())).collect()
}

/// Rows of the form: at least `least`.
fn count(screen: &Value, what: &str, least: u64) -> u64 {
    screen[what].as_u64().unwrap_or(1).clamp(least, MOST_ROWS)
}

/// The app keeps what is typed in a field as long as its id stays. A reset starts a new round.
fn id(screen: &Value, name: &str) -> String {
    format!("{name}-{}", screen["round"].as_u64().unwrap_or(0))
}

/// What was typed in a field.
fn typed(screen: &Value, payload: &Value, name: &str) -> String {
    match &payload["formValues"][id(screen, name)] {
        Value::String(value) => ui::bounded(value, 10_000).trim().to_owned(),
        _ => String::new(),
    }
}

/// An exact decimal number. It has at most 15 digits, so the JSON number says the same digits.
fn amount(raw: &str) -> Result<Value, String> {
    let bad = || format!("“{}” is not a number such as 1234.50", kit::cut(raw, 30));
    let (whole, fraction) = raw.split_once('.').map_or((raw, None), |(whole, fraction)| (whole, Some(fraction)));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole.strip_prefix('-').unwrap_or(whole)) || fraction.is_some_and(|part| !digits(part)) {
        return Err(bad());
    }
    if raw.bytes().filter(u8::is_ascii_digit).count() > 15 {
        return Err("A number can have at most 15 digits".into());
    }
    match fraction.map(|part| part.trim_end_matches('0')) {
        None | Some("") => whole.parse::<i64>().map(|n| json!(n)).map_err(|_| bad()),
        Some(_) => raw.parse::<f64>().map(|n| json!(n)).map_err(|_| bad()),
    }
}

/// Collects the parts of the invoice and everything that is wrong with the form.
struct Reader<'a> {
    screen: &'a Value,
    payload: &'a Value,
    errors: Vec<(String, String)>,
}

impl Reader<'_> {
    fn text(&self, name: &str) -> String {
        typed(self.screen, self.payload, name)
    }

    fn wrong(&mut self, name: &str, message: impl Into<String>) {
        self.errors.push((id(self.screen, name), message.into()));
    }

    fn needed(&mut self, name: &str, title: &str) -> String {
        let value = self.text(name);
        if value.is_empty() {
            self.wrong(name, format!("{title} is needed"));
        }
        value
    }

    /// `None` when the field is empty or wrong. Only the price of an item may be below zero.
    fn number(&mut self, name: &str) -> Option<Value> {
        let raw = self.text(name);
        if raw.is_empty() {
            return None;
        }
        match amount(&raw) {
            Ok(_) if raw.starts_with('-') && !name.starts_with("unit_cost") => self.wrong(name, "This number cannot be below zero"),
            Ok(number) => return Some(number),
            Err(message) => self.wrong(name, message),
        }
        None
    }

    fn items(&mut self) -> Vec<Value> {
        let mut items = vec![];
        for index in 0..count(self.screen, "items", 0) {
            let [name, quantity, price] = ["name", "quantity", "unit_cost"].map(|part| format!("{part}_{index}"));
            let (title, amount, cost) = (self.text(&name), self.number(&quantity), self.number(&price));
            let untouched = amount.as_ref().is_none_or(|n| *n == 1) && cost.as_ref().is_none_or(|n| *n == 0);
            if title.is_empty() {
                if !untouched {
                    self.wrong(&name, "Give this item a name");
                }
                continue;
            }
            for (field, value) in [(&quantity, &amount), (&price, &cost)] {
                if value.is_none() && self.text(field).is_empty() {
                    self.wrong(field, "A number is needed");
                }
            }
            items.push(json!({"name": title, "quantity": amount, "unit_cost": cost}));
        }
        if items.is_empty() && self.errors.is_empty() {
            self.wrong("name_0", "An invoice needs at least one item");
        }
        items
    }

    fn custom_fields(&mut self) -> Vec<Value> {
        let mut fields = vec![];
        for index in 0..count(self.screen, "customs", 0) {
            let (name, value) = (self.text(&format!("cf_name_{index}")), self.text(&format!("cf_value_{index}")));
            match (name.is_empty(), value.is_empty()) {
                (true, true) => {}
                (true, false) => self.wrong(&format!("cf_name_{index}"), "Give this field a name"),
                (false, true) => self.wrong(&format!("cf_value_{index}"), "Give this field a value"),
                _ => fields.push(json!({"name": name, "value": value})),
            }
        }
        fields
    }
}

/// The request as the service documents it, or the fields to correct.
fn invoice(screen: &Value, payload: &Value) -> Result<(Value, String), Vec<(String, String)>> {
    let mut form = Reader { screen, payload, errors: vec![] };
    let mut content = Map::new();
    let mut put = |name: &str, value: Value| {
        content.insert(name.into(), value);
    };
    if let Some(logo) = kit::setting(payload, "logoUrl").and_then(web::safe_link) {
        put("logo", json!(logo));
    }
    put("number", json!(form.needed("number", "The invoice number")));
    let mut from = form.needed("from", "The sender");
    let address = form.text("address");
    if screen["address"] == true && !address.is_empty() {
        for line in address.split([',', '\n']).map(str::trim).filter(|line| !line.is_empty()) {
            from = format!("{from}\n{line}");
        }
    }
    put("from", json!(from));
    put("to", json!(form.needed("to", "The recipient")));

    let day = form.needed("date", "The date");
    let day = day.split_once(['T', ' ']).map_or(day.as_str(), |(day, _)| day);
    let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().and_then(|day| Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest());
    match day {
        Some(day) => {
            let pattern = kit::setting(payload, "invoiceDateFormat").unwrap_or("MMMM D, YYYY");
            put("date", json!(moment::format(&day, &kit::cut(pattern, 100))));
        }
        None => form.wrong("date", "Write the date as 2026-12-24"),
    }

    let known = |setting: &str, value: String| choices(setting).into_iter().map(|(id, _)| id).find(|id| *id == value);
    match known("defaultCurrency", form.text("currency")) {
        Some(currency) => put("currency", json!(currency)),
        None => form.wrong("currency", "Choose a currency"),
    }
    let locale = known("defaultLocale", form.text("locale")).unwrap_or_else(|| "en-US".into());

    let mut fields = Map::new();
    if screen["tax"] == true {
        if form.text("tax").is_empty() {
            form.wrong("tax", "The tax is needed, or leave it out above");
        }
        if let Some(tax) = form.number("tax") {
            put("tax", tax);
        }
        fields.insert("tax".into(), if form.text("tax_type") == "fixed" { json!(true) } else { json!("%") });
    }
    if let Some(shipping) = form.number("shipping") {
        put("shipping", shipping);
        fields.insert("shipping".into(), json!(true));
    }
    if !fields.is_empty() {
        put("fields", fields.into());
    }
    if let Some(paid) = form.number("amount_paid") {
        put("amount_paid", paid);
    }
    for name in ["ship_to", "payment_terms", "notes", "terms"] {
        let value = form.text(name);
        if !value.is_empty() {
            put(name, json!(value));
        }
    }
    put("items", form.items().into());
    let custom = form.custom_fields();
    if !custom.is_empty() {
        put("custom_fields", custom.into());
    }
    if form.errors.is_empty() { Ok((content.into(), locale)) } else { Err(form.errors) }
}

/// A file name made of the invoice number.
fn file_name(number: &str) -> String {
    let safe: String = number.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).take(100).collect();
    let safe = safe.trim_matches(['.', ' ']);
    let first = safe.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |name: &str| first.strip_prefix(name).is_some_and(|rest| rest.chars().count() == 1);
    // Windows keeps these names for devices.
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&first.as_str()) || numbered("COM") || numbered("LPT");
    match safe {
        "" => "invoice".into(),
        _ if device => format!("invoice {safe}"),
        _ => safe.into(),
    }
}

/// Test builds only write where the test says.
fn downloads() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_PORT_DOWNLOADS").map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    dirs::download_dir()
}

/// Writes a new file. One that is there already is never replaced.
fn save(folder: PathBuf, name: &str, pdf: &[u8]) -> Result<PathBuf, String> {
    use std::io::{ErrorKind, Write};
    std::fs::create_dir_all(&folder).map_err(|_| "The Downloads folder cannot be created")?;
    for attempt in 1..1000 {
        let path = folder.join(if attempt == 1 { format!("{name}.pdf") } else { format!("{name} ({attempt}).pdf") });
        match std::fs::File::options().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if file.write_all(pdf).is_err() {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err("The PDF could not be written. Check the free space of the disk.".into());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err("The PDF cannot be saved in the Downloads folder".into()),
        }
    }
    Err("There are too many invoices with this number in the Downloads folder".into())
}

/// Sends the invoice once and answers the PDF.
async fn generate(content: Value, locale: &str, key: &str) -> Result<Vec<u8>, Fault> {
    let request = web::Request::post("https://invoice-generator.com", content).bearer(key).header("Accept-Language", locale);
    let reply = request.limit(20 * 1024 * 1024).timeout(60).send().await?;
    if reply.ok() && reply.body.starts_with(b"%PDF") {
        return Ok(reply.body);
    }
    match reply.status {
        200..=299 => Err(kit::unreadable(SERVICE)),
        401 | 403 => Err(setup("API Key Not Accepted", "Invoice Generator did not accept the API key. Check it in the extension settings.")),
        status => {
            // The service says what is wrong with an invoice.
            let said = ui::clean_line(text(&reply.json().unwrap_or_default(), "message"), 300);
            if said.is_empty() || said.contains(key) || said.contains('<') {
                Err(kit::refused(status, SERVICE))
            } else {
                Err(Fault::titled("Invoice Not Created", said))
            }
        }
    }
}

fn fields(screen: &Value, payload: &Value, view: &mut View) -> Vec<Value> {
    let preferences = &payload["preferences"];
    let on = |name: &str| preferences[name] != false;
    let default = |name: &str| json!(text(preferences, name));
    let add = |kind: &str, name: &str, title: &str, value: Value, extra: Value| kit::field(kind, &id(screen, name), title, screen, value, extra);
    let line = |name: &str, title: &str, value: Value| add("TextField", name, title, value, json!({}));
    let required = json!({"required": true});
    let options = |setting: &str| json!({"options": choices(setting)});
    let separator = || ui::node("Form.Separator", json!({}), vec![]);
    let mut toggle = |name: &str, label: &str| {
        let callback = view.callback("toggle", name);
        ui::node("Form.Checkbox", json!({"id": id(screen, &format!("include_{name}")), "label": label, "defaultValue": screen[name], "actionId": callback}), vec![])
    };

    let mut all = vec![
        add("TextField", "number", "Invoice Number", default("invoiceNumberPrefix"), required.clone()),
        add("DatePicker", "date", "Date", json!(kit::now().format("%Y-%m-%d").to_string()), json!({"required": true, "placeholder": "2026-12-24"})),
        add("TextField", "from", "From", default("name"), required.clone()),
        toggle("address", "Include Address"),
    ];
    if screen["address"] == true {
        all.push(add("TextArea", "address", "Address", default("address"), json!({"info": "A comma starts a new line"})));
    }
    all.extend([
        add("TextArea", "to", "To", json!(""), required.clone()),
        separator(),
        kit::describe("", "Invoice Details"),
        add("Dropdown", "currency", "Currency", default("defaultCurrency"), options("defaultCurrency")),
        toggle("tax", "Include Tax"),
    ]);
    if screen["tax"] == true {
        all.push(add("Dropdown", "tax_type", "Tax Type", json!("%"), json!({"options": [["%", "Percentage"], ["fixed", "Fixed"]]})));
        all.push(add("TextField", "tax", "Tax", json!(""), required));
    }
    if on("includeShipping") {
        all.push(line("shipping", "Shipping", json!("")));
        all.push(add("TextArea", "ship_to", "Shipping Address", json!(""), json!({})));
    }
    all.extend([separator(), kit::describe("", "Items")]);
    for index in 0..count(screen, "items", 0) {
        let number = index + 1;
        all.push(line(&format!("name_{index}"), &format!("Item {number}"), json!("")));
        all.push(line(&format!("quantity_{index}"), &format!("Quantity {number}"), json!("1")));
        all.push(line(&format!("unit_cost_{index}"), &format!("Unit Cost {number}"), json!("0")));
    }
    all.extend([separator(), kit::describe("", "Additional Content")]);
    if on("includePaymentTerms") {
        all.push(line("payment_terms", "Payment Terms", json!("")));
    }
    if on("includeAmountPaid") {
        all.push(line("amount_paid", "Amount Paid", json!("")));
    }
    all.push(add("TextArea", "notes", "Notes", json!(""), json!({})));
    if !text(preferences, "termsAndConditions").is_empty() {
        all.push(line("terms", "Terms", default("termsAndConditions")));
    }
    all.push(add("Dropdown", "locale", "Language of the Invoice", default("defaultLocale"), options("defaultLocale")));
    all.extend([separator(), kit::describe("", "Custom Fields")]);
    for index in 0..count(screen, "customs", 0) {
        let number = index + 1;
        all.push(line(&format!("cf_name_{index}"), &format!("Name {number}"), json!("")));
        all.push(line(&format!("cf_value_{index}"), &format!("Value {number}"), json!("")));
    }
    all
}

impl App for Invoice {
    fn home(&self, _command: &str, payload: &Value) -> Value {
        let on = |name: &str| payload["preferences"][name] == true;
        json!({"items": 1, "customs": 1, "round": 0, "address": on("defaultIncludeAddress"), "tax": on("defaultIncludeTax")})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, _screen: &mut Value) -> Result<(), Fault> {
        match kit::setting(payload, "apiKey") {
            Some(key) if kit::printable(key) => Ok(()),
            Some(_) => Err(setup("Check Your API Key", "The API key in the settings contains characters that a key never has.")),
            None => Err(setup("Add Your API Key", "Invoice Generator needs an API key. It is free: sign in there and open Settings, Developer, API Keys.")),
        }
    }

    fn draw(&self, screen: &Value, payload: &Value, view: &mut View) -> (String, Value) {
        let mut actions = vec![view.submit("Generate Invoice", "generate", Value::Null)];
        for (title, verb, modifiers, key) in [
            ("Add Item", "add-item", &["cmd"][..], "n"),
            ("Remove Item", "remove-item", &["cmd"], "d"),
            ("Add Custom Field", "add-field", &["cmd", "shift"], "n"),
            ("Remove Custom Field", "remove-field", &["cmd", "shift"], "d"),
            ("Reset Form", "reset", &["cmd"], "r"),
        ] {
            actions.push(view.action(title, verb, Value::Null));
            kit::shortcut(view, modifiers, key);
        }
        ("Generate Invoice".into(), kit::form(fields(screen, payload, view), actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (items, customs) = (count(screen, "items", 0), count(screen, "customs", 0));
        match verb {
            "add-item" => screen["items"] = json!((items + 1).min(MOST_ROWS)),
            "remove-item" => screen["items"] = json!(items.saturating_sub(1)),
            "add-field" => screen["customs"] = json!((customs + 1).min(MOST_ROWS)),
            "remove-field" => screen["customs"] = json!(customs.saturating_sub(1)),
            "toggle" => {
                if let Some(name) = data.as_str().filter(|name| ["address", "tax"].contains(name)) {
                    screen[name] = json!(payload["formValues"]["value"] == true);
                }
            }
            "reset" => {
                let round = screen["round"].as_u64().unwrap_or(0).saturating_add(1);
                *screen = self.home("", payload);
                screen["round"] = json!(round);
            }
            _ => return send(ctx, payload, screen).await,
        }
        Ok(After::Redraw)
    }
}

async fn send(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let key = kit::setting(payload, "apiKey").ok_or_else(|| setup("Add Your API Key", "Put your API key into the extension settings."))?;
    let (content, locale) = match invoice(screen, payload) {
        Ok(ready) => ready,
        Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
    };
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = Value::Null;
    let folder = downloads().ok_or("This computer does not name a Downloads folder")?;
    let number = ui::clean_line(text(&content, "number"), 200);
    let question = format!("invoice-generator.com receives everything in this form and makes a PDF of it.\n\nInvoice {number}\nFor: {}", text(&content, "to"));
    if !kit::confirm(ctx, "Send this invoice?", &question, "Send").await? {
        return Ok(After::Redraw);
    }
    let pdf = generate(content, &locale, key).await?;
    let path = kit::blocking(move || save(folder, &file_name(&number), &pdf)).await??;
    let shown = path.to_string_lossy().into_owned();
    // The file is there, whatever becomes of these two.
    let _ = ctx.host("host.shell.reveal", json!({"path": shown})).await;
    let _ = sdk::open(ctx, &shown).await;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(After::Said(format!("Saved {name} in Downloads")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(extra: Value) -> Value {
        let mut values = json!({
            "number-0": "INV-7", "from-0": "Ada", "to-0": "Bob\nStreet 1", "date-0": "2026-11-02", "currency-0": "EUR", "locale-0": "de-DE",
            "name_0-0": "Work", "quantity_0-0": "1.5", "unit_cost_0-0": "0.1",
        });
        for (name, value) in extra.as_object().unwrap() {
            values[name.as_str()] = value.clone();
        }
        json!({"preferences": {"invoiceDateFormat": "Do MMM YYYY"}, "formValues": values})
    }

    #[test]
    fn numbers_stay_exact() {
        for (raw, sent) in [("0.1", "0.1"), ("1234567890123.45", "1234567890123.45"), ("10", "10"), ("10.00", "10"), ("-5.25", "-5.25"), ("007.5", "7.5"), ("0", "0")] {
            assert_eq!(amount(raw).unwrap().to_string(), sent, "{raw}");
        }
        for bad in ["", ".5", "5.", "1,234.50", "1e5", "NaN", "0x10", "--1", "1.2.3", "٣", "12345678901234.56", "1 000", "$5"] {
            assert!(amount(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_request_follows_the_documentation() {
        let screen = json!({"items": 2, "customs": 1, "tax": true, "address": true});
        let payload = filled(json!({
            "tax-0": "19", "tax_type-0": "%", "shipping-0": "4.90", "ship_to-0": "Dock 2", "address-0": "Street 5, Berlin", "payment_terms-0": "30 days",
            "amount_paid-0": "0.30", "cf_name_0-0": "PO", "cf_value_0-0": "77", "quantity_1-0": "1", "unit_cost_1-0": "0",
        }));
        let (content, locale) = invoice(&screen, &payload).unwrap();
        assert_eq!(locale, "de-DE");
        assert_eq!(
            content,
            json!({
                "number": "INV-7", "from": "Ada\nStreet 5\nBerlin", "to": "Bob\nStreet 1", "date": "2nd Nov 2026", "currency": "EUR", "tax": 19, "shipping": 4.9,
                "fields": {"tax": "%", "shipping": true}, "amount_paid": 0.3, "ship_to": "Dock 2", "payment_terms": "30 days",
                "items": [{"name": "Work", "quantity": 1.5, "unit_cost": 0.1}], "custom_fields": [{"name": "PO", "value": "77"}],
            })
        );
    }

    #[test]
    fn every_mistake_names_its_field() {
        let screen = json!({"items": 2, "customs": 1, "tax": true});
        let payload = filled(json!({"number-0": " ", "date-0": "soon", "currency-0": "XXX", "unit_cost_0-0": "1,5", "quantity_1-0": "2", "shipping-0": "-1", "cf_value_0-0": "x"}));
        let wrong: Vec<String> = invoice(&screen, &payload).unwrap_err().into_iter().map(|(field, _)| field).collect();
        assert_eq!(wrong, ["number-0", "date-0", "currency-0", "tax-0", "shipping-0", "unit_cost_0-0", "name_1-0", "cf_name_0-0"]);
        assert!(invoice(&json!({"items": 0, "customs": 0}), &filled(json!({}))).is_err(), "an invoice without items");
        assert!(invoice(&json!({}), &json!({})).is_err());
    }

    #[test]
    fn names_of_files_are_safe() {
        for (number, name) in [("INV/7:1", "INV-7-1"), ("..\\..\\x", "-..-x"), ("", "invoice"), ("...", "invoice"), ("con", "invoice con"), ("COM1.a", "invoice COM1.a"), ("Счёт 5", "Счёт 5")] {
            assert_eq!(file_name(number), name);
        }
        assert!(file_name(&"я".repeat(1000)).chars().count() == 100);
    }

    #[test]
    fn a_file_is_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let names: Vec<String> = [b"a", b"b"].iter().map(|pdf| save(folder.path().into(), "7", *pdf).unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["7.pdf", "7 (2).pdf"]);
        assert_eq!(std::fs::read(folder.path().join("7.pdf")).unwrap(), b"a");
    }

    #[test]
    fn the_form_offers_the_choices_of_the_settings() {
        assert!(choices("defaultCurrency").iter().any(|(id, _)| id == "USD") && choices("defaultLocale").len() == 5);
    }
}
