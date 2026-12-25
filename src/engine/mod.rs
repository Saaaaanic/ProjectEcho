//! Isolated capture worker and native media tools.
mod reader;
pub use reader::Reader;
mod mp4;
pub use mp4::{export, mux};
mod cut;
pub use cut::leading_group;
mod gpu;
mod nvenc;
mod transport;
use anyhow::{Context, Result, ensure};
use nvenc::COUNT;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Graphics::Gdi::HMONITOR,
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
};

// Reserve only packet descriptors up front. Payloads grow with actual backlog.
const MAX_BYTES: usize = 8 << 20;
const WAIT_LIMIT: Duration = Duration::from_secs(3);

fn enqueue(
    tx: &mpsc::SyncSender<Vec<u8>>,
    queued: &AtomicUsize,
    mut packet: Vec<u8>,
) -> Result<()> {
    let size = packet.capacity();
    ensure!(size <= MAX_BYTES, "Encoded packet too large: {size}");
    let start = Instant::now();
    loop {
        if queued
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n + size <= MAX_BYTES).then_some(n + size)
            })
            .is_ok()
        {
            match tx.try_send(packet) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    queued.fetch_sub(size, Ordering::Relaxed);
                    match err {
                        mpsc::TrySendError::Disconnected(_) => {
                            anyhow::bail!("Cache writer disconnected")
                        }
                        mpsc::TrySendError::Full(p) => packet = p,
                    }
                }
            }
        }
        ensure!(
            start.elapsed() < WAIT_LIMIT,
            "Cache writer blocked for 3s queued_bytes={} packet_bytes={size}",
            queued.load(Ordering::Relaxed)
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn stalled_writer_recovers_and_disconnect_is_distinct() {
    let (tx, rx) = mpsc::sync_channel(1);
    let queued = Arc::new(AtomicUsize::new(0));
    enqueue(&tx, &queued, vec![0; MAX_BYTES]).unwrap();
    let count = queued.clone();
    let reader = thread::spawn(move || {
        thread::sleep(Duration::from_millis(650));
        let size = rx.recv().unwrap().capacity();
        count.fetch_sub(size, Ordering::Relaxed);
        assert_eq!(rx.recv().unwrap(), vec![7]);
    });
    enqueue(&tx, &queued, vec![7]).unwrap();
    reader.join().unwrap();
    assert_eq!(queued.load(Ordering::Relaxed), 1);
    assert!(
        enqueue(&tx, &queued, vec![1])
            .unwrap_err()
            .to_string()
            .contains("disconnected")
    );
    assert_eq!(queued.load(Ordering::Relaxed), 1);
}

fn write_segments(rx: mpsc::Receiver<Vec<u8>>, fps: u64, queued: &AtomicUsize) -> Result<()> {
    let mut segment = None;
    for (n, data) in rx.into_iter().enumerate() {
        let started = Instant::now();
        let n = n as u64;
        if n.is_multiple_of(fps) {
            segment = Some(transport::Segment::open(n / fps)?);
        }
        segment
            .as_mut()
            .context("No segment")?
            .frame(&data, n % fps, fps)?;
        let backlog = queued.fetch_sub(data.capacity(), Ordering::Relaxed);
        let ms = started.elapsed().as_millis();
        if ms >= 100 {
            eprintln!("Slow cache write frame={n} write_ms={ms} queued_bytes={backlog}");
        }
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    ensure!(matches!(args.len(), 5 | 6), "Invalid capture arguments");
    let border = args
        .get(5)
        .map(|s| s.parse::<bool>())
        .transpose()?
        .unwrap_or(false);
    let handle = args[0].parse::<usize>()?;
    let height = args[1].parse::<u32>()?;
    let width = height.checked_mul(16).context("Invalid height")? / 9;
    let fps = args[2].parse::<u32>()?;
    let rate = args[3].parse::<u32>()?;
    let limit = args[4].parse::<u64>()?;
    ensure!(
        matches!(height, 720 | 1080 | 1440)
            && (15..=120).contains(&fps)
            && (1..=200).contains(&rate),
        "Unsupported preset"
    );
    ensure!(
        std::path::Path::new("encoder.log").is_file(),
        "Missing session marker"
    );
    ensure!(limit <= 3600, "Invalid worker limit");
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let monitor = HMONITOR(handle as _);
    let item = (handle != 0).then(|| gpu::item(monitor)).transpose()?;
    let size = item
        .as_ref()
        .map(|i| i.Size())
        .transpose()?
        .map_or([width, height], |s| [s.Width as u32, s.Height as u32]);
    ensure!(
        size.iter().all(|n| (1..=16384).contains(n)),
        "Invalid display size"
    );
    let gpu = gpu::Gpu::new(monitor, size, width, height, fps).context("D3D11")?;
    let mut encoder =
        nvenc::Encoder::new(&gpu.device, gpu.textures.clone(), width, height, fps, rate)?;
    let input = if handle == 0 {
        Some(gpu.test_texture(width, height)?)
    } else {
        None
    };
    let capture = item
        .map(|i| gpu::Capture::start(&gpu, i, border))
        .transpose()?;
    let fps = u64::from(fps);
    let (tx, rx) = mpsc::sync_channel(fps as usize * 4);
    let queued = Arc::new(AtomicUsize::new(0));
    let tally = queued.clone();
    let writer = thread::spawn(move || {
        if let Err(e) = write_segments(rx, fps, &tally) {
            eprintln!("Cache write failed: {e:#}");
            std::process::exit(3);
        }
    });
    let (mut sent, mut received, mut repeated) = (0u64, 0u64, 0u64);
    let start = Instant::now();
    let mut origin = None;

    let drain = |encoder: &mut nvenc::Encoder, received: &mut u64, wait: bool| -> Result<bool> {
        let start = Instant::now();
        let packet = encoder.receive(*received as usize % COUNT, *received, wait)?;
        let ms = start.elapsed().as_millis();
        if ms >= 100 {
            eprintln!(
                "Slow encoder receive_ms={ms} queued_bytes={}",
                queued.load(Ordering::Relaxed)
            );
        }
        if let Some(packet) = packet {
            enqueue(&tx, &queued, packet)?;
            *received += 1;
            return Ok(true);
        }
        Ok(false)
    };
    let mut catching_up = false;
    while limit == 0 || sent < limit * fps {
        if let Some(zero) = origin {
            let delay: f64 = zero + sent as f64 / fps as f64 - crate::audio::clock();
            ensure!(
                delay > -8.,
                "Capture fell {:.2}s behind queued_bytes={}",
                -delay,
                queued.load(Ordering::Relaxed)
            );
            if delay < -0.25 && !catching_up {
                eprintln!(
                    "Capture catching up lag_ms={:.0} queued_bytes={}",
                    -delay * 1000.,
                    queued.load(Ordering::Relaxed)
                );
                catching_up = true;
            }
            if delay >= -0.02 {
                catching_up = false;
            }
            if delay > 0. {
                thread::sleep(Duration::from_secs_f64(delay))
            }
        }
        while received < sent {
            let wait = sent - received >= COUNT as u64;
            if !drain(&mut encoder, &mut received, wait)? {
                break;
            }
        }
        let slot = sent as usize % COUNT;
        if let Some(cap) = &capture {
            if let Some(time) = cap.latest(
                &gpu,
                slot,
                origin.map(|zero| zero + (sent + 1) as f64 / fps as f64),
            )? {
                if origin.is_none() {
                    ensure!(
                        (time - crate::audio::clock()).abs() < 1.,
                        "Invalid capture clock"
                    );
                    origin = Some(time);
                    eprintln!("EPOCH {time:.7}");
                }
            } else if sent == 0 {
                ensure!(start.elapsed().as_secs() < 5, "No capture frames");
                thread::sleep(Duration::from_millis(3));
                continue;
            } else {
                // Static desktops can produce no new frames. Check device and item
                // liveness in latest() before repeating the last completed texture.
                while received < sent {
                    drain(&mut encoder, &mut received, true)?;
                }
                gpu.repeat(slot, (slot + COUNT - 1) % COUNT);
                repeated += 1;
            }
        } else if let Some(tex) = &input {
            gpu.convert(tex, slot)?;
            origin.get_or_insert_with(crate::audio::clock);
        }
        let submit = Instant::now();
        encoder.submit(slot, sent)?;
        let ms = submit.elapsed().as_millis();
        if ms >= 100 {
            eprintln!("Slow encoder submit_ms={ms}");
        }
        sent += 1;
        if sent.is_multiple_of(fps * 5) {
            eprintln!("NATIVE frames={sent} repeated={repeated}");
        }
    }
    drop(capture);
    while received < sent {
        drain(&mut encoder, &mut received, true)?;
    }
    drop(tx);
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("Cache writer panicked"))?;
    Ok(())
}
