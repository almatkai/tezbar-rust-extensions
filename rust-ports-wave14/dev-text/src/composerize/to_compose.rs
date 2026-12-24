//! `docker run`, `docker create` and `docker service create` to a Compose file.
use super::shell;
use crate::tree::{self, Val};
use tezbar_port_kit::ui;

/// Options without a value, with their Compose key if they have one.
const SWITCHES: &[(&str, &str)] = &[
    ("detach", ""),
    ("rm", ""),
    ("sig-proxy", ""),
    ("quiet", ""),
    ("interactive", "stdin_open"),
    ("tty", "tty"),
    ("init", "init"),
    ("privileged", "privileged"),
    ("read-only", "read_only"),
    ("oom-kill-disable", "oom_kill_disable"),
    ("no-healthcheck", "healthcheck.disable"),
    ("publish-all", "?"),
    ("disable-content-trust", "?"),
    ("use-api-socket", "?"),
    ("with-registry-auth", "?"),
    ("no-resolve-image", "?"),
];

/// Options whose value goes to one key: `=` as text, `#` as a number, `+` into a list and `:` into a map.
/// `?` marks options that Compose does not have.
const VALUES: &[(&str, &str, char)] = &[
    ("add-host", "extra_hosts", '+'),
    ("host", "extra_hosts", '+'),
    ("annotation", "annotations", '+'),
    ("attach", "", '?'),
    ("blkio-weight", "blkio_config.weight", '#'),
    ("cap-add", "cap_add", '+'),
    ("cap-drop", "cap_drop", '+'),
    ("cgroup-parent", "cgroup_parent", '='),
    ("cgroupns", "cgroup", '='),
    ("cidfile", "", '?'),
    ("config", "", '?'),
    ("constraint", "deploy.placement.constraints", '+'),
    ("cpu-count", "cpu_count", '#'),
    ("cpu-percent", "cpu_percent", '#'),
    ("cpu-period", "cpu_period", '#'),
    ("cpu-quota", "cpu_quota", '#'),
    ("cpu-rt-period", "cpu_rt_period", '#'),
    ("cpu-rt-runtime", "cpu_rt_runtime", '#'),
    ("cpu-shares", "cpu_shares", '#'),
    ("cpus", "deploy.resources.limits.cpus", '='),
    ("cpuset-cpus", "cpuset", '='),
    ("cpuset-mems", "", '?'),
    ("detach-keys", "", '?'),
    ("device", "devices", '+'),
    ("device-cgroup-rule", "device_cgroup_rules", '+'),
    ("dns", "dns", '+'),
    ("dns-opt", "dns_opt", '+'),
    ("dns-option", "dns_opt", '+'),
    ("dns-search", "dns_search", '+'),
    ("domainname", "domainname", '='),
    ("endpoint-mode", "deploy.endpoint_mode", '='),
    ("env", "environment", '+'),
    ("env-file", "env_file", '+'),
    ("expose", "expose", '+'),
    ("group", "group_add", '+'),
    ("group-add", "group_add", '+'),
    ("health-cmd", "healthcheck.test", '='),
    ("health-interval", "healthcheck.interval", '='),
    ("health-retries", "healthcheck.retries", '#'),
    ("health-start-interval", "healthcheck.start_interval", '='),
    ("health-start-period", "healthcheck.start_period", '='),
    ("health-timeout", "healthcheck.timeout", '='),
    ("hostname", "hostname", '='),
    ("io-maxbandwidth", "", '?'),
    ("io-maxiops", "", '?'),
    ("ipc", "ipc", '='),
    ("isolation", "isolation", '='),
    ("kernel-memory", "", '?'),
    ("label", "labels", '+'),
    ("label-file", "label_file", '+'),
    ("limit-cpu", "deploy.resources.limits.cpus", '='),
    ("limit-memory", "deploy.resources.limits.memory", '='),
    ("limit-pids", "deploy.resources.limits.pids", '#'),
    ("link", "links", '+'),
    ("log-driver", "logging.driver", '='),
    ("log-opt", "logging.options", ':'),
    ("mac-address", "mac_address", '='),
    ("memory", "deploy.resources.limits.memory", '='),
    ("memory-reservation", "deploy.resources.reservations.memory", '='),
    ("memory-swap", "memswap_limit", '='),
    ("memory-swappiness", "mem_swappiness", '#'),
    ("mode", "deploy.mode", '='),
    ("name", "container_name", '='),
    ("oom-score-adj", "oom_score_adj", '#'),
    ("pid", "pid", '='),
    ("pids-limit", "pids_limit", '#'),
    ("platform", "platform", '='),
    ("publish", "ports", '+'),
    ("pull", "pull_policy", '='),
    ("replicas", "deploy.replicas", '#'),
    ("reserve-cpu", "deploy.resources.reservations.cpus", '='),
    ("reserve-memory", "deploy.resources.reservations.memory", '='),
    ("restart", "restart", '='),
    ("restart-condition", "deploy.restart_policy.condition", '='),
    ("restart-delay", "deploy.restart_policy.delay", '='),
    ("restart-max-attempts", "deploy.restart_policy.max_attempts", '#'),
    ("restart-window", "deploy.restart_policy.window", '='),
    ("runtime", "runtime", '='),
    ("secret", "", '?'),
    ("security-opt", "security_opt", '+'),
    ("shm-size", "shm_size", '='),
    ("stop-grace-period", "stop_grace_period", '='),
    ("stop-signal", "stop_signal", '='),
    ("storage-opt", "storage_opt", ':'),
    ("sysctl", "sysctls", ':'),
    ("tmpfs", "tmpfs", '+'),
    ("user", "user", '='),
    ("userns", "userns_mode", '='),
    ("uts", "uts", '='),
    ("volume-driver", "", '?'),
    ("volumes-from", "volumes_from", '+'),
    ("workdir", "working_dir", '='),
];

