//! Single-program MPEG-TS for the existing replay cache. One PES per Annex B frame.
use anyhow::{Result, ensure};
use std::fs::File;
use std::io::{BufWriter, Write};

fn section(out: &mut impl Write, pid: u16, bytes: &[u8]) -> Result<()> {
    let mut packet = [0xff; 188];
    packet[..5].copy_from_slice(&[0x47, 0x40 | (pid >> 8) as u8, pid as u8, 0x10, 0]);
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 == 1 { 0x04c11db7 } else { 0 };
        }
    }
    packet[5..5 + bytes.len()].copy_from_slice(bytes);
    packet[5 + bytes.len()..9 + bytes.len()].copy_from_slice(&crc.to_be_bytes());
    out.write_all(&packet)?;
    Ok(())
}

pub struct Segment {
    file: BufWriter<File>,
    counter: u8,
}
impl Segment {
    pub fn open(n: u64) -> Result<Self> {
        Self::create(&std::path::PathBuf::from(format!("{n}.ts")))
    }
    pub fn create(path: &std::path::Path) -> Result<Self> {
        let mut file = BufWriter::with_capacity(64 * 1024, File::create_new(path)?);
        section(
            &mut file,
            0,
            &[0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0],
        )?;
        section(
            &mut file,
            0x1000,
            &[
                2, 0xb0, 18, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0,
            ],
        )?;
        Ok(Self { file, counter: 0 })
    }
    pub fn finish(mut self) -> Result<()> {
        self.file.flush()?;
        Ok(())
    }
    pub fn frame(&mut self, data: &[u8], index: u64, fps: u64) -> Result<()> {
        if index == 0 {
            for kind in [7, 8, 5] {
                ensure!(
                    data.windows(4)
                        .any(|p| p[..3] == [0, 0, 1] && p[3] & 31 == kind),
                    "Missing H.264 NAL {kind} at replay boundary"
                );
            }
        }
        let t = index * 90000 / fps;
        let mut header = &[
            0,
            0,
            1,
            0xe0,
            0,
            0,
            0x80,
            0x80,
            5,
            0x21,
            (t >> 22) as u8,
            ((t >> 14) as u8 & 254) | 1,
            (t >> 7) as u8,
            ((t << 1) as u8) | 1,
        ][..];
        let mut rest = data;
        while !rest.is_empty() {
            let first = !header.is_empty();
            let mut p = [0xff; 188];
            let take = (header.len() + rest.len()).min(if first { 176 } else { 184 });
            let gap = 184 - take;
            p[..4].copy_from_slice(&[
                0x47,
                if first { 0x41 } else { 1 },
                0,
                if gap > 0 { 0x30 } else { 0x10 } | self.counter,
            ]);
            self.counter = (self.counter + 1) & 15;
            if gap > 0 {
                p[4] = (gap - 1) as u8;
            }
            if gap > 1 {
                p[5] = 0;
            }
            if first {
                p[5] = if index == 0 { 0x50 } else { 0x10 };
                p[6..12].copy_from_slice(&[
                    0,
                    (t >> 17) as u8,
                    (t >> 9) as u8,
                    (t >> 1) as u8,
                    ((t << 7) as u8) | 0x7e,
                    0,
                ]);
            }
            let start = 4 + gap;
            p[start..start + header.len()].copy_from_slice(header);
            let n = take - header.len();
            p[start + header.len()..].copy_from_slice(&rest[..n]);
            rest = &rest[n..];
            header = &[];
            self.file.write_all(&p)?;
        }
        if index + 1 == fps {
            self.file.flush()?;
        }
        Ok(())
    }
}

// Read only the single-stream format written above. Each video sample starts
// a PES packet, has no B-frames and contains one complete Annex B picture.
pub fn samples(
    path: &std::path::Path,
    mut accept: impl FnMut(&[u8]) -> Result<bool>,
) -> Result<()> {
    use std::io::{BufReader, Read};
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(len >= 3 * 188 && len % 188 == 0, "Truncated segment");
    let mut input = BufReader::with_capacity(64 * 1024, file);
    let mut packet = [0u8; 188];
    let mut frame = Vec::new();
    for n in 0..len / 188 {
        input.read_exact(&mut packet)?;
        ensure!(packet[0] == 0x47, "Invalid transport sync");
        if n < 2 {
            continue;
        }
        ensure!(
            packet[1] & 0xbf == 1 && packet[2] == 0 && packet[3] & 15 == ((n - 2) & 15) as u8,
            "Invalid transport sequence"
        );
        let mut offset = if packet[3] & 32 != 0 {
            5 + packet[4] as usize
        } else {
            4
        };
        if packet[1] & 64 != 0 {
            if !frame.is_empty() && !accept(&frame)? {
                return Ok(());
            }
            frame.clear();
            ensure!(
                (12..174).contains(&offset)
                    && packet[offset..offset + 4] == [0, 0, 1, 0xe0]
                    && packet[offset + 8] == 5,
                "Invalid video PES"
            );
            offset += 14;
        }
        ensure!(
            offset < 188 && frame.len() + 188 - offset <= 4 * 1024 * 1024,
            "Invalid sample size"
        );
        frame.extend_from_slice(&packet[offset..]);
    }
    ensure!(!frame.is_empty(), "Empty video");
    accept(&frame)?;
    Ok(())
}

#[test]
fn segment_roundtrip_and_corruption() -> Result<()> {
    let path = std::env::temp_dir().join(format!("echo-pes-{}.ts", crate::media::id()));
    let mut seg = Segment::create(&path)?;
    let mut expected = vec![vec![0, 0, 1, 7, 0, 0, 1, 8, 0, 0, 1, 5, 11]];
    for len in [1, 161, 162, 163, 345, 346, 347, 19100] {
        expected.push(vec![69; len]);
    }
    for (i, p) in expected.iter().enumerate() {
        seg.frame(p, i as u64, 60)?;
    }
    seg.finish()?;
    let mut actual = vec![];
    samples(&path, |b| {
        actual.push(b.to_vec());
        Ok(true)
    })?;
    assert_eq!(actual, expected);
    let mut all = std::fs::read(&path)?;
    all[3 * 188 + 3] ^= 1;
    std::fs::write(&path, all)?;
    assert!(samples(&path, |_| Ok(true)).is_err());
    std::fs::remove_file(path)?;
    Ok(())
}
