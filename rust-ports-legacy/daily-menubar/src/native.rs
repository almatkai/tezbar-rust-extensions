use serde_json::Value;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ReminderTarget {
    pub id: String,
    pub source: String,
    pub title: String,
    pub modified_at: String,
}

#[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
mod apple {
    use super::ReminderTarget;
    use serde_json::Value;
    use std::ffi::{c_char, c_void, CStr, CString};
    extern "C" {
        fn free(p: *mut c_void);
        fn daily_calendar(
            action: *const c_char,
            id: *const c_char,
            source: *const c_char,
            title: *const c_char,
            modified_at: *const c_char,
            events: bool,
            reminders: bool,
        ) -> *mut c_char;
        fn daily_geocode(address: *const c_char) -> *mut c_char;
        pub fn daily_pump_main_queue();
    }

    fn decode(ptr: *mut c_char) -> Result<Value, String> {
        if ptr.is_null() {
            return Err("macOS service returned no data".into());
        }
        // The bridge returns a NUL-terminated strdup allocation.
        let result = unsafe { serde_json::from_slice::<Value>(CStr::from_ptr(ptr).to_bytes()) };
        unsafe { free(ptr.cast()) };
        let value = result.map_err(|_| "macOS service returned invalid data")?;
        match value["error"].as_str() {
            Some(error) => Err(error.into()),
            None => Ok(value),
        }
    }

    pub fn calendar(
        action: String,
        target: Option<ReminderTarget>,
        events: bool,
        reminders: bool,
    ) -> Result<Value, String> {
        let action = CString::new(action).map_err(|_| "Invalid calendar action")?;
        let target = target.unwrap_or_default();
        let id = CString::new(target.id).map_err(|_| "Invalid item identifier")?;
        let source = CString::new(target.source).map_err(|_| "Invalid source identifier")?;
        let title = CString::new(target.title).map_err(|_| "Invalid reminder title")?;
        let modified_at =
            CString::new(target.modified_at).map_err(|_| "Invalid reminder revision")?;
        decode(unsafe {
            daily_calendar(
                action.as_ptr(),
                id.as_ptr(),
                source.as_ptr(),
                title.as_ptr(),
                modified_at.as_ptr(),
                events,
                reminders,
            )
        })
    }

    pub fn geocode(address: String) -> Result<Value, String> {
        let address = CString::new(address).map_err(|_| "Invalid address")?;
        decode(unsafe { daily_geocode(address.as_ptr()) })
    }
}

// App frameworks may call back on the process main thread. The protocol
// runs independently while that thread services the native run loop.
pub fn serve<E: tezbar_extension_sdk::Extension + Send + Sync + 'static>(
    extension: E,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    #[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
    {
        let worker =
            std::thread::spawn(move || runtime.block_on(tezbar_visible_replies::serve(extension)));
        while !worker.is_finished() {
            unsafe { apple::daily_pump_main_queue() };
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        worker
            .join()
            .map_err(|_| "Extension protocol worker panicked".to_string())?
    }
    #[cfg(any(not(target_os = "macos"), feature = "protocol-fixtures"))]
    runtime.block_on(tezbar_visible_replies::serve(extension))
}

pub async fn calendar(
    action: &str,
    target: Option<ReminderTarget>,
    events: bool,
    reminders: bool,
) -> Result<Value, String> {
    #[cfg(feature = "protocol-fixtures")]
    {
        let _ = (events, reminders);
        let path =
            std::env::var_os("TEZBAR_CALENDAR_FIXTURE").ok_or("Calendar fixture required")?;
        let value: Value = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        if matches!(action, "agenda" | "sources") {
            return Ok(value);
        }
        let target = target.unwrap_or_default();
        if matches!(action, "complete" | "delete") {
            if value["reminderAccess"] != "granted" {
                return Err("Reminders access is unavailable".into());
            }
            let item = value["reminders"]
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| item["id"] == target.id && item["sourceId"] == target.source)
                })
                .filter(|item| item["writable"] == true)
                .ok_or("Reminder is no longer writable in the original list")?;
            if item["completed"] == true {
                return Err("Reminder is already complete".into());
            }
            if item["title"] != target.title
                || crate::text(item, "modifiedAt") != target.modified_at
            {
                return Err("Reminder changed. Use the current menu.".into());
            }
        }
        let path = std::env::var_os("TEZBAR_CALENDAR_FIXTURE_LOG")
            .ok_or("Calendar fixture log required")?;
        use std::io::Write;
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        writeln!(
            log,
            "{}",
            serde_json::json!({"action": action, "id": target.id, "sourceId": target.source})
        )
        .map_err(|e| e.to_string())?;
        return Ok(serde_json::json!({"ok": true, "access": "granted"}));
    }
    #[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
    {
        let action = action.to_owned();
        tokio::task::spawn_blocking(move || apple::calendar(action, target, events, reminders))
            .await
            .map_err(|e| e.to_string())?
    }
    #[cfg(all(not(target_os = "macos"), not(feature = "protocol-fixtures")))]
    {
        let _ = (action, target, events, reminders);
        Err("Menubar Calendar requires macOS".into())
    }
}

pub async fn geocode(address: &str) -> Result<Value, String> {
    #[cfg(feature = "protocol-fixtures")]
    {
        let _ = address;
        let data = std::env::var("TEZBAR_WEATHER_GEOCODE_FIXTURE")
            .map_err(|_| "Geocode fixture required")?;
        return serde_json::from_str(&data).map_err(|error| error.to_string());
    }
    #[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
    {
        let address = address.to_owned();
        tokio::task::spawn_blocking(move || apple::geocode(address))
            .await
            .map_err(|e| e.to_string())?
    }
    #[cfg(all(not(target_os = "macos"), not(feature = "protocol-fixtures")))]
    {
        let _ = address;
        Err("Address lookup requires macOS".into())
    }
}
