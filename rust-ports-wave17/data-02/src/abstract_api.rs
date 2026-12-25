//! Eight small services of abstractapi.com. Each has a key of its own.
//!
//! The service takes the key in the address. The address is therefore built only at the moment of
//! a request; views, messages and the saved state never contain it.
use crate::{files, kit::{self, array, text, After, App, Fault, Page, View}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// What a command does with the answer.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Show,
    /// Saves a file with this ending.
    Save(&'static str),
}

struct Service {
    command: &'static str,
    title: &'static str,
    address: &'static str,
    preference: &'static str,
    key: &'static str,
    button: &'static str,
    done: &'static str,
    kind: Kind,
}

const SERVICES: [Service; 8] = [
    Service { command: "ip-geolocation", title: "IP Geolocation Info", address: "https://ipgeolocation.abstractapi.com/v1/", preference: "ipGeolocationApiKey", key: "IP Geolocation API Key", button: "Geolocate", done: "Geolocation retrieved successfully", kind: Kind::Show },
    Service { command: "holidays", title: "List Public Holidays", address: "https://holidays.abstractapi.com/v1/", preference: "holidaysApiKey", key: "Holidays API Key", button: "Get Holidays", done: "Holidays retrieved successfully", kind: Kind::Show },
    Service { command: "exchange-rates", title: "Exchange Rates", address: "https://exchange-rates.abstractapi.com/v1/live/", preference: "exchangeRatesApiKey", key: "Exchange Rates API Key", button: "Get Exchange Rates", done: "Exchange rates retrieved successfully", kind: Kind::Show },
    Service { command: "company-enrichment", title: "Company Enrichment Data", address: "https://companyenrichment.abstractapi.com/v2/", preference: "companyEnrichmentApiKey", key: "Company Enrichment API Key", button: "Get Enrichment Data", done: "Company enrichment data retrieved", kind: Kind::Show },
    Service { command: "timezone", title: "Timezone by Location", address: "https://timezone.abstractapi.com/v1/current_time/", preference: "timezoneApiKey", key: "Timezone API Key", button: "Get Timezone", done: "Timezone retrieved successfully", kind: Kind::Show },
    Service { command: "avatars", title: "Generate Avatar", address: "https://avatars.abstractapi.com/v1/", preference: "avatarsApiKey", key: "Avatars API Key", button: "Download", done: "Avatar saved to downloads", kind: Kind::Save(".png") },
    Service { command: "screenshot", title: "Generate Screenshot From URL", address: "https://screenshot.abstractapi.com/v1/", preference: "screenshotApiKey", key: "Screenshot API Key", button: "Download", done: "Screenshot saved to downloads", kind: Kind::Save(".png") },
    Service { command: "scrape", title: "Scrape Website", address: "https://scrape.abstractapi.com/v1/", preference: "scrapeApiKey", key: "Scrape API Key", button: "Download", done: "Scraped website saved to downloads", kind: Kind::Save(".html") },
];

type Pairs = Vec<(String, String)>;
type Errors = Vec<(&'static str, String)>;

/// A text as it is, or `None` for nothing.
fn needed(payload: &Value, field: &'static str, errors: &mut Errors) -> String {
    let value = ui::clean_line(kit::given(payload, field), 2000);
    if value.is_empty() {
        errors.push((field, "This field is required!".into()));
    }
    value
}

/// The date a DatePicker sends: a day, or a moment that is shown as a day of this computer.
fn day(raw: &str) -> Option<chrono::NaiveDate> {
    if let Ok(at) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&chrono::Local).date_naive());
    }
    chrono::NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()
}

