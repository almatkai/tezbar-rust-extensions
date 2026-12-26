//! Geoping: pings one server in every region of Tailscale's relay network and compares the times.
use crate::kit::{self, After, App, Fault, Row, View};
use crate::{places, process};
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Tailscale's public list of its relays, which every client of it reads.
const RELAYS: &str = "https://controlplane.tailscale.com/derpmap/default";
/// Pings that run at the same time.
const AT_ONCE: usize = 16;

struct Regions;

struct Region {
    code: String,
    name: String,
    servers: Vec<Ipv4Addr>,
}

/// The regions that have a server with an address of their own.
fn regions(map: &Value) -> Option<Vec<Region>> {
    let read = |region: &Value| {
        // The address becomes an argument of a program, so only a real one is let in.
        let servers: Vec<Ipv4Addr> = kit::array(&region["Nodes"]).iter().filter_map(|node| node["IPv4"].as_str()?.parse().ok()).filter(|ip: &Ipv4Addr| !ip.is_private() && !ip.is_loopback() && !ip.is_unspecified()).collect();
        let (code, name) = (kit::line(&region["RegionCode"]), kit::line(&region["RegionName"]));
        (!servers.is_empty() && !name.is_empty()).then_some(Region { code: code.to_uppercase(), name, servers })
    };
    Some(map["Regions"].as_object()?.values().take(200).filter_map(read).collect())
}

/// The time in milliseconds from the output of `ping`. The words differ with the language of
/// Windows ("time=12ms", "Zeit<1ms", "время=12мс"), so the number is found by its place: macOS
/// writes it after "time=", Windows directly before "TTL=".
fn milliseconds(output: &str) -> Option<f64> {
    let number = |text: &str| {
        let digits: String = text.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        digits.parse::<f64>().ok()
    };
    for line in output.lines() {
        if let Some((before, _)) = line.split_once("TTL=") {
            let place = before.rfind(['=', '<'])?;
            return number(before.get(place + 1..)?.trim_start());
        }
        if let Some((_, after)) = line.split_once("time=") {
            return number(after);
        }
    }
    None
}

async fn ping(program: std::path::PathBuf, server: Ipv4Addr) -> Option<f64> {
    let address = server.to_string();
    // One packet, and at most three seconds for the answer.
    let args = if cfg!(windows) { ["-n", "1", "-w", "3000", &address] } else { ["-c", "1", "-W", "3000", &address] };
    let output = process::run(&program, &args, places::home(), Duration::from_secs(6)).await.ok()?;
    // Windows also calls it a success when a router answered that the server is unreachable.
    milliseconds(&output.stdout).filter(|_| output.success)
}

fn pick(servers: &[Ipv4Addr]) -> Option<Ipv4Addr> {
    let mut byte = [0u8; 1];
    let _ = getrandom::fill(&mut byte);
    servers.get(usize::from(byte[0]) % servers.len().max(1)).copied()
}

fn sentence(row: &Value) -> String {
    format!("Server: {} ({}) - Latency: {}", kit::text(row, "name"), kit::text(row, "code"), latency(row))
}

fn latency(row: &Value) -> String {
    row["ms"].as_f64().map_or("Unreachable".into(), |ms| format!("{ms:.0}ms"))
}

impl App for Regions {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"primary": kit::setting(payload, "primaryAction").unwrap_or("refresh")})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let program = places::ping().ok_or_else(|| Fault::titled("Ping Not Found", "This computer has no ping program in its usual place."))?;
        let regions = regions(&kit::fetch(RELAYS, "Tailscale").await?).filter(|found| !found.is_empty()).ok_or_else(|| kit::unreadable("Tailscale"))?;
        let work = |region: Region| {
            let program = program.clone();
            async move {
                let ms = match pick(&region.servers) {
                    Some(server) => ping(program, server).await,
                    None => None,
                };
                (ms, json!({"code": region.code, "name": region.name, "ms": ms}))
            }
        };
        let mut found = kit::fan_out(regions, AT_ONCE, work).await;
        found.sort_by(|a, b| a.0.unwrap_or(f64::MAX).total_cmp(&b.0.unwrap_or(f64::MAX)));
        screen["rows"] = found.into_iter().map(|(_, row)| row).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut items = vec![];
        for row in kit::array(&screen["rows"]) {
            let line = sentence(row);
            let mut actions = vec![("refresh", kit::refresh(view)), ("copy", kit::copy(view, "Copy Result", &line, "Result copied")), ("paste", view.action("Paste Result", "paste", line))];
            // The one from the settings comes first; the others keep their order.
            actions.sort_by_key(|(name, _)| screen["primary"] != *name);
            let (sign, colour) = match row["ms"].as_f64() {
                None => ("▁", "red"),
                Some(ms) if ms < 100.0 => ("▇", "green"),
                Some(ms) if ms < 200.0 => ("▅", "yellow"),
                Some(ms) if ms < 300.0 => ("▃", "orange"),
                Some(_) => ("▂", "orange"),
            };
            let row = Row {
                id: kit::text(row, "code"),
                title: kit::text(row, "name"),
                subtitle: kit::text(row, "code"),
                icon: kit::icon(sign, colour),
                extras: vec![latency(row)],
                actions: actions.into_iter().map(|(_, id)| id).collect(),
                ..Row::default()
            };
            items.push(row.build());
        }
        ("Geoping".into(), kit::list(items, json!({"searchBarPlaceholder": "Search regions"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb == "paste" {
            kit::paste(ctx, data.as_str().unwrap_or_default()).await?;
            return Ok(After::Stay);
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Regions, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_in_every_language() {
        for (output, ms) in [
            ("64 bytes from 192.0.2.1: icmp_seq=0 ttl=53 time=12.345 ms", Some(12.345)),
            ("Reply from 192.0.2.1: bytes=32 time=12ms TTL=53", Some(12.0)),
            ("Antwort von 192.0.2.1: Bytes=32 Zeit<1ms TTL=53", Some(1.0)),
            ("Ответ от 192.0.2.1: число байт=32 время=210мс TTL=53", Some(210.0)),
            ("\u{fffd}\u{fffd} 192.0.2.1: \u{fffd}=32 \u{fffd}=7\u{fffd} TTL=53", Some(7.0)),
            ("Reply from 192.0.2.9: Destination host unreachable.", None),
            ("Request timed out.\r\n TTL=", None),
            ("", None),
        ] {
            assert_eq!(milliseconds(output), ms, "{output}");
        }
    }

    #[test]
    fn only_real_addresses_are_pinged() {
        let map = json!({"Regions": {
            "1": {"RegionCode": "nyc", "RegionName": "New York", "Nodes": [{"IPv4": "192.0.2.1"}, {"IPv4": "-f 1.1.1.1"}, {"IPv4": "127.0.0.1"}, {"IPv4": "10.0.0.1"}, 5]},
            "2": {"RegionCode": "x", "RegionName": "Nowhere", "Nodes": [{"IPv4": "none"}]}, "3": null,
        }});
        let found = regions(&map).unwrap();
        assert_eq!((found.len(), found[0].code.as_str(), found[0].servers.clone()), (1, "NYC", vec![Ipv4Addr::new(192, 0, 2, 1)]));
        assert!(regions(&json!([])).is_none());
        assert_eq!((pick(&[]), pick(&found[0].servers)), (None, Some(Ipv4Addr::new(192, 0, 2, 1))));
    }
}
