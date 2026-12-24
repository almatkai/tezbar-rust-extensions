//! CNPJ Lookup: the public record of a Brazilian company, from ReceitaWS. Labels are Portuguese,
//! like the record itself.
use crate::shared::{self, list, ACT, RUN};
use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Fourteen characters without punctuation. Since 2026 the first twelve may be letters.
fn number(raw: &str) -> Option<String> {
    let plain: String = raw.trim().chars().filter(|c| !matches!(c, '.' | '/' | '-')).collect();
    let plain = plain.to_ascii_uppercase();
    let (body, check) = plain.split_at_checked(12)?;
    let valid = check.len() == 2
        && body.bytes().all(|b| b.is_ascii_alphanumeric())
        && check.bytes().all(|b| b.is_ascii_digit());
    valid.then_some(plain)
}

/// "2026-03-01" and "01/03/2026" as "01/03/2026".
fn day(raw: &str) -> String {
    let head = raw.get(..10).unwrap_or_default();
    let date = ["%Y-%m-%d", "%d/%m/%Y"].iter().find_map(|format| NaiveDate::parse_from_str(head, format).ok());
    date.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default()
}

/// A moment in Brasília time, which has had no summer time since 2019.
fn moment(raw: &str) -> String {
    let zone = FixedOffset::west_opt(3 * 3600);
    let time = DateTime::parse_from_rfc3339(raw).ok().zip(zone).map(|(time, zone)| time.with_timezone(&zone));
    time.map(|t| t.format("%d/%m/%Y às %H:%M:%S").to_string()).unwrap_or_default()
}

fn simples(data: &Value) -> String {
    if data["optante"] != true {
        return "Não optante".into();
    }
    let mut text = "Optante".to_owned();
    for (label, key) in [("desde", "data_opcao"), ("atualizado em", "ultima_atualizacao")] {
        let date = day(ui::text(data, key));
        if !date.is_empty() {
            text.push_str(&format!(", {label} {date}"));
        }
    }
    text
}

fn bullets(out: &mut String, title: &str, rows: &Value, left: &str, right: &str) {
    let mut lines = String::new();
    for row in list(rows).iter().take(200) {
        let parts = [ui::text(row, left), ui::text(row, right)].map(|p| ui::escape_markdown(&ui::clean_line(p, 500)));
        let parts: Vec<_> = parts.iter().filter(|p| !p.is_empty()).map(String::as_str).collect();
        if !parts.is_empty() {
            lines.push_str(&format!("- {}\n", parts.join(" · ")));
        }
    }
    if !lines.is_empty() {
        out.push_str(&format!("\n## {title}\n\n{lines}"));
    }
}

fn markdown(data: &Value) -> String {
    let safe = |key: &str| ui::escape_markdown(&ui::clean_line(ui::text(data, key), 500));
    let mut out = format!("# {}\n", safe("nome"));
    if !safe("fantasia").is_empty() {
        out.push_str(&format!("\n{}\n", safe("fantasia")));
    }
    bullets(&mut out, "Atividade econômica principal", &data["atividade_principal"], "code", "text");
    bullets(&mut out, "Atividades econômicas secundárias", &data["atividades_secundarias"], "code", "text");
    bullets(&mut out, "Sócios e administradores", &data["qsa"], "nome", "qual");
    let updated = moment(ui::text(data, "ultima_atualizacao"));
    if !updated.is_empty() {
        out.push_str(&format!("\nÚltima atualização: {updated}\n"));
    }
    out
}

fn street(data: &Value) -> String {
    let parts = ["logradouro", "numero", "complemento"].map(|key| ui::clean_line(ui::text(data, key), 300));
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
}

fn facts(data: &Value) -> Value {
    let text = |key: &str| ui::text(data, key).to_owned();
    let capital = shared::amount(ui::text(data, "capital_social")).map(|a| format!("R$ {a}")).unwrap_or_default();
    let mei = if data["simei"]["optante"] == true { "Optante" } else { "Não enquadrado" };
    let known = |key: &str, value: String| if data[key].is_object() { value } else { String::new() };
    let blank = || ("", String::new());
    shared::facts(
        "Detail",
        &[
            ("CNPJ", text("cnpj")),
            ("Tipo", text("tipo")),
            ("Situação cadastral", text("situacao")),
            ("Data da situação", text("data_situacao")),
            ("Data de abertura", text("abertura")),
            ("Natureza jurídica", text("natureza_juridica")),
            ("Porte", text("porte")),
            ("Capital social", capital),
            blank(),
            ("Endereço", street(data)),
            ("Bairro", text("bairro")),
            ("Município", text("municipio")),
            ("UF", text("uf")),
            ("CEP", text("cep")),
            blank(),
            ("E-mail", text("email")),
            ("Telefone", text("telefone")),
            blank(),
            ("Simples Nacional", known("simples", simples(&data["simples"]))),
            ("MEI", known("simei", mei.to_owned())),
        ],
    )
}

