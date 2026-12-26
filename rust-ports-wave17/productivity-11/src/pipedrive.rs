//! Pipedrive: finding deals, people and organizations, and adding and changing them.
//!
//! The first version of the API lost its endpoints for these records at the end of 2025, so this
//! uses their documented successors in version 2. Notes, pictures and users are still in version 1.
mod forms;

use crate::kit::{self, array, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::{self, address, Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tezbar_port_kit::web::{Body, Request};

const LOOK: &str = "Look for it in Pipedrive before you try again.";
const PICTURE_LIMIT: usize = 900_000;

/// The kinds of records: their name in the API, the path of version 2, and how to call them.
const KINDS: [(&str, &str, &str, &str); 3] = [("deal", "deals", "Deal", "💰"), ("person", "persons", "Contact", "👔"), ("organization", "organizations", "Organization", "🏛️")];

fn kind(name: &str) -> Result<(&'static str, &'static str, &'static str, &'static str), Fault> {
    KINDS.into_iter().find(|kind| kind.0 == name).ok_or_else(Fault::unknown)
}

fn reason(answer: &Value) -> Option<String> {
    let parts: Vec<&str> = ["error", "error_info"].iter().filter_map(|name| answer[*name].as_str()).filter(|part| !part.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join(". "))
}

struct Client {
    service: Service,
    domain: String,
}

impl Client {
    fn new(payload: &Value) -> Result<Self, Fault> {
        const HOW: &str = "Enter the address of your company in Pipedrive in the settings, for example yourcompany.pipedrive.com.";
        let domain = net::host(&kit::pref(payload, "domain")).filter(|host| host.ends_with(".pipedrive.com")).ok_or_else(|| Fault::setup("Check the Pipedrive Domain", HOW))?;
        let secret = kit::token(payload, "apiToken", "API Token", "Copy your personal API token from Pipedrive, under Personal Preferences and API, into the settings.")?;
        Ok(Self { service: Service { name: "Pipedrive", reason, secret }, domain })
    }

    fn api(&self, path: &str) -> String {
        format!("https://{}/api/{path}", self.domain)
    }

    fn web(&self, path: &str) -> String {
        format!("https://{}/{path}", self.domain)
    }

    fn signed(&self, request: Request) -> Request {
        request.header("x-api-token", &self.service.secret)
    }

    /// The `data` of an answer.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        let url = address(&self.api(path), query);
        Ok(self.service.read(|| self.signed(Request::get(&url))).await?["data"].take())
    }

    async fn send(&self, request: Request) -> Result<Value, Fault> {
        Ok(self.service.change(self.signed(request), LOOK).await?["data"].take())
    }

    /// One record. `id` can only be a number.
    async fn record(&self, what: &str, id: &str) -> Result<Value, Fault> {
        let (_, path, name, _) = kind(what)?;
        number(id)?;
        let counts = [("include_fields", "open_deals_count,closed_deals_count")];
        let found = self.get(&format!("v2/{path}/{id}"), if what == "organization" { &counts } else { &[] }).await?;
        if kit::id(&found["id"]).is_empty() {
            return Err(Fault::titled("Not Found", format!("Pipedrive no longer has this {}.", name.to_lowercase())));
        }
        Ok(found)
    }

    /// Creates a record, or changes the given fields of one.
    async fn save(&self, what: &str, id: &str, fields: Value) -> Result<Value, Fault> {
        let (_, path, ..) = kind(what)?;
        let request = if id.is_empty() {
            Request::post(self.api(&format!("v2/{path}")), fields)
        } else {
            number(id)?;
            Request::new(reqwest::Method::PATCH, self.api(&format!("v2/{path}/{id}"))).body(Body::Json(fields))
        };
        self.send(request).await
    }

    async fn search(&self, term: &str, types: &str, limit: usize) -> Result<Vec<Value>, Fault> {
        // The service takes from 2 to 100 characters.
        let term: String = term.trim().chars().take(100).collect();
        if term.chars().count() < 2 {
            return Ok(vec![]);
        }
        let found = self.get("v2/itemSearch", &[("term", &term), ("item_types", types), ("limit", &limit.to_string())]).await?;
        Ok(array(&found["items"]).iter().filter_map(|entry| slim(&entry["item"])).take(limit).collect())
    }

    /// The name of a linked record; nothing if it cannot be found out.
    async fn name(&self, path: &str, id: &Value) -> String {
        let Ok(id) = number(&kit::id(id)) else { return String::new() };
        self.get(&format!("{path}/{id}"), &[]).await.map(|found| kit::line(text(&found, "name"))).unwrap_or_default()
    }

    /// The photo of a person as an address for images. The token goes only to Pipedrive itself.
    async fn photo(&self, id: &str) -> Option<String> {
        let found = self.get(&format!("v2/persons/{id}/picture"), &[]).await.ok()?;
        let link = found["pictures"]["512"].as_str().or(found["pictures"]["128"].as_str())?;
        let url = url::Url::parse(link).ok().filter(|url| url.scheme() == "https")?;
        let host = url.host_str()?;
        let request = Request::get(link).limit(PICTURE_LIMIT);
        let own = host == "pipedrive.com" || host.ends_with(".pipedrive.com");
        let reply = if own { self.signed(request) } else { request }.send().await.ok().filter(|reply| reply.ok())?;
        Some(kit::data_uri(picture_type(&reply.body)?, &reply.body))
    }
}

fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    [(&b"\x89PNG"[..], "image/png"), (b"\xff\xd8\xff", "image/jpeg"), (b"GIF8", "image/gif")].into_iter().find(|(start, _)| bytes.starts_with(start)).map(|(_, mime)| mime)
}