/// The query for what was typed into the form of a command.
fn query(command: &str, payload: &Value) -> Result<Pairs, Errors> {
    let mut errors = vec![];
    let pair = |name: &str, value: String| (name.to_owned(), value);
    let pairs = match command {
        "ip-geolocation" => {
            let address = needed(payload, "ipAddress", &mut errors);
            if !address.is_empty() && address.parse::<std::net::IpAddr>().is_err() {
                errors.push(("ipAddress", "Invalid IP address!".into()));
            }
            vec![pair("ip_address", address)]
        }
        "holidays" => {
            let country = needed(payload, "country", &mut errors).to_uppercase();
            let date = day(kit::given(payload, "date"));
            if date.is_none() {
                errors.push(("date", "Date is required".into()));
            }
            let part = |format: &str| date.map(|date| date.format(format).to_string()).unwrap_or_default();
            vec![pair("country", country), pair("year", part("%Y")), pair("month", part("%-m")), pair("day", part("%-d"))]
        }
        "exchange-rates" => vec![
            pair("base", needed(payload, "base", &mut errors).to_uppercase()),
            pair("target", needed(payload, "target", &mut errors).to_uppercase()),
        ],
        "company-enrichment" => vec![pair("domain", needed(payload, "domain", &mut errors))],
        "timezone" => vec![pair("location", needed(payload, "location", &mut errors))],
        "avatars" => vec![pair("name", needed(payload, "name", &mut errors)), pair("image_format", "png".into())],
        _ => {
            let address = needed(payload, "websiteUrl", &mut errors);
            if !address.is_empty() && web::safe_link(&address).is_none() {
                errors.push(("websiteUrl", "Enter a full address that starts with https:// or http://".into()));
            }
            let mut pairs = vec![pair("url", address)];
            if command == "screenshot" {
                // The service sends a JPEG unless it is asked for a PNG.
                pairs.push(pair("export_format", "png".into()));
            }
            pairs
        }
    };
    if errors.is_empty() { Ok(pairs) } else { Err(errors) }
}

struct Abstract {
    service: &'static Service,
    key: String,
}

impl Abstract {
    fn address(&self, pairs: &Pairs) -> String {
        let mut all = vec![("api_key", self.key.as_str())];
        all.extend(pairs.iter().map(|(name, value)| (name.as_str(), value.as_str())));
        kit::address(self.service.address, &all)
    }

    fn setup(&self, title: &str, message: String) -> Fault {
        Fault::setup(title, message, Some(("Open Abstract API", "https://app.abstractapi.com/")))
    }

    /// Abstract explains a failure in `error.message`.
    fn judge(&self, reply: web::Reply) -> Result<web::Reply, Fault> {
        if reply.status == 204 {
            return Err(Fault::titled("No Data", "Abstract API knows nothing about this."));
        }
        if reply.ok() {
            return Ok(reply);
        }
        let answer = reply.json().unwrap_or(Value::Null);
        let said = answer["error"]["message"].as_str().or(answer["error"].as_str()).unwrap_or_default();
        let said = ui::clean_line(&said.replace(&self.key, "…"), 300);
        match (reply.status, said.is_empty()) {
            (401 | 403, _) => Err(self.setup("Key Not Accepted", format!("Abstract API did not accept the {}. Every service there has a key of its own; check it in the extension settings.", self.service.key))),
            (422, true) => Err(Fault::titled("Quota Used Up", "Your Abstract API plan has no requests left for this service.")),
            (400..=428, false) => Err(Fault::titled("Not Accepted", said)),
            _ => Err(kit::judge(reply, "Abstract API").err().unwrap_or_else(|| "Abstract API sent an unknown answer.".into())),
        }
    }

    async fn show(&self, pairs: &Pairs, screen: &mut Value) -> Result<After, Fault> {
        let url = self.address(pairs);
        let reply = self.judge(kit::read(|| web::Request::get(&url).timeout(20)).await?)?;
        screen["result"] = kit::judge(reply, "Abstract API")?;
        screen["asked"] = json!(pairs);
        Ok(After::Said(self.service.done.into(), String::new()))
    }

