//! Uploads files and copied images to storages compatible with S3 or to BunnyCDN, and copies the links.
mod cloud;
mod sigv4;

use crate::{
    input,
    kit::{self, array, fact, given, linked, note, tag, text, App, After, Fault, Page, Row, View},
    secrets,
    server::Server,
};
use base64::Engine;
use chrono::Local;
use cloud::Content;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PROVIDERS: &str = "providers";
const UPLOADS: &str = "uploads";
const REMEMBERED: usize = 50;
/// The command may take five minutes. The rest is for saving and showing the links.
const TIME: Duration = Duration::from_secs(280);
const EXPIRIES: [(&str, &str); 3] = [("518400", "6 Days (Longest)"), ("86400", "1 Day"), ("3600", "1 Hour")];
/// The storage servers of BunnyCDN.
const REGIONS: [(&str, &str); 9] = [
    ("storage.bunnycdn.com", "Frankfurt, Germany"),
    ("uk.storage.bunnycdn.com", "London, United Kingdom"),
    ("ny.storage.bunnycdn.com", "New York, United States"),
    ("la.storage.bunnycdn.com", "Los Angeles, United States"),
    ("sg.storage.bunnycdn.com", "Singapore"),
    ("se.storage.bunnycdn.com", "Stockholm, Sweden"),
    ("br.storage.bunnycdn.com", "São Paulo, Brazil"),
    ("jh.storage.bunnycdn.com", "Johannesburg, South Africa"),
    ("syd.storage.bunnycdn.com", "Sydney, Australia"),
];

/// What the screens know of a provider. The keys stay in the protected file.
fn summary(provider: &Value) -> Value {
    json!({
        "id": provider["id"], "name": provider["displayName"], "s3": cloud::is_s3(provider), "public": cloud::is_public(provider),
        "default": provider["isDefault"] == true, "place": cloud::describe(provider),
    })
}

/// The one to use when nobody chose: the default, or the first.
fn preferred(providers: &[Value]) -> Option<&Value> {
    providers.iter().find(|provider| provider["default"] == true || provider["isDefault"] == true).or(providers.first())
}

fn fresh_id() -> Result<String, String> {
    Ok(sigv4::hex(&input::random::<16>()?))
}

/// The fields of the form as a provider, or what is wrong with them. `old` is the saved provider
/// while it is edited; its key stays when the field for it is empty.
fn read_provider(payload: &Value, s3: bool, old: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut wrong: Vec<(&'static str, String)> = vec![];
    let field = |name: &str| ui::clean_line(given(payload, name), 2000);
    let secret = |name: &'static str| Some(field(name)).filter(|new| !new.is_empty()).unwrap_or_else(|| text(&old["credentials"], name).to_owned());
    let mut need = |name: &'static str, value: &str, title: &str| {
        if value.is_empty() {
            wrong.push((name, format!("Enter the {title}")));
        } else if name != "displayName" && !value.chars().all(|c| c.is_ascii_graphic()) {
            wrong.push((name, format!("The {title} has characters that are not possible in it")));
        }
    };
    let name = field("displayName");
    need("displayName", &name, "display name");
    let public = given(payload, "accessLevel") != "private";
    let credentials = if s3 {
        let (id, key, bucket) = (field("accessKeyId"), secret("secretAccessKey"), field("bucket"));
        need("accessKeyId", &id, "access key ID");
        need("bucket", &bucket, "bucket name");
        need("secretAccessKey", &key, "secret access key");
        let (endpoint, region) = (field("endpoint"), field("region"));
        if bucket.contains(['/', '\\', '?', '#']) || matches!(bucket.as_str(), "." | "..") {
            wrong.push(("bucket", "Enter the name of the bucket only".into()));
        }
        if !region.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            wrong.push(("region", "A region looks like us-east-1".into()));
        }
        if !endpoint.is_empty() {
            if let Err(fault) = Server::read(&endpoint, "Endpoint") {
                wrong.push(("endpoint", fault.message));
            }
        }
        let mut credentials = json!({"accessKeyId": id, "secretAccessKey": key, "bucket": bucket, "endpoint": endpoint, "region": region});
        let domain = field("domain");
        if public && !domain.is_empty() {
            let full = if domain.contains("://") { domain } else { format!("https://{domain}") };
            match web::safe_link(&full).filter(|url| !url.contains(['?', '#'])) {
                Some(url) => credentials["domain"] = json!(url.trim_end_matches('/')),
                None => wrong.push(("domain", "A domain looks like https://files.example.com".into())),
            }
        }
        credentials
    } else {
        let (zone, key) = (field("storageZone"), secret("apiKey"));
        need("storageZone", &zone, "name of the storage zone");
        need("apiKey", &key, "API key");
        if zone.contains(['/', '\\', '?', '#', '.']) {
            wrong.push(("storageZone", "Enter the name of the storage zone only".into()));
        }
        // People paste the whole address of the pull zone.
        let pull = field("pullZoneDomain");
        let pull = pull.trim_start_matches("https://").trim_start_matches("http://");
        let pull = pull.split(".b-cdn.net").next().unwrap_or_default().trim_end_matches('/');
        if !pull.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            wrong.push(("pullZoneDomain", "Enter the name of the pull zone only".into()));
        }
        let server = REGIONS.iter().map(|(server, _)| *server).find(|server| *server == given(payload, "storageEndpoint")).unwrap_or(REGIONS[0].0);
        json!({"storageZone": zone, "apiKey": key, "storageEndpoint": server, "pullZoneDomain": pull})
    };
    let path = field("defaultPath").replace('\\', "/");
    let path = path.split('/').filter(|part| !part.is_empty()).collect::<Vec<_>>();
    if path.iter().any(|part| matches!(*part, "." | "..")) {
        wrong.push(("defaultPath", "The path cannot contain . or ..".into()));
    }
    if !wrong.is_empty() {
        return Err(wrong);
    }
    Ok(json!({
        "id": old["id"], "providerType": if s3 { "s3" } else { "bunnycdn" }, "displayName": name, "credentials": credentials,
        "defaultPath": path.join("/"), "accessLevel": if public { "public" } else { "private" }, "isDefault": old["isDefault"] == true,
    }))
}

