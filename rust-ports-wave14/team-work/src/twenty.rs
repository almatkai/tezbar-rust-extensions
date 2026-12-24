//! Twenty CRM: create a record of any object with a form made from the object's fields.
use crate::kit::{self, array, field, icon, id, refresh, show, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const CLOUD: &str = "https://api.twenty.com";
const MAX_PAGES: usize = 25;
const TEXTS: [&str; 4] = ["TEXT", "FULL_NAME", "LINKS", "EMAILS"];
const CHOICES: [&str; 3] = ["SELECT", "RATING", "MULTI_SELECT"];

struct Twenty {
    preferences: Value,
}

/// The server from the settings. A wrong address is an error: the key must not go elsewhere.
fn server(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_end_matches('/').trim_end_matches("/rest");
    if raw.is_empty() {
        return Some(CLOUD.into());
    }
    let url = Url::parse(raw).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    let valid = matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && plain;
    valid.then(|| url.as_str().trim_end_matches('/').to_owned())
}

/// Defaults arrive as SQL literals, for example `'NEW'`.
fn unquoted(raw: &str) -> String {
    let raw = raw.strip_prefix('\'').unwrap_or(raw);
    raw.strip_suffix('\'').unwrap_or(raw).trim().to_owned()
}

fn parts(raw: &str) -> Vec<&str> {
    raw.split(',').map(str::trim).filter(|s| !s.is_empty()).collect()
}

fn is_link(raw: &str) -> bool {
    let address = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let host = |url: &Url| url.host_str().is_some_and(|h| h == "localhost" || h.contains('.'));
    !raw.contains(char::is_whitespace) && Url::parse(&address).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && host(&url))
}

fn label(link: &str) -> &str {
    link.trim_start_matches("https://").trim_start_matches("http://")
}

/// The options of a choice field as value and title.
fn options(column: &Value) -> Vec<(String, String)> {
    if column["type"] == "RATING" {
        return (1..=5).map(|n| (format!("RATING_{n}"), "★".repeat(n))).collect();
    }
    array(&column["options"])
        .iter()
        .map(|option| (text(option, "value").to_owned(), show(&option["label"])))
        .filter(|(value, _)| !value.is_empty())
        .map(|(value, title)| if title.is_empty() { (value.clone(), value) } else { (value, title) })
        .collect()
}

/// The value for the request, or what is wrong with it.
fn formatted(column: &Value, value: &Value) -> Result<Value, String> {
    let raw = value.as_str().unwrap_or_default().trim();
    let known = |wanted: &str| options(column).iter().any(|(value, _)| value == wanted);
    Ok(match text(column, "type") {
        "FULL_NAME" => {
            let (first, last) = raw.split_once(char::is_whitespace).unwrap_or((raw, ""));
            json!({"firstName": first, "lastName": last.split_whitespace().collect::<Vec<_>>().join(" ")})
        }
        "LINKS" => {
            let links = parts(raw);
            if let Some(bad) = links.iter().find(|link| !is_link(link)) {
                return Err(format!("{} is not a web address", ui::clean_line(bad, 100)));
            }
            let first = links.first().copied().unwrap_or_default();
            let rest: Vec<Value> = links.iter().skip(1).map(|link| json!({"url": link, "label": label(link)})).collect();
            json!({"primaryLinkUrl": first, "primaryLinkLabel": label(first), "secondaryLinks": rest})
        }
        "EMAILS" => {
            let emails = parts(raw);
            if let Some(bad) = emails.iter().find(|email| !kit::is_email(email)) {
                return Err(format!("{} is not an email address", ui::clean_line(bad, 100)));
            }
            json!({"primaryEmail": emails.first().copied().unwrap_or_default(), "additionalEmails": emails.get(1..).unwrap_or_default()})
        }
        "SELECT" | "RATING" if raw.is_empty() => Value::Null,
        "SELECT" | "RATING" if known(raw) => json!(raw),
        "MULTI_SELECT" if array(value).iter().all(|v| v.as_str().is_some_and(known)) => json!(array(value)),
        "SELECT" | "RATING" | "MULTI_SELECT" => return Err("Choose one of the options".into()),
        _ => json!(value.as_str().unwrap_or_default()),
    })
}

