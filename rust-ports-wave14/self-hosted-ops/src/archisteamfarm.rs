//! ArchiSteamFarm: the bots of one ASF instance, and their Steam Guard codes.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, text, After, App, Fault, Page, Row, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NAME: &str = "ASF";

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let raw = Some(text(preferences, "asfUrl").trim()).filter(|u| !u.is_empty()).unwrap_or("http://localhost:1242");
    let base = api::address(raw, NAME)?;
    let password = if text(preferences, "ipcPassword").trim().is_empty() {
        String::new()
    } else {
        api::key(preferences, "ipcPassword", NAME, "IPC password")?
    };
    Ok(Api::new(NAME, base, "Authentication", password))
}

/// ASF wraps every answer and can report a failure with status 200.
fn result(mut answer: Value) -> Result<Value, Fault> {
    if answer["Success"] == true {
        return Ok(answer.get_mut("Result").map(Value::take).unwrap_or_default());
    }
    let said = ui::clean_line(text(&answer, "Message"), 250);
    Err(Fault::titled("ASF Refused", if said.is_empty() { "ASF reported a failure without a reason.".into() } else { said }))
}

struct Asf {
    api: Result<Api, Fault>,
    codes: bool,
}

/// Newer versions send the id as text as well, because it does not fit a JavaScript number.
fn steam_id(bot: &Value) -> String {
    let id = [&bot["s_SteamID"], &bot["SteamID"]].into_iter().map(id).find(|id| !id.is_empty()).unwrap_or_default();
    if id == "0" { String::new() } else { id }
}

fn avatar(bot: &Value) -> Option<Value> {
    let hash = text(bot, "AvatarHash");
    let valid = hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| json!({"source": format!("https://avatars.steamstatic.com/{hash}_full.jpg"), "mask": "circle"}))
}

/// `1.03:20:00` as "1 day 3 h 20 min".
fn duration(raw: &str) -> String {
    let (days, clock) = raw.split_once('.').filter(|(d, _)| !d.contains(':')).unwrap_or(("0", raw));
    let mut parts = clock.split(':').map(|p| p.parse::<u32>().ok());
    let (Ok(days), Some(Some(hours)), Some(Some(minutes))) = (days.parse::<u32>(), parts.next(), parts.next()) else {
        return raw.to_owned();
    };
    let shown: Vec<String> = [(days, if days == 1 { "day" } else { "days" }), (hours, "h"), (minutes, "min")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n} {unit}"))
        .collect();
    if shown.is_empty() { "Less than a minute".into() } else { shown.join(" ") }
}

impl Asf {
    fn bot(&self, bot: &Value, view: &mut View) -> Value {
        let name = text(bot, "BotName");
        let online = bot["IsConnectedAndLoggedOn"] == true;
        let running = bot["KeepRunning"] == true;
        let farmer = &bot["CardsFarmer"];
        let paused = farmer["Paused"] == true;
        let icon = avatar(bot).unwrap_or_else(|| {
            if online { kit::icon("check-circle-16", "green") } else { kit::icon("x-mark-circle-16", "red") }
        });
        let send = |what: &str| json!({"bot": name, "do": what});
        let actions = if self.codes {
            vec![view.action("Copy 2FA Code", "code", name), kit::refresh(view)]
        } else {
            vec![
                if paused {
                    view.action("Resume Farming", "bot", send("Resume"))
                } else {
                    view.action("Pause Farming", "bot", send("Pause"))
                },
                if running {
                    kit::danger(view, "Stop Bot", "bot", send("Stop"))
                } else {
                    view.action("Start Bot", "bot", send("Start"))
                },
                kit::refresh(view),
            ]
        };
        let mut row = Row {
            id: name,
            title: name,
            subtitle: if self.codes { text(bot, "Nickname") } else { "" },
            icon,
            accessories: if self.codes { vec![kit::tag(if online { "Online" } else { "Offline" }, if online { "green" } else { "red" })] } else { vec![] },
            actions,
            ..Row::default()
        }
        .build();
        if !self.codes {
            let mut rows = vec![
                ("Bot", name.to_owned()),
                ("Nickname", text(bot, "Nickname").to_owned()),
                ("Steam ID", steam_id(bot)),
                ("Connection", if online { "Online" } else { "Offline" }.into()),
                ("State", if running { "Running" } else { "Stopped" }.into()),
                ("Farming", if paused { "Paused" } else { "Not paused" }.into()),
            ];
            let games = array(&farmer["CurrentGamesFarming"]);
            rows.extend(games.iter().take(50).map(|g| (text(g, "GameName"), format!("{} cards left", id(&g["CardsRemaining"])))));
            if !games.is_empty() {
                rows.push(("Time Remaining", duration(text(farmer, "TimeRemaining"))));
            }
            kit::aside(&mut row, "", &rows);
        }
        row
    }
}

