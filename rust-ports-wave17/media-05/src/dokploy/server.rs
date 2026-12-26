//! What belongs to the server of an instance: Docker, the storages for backups and the users.
use super::{api::{self, line, Api}, copied, ranked, service, settle, text, visit, STORE};
use crate::kit::{self, After, Fact, Fault, Page, Row, View};
use base64::Engine;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const PROVIDERS: [(&str, &str); 32] = [
    ("AWS", "Amazon Web Services (AWS) S3"),
    ("Alibaba", "Alibaba Cloud Object Storage System (OSS) formerly Aliyun"),
    ("ArvanCloud", "Arvan Cloud Object Storage (AOS)"),
    ("Ceph", "Ceph Object Storage"),
    ("ChinaMobile", "China Mobile Ecloud Elastic Object Storage (EOS)"),
    ("Cloudflare", "Cloudflare R2 Storage"),
    ("DigitalOcean", "DigitalOcean Spaces"),
    ("Dreamhost", "Dreamhost DreamObjects"),
    ("GCS", "Google Cloud Storage"),
    ("HuaweiOBS", "Huawei Object Storage Service"),
    ("IBMCOS", "IBM COS S3"),
    ("IDrive", "IDrive e2"),
    ("IONOS", "IONOS Cloud"),
    ("LyveCloud", "Seagate Lyve Cloud"),
    ("Leviia", "Leviia Object Storage"),
    ("Liara", "Liara Object Storage"),
    ("Linode", "Linode Object Storage"),
    ("Magalu", "Magalu Object Storage"),
    ("Minio", "Minio Object Storage"),
    ("Netease", "Netease Object Storage (NOS)"),
    ("Petabox", "Petabox Object Storage"),
    ("RackCorp", "RackCorp Object Storage"),
    ("Rclone", "Rclone S3 Server"),
    ("Scaleway", "Scaleway Object Storage"),
    ("SeaweedFS", "SeaweedFS S3"),
    ("StackPath", "StackPath Object Storage"),
    ("Storj", "Storj (S3 Compatible Gateway)"),
    ("Synology", "Synology C2 Object Storage"),
    ("TencentCOS", "Tencent Cloud Object Storage (COS)"),
    ("Wasabi", "Wasabi Object Storage"),
    ("Qiniu", "Qiniu Object Storage (Kodo)"),
    ("Other", "Any other S3 compatible provider"),
];

/// Title, route, the row of `docker system df` that belongs to it, and what is lost.
const CLEANUPS: [(&str, &str, &str, &str); 5] = [
    ("Clean Stopped Containers", "settings.cleanStoppedContainers", "Containers", "Every stopped container is removed. Running ones stay."),
    ("Clean Unused Images", "settings.cleanUnusedImages", "Images", "Every image that no container uses is removed. It is downloaded again when a deployment needs it."),
    (
        "Clean Unused Volumes",
        "settings.cleanUnusedVolumes",
        "Local Volumes",
        "Every volume that no running container uses is removed with the data in it, named volumes included. The volumes of a stopped container can count as unused. This cannot be undone.",
    ),
    ("Clean Build Cache", "settings.cleanDockerBuilder", "Build Cache", "The cache of the Docker builder is emptied. The next build of every application starts from nothing and takes longer."),
    ("Full Docker Prune", "settings.cleanDockerPrune", "", "Stopped containers, unused images and the build cache are removed together. Volumes stay."),
];

const RANGES: [(&str, &str); 5] = [("15", "Last 15 Minutes"), ("5", "Last 5 Minutes"), ("60", "Last Hour"), ("360", "Last 6 Hours"), ("1440", "Last 24 Hours")];

/// Title, route, what it is called when done, the version that added it and the question.
fn container_action(name: &str) -> Option<(&'static str, &'static str, &'static str, Option<&'static str>, &'static str)> {
    let since = Some("v0.29.0");
    Some(match name {
        "restart" => ("Restart", "docker.restartContainer", "Restarted", None, "The container stops, starts again and is unreachable for a moment."),
        "start" => ("Start", "docker.startContainer", "Started", since, ""),
        "stop" => ("Stop", "docker.stopContainer", "Stopped", since, "The container shuts down and stays stopped until it is started again."),
        "kill" => ("Kill", "docker.killContainer", "Killed", since, "The container ends at once and cannot finish its work."),
        "remove" => ("Remove", "docker.removeContainer", "Removed", since, "The container is deleted; a running one is stopped first. Everything it wrote outside of a volume is lost."),
        _ => return None,
    })
}

