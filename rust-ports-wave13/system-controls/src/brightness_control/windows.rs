//! Real displays: WMI for a laptop's own panel, DDC/CI for external monitors.
use super::{Change, Display};
use crate::win::{narrow, problem};
use std::{ptr::null_mut, rc::Rc};
use windows::{
    core::{w, BSTR, PCWSTR},
    Win32::System::{
        Com::{
            CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket,
            CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE,
            RPC_C_AUTHN_LEVEL_CALL, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
        },
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::VARIANT,
        Wmi::{
            IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
            WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE,
        },
    },
};
use windows_sys::Win32::{
    Devices::Display::{
        DestroyPhysicalMonitors, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply, SetVCPFeature,
        PHYSICAL_MONITOR,
    },
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
};

/// The monitor control code for luminance.
const LUMINANCE: u8 = 0x10;

pub fn displays() -> Result<Vec<Box<dyn Display>>, String> {
    // A desktop computer has no panel in WMI and answers with an error, so an error here
    // only means that there is nothing to add.
    let mut all = panels().unwrap_or_default();
    all.extend(monitors());
    Ok(all)
}

/// Balances `CoInitializeEx`. Every COM object below holds one, so it is released last.
struct Com;

impl Com {
    fn start() -> windows::core::Result<Rc<Self>> {
        // SAFETY: ordinary COM start-up on this thread, undone in `drop`.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let com = Rc::new(Self);
            // It can be set once per process; on later calls the first setting stays.
            let _ = CoInitializeSecurity(
                None, -1, None, None, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
                None, EOAC_NONE, None,
            );
            Ok(com)
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful `CoInitializeEx`.
        unsafe { CoUninitialize() };
    }
}

struct Panel {
    services: IWbemServices,
    /// The WMI object that carries the method for this panel.
    path: BSTR,
    current: u32,
    // Declared last: fields drop in order, and COM must outlive the objects above.
    _com: Rc<Com>,
}

fn read(object: &IWbemClassObject, name: PCWSTR) -> windows::core::Result<VARIANT> {
    let mut value = VARIANT::default();
    // SAFETY: a live object, a NUL-terminated name and a valid out pointer.
    unsafe { object.Get(name, 0, &mut value, None, None)? };
    Ok(value)
}

fn query(services: &IWbemServices, text: &str) -> windows::core::Result<Vec<IWbemClassObject>> {
    let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
    let mut all = vec![];
    // SAFETY: a live connection; `Next` fills at most the one slot it is given.
    unsafe {
        let rows = services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(text), flags, None)?;
        loop {
            let (mut slot, mut count) = ([None], 0);
            rows.Next(5000, &mut slot, &mut count).ok()?;
            match slot {
                [Some(object)] if count == 1 => all.push(object),
                _ => return Ok(all),
            }
        }
    }
}

fn panels() -> windows::core::Result<Vec<Box<dyn Display>>> {
    let com = Com::start()?;
    // SAFETY: standard WMI connection with live interfaces.
    let services = unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let none = BSTR::new();
        let services =
            locator.ConnectServer(&BSTR::from("ROOT\\WMI"), &none, &none, &none, 0, &none, None)?;
        CoSetProxyBlanket(
            &services, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, None, RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE,
        )?;
        services
    };
    let methods = query(&services, "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE")?;
    let mut all: Vec<Box<dyn Display>> = vec![];
    for state in query(&services, "SELECT * FROM WmiMonitorBrightness WHERE Active = TRUE")? {
        let instance = BSTR::try_from(&read(&state, w!("InstanceName"))?)?;
        let current = u32::try_from(&read(&state, w!("CurrentBrightness"))?)?;
        for method in &methods {
            if BSTR::try_from(&read(method, w!("InstanceName"))?)? == instance {
                all.push(Box::new(Panel {
                    services: services.clone(),
                    path: BSTR::try_from(&read(method, w!("__PATH"))?)?,
                    current,
                    _com: com.clone(),
                }));
            }
        }
    }
    Ok(all)
}