impl App for Asf {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let bots = result(api.get("Api/Bot/ASF").await?)?;
        let mut rows: Vec<Value> = bots.as_object().into_iter().flatten().map(|(_, bot)| bot.clone()).collect();
        rows.sort_by_key(|bot| text(bot, "BotName").to_lowercase());
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |b| format!("{} {}", text(b, "BotName"), text(b, "Nickname")));
        let bots: Vec<Value> = window.rows.iter().map(|bot| self.bot(bot, view)).collect();
        let title = if self.codes { "Copy 2FA Code" } else { "ASF Dashboard" };
        let mut children = vec![];
        if !bots.is_empty() {
            children.push(kit::section("Bots", window.total, bots));
        }
        if self.codes {
            if window.is_empty() {
                let ids = [kit::refresh(view)];
                children = vec![window.nothing("No Bots", "This ASF instance has no bots.", &ids)];
            }
            return Page::new(title, window.list("Search bots", children, json!({})));
        }
        let query = text(screen, "query").to_lowercase();
        let commands: Vec<Value> = [
            ("update", "Update ASF", "download-16", "Installs a new version if there is one, then restarts ASF."),
            ("restart", "Restart ASF", "power-16", "All bots go offline until ASF is back."),
        ]
        .into_iter()
        .filter(|(_, title, ..)| query.split_whitespace().all(|w| title.to_lowercase().contains(w)))
        .map(|(command, title, icon, about)| {
            let actions = vec![
                kit::danger(view, title, "command", json!({"command": command, "title": title, "about": about})),
                kit::refresh(view),
            ];
            let mut row = Row { id: command, title, icon: kit::icon(icon, "primaryText"), actions, ..Row::default() }.build();
            kit::aside(&mut row, about, &[]);
            row
        })
        .collect();
        let mut extra = json!({"isShowingDetail": true});
        if !commands.is_empty() {
            children.push(ui::section("Whole Instance", commands));
        }
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children = vec![window.nothing("No Bots", "This ASF instance has no bots.", &ids)];
            extra = json!({});
        }
        Page::new(title, window.list("Search bots and commands", children, extra))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        match verb {
            "code" => {
                let name = data.as_str().unwrap_or_default();
                let mut answer = result(api.get(&format!("Api/Bot/{}/TwoFactorAuthentication/Token", segment(name))).await?)?;
                let own = answer.get_mut(name).map(Value::take).unwrap_or_default();
                let missing = || Fault::titled("No 2FA Code", format!("{name} has no authenticator in ASF."));
                let code = result(own).map_err(|_| missing())?;
                let code = code.as_str().filter(|c| !c.is_empty()).ok_or_else(missing)?;
                Ok(After::Reply(ui::copy_text(ctx, code, &format!("Copied the 2FA code of {name}")).await?))
            }
            "bot" => {
                let (name, what) = (text(&data, "bot"), text(&data, "do"));
                if what == "Stop" && !kit::confirm(ctx, &format!("Stop {name}?"), "The bot logs off and stops farming.", "Stop").await? {
                    return Ok(After::Stay);
                }
                let body = if what == "Pause" { json!({"Permanent": true, "ResumeInSeconds": 0}) } else { json!({}) };
                result(api.write(Method::POST, &format!("Api/Bot/{}/{what}", segment(name)), Some(body)).await?)?;
                let done = match what {
                    "Pause" => "Paused farming",
                    "Resume" => "Resumed farming",
                    "Stop" => "Stopped",
                    _ => "Started",
                };
                Ok(After::Changed(format!("{done}: {name}"), String::new()))
            }
            "command" => {
                if !kit::confirm(ctx, &format!("{}?", text(&data, "title")), text(&data, "about"), "Continue").await? {
                    return Ok(After::Stay);
                }
                let answer = result(api.write(Method::POST, "Api/Command", Some(json!({"Command": data["command"]}))).await?)?;
                // The instance may be going down now, so the list is not fetched again.
                Ok(After::Said(format!("{}: accepted", text(&data, "title")), ui::clean_line(answer.as_str().unwrap_or_default(), 300)))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Asf { api: connect(&payload["preferences"]), codes: command == "copy-2fa" };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_unwrapped() {
        assert_eq!(result(json!({"Success": true, "Result": {"a": 1}})).unwrap(), json!({"a": 1}));
        assert_eq!(result(json!({"Success": true})).unwrap(), Value::Null);
        assert_eq!(result(json!({"Success": false, "Message": "Нет бота"})).unwrap_err().message, "Нет бота");
        assert!(result(json!([1])).is_err() && result(Value::Null).is_err());
    }

    #[test]
    fn times_and_ids_are_readable() {
        assert_eq!(duration("1.03:20:00"), "1 day 3 h 20 min");
        assert_eq!(duration("00:45:10"), "45 min");
        assert_eq!(duration("00:00:10"), "Less than a minute");
        assert_eq!(duration("soon"), "soon");
        assert_eq!(steam_id(&json!({"SteamID": 76561198000000001u64})), "76561198000000001");
        assert_eq!(steam_id(&json!({"SteamID": 1, "s_SteamID": "76561198000000002"})), "76561198000000002");
        assert_eq!(steam_id(&json!({"SteamID": 0})), "");
    }

    #[test]
    fn only_a_real_hash_becomes_an_address() {
        assert!(avatar(&json!({"AvatarHash": "a".repeat(40)})).is_some());
        assert!(avatar(&json!({"AvatarHash": "../x"})).is_none() && avatar(&json!({})).is_none());
    }

    #[test]
    fn the_address_has_a_default_and_the_password_is_optional() {
        assert_eq!(connect(&json!({"asfUrl": " "})).unwrap().base, "http://localhost:1242");
        assert!(connect(&json!({"asfUrl": "asf.local"})).is_err());
    }
}
