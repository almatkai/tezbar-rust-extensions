//! A Compose file to `docker` commands.
use super::shell::{self, quote};
use crate::tree::{self, Val};

/// Keys with one value and the option for it.
const VALUES: &[(&str, &str)] = &[
    ("cgroup", "cgroupns"),
    ("cgroup_parent", "cgroup-parent"),
    ("cpu_count", "cpu-count"),
    ("cpu_percent", "cpu-percent"),
    ("cpu_period", "cpu-period"),
    ("cpu_quota", "cpu-quota"),
    ("cpu_rt_period", "cpu-rt-period"),
    ("cpu_rt_runtime", "cpu-rt-runtime"),
    ("cpu_shares", "cpu-shares"),
    ("cpus", "cpus"),
    ("cpuset", "cpuset-cpus"),
    ("domainname", "domainname"),
    ("hostname", "hostname"),
    ("ipc", "ipc"),
    ("isolation", "isolation"),
    ("mac_address", "mac-address"),
    ("mem_limit", "memory"),
    ("mem_reservation", "memory-reservation"),
    ("mem_swappiness", "memory-swappiness"),
    ("memswap_limit", "memory-swap"),
    ("oom_score_adj", "oom-score-adj"),
    ("pid", "pid"),
    ("pids_limit", "pids-limit"),
    ("platform", "platform"),
    ("runtime", "runtime"),
    ("shm_size", "shm-size"),
    ("stop_signal", "stop-signal"),
    ("user", "user"),
    ("userns_mode", "userns"),
    ("uts", "uts"),
    ("volume_driver", "volume-driver"),
    ("working_dir", "workdir"),
];

/// Keys with a list, or with a map that is written as `key=value`.
const LISTS: &[(&str, &str)] = &[
    ("annotations", "annotation"),
    ("cap_add", "cap-add"),
    ("cap_drop", "cap-drop"),
    ("device_cgroup_rules", "device-cgroup-rule"),
    ("devices", "device"),
    ("dns", "dns"),
    ("dns_opt", "dns-option"),
    ("dns_search", "dns-search"),
    ("environment", "env"),
    ("expose", "expose"),
    ("group_add", "group-add"),
    ("label_file", "label-file"),
    ("labels", "label"),
    ("links", "link"),
    ("security_opt", "security-opt"),
    ("storage_opt", "storage-opt"),
    ("sysctls", "sysctl"),
    ("tmpfs", "tmpfs"),
];

const SWITCHES: &[(&str, &str)] = &[
    ("init", "init"),
    ("oom_kill_disable", "oom-kill-disable"),
    ("privileged", "privileged"),
    ("read_only", "read-only"),
    ("stdin_open", "interactive"),
    ("tty", "tty"),
];

fn text(value: &Val) -> Option<String> {
    match value {
        Val::Str(text) | Val::Num(text) => Some(text.clone()),
        Val::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn field(value: &Val, key: &str) -> Option<String> {
    value.get(key).and_then(text)
}

fn rows(value: &Val) -> &[(String, Val)] {
    match value {
        Val::Map(rows) => rows,
        _ => &[],
    }
}

/// The entries of a list, a map or a single value. A map entry without a value is its key.
fn entries(value: &Val) -> Vec<String> {
    match value {
        Val::List(list) => list.iter().filter_map(text).collect(),
        Val::Map(rows) => rows.iter().map(|(key, value)| text(value).map_or_else(|| key.clone(), |value| format!("{key}={value}"))).collect(),
        value => text(value).into_iter().collect(),
    }
}

/// Words of a program and its arguments, written as a list or as one line.
fn program(value: &Val) -> Result<Vec<String>, String> {
    match value {
        Val::Str(line) => shell::words(line),
        value => Ok(entries(value)),
    }
}

/// `1m30s` as 90. Docker counts this timeout in whole seconds.
fn seconds(duration: &str) -> Option<u64> {
    let (mut total, mut rest) = (0.0, duration);
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let amount: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let letters = rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len());
        total += amount * match &rest[..letters] {
            "" | "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            "ms" => 0.001,
            "us" => 0.000_001,
            _ => return None,
        };
        rest = &rest[letters..];
    }
    (total.is_finite() && total < 1e9).then_some(total.ceil() as u64)
}

