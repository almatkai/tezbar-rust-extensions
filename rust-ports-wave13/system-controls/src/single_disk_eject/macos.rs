//! Volumes below `/Volumes`, ejected with `diskutil`.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
use super::Volume;
use crate::mac::run;
use std::{collections::BTreeSet, fs::Metadata, path::PathBuf};
use tezbar_port_kit::tool;

fn root() -> PathBuf {
    tool::system("/Volumes")
}

/// Time Machine keeps a folder here that is not a disk.
pub fn is_disk(name: &str) -> bool {
    !name.starts_with('.') && !name.contains("TimeMachine.localsnapshots")
}

#[cfg(unix)]
fn device(data: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    // Tests cannot mount disks, so there every folder counts as one.
    if cfg!(feature = "fixture-network") { data.ino() } else { data.dev() }
}

#[cfg(not(unix))]
fn device(_: &Metadata) -> u64 {
    0
}

pub fn volumes() -> Result<Vec<Volume>, String> {
    let root = root();
    let failed = |e: std::io::Error| format!("Could not read {}: {e}", root.display());
    // The entry for the system disk is a link to `/`, so it has the same device number.
    let system = device(&std::fs::metadata("/").map_err(failed)?);
    let mut all = vec![Volume {
        mount: "/".into(),
        disks: BTreeSet::from([system]),
        system: true,
        ..Volume::default()
    }];
    let startup = device(&std::fs::metadata(&root).map_err(failed)?);
    for entry in std::fs::read_dir(&root).map_err(failed)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(data) = std::fs::metadata(entry.path()) else { continue };
        let disk = device(&data);
        // A folder that some program left here is on the startup disk, not a disk of its own.
        if is_disk(&name) && disk != startup {
            all.push(Volume {
                mount: name.clone(),
                label: name,
                identity: disk.to_string(),
                disks: BTreeSet::from([disk]),
                external: true,
                system: false,
            });
        }
    }
    all.sort_by(|a, b| a.mount.cmp(&b.mount));
    Ok(all)
}

pub fn eject(volume: &Volume) -> Result<(), String> {
    // The full path, because `diskutil` takes the first disk that has a bare name.
    let path = root().join(&volume.mount);
    run(&tool::system("/usr/sbin/diskutil"), &["eject", &path.to_string_lossy()], 90).map(|_| ())
}
