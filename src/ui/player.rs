use super::*;
use egui::{ColorImage, Context as Egui, TextureHandle, TextureOptions};
use std::sync::mpsc::{self, Receiver};
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Stdio},
    time::{Duration, Instant},
};

const PREVIEW: [usize; 2] = [960, 540];
const THUMB: [usize; 2] = [320, 180];
fn video(path: &Path, start: f64, size: Option<[usize; 2]>, play: bool) -> Result<Child> {
    let mut cmd = tool("ffmpeg")?;
    cmd.args(["-threads", "2", "-ss", &start.to_string(), "-i"])
        .arg(path)
        .arg("-an");
    if let Some([w, h]) = size {
        cmd.args([
            "-vf",
            &format!("scale={w}:{h}:flags=fast_bilinear"),
            "-r",
            "30",
            "-f",
            "rawvideo",
        ]);
    } else {
        // PAM carries the actual dimensions even for older clips without size metadata.
        cmd.args([
            "-fps_mode",
            "passthrough",
            "-c:v",
            "pam",
            "-f",
            "image2pipe",
        ]);
    }
    if !play {
        cmd.args(["-frames:v", "1"]);
    }
    Ok(cmd
        .args(["-pix_fmt", "rgba", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?)
}

struct VideoFrame {
    size: [usize; 2],
    pixels: Vec<u8>,
}
fn read_frame(pipe: &mut impl BufRead, size: Option<[usize; 2]>) -> Result<VideoFrame> {
    let size = if let Some(size) = size {
        size
    } else {
        let mut lines = pipe.take(256).lines();
        let mut next = || {
            lines
                .next()
                .context("Incomplete PAM header")?
                .context("Reading PAM header")
        };
        ensure!(next()? == "P7", "Expected PAM");
        let w: usize = next()?
            .strip_prefix("WIDTH ")
            .context("Missing width")?
            .parse()?;
        let h: usize = next()?
            .strip_prefix("HEIGHT ")
            .context("Missing height")?
            .parse()?;
        ensure!(
            (1..=4096).contains(&w) && (1..=2160).contains(&h),
            "Invalid video size"
        );
        for expected in ["DEPTH 4", "MAXVAL 255", "TUPLTYPE RGB_ALPHA", "ENDHDR"] {
            ensure!(next()? == expected, "Invalid RGBA frame header");
        }
        [w, h]
    };
    let mut pixels = vec![0; size[0] * size[1] * 4];
    pipe.read_exact(&mut pixels)?;
    Ok(VideoFrame { size, pixels })
}
fn image(bytes: &[u8], size: [usize; 2]) -> ColorImage {
    ColorImage::from_rgba_premultiplied(size, bytes)
}

pub struct Covers {
    request: mpsc::SyncSender<(usize, PathBuf)>,
    results: Receiver<(usize, Option<ColorImage>)>,
    pending: std::collections::HashSet<usize>,
    textures: std::collections::VecDeque<(usize, Option<TextureHandle>)>,
}
impl Default for Covers {
    fn default() -> Self {
        let (request, rx) = mpsc::sync_channel::<(usize, PathBuf)>(8);
        let (tx, results) = mpsc::sync_channel(4);
        thread::spawn(move || {
            for (id, path) in rx {
                let frame = crate::engine::Reader::open(&path, Some(THUMB))
                    .and_then(|r| r.frame(0.))
                    .ok()
                    .flatten()
                    .map(|pixels| image(&pixels, THUMB))
                    .or_else(|| {
                        video(&path, 0., Some(THUMB), false)
                            .ok()
                            .and_then(|child| child.wait_with_output().ok())
                            .filter(|o| {
                                o.status.success() && o.stdout.len() == THUMB[0] * THUMB[1] * 4
                            })
                            .map(|o| image(&o.stdout, THUMB))
                    });
                if tx.send((id, frame)).is_err() {
                    break;
                }
            }
        });
        Self {
            request,
            results,
            pending: Default::default(),
            textures: Default::default(),
        }
    }
}
impl Covers {
    pub fn poll(&mut self, ctx: &Egui) {
        while let Ok((id, img)) = self.results.try_recv() {
            self.pending.remove(&id);
            if self.textures.len() >= 60 {
                self.textures.pop_front();
            }
            self.textures.push_back((
                id,
                img.map(|i| ctx.load_texture("cover", i, TextureOptions::LINEAR)),
            ));
        }
        if !self.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }
    pub fn get(&mut self, id: usize, path: &Path, ctx: &Egui) -> Option<egui::TextureId> {
        if let Some((_, img)) = self.textures.iter().find(|(i, _)| *i == id) {
            return img.as_ref().map(TextureHandle::id);
        }
        if !self.pending.contains(&id) && self.request.try_send((id, path.to_owned())).is_ok() {
            self.pending.insert(id);
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        None
    }
}
fn play_frames(
    path: &Path,
    start: f64,
    size: Option<[usize; 2]>,
    play: bool,
    fps: f64,
    tx: mpsc::SyncSender<VideoFrame>,
) {
    let mut sent = false;
    let mut native = || -> Result<()> {
        let reader = crate::engine::Reader::open(path, size)?;
        if start > 0. {
            reader.seek(start)?;
        }
        for i in 0u64.. {
            let time = start + i as f64 / fps;
            let Some(pixels) = reader.frame(time)? else {
                ensure!(sent, "Missing initial frame");
                break;
            };
            sent = true;
            if tx
                .send(VideoFrame {
                    pixels,
                    size: reader.size,
                })
                .is_err()
                || !play
            {
                break;
            }
        }
        Ok(())
    };

    if native().is_ok() || sent {
        return;
    }
    // Compatibility for formats the Windows reader cannot open.
    let Ok(mut child) = video(path, start, size, play) else {
        return;
    };
    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::new(stdout);
        while let Ok(frame) = read_frame(&mut reader, size) {
            if tx.send(frame).is_err() {
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}
fn strip(path: &Path, duration: f64) -> Result<ColorImage> {
    let reader = crate::engine::Reader::open(path, Some([96, 54]))?;
    let mut result = vec![0; 960 * 54 * 4];
    for i in 0..10 {
        let time = duration * i as f64 / 10.;
        reader.seek(time)?;
        let frame = reader.frame(time)?.context("No filmstrip frame")?;
        for (row, data) in frame.as_chunks::<{ 96 * 4 }>().0.iter().enumerate() {
            let start = (row * 960 + i * 96) * 4;
            result[start..start + 96 * 4].copy_from_slice(data);
        }
    }
    Ok(image(&result, [960, 54]))
}
struct Decoder {
    ready: Option<Receiver<Result<()>>>,
    frames: Receiver<VideoFrame>,
    fps: f64,
    sink: Option<std::sync::Arc<rodio::Sink>>,
    _stream: Option<rodio::OutputStream>,
    base: f64,
    clock: Option<Instant>,
    index: u64,
}
impl Drop for Decoder {
    fn drop(&mut self) {
        if let Some(s) = &self.sink {
            s.stop();
        }
    }
}
#[derive(Default)]
pub struct Player {
    decoder: Option<Decoder>,
    pub frame: Option<TextureHandle>,
    pub position: f64,
    pub playing: bool,
    pub fullscreen: bool,
    pub warning: Option<String>,
}
impl Player {
    pub fn stop(&mut self) {
        self.decoder = None;
        self.playing = false;
    }
    pub fn seek(&mut self, path: &Path, clip: &Clip, t: f64, play: bool) {
        self.stop();
        self.position = t.clamp(0., (clip.length - 1. / clip.fps as f64).max(0.));
        if let Err(e) = self.load(path, clip, play) {
            self.warning = Some(e.to_string());
            self.stop();
        }
    }
    fn load(&mut self, path: &Path, clip: &Clip, play: bool) -> Result<()> {
        let size = (!self.fullscreen).then_some(PREVIEW);
        let (tx, frames) = mpsc::sync_channel(if self.fullscreen { 1 } else { 3 });
        let fps = if self.fullscreen {
            clip.fps as f64
        } else {
            (clip.fps as f64).min(30.)
        };
        let position = self.position;
        let file = path.to_owned();
        thread::spawn(move || play_frames(&file, position, size, play, fps, tx));
        let mut dec = Decoder {
            fps,
            ready: None,
            frames,
            sink: None,
            _stream: None,
            base: self.position,
            clock: None,
            index: 0,
        };
        if play
            && clip
                .sources
                .iter()
                .enumerate()
                .any(|(i, s)| s.included(clip.apps) && clip.gain.get(i).is_some_and(|g| *g > 0))
        {
            match rodio::OutputStream::try_default() {
                Ok((stream, handle)) => {
                    let sink = std::sync::Arc::new(rodio::Sink::try_new(&handle)?);
                    sink.pause();
                    dec.sink = Some(sink.clone());
                    dec._stream = Some(stream);
                    let data = path.with_extension("echo");
                    let clip = clip.clone();
                    let (tx, rx) = mpsc::channel();
                    dec.ready = Some(rx);
                    thread::spawn(move || {
                        let cancelled = || std::sync::Arc::strong_count(&sink) == 1;
                        let result = (|| -> Result<()> {
                            let mut mixer = crate::tracks::Mixer::open(&data, &clip)?;
                            let start = (position * 48000.).round() as usize;
                            mixer.skip(start, cancelled)?;
                            let mut remaining =
                                ((clip.length * 48000.).round() as usize).saturating_sub(start);
                            let mut first = true;
                            while remaining > 0 && !cancelled() {
                                if sink.len() >= 8 {
                                    thread::sleep(Duration::from_millis(5));
                                    continue;
                                }
                                let n = remaining.min(960);
                                let pcm = mixer.read(n)?;
                                sink.append(rodio::buffer::SamplesBuffer::new(2, 48000, pcm));
                                remaining -= n;
                                if first {
                                    let _ = tx.send(Ok(()));
                                    first = false;
                                }
                            }
                            Ok(())
                        })();
                        if let Err(e) = result {
                            let _ = tx.send(Err(e));
                        }
                    });
                }
                Err(e) => self.warning = Some(format!("Audio unavailable: {e}")),
            }
        }
        self.decoder = Some(dec);
        self.playing = play;
        Ok(())
    }
    pub fn poll(&mut self, ctx: &Egui, end: f64) {
        let Some(d) = &mut self.decoder else { return };
        if let Some(ready) = &d.ready {
            match ready.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(10));
                    return;
                }
                Ok(Err(err)) => self.warning = Some(format!("Audio unavailable: {err}")),
                _ => {}
            }
            d.ready = None;
        }
        if let Some(t) = d.clock {
            self.position = d.base + t.elapsed().as_secs_f64();
        }
        if self.playing && self.position >= end {
            self.position = end;
            self.stop();
            return;
        }
        let wanted = ((self.position - d.base) * d.fps) as u64;
        let mut latest = None;
        while d.index <= wanted {
            match d.frames.try_recv() {
                Ok(bytes) => {
                    latest = Some(bytes);
                    d.index += 1;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if d.index == 0 {
                        self.warning = Some("Could not decode clip".into());
                    }
                    if latest.is_none() {
                        self.stop();
                        return;
                    }
                    break;
                }
            }
        }
        if let Some(frame) = latest {
            let img = image(&frame.pixels, frame.size);
            if let Some(tex) = self.frame.as_mut() {
                tex.set(img, TextureOptions::LINEAR);
            } else {
                self.frame = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR));
            }
            if !self.playing {
                self.stop();
                return;
            }
            if d.clock.is_none() {
                d.clock = Some(Instant::now());
                if let Some(s) = &d.sink {
                    s.play();
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(15));
    }
}

// Decode sparse keyframes away from playback and the capture thread.
#[derive(Default)]
pub struct Filmstrip {
    pending: Option<Receiver<ColorImage>>,
    texture: Option<TextureHandle>,
}
impl Filmstrip {
    pub fn load(&mut self, path: PathBuf, duration: f64) {
        let (tx, rx) = mpsc::sync_channel(1);
        self.pending = Some(rx);
        thread::spawn(move || {
            if let Ok(img) = strip(&path, duration) {
                let _ = tx.send(img);
                return;
            }
            let Ok(mut cmd) = tool("ffmpeg") else { return };
            let filter = format!(
                "fps=10/{:.6}:round=up,scale=96:54:flags=fast_bilinear,tpad=stop_mode=clone:stop=10,tile=10x1",
                duration.max(0.01)
            );
            cmd.args(["-threads", "1"]);
            if duration > 12. {
                cmd.args(["-skip_frame", "nokey"]);
            }
            let out = cmd
                .arg("-i")
                .arg(path)
                .args([
                    "-an",
                    "-vf",
                    &filter,
                    "-frames:v",
                    "1",
                    "-pix_fmt",
                    "rgba",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output();
            if let Ok(o) = out
                && o.status.success()
                && o.stdout.len() == 960 * 54 * 4
            {
                let _ = tx.send(image(&o.stdout, [960, 54]));
            }
        });
    }
    pub fn draw(&mut self, ui: &egui::Ui, r: egui::Rect) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(img) => {
                    self.texture = Some(ui.ctx().load_texture(
                        "filmstrip",
                        img,
                        TextureOptions::LINEAR,
                    ));
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100))
                }
            }
        }
        if let Some(tex) = &self.texture {
            ui.painter().image(
                tex.id(),
                r,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                egui::Color32::from_gray(170),
            );
        }
    }
}

