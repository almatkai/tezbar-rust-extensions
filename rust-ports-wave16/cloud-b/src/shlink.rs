//! Shlink: short links on a server of its own, with their visits and QR codes.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, stamp, tag, text, After, Api, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone};
use qrcodegen::{QrCode, QrCodeEcc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

/// Whether QR codes are shown, and what was last chosen in the form.
const CHOICES: &str = "choices";
const REMEMBERED: [&str; 4] = ["domain", "shortCodeLength", "crawlable", "forwardQuery"];
const PAGE: usize = 20;

struct Shlink {
    command: String,
    preferences: Value,
}

/// A QR code as a PNG file, about 260 pixels wide, with the quiet zone that the standard asks for.
fn qr_png(address: &str) -> Result<Vec<u8>, String> {
    const QUIET: usize = 4;
    let failed = "The QR code could not be drawn";
    let code = QrCode::encode_text(address, QrCodeEcc::Medium)
        .or_else(|_| QrCode::encode_text(address, QrCodeEcc::Low))
        .map_err(|_| "This address is too long for a QR code")?;
    let modules = usize::try_from(code.size()).unwrap_or_default() + 2 * QUIET;
    let scale = (260 / modules).max(2);
    let side = modules * scale;
    let place = |pixel: usize| i32::try_from(pixel / scale).unwrap_or_default() - i32::try_from(QUIET).unwrap_or_default();
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        pixels.extend((0..side).map(|x| if code.get_module(place(x), place(y)) { 0u8 } else { 255 }));
    }
    let width = u32::try_from(side).map_err(|_| failed)?;
    let mut out = vec![];
    let mut encoder = png::Encoder::new(&mut out, width, width);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| failed)?;
    writer.write_image_data(&pixels).map_err(|_| failed)?;
    writer.finish().map_err(|_| failed)?;
    Ok(out)
}

fn qr_markdown(address: &str) -> String {
    match qr_png(address) {
        Ok(png) => format!("![QR code](data:image/png;base64,{})", STANDARD.encode(png)),
        Err(why) => why,
    }
}

/// A web address that stands alone in the clipboard.
fn web_address(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let good = !raw.contains(char::is_whitespace) && url::Url::parse(raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    good.then_some(raw)
}

/// `2027-03-31 18:00` in the time zone of this computer, with its offset and without milliseconds.
fn moment(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Ok(exact) = DateTime::parse_from_rfc3339(raw) {
        return Some(exact.to_rfc3339_opts(SecondsFormat::Secs, false));
    }
    let local = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())
        .or_else(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))?;
    Local.from_local_datetime(&local).earliest().map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, false))
}

/// Picked tags and typed ones together. Shlink takes no spaces in a tag.
fn tags(form: &Value) -> Vec<String> {
    let picked = array(&form["tags"]).iter().filter_map(Value::as_str);
    let mut found: Vec<String> = vec![];
    for raw in picked.chain(text(form, "customTags").split(',')) {
        let tag = raw.split_whitespace().collect::<Vec<_>>().join("-");
        if !tag.is_empty() && !found.contains(&tag) {
            found.push(tag);
        }
    }
    found
}

fn new_link(form: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let value = |name: &str| show(&form[name]).trim().to_owned();
    let (mut body, mut errors) = (json!({"crawlable": kit::ticked(form, "crawlable"), "forwardQuery": kit::ticked(form, "forwardQuery"), "tags": tags(form)}), vec![]);
    let long = text(form, "longUrl").trim();
    if url::Url::parse(long).is_ok_and(|u| u.host_str().is_some()) {
        body["longUrl"] = json!(long);
    } else {
        errors.push(("longUrl", "Enter a full address, such as https://example.com/page".to_owned()));
    }
    for name in ["title", "domain", "customSlug"] {
        if !value(name).is_empty() {
            body[name] = json!(value(name));
        }
    }
    for (name, least) in [("shortCodeLength", 4), ("maxVisits", 1)] {
        match value(name) {
            empty if empty.is_empty() => {}
            raw => match raw.parse::<u32>().ok().filter(|n| *n >= least) {
                Some(number) => body[name] = json!(number),
                None => errors.push((name, format!("Enter a whole number from {least} on"))),
            },
        }
    }
    for name in ["validSince", "validUntil"] {
        match value(name) {
            empty if empty.is_empty() => {}
            raw => match moment(&raw) {
                Some(time) => body[name] = json!(time),
                None => errors.push((name, "Write the time as 2027-03-31 18:00".into())),
            },
        }
    }
    if errors.is_empty() { Ok(body) } else { Err(errors) }
}