/// A file on its way.
struct Job {
    name: String,
    key: String,
    content: Content,
}

async fn job(provider: &Value, path: &Path) -> Result<Job, String> {
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("One of the files has a name that cannot be used")?.to_owned();
    let about = tokio::fs::metadata(path).await.map_err(|_| format!("{name} was not found"))?;
    if !about.is_file() {
        return Err(format!("{name} is not a file. Folders cannot be uploaded."));
    }
    Ok(Job { key: cloud::key(provider, &name), name, content: Content::File(path.to_owned(), about.len()) })
}

/// Asks when files of the storage would be replaced, or when the storage does not tell.
async fn may_replace(ctx: &ExtensionContext, provider: &Value, jobs: &[Job]) -> Result<bool, Fault> {
    let taken = cloud::taken(provider, jobs.iter().map(|job| job.key.clone()).collect()).await?;
    let names = |state: Option<bool>| {
        let names: Vec<&str> = jobs.iter().zip(&taken).filter(|(_, taken)| **taken == state).map(|(job, _)| job.name.as_str()).collect();
        let more = names.len().saturating_sub(8);
        let list = names[..names.len().min(8)].join(", ");
        if more > 0 { format!("{list} and {more} more") } else { list }
    };
    let (there, unknown) = (names(Some(true)), names(None));
    let mut parts = vec![];
    if !there.is_empty() {
        parts.push(format!("Already in the storage, and replaced by the upload: {there}."));
    }
    if !unknown.is_empty() {
        parts.push(format!("The storage does not tell whether these exist; if they do, they are replaced: {unknown}."));
    }
    if parts.is_empty() {
        return Ok(true);
    }
    parts.push(format!("Place: {}. “Cancel” uploads nothing.", cloud::describe(provider)));
    Ok(kit::confirm(ctx, if there.is_empty() { "Replace files that may exist?" } else { "Replace existing files?" }, &parts.join("\n\n"), "Upload").await?)
}

