//! ViaCEP: a Brazilian address by its postal code, and postal codes by an address.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "https://viacep.com.br/ws";
const NO_STATE: &str = "–";
const STATES: [&str; 28] = [
    NO_STATE, "AC", "AL", "AP", "AM", "BA", "CE", "DF", "ES", "GO", "MA", "MT", "MS", "MG", "PA", "PB", "PR", "PE",
    "PI", "RJ", "RN", "RS", "RO", "RR", "SC", "SP", "SE", "TO",
];

/// The eight digits of "01310-100" or "01310100".
fn code(text: &str) -> Option<String> {
    let text = text.trim();
    let digits = match text.split_once('-') {
        Some((start, end)) if start.len() == 5 => format!("{start}{end}"),
        Some(_) => return None,
        None => text.to_owned(),
    };
    (digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

fn address(data: &Value, extra: bool) -> String {
    let city = format!("{}/{}", ui::text(data, "localidade"), ui::text(data, "uf"));
    let detail = if extra { ui::text(data, "complemento") } else { "" };
    let parts = [ui::text(data, "logradouro"), detail, ui::text(data, "bairro"), &city];
    parts.into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(", ")
}

fn row(view: &mut ui::View, index: usize, title: &str, subtitle: &str, first: (&str, &str), cep: &str) -> Value {
    let place = sdk::encode_form_query(cep);
    let mut actions = vec![view.action(first.0, "copy", first.1)];
    if cfg!(target_os = "macos") {
        actions.push(view.action("Open in Apple Maps", "open", format!("https://maps.apple.com/?q={place}")));
    }
    actions.push(view.action("Open in Google Maps", "open", format!("https://www.google.com/maps?q={place}")));
    ui::list_item(&index.to_string(), title, subtitle, None, actions)
}

async fn find_address(state: &mut Value) {
    let Some(cep) = code(ui::text(state, "query")) else {
        state["result"] = Value::Null;
        return;
    };
    let result = web::Request::get(format!("{SERVICE}/{cep}/json/")).json().await;
    state["result"] = match result {
        Ok(data) if data["erro"] == true || data["erro"] == "true" => json!({"missing": true}),
        Ok(data) if data["localidade"].is_string() => data,
        Ok(_) => json!({"error": "ViaCEP sent an answer this extension cannot read"}),
        Err(error) => json!({"error": error}),
    };
}

fn show_address(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let result = &state["result"];
    let content = if let Some(error) = result["error"].as_str() {
        shared::failure(&mut view, "Could not load the address", error, "", false)
    } else if result["missing"] == true {
        ui::empty("List.EmptyView", "No address found", &format!("There is no CEP {query}."), &[])
    } else if result.is_object() {
        let text = address(result, false);
        row(&mut view, 0, &text, ui::text(result, "cep"), ("Copy Address", &text), ui::text(result, "cep"))
    } else {
        let hint = "A CEP has eight digits, for example 01310-100.";
        ui::empty("List.EmptyView", if query.is_empty() { "Type a CEP" } else { "Type the whole CEP" }, hint, &[])
    };
    let root = shared::search_list(&query, "Search by CEP", vec![content]);
    shared::finish(view, state, "Find Address", root)
}

/// The three fields as sent, and what is wrong with each.
fn check(form: &Value) -> [(&'static str, Option<&'static str>); 3] {
    let text = |key: &str| {
        let length = shared::term(ui::text(form, key)).chars().count();
        // ViaCEP refuses shorter names.
        match length {
            0 => Some("Required"),
            1 | 2 => Some("Type at least three letters"),
            _ => None,
        }
    };
    let state = ui::text(form, "uf");
    let known = state != NO_STATE && STATES.contains(&state);
    [("streetName", text("streetName")), ("city", text("city")), ("uf", (!known).then_some("Required"))]
}

fn form(state: &mut Value, errors: &[(&str, Option<&str>)]) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Find CEP", "find", Value::Null);
    let values = &state["form"];
    let field = |kind: &str, id: &str, title: &str, extra: Value, children: Vec<Value>| {
        let mut props = extra;
        props["id"] = json!(id);
        props["title"] = json!(title);
        props["defaultValue"] = match ui::text(values, id) {
            "" if id == "uf" => json!(NO_STATE),
            text => json!(text),
        };
        if let Some((_, Some(error))) = errors.iter().find(|(name, _)| *name == id) {
            props["error"] = json!(error);
        }
        ui::node(kind, props, children)
    };
    let states = STATES.iter().map(|s| ui::node("Form.Dropdown.Item", json!({"value": s, "title": s}), vec![]));
    let children = vec![
        field("Form.TextField", "streetName", "Street Name", json!({"placeholder": "Avenida Paulista"}), vec![]),
        field("Form.TextField", "city", "City", json!({"placeholder": "São Paulo"}), vec![]),
        field("Form.Dropdown", "uf", "State Code", json!({}), states.collect()),
    ];
    let root = ui::node("Form", json!({"actionIds": [submit]}), children);
    shared::finish(view, state, "Find CEP", root)
}

async fn find_codes(state: &mut Value) {
    let form = &state["form"];
    // A slash would split the address of the request.
    let part = |key: &str| sdk::encode_component(&shared::term(&ui::text(form, key).replace(['/', '\\'], " ")));
    let url = format!("{SERVICE}/{}/{}/{}/json/", part("uf"), part("city"), part("streetName"));
    let result = match web::Request::get(url).send().await {
        Ok(reply) if reply.status == 400 => Err("ViaCEP did not accept this address. Check the names.".into()),
        Ok(reply) => reply.success().and_then(|reply| reply.json()),
        Err(error) => Err(error),
    };
    state["result"] = match result {
        Ok(data) if data.is_array() => json!({"rows": data}),
        Ok(_) => json!({"error": "ViaCEP sent an answer this extension cannot read"}),
        Err(error) => json!({"error": error}),
    };
}

fn show_codes(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let result = &state["result"];
    let found = list(&result["rows"]);
    let mut children = vec![];
    if let Some(error) = result["error"].as_str() {
        children.push(shared::failure(&mut view, "Could not search", error, "", false));
    } else if found.is_empty() {
        let again = [view.action("Change the Address", "back", Value::Null)];
        children.push(ui::empty("List.EmptyView", "No CEP found", "Check the street, the city and the state.", &again));
    } else {
        let title = format!("Results: {} {}", found.len(), if found.len() == 1 { "CEP" } else { "CEPs" });
        let rows = found.iter().take(shared::PAGE).enumerate().map(|(index, data)| {
            let cep = ui::text(data, "cep");
            row(&mut view, index, cep, &address(data, true), ("Copy CEP", cep), cep)
        });
        children.push(ui::section(&title, rows.collect()));
    }
    let back = view.callback("back", Value::Null);
    let props = json!({"searchBarPlaceholder": "Filter results", "searchText": "", "backActionId": back});
    shared::finish(view, state, "Find CEP", ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let by_code = command == "find-address";
    match op {
        RUN if by_code => {
            *state = json!({"query": shared::term(ui::text(&payload["argumentValues"], "cep"))});
            find_address(state).await;
        }
        RUN => *state = json!({"form": {}}),
        SEARCH if by_code => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            if code(ui::text(state, "query")).is_some() {
                shared::pause().await;
            }
            find_address(state).await;
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "refresh" if by_code => find_address(state).await,
                "refresh" => find_codes(state).await,
                "find" => {
                    let sent = &payload["formValues"];
                    let value = |key: &str| shared::term(ui::text(sent, key));
                    let values = json!({"streetName": value("streetName"), "city": value("city"), "uf": value("uf")});
                    let errors = check(&values);
                    state["form"] = values;
                    if errors.iter().any(|(_, error)| error.is_some()) {
                        return Ok(form(state, &errors));
                    }
                    find_codes(state).await;
                }
                "back" => state["result"] = Value::Null,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(match (by_code, state["result"].is_null()) {
        (true, _) => show_address(state),
        (false, true) => form(state, &[]),
        (false, false) => show_codes(state),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_codes_are_looked_up() {
        for good in ["01310100", "01310-100", " 01310-100 "] {
            assert_eq!(code(good).as_deref(), Some("01310100"), "{good}");
        }
        for bad in ["", "0131010", "013101000", "0131-0100", "01310--100", "01310-10a", "٠١٣١٠١٠٠", "жжжж", "😀😀"] {
            assert_eq!(code(bad), None, "{bad}");
        }
    }

    #[test]
    fn empty_parts_of_an_address_are_left_out() {
        let data = json!({"logradouro": "Rua A", "complemento": "lado par", "bairro": " ", "localidade": "Bauru", "uf": "SP"});
        assert_eq!(address(&data, false), "Rua A, Bauru/SP");
        assert_eq!(address(&data, true), "Rua A, lado par, Bauru/SP");
    }

    #[test]
    fn a_form_needs_all_three_fields() {
        let errors = |form: Value| check(&form).map(|(_, error)| error.is_some());
        assert_eq!(errors(json!({"streetName": "Paulista", "city": "São", "uf": "SP"})), [false; 3]);
        assert_eq!(errors(json!({"streetName": "Av", "city": "", "uf": NO_STATE})), [true; 3]);
        assert_eq!(errors(json!({"streetName": "Rua", "city": "Rio", "uf": "XX"})), [false, false, true]);
        assert_eq!(errors(json!({})), [true; 3]);
    }
}