/// Options whose value is more than one plain entry. `Service::special` knows them.
const SPECIAL: &[&str] = &[
    "blkio-weight-device", "device-read-bps", "device-read-iops", "device-write-bps", "device-write-iops", "gpus", "ip", "ip6",
    "link-local-ip", "mount", "net", "net-alias", "network", "network-alias", "stop-timeout", "ulimit", "volume",
];

fn long_name(short: char) -> Option<&'static str> {
    Some(match short {
        'a' => "attach",
        'c' => "cpu-shares",
        'd' => "detach",
        'e' => "env",
        'h' => "hostname",
        'i' => "interactive",
        'l' => "label",
        'm' => "memory",
        'p' => "publish",
        'P' => "publish-all",
        'q' => "quiet",
        't' => "tty",
        'u' => "user",
        'v' => "volume",
        'w' => "workdir",
        _ => return None,
    })
}

fn number(text: &str) -> Val {
    match tree::json(text, 0) {
        Ok(number @ Val::Num(_)) => number,
        _ => Val::text(text),
    }
}

fn map(rows: Vec<(&str, Val)>) -> Val {
    Val::Map(rows.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}

/// The place for `path` in a map, made if needed.
fn slot<'a>(value: &'a mut Val, path: &[&str]) -> &'a mut Val {
    let Some((key, rest)) = path.split_first() else { return value };
    if !matches!(value, Val::Map(_)) {
        *value = Val::Map(vec![]);
    }
    let Val::Map(rows) = value else { unreachable!("a map was just put here") };
    let at = rows.iter().position(|(known, _)| known == key).unwrap_or_else(|| {
        rows.push(((*key).to_owned(), Val::Null));
        rows.len() - 1
    });
    slot(&mut rows[at].1, rest)
}

fn push(value: &mut Val, path: &[&str], row: Val) {
    let slot = slot(value, path);
    match slot {
        Val::List(rows) => rows.push(row),
        _ => *slot = Val::List(vec![row]),
    }
}

struct Service {
    body: Val,
    networks: Vec<(String, Val)>,
    volumes: Vec<String>,
    notes: Vec<String>,
}