/// The id of a record, which is a whole number.
fn number(id: &str) -> Result<u64, Fault> {
    id.parse().map_err(|_| Fault::unknown())
}

/// What the rows need of a search result.
fn slim(item: &Value) -> Option<Value> {
    let (what, id) = (text(item, "type"), kit::id(&item["id"]));
    kind(what).ok()?;
    number(&id).ok()?;
    let first = |list: &Value| list[0].as_str().unwrap_or_default().to_owned();
    let email = item["primary_email"].as_str().map(str::to_owned).unwrap_or_else(|| first(&item["emails"]));
    let name = item["name"].as_str().or(item["title"].as_str()).unwrap_or_default();
    Some(json!({
        "what": what, "id": id, "name": kit::line(name), "status": item["status"], "email": email, "phone": first(&item["phones"]),
        "organization": item["organization"]["name"], "stage": item["stage"]["name"],
    }))
}

/// `anna  PETROVA` becomes `Anna Petrova`.
fn title_case(raw: &str) -> String {
    let word = |word: &str| {
        let mut chars = word.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect::<String>()).unwrap_or_default()
    };
    raw.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

struct Pipedrive;

/// The pages of the web app that the search offers: icon, title, path and shortcut.
const PAGES: [(&str, &str, &str, &str); 5] = [
    ("👔", "Open Persons List", "persons/list/user", "p"),
    ("💰", "Open Deals List", "deals/user", "d"),
    ("🏛️", "Open Organizations List", "organizations/list/user", "o"),
    ("📧", "Open Email", "mail/inbox", "e"),
    ("📝", "Open Activities", "activities/list", "t"),
];

impl Pipedrive {
    fn pages(screen: &Value, view: &mut View) -> Value {
        let base = text(screen, "web");
        let row = |(at, page): (usize, &(&str, &str, &str, &str))| {
            let link = |page: &(&str, &str, &str, &str)| format!("{base}{}", page.2);
            let mut actions = vec![view.action("Open in Browser", "open", link(page))];
            actions.push(view.action("Add New Contact", "push", json!({"kind": "contact"})));
            actions.push(view.action("Add New Deal", "push", json!({"kind": "deal"})));
            for other in PAGES.iter().filter(|other| other.2 != page.2) {
                actions.push(view.action(other.1, "open", link(other)));
                kit::key(view, other.3);
            }
            Row { id: &format!("page-{at}"), title: page.1, icon: kit::glyph(page.0), actions, ..Row::default() }.build()
        };
        let rows = PAGES.iter().enumerate().map(row).collect();
        ui::section("Open in Browser", rows)
    }

    /// Offers to make what was searched for.
    fn offers(screen: &Value, view: &mut View) -> Value {
        let name = title_case(text(screen, "query"));
        let offers = [("👔", "contact", "contact", "Add Contact"), ("🏛️", "organization", "organization", "Add Organization"), ("💰", "deal", "deal", "Create Deal")];
        let rows = offers.into_iter().map(|(icon, form, noun, action)| {
            let actions = vec![view.action(action, "push", json!({"kind": form, "start": {"name": name}}))];
            Row { id: &format!("create-{form}"), title: &format!("Create {noun}: {name}"), subtitle: &format!("Add a new {noun} to Pipedrive"), icon: kit::glyph(icon), actions, ..Row::default() }.build()
        });
        ui::section("Create", rows.collect())
    }

