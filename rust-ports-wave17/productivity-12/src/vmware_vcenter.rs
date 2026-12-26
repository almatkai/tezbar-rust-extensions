//! VMware vCenter: machines, hosts, networks and datastores of the servers the user entered.
use crate::{
    cache,
    kit::{self, text, After, App, Fact, Fault, Page, Row, View},
    secrets,
    vcenter::{self, Client, Order, Server},
};
use serde_json::{json, Value};
use std::{collections::HashMap, net::Ipv4Addr, time::{Duration, Instant}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "servers";
const LIST: &str = "servers";
/// Older lists are fetched again when a command opens.
const FRESH_MS: i64 = 60 * 60 * 1000;
/// How long the details of the machines may keep the list waiting. The rest follows next time.
const PATIENCE: Duration = Duration::from_secs(8);
const KINDS: [&str; 4] = ["vm", "host", "network", "datastore"];

struct VCenter {
    what: String,
    checked: bool,
}

fn number(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.parse().ok()).unwrap_or_default()
}

/// `1.50 TB`, counted in thousands like vCenter's own capacity figures on disks.
fn size(bytes: u64) -> String {
    let (mut amount, mut unit) = (bytes as f64, "B");
    for next in ["KB", "MB", "GB", "TB", "PB"] {
        if amount < 1000.0 {
            break;
        }
        (amount, unit) = (amount / 1000.0, next);
    }
    if unit == "B" { format!("{bytes} B") } else { format!("{amount:.2} {unit}") }
}

/// Reads vCenter's constants for guest systems, such as `UBUNTU_64`.
fn system_name(raw: &str) -> String {
    let raw = ui::clean_line(raw, 80);
    let (base, bits) = raw.strip_suffix("_64").map_or((raw.as_str(), ""), |base| (base, " (64-bit)"));
    let name = match base {
        "" => return String::new(),
        "WINDOWS_9" => "Windows 10".into(),
        "WINDOWS_9_SERVER" => "Windows Server 2016".into(),
        "WINDOWS_2019SRVNEXT" => "Windows Server 2022".into(),
        "WINDOWS_2022SRVNEXT" => "Windows Server 2025".into(),
        _ => {
            let word = |word: &str| match word {
                "RHEL" | "SLES" | "OES" | "DOS" | "SP1" | "SP2" => word.to_owned(),
                "CENTOS" => "CentOS".into(),
                "FREEBSD" => "FreeBSD".into(),
                _ => word.strip_suffix("SRV").map_or_else(|| kit::title_case(word), |year| format!("Server {year}")),
            };
            base.split('_').filter(|part| !part.is_empty()).map(word).collect::<Vec<_>>().join(" ")
        }
    };
    name + bits
}

/// Word, sign and color of a power state.
fn power(state: &str) -> (&str, Value) {
    match state {
        "POWERED_ON" => ("On", kit::icon("▶", "#3fb950")),
        "POWERED_OFF" => ("Off", kit::icon("■", "#f85149")),
        "SUSPENDED" => ("Suspended", kit::icon("◆", "#d29922")),
        "STANDBY" => ("Standby", kit::icon("◆", "#d29922")),
        _ => ("Unknown", kit::icon("?", "secondary-text")),
    }
}

/// What a list keeps of one entry.
fn summary(what: &str, raw: &Value) -> Option<Value> {
    let line = |key: &str| ui::clean_line(text(raw, key), 300);
    let id = line(what);
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "name": line("name"), "power": line("power_state"), "state": line("connection_state"), "type": line("type"),
            "capacity": number(&raw["capacity"]), "free": number(&raw["free_space"]), "more": null,
        })
    })
}

/// The entries of an object by their labels.
fn parts(value: &Value) -> Vec<(&str, &Value)> {
    let mut all: Vec<_> = value.as_object().into_iter().flatten().map(|(id, part)| (id.as_str(), part)).collect();
    all.sort_by_key(|(_, part)| text(part, "label"));
    all.truncate(100);
    all
}