impl Panel {
    fn send(&self, value: u8) -> windows::core::Result<()> {
        let name = BSTR::from("WmiSetBrightness");
        // SAFETY: live interfaces, NUL-terminated names and valid out pointers.
        unsafe {
            let mut class = None;
            self.services.GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                Some(&mut class),
                None,
            )?;
            let missing = || windows::core::Error::from(windows::Win32::Foundation::E_NOTIMPL);
            let (mut input, mut output) = (None, None);
            class.ok_or_else(missing)?.GetMethod(&name, 0, &mut input, &mut output)?;
            let arguments = input.ok_or_else(missing)?.SpawnInstance(0)?;
            // WMI passes a 32-bit number as a signed one. 0 means at once.
            arguments.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
            arguments.Put(w!("Brightness"), 0, &VARIANT::from(value), 0)?;
            let mut reply = None;
            self.services.ExecMethod(
                &self.path, &name, WBEM_FLAG_RETURN_WBEM_COMPLETE, None, &arguments,
                Some(&mut reply), None,
            )?;
            // Drivers may leave the reply out. When there is a code, 0 is success.
            let code = reply
                .and_then(|reply| read(&reply, w!("ReturnValue")).ok())
                .filter(|code| !code.is_empty())
                .and_then(|code| u32::try_from(&code).ok());
            match code {
                None | Some(0) => Ok(()),
                Some(_) => Err(windows::Win32::Foundation::E_FAIL.into()),
            }
        }
    }
}

impl Display for Panel {
    fn name(&self) -> String {
        "Built-in display".into()
    }

    fn level(&self) -> (u32, u32) {
        (self.current.min(100), 100)
    }

    fn set(&self, value: u32, _: Change) -> Result<(), String> {
        self.send(value.min(100) as u8).map_err(|error| {
            format!("Windows could not change the built-in display ({:#010x})", error.code().0)
        })
    }
}

/// A DDC/CI monitor. The handle is released when the value is dropped.
struct Monitor {
    handle: PHYSICAL_MONITOR,
    current: u32,
    max: u32,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: one monitor from `GetPhysicalMonitorsFromHMONITOR`, destroyed once.
        unsafe { DestroyPhysicalMonitors(1, &self.handle) };
    }
}

impl Display for Monitor {
    fn name(&self) -> String {
        // Copied out first, because the structure is packed.
        let description = self.handle.szPhysicalMonitorDescription;
        narrow(&description)
    }

    fn level(&self) -> (u32, u32) {
        (self.current.min(self.max), self.max)
    }

    fn set(&self, value: u32, _: Change) -> Result<(), String> {
        // SAFETY: the handle is live until `drop`.
        match unsafe { SetVCPFeature(self.handle.hPhysicalMonitor, LUMINANCE, value) } {
            0 => Err(problem(&format!("{} did not respond", self.name()), crate::win::last_error())),
            _ => Ok(()),
        }
    }
}

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> i32 {
    // SAFETY: `monitors` passes a pointer to its own vector, alive for the whole call.
    unsafe { (*(list as *mut Vec<HMONITOR>)).push(monitor) };
    1
}

fn monitors() -> Vec<Box<dyn Display>> {
    let mut screens: Vec<HMONITOR> = vec![];
    // SAFETY: the callback only runs during this call and gets a pointer to `screens`.
    unsafe { EnumDisplayMonitors(null_mut(), std::ptr::null(), Some(collect), &raw mut screens as LPARAM) };
    let mut all: Vec<Box<dyn Display>> = vec![];
    for screen in screens {
        let mut count = 0;
        // SAFETY: a monitor handle from the enumeration and a valid out pointer.
        if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(screen, &mut count) } == 0 {
            continue;
        }
        let mut found = vec![PHYSICAL_MONITOR::default(); count as usize];
        // SAFETY: the array has exactly `count` entries.
        if count == 0 || unsafe { GetPhysicalMonitorsFromHMONITOR(screen, count, found.as_mut_ptr()) } == 0 {
            continue;
        }
        for handle in found {
            let mut monitor = Monitor { handle, current: 0, max: 0 };
            // SAFETY: a live handle and valid out pointers. This only reads.
            let answered = unsafe {
                GetVCPFeatureAndVCPFeatureReply(
                    monitor.handle.hPhysicalMonitor, LUMINANCE, null_mut(), &mut monitor.current,
                    &mut monitor.max,
                )
            };
            if answered != 0 && monitor.max > 0 {
                all.push(Box::new(monitor));
            }
        }
    }
    all
}