/// Uploads one after the other and hands back the screen with the links.
async fn send(ctx: &ExtensionContext, provider: &Value, jobs: Vec<Job>, expiry: u64, until: Instant) -> Result<Value, Fault> {
    let (mut links, mut failed) = (vec![], vec![]);
    for job in jobs {
        let result = match cloud::upload(provider, &job.key, job.content, until).await {
            // The link of a private file works from now on for its time.
            Ok(()) => cloud::link(provider, &job.key, expiry),
            Err(fault) => Err(fault),
        };
        match result {
            Ok((url, seconds)) => links.push(json!({
                "id": fresh_id()?, "file": job.name, "url": url, "public": cloud::is_public(provider), "expiry": seconds,
                "uploadedAt": chrono::Utc::now().to_rfc3339(), "key": job.key, "provider": provider["displayName"],
            })),
            Err(fault) => failed.push((job.name, fault)),
        }
    }
    if links.is_empty() {
        let (name, fault) = failed.swap_remove(0);
        return Err(Fault { message: format!("{name}: {}", fault.message), ..fault });
    }
    let new = links.clone();
    secrets::change(ctx, UPLOADS, move |saved| {
        saved.splice(0..0, new);
        saved.truncate(REMEMBERED);
    })
    .await?;
    let copied = links.len() == 1 && input::copy(ctx, text(&links[0], "url")).await.is_ok();
    let failed: Vec<Value> = failed.into_iter().map(|(name, fault)| json!({"name": name, "message": fault.message})).collect();
    Ok(kit::listing("links", json!({"links": links, "failed": failed, "copied": copied})))
}

struct UploaderX<'a> {
    command: &'a str,
}