async fn load(raw: &str) -> Value {
    let Some(number) = number(raw) else {
        return json!({"invalid": "A CNPJ has 14 characters, for example 00.000.000/0001-91."});
    };
    let request = web::Request::get(format!("https://receitaws.com.br/v1/cnpj/{number}")).timeout(18);
    let reply = match request.send().await {
        Ok(reply) => reply,
        Err(error) => return json!({"error": error}),
    };
    let body = reply.json().unwrap_or_default();
    // The service explains itself in "message", with status 200 or 400.
    if (reply.ok() || reply.status == 400) && body["status"] == "ERROR" {
        let message = ui::clean_line(ui::text(&body, "message"), 300);
        return match message.as_str() {
            "CNPJ inválido" => json!({"invalid": "The number is not a valid CNPJ. Check its digits."}),
            "" => json!({"error": "ReceitaWS could not look up this CNPJ"}),
            _ => json!({"error": format!("ReceitaWS says: {message}")}),
        };
    }
    if reply.status == 429 {
        return json!({"error": "ReceitaWS allows only a few lookups a minute. Wait a moment, then refresh."});
    }
    match reply.success() {
        Err(error) => json!({"error": error}),
        Ok(_) if body["nome"].is_string() => json!({"company": body}),
        Ok(_) => json!({"error": "ReceitaWS sent an answer this extension cannot read"}),
    }
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let company = &state["result"]["company"];
    let root = if company.is_object() {
        let actions = [
            view.action("Copy CNPJ", "copy", ui::text(company, "cnpj")),
            view.action("Copy Company Name", "copy", ui::text(company, "nome")),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let mut root = ui::node("Detail", json!({"markdown": markdown(company), "actionIds": actions}), vec![]);
        root["metadata"] = facts(company);
        root
    } else {
        let invalid = state["result"]["invalid"].as_str();
        let title = if invalid.is_some() { "Invalid CNPJ" } else { "Could not load the company" };
        let reason = invalid.unwrap_or(ui::text(&state["result"], "error"));
        let mut actions = vec![];
        if invalid.is_none() {
            actions.push(view.action("Refresh", "refresh", Value::Null));
        }
        let text = format!("# {title}\n\n{}", ui::escape_markdown(reason));
        ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![])
    };
    shared::finish(view, state, "CNPJ Information", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let wanted = ui::text(&payload["argumentValues"], "cnpj");
    match op {
        RUN => state["result"] = load(wanted).await,
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            if verb == "refresh" {
                state["result"] = load(wanted).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lose_their_punctuation() {
        assert_eq!(number("00.000.000/0001-91").as_deref(), Some("00000000000191"));
        assert_eq!(number(" 12abc34501de35 ").as_deref(), Some("12ABC34501DE35"));
        for bad in ["", "123", "00.000.000/0001-9", "000000000001911", "0000000000019x", "жжжжжжжжжжжжжж", "😀"] {
            assert_eq!(number(bad), None, "{bad}");
        }
    }

    #[test]
    fn dates_are_brazilian() {
        assert_eq!(day("2026-03-01T10:00:00.000Z"), "01/03/2026");
        assert_eq!(day("01/03/2026"), "01/03/2026");
        assert_eq!(moment("2026-03-01T01:02:03.000Z"), "28/02/2026 às 22:02:03");
        for bad in ["", "99/99/9999", "ontem à noite"] {
            assert_eq!(day(bad), "");
            assert_eq!(moment(bad), "");
        }
    }

    #[test]
    fn the_tax_scheme_is_one_line() {
        let member = json!({"optante": true, "data_opcao": "2007-07-01", "ultima_atualizacao": "x"});
        assert_eq!(simples(&member), "Optante, desde 01/07/2007");
        assert_eq!(simples(&json!({"optante": false})), "Não optante");
    }

    #[test]
    fn a_record_with_gaps_is_shown() {
        assert_eq!(markdown(&json!({"nome": "A*B", "qsa": [{}, {"nome": "Ana"}]})), "# A\\*B\n\n## Sócios e administradores\n\n- Ana\n");
        facts(&json!({}));
    }
}
