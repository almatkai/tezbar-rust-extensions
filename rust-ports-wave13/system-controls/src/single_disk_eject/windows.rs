//! Real drives, and Windows' own "safely remove" request.
#![allow(non_upper_case_globals)] // Windows' own constant names, used in patterns.
use super::Volume;
use crate::win::{last_error, narrow, problem, wide, Handle};
use std::{collections::BTreeSet, ffi::c_void, mem::{offset_of, size_of}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::*,
    Foundation::{ERROR_NOT_READY, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        BusType1394, BusTypeMmc, BusTypeSd, BusTypeUsb, CreateFileW, GetDriveTypeW, GetLogicalDrives,
        GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, FILE_SHARE_READ, FILE_SHARE_WRITE,
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
    },
    System::{
        Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS},
        Ioctl::{
            PropertyStandardQuery, StorageDeviceProperty, DISK_EXTENT, GUID_DEVINTERFACE_DISK,
            IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR,
            STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
        },
        SystemInformation::GetSystemWindowsDirectoryW,
        WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
        IO::DeviceIoControl,
    },
};

/// Opens a device to ask about it. No access right is requested, so this cannot read or
/// write its contents and does not need an administrator.
fn device(path: &str) -> Option<Handle> {
    let path = wide(path);
    // SAFETY: a NUL-terminated path; the result is checked and owned by `Handle`.
    Handle::new(unsafe {
        CreateFileW(path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut())
    })
}

/// Sends a query. The answer is 8-byte aligned, enough for every structure used here.
fn ask(device: &Handle, code: u32, input: &[u8]) -> Option<Vec<u64>> {
    let mut output = vec![0u64; 256];
    let mut written = 0;
    let sent = if input.is_empty() { null() } else { input.as_ptr().cast::<c_void>() };
    // SAFETY: a live handle and two buffers of the stated sizes.
    let ok = unsafe {
        DeviceIoControl(
            device.raw(), code, sent, input.len() as u32, output.as_mut_ptr().cast(),
            size_of_val(output.as_slice()) as u32, &mut written, null_mut(),
        )
    };
    (ok != 0).then_some(output)
}

fn number(answer: &[u64], offset: usize) -> u32 {
    let word = answer.get(offset / 8).copied().unwrap_or_default().to_le_bytes();
    let part = &word[offset % 8 / 4 * 4..][..4];
    u32::from_le_bytes([part[0], part[1], part[2], part[3]])
}

/// The physical disks below a volume.
fn disks(volume: &Handle) -> BTreeSet<u64> {
    let Some(answer) = ask(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[]) else {
        return BTreeSet::new();
    };
    let count = number(&answer, offset_of!(VOLUME_DISK_EXTENTS, NumberOfDiskExtents)) as usize;
    let room = (size_of_val(answer.as_slice()) - offset_of!(VOLUME_DISK_EXTENTS, Extents)) / size_of::<DISK_EXTENT>();
    (0..count.min(room))
        .map(|i| offset_of!(VOLUME_DISK_EXTENTS, Extents) + i * size_of::<DISK_EXTENT>())
        .map(|start| u64::from(number(&answer, start + offset_of!(DISK_EXTENT, DiskNumber))))
        .collect()
}

/// Whether the disk is plugged in from outside: USB, FireWire or a memory card.
fn outside(volume: &Handle) -> bool {
    let query = [StorageDeviceProperty, PropertyStandardQuery];
    let mut input = [0u8; size_of::<STORAGE_PROPERTY_QUERY>()];
    for (slot, value) in input.as_chunks_mut::<4>().0.iter_mut().zip(query) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    ask(volume, IOCTL_STORAGE_QUERY_PROPERTY, &input).is_some_and(|answer| {
        let bus = number(&answer, offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType)) as i32;
        matches!(bus, BusTypeUsb | BusType1394 | BusTypeSd | BusTypeMmc)
    })
}

fn system_letter() -> Result<char, String> {
    let mut path = [0u16; 512];
    // SAFETY: a buffer of the stated length.
    unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) };
    narrow(&path)
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .map(|letter| letter.to_ascii_uppercase())
        .ok_or_else(|| "The system disk could not be identified, so no disk is offered.".into())
}

pub fn volumes() -> Result<Vec<Volume>, String> {
    let home = system_letter()?;
    // An empty card reader must not open a "no disk in the drive" window.
    // SAFETY: changes this thread only.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, null_mut()) };
    // SAFETY: takes no arguments.
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Err(problem("Could not list the drives", last_error()));
    }
    let mut all = vec![];
    for letter in ('A'..='Z').enumerate().filter(|(bit, _)| mask & (1 << bit) != 0).map(|(_, c)| c) {
        let system = letter == home;
        let root = wide(&format!("{letter}:\\"));
        // SAFETY: a NUL-terminated path.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        if !system && kind != DRIVE_REMOVABLE && kind != DRIVE_FIXED {
            continue;
        }
        let mut label = [0u16; 261];
        // SAFETY: a NUL-terminated path, a label buffer of the stated length, and nulls for
        // what is not needed.
        let ready = unsafe {
            GetVolumeInformationW(
                root.as_ptr(), label.as_mut_ptr(), label.len() as u32, null_mut(), null_mut(),
                null_mut(), null_mut(), 0,
            )
        };
        // A locked or unformatted disk has no label but can be ejected. An empty slot cannot.
        if ready == 0 && last_error() == ERROR_NOT_READY {
            continue;
        }
        let Some(volume) = device(&format!("\\\\.\\{letter}:")) else { continue };
        let mut identity = [0u16; 64];
        // SAFETY: a NUL-terminated path and a buffer of the stated length.
        unsafe {
            GetVolumeNameForVolumeMountPointW(root.as_ptr(), identity.as_mut_ptr(), identity.len() as u32)
        };
        all.push(Volume {
            mount: format!("{letter}:"),
            label: narrow(&label),
            identity: narrow(&identity),
            disks: disks(&volume),
            external: kind == DRIVE_REMOVABLE || outside(&volume),
            system,
        });
    }
    Ok(all)
}

