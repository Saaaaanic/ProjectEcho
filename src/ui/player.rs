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
                let frame = video(&path, 0., Some(THUMB), false)
                    .ok()
                    .and_then(|child| child.wait_with_output().ok())
                    .filter(|o| o.status.success() && o.stdout.len() == THUMB[0] * THUMB[1] * 4)
                    .map(|o| image(&o.stdout, THUMB));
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
fn mixed_audio(path: &Path, clip: &Clip, start: f64) -> Result<Option<Child>> {
    let mut cmd = tool("ffmpeg")?;
    cmd.current_dir(path.with_extension("echo"));
    let (mut graph, mut labels, mut n) = (String::new(), String::new(), 0);
    for (i, s) in clip.sources.iter().enumerate() {
        if !s.included(clip.apps) || clip.gain[i] == 0 {
            continue;
        }
        cmd.args(["-ss", &start.to_string(), "-i", &format!("{i}.flac")]);
        graph += &format!("[{n}:a]volume={}[a{n}];", clip.gain[i] as f32 / 100.);
        labels += &format!("[a{n}]");
        n += 1;
    }
    if n == 0 {
        return Ok(None);
    }
    graph += &format!("{labels}amix=inputs={n}:normalize=0,alimiter=latency=1[out]");
    Ok(Some(
        cmd.args([
            "-filter_complex",
            &graph,
            "-map",
            "[out]",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?,
    ))
}
struct Decoder {
    video: Child,
    audio: Option<Child>,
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
        for child in std::iter::once(&mut self.video).chain(self.audio.iter_mut()) {
            let _ = child.kill();
        }
        let audio = self.audio.take();
        if let Some(mut a) = audio {
            thread::spawn(move || a.wait());
        }
        let _ = self.video.wait();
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
        let mut video = video(path, self.position, size, play)?;
        let mut pipe = BufReader::new(video.stdout.take().context("No video stream")?);
        let (tx, frames) = mpsc::sync_channel(if self.fullscreen { 1 } else { 3 });
        thread::spawn(move || {
            while let Ok(frame) = read_frame(&mut pipe, size) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        });
        let mut dec = Decoder {
            fps: if self.fullscreen {
                clip.fps as f64
            } else {
                30.
            },
            video,
            audio: None,
            frames,
            sink: None,
            _stream: None,
            base: self.position,
            clock: None,
            index: 0,
        };
        if play && let Some(mut audio) = mixed_audio(path, clip, self.position)? {
            let mut pipe = audio.stdout.take().context("No audio stream")?;
            dec.audio = Some(audio);
            match rodio::OutputStream::try_default() {
                Ok((stream, handle)) => {
                    let sink = std::sync::Arc::new(rodio::Sink::try_new(&handle)?);
                    sink.pause();
                    dec.sink = Some(sink.clone());
                    dec._stream = Some(stream);
                    thread::spawn(move || {
                        let mut data = [0u8; 3840];
                        while pipe.read_exact(&mut data).is_ok() {
                            while sink.len() >= 8 && std::sync::Arc::strong_count(&sink) > 1 {
                                thread::sleep(Duration::from_millis(5))
                            }
                            if std::sync::Arc::strong_count(&sink) == 1 {
                                break;
                            }
                            let pcm = data
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|p| i16::from_le_bytes([p[0], p[1]]))
                                .collect::<Vec<_>>();
                            sink.append(rodio::buffer::SamplesBuffer::new(2, 48000, pcm));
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
#[ignore = "uses the packaged FFmpeg binary"]
fn preview_audio_respects_mix_and_mute() -> Result<()> {
    let base = std::env::current_dir()?
        .join("target")
        .join(format!("preview-{}", id()));
    let data = base.with_extension("echo");
    fs::create_dir(&data)?;
    for (i, hz) in [320, 880].iter().enumerate() {
        ensure!(
            tool("ffmpeg")?
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={hz}:duration=0.5"),
                    "-ar",
                    "48000"
                ])
                .arg(data.join(format!("{i}.flac")))
                .status()?
                .success(),
            "test audio"
        );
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
    let samples = |c: &Clip| -> Result<Vec<u8>> {
        let out = mixed_audio(&base, c, 0.)?
            .context("no stream")?
            .wait_with_output()?;
        ensure!(
            out.status.success() && out.stdout.len() > 90000,
            "audio decode failed"
        );
        Ok(out.stdout)
    };
    let pc = samples(&clip)?;
    clip.apps = true;
    assert_ne!(pc, samples(&clip)?);
    clip.gain[1] = 0;
    assert!(mixed_audio(&base, &clip, 0.)?.is_none());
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
