use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::*},
    },
    thread,
    time::Duration,
};
use wasapi::*;
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, Performance::*},
};

pub const BYTES: usize = 48000 * 4;
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub enum Source {
    Pc(String),
    Mic(String),
    App(String),
}
impl Source {
    pub fn label(&self) -> &str {
        match self {
            Self::Pc(s) | Self::Mic(s) | Self::App(s) => s,
        }
    }
    pub fn included(&self, apps: bool) -> bool {
        matches!(self, Self::Mic(_)) || matches!(self, Self::App(_)) == apps
    }
}
pub fn clock() -> f64 {
    unsafe {
        let mut n = 0;
        let mut f = 0;
        QueryPerformanceCounter(&mut n);
        QueryPerformanceFrequency(&mut f);
        n as f64 / f as f64
    }
}
pub fn processes() -> Vec<(u32, String)> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return vec![];
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut result = vec![];
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            let end = entry.szExeFile.iter().position(|&x| x == 0).unwrap_or(260);
            result.push((
                entry.th32ProcessID,
                String::from_utf16_lossy(&entry.szExeFile[..end]),
            ));
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
        result
    }
}
pub fn names(direction: Direction) -> Result<Vec<String>> {
    let devices = DeviceEnumerator::new()?.get_device_collection(direction)?;
    (0..devices.get_nbr_devices()?)
        .map(|i| Ok(devices.get_device_at_index(i)?.get_friendlyname()?))
        .collect()
}
// Position contiguous packets by sample count. WASAPI timestamps can jitter
// by several samples even when the audio device has delivered every frame.
#[derive(Default)]
struct PacketClock {
    next: Option<i64>,
}
impl PacketClock {
    fn place(&mut self, measured: i64, frames: u32, discontinuity: bool) -> i64 {
        let start = self
            .next
            .filter(|next| !discontinuity && next.abs_diff(measured) < 960)
            .unwrap_or(measured);
        self.next = Some(start + i64::from(frames));
        start
    }
}
#[derive(Clone, Default)]
pub struct Session {
    pub epoch: Arc<AtomicU64>,
    pub stop: Arc<AtomicBool>,
    pub live: Arc<AtomicU64>,
}
impl Session {
    pub fn elapsed(&self) -> f64 {
        let t = self.epoch.load(Acquire);
        if t == 0 {
            0.
        } else {
            clock() - f64::from_bits(t)
        }
    }
    pub fn listen(&self, root: &Path, index: usize, source: Source) -> thread::JoinHandle<()> {
        let state = self.clone();
        let root = root.to_owned();
        thread::spawn(move || {
            if initialize_mta().is_err() {
                return;
            }
            while !state.stop.load(Relaxed) {
                let _ = state.record(&root, index, &source);
                state.live.fetch_and(!(1 << index), Relaxed);
                for _ in 0..20 {
                    if state.stop.load(Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            unsafe { deinitialize() }
        })
    }
    fn record(&self, root: &Path, index: usize, source: &Source) -> Result<()> {
        let mut pid = None;
        let mut client = match source {
            Source::App(name) => {
                let Some((id, _)) = processes()
                    .into_iter()
                    .find(|(_, s)| s.eq_ignore_ascii_case(name))
                else {
                    bail!("App closed")
                };
                pid = Some(id);
                AudioClient::new_application_loopback_client(id, true)?
            }
            Source::Pc(name) | Source::Mic(name) => {
                let dir = if matches!(source, Source::Pc(_)) {
                    Direction::Render
                } else {
                    Direction::Capture
                };
                let devices = DeviceEnumerator::new()?;
                let device = if name == "Default output" {
                    devices.get_default_device(dir)?
                } else {
                    devices
                        .get_device_collection(dir)?
                        .get_device_with_name(name)?
                };
                device.get_iaudioclient()?
            }
        };
        let fmt = WaveFormat::new(16, 16, SampleType::Int, 48000, 2, None);
        client.initialize_client(
            &fmt,
            Direction::Capture,
            wasapi::StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: 0,
            },
            None,
        )?;
        let event = client.set_get_eventhandle()?;
        let capture = client.get_audiocaptureclient()?;
        client.start_stream()?;
        let mut data = vec![0; BYTES];
        let mut last_check = clock();
        let mut timeline = PacketClock::default();
        let mut current: Option<(usize, usize, BufWriter<File>)> = None;
        self.live.fetch_or(1 << index, Relaxed);
        while !self.stop.load(Relaxed) {
            let _ = event.wait_for_event(100);
            // Flush before the next video segment can become eligible for a save,
            // even if the device stops returning audio packets.
            if let Some((sec, _, writer)) = &mut current
                && self.elapsed() >= (*sec + 1) as f64
            {
                writer.flush()?;
                current = None;
            }
            if clock() - last_check > 2. {
                if let Some(id) = pid
                    && !processes().iter().any(|(p, _)| *p == id)
                {
                    break;
                }
                last_check = clock();
            }
            while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
                let (frames, info) = capture.read_from_device(&mut data)?;
                if frames == 0 {
                    break;
                }
                let epoch = self.epoch.load(Acquire);
                if epoch == 0 {
                    continue;
                }
                let mut t = info.timestamp as f64 / 1e7;
                if info.flags.timestamp_error || (clock() - t).abs() > 1. {
                    t = clock() - frames as f64 / 48000.
                }
                let measured = ((t - f64::from_bits(epoch)) * 48000.).round() as i64;
                let start = timeline.place(measured, frames, info.flags.data_discontinuity);
                if info.flags.silent {
                    if let Some((_, _, writer)) = &mut current {
                        writer.flush()?;
                    }
                    continue;
                }
                let mut offset = (-start).max(0) as usize;
                while offset < frames as usize {
                    let pos = (start + offset as i64) as usize * 4;
                    let sec = pos / BYTES;
                    if current.as_ref().is_none_or(|(n, _, _)| *n != sec) {
                        if let Some((_, _, mut writer)) = current.take() {
                            writer.flush()?;
                        }
                        let file = File::options()
                            .create(true)
                            .truncate(false)
                            .write(true)
                            .open(root.join(format!("{sec}-{index}.pcm")))?;
                        file.set_len(BYTES as u64)?;
                        current = Some((sec, 0, BufWriter::with_capacity(16 * 1024, file)));
                    }
                    let count = (BYTES - pos % BYTES).min((frames as usize - offset) * 4);
                    if let Some((_, next, file)) = &mut current {
                        if pos % BYTES != *next {
                            file.seek(SeekFrom::Start((pos % BYTES) as u64))?;
                        }
                        *next = pos % BYTES + count;
                        file.write_all(&data[offset * 4..offset * 4 + count])?;
                    }
                    offset += count / 4;
                }
            }
        }
        Ok(())
    }
}

#[test]
fn packet_jitter_preserves_all_samples() {
    let mut clock = PacketClock::default();
    for i in 0..6000 {
        let jitter = if i == 0 { 0 } else { i % 11 - 5 };
        assert_eq!(clock.place(i * 480 + jitter, 480, false), i * 480);
    }
    assert_eq!(clock.place(3_000_000, 480, true), 3_000_000);
}

#[test]
fn jittered_tone_has_no_gaps_or_overwrites() {
    let mut clock = PacketClock::default();
    let tone: Vec<i16> = (0..48000)
        .map(|i| (16000. * (std::f64::consts::TAU * 997. * i as f64 / 48000.).sin()) as i16)
        .collect();
    let mut captured = vec![0; 48000];
    for (i, data) in tone.as_chunks::<480>().0.iter().enumerate() {
        let jitter = [0, 5, -11, 32, -28][i % 5];
        let start = clock.place((i * 480) as i64 + jitter, 480, false) as usize;
        captured[start..start + 480].copy_from_slice(data);
    }
    assert!(captured == tone);
}