    async fn save(&self, pairs: &Pairs, ending: &str) -> Result<After, Fault> {
        // Every request counts against the plan, so a slow one is not sent again.
        let reply = self.judge(web::Request::get(self.address(pairs)).timeout(90).limit(64 * 1024 * 1024).send().await?)?;
        let asked = pairs.first().map(|(_, value)| value.as_str()).unwrap_or_default();
        let (name, bytes) = if ending == ".png" && self.service.command == "avatars" {
            (asked.split_whitespace().collect::<Vec<_>>().join("_"), reply.body)
        } else {
            let host = url::Url::parse(asked).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
            // The page comes as one JSON string.
            let page = if ending == ".html" { serde_json::from_slice::<String>(&reply.body).ok() } else { None };
            (host, page.map_or(reply.body, String::into_bytes))
        };
        if ending == ".png" && !bytes.starts_with(b"\x89PNG") {
            return Err(Fault::titled("No Picture", "Abstract API answered with something that is not a PNG picture. Try again later."));
        }
        if bytes.is_empty() {
            return Err(Fault::titled("Empty Answer", "Abstract API sent an empty page, so no file was saved."));
        }
        let folder = files::downloads().ok_or("There is no Downloads folder on this computer")?;
        let path = files::save(folder, &name, "abstract-api", ending, bytes).await?;
        Ok(After::Said(self.service.done.into(), files::label(&path)))
    }
}

impl App for Abstract {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(self.setup("API Key Needed", format!("Enter the {} in the extension settings. The Abstract API dashboard shows one key for each service.", self.service.key)));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut actions = vec![view.submit(self.service.button, "ask", Value::Null)];
        if let Kind::Save(_) = self.service.kind {
            actions.push(view.submit("Open in Browser", "browse", Value::Null));
        } else if !screen["result"].is_null() {
            // The address holds the key. It is put together only when one of these is pressed.
            actions.push(view.action("Open in Browser", "browse-result", Value::Null));
            actions.push(view.action("Copy Address with API Key", "copy-address", Value::Null));
            let raw = serde_json::to_string_pretty(&screen["result"]).unwrap_or_default();
            actions.push(kit::copy(view, "Copy Result as JSON", &raw, "Result Copied"));
        }
        let mut fields = inputs(self.service.command, screen);
        let shown = results(self.service.command, &screen["result"]);
        if !shown.is_empty() {
            fields.push(ui::node("Form.Separator", json!({}), vec![]));
            fields.extend(shown);
        }
        Page::new(self.service.title, kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if let "browse-result" | "copy-address" = verb {
            let pairs: Pairs = serde_json::from_value(screen["asked"].clone()).map_err(|_| "Ask again first")?;
            let url = self.address(&pairs);
            return if verb == "copy-address" {
                ui::checked(sdk::copy(ctx, &url).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Address Copied".into(), "It contains your API key".into()))
            } else {
                ui::open_url(ctx, &url).await?;
                Ok(After::Stay)
            };
        }
        let pairs = match query(self.service.command, payload) {
            Ok(pairs) => pairs,
            Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
        };
        kit::typed(screen, payload);
        match (verb, self.service.kind) {
            ("browse", _) => {
                ui::open_url(ctx, &self.address(&pairs)).await?;
                Ok(After::Stay)
            }
            ("ask", Kind::Show) => self.show(&pairs, screen).await,
            ("ask", Kind::Save(ending)) => self.save(&pairs, ending).await,
            _ => Ok(After::Redraw),
        }
    }
}

fn inputs(command: &str, screen: &Value) -> Vec<Value> {
    let input = |id: &str, title: &str, hint: &str| kit::field("TextField", id, title, screen, json!(if id == "location" { "london" } else { "" }), json!({"placeholder": hint}));
    match command {
        "ip-geolocation" => vec![input("ipAddress", "IP Address", "Enter IP address")],
        "holidays" => {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            vec![input("country", "Country", "Two letters, for example US"), kit::field("DatePicker", "date", "Date", screen, json!(today), json!({"placeholder": "2026-03-05"}))]
        }
        "exchange-rates" => vec![input("base", "Base", "For example USD"), input("target", "Target", "For example EUR,GBP")],
        "company-enrichment" => vec![input("domain", "Domain", "example.com")],
        "timezone" => vec![input("location", "Location", "Enter location")],
        "avatars" => vec![input("name", "Name", "John Doe")],
        _ => vec![input("websiteUrl", "Website URL", "https://example.com")],
    }
}

/// `-` stands for what the service left out, as in the original.
fn line(title: &str, value: &Value) -> Value {
    let shown = match value {
        Value::Array(many) => many.iter().map(kit::show).collect::<Vec<_>>().join(", "),
        one => kit::show(one),
    };
    kit::describe(title, if shown.is_empty() { "-" } else { &shown })
}

fn lines(value: &Value, rows: &[(&str, &str)]) -> Vec<Value> {
    rows.iter().map(|(title, name)| line(title, &value[*name])).collect()
}

fn results(command: &str, result: &Value) -> Vec<Value> {
    if result.is_null() {
        return vec![];
    }
    let mut out = match command {
        "ip-geolocation" => return location(result),
        "holidays" => return holidays(array(result)),
        "exchange-rates" => {
            let updated = result["last_updated"].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0));
            let mut out = lines(result, &[("Base", "base")]);
            out.extend(result["exchange_rates"].as_object().into_iter().flatten().map(|(currency, rate)| line(&ui::clean_line(currency, 20), rate)));
            out.extend(updated.map(|at| kit::describe("Last Updated", &at.with_timezone(&chrono::Local).format(kit::MINUTE).to_string())));
            out
        }
        "company-enrichment" => {
            // The second version of the service renamed three fields.
            let either = |new: &str, old: &str| if result[new].is_null() { result[old].clone() } else { result[new].clone() };
            vec![
                line("Name", &either("company_name", "name")),
                line("Domain", &result["domain"]),
                line("Country", &result["country"]),
                line("Locality", &either("city", "locality")),
                line("Employees Count", &either("employee_count", "employees_count")),
                line("Industry", &result["industry"]),
                line("Year Founded", &result["year_founded"]),
                line("LinkedIn URL", &result["linkedin_url"]),
            ]
        }
        _ => lines(result, &[
            ("Datetime", "datetime"),
            ("Timezone Name", "timezone_name"),
            ("Timezone Location", "timezone_location"),
            ("Timezone Abbreviation", "timezone_abbreviation"),
            ("GMT Offset", "gmt_offset"),
            ("Daylight Saving Time", "is_dst"),
            ("Requested Location", "requested_location"),
            ("Latitude", "latitude"),
            ("Longitude", "longitude"),
        ]),
    };
    if out.iter().all(|line| line["props"]["text"] == "-") {
        out = vec![kit::describe("Result", "Abstract API knows nothing about this.")];
    }
    out
}

