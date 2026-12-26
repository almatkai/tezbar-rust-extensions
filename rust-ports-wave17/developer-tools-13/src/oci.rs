//! Oracle Cloud: instances and their network cards, email domains and senders, NoSQL tables,
//! buckets and objects, vaults and secrets. Everything is in the root compartment, as in the
//! original. Whatever changes something asks first and is sent once.
use crate::{files, kit::{self, fact, text, After, App, Fact, Fault, Page, Row, View}, oci_api::{part, Call, CORE, EMAIL, KMS, NOSQL, SECRETS, STORAGE, VAULTS}};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// An uploaded file is held in memory.
const LIMIT: u64 = 100 * 1024 * 1024;
const DETAILS: &str = "instance-details";

struct Oci {
    home: &'static str,
}

fn state_color(state: &str) -> &'static str {
    match state {
        "RUNNING" | "ACTIVE" => "green",
        "STOPPED" => "yellow",
        "PROVISIONING" => "blue",
        "STARTING" | "STOPPING" | "TERMINATING" | "CREATING" | "DELETING" => "orange",
        "TERMINATED" => "red",
        _ => "secondaryText",
    }
}

/// The named texts of a row; everything else of the answer is dropped.
fn pick(raw: &Value, names: &[&str]) -> Value {
    let one = |name: &&str| ((*name).to_owned(), json!(ui::clean_line(text(raw, name), 1000)));
    Value::Object(names.iter().map(one).collect())
}

fn day(raw: &str) -> Value {
    kit::note(kit::moment(raw, kit::DAY))
}

fn table(title: &str, raw: &Value) -> String {
    let known = |key: &str| match key {
        "ocpus" => "OCPUs".into(),
        "gpus" => "GPUs".into(),
        "maxVnicAttachments" => "Max VNIC Attachments".into(),
        "vcpus" => "VCPUs".into(),
        "baselineOcpuUtilization" => "Baseline OCPU Utilization".into(),
        "macAddress" => "MAC Address".into(),
        "privateIp" => "Private IP".into(),
        "publicIp" => "Public IP".into(),
        other => ui::escape_markdown(&ui::clean_line(other, 100)),
    };
    let rows = raw.as_object().into_iter().flatten().take(100).map(|(key, value)| {
        let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        format!("| {} | {} |", known(key), ui::escape_markdown(&ui::clean_line(&value, 500)))
    });
    format!("{title}\n\n| - | - |\n|---|---|\n{}", rows.collect::<Vec<_>>().join("\n"))
}

fn size(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if size < 1024.0 {
            return if unit == "B" { format!("{bytes} B") } else { format!("{size:.2} {unit}") };
        }
        size /= 1024.0;
    }
    format!("{size:.2} TiB")
}

fn console(view: &mut View, route: &str) -> String {
    view.action("Open in OCI", "open", format!("https://cloud.oracle.com/{route}"))
}