/// Relative host paths depend on the Compose file's folder; `docker run` gets the current one.
fn host_path(path: &str) -> String {
    match path {
        "." => "${PWD}".into(),
        "~" => "${HOME}".into(),
        path => match (path.strip_prefix("./"), path.strip_prefix("~/")) {
            (Some(rest), _) => format!("${{PWD}}/{rest}"),
            (_, Some(rest)) => format!("${{HOME}}/{rest}"),
            _ if path.starts_with("../") || path == ".." => format!("${{PWD}}/{path}"),
            _ => path.to_owned(),
        },
    }
}

/// The name that Docker uses for a network or volume of the file.
fn real_name(file: &Val, group: &str, key: &str) -> String {
    let entry = file.get(group).and_then(|group| group.get(key));
    let external = entry.and_then(|entry| entry.get("external")).and_then(|external| field(external, "name"));
    entry.and_then(|entry| field(entry, "name")).or(external).unwrap_or_else(|| key.to_owned())
}

struct Call<'a> {
    file: &'a Val,
    name: String,
    options: Vec<String>,
    /// Commands after `docker run`.
    after: Vec<String>,
    notes: Vec<String>,
}

impl Call<'_> {
    fn add(&mut self, option: &str, value: &str) {
        self.options.push(format!("--{option} {}", quote(value)));
    }

    fn note(&mut self, key: &str) {
        self.notes.push(format!("{}: {key}", self.name));
    }

    fn key(&mut self, key: &str, value: &Val) {
        if let Some((_, option)) = VALUES.iter().find(|(known, _)| *known == key) {
            return match text(value) {
                Some(value) => self.add(option, &value),
                None => self.note(key),
            };
        }
        if let Some((_, option)) = LISTS.iter().find(|(known, _)| *known == key) {
            let (list, whole) = (entries(value), value.len());
            if value.is_container() && list.len() < whole {
                self.note(&format!("{key} (some entries)"));
            }
            return list.iter().for_each(|entry| self.add(option, entry));
        }
        if let Some((_, option)) = SWITCHES.iter().find(|(known, _)| *known == key) {
            if *value == Val::Bool(true) {
                self.options.push(format!("--{option}"));
            }
            return;
        }
        match key {
            // `convert` handles these.
            "image" | "container_name" | "build" | "command" | "entrypoint" | "depends_on" => {}
            "env_file" => {
                let list = if let Val::List(list) = value { list.as_slice() } else { std::slice::from_ref(value) };
                for entry in list {
                    match text(entry).or_else(|| field(entry, "path")) {
                        Some(path) => self.add("env-file", &path),
                        None => self.note(key),
                    }
                }
            }
            "extra_hosts" => {
                let pair = |(host, ip): &(String, Val)| entries(ip).iter().map(|ip| format!("{host}:{ip}")).collect::<Vec<_>>();
                let list = if let Val::Map(rows) = value { rows.iter().flat_map(pair).collect() } else { entries(value) };
                list.iter().for_each(|entry| self.add("add-host", &entry.replacen('=', ":", 1)));
            }
            "volumes_from" => {
                for entry in entries(value) {
                    let source = entry.strip_prefix("container:").unwrap_or(&entry);
                    let (source, mode) = source.split_once(':').map_or((source, None), |(source, mode)| (source, Some(mode)));
                    let source = container_name(self.file, source);
                    self.add("volumes-from", &mode.map_or_else(|| source.clone(), |mode| format!("{source}:{mode}")));
                }
            }
            "network_mode" => {
                let mode = text(value).unwrap_or_default();
                let mode = mode.strip_prefix("service:").map(|name| format!("container:{}", container_name(self.file, name))).unwrap_or(mode);
                self.add("network", &mode);
            }
            "restart" => {
                if let Some(policy) = text(value).filter(|policy| policy != "no" && policy != "false") {
                    self.add("restart", &policy);
                }
            }
            "pull_policy" => match text(value).as_deref() {
                Some(policy @ ("always" | "missing" | "never")) => self.add("pull", policy),
                Some("if_not_present") => self.add("pull", "missing"),
                _ => self.note(key),
            },
            "stop_grace_period" => match text(value).as_deref().and_then(seconds) {
                Some(seconds) => self.add("stop-timeout", &seconds.to_string()),
                None => self.note(key),
            },
            "ulimits" => {
                for (name, limit) in rows(value) {
                    match (text(limit), field(limit, "soft"), field(limit, "hard")) {
                        (Some(limit), ..) => self.add("ulimit", &format!("{name}={limit}")),
                        (_, Some(soft), Some(hard)) => self.add("ulimit", &format!("{name}={soft}:{hard}")),
                        _ => self.note(&format!("ulimits.{name}")),
                    }
                }
            }
            "blkio_config" => self.blkio(value),
            "logging" => {
                if let Some(driver) = field(value, "driver") {
                    self.add("log-driver", &driver);
                }
                value.get("options").map(entries).unwrap_or_default().iter().for_each(|entry| self.add("log-opt", entry));
            }
            "healthcheck" => self.health(value),
            "deploy" => self.deploy(value),
            "ports" => self.ports(value),
            "volumes" => self.volumes(value),
            "networks" => self.networks(value),
            key if key.starts_with("x-") => {}
            _ => self.note(key),
        }
    }

    fn blkio(&mut self, value: &Val) {
        for (key, value) in rows(value) {
            let option = if key == "weight_device" { "blkio-weight-device".to_owned() } else { key.replace('_', "-") };
            match value {
                Val::List(list) => {
                    for row in list {
                        let rate = field(row, "rate").or_else(|| field(row, "weight")).unwrap_or_default();
                        self.add(&option, &format!("{}:{rate}", field(row, "path").unwrap_or_default()));
                    }
                }
                value => self.add("blkio-weight", &text(value).unwrap_or_default()),
            }
        }
    }

    fn health(&mut self, value: &Val) {
        if value.get("disable") == Some(&Val::Bool(true)) {
            return self.options.push("--no-healthcheck".into());
        }
        for (key, value) in rows(value) {
            match (key.as_str(), value) {
                ("test", Val::List(_)) => {
                    let words = entries(value);
                    match words.split_first() {
                        Some((kind, _)) if kind == "NONE" => self.options.push("--no-healthcheck".into()),
                        Some((kind, rest)) if kind == "CMD-SHELL" => self.add("health-cmd", &rest.join(" ")),
                        // This option always runs a shell, so the words need quotes inside it.
                        Some((_, rest)) => {
                            let line: Vec<String> = rest.iter().map(|word| quote(word).replace("\\$", "\\$$")).collect();
                            self.add("health-cmd", &line.join(" "));
                        }
                        None => {}
                    }
                }
                ("test", value) => self.add("health-cmd", &text(value).unwrap_or_default()),
                ("interval" | "timeout" | "retries" | "start_period" | "start_interval", value) => {
                    self.add(&format!("health-{}", key.replace('_', "-")), &text(value).unwrap_or_default());
                }
                _ => {}
            }
        }
    }

    fn deploy(&mut self, value: &Val) {
        for (key, value) in rows(value) {
            match (key.as_str(), text(value).as_deref()) {
                ("resources", _) => self.resources(value),
                ("mode", Some("replicated")) | ("replicas", Some("1")) => {}
                ("restart_policy", _) => {
                    let times = field(value, "max_attempts").map(|times| format!(":{times}")).unwrap_or_default();
                    match field(value, "condition").as_deref() {
                        Some("on-failure") => self.add("restart", &format!("on-failure{times}")),
                        Some("none") => {}
                        _ => self.add("restart", "always"),
                    }
                }
                _ => self.note(&format!("deploy.{key}")),
            }
        }
    }

    fn resources(&mut self, value: &Val) {
        for (group, limits) in rows(value) {
            for (key, value) in rows(limits) {
                let option = match (group.as_str(), key.as_str()) {
                    ("limits", "cpus") => "cpus",
                    ("limits", "memory") => "memory",
                    ("limits", "pids") => "pids-limit",
                    ("reservations", "memory") => "memory-reservation",
                    ("reservations", "devices") => {
                        self.devices(value);
                        continue;
                    }
                    _ => {
                        self.note(&format!("deploy.resources.{group}.{key}"));
                        continue;
                    }
                };
                self.add(option, &text(value).unwrap_or_default());
            }
        }
    }

    fn devices(&mut self, value: &Val) {
        let Val::List(list) = value else { return self.note("deploy.resources.reservations.devices") };
        for device in list {
            let capabilities = device.get("capabilities").map(entries).unwrap_or_default();
            if !capabilities.iter().any(|name| name == "gpu") {
                self.note("deploy.resources.reservations.devices");
                continue;
            }
            let ids = device.get("device_ids").map(entries).unwrap_or_default();
            match ids.as_slice() {
                [] => self.add("gpus", &field(device, "count").unwrap_or_else(|| "all".into())),
                // Docker reads this as CSV, so several ids need quotes that reach it.
                [_, _, ..] => self.options.push(format!("--gpus '\"device={}\"'", ids.join(","))),
                [id] => self.add("gpus", &format!("device={id}")),
            }
        }
    }

    fn ports(&mut self, value: &Val) {
        let Val::List(list) = value else { return self.note("ports") };
        for port in list {
            if let Some(port) = text(port) {
                self.add("publish", &port);
                continue;
            }
            let Some(target) = field(port, "target") else {
                self.note("ports");
                continue;
            };
            let part = |key: &str| field(port, key).map(|text| format!("{text}:"));
            let (ip, published) = (part("host_ip"), part("published"));
            let published = published.or(ip.is_some().then(|| ":".into())).unwrap_or_default();
            let protocol = field(port, "protocol").filter(|name| name != "tcp").map(|name| format!("/{name}")).unwrap_or_default();
            self.add("publish", &format!("{}{published}{target}{protocol}", ip.unwrap_or_default()));
        }
    }

    fn volumes(&mut self, value: &Val) {
        let Val::List(list) = value else { return self.note("volumes") };
        for volume in list {
            if let Some(volume) = text(volume) {
                let known = |name: &str| self.file.get("volumes").is_some_and(|volumes| volumes.get(name).is_some());
                let volume = match volume.split_once(':') {
                    Some((source, rest)) if known(source) => format!("{}:{rest}", real_name(self.file, "volumes", source)),
                    Some((source, rest)) => format!("{}:{rest}", host_path(source)),
                    None => volume,
                };
                self.add("volume", &volume);
                continue;
            }
            let kind = field(volume, "type").unwrap_or_else(|| "volume".into());
            let mut parts = vec![format!("type={kind}")];
            if let Some(source) = field(volume, "source") {
                let source = if kind == "volume" { real_name(self.file, "volumes", &source) } else { host_path(&source) };
                parts.push(format!("source={source}"));
            }
            parts.extend(field(volume, "target").map(|target| format!("target={target}")));
            if volume.get("read_only") == Some(&Val::Bool(true)) {
                parts.push("readonly".into());
            }
            for (group, key, option) in [
                ("bind", "propagation", "bind-propagation"),
                ("volume", "nocopy", "volume-nocopy"),
                ("volume", "subpath", "volume-subpath"),
                ("tmpfs", "size", "tmpfs-size"),
            ] {
                parts.extend(volume.get(group).and_then(|group| field(group, key)).map(|value| format!("{option}={value}")));
            }
            let mode = volume.get("tmpfs").and_then(|tmpfs| field(tmpfs, "mode")).and_then(|mode| mode.parse::<u32>().ok());
            parts.extend(mode.map(|mode| format!("tmpfs-mode={mode:o}")));
            self.add("mount", &parts.join(","));
        }
    }

    /// `docker run` joins the first network; `docker network connect` adds the others.
    fn networks(&mut self, value: &Val) {
        let list: Vec<(String, Val)> = match value {
            Val::Map(rows) => rows.clone(),
            value => entries(value).into_iter().map(|name| (name, Val::Null)).collect(),
        };
        for (at, (key, extra)) in list.iter().enumerate() {
            let name = quote(&real_name(self.file, "networks", key));
            let mut options = vec![];
            for (key, first, other) in [
                ("aliases", "network-alias", "alias"),
                ("ipv4_address", "ip", "ip"),
                ("ipv6_address", "ip6", "ip6"),
                ("link_local_ips", "link-local-ip", "link-local-ip"),
            ] {
                let option = if at == 0 { first } else { other };
                options.extend(extra.get(key).map(entries).unwrap_or_default().iter().map(|value| format!("--{option} {}", quote(value))));
            }
            if at == 0 {
                self.options.push(format!("--network {name}"));
                self.options.extend(options);
            } else {
                options.extend([name, quote(&self.name)]);
                self.after.push(format!("docker network connect {}", options.join(" ")));
            }
        }
    }
}