/// The details of a machine, with names in place of the ids of networks and policies.
fn details(parts_of: &[Value; 4], names: &Value) -> Value {
    let [info, faces, policy, compliance] = parts_of;
    let line = |value: &Value| ui::clean_line(value.as_str().unwrap_or_default(), 300);
    let addresses = |mac: &str| -> Vec<String> {
        let of = |face: &&Value| !mac.is_empty() && text(face, "mac_address").eq_ignore_ascii_case(mac);
        let face = kit::array(faces).iter().find(of);
        face.into_iter().flat_map(|face| kit::array(&face["ip"]["ip_addresses"])).map(|ip| line(&ip["ip_address"])).filter(|ip| !ip.is_empty()).take(20).collect()
    };
    let disks: Vec<Value> = parts(&info["disks"]).into_iter().map(|(id, disk)| json!({
        "label": line(&disk["label"]), "capacity": number(&disk["capacity"]),
        "policy": line(&names["policies"][text(&policy["disks"], id)]), "compliance": line(&compliance["disks"][id]["status"]),
    })).collect();
    let nics: Vec<Value> = parts(&info["nics"]).into_iter().map(|(_, nic)| {
        let network = line(&names["networks"][text(&nic["backing"], "network")]);
        let network = if network.is_empty() { line(&nic["backing"]["network_name"]) } else { network };
        json!({"label": line(&nic["label"]), "network": network, "ips": addresses(text(nic, "mac_address"))})
    }).collect();
    let discs: Vec<Value> = parts(&info["cdroms"]).into_iter().filter(|(_, disc)| disc["backing"]["iso_file"].is_string()).map(|(_, disc)| json!([line(&disc["label"]), line(&disc["backing"]["iso_file"])])).collect();
    json!({
        "system": system_name(text(info, "guest_OS")), "boot": line(&info["boot"]["type"]), "cores": number(&info["cpu"]["count"]),
        "memory": number(&info["memory"]["size_MiB"]), "disks": disks, "nics": nics, "discs": discs, "guest": faces.is_array(),
    })
}

fn ips(row: &Value) -> impl Iterator<Item = &str> {
    kit::array(&row["more"]["nics"]).iter().flat_map(|nic| kit::array(&nic["ips"])).filter_map(Value::as_str)
}

/// The address to connect to: the first IPv4 address that other computers can reach.
fn reachable(row: &Value) -> Option<Ipv4Addr> {
    ips(row).filter_map(|ip| ip.parse::<Ipv4Addr>().ok()).find(|ip| !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified())
}

fn words(row: &Value) -> String {
    let state = power(text(row, "power")).0;
    let mut all = vec![text(row, "name"), text(row, "server"), text(&row["more"], "system"), text(row, "type"), state];
    all.extend(ips(row));
    all.join(" ")
}

fn machine_facts(row: &Value) -> Vec<Fact> {
    let more = &row["more"];
    let (state, sign) = power(text(row, "power"));
    let mut facts = vec![kit::fact("Name", text(row, "name")), kit::tagged("Power State", state, text(&sign, "tintColor"))];
    if more.is_null() {
        facts.push(kit::fact("Details", "Not loaded yet. Choose Refresh to load them."));
        return facts;
    }
    let cores = usize::try_from(number(&more["cores"])).unwrap_or_default();
    facts.extend([
        kit::fact("Operating System", text(more, "system")),
        kit::fact("Boot", text(more, "boot")),
        kit::fact("CPU", if cores == 0 { String::new() } else { kit::plural(cores, "core") }),
        kit::fact("Memory", match number(&more["memory"]) {
            0 => String::new(),
            mib if mib.is_multiple_of(1024) => format!("{} GB", mib / 1024),
            mib => format!("{:.1} GB", mib as f64 / 1024.0),
        }),
    ]);
    facts.extend(kit::array(&more["discs"]).iter().map(|disc| kit::fact(disc[0].as_str().unwrap_or("CD/DVD"), disc[1].as_str().unwrap_or_default())));
    let disks = kit::array(&more["disks"]);
    for disk in disks {
        facts.push(Fact::Line);
        facts.push(kit::fact(&format!("{} Capacity", text(disk, "label")), size(number(&disk["capacity"]))));
        let mut tags = vec![];
        if !text(disk, "policy").is_empty() {
            tags.push((text(disk, "policy").to_owned(), "blue".to_owned()));
        }
        let (word, color) = match text(disk, "compliance") {
            "" => ("", ""),
            "COMPLIANT" => ("Compliant", "#3fb950"),
            "NON_COMPLIANT" => ("Not Compliant", "#f85149"),
            "OUT_OF_DATE" => ("Out of Date", "#d29922"),
            "NOT_APPLICABLE" => ("Not Applicable", "secondary-text"),
            _ => ("Compliance Unknown", "#d29922"),
        };
        if !word.is_empty() {
            tags.push((word.into(), color.into()));
        }
        facts.push(Fact::Tags("Storage Policy".into(), tags));
    }
    if disks.len() > 1 {
        facts.push(Fact::Line);
        facts.push(kit::fact("Total Disk Capacity", size(disks.iter().fold(0, |sum, disk| sum.saturating_add(number(&disk["capacity"]))))));
    }
    for nic in kit::array(&more["nics"]) {
        facts.push(Fact::Line);
        facts.push(kit::fact(text(nic, "label"), text(nic, "network")));
        facts.push(Fact::Tags("IPs".into(), kit::array(&nic["ips"]).iter().filter_map(|ip| Some((ip.as_str()?.to_owned(), "secondary-text".to_owned()))).collect()));
    }
    facts
}

