//! HomeBox: statistics, items, labels and locations of a home inventory.
//!
//! HomeBox renamed its interface: labels are tags now, and items and locations are both
//! "entities". This port asks for the new names first and falls back to the old ones.
use crate::kit::{self, text, After, App, Fault, Page, Row, Tokens, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const NAME: &str = "HomeBox";
const PAGE: u64 = 50;

static TOKENS: Tokens = Tokens::new();

struct Server {
    base: String,
    user: String,
    password: String,
}

struct HomeBox {
    server: Result<Server, Fault>,
    command: String,
}

/// This server does not have the address: nothing there, or the web page instead of data.
fn unknown(result: &Result<Reply, Fault>) -> bool {
    match result {
        Ok(reply) => reply.status != 204 && reply.json().is_err(),
        Err(fault) => matches!(fault.status, 404 | 405),
    }
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        Ok(Self {
            base: kit::base_address(text(&payload["preferences"], "url"), NAME)?,
            user: kit::required(payload, "username", "user name", NAME)?,
            password: kit::required(payload, "password", "password", NAME)?,
        })
    }

    async fn token(&self) -> Result<String, Fault> {
        let account = [self.base.as_str(), &self.user, &self.password];
        if let Some(token) = TOKENS.get(account) {
            return Ok(token);
        }
        let body = json!({"username": self.user, "password": self.password, "stayLoggedIn": true});
        let request = Request::post(format!("{}/api/v1/users/login", self.base), body).allow_http().header("Accept", "application/json");
        let reply = kit::json(request, NAME, &[&self.password]).await?;
        let token = text(&reply, "token").replace('"', "").trim().to_owned();
        if token.is_empty() || !token.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return Err(kit::unreadable(NAME));
        }
        TOKENS.put(account, Some(token.clone()));
        Ok(token)
    }

    /// Signs in when needed, and once more when the token has expired.
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Reply, Fault> {
        let mut retry = true;
        loop {
            let token = self.token().await?;
            let request = Request::new(method.clone(), format!("{}/api/v1/{path}", self.base))
                .allow_http()
                .header("Accept", "application/json")
                .header("Authorization", &token)
                .body(body.clone().map_or(Body::Empty, Body::Json));
            match kit::call(request, NAME, &[&self.password, &token]).await {
                Err(fault) if fault.status == 401 => {
                    TOKENS.put([&self.base, &self.user, &self.password], None);
                    if !std::mem::take(&mut retry) {
                        return Err(fault);
                    }
                }
                result => return result,
            }
        }
    }

    /// The first of these addresses the server knows, and which one it was.
    async fn first(&self, paths: &[String]) -> Result<(usize, Value), Fault> {
        for (index, path) in paths.iter().enumerate() {
            let result = self.send(Method::GET, path, None).await;
            if !unknown(&result) {
                return Ok((index, result?.json().map_err(|_| kit::unreadable(NAME))?));
            }
        }
        Err(kit::unreadable(NAME))
    }

    /// Labels and the name of their list on this server.
    async fn labels(&self) -> Result<(Vec<Value>, &'static str), Fault> {
        let (index, reply) = self.first(&["tags".into(), "labels".into()]).await?;
        let rows = kit::listed(&reply, "", NAME)?;
        Ok((rows.iter().filter_map(plain).collect(), if index == 0 { "tags" } else { "labels" }))
    }

    /// Locations, and on a new server the id of the ordinary item type.
    async fn locations(&self) -> Result<(Vec<Value>, Option<String>, bool), Fault> {
        let (index, reply) = self.first(&["entity-types".into(), "locations".into()]).await?;
        let reply = kit::listed(&reply, "", NAME)?;
        if index == 1 {
            return Ok((reply.iter().filter_map(plain).collect(), None, false));
        }
        let (places, things): (Vec<&Value>, Vec<&Value>) = reply.iter().partition(|kind| kind["isLocation"] == true);
        let item = things.first().map(|kind| text(kind, "id").to_owned());
        if places.is_empty() {
            return Ok((vec![], item, true));
        }
        let mut path = String::from("entities?page=1&pageSize=500&orderBy=name");
        for kind in places {
            path.push_str(&format!("&entityTypeIds={}", kit::part(text(kind, "id"))));
        }
        let (_, list) = self.first(&[path]).await?;
        Ok((kit::listed(&list, "items", NAME)?.iter().filter_map(plain).collect(), item, true))
    }
}