fn container_key(on: &str, id: &str) -> String {
    format!("{on}-container-{id}")
}

pub fn range_menu(screen: &Value, view: &mut View) -> Value {
    view.dropdown("Time Range", ui::text(screen, "minutes"), "range", RANGES.iter().copied())
}

fn below(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

pub async fn load(ctx: &ExtensionContext, kind: &str, screen: &mut Value) -> Result<(), Fault> {
    if kind == "destination-form" {
        return Ok(());
    }
    let api = settle(ctx, screen).await?;
    match kind {
        "docker" => {
            let state = kit::saved(ctx, STORE).await?;
            let rows = api.list("docker.getContainers", &[]).await?;
            let slim = |one: &Value| json!({"id": kit::id(&one["containerId"]), "name": line(one, "name"), "image": line(one, "image"), "state": line(one, "state"), "status": line(one, "status")});
            let rows = kit::array(&rows).iter().map(slim).filter(|one| one["id"] != "").collect();
            let on = ui::text(screen, "on").to_owned();
            screen["containers"] = ranked(rows, &state, |one| container_key(&on, ui::text(one, "id")));
        }
        "config" => {
            let config = api.get("docker.getConfig", &[("containerId", ui::text(screen, "container"))]).await?;
            screen["text"] = json!(serde_json::to_string_pretty(&config).unwrap_or_default());
        }
        "cleanup" => {
            // The cleanups work without the numbers.
            (screen["usage"], screen["trouble"]) = match api.list("dockerDiskUsage.getDiskUsage", &[]).await {
                Ok(rows) => (rows, Value::Null),
                Err(fault) => (json!([]), json!(fault.message)),
            };
        }
        "events" => {
            let minutes = ui::text(screen, "minutes").parse::<u32>().unwrap_or(15);
            let answer = api.ask_since("docker.getEvents", json!({"minutes": minutes}), Some("v0.30.0")).await?;
            screen["events"] = kit::array(&answer["events"]).iter().filter(|one| one.is_object()).map(event).collect();
        }
        "files" => {
            let input = json!({"containerId": screen["container"], "path": screen["path"]});
            let rows = api::only_list(api.ask_since("docker.listContainerFiles", input, Some("v0.30.0")).await?)?;
            screen["entries"] = kit::array(&rows).iter().map(|one| json!({"name": ui::text(one, "name"), "folder": one["isDirectory"] == true})).collect();
        }
        "file" => {
            let input = json!({"containerId": screen["container"], "path": screen["path"]});
            let answer = api.ask_since("docker.readContainerFile", input, Some("v0.30.0")).await?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(ui::text(&answer, "content")).map_err(|_| api::unexpected())?;
            screen["cut"] = json!(answer["truncated"] == true);
            screen["text"] = if bytes.contains(&0) { Value::Null } else { json!(String::from_utf8_lossy(&bytes)) };
        }
        "destinations" => {
            let rows = api.list("destination.all", &[]).await?;
            // The answer holds the keys of the storages, which nobody needs here.
            screen["rows"] = kit::array(&rows).iter().map(|one| json!({"id": kit::id(&one["destinationId"]), "name": line(one, "name"), "provider": line(one, "provider"), "createdAt": one["createdAt"]})).collect();
        }
        "users" => {
            let rows = api.list("user.all", &[]).await?;
            let slim = |one: &Value| {
                let user = &one["user"];
                let id = format!("{}{}", kit::id(&one["userId"]), kit::id(&one["id"]));
                json!({"id": id, "name": line(user, "name"), "email": line(user, "email"), "safe": user["twoFactorEnabled"] == true, "role": line(one, "role"), "createdAt": one["createdAt"]})
            };
            screen["rows"] = kit::array(&rows).iter().map(slim).collect();
        }
        _ => {}
    }
    Ok(())
}

fn event(one: &Value) -> Value {
    let (id, attributes) = (line(&one["Actor"], "ID"), &one["Actor"]["Attributes"]);
    let name = [line(attributes, "name"), id.clone(), "-".into()].into_iter().find(|name| !name.is_empty());
    let more: Vec<Value> = attributes.as_object().into_iter().flatten().filter(|(key, _)| *key != "name").take(40).map(|(key, value)| json!([key, kit::id(value)])).collect();
    let at = one["time"].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0)).map(|at| at.to_rfc3339());
    json!({"name": name, "type": line(one, "Type"), "action": line(one, "Action"), "id": id, "at": at, "more": more})
}

