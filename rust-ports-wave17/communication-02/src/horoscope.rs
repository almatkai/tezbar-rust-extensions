//! Horoscope: the text of freehoroscopeapi.com for a sign and a day, a week or a month.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://freehoroscopeapi.com/api/v1/get-horoscope";

struct Horoscope {
    period: &'static str,
}

fn read(answer: &Value) -> Result<Value, Fault> {
    let data = &answer["data"];
    let words = ui::bounded(text(data, "horoscope"), 20_000);
    if words.trim().is_empty() {
        return Err(Fault::titled("No Horoscope", "The service has no text for this sign at the moment. Try again later."));
    }
    // Months come as "month", days and weeks as "date".
    let date = ["date", "month", "week"].iter().map(|name| ui::clean_line(text(data, name), 100)).find(|date| !date.is_empty());
    Ok(json!({"text": words.trim(), "date": date}))
}

impl App for Horoscope {
    fn home(&self, payload: &Value) -> Value {
        let given = text(&payload["argumentValues"], "sign").trim();
        let sign = if given.is_empty() { text(&payload["preferences"], "default_sign").trim() } else { given };
        json!({"sign": sign.to_lowercase()})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let sign = text(screen, "sign");
        if sign.is_empty() {
            return Err(Fault::setup("Choose a Sign", "Give a sign when you start the command, or set a default sign in the extension settings."));
        }
        let url = kit::address(&format!("{API}/{}", self.period), &[("sign", sign)]);
        let reply = kit::read(|| Request::get(&url)).await?;
        if reply.status == 400 {
            return Err(Fault::setup("Unknown Sign", format!("The service does not know the sign “{}”. Choose another one in the extension settings.", ui::clean_line(sign, 40))));
        }
        screen["horoscope"] = read(&kit::judge(reply, "The horoscope service")?)?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let found = &screen["horoscope"];
        let (sign, period) = (kit::title_case(text(screen, "sign")), kit::title_case(self.period));
        let words = text(found, "text");
        let markdown = format!("# {} – {period} Horoscope\n\n{}", ui::escape_markdown(&sign), ui::escape_markdown(words));
        let actions = vec![kit::copy(view, "Copy Horoscope", words, "Horoscope copied"), kit::refresh(view)];
        let rows = [("Sign", sign.clone()), ("Period", period.clone()), ("Date", text(found, "date").to_owned())];
        Page::new(format!("{period} Horoscope"), kit::detail(&markdown, &rows, actions))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let period = match command {
        "daily-horoscope" => "daily",
        "weekly-horoscope" => "weekly",
        "monthly-horoscope" => "monthly",
        _ => return Err("Unknown command".into()),
    };
    kit::serve(&Horoscope { period }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read() {
        let found = read(&json!({"data": {"date": "2026-06-10", "horoscope": " Good. "}})).unwrap();
        assert_eq!(found, json!({"text": "Good.", "date": "2026-06-10"}));
        for bad in [json!(null), json!([]), json!({"data": {"horoscope": 5}}), json!({"data": "x"})] {
            assert!(read(&bad).is_err(), "{bad}");
        }
    }
}