/// `[A-Za-z0-9][A-Za-z0-9_.-]+`: the name of a volume, not a path. One letter would be a drive.
fn is_volume(text: &str) -> bool {
    text.len() > 1
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

impl Service {
    fn note(&mut self, option: &str, why: &str) {
        self.notes.push(format!("{option} {why}"));
    }

    fn option(&mut self, name: &str, value: &str) {
        let shown = format!("--{name}={value}");
        if let Some((_, key, how)) = VALUES.iter().find(|(known, ..)| *known == name) {
            let path: Vec<&str> = key.split('.').collect();
            match *how {
                '=' => *slot(&mut self.body, &path) = Val::text(value),
                '#' => *slot(&mut self.body, &path) = number(value),
                '+' => push(&mut self.body, &path, Val::text(value)),
                ':' => {
                    let (key, value) = value.split_once('=').unwrap_or((value, ""));
                    let entry = slot(&mut self.body, &path);
                    *slot(entry, &[key]) = Val::text(value);
                }
                _ => self.note(&shown, "has no counterpart in Compose"),
            }
            return;
        }
        self.special(name, value, &shown);
    }

    fn special(&mut self, name: &str, value: &str, shown: &str) {
        match name {
            "volume" => {
                let source = value.split_once(':').map(|(source, _)| source).unwrap_or_default();
                if is_volume(source) {
                    self.volumes.push(source.to_owned());
                }
                push(&mut self.body, &["volumes"], Val::text(value));
            }
            "mount" => self.mount(value, shown),
            "net" | "network" => self.network(value),
            "gpus" => self.gpus(value),
            "ip" | "ip6" | "link-local-ip" | "net-alias" | "network-alias" => {
                let Some((_, network)) = self.networks.last_mut() else {
                    return self.note(shown, "needs a --network before it");
                };
                match name {
                    "ip" => *slot(network, &["ipv4_address"]) = Val::text(value),
                    "ip6" => *slot(network, &["ipv6_address"]) = Val::text(value),
                    "link-local-ip" => push(network, &["link_local_ips"], Val::text(value)),
                    _ => push(network, &["aliases"], Val::text(value)),
                }
            }
            "stop-timeout" => *slot(&mut self.body, &["stop_grace_period"]) = Val::text(format!("{value}s")),
            "ulimit" => {
                let (name, limits) = value.split_once('=').unwrap_or((value, ""));
                let limit = match limits.split_once(':') {
                    Some((soft, hard)) => map(vec![("soft", number(soft)), ("hard", number(hard))]),
                    None => number(limits),
                };
                *slot(&mut self.body, &["ulimits", name]) = limit;
            }
            // The rest limits one device: /dev/sda:1mb.
            _ => {
                let (path, rate) = value.rsplit_once(':').unwrap_or((value, ""));
                let row = if name == "blkio-weight-device" { ("weight", number(rate)) } else { ("rate", number(rate)) };
                let key = if name == "blkio-weight-device" { "weight_device".into() } else { name.replace('-', "_") };
                push(&mut self.body, &["blkio_config", &key], map(vec![("path", Val::text(path)), row]));
            }
        }
    }

    fn network(&mut self, value: &str) {
        if value == "default" {
            return;
        }
        if matches!(value, "host" | "bridge" | "none") || value.starts_with("container:") {
            *slot(&mut self.body, &["network_mode"]) = Val::text(value);
            return;
        }
        if !value.contains('=') {
            return self.networks.push((value.to_owned(), Val::Null));
        }
        // The long form: name=web,alias=db,ip=10.0.0.2
        let (mut name, mut extra) = (String::new(), Val::Null);
        for part in value.split(',') {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            match key {
                "name" => name = value.to_owned(),
                "alias" => push(&mut extra, &["aliases"], Val::text(value)),
                "ip" => *slot(&mut extra, &["ipv4_address"]) = Val::text(value),
                "ip6" => *slot(&mut extra, &["ipv6_address"]) = Val::text(value),
                "mac-address" => *slot(&mut extra, &["mac_address"]) = Val::text(value),
                _ => self.note(&format!("--network {part}"), "was left out"),
            }
        }
        self.networks.push((name, extra));
    }

    fn mount(&mut self, value: &str, shown: &str) {
        let mut mount = map(vec![("type", Val::text("volume"))]);
        for part in value.split(',') {
            let (key, value) = part.split_once('=').unwrap_or((part, "true"));
            let path: &[&str] = match key {
                "type" => &["type"],
                "source" | "src" => &["source"],
                "target" | "destination" | "dst" => &["target"],
                "readonly" | "ro" => &["read_only"],
                "consistency" => &["consistency"],
                "bind-propagation" => &["bind", "propagation"],
                "volume-nocopy" => &["volume", "nocopy"],
                "volume-subpath" => &["volume", "subpath"],
                "tmpfs-size" => &["tmpfs", "size"],
                "tmpfs-mode" => &["tmpfs", "mode"],
                _ => {
                    self.note(shown, &format!("has the part {part}, which was left out"));
                    continue;
                }
            };
            *slot(&mut mount, path) = match key {
                "readonly" | "ro" | "volume-nocopy" => Val::Bool(!matches!(value, "false" | "0")),
                "tmpfs-size" => number(value),
                // Docker reads the mode as octal, and YAML would not.
                "tmpfs-mode" => u32::from_str_radix(value, 8).map_or_else(|_| Val::text(value), |mode| Val::Num(mode.to_string())),
                _ => Val::text(value),
            };
        }
        if let (Some(Val::Str(kind)), Some(Val::Str(source))) = (mount.get("type"), mount.get("source")) {
            if kind == "volume" && is_volume(source) {
                self.volumes.push(source.clone());
            }
        }
        push(&mut self.body, &["volumes"], mount);
    }

    fn gpus(&mut self, value: &str) {
        let value = value.trim_matches('"');
        let mut parts: Vec<(&str, Vec<&str>)> = vec![];
        for part in value.split(',') {
            match (part.split_once('='), parts.last_mut()) {
                (Some((key, value)), _) => parts.push((key, vec![value])),
                (None, Some((_, values))) => values.push(part),
                (None, None) => parts.push(("count", vec![part])),
            }
        }
        let texts = |values: &[&str]| Val::List(values.iter().map(|value| Val::text(*value)).collect());
        let mut device = map(vec![("driver", Val::text("nvidia"))]);
        let mut capabilities = texts(&["gpu"]);
        for (key, values) in &parts {
            match *key {
                "driver" => *slot(&mut device, &["driver"]) = Val::text(values.join(",")),
                "device" => *slot(&mut device, &["device_ids"]) = texts(values),
                "capabilities" => capabilities = texts(values),
                "count" => *slot(&mut device, &["count"]) = number(values[0]),
                _ => self.note(&format!("--gpus {key}"), "was left out"),
            }
        }
        *slot(&mut device, &["capabilities"]) = capabilities;
        push(&mut self.body, &["deploy", "resources", "reservations", "devices"], device);
    }

    /// Reads options up to the image, then the image and the command.
    fn read(&mut self, words: &[String]) -> Result<(), String> {
        let mut words = words.iter();
        let image = loop {
            let word = words.next().ok_or("The docker command has no image name")?;
            let Some(option) = word.strip_prefix('-').filter(|option| !option.is_empty()) else { break word };
            if option == "-" {
                break words.next().ok_or("The docker command has no image name")?;
            }
            if let Some(option) = option.strip_prefix('-') {
                let (name, value) = option.split_once('=').map_or((option, None), |(name, value)| (name, Some(value)));
                self.long(name, value, &mut words)?;
                continue;
            }
            // Short options stand together: -itd, -p80:80, -itp 80:80.
            for (at, short) in option.char_indices() {
                let rest = &option[at + short.len_utf8()..];
                let Some(name) = long_name(short) else {
                    self.note(&format!("-{short}"), "is not an option of docker run");
                    break;
                };
                let switch = SWITCHES.iter().any(|(known, _)| *known == name);
                if !switch || rest.starts_with('=') {
                    let rest = rest.strip_prefix('=').unwrap_or(rest);
                    self.long(name, (!rest.is_empty()).then_some(rest), &mut words)?;
                    break;
                }
                self.long(name, None, &mut words)?;
            }
        };
        let command: Vec<&str> = words.map(String::as_str).collect();
        let simple = |word: &&str| !word.is_empty() && shell::quote(word) == **word;
        if !command.is_empty() {
            let command = if command.iter().all(simple) {
                Val::text(command.join(" "))
            } else {
                Val::List(command.into_iter().map(Val::text).collect())
            };
            *slot(&mut self.body, &["command"]) = command;
        }
        *slot(&mut self.body, &["image"]) = Val::text(image.as_str());
        Ok(())
    }

    fn long<'a>(&mut self, name: &str, value: Option<&str>, words: &mut impl Iterator<Item = &'a String>) -> Result<(), String> {
        if let Some((_, key)) = SWITCHES.iter().find(|(known, _)| *known == name) {
            if value.is_some_and(|value| matches!(value, "false" | "0")) || key.is_empty() {
                return Ok(());
            }
            if *key == "?" {
                self.note(&format!("--{name}"), "has no counterpart in Compose");
            } else {
                let path: Vec<&str> = key.split('.').collect();
                *slot(&mut self.body, &path) = Val::Bool(true);
            }
            return Ok(());
        }
        let known = name == "entrypoint" || SPECIAL.contains(&name) || VALUES.iter().any(|(known, ..)| *known == name);
        if !known {
            self.note(&format!("--{name}"), "is not a known option and was left out");
            return Ok(());
        }
        let value = match value {
            Some(value) => value,
            None => words.next().ok_or_else(|| format!("--{name} has no value"))?,
        };
        if name == "entrypoint" {
            // Docker takes the whole value as one program; Compose would split a text.
            let whole = value.is_empty() || shell::quote(value) == value;
            *slot(&mut self.body, &["entrypoint"]) = if whole { Val::text(value) } else { Val::List(vec![Val::text(value)]) };
        } else {
            self.option(name, value);
        }
        Ok(())
    }

    fn finish(mut self) -> Self {
        if self.body.get("network_mode") == Some(&Val::text("host")) && self.body.get("ports").is_some() {
            self.note("--publish", "was left out, because a container on the host network has all its ports there");
            if let Val::Map(rows) = &mut self.body {
                rows.retain(|(key, _)| key != "ports");
            }
        }
        if !self.networks.is_empty() {
            let value = if self.networks.iter().all(|(_, extra)| *extra == Val::Null) {
                Val::List(self.networks.iter().map(|(name, _)| Val::text(name)).collect())
            } else {
                Val::Map(self.networks.clone())
            };
            *slot(&mut self.body, &["networks"]) = value;
        }
        if let Val::Map(rows) = &mut self.body {
            rows.sort_by_key(|(key, _)| match key.as_str() {
                "image" => 0,
                "container_name" => 1,
                "entrypoint" => 3,
                "command" => 4,
                _ => 2,
            });
        }
        self
    }
}