/// Title of the action, the question's explanation and what is said afterwards.
fn order_texts(order: Order) -> (&'static str, &'static str, &'static str) {
    match order {
        Order::Start => ("Power On", "The machine starts.", "Powered On"),
        Order::Stop => ("Power Off", "This cuts the power at once. Unsaved work in the machine is lost.", "Powered Off"),
        Order::Suspend => ("Suspend", "The machine stops where it is and can continue later.", "Suspended"),
        Order::Reset => ("Reset", "This restarts the machine at once, without shutting it down. Unsaved work in it is lost.", "Reset"),
        Order::Restart => ("Restart Guest OS", "The operating system in the machine is asked to restart.", "Restart Requested"),
        Order::ShutDown => ("Shut Down Guest OS", "The operating system in the machine is asked to shut down.", "Shutdown Requested"),
    }
}

/// The list of one server from the network. Details known before stay until they are read again.
async fn gather(client: Result<Client, Fault>, what: &str, old: &Value) -> Result<Value, Fault> {
    let client = client?;
    let raw = client.list(what).await?;
    let mut rows: Vec<Value> = raw.iter().filter_map(|row| summary(what, row)).collect();
    rows.sort_by_key(|row| text(row, "name").to_lowercase());
    let mut names = json!({});
    if what == "vm" {
        let mut known: HashMap<&str, &Value> = kit::array(&old["rows"]).iter().map(|row| (text(row, "id"), &row["more"])).collect();
        for row in &mut rows {
            row["more"] = known.remove(text(row, "id")).cloned().unwrap_or_default();
        }
        let (networks, policies) = tokio::join!(client.list("network"), client.list("storage/policies"));
        names = json!({
            "networks": vcenter::names(&networks.unwrap_or_default(), "network"),
            "policies": vcenter::names(&policies.unwrap_or_default(), "policy"),
        });
    }
    Ok(json!({"time": chrono::Utc::now().timestamp_millis(), "rows": rows, "names": names}))
}

/// Puts freshly read parts into the row of a machine.
fn renew(row: &mut Value, read: &[Value; 4], names: &Value) {
    if let Some(state) = read[0]["power_state"].as_str() {
        row["power"] = json!(ui::clean_line(state, 60));
    }
    if let Some(name) = read[0]["name"].as_str() {
        row["name"] = json!(ui::clean_line(name, 300));
    }
    row["more"] = details(read, names);
}

impl VCenter {
    async fn connect(&self, ctx: &ExtensionContext, name: &str) -> Result<Client, Fault> {
        let servers = kit::entries(ctx, STORE, LIST).await?;
        let row = servers.iter().find(|row| row["name"] == name).ok_or("This server is no longer in your list.")?;
        let password = secrets::load(ctx).await?.remove(name).ok_or_else(|| Fault::titled("Password Missing", format!("Edit the server “{name}” and enter its password again.")))?;
        // The file could have been changed by hand.
        let host = vcenter::host(text(row, "host")).ok_or("The address of this server is damaged. Edit the server.")?;
        Ok(Client::new(Server { name: name.into(), host, user: text(row, "user").into(), password }, self.checked))
    }

    /// Reads the details of the machines that need it, for a limited time.
    async fn complete(&self, ctx: &ExtensionContext, entries: &mut Value, fetched: &[String], chosen: &[String]) -> bool {
        let mut jobs = vec![];
        for name in chosen {
            let new = fetched.contains(name);
            let wanted = |row: &&Value| new || row["more"].is_null();
            let ids: Vec<(bool, String)> = kit::array(&entries[name]["rows"]).iter().filter(wanted).map(|row| (!row["more"].is_null(), text(row, "id").to_owned())).collect();
            if ids.is_empty() {
                continue;
            }
            if let Ok(client) = self.connect(ctx, name).await {
                jobs.extend(ids.into_iter().map(|(known, id)| (known, name.clone(), id, client.clone())));
            }
        }
        jobs.sort_by_key(|(known, ..)| *known);
        let deadline = Instant::now() + PATIENCE;
        let read = kit::fan_out(jobs, 12, |(_, name, id, client)| async move {
            if Instant::now() > deadline {
                return None;
            }
            client.machine(&id).await.ok().map(|read| (name, id, read))
        });
        let mut read: HashMap<(String, String), [Value; 4]> = read.await.into_iter().flatten().map(|(name, id, read)| ((name, id), read)).collect();
        let any = !read.is_empty();
        for name in chosen {
            let names = entries[name]["names"].clone();
            for row in entries[name]["rows"].as_array_mut().into_iter().flatten() {
                if let Some(read) = read.remove(&(name.clone(), text(row, "id").to_owned())) {
                    renew(row, &read, &names);
                }
            }
        }
        any
    }