    fn found(one: &Value, web: &str, view: &mut View) -> Value {
        let (what, id, name) = (text(one, "what"), text(one, "id"), text(one, "name"));
        let (.., title, icon) = kind(what).unwrap_or(KINDS[0]);
        let mut actions = vec![view.action("Show Details", "push", json!({"kind": "detail", "what": what, "id": id}))];
        actions.push(view.action("Open in Browser", "open", format!("{web}{what}/{id}")));
        kit::key(view, "b");
        actions.push(view.action(&format!("Edit {title}"), "push", json!({"kind": if what == "person" { "contact" } else { what }, "id": id})));
        kit::key(view, "e");
        let link = json!({"id": id, "name": name});
        if what == "organization" {
            actions.push(view.action("Add Contact to This Organization", "push", json!({"kind": "contact", "start": {"organization": link}})));
        }
        if what != "deal" {
            actions.push(view.action("Create Deal", "push", json!({"kind": "deal", "start": {what: link}})));
        }
        let copies = [("Copy Name", name, "Name Copied"), ("Copy Email", text(one, "email"), "Email Copied"), ("Copy Phone", text(one, "phone"), "Phone Number Copied"), ("Copy Organization", text(one, "organization"), "Organization Copied")];
        for (title, value, said) in copies {
            if !value.is_empty() {
                actions.push(kit::copy(view, title, &kit::line(value), said));
            }
        }
        if what == "deal" {
            actions.push(kit::copy(view, "Copy Deal Email", &deal_mail(web, id), "Deal Email Copied"));
        }
        actions.push(kit::refresh(view));
        let subtitle = match what {
            "deal" => format!("{} deal", text(one, "status")),
            "person" => format!("{} {}", text(one, "email"), text(one, "phone")),
            _ => "organization".into(),
        };
        let accessories = vec![kit::note(kit::line(text(one, "stage"))), kit::note(kit::line(text(one, "organization")))];
        Row { id: &format!("{what}-{id}"), title: name, subtitle: &subtitle, icon: kit::glyph(icon), accessories, actions }.build()
    }

    fn search(screen: &Value, view: &mut View) -> Page {
        let web = text(screen, "web");
        let filter = text(screen, "filter");
        let (found, more) = kit::chosen(screen, |one| filter.is_empty() || text(one, "what") == filter);
        let mut sections = vec![];
        if found.is_empty() {
            if text(screen, "query").trim().chars().count() > 1 {
                sections.push(Self::offers(screen, view));
            }
            sections.push(Self::pages(screen, view));
        } else {
            let rows: Vec<Value> = found.into_iter().map(|one| Self::found(one, web, view)).collect();
            sections.push(ui::section(&kit::count(rows.len(), "Result"), rows));
        }
        Page::new("Search Pipedrive", kit::list(sections, kit::searched("Search by the name of a deal, person or organization", screen, more)))
    }

    /// The list from which a form takes a person or an organization.
    fn choose(screen: &Value, view: &mut View) -> Page {
        let what = text(screen, "what");
        let person = what == "person";
        let query = text(screen, "query").trim();
        let icon = kit::glyph(if person { "👔" } else { "🏛️" });
        let (found, more) = kit::chosen(screen, |_| true);
        let mut rows: Vec<Value> = found
            .into_iter()
            .map(|one| {
                let actions = vec![view.action("Choose", "choose", json!({what: {"id": one["id"], "name": one["name"]}})), kit::refresh(view)];
                Row { id: text(one, "id"), title: text(one, "name"), subtitle: text(one, "email"), icon: icon.clone(), actions, ..Row::default() }.build()
            })
            .collect();
        let known = array(&screen["rows"]).iter().any(|one| text(one, "name").to_lowercase() == query.to_lowercase());
        if query.chars().count() > 1 && !known {
            let (form, noun) = if person { ("contact", "Contact") } else { ("organization", "Organization") };
            let start = json!({"name": query, "organization": screen["organization"]});
            let actions = vec![view.action(&format!("Create {noun}"), "push", json!({"kind": form, "start": start, "gives": what}))];
            rows.push(Row { id: "create", title: &format!("Create {noun} “{query}”"), icon: kit::glyph("➕"), actions, ..Row::default() }.build());
        }
        let hint = if person { "Type at least two letters of the name." } else { "Type the name of an organization." };
        let again = [kit::refresh(view)];
        let rows = kit::rows_or(rows, if person { "Find a Person" } else { "Find an Organization" }, hint, &again);
        let title = if person { "Choose a Person" } else { "Choose an Organization" };
        Page::new(title, kit::list(rows, kit::searched("Search by name", screen, more)))
    }

