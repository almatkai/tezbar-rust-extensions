use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Cursor, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const QR: &str = env!("CARGO_BIN_EXE_qr-code-scanner");
const DNS: &str = env!("CARGO_BIN_EXE_flush-dns");
const BATTERY: &str = env!("CARGO_BIN_EXE_battery-health");
const MEDIA: &str = env!("CARGO_BIN_EXE_media-converter");
const ACTION: &str = "extension:invoke-action";

struct Host {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    seq: u32,
    dir: tempfile::TempDir,
}

impl Host {
    fn start(exe: &str, slug: &str, capabilities: &[&str], settings: &[(&str, &str)]) -> Self {
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join(".test-tmp");
        std::fs::create_dir_all(&scratch).unwrap();
        let dir = tempfile::tempdir_in(scratch).unwrap();
        let id = format!("com.tezbar.native.{slug}");
        let mut child = Command::new(exe)
            .envs(settings.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut host = Self {
            child,
            stdin,
            stdout,
            seq: 0,
            dir,
        };
        let hello = host.read();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["id"], id);
        assert_eq!(hello["protocol"], 1);
        let paths = host.dir.path();
        let params = json!({
            "protocol":1,"extensionId":id,"platform":"x86_64-pc-windows-msvc",
            "dataDir":paths,"tempDir":paths,"packageDir":paths,
            "grantedCapabilities":capabilities,
            "hostFeatures":["screen.capture.targets.v1","audio.local.v1","navigation.session.v1","launcher.v1"],
        });
        assert_eq!(host.request("initialize", params)["ready"], true);
        host
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0);
        serde_json::from_str(&line).expect(&line)
    }

    fn send(&mut self, frame: Value) {
        writeln!(self.stdin, "{frame}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn roundtrip(
        &mut self,
        method: &str,
        params: Value,
        mut reverse: impl FnMut(&str, &Value) -> Value,
    ) -> Value {
        self.seq += 1;
        let id = format!("h:00000000-0000-4000-8000-{:012x}", self.seq);
        self.send(json!({"type":"request","id":id,"method":method,"params":params}));
        loop {
            let frame = self.read();
            match frame["type"].as_str() {
                Some("request") => {
                    let data = reverse(frame["method"].as_str().unwrap(), &frame["params"]);
                    self.send(json!({"type":"response","id":frame["id"],"result":data}));
                }
                Some("event") => continue,
                Some("response") => {
                    assert_eq!(frame["id"], id, "{frame}");
                    return frame;
                }
                _ => panic!("Unknown frame {frame}"),
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let reply = self.roundtrip(method, params, |method, params| {
            panic!("Unexpected RPC {method} {params}")
        });
        assert!(reply["error"].is_null(), "{reply}");
        reply["result"].clone()
    }

    fn launch(&mut self, session: &str, command: &str, prefs: &Value) -> Value {
        self.request("session.open", launch_params(session, command, prefs))
    }

    fn invoke(&mut self, session: &str, act: &str, values: Value) -> Value {
        self.request("session.call", action_params(session, act, values))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn launch_params(session: &str, command: &str, prefs: &Value) -> Value {
    json!({"sessionId":session,"commandName":command,"preferences":prefs,"argumentValues":{}})
}

fn action_params(session: &str, act: &str, values: Value) -> Value {
    json!({"sessionId":session,"operation":ACTION,"payload":{"actionId":act,"formValues":values}})
}

fn action(view: &Value, label: &str) -> String {
    view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["title"] == label)
        .unwrap_or_else(|| panic!("Missing {label}: {view}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn protocol_info_matches_manifests_and_source_modes() {
    let pins: Value = serde_json::from_str(include_str!("../source-pins.json")).unwrap();
    for (exe, manifest) in [
        (QR, include_str!("../qr-code-scanner/extension.json")),
        (DNS, include_str!("../flush-dns/extension.json")),
        (BATTERY, include_str!("../battery-health/extension.json")),
        (MEDIA, include_str!("../media-converter/extension.json")),
    ] {
        let manifest: Value = serde_json::from_str(manifest).unwrap();
        let output = Command::new(exe).arg("--protocol-info").output().unwrap();
        assert!(output.status.success());
        let info: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(info["id"], manifest["id"]);
        assert_eq!(info["version"], manifest["version"]);
        let pin = pins
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["slug"] == manifest["slug"])
            .unwrap();
        let mut commands = info["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>();
        commands.sort_unstable();
        let mut expected = Vec::new();
        for cmd in manifest["commands"].as_array().unwrap() {
            let key = cmd["name"].as_str().unwrap();
            let reference = pin["ordinaryCommands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == key)
                .unwrap();
            assert_eq!(cmd["mode"], reference["mode"]);
            expected.push(key);
        }
        expected.sort_unstable();
        assert_eq!(commands, expected);
    }
}

fn png(gray: image::GrayImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    gray.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[cfg(windows)]
fn qr_png(text: &str, inverted: bool) -> (u32, Vec<u8>) {
    let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
    let modules = code.width() as u32;
    let width = (modules + 8) * 5;
    let gray = image::GrayImage::from_fn(width, width, |x, y| {
        let (x, y) = (x / 5, y / 5);
        let dark = (4..modules + 4).contains(&x)
            && (4..modules + 4).contains(&y)
            && code[((x - 4) as usize, (y - 4) as usize)] == qrcode::Color::Dark;
        image::Luma([if dark ^ inverted { 0 } else { 255 }])
    });
    (width, png(gray))
}

#[test]
#[cfg(windows)]
fn qr_binary_decodes_an_inverted_code_on_second_display_and_restricts_urls() {
    let mut host = Host::start(
        QR,
        "qr-code-scanner",
        &["screen", "clipboard.write", "shell.open"],
        &[],
    );
    let (width, bytes) = qr_png("https://example.invalid/qr", true);
    let blank = png(image::GrayImage::from_pixel(
        width,
        width,
        image::Luma([255]),
    ));
    let mut effects = Vec::new();
    let reply = host.roundtrip("session.open", launch_params("qr", "index", &json!({
        "captureMode":"fullscreen","openUrlAfterScan":true
    })), |method, args| {
        effects.push(method.to_string());
        match method {
            "host.screen.capture" => {
                assert_eq!(args["target"], "all");
                assert_eq!(args["sessionId"], "qr");
                json!({"status":"captured","images":[
                    {"displayId":"one","mimeType":"image/png","width":width,"height":width,"data":STANDARD.encode(&blank)},
                    {"displayId":"two","mimeType":"image/png","width":width,"height":width,"data":STANDARD.encode(&bytes)}
                ]})
            }
            "host.clipboard.write" => {
                assert_eq!(args["text"], "https://example.invalid/qr");
                json!({"ok":true})
            }
            "host.shell.open" => {
                assert_eq!(args["target"], "https://example.invalid/qr");
                json!({"ok":true})
            }
            _ => panic!("Unexpected QR effect {method}"),
        }
    });
    assert_eq!(
        effects,
        [
            "host.screen.capture",
            "host.clipboard.write",
            "host.shell.open"
        ]
    );
    assert_eq!(reply["result"]["mode"], "view");
    assert!(reply["result"]["root"]["props"]["markdown"]
        .as_str()
        .unwrap()
        .contains("opened URL"));

    let (width, data) = qr_png("javascript:alert(1)", false);
    let reply = host.roundtrip("session.call", action_params("qr", "scan", json!({})), |method, args| match method {
        "host.screen.capture" => json!({"status":"captured","images":[
            {"displayId":"one","mimeType":"image/png","width":width,"height":width,"data":STANDARD.encode(&data)}
        ]}),
        "host.clipboard.write" => { assert_eq!(args["text"], "javascript:alert(1)"); json!(true) }
        _ => panic!("Unexpected QR effect {method}"),
    });
    assert!(reply["result"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["title"] != "Open URL"));
}

#[test]
#[cfg(windows)]
fn qr_binary_cancels_region_without_copying() {
    let mut host = Host::start(QR, "qr-code-scanner", &["screen", "clipboard.write"], &[]);
    let reply = host.roundtrip(
        "session.open",
        launch_params("qr", "index", &json!({})),
        |method, args| {
            assert_eq!(method, "host.screen.capture");
            assert_eq!(args["target"], "interactive-region");
            json!({"status":"cancelled","images":[]})
        },
    );
    assert_eq!(
        reply["result"]["root"]["props"]["markdown"],
        "Capture cancelled."
    );
}

#[test]
fn dns_binary_respects_cancel_without_os_effects() {
    let mut host = Host::start(DNS, "flush-dns", &["dialog"], &[]);
    let reply = host.roundtrip(
        "session.open",
        launch_params("dns", "index", &json!({})),
        |method, params| {
            assert_eq!(method, "host.dialog.confirm");
            assert_eq!(params["buttons"], json!(["Cancel", "Flush DNS"]));
            json!({"response":0})
        },
    );
    assert_eq!(
        reply["result"],
        json!({"ok":true,"mode":"no-view","message":"DNS flush cancelled."})
    );
}

#[test]
#[cfg(windows)]
fn windows_battery_query_combines_only_matching_cim_records() {
    let mock = r#"
function Get-CimInstance {
    [CmdletBinding()]
    param([string] $Namespace, [string] $ClassName)
    switch ($ClassName) {
        "BatteryStatus" {
            [pscustomobject]@{ Active=$false; InstanceName="bar"; RemainingCapacity=100 }
            [pscustomobject]@{ Active=$true; InstanceName="foo"; RemainingCapacity=24000; PowerOnline=$false; DischargeRate=6000 }
        }
        "BatteryStaticData" {
            [pscustomobject]@{ InstanceName="bar"; DesignedCapacity=1 }
            [pscustomobject]@{ InstanceName="foo"; DesignedCapacity=54000 }
        }
        "BatteryFullChargedCapacity" { [pscustomobject]@{ InstanceName="foo"; FullChargedCapacity=48000 } }
        "BatteryCycleCount" { [pscustomobject]@{ InstanceName="foo"; CycleCount=117 } }
        "BatteryTemperature" { throw "Synthetic unsupported class" }
        "Win32_Battery" { [pscustomobject]@{ EstimatedChargeRemaining=50; EstimatedRunTime=95; Status="OK" } }
        default { throw "Unexpected class $ClassName" }
    }
}
"#;
    let script = format!("{mock}\n{}", include_str!("../src/windows-battery.ps1"));
    let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let result = Command::new(powershell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(output["status"]["RemainingCapacity"], 24000);
    assert_eq!(output["battery"]["EstimatedChargeRemaining"], 50);
    assert_eq!(output["design"], 54000);
    assert_eq!(output["full"], 48000);
    assert_eq!(output["cycles"], 117);
    assert!(output["temperature"].is_null());
}

#[test]
#[cfg(feature = "fixture-system")]
fn fixture_dns_binary_exposes_success_and_failure() {
    for setting in ["success", "denied"] {
        let mut host = Host::start(
            DNS,
            "flush-dns",
            &["dialog"],
            &[("TEZBAR_PORT_TEST_DNS", setting)],
        );
        let reply = host.roundtrip(
            "session.open",
            launch_params("dns", "index", &json!({})),
            |method, _| {
                assert_eq!(method, "host.dialog.confirm");
                json!({"response":1})
            },
        );
        if setting == "success" {
            assert_eq!(
                reply["result"]["message"],
                "DNS cache flushed successfully."
            );
        } else {
            assert!(reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("access denied"));
        }
    }
}

#[test]
#[cfg(feature = "fixture-system")]
fn fixture_battery_binary_reports_windows_and_macos_health_and_refreshes() {
    for (platform, charge) in [("windows", "24000 / 48000 mWh"), ("mac", "2400 / 4800 mAh")] {
        let mut host = Host::start(
            BATTERY,
            "battery-health",
            &[],
            &[("TEZBAR_PORT_TEST_BATTERY", platform)],
        );
        let first = host.launch("battery", "index", &json!({}));
        let refresh = action(&first, "Refresh Battery Information");
        let reply = host.invoke("battery", &refresh, json!({}));
        let elements = reply["root"]["children"].as_array().unwrap();
        let field = |title: &str| {
            elements
                .iter()
                .find(|e| e["props"]["title"] == title)
                .unwrap()["props"]["subtitle"]
                .as_str()
                .unwrap()
        };
        assert_eq!(field("Charge"), charge);
        assert_eq!(field("Maximum Capacity"), "89%");
        assert_eq!(field("Time Remaining"), "1 h 35 min");
        assert_eq!(field("Cycle Count"), "117");
        assert_eq!(
            field("Power Usage"),
            if platform == "mac" {
                "-6.0 W (-500 mA)"
            } else {
                "-6.0 W"
            }
        );
    }
    let mut host = Host::start(
        BATTERY,
        "battery-health",
        &[],
        &[("TEZBAR_PORT_TEST_BATTERY", "no-battery")],
    );
    assert!(
        host.launch("battery", "index", &json!({}))["root"]["props"]["markdown"]
            .as_str()
            .unwrap()
            .contains("no battery")
    );
}

fn wave(path: &Path, tone: f64) {
    let count = 1600_u32;
    let mut data = Vec::new();
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + 2 * count).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16_u32.to_le_bytes());
    data.extend_from_slice(&1_u16.to_le_bytes());
    data.extend_from_slice(&1_u16.to_le_bytes());
    data.extend_from_slice(&8000_u32.to_le_bytes());
    data.extend_from_slice(&16000_u32.to_le_bytes());
    data.extend_from_slice(&2_u16.to_le_bytes());
    data.extend_from_slice(&16_u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&(2 * count).to_le_bytes());
    for i in 0..count {
        let sample = ((f64::from(i) * tone * std::f64::consts::TAU / 8000.).sin() * 4000.) as i16;
        data.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, data).unwrap();
}

fn has_notice(view: &Value, expected: &str) {
    let info = view["root"]["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["type"] == "Form.Description")
        .unwrap_or_else(|| panic!("No result: {view}"));
    assert!(
        info["props"]["text"].as_str().unwrap().contains(expected),
        "{info}"
    );
}

fn check_bytes(dir: &Path, name: &str, magic: &[u8]) -> PathBuf {
    let path = dir.join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    assert!(bytes.starts_with(magic) && bytes.len() > magic.len());
    path
}

#[test]
fn media_binary_exercises_seven_commands_and_real_outputs() {
    let configured = std::env::var_os("TEZBAR_PORT_TEST_FFMPEG").map(PathBuf::from);
    let Some(ffmpeg) = configured.filter(|path| path.is_absolute() && path.is_file()) else {
        assert!(
            std::env::var_os("TEZBAR_REQUIRE_MEDIA_TESTS").is_none(),
            "FFmpeg test prerequisite is missing"
        );
        eprintln!(
            "Skipping the FFmpeg integration scenario. Set TEZBAR_PORT_TEST_FFMPEG to run it."
        );
        return;
    };
    let prefs = json!({"ffmpeg_path":ffmpeg});
    let mut host = Host::start(MEDIA, "media-converter", &[], &[]);
    let dir = host.dir.path().to_path_buf();
    let image = dir.join("sample QR & squares.png");
    std::fs::write(
        &image,
        png(image::GrayImage::from_pixel(48, 32, image::Luma([170]))),
    )
    .unwrap();
    let one = dir.join("tone 440.wav");
    let two = dir.join("tone 880.wav");
    wave(&one, 440.);
    wave(&two, 880.);

    let create = host.launch("presets", "presets", &prefs);
    let new = action(&create, "Create Preset");
    assert_eq!(
        host.invoke("presets", &new, json!({}))["root"]["type"],
        "Form"
    );
    let presets = host.invoke(
        "presets",
        "save",
        json!({"name":"Synthetic PNG to JPG","format":"jpg","quality":"82"}),
    );
    let preset = presets["root"]["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["props"]["title"] == "Synthetic PNG to JPG")
        .unwrap();
    let preset_id = preset["props"]["id"].clone();

    let test_prefs = host.launch("convert", "convert", &prefs);
    assert_eq!(test_prefs["root"]["type"], "Form");
    let view = host.invoke(
        "convert",
        "submit",
        json!({"files":[image],"format":"png","preset":preset_id}),
    );
    has_notice(&view, "Saved:");
    check_bytes(&dir, "sample QR & squares-converted.jpg", &[0xff, 0xd8]);

    host.launch("merge", "merge", &prefs);
    let view = host.invoke("merge", "submit", json!({"files":[one,two],"format":"wav"}));
    has_notice(&view, "Saved:");
    let merged = check_bytes(&dir, "tone 440-merged.wav", b"RIFF");
    assert!(std::fs::metadata(&merged).unwrap().len() > 6000);

    host.launch("inspect", "inspect", &prefs);
    let view = host.invoke("inspect", "submit", json!({"files":[merged]}));
    assert_eq!(view["root"]["type"], "List", "{view}");
    assert!(view.to_string().contains("pcm_s16le"));

    host.launch("edit", "edit", &prefs);
    let view = host.invoke(
        "edit",
        "submit",
        json!({"files":[image],"format":"png","edit":"resize","parameter":"24:16"}),
    );
    has_notice(&view, "Saved:");
    let output = check_bytes(&dir, "sample QR & squares-edited.png", b"\x89PNG");
    let output = image::open(output).unwrap();
    assert_eq!((output.width(), output.height()), (24, 16));

    let history = host.launch("history", "history", &prefs);
    assert_eq!(history["root"]["children"].as_array().unwrap().len(), 3);
    let retry = action(&history, "Run Again");
    let view = host.invoke("history", &retry, json!({}));
    assert!(
        view["message"].as_str().unwrap().contains("edited-1.png"),
        "{view}"
    );
    check_bytes(&dir, "sample QR & squares-edited-1.png", b"\x89PNG");

    let view = host.invoke(
        "convert",
        "submit",
        json!({"files":[one],"format":"flac","enqueue":true}),
    );
    has_notice(&view, "Added to Conversion Queue.");
    let pending = host.launch("queue", "queue", &prefs);
    assert!(pending.to_string().contains("Pending"));
    let run = action(&pending, "Run Pending Jobs");
    let start = host.invoke("queue", &run, json!({}));
    assert!(
        start["message"].as_str().unwrap().contains("Queue started"),
        "{start}"
    );
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let refresh = host.invoke("queue", "refresh", json!({}));
        if refresh.to_string().contains("Completed") {
            break;
        }
        assert!(
            Instant::now() < until && !refresh.to_string().contains("Failed"),
            "{refresh}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    check_bytes(&dir, "tone 440-converted.flac", b"fLaC");
    let clear = host.invoke("queue", "clear", json!({}));
    assert!(clear.to_string().contains("No queued jobs"));
}
