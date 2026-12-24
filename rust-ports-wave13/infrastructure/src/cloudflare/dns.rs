//! DNS screens: record lists, the record form and the toolkit.
use super::{
    api::{Api, DASH},
    records::{self, proxiable, TYPES},
};
use crate::kit::{self, array, copy, danger, note, refresh, show, stamp, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{encode_component as enc, ExtensionContext};
use tezbar_port_kit::{ui, web};

const ZONE_FILE_LIMIT: u64 = 256 * 1024;
const PICKABLE: usize = 1000;

pub fn dash(zone: &Value) -> String {
    format!("{DASH}/{}/{}", enc(text(zone, "account")), enc(text(zone, "name")))
}

pub fn zone_path(zone: &Value) -> String {
    format!("zones/{}", enc(text(zone, "id")))
}

fn slim(record: &Value) -> Value {
    let mut slim = json!({});
    for key in ["id", "type", "name", "content", "ttl", "proxied", "comment", "tags", "priority", "data", "settings"] {
        if !record[key].is_null() {
            slim[key] = record[key].clone();
        }
    }
    slim
}

/// What the content field of the form shows for an existing record.
fn editable(record: &Value) -> String {
    let data = &record["data"];
    match text(record, "type") {
        "SRV" if data.is_object() => {
            format!("{} {} {} {}", show(&data["priority"]), show(&data["weight"]), show(&data["port"]), show(&data["target"]))
        }
        "CAA" if data.is_object() => format!("{} {} \"{}\"", show(&data["flags"]), show(&data["tag"]), show(&data["value"])),
        _ => text(record, "content").into(),
    }
}

fn describe(record: &Value) -> String {
    format!("{} {} → {}", text(record, "type"), text(record, "name"), ui::clean_line(text(record, "content"), 200))
}

pub async fn load(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let zone = screen["zone"].clone();
    match text(screen, "name") {
        "records" | "bulk" => {
            let found = api.all(&format!("{}/dns_records", zone_path(&zone)), &[], 100).await?;
            screen["rows"] = found.iter().map(slim).collect();
            if screen["name"] == "bulk" {
                screen["zones"] = json!(api.zones().await?);
            }
        }
        "dns-search" => {
            let query = text(screen, "query").trim().to_owned();
            screen["failed"] = json!(0);
            screen["rows"] = json!([]);
            if query.chars().count() < 2 {
                return Ok(());
            }
            let zones = api.zones().await?;
            let total = zones.len();
            let results = kit::fan_out(zones, 5, |zone| {
                let (api, query) = (api.clone(), query.clone());
                async move {
                    let params = [("search", query), ("match", "any".into())];
                    let found = api.all(&format!("{}/dns_records", zone_path(&zone)), &params, 100).await;
                    found.map(|rows| {
                        rows.iter()
                            .map(|r| {
                                let mut row = slim(r);
                                row["zone"] = zone.clone();
                                row
                            })
                            .collect::<Vec<_>>()
                    })
                }
            })
            .await;
            let mut rows = vec![];
            let (mut failed, mut first) = (total - results.len(), None);
            for result in results {
                match result {
                    Ok(found) => rows.extend(found),
                    Err(fault) => {
                        failed += 1;
                        first.get_or_insert(fault);
                    }
                }
            }
            if let Some(fault) = first.filter(|_| failed == total) {
                return Err(fault);
            }
            screen["rows"] = json!(rows);
            screen["failed"] = json!(failed);
        }
        "toolkit" => screen["rows"] = json!(api.zones().await?),
        "dns-form" if zone.is_null() => screen["zones"] = json!(api.zones().await?),
        "health" => {
            let records = api.all(&format!("{}/dns_records", zone_path(&zone)), &[], 100).await?;
            let dnssec = api.get(&format!("{}/dnssec", zone_path(&zone))).await?;
            let (score, found) = records::health(text(&zone, "name"), &records, text(&dnssec, "status"));
            screen["score"] = json!(score);
            screen["rows"] = found
                .iter()
                .map(|f| json!({"severity": f.severity, "title": f.title, "about": f.about, "records": f.records}))
                .collect();
        }
        "dnssec" => screen["dnssec"] = api.get(&format!("{}/dnssec", zone_path(&zone))).await?,
        _ => {}
    }
    Ok(())
}

fn record_row(view: &mut View, record: &Value, zone: &Value, with_zone: bool, again: &str) -> Value {
    let kind = text(record, "type");
    let data = json!({"zone": zone, "record": record});
    let form = |mode: &str| json!({"name": "dns-form", "mode": mode, "zone": zone, "record": record});
    let mut actions = vec![];
    if TYPES.contains(&kind) {
        actions.push(view.action("Edit Record", "push", form("edit")));
        actions.push(view.action("Duplicate Record", "push", form("duplicate")));
    }
    actions.push(copy(view, "Copy Content", text(record, "content"), "Content copied"));
    actions.push(copy(view, "Copy Name", text(record, "name"), "Name copied"));
    actions.push(view.action("Create Record", "push", json!({"name": "dns-form", "mode": "create", "zone": zone})));
    actions.push(view.action("Open on Cloudflare", "open", format!("{}/dns/records", dash(zone))));
    actions.push(danger(view, "Delete Record", "dns-delete", data));
    actions.push(again.to_owned());
    let ttl = record["ttl"].as_u64().unwrap_or(1);
    Row {
        id: text(record, "id"),
        title: text(record, "name"),
        subtitle: text(record, "content"),
        accessories: vec![
            note(if with_zone { text(zone, "name") } else { "" }),
            note(show(&record["comment"])),
            tag(if record["proxied"] == true { "Proxied" } else { "" }, "orange"),
            note(if ttl == 1 { "Auto".into() } else { format!("{ttl} s") }),
            tag(kind, "blue"),
        ],
        keywords: vec![kind.into(), show(&record["comment"])],
        actions,
        ..Row::default()
    }
    .build()
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (record, zone) = (&screen["record"], &screen["zone"]);
    let edit = screen["mode"] == "edit";
    let label = if edit { "Save Record" } else { "Create Record" };
    let mut actions = vec![view.submit(label, "dns-save", Value::Null)];
    let mut fields = vec![];
    if zone.is_null() {
        let zones = array(&screen["zones"]);
        let options: Vec<Value> = zones.iter().map(|z| json!([z["id"], format!("{} ({})", text(z, "name"), text(z, "owner"))])).collect();
        let first = zones.first().map_or(Value::Null, |z| z["id"].clone());
        fields.push(kit::field("Dropdown", "zone", "Zone", screen, first, json!({"options": options, "required": true})));
        actions.push(refresh(view));
    } else {
        fields.push(kit::describe("Zone", text(zone, "name")));
    }
    let kind = if record.is_null() { "A" } else { text(record, "type") };
    if edit {
        fields.push(kit::describe("Type", kind));
    } else {
        let options: Vec<Value> = TYPES.iter().map(|t| json!([t, t])).collect();
        fields.push(kit::field("Dropdown", "type", "Type", screen, json!(kind), json!({"options": options})));
    }
    let content_help = "SRV: priority weight port target. CAA: flags tag \"value\".";
    fields.push(kit::field("TextField", "host", "Name", screen, json!(text(record, "name")), json!({"placeholder": "@ or www", "info": "@ stands for the zone itself."})));
    fields.push(kit::field("TextArea", "content", "Content", screen, json!(editable(record)), json!({"placeholder": "192.0.2.1", "required": true, "info": content_help})));
    let ttl = record["ttl"].as_u64().unwrap_or(1).to_string();
    fields.push(if edit {
        kit::field("TextField", "ttl", "TTL in Seconds", screen, json!(ttl), json!({"info": "1 means automatic; otherwise 30 to 86400."}))
    } else {
        let mut options = vec![
            json!(["1", "Automatic"]),
            json!(["60", "1 minute"]),
            json!(["300", "5 minutes"]),
            json!(["900", "15 minutes"]),
            json!(["3600", "1 hour"]),
            json!(["86400", "1 day"]),
        ];
        if !options.iter().any(|o| o[0] == ttl.as_str()) {
            options.push(json!([ttl, format!("{ttl} seconds")]));
        }
        kit::field("Dropdown", "ttl", "TTL", screen, json!(ttl), json!({"options": options}))
    });
    if !edit || proxiable(kind) {
        let proxied = if record.is_null() { json!(true) } else { json!(record["proxied"] == true) };
        fields.push(kit::field("Checkbox", "proxied", "Proxy", screen, proxied, json!({"label": "Route web traffic through Cloudflare (A, AAAA, CNAME)"})));
    }
    if !edit || kind == "MX" {
        let priority = record["priority"].as_u64().unwrap_or(10).to_string();
        fields.push(kit::field("TextField", "priority", "Priority", screen, json!(priority), json!({"info": "Only for MX records."})));
    }
    fields.push(kit::field("TextField", "comment", "Comment", screen, json!(show(&record["comment"])), json!({"placeholder": "Optional, up to 100 characters"})));
    let title = match text(screen, "mode") {
        "edit" => "Edit DNS Record",
        "duplicate" => "Duplicate DNS Record",
        _ => "Create DNS Record",
    };
    Page::new(title, kit::form(fields, actions))
}

fn draw_toolkit(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|zone| {
            let to = |name: &str| json!({"name": name, "zone": zone});
            let actions = vec![
                view.action("Check DNS Health", "push", to("health")),
                view.action("Manage DNSSEC", "push", to("dnssec")),
                view.action("Change Many Records", "push", to("bulk")),
                view.action("Import Zone File", "push", to("import")),
                view.action("Export Zone File", "dns-export", zone.clone()),
                view.action("Show Records", "push", to("records")),
                view.action("Open on Cloudflare", "open", format!("{}/dns/records", dash(zone))),
                again.clone(),
            ];
            let status = text(zone, "status");
            Row {
                id: text(zone, "id"),
                title: text(zone, "name"),
                subtitle: text(zone, "owner"),
                accessories: vec![tag(kit::title_case(status), if status == "active" { "green" } else { "yellow" })],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Zones", "This token cannot see any zone.", &[again]));
    }
    Page::new("DNS Toolkit", kit::list(children, json!({"searchBarPlaceholder": "Search zones"})))
}

fn draw_health(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut rows: Vec<Value> = array(&screen["rows"])
        .iter()
        .enumerate()
        .map(|(index, f)| {
            let severity = text(f, "severity");
            let color = match severity {
                "critical" => "red",
                "warning" => "orange",
                _ => "blue",
            };
            let line = format!("{}: {}", text(f, "title"), text(f, "about"));
            let mut actions = vec![copy(view, "Copy Finding", &line, "Finding copied")];
            let ids: Vec<&str> = array(&f["records"]).iter().filter_map(Value::as_str).collect();
            if !ids.is_empty() {
                actions.push(copy(view, "Copy Record IDs", &ids.join("\n"), "Record IDs copied"));
            }
            actions.push(view.action("Show Records", "push", json!({"name": "records", "zone": screen["zone"]})));
            actions.push(again.clone());
            Row {
                id: &index.to_string(),
                title: text(f, "title"),
                subtitle: text(f, "about"),
                icon: kit::icon("warning", color),
                accessories: vec![tag(kit::title_case(severity), color)],
                actions,
                ..Row::default()
            }
            .build()
        })
        .collect();
    if rows.is_empty() {
        let fine = Row {
            id: "fine",
            title: "Nothing to improve",
            subtitle: "All checks passed",
            icon: kit::icon("checkmark", "green"),
            actions: vec![again],
            ..Row::default()
        };
        rows.push(fine.build());
    }
    let score = ui::section(&format!("Score {} of 100", screen["score"]), rows);
    Page::new(format!("DNS Health of {}", text(&screen["zone"], "name")), kit::list(vec![score], json!({})))
}

fn draw_dnssec(screen: &Value, view: &mut View) -> Page {
    let (d, zone) = (&screen["dnssec"], &screen["zone"]);
    let status = if text(d, "status").is_empty() { "disabled" } else { text(d, "status") };
    // While it is pending the switch has been made, so the way back is offered.
    let on = matches!(status, "active" | "pending");
    let mut actions = vec![if on {
        danger(view, "Turn Off DNSSEC", "dnssec", json!("disabled"))
    } else {
        view.action("Turn On DNSSEC", "dnssec", "active")
    }];
    for (label, key) in [("Copy DS Record", "ds"), ("Copy Public Key", "public_key")] {
        if !text(d, key).is_empty() {
            actions.push(copy(view, label, text(d, key), "Copied"));
        }
    }
    actions.push(view.action("Open on Cloudflare", "open", format!("{}/dns/settings", dash(zone))));
    actions.push(refresh(view));
    let about = match status {
        "active" => "Answers for this zone are signed and the registrar knows the key.",
        "pending" => "Waiting for the DS record below to appear at your registrar.",
        "pending-disabled" => "Being turned off. Remove the DS record at your registrar.",
        "error" => "Cloudflare reports an error with this zone's signatures.",
        _ => "Answers for this zone are not signed.",
    };
    let rows = [
        ("Status", kit::title_case(status)),
        ("Changed", stamp(text(d, "modified_on"))),
        ("DS record", show(&d["ds"])),
        ("Algorithm", show(&d["algorithm"])),
        ("Digest algorithm", show(&d["digest_algorithm"])),
        ("Digest type", show(&d["digest_type"])),
        ("Digest", show(&d["digest"])),
        ("Key tag", show(&d["key_tag"])),
        ("Key type", show(&d["key_type"])),
        ("Flags", show(&d["flags"])),
    ];
    let markdown = format!("# {}\n\n{about}", ui::escape_markdown(text(zone, "name")));
    Page::new("DNSSEC", kit::detail(&markdown, &rows, actions))
}

fn draw_bulk(screen: &Value, view: &mut View) -> Page {
    let (zone, rows) = (&screen["zone"], array(&screen["rows"]));
    let send = view.submit("Apply", "dns-bulk", Value::Null);
    let options: Vec<Value> = rows.iter().take(PICKABLE).map(|r| json!([r["id"], ui::clean_line(&describe(r), 200)])).collect();
    let targets: Vec<Value> = std::iter::once(json!(["", "None"]))
        .chain(array(&screen["zones"]).iter().filter(|z| z["id"] != zone["id"]).map(|z| json!([z["id"], format!("{} ({})", text(z, "name"), text(z, "owner"))])))
        .collect();
    let mut fields = vec![kit::describe("Zone", text(zone, "name"))];
    if rows.len() > PICKABLE {
        fields.push(kit::describe("Note", &format!("Only the first {PICKABLE} of {} records can be chosen here.", rows.len())));
    }
    fields.extend([
        kit::field("TagPicker", "records", "Records", screen, json!([]), json!({"options": options, "required": true})),
        kit::field("Dropdown", "action", "Change", screen, json!("set-ttl"), json!({"options": [
            ["set-ttl", "Set the TTL"], ["set-proxied", "Set the proxy"], ["add-tag", "Add a tag"], ["copy", "Copy to another zone"], ["delete", "Delete"],
        ], "info": "Only the matching field below is used."})),
        kit::field("TextField", "ttl", "TTL in Seconds", screen, json!("300"), json!({"info": "1 means automatic; otherwise 30 to 86400."})),
        kit::field("Checkbox", "proxied", "Proxy", screen, json!(true), json!({"label": "Route web traffic through Cloudflare (A, AAAA, CNAME)"})),
        kit::field("TextField", "tag", "Tag", screen, json!(""), json!({"placeholder": "team:platform"})),
        kit::field("Dropdown", "target", "Copy to Zone", screen, json!(""), json!({"options": targets})),
    ]);
    Page::new("Change Many Records", kit::form(fields, vec![send]))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "name") {
        "dns-form" => draw_form(screen, view),
        "toolkit" => draw_toolkit(screen, view),
        "health" => draw_health(screen, view),
        "dnssec" => draw_dnssec(screen, view),
        "bulk" => draw_bulk(screen, view),
        "import" => {
            let send = view.submit("Import Records", "dns-import", Value::Null);
            let fields = vec![
                kit::describe("Zone", text(&screen["zone"], "name")),
                kit::field("FilePicker", "file", "BIND Zone File", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "required": true})),
                kit::field("Checkbox", "proxied", "Proxy", screen, json!(false), json!({"label": "Route imported web records through Cloudflare"})),
            ];
            Page::new("Import Zone File", kit::form(fields, vec![send]))
        }
        name => {
            let search = name == "dns-search";
            let again = refresh(view);
            let rows = array(&screen["rows"]);
            let mut children: Vec<Value> = rows
                .iter()
                .take(1000)
                .map(|r| record_row(view, r, if search { &r["zone"] } else { &screen["zone"] }, search, &again))
                .collect();
            let failed = screen["failed"].as_u64().unwrap_or(0);
            if failed > 0 {
                let notice = Row {
                    id: "failed",
                    title: &format!("{failed} zones could not be searched"),
                    icon: kit::icon("warning", "orange"),
                    actions: vec![again.clone()],
                    ..Row::default()
                };
                children.insert(0, notice.build());
            }
            if rows.is_empty() && failed == 0 {
                let short = search && text(screen, "query").trim().chars().count() < 2;
                let about = if short { "Type at least two characters." } else { "Nothing matches." };
                let create = view.action("Create Record", "push", json!({"name": "dns-form", "mode": "create", "zone": screen["zone"]}));
                children.push(ui::empty("List.EmptyView", if short { "Search DNS Records" } else { "No Records" }, about, &[create, again]));
            }
            let props = if search {
                json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Name, content or comment in all zones"})
            } else {
                json!({"searchBarPlaceholder": "Search records"})
            };
            let title = if search { "Search DNS Records".into() } else { format!("Records of {}", text(&screen["zone"], "name")) };
            Page::new(title, kit::list(children, props))
        }
    }
}

