//! Small previews of pictures, made by the picture library of Windows.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use crate::{
    kit,
    win::{problem, wide, Com},
};
use std::{path::Path, ptr::null};
use windows::{
    core::Interface,
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR, IWICBitmapDecoder,
            IWICBitmapSource, IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
            WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{CoCreateInstance, IStream, CLSCTX_INPROC_SERVER, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET},
        UI::Shell::SHCreateMemStream,
    },
};

const FAILED: &str = "The picture could not be read";
/// A picture that claims to be larger than this is not opened.
const MOST_PIXELS: u64 = 200_000_000;

/// The size that fits into a square of `most` pixels without stretching.
fn fit(width: u32, height: u32, most: u32) -> (u32, u32) {
    let long = width.max(height).max(1);
    if long <= most {
        return (width.max(1), height.max(1));
    }
    let scale = |side: u32| ((u64::from(side) * u64::from(most) / u64::from(long)) as u32).max(1);
    (scale(width), scale(height))
}

/// A preview of a picture file as a `data:` address.
pub fn of_file(path: &Path, most: u32) -> Result<String, String> {
    let _com = Com::start();
    // SAFETY: COM runs on this thread.
    unsafe {
        let factory = factory()?;
        let name = wide(&path.to_string_lossy());
        let decoder = factory
            .CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .map_err(problem(FAILED))?;
        shrink(&factory, &decoder, most)
    }
}

/// The same for a picture in memory.
pub fn of_bytes(bytes: &[u8], most: u32) -> Result<String, String> {
    let _com = Com::start();
    // SAFETY: COM runs on this thread; the stream keeps its own copy of the bytes.
    unsafe {
        let factory = factory()?;
        let stream = SHCreateMemStream(Some(bytes)).ok_or(FAILED)?;
        let decoder =
            factory.CreateDecoderFromStream(&stream, null(), WICDecodeMetadataCacheOnDemand).map_err(problem(FAILED))?;
        shrink(&factory, &decoder, most)
    }
}

unsafe fn factory() -> Result<IWICImagingFactory, String> {
    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(problem(FAILED))
}

unsafe fn shrink(factory: &IWICImagingFactory, decoder: &IWICBitmapDecoder, most: u32) -> Result<String, String> {
    let frame = decoder.GetFrame(0).map_err(problem(FAILED))?;
    let (mut width, mut height) = (0, 0);
    frame.GetSize(&mut width, &mut height).map_err(problem(FAILED))?;
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        return Err("The picture is too large for a preview".into());
    }
    let (width, height) = fit(width, height, most);
    let encode = || -> windows::core::Result<IStream> {
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat24bppBGR,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let output = SHCreateMemStream(None).ok_or_else(windows::core::Error::empty)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, null())?;
        encoder.Initialize(&output, WICBitmapEncoderNoCache)?;
        let mut target = None;
        encoder.CreateNewFrame(&mut target, std::ptr::null_mut())?;
        let target = target.ok_or_else(windows::core::Error::empty)?;
        target.Initialize(None)?;
        target.SetSize(width, height)?;
        target.SetPixelFormat(&mut GUID_WICPixelFormat24bppBGR.clone())?;
        target.WriteSource(&converter.cast::<IWICBitmapSource>()?, null())?;
        target.Commit()?;
        encoder.Commit()?;
        Ok(output)
    };
    let output = encode().map_err(problem(FAILED))?;
    let mut about = STATSTG::default();
    output.Stat(&mut about, STATFLAG_NONAME).map_err(problem(FAILED))?;
    output.Seek(0, STREAM_SEEK_SET, None).map_err(problem(FAILED))?;
    let mut bytes = vec![0u8; about.cbSize as usize];
    let mut read = 0;
    output.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut read)).ok().map_err(problem(FAILED))?;
    bytes.truncate(read as usize);
    Ok(kit::data_uri("image/jpeg", &bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white bitmap file of the given size.
    fn bitmap(width: u32, height: u32) -> Vec<u8> {
        let row = (width * 3).div_ceil(4) * 4;
        let size = row * height;
        let mut file = b"BM".to_vec();
        file.extend((54 + size).to_le_bytes());
        file.extend([0; 4]);
        file.extend(54u32.to_le_bytes());
        file.extend(40u32.to_le_bytes());
        file.extend(width.to_le_bytes());
        file.extend(height.to_le_bytes());
        file.extend([1, 0, 24, 0]);
        file.extend([0; 24]);
        file.extend(vec![0xff; size as usize]);
        file
    }

    #[test]
    fn sizes_keep_their_shape() {
        assert_eq!(fit(3840, 2160, 240), (240, 135));
        assert_eq!(fit(100, 50, 240), (100, 50));
        assert_eq!(fit(1, 100_000, 240), (1, 240));
        assert_eq!(fit(0, 0, 240), (1, 1));
    }

    #[test]
    fn pictures_become_small_jpegs() {
        let picture = bitmap(640, 480);
        let from_memory = of_bytes(&picture, 100).unwrap();
        assert!(from_memory.starts_with("data:image/jpeg;base64,/9j/"), "{from_memory}");
        assert!(from_memory.len() < 4000);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("Снимок 🙂.bmp");
        std::fs::write(&file, &picture).unwrap();
        assert_eq!(of_file(&file, 100).unwrap(), from_memory);
        assert!(of_bytes(b"not a picture", 100).is_err());
        assert!(of_bytes(&[], 100).is_err());
        assert!(of_file(&folder.path().join("none.png"), 100).is_err());
    }
}