fn plain(raw: &Value) -> Option<Value> {
    let id = text(raw, "id");
    (!id.is_empty()).then(|| {
        json!({"id": id, "name": text(raw, "name"), "description": text(raw, "description"), "color": text(raw, "color"), "count": raw["itemCount"].as_u64()})
    })
}

fn names(raw: &Value) -> Vec<String> {
    let tags = if raw["tags"].is_array() { &raw["tags"] } else { &raw["labels"] };
    kit::array(tags).iter().map(|tag| ui::clean_line(text(tag, "name"), 100)).filter(|name| !name.is_empty()).collect()
}

fn item_row(raw: &Value) -> Option<Value> {
    let id = text(raw, "id");
    (!id.is_empty() && raw["entityType"]["isLocation"] != true).then(|| {
        let place = [&raw["parent"], &raw["location"]].iter().map(|p| text(p, "name")).find(|name| !name.is_empty()).unwrap_or_default();
        json!({
            "id": id, "name": text(raw, "name"), "description": text(raw, "description"), "quantity": raw["quantity"],
            "insured": raw["insured"] == true, "price": raw["purchasePrice"].as_f64().unwrap_or(0.0), "labels": names(raw), "place": place,
        })
    })
}

fn money(value: f64) -> String {
    format!("{value:.2}")
}

/// A day, or nothing for the "0001-01-01" HomeBox uses for "never".
fn day(raw: &Value) -> String {
    let day = raw.as_str().and_then(|s| s.get(..10)).unwrap_or_default();
    let real = day.parse::<chrono::NaiveDate>().is_ok() && !day.starts_with("0001");
    if real { day.to_owned() } else { String::new() }
}

fn log_table(log: &[Value]) -> String {
    if log.is_empty() {
        return "No maintenance is recorded.".into();
    }
    let mut out = String::from("| Task | Planned | Done |\n|---|---|---|\n");
    for entry in log.iter().take(200) {
        let name = ui::escape_markdown(&ui::clean_line(text(entry, "name"), 200));
        out.push_str(&format!("| {name} | {} | {} |\n", day(&entry["scheduledDate"]), day(&entry["completedDate"])));
    }
    out
}