fn downloads() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    if let Some(folder) = std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS") {
        return Some(folder.into());
    }
    dirs::download_dir()
}

/// Writes next to earlier exports, never over them.
async fn export(api: &Api, ctx: &ExtensionContext, zone: &Value) -> Result<After, Fault> {
    let contents = api.text(&format!("{}/dns_records/export", zone_path(zone))).await?;
    let folder = downloads().ok_or("The Downloads folder was not found")?;
    let name: String = text(zone, "name").chars().map(|c| if c.is_alphanumeric() || "-._".contains(c) { c } else { '-' }).collect();
    let path = folder.join(format!("{name}-{}.txt", chrono::Local::now().format("%Y-%m-%d-%H%M%S%3f")));
    let file = path.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        std::fs::create_dir_all(&folder)?;
        std::fs::File::create_new(&file)?.write_all(contents.as_bytes())
    })
    .await
    .map_err(|_| "The export was interrupted")?
    .map_err(|e| Fault::titled("Could Not Save the File", e.to_string()))?;
    // The file is there either way; showing it is a courtesy.
    let _ = ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await;
    Ok(After::Said("Zone File Saved".into(), path.to_string_lossy().into_owned()))
}

fn home_or_back(screen: &mut Value, title: &str, message: String) -> After {
    if screen["home"] == true {
        // The form is the whole command: clear it for the next record.
        screen["values"] = Value::Null;
        screen["errors"] = Value::Null;
        return After::Said(title.into(), message);
    }
    After::Done(title.into(), message)
}