impl UploaderX<'_> {
    async fn provider(ctx: &ExtensionContext, id: &str) -> Result<Value, Fault> {
        let all = secrets::load(ctx, PROVIDERS).await?;
        all.into_iter().find(|provider| provider["id"] == id).ok_or_else(|| Fault::titled("Provider Not Found", "This provider has been deleted."))
    }

    /// Uploads what is on the clipboard and turns the screen into the one with the link.
    async fn clipboard(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let until = Instant::now() + TIME;
        let all = secrets::load(ctx, PROVIDERS).await?;
        let Some(provider) = preferred(&all) else {
            // Coming back from the screen where one is added starts the upload.
            screen["live"] = json!(true);
            return Ok(());
        };
        let content = ctx.host("host.clipboard.read", json!({"format": "content"})).await.unwrap_or_default();
        if content["hasFiles"] == true {
            return Err(Fault::titled("Files Cannot Be Read From the Clipboard", "Tezbar can upload a copied image, but not see which files were copied. Choose them in “Upload Files”."));
        }
        let picture = ctx.host("host.clipboard.read", json!({"format": "image"})).await.unwrap_or_default();
        let data = picture.as_str().unwrap_or_else(|| text(&picture, "data"));
        let bytes = base64::engine::general_purpose::STANDARD.decode(data.rsplit(',').next().unwrap_or_default()).unwrap_or_default();
        if bytes.is_empty() {
            return Err(Fault::titled("No Image on the Clipboard", "Copy an image first, then refresh."));
        }
        let end = match text(&picture, "mimeType") {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let name = format!("clipboard-{}.{end}", Local::now().format("%Y-%m-%d-%H%M%S"));
        let jobs = vec![Job { key: cloud::key(provider, &name), name, content: Content::Bytes(bytes) }];
        if !may_replace(ctx, provider, &jobs).await? {
            return Err(Fault::titled("Not Uploaded", "Nothing was uploaded. Refresh to try again."));
        }
        *screen = send(ctx, provider, jobs, cloud::LONGEST, until).await?;
        Ok(())
    }

    async fn upload(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let until = Instant::now() + TIME;
        let files = kit::chosen(payload, "files");
        if files.is_empty() {
            return Err(kit::invalid(screen, payload, &[("files", "Choose at least one file".into())]));
        }
        kit::typed(screen, payload);
        let provider = Self::provider(ctx, text(screen, "provider")).await?;
        let (mut jobs, mut keys) = (vec![], HashSet::new());
        for path in &files {
            let job = job(&provider, &PathBuf::from(path)).await.map_err(|why| Fault::titled("Not Uploaded", why))?;
            if !keys.insert(job.key.clone()) {
                return Err(Fault::titled("Same Name Twice", format!("Two of the files are called {}. Upload them one after the other.", job.name)));
            }
            jobs.push(job);
        }
        if !may_replace(ctx, &provider, &jobs).await? {
            return Ok(After::Stay);
        }
        let expiry = given(payload, "expiry").parse().unwrap_or(cloud::LONGEST);
        let links = send(ctx, &provider, jobs, expiry, until).await?;
        let (good, all) = (array(&links["links"]).len(), files.len());
        let said = if good < all {
            (format!("{good} of {all} files uploaded"), "The others are listed with the reason.".to_owned())
        } else if links["copied"] == true {
            ("Link copied to the clipboard".into(), String::new())
        } else {
            (format!("{} uploaded", kit::plural(good, "file")), String::new())
        };
        Ok(After::Next(links, said.0, said.1))
    }

    fn draw_providers(screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Provider", "push", json!({"kind": "provider", "type": "s3", "access": "public"}));
        kit::key(view, &["cmd"], "n");
        let (providers, hidden) = kit::window(screen, array(&screen["providers"]).iter(), |provider| format!("{} {}", text(provider, "name"), text(provider, "place")));
        let mut rows = vec![];
        for provider in providers {
            let id = text(provider, "id");
            let mut actions = vec![view.action("Edit Provider", "push", json!({"kind": "provider", "id": id})), add.clone()];
            actions.push(view.action("Duplicate Provider", "duplicate", id));
            kit::key(view, &["cmd"], "d");
            let mut accessories = vec![tag(if provider["public"] == true { "Public" } else { "Private" }, "secondaryText")];
            if provider["default"] == true {
                accessories.insert(0, tag("Default", "yellow"));
            } else {
                actions.push(view.action("Set as Default", "default", id));
                kit::key(view, &["cmd"], "f");
            }
            actions.push(kit::danger(view, "Delete Provider", "delete", json!({"id": id, "name": provider["name"]})));
            kit::key(view, &["ctrl"], "x");
            let kind = if provider["s3"] == true { "S3" } else { "BunnyCDN" };
            let subtitle = format!("{kind}: {}", text(provider, "place"));
            rows.push(Row { id, title: text(provider, "name"), subtitle: &subtitle, icon: kit::icon("drive", "blue"), accessories, actions }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "No Providers", "Add a storage compatible with S3, or BunnyCDN, to upload files.", &[add]));
        }
        Page::new("Cloud Providers", kit::searchable(screen, "Search providers", hidden, rows))
    }

    fn draw_provider(screen: &Value, view: &mut View) -> Page {
        let saved = &screen["saved"];
        let editing = saved.is_object();
        let s3 = text(screen, "type") == "s3";
        let public = text(screen, "access") != "private";
        let old = |name: &str| json!(text(&saved["credentials"], name));
        let input = |id: &str, title: &str, start: Value, hint: &str| kit::field("TextField", id, title, screen, start, json!({"placeholder": hint}));
        let must = |id: &str, title: &str, start: Value, hint: &str| kit::field("TextField", id, title, screen, start, json!({"placeholder": hint, "required": true}));
        let hidden = |id: &str, title: &str| {
            let hint = if editing { "Leave empty to keep the saved one" } else { "" };
            kit::field("PasswordField", id, title, screen, json!(""), json!({"placeholder": hint, "required": !editing}))
        };
        let choice = |view: &mut View, id: &str, title: &str, chosen: &str, verb: &str, options: &[(&str, &str)]| {
            let items = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
            ui::node("Form.Dropdown", json!({"id": id, "title": title, "value": chosen, "actionId": kit::live(view, verb)}), items)
        };
        let mut fields = vec![if editing {
            kit::describe("Provider Type", if s3 { "S3-compatible. The type cannot be changed." } else { "BunnyCDN. The type cannot be changed." })
        } else {
            choice(view, "providerType", "Provider Type", text(screen, "type"), "type", &[("s3", "S3-Compatible"), ("bunnycdn", "BunnyCDN")])
        }];
        fields.push(must("displayName", "Display Name", json!(text(saved, "displayName")), "A name for this provider"));
        if s3 {
            fields.push(must("accessKeyId", "Access Key ID", old("accessKeyId"), ""));
            fields.push(must("bucket", "Bucket Name", old("bucket"), "my-bucket"));
            fields.push(hidden("secretAccessKey", "Secret Access Key"));
            fields.push(input("endpoint", "Endpoint (optional)", old("endpoint"), "Empty for Amazon S3"));
            fields.push(input("region", "Region (optional)", old("region"), "us-east-1"));
            if public {
                fields.push(input("domain", "Domain (optional)", old("domain"), "Begins the public links, such as https://files.example.com"));
            }
        } else {
            let region = Some(text(&saved["credentials"], "storageEndpoint")).filter(|region| !region.is_empty()).unwrap_or(REGIONS[0].0);
            fields.push(must("storageZone", "Storage Zone Name", old("storageZone"), ""));
            fields.push(hidden("apiKey", "API Key"));
            fields.push(kit::field("Dropdown", "storageEndpoint", "Region", screen, json!(region), json!({"options": REGIONS})));
            fields.push(input("pullZoneDomain", "Pull Zone Name (optional)", old("pullZoneDomain"), "Begins the public links: name.b-cdn.net"));
        }
        fields.push(input("defaultPath", "Default Path (optional)", json!(text(saved, "defaultPath")), "uploads/"));
        fields.push(choice(view, "accessLevel", "Access Level", if public { "public" } else { "private" }, "access", &[("public", "Public"), ("private", "Private")]));
        fields.push(kit::describe("", "The keys are kept encrypted on this computer and are only used to talk to this storage."));
        let submit = view.submit(if editing { "Save Changes" } else { "Add Provider" }, "save", Value::Null);
        Page::new(if editing { "Edit Cloud Provider" } else { "Add Cloud Provider" }, kit::form(fields, vec![submit]))
    }

    fn draw_upload(screen: &Value, view: &mut View) -> Page {
        let providers = array(&screen["providers"]);
        let manage = view.action("Manage Cloud Providers", "push", kit::listing("providers", json!({"live": true})));
        let Some(chosen) = providers.iter().find(|provider| provider["id"] == screen["provider"]) else {
            let message = "Add a cloud storage before you upload files.";
            return Page::new("Upload", kit::list(vec![ui::empty("List.EmptyView", "No Cloud Providers", message, &[manage])], json!({})));
        };
        let options = providers.iter().map(|provider| ui::node("Form.Dropdown.Item", json!({"value": provider["id"], "title": provider["name"]}), vec![])).collect();
        let choose = kit::live(view, "provider");
        let mut fields = vec![
            kit::field("FilePicker", "files", "Files", screen, json!([]), json!({"allowMultipleSelection": true, "canChooseDirectories": false})),
            ui::node("Form.Dropdown", json!({"id": "provider", "title": "Cloud Provider", "value": screen["provider"], "actionId": choose}), options),
        ];
        let access = if chosen["public"] == true { "Everybody with a link can open the files, without a time limit." } else { "The files are private." };
        if chosen["s3"] == true && chosen["public"] != true {
            fields.push(kit::field("Dropdown", "expiry", "Link Expires After", screen, json!(EXPIRIES[0].0), json!({"options": EXPIRIES})));
        }
        fields.push(kit::describe("Upload To", &format!("The {}. {access}", text(chosen, "place"))));
        let submit = view.submit("Upload", "upload", Value::Null);
        Page::new("Upload Files", kit::form(fields, vec![submit, manage]))
    }

    fn draw_links(screen: &Value, view: &mut View) -> Page {
        let recent = text(screen, "kind") == "recent";
        let (links, hidden) = kit::window(screen, array(&screen["links"]).iter(), |link| text(link, "file").to_owned());
        let mut rows = vec![];
        for link in links {
            let (file, url) = (text(link, "file"), text(link, "url"));
            let mut actions = vec![kit::copy(view, "Copy Link", url, "Copied the link")];
            kit::link(view, &mut actions, "Open in Browser", url);
            let hours = link["expiry"].as_u64().map(|seconds| kit::plural(usize::try_from(seconds / 3600).unwrap_or_default(), "hour"));
            let at = text(link, "uploadedAt");
            let ends = hours.as_ref().map(|hours| format!("Expires after {hours}")).unwrap_or_default();
            let picture = ["png", "jpg", "jpeg", "gif", "webp"].iter().any(|end| file.to_lowercase().ends_with(&format!(".{end}")));
            let icon = if picture && url.starts_with("https://") { json!({"source": url}) } else { json!("📄") };
            let mut row = Row { id: text(link, "id"), title: file, icon, accessories: vec![tag(ends, "orange"), note(kit::ago(at))], actions, ..Row::default() }.build();
            let facts = vec![
                fact("File Name", file),
                fact("Access", if link["public"] == true { "Public" } else { "Private" }),
                linked("Link", &ui::bounded(url, 60), url),
                fact("Uploaded", kit::moment(at, kit::MINUTE)),
                fact("Expiry", hours.unwrap_or_default()),
                fact("Provider", text(link, "provider")),
                fact("Stored As", text(link, "key")),
            ];
            kit::aside(&mut row, "", facts);
            let section = if recent { "Recent Uploads" } else if screen["copied"] == true { "Link Copied to the Clipboard" } else { "Uploaded" };
            rows.push((section.to_owned(), row));
        }
        for (at, one) in array(&screen["failed"]).iter().enumerate() {
            let mut row = Row { id: &format!("failed-{at}"), title: text(one, "name"), icon: json!("⚠️"), ..Row::default() }.build();
            kit::aside(&mut row, &ui::escape_markdown(text(one, "message")), vec![]);
            rows.push(("Not Uploaded".into(), row));
        }
        let some = !rows.is_empty();
        let mut children = kit::sections(rows);
        if !some {
            children.push(kit::nothing(screen, "No Uploads Yet", "The last fifty files you upload are listed here.", &[]));
        }
        let mut root = kit::searchable(screen, "Search files", hidden, children);
        root["props"]["isShowingDetail"] = json!(some);
        Page::new(if recent { "Recent Uploads" } else { "Uploaded Files" }, root)
    }

    async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(screen, "id").to_owned();
        let old = if id.is_empty() { Value::Null } else { Self::provider(ctx, &id).await? };
        let mut new = match read_provider(payload, text(screen, "type") == "s3", &old) {
            Ok(new) => new,
            Err(wrong) => return Err(kit::invalid(screen, payload, &wrong)),
        };
        if id.is_empty() {
            new["id"] = json!(fresh_id()?);
        }
        secrets::change(ctx, PROVIDERS, move |all| match all.iter_mut().find(|provider| provider["id"] == new["id"]) {
            Some(provider) => *provider = new,
            None => all.push(new),
        })
        .await?;
        kit::done(if id.is_empty() { "Provider added" } else { "Provider updated" }, "")
    }
}