pub fn draw(kind: &str, screen: &Value, view: &mut View) -> Option<Page> {
    Some(match kind {
        "docker" => docker_page(screen, view),
        "config" => {
            let actions = vec![kit::refresh(view), view.action("Copy Config", "copy-text", "Config Copied")];
            Page::new(ui::text(screen, "name"), kit::detail(&kit::fenced("json", &ui::bounded(ui::text(screen, "text"), 600_000)), vec![], actions))
        }
        "cleanup" => cleanup_page(screen, view),
        "events" => events_page(screen, view),
        "files" => files_page(screen, view),
        "file" => file_page(screen, view),
        "destinations" => {
            let on = &screen["on"];
            let add = |view: &mut View| view.action("Add Destination", "push", json!({"kind": "destination-form", "on": on}));
            let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |one| format!("{} {}", ui::text(one, "name"), ui::text(one, "provider")));
            let mut children = vec![];
            for one in rows {
                let actions = vec![add(view), kit::refresh(view), kit::danger(view, "Delete Destination", "delete-destination", one.clone())];
                let accessories = vec![kit::tag(ui::text(one, "provider"), "secondary-text"), kit::note(kit::moment(ui::text(one, "createdAt"), kit::DAY))];
                children.push(Row { id: ui::text(one, "id"), title: ui::text(one, "name"), icon: json!("🪣"), accessories, actions, ..Row::default() }.build());
            }
            if children.is_empty() {
                let ids = [add(view), kit::refresh(view)];
                children.push(kit::nothing(screen, "No Destinations", "Backups need at least one S3 destination.", &ids));
            }
            children.extend(super::instance_menu(screen, view));
            Page::new("S3 Destinations", kit::searchable(screen, "Search destinations", hidden, children))
        }
        "destination-form" => {
            let options: Vec<Value> = PROVIDERS.iter().map(|one| json!(one)).collect();
            let line = |id: &str, title: &str, example: &str| kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": example}));
            let fields = vec![
                line("name", "Name", "S3 Bucket"),
                kit::field("Dropdown", "provider", "Provider", screen, json!(PROVIDERS[0].0), json!({"options": options})),
                line("accessKey", "Access Key ID", ""),
                kit::field("PasswordField", "secretAccessKey", "Secret Access Key", screen, json!(""), json!({})),
                line("bucket", "Bucket", "dokploy-bucket"),
                line("region", "Region", "us-east-1"),
                line("endpoint", "Endpoint", "https://s3.example.com"),
            ];
            Page::new("Add Destination", kit::form(fields, vec![view.submit("Create", "create-destination", Value::Null)]))
        }
        "users" => {
            let (rows, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |one| format!("{} {} {}", ui::text(one, "name"), ui::text(one, "email"), ui::text(one, "role")));
            let mut children = vec![];
            for one in rows {
                let safe = one["safe"] == true;
                let accessories = vec![kit::tag(ui::text(one, "role"), "secondary-text"), kit::tag(if safe { "2FA" } else { "No 2FA" }, if safe { "green" } else { "red" }), kit::note(kit::moment(ui::text(one, "createdAt"), kit::DAY))];
                let actions = vec![kit::refresh(view)];
                let (name, email) = (ui::text(one, "name"), ui::text(one, "email"));
                let (title, subtitle) = if name.is_empty() { (email, "") } else { (name, email) };
                children.push(Row { id: ui::text(one, "id"), title, subtitle, icon: json!("👤"), accessories, actions }.build());
            }
            if children.is_empty() {
                let ids = [kit::refresh(view)];
                children.push(kit::nothing(screen, "No Users", "This instance lists no users.", &ids));
            }
            children.extend(super::instance_menu(screen, view));
            Page::new("Users", kit::searchable(screen, "Search users", hidden, children))
        }
        _ => return None,
    })
}

