//! Saved networks from the Windows WLAN service. Its answers do not depend on the display
//! language, unlike the text `netsh` prints.
use super::{parse_profile, Network};
use crate::win::{narrow, problem, wide};
use std::{ffi::c_void, ptr::{null, null_mut}};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{ERROR_NOT_FOUND, ERROR_SERVICE_NOT_ACTIVE, ERROR_SUCCESS, HANDLE},
        NetworkManagement::WiFi::{
            WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanGetProfile, WlanGetProfileList,
            WlanOpenHandle, WLAN_INTERFACE_INFO_LIST, WLAN_PROFILE_GET_PLAINTEXT_KEY,
            WLAN_PROFILE_INFO_LIST,
        },
    },
};

struct Client(HANDLE);

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: the handle came from `WlanOpenHandle` and is closed once.
        unsafe { WlanCloseHandle(self.0, null()) };
    }
}

/// Memory the WLAN service allocated for us.
struct Owned<T>(*mut T);

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer is null or came from the WLAN service, and is freed once.
        unsafe { WlanFreeMemory(self.0.cast::<c_void>()) };
    }
}

fn open() -> Result<Client, String> {
    let (mut version, mut handle) = (0, null_mut());
    // SAFETY: valid out pointers; version 2 is the one for Windows Vista and later.
    match unsafe { WlanOpenHandle(2, null(), &mut version, &mut handle) } {
        ERROR_SUCCESS => Ok(Client(handle)),
        ERROR_SERVICE_NOT_ACTIVE => {
            Err("The Windows Wi-Fi service is not running. This computer may have no Wi-Fi.".into())
        }
        code => Err(problem("Could not reach the Windows Wi-Fi service", code)),
    }
}

fn interfaces(client: &Client) -> Result<Vec<GUID>, String> {
    let mut list = Owned::<WLAN_INTERFACE_INFO_LIST>(null_mut());
    // SAFETY: a live client and a valid out pointer.
    let code = unsafe { WlanEnumInterfaces(client.0, null(), &mut list.0) };
    if code != ERROR_SUCCESS || list.0.is_null() {
        return Err(problem("Could not list the Wi-Fi adapters", code));
    }
    // SAFETY: the service returned a list whose array has `dwNumberOfItems` entries.
    Ok(unsafe {
        let first = (&raw const (*list.0).InterfaceInfo).cast::<_>();
        let first: *const windows_sys::Win32::NetworkManagement::WiFi::WLAN_INTERFACE_INFO = first;
        (0..(*list.0).dwNumberOfItems as usize).map(|i| (*first.add(i)).InterfaceGuid).collect()
    })
}

pub fn networks() -> Result<Vec<String>, String> {
    let client = open()?;
    let mut names: Vec<String> = vec![];
    for interface in interfaces(&client)? {
        let mut list = Owned::<WLAN_PROFILE_INFO_LIST>(null_mut());
        // SAFETY: a live client, a valid GUID and a valid out pointer.
        let code = unsafe { WlanGetProfileList(client.0, &interface, null(), &mut list.0) };
        if code != ERROR_SUCCESS || list.0.is_null() {
            return Err(problem("Could not list the saved networks", code));
        }
        // SAFETY: the service returned a list whose array has `dwNumberOfItems` entries.
        let found = unsafe {
            let first: *const windows_sys::Win32::NetworkManagement::WiFi::WLAN_PROFILE_INFO =
                (&raw const (*list.0).ProfileInfo).cast();
            (0..(*list.0).dwNumberOfItems as usize)
                .map(|i| narrow(&(*first.add(i)).strProfileName))
                .collect::<Vec<_>>()
        };
        for name in found {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Ok(names)
}

/// Reads one profile with its key. Windows leaves the key encrypted, and says so in the
/// document, when this account may not see it.
pub fn network(name: &str) -> Result<Network, String> {
    let client = open()?;
    let wanted = wide(name);
    for interface in interfaces(&client)? {
        let mut xml = Owned::<u16>(null_mut());
        let mut flags = WLAN_PROFILE_GET_PLAINTEXT_KEY;
        // SAFETY: a live client, a NUL-terminated name and valid out pointers.
        let code = unsafe {
            WlanGetProfile(client.0, &interface, wanted.as_ptr(), null(), &mut xml.0, &mut flags, null_mut())
        };
        match code {
            ERROR_SUCCESS if !xml.0.is_null() => {
                // SAFETY: the service returned a NUL-terminated string.
                let text = unsafe {
                    let length = (0..).take_while(|&i| *xml.0.add(i) != 0).count();
                    String::from_utf16_lossy(std::slice::from_raw_parts(xml.0, length))
                };
                return parse_profile(&text);
            }
            ERROR_NOT_FOUND => {}
            code => return Err(problem("Could not read the saved network", code)),
        }
    }
    Err("This network is no longer saved on this computer".into())
}
