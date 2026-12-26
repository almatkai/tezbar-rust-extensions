//! The vCenter passwords by server name. Readable only by this user: an encrypted file in the
//! extension's own folder on Windows, the login keychain on macOS. After the accepted `data-02` lane.
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};
use tezbar_extension_sdk::ExtensionContext;

pub type Passwords = BTreeMap<String, String>;

static LOCK: Mutex<()> = Mutex::new(());

async fn blocking<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(PathBuf) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let path = ctx.paths.data_dir.join("passwords.protected");
    let job = move || {
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work(path)
    };
    tokio::task::spawn_blocking(job).await.map_err(|_| "Reading the saved passwords was interrupted")?
}

fn parse(bytes: Option<Vec<u8>>) -> Result<Passwords, String> {
    match bytes {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| "The saved passwords are damaged".into()),
        None => Ok(Passwords::new()),
    }
}

pub async fn load(ctx: &ExtensionContext) -> Result<Passwords, String> {
    blocking(ctx, |path| parse(platform::load(&path)?)).await
}

/// Sets or, with `None`, forgets one password. When the saved ones cannot be read, a new password
/// takes their place: nobody can use them any more, and the servers ask for them again.
pub async fn put(ctx: &ExtensionContext, name: &str, password: Option<&str>) -> Result<(), String> {
    let (name, password) = (name.to_owned(), password.map(str::to_owned));
    blocking(ctx, move |path| {
        let mut all = match platform::load(&path) {
            // Trouble that may pass must not cost the other passwords.
            Err(error) if !error.contains("unlock") => return Err(error),
            saved => saved.and_then(parse).unwrap_or_default(),
        };
        match password {
            Some(password) => drop(all.insert(name, password)),
            None => drop(all.remove(&name)),
        }
        if all.is_empty() {
            return platform::remove(&path);
        }
        platform::save(&path, &serde_json::to_vec(&all).map_err(|_| "Could not save the password")?)
    })
    .await
}

#[cfg(windows)]
mod platform {
    use std::{fs, io::{ErrorKind, Write}, path::Path, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
    };

    pub fn load(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match fs::read(path) {
            Ok(bytes) => crypt(&bytes, false).map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the saved passwords".into()),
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
        write().map_err(|_| "Could not save the password".into())
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err("Could not delete the saved password".into()),
            _ => Ok(()),
        }
    }

    fn crypt(bytes: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| "The passwords are too large")?,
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
                return Err("Windows could not unlock the saved passwords for this user".into());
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
            Err(_) => Err("Could not read the saved passwords from the keychain".into()),
        }
    }

    pub fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))
            .and_then(|()| fs::write(path, scramble(bytes)))
            .map_err(|_| "Could not save the password to the keychain".into())
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err("Could not delete the saved password from the keychain".into()),
            _ => Ok(()),
        }
    }
}

#[cfg(all(target_os = "macos", not(any(test, feature = "fixture-network"))))]
mod platform {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};
    use std::path::Path;

    const SERVICE: &str = "com.tezbar.native.vmware-vcenter";
    const NOT_FOUND: i32 = -25300;

    pub fn load(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(SERVICE, &path.to_string_lossy()) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(_) => Err("Could not read the saved passwords from the keychain".into()),
        }
    }

    pub fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
        set_generic_password(SERVICE, &path.to_string_lossy(), bytes).map_err(|_| "Could not save the password to the keychain".into())
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match delete_generic_password(SERVICE, &path.to_string_lossy()) {
            Err(error) if error.code() != NOT_FOUND => Err("Could not delete the saved password from the keychain".into()),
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
        assert_eq!(platform::load(&path).unwrap(), None);
        platform::save(&path, "secret-Тайна".as_bytes()).unwrap();
        assert!(!std::fs::read(&path).unwrap().windows(6).any(|part| part == b"secret"));
        assert_eq!(platform::load(&path).unwrap().unwrap(), "secret-Тайна".as_bytes());
        std::fs::write(&path, b"junk").unwrap();
        assert!(platform::load(&path).unwrap_err().contains("unlock"));
        platform::remove(&path).unwrap();
        platform::remove(&path).unwrap();
        assert_eq!(platform::load(&path).unwrap(), None);
    }
}