fn docker_page(screen: &Value, view: &mut View) -> Page {
    let on = ui::text(screen, "on");
    let query = ui::text(screen, "query");
    let mut children = vec![];
    // These two are about the whole server, not about the selected container.
    for (kind, title, subtitle, icon) in [
        ("cleanup", "Docker Cleanup", "Disk usage of this server and ways to free space", "🧹"),
        ("events", "Docker Events", "What happened lately to containers, images, volumes and networks", "🕘"),
    ] {
        if kit::matches(query, title) {
            let actions = vec![view.action("Open", "push", kit::listing(kind, json!({"on": on, "minutes": RANGES[0].0}))), kit::refresh(view)];
            children.push(Row { id: kind, title, subtitle, icon: json!(icon), actions, ..Row::default() }.build());
        }
    }
    let words = |one: &&Value| format!("{} {} {}", ui::text(one, "name"), ui::text(one, "image"), ui::text(one, "state"));
    let (rows, hidden) = kit::window(screen, kit::array(&screen["containers"]).iter(), words);
    for one in rows {
        let (id, name, state) = (ui::text(one, "id"), ui::text(one, "name"), ui::text(one, "state"));
        let base = json!({"on": on, "container": id, "name": name});
        let key = container_key(on, id);
        let go = |screen: Value| json!({"visit": key, "screen": screen});
        let mut actions = vec![view.action("View Config", "go", go(kit::with(json!({"kind": "config"}), base.clone())))];
        let possible: &[&str] = match state {
            "running" | "restarting" => &["restart", "stop", "kill"],
            "exited" | "created" => &["start"],
            _ => &[],
        };
        for action in possible {
            actions.push(container_button(view, action, one));
        }
        actions.push(kit::refresh(view));
        if state == "running" {
            actions.push(view.action("Browse Files", "go", go(kit::listing("files", kit::with(base, json!({"path": "/"}))))));
        }
        actions.push(container_button(view, "remove", one));
        let accessories = vec![kit::tag(state, if state == "running" { "green" } else { "secondary-text" }), kit::note(ui::text(one, "status")), kit::note(ui::text(one, "image"))];
        children.push(Row { id, title: name, icon: json!("📦"), accessories, actions, ..Row::default() }.build());
    }
    if children.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(kit::nothing(screen, "No Containers", "", &ids));
    }
    children.extend(super::instance_menu(screen, view));
    Page::new("Docker", kit::searchable(screen, "Search containers", hidden, children))
}

fn container_button(view: &mut View, action: &str, one: &Value) -> String {
    let title = container_action(action).map(|(title, ..)| format!("{title} Container")).unwrap_or_default();
    let data = json!({"do": action, "id": one["id"], "name": one["name"]});
    if matches!(action, "kill" | "remove") { kit::danger(view, &title, "container", data) } else { view.action(&title, "container", data) }
}

fn cleanup_page(screen: &Value, view: &mut View) -> Page {
    let mut children = vec![];
    if let Some(trouble) = screen["trouble"].as_str() {
        let actions = vec![kit::refresh(view)];
        children.push(Row { id: "trouble", title: "Disk Usage Could Not Be Loaded", subtitle: trouble, icon: kit::icon("⚠", "red"), actions, ..Row::default() }.build());
    }
    let (rows, _) = kit::window(screen, CLEANUPS.iter(), |one| one.0.into());
    for (title, route, usage, _) in rows {
        let used = kit::array(&screen["usage"]).iter().find(|one| !usage.is_empty() && one["type"] == *usage);
        let subtitle = used.map(|one| format!("{} used, {} reclaimable", line(one, "size"), line(one, "reclaimable"))).unwrap_or_default();
        let actions = vec![kit::danger(view, title, "cleanup", *route), kit::refresh(view)];
        children.push(Row { id: route, title, subtitle: &subtitle, icon: json!("🧹"), actions, ..Row::default() }.build());
    }
    if children.is_empty() {
        children.push(kit::nothing(screen, "", "", &[]));
    }
    Page::new(format!("Docker Cleanup - {}", ui::text(screen, "onName")), kit::searchable(screen, "Search", false, children))
}

