//! Real readings. Nothing here changes the computer.
use super::{Battery, Network, Volume};
use crate::win::{problem, Com};
use chrono::{Local, NaiveDateTime};
use std::{mem::size_of, ptr::null_mut};
use windows::Win32::{
    Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
    Foundation::HANDLE,
    Media::Audio::{eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator},
    NetworkManagement::{
        IpHelper::{
            GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
            GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
        },
        Ndis::IfOperStatusUp,
        WiFi::{
            wlan_interface_state_connected, wlan_intf_opcode_current_connection, WlanCloseHandle, WlanEnumInterfaces,
            WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
        },
    },
    System::{
        Com::{CoCreateInstance, CLSCTX_ALL, STGM_READ},
        Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
    },
};

const ETHERNET: u32 = 6;
const LOOPBACK: u32 = 24;
const WIFI: u32 = 71;
const TUNNEL: u32 = 131;

struct Adapter {
    kind: u32,
    name: String,
    metric: u32,
}

/// The adapters that lead somewhere: running, and with a gateway.
fn adapters() -> Result<Vec<Adapter>, String> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    for _ in 0..4 {
        // u64 keeps the buffer aligned for the structures inside.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first: *mut IP_ADAPTER_ADDRESSES_LH = buffer.as_mut_ptr().cast();
        // SAFETY: the buffer has the length that is passed, and the list inside is only followed
        // while the buffer is alive.
        unsafe {
            match GetAdaptersAddresses(0, flags, None, Some(first), &mut size) {
                0 => {
                    let mut found = vec![];
                    let mut next = first;
                    while let Some(adapter) = next.as_ref() {
                        let leads_out = !adapter.FirstGatewayAddress.is_null() && adapter.OperStatus == IfOperStatusUp;
                        if leads_out && adapter.IfType != LOOPBACK && adapter.IfType != TUNNEL {
                            let name = adapter.FriendlyName.to_string().unwrap_or_default();
                            found.push(Adapter { kind: adapter.IfType, name, metric: adapter.Ipv4Metric });
                        }
                        next = adapter.Next;
                    }
                    found.sort_by_key(|adapter| adapter.metric);
                    return Ok(found);
                }
                // The list grew since the size was reported.
                111 => continue,
                232 => return Ok(vec![]),
                code => return Err(format!("Windows could not list the network adapters (error {code})")),
            }
        }
    }
    Err("The network adapters keep changing".into())
}

struct Wlan(HANDLE);

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: opened by `wifi`, closed once.
        unsafe { WlanCloseHandle(self.0, None) };
    }
}

/// The name and the signal of the connected Wi-Fi network. Windows may keep the name to itself when
/// location access is off, so a missing answer is normal.
fn wifi() -> Option<(String, u32)> {
    // SAFETY: every pointer Windows returns is checked, used before it is freed, and freed once.
    unsafe {
        let (mut version, mut raw) = (0, HANDLE::default());
        if WlanOpenHandle(2, None, &mut version, &mut raw) != 0 {
            return None;
        }
        let client = Wlan(raw);
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(client.0, None, &mut list) != 0 || list.is_null() {
            return None;
        }
        let interfaces = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), (*list).dwNumberOfItems as usize);
        let mut answer = None;
        for interface in interfaces.iter().filter(|i| i.isState == wlan_interface_state_connected) {
            let (mut size, mut data) = (0, null_mut());
            let code = WlanQueryInterface(
                client.0,
                &interface.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                None,
                &mut size,
                &mut data,
                None,
            );
            if code == 0 && !data.is_null() {
                if size as usize >= size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
                    let association = (*data.cast::<WLAN_CONNECTION_ATTRIBUTES>()).wlanAssociationAttributes;
                    let ssid = association.dot11Ssid;
                    let length = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
                    let name = String::from_utf8_lossy(&ssid.ucSSID[..length]).into_owned();
                    answer = Some((name, association.wlanSignalQuality.min(100)));
                }
                WlanFreeMemory(data);
            }
            if answer.is_some() {
                break;
            }
        }
        WlanFreeMemory(list.cast());
        answer
    }
}

pub fn network() -> Result<Network, String> {
    let Some(adapter) = adapters()?.into_iter().next() else {
        return Ok(Network::default());
    };
    let mut network = Network { connected: true, name: adapter.name, ..Default::default() };
    network.kind = match adapter.kind {
        WIFI => "Wi-Fi",
        ETHERNET => "Ethernet",
        _ => "Other",
    }
    .into();
    if adapter.kind == WIFI {
        if let Some((name, signal)) = wifi() {
            network.signal = Some(signal);
            if !name.trim().is_empty() {
                network.name = name;
            }
        }
    }
    Ok(network)
}

pub fn volume() -> Result<Volume, String> {
    let _com = Com::start();
    // SAFETY: COM runs on this thread, and only getters are called.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(problem("The volume could not be read"))?;
        let device = devices
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|_| "This computer has no sound output")?;
        let control: IAudioEndpointVolume =
            device.Activate(CLSCTX_ALL, None).map_err(problem("The volume could not be read"))?;
        let level = control.GetMasterVolumeLevelScalar().map_err(problem("The volume could not be read"))?;
        let name = device
            .OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
            .map(|value| value.to_string())
            .unwrap_or_default();
        Ok(Volume {
            level: (level.clamp(0.0, 1.0) * 100.0).round() as u32,
            muted: control.GetMute().map(|muted| muted.as_bool()).unwrap_or(false),
            device: name,
        })
    }
}

pub fn battery() -> Result<Battery, String> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: fills the structure above.
    unsafe { GetSystemPowerStatus(&mut status) }.map_err(problem("The battery could not be read"))?;
    Ok(from_status(&status))
}

fn from_status(status: &SYSTEM_POWER_STATUS) -> Battery {
    // 255 means that Windows does not know; 128 that there is no battery.
    let known = status.BatteryFlag != 255;
    Battery {
        present: known && status.BatteryFlag & 128 == 0,
        percent: (status.BatteryLifePercent <= 100).then_some(u32::from(status.BatteryLifePercent)),
        charging: known && status.BatteryFlag & 8 != 0,
        plugged: status.ACLineStatus == 1,
        saver: status.SystemStatusFlag == 1,
        seconds_left: (status.BatteryLifeTime != u32::MAX && status.BatteryLifeTime > 0).then_some(status.BatteryLifeTime),
    }
}

pub fn now() -> Result<(NaiveDateTime, i64), String> {
    let now = Local::now();
    Ok((now.naive_local(), now.timestamp()))
}

pub fn zone() -> String {
    format!("UTC{}", Local::now().format("%:z"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_flags_are_understood() {
        let status = |flag, percent, line| SYSTEM_POWER_STATUS {
            ACLineStatus: line,
            BatteryFlag: flag,
            BatteryLifePercent: percent,
            BatteryLifeTime: u32::MAX,
            ..Default::default()
        };
        let charging = from_status(&status(8 | 1, 90, 1));
        assert!(charging.present && charging.charging && charging.plugged && charging.seconds_left.is_none());
        assert!(!from_status(&status(128, 255, 1)).present);
        assert_eq!(from_status(&status(255, 255, 255)), Battery::default());
    }
}