/// The options and image of a command that starts a container, or `None` for another command.
fn container(words: &[String]) -> Option<&[String]> {
    let word = |at: usize| words.get(at).map(String::as_str).unwrap_or_default();
    // A prompt, sudo with its options and variables before the program.
    let (mut at, mut sudo) = (0, false);
    loop {
        let word = word(at);
        sudo |= word == "sudo";
        let before = matches!(word, "$$" | ">" | "sudo" | "time" | "winpty");
        if !before && !(sudo && word.starts_with('-')) && (word.starts_with('-') || !word.contains('=')) {
            break;
        }
        at += 1;
    }
    let program = word(at).rsplit(['/', '\\']).next().unwrap_or_default();
    if !matches!(program, "docker" | "podman" | "nerdctl" | "docker.exe") {
        return None;
    }
    at += 1;
    while word(at).starts_with('-') {
        let takes_value = matches!(word(at), "--context" | "-c" | "--host" | "-H" | "--log-level" | "-l" | "--config" | "--connection");
        at += if takes_value { 2 } else { 1 };
    }
    let length = match (word(at), word(at + 1)) {
        ("run" | "create", _) => 1,
        ("container", "run" | "create") | ("service", "create") => 2,
        _ => return None,
    };
    words.get(at + length..)
}

fn service_name(image: &str, taken: &[(String, Val)]) -> String {
    let image = image.split('@').next().unwrap_or_default();
    let last = image.rsplit('/').next().unwrap_or_default();
    let last = last.split(':').next().unwrap_or_default();
    let name: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') { c } else { '-' }).collect();
    let name = match name.trim_matches(['-', '.', '_']) {
        name if name.is_empty() || image.contains('$') => "app",
        name => name,
    };
    let free = |name: &str| taken.iter().all(|(known, _)| known != name);
    if free(name) {
        return name.to_owned();
    }
    (2..).map(|n| format!("{name}-{n}")).find(|name| free(name)).unwrap_or_default()
}