/// One text field that may not be empty.
fn required(payload: &Value, screen: &mut Value, fields: &[(&'static str, &str)]) -> Result<(), Fault> {
    let missing: Vec<(&str, String)> = fields.iter().filter(|(id, _)| kit::given(payload, id).is_empty()).map(|(id, name)| (*id, format!("{name} is required"))).collect();
    if missing.is_empty() {
        kit::typed(screen, payload);
        return Ok(());
    }
    Err(kit::invalid(screen, payload, &missing))
}

impl Oci {
    fn instances(&self, screen: &Value, view: &mut View) -> Page {
        let details = screen["details"] == true;
        let (rows, hidden) = self.window(screen, &["displayName", "shape", "lifecycleState", "id"]);
        let mut children = vec![];
        for one in rows {
            let (id, name, state) = (text(one, "id"), text(one, "displayName"), text(one, "lifecycleState"));
            let mut actions = vec![
                view.action("Toggle Details", "details", Value::Null),
                view.action("View VNIC Attachments", "push", kit::listing("vnics", json!({"id": id}))),
                console(view, &format!("compute/instances/{}", part(id))),
            ];
            let act = |action: &str| json!({"id": id, "name": name, "action": action});
            if state == "RUNNING" {
                actions.push(view.action("Reboot", "instance", act("RESET")));
                actions.push(view.action("Stop", "instance", act("STOP")));
            }
            if state == "STOPPED" {
                actions.push(view.action("Start", "instance", act("START")));
            }
            if !matches!(state, "TERMINATED" | "TERMINATING") {
                actions.push(kit::danger(view, "Terminate", "instance", act("TERMINATE")));
            }
            actions.push(kit::refresh(view));
            let mut accessories = vec![];
            if !details {
                accessories.push(day(text(one, "timeCreated")));
                if one["free"] == true {
                    accessories.push(kit::tag("Always Free", "secondaryText"));
                }
            }
            let icon = kit::icon("raycast-dot", state_color(state));
            let mut row = Row { id, title: if name.is_empty() { id } else { name }, subtitle: if details { "" } else { text(one, "shape") }, icon, accessories, actions }.build();
            if details {
                let get = |title: &str, name: &str| fact(title, text(one, name));
                let facts = vec![
                    get("Availability Domain", "availabilityDomain"),
                    get("Compartment ID", "compartmentId"),
                    get("ID", "id"),
                    Fact::Tags("Lifecycle State".into(), vec![(state.to_owned(), state_color(state).to_owned())]),
                    get("Region", "region"),
                    get("Shape", "shape"),
                    fact("Time Created", kit::moment(text(one, "timeCreated"), "%b %-d, %Y %H:%M")),
                ];
                kit::aside(&mut row, &table("## Shape Config", &one["shapeConfig"]), facts);
            }
            children.push(row);
        }
        let mut page = self.finish(screen, view, "Manage Core Services", "Search instances", (children, hidden), ("No instances found.", vec![]));
        page.root["props"]["isShowingDetail"] = json!(details);
        page
    }

    fn window<'a>(&self, screen: &'a Value, names: &[&str]) -> (Vec<&'a Value>, bool) {
        kit::window(screen, kit::array(&screen["rows"]).iter(), |row| names.iter().map(|name| text(row, name)).collect::<Vec<_>>().join(" "))
    }

    /// A list, or what it says when it is empty.
    fn finish(&self, screen: &Value, view: &mut View, title: &str, hint: &str, (mut children, hidden): (Vec<Value>, bool), (nothing, mut ids): (&str, Vec<String>)) -> Page {
        if children.is_empty() {
            ids.push(kit::refresh(view));
            children.push(kit::nothing(screen, nothing, "Only the root compartment is looked at.", &ids));
        }
        Page::new(title, kit::searchable(screen, hint, hidden, children))
    }

    fn email(&self, screen: &Value, view: &mut View, domains: bool) -> Page {
        let (name, create, form, route) = if domains { ("name", "Create Email Domain", "domain-form", "email/email-domains") } else { ("emailAddress", "Create Approved Sender", "sender-form", "messaging/email/senders") };
        let (rows, hidden) = self.window(screen, &[name, "lifecycleState"]);
        let mut children = vec![];
        for one in rows {
            let (id, title) = (text(one, "id"), text(one, name));
            let actions = vec![
                view.action(create, "push", json!({"kind": form})),
                kit::danger(view, "Delete", if domains { "delete-domain" } else { "delete-sender" }, json!({"id": id, "name": title})),
                console(view, route),
                kit::refresh(view),
            ];
            let accessories = match (domains, text(one, "activeDkimId").is_empty()) {
                (false, _) => vec![day(text(one, "timeCreated"))],
                (true, inactive) => vec![kit::tag("DKIM Signing", if inactive { "orange" } else { "green" })],
            };
            children.push(Row { id, title, icon: kit::icon("raycast-dot", state_color(text(one, "lifecycleState"))), accessories, actions, ..Row::default() }.build());
        }
        let ids = if children.is_empty() { vec![view.action(create, "push", json!({"kind": form}))] } else { vec![] };
        let (title, empty) = if domains { ("Email Domains", "No email domains found.") } else { ("Approved Senders", "No approved senders found.") };
        self.finish(screen, view, title, "Search", (children, hidden), (empty, ids))
    }

    fn objects(&self, screen: &Value, view: &mut View) -> Page {
        let (namespace, bucket) = (text(screen, "namespace"), text(screen, "bucket"));
        let upload = json!({"kind": "upload", "namespace": namespace, "bucket": bucket});
        let (rows, hidden) = self.window(screen, &["name"]);
        let mut children = vec![];
        for one in rows {
            let name = text(one, "name");
            let folder = name.ends_with('/');
            let mut actions = vec![view.action("Upload", "push", upload.clone())];
            if !folder {
                actions.push(kit::danger(view, "Delete", "delete-object", name));
            }
            actions.push(console(view, &format!("object-storage/buckets/{}/{}/objects", part(namespace), part(bucket))));
            actions.push(kit::refresh(view));
            let mut accessories = vec![day(text(one, "timeModified"))];
            if let Some(bytes) = one["size"].as_u64().filter(|bytes| *bytes > 0) {
                accessories.insert(0, kit::note(size(bytes)));
            }
            let icon = json!({"source": if folder { "raycast-folder" } else { "raycast-box" }});
            children.push(Row { id: name, title: name, icon, accessories, actions, ..Row::default() }.build());
        }
        let ids = if children.is_empty() { vec![view.action("Upload", "push", upload)] } else { vec![] };
        self.finish(screen, view, "Object Storage > Buckets > Objects", "Search objects", (children, hidden), ("This bucket is empty.", ids))
    }

    fn vaults(&self, screen: &Value, view: &mut View) -> Page {
        let (rows, hidden) = self.window(screen, &["displayName", "id"]);
        let mut children = vec![];
        for one in rows {
            let id = text(one, "id");
            let actions = vec![
                view.action("View Secrets", "push", kit::listing("secrets", json!({"vault": id, "endpoint": one["managementEndpoint"]}))),
                view.action("Create Vault", "push", json!({"kind": "vault-form"})),
                console(view, "security/kms"),
                kit::refresh(view),
            ];
            let private = if text(one, "vaultType") == "VIRTUAL_PRIVATE" { "Virtual Private" } else { "" };
            let accessories = vec![kit::note(private), day(text(one, "timeCreated"))];
            children.push(Row { id, title: text(one, "displayName"), icon: kit::icon("raycast-box", state_color(text(one, "lifecycleState"))), accessories, actions, ..Row::default() }.build());
        }
        let ids = if children.is_empty() { vec![view.action("Create Vault", "push", json!({"kind": "vault-form"}))] } else { vec![] };
        self.finish(screen, view, "Manage Vaults", "Search vaults", (children, hidden), ("No vaults found.", ids))
    }

    fn secrets(&self, screen: &Value, view: &mut View) -> Page {
        let vault = text(screen, "vault");
        let form = json!({"kind": "secret-form", "vault": vault, "endpoint": screen["endpoint"]});
        let (rows, hidden) = self.window(screen, &["secretName"]);
        let mut children = vec![];
        for one in rows {
            let id = text(one, "id");
            let actions = vec![
                view.action("View Secret Versions", "push", kit::listing("versions", json!({"secret": id, "name": one["secretName"]}))),
                view.action("Create Secret", "push", form.clone()),
                console(view, &format!("security/kms/{}/secrets", part(vault))),
                kit::refresh(view),
            ];
            children.push(Row { id, title: text(one, "secretName"), icon: kit::icon("raycast-key", state_color(text(one, "lifecycleState"))), accessories: vec![day(text(one, "timeCreated"))], actions, ..Row::default() }.build());
        }
        let ids = if children.is_empty() { vec![view.action("Create Secret", "push", form)] } else { vec![] };
        self.finish(screen, view, "Vaults > Secrets", "Search secrets", (children, hidden), ("No secrets found.", ids))
    }

    /// The lists that only lead somewhere else.
    fn simple(&self, screen: &Value, view: &mut View, kind: &str) -> Page {
        let names: &[&str] = match kind {
            "tables" => &["id"],
            "buckets" => &["name"],
            "vnics" => &["displayName", "availabilityDomain"],
            _ => &["title"],
        };
        let (rows, hidden) = self.window(screen, names);
        let mut children = vec![];
        for one in rows {
            let (title, mut actions) = (text(one, names[0]), vec![]);
            let mut row = Row { title, id: title, accessories: vec![day(text(one, "timeCreated"))], ..Row::default() };
            match kind {
                "tables" => {
                    row.accessories.clear();
                    actions.push(console(view, "nosql/tables"));
                }
                "buckets" => {
                    row.icon = json!({"source": "raycast-coin"});
                    let namespace = text(one, "namespace");
                    actions.push(view.action("View Objects", "push", kit::listing("objects", json!({"namespace": namespace, "bucket": title}))));
                    actions.push(console(view, &format!("object-storage/buckets/{}/{}", part(namespace), part(title))));
                }
                "vnics" => {
                    row.id = text(one, "id");
                    row.title = if title.is_empty() { row.id } else { title };
                    row.subtitle = text(one, "availabilityDomain");
                    if !text(one, "vnicId").is_empty() {
                        actions.push(view.action("View VNIC", "push", json!({"kind": "vnic", "id": one["vnicId"]})));
                    }
                }
                _ => actions.push(view.action("View Secret Contents", "push", json!({"kind": "content", "secret": screen["secret"], "name": screen["name"], "version": one["version"]}))),
            }
            actions.push(kit::refresh(view));
            row.actions = actions;
            children.push(row.build());
        }
        let (title, hint, empty) = match kind {
            "tables" => ("Manage NoSQL Databases", "Search tables", "No tables found."),
            "buckets" => ("Manage Object Storage Services", "Search buckets", "No buckets found."),
            "vnics" => ("Core > Instances > VNIC", "Search VNICs", "No VNIC attachments found."),
            _ => ("Secrets > Versions", "Search versions", "No versions found."),
        };
        self.finish(screen, view, title, hint, (children, hidden), (empty, vec![]))
    }

    fn forms(&self, screen: &Value, view: &mut View, kind: &str) -> Page {
        let field = |id: &str, title: &str, hint: &str| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": hint}));
        let (title, button, fields) = match kind {
            "domain-form" => ("Create Email Domain", "Create Email Domain", vec![field("name", "Email Domain Name", "Email Domain Name")]),
            "sender-form" => ("Create Approved Sender", "Create Approved Sender", vec![field("emailAddress", "Email Address", "help@example.com")]),
            "vault-form" => ("Create Vault", "Create Vault", vec![field("displayName", "Name", "Name")]),
            "upload" => {
                let file = kit::field("FilePicker", "files", "File", screen, json!([]), json!({"allowMultipleSelection": false}));
                ("Object Storage > Buckets > Objects > Upload", "Upload", vec![field("objectNamePrefix", "Object Name Prefix", ""), file])
            }
            _ => {
                let keys = kit::array(&screen["keys"]);
                let options: Vec<Value> = keys.iter().map(|key| json!([key["id"], key["displayName"]])).collect();
                let first = keys.first().map(|key| key["id"].clone()).unwrap_or(json!(""));
                let key = kit::field("Dropdown", "keyId", "Encryption Key", screen, first, json!({"options": options}));
                let note = kit::describe("Value", "The secret is created without a value. Add one in the Oracle Cloud console.");
                ("Create Secret", "Create Secret", vec![field("secretName", "Name", "Name"), field("description", "Description", "Description"), key, note])
            }
        };
        let submit = view.submit(button, kind, Value::Null);
        Page::new(title, kit::form(fields, vec![submit]))
    }

    fn content(&self, screen: &Value, view: &mut View) -> Page {
        let title = format!("{} · version {}", text(screen, "name"), screen["version"]);
        let raw = text(screen, "content");
        if raw.is_empty() {
            return Page::new(title, kit::detail("This version has no contents.", vec![], vec![]));
        }
        let plain = STANDARD.decode(raw).ok().and_then(|bytes| String::from_utf8(bytes).ok());
        let mut actions = vec![];
        if let Some(plain) = &plain {
            actions.push(kit::copy(view, "Copy Secret", plain, "Copied to Clipboard"));
        }
        actions.push(kit::copy(view, "Copy Secret as Base64", raw, "Copied to Clipboard"));
        Page::new(title, kit::detail(&kit::fenced("", plain.as_deref().unwrap_or(raw)), vec![], actions))
    }

    async fn instance(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (id, action) = (text(data, "id"), text(data, "action"));
        let name = ui::clean_line(if text(data, "name").is_empty() { id } else { text(data, "name") }, 200);
        let (title, message, button) = match action {
            "RESET" => ("Reboot instance", format!("“{name}” is switched off and on again at once, without a shutdown of its system."), "Reboot"),
            "STOP" => ("Stop instance", format!("“{name}” is switched off at once, without a shutdown of its system."), "Stop"),
            "START" => ("Start instance", format!("“{name}” is started. It may cost money while it runs."), "Start"),
            "TERMINATE" => ("Terminate instance", format!("Do you want to permanently delete instance “{name}”? Its boot volume is deleted with it."), "Terminate"),
            _ => return Ok(After::Stay),
        };
        if !kit::confirm(ctx, title, &message, button).await? {
            return Ok(After::Stay);
        }
        let call = Call::to(CORE, &format!("/instances/{}", part(id))).await?;
        if action == "TERMINATE" {
            call.change(Method::DELETE, None).await?;
        } else {
            call.ask("action", action).change(Method::POST, None).await?;
        }
        kit::changed(action, name)
    }

    /// Sends a filled in form.
    async fn create(&self, ctx: &ExtensionContext, kind: &str, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = |id| kit::given(payload, id).to_owned();
        let (service, path, name, question, mut body) = match kind {
            "domain-form" => {
                required(payload, screen, &[("name", "Email Domain Name")])?;
                (EMAIL, "/emailDomains", given("name"), "Create This Email Domain?", json!({"name": given("name")}))
            }
            "sender-form" => {
                required(payload, screen, &[("emailAddress", "Email Address")])?;
                (EMAIL, "/senders", given("emailAddress"), "Create This Approved Sender?", json!({"emailAddress": given("emailAddress")}))
            }
            "vault-form" => {
                required(payload, screen, &[("displayName", "Name")])?;
                (KMS, "/vaults", given("displayName"), "Create This Vault?", json!({"displayName": given("displayName"), "vaultType": "DEFAULT"}))
            }
            _ => {
                required(payload, screen, &[("secretName", "Name"), ("keyId", "Encryption Key")])?;
                let body = json!({"vaultId": screen["vault"], "secretName": given("secretName"), "description": given("description"), "keyId": given("keyId")});
                (VAULTS, "/secrets", given("secretName"), "Create This Secret?", body)
            }
        };
        if !kit::confirm(ctx, question, &format!("“{}” is created in the root compartment of your Oracle Cloud account.", ui::clean_line(&name, 200)), "Create").await? {
            return Ok(After::Stay);
        }
        let call = Call::to(service, path).await?;
        body["compartmentId"] = json!(call.tenancy());
        call.change(Method::POST, Some(body)).await?;
        kit::done("Created", name)
    }

    async fn upload(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let path = match kit::chosen(payload, "files").as_slice() {
            [one] => PathBuf::from(one),
            _ => return Err(kit::invalid(screen, payload, &[("files", "Choose one file".into())])),
        };
        let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes = match kit::blocking(move || files::read_bytes(&path, LIMIT)).await? {
            Ok(bytes) => bytes,
            Err(why) => return Err(kit::invalid(screen, payload, &[("files", why)])),
        };
        kit::typed(screen, payload);
        let name = format!("{}{file}", kit::given(payload, "objectNamePrefix"));
        let (namespace, bucket) = (text(screen, "namespace").to_owned(), text(screen, "bucket").to_owned());
        let question = format!("“{file}” ({}) is stored in the bucket “{bucket}” of your Oracle Cloud account as “{name}”.", size(bytes.len() as u64));
        if !kit::confirm(ctx, "Upload This File?", &question, "Upload").await? {
            return Ok(After::Stay);
        }
        Call::to(STORAGE, &format!("/n/{}/b/{}/o/{}", part(&namespace), part(&bucket), part(&name))).await?.store(bytes).await?;
        kit::done("Uploaded", name)
    }
}

impl App for Oci {
    fn home(&self, _: &Value) -> Value {
        kit::listing(self.home, json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let rows: Vec<Value> = match text(screen, "kind") {
            "instances" => {
                screen["details"] = json!(kit::remembered(ctx, DETAILS).await == "on");
                let found = Call::to(CORE, "/instances").await?.compartment().list("").await?;
                let one = |raw: &Value| {
                    let names = ["id", "displayName", "lifecycleState", "shape", "timeCreated", "availabilityDomain", "compartmentId", "region"];
                    kit::with(pick(raw, &names), json!({"shapeConfig": raw["shapeConfig"], "free": raw["systemTags"]["orcl-cloud"]["free-tier-retained"] == "true"}))
                };
                found.iter().map(one).collect()
            }
            "vnics" => {
                let found = Call::to(CORE, "/vnicAttachments").await?.compartment().ask("instanceId", text(screen, "id")).list("").await?;
                found.iter().map(|raw| pick(raw, &["id", "displayName", "availabilityDomain", "timeCreated", "vnicId"])).collect()
            }
            "vnic" => {
                screen["vnic"] = Call::to(CORE, &format!("/vnics/{}", part(text(screen, "id")))).await?.get().await?;
                return Ok(());
            }
            "domains" => {
                let found = Call::to(EMAIL, "/emailDomains").await?.compartment().list("items").await?;
                found.iter().map(|raw| pick(raw, &["id", "name", "lifecycleState", "activeDkimId"])).collect()
            }
            "senders" => {
                let found = Call::to(EMAIL, "/senders").await?.compartment().list("").await?;
                found.iter().map(|raw| pick(raw, &["id", "emailAddress", "lifecycleState", "timeCreated"])).collect()
            }
            "tables" => Call::to(NOSQL, "/tables").await?.compartment().list("items").await?.iter().map(|raw| pick(raw, &["id"])).collect(),
            "buckets" => {
                let namespace = Call::to(STORAGE, "/n").await?.compartment().get().await?;
                let namespace = namespace.as_str().filter(|name| !name.is_empty()).ok_or_else(|| kit::unreadable("Oracle Cloud"))?.to_owned();
                let found = Call::to(STORAGE, &format!("/n/{}/b", part(&namespace))).await?.compartment().list("").await?;
                found.iter().map(|raw| pick(raw, &["name", "namespace", "timeCreated"])).collect()
            }
            "objects" => {
                let appending = std::mem::take(&mut screen["appending"]) == true;
                let path = format!("/n/{}/b/{}/o", part(text(screen, "namespace")), part(text(screen, "bucket")));
                let mut call = Call::to(STORAGE, &path).await?.ask("fields", "name,size,timeModified");
                if appending {
                    call = call.ask("start", text(screen, "next"));
                }
                let answer = call.get().await?;
                let found = answer["objects"].as_array().ok_or_else(|| kit::unreadable("Oracle Cloud"))?;
                let mut rows = if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] };
                // The name is what a deletion names, so it stays exactly as it is.
                rows.extend(found.iter().map(|raw| json!({"name": text(raw, "name"), "size": raw["size"].as_u64(), "timeModified": text(raw, "timeModified")})));
                screen["next"] = json!(text(&answer, "nextStartWith"));
                screen["more"] = json!(!text(&answer, "nextStartWith").is_empty());
                rows
            }
            "vaults" => {
                let found = Call::to(KMS, "/vaults").await?.compartment().list("").await?;
                found.iter().map(|raw| pick(raw, &["id", "displayName", "lifecycleState", "vaultType", "timeCreated", "managementEndpoint"])).collect()
            }
            "secrets" => {
                let found = Call::to(VAULTS, "/secrets").await?.compartment().ask("vaultId", text(screen, "vault")).list("").await?;
                found.iter().map(|raw| pick(raw, &["id", "secretName", "lifecycleState", "timeCreated"])).collect()
            }
            "versions" => {
                let found = Call::to(VAULTS, &format!("/secrets/{}/versions", part(text(screen, "secret")))).await?.list("").await?;
                let one = |raw: &Value| {
                    let number = raw["versionNumber"].as_u64()?;
                    let current = kit::strings(&raw["stages"]).iter().any(|stage| stage == "CURRENT");
                    Some(json!({"version": number, "title": format!("{number}{}", if current { " (Current)" } else { "" }), "timeCreated": text(raw, "timeCreated")}))
                };
                found.iter().filter_map(one).collect()
            }
            "content" => {
                let call = Call::to(SECRETS, &format!("/secretbundles/{}", part(text(screen, "secret")))).await?;
                let answer = call.ask("versionNumber", &screen["version"].to_string()).get().await?;
                screen["content"] = json!(text(&answer["secretBundleContent"], "content"));
                return Ok(());
            }
            "secret-form" => {
                let found = Call::at(text(screen, "endpoint"), "/20180608/keys").await?.compartment().list("").await?;
                screen["keys"] = found.iter().map(|raw| pick(raw, &["id", "displayName"])).collect();
                return Ok(());
            }
            _ => return Ok(()),
        };
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "instances" => self.instances(screen, view),
            "vnic" => {
                let vnic = &screen["vnic"];
                let mut actions = vec![];
                for (title, name) in [("Copy Private IP to Clipboard", "privateIp"), ("Copy Public IP to Clipboard", "publicIp")] {
                    if !text(vnic, name).is_empty() {
                        actions.push(kit::copy(view, title, text(vnic, name), "Copied to Clipboard"));
                    }
                }
                let title = format!("VNIC: {}", ui::escape_markdown(text(screen, "id")));
                Page::new("Core > Instances > VNIC Attachment > VNIC", kit::detail(&table(&title, vnic), vec![], actions))
            }
            "domains" => self.email(screen, view, true),
            "senders" => self.email(screen, view, false),
            "objects" => self.objects(screen, view),
            "vaults" => self.vaults(screen, view),
            "secrets" => self.secrets(screen, view),
            "content" => self.content(screen, view),
            kind @ ("tables" | "buckets" | "vnics" | "versions") => self.simple(screen, view, kind),
            kind => self.forms(screen, view, kind),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => {
                let on = screen["details"] != true;
                screen["details"] = json!(on);
                kit::remember(ctx, DETAILS, if on { "on" } else { "off" }).await?;
                Ok(After::Redraw)
            }
            "instance" => self.instance(ctx, &data).await,
            "delete-domain" | "delete-sender" => {
                let name = text(&data, "name");
                let (title, message, path) = if verb == "delete-domain" {
                    ("Delete Email Domain", format!("Are you sure you want to remove email domain “{name}”? You can no longer send email from it, and DKIM signing for it stops in this region."), "/emailDomains")
                } else {
                    ("Delete Approved Sender", format!("Are you sure you want to remove approved sender “{name}”? You can no longer send email from this address."), "/senders")
                };
                if !kit::confirm(ctx, title, &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                Call::to(EMAIL, &format!("{path}/{}", part(text(&data, "id")))).await?.change(Method::DELETE, None).await?;
                kit::changed("Deleted", name)
            }
            "delete-object" => {
                let name = data.as_str().unwrap_or_default();
                let (namespace, bucket) = (text(screen, "namespace").to_owned(), text(screen, "bucket").to_owned());
                if !kit::confirm(ctx, "Confirm Delete Object", &format!("Are you sure you want to delete the object “{name}” from the bucket “{bucket}”?"), "Delete").await? {
                    return Ok(After::Stay);
                }
                Call::to(STORAGE, &format!("/n/{}/b/{}/o/{}", part(&namespace), part(&bucket), part(name))).await?.change(Method::DELETE, None).await?;
                kit::changed("Deleted", name)
            }
            "upload" => self.upload(ctx, payload, screen).await,
            kind if kind.ends_with("-form") => self.create(ctx, kind, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let home = match command {
        "core" => "instances",
        "email-delivery" if text(&payload["argumentValues"], "view") == "approved-senders" => "senders",
        "email-delivery" => "domains",
        "nosql-database" => "tables",
        "object-storage" => "buckets",
        _ => "vaults",
    };
    kit::serve(&Oci { home }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_cannot_be_broken_by_values() {
        let made = table("## T", &json!({"ocpus": 2.0, "x|y": "a|b\nc", "gpus": null}));
        assert!(made.contains("| OCPUs | 2\\.0 |") && made.contains("| x\\|y | a\\|b c |"), "{made}");
        assert!(table("T", &Value::Null).ends_with("|---|---|\n"));
        assert_eq!((size(5), size(1536), size(3 * 1024 * 1024)), ("5 B".into(), "1.50 KiB".into(), "3.00 MiB".into()));
        assert_eq!(pick(&json!("x"), &["id"]), json!({"id": ""}));
    }
}