fn events_page(screen: &Value, view: &mut View) -> Page {
    let detail = screen["detail"] == true;
    let words = |one: &(usize, &Value)| format!("{} {} {}", ui::text(one.1, "name"), ui::text(one.1, "type"), ui::text(one.1, "action"));
    let (rows, hidden) = kit::window(screen, kit::array(&screen["events"]).iter().enumerate(), words);
    let mut children = vec![];
    for (at, one) in rows {
        let (kind, action, when) = (ui::text(one, "type"), ui::text(one, "action"), kit::moment(ui::text(one, "at"), "%b %-d, %Y %H:%M:%S"));
        let mut actions = vec![view.action(if detail { "Hide Details" } else { "Show Details" }, "details", Value::Null)];
        kit::key(view, &["cmd"], "d");
        if !ui::text(one, "id").is_empty() {
            actions.push(kit::copy(view, "Copy ID", ui::text(one, "id"), "ID Copied"));
        }
        actions.push(kit::refresh(view));
        let icon = match kind {
            "container" => "📦",
            "image" => "💿",
            "volume" => "💾",
            "network" => "🔗",
            "service" => "⚙",
            _ => "○",
        };
        let color = match action {
            "create" | "start" | "pull" | "connect" => "green",
            "die" | "destroy" | "kill" | "stop" | "remove" | "disconnect" => "red",
            "pause" | "unpause" => "yellow",
            _ => "secondary-text",
        };
        let accessories = if detail { vec![] } else { vec![kit::tag(action, color), kit::note(when.as_str())] };
        let mut row = Row { id: &at.to_string(), title: ui::text(one, "name"), subtitle: if detail { "" } else { kind }, icon: json!(icon), accessories, actions }.build();
        if detail {
            let mut facts = vec![kit::fact("Type", kind), kit::fact("Action", action), kit::fact("Time", when), kit::fact("ID", ui::text(one, "id")), Fact::Line];
            facts.extend(kit::array(&one["more"]).iter().map(|pair| kit::fact(pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default())));
            kit::aside(&mut row, "", facts);
        }
        children.push(row);
    }
    let some = !children.is_empty();
    if !some {
        let ids = [kit::refresh(view)];
        let range = RANGES.iter().find(|(minutes, _)| screen["minutes"] == *minutes).map_or("time", |(_, title)| title).to_lowercase();
        children.push(kit::nothing(screen, "No Events", &format!("Nothing happened on this server in the {range}."), &ids));
    }
    children.push(range_menu(screen, view));
    let mut root = kit::searchable(screen, "Search by name, type or action", hidden, children);
    root["props"]["isShowingDetail"] = json!(some && detail);
    Page::new(format!("Docker Events - {}", ui::text(screen, "onName")), root)
}

fn files_page(screen: &Value, view: &mut View) -> Page {
    let path = ui::text(screen, "path");
    let (rows, hidden) = kit::window(screen, kit::array(&screen["entries"]).iter(), |one| ui::text(one, "name").into());
    let mut children = vec![];
    for one in rows {
        let (name, folder) = (ui::text(one, "name"), one["folder"] == true);
        let target = below(path, name);
        let next = json!({"on": screen["on"], "container": screen["container"], "name": screen["name"], "path": target});
        let open = if folder { view.action("Open Folder", "push", kit::listing("files", next)) } else { view.action("View File", "push", kit::with(json!({"kind": "file"}), next)) };
        let actions = vec![open, kit::copy(view, "Copy Path", &target, "Path Copied"), kit::refresh(view)];
        children.push(Row { id: &target, title: name, icon: json!(if folder { "📁" } else { "📄" }), actions, ..Row::default() }.build());
    }
    if children.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(kit::nothing(screen, "Empty Folder", path, &ids));
    }
    Page::new(format!("{}:{path}", ui::text(screen, "name")), kit::searchable(screen, "Search this folder", hidden, children))
}

