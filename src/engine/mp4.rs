use super::{cut, transport};
use crate::{
    media::{Clip, Job},
    tracks::Mixer,
};
use anyhow::{Context, Result, ensure};
use std::{path::Path, sync::atomic::Ordering::Relaxed};
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::*},
    core::HSTRING,
};

pub struct Runtime;
impl Runtime {
    pub fn start() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(e.into());
            }
        }
        Ok(Self)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn ratio(a: u32, b: u32) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}
fn ticks(n: u64, rate: u64) -> i64 {
    (n * 10_000_000 / rate) as i64
}
fn sample(bytes: &[u8], start: i64, end: i64, key: bool) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len().try_into()?)?;
        let mut ptr = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(start)?;
        sample.SetSampleDuration(end - start)?;
        if key {
            sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        }
        Ok(sample)
    }
}

fn audio_type(aac: bool) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(
            &MF_MT_SUBTYPE,
            if aac {
                &MFAudioFormat_AAC
            } else {
                &MFAudioFormat_PCM
            },
        )?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            if aac { 24000 } else { 192000 },
        )?;
        if aac {
            t.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        } else {
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        }
        Ok(t)
    }
}

pub fn mux<'a>(
    dest: &Path,
    clip: &Clip,
    height: u32,
    paths: impl Iterator<Item = &'a Path>,
    mut mixer: Mixer,
    job: &Job,
) -> Result<()> {
    let _runtime = Runtime::start()?;
    let mut paths = paths.peekable();
    let t = h264(paths.peek().context("No replay data")?, height, clip.fps)?;
    let fps = clip.fps as u64;
    let frames = (clip.length * fps as f64).round() as u64;
    let (writer, video, audio) = sink(dest, &t, &t)?;
    let mut n = 0;
    for path in paths {
        let mut first = true;
        transport::samples(path, |data| {
            job.check()?;
            let packet = sample(data, ticks(n, fps), ticks(n + 1, fps), first)?;
            first = false;
            unsafe {
                writer.WriteSample(video, &packet)?;
            }
            write_audio(&writer, audio, &mut mixer, n, fps)?;
            n += 1;
            job.percent.store((n * 100 / frames) as usize, Relaxed);
            Ok(n < frames)
        })?;
        if n == frames {
            break;
        }
    }
    ensure!(n == frames, "Incomplete replay");
    unsafe {
        writer.Finalize()?;
    }
    Ok(())
}

fn h264(path: &Path, height: u32, fps: u32) -> Result<IMFMediaType> {
    let [sps, pps] = cut::headers(path)?;
    let prefix = &[0u8, 0, 0, 1][..];
    let sequence = [prefix, &sps, prefix, &pps].concat();
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ratio(height * 16 / 9, height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, ratio(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, ratio(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &sequence)?;
        Ok(t)
    }
}

// Wrap just the first compressed GOP in a seekable memory stream. No raw
// frames or discarded pre-roll are written to the clips folder.
pub(super) fn group(input: &Path, height: u32, fps: u32) -> Result<IMFByteStream> {
    unsafe {
        let stream =
            windows::Win32::UI::Shell::SHCreateMemStream(None).context("Create GOP stream")?;
        let buffer = MFCreateMFByteStreamOnStream(&stream)?;
        {
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from("boundary.mp4"), &buffer, None)?;
            let t = h264(input, height, fps)?;
            let id = writer.AddStream(&t)?;
            writer.SetInputMediaType(id, &t, None)?;
            writer.BeginWriting()?;
            let mut n = 0;
            transport::samples(input, |data| {
                let frame = sample(data, ticks(n, fps as u64), ticks(n + 1, fps as u64), n == 0)?;
                writer.WriteSample(id, &frame)?;
                n += 1;
                Ok(true)
            })?;
            ensure!(n == fps as u64, "Incomplete keyframe group");
            writer.Finalize()?;
        }
        drop(buffer);
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        Ok(MFCreateMFByteStreamOnStream(&stream)?)
    }
}

