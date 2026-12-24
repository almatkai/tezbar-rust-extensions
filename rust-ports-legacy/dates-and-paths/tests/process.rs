use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

const UNIX: &str = env!("CARGO_BIN_EXE_unix-timestamp");
const CALENDAR: &str = env!("CARGO_BIN_EXE_calendar");
const TIMEZONE: &str = env!("CARGO_BIN_EXE_raycast-timezone-converter");
const PATH: &str = env!("CARGO_BIN_EXE_copy-path");

struct Host {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u32,
    _workspace: tempfile::TempDir,
}

impl Host {
    fn start(exe: &str, id: &str, capabilities: &[&str]) -> Self {
        let mut child = Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let workspace = tempfile::tempdir().unwrap();
        let initialize = json!({
            "protocol":1,"extensionId":id,"platform":std::env::consts::OS,
            "dataDir":workspace.path(),"tempDir":workspace.path(),"packageDir":workspace.path(),
            "grantedCapabilities":capabilities
        });
        let mut host = Self {
            child,
            input,
            output,
            next: 0,
            _workspace: workspace,
        };
        let hello = host.read();
        assert_eq!(hello["id"], id);
        assert_eq!(hello["protocol"], 1);
        assert_eq!(host.request("initialize", initialize)["ready"], true);
        host
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    fn send(&mut self, frame: Value) {
        writeln!(self.input, "{frame}").unwrap();
        self.input.flush().unwrap();
    }

    fn request_with_effects(
        &mut self,
        method: &str,
        params: Value,
        mut reverse: impl FnMut(&str, &Value) -> Value,
    ) -> Value {
        self.next += 1;
        let id = format!("h:00000000-0000-4000-8000-{:012x}", self.next);
        self.send(json!({"type":"request","id":id,"method":method,"params":params}));
        loop {
            let reply = self.read();
            if reply["type"] == "request" {
                let value = reverse(reply["method"].as_str().unwrap(), &reply["params"]);
                self.send(json!({"type":"response","id":reply["id"],"result":value}));
                continue;
            }
            assert_eq!(reply["id"], id, "{reply}");
            assert!(reply["error"].is_null(), "{reply}");
            return reply["result"].clone();
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.request_with_effects(method, params, |effect, _| {
            panic!("Unexpected reverse call {effect}")
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn launch(session: &str, command: &str, preferences: Value) -> Value {
    json!({"sessionId":session,"commandName":command,"preferences":preferences,"argumentValues":{}})
}

fn action(view: &Value, title: &str) -> Value {
    view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["title"] == title)
        .unwrap_or_else(|| panic!("missing {title}"))["id"]
        .clone()
}

fn invoke(session: &str, action: Value, values: Value) -> Value {
    json!({"sessionId":session,"operation":"extension:invoke-action","payload":{"actionId":action,"formValues":values}})
}

#[test]
fn binary_identities_and_exact_commands_match_manifests() {
    for (exe, manifest) in [
        (UNIX, include_str!("../unix-timestamp/extension.json")),
        (CALENDAR, include_str!("../calendar/extension.json")),
        (
            TIMEZONE,
            include_str!("../raycast-timezone-converter/extension.json"),
        ),
        (PATH, include_str!("../copy-path/extension.json")),
    ] {
        let manifest: Value = serde_json::from_str(manifest).unwrap();
        let info = Command::new(exe).arg("--protocol-info").output().unwrap();
        assert!(info.status.success());
        let info: Value = serde_json::from_slice(&info.stdout).unwrap();
        assert_eq!(info["id"], manifest["id"]);
        assert_eq!(info["version"], manifest["version"]);
        let mut found = info["commands"].as_array().unwrap().clone();
        let mut expected: Vec<_> = manifest["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].clone())
            .collect();
        found.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        expected.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        assert_eq!(found, expected);
    }
}

#[test]
fn unix_timestamp_binary_submits_both_forms_and_copies_current_time() {
    let mut host = Host::start(
        UNIX,
        "com.tezbar.native.unix-timestamp",
        &["clipboard.write"],
    );
    let now = host.request_with_effects(
        "session.open",
        launch("now", "current-timestamp", json!({"format":"milliseconds"})),
        |method, params| {
            assert_eq!(method, "host.clipboard.write");
            let actual: i64 = params["text"].as_str().unwrap().parse().unwrap();
            assert!((chrono::Utc::now().timestamp_millis() - actual).abs() < 10_000);
            json!(true)
        },
    );
    assert_eq!(now["mode"], "no-view");
    let date = host.request(
        "session.open",
        launch("date", "timestamp-to-date", json!({"isUTC":true})),
    );
    assert_eq!(date["root"]["type"], "Form");
    let converted = host.request(
        "session.call",
        invoke(
            "date",
            action(&date, "Convert"),
            json!({"timestamp":"1700000000123"}),
        ),
    );
    assert!(converted["message"]
        .as_str()
        .unwrap()
        .starts_with("Nov 14, 2023, 10:13:20 PM UTC"));
    let stamp = host.request(
        "session.open",
        launch(
            "stamp",
            "date-to-timestamp",
            json!({"format":"seconds","isUTC":true}),
        ),
    );
    let saved = host.request_with_effects(
        "session.call",
        invoke(
            "stamp",
            action(&stamp, "Convert"),
            json!({"year":"2024","month":"2","day":"29"}),
        ),
        |method, params| {
            assert_eq!(method, "host.clipboard.write");
            assert_eq!(params, &json!({"text":"1709164800"}));
            json!({"ok":true})
        },
    );
    assert_eq!(saved["message"], "Copied to clipboard");
}

#[test]
fn quick_calendar_binary_steps_month_year_copies_and_returns_to_today() {
    let mut host = Host::start(
        CALENDAR,
        "com.tezbar.native.calendar",
        &["clipboard.write", "settings"],
    );
    let root = host.request(
        "session.open",
        launch("calendar", "index", json!({"viewMode":"0","weekStart":"0"})),
    );
    let initial = root["root"]["props"]["markdown"].as_str().unwrap();
    assert!(initial.contains(" SUN MON TUE WED THU FRI SAT"));
    let next = host.request(
        "session.call",
        invoke("calendar", action(&root, "Next Month"), Value::Null),
    );
    let year = host.request(
        "session.call",
        invoke("calendar", action(&next, "Previous Year"), Value::Null),
    );
    let markdown = &year["root"]["props"]["markdown"];
    assert_ne!(markdown, initial);
    assert_ne!(markdown, &next["root"]["props"]["markdown"]);
    let copied = host.request_with_effects(
        "session.call",
        invoke("calendar", action(&year, "Copy to Clipboard"), Value::Null),
        |method, params| {
            assert_eq!(method, "host.clipboard.write");
            assert_eq!(&params["text"], markdown);
            json!(true)
        },
    );
    assert_eq!(copied["message"], "Copied to clipboard");
    let reset = host.request(
        "session.call",
        invoke("calendar", action(&year, "Current Month"), Value::Null),
    );
    assert_eq!(reset["root"]["props"]["markdown"], initial);
}

#[test]
fn timezone_binary_adds_zones_and_reopens_saved_selection() {
    let mut host = Host::start(
        TIMEZONE,
        "com.tezbar.native.raycast-timezone-converter",
        &["storage"],
    );
    let preferences = json!({"sortTimezones":"manually","hideWorldMap":true});
    let home = host.request(
        "session.open",
        launch("zones", "index", preferences.clone()),
    );
    assert_eq!(home["root"]["type"], "List");
    let picker = host.request(
        "session.call",
        invoke("zones", action(&home, "Add Timezones"), Value::Null),
    );
    let utc = picker["root"]["children"][1]["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["props"]["id"] == "UTC")
        .unwrap();
    let added = host.request(
        "session.call",
        invoke("zones", utc["props"]["actionIds"][0].clone(), Value::Null),
    );
    assert_eq!(
        added["root"]["children"][0]["children"][0]["props"]["id"],
        "UTC"
    );
    let reopened = host.request("session.open", launch("reopened", "index", preferences));
    assert_eq!(reopened["root"]["children"][0]["props"]["id"], "UTC");
}

#[cfg(windows)]
#[test]
fn copy_path_binary_uses_typed_selection_and_copies_only_fixture_paths() {
    let mut host = Host::start(
        PATH,
        "com.tezbar.native.copy-path",
        &["window", "selection", "clipboard.write"],
    );
    let mut methods = Vec::new();
    let result = host.request_with_effects("session.open", launch("path", "copy-path", json!({"showHudEmoji":false,"multiPathSeparator":","})), |method, params| {
        methods.push(method.to_string());
        match method {
            "host.window.visibility" => {
                assert_eq!(params, &json!({"visible":false}));
                json!(true)
            }
            "host.selection.read" => {
                assert_eq!(params, &json!({"kind":"files","includeDirectories":true,"fallbackToCurrentDirectory":true}));
                json!([r"C:\fixture\subfolder",r"C:\fixture\a.txt"])
            }
            "host.clipboard.write" => {
                assert_eq!(params, &json!({"text":r"C:\fixture\subfolder,C:\fixture\a.txt"}));
                json!(true)
            }
            _ => panic!("Unexpected reverse call {method}"),
        }
    });
    assert_eq!(
        methods,
        [
            "host.window.visibility",
            "host.selection.read",
            "host.clipboard.write"
        ]
    );
    assert_eq!(result["mode"], "no-view");
    assert!(result["message"].as_str().unwrap().ends_with("(+1)"));
}