fn services(file: &Val) -> &[(String, Val)] {
    file.get("services").map(rows).unwrap_or(rows(file))
}

fn container_name(file: &Val, service: &str) -> String {
    let entry = services(file).iter().find(|(name, _)| name == service);
    entry.and_then(|(_, body)| field(body, "container_name")).unwrap_or_else(|| service.to_owned())
}

/// The services in an order in which each one comes after those it needs.
fn ordered(file: &Val) -> Vec<&(String, Val)> {
    let (mut waiting, mut done): (Vec<_>, Vec<&(String, Val)>) = (services(file).iter().collect(), vec![]);
    let needs = |body: &Val| -> Vec<String> {
        let names = |key: &str| match body.get(key) {
            Some(Val::Map(rows)) => rows.iter().map(|(name, _)| name.clone()).collect(),
            Some(value) => entries(value),
            None => vec![],
        };
        let mode = field(body, "network_mode").and_then(|mode| mode.strip_prefix("service:").map(str::to_owned));
        let all = [names("depends_on"), names("links"), names("volumes_from"), mode.into_iter().collect()].concat();
        all.iter().map(|name| name.split(':').next().unwrap_or_default().to_owned()).collect()
    };
    while !waiting.is_empty() {
        let ready = |(name, body): &&(String, Val)| {
            needs(body).iter().all(|need| need == name || !waiting.iter().any(|(other, _)| other == need))
        };
        // Services that need each other keep their order in the file.
        let next = waiting.iter().position(ready).unwrap_or(0);
        done.push(waiting.remove(next));
    }
    done
}

