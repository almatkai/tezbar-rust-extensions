//! Secrets the extension must keep between starts: Windows DPAPI for the current user, or the
//! macOS Keychain. Nothing here ever writes a secret as plain text.
use serde_json::{json, Value};
use std::{path::Path, sync::Mutex};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

static LOCK: Mutex<()> = Mutex::new(());

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let locked = move || {
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work()
    };
    tokio::task::spawn_blocking(locked).await.map_err(|_| "Reading the saved sign-in was interrupted")?
}

fn open(dir: &Path, name: &str) -> CoreResult {
    let Some(bytes) = platform::load(dir, name)? else { return Ok(json!({})) };
    serde_json::from_slice(&bytes).ok().filter(Value::is_object).ok_or_else(|| "The saved sign-in is damaged".into())
}

/// Reads a vault. A missing vault is an empty object.
pub async fn load(ctx: &ExtensionContext, name: &'static str) -> CoreResult {
    let dir = ctx.paths.data_dir.clone();
    blocking(move || open(&dir, name)).await
}

/// Changes a vault. Nothing is written when `change` fails.
pub async fn update<T: Send + 'static>(
    ctx: &ExtensionContext,
    name: &'static str,
    change: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let dir = ctx.paths.data_dir.clone();
    blocking(move || {
        let mut data = open(&dir, name)?;
        let result = change(&mut data)?;
        let bytes = serde_json::to_vec(&data).map_err(|_| "Could not save the sign-in")?;
        platform::save(&dir, name, &bytes)?;
        Ok(result)
    })
    .await
}

pub async fn clear(ctx: &ExtensionContext, name: &'static str) -> Result<(), String> {
    let dir = ctx.paths.data_dir.clone();
    blocking(move || platform::clear(&dir, name)).await
}

#[cfg(windows)]
mod platform {
    use std::{fs, io::ErrorKind, io::Write, path::Path, path::PathBuf, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };

    fn file(dir: &Path, name: &str) -> PathBuf {
        dir.join(format!("{name}.dpapi"))
    }

    pub fn load(dir: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
        match fs::read(file(dir, name)) {
            Ok(bytes) => crypt(&bytes, false).map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the saved sign-in".into()),
        }
    }

    pub fn save(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
        let sealed = crypt(bytes, true)?;
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            temp.write_all(&sealed)?;
            temp.as_file().sync_all()?;
            temp.persist(file(dir, name))?;
            Ok(())
        };
        write().map_err(|_| "Could not save the sign-in".into())
    }

    pub fn clear(dir: &Path, name: &str) -> Result<(), String> {
        match fs::remove_file(file(dir, name)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err("Could not remove the saved sign-in".into())
            }
            _ => Ok(()),
        }
    }

    fn crypt(bytes: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| "The sign-in is too large to save")?,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        // SAFETY: `input` borrows `bytes` for the whole call and DPAPI does not write to it.
        // On success `output` is a LocalAlloc buffer of `cbData` bytes that we copy, then free.
        unsafe {
            let done = if protect {
                CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null(), ptr::null(), flags, &mut output)
            } else {
                CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), flags, &mut output)
            };
            if done == 0 || output.pbData.is_null() {
                return Err("Windows could not unlock the saved sign-in for this user".into());
            }
            let copy = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Ok(copy)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_secret_round_trips_and_is_not_readable_on_disk() {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(load(dir.path(), "t").unwrap(), None);
            save(dir.path(), "t", b"synthetic-secret").unwrap();
            let raw = fs::read(file(dir.path(), "t")).unwrap();
            assert!(!raw.windows(9).any(|w| w == b"synthetic"));
            assert_eq!(load(dir.path(), "t").unwrap().unwrap(), b"synthetic-secret");
            fs::write(file(dir.path(), "t"), b"damaged").unwrap();
            assert!(load(dir.path(), "t").is_err());
            clear(dir.path(), "t").unwrap();
            clear(dir.path(), "t").unwrap();
            assert_eq!(load(dir.path(), "t").unwrap(), None);
        }
    }
}

/// Test builds never touch the login Keychain: a scrambled file stands in for it.
#[cfg(all(target_os = "macos", any(test, feature = "fixture-network")))]
mod platform {
    use std::{fs, io::ErrorKind, path::Path};

    fn scramble(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().map(|byte| byte ^ 0xa5).collect()
    }

    pub fn load(dir: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
        match fs::read(dir.join(format!("{name}.keychain"))) {
            Ok(bytes) => Ok(Some(scramble(&bytes))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the sign-in from the Keychain".into()),
        }
    }

    pub fn save(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
        fs::create_dir_all(dir)
            .and_then(|()| fs::write(dir.join(format!("{name}.keychain")), scramble(bytes)))
            .map_err(|_| "Could not save the sign-in to the Keychain".into())
    }

    pub fn clear(dir: &Path, name: &str) -> Result<(), String> {
        match fs::remove_file(dir.join(format!("{name}.keychain"))) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err("Could not remove the sign-in from the Keychain".into()),
            _ => Ok(()),
        }
    }
}

#[cfg(all(target_os = "macos", not(any(test, feature = "fixture-network"))))]
mod platform {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use std::path::Path;

    const NOT_FOUND: i32 = -25300;

    fn service(name: &str) -> String {
        format!("com.tezbar.native.{name}")
    }

    pub fn load(dir: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(&service(name), &dir.to_string_lossy()) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(_) => Err("Could not read the sign-in from the Keychain".into()),
        }
    }

    pub fn save(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
        set_generic_password(&service(name), &dir.to_string_lossy(), bytes)
            .map_err(|_| "Could not save the sign-in to the Keychain".into())
    }

    pub fn clear(dir: &Path, name: &str) -> Result<(), String> {
        match delete_generic_password(&service(name), &dir.to_string_lossy()) {
            Err(error) if error.code() != NOT_FOUND => {
                Err("Could not remove the sign-in from the Keychain".into())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::Path;

    pub fn load(_: &Path, _: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    pub fn save(_: &Path, _: &str, _: &[u8]) -> Result<(), String> {
        Err("Saving a sign-in is not supported on this system".into())
    }

    pub fn clear(_: &Path, _: &str) -> Result<(), String> {
        Ok(())
    }
}