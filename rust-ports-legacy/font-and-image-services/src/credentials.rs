pub fn get(target: &str) -> Result<Option<String>, String> {
    platform::read(target)?
        .map(|value| {
            if value.is_empty()
                || value.len() > 1024
                || !value.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err("The stored provider credential is invalid.".into());
            }
            Ok(value)
        })
        .transpose()
}

#[cfg(windows)]
mod platform {
    use std::{ptr, slice};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    pub fn read(target: &str) -> Result<Option<String>, String> {
        let name: Vec<_> = target.encode_utf16().chain(Some(0)).collect();
        let mut cred: *mut CREDENTIALW = ptr::null_mut();
        // CredReadW returns an OS-owned record; CredFree releases the entire allocation.
        unsafe {
            if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND {
                    Ok(None)
                } else {
                    Err(
                        "Windows Credential Manager could not unlock the provider credential."
                            .into(),
                    )
                };
            }
            let size = (*cred).CredentialBlobSize as usize;
            let result =
                if (2..=2048).contains(&size) && size % 2 == 0 && !(*cred).CredentialBlob.is_null()
                {
                    let bytes = slice::from_raw_parts((*cred).CredentialBlob, size);
                    let mut wide: Vec<u16> = bytes
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect();
                    if wide.last() == Some(&0) {
                        wide.pop();
                    }
                    String::from_utf16(&wide)
                        .map(Some)
                        .map_err(|_| "The stored provider credential is invalid.".into())
                } else {
                    Err("The stored provider credential is invalid.".into())
                };
            CredFree(cred.cast());
            result
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use security_framework::passwords::get_generic_password;

    pub fn read(target: &str) -> Result<Option<String>, String> {
        match get_generic_password(target, "tezbar") {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| "The stored provider credential is invalid.".into()),
            Err(error) if error.code() == -25300 => Ok(None),
            Err(_) => Err("Keychain could not unlock the provider credential.".into()),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub fn read(_: &str) -> Result<Option<String>, String> {
        Err("This provider requires Windows Credential Manager or macOS Keychain.".into())
    }
}