impl App for UploaderX<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "upload-files" => json!({"kind": "upload", "live": true}),
            "upload-clipboard" => json!({"kind": "clipboard"}),
            "recent-uploads" => kit::listing("recent", json!({})),
            _ => kit::listing("providers", json!({"live": true})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "clipboard" => return Self::clipboard(ctx, screen).await,
            "providers" | "upload" => {
                let all: Vec<Value> = secrets::load(ctx, PROVIDERS).await?.iter().map(summary).collect();
                if !all.iter().any(|provider| provider["id"] == screen["provider"]) {
                    screen["provider"] = preferred(&all).map_or(Value::Null, |provider| provider["id"].clone());
                }
                screen["providers"] = json!(all);
            }
            "provider" if screen["id"].is_string() && !screen["saved"].is_object() => {
                let mut saved = Self::provider(ctx, text(screen, "id")).await?;
                if let Some(credentials) = saved["credentials"].as_object_mut() {
                    // The screen never gets the keys back.
                    credentials.retain(|name, _| !matches!(name.as_str(), "secretAccessKey" | "apiKey"));
                }
                (screen["type"], screen["access"]) = (saved["providerType"].clone(), saved["accessLevel"].clone());
                screen["saved"] = saved;
            }
            "recent" => screen["links"] = json!(secrets::load(ctx, UPLOADS).await?),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "providers" => Self::draw_providers(screen, view),
            "provider" => Self::draw_provider(screen, view),
            "upload" | "clipboard" => Self::draw_upload(screen, view),
            _ => Self::draw_links(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "type" | "access" | "provider" => {
                screen[verb] = json!(given(payload, "value"));
                Ok(After::Redraw)
            }
            "save" => Self::save(ctx, payload, screen).await,
            "upload" => Self::upload(ctx, payload, screen).await,
            "duplicate" => {
                let mut copy = Self::provider(ctx, data.as_str().unwrap_or_default()).await?;
                let id = fresh_id()?;
                copy["displayName"] = json!(format!("{} (Copy)", text(&copy, "displayName")));
                (copy["id"], copy["isDefault"]) = (json!(id), json!(false));
                secrets::change(ctx, PROVIDERS, move |all| all.push(copy)).await?;
                Ok(After::Push(json!({"kind": "provider", "id": id})))
            }
            "default" => {
                secrets::change(ctx, PROVIDERS, move |all| {
                    for provider in all.iter_mut().filter(|provider| provider.is_object()) {
                        provider["isDefault"] = json!(provider["id"] == data);
                    }
                })
                .await?;
                kit::changed("Default provider set", "")
            }
            _ => {
                let title = format!("Delete the provider {}?", text(&data, "name"));
                if !kit::confirm(ctx, &title, "Its keys are deleted from this computer. The files in the storage stay where they are.", "Delete").await? {
                    return Ok(After::Stay);
                }
                secrets::change(ctx, PROVIDERS, move |all| all.retain(|provider| provider["id"] != data["id"])).await?;
                kit::changed("Provider deleted", "")
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&UploaderX { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(more: Value) -> Value {
        let mut values = json!({"displayName": " Тест 😀 ", "accessKeyId": "AKID", "bucket": "pics", "secretAccessKey": "s3cret", "storageZone": "zone", "apiKey": "k3y", "accessLevel": "public"});
        for (name, value) in more.as_object().unwrap() {
            values[name] = value.clone();
        }
        json!({"formValues": values})
    }

    #[test]
    fn a_form_becomes_a_provider() {
        let made = read_provider(&form(json!({"domain": "files.example.com/", "defaultPath": "/a//b/"})), true, &Value::Null).unwrap();
        assert_eq!((text(&made, "displayName"), text(&made, "defaultPath"), &made["isDefault"]), ("Тест 😀", "a/b", &json!(false)));
        assert_eq!(made["credentials"], json!({"accessKeyId": "AKID", "secretAccessKey": "s3cret", "bucket": "pics", "endpoint": "", "region": "", "domain": "https://files.example.com"}));
        let kept = read_provider(&form(json!({"secretAccessKey": "", "accessLevel": "private", "domain": "x"})), true, &made).unwrap();
        assert_eq!((text(&kept["credentials"], "secretAccessKey"), &kept["credentials"]["domain"]), ("s3cret", &Value::Null));
        let bunny = read_provider(&form(json!({"pullZoneDomain": "https://pull.b-cdn.net/", "storageEndpoint": "evil.example.com"})), false, &Value::Null).unwrap();
        assert_eq!(bunny["credentials"], json!({"storageZone": "zone", "apiKey": "k3y", "storageEndpoint": "storage.bunnycdn.com", "pullZoneDomain": "pull"}));
    }

    #[test]
    fn wrong_fields_are_named() {
        for (more, s3, field) in [
            (json!({"displayName": " "}), true, "displayName"),
            (json!({"secretAccessKey": ""}), true, "secretAccessKey"),
            (json!({"secretAccessKey": "ключ"}), true, "secretAccessKey"),
            (json!({"bucket": "a/b"}), true, "bucket"),
            (json!({"endpoint": "http://example.com"}), true, "endpoint"),
            (json!({"region": "eu west"}), true, "region"),
            (json!({"domain": "javascript://x"}), true, "domain"),
            (json!({"defaultPath": "a/../b"}), true, "defaultPath"),
            (json!({"storageZone": "a.b/c"}), false, "storageZone"),
            (json!({"apiKey": ""}), false, "apiKey"),
            (json!({"pullZoneDomain": "a b"}), false, "pullZoneDomain"),
        ] {
            assert_eq!(read_provider(&form(more), s3, &Value::Null).unwrap_err()[0].0, field);
        }
    }

    #[test]
    fn screens_know_no_keys() {
        let made = read_provider(&form(json!({})), true, &Value::Null).unwrap();
        let shown = summary(&made);
        assert!(!shown.to_string().contains("s3cret") && !shown.to_string().contains("AKID"), "{shown}");
        let all = [json!({"id": 1}), json!({"id": 2, "isDefault": true})];
        assert_eq!((preferred(&all).unwrap()["id"].as_u64(), preferred(&all[..1]).unwrap()["id"].as_u64(), preferred(&[])), (Some(2), Some(1), None));
    }
}
