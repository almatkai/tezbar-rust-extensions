//! Contentful: entries, assets, users and roles of a space, over the management interface. The token
//! goes into the Authorization header. Everything is only read here.
use crate::kit::{self, array, text, After, App, Call, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const API: &str = "https://api.contentful.com";
const SITE: &str = "https://app.contentful.com";
const SERVICE: &str = "Contentful";
const LOCALE: &str = "en-US";
const ALL: &str = "__all__";
const PAGE: usize = 100;

/// The space or the environment from the settings. It becomes a part of addresses.
fn part(preferences: &Value, name: &str, label: &str, default: &str) -> Result<String, Fault> {
    let value = text(preferences, name).trim();
    let value = if value.is_empty() { default } else { value };
    if value.is_empty() {
        return Err(Fault::setup("Settings Missing", format!("Add the {label} in the extension settings.")));
    }
    if value.len() > 100 || value.starts_with('.') || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        return Err(Fault::setup("Settings Not Valid", format!("The {label} in the extension settings contains characters it cannot have.")));
    }
    Ok(value.to_owned())
}

fn space(preferences: &Value) -> Result<String, Fault> {
    part(preferences, "space", "Contentful space ID", "")
}

/// Reads from the space, or with `inside` from its environment.
async fn get(call: Call<'_>, inside: bool, path: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
    let preferences = call.preferences();
    let token = kit::key(preferences, "token", "Contentful management token")?;
    let mut base = format!("{API}/spaces/{}", space(preferences)?);
    if inside {
        base = format!("{base}/environments/{}", part(preferences, "environment", "Contentful environment", "master")?);
    }
    let address = kit::address(&format!("{base}/{path}"), query);
    // Entries come with all their texts.
    let reply = kit::read(|| Request::get(address.as_str()).bearer(&token).timeout(20).limit(16 * 1024 * 1024)).await?;
    if reply.status == 404 {
        return Err(Fault::setup("Space Not Found", "Contentful does not know this space or environment, or the token has no access to it. Check the extension settings."));
    }
    kit::judge(reply, SERVICE)
}

fn items(answer: &Value) -> Result<&[Value], Fault> {
    answer["items"].as_array().map(Vec::as_slice).ok_or_else(|| kit::unreadable(SERVICE))
}

/// The value of a field in the usual language, or in the first one that has it.
fn localized(field: &Value) -> &Value {
    match field.get(LOCALE) {
        Some(value) => value,
        None => field.as_object().and_then(|all| all.values().next()).unwrap_or(&Value::Null),
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => kit::clip(&ui::bounded(text, 2000), 500),
        // Whole documents can be in a field.
        other => kit::clip(&ui::clean_line(&other.to_string(), 2000), 500),
    }
}

/// As Contentful documents it. An entry is archived only after it was unpublished, so that comes first.
fn status(sys: &Value) -> (&'static str, &'static str) {
    let number = |name: &str| sys[name].as_u64().filter(|number| *number > 0);
    match (number("archivedVersion"), number("publishedVersion")) {
        (Some(_), _) => ("archived", "magenta"),
        (_, None) => ("draft", "orange"),
        (_, Some(published)) if number("version").unwrap_or_default() >= published + 2 => ("changed", "blue"),
        _ => ("published", "green"),
    }
}

/// The parts of an entry that are shown.
fn entry(raw: &Value, types: &Value) -> Option<Value> {
    let id = raw["sys"]["id"].as_str().filter(|id| !id.is_empty())?;
    let kind = &types[text(&raw["sys"]["contentType"]["sys"], "id")];
    let title = shown(localized(&raw["fields"][text(kind, "title")]));
    let (status, color) = status(&raw["sys"]);
    let lines = |object: &Value, pick: fn(&Value) -> &Value| -> Vec<Value> {
        object.as_object().into_iter().flatten().take(100).map(|(name, value)| json!([name, shown(pick(value))])).collect()
    };
    Some(json!({
        "id": id, "title": title, "type": text(kind, "name"), "status": status, "color": color,
        "fields": lines(&raw["fields"], localized), "sys": lines(&raw["sys"], |value| value),
    }))
}

fn types(answer: &Value) -> Result<Value, Fault> {
    let one = |raw: &Value| {
        let id = raw["sys"]["id"].as_str()?;
        Some((id.to_owned(), json!({"name": ui::clean_line(raw["name"].as_str().unwrap_or(id), 200), "title": text(raw, "displayField")})))
    };
    Ok(Value::Object(items(answer)?.iter().filter_map(one).collect()))
}

