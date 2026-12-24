use crate::{
    copy, effect, empty, fixture_service, granted, list, route, row, text, View, ACTION, REFRESH,
    RUN,
};
use reqwest::{redirect, Client, Url};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Mutex;
use uuid::Uuid;

const TITLE: &str = "Show IP Address";
const TRAY: &str = "myip";
const INTERFACES: &str = "host.network.listInterfaces";
const FIXTURE_ORIGIN: &str = "TEZBAR_MYIP_FIXTURE_ORIGIN";

#[derive(Default)]
pub struct Adapter {
    tray: Arc<Mutex<Tray>>,
    background: std::sync::Mutex<Option<ExtensionContext>>,
}

#[derive(Clone, Default)]
struct Tray {
    generation: Option<Uuid>,
    public_fetched: Option<Instant>,
    selection: Option<String>,
    actions: serde_json::Map<String, Value>,
    addresses: Vec<(String, IpAddr)>,
}

fn endpoint(service: &str, path: &str, fixture_path: &str) -> Result<Url, String> {
    let Ok(origin) = std::env::var(FIXTURE_ORIGIN) else {
        return Url::parse(&format!("https://{service}/{path}"))
            .map_err(|_| "Invalid provider URL".into());
    };
    let origin = Url::parse(&origin).map_err(|_| "Invalid fixture origin")?;
    let is_loopback = origin
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    if !is_loopback
        || origin.scheme() != "http"
        || origin.port().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || origin.path() != "/"
    {
        return Err("Fixture origin requires numeric loopback HTTP and an explicit port".into());
    }
    origin
        .join(fixture_path)
        .map_err(|_| "Invalid fixture route".into())
}

