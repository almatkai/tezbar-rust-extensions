//! China IP Address: the address of this computer in its network, and the public one as a Chinese
//! website sees it.
use crate::kit::{self, App, Fault, Row, View};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const TAOBAO: &str = "https://www.taobao.com/help/getip.php";

/// The address in `ipCallback({ip:"1.2.3.4"})`.
fn seen(answer: &str) -> Option<Ipv4Addr> {
    let after = answer.split_once("ipCallback({ip:\"")?.1;
    after.split_once("\"})")?.0.parse().ok()
}

/// The address of the network card that leads outside. Connecting a UDP socket only chooses the
/// way; nothing is sent.
async fn nearby() -> Option<IpAddr> {
    if cfg!(feature = "fixture-network") {
        return Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)));
    }
    let socket = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
    socket.connect((Ipv4Addr::new(223, 5, 5, 5), 53)).await.ok()?;
    socket.local_addr().ok().map(|address| address.ip()).filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
}

struct ChinaIp;

impl App for ChinaIp {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (near, answer) = tokio::join!(nearby(), web::Request::get(TAOBAO).limit(64 * 1024).send());
        screen["local"] = json!(near.map(|ip| ip.to_string()));
        let (public, problem) = match answer {
            Ok(reply) if reply.ok() => (seen(&reply.text()).map(|ip| ip.to_string()), "Taobao gave no address. It tells it only to visitors from mainland China.".to_owned()),
            Ok(reply) => (None, format!("Taobao refused the question (HTTP {}). It answers only visitors from mainland China.", reply.status)),
            Err(message) => (None, message),
        };
        screen["public"] = json!(public);
        screen["problem"] = json!(problem);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = kit::refresh(view);
        let mut row = |id: &str, icon: Value, label: &str, otherwise: &str| {
            let address = kit::text(screen, id);
            let mut actions = vec![again.clone()];
            if !address.is_empty() {
                actions.insert(0, kit::copy(view, "Copy Address", address, "Copied the address"));
            }
            let (title, subtitle) = if address.is_empty() { ("Unknown", otherwise) } else { (address, "") };
            Row { id, title, subtitle, icon, extras: vec![label.into()], actions }.build()
        };
        let rows = vec![
            row("local", kit::icon("desktop", "blue"), "Local IP address", "This computer has no network connection"),
            row("public", kit::icon("globe", "green"), "Public IP address", kit::text(screen, "problem")),
        ];
        ("China IP Address".into(), kit::list(rows, json!({})))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&ChinaIp, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_read() {
        assert_eq!(seen("ipCallback({ip:\"114.114.114.114\"})"), Some(Ipv4Addr::new(114, 114, 114, 114)));
        for bad in ["", "ipCallback({ip:\"\"})", "ipCallback({ip:\"999.1.1.1\"})", "<html>地址</html>", "ipCallback({ip:\"1.1.1.1"] {
            assert_eq!(seen(bad), None, "{bad}");
        }
    }
}
