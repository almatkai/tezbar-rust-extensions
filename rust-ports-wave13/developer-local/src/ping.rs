//! Ping: runs the system `ping` three times against one host and shows the result.
use crate::code_block;
use serde_json::{json, Value};
use std::{net::Ipv6Addr, path::PathBuf, process::Stdio, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::{Host, Url};

const COUNT: usize = 3;
/// Three unanswered probes take about twelve seconds, plus the name lookup.
const TIME_LIMIT: Duration = Duration::from_secs(25);

/// A host name or address that is safe as a `ping` argument: it cannot start with `-` or `/`
/// and holds no spaces, quotes or shell characters. A pasted web address gives its host.
fn target(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Type a domain or an IP address to ping.".into());
    }
    let bad = || format!("\"{}\" is not a valid domain or IP address.", ui::clean_line(input, 100));
    let host = if input.contains("://") {
        let url = Url::parse(input).map_err(|_| bad())?;
        url.host_str().ok_or_else(bad)?.to_owned()
    } else {
        input.to_owned()
    };
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(&host);
    if let Ok(address) = bare.parse::<Ipv6Addr>() {
        return Ok(address.to_string());
    }
    let name = match Host::parse(&host).map_err(|_| bad())? {
        Host::Ipv4(address) => return Ok(address.to_string()),
        Host::Ipv6(address) => return Ok(address.to_string()),
        Host::Domain(name) => name,
    };
    let labels = name.strip_suffix('.').unwrap_or(&name);
    let valid = labels.len() <= 253
        && labels.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    if valid { Ok(name) } else { Err(bad()) }
}

#[derive(Debug, Default, PartialEq)]
struct Outcome {
    times: Vec<f64>,
    sent: usize,
    range: Option<(f64, f64, f64)>,
}

impl Outcome {
    fn alive(&self) -> bool {
        !self.times.is_empty() || self.range.is_some()
    }

    fn loss(&self) -> f64 {
        match (self.sent, self.times.len()) {
            (0, _) | (_, 0) if !self.alive() => 100.0,
            (sent, answered) if sent > answered && answered > 0 => {
                (sent - answered) as f64 * 100.0 / sent as f64
            }
            _ => 0.0,
        }
    }

    /// Minimum, maximum and average, as reported or else worked out from the replies.
    fn spread(&self) -> (f64, f64, f64) {
        self.range.unwrap_or_else(|| {
            let average = self.times.iter().sum::<f64>() / self.times.len().max(1) as f64;
            let low = self.times.iter().copied().fold(f64::INFINITY, f64::min);
            let high = self.times.iter().copied().fold(0.0, f64::max);
            (if low.is_finite() { low } else { 0.0 }, high, average)
        })
    }

    fn deviation(&self) -> f64 {
        let count = self.times.len().max(1) as f64;
        let mean = self.times.iter().sum::<f64>() / count;
        (self.times.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / count).sqrt()
    }
}

/// Every `= 12` or `< 1` in a line: where it starts, its value, and whether a unit follows.
fn numbers(line: &str) -> Vec<(usize, f64, bool)> {
    line.char_indices()
        .filter(|(_, c)| matches!(c, '=' | '<'))
        .filter_map(|(at, _)| {
            let rest = line.get(at + 1..)?.trim_start();
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
            let value = rest.get(..end)?.trim_end_matches('.').parse().ok()?;
            let unit = rest.get(end..)?.trim_start().chars().next().is_some_and(char::is_alphabetic);
            Some((at, value, unit))
        })
        .collect()
}