/// The preview of a file: a small version of a picture, or a sign for anything else.
fn preview(file: &Value) -> Value {
    let (kind, url) = (text(file, "contentType"), text(file, "url"));
    if kind.contains("video") {
        return json!("▶");
    }
    let Some(url) = url.starts_with("//").then(|| web::safe_link(&format!("https:{url}"))).flatten().filter(|_| kind.starts_with("image/")) else {
        return json!("▤");
    };
    let scaled = url.starts_with("https://images.ctfassets.net/") && !url.contains('?') && !kind.contains("svg");
    json!(if scaled { format!("{url}?w=400") } else { url })
}

fn asset(raw: &Value) -> Option<Value> {
    let id = raw["sys"]["id"].as_str().filter(|id| !id.is_empty())?;
    Some(json!({"id": id, "title": shown(localized(&raw["fields"]["title"])), "content": preview(localized(&raw["fields"]["file"]))}))
}

fn person(raw: &Value) -> Option<Value> {
    Some(json!({
        "id": raw["sys"]["id"].as_str()?, "title": ui::clean_line(&format!("{} {}", text(raw, "firstName"), text(raw, "lastName")), 200),
        "subtitle": ui::clean_line(text(raw, "email"), 200), "picture": web::safe_link(text(raw, "avatarUrl")),
        "updated": text(&raw["sys"], "updatedAt"), "safe": raw["2faEnabled"] == true,
    }))
}

fn role(raw: &Value) -> Option<Value> {
    let cell = |value: &Value| if value.is_null() { String::new() } else { ui::escape_markdown(&shown(value)) };
    let list = |value: &Value| match value.as_array() {
        Some(all) => all.iter().map(shown).collect::<Vec<_>>(),
        None => vec![shown(value)],
    };
    let policies = array(&raw["policies"]).iter().take(200).map(|policy| {
        format!("| {} | {} | {} |", cell(&policy["effect"]), ui::escape_markdown(&list(&policy["actions"]).join(", ")), cell(&policy["constraint"]))
    });
    let permissions = raw["permissions"].as_object().into_iter().flatten().take(100).map(|(name, value)| json!([name, list(value)]));
    Some(json!({
        "id": raw["sys"]["id"].as_str()?, "title": ui::clean_line(text(raw, "name"), 200), "subtitle": ui::clean_line(text(raw, "description"), 300),
        "updated": text(&raw["sys"], "updatedAt"), "policies": policies.collect::<Vec<_>>().join("\n"), "permissions": permissions.collect::<Vec<_>>(),
    }))
}

/// "3d ago", from a written date.
fn since(date: &str) -> Value {
    let time = chrono::DateTime::parse_from_rfc3339(date).map(|time| kit::ago(time.timestamp_millis()));
    kit::note(time.unwrap_or_default())
}

struct Contentful<'a>(&'a str);