    async fn inventory(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let servers = kit::entries(ctx, STORE, LIST).await?;
        let all: Vec<String> = servers.iter().map(|row| text(row, "name").to_owned()).filter(|name| !name.is_empty()).collect();
        if screen["choice"].is_null() {
            screen["choice"] = cache::load(ctx, "menu").await[&self.what].take();
        }
        let choice = screen["choice"].as_str().unwrap_or_default().to_owned();
        let chosen = if all.contains(&choice) { vec![choice.clone()] } else { all.clone() };
        // With one server there is nothing to choose; an unknown one means all of them.
        screen["choice"] = json!(if chosen.len() == 1 { chosen[0].as_str() } else { "" });
        screen["servers"] = json!(all);
        let force = screen["force"].take() == true;
        let mut entries = loaded(ctx, &self.what).await;
        if let Some(entries) = entries.as_object_mut() {
            entries.retain(|name, _| all.contains(name));
        }
        let now = chrono::Utc::now().timestamp_millis();
        let fresh = |entry: &Value| entry["time"].as_i64().is_some_and(|time| (0..FRESH_MS).contains(&now.saturating_sub(time)));
        let mut due = vec![];
        for name in chosen.iter().filter(|name| force || !fresh(&entries[name.as_str()])) {
            due.push((name.clone(), self.connect(ctx, name).await, entries[name].clone()));
        }
        let what = self.what.clone();
        let answers = kit::fan_out(due, 4, |(name, client, old)| {
            let what = what.clone();
            async move {
                let answer = gather(client, &what, &old).await;
                (name, answer)
            }
        });
        let (mut notes, mut fetched) = (vec![], vec![]);
        for (name, answer) in answers.await {
            match answer {
                Ok(entry) => {
                    entries[&name] = entry;
                    fetched.push(name);
                }
                Err(fault) => {
                    let earlier = if entries[&name].is_object() { " You see what was loaded before." } else { "" };
                    notes.push(json!({"server": name, "title": fault.title, "message": format!("{}{earlier}", fault.message), "settings": fault.settings}));
                }
            }
        }
        let failed = |name: &String| notes.iter().any(|note| note["server"] == name.as_str());
        let working: Vec<String> = chosen.iter().filter(|name| !failed(name)).cloned().collect();
        let more = self.what == "vm" && self.complete(ctx, &mut entries, &fetched, &working).await;
        if more || !fetched.is_empty() {
            cache::save(ctx, &self.what, &entries).await;
        }
        let mut rows = vec![];
        for name in &chosen {
            for row in entries[name]["rows"].as_array().into_iter().flatten() {
                let mut row = row.clone();
                row["server"] = json!(name);
                rows.push(row);
            }
        }
        screen["rows"] = json!(rows);
        screen["notes"] = json!(notes);
        Ok(())
    }

    /// Reads one machine again and shows it in its row.
    async fn reread(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (server, id) = (text(data, "server"), text(data, "id"));
        let read = self.connect(ctx, server).await?.machine(id).await?;
        let mut entries = loaded(ctx, "vm").await;
        let names = entries[server]["names"].clone();
        let saved = entries[server]["rows"].as_array_mut().into_iter().flatten().filter(|row| row["id"] == id);
        let shown = screen["rows"].as_array_mut().into_iter().flatten().filter(|row| row["id"] == id && row["server"] == server);
        for row in saved.chain(shown) {
            renew(row, &read, &names);
        }
        cache::save(ctx, "vm", &entries).await;
        Ok(())
    }

    async fn order(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let order = Order::named(text(data, "order")).ok_or("This action is not known.")?;
        let (server, name) = (text(data, "server"), text(data, "name"));
        let (title, meaning, said) = order_texts(order);
        if !kit::confirm(ctx, &format!("{title}: “{}”?", ui::clean_line(name, 120)), &format!("Machine: {name}\nServer: {server}\n\n{meaning}"), title).await? {
            return Ok(After::Stay);
        }
        self.connect(ctx, server).await?.power(text(data, "id"), order).await?;
        // The order went through; when reading the machine fails now, its row stays as it was.
        let _ = self.reread(ctx, data, screen).await;
        kit::said(said, name)
    }