/// Windows translates its output, so words are ignored: only `TTL=`, the `=` signs, the
/// numbers and the units are used. A "host unreachable" answer has none of them and does not
/// count as a reply, although Windows adds it to its "received" total.
fn parse_windows(output: &str) -> Outcome {
    let mut result = Outcome { sent: COUNT, ..Outcome::default() };
    let mut totals = false;
    for line in output.lines() {
        let found = numbers(line);
        // `ß` and friends change length in upper case; ASCII case folding keeps the offsets.
        if let Some(ttl) = line.to_ascii_uppercase().find("TTL") {
            let time = found.iter().rfind(|(at, _, unit)| *at < ttl && *unit);
            result.times.extend(time.map(|(_, value, _)| *value));
            continue;
        }
        match found.as_slice() {
            [(_, sent, false), (_, _, false), (_, _, false), ..] if !totals => {
                result.sent = *sent as usize;
                totals = true;
            }
            [(_, low, true), (_, high, true), (_, average, true)] if totals => {
                result.range = Some((*low, *high, *average));
            }
            // IPv6 replies carry a time but no TTL.
            [(_, time, true)] if !totals => result.times.push(*time),
            _ => {}
        }
    }
    result
}

/// macOS and Linux output, which is not translated.
fn parse_unix(output: &str) -> Outcome {
    let mut result = Outcome { sent: COUNT, ..Outcome::default() };
    for line in output.lines() {
        if let Some((_, rest)) = line.split_once("time=") {
            result.times.extend(rest.split_whitespace().next().and_then(|t| t.parse::<f64>().ok()));
        } else if let Some((sent, _)) = line.split_once(" packets transmitted") {
            result.sent = sent.trim().parse().unwrap_or(COUNT);
        } else if let Some((_, rest)) = line.split_once("min/avg/max").and_then(|(_, r)| r.split_once('=')) {
            let values: Vec<f64> = rest.trim().split(['/', ' ']).map_while(|v| v.parse().ok()).collect();
            if let [low, average, high, ..] = values[..] {
                result.range = Some((low, high, average));
            }
        }
    }
    result
}

/// `ping.exe` writes in the console code page of the system, for example 866 in Russia.
#[cfg(windows)]
fn decode(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let length = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both pointers are valid for the lengths given, and one byte never decodes to
    // more than one UTF-16 unit in an OEM code page, so `wide` is large enough.
    let written = unsafe {
        MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), length)
    };
    wide.truncate(usize::try_from(written).unwrap_or(0));
    String::from_utf16_lossy(&wide)
}

#[cfg(not(windows))]
fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The system's own program by full path, so that nothing else called `ping` is started.
fn program() -> PathBuf {
    #[cfg(feature = "fixture-network")]
    if let Some(fake) = std::env::var_os("TEZBAR_PORT_FIXTURE_PING") {
        return fake.into();
    }
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join("System32").join("ping.exe")
    } else if cfg!(target_os = "macos") {
        "/sbin/ping".into()
    } else {
        "ping".into()
    }
}

async fn ping(host: &str) -> Result<String, String> {
    let mut command = tokio::process::Command::new(program());
    if cfg!(target_os = "macos") && host.contains(':') {
        command = tokio::process::Command::new("/sbin/ping6");
    }
    command
        .arg(if cfg!(windows) { "-n" } else { "-c" })
        .arg(COUNT.to_string())
        .arg(host)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(TIME_LIMIT, command.output())
        .await
        .map_err(|_| "Ping took too long and was stopped.")?
        .map_err(|_| "The system ping program could not be started.")?;
    let mut bytes = output.stdout;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        bytes = output.stderr;
    }
    Ok(decode(&bytes))
}

fn milliseconds(value: f64) -> String {
    let text = format!("{value:.2}");
    format!("{} ms", text.trim_end_matches('0').trim_end_matches('.'))
}

