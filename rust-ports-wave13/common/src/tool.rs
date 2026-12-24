//! Programs that belong to macOS, started by their full path.
use std::path::PathBuf;

/// `path` itself. Test builds never touch the real system: they start the program of the same
/// name in the folder `TEZBAR_PORT_FIXTURE_TOOLS`, and nothing at all when there is none.
#[cfg(not(feature = "fixture-network"))]
pub fn system(path: &str) -> PathBuf {
    path.into()
}

#[cfg(feature = "fixture-network")]
pub fn system(path: &str) -> PathBuf {
    let folder = std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS").map(PathBuf::from).filter(|folder| folder.is_absolute());
    let name = path.rsplit('/').next().unwrap_or(path);
    folder.unwrap_or_else(|| "/nonexistent/no-test-tools".into()).join(name)
}