impl Contentful<'_> {
    fn open(&self, call: Call, view: &mut View, path: &str) -> String {
        let space = space(call.preferences()).unwrap_or_default();
        view.action("Open in Contentful", "open", format!("{SITE}/spaces/{space}/{path}"))
    }

    fn details(&self, screen: &Value, view: &mut View) -> String {
        view.action(if screen["detail"] == true { "Hide Detail" } else { "Show Detail" }, "detail", Value::Null)
    }

    fn entries(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        let detail = screen["detail"] == true;
        let mut rows = vec![];
        for entry in array(&screen["items"]) {
            let id = text(entry, "id");
            let actions = vec![self.open(call, view, &format!("entries/{}", sdk::encode_component(id))), self.details(screen, view)];
            let accessories = if detail { vec![] } else { vec![kit::note(text(entry, "type")), kit::tag(text(entry, "status"), text(entry, "color"))] };
            let mut row = Row { id, title: text(entry, "title"), icon: kit::icon("▤", "secondary-text"), accessories, actions, ..Default::default() }.build();
            if detail {
                let mut facts = vec![Fact::label("id", id), Fact::Tags("Type".into(), vec![text(entry, "type").into()]), Fact::Tags("Status".into(), vec![text(entry, "status").into()])];
                for (name, title) in [("fields", "Fields"), ("sys", "Sys")] {
                    facts.push(Fact::Line);
                    facts.extend(array(&entry[name]).iter().map(|line| Fact::label(&format!("{title}: {}", line[0].as_str().unwrap_or_default()), line[1].as_str().unwrap_or_default())));
                }
                kit::aside(&mut row, "", facts);
            }
            rows.push(row);
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view, "Refresh")];
            rows.push(ui::empty("List.EmptyView", "No Entries", "Contentful has no entry like this.", &ids));
        }
        let mut props = kit::searching(text(screen, "query"), "Search content");
        let mut names: Vec<_> = screen["types"].as_object().into_iter().flatten().map(|(id, kind)| (id.as_str(), text(kind, "name"))).collect();
        names.sort_by_cached_key(|(_, name)| name.to_lowercase());
        props["searchBarAccessory"] = view.dropdown("Content Type", screen["type"].as_str().unwrap_or(ALL), "type", [(ALL, "All")].into_iter().chain(names));
        props["isShowingDetail"] = json!(detail);
        Page::new("Search Content", kit::list(rows, props))
    }

    fn assets(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        let mut cells = vec![];
        for asset in array(&screen["items"]) {
            let (id, title) = (text(asset, "id"), text(asset, "title"));
            let actions = vec![self.open(call, view, &format!("assets/{}", sdk::encode_component(id)))];
            cells.push(kit::cell(id, if title.is_empty() { "Untitled" } else { title }, "", asset["content"].clone(), actions));
        }
        if cells.is_empty() {
            let ids = [kit::refresh(view, "Refresh")];
            cells.push(ui::empty("Grid.EmptyView", "No Assets", "Contentful has no asset like this.", &ids));
        }
        let mut props = kit::searching(text(screen, "query"), "Search assets");
        props["pagination"] = json!({"hasMore": screen["more"] == true, "pageSize": PAGE});
        Page::new("Search Assets", ui::node("Grid", props, cells))
    }

    fn members(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        let roles = text(screen, "members") == "role";
        let detail = roles && screen["detail"] == true;
        let mut rows = vec![];
        for item in array(&screen["items"]) {
            let mut actions = vec![self.open(call, view, if roles { "settings/roles" } else { "settings/users" })];
            if roles {
                actions.push(self.details(screen, view));
            }
            let mut accessories = if detail { vec![] } else { vec![since(text(item, "updated"))] };
            if !roles {
                accessories.push(kit::tag("2FA", if item["safe"] == true { "green" } else { "red" }));
            }
            let icon = if item["picture"].is_string() { json!({"source": item["picture"], "mask": "circle"}) } else { kit::icon("♙", "secondary-text") };
            let subtitle = if detail { "" } else { text(item, "subtitle") };
            let mut row = Row { id: text(item, "id"), title: text(item, "title"), subtitle, icon, accessories, actions, ..Default::default() }.build();
            if detail {
                let facts = array(&item["permissions"]).iter().map(|line| {
                    let values = array(&line[1]).iter().filter_map(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned);
                    Fact::Tags(line[0].as_str().unwrap_or_default().into(), values.collect())
                });
                let policies = format!("## Policies\n\n| effect | actions | constraint |\n|--------|---------|------------|\n{}", text(item, "policies"));
                kit::aside(&mut row, &policies, facts.collect());
            }
            rows.push(row);
        }
        let (title, thing) = if roles { ("Roles", "Search roles") } else { ("Users", "Search users") };
        if rows.is_empty() {
            let ids = [kit::refresh(view, "Refresh")];
            rows.push(ui::empty("List.EmptyView", &format!("No {title}"), "The space has none.", &ids));
        }
        Page::new(title, kit::list(rows, json!({"filtering": true, "searchBarPlaceholder": thing, "isShowingDetail": detail})))
    }
}

impl App for Contentful<'_> {
    fn home(&self, call: Call) -> Value {
        let members = if text(&call.payload["argumentValues"], "type") == "role" { "role" } else { "user" };
        json!({"server": self.0 != "search-users", "query": "", "type": ALL, "members": members})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        let items = match self.0 {
            "search" => {
                if !screen["types"].is_object() {
                    screen["types"] = types(&get(call, true, "content_types", &[("limit", "1000")]).await?)?;
                }
                let mut asked = vec![("query", query.as_str())];
                let kind = screen["type"].as_str().filter(|kind| *kind != ALL).map(str::to_owned);
                asked.extend(kind.as_deref().map(|kind| ("content_type", kind)));
                let answer = get(call, true, "entries", &asked).await?;
                items(&answer)?.iter().filter_map(|raw| entry(raw, &screen["types"])).collect::<Vec<_>>()
            }
            "search-assets" => return self.page(call, screen, 0).await,
            _ if screen["members"] == "role" => items(&get(call, false, "roles", &[("limit", "100")]).await?)?.iter().filter_map(role).collect(),
            _ => items(&get(call, false, "users", &[("limit", "100")]).await?)?.iter().filter_map(person).collect(),
        };
        screen["items"] = json!(items);
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        match self.0 {
            "search" => self.entries(call, screen, view),
            "search-assets" => self.assets(call, screen, view),
            _ => self.members(call, screen, view),
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, _data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "detail" => screen["detail"] = json!(screen["detail"] != true),
            "type" => {
                let chosen = call.field("value");
                screen["type"] = json!(if screen["types"].get(chosen).is_some() { chosen } else { ALL });
                return Ok(After::Reload);
            }
            "more" => {
                let skip = screen["next"].as_u64().unwrap_or_default() as usize;
                self.page(call, screen, skip).await?;
            }
            _ => return Ok(After::Stay),
        }
        Ok(After::Redraw)
    }
}