    async fn save_server(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let editing = screen["name"].is_string();
        let name = if editing { text(screen, "name").to_owned() } else { ui::clean_line(kit::given(payload, "name"), 100) };
        let (host, user) = (vcenter::host(kit::given(payload, "server")), kit::given(payload, "username").to_owned());
        // Spaces may belong to a password.
        let mut password = text(&payload["formValues"], "password").to_owned();
        let servers = kit::entries(ctx, STORE, LIST).await?;
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name for this server"));
        } else if name.to_lowercase() == "all" {
            errors.push(("name", "This name is taken by the menu entry for all servers"));
        } else if !editing && servers.iter().any(|row| row["name"] == name.as_str()) {
            errors.push(("name", "Another server already has this name"));
        }
        if host.is_none() {
            errors.push(("server", "Enter a host name or an IP address, without http:// and without a path"));
        }
        if user.is_empty() || user.contains(':') || user.chars().any(char::is_control) {
            errors.push(("username", "Enter the user name, such as administrator@vsphere.local"));
        }
        if password.is_empty() {
            // A saved password is used again only for the server and account it was entered for.
            let same = editing && host.as_deref() == Some(text(screen, "host")) && user == text(screen, "user");
            password = if same { secrets::load(ctx).await?.remove(&name).unwrap_or_default() } else { String::new() };
            if password.is_empty() {
                errors.push(("password", "Enter the password"));
            }
        }
        let errors: Vec<(&str, String)> = errors.into_iter().map(|(field, error)| (field, error.to_owned())).collect();
        let Some(host) = host.filter(|_| errors.is_empty()) else { return Err(kit::invalid(screen, payload, &errors)) };
        let row = json!({"name": name, "host": host, "user": user});
        Client::new(Server { name: name.clone(), host, user, password: password.clone() }, self.checked).list("vm").await?;
        secrets::put(ctx, &name, Some(&password)).await?;
        let key = name.clone();
        let saved = kit::edit(ctx, STORE, LIST, move |rows| {
            match rows.iter_mut().find(|row| row["name"] == key) {
                Some(_) if !editing => return Err("Another server already has this name".into()),
                Some(old) => *old = row,
                None => rows.push(row),
            }
            Ok(())
        });
        saved.await?;
        forget(ctx, &name).await;
        kit::done("Server Saved", name)
    }

    fn server_form(&self, screen: &Value, view: &mut View) -> Page {
        let editing = screen["name"].is_string();
        let submit = view.submit("Save Server", "save", Value::Null);
        let mut fields = vec![];
        if editing {
            fields.push(kit::describe("Name", text(screen, "name")));
        } else {
            fields.push(kit::field("TextField", "name", "Name", screen, json!(""), json!({"placeholder": "Production"})));
        }
        let hint = if editing { "Leave empty to keep the saved password" } else { "Password" };
        fields.extend([
            kit::field("TextField", "server", "Server", screen, json!(text(screen, "host")), json!({"placeholder": "vcenter.example.com"})),
            kit::field("TextField", "username", "Username", screen, json!(text(screen, "user")), json!({"placeholder": "administrator@vsphere.local"})),
            kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"placeholder": hint})),
            kit::describe("", "Saving signs in once to check these entries. The password is kept encrypted on this computer."),
        ]);
        if !self.checked {
            fields.push(kit::describe("Certificate", "The check of certificates is off in the settings. Somebody in between could read the password."));
        }
        Page::new(if editing { "Edit Server" } else { "Add Server" }, kit::form(fields, vec![submit]))
    }

    fn server_actions(&self, screen: &Value, view: &mut View, server: &str) -> Vec<String> {
        let mut ids = vec![view.action("Add Server", "push", json!({"kind": "server"}))];
        if !server.is_empty() {
            // Only with several servers the title has to tell which one is meant.
            let which = if kit::array(&screen["servers"]).len() > 1 { format!(" “{}”", ui::clean_line(server, 40)) } else { String::new() };
            ids.push(view.action(&format!("Edit Server{which}"), "edit", server));
            ids.push(kit::danger(view, &format!("Delete Server{which}"), "delete", server));
        }
        ids
    }

    fn machine_actions(&self, view: &mut View, row: &Value) -> Vec<String> {
        let target = json!({"server": row["server"], "id": row["id"], "name": row["name"]});
        let mut ids = vec![view.action("Refresh", "one", target.clone())];
        kit::key(view, &["cmd"], "r");
        ids.push(view.action("Refresh All", "all", Value::Null));
        kit::key(view, &["cmd", "shift"], "r");
        ids.push(view.action("Open Console", "console", target.clone()));
        kit::key(view, &["cmd"], "o");
        if let Some(ip) = reachable(row) {
            ids.push(view.action("Open Remote Desktop", "rdp", ip.to_string()));
            kit::key(view, &["cmd", "shift"], "o");
        }
        ids.push(kit::copy(view, "Copy Name", text(row, "name"), "Name copied"));
        kit::key(view, &["cmd", "shift"], ".");
        if let Some(ip) = reachable(row).map(|ip| ip.to_string()).or_else(|| ips(row).next().map(str::to_owned)) {
            ids.push(kit::copy(view, "Copy IP Address", &ip, "IP address copied"));
            kit::key(view, &["cmd", "shift"], ",");
        }
        let orders: &[Order] = match text(row, "power") {
            "POWERED_ON" if row["more"]["guest"] == true => &[Order::Restart, Order::ShutDown, Order::Stop, Order::Suspend, Order::Reset],
            "POWERED_ON" => &[Order::Stop, Order::Suspend, Order::Reset],
            "POWERED_OFF" | "SUSPENDED" => &[Order::Start],
            _ => &[],
        };
        for order in orders {
            let mut data = target.clone();
            data["order"] = json!(order.word());
            let title = order_texts(*order).0;
            ids.push(if *order == Order::Start { view.action(title, "power", data) } else { kit::danger(view, title, "power", data) });
        }
        ids
    }

    fn row(&self, screen: &Value, view: &mut View, row: &Value) -> Value {
        let detail = screen["detail"] == true;
        let mut ids = vec![];
        if matches!(self.what.as_str(), "vm" | "datastore") {
            ids.push(view.action(if detail { "Hide Detail" } else { "Show Detail" }, "detail", Value::Null));
            kit::key(view, &["cmd"], "y");
        }
        if self.what == "vm" {
            ids.extend(self.machine_actions(view, row));
        } else {
            ids.push(view.action("Refresh", "all", Value::Null));
            kit::key(view, &["cmd"], "r");
        }
        let server = text(row, "server");
        ids.extend(self.server_actions(screen, view, server));
        let (icon, subtitle) = match self.what.as_str() {
            "vm" => (power(text(row, "power")).1, text(&row["more"], "system").to_owned()),
            "host" => (power(text(row, "power")).1, if text(row, "state") == "CONNECTED" { String::new() } else { kit::title_case(text(row, "state")) }),
            "network" => (kit::icon("raycast-globe", "blue"), String::new()),
            _ => (kit::icon("▤", "blue"), if detail { String::new() } else { format!("{} free of {}", size(number(&row["free"])), size(number(&row["capacity"]))) }),
        };
        let accessories = if text(screen, "choice").is_empty() { vec![kit::tag(server, "blue")] } else { vec![] };
        let id = format!("{server}/{}", text(row, "id"));
        let mut item = Row { id: &id, title: text(row, "name"), subtitle: &subtitle, icon, accessories, actions: ids }.build();
        if detail {
            let facts = if self.what == "vm" {
                machine_facts(row)
            } else {
                vec![
                    kit::fact("Name", text(row, "name")),
                    kit::fact("Type", text(row, "type")),
                    kit::fact("Capacity", size(number(&row["capacity"]))),
                    kit::fact("Free Space", size(number(&row["free"]))),
                ]
            };
            kit::aside(&mut item, "", facts);
        }
        item
    }
}

