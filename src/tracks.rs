//! Write lossless sidecars in fixed blocks. A ten-minute track uses the same
//! scratch space as a one-second track, including when a cut spans two files.
use anyhow::{Context, Result, ensure};
use flacenc::{
    bitsink::ByteSink,
    component::{BitRepr, Stream},
    config::Encoder,
    error::Verify,
    source::{Fill, FrameBuf},
};
use std::{
    fs::File,
    io::{BufWriter, Seek, Write},
    path::Path,
};
const BLOCK: usize = 2400;
pub fn encode(
    path: &Path,
    seconds: usize,
    mut read: impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<()> {
    let mut file = BufWriter::new(File::create_new(path)?);
    let mut stream = Stream::new(48000, 2, 16)?;
    let mut config = Encoder::default();
    config.block_size = BLOCK;
    config.subframe_coding.use_lpc = false;
    let config = config.into_verified().map_err(|(_, err)| err)?;
    let mut buf = FrameBuf::with_size(2, BLOCK)?;
    let mut sink = ByteSink::new();
    stream.write(&mut sink)?;
    file.write_all(sink.as_slice())?;
    let header_size = sink.as_slice().len();
    let mut pcm = [0; BLOCK * 4];
    let mut digest = flacenc::source::Context::new(16, 2);
    for n in 0..seconds * (48000 / BLOCK) {
        read(&mut pcm)?;
        buf.fill_le_bytes(&pcm, 2)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        digest
            .fill_le_bytes(&pcm, 2)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let frame = flacenc::encode_fixed_size_frame(&config, &buf, n, stream.stream_info())
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        stream.stream_info_mut().update_frame_info(&frame);
        sink.clear();
        frame.write(&mut sink)?;
        file.write_all(sink.as_slice())?;
    }
    stream
        .stream_info_mut()
        .set_md5_digest(&digest.md5_digest());
    stream.stream_info_mut().set_total_samples(48000 * seconds);
    sink.clear();
    stream.write(&mut sink)?;
    ensure!(
        sink.as_slice().len() == header_size,
        "FLAC header size changed"
    );
    file.rewind().context("Finalize FLAC header")?;
    file.write_all(sink.as_slice())?;
    file.flush()?;
    Ok(())
}

#[test]
fn round_trip_stereo() -> Result<()> {
    let path = std::env::temp_dir().join(format!("echo-{}.flac", crate::media::id()));
    let mut n = 0i16;
    encode(&path, 1, |buf| {
        for v in buf.as_chunks_mut::<2>().0 {
            v.copy_from_slice(&n.to_le_bytes());
            n = n.wrapping_add(1);
        }
        Ok(())
    })?;
    let mut reader = claxon::FlacReader::open(&path)?;
    assert_eq!(reader.streaminfo().samples, Some(48000));
    let samples = reader.samples().collect::<Result<Vec<_>, _>>()?;
    drop(reader);
    std::fs::remove_file(path)?;
    assert_eq!(samples.len(), 96000);
    for (i, s) in samples.iter().enumerate() {
        assert_eq!(*s, i as i16 as i32);
    }
    Ok(())
}

struct Track {
    reader: claxon::FlacReader<File>,
    block: Option<claxon::Block>,
    pos: u32,
    gain: i64,
}
pub struct Mixer(Vec<Track>);
impl Mixer {
    pub fn open(data: &Path, clip: &crate::media::Clip) -> Result<Self> {
        let mut tracks = Vec::new();
        for (i, s) in clip.sources.iter().enumerate() {
            let gain = *clip.gain.get(i).context("Missing gain")?;
            if !s.included(clip.apps) || gain == 0 {
                continue;
            }
            let reader = claxon::FlacReader::open(data.join(format!("{i}.flac")))?;
            let info = reader.streaminfo();
            ensure!(
                info.channels == 2 && info.bits_per_sample == 16 && info.sample_rate == 48000,
                "Unsupported audio format"
            );
            tracks.push(Track {
                reader,
                gain: gain as i64,
                block: None,
                pos: 0,
            });
        }
        Ok(Self(tracks))
    }

    pub fn skip(&mut self, frames: usize, cancelled: impl Fn() -> bool) -> Result<()> {
        for track in &mut self.0 {
            let mut left = frames;
            while left > 0 {
                ensure!(!cancelled(), "Cancelled");
                let buffer = track
                    .block
                    .take()
                    .map(|b| b.into_buffer())
                    .unwrap_or_default();
                let block = track
                    .reader
                    .blocks()
                    .read_next_or_eof(buffer)?
                    .context("Incomplete audio")?;
                let take = left.min(block.duration() as usize);
                ensure!(take > 0, "Invalid audio block");
                track.pos = take as u32;
                track.block = Some(block);
                left -= take;
            }
        }
        Ok(())
    }
    pub fn read(&mut self, frames: usize) -> Result<Vec<i16>> {
        let mut mix = vec![0i64; frames * 2];
        for track in &mut self.0 {
            let mut cursor = 0;
            while cursor < frames {
                if track
                    .block
                    .as_ref()
                    .is_none_or(|b| track.pos >= b.duration())
                {
                    let buffer = track
                        .block
                        .take()
                        .map(|b| b.into_buffer())
                        .unwrap_or_default();
                    track.block = track.reader.blocks().read_next_or_eof(buffer)?;
                    track.pos = 0;
                }
                let block = track.block.as_ref().context("Truncated FLAC track")?;
                ensure!(
                    block.channels() == 2 && block.duration() > 0,
                    "Invalid stereo block"
                );
                let n = (frames - cursor).min((block.duration() - track.pos) as usize);
                for ch in 0..2 {
                    let samples = &block.channel(ch as u32)[track.pos as usize..];
                    for (i, &sample) in samples[..n].iter().enumerate() {
                        mix[2 * (cursor + i) + ch] += sample as i64 * track.gain;
                    }
                }
                cursor += n;
                track.pos += n as u32;
            }
        }
        Ok(mix
            .into_iter()
            .map(|v| (v / 100).clamp(-32768, 32767) as i16)
            .collect())
    }
}