#[test]
fn preview_audio_respects_mix_and_mute() -> Result<()> {
    let base = std::env::current_dir()?
        .join("target")
        .join(format!("preview-{}", id()));
    let data = base.with_extension("echo");
    fs::create_dir(&data)?;
    for (i, hz) in [320., 880.].iter().enumerate() {
        let mut n = 0;
        crate::tracks::encode(&data.join(format!("{i}.flac")), 1, |buf| {
            for pair in buf.as_chunks_mut::<4>().0 {
                let value =
                    (10000. * (n as f64 * std::f64::consts::TAU * hz / 48000.).sin()) as i16;
                pair[..2].copy_from_slice(&value.to_le_bytes());
                pair[2..].copy_from_slice(&value.to_le_bytes());
                n += 1;
            }
            Ok(())
        })?;
    }
    let mut clip = Clip {
        title: String::new(),
        sources: vec![Source::Pc("test".into()), Source::App("chat.exe".into())],
        gain: vec![100, 100],
        apps: false,
        from: 0.,
        to: 0.5,
        length: 0.5,
        fps: 30,
    };
    let samples = |c: &Clip| crate::tracks::Mixer::open(&data, c)?.read(24000);
    let pc = samples(&clip)?;
    clip.apps = true;
    assert_ne!(pc, samples(&clip)?);
    clip.gain[1] = 0;
    assert!(samples(&clip)?.iter().all(|v| *v == 0));
    for name in ["0.flac", "1.flac"] {
        fs::remove_file(data.join(name))?;
    }
    fs::remove_dir(data)?;
    Ok(())
}

#[test]
#[ignore = "uses the packaged FFmpeg binary"]
fn fullscreen_matches_source_frames() -> Result<()> {
    let path = std::env::current_dir()?
        .join("target")
        .join(format!("source-{}.mp4", id()));
    ensure!(
        tool("ffmpeg")?
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=2560x1440:r=60",
                "-frames:v",
                "2",
                "-c:v",
                "libx264"
            ])
            .arg(&path)
            .status()?
            .success(),
        "test video"
    );
    let source = tool("ffmpeg")?
        .arg("-i")
        .arg(&path)
        .args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
        .output()?;
    let actual = video(&path, 0., None, true)?.wait_with_output()?;
    fs::remove_file(path)?;
    ensure!(
        source.status.success() && actual.status.success(),
        "decoding"
    );
    let mut pipe = actual.stdout.as_slice();
    let len = 2560 * 1440 * 4;
    assert_eq!(source.stdout.len(), len * 2);
    for expected in source.stdout.chunks_exact(len) {
        let frame = read_frame(&mut pipe, None)?;
        assert_eq!(frame.size, [2560, 1440]);
        assert!(frame.pixels == expected);
    }
    assert!(pipe.is_empty());
    Ok(())
}
