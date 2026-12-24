use super::domain;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::Path,
};
use tezbar_extension_sdk::ExtensionContext;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_WALLETS: usize = 128;
const MIGRATIONS: &[&str] = &[
    "legacyPackageStorage",
    "legacyRegistryStorage",
    "legacyRaycastStorage",
    "legacyOwnStorage",
    "legacyLocalStorage",
];

#[derive(Clone, Deserialize, Serialize)]
pub struct Entry {
    pub address: String,
    pub name: String,
    pub timestamp: u64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Store {
    entries: Vec<Entry>,
    legacy_imported: bool,
}

fn failed() -> String {
    "Could not read or save the portfolio. Existing data was preserved.".into()
}

fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(failed()),
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    if !exists(path)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes))
        .map_err(|_| failed())?;
    if bytes.len() > MAX_BYTES {
        return Err(failed());
    }
    Ok(Some(bytes))
}

fn import(ctx: &ExtensionContext, store: &mut Store) -> Result<bool, String> {
    if store.legacy_imported {
        return Ok(false);
    }
    for key in MIGRATIONS {
        let Some(path) = ctx.migration_paths.get(*key) else {
            continue;
        };
        let Some(bytes) = read(path)? else { continue };
        let shim: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&bytes).map_err(|_| failed())?;
        let Some(value) = shim.get("crypto_portfolio") else {
            continue;
        };
        let value: serde_json::Value =
            serde_json::from_str(value.as_str().ok_or_else(failed)?).map_err(|_| failed())?;
        let entries = value["ethereum"].as_object().ok_or_else(failed)?;
        let source = entries
            .iter()
            .map(|(key, value)| {
                let entry: Entry = serde_json::from_value(value.clone()).map_err(|_| failed())?;
                if key != &entry.address
                    || !domain::valid_address(&entry.address)
                    || entry.name.len() > 512
                {
                    return Err(failed());
                }
                Ok(entry)
            })
            .collect::<Result<Vec<_>, _>>()?;
        for entry in source {
            if !store
                .entries
                .iter()
                .any(|existing| existing.address.eq_ignore_ascii_case(&entry.address))
            {
                store.entries.push(entry);
            }
        }
        store.legacy_imported = true;
        return Ok(true);
    }
    Ok(false)
}

fn access<T>(
    ctx: &ExtensionContext,
    mutate: bool,
    f: impl FnOnce(&mut Vec<Entry>) -> T,
) -> Result<T, String> {
    let dir = &ctx.paths.data_dir;
    fs::create_dir_all(dir).map_err(|_| failed())?;
    let lock_path = dir.join("wallets.lock");
    exists(&lock_path)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|_| failed())?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|_| "Portfolio storage is busy. Try again.".to_owned())?;
    let path = dir.join("wallets.json");
    let mut store: Store = read(&path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| failed()))
        .transpose()?
        .unwrap_or_default();
    if store.entries.len() > MAX_WALLETS {
        return Err(failed());
    }
    let migrated = import(ctx, &mut store)?;
    let value = f(&mut store.entries);
    if mutate || migrated {
        if store.entries.len() > MAX_WALLETS {
            return Err("The portfolio holds 128 addresses.".into());
        }
        let bytes = serde_json::to_vec(&store).map_err(|_| failed())?;
        if bytes.len() > MAX_BYTES {
            return Err(failed());
        }
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| failed())?;
        file.write_all(&bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| failed())?;
        file.persist(path).map_err(|_| failed())?;
    }
    Ok(value)
}

pub fn entries(ctx: &ExtensionContext) -> Result<Vec<Entry>, String> {
    access(ctx, false, |entries| entries.clone())
}

pub fn put(ctx: &ExtensionContext, entry: Entry) -> Result<(), String> {
    access(ctx, true, |entries| {
        if let Some(current) = entries
            .iter_mut()
            .find(|current| current.address.eq_ignore_ascii_case(&entry.address))
        {
            *current = entry;
        } else {
            entries.push(entry);
        }
    })
}

pub fn remove(ctx: &ExtensionContext, address: &str) -> Result<(), String> {
    access(ctx, true, |entries| {
        entries.retain(|entry| !entry.address.eq_ignore_ascii_case(address))
    })
}