impl Contentful<'_> {
    /// Fetches the assets after the first `skip`.
    async fn page(&self, call: Call<'_>, screen: &mut Value, skip: usize) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        let answer = get(call, true, "assets", &[("skip", &skip.to_string()), ("limit", &PAGE.to_string()), ("query", &query)]).await?;
        let raw = items(&answer)?;
        let mut all = if skip == 0 { vec![] } else { array(&screen["items"]).to_vec() };
        for asset in raw.iter().filter_map(asset) {
            if !all.iter().any(|known| known["id"] == asset["id"]) {
                all.push(asset);
            }
        }
        let next = skip + PAGE;
        let more = !raw.is_empty() && answer["total"].as_u64().is_some_and(|total| (next as u64) < total) && all.len() < 5_000;
        screen["more"] = json!(more);
        screen["next"] = json!(next);
        screen["items"] = json!(all);
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Contentful(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_of_an_entry_is_read_from_its_versions() {
        for (sys, wanted) in [
            (json!({"version": 3}), "draft"),
            (json!({"version": 5, "archivedVersion": 4}), "archived"),
            (json!({"version": 5, "publishedVersion": 4}), "published"),
            (json!({"version": 6, "publishedVersion": 4}), "changed"),
            (json!(null), "draft"),
        ] {
            assert_eq!(status(&sys).0, wanted);
        }
    }

    #[test]
    fn entries_are_named_by_their_type() {
        let types = types(&json!({"items": [{"sys": {"id": "post"}, "name": "Post", "displayField": "headline"}, {"sys": {}}, 5]})).unwrap();
        let raw = json!({"sys": {"id": "e1", "version": 1, "contentType": {"sys": {"id": "post"}}}, "fields": {"headline": {"en-US": "Hello"}, "body": {"de": {"a": [1]}}}});
        let made = entry(&raw, &types).unwrap();
        assert_eq!((text(&made, "title"), text(&made, "type")), ("Hello", "Post"));
        assert!(array(&made["fields"]).contains(&json!(["body", "{\"a\":[1]}"])));
        let odd = entry(&json!({"sys": {"id": "e2", "contentType": 5}, "fields": []}), &types).unwrap();
        assert_eq!((text(&odd, "title"), text(&odd, "type")), ("", ""));
        assert!(entry(&json!({"fields": {}}), &types).is_none() && entry(&json!([]), &types).is_none());
        assert!(shown(&json!("я".repeat(5000))).len() < 520);
    }

    #[test]
    fn previews_come_from_the_service_alone() {
        let of = |kind: &str, url: &str| preview(&json!({"contentType": kind, "url": url}));
        assert_eq!(of("image/png", "//images.ctfassets.net/s/a.png"), "https://images.ctfassets.net/s/a.png?w=400");
        assert_eq!(of("image/svg+xml", "//images.ctfassets.net/s/a.svg"), "https://images.ctfassets.net/s/a.svg");
        assert_eq!(of("video/mp4", "//videos.ctfassets.net/s/a.mp4"), "▶");
        for other in ["file:///etc/passwd", "", "//u:p@x.example/a", "a.png"] {
            assert_eq!(of("image/png", other), "▤");
        }
        assert_eq!(preview(&Value::Null), "▤");
    }

    #[test]
    fn settings_cannot_change_the_address() {
        let of = |space: &str| part(&json!({"space": space}), "space", "space", "");
        assert_eq!(of(" abc-1_2 ").as_deref(), Ok("abc-1_2"));
        for bad in ["", "a/b", "..", "a?b", "a b", "a#b", "é"] {
            assert!(of(bad).unwrap_err().settings, "{bad}");
        }
        assert_eq!(part(&json!({}), "environment", "e", "master").as_deref(), Ok("master"));
    }
}