impl Shlink {
    fn api(&self) -> Result<Api, Fault> {
        let base = kit::server(&self.preferences, "hostUrl", "Shlink address")?;
        let key = kit::setting(&self.preferences, "apiKey", "Shlink API key", None)?;
        Ok(Api::at(format!("{base}/rest/v3")).signed("X-Api-Key", "", &key))
    }

    async fn load_links(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let appending = screen["appending"] == true;
        let page = if appending { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let mut path = format!("/short-urls?page={page}&itemsPerPage={PAGE}");
        let query = text(screen, "query").trim();
        if !query.is_empty() {
            path.push_str(&format!("&searchTerm={}", enc(query)));
        }
        let mut body = self.api()?.get(&path).await?;
        let new = kit::rows(&mut body, "/shortUrls/data", "Shlink answered without a list of links")?;
        let more = !new.is_empty();
        kit::keep(screen, new);
        let pages = body["shortUrls"]["pagination"]["pagesCount"].as_u64().unwrap_or(1);
        (screen["page"], screen["more"]) = (json!(page), json!(more && page < pages));
        if !appending {
            screen["qr"] = sdk::read_store(ctx, CHOICES).await?["qr"].take();
        }
        Ok(())
    }

    async fn load_form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api()?;
        let (domains, known) = tokio::join!(api.get("/domains"), api.get("/tags"));
        let domains = domains?;
        screen["domains"] = domains["domains"]["data"].as_array().cloned().ok_or("Shlink answered without a list of domains")?.into();
        // Without the tags the form still works.
        screen["known"] = known.map(|mut t| kit::take(&mut t, "/tags/data")).unwrap_or_default();
        screen["last"] = sdk::read_store(ctx, CHOICES).await?["form"].take();
        if screen["longUrl"].is_null() {
            let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
            let copied = copied.as_str().or(copied["text"].as_str()).unwrap_or_default();
            screen["longUrl"] = json!(web_address(copied).unwrap_or_default());
        }
        Ok(())
    }

