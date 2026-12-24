use super::Input;
use std::process::Command;

#[derive(Default)]
pub(super) struct Audio;

#[repr(C)]
struct Property {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const Property,
        qualifier_size: u32,
        qualifier: *const std::ffi::c_void,
        size: *mut u32,
        data: *mut std::ffi::c_void,
    ) -> i32;
}

fn device() -> Result<u32, String> {
    let property = Property {
        selector: u32::from_be_bytes(*b"dIn "),
        scope: u32::from_be_bytes(*b"glob"),
        element: 0,
    };
    let mut device = 0_u32;
    let mut size = 4;
    // Query the default input of kAudioObjectSystemObject into one AudioDeviceID.
    let status = unsafe {
        AudioObjectGetPropertyData(
            1,
            &property,
            0,
            std::ptr::null(),
            &mut size,
            (&mut device as *mut u32).cast(),
        )
    };
    if status != 0 || size != 4 || device == 0 {
        return Err("No default microphone is available".into());
    }
    Ok(device)
}

fn script(source: &str) -> Result<String, String> {
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", source])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "macOS rejected the input volume operation ({})",
            output.status
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().into())
}

impl Audio {
    pub(super) fn read(&self) -> Result<Input, String> {
        let id = device()?;
        let level = script("input volume of (get volume settings)")?
            .parse::<u8>()
            .ok()
            .filter(|value| *value <= 100)
            .ok_or("Input volume is unavailable")?;
        if device()? != id {
            return Err("The default microphone changed".into());
        }
        Ok(Input {
            device: id.to_string(),
            level,
        })
    }

    pub(super) fn set(&mut self, expected: &Input, level: u8) -> Result<(), String> {
        if device()?.to_string() != expected.device {
            return Err("The default microphone changed. Run the command again.".into());
        }
        // Compare and write in one script. All interpolated values are bounded integers.
        let source = format!(
            "if (input volume of (get volume settings)) is not {} then return -1\nset volume input volume {}\nreturn (input volume of (get volume settings))",
            expected.level, level
        );
        let reply = script(&source)?;
        if reply.parse::<u8>() != Ok(level) || device()?.to_string() != expected.device {
            return Err("macOS did not confirm the requested microphone level".into());
        }
        Ok(())
    }
}
