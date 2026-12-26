//! The saved wallets, and the value of a chosen one in the menu bar.
use super::api::{self, Zerion};
use crate::{
    kit::{self, Fault},
    tray::{Menu, Source},
};
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "wallets";
const MOST: usize = 100;

/// Counts the changes, so that a list of wallets below another screen knows when it is old.
static CHANGES: AtomicU64 = AtomicU64::new(1);

pub fn version() -> u64 {
    CHANGES.load(Ordering::SeqCst)
}

fn sound(address: &str) -> bool {
    api::is_evm(address) || api::is_solana(address)
}

/// The saved addresses, and the one in the menu bar or "".
pub async fn saved(ctx: &ExtensionContext) -> Result<(Vec<String>, String), Fault> {
    let store = sdk::read_store(ctx, STORE).await?;
    let addresses = kit::array(&store["addresses"]).iter().filter_map(Value::as_str).filter(|address| sound(address)).map(str::to_owned).collect();
    Ok((addresses, Some(kit::text(&store, "bar")).filter(|address| sound(address)).unwrap_or_default().to_owned()))
}

pub async fn choose(ctx: &ExtensionContext, address: &str) -> Result<(), Fault> {
    let address = json!(address);
    kit::change(ctx, STORE, "bar", move |_| address).await?;
    CHANGES.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

pub async fn save(ctx: &ExtensionContext, address: String) -> Result<(), Fault> {
    let add = move |old: Value| {
        let mut all = kit::array(&old).to_vec();
        if !all.iter().any(|one| *one == address.as_str()) && all.len() < MOST {
            all.push(json!(address));
        }
        json!(all)
    };
    kit::change(ctx, STORE, "addresses", add).await?;
    CHANGES.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

pub async fn remove(ctx: &ExtensionContext, address: String) -> Result<(), Fault> {
    if saved(ctx).await?.1 == address {
        choose(ctx, "").await?;
    }
    kit::change(ctx, STORE, "addresses", move |old| json!(kit::array(&old).iter().filter(|one| **one != address.as_str()).collect::<Vec<_>>())).await?;
    CHANGES.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

pub struct WalletMenu;

impl Source for WalletMenu {
    const KEY: &'static str = "menu-bar-wallet";
    const NAME: &'static str = "Zerion";
    const EVERY: Duration = Duration::from_secs(300);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let zerion = Zerion::open(preferences).map_err(|fault| fault.message)?;
        let (addresses, bar) = saved(ctx).await.map_err(|fault| fault.message)?;
        let value = async { if bar.is_empty() { None } else { Some(zerion.portfolio(&bar).await) } };
        // A name is an extra: without it the address is shown.
        let names = kit::fan_out(addresses.clone(), 5, |address| async move { api::resolve(&address).await.ok().flatten().map(|one| one.name).filter(|name| !name.is_empty()) });
        let (value, names) = tokio::join!(value, names);
        let mut menu = Menu::default();
        (menu.title, menu.tooltip) = match value {
            None => ("No Address Selected".into(), "Zerion: no address selected".into()),
            Some(Ok(portfolio)) => (format!("${:.2}", portfolio.total), format!("Zerion: ${:.2}", portfolio.total)),
            Some(Err(fault)) => {
                // The choice of the wallet has to stay in the menu.
                menu.label(&format!("⚠ {}", fault.message));
                menu.separator();
                ("⚠".into(), format!("Zerion: {}", fault.message))
            }
        };
        menu.label("Select Address");
        if addresses.is_empty() {
            menu.label("No Saved Addresses");
        } else {
            for (address, name) in addresses.iter().zip(names) {
                menu.choice(&name.unwrap_or_else(|| api::short(address, 5, 6)), *address == bar, json!({"choose": address}));
            }
            menu.choice("No Address", bar.is_empty(), json!({"choose": ""}));
        }
        menu.separator();
        menu.action("Open Zerion in Browser", json!({"open": "https://app.zerion.io"}));
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        match data["open"].as_str() {
            Some(url) => ui::open_url(ctx, url).await.map(|_| ()),
            None => choose(ctx, kit::text(data, "choose")).await.map_err(|fault| fault.message),
        }
    }
}