    fn draw_links(screen: &Value, view: &mut View) -> Page {
        let (again, shows_code) = (refresh(view), screen["qr"] == true);
        let toggle = view.action(if shows_code { "Hide QR Codes" } else { "Show QR Codes" }, "show-qr", !shows_code);
        let query = text(screen, "query");
        let window = kit::window(screen, array(&screen["rows"]), |_| query.to_owned());
        let mut rows = vec![];
        for link in &window.rows {
            let (short, long, visits, meta) = (text(link, "shortUrl"), text(link, "longUrl"), &link["visitsSummary"], &link["meta"]);
            let actions = vec![
                copy(view, "Copy Short URL", short, "Short URL copied"),
                view.action("Copy QR Code", "copy-qr", short),
                view.action("Open Short URL", "open", short),
                copy(view, "Copy Long URL", long, "Long URL copied"),
                toggle.clone(),
                again.clone(),
                danger(view, "Delete Short URL", "delete", json!({"code": link["shortCode"], "domain": link["domain"], "short": short})),
            ];
            let title = Some(text(link, "title")).filter(|t| !t.is_empty()).unwrap_or(long);
            let total = show(&visits["total"]);
            let limit = show(&meta["maxVisits"]);
            let count = if limit.is_empty() { total.clone() } else { format!("{total} of {limit}") };
            let accessories = vec![tag(total, "yellow"), note(stamp(text(link, "dateCreated")))];
            let mut item = Row { id: short, title, icon: icon("link", "blue"), accessories, actions, ..Row::default() }.build();
            let names = array(&link["tags"]).iter().map(show).collect::<Vec<_>>().join(", ");
            let markdown = if shows_code { qr_markdown(short) } else { String::new() };
            aside(
                &mut item,
                &markdown,
                &[
                    ("Short URL", short.into()),
                    ("Long URL", long.into()),
                    ("Visits", count),
                    ("Visits by People", show(&visits["nonBots"])),
                    ("Visits by Bots", show(&visits["bots"])),
                    ("Tags", names),
                    ("Valid Since", stamp(text(meta, "validSince"))),
                    ("Valid Until", stamp(text(meta, "validUntil"))),
                    ("Search Engines Allowed", show(&link["crawlable"])),
                    ("Query Is Passed On", show(&link["forwardQuery"])),
                    ("Created", stamp(text(link, "dateCreated"))),
                ],
            );
            rows.push(item);
        }
        let detailed = !rows.is_empty();
        if rows.is_empty() {
            rows.push(window.nothing("No Short URLs", "Links that you shorten appear here.", &[again]));
        }
        Page::new("Short URLs", window.list("Search short URLs", rows, json!({"isShowingDetail": detailed})))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let last = |name: &str, otherwise: Value| if screen["last"][name].is_null() { otherwise } else { screen["last"][name].clone() };
        let domains: Vec<&Value> = array(&screen["domains"]).iter().filter(|d| !text(d, "domain").is_empty()).collect();
        let usual = domains.iter().find(|d| d["isDefault"] == true).or(domains.first()).map(|d| text(d, "domain")).unwrap_or_default();
        let chosen = last("domain", json!(usual));
        let chosen = if domains.iter().any(|d| d["domain"] == chosen) { chosen } else { json!(usual) };
        let options: Vec<Value> = domains.iter().map(|d| json!([d["domain"], d["domain"]])).collect();
        let known: Vec<Value> = array(&screen["known"]).iter().filter(|t| t.is_string()).map(|t| json!([t, t])).collect();

        let mut fields = vec![
            kit::field("TextField", "longUrl", "Long URL", screen, screen["longUrl"].clone(), json!({"required": true, "placeholder": "https://example.com/page"})),
            kit::field("TextField", "title", "Title", screen, json!(""), json!({"placeholder": "Optional"})),
        ];
        if !known.is_empty() {
            fields.push(kit::field("TagPicker", "tags", "Tags", screen, json!([]), json!({"options": known})));
        }
        fields.extend([
            kit::field("TextField", "customTags", "New Tags", screen, json!(""), json!({"placeholder": "Optional, separated by commas"})),
            kit::field("Dropdown", "domain", "Domain", screen, chosen, json!({"options": options})),
            kit::field("TextField", "customSlug", "Custom Slug", screen, json!(""), json!({"placeholder": "Optional, used instead of a random code"})),
            kit::field("TextField", "shortCodeLength", "Length of the Code", screen, last("shortCodeLength", json!("")), json!({"placeholder": "Optional, 4 or more"})),
            kit::field("TextField", "maxVisits", "Most Visits", screen, json!(""), json!({"placeholder": "Optional"})),
            kit::field("DatePicker", "validSince", "Valid Since", screen, json!(""), json!({"placeholder": "YYYY-MM-DD HH:MM"})),
            kit::field("DatePicker", "validUntil", "Valid Until", screen, json!(""), json!({"placeholder": "YYYY-MM-DD HH:MM"})),
            kit::field("Checkbox", "crawlable", "Search Engines", screen, last("crawlable", json!(false)), json!({"label": "Allow search engines to visit the link"})),
            kit::field("Checkbox", "forwardQuery", "Query", screen, last("forwardQuery", json!(true)), json!({"label": "Pass the query of the short URL on to the long one"})),
        ]);
        let actions = vec![view.submit("Create and Copy", "create", Value::Null)];
        Page::new("Shorten URL", kit::form(fields, actions))
    }