impl HomeBox {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    fn draw_items(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let ids = vec![
                    view.action("View Item", "push", json!({"view": "item", "id": row["id"], "name": row["name"], "path": screen["path"]})),
                    kit::button(view, "Create Item", "push", json!({"view": "new-item"}), "n"),
                    kit::danger(view, "Delete Item", "delete-item", row.clone()),
                    kit::refresh(view),
                ];
                let labels = kit::array(&row["labels"]).len() as u64;
                let quantity = kit::show(&row["quantity"]);
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    subtitle: text(row, "place"),
                    accessories: vec![
                        kit::note(if quantity.is_empty() { quantity } else { format!("{quantity} pcs") }),
                        kit::note(if row["insured"] == true { "Insured" } else { "" }),
                        kit::note(money(row["price"].as_f64().unwrap_or(0.0))),
                        kit::note(if labels > 0 { kit::count(labels, "label") } else { String::new() }),
                    ],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [view.action("Create Item", "push", json!({"view": "new-item"})), kit::refresh(view)];
            let searched = !text(screen, "query").trim().is_empty();
            rows.push(kit::nothing(if searched { "Nothing Found" } else { "No Items" }, "Items of your inventory appear here.", &ids));
        }
        Page::new("Items", kit::paged(kit::list(rows, kit::server_search("Search items")), screen))
    }

    fn draw_item(&self, screen: &Value, view: &mut View) -> Page {
        let item = &screen["item"];
        let mut details = Row { id: "details", title: "Details", actions: vec![kit::refresh(view)], ..Row::default() }.build();
        let labels = names(item).join(", ");
        let rows = [
            ("Labels", labels),
            ("Quantity", kit::show(&item["quantity"])),
            ("Purchase Price", item["purchasePrice"].as_f64().map(money).unwrap_or_default()),
            ("Serial Number", kit::show(&item["serialNumber"])),
            ("Model Number", kit::show(&item["modelNumber"])),
            ("Manufacturer", kit::show(&item["manufacturer"])),
            ("Insured", kit::show(&item["insured"])),
            ("Archived", kit::show(&item["archived"])),
            ("Notes", kit::show(&item["notes"])),
            ("Asset ID", kit::show(&item["assetId"])),
        ];
        kit::aside(&mut details, &ui::escape_markdown(&ui::bounded(text(item, "description"), 20_000)), &rows);
        let mut log = Row { id: "maintenance", title: "Maintenance", actions: vec![kit::refresh(view)], ..Row::default() }.build();
        kit::aside(&mut log, &log_table(kit::array(&screen["log"])), &[]);
        Page::new(text(screen, "name"), kit::list(vec![details, log], json!({"isShowingDetail": true})))
    }

    /// Labels and locations: lists that come whole and are filtered by the app.
    fn draw_plain(&self, screen: &Value, view: &mut View) -> Page {
        let labels = text(screen, "view") == "labels";
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let mut ids = vec![];
                if labels {
                    ids.push(view.action("Create Label", "push", json!({"view": "new-label", "path": screen["path"]})));
                    ids.push(kit::danger(view, "Delete Label", "delete-label", row.clone()));
                } else {
                    ids.push(kit::copy(view, "Copy Name", text(row, "name"), "Name copied"));
                }
                ids.push(kit::refresh(view));
                let color = text(row, "color");
                Row {
                    id: text(row, "id"),
                    title: text(row, "name"),
                    subtitle: text(row, "description"),
                    icon: kit::icon("Circle", if color.starts_with('#') { color } else { "SecondaryText" }),
                    accessories: vec![kit::note(row["count"].as_u64().map(|n| kit::count(n, "item")).unwrap_or_default())],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let (title, hint) = if labels { ("Labels", "Search labels") } else { ("Locations", "Search locations") };
        if rows.is_empty() {
            let mut ids = vec![kit::refresh(view)];
            if labels {
                ids.insert(0, view.action("Create Label", "push", json!({"view": "new-label", "path": screen["path"]})));
            }
            rows.push(kit::nothing(&format!("No {title}"), "HomeBox sent an empty list.", &ids));
        }
        Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": hint})))
    }

    fn draw_new_item(&self, screen: &Value, view: &mut View) -> Page {
        let submit = view.submit("Create Item", "create-item", Value::Null);
        let mut places = vec![json!(["", "No location"])];
        places.extend(kit::array(&screen["locations"]).iter().map(|l| json!([l["id"], l["name"]])));
        // The picker shows its values, so the names are the values.
        let labels: Vec<Value> = kit::array(&screen["labels"]).iter().map(|l| json!([l["name"], l["name"]])).collect();
        let mut fields = vec![
            kit::field("Dropdown", "locationId", "Location", screen, json!(""), json!({"options": places})),
            kit::field("TextField", "name", "Name", screen, json!(""), json!({})),
            kit::field("TextField", "quantity", "Quantity", screen, json!("1"), json!({})),
            kit::field("TextArea", "description", "Description", screen, json!(""), json!({})),
        ];
        if !labels.is_empty() {
            fields.push(kit::field("TagPicker", "labelIds", "Labels", screen, json!([]), json!({"options": labels})));
        }
        Page::new("Create Item", kit::form(fields, vec![submit]))
    }
}