fn sink(
    dest: &Path,
    source: &IMFMediaType,
    target: &IMFMediaType,
) -> Result<(IMFSinkWriter, u32, u32)> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.context("MP4 settings")?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(dest.as_os_str()), None, &attrs)?;
        let video = writer.AddStream(target)?;
        let audio = writer.AddStream(&audio_type(true)?)?;
        writer
            .SetInputMediaType(video, source, None)
            .context("Video input")?;
        writer
            .SetInputMediaType(audio, &audio_type(false)?, None)
            .context("AAC encoder")?;
        writer.BeginWriting()?;
        Ok((writer, video, audio))
    }
}
fn write_audio(
    writer: &IMFSinkWriter,
    audio: u32,
    mixer: &mut Mixer,
    n: u64,
    fps: u64,
) -> Result<()> {
    let a = n * 48000 / fps;
    let b = (n + 1) * 48000 / fps;
    let pcm = mixer.read((b - a) as usize)?;
    // Windows x64 stores the signed stereo samples in little-endian order.
    let bytes = unsafe { std::slice::from_raw_parts(pcm.as_ptr().cast::<u8>(), pcm.len() * 2) };
    let sound = sample(bytes, ticks(a, 48000), ticks(b, 48000), true)?;
    unsafe {
        writer.WriteSample(audio, &sound)?;
    }

    Ok(())
}

pub fn export(path: &Path, dest: &Path, clip: &Clip, job: &Job) -> Result<()> {
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::core::GUID;
    let _runtime = Runtime::start()?;
    let fps = clip.fps as u64;
    ensure!((15..=120).contains(&fps), "Invalid frame rate");
    let start = (clip.from * fps as f64).round() as u64;
    let count = ((clip.to - clip.from) * fps as f64).round() as u64;
    ensure!(count > 0, "Empty trim");
    let mut mixer = Mixer::open(&path.with_extension("echo"), clip)?;
    mixer.skip((start * 48000 / fps) as usize, || job.cancel.load(Relaxed))?;
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(video, true)?;
        let original = reader.GetNativeMediaType(video, 0)?;
        ensure!(
            original.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_H264,
            "Expected H.264"
        );
        let (writer, v, a) = if start == 0 && clip.to == clip.length {
            reader.SetCurrentMediaType(video, None, &original)?;
            sink(dest, &original, &original)?
        } else {
            let size = original.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let target = MFCreateMediaType()?;
            target.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            target.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            target.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            target.SetUINT64(&MF_MT_FRAME_RATE, ratio(clip.fps, 1))?;
            target.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, ratio(1, 1))?;
            target.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            target.SetUINT32(
                &MF_MT_AVG_BITRATE,
                original
                    .GetUINT32(&MF_MT_AVG_BITRATE)
                    .unwrap_or(15000000)
                    .clamp(8000000, 50000000),
            )?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(video, None, &input)?;
            if start > 0 {
                reader
                    .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(ticks(start, fps)))?;
            }
            sink(dest, &reader.GetCurrentMediaType(video)?, &target)?
        };
        let mut n = 0;
        while n < count {
            job.check()?;
            let (mut flags, mut time, mut frame) = (0, 0, None);
            reader.ReadSample(
                video,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut frame),
            )?;
            ensure!(
                flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 == 0,
                "Incomplete video export"
            );
            let Some(frame) = frame else { continue };
            if start > 0 && time + 5_000_000 / (fps as i64) < ticks(start, fps) {
                continue;
            }
            if start > 0 || clip.to != clip.length {
                frame.SetSampleTime(ticks(n, fps))?;
                frame.SetSampleDuration(ticks(n + 1, fps) - ticks(n, fps))?;
            }
            writer.WriteSample(v, &frame)?;
            write_audio(&writer, a, &mut mixer, n, fps)?;
            n += 1;
            job.percent.store((n * 100 / count) as usize, Relaxed);
        }
        writer.Finalize()?;
    }
    Ok(())
}