/// Commands for the networks and volumes that Compose would create.
fn prepare(file: &Val, commands: &mut Vec<String>, notes: &mut Vec<String>) {
    for (group, kind) in [("networks", "network"), ("volumes", "volume")] {
        for (key, entry) in file.get(group).map(rows).unwrap_or_default() {
            if entry.get("external").is_some_and(|external| *external != Val::Bool(false)) || (kind == "network" && key == "default") {
                continue;
            }
            let mut words = vec![format!("docker {kind} create")];
            let option = |name: &str, value: &str| format!("--{name} {}", quote(value));
            for (setting, value) in rows(entry) {
                match (setting.as_str(), kind) {
                    ("name" | "external", _) => {}
                    ("driver", _) => words.push(option("driver", &text(value).unwrap_or_default())),
                    ("driver_opts", _) => words.extend(entries(value).iter().map(|entry| option("opt", entry))),
                    ("labels", _) => words.extend(entries(value).iter().map(|entry| option("label", entry))),
                    ("internal" | "attachable", "network") => words.push(format!("--{setting}={}", *value == Val::Bool(true))),
                    ("enable_ipv6", "network") => words.push(format!("--ipv6={}", *value == Val::Bool(true))),
                    ("ipam", "network") => {
                        let Some(Val::List(pools)) = value.get("config") else { continue };
                        for (key, name) in [("subnet", "subnet"), ("ip_range", "ip-range"), ("gateway", "gateway")] {
                            words.extend(pools.iter().filter_map(|pool| field(pool, key)).map(|value| option(name, &value)));
                        }
                    }
                    _ => notes.push(format!("{group}.{key}: {setting}")),
                }
            }
            // `docker run` creates a plain named volume by itself.
            if kind == "volume" && words.len() == 1 {
                continue;
            }
            words.push(quote(&real_name(file, group, key)));
            commands.push(words.join(" "));
        }
    }
}