/// The checks HomeBox makes itself.
fn check_text(name: &str, longest: usize, description: &str) -> Vec<(&'static str, String)> {
    let mut wrong = vec![];
    if name.is_empty() {
        wrong.push(("name", "Enter a name".to_owned()));
    } else if name.chars().count() > longest {
        wrong.push(("name", format!("The name may have up to {longest} characters")));
    }
    if description.chars().count() > 1000 {
        wrong.push(("description", "The description may have up to 1000 characters".to_owned()));
    }
    wrong
}

impl App for HomeBox {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "home" => json!({"view": "home"}),
            "search-labels" => json!({"view": "labels"}),
            "search-locations" => json!({"view": "locations"}),
            _ => json!({"view": "items", "server": true}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        match text(screen, "view") {
            "home" => {
                let (_, stats) = server.first(&["groups/statistics".into()]).await?;
                if !stats["totalItems"].is_number() {
                    return Err(kit::unreadable(NAME));
                }
                screen["stats"] = stats;
            }
            "labels" => {
                let (rows, path) = server.labels().await?;
                screen["rows"] = json!(rows);
                screen["path"] = json!(path);
            }
            "locations" => screen["rows"] = json!(server.locations().await?.0),
            "item" => {
                let path = if text(screen, "path") == "items" { "items" } else { "entities" };
                let id = kit::part(text(screen, "id"));
                screen["item"] = server.first(&[format!("{path}/{id}")]).await?.1;
                screen["log"] = server.first(&[format!("{path}/{id}/maintenance?status=both")]).await?.1;
            }
            "new-item" => {
                let (locations, kind, new) = server.locations().await?;
                screen["locations"] = json!(locations);
                screen["kind"] = json!(kind);
                screen["path"] = json!(if new { "entities" } else { "items" });
                screen["labels"] = json!(server.labels().await?.0);
            }
            "new-label" => {}
            _ => {
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
                let query = format!("q={}&page={page}&pageSize={PAGE}", kit::part(text(screen, "query").trim()));
                let (index, reply) = server.first(&[format!("entities?isLocation=false&{query}"), format!("items?{query}")]).await?;
                let raw = kit::listed(&reply, "items", NAME)?;
                screen["path"] = json!(["entities", "items"][index]);
                screen["page"] = json!(page);
                screen["more"] = json!(!raw.is_empty() && reply["total"].as_u64().is_some_and(|total| page * PAGE < total));
                kit::collect(screen, raw.iter().filter_map(item_row).collect());
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "home" => {
                let stats = &screen["stats"];
                let labels = if stats["totalTags"].is_number() { &stats["totalTags"] } else { &stats["totalLabels"] };
                let rows = [
                    ("Total Value", stats["totalItemPrice"].as_f64().map(money).unwrap_or_default()),
                    ("Items", kit::show(&stats["totalItems"])),
                    ("Locations", kit::show(&stats["totalLocations"])),
                    ("Labels", kit::show(labels)),
                    ("With Warranty", kit::show(&stats["totalWithWarranty"])),
                    ("Users", kit::show(&stats["totalUsers"])),
                ];
                let web = self.server.as_ref().map(|s| s.base.clone()).unwrap_or_default();
                let actions = vec![view.action("Open HomeBox", "open", web), kit::refresh(view)];
                Page::new("Statistics", kit::detail("# Your Inventory", &rows, actions))
            }
            "item" => self.draw_item(screen, view),
            "labels" | "locations" => self.draw_plain(screen, view),
            "new-item" => self.draw_new_item(screen, view),
            "new-label" => {
                let submit = view.submit("Create Label", "create-label", Value::Null);
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, json!(""), json!({})),
                    kit::field("TextArea", "description", "Description", screen, json!(""), json!({})),
                ];
                Page::new("Create Label", kit::form(fields, vec![submit]))
            }
            _ => self.draw_items(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server()?;
        let path = text(screen, "path").to_owned();
        match verb {
            "create-item" => {
                let (name, description) = (kit::given(payload, "name"), kit::given(payload, "description"));
                let mut wrong = check_text(&name, 255, &description);
                let quantity = match kit::given(payload, "quantity").replace(',', ".").as_str() {
                    "" => Some(1.0),
                    typed => typed.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0),
                };
                if quantity.is_none() {
                    wrong.push(("quantity", "Enter a number".to_owned()));
                }
                let Some(quantity) = quantity.filter(|_| wrong.is_empty()) else {
                    return Err(kit::invalid(screen, payload, &wrong));
                };
                kit::typed(screen, payload);
                let place = kit::given(payload, "locationId");
                let picked = kit::picked(payload, "labelIds");
                let labels: Vec<&Value> = picked.iter().filter_map(|name| kit::array(&screen["labels"]).iter().find(|l| text(l, "name") == name)).map(|l| &l["id"]).collect();
                let new = path == "entities";
                // Older servers accept whole numbers only.
                let quantity = if quantity.fract() == 0.0 && quantity < 1e15 { json!(quantity as u64) } else { json!(quantity) };
                let mut body = json!({"name": name, "description": description, "quantity": quantity});
                body[if new { "tagIds" } else { "labelIds" }] = json!(labels);
                if !place.is_empty() {
                    body[if new { "parentId" } else { "locationId" }] = json!(place);
                }
                if new && screen["kind"].is_string() {
                    body["entityTypeId"] = screen["kind"].clone();
                }
                server.send(Method::POST, &path, Some(body)).await?;
                Ok(After::Done("Item Created".into(), name))
            }
            "create-label" => {
                let (name, description) = (kit::given(payload, "name"), kit::given(payload, "description"));
                let wrong = check_text(&name, 50, &description);
                if !wrong.is_empty() {
                    return Err(kit::invalid(screen, payload, &wrong));
                }
                kit::typed(screen, payload);
                server.send(Method::POST, &path, Some(json!({"name": name, "description": description}))).await?;
                Ok(After::Done("Label Created".into(), name))
            }
            "delete-item" | "delete-label" => {
                let name = text(&data, "name");
                let (kind, message) = if verb == "delete-item" {
                    ("Item", "HomeBox deletes it with its photos and maintenance log.")
                } else {
                    ("Label", "It is removed from every item. The items stay.")
                };
                if !kit::confirm(ctx, &format!("Delete \"{name}\"?"), message, &format!("Delete {kind}")).await? {
                    return Ok(After::Stay);
                }
                server.send(Method::DELETE, &format!("{path}/{}", kit::part(text(&data, "id"))), None).await?;
                Ok(After::Changed(format!("{kind} Deleted"), name.into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&HomeBox { server: Server::new(payload), command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_new_items_look_the_same() {
        let old = json!({"id": "1", "name": "Дрель", "quantity": 2, "insured": true, "purchasePrice": 9.5, "labels": [{"name": "Tools"}], "location": {"name": "Shed"}});
        let new = json!({"id": "1", "name": "Дрель", "quantity": 2, "insured": true, "purchasePrice": 9.5, "tags": [{"name": "Tools"}], "parent": {"name": "Shed"}, "entityType": {"isLocation": false}});
        assert_eq!(item_row(&old), item_row(&new));
        assert!(item_row(&json!({"id": "2", "entityType": {"isLocation": true}})).is_none());
    }

    #[test]
    fn days_are_read_and_never_is_empty() {
        assert_eq!(day(&json!("2026-01-31T00:00:00Z")), "2026-01-31");
        for never in [json!("0001-01-01T00:00:00Z"), json!(null), json!("ж"), json!("жжжжжжжж")] {
            assert_eq!(day(&never), "", "{never}");
        }
        assert!(log_table(&[json!({"name": "a|b", "completedDate": "2026-01-31"})]).contains("a\\|b |  | 2026-01-31"));
    }

    #[test]
    fn names_are_checked_in_characters() {
        assert!(check_text(&"ж".repeat(50), 50, "").is_empty());
        assert_eq!(check_text(&"ж".repeat(51), 50, &"x".repeat(1001)).len(), 2);
        assert_eq!(check_text("", 50, "")[0].0, "name");
    }
}