pub async fn act(api: &Api, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let form = &payload["formValues"];
    match verb {
        "dns-save" => {
            let zone = if screen["zone"].is_null() {
                array(&screen["zones"]).iter().find(|z| z["id"] == form["zone"]).cloned().unwrap_or_default()
            } else {
                screen["zone"].clone()
            };
            if text(&zone, "id").is_empty() {
                return Err(kit::invalid(screen, payload, &[("zone", "Choose a zone".into())]));
            }
            let edit = screen["mode"] == "edit";
            let mut wanted = form.clone();
            wanted["name"] = form["host"].clone();
            if edit {
                wanted["type"] = screen["record"]["type"].clone();
            }
            let record = match records::from_form(&wanted, text(&zone, "name")) {
                Ok(record) => record,
                Err(errors) => {
                    let errors: Vec<_> = errors.into_iter().map(|(f, e)| (if f == "name" { "host" } else { f }, e)).collect();
                    return Err(kit::invalid(screen, payload, &errors));
                }
            };
            kit::typed(screen, payload);
            let mut shown = record.clone();
            if shown["content"].is_null() {
                shown["content"] = form["content"].clone();
            }
            let line = describe(&shown);
            let (title, message, button) = if edit {
                (format!("Change this record in {}?", text(&zone, "name")), format!("From: {}\nTo: {line}", describe(&screen["record"])), "Save")
            } else {
                (format!("Create this record in {}?", text(&zone, "name")), line.clone(), "Create")
            };
            if !kit::confirm(ctx, &title, &message, button).await? {
                return Ok(After::Stay);
            }
            let base = format!("{}/dns_records", zone_path(&zone));
            if edit {
                let path = format!("{base}/{}", enc(text(&screen["record"], "id")));
                api.send(Method::PATCH, &path, web::Body::Json(record)).await?;
                Ok(home_or_back(screen, "Record Saved", line))
            } else {
                api.send(Method::POST, &base, web::Body::Json(record)).await?;
                Ok(home_or_back(screen, "Record Created", line))
            }
        }
        "dns-delete" => {
            let (zone, record) = (&data["zone"], &data["record"]);
            let title = format!("Delete this record from {}?", text(zone, "name"));
            if !kit::confirm(ctx, &title, &format!("{}\n\nThis cannot be undone.", describe(record)), "Delete").await? {
                return Ok(After::Stay);
            }
            api.send(Method::DELETE, &format!("{}/dns_records/{}", zone_path(zone), enc(text(record, "id"))), web::Body::Empty).await?;
            Ok(After::Changed("Record Deleted".into(), describe(record)))
        }
        "dnssec" => {
            let (zone, name) = (screen["zone"].clone(), text(&screen["zone"], "name").to_owned());
            let on = data == "active";
            let (title, message, button) = if on {
                (format!("Turn on DNSSEC for {name}?"), "Afterwards add the DS record shown here at your registrar.", "Turn On")
            } else {
                (format!("Turn off DNSSEC for {name}?"), "Remove the DS record at your registrar first, or the domain can stop resolving.", "Turn Off")
            };
            if !kit::confirm(ctx, &title, message, button).await? {
                return Ok(After::Stay);
            }
            let status = if on { "active" } else { "disabled" };
            api.send(Method::PATCH, &format!("{}/dnssec", zone_path(&zone)), web::Body::Json(json!({"status": status}))).await?;
            Ok(After::Changed(if on { "DNSSEC Turned On" } else { "DNSSEC Turned Off" }.into(), name))
        }
        "dns-bulk" => {
            let zone = screen["zone"].clone();
            let chosen = array(&form["records"]);
            let rows: Vec<Value> = array(&screen["rows"]).iter().filter(|r| chosen.contains(&r["id"])).cloned().collect();
            let target = array(&screen["zones"]).iter().find(|z| z["id"] == form["target"] && !text(form, "target").is_empty()).cloned();
            let (from, to) = (text(&zone, "name"), target.as_ref().map(|z| text(z, "name").to_owned()));
            let body = match records::bulk(form, &rows, from, to.as_deref()) {
                Ok(body) => body,
                Err((field, error)) => return Err(kit::invalid(screen, payload, &[(field, error)])),
            };
            kit::typed(screen, payload);
            let count = |key: &str| array(&body[key]).len();
            let n = count("patches") + count("posts") + count("deletes");
            let many = if n == 1 { "1 record".to_owned() } else { format!("{n} records") };
            let (title, button) = match text(form, "action") {
                "set-ttl" => (format!("Set the TTL of {many} in {from} to {}?", text(form, "ttl").trim()), "Set TTL"),
                "set-proxied" => (format!("Turn the proxy {} for {many} in {from}?", if form["proxied"] == true { "on" } else { "off" }), "Apply"),
                "add-tag" => (format!("Tag {many} in {from} with {}?", text(form, "tag").trim()), "Add Tag"),
                "copy" => (format!("Copy {many} from {from} to {}?", to.clone().unwrap_or_default()), "Copy"),
                _ => (format!("Delete {many} from {from}?"), "Delete"),
            };
            let mut names = rows.iter().take(15).map(describe).collect::<Vec<_>>().join("\n");
            if rows.len() > 15 {
                names.push_str(&format!("\nand {} more", rows.len() - 15));
            }
            if !kit::confirm(ctx, &title, &names, button).await? {
                return Ok(After::Stay);
            }
            let place = target.as_ref().filter(|_| form["action"] == "copy").unwrap_or(&zone);
            let done = api.send(Method::POST, &format!("{}/dns_records/batch", zone_path(place)), web::Body::Json(body)).await?;
            let part = |key: &str, word: &str| {
                let n = array(&done[key]).len();
                (n > 0).then(|| format!("{n} {word}"))
            };
            let parts: Vec<String> = [part("patches", "changed"), part("posts", "copied"), part("deletes", "deleted")].into_iter().flatten().collect();
            Ok(After::Done("Records Updated".into(), parts.join(", ")))
        }
        "dns-import" => {
            let zone = screen["zone"].clone();
            let Some(path) = array(&form["file"]).first().and_then(Value::as_str).map(PathBuf::from) else {
                return Err(kit::invalid(screen, payload, &[("file", "Choose a file".into())]));
            };
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let size = tokio::fs::metadata(&path).await.map_err(|_| Fault::titled("Could Not Read the File", name.clone()))?.len();
            if size > ZONE_FILE_LIMIT {
                return Err(kit::invalid(screen, payload, &[("file", "Cloudflare accepts at most 256 KB".into())]));
            }
            let contents = tokio::fs::read(&path).await.map_err(|_| Fault::titled("Could Not Read the File", name.clone()))?;
            kit::typed(screen, payload);
            let title = format!("Import records into {}?", text(&zone, "name"));
            if !kit::confirm(ctx, &title, &format!("From {name}. Existing records stay."), "Import").await? {
                return Ok(After::Stay);
            }
            let proxied = if form["proxied"] == true { "true" } else { "false" };
            let part = reqwest::multipart::Part::bytes(contents).file_name("zone.txt");
            let body = reqwest::multipart::Form::new().part("file", part).text("proxied", proxied);
            let done = api.send(Method::POST, &format!("{}/dns_records/import", zone_path(&zone)), web::Body::Multipart(body)).await?;
            let message = format!("{} of {} records added", done["recs_added"].as_u64().unwrap_or(0), done["total_records_parsed"].as_u64().unwrap_or(0));
            Ok(After::Done("Zone File Imported".into(), message))
        }
        "dns-export" => export(api, ctx, &data).await,
        _ => Ok(After::Redraw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_records_can_be_edited_as_text() {
        let srv = json!({"type": "SRV", "content": "2 443 t.ex.com", "data": {"priority": 1, "weight": 2, "port": 443, "target": "t.ex.com"}});
        assert_eq!(editable(&srv), "1 2 443 t.ex.com");
        assert_eq!(editable(&json!({"type": "CAA", "data": {"flags": 0, "tag": "issue", "value": "le.org"}})), "0 issue \"le.org\"");
        assert_eq!(editable(&Value::Null), "");
    }

    #[test]
    fn every_dns_screen_draws_without_data() {
        for name in ["records", "dns-search", "dns-form", "toolkit", "health", "dnssec", "bulk", "import"] {
            draw(&json!({"name": name}), &mut View::default());
        }
    }
}