pub fn convert(text: &str) -> Result<String, String> {
    let script = shell::script(text)?;
    let mut notes = script.notes;
    let mut services: Vec<(String, Val)> = vec![];
    let mut networks: Vec<(String, Val)> = vec![];
    let mut volumes: Vec<(String, Val)> = vec![];
    let external = |rows: &mut Vec<(String, Val)>, name: String| {
        if !name.is_empty() && rows.iter().all(|(known, _)| *known != name) {
            rows.push((name, map(vec![("external", Val::Bool(true))])));
        }
    };
    for words in &script.commands {
        let Some(words) = container(words) else {
            notes.push(format!("Skipped: {}", words.join(" ")));
            continue;
        };
        if services.len() == 200 {
            return Err("These are more than 200 containers".into());
        }
        let mut service = Service { body: Val::Map(vec![]), networks: vec![], volumes: vec![], notes: vec![] };
        service.read(words)?;
        let Service { body, networks: used, volumes: named, notes: more } = service.finish();
        used.into_iter().for_each(|(name, _)| external(&mut networks, name));
        named.into_iter().for_each(|name| external(&mut volumes, name));
        let name = match body.get("image") {
            Some(Val::Str(image)) => service_name(image, &services),
            _ => return Err("The docker command has no image name".into()),
        };
        notes.extend(more);
        services.push((name, body));
    }
    if services.is_empty() {
        return Err("There is no docker run command in this text".into());
    }
    if !networks.is_empty() || !volumes.is_empty() {
        notes.push("External networks and volumes must exist already. Remove \"external\" to let Compose create new ones.".into());
    }
    let mut out = String::new();
    for note in notes.iter().take(100) {
        out.push_str(&format!("# {}\n", ui::clean_line(note, 300)));
    }
    let mut file = vec![("services", Val::Map(services))];
    for (key, rows) in [("networks", networks), ("volumes", volumes)] {
        if !rows.is_empty() {
            file.push((key, Val::Map(rows)));
        }
    }
    out.push_str(&tree::to_yaml(&map(file)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(command: &str) -> String {
        convert(command).unwrap()
    }

    #[test]
    fn a_common_command_becomes_a_readable_file() {
        let out = yaml("$ sudo docker run -itd -p80:80 -p 127.0.0.1:443:443/udp --name web --restart=unless-stopped -e A=1 -e 'B=x y' \\\n  -v ./site:/usr/share/nginx/html:ro --rm nginx:1.27 nginx -g 'daemon off;'");
        assert_eq!(
            out,
            "services:\n  nginx:\n    image: nginx:1.27\n    container_name: web\n    stdin_open: true\n    tty: true\n    ports:\n      - \"80:80\"\n      - \"127.0.0.1:443:443/udp\"\n    restart: unless-stopped\n    environment:\n      - A=1\n      - B=x y\n    volumes:\n      - ./site:/usr/share/nginx/html:ro\n    command:\n      - nginx\n      - \"-g\"\n      - daemon off;\n"
        );
    }

    #[test]
    fn structured_options_reach_their_place() {
        let out = yaml("docker run --gpus '\"device=0,2\"' -m 512m --cpus 1.5 --ulimit nofile=1024:2048 --ulimit nproc=5 --health-cmd 'curl -f http://x || exit 1' --health-retries 3 --log-opt max-size=10m --stop-timeout 5 --device-read-bps /dev/sda:1mb --mount type=bind,src=/a,dst=/b,readonly --mount type=tmpfs,target=/t,tmpfs-mode=1777 --network web --network-alias api --ip 10.0.0.2 --sysctl net.core.somaxconn=1024 -c 512 ghcr.io/a/b@sha256:00 --flag");
        let value = tree::yaml(&out).unwrap();
        let found = tree::to_json(value.get("services").unwrap(), None);
        assert_eq!(found, r#"{"b":{"image":"ghcr.io/a/b@sha256:00","deploy":{"resources":{"reservations":{"devices":[{"driver":"nvidia","device_ids":["0","2"],"capabilities":["gpu"]}]},"limits":{"memory":"512m","cpus":"1.5"}}},"ulimits":{"nofile":{"soft":1024,"hard":2048},"nproc":5},"healthcheck":{"test":"curl -f http://x || exit 1","retries":3},"logging":{"options":{"max-size":"10m"}},"stop_grace_period":"5s","blkio_config":{"device_read_bps":[{"path":"/dev/sda","rate":"1mb"}]},"volumes":[{"type":"bind","source":"/a","target":"/b","read_only":true},{"type":"tmpfs","target":"/t","tmpfs":{"mode":1023}}],"sysctls":{"net.core.somaxconn":"1024"},"cpu_shares":512,"networks":{"web":{"aliases":["api"],"ipv4_address":"10.0.0.2"}},"command":"--flag"}}"#);
        assert!(out.ends_with("networks:\n  web:\n    external: true\n"), "{out}");
    }

    #[test]
    fn several_commands_share_one_file() {
        let out = yaml("docker network create n\ndocker run --net n -v db:/data postgres; docker run --network=n -v C:\\x:/y postgres:16 && docker container run --net host -p 1:1 $IMAGE");
        for part in ["# Skipped: docker network create n\n", "\n  postgres:\n", "\n  postgres-2:\n", "\n  app:\n    image: ${IMAGE}\n    network_mode: host\n", "volumes:\n  db:\n    external: true\n", "# --publish was left out", "- C:\\x:/y\n"] {
            assert!(out.contains(part), "{part}\n{out}");
        }
        assert!(!out.contains("\n  C:"), "{out}");
    }

    #[test]
    fn unknown_and_unsupported_options_are_named() {
        let out = yaml("docker run --cidfile /x --made-up=1 -P -Z --init=false redis");
        for part in ["--cidfile=/x has no counterpart", "--made-up is not a known", "--publish-all has no", "-Z is not an option"] {
            assert!(out.contains(part), "{part}\n{out}");
        }
        assert!(out.ends_with("services:\n  redis:\n    image: redis\n"), "{out}");
    }

    #[test]
    fn prefixes_are_skipped_and_other_text_is_refused() {
        for text in ["sudo -E docker run x", "FOO=1 docker run x", "/usr/bin/docker --context a run x", "podman run x", "docker service create x", "docker create -- x"] {
            assert_eq!(yaml(text), "services:\n  x:\n    image: x\n", "{text}");
        }
        for bad in ["hello", "docker", "docker run", "docker run -p", "docker ps", "docker run 'x", "docker run -it", "sudo", "sudo -E", "привет 👋"] {
            assert!(convert(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_option_is_known_once() {
        let mut names: Vec<&str> = VALUES.iter().map(|(name, ..)| *name).chain(SWITCHES.iter().map(|(name, _)| *name)).chain(SPECIAL.iter().copied()).collect();
        names.sort_unstable();
        assert!(names.windows(2).all(|pair| pair[0] != pair[1]));
        for short in 'A'..='z' {
            assert!(long_name(short).is_none_or(|name| names.contains(&name)), "{short}");
        }
    }
}