fn file_page(screen: &Value, view: &mut View) -> Page {
    let path = ui::text(screen, "path");
    let mut actions = vec![];
    let markdown = match screen["text"].as_str() {
        Some(text) => {
            actions.push(view.action("Copy Content", "copy-text", "Content Copied"));
            let note = if screen["cut"] == true { "*The file is larger than 512 KB. This is its beginning.*\n\n" } else { "" };
            format!("{note}{}", kit::fenced("", &ui::bounded(text, 600_000)))
        }
        None => "## Binary File\n\nThis file holds no text, so it is not shown here.".into(),
    };
    actions.push(kit::copy(view, "Copy Path", path, "Path Copied"));
    actions.push(kit::refresh(view));
    Page::new(format!("{}:{path}", ui::text(screen, "name")), kit::detail(&markdown, vec![], actions))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "container" => container(ctx, data, screen).await,
        "cleanup" => {
            let Some((title, route, _, message)) = CLEANUPS.iter().find(|one| *data == *one.1) else { return Ok(After::Redraw) };
            if !kit::confirm(ctx, &format!("{title}?"), message, "Clean").await? {
                return Ok(After::Stay);
            }
            Api::of(ctx, ui::text(screen, "on")).await?.send(route, json!({}), api::LONG, None).await?;
            kit::changed("Cleanup Complete", *title)
        }
        "range" => {
            let minutes = kit::given(payload, "value");
            if RANGES.iter().any(|(known, _)| *known == minutes) {
                screen["minutes"] = json!(minutes);
            }
            Ok(After::Reload)
        }
        "details" => {
            screen["detail"] = json!(screen["detail"] != true);
            Ok(After::Redraw)
        }
        "copy-text" => copied(ctx, ui::text(screen, "text"), data.as_str().unwrap_or("Copied")).await,
        "create-destination" => service::create_destination(ctx, payload, screen).await,
        "delete-destination" => {
            let name = ui::text(data, "name");
            if !kit::confirm(ctx, &format!("Delete {name}?"), "Dokploy forgets this destination, and backups can no longer use it. Files that are already there stay.", "Delete").await? {
                return Ok(After::Stay);
            }
            Api::of(ctx, ui::text(screen, "on")).await?.post("destination.remove", json!({"destinationId": data["id"]})).await?;
            kit::changed("Destination Deleted", name)
        }
        _ => Ok(After::Redraw),
    }
}

async fn container(ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
    let (title, route, past, since, question) = container_action(ui::text(data, "do")).ok_or("This is not possible")?;
    let (name, on) = (ui::text(data, "name"), ui::text(screen, "on"));
    if !question.is_empty() {
        let swarm = if text::swarm(name) { " Docker Swarm runs this container and starts a new one within seconds. To keep it down, stop its service instead." } else { "" };
        if !kit::confirm(ctx, &format!("{title} {name}?"), &format!("{question}{swarm}"), title).await? {
            return Ok(After::Stay);
        }
    }
    visit(ctx, &container_key(on, ui::text(data, "id"))).await?;
    Api::of(ctx, on).await?.send(route, json!({"containerId": data["id"]}), 60, since).await?;
    kit::changed(&format!("Container {past}"), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_become_rows() {
        let row = event(&json!({"Type": "container", "Action": "die", "time": 1_700_000_000, "Actor": {"ID": "abc", "Attributes": {"name": "веб", "exitCode": "1"}}}));
        assert_eq!((&row["name"], &row["more"], &row["at"]), (&json!("веб"), &json!([["exitCode", "1"]]), &json!("2023-11-14T22:13:20+00:00")));
        assert_eq!(event(&json!({}))["name"], "-");
        assert_eq!((below("/", "a"), below("/a/b", "c d")), ("/a".into(), "/a/b/c d".into()));
    }
}