    fn draw_made(screen: &Value, view: &mut View) -> Page {
        let short = text(screen, "short");
        let actions = vec![copy(view, "Copy Short URL", short, "Short URL copied"), view.action("Open Short URL", "open", short), view.action("Copy QR Code", "copy-qr", short)];
        let state = if screen["copied"] == true { "The short URL is in the clipboard." } else { "The short URL was created, but the clipboard refused it. Copy it from here." };
        let markdown = format!("# {}\n\n{state}\n\n{}", ui::escape_markdown(short), qr_markdown(short));
        Page::new("Short URL Created", kit::detail(&markdown, &[("Long URL", text(screen, "long").into())], actions))
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let body = new_link(form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
        kit::typed(screen, payload);
        let api = self.api()?;
        let long = body["longUrl"].clone();
        let made = api.json(&api.write(Method::POST, "/short-urls", Body::Json(body)).await?)?;
        let short = text(&made, "shortUrl");
        if short.is_empty() {
            return Err("Shlink created the link but did not tell its address. Look into the list of short URLs.".into());
        }
        let copied = ui::copy_text(ctx, short, "").await.is_ok();
        let choices: serde_json::Map<String, Value> = REMEMBERED.iter().map(|name| ((*name).to_owned(), form[*name].clone())).collect();
        // A form that forgets is no reason to hide the new link.
        let _ = sdk::update_store(ctx, CHOICES, move |saved| {
            saved["form"] = Value::Object(choices);
            Ok(())
        })
        .await;
        // Going back leads to a fresh form, so that the same link is not created twice by accident.
        (screen["values"], screen["longUrl"]) = (Value::Null, json!(""));
        Ok(After::Push(json!({"name": "made", "short": short, "long": long, "copied": copied})))
    }
}

async fn copy_qr(ctx: &ExtensionContext, address: &str) -> Result<After, Fault> {
    let file = tempfile::Builder::new().prefix("tezbar-qr-").suffix(".png").tempfile().map_err(|_| "The QR code could not be saved")?;
    tokio::fs::write(file.path(), qr_png(address)?).await.map_err(|_| "The QR code could not be saved")?;
    let reply = ctx.host("host.clipboard.writeImage", json!({"path": file.path()})).await?;
    ui::checked(reply, "Tezbar could not write to the clipboard")?;
    Ok(After::Said("QR Code Copied".into(), address.into()))
}

impl App for Shlink {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": if self.command == "shorten-url" { "form" } else { "links" }})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "name") == "links"
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "links" => self.load_links(ctx, screen).await,
            "form" => self.load_form(ctx, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "form" => Self::draw_form(screen, view),
            "made" => Self::draw_made(screen, view),
            _ => Self::draw_links(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => self.create(ctx, payload, screen).await,
            "copy-qr" => copy_qr(ctx, data.as_str().unwrap_or_default()).await,
            "show-qr" => {
                let on = data == true;
                sdk::update_store(ctx, CHOICES, move |saved| {
                    saved["qr"] = json!(on);
                    Ok(())
                })
                .await?;
                screen["qr"] = json!(on);
                Ok(After::Redraw)
            }
            "delete" => {
                let short = show(&data["short"]);
                if !kit::confirm(ctx, &format!("Delete {short}?"), "The short URL stops working, and its visits are lost.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let mut path = format!("/short-urls/{}", kit::part(text(&data, "code"))?);
                if let Some(domain) = data["domain"].as_str().filter(|d| !d.is_empty()) {
                    path.push_str(&format!("?domain={}", enc(domain)));
                }
                self.api()?.write(Method::DELETE, &path, Body::Empty).await?;
                Ok(After::Changed("Short URL Deleted".into(), short))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Shlink { command: command.to_owned(), preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_a_request() {
        let form = json!({"longUrl": " https://example.com/привет ", "tags": ["a"], "customTags": "b c, a,,", "shortCodeLength": "6", "maxVisits": "", "title": "Т", "domain": "s.example", "forwardQuery": true, "crawlable": "false"});
        assert_eq!(
            new_link(&form),
            Ok(json!({"longUrl": "https://example.com/привет", "tags": ["a", "b-c"], "shortCodeLength": 6, "title": "Т", "domain": "s.example", "forwardQuery": true, "crawlable": false}))
        );
        let bad = json!({"longUrl": "example", "shortCodeLength": "3", "maxVisits": "0", "validSince": "soon"});
        assert_eq!(new_link(&bad).unwrap_err().iter().map(|e| e.0).collect::<Vec<_>>(), ["longUrl", "shortCodeLength", "maxVisits", "validSince"]);
    }

    #[test]
    fn times_carry_an_offset_and_no_milliseconds() {
        let time = moment("2027-03-31 18:00").unwrap();
        assert!(time.starts_with("2027-03-31T18:00:00") && time.len() == 25, "{time}");
        assert!(moment("2027-03-31").unwrap().starts_with("2027-03-31T00:00:00"));
        assert_eq!(moment("2027-03-31T18:00:00.123Z").as_deref(), Some("2027-03-31T18:00:00+00:00"));
        assert_eq!((moment(""), moment("31.03.2027")), (None, None));
    }

    #[test]
    fn only_a_lone_address_is_taken_from_the_clipboard() {
        assert_eq!(web_address(" https://a.example/x \n"), Some("https://a.example/x"));
        for other in ["", "text", "see https://a.example", "javascript:alert(1)", "https://"] {
            assert_eq!(web_address(other), None, "{other}");
        }
    }

    #[test]
    fn a_qr_code_has_its_corner_mark_and_a_quiet_zone() {
        let bytes = qr_png("https://s.example/abc").unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let side = reader.next_frame(&mut pixels).unwrap().width as usize;
        let scale = side / 33;
        let dark = |x: usize, y: usize| pixels[((y + 4) * scale + 1) * side + (x + 4) * scale + 1] == 0;
        assert!(side.is_multiple_of(33) && (0..7).all(|n| dark(n, 0) && dark(0, n)) && !dark(1, 1) && dark(3, 3) && !dark(7, 7));
        assert!(pixels[..4 * scale * side].iter().all(|p| *p == 255));
        assert!(qr_png(&"a".repeat(4000)).is_err());
        assert!(qr_markdown("x").starts_with("![QR code](data:image/png;base64,"));
    }
}