/// The fields a form can fill in, with the name of the record first, and the labels of the rest.
fn columns(object: &Value) -> (Vec<Value>, Vec<String>) {
    let usable = |column: &&Value| {
        column["isSystem"] != true && column["isActive"] != false && !["updatedAt", "deletedAt"].contains(&text(column, "name")) && !["RELATION", "ACTOR"].contains(&text(column, "type"))
    };
    let (mut shown, mut left) = (vec![], vec![]);
    for column in array(&object["fields"]).iter().filter(usable) {
        let kind = text(column, "type");
        if TEXTS.contains(&kind) || CHOICES.contains(&kind) {
            shown.push(column.clone());
        } else {
            left.push(show(&column["label"]));
        }
    }
    let main = if ["Tasks", "Notes"].contains(&text(object, "labelPlural")) { "title" } else { "name" };
    if let Some(at) = shown.iter().position(|column| text(column, "name") == main) {
        let mut first = shown.remove(at);
        first["required"] = json!(true);
        shown.insert(0, first);
    }
    (shown, left)
}

/// Field ids change after each record, which empties the form in the app.
fn key(column: &Value, screen: &Value) -> String {
    format!("{}#{}", text(column, "name"), screen["round"].as_u64().unwrap_or(0))
}

impl Twenty {
    async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        let token = kit::setting(&self.preferences, "token", "API Key", "Create one in Twenty under Settings, APIs & Webhooks.")?;
        let server = server(text(&self.preferences, "url"))
            .ok_or_else(|| Fault::setup("API URL Not Valid", "Enter the full address of your Twenty server, for example https://crm.example.com, or leave it empty.", None))?;
        let request = || {
            let mut request = web::Request::new(method.clone(), format!("{server}/rest/{path}")).bearer(&token).header("Accept", "application/json").limit(16 * 1024 * 1024);
            if server.starts_with("http://") {
                request = request.allow_http();
            }
            if body.is_null() { request } else { request.body(web::Body::Json(body.clone())) }
        };
        let reply = if method == Method::GET { kit::read(request).await? } else { kit::write(request()).await? };
        kit::answer(reply, &[&token])
    }

    async fn objects(&self) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        let mut after = String::new();
        for _ in 0..MAX_PAGES {
            let mut query = vec![("limit", "200")];
            if !after.is_empty() {
                query.push(("starting_after", &after));
            }
            let body = self.call(Method::GET, &format!("metadata/objects?{}", kit::query(&query)), Value::Null).await?;
            // Older servers wrap the list once more.
            let page = kit::listed(&body, if body["data"].is_array() { "/data" } else { "/data/objects" })?;
            rows.extend(page.into_iter().filter(|o| o["isSystem"] != true && o["isActive"] != false));
            let next = text(&body["pageInfo"], "endCursor").to_owned();
            if body["pageInfo"]["hasNextPage"] != true || next.is_empty() || next == after {
                break;
            }
            after = next;
        }
        Ok(rows.iter().map(|o| json!({"id": o["id"], "title": o["labelPlural"], "about": o["description"], "icon": o["icon"], "custom": o["isCustom"]})).collect())
    }

    fn draw_objects(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let rows = array(&screen["rows"]);
        // Newer servers no longer say which objects are custom.
        let split = rows.iter().any(|o| o["custom"].is_boolean());
        let (mut standard, mut custom) = (vec![], vec![]);
        for object in rows {
            let name = match text(object, "icon") {
                "IconCheckbox" => "check-list",
                "IconTargetArrow" => "bullseye",
                "IconNotes" => "receipt",
                "IconBuildingSkyscraper" => "building",
                "IconUser" => "person",
                _ => "bullet-points",
            };
            let actions = vec![view.action("Create Record", "push", json!({"name": "form", "id": object["id"]})), again.clone()];
            let item = Row { id: &format!("object-{}", id(&object["id"])), title: text(object, "title"), subtitle: text(object, "about"), icon: icon(name, "SecondaryText"), actions, ..Row::default() }.build();
            if object["custom"] == true { custom.push(item) } else { standard.push(item) }
        }
        let title = if split { "Standard Objects" } else { "Objects" };
        let children = [(title, standard), ("Custom Objects", custom)].into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
        let children = kit::rows_or(children, "No Objects", "This workspace has no active objects.", &[again]);
        Page::new("Create Object Record", kit::list(children, json!({"searchBarPlaceholder": "Search objects"})))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let title = show(&screen["title"]);
        let save = view.submit("Create Record", "create", Value::Null);
        let mut fields = vec![];
        for column in array(&screen["columns"]) {
            let (id, name) = (key(column, screen), show(&column["label"]));
            let choices = options(column);
            let known = |value: &String| choices.iter().any(|(known, _)| known == value);
            let listed = || choices.iter().map(|(value, title)| json!([value, title]));
            let default = &column["defaultValue"];
            fields.push(match text(column, "type") {
                "MULTI_SELECT" => {
                    let picked: Vec<String> = match default {
                        Value::Array(values) => values.iter().filter_map(Value::as_str).map(unquoted).filter(known).collect(),
                        Value::String(value) => Some(unquoted(value)).filter(known).into_iter().collect(),
                        _ => vec![],
                    };
                    field("TagPicker", &id, &name, screen, json!(picked), json!({"options": listed().collect::<Vec<_>>()}))
                }
                "SELECT" | "RATING" => {
                    let picked = default.as_str().map(unquoted).filter(known).unwrap_or_default();
                    let none = json!(["", format!("No {name}")]);
                    field("Dropdown", &id, &name, screen, json!(picked), json!({"options": std::iter::once(none).chain(listed()).collect::<Vec<_>>()}))
                }
                kind => {
                    let hint = match kind {
                        "LINKS" => "example.com, example.org".to_owned(),
                        "EMAILS" => "anna@example.com, ben@example.com".to_owned(),
                        "FULL_NAME" => "First and last name".to_owned(),
                        _ => format!("Enter {}", name.to_lowercase()),
                    };
                    field("TextField", &id, &name, screen, json!(""), json!({"placeholder": hint, "required": column["required"] == true}))
                }
            });
        }
        let left = kit::readable(&screen["left"]);
        if !left.is_empty() {
            fields.push(kit::describe("Only in Twenty", &format!("Fill in these fields on the website: {left}")));
        }
        Page::new(format!("New {title}"), kit::form(fields, vec![save]))
    }
}