    fn detail(screen: &Value, view: &mut View) -> Page {
        let (what, id, record, more) = (text(screen, "what"), text(screen, "id"), &screen["record"], &screen["extra"]);
        let (.., noun, _) = kind(what).unwrap_or(KINDS[0]);
        let link = format!("{}{what}/{id}", text(screen, "web"));
        let name = record["name"].as_str().or(record["title"].as_str()).map(kit::line).filter(|name| !name.is_empty()).unwrap_or_else(|| format!("{noun} {id}"));
        let mut lines = vec![format!("# {}", ui::escape_markdown(&name))];
        let mut add = |value: String| {
            if !value.trim().is_empty() {
                lines.push(kit::prose(value.trim()));
            }
        };
        let count = |value: &Value| value.as_u64().map(|n| n.to_string()).unwrap_or_default();
        let mut facts = vec![];
        match what {
            "person" => {
                add(text(record, "job_title").into());
                let first = |list: &str| array(&record[list]).iter().find(|one| one["primary"] == true).or(record[list].get(0)).map(|one| text(one, "value").to_owned()).unwrap_or_default();
                facts.extend([kit::fact("Email", first("emails")), kit::fact("Phone", first("phones")), kit::fact("Organization", text(more, "organization"))]);
                let photo = more["photo"].as_str().map_or("No photo".to_owned(), |photo| format!("![Photo]({photo})"));
                lines.insert(0, photo);
            }
            "deal" => {
                if let Some(value) = record["value"].as_f64() {
                    add(format!("Value: {value} {}", text(record, "currency")));
                }
                for (title, value) in [("Stage", text(more, "stage")), ("Status", text(record, "status"))] {
                    add(if value.is_empty() { String::new() } else { format!("{title}: {value}") });
                }
                facts.extend([kit::fact("Organization", text(more, "organization")), kit::fact("Person", text(more, "person"))]);
            }
            _ => {
                add(record["address"]["value"].as_str().or(record["address"].as_str()).unwrap_or_default().into());
                facts.extend([
                    kit::fact("Owner", text(more, "owner")),
                    kit::fact("People", text(more, "people")),
                    kit::fact("Open Deals", count(&record["open_deals_count"])),
                    kit::fact("Closed Deals", count(&record["closed_deals_count"])),
                ]);
            }
        }
        let mut actions = vec![view.action(&format!("Edit {noun}"), "push", json!({"kind": if what == "person" { "contact" } else { what }, "id": id}))];
        kit::key(view, "e");
        actions.push(view.action("Open in Browser", "open", link));
        kit::key(view, "b");
        if what == "person" {
            actions.push(view.action("Upload Photo", "push", json!({"kind": "photo", "id": id, "name": name})));
        }
        if what == "deal" {
            actions.push(kit::copy(view, "Copy Deal Email", &deal_mail(text(screen, "web"), id), "Deal Email Copied"));
        }
        actions.push(kit::refresh(view));
        Page::new(name, kit::detail(&lines.join("\n\n"), &facts, actions))
    }

    /// The names and numbers that a record itself does not hold.
    async fn extra(client: &Client, what: &str, id: &str, record: &Value) -> Value {
        match what {
            "person" => {
                let photo = async { if record["picture_id"].is_null() { None } else { client.photo(id).await } };
                let (organization, photo) = tokio::join!(client.name("v2/organizations", &record["org_id"]), photo);
                json!({"organization": organization, "photo": photo})
            }
            "deal" => {
                let (stage, organization, person) = tokio::join!(client.name("v2/stages", &record["stage_id"]), client.name("v2/organizations", &record["org_id"]), client.name("v2/persons", &record["person_id"]));
                json!({"stage": stage, "organization": organization, "person": person})
            }
            _ => {
                let query = [("org_id", id), ("limit", "500")];
                let (owner, people) = tokio::join!(client.name("v1/users", &record["owner_id"]), client.get("v2/persons", &query));
                let people = people.map(|found| array(&found).len()).map(|n| if n < 500 { n.to_string() } else { "500 or more".into() });
                json!({"owner": owner, "people": people.unwrap_or_default()})
            }
        }
    }
}

