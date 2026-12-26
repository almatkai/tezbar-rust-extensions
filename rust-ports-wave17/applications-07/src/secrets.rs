//! Private values that only this user can read: encrypted files in the extension's own folder on
//! Windows; on macOS a file encrypted with a key that is kept in the login keychain, because the
//! keychain is no place for long texts.
use serde_json::{json, Value};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
    sync::Mutex,
};
use tezbar_extension_sdk::ExtensionContext;

static LOCK: Mutex<()> = Mutex::new(());

fn read(path: &Path) -> Result<Value, String> {
    let sealed = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(json!({})),
        Err(_) => return Err("The saved private data cannot be read".into()),
    };
    let plain = platform::open(path, &sealed)?;
    serde_json::from_slice::<Value>(&plain).ok().filter(Value::is_object).ok_or_else(|| "The saved private data is damaged".into())
}

fn write(path: &Path, value: &Value) -> Result<(), String> {
    let plain = serde_json::to_vec(value).map_err(|_| "The private data could not be prepared")?;
    let sealed = platform::seal(path, &plain)?;
    let save = || -> std::io::Result<()> {
        let folder = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(&sealed)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    };
    save().map_err(|_| "The private data could not be saved".into())
}

async fn locked<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let job = move || {
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work()
    };
    tokio::task::spawn_blocking(job).await.map_err(|_| "Reading private data was interrupted")?
}

/// The saved object, or `{}` when nothing was saved yet.
pub async fn load(ctx: &ExtensionContext, name: &str) -> Result<Value, String> {
    let path = ctx.paths.data_dir.join(format!("{name}.protected"));
    locked(move || read(&path)).await
}

/// Changes the saved object. Nothing is written when `change` or reading fails, so data that cannot
/// be opened at the moment is not lost.
pub async fn update(ctx: &ExtensionContext, name: &str, change: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), String> {
    let path = ctx.paths.data_dir.join(format!("{name}.protected"));
    locked(move || {
        let mut value = read(&path)?;
        change(&mut value);
        write(&path, &value)
    })
    .await
}

#[cfg(windows)]
mod platform {
    use std::{path::Path, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
    };

    pub fn seal(_path: &Path, plain: &[u8]) -> Result<Vec<u8>, String> {
        crypt(plain, true)
    }

    pub fn open(_path: &Path, sealed: &[u8]) -> Result<Vec<u8>, String> {
        crypt(sealed, false)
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

#[cfg(not(windows))]
mod platform {
    use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
    use std::path::Path;

    const NONCE: usize = 12;

    pub fn seal(path: &Path, plain: &[u8]) -> Result<Vec<u8>, String> {
        let key = match super::keys::load(path)? {
            Some(key) => key,
            None => {
                let key = crate::kit::random::<32>()?;
                super::keys::save(path, &key)?;
                key
            }
        };
        let nonce = crate::kit::random::<NONCE>()?;
        let sealed = Aes256Gcm::new(&key.into()).encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| "The private data could not be encrypted")?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    pub fn open(path: &Path, sealed: &[u8]) -> Result<Vec<u8>, String> {
        let key = super::keys::load(path)?.ok_or("The key of the saved private data is missing in the keychain")?;
        let (nonce, body) = sealed.split_at_checked(NONCE).ok_or("The saved private data is damaged")?;
        Aes256Gcm::new(&key.into()).decrypt(Nonce::from_slice(nonce), body).map_err(|_| "The saved private data cannot be decrypted".into())
    }
}

/// Test builds never touch the login keychain: a file stands in for it.
#[cfg(all(not(windows), any(test, feature = "fixture-network", not(target_os = "macos"))))]
mod keys {
    use std::{fs, path::Path};

    pub fn load(path: &Path) -> Result<Option<[u8; 32]>, String> {
        Ok(fs::read(path.with_extension("test-key")).ok().and_then(|bytes| bytes.try_into().ok()))
    }

    pub fn save(path: &Path, key: &[u8; 32]) -> Result<(), String> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(|_| "No folder for the key")?;
        fs::write(path.with_extension("test-key"), key).map_err(|_| "The key could not be saved".into())
    }
}

#[cfg(all(target_os = "macos", not(any(test, feature = "fixture-network"))))]
mod keys {
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use std::path::Path;

    const SERVICE: &str = "com.tezbar.native.applications-07";
    const NOT_FOUND: i32 = -25300;

    pub fn load(path: &Path) -> Result<Option<[u8; 32]>, String> {
        match get_generic_password(SERVICE, &path.to_string_lossy()) {
            Ok(bytes) => bytes.try_into().map(Some).map_err(|_| "The key in the keychain is damaged".into()),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(_) => Err("The keychain did not give the key of the saved private data".into()),
        }
    }

    pub fn save(path: &Path, key: &[u8; 32]) -> Result<(), String> {
        set_generic_password(SERVICE, &path.to_string_lossy(), key).map_err(|_| "The key could not be saved in the keychain".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_text_is_encrypted_and_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.protected");
        assert_eq!(read(&path).unwrap(), json!({}));
        write(&path, &json!({"entry": "чай 👋"})).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(5).any(|w| w == b"entry"));
        assert_eq!(read(&path).unwrap()["entry"], "чай 👋");
        for junk in [b"junk".as_slice(), b"", &[7; 200]] {
            fs::write(&path, junk).unwrap();
            assert!(read(&path).is_err());
        }
    }
}
