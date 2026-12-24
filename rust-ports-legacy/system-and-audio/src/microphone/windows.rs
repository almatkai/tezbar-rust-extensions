use super::Input;
use std::ptr::null;
use windows::Win32::{
    Media::Audio::{
        eCapture, eConsole, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
        MMDeviceEnumerator,
    },
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    },
};

#[derive(Default)]
pub(super) struct Audio;

struct Apartment;
impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

fn endpoint() -> windows::core::Result<(String, IAudioEndpointVolume)> {
    // Callers keep this thread's COM apartment alive for the lifetime of the endpoint.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)?;
        let id = device.GetId()?;
        let name = id.to_string();
        CoTaskMemFree(Some(id.0.cast()));
        Ok((name?, device.Activate(CLSCTX_ALL, None)?))
    }
}

fn effective(volume: &IAudioEndpointVolume) -> windows::core::Result<u8> {
    unsafe {
        if volume.GetMute()?.as_bool() {
            return Ok(0);
        }
        let scalar = volume.GetMasterVolumeLevelScalar()?;
        Ok((scalar * 100.0).round() as u8)
    }
}

impl Audio {
    pub(super) fn read(&self) -> Result<Input, String> {
        let _apartment = Apartment::enter().map_err(|error| error.to_string())?;
        let (device, volume) = endpoint().map_err(|error| error.to_string())?;
        let level = effective(&volume).map_err(|error| error.to_string())?;
        Ok(Input { device, level })
    }

    pub(super) fn set(&mut self, expected: &Input, level: u8) -> Result<(), String> {
        let _apartment = Apartment::enter().map_err(|error| error.to_string())?;
        let (device, volume) = endpoint().map_err(|error| error.to_string())?;
        if expected.device != device
            || expected.level != effective(&volume).map_err(|error| error.to_string())?
        {
            return Err(
                "The default microphone or its level changed. Run the command again.".into(),
            );
        }
        unsafe {
            if level == 0 {
                volume
                    .SetMute(true, null())
                    .map_err(|error| error.to_string())?;
            } else {
                let prior = volume
                    .GetMasterVolumeLevelScalar()
                    .map_err(|error| error.to_string())?;
                volume
                    .SetMasterVolumeLevelScalar(f32::from(level) / 100.0, null())
                    .map_err(|error| error.to_string())?;
                if let Err(error) = volume.SetMute(false, null()) {
                    if let Err(rollback) = volume.SetMasterVolumeLevelScalar(prior, null()) {
                        return Err(format!(
                            "Could not unmute ({error}) or restore the prior level ({rollback})"
                        ));
                    }
                    return Err(error.to_string());
                }
            }
        }
        if effective(&volume).map_err(|error| error.to_string())? != level {
            return Err("Windows did not confirm the requested microphone level".into());
        }
        Ok(())
    }
}
