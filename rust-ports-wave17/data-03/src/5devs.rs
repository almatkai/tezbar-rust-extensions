//! Made-up Brazilian test data. Street addresses are real ones from ViaCEP, towns come from IBGE.
#[path = "5devs/documents.rs"]
mod documents;
#[path = "5devs/people.rs"]
mod people;

use crate::chance;
use crate::kit::{array, copy, key, nothing, remember, row, serve, show, text, window, After, App, Call, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "settings";

struct Maker<'a>(&'a str);

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    serve(&Maker(command), ctx, op, payload, state).await
}

/// The states with their capitals.
const STATES: [(&str, &str); 27] = [
    ("AC", "Rio Branco"),
    ("AL", "Maceió"),
    ("AM", "Manaus"),
    ("AP", "Macapá"),
    ("BA", "Salvador"),
    ("CE", "Fortaleza"),
    ("DF", "Brasília"),
    ("ES", "Vitória"),
    ("GO", "Goiânia"),
    ("MA", "São Luís"),
    ("MG", "Belo Horizonte"),
    ("MS", "Campo Grande"),
    ("MT", "Cuiabá"),
    ("PA", "Belém"),
    ("PB", "João Pessoa"),
    ("PE", "Recife"),
    ("PI", "Teresina"),
    ("PR", "Curitiba"),
    ("RJ", "Rio de Janeiro"),
    ("RN", "Natal"),
    ("RO", "Porto Velho"),
    ("RR", "Boa Vista"),
    ("RS", "Porto Alegre"),
    ("SC", "Florianópolis"),
    ("SE", "Aracaju"),
    ("SP", "São Paulo"),
    ("TO", "Palmas"),
];

/// One value. `marks` says that its punctuation goes away without the mask.
fn value(label: &str, icon: &str, value: impl Into<String>, marks: bool) -> Value {
    json!({"label": label, "icon": icon, "value": value.into(), "marks": marks})
}

/// A real street address, found with a common word in the capital of a random state.
async fn address() -> Result<Value, String> {
    // Two tries, because a word can be missing in a town.
    for _ in 0..2 {
        let (state, town) = *chance::pick(&STATES)?;
        let word = chance::pick(&["Santos", "Silva", "Brasil", "Santa", "Maria", "Oliveira", "Central", "Pedro"])?;
        let url = format!("https://viacep.com.br/ws/{state}/{}/{word}/json/", sdk::encode_component(town));
        let found = web::Request::get(url).timeout(7).json().await?;
        let usable: Vec<&Value> = array(&found).iter().filter(|one| !show(&one["cep"]).is_empty() && !show(&one["logradouro"]).is_empty()).collect();
        if usable.is_empty() {
            continue;
        }
        let one = chance::pick(&usable)?;
        let mut rows = vec![
            value("CEP", "🏷", show(&one["cep"]), true),
            value("Street", "🛣", show(&one["logradouro"]), false),
            value("Number", "#️⃣", chance::between(100, 999)?.to_string(), false),
            value("Complement", "➕", show(&one["complemento"]), false),
            value("Neighborhood", "🏘", show(&one["bairro"]), false),
            value("City", "🏙", show(&one["localidade"]), false),
            value("State", "🗺", show(&one["uf"]), false),
        ];
        rows.retain(|row| !text(row, "value").is_empty());
        return Ok(json!(rows));
    }
    Err("ViaCEP knows no street for the words that were tried. Try again.".into())
}

/// A random town of the state from the national statistics office.
async fn town(state: &str) -> Result<String, String> {
    let url = format!("https://servicodados.ibge.gov.br/api/v1/localidades/estados/{state}/municipios");
    let found = web::Request::get(url).timeout(7).json().await?;
    let names: Vec<String> = array(&found).iter().map(|one| show(&one["nome"])).filter(|name| !name.is_empty()).collect();
    chance::pick(&names).cloned()
}

fn section(title: &str, rows: Vec<Value>) -> Value {
    json!({"title": title, "rows": rows})
}

async fn address_section() -> Value {
    match address().await {
        Ok(rows) => json!({"title": "Address", "rows": rows}),
        Err(problem) => json!({"title": "Address", "rows": [], "problem": problem}),
    }
}

fn phone_section() -> Result<Value, String> {
    Ok(section("Phone", vec![value("Phone", "📱", people::phone()?, true)]))
}

fn person() -> Result<Value, String> {
    let one = people::person()?;
    let gender = if one.man { value("Gender", "👨", "Masculino", false) } else { value("Gender", "👩", "Feminino", false) };
    let rows = vec![
        value("Name", "👤", one.name, false),
        value("CPF", "🪪", documents::cpf()?, true),
        value("RG", "🧾", documents::rg()?, true),
        gender,
        value("Birthday", "🎂", one.born.to_string(), false),
        value("Email", "✉️", one.email, false),
        value("Zodiac Sign", "⭐", people::sign(one.born), false),
        value("Father's Name", "👨", one.father, false),
        value("Mother's Name", "👩", one.mother, false),
    ];
    Ok(section("Person", rows))
}

fn company() -> Result<Value, String> {
    let one = people::company()?;
    let rows = vec![
        value("Name", "🏢", one.name, false),
        value("CNPJ", "📄", documents::cnpj()?, true),
        value("State Registration", "🧾", documents::state_registration()?, true),
        value("Opening Date", "📅", one.opened.to_string(), false),
        value("Site", "🌐", one.site, false),
        value("Email", "✉️", one.email, false),
    ];
    Ok(section("Company", rows))
}