/// What was loaded before, by server. Entries of another shape are left out, so rows can be changed.
async fn loaded(ctx: &ExtensionContext, what: &str) -> Value {
    let mut entries = cache::load(ctx, what).await;
    if let Some(entries) = entries.as_object_mut() {
        entries.retain(|_, entry| entry["rows"].as_array().is_some_and(|rows| rows.iter().all(Value::is_object)));
    }
    entries
}

/// Drops what was loaded from a server.
async fn forget(ctx: &ExtensionContext, server: &str) {
    for kind in KINDS {
        let mut entries = cache::load(ctx, kind).await;
        if entries.as_object_mut().is_some_and(|entries| entries.remove(server).is_some()) {
            cache::save(ctx, kind, &entries).await;
        }
    }
}

/// Starts a remote desktop session. Only the address is handed over; the program asks for the rest.
#[cfg(windows)]
async fn remote_desktop(ctx: &ExtensionContext, ip: Ipv4Addr) -> Result<(), String> {
    let argument = format!("/v:{ip}");
    if cfg!(feature = "fixture-network") {
        // Tests only write down what would start.
        return std::fs::write(ctx.paths.data_dir.join("started.txt"), argument).map_err(|error| error.to_string());
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let program = std::path::Path::new(&root).join("System32").join("mstsc.exe");
    if !program.is_file() {
        return Err("Remote Desktop Connection is not installed on this computer.".into());
    }
    let start = move || crate::detached::start(&program, &argument).map_err(|reason| format!("Remote Desktop Connection could not start: {reason}"));
    tokio::task::spawn_blocking(start).await.map_err(|error| error.to_string())?
}

#[cfg(not(windows))]
async fn remote_desktop(ctx: &ExtensionContext, ip: Ipv4Addr) -> Result<(), String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let list = apps["apps"].as_array().or(apps.as_array()).cloned().unwrap_or_default();
    let has = |bundle: &str| list.iter().any(|app| text(app, "bundleId") == bundle);
    let target = if has("com.2X.Client.Mac") {
        format!("tuxclient://?Command=LaunchApp&ConnType=2&Server={ip}")
    } else if has("com.microsoft.rdc.macos") {
        format!("rdp://full%20address=s%3A{ip}")
    } else {
        return Err("Install the Windows App or the Parallels Client to open a remote desktop.".into());
    };
    kit::open_app(ctx, &target, "The remote desktop app did not open").await
}