/// A set of present disks from the device manager.
struct Devices(HDEVINFO);

impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: a valid set, destroyed once.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

/// Every physical disk as (device node, disk number).
fn nodes() -> Result<Vec<(u32, u64)>, String> {
    let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
    // SAFETY: a valid GUID; the result is checked.
    let set = unsafe { SetupDiGetClassDevsW(&GUID_DEVINTERFACE_DISK, null(), null_mut(), flags) };
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(problem("Could not list the disks", last_error()));
    }
    let set = Devices(set);
    let mut all = vec![];
    for index in 0.. {
        let mut face = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: a live set and a structure with its size filled in.
        if unsafe { SetupDiEnumDeviceInterfaces(set.0, null(), &GUID_DEVINTERFACE_DISK, index, &mut face) } == 0 {
            break;
        }
        // `u64` keeps the structure at the start of the buffer aligned.
        let mut buffer = vec![0u64; 512];
        let detail = buffer.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        let mut info = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        // SAFETY: `detail` points at a buffer of the stated size with `cbSize` filled in.
        let path = unsafe {
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let size = size_of_val(buffer.as_slice()) as u32;
            if SetupDiGetDeviceInterfaceDetailW(set.0, &face, detail, size, null_mut(), &mut info) == 0 {
                continue;
            }
            let start = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
            let first = detail.cast::<u8>().add(start).cast::<u16>();
            narrow(std::slice::from_raw_parts(first, (size as usize - start) / 2))
        };
        let answer = device(&path).and_then(|disk| ask(&disk, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[]));
        if let Some(answer) = answer {
            let disk = number(&answer, offset_of!(STORAGE_DEVICE_NUMBER, DeviceNumber));
            all.push((info.DevInst, u64::from(disk)));
        }
    }
    Ok(all)
}

fn parent(node: u32) -> Option<u32> {
    let mut above = 0;
    // SAFETY: a valid out pointer.
    (unsafe { CM_Get_Parent(&mut above, node, 0) } == CR_SUCCESS).then_some(above)
}

fn removable(node: u32) -> bool {
    let (mut capabilities, mut size) = (0u32, 4);
    // SAFETY: the buffer is 4 bytes, as stated.
    let code = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            node, CM_DRP_CAPABILITIES, null_mut(), (&raw mut capabilities).cast(), &mut size, 0,
        )
    };
    code == CR_SUCCESS && capabilities & CM_DEVCAP_REMOVABLE != 0
}

fn refusal(code: CONFIGRET, veto: PNP_VETO_TYPE, name: &str) -> String {
    let who = || if name.is_empty() { String::new() } else { format!(" ({name})") };
    match veto {
        _ if code == CR_ACCESS_DENIED => "Windows denied access.".into(),
        PNP_VetoWindowsApp => format!("A program is still using it{}.", who()),
        PNP_VetoWindowsService => format!("A Windows service is still using it{}.", who()),
        PNP_VetoOutstandingOpen | PNP_VetoPendingClose | PNP_VetoDevice | PNP_VetoDriver => {
            "Something is still using it. Close its files and windows and try again.".into()
        }
        PNP_VetoInsufficientRights => "Your account may not remove it.".into(),
        PNP_VetoIllegalDeviceRequest | PNP_VetoNonDisableable => "Windows does not allow removing it.".into(),
        PNP_VetoAlreadyRemoved => "It is already being removed.".into(),
        _ => format!("Windows refused (code {code}, reason {veto})."),
    }
}

/// Asks Windows to flush and stop the device. Windows refuses while it is in use.
fn request(node: u32) -> Result<(), String> {
    let (mut veto, mut name) = (PNP_VetoTypeUnknown, [0u16; 260]);
    // SAFETY: valid out pointers and a buffer of the stated length.
    let code = unsafe {
        CM_Request_Device_EjectW(node, &mut veto, name.as_mut_ptr(), name.len() as u32, 0)
    };
    if code == CR_SUCCESS && veto == PNP_VetoTypeUnknown {
        return Ok(());
    }
    Err(refusal(code, veto, &tezbar_port_kit::ui::clean_line(&narrow(&name), 120)))
}

pub fn eject(volume: &Volume) -> Result<(), String> {
    let Some(&disk) = volume.disks.first().filter(|_| volume.disks.len() == 1) else {
        return Err("It is spread over several disks. Eject it in Windows Disk Management.".into());
    };
    let all = nodes()?;
    let &(node, _) =
        all.iter().find(|(_, number)| *number == disk).ok_or("Windows no longer lists this disk.")?;
    let reason = match request(node) {
        Ok(()) => return Ok(()),
        Err(reason) => reason,
    };
    // Some external disks are removed only together with their enclosure. That is right only
    // when the enclosure is removable and holds no other disk.
    let enclosure = parent(node).filter(|&above| {
        removable(above) && all.iter().filter(|(other, _)| parent(*other) == Some(above)).count() == 1
    });
    enclosure.map_or(Err(reason), request)
}