fn label(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

fn metadata(host: &str, result: &Outcome) -> Value {
    let (text, colour) = if result.alive() { ("Yes", "green") } else { ("No", "red") };
    let tag = ui::node("Detail.Metadata.TagList.Item", json!({"text": text, "color": colour}), vec![]);
    let mut rows = vec![
        label("Host", host),
        ui::node("Detail.Metadata.TagList", json!({"title": "Alive"}), vec![tag]),
        label("Packet loss", &format!("{:.0}%", result.loss())),
    ];
    if result.alive() {
        let (low, high, average) = result.spread();
        rows.push(label("Average", &milliseconds(average)));
        rows.push(label("Fastest", &milliseconds(low)));
        rows.push(label("Slowest", &milliseconds(high)));
        rows.push(label("Standard deviation", &milliseconds(result.deviation())));
    }
    ui::node("Detail.Metadata", json!({}), rows)
}

async fn show(payload: &Value, state: &mut Value) -> Value {
    let input = ui::text(&payload["argumentValues"], "domain");
    let mut view = ui::View::default();
    let mut root = match target(input) {
        Err(reason) => {
            let text = format!("# Nothing to ping\n\n{}\n\nRun the command again with another host.", ui::escape_markdown(&reason));
            ui::node("Detail", json!({"markdown": text}), vec![])
        }
        Ok(host) => {
            let mut actions = vec![view.action("Ping Again", "again", Value::Null)];
            let name = ui::escape_markdown(&host);
            match ping(&host).await {
                Err(reason) => ui::node(
                    "Detail",
                    json!({"markdown": format!("# Could not ping {name}\n\n{reason}"), "actionIds": actions}),
                    vec![],
                ),
                Ok(output) => {
                    let result = if cfg!(windows) { parse_windows(&output) } else { parse_unix(&output) };
                    let output = ui::bounded(output.trim(), 16_000);
                    actions.push(view.action("Copy Output", "copy", output.as_str()));
                    let heading = if result.alive() { "answers" } else { "does not answer" };
                    let markdown = format!("# {name} {heading}\n\n{}", code_block(&output, 16_000));
                    let mut root =
                        ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
                    root["metadata"] = metadata(&host, &result);
                    root
                }
            }
        }
    };
    root["props"]["navigationTitle"] = json!(ui::clean_line(input, 100));
    let mut reply = view.finish(state, "Ping", root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(payload, state).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::checked(
                    sdk::copy(ctx, data.as_str().unwrap_or_default()).await?,
                    "Tezbar could not write to the clipboard",
                )?;
                Ok(sdk::no_view("Copied the ping output"))
            }
            _ => Ok(show(payload, state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_can_never_be_an_option_or_a_command() {
        let long = "a".repeat(64);
        let deep = "a.".repeat(200);
        for bad in [
            "", "  ", "-t", "-n 100", "/?", "/t", "--help", "a b", "a&calc", "a|b", "$(x)", "`x`", "a;b", "a\"b",
            "%PATH%", "example..com", "-a.example.com", "a.-b.com", "x-.com", "file:///etc/passwd", "https://",
            "a\nb", "😀 x", &long, &deep,
        ] {
            assert!(target(bad).is_err(), "{bad:?} was accepted as {:?}", target(bad));
        }
    }

    #[test]
    fn names_addresses_and_pasted_links_are_accepted() {
        for (input, host) in [
            (" example.com ", "example.com"),
            ("LOCALHOST", "localhost"),
            ("my_nas", "my_nas"),
            ("8.8.8.8", "8.8.8.8"),
            ("::1", "::1"),
            ("[2001:db8::1]", "2001:db8::1"),
            ("https://user@example.com:8080/a?b", "example.com"),
            ("http://[::1]/", "::1"),
            ("пример.рф", "xn--e1afmkfd.xn--p1ai"),
        ] {
            assert_eq!(target(input).as_deref(), Ok(host), "{input}");
        }
    }

    fn check(output: &str, times: &[f64], range: (f64, f64, f64), loss: f64) {
        let result = parse_windows(output);
        assert_eq!(result.times, times, "{output}");
        assert_eq!(result.range, Some(range), "{output}");
        assert_eq!(result.loss().round(), loss, "{output}");
        assert!(result.alive());
    }

    #[test]
    fn windows_output_is_read_in_any_language() {
        check(
            "Reply from 1.1.1.1: bytes=32 time=7ms TTL=57\nReply from 1.1.1.1: bytes=32 time<1ms TTL=57\nRequest timed out.\n\n    Packets: Sent = 3, Received = 2, Lost = 1 (33% loss),\nApproximate round trip times in milli-seconds:\n    Minimum = 0ms, Maximum = 7ms, Average = 3ms",
            &[7.0, 1.0], (0.0, 7.0, 3.0), 33.0,
        );
        check(
            "Ответ от 1.1.1.1: число байт=32 время=12мс TTL=57\nОтвет от 1.1.1.1: число байт=32 время=14мс TTL=57\nОтвет от 1.1.1.1: число байт=32 время=13мс TTL=57\n\n    Пакетов: отправлено = 3, получено = 3, потеряно = 0\n    (0% потерь)\nПриблизительное время приема-передачи в мс:\n    Минимальное = 12мсек, Максимальное = 14 мсек, Среднее = 13 мсек",
            &[12.0, 14.0, 13.0], (12.0, 14.0, 13.0), 0.0,
        );
        check(
            "Réponse de 1.1.1.1 : octets=32 temps=7 ms TTL=57\n    Paquets : envoyés = 3, reçus = 1, perdus = 2 (perte 66%),\n    Minimum = 7ms, Maximum = 7ms, Moyenne = 7ms",
            &[7.0], (7.0, 7.0, 7.0), 67.0,
        );
        check(
            "来自 1.1.1.1 的回复: 字节=32 时间=7ms TTL=57\n    数据包: 已发送 = 3，已接收 = 3，丢失 = 0 (0% 丢失)，\n    最短 = 7ms，最长 = 8ms，平均 = 7ms",
            &[7.0], (7.0, 8.0, 7.0), 67.0,
        );
        check(
            "Antwort von ::1: Zeit<1ms\nAntwort von ::1: Zeit<1ms\nAntwort von ::1: Zeit<1ms\n    Pakete: Gesendet = 3, Empfangen = 3, Verloren = 0\n    (0% Verlust),\n    Minimum = 0ms, Maximum = 0ms, Mittelwert = 0ms",
            &[1.0, 1.0, 1.0], (0.0, 0.0, 0.0), 0.0,
        );
    }

    #[test]
    fn unreachable_and_unknown_hosts_are_not_alive() {
        for output in [
            "Reply from 192.168.1.2: Destination host unreachable.\n    Packets: Sent = 3, Received = 3, Lost = 0 (0% loss),",
            "Request timed out.\n    Packets: Sent = 3, Received = 0, Lost = 3 (100% loss),",
            "Ping request could not find host nope.invalid. Please check the name and try again.",
            "",
            "= < = <999999999999999999999999999999999999ms TTL",
        ] {
            let result = parse_windows(output);
            assert!(!result.alive() || output.starts_with('='), "{output}");
            if !result.alive() {
                assert_eq!(result.loss(), 100.0, "{output}");
            }
        }
    }

    #[test]
    fn unix_output_is_read() {
        let result = parse_unix("64 bytes from 1.1.1.1: icmp_seq=0 ttl=57 time=7.125 ms\n64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=9 ms\n\n3 packets transmitted, 2 packets received, 33.3% packet loss\nround-trip min/avg/max/stddev = 7.125/8.062/9.000/0.900 ms");
        assert_eq!(result.times, [7.125, 9.0]);
        assert_eq!(result.range, Some((7.125, 9.0, 8.062)));
        assert_eq!(result.loss().round(), 33.0);
        assert!(!parse_unix("3 packets transmitted, 0 packets received, 100.0% packet loss").alive());
    }

    #[test]
    fn deviation_and_formatting() {
        let result = Outcome { times: vec![2.0, 4.0], sent: 3, range: None };
        assert_eq!(result.deviation(), 1.0);
        assert_eq!(result.spread(), (2.0, 4.0, 3.0));
        assert_eq!(milliseconds(1.0), "1 ms");
        assert_eq!(milliseconds(1.505), "1.5 ms");
        assert_eq!(milliseconds(100.0), "100 ms");
    }

    #[cfg(windows)]
    #[test]
    fn the_system_program_is_used() {
        assert!(program().is_file());
    }
}
