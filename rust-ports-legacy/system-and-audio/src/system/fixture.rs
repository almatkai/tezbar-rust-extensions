use super::{memory, storage, Process, Snapshot};

pub(super) fn snapshot() -> Result<Snapshot, String> {
    Ok(Snapshot {
        hostname: "fixture-machine".into(),
        processor: "Fixture CPU".into(),
        memory: memory(16 * 1024 * 1024 * 1024),
        serial: "FIXTURE-SERIAL".into(),
        storage: storage(200_000_000_000, 125_000_000_000),
        os: "Fixture OS".into(),
        version: "Version 1.2".into(),
        kernel: "Fixture Kernel".into(),
        network: vec![["fixture0".into(), "192.0.2.10".into()]],
        processes: [
            (1, "system-process", Some("protected")),
            (2_000_000_001, "fixture-editor", Some("live")),
            (2_000_000_002, "fixture-stale", Some("replaced")),
            (2_000_000_003, "fixture-protected", None),
        ]
        .into_iter()
        .map(|(pid, name, identity)| Process {
            pid,
            name: name.into(),
            identity: identity.map(str::to_owned),
        })
        .collect(),
    })
}

pub(super) fn terminate(process: &Process) -> Result<(), String> {
    if process.identity.as_deref() == Some("live") {
        Ok(())
    } else {
        Err("The original process is no longer running".into())
    }
}