async fn fetch(url: Url, limit: usize) -> Result<String, String> {
    static HTTPS: OnceLock<Result<Client, String>> = OnceLock::new();
    static LOOPBACK: OnceLock<Result<Client, String>> = OnceLock::new();
    let fixture = url.scheme() == "http";
    let client = (if fixture { &LOOPBACK } else { &HTTPS })
        .get_or_init(|| {
            let builder = Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(redirect::Policy::none())
                .user_agent("Tezbar MyIP/0.1");
            (if fixture {
                builder.no_proxy()
            } else {
                builder.https_only(true)
            })
            .build()
            .map_err(|_| "Unable to initialize the IP service client".into())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "IP service unavailable")?
        .error_for_status()
        .map_err(|_| "IP service returned an error")?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read IP service response")?
    {
        if bytes.len() + chunk.len() > limit {
            return Err("IP service response exceeds its size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "IP service response was not UTF-8".into())
}

async fn public(service: &str, fixture: &str, v4: bool) -> Option<IpAddr> {
    let body = fetch(endpoint(service, "", fixture).ok()?, 128)
        .await
        .ok()?;
    let ip: IpAddr = body.trim().parse().ok()?;
    (ip.is_ipv4() == v4 && valid(ip)).then_some(ip)
}

fn valid(ip: IpAddr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast()
}

async fn local(ctx: &ExtensionContext) -> Result<Vec<IpAddr>, String> {
    if granted(ctx, INTERFACES) {
        let reply = fixture_service(ctx, INTERFACES, json!({})).await?;
        return serde_json::from_value(reply)
            .map_err(|_| "Invalid local interface inventory".into());
    }
    // Local fixture runs never inspect the machine's real interfaces.
    if std::env::var_os(FIXTURE_ORIGIN).is_some() {
        return Ok(vec![]);
    }
    if_addrs::get_if_addrs()
        .map(|interfaces| interfaces.iter().map(|interface| interface.ip()).collect())
        .map_err(|_| "Local network interfaces are unavailable".into())
}

async fn public_addresses() -> Vec<(String, IpAddr)> {
    let (v4, v6) = tokio::join!(
        public("api.ipify.org", "ipv4", true),
        public("api6.ipify.org", "ipv6", false),
    );
    let mut rows = Vec::new();
    rows.extend(v4.map(|ip| ("Public IPv4".into(), ip)));
    rows.extend(v6.map(|ip| ("Public IPv6".into(), ip)));
    rows
}

async fn local_addresses(ctx: &ExtensionContext) -> Result<Vec<(String, IpAddr)>, String> {
    let mut local = local(ctx).await?;
    local.retain(|ip| valid(*ip));
    local.sort_unstable();
    local.dedup();
    Ok(local
        .into_iter()
        .take(48)
        .map(|ip| {
            (
                if ip.is_ipv4() {
                    "Local IPv4".into()
                } else {
                    "Local IPv6".into()
                },
                ip,
            )
        })
        .collect())
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut addresses, local) = tokio::join!(public_addresses(), local_addresses(ctx));
    let local_error = local.as_ref().err().cloned();
    addresses.extend(local.unwrap_or_default());
    let mut view = View::default();
    let refresh = view.action("Refresh IP Addresses", "refresh", Value::Null);
    let mut rows = vec![];
    for (label, ip) in addresses {
        let copy = view.action("Copy Address", "copy", json!(ip));
        let mut actions = vec![copy];
        if label.starts_with("Public") {
            actions.push(view.action("Look Up IP Location", "lookup", json!(ip)));
        }
        actions.push(refresh.clone());
        rows.push(row(
            &format!("{label}:{ip}"),
            &ip.to_string(),
            &label,
            actions,
        ));
    }
    for label in ["Public IPv4", "Public IPv6"] {
        if !rows.iter().any(|item| item["props"]["subtitle"] == label) {
            rows.push(row(
                label,
                label,
                "Unavailable from ipify",
                vec![refresh.clone()],
            ));
        }
    }
    if let Some(message) = local_error {
        rows.push(row("local-error", &message, "", vec![refresh]));
    }
    Ok(view.finish(state, TITLE, list("", "IP addresses", rows)))
}

async fn lookup(state: &mut Value, ip: IpAddr) -> CoreResult {
    let url = endpoint("ipapi.co", &format!("{ip}/json/"), &format!("lookup/{ip}"))?;
    let reply = fetch(url, 32 * 1024).await;
    let mut view = View::default();
    let back = view.action("Back to IP Addresses", "back", Value::Null);
    let refresh = view.action("Refresh Lookup", "lookup", json!(ip));
    let open = view.action(
        "Open Lookup in Browser",
        "open",
        json!(format!("https://ipapi.co/?q={ip}")),
    );
    let mut rows = vec![row(
        "back",
        &ip.to_string(),
        "Back to IP Addresses",
        vec![back, refresh.clone(), open.clone()],
    )];
    let data = reply.and_then(|body| {
        serde_json::from_str::<Value>(&body).map_err(|_| "Invalid IP lookup response".into())
    });
    if let Ok(object) = &data {
        let same_ip = object["ip"]
            .as_str()
            .and_then(|address| address.parse::<IpAddr>().ok())
            == Some(ip);
        if object["error"] != true && same_ip {
            for (key, label) in [
                ("network", "Network"),
                ("version", "IP Version"),
                ("city", "City"),
                ("region", "Region"),
                ("region_code", "Region Code"),
                ("country_name", "Country"),
                ("country_code", "Country Code"),
                ("postal", "Postal Code"),
                ("in_eu", "European Union"),
                ("latitude", "Latitude"),
                ("longitude", "Longitude"),
                ("timezone", "Time Zone"),
                ("utc_offset", "UTC Offset"),
                ("country_calling_code", "Calling Code"),
                ("currency", "Currency"),
                ("languages", "Languages"),
                ("country_area", "Country Area"),
                ("country_population", "Population"),
                ("asn", "ASN"),
                ("org", "Organization"),
            ] {
                let value = match &object[key] {
                    Value::String(value) if !value.is_empty() => value.clone(),
                    value @ (Value::Bool(_) | Value::Number(_)) => value.to_string(),
                    _ => continue,
                };
                if value.len() > 512 || value.chars().any(char::is_control) {
                    continue;
                }
                let copy = view.action("Copy Value", "copy", json!(value));
                rows.push(row(
                    key,
                    label,
                    &value,
                    vec![copy, refresh.clone(), open.clone()],
                ));
            }
        }
    }
    if rows.len() == 1 {
        rows.push(empty("IP location data is unavailable"));
    }
    state["lookup"] = json!(ip);
    Ok(view.finish(state, "IP Lookup", list("", "IP location", rows)))
}

async fn publish_tray(ctx: &ExtensionContext, tray: &mut Tray) -> CoreResult {
    let mut actions = serde_json::Map::new();
    let mut items = vec![
        json!({"id":"open","title":"Show IP Address","commandName":"index"}),
        json!({"id":"refresh","title":"Refresh IP Addresses"}),
        json!({"id":"remove","title":"Remove IP from Menu Bar"}),
    ];
    let mut choices = vec![];
    let mut title = "MyIP".to_owned();
    let chosen = tray
        .selection
        .as_ref()
        .and_then(|selected| {
            tray.addresses.iter().find(|(label, ip)| {
                (label.starts_with("Public") && label == selected)
                    || format!("{label}:{ip}") == *selected
            })
        })
        .or_else(|| tray.addresses.first());
    for (label, ip) in &tray.addresses {
        let selected = chosen.is_some_and(|pair| pair.0 == *label && pair.1 == *ip);
        if selected {
            title = ip.to_string();
        }
        let copy = Uuid::new_v4().to_string();
        let choose = Uuid::new_v4().to_string();
        actions.insert(copy.clone(), json!({"copy":ip}));
        let selection = if label.starts_with("Public") {
            label.clone()
        } else {
            format!("{label}:{ip}")
        };
        actions.insert(choose.clone(), json!({"select":selection}));
        let item_title = format!("{label} · {ip}");
        items.push(json!({"id":copy,"title":item_title}));
        choices.push(json!({"id":choose,"title":item_title,"checked":selected}));
    }
    if !choices.is_empty() {
        items.push(
            json!({"id":"display","title":"Show in Menu Bar","kind":"submenu","items":choices}),
        );
    }
    effect(
        ctx,
        "host.tray.set",
        json!({"resourceId":TRAY,"title":title,"items":items}),
    )
    .await?;
    tray.actions = actions;
    Ok(sdk::unchanged())
}

async fn refresh_tray(ctx: &ExtensionContext, tray: &mut Tray, force: bool) -> CoreResult {
    let local = match local_addresses(ctx).await {
        Ok(local) => local,
        Err(_) => tray
            .addresses
            .iter()
            .filter(|(label, _)| label.starts_with("Local"))
            .cloned()
            .collect(),
    };
    let local_changed = !tray
        .addresses
        .iter()
        .filter(|(label, _)| label.starts_with("Local"))
        .eq(local.iter());
    let stale = tray
        .public_fetched
        .is_none_or(|fetched| fetched.elapsed() >= Duration::from_secs(15 * 60));
    if force || stale || local_changed {
        let mut updated = tray.clone();
        updated.addresses = public_addresses().await;
        updated.public_fetched = (!updated.addresses.is_empty()).then(Instant::now);
        updated.addresses.extend(local);
        publish_tray(ctx, &mut updated).await?;
        *tray = updated;
    }
    Ok(sdk::unchanged())
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.myip"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            &["index", "menubar"]
        } else {
            &["index"]
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            *self.background.lock().unwrap() = Some(ctx.clone());
            Ok(json!({"ready":true}))
        })
    }

    fn shutdown<'a>(&'a self, _: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.background.lock().unwrap().take();
            Ok(json!({}))
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        request: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if command == "menubar" {
                if op == RUN {
                    if !ctx.platform.contains("apple") {
                        return Err("IP in Menu Bar requires macOS".into());
                    }
                    let mut tray = self.tray.lock().await;
                    refresh_tray(ctx, &mut tray, true).await?;
                    if tray.generation.is_none() {
                        let generation = Uuid::new_v4();
                        let context = self
                            .background
                            .lock()
                            .unwrap()
                            .clone()
                            .ok_or("Missing background context")?;
                        let worker = context.clone();
                        let state = self.tray.clone();
                        context.spawn(async move {
                            loop {
                                tokio::time::sleep(Duration::from_secs(30)).await;
                                let mut tray = state.lock().await;
                                if tray.generation != Some(generation) {
                                    break;
                                }
                                let _ = refresh_tray(&worker, &mut tray, false).await;
                            }
                        })?;
                        tray.generation = Some(generation);
                    }
                    return Ok(sdk::no_view("MyIP is available in the menu bar"));
                }
                return Ok(sdk::unchanged());
            }
            match op {
                RUN => show(ctx, state).await,
                REFRESH => {
                    if let Ok(ip) = serde_json::from_value(state["lookup"].clone()) {
                        lookup(state, ip).await
                    } else {
                        show(ctx, state).await
                    }
                }
                ACTION => {
                    let action = route(state, request)?;
                    match text(action, "operation") {
                        "refresh" | "back" => {
                            state["lookup"] = Value::Null;
                            show(ctx, state).await
                        }
                        "copy" => copy(ctx, &action["data"]).await,
                        "lookup" => {
                            let ip = serde_json::from_value(action["data"].clone())
                                .map_err(|_| "Invalid lookup address")?;
                            lookup(state, ip).await
                        }
                        "open" => {
                            effect(ctx, "host.shell.open", json!({"target":action["data"]})).await
                        }
                        _ => Err("Unknown address action".into()),
                    }
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["resourceId"] != TRAY {
                return Err("Unknown tray resource".into());
            }
            let mut tray = self.tray.lock().await;
            if tray.generation.is_none() {
                return Err("Tray action is no longer available".into());
            }
            match text(params, "actionId") {
                "refresh" => refresh_tray(ctx, &mut tray, true).await,
                "remove" => {
                    let result =
                        effect(ctx, "host.tray.remove", json!({"resourceId":TRAY})).await?;
                    *tray = Tray::default();
                    Ok(result)
                }
                id => {
                    let data = tray
                        .actions
                        .get(id)
                        .ok_or("Tray action is no longer available")?;
                    if let Some(selection) = data["select"].as_str() {
                        let mut updated = tray.clone();
                        updated.selection = Some(selection.into());
                        publish_tray(ctx, &mut updated).await?;
                        *tray = updated;
                        Ok(sdk::unchanged())
                    } else {
                        copy(ctx, &data["copy"]).await
                    }
                }
            }
        })
    }
}