fn holidays(days: &[Value]) -> Vec<Value> {
    if days.is_empty() {
        return vec![kit::describe("Result", "There is no public holiday on this day.")];
    }
    let mut out = vec![];
    for (index, day) in days.iter().take(50).enumerate() {
        if index > 0 {
            out.push(ui::node("Form.Separator", json!({}), vec![]));
        }
        out.extend(lines(day, &[
            ("Name", "name"),
            ("Name Local", "name_local"),
            ("Language", "language"),
            ("Description", "description"),
            ("Country", "country"),
            ("Location", "location"),
            ("Type", "type"),
            ("Date", "date"),
            ("Date Year", "date_year"),
            ("Date Month", "date_month"),
            ("Date Day", "date_day"),
            ("Week Day", "week_day"),
        ]));
    }
    out
}

fn location(result: &Value) -> Vec<Value> {
    let mut out = vec![kit::describe("Details", "")];
    out.extend(lines(result, &[
        ("IP Address", "ip_address"),
        ("City", "city"),
        ("City Geoname ID", "city_geoname_id"),
        ("Region", "region"),
        ("Region ISO Code", "region_iso_code"),
        ("Region Geoname ID", "region_geoname_id"),
        ("Postal Code", "postal_code"),
        ("Country", "country"),
        ("Country Code", "country_code"),
        ("Country Geoname ID", "country_geoname_id"),
        ("Country Is EU", "country_is_eu"),
        ("Continent", "continent"),
        ("Continent Code", "continent_code"),
        ("Continent Geoname ID", "continent_geoname_id"),
        ("Longitude", "longitude"),
        ("Latitude", "latitude"),
    ]));
    type Part = (&'static str, &'static str, &'static [(&'static str, &'static str)]);
    const PARTS: [Part; 4] = [
        ("Security", "security", &[("Is VPN", "is_vpn")]),
        ("Timezone", "timezone", &[("Name", "name"), ("Abbreviation", "abbreviation"), ("GMT Offset", "gmt_offset"), ("Current Time", "current_time"), ("Is DST", "is_dst")]),
        ("Currency", "currency", &[("Currency Name", "currency_name"), ("Currency Code", "currency_code")]),
        ("Connection", "connection", &[
            ("Autonomous System Number", "autonomous_system_number"),
            ("Autonomous System Organization", "autonomous_system_organization"),
            ("Connection Type", "connection_type"),
            ("ISP Name", "isp_name"),
            ("Organization Name", "organization_name"),
        ]),
    ];
    for (title, name, rows) in PARTS {
        if result[name].is_object() {
            out.push(ui::node("Form.Separator", json!({}), vec![]));
            out.push(kit::describe(title, ""));
            out.extend(lines(&result[name], rows));
        }
    }
    out
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let service = SERVICES.iter().find(|service| service.command == command).ok_or("Unknown command")?;
    let key = text(&payload["preferences"], service.preference).trim().to_owned();
    kit::serve(&Abstract { service, key }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(values: Value) -> Value {
        json!({"formValues": values})
    }

    #[test]
    fn forms_become_queries() {
        let pairs = |command, values| query(command, &typed(values)).unwrap().into_iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("&");
        assert_eq!(pairs("ip-geolocation", json!({"ipAddress": " 2001:db8::1 "})), "ip_address=2001:db8::1");
        assert_eq!(pairs("holidays", json!({"country": "kz", "date": "2026-03-08"})), "country=KZ&year=2026&month=3&day=8");
        assert_eq!(pairs("exchange-rates", json!({"base": "usd", "target": "eur,gbp"})), "base=USD&target=EUR,GBP");
        assert_eq!(pairs("screenshot", json!({"websiteUrl": "https://a.example"})), "url=https://a.example&export_format=png");
        assert_eq!(pairs("avatars", json!({"name": "Ёж 😀"})), "name=Ёж 😀&image_format=png");
    }

    #[test]
    fn mistakes_name_their_field() {
        for (command, values, fields) in [
            ("ip-geolocation", json!({"ipAddress": "1.2.3.400"}), vec!["ipAddress"]),
            ("ip-geolocation", json!({}), vec!["ipAddress"]),
            ("holidays", json!({"date": "мартабря!"}), vec!["country", "date"]),
            ("exchange-rates", json!({"base": "USD", "target": " "}), vec!["target"]),
            ("scrape", json!({"websiteUrl": "file:///etc/hosts"}), vec!["websiteUrl"]),
        ] {
            let errors = query(command, &typed(values)).unwrap_err();
            assert_eq!(errors.iter().map(|(field, _)| *field).collect::<Vec<_>>(), fields, "{command}");
        }
    }

    #[test]
    fn a_company_is_read_in_both_versions() {
        let texts = |value: Value| results("company-enrichment", &value).iter().map(|line| text(&line["props"], "text").to_owned()).collect::<Vec<_>>();
        let new = texts(json!({"company_name": "Мост", "city": "Алматы", "employee_count": 12, "domain": "m.example"}));
        assert_eq!((new[0].as_str(), new[3].as_str(), new[4].as_str(), new[5].as_str()), ("Мост", "Алматы", "12", "-"));
        assert_eq!(texts(json!({"name": "Old", "locality": "X", "employees_count": "5"}))[..1], ["Old"]);
        assert_eq!(texts(json!({})).len(), 1);
    }

    #[test]
    fn a_key_is_cut_out_of_messages() {
        let app = Abstract { service: &SERVICES[0], key: "k3y".into() };
        let reply = web::Reply { status: 400, headers: Default::default(), body: br#"{"error":{"message":"Bad key k3y"}}"#.to_vec() };
        assert_eq!(app.judge(reply).err().unwrap().message, "Bad key …");
    }
}
