//! Private values (tokens and sign-ins), readable only by this user: encrypted files in the
//! extension's own folder on Windows, the login keychain on macOS.
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, sync::Mutex};
use tezbar_extension_sdk::ExtensionContext;

static LOCK: Mutex<()> = Mutex::new(());

fn file(ctx: &ExtensionContext, name: &str) -> PathBuf {
    ctx.paths.data_dir.join(format!("{name}.protected"))
}

fn read(path: &Path) -> Result<Value, String> {
    let Some(bytes) = platform::load(path)? else {
        return Ok(json!({}));
    };
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| "The saved private data is damaged".into())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work()
    })
    .await
    .map_err(|_| "Reading private data was interrupted")?
}

/// The saved object, or `{}` when nothing was saved yet.
pub async fn load(ctx: &ExtensionContext, name: &str) -> Result<Value, String> {
    let path = file(ctx, name);
    blocking(move || read(&path)).await
}

/// Changes the saved object. Nothing is written when `change` fails.
pub async fn update<T: Send + 'static>(
    ctx: &ExtensionContext,
    name: &str,
    change: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let path = file(ctx, name);
    blocking(move || {
        let mut value = read(&path)?;
        let result = change(&mut value)?;
        let bytes = serde_json::to_vec(&value).map_err(|_| "Could not prepare the private data")?;
        platform::save(&path, &bytes)?;
        Ok(result)
    })
    .await
}

/// Forgets everything saved under `name`, readable or not.
pub async fn remove(ctx: &ExtensionContext, name: &str) -> Result<(), String> {
    let path = file(ctx, name);
    blocking(move || platform::remove(&path)).await
}

#[cfg(windows)]
mod platform {
    use std::{fs, io::{ErrorKind, Write}, path::Path, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };

    pub fn load(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match fs::read(path) {
            Ok(bytes) => crypt(&bytes, false).map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the saved private data".into()),
        }
    }

    pub fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
        let sealed = crypt(bytes, true)?;
        let write = || -> std::io::Result<()> {
            let folder = path.parent().unwrap_or(Path::new("."));
            fs::create_dir_all(folder)?;
            let mut temp = tempfile::NamedTempFile::new_in(folder)?;
            temp.write_all(&sealed)?;
            temp.as_file().sync_all()?;
            temp.persist(path)?;
            Ok(())
        };
        write().map_err(|_| "Could not save the private data".into())
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err("Could not delete the saved private data".into())
            }
            _ => Ok(()),
        }
    }

    fn crypt(bytes: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| "The private data is too large")?,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        // SAFETY: `input` borrows `bytes` for the call only. On success Windows hands over a
        // buffer of `cbData` bytes, which is copied and then freed exactly once.
        unsafe {
            let ok = if protect {
                CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null(), ptr::null(), flags, &mut output)
            } else {
                CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), flags, &mut output)
            };
            if ok == 0 || output.pbData.is_null() {
                return Err("Windows could not unlock the saved private data for this user".into());
            }
            let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Ok(result)
        }
    }
}

/// Test builds never touch the login keychain: a scrambled file stands in for it.
#[cfg(all(target_os = "macos", any(test, feature = "fixture-network")))]
mod platform {
    use std::{fs, io::ErrorKind, path::Path};

    fn scramble(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().map(|byte| byte ^ 0xa5).collect()
    }

    pub fn load(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(scramble(&bytes))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the saved private data from the keychain".into()),
        }
    }

    pub fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))
            .and_then(|()| fs::write(path, scramble(bytes)))
            .map_err(|_| "Could not save the private data to the keychain".into())
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err("Could not delete the saved private data from the keychain".into())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(all(target_os = "macos", not(any(test, feature = "fixture-network"))))]
mod platform {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};
    use std::path::Path;

    /// The account name is the full path, which names the extension.
    const SERVICE: &str = "com.tezbar.native.finance";
    const NOT_FOUND: i32 = -25300;

    pub fn load(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(SERVICE, &path.to_string_lossy()) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(_) => Err("Could not read the saved private data from the keychain".into()),
        }
    }

    pub fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
        set_generic_password(SERVICE, &path.to_string_lossy(), bytes)
            .map_err(|_| "Could not save the private data to the keychain".into())
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match delete_generic_password(SERVICE, &path.to_string_lossy()) {
            Err(error) if error.code() != NOT_FOUND => {
                Err("Could not delete the saved private data from the keychain".into())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn saved_text_is_encrypted_and_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.protected");
        assert_eq!(read(&path).unwrap(), json!({}));
        platform::save(&path, "{\"key\":\"\u{442}\u{430}\u{439}\"}".as_bytes()).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(5).any(|w| w == b"\"key\""));
        assert_eq!(read(&path).unwrap()["key"], "\u{442}\u{430}\u{439}");
        std::fs::write(&path, b"junk").unwrap();
        assert!(read(&path).unwrap_err().contains("unlock"));
        platform::remove(&path).unwrap();
        platform::remove(&path).unwrap();
        assert_eq!(read(&path).unwrap(), json!({}));
    }
}