impl App for Twenty {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "objects"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["name"] != "form" {
            screen["rows"] = self.objects().await?.into();
            return Ok(());
        }
        let body = self.call(Method::GET, &format!("metadata/objects/{}", enc(&id(&screen["id"]))), Value::Null).await?;
        let object = [&body["data"]["object"], &body["data"], &body].into_iter().find(|o| o["fields"].is_array()).ok_or("Twenty sent an answer this extension does not understand")?;
        let (shown, left) = columns(object);
        if shown.is_empty() || text(object, "namePlural").is_empty() {
            return Err(Fault::titled("Nothing to Fill In", "This object has no fields that a form can offer. Create the record on the website."));
        }
        screen["title"] = json!(show(&object["labelSingular"]));
        screen["route"] = object["namePlural"].clone();
        screen["columns"] = shown.into();
        screen["left"] = json!(left);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["name"] == "form" { Self::draw_form(screen, view) } else { Self::draw_objects(screen, view) }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create" {
            return Ok(After::Stay);
        }
        kit::typed(screen, payload);
        let mut body = json!({});
        let mut errors = vec![];
        for column in array(&screen["columns"]) {
            let id = key(column, screen);
            let value = &payload["formValues"][&id];
            let empty = value.as_str().is_none_or(|s| s.trim().is_empty());
            if column["required"] == true && empty {
                errors.push((id, format!("{} is required", show(&column["label"]))));
                continue;
            }
            match formatted(column, value) {
                Ok(value) => body[text(column, "name")] = value,
                Err(error) => errors.push((id, error)),
            }
        }
        if !errors.is_empty() {
            let errors: Vec<(&str, String)> = errors.iter().map(|(id, error)| (id.as_str(), error.clone())).collect();
            return Err(kit::invalid(screen, payload, &errors));
        }
        self.call(Method::POST, &enc(text(screen, "route")), body).await?;
        let done = format!("{} Created", text(screen, "title"));
        if self.preferences["object_creation_form_behaviour"] != true {
            return Ok(After::Home(done, String::new()));
        }
        screen["round"] = json!(screen["round"].as_u64().unwrap_or(0) + 1);
        screen["values"] = Value::Null;
        Ok(After::Said(done, "The form is ready for the next record".into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Twenty { preferences: payload["preferences"].clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_address_gets_the_key() {
        assert_eq!(server("").as_deref(), Some(CLOUD));
        assert_eq!(server("https://crm.example.com/").as_deref(), Some("https://crm.example.com"));
        assert_eq!(server("http://localhost:3000/rest/").as_deref(), Some("http://localhost:3000"));
        for bad in ["crm", "ftp://a.example", "https://u:p@a.example", "https://a.example/?x=1", "https://"] {
            assert_eq!(server(bad), None, "{bad}");
        }
    }

    #[test]
    fn values_take_the_shape_of_their_type() {
        let make = |kind: &str, value: Value| formatted(&json!({"type": kind, "options": [{"value": "A", "label": "a"}, {"value": "B"}]}), &value);
        assert_eq!(make("FULL_NAME", json!(" Анна  Мария Ли ")).unwrap(), json!({"firstName": "Анна", "lastName": "Мария Ли"}));
        assert_eq!(make("FULL_NAME", json!("Анна")).unwrap(), json!({"firstName": "Анна", "lastName": ""}));
        assert_eq!(
            make("LINKS", json!("https://a.example/x, b.example")).unwrap(),
            json!({"primaryLinkUrl": "https://a.example/x", "primaryLinkLabel": "a.example/x", "secondaryLinks": [{"url": "b.example", "label": "b.example"}]})
        );
        assert_eq!(make("LINKS", json!("")).unwrap()["primaryLinkUrl"], "");
        assert!(make("LINKS", json!("not a link")).is_err() && make("LINKS", json!("javascript:alert(1)")).is_err());
        assert_eq!(make("EMAILS", json!("a@b.co,c@d.co")).unwrap(), json!({"primaryEmail": "a@b.co", "additionalEmails": ["c@d.co"]}));
        assert_eq!(make("EMAILS", json!("")).unwrap(), json!({"primaryEmail": "", "additionalEmails": []}));
        assert!(make("EMAILS", json!("a@b")).is_err());
        assert_eq!(make("SELECT", json!("")).unwrap(), Value::Null);
        assert_eq!(make("SELECT", json!("B")).unwrap(), "B");
        assert!(make("SELECT", json!("C")).is_err());
        assert_eq!(make("RATING", json!("RATING_5")).unwrap(), "RATING_5");
        assert_eq!(make("MULTI_SELECT", json!(["A", "B"])).unwrap(), json!(["A", "B"]));
        assert_eq!(make("MULTI_SELECT", Value::Null).unwrap(), json!([]));
        assert!(make("MULTI_SELECT", json!(["C"])).is_err());
    }

    #[test]
    fn the_name_comes_first_and_hidden_fields_stay_out() {
        let object = json!({"labelPlural": "Notes", "fields": [
            {"name": "status", "type": "SELECT"}, {"name": "id", "type": "UUID", "isSystem": true}, {"name": "title", "type": "TEXT"},
            {"name": "old", "type": "TEXT", "isActive": false}, {"name": "deletedAt", "type": "TEXT"}, {"name": "due", "label": "Due", "type": "DATE"},
        ]});
        let (shown, left) = columns(&object);
        assert_eq!(shown.iter().map(|c| text(c, "name")).collect::<Vec<_>>(), ["title", "status"]);
        assert_eq!((shown[0]["required"].clone(), left), (json!(true), vec!["Due".to_owned()]));
        assert_eq!(unquoted("'NEW'"), "NEW");
    }
}