/// Mail to this address is filed under the deal.
fn deal_mail(web: &str, id: &str) -> String {
    let company = web.trim_start_matches("https://").split('.').next().unwrap_or_default();
    format!("{company}+deal{id}@pipedrivemail.com")
}

impl App for Pipedrive {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "add-contact" => json!({"kind": "contact"}),
            "add-deal" => json!({"kind": "deal"}),
            _ => json!({"kind": "search", "server": true, "filter": ""}),
        }
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let client = Client::new(payload)?;
        screen["web"] = json!(client.web(""));
        match text(screen, "kind") {
            "search" => {
                let limit = match kit::pref(payload, "limit").as_str() {
                    "" => 20,
                    raw => raw.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| Fault::setup("Check the Result Limit", "Enter a whole number from 1 to 100 in the settings."))?.min(100),
                };
                screen["rows"] = json!(client.search(text(screen, "query"), "deal,person,organization", limit).await?);
            }
            "choose" => {
                screen["server"] = json!(true);
                let (what, query) = (text(screen, "what"), text(screen, "query"));
                let rows = if what == "organization" && query.trim().chars().count() < 2 {
                    let all = client.get("v2/organizations", &[("limit", "500")]).await?;
                    let fits = |one: &&Value| kit::fits(query, text(one, "name"));
                    let mut rows: Vec<Value> = array(&all).iter().filter(fits).map(|one| json!({"id": kit::id(&one["id"]), "name": kit::line(text(one, "name"))})).collect();
                    rows.sort_by_key(|one| text(one, "name").to_lowercase());
                    rows
                } else {
                    client.search(query, what, 25).await?
                };
                screen["rows"] = json!(rows);
            }
            "detail" => {
                let (what, id) = (text(screen, "what").to_owned(), text(screen, "id").to_owned());
                let record = client.record(&what, &id).await?;
                screen["extra"] = Self::extra(&client, &what, &id, &record).await;
                screen["record"] = record;
            }
            _ => forms::load(&client, screen).await?,
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choice = Choice { tooltip: "Filter results by type", key: "filter", selected: text(screen, "filter"), reload: false, keep: None };
        let kinds = [("", "All"), ("deal", "Deals"), ("person", "People"), ("organization", "Organizations")];
        (screen["kind"] == "search").then(|| choice.build(view, &kit::options(&kinds)))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "search" => Self::search(screen, view),
            "choose" => Self::choose(screen, view),
            "detail" => Self::detail(screen, view),
            _ => forms::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "choose" {
            return Ok(After::Give(1, data, None));
        }
        forms::act(ctx, &Client::new(payload)?, verb, data, payload, screen).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Pipedrive, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_goes_to_pipedrive_only() {
        let client = |domain: &str| Client::new(&json!({"preferences": {"domain": domain, "apiToken": "t"}})).map(|client| client.domain);
        for good in ["acme.pipedrive.com", " https://Acme.pipedrive.com/ "] {
            assert_eq!(client(good).unwrap(), "acme.pipedrive.com", "{good}");
        }
        for bad in ["", "acme", "acme.com", "pipedrive.com", "acme.pipedrive.com.evil.test", "evil.test/acme.pipedrive.com", "acme.pipedrive.com@evil.test", "evil.test#.pipedrive.com", "http://acme.pipedrive.com", "evilpipedrive.com"] {
            assert!(client(bad).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn names_and_addresses() {
        assert_eq!(title_case("  анна  PETROVA 🙂 "), "Анна Petrova 🙂");
        assert_eq!(deal_mail("https://acme.pipedrive.com/", "7"), "acme+deal7@pipedrivemail.com");
    }

    #[test]
    fn results_become_rows() {
        let person = slim(&json!({"id": 5, "type": "person", "name": "Anna\n", "primary_email": "a@x.test", "phones": ["1"], "organization": {"name": "X"}})).unwrap();
        assert_eq!((text(&person, "id"), text(&person, "name"), text(&person, "email"), text(&person, "phone")), ("5", "Anna", "a@x.test", "1"));
        assert!(slim(&json!({"id": 5, "type": "lead"})).is_none());
        assert!(slim(&json!({"id": "../x", "type": "deal"})).is_none());
    }

    #[test]
    fn only_pictures_are_pictures() {
        assert_eq!(picture_type(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(picture_type(b"<svg onload="), None);
    }
}
