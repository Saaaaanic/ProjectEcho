use super::mp4::Runtime;
use anyhow::{Context, Result, ensure};
use std::path::Path;
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::StructuredStorage::PROPVARIANT},
    core::{GUID, HSTRING, Interface},
};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

pub struct Reader {
    source: IMFSourceReader,
    pub size: [usize; 2],
    nv12: bool,
    _runtime: Runtime,
}
impl Reader {
    pub fn open(path: &Path, size: Option<[usize; 2]>) -> Result<Self> {
        Self::create(path, size, None)
    }
    pub fn group(path: &Path, h: u32, fps: u32) -> Result<Self> {
        Self::create(path, None, Some((h, fps)))
    }
    fn create(path: &Path, size: Option<[usize; 2]>, group: Option<(u32, u32)>) -> Result<Self> {
        let runtime = Runtime::start()?;
        let nv12 = group.is_some();
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.context("Reader settings")?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            let source = if let Some((height, fps)) = group {
                let stream = super::mp4::group(path, height, fps)?;
                MFCreateSourceReaderFromByteStream(&stream, &attrs)?
            } else {
                MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs)?
            };
            source.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            source.SetStreamSelection(VIDEO, true)?;
            let shape = source
                .GetNativeMediaType(VIDEO, 0)?
                .GetUINT64(&MF_MT_FRAME_SIZE)?;
            let size = size.unwrap_or([(shape >> 32) as usize, shape as u32 as usize]);
            ensure!(
                (1..=4096).contains(&size[0]) && (1..=2160).contains(&size[1]),
                "Unsupported video size"
            );
            let format = MFCreateMediaType()?;
            format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            format.SetGUID(
                &MF_MT_SUBTYPE,
                if nv12 {
                    &MFVideoFormat_NV12
                } else {
                    &MFVideoFormat_RGB32
                },
            )?;
            format.SetUINT64(&MF_MT_FRAME_SIZE, (size[0] as u64) << 32 | size[1] as u64)?;
            if !nv12 {
                format.SetUINT32(&MF_MT_DEFAULT_STRIDE, (size[0] * 4) as u32)?;
            }
            source.SetCurrentMediaType(VIDEO, None, &format)?;
            Ok(Self {
                source,
                size,
                nv12,
                _runtime: runtime,
            })
        }
    }

    pub fn seek(&self, time: f64) -> Result<()> {
        let pos = PROPVARIANT::from((time * 1e7).round() as i64);
        unsafe {
            self.source.SetCurrentPosition(&GUID::zeroed(), &pos)?;
        }
        Ok(())
    }

    pub fn frame(&self, time: f64) -> Result<Option<Vec<u8>>> {
        unsafe {
            loop {
                let (mut pts, mut flags, mut sample) = (0, 0, None);
                self.source.ReadSample(
                    VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut pts),
                    Some(&mut sample),
                )?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                ensure!(
                    flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
                    "Media reader failed"
                );
                let Some(sample) = sample else { continue };
                let duration = sample.GetSampleDuration().unwrap_or(1);
                if pts + duration <= (time * 1e7).round() as i64 {
                    continue;
                }
                let b = sample.ConvertToContiguousBuffer()?;
                let area = self.size[0] * self.size[1];
                let mut pixels = vec![0; if self.nv12 { area * 3 / 2 } else { area * 4 }];
                if let Ok(image) = b.cast::<IMF2DBuffer>() {
                    ensure!(
                        image.GetContiguousLength()? as usize == pixels.len(),
                        "Image dimensions changed"
                    );
                    image.ContiguousCopyTo(&mut pixels)?;
                } else {
                    let mut ptr = std::ptr::null_mut();
                    let mut length = 0;
                    b.Lock(&mut ptr, None, Some(&mut length))?;
                    if length as usize == pixels.len() {
                        std::ptr::copy_nonoverlapping(ptr, pixels.as_mut_ptr(), pixels.len());
                    }
                    b.Unlock()?;
                    ensure!(length as usize == pixels.len(), "Unsupported video stride");
                }
                if self.nv12 {
                    return Ok(Some(pixels));
                }
                for p in pixels.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                    p[3] = 255;
                }
                return Ok(Some(pixels));
            }
        }
    }
}