fn build(name: &str, value: &Val) -> String {
    let mut words = vec![format!("docker build --tag {}", quote(name))];
    let context = text(value).or_else(|| field(value, "context")).unwrap_or_else(|| ".".into());
    if let Some(file) = field(value, "dockerfile") {
        // Compose looks for it in the context, Docker in the current folder.
        let file = if file.starts_with('/') || context == "." { file } else { format!("{}/{file}", context.trim_end_matches('/')) };
        words.push(format!("--file {}", quote(&file)));
    }
    if let Some(target) = field(value, "target") {
        words.push(format!("--target {}", quote(&target)));
    }
    value.get("args").map(entries).unwrap_or_default().iter().for_each(|entry| words.push(format!("--build-arg {}", quote(entry))));
    words.push(quote(&context));
    words.join(" ")
}

/// The commands, one per line, and what they leave out.
pub fn convert(input: &str) -> Result<(String, Vec<String>), String> {
    let file = tree::yaml(input)?;
    let found = services(&file);
    if found.is_empty() || !found.iter().all(|(_, body)| body.get("image").is_some() || body.get("build").is_some()) {
        return Err(if file.get("services").is_some() {
            "Each service needs an image or a build".into()
        } else {
            "This is not a Compose file: it has no services".into()
        });
    }
    let (mut commands, mut notes) = (vec![], vec![]);
    prepare(&file, &mut commands, &mut notes);
    for (service, body) in ordered(&file) {
        let name = container_name(&file, service);
        let mut call = Call { file: &file, name: name.clone(), options: vec![], after: vec![], notes: vec![] };
        call.add("name", &name);
        for (key, value) in rows(body) {
            if *value != Val::Null {
                call.key(key, value);
            }
        }
        let image = field(body, "image").unwrap_or_else(|| service.to_lowercase());
        if let Some(value) = body.get("build") {
            commands.push(build(&image, value));
        }
        let mut arguments = body.get("command").map(program).transpose()?.unwrap_or_default();
        if let Some(entrypoint) = body.get("entrypoint").filter(|value| **value != Val::Null) {
            let mut words = program(entrypoint)?.into_iter();
            call.add("entrypoint", &words.next().unwrap_or_default());
            arguments = words.chain(arguments).collect();
        }
        let mut words = vec!["docker run --detach".to_owned()];
        words.append(&mut call.options);
        words.push(quote(&image));
        words.extend(arguments.iter().map(|word| quote(word)));
        commands.push(words.join(" "));
        commands.append(&mut call.after);
        notes.append(&mut call.notes);
    }
    if found.len() > 1 && found.iter().any(|(_, body)| body.get("networks").is_none() && body.get("network_mode").is_none()) {
        notes.push("Compose puts services without networks on one shared network. Create one and add --network if they talk to each other.".into());
    }
    notes.truncate(100);
    Ok((commands.join("\n"), notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &str) -> (Vec<String>, Vec<String>) {
        let (text, notes) = convert(input).unwrap();
        (text.lines().map(str::to_owned).collect(), notes)
    }

    #[test]
    fn a_common_file_becomes_one_command_per_service() {
        let input = "name: shop\nservices:\n  web:\n    image: nginx:1.27\n    depends_on: [db]\n    ports: [\"80:80\", {target: 443, published: 8443, protocol: udp}]\n    volumes: [\"./site:/site:ro\", \"data:/data\"]\n    environment:\n      A: 1\n      B: \"x $${Y} ${HOME}\"\n      C:\n    command: nginx -g 'daemon off;'\n    restart: \"no\"\n  db:\n    container_name: pg\n    image: postgres\n    restart: always\n    stop_grace_period: 1m30s\nvolumes:\n  data:\n    name: shop_data\n";
        let (lines, notes) = run(input);
        assert_eq!(
            lines,
            [
                "docker run --detach --name pg --restart always --stop-timeout 90 postgres",
                "docker run --detach --name web --publish 80:80 --publish 8443:443/udp --volume \"${PWD}/site:/site:ro\" --volume shop_data:/data --env A=1 --env \"B=x \\${Y} ${HOME}\" --env C nginx:1.27 nginx -g \"daemon off;\"",
            ]
        );
        assert_eq!(notes.len(), 1, "{notes:?}");
    }

    #[test]
    fn structured_keys_become_options() {
        let input = "services:\n  a:\n    build: {context: ./app, dockerfile: Dev, args: {V: 1}}\n    entrypoint: [\"sh\", \"-c\"]\n    command: [\"echo hi\"]\n    healthcheck: {test: [\"CMD\", \"curl\", \"a b\"], retries: 3}\n    ulimits: {nofile: {soft: 1, hard: 2}, nproc: 5}\n    logging: {driver: none, options: {max-size: 1m}}\n    deploy: {replicas: 2, resources: {limits: {cpus: '0.5', memory: 1G}, reservations: {devices: [{capabilities: [gpu], device_ids: ['0', '2']}]}}}\n    networks:\n      front: {aliases: [x], ipv4_address: 10.0.0.2}\n      back:\n    privileged: true\n    tty: false\n    secrets: [s]\n    volumes: [{type: tmpfs, target: /t, tmpfs: {mode: 1023}}, {type: bind, source: ., target: /b, read_only: true}]\nnetworks:\n  front: {driver: bridge, internal: true, ipam: {config: [{subnet: 10.0.0.0/24}]}}\n  back: {external: true, name: old}\n";
        let (lines, notes) = run(input);
        assert_eq!(lines[0], "docker network create --driver bridge --internal=true --subnet 10.0.0.0/24 front");
        assert_eq!(lines[1], "docker build --tag a --file ./app/Dev --build-arg V=1 ./app");
        assert_eq!(lines[2], "docker run --detach --name a --health-cmd 'curl \"a b\"' --health-retries 3 --ulimit nofile=1:2 --ulimit nproc=5 --log-driver none --log-opt max-size=1m --cpus 0.5 --memory 1G --gpus '\"device=0,2\"' --network front --network-alias x --ip 10.0.0.2 --privileged --mount type=tmpfs,target=/t,tmpfs-mode=1777 --mount \"type=bind,source=${PWD},target=/b,readonly\" --entrypoint sh a -c \"echo hi\"");
        assert_eq!(lines[3], "docker network connect old a");
        assert_eq!(notes, ["a: deploy.replicas", "a: secrets"]);
    }

    #[test]
    fn a_command_survives_both_ways() {
        let command = "docker run --detach --name web --publish 80:80 --env \"A=\\$5 ${HOME} it's\" --volume db:/data --memory 1g --cap-add NET_ADMIN --restart always --label a.b=c --network-alias w --shm-size 64m nginx:1 nginx -g \"daemon off;\"";
        let command = command.replace("--network-alias w", "--network front --network-alias w");
        let (back, notes) = convert(&super::super::to_compose::convert(&command).unwrap()).unwrap();
        let mut words = [shell::words(&command).unwrap(), shell::words(&back).unwrap()];
        words.iter_mut().for_each(|words| words.sort());
        assert_eq!((&words[0], notes.len()), (&words[1], 0), "{back}");
    }

    #[test]
    fn old_files_cycles_and_wrong_input_are_handled() {
        assert_eq!(run("web:\n  image: x\n  links: [db]\ndb:\n  image: y\n").0[0], "docker run --detach --name db y");
        assert_eq!(run("services:\n  a: {image: x, depends_on: [b]}\n  b: {image: y, depends_on: [a]}").0.len(), 2);
        assert_eq!(run("services: {имя: {image: \"x y\"}}").0, ["docker run --detach --name имя \"x y\""]);
        for bad in ["", "hello", "services:", "services: {a: {ports: [1]}}", "services: {a: 5}", "a: 1", "[1]", "services: {a: {image: x, command: \"'\"}}", "a: [", "👋"] {
            assert!(convert(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn durations_are_whole_seconds() {
        let cases = [("10s", Some(10)), ("1m30s", Some(90)), ("1h", Some(3600)), ("1500ms", Some(2)), ("5", Some(5)), ("x", None), ("5q", None), ("1é", None)];
        for (text, wanted) in cases {
            assert_eq!(seconds(text), wanted, "{text}");
        }
    }
}
