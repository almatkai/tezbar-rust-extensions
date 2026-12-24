//! Prisma Postgres: temporary databases that need no account, and a list of those made here.
use crate::{
    kit::{self, array, copy, danger, icon, show, tag, text, After, App, Fault, Page, Row, View},
    secret,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "databases";
const SERVICE: &str = "https://create-db-temp.prisma.io/create";
const CLAIM: &str = "https://create-db.prisma.io/claim";
/// How long an unclaimed database exists.
const LIFE_HOURS: i64 = 72;
/// The list is a memory aid, not an archive.
const KEPT: usize = 200;

const REGIONS: [(&str, &str); 6] = [
    ("ap-southeast-1", "Singapore"),
    ("ap-northeast-1", "Tokyo"),
    ("eu-central-1", "Frankfurt"),
    ("eu-west-3", "Paris"),
    ("us-east-1", "N. Virginia"),
    ("us-west-1", "N. California"),
];

fn region(id: &str) -> String {
    REGIONS.iter().find(|r| r.0 == id).map_or_else(|| id.into(), |r| format!("{} ({id})", r.1))
}

fn claim_link(project: &str) -> String {
    format!("{CLAIM}?projectID={}", enc(project))
}

/// The address with which programs connect, preferably the direct one.
fn connection(database: &Value) -> Option<String> {
    let connections = array(&database["connections"]);
    for way in ["direct", "pooled"] {
        let found = connections.iter().map(|c| text(&c["endpoints"][way], "connectionString")).find(|s| !s.is_empty());
        if let Some(found) = found {
            return Some(found.into());
        }
    }
    // An older form of the answer has the parts one by one.
    let parts = &database["apiKeys"][0]["directConnection"];
    let host = Some(text(parts, "host")).filter(|h| !h.is_empty())?;
    let port = parts["port"].as_u64().map(|p| format!(":{p}")).unwrap_or_default();
    let name = Some(text(parts, "database")).filter(|n| !n.is_empty()).unwrap_or("postgres");
    Some(format!("postgresql://{}:{}@{host}{port}/{name}?sslmode=require", enc(text(parts, "user")), enc(text(parts, "pass"))))
}

/// The connection address without its password.
fn masked(address: &str) -> String {
    match url::Url::parse(address) {
        Ok(mut url) => {
            if url.password().is_some() && url.set_password(Some("HIDDEN")).is_err() {
                return "Hidden".into();
            }
            // Accelerate addresses carry their key as a parameter.
            if url.query_pairs().any(|(name, _)| name.contains("key")) {
                url.set_query(Some("HIDDEN"));
            }
            url.into()
        }
        Err(_) => "Hidden".into(),
    }
}

/// Text and color for the time that is left.
fn remaining(expires: &str, now: DateTime<Utc>) -> (String, &'static str) {
    let Some(left) = kit::when(expires).map(|t| t - now) else { return ("Unknown".into(), "orange") };
    let (hours, minutes) = (left.num_hours(), left.num_minutes());
    match (hours, minutes) {
        (_, ..=0) => ("Expired".into(), "red"),
        (0, minutes) => (format!("{minutes} min left"), "orange"),
        (1..=2, minutes) => (format!("{hours} h {} min left", minutes % 60), "orange"),
        (3..=47, _) => (format!("{hours} h left"), "green"),
        _ => (format!("{} days left", hours / 24), "green"),
    }
}

struct Prisma {
    preferences: Value,
    command: String,
}

impl Prisma {
    async fn create(&self, ctx: &ExtensionContext) -> Result<Value, Fault> {
        let region = Some(text(&self.preferences, "defaultRegion")).filter(|r| !r.is_empty()).unwrap_or("us-east-1");
        let now = Utc::now();
        let body = json!({"region": region, "name": now.to_rfc3339_opts(SecondsFormat::Millis, true), "ttlMs": LIFE_HOURS * 3_600_000});
        let reply = kit::write(web::Request::post(SERVICE, body).timeout(60)).await?;
        if reply.status == 429 {
            return Err(Fault::titled("Too Many Databases", "Too many databases were created in a short time. Wait a few minutes and try again."));
        }
        let answer = kit::accepted(reply, |body| show(&body["error"]["message"]))?.json()?;
        if answer["error"].is_object() {
            let why = show(&answer["error"]["message"]);
            return Err(Fault::titled("Not Created", if why.is_empty() { "The service could not create a database.".into() } else { why }));
        }
        let (project, database) = (show(&answer["data"]["id"]), &answer["data"]["database"]);
        let address = connection(database).filter(|_| !project.is_empty()).ok_or("The service sent no connection details.")?;
        let place = Some(text(&database["region"], "id")).filter(|r| !r.is_empty()).unwrap_or(region);
        let mut entry = json!({
            "id": project, "title": show(&database["name"]), "region": place,
            "expires": (now + Duration::hours(LIFE_HOURS)).to_rfc3339_opts(SecondsFormat::Secs, true),
        });
        let brief = entry.clone();
        let sealed = secret::keep(&mut entry, &address).is_ok();
        let kept = sealed
            && kit::edit_list(ctx, STORE, move |list| {
                list.insert(0, entry);
                list.truncate(KEPT);
                Ok(())
            })
            .await
            .is_ok();
        // The database exists either way, so its address has to be shown.
        Ok(json!({"entry": brief, "address": address, "unsaved": !kept}))
    }

    fn draw_made(screen: &Value, view: &mut View) -> Page {
        let (entry, address) = (&screen["made"]["entry"], text(&screen["made"], "address"));
        let shown = screen["shown"] == true;
        let link = claim_link(text(entry, "id"));
        let actions = vec![
            copy(view, "Copy Connection String", address, "Connection string copied"),
            view.action("Claim Database", "open", link.as_str()),
            copy(view, "Copy Claim URL", &link, "Claim URL copied"),
            view.action(if shown { "Hide Password" } else { "Show Password" }, "put", json!({"shown": !shown})),
            view.action("Show All Databases", "push", json!({"name": "list"})),
        ];
        let mut markdown = format!("# Your Database Is Ready\n\n{}\n\n", kit::code(&if shown { address.into() } else { masked(address) }, 4000));
        markdown.push_str("It is deleted after 72 hours. To keep it, open the claim page and add it to a free Prisma account.");
        if screen["made"]["unsaved"] == true {
            markdown.push_str("\n\n**It could not be added to the list of databases.** Copy the connection string now.");
        }
        let (left, _) = remaining(text(entry, "expires"), Utc::now());
        let rows = [
            ("Name", show(&entry["title"])),
            ("Region", region(text(entry, "region"))),
            ("Deleted", kit::stamp(&entry["expires"])),
            ("Time Left", left),
            ("Project ID", show(&entry["id"])),
            ("Claim URL", link.clone()),
        ];
        Page::new("New Database", kit::detail(&markdown, &rows, actions))
    }

    fn draw_list(screen: &Value, view: &mut View) -> Page {
        let new = view.action("Create Database", "push", json!({"name": "create"}));
        kit::key(view, "n");
        let rows = array(&screen["rows"]);
        let clear = (!rows.is_empty()).then(|| danger(view, "Clear List", "clear", Value::Null));
        let children: Vec<Value> = rows
            .iter()
            .map(|entry| {
                let (id, name) = (text(entry, "id"), text(entry, "title"));
                let (left, color) = remaining(text(entry, "expires"), Utc::now());
                let link = claim_link(id);
                let mut actions = vec![];
                if left != "Expired" {
                    actions.push(view.action("Copy Connection String", "copy-address", json!({"id": id})));
                    actions.push(view.action("Claim Database", "open", link.as_str()));
                    actions.push(copy(view, "Copy Claim URL", &link, "Claim URL copied"));
                }
                actions.push(copy(view, "Copy Project ID", id, "Project ID copied"));
                actions.push(new.clone());
                actions.push(danger(view, "Remove From List", "remove", json!({"id": id, "title": name})));
                actions.extend(clear.clone());
                Row { id, title: name, subtitle: &region(text(entry, "region")), icon: icon("coin", if color == "red" { "red" } else { "blue" }), accessories: vec![tag(left, color)], actions, ..Row::default() }.build()
            })
            .collect();
        let children = if children.is_empty() { vec![ui::empty("List.EmptyView", "No Databases", "Databases created with this extension appear here.", &[new])] } else { children };
        Page::new("Prisma Postgres", kit::list(children, json!({"searchBarPlaceholder": "Search databases"})))
    }
}

impl App for Prisma {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": if self.command == "list-databases" { "list" } else { "create" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["name"] == "list" {
            screen["rows"] = array(&sdk::read_store(ctx, STORE).await?["list"]).iter().map(secret::without).collect();
        } else if screen["made"].is_null() {
            // One database per opening: going back here must not make another.
            screen["made"] = self.create(ctx).await?;
            screen["changed"] = json!(true);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["name"] == "list" { Self::draw_list(screen, view) } else { Self::draw_made(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "copy-address" => {
                let store = sdk::read_store(ctx, STORE).await?;
                let entry = array(&store["list"]).iter().find(|e| e["id"] == data["id"]).ok_or("This entry was removed")?;
                let address = secret::recall(entry).ok_or("The saved connection string cannot be read on this account.")?;
                ui::checked(sdk::copy(ctx, &address).await?, "Tezbar could not write to clipboard")?;
                Ok(After::Said("Connection String Copied".into(), text(entry, "title").into()))
            }
            "remove" => {
                let title = text(&data, "title").to_owned();
                if !kit::confirm(ctx, &format!("Remove {title} from the list?"), "The database itself stays until it expires, but its connection string is forgotten here.", "Remove").await? {
                    return Ok(After::Stay);
                }
                kit::edit_list(ctx, STORE, move |list| {
                    list.retain(|e| e["id"] != data["id"]);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Removed From List".into(), title))
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear the whole list?", "The databases stay until they expire, but their connection strings are forgotten here.", "Clear").await? {
                    return Ok(After::Stay);
                }
                kit::edit_list(ctx, STORE, |list| {
                    list.clear();
                    Ok(())
                })
                .await?;
                Ok(After::Changed("List Cleared".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Prisma { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_are_found_in_every_form() {
        let end = |way: &str, s: &str| json!({"connections": [{"endpoints": {}}, {"endpoints": {way: {"connectionString": s}}}]});
        assert_eq!(connection(&end("direct", "postgres://d")).as_deref(), Some("postgres://d"));
        assert_eq!(connection(&end("pooled", "postgres://p")).as_deref(), Some("postgres://p"));
        let old = json!({"apiKeys": [{"directConnection": {"user": "u@x", "pass": "p/ş", "host": "db.prisma.io", "port": 5432}}]});
        assert_eq!(connection(&old).as_deref(), Some("postgresql://u%40x:p%2F%C5%9F@db.prisma.io:5432/postgres?sslmode=require"));
        assert_eq!(connection(&json!({"apiKeys": [{"directConnection": null}]})), None);
    }

    #[test]
    fn passwords_are_masked() {
        let shown = masked("postgres://user:s3cret@db.prisma.io:5432/postgres?sslmode=require");
        assert!(!shown.contains("s3cret") && shown.contains("db.prisma.io:5432/postgres?sslmode=require"), "{shown}");
        assert!(!masked("prisma+postgres://accelerate.prisma-data.net/?api_key=s3cret").contains("s3cret"));
        assert_eq!(masked("s3cret"), "Hidden");
    }

    #[test]
    fn the_time_left_is_told() {
        let now = kit::when("2026-01-01T00:00:00Z").unwrap();
        for (expires, wanted, color) in [
            ("2025-12-31T23:59:00Z", "Expired", "red"),
            ("2026-01-01T00:20:00Z", "20 min left", "orange"),
            ("2026-01-01T02:30:00Z", "2 h 30 min left", "orange"),
            ("2026-01-01T10:00:00Z", "10 h left", "green"),
            ("2026-01-04T00:00:00Z", "3 days left", "green"),
            ("bad", "Unknown", "orange"),
        ] {
            assert_eq!(remaining(expires, now), (wanted.to_owned(), color));
        }
    }
}