async fn vehicle() -> Result<Value, String> {
    let one = people::vehicle()?;
    let (state, capital) = *chance::pick(&STATES)?;
    let icon = if one.kind == "Carro" { "🚗" } else { "🏍" };
    let mut rows = vec![
        value("License Plate", "🔖", documents::plate()?, true),
        value("Renavam", "🧾", documents::renavam()?, true),
        value("Brand", "🏷", one.brand, false),
        value("Model", icon, one.model, false),
        value("Type", icon, one.kind, false),
        value("Year", "📅", one.year.to_string(), false),
        value("Color", "🎨", one.color, false),
        value("Fuel", "⛽", one.fuel, false),
    ];
    let mut city = value("City", "🏙", capital, false);
    match town(state).await {
        Ok(name) => city["value"] = json!(name),
        Err(_) => city["note"] = json!("Capital, the list of towns is unavailable"),
    }
    rows.extend([city, value("State", "🗺", state, false)]);
    Ok(section("Vehicle", rows))
}

fn card() -> Result<Value, String> {
    let one = people::card()?;
    let rows = vec![
        value("Number", "💳", one.number, true),
        value("CVV", "#️⃣", one.code, false),
        value("Brand", "🚩", one.brand, false),
        value("Expiration", "📅", one.expires, false),
        value("Holder", "👤", one.holder, false),
    ];
    Ok(section("Card – made-up test data, not a real card", rows))
}

fn utilities() -> Result<Value, String> {
    let (system, device) = people::system()?;
    let rows = vec![
        value("IPv4", "📶", people::ipv4()?, false),
        value("IPv6", "📶", people::ipv6()?, false),
        value("MAC", "🔌", people::mac()?, false),
        value("Browser", "🧭", people::browser()?, false),
        value("OS", "💿", system, false),
        value("Device", "🖥", device, false),
        value("Timezone", "🕒", people::timezone()?, false),
        value("UUID v1", "#️⃣", people::uuid_v1()?, false),
        value("UUID v4", "#️⃣", people::uuid_v4()?, false),
    ];
    Ok(section("Utils", rows))
}

/// The value as it is shown and copied.
fn shown(one: &Value, mask: bool) -> String {
    let full = text(one, "value");
    if mask || one["marks"] != true { full.into() } else { full.chars().filter(char::is_ascii_alphanumeric).collect() }
}

impl App for Maker<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"list": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["mask"].is_null() {
            // Without the setting the values are shown as at the first start.
            screen["mask"] = json!(sdk::read_store(ctx, STORE).await.is_ok_and(|saved| saved["mask"] == true));
        }
        let sections = match self.0 {
            "empresa" => vec![company()?, address_section().await, phone_section()?],
            "pessoa" => vec![person()?, address_section().await, phone_section()?],
            "endereco" => vec![address_section().await],
            "veiculo" => vec![vehicle().await?],
            "cartao" => vec![card()?],
            _ => vec![utilities()?],
        };
        screen["sections"] = json!(sections);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (title, again) = match self.0 {
            "empresa" => ("Company", "Generate New Company"),
            "pessoa" => ("Person", "Generate New Person"),
            "endereco" => ("Address", "Generate New Address"),
            "veiculo" => ("Vehicle", "Generate New Vehicle"),
            "cartao" => ("Card", "Generate New Card"),
            _ => ("Utilities", "Generate New Utils"),
        };
        let new = view.action(again, "refresh", Value::Null);
        let mut common = vec![new.clone()];
        if self.0 != "uteis" {
            common.push(view.action("Toggle Mask", "mask", Value::Null));
            key(view, "m");
        }
        let (mask, mut sections) = (screen["mask"] == true, vec![]);
        for (index, section) in array(&screen["sections"]).iter().enumerate() {
            let heading = text(section, "title");
            let words = |one: &Value| format!("{heading} {} {} {}", text(one, "label"), text(one, "value"), shown(one, false));
            let (found, _) = window(screen, array(&section["rows"]).iter(), words);
            let mut rows = vec![];
            for one in found {
                let (label, value) = (text(one, "label"), shown(one, mask));
                let mut ids = vec![copy(view, "Copy", &value, &format!("{label} copied"))];
                ids.extend(common.iter().cloned());
                rows.push(row(&format!("{index}-{label}"), &value, label, text(one, "icon"), &[show(&one["note"])], &ids));
            }
            let problem = text(section, "problem");
            if !problem.is_empty() {
                let mut ids = vec![view.action("Try Again", "address", index)];
                ids.extend(common.iter().cloned());
                rows.push(row("address-problem", "Address unavailable", problem, "⚠️", &[], &ids));
            }
            if !rows.is_empty() {
                sections.push(ui::section(heading, rows));
            }
        }
        if sections.is_empty() {
            sections.push(nothing("List", screen, "Nothing Generated", "", &[new]));
        }
        Page::new(title, ui::node("List", json!({}), sections))
    }

    async fn act(&self, ctx: &ExtensionContext, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        if call.verb == "mask" {
            let mask = screen["mask"] != true;
            screen["mask"] = json!(mask);
            remember(ctx, STORE, "mask", json!(mask)).await?;
        } else if let Some(place) = call.data.as_u64().and_then(|n| usize::try_from(n).ok()) {
            if let Some(section) = screen["sections"].as_array_mut().and_then(|all| all.get_mut(place)) {
                *section = address_section().await;
            }
        }
        Ok(After::Redraw)
    }
}
