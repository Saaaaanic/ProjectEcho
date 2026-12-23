use super::{gpu::Gpu, nvenc::Encoder, transport::Segment};
use crate::media::{Job, Settings};
use anyhow::{Context, Result, ensure};
use std::{fs::File, io::Read, path::Path};
use windows::Win32::Graphics::Gdi::HMONITOR;

// Native segments always start with PAT, PMT and one video PES. Reject
// anything else instead of applying this optimization to arbitrary TS files.
pub(super) fn headers(path: &Path) -> Result<[Vec<u8>; 2]> {
    let mut packet = [0u8; 188];
    let mut file = File::open(path)?;
    file.read_exact(&mut packet)?;
    file.read_exact(&mut packet)?;
    file.read_exact(&mut packet)?;
    ensure!(
        packet[..3] == [0x47, 0x41, 0] && packet[4] == 7 && packet[12..16] == [0, 0, 1, 0xe0],
        "Unexpected transport layout"
    );
    let payload = &packet[26..];
    let parameter = |kind: u8| -> Result<Vec<u8>> {
        let start = payload
            .windows(4)
            .position(|p| p[..3] == [0, 0, 1] && p[3] & 31 == kind)
            .context("Missing H.264 parameter set")?
            + 3;
        let bytes = &payload[start..];
        let end = bytes
            .windows(3)
            .position(|p| p == [0, 0, 1])
            .context("Truncated H.264 parameter set")?;
        Ok(bytes[..end]
            .strip_suffix(&[0])
            .unwrap_or(&bytes[..end])
            .to_vec())
    };
    Ok([parameter(7)?, parameter(8)?])
}

// Decode at most one second on the save worker. All later IDR groups remain
// untouched. Any unsupported join falls back to the existing full renderer.
pub fn leading_group(
    input: &Path,
    next: &Path,
    dest: &Path,
    c: &Settings,
    skip: usize,
    job: &Job,
) -> Result<()> {
    let fps = c.fps as usize;
    ensure!(skip > 0 && skip < fps, "Invalid leading interval");
    let expected = headers(next)?;
    ensure!(headers(input)? == expected, "Changing H.264 configuration");
    let h = c.height;
    let w = h * 16 / 9;
    let gpu = Gpu::new(HMONITOR::default(), [w, h], w, h, c.fps)?;
    let mut encoder = Encoder::new(&gpu.device, gpu.textures.clone(), w, h, c.fps, c.rate)?;
    let mut segment = Segment::create(dest)?;
    let reader = super::Reader::group(input, h, c.fps)?;
    for i in 0..fps {
        job.check()?;
        let pixels = reader.frame(0.)?.context("Incomplete boundary decode")?;
        if i < skip {
            continue;
        }
        let n = (i - skip) as u64;
        gpu.upload_nv12(0, &pixels)?;
        encoder.submit(0, n)?;
        let bytes = encoder.receive(0, n, true)?.context("No boundary packet")?;
        segment.frame(&bytes, n, fps as u64)?;
    }
    segment.finish()?;
    ensure!(headers(dest)? == expected, "Incompatible boundary encode");
    Ok(())
}