impl App for VCenter {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("list", json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "list" { self.inventory(ctx, screen).await } else { Ok(()) }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "server" {
            return self.server_form(screen, view);
        }
        let (title, one) = match self.what.as_str() {
            "vm" => ("Virtual Machines", "virtual machine"),
            "host" => ("Hosts", "host"),
            "network" => ("Networks", "network"),
            _ => ("Datastores", "datastore"),
        };
        let servers = kit::array(&screen["servers"]);
        let hint = format!("Search {}s", one);
        if servers.is_empty() {
            let ids = self.server_actions(screen, view, "");
            let empty = ui::empty("List.EmptyView", "No Server Yet", "Add a vCenter server to see what runs on it.", &ids);
            return Page::new(title, kit::searchable(&hint, false, vec![empty]));
        }
        let all = kit::array(&screen["rows"]);
        let (found, hidden) = kit::window(screen, all.iter(), |row| words(row));
        let mut sections = vec![];
        let problems: Vec<Value> = kit::array(&screen["notes"]).iter().map(|note| {
            let server = text(note, "server");
            let mut ids = vec![view.action("Try Again", "all", Value::Null)];
            if note["settings"] == true {
                ids.push(view.action("Open Settings", "settings", Value::Null));
            }
            ids.extend(self.server_actions(screen, view, server));
            let title = format!("{}: {server}", text(note, "title"));
            Row { id: &format!("problem/{server}"), title: &title, subtitle: text(note, "message"), icon: kit::icon("raycast-warning", "#d29922"), actions: ids, ..Row::default() }.build()
        }).collect();
        let troubled = !problems.is_empty();
        if troubled {
            sections.push(ui::section("Problems", problems));
        }
        let rows: Vec<Value> = found.into_iter().map(|row| self.row(screen, view, row)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(&kit::plural(all.len(), one), rows));
        } else if !troubled {
            let mut ids = vec![view.action("Refresh", "all", Value::Null)];
            ids.extend(self.server_actions(screen, view, text(screen, "choice")));
            sections.push(kit::nothing(screen, &format!("No {title}"), "The server has none, or this account may not see them.", &ids));
        }
        let mut root = kit::searchable(&hint, hidden, sections);
        root["props"]["isShowingDetail"] = json!(screen["detail"] == true);
        if servers.len() > 1 {
            let names = std::iter::once(("", "All Servers")).chain(servers.iter().filter_map(|name| Some((name.as_str()?, name.as_str()?))));
            root["props"]["searchBarAccessory"] = view.dropdown("Server", text(screen, "choice"), "server", names);
        }
        Page::new(title, root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "detail" => screen["detail"] = json!(screen["detail"] != true),
            "server" => {
                screen["choice"] = json!(kit::given(payload, "value"));
                let mut menu = cache::load(ctx, "menu").await;
                menu[&self.what] = screen["choice"].clone();
                cache::save(ctx, "menu", &menu).await;
                return Ok(After::Reload);
            }
            "all" => {
                screen["force"] = json!(true);
                return Ok(After::Reload);
            }
            "one" => {
                self.reread(ctx, &data, screen).await?;
                return kit::said("Refreshed", text(&data, "name"));
            }
            "console" => {
                let target = self.connect(ctx, text(&data, "server")).await?.console(text(&data, "id")).await;
                kit::open_app(ctx, &target, "The console did not open. Install VMware Remote Console and try again.").await?;
                return Ok(After::Stay);
            }
            "rdp" => {
                let ip = data.as_str().and_then(|ip| ip.parse().ok()).ok_or("This machine has no usable address.")?;
                remote_desktop(ctx, ip).await.map_err(|error| Fault::titled("Remote Desktop Not Opened", error))?;
                return Ok(After::Stay);
            }
            "power" => return self.order(ctx, &data, screen).await,
            "save" => return self.save_server(ctx, payload, screen).await,
            "edit" => {
                let servers = kit::entries(ctx, STORE, LIST).await?;
                let row = servers.iter().find(|row| row["name"] == data).ok_or("This server is no longer in your list.")?;
                return Ok(After::Push(json!({"kind": "server", "name": row["name"], "host": row["host"], "user": row["user"]})));
            }
            _ => {
                let name = data.as_str().unwrap_or_default().to_owned();
                if !kit::confirm(ctx, &format!("Delete the Server “{name}”?"), "This removes the server and its password from Tezbar. Nothing changes on the server itself.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let gone = name.clone();
                kit::edit(ctx, STORE, LIST, move |rows| {
                    rows.retain(|row| row["name"] != gone);
                    Ok(())
                }).await?;
                forget(ctx, &name).await;
                secrets::put(ctx, &name, None).await.map_err(|error| Fault::titled("Password Not Deleted", error))?;
                return kit::changed("Server Deleted", name);
            }
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = VCenter { what: command.into(), checked: payload["preferences"]["certificate"] != false };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_become_names() {
        let expected = [
            ("UBUNTU_64", "Ubuntu (64-bit)"), ("WINDOWS_9_64", "Windows 10 (64-bit)"), ("WINDOWS_2019SRV_64", "Windows Server 2019 (64-bit)"),
            ("WINDOWS_2019SRVNEXT_64", "Windows Server 2022 (64-bit)"), ("RHEL_8_64", "RHEL 8 (64-bit)"), ("CENTOS", "CentOS"), ("OTHER", "Other"), ("", ""),
        ];
        for (raw, name) in expected {
            assert_eq!(system_name(raw), name);
        }
        assert_eq!((size(0), size(999), size(1500), size(2_000_000_000_000)), ("0 B".into(), "999 B".into(), "1.50 KB".into(), "2.00 TB".into()));
        assert_eq!((number(&json!("12")), number(&json!(-1)), number(&json!(null))), (12, 0, 0));
    }

    #[test]
    fn details_join_the_four_answers() {
        let read = [
            json!({"guest_OS": "UBUNTU_64", "cpu": {"count": 4}, "memory": {"size_MiB": 1536},
                "disks": {"2001": {"label": "Hard disk 2", "capacity": 5}, "2000": {"label": "Hard disk 1", "capacity": "10"}},
                "nics": {"4000": {"label": "NIC 1", "mac_address": "00:AA", "backing": {"network": "n-1"}}, "4001": {"label": "NIC 2", "mac_address": "", "backing": {"network": "gone", "network_name": "old"}}},
                "cdroms": {"1": {"label": "CD", "backing": {"iso_file": "a.iso"}}, "2": {"label": "CD 2", "backing": {}}}}),
            json!([{"mac_address": "00:aa", "ip": {"ip_addresses": [{"ip_address": "fe80::1"}, {"ip_address": "169.254.1.1"}, {"ip_address": "10.0.0.7"}]}}, {"mac_address": ""}]),
            json!({"disks": {"2000": "p-1"}}),
            json!({"disks": {"2000": {"status": "COMPLIANT"}}}),
        ];
        let mut row = json!({"name": "db", "power": "POWERED_ON", "more": null});
        renew(&mut row, &read, &json!({"networks": {"n-1": "LAN"}, "policies": {"p-1": "Gold"}}));
        let more = &row["more"];
        assert_eq!(more["disks"][0], json!({"label": "Hard disk 1", "capacity": 10, "policy": "Gold", "compliance": "COMPLIANT"}));
        assert_eq!((&more["nics"][0]["network"], &more["nics"][1]), (&json!("LAN"), &json!({"label": "NIC 2", "network": "old", "ips": []})));
        assert_eq!((more["discs"].as_array().unwrap().len(), &more["guest"]), (1, &json!(true)));
        assert_eq!(reachable(&row).unwrap().to_string(), "10.0.0.7");
        assert!(words(&row).contains("Ubuntu") && words(&row).contains("fe80::1"));
        // An answer without anything usable must not break the row.
        renew(&mut row, &[json!(null), json!(null), json!([1]), json!("x")], &json!(null));
        assert_eq!((text(&row, "name"), reachable(&row), &row["more"]["guest"]), ("db", None, &json!(false)));
        assert!(!machine_facts(&row).is_empty());
    }

    #[test]
    fn entries_need_an_id() {
        assert!(summary("host", &json!({"name": "a"})).is_none() && summary("vm", &json!(3)).is_none());
        assert_eq!(summary("datastore", &json!({"datastore": "d-1", "name": "Диск\n1", "free_space": 5})).unwrap()["name"], "Диск 1");
    }
}
