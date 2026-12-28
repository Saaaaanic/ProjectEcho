use crate::audio::{self, Session, Source};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::*},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub fn id() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}
pub fn clip_name() -> String {
    let mut time = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut time);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}-{:03}",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}
pub fn tool(name: &str) -> Result<Command> {
    let exe = std::env::current_exe()?.with_file_name(format!("{name}.exe"));
    #[cfg(test)]
    let exe = if exe.exists() {
        exe
    } else {
        std::env::current_dir()?
            .join("target/release")
            .join(format!("{name}.exe"))
    };
    let mut cmd = Command::new(exe);
    cmd.creation_flags(0x08000000)
        .args(["-hide_banner", "-loglevel", "error"])
        .stdin(Stdio::null());
    Ok(cmd)
}
pub fn json(path: &Path, obj: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(obj)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub native_capture: bool,
    #[serde(default)]
    pub capture_border: bool,
    #[serde(default)]
    pub cache_folder: Option<PathBuf>,
    #[serde(default)]
    pub cache_limit_mib: Option<u32>,
    #[serde(default)]
    pub gain: Vec<u32>,
    #[serde(default)]
    pub apps: bool,
    pub monitor: String,
    pub height: u32,
    pub fps: u32,
    pub rate: u32,
    pub minutes: u32,
    pub sources: Vec<Source>,
    pub games: String,
    pub roots: Vec<PathBuf>,
    pub key: String,
    pub startup: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            native_capture: false,
            capture_border: false,
            cache_folder: None,
            cache_limit_mib: None,
            monitor: String::new(),
            gain: vec![100],
            apps: false,
            height: 1080,
            fps: 60,
            rate: 12,
            minutes: 5,
            sources: vec![Source::Pc("Default output".into())],
            games: "dota2.exe=Dota 2".into(),
            roots: vec![
                PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                    .join("Videos")
                    .join("ProjectEcho"),
            ],
            key: "Ctrl+Shift+F10".into(),
            startup: true,
        }
    }
}
impl Settings {
    pub fn recommended_cache_mib(&self) -> u32 {
        // Reserve a partial GOP at the hotkey and 20% video headroom for TS and bitrate variation.
        let video = u64::from(self.rate) * 150_000;
        let pcm = self.sources.len() as u64 * audio::BYTES as u64;
        let seconds = u64::from(self.minutes) * 60 + 1;
        (video + pcm)
            .saturating_mul(seconds)
            .div_ceil(1 << 20)
            .min(u32::MAX as u64) as u32
    }

    pub fn cache_budget(&self) -> u64 {
        u64::from(
            self.cache_limit_mib
                .unwrap_or_else(|| self.recommended_cache_mib()),
        ) << 20
    }

    pub fn cache_dir(&self) -> Result<PathBuf> {
        let parent = self
            .cache_folder
            .as_ref()
            .or(self.roots.last())
            .context("Choose replay storage")?;
        ensure!(parent.is_absolute(), "Choose an absolute replay folder");
        Ok(parent.join(".ProjectEcho-Replay"))
    }
}

struct SessionDir(PathBuf);

fn clean_session(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let numeric = |s: &str| s.parse::<usize>().is_ok();
        if name == "encoder.log"
            || name.strip_suffix(".ts").is_some_and(numeric)
            || name
                .strip_suffix(".pcm")
                .and_then(|v| v.split_once('-'))
                .is_some_and(|(a, b)| numeric(a) && numeric(b))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let _ = fs::remove_dir(dir);
}
impl Drop for SessionDir {
    fn drop(&mut self) {
        clean_session(&self.0);
    }
}

pub fn clean_abandoned(cache: &Path) {
    for entry in fs::read_dir(cache).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && entry
                .file_name()
                .to_string_lossy()
                .strip_prefix("session-")
                .is_some_and(|id| id.len() == 13 && id.parse::<u64>().is_ok())
            && entry.path().join("encoder.log").is_file()
        {
            clean_session(&entry.path());
        }
    }
}

pub struct Part {
    _session: Arc<SessionDir>,
    path: PathBuf,
    bytes: u64,
    count: usize,
}
impl Part {
    fn pcm(&self, i: usize) -> PathBuf {
        self.path.with_file_name(format!(
            "{}-{i}.pcm",
            self.path.file_stem().unwrap_or_default().to_string_lossy()
        ))
    }
}
impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        for i in 0..self.count {
            let _ = fs::remove_file(self.pcm(i));
        }
    }
}
#[derive(Debug)]
pub struct CaptureStall(f64);
impl std::fmt::Display for CaptureStall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Recorder is running but produced no complete segment for {:.1} seconds",
            self.0
        )
    }
}
impl std::error::Error for CaptureStall {}

#[derive(Debug)]
pub struct WorkerExit(pub std::process::ExitStatus);
impl std::fmt::Display for WorkerExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Native worker exited ({})", self.0)
    }
}
impl std::error::Error for WorkerExit {}
#[derive(Debug)]
pub struct FfmpegExit(std::process::ExitStatus);
impl std::fmt::Display for FfmpegExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FFmpeg exited ({})", self.0)
    }
}
impl std::error::Error for FfmpegExit {}

pub struct Recorder {
    pub state: Session,
    pub nv: bool,
    pub native: bool,
    pub repeats: Arc<AtomicUsize>,
    session: Arc<SessionDir>,
    child: Child,
    listeners: Vec<thread::JoinHandle<()>>,
    parts: VecDeque<Arc<Part>>,
    pub next: usize,
    prefix: usize,
    bytes: u64,
    started: f64,
    last_segment: f64,
    diagnostics: Option<thread::JoinHandle<VecDeque<String>>>,
}
impl Drop for Recorder {
    fn drop(&mut self) {
        self.state.stop.store(true, Release);
        let _ = self.child.kill();
        let _ = self.child.wait();
        for t in self.listeners.drain(..) {
            let _ = t.join();
        }
    }
}
impl Recorder {
    pub fn take_history(&mut self) -> VecDeque<Arc<Part>> {
        self.bytes = 0;
        std::mem::take(&mut self.parts)
    }
    pub fn restore_history(&mut self, parts: VecDeque<Arc<Part>>) {
        debug_assert!(self.parts.is_empty() && self.next == 0);
        self.bytes = parts.iter().map(|p| p.bytes).sum();
        self.prefix = parts.len();
        self.parts = parts;
    }
    pub fn backend(&self) -> &'static str {
        if self.native {
            "Native NVENC"
        } else if self.nv {
            "FFmpeg NVENC"
        } else {
            "FFmpeg Media Foundation"
        }
    }
    pub fn replay_bytes(&self) -> u64 {
        self.bytes
    }
    pub fn process(&self) -> &Child {
        &self.child
    }
    pub fn start(
        base: &Path,
        c: &Settings,
        monitor: usize,
        nv: bool,
        native: bool,
    ) -> Result<Self> {
        fs::create_dir_all(base).context("Replay folder unavailable. Check Storage settings")?;
        let root = base.join(format!("session-{}", id()));
        fs::create_dir(&root).context("Cannot write replay cache. Check Storage settings")?;
        let session = Arc::new(SessionDir(root.clone()));
        let state = Session::default();
        let h = c.height;
        let w = h * 16 / 9;
        let fps = c.fps;
        File::create_new(root.join("encoder.log")).context("Cannot create capture log marker")?;
        let mut child = if native {
            Command::new(std::env::current_exe()?)
                .current_dir(&root)
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .stderr(Stdio::piped())
                .args([
                    "--native-worker",
                    &monitor.to_string(),
                    &h.to_string(),
                    &fps.to_string(),
                    &c.rate.to_string(),
                    "0",
                    &c.capture_border.to_string(),
                ])
                .spawn()
                .context("Start native capture worker")?
        } else {
            let convert = if nv {
                String::new()
            } else {
                format!(",scale_d3d11={w}:{h}:nv12")
            };
            // Timestamp the first capture before encoder startup latency. Each GOP is one second.
            let graph = format!(
                "gfxcapture=hmonitor={monitor}:display_border={}:width={w}:height={h}:resize_mode=scale_aspect:max_framerate={fps},setpts='if(eq(N,0),print(PTS*TB,24)*0,PTS-STARTPTS)',fps={fps}{convert}",
                c.capture_border
            );
            let mut cmd = tool("ffmpeg")?;
            cmd.current_dir(&root).args([
                "-loglevel",
                "warning",
                "-init_hw_device",
                "d3d11va",
                "-filter_complex",
                &graph,
                "-c:v",
            ]);
            if nv {
                cmd.args([
                    "h264_nvenc",
                    "-preset",
                    "p2",
                    "-tune",
                    "ll",
                    "-no-scenecut",
                    "1",
                ]);
            } else {
                cmd.args(["h264_mf", "-hw_encoding", "1", "-rate_control", "cbr"]);
            }
            cmd.args([
                "-b:v",
                &format!("{}M", c.rate),
                "-g",
                &fps.to_string(),
                "-bf",
                "0",
                "-force_key_frames",
                "expr:gte(t,n_forced*1)",
                "-f",
                "segment",
                "-segment_time",
                "1",
                "-reset_timestamps",
                "1",
                "%d.ts",
            ])
            .stderr(Stdio::piped())
            .spawn()
            .context("Install ffmpeg.exe alongside ProjectEcho")?
        };
        let stderr = child.stderr.take().context("Missing capture diagnostics")?;
        let epoch = state.epoch.clone();
        // Keep the worker diagnostics
        // in memory so disk failures cannot erase the reason recording stopped.
        let repeats = Arc::new(AtomicUsize::new(0));
        let counter = repeats.clone();
        let diagnostics = thread::spawn(move || read_diagnostics(stderr, &epoch, &counter));
        let listeners = c
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| state.listen(&root, i, s.clone()))
            .collect();
        Ok(Self {
            state,
            native,
            repeats,
            nv,
            session,
            child,
            listeners,
            parts: VecDeque::new(),
            next: 0,
            prefix: 0,
            bytes: 0,
            started: audio::clock(),
            last_segment: audio::clock(),
            diagnostics: Some(diagnostics),
        })
    }
    pub fn tick(&mut self, c: &Settings) -> Result<()> {
        if let Some(status) = self
            .child
            .try_wait()
            .context("Cannot query capture process")?
        {
            if self.native && status.code() == Some(3) {
                bail!("Cannot write native segments. Check cache permissions and space")
            }
            if self.native {
                return Err(WorkerExit(status).into());
            }
            return Err(FfmpegExit(status).into());
        }
        let previous = self.next;
        self.collect_segments(c)
            .context("Replay cache update failed")?;
        let now = audio::clock();
        if self.next != previous {
            self.last_segment = now;
        }
        let idle = now - self.last_segment;
        if idle >= 30. {
            return Err(CaptureStall(idle).into());
        }
        Ok(())
    }
    pub fn idle_seconds(&self) -> f64 {
        audio::clock() - self.last_segment
    }
    pub fn progress_detail(&self) -> String {
        let path = self.session.0.join(format!("{}.ts", self.next));
        format!(
            "pid={} completed={} current_segment_bytes={} audio_clock={:.2}s",
            self.child.id(),
            self.next,
            path.metadata().map_or(0, |m| m.len()),
            self.state.elapsed()
        )
    }
    pub fn failure_report(&mut self) -> String {
        let now = audio::clock();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let lines = self
            .diagnostics
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or_default();
        let mut report = format!(
            "pid={} elapsed={:.2}s idle={:.2}s completed={} retained={} bytes={}",
            self.child.id(),
            now - self.started,
            now - self.last_segment,
            self.next,
            self.parts.len(),
            self.bytes
        );
        if lines.is_empty() {
            report.push_str("\n  No encoder warnings or errors");
        }
        for line in lines {
            report.push_str("\n  ");
            report.push_str(&line);
        }
        report
    }
    fn collect_segments(&mut self, c: &Settings) -> Result<()> {
        let previous = self.next;
        while self
            .session
            .0
            .join(format!("{}.ts", self.next + 1))
            .exists()
        {
            let path = self.session.0.join(format!("{}.ts", self.next));
            let count = c.sources.len();
            let bytes = path.metadata()?.len() + count as u64 * audio::BYTES as u64;
            self.parts.push_back(Arc::new(Part {
                _session: self.session.clone(),
                path,
                bytes,
                count,
            }));
            self.next += 1;
            self.bytes += bytes;
        }
        let limit = c.minutes as usize * 60;
        let mut budget = c.cache_budget();
        if previous != self.next {
            let path: Vec<_> = self
                .session
                .0
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            let mut free = 0;
            if unsafe {
                windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                    path.as_ptr(),
                    &mut free,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            } != 0
            {
                // Shorten history first. A pending save may still pin the oldest files.
                budget = budget.min(
                    self.bytes
                        .saturating_sub((512_u64 << 20).saturating_sub(free)),
                );
                ensure!(
                    free > 64 << 20 && budget > 0,
                    "Replay cache disk nearly full. Choose another folder in Settings > Storage"
                );
            }
        }
        prune(&mut self.parts, &mut self.bytes, limit, budget);
        ensure!(
            previous == self.next || !self.parts.is_empty(),
            "Replay cache too small for one segment. Choose Automatic in Settings > Storage or free disk space."
        );
        Ok(())
    }
    pub fn available(&self) -> usize {
        self.parts.len()
    }
    pub fn freeze(&self, c: &Settings, game: String, elapsed: f64) -> Result<Snapshot> {
        // Only complete seconds survive a restart. Omit the gap from both clocks.
        let end = self.prefix * c.fps as usize + (elapsed.max(0.) * c.fps as f64).floor() as usize;
        ensure!(end >= c.fps as usize, "Replay is warming up");
        let first = self.prefix + self.next - self.parts.len();
        ensure!(end / c.fps as usize > first, "Waiting for video");
        Ok(Snapshot {
            native: self.native,
            parts: self.parts.clone(),
            first,
            end,
            game,
            config: c.clone(),
        })
    }
}
#[derive(Clone, Copy, Debug)]
pub enum ReplayLength {
    All,
    Exact(usize),
}
impl ReplayLength {
    pub fn resolve(self, available: usize) -> Option<usize> {
        match self {
            Self::All => Some(available),
            Self::Exact(seconds) => Some(seconds),
        }
        .filter(|n| (1..=available).contains(n))
    }
}

pub struct Snapshot {
    native: bool,
    parts: VecDeque<Arc<Part>>,
    first: usize,
    end: usize,
    pub game: String,
    config: Settings,
}
impl Snapshot {
    pub fn available(&self) -> usize {
        (self.end / self.config.fps as usize)
            .saturating_sub(self.first)
            .min(self.config.minutes as usize * 60)
    }
    pub fn ready(&mut self, r: &Recorder) -> Result<bool> {
        let limit = self.end.div_ceil(self.config.fps as usize);
        while self.first + self.parts.len() < limit {
            let n = self.first + self.parts.len();
            if n >= r.prefix + r.next {
                return Ok(false);
            }
            self.parts.push_back(
                r.parts
                    .get(
                        n.checked_sub(r.prefix + r.next - r.parts.len())
                            .context("Replay expired")?,
                    )
                    .context("Missing segment")?
                    .clone(),
            );
        }
        // Delayed hotkey delivery can leave segments beyond the frozen endpoint.
        self.parts.truncate(limit.saturating_sub(self.first));
        let previous = self.parts.len();
        let mut bytes = self.parts.iter().map(|p| p.bytes).sum::<u64>();
        prune(
            &mut self.parts,
            &mut bytes,
            self.config.minutes as usize * 60 + 1,
            self.config.cache_budget(),
        );
        self.first += previous - self.parts.len();
        Ok(true)
    }
    pub fn save(self, seconds: usize, job: &Job) -> Result<PathBuf> {
        ensure!(
            seconds > 0 && seconds <= self.available(),
            "Choose a duration within the available replay"
        );
        let fps = self.config.fps as usize;
        let start = self.end - seconds * fps;
        let skip = start % fps;
        let folder = self
            .config
            .roots
            .last()
            .context("Missing clips folder")?
            .join(self.game);
        fs::create_dir_all(&folder)?;
        let name = clip_name();
        let dest = folder.join(format!("Echo-{name}.mp4"));
        let data = folder.join(format!("Echo-{name}.echo"));
        fs::create_dir(&data)?;
        let mut staging = Staging(Some(data.clone()));
        job.check()?;
        let parts: Vec<_> = self
            .parts
            .into_iter()
            .take(self.end.div_ceil(fps) - self.first)
            .skip(start / fps - self.first)
            .collect();
        let leading = data.join("leading.ts");
        let _scratch = PartialFile(leading.clone());
        let crosses_restart = parts
            .windows(2)
            .any(|pair| !Arc::ptr_eq(&pair[0]._session, &pair[1]._session));
        let smart = if !crosses_restart && self.native && skip > 0 && parts.len() > 1 {
            let result = crate::engine::leading_group(
                &parts[0].path,
                &parts[1].path,
                &leading,
                &self.config,
                skip,
                job,
            );
            job.check()?;
            if let Err(e) = &result {
                eprintln!("Partial encode unavailable: {e:#}");
            }
            result.is_ok()
        } else {
            false
        };
        let mut manifest = File::create(data.join("input.txt"))?;
        for (i, part) in parts.iter().enumerate() {
            let (path, duration) = if smart && i == 0 {
                (&leading, 1. - skip as f64 / fps as f64)
            } else {
                (&part.path, 1.)
            };
            let path = path
                .to_string_lossy()
                .replace('\\', "/")
                .replace('\'', "'\\''");
            writeln!(manifest, "file '{path}'\nduration {duration:.9}")?;
        }
        drop(manifest);
        let mut samples = vec![0; audio::BYTES];
        for i in 0..self.config.sources.len() {
            let mut cursor = 0;
            let mut offset = audio::BYTES;
            crate::tracks::encode(&data.join(format!("{i}.flac")), seconds, |mut dest| {
                job.check()?;
                while !dest.is_empty() {
                    if offset == audio::BYTES {
                        let part = parts.get(cursor).context("Incomplete audio history")?;
                        match File::open(part.pcm(i)) {
                            Ok(mut file) => std::io::Read::read_exact(&mut file, &mut samples)?,
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => samples.fill(0),
                            Err(e) => return Err(e.into()),
                        }
                        offset = if cursor == 0 {
                            skip * 48000 / fps * 4
                        } else {
                            0
                        };
                        cursor += 1;
                    }
                    let n = dest.len().min(samples.len() - offset);
                    dest[..n].copy_from_slice(&samples[offset..offset + n]);
                    dest = &mut dest[n..];
                    offset += n;
                }
                Ok(())
            })?;
        }
        let clip = Clip {
            title: String::new(),
            gain: if self.config.gain.len() == self.config.sources.len() {
                self.config.gain
            } else {
                vec![100; self.config.sources.len()]
            },
            apps: self.config.apps,
            sources: self.config.sources,
            from: 0.,
            to: seconds as f64,
            length: seconds as f64,
            fps: fps as u32,
        };
        let offset = if smart { 0. } else { skip as f64 / fps as f64 };
        let mut native_saved = false;
        if !crosses_restart && self.native && offset == 0. {
            let tmp = dest.with_extension("partial.mp4");
            ensure!(!tmp.exists() && !dest.exists(), "Clip already exists");
            let _cleanup = PartialFile(tmp.clone());
            let paths = parts.iter().enumerate().map(|(i, p)| {
                if smart && i == 0 {
                    leading.as_path()
                } else {
                    p.path.as_path()
                }
            });
            let mixer = crate::tracks::Mixer::open(&data, &clip)?;
            match crate::engine::mux(&tmp, &clip, self.config.height, paths, mixer, job) {
                Ok(()) => {
                    job.check()?;
                    json(&data.join("clip.json"), &clip)?;
                    fs::remove_file(data.join("input.txt"))?;
                    fs::rename(&tmp, &dest)?;
                    native_saved = true;
                }
                Err(e) => {
                    job.check()?;
                    eprintln!("Media Foundation mux failed: {e:#}");
                }
            }
        }
        if !native_saved {
            job.check()?;
            clip.render_video(&data, None, offset, &dest, job, crosses_restart)?;
        }
        staging.0 = None;
        Ok(dest)
    }
}
struct Staging(Option<PathBuf>);
struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_dir_all(path);
        }
    }
}
#[derive(Default, Clone)]
pub struct Job {
    pub cancel: Arc<AtomicBool>,
    pub percent: Arc<AtomicUsize>,
}
impl Job {
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Relaxed), "Cancelled");
        Ok(())
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Clip {
    #[serde(default)]
    pub title: String,
    pub sources: Vec<Source>,
    pub gain: Vec<u32>,
    pub apps: bool,
    pub from: f64,
    pub to: f64,
    pub length: f64,
    pub fps: u32,
}
impl Clip {
    pub fn render(
        &self,
        data: &Path,
        input: Option<&Path>,
        offset: f64,
        dest: &Path,
        job: &Job,
    ) -> Result<()> {
        self.render_video(data, input, offset, dest, job, false)
    }
    fn render_video(
        &self,
        data: &Path,
        input: Option<&Path>,
        offset: f64,
        dest: &Path,
        job: &Job,
        reencode: bool,
    ) -> Result<()> {
        let length = self.to - self.from;
        ensure!(
            self.from >= 0. && self.to <= self.length && length >= 1. / self.fps as f64,
            "Invalid trim range"
        );
        if let Some(path) = input {
            let tmp = dest.with_extension("partial.mp4");
            ensure!(!tmp.exists() && !dest.exists(), "Output already exists");
            let _cleanup = PartialFile(tmp.clone());
            let result = crate::engine::export(path, &tmp, self, job);
            job.check()?;
            if result.is_ok() {
                fs::rename(&tmp, dest)?;
                return Ok(());
            }
        }
        let mut cmd = tool("ffmpeg")?;
        cmd.current_dir(data)
            .args(["-nostats", "-progress", "pipe:1"]);
        if let Some(path) = input {
            cmd.arg("-i").arg(path);
        } else {
            cmd.args(["-f", "concat", "-safe", "0", "-i", "input.txt"]);
        }
        let mut graph = String::new();
        let mut labels = String::new();
        let mut n = 0;
        for (i, source) in self.sources.iter().enumerate() {
            if !source.included(self.apps) {
                continue;
            }
            n += 1;
            cmd.arg("-i").arg(format!("{i}.flac"));
            graph += &format!(
                "[{n}:a]atrim=start={},asetpts=PTS-STARTPTS,volume={}[a{n}];",
                self.from,
                self.gain[i] as f64 / 100.
            );
            labels += &format!("[a{n}]");
        }
        if n == 0 {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo",
                "-map",
                "0:v",
                "-map",
                "1:a",
            ]);
        } else {
            graph += &format!("{labels}amix=inputs={n}:normalize=0,alimiter=latency=1[m]");
            cmd.args(["-map", "0:v", "-map", "[m]"]);
        }
        let start = offset + self.from;
        if start == 0. && !reencode {
            cmd.args(["-c:v", "copy"]);
        } else {
            cmd.args([
                "-vf",
                &format!("trim=start={start},setpts=PTS-STARTPTS"),
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "17",
                "-threads:v",
                "3",
            ]);
        }
        if n > 0 {
            cmd.args(["-filter_complex", &graph]);
        }
        let tmp = dest.with_extension("partial.mp4");
        ensure!(
            !tmp.exists(),
            "An unfinished export exists at {}",
            tmp.display()
        );
        let _cleanup = PartialFile(tmp.clone());
        let mut child = cmd
            .args([
                "-t",
                &length.to_string(),
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
            ])
            .arg(&tmp)
            .stdout(Stdio::piped())
            .stderr(Stdio::from(File::create(data.join("render.log"))?))
            .spawn()?;
        if let Some(out) = child.stdout.take() {
            let progress = job.percent.clone();
            thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if let Some(t) = line
                        .strip_prefix("out_time_us=")
                        .and_then(|v| v.parse::<f64>().ok())
                    {
                        progress.store((t / 10000. / length).min(100.) as usize, Relaxed);
                    }
                }
            });
        }
        let status = loop {
            if job.cancel.load(Relaxed) {
                let _ = child.kill();
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            thread::sleep(Duration::from_millis(100));
        };
        if !status.success() || job.cancel.load(Relaxed) {
            let _ = fs::remove_file(tmp);
            job.check()?;
            bail!(
                "Export failed. {}",
                fs::read_to_string(data.join("render.log"))?
            )
        }
        if input.is_none() {
            json(&data.join("clip.json"), self)?;
            fs::remove_file(data.join("input.txt"))?;
        }
        fs::rename(tmp, dest)?;
        Ok(())
    }
}

fn prune(parts: &mut VecDeque<Arc<Part>>, bytes: &mut u64, limit: usize, budget: u64) {
    while *bytes > budget || parts.len() > limit {
        let Some(part) = parts.pop_front() else { break };
        *bytes -= part.bytes;
    }
}

#[test]
fn five_minute_cache_releases_video_and_audio_but_preserves_pending_save() {
    let dir = std::env::temp_dir().join(format!("echo-roll-{}", id()));
    fs::create_dir(&dir).unwrap();
    let session = Arc::new(SessionDir(dir.clone()));
    let mut parts = VecDeque::new();
    for i in 0..302 {
        let part = Part {
            _session: session.clone(),
            path: dir.join(format!("{i}.ts")),
            bytes: 10,
            count: 1,
        };
        if i < 3 {
            fs::write(&part.path, b"frame").unwrap();
            fs::write(part.pcm(0), b"audio").unwrap();
        }
        parts.push_back(Arc::new(part));
    }
    let held = parts[0].clone();
    let mut bytes = 3020;
    prune(&mut parts, &mut bytes, 300, 2 << 30);
    assert_eq!((parts.len(), bytes), (300, 3000));
    assert!(held.path.exists() && held.pcm(0).exists());
    assert!(!dir.join("1.ts").exists() && !dir.join("1-0.pcm").exists());
    prune(&mut parts, &mut bytes, 300, 2990);
    assert!(!dir.join("2.ts").exists());
    drop(parts);
    drop(session);
    assert!(held.path.exists());
    drop(held);
    assert!(!dir.exists());
}

#[cfg(test)]
fn generated_replay(seconds: usize) -> Result<(Recorder, PathBuf)> {
    let dir = std::env::current_dir()?
        .join("target")
        .join(format!("synthetic-{}", id()));
    fs::create_dir(&dir)?;
    let recorder = Recorder {
        session: Arc::new(SessionDir(dir.clone())),
        child: tool("ffmpeg")?
            .current_dir(&dir)
            .args([
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size=128x72:rate=2:duration={seconds}"),
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "2",
                "-bf",
                "0",
                "-sc_threshold",
                "0",
                "-f",
                "segment",
                "-segment_time",
                "1",
                "-reset_timestamps",
                "1",
                "%d.ts",
            ])
            .spawn()?,
        state: Session::default(),
        nv: false,
        native: false,
        repeats: Default::default(),
        listeners: vec![],
        parts: VecDeque::new(),
        next: 0,
        prefix: 0,
        bytes: 0,
        started: audio::clock(),
        last_segment: audio::clock(),
        diagnostics: None,
    };
    Ok((recorder, dir))
}

#[test]
#[ignore = "requires packaged ffmpeg.exe"]
fn long_replay() -> Result<()> {
    let (mut recorder, dir) = generated_replay(602)?;
    assert!(recorder.child.wait()?.success());
    let root = dir.join("clips");
    let config = Settings {
        minutes: 10,
        fps: 2,
        roots: vec![root.clone()],
        ..Settings::default()
    };
    recorder.collect_segments(&config)?;
    let mut shot = recorder.freeze(&config, "Desktop".into(), 601.)?;
    assert!(shot.ready(&recorder)?);
    assert_eq!(shot.available(), 600);
    let path = shot.save(600, &Job::default())?;
    let result = tool("ffmpeg")?
        .arg("-xerror")
        .arg("-i")
        .arg(path)
        .args(["-progress", "pipe:1", "-f", "null", "-"])
        .output()?;
    ensure!(result.status.success(), "Cannot decode saved clip");
    assert_eq!(
        String::from_utf8(result.stdout)?
            .lines()
            .filter_map(|s| s.strip_prefix("frame="))
            .next_back(),
        Some("1200")
    );
    fs::remove_dir_all(root)?;
    println!("Decoded ten-minute clip successfully");
    // Model high-bitrate media without writing several GiB of disposable data.
    let mut high = config.clone();
    high.rate = 50;
    for part in &mut recorder.parts {
        Arc::get_mut(part).unwrap().bytes = 7_000_000;
    }
    recorder.bytes = recorder.parts.iter().map(|p| p.bytes).sum();
    recorder.collect_segments(&high)?;
    assert_eq!(recorder.available(), 600);
    let mut full = recorder.freeze(&high, "Desktop".into(), 601.)?;
    assert!(full.ready(&recorder)?);
    assert_eq!(full.available(), 600);
    drop(full);
    // Simulate 511 complete 4 MiB segments and a final 1-second segment near the byte cap.
    recorder.parts.drain(..89);
    for part in &mut recorder.parts {
        Arc::get_mut(part).unwrap().bytes = (4 << 20) + 1;
    }
    let mut config = config;
    config.cache_limit_mib = Some(2048);
    let mut shot = recorder.freeze(&config, "Desktop".into(), 601.5)?;
    let offered = shot.available();
    assert!(!shot.ready(&recorder)?);
    recorder
        .parts
        .push_back(recorder.parts.back().unwrap().clone());
    recorder.next += 1;
    assert!(shot.ready(&recorder)?);
    println!("Offered {offered}, final {}", shot.available());
    assert_eq!((offered, shot.available()), (511, 510));
    let all = ReplayLength::All.resolve(shot.available()).unwrap();
    assert_eq!(all, 510);
    assert_eq!(ReplayLength::Exact(offered).resolve(shot.available()), None);
    assert_eq!(
        ReplayLength::Exact(360).resolve(shot.available()),
        Some(360)
    );
    let saved = shot.save(all, &Job::default())?;
    let clip: Clip =
        serde_json::from_slice(&fs::read(saved.with_extension("echo").join("clip.json"))?)?;
    assert_eq!(clip.length, 510.);
    fs::remove_dir_all(dir.join("clips"))?;
    Ok(())
}

#[test]
#[ignore = "requires packaged ffmpeg.exe"]
fn synthetic_replay_rolls_past_five_minutes() -> Result<()> {
    let (mut recorder, dir) = generated_replay(330)?;
    let config = Settings::default();
    assert!(recorder.child.wait()?.success());
    recorder.collect_segments(&config)?;
    assert_eq!(recorder.next, 329);
    let bytes = recorder.bytes;
    let history = recorder.take_history();
    recorder.next = 0;
    recorder.restore_history(history);
    assert_eq!(recorder.bytes, bytes);
    let mut held = recorder.freeze(&config, "Desktop".into(), 0.)?;
    assert_eq!(held.available(), 300);
    assert!(held.ready(&recorder)?);
    drop(held);
    assert_eq!(recorder.available(), 300);
    assert!(!dir.join("0.ts").exists());
    assert!(dir.join("329.ts").exists());
    drop(recorder);
    assert!(!dir.exists());
    Ok(())
}

fn read_diagnostics(
    stderr: impl std::io::Read,
    epoch: &std::sync::atomic::AtomicU64,
    repeats: &AtomicUsize,
) -> VecDeque<String> {
    let mut lines = VecDeque::new();
    let mut last_warning = None;
    for bytes in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&bytes);
        if let Some((_, n)) = line.split_once(" repeated=")
            && let Ok(n) = n.parse()
        {
            repeats.store(n, Relaxed);
            continue;
        }
        if (line.starts_with("Slow ") || line.starts_with("Capture catching up"))
            && last_warning
                .is_none_or(|t: std::time::Instant| t.elapsed() >= Duration::from_secs(5))
            && let Some(base) = std::env::var_os("LOCALAPPDATA")
        {
            last_warning = Some(std::time::Instant::now());
            let _ = crate::ui::trace(&PathBuf::from(base).join("ProjectEcho"), &line);
        }
        if let Some(value) = line.strip_prefix("EPOCH ")
            && let Ok(t) = value.parse::<f64>()
            && t.is_finite()
        {
            let _ = epoch.compare_exchange(0, t.to_bits(), Release, Relaxed);
        } else if line.contains("[Eval @") {
            let _ = epoch.compare_exchange(0, audio::clock().to_bits(), Release, Relaxed);
        } else if !line.trim().is_empty() {
            if lines.len() == 24 {
                lines.pop_front();
            }
            lines.push_back(line.trim().chars().take(512).collect());
        }
    }
    lines
}

#[test]
fn diagnostics_keep_draining_past_old_warning_limit() {
    let output = "warning\n".repeat(10001) + "last error\n";
    let lines = read_diagnostics(output.as_bytes(), &Default::default(), &Default::default());
    assert_eq!(lines.len(), 24);
    assert_eq!(lines.back().unwrap(), "last error");
}

#[test]
#[ignore = "uses packaged FFmpeg with generated input"]
fn capture_failure_modes() -> Result<()> {
    for exit in [true, false] {
        let dir = std::env::current_dir()?
            .join("target")
            .join(format!("failure-{}", id()));
        fs::create_dir(&dir)?;
        let mut cmd = tool("ffmpeg")?;
        if exit {
            cmd.arg("-intentionally-invalid-option");
        } else {
            cmd.args([
                "-re",
                "-f",
                "lavfi",
                "-i",
                "color=size=16x16:duration=30",
                "-f",
                "null",
                "-",
            ]);
        }
        let mut child = cmd.stderr(Stdio::piped()).spawn()?;
        let stderr = child.stderr.take().unwrap();
        let mut recorder = Recorder {
            session: Arc::new(SessionDir(dir.clone())),
            child,
            state: Session::default(),
            nv: false,
            native: false,
            repeats: Default::default(),
            listeners: vec![],
            parts: VecDeque::new(),
            next: 0,
            prefix: 0,
            bytes: 0,
            started: audio::clock() - 15.,
            last_segment: audio::clock() - 15.,
            diagnostics: Some(thread::spawn(move || {
                read_diagnostics(stderr, &Default::default(), &Default::default())
            })),
        };
        let c = Settings::default();
        if exit {
            recorder.child.wait()?;
            assert!(
                recorder
                    .tick(&c)
                    .unwrap_err()
                    .to_string()
                    .contains("FFmpeg exited")
            );
            assert!(
                recorder
                    .failure_report()
                    .contains("intentionally-invalid-option")
            );
        } else {
            // A delayed UI timer must collect completed footage before checking the timeout.
            fs::write(dir.join("0.ts"), b"segment")?;
            fs::write(dir.join("1.ts"), b"current")?;
            recorder.tick(&c)?;
            assert_eq!(recorder.available(), 1);
            recorder.last_segment -= 10.22;
            recorder.tick(&c)?;
            assert_eq!(recorder.available(), 1);
            fs::write(dir.join("2.ts"), b"resumed")?;
            recorder.tick(&c)?;
            assert_eq!(recorder.available(), 2);
            assert!(recorder.idle_seconds() < 10.);
            recorder.last_segment -= 31.;
            assert!(
                recorder
                    .tick(&c)
                    .unwrap_err()
                    .to_string()
                    .contains("no complete segment")
            );
            assert!(recorder.failure_report().contains("completed=2"));
        }
    }
    Ok(())
}

#[test]
#[ignore = "uses the release worker, NVIDIA GPU and generated video only"]
fn native_replay_join() -> Result<()> {
    let base = std::env::current_dir()?
        .join("target")
        .join(format!("native-join-{}", id()));
    fs::create_dir(&base)?;
    let dir = base.join("segments");
    fs::create_dir(&dir)?;
    File::create_new(dir.join("encoder.log"))?;
    let child = Command::new(std::env::current_dir()?.join("target/release/projectecho.exe"))
        .current_dir(&dir)
        .args(["--native-worker", "0", "1440", "60", "30", "4"])
        .spawn()?;
    let mut r = Recorder {
        state: Session::default(),
        native: true,
        nv: false,
        repeats: Default::default(),
        session: Arc::new(SessionDir(dir.clone())),
        child,
        listeners: Vec::new(),
        parts: VecDeque::new(),
        next: 0,
        prefix: 0,
        bytes: 0,
        started: audio::clock(),
        last_segment: audio::clock(),
        diagnostics: None,
    };
    let config = Settings {
        native_capture: true,
        height: 1440,
        rate: 30,
        roots: vec![base.clone()],
        ..Default::default()
    };
    thread::sleep(Duration::from_secs(2));
    crate::ui::test_metrics(&r)?;
    ensure!(r.child.wait()?.success(), "Synthetic recording failed");
    r.collect_segments(&config)?;
    assert_eq!(r.available(), 3);
    for n in 0..3 {
        let mut pcm = vec![0u8; audio::BYTES];
        for pair in pcm.as_chunks_mut::<2>().0 {
            pair.copy_from_slice(&(n as i16 * 1000).to_le_bytes());
        }
        fs::write(dir.join(format!("{n}-0.pcm")), pcm)?;
    }
    let job = Job::default();
    crate::engine::leading_group(
        &dir.join("0.ts"),
        &dir.join("1.ts"),
        &base.join("head.ts"),
        &config,
        15,
        &job,
    )?;
    let mut shot = r.freeze(&config, "Desktop".into(), 2.25)?;
    assert!(shot.ready(&r)?);
    let path = shot.save(2, &job)?;
    assert!(
        !path.with_extension("echo").join("render.log").exists(),
        "Native mux fell back"
    );
    let out = tool("ffmpeg")?
        .arg("-xerror")
        .arg("-i")
        .arg(&path)
        .args(["-progress", "pipe:1", "-f", "null", "-"])
        .output()?;
    ensure!(out.status.success(), "Invalid saved video");
    let report = String::from_utf8(out.stdout)?;
    println!("{report}");
    assert_eq!(
        report
            .lines()
            .filter_map(|s| s.strip_prefix("frame="))
            .next_back(),
        Some("120")
    );
    for size in [None, Some([320, 180]), Some([960, 540])] {
        let reader = crate::engine::Reader::open(&path, size)?;
        let [w, h] = size.unwrap_or([2560, 1440]);
        assert_eq!(reader.size, [w, h]);
        for time in [0., 0.74, 0.8, 1.9] {
            if time > 0. {
                reader.seek(time)?;
            }
            let pixels = reader.frame(time)?.context("Missing playback frame")?;
            assert_eq!(pixels.len(), w * h * 4);
            let at = |x: usize, y: usize| (y * w + x) * 4;
            assert!(pixels[at(w * 3 / 4, h / 2)] > pixels[at(w / 4, h / 2)] + 40);
            assert!(pixels[at(w / 2, h * 3 / 4) + 1] > pixels[at(w / 2, h / 4) + 1] + 40);
        }
    }
    let data = path.with_extension("echo");
    let mut clip: Clip = serde_json::from_slice(&fs::read(data.join("clip.json"))?)?;
    for (a, b) in [(0., 2.), (0.25, 1.5)] {
        clip.from = a;
        clip.to = b;
        let output = base.join(format!("export-{a}.mp4"));
        crate::engine::export(&path, &output, &clip, &job)?;
        let r = tool("ffmpeg")?
            .arg("-xerror")
            .arg("-i")
            .arg(&output)
            .args(["-progress", "pipe:1", "-f", "null", "-"])
            .output()?;
        ensure!(r.status.success(), "Cannot decode export");
        assert_eq!(
            String::from_utf8(r.stdout)?
                .lines()
                .filter_map(|s| s.strip_prefix("frame="))
                .next_back(),
            Some(if a == 0. { "120" } else { "75" })
        );
    }
    let mut track = claxon::FlacReader::open(data.join("0.flac"))?;
    assert_eq!(track.streaminfo().samples, Some(96000));
    let samples = track.samples().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        (samples[71999], samples[72000], samples[168000]),
        (0, 1000, 2000)
    );
    drop(track);
    // Reuse the three synthetic GOPs to exercise a minute-long off-keyframe cut.
    let minute = Snapshot {
        native: true,
        parts: r.parts.iter().cycle().take(61).cloned().collect(),
        first: 0,
        end: 3615,
        game: "Desktop".into(),
        config: config.clone(),
    };
    let started = std::time::Instant::now();
    let saved = minute.save(60, &Job::default())?;
    println!("Synthetic minute saved in {:?}", started.elapsed());
    assert!(!saved.with_extension("echo").join("render.log").exists());
    let check = tool("ffmpeg")?
        .arg("-xerror")
        .arg("-i")
        .arg(&saved)
        .args([
            "-map",
            "0:v",
            "-c",
            "copy",
            "-progress",
            "pipe:1",
            "-f",
            "null",
            "-",
        ])
        .output()?;
    ensure!(check.status.success(), "Cannot read minute-long clip");
    assert_eq!(
        String::from_utf8(check.stdout)?
            .lines()
            .filter_map(|s| s.strip_prefix("frame="))
            .next_back(),
        Some("3600")
    );
    // Mimic a fresh worker with its own local segment numbering.
    let history = r.take_history();
    let next_dir = base.join("restarted");
    fs::create_dir(&next_dir)?;
    fs::hard_link(dir.join("0.ts"), next_dir.join("0.ts"))?;
    fs::hard_link(dir.join("0-0.pcm"), next_dir.join("0-0.pcm"))?;
    fs::write(next_dir.join("1.ts"), b"open")?;
    r.session = Arc::new(SessionDir(next_dir));
    r.next = 0;
    r.restore_history(history);
    let mut across = r.freeze(&config, "Desktop".into(), 1.)?;
    assert!(!across.ready(&r)?);
    r.collect_segments(&config)?;
    assert!(across.ready(&r)?);
    assert_eq!(across.available(), 4);
    let output = across.save(2, &Job::default())?;
    let result = tool("ffmpeg")?
        .arg("-xerror")
        .arg("-i")
        .arg(&output)
        .args(["-progress", "pipe:1", "-f", "null", "-"])
        .output()?;
    ensure!(result.status.success(), "Restart clip failed to decode");
    assert_eq!(
        String::from_utf8(result.stdout)?
            .lines()
            .filter_map(|s| s.strip_prefix("frame="))
            .next_back(),
        Some("120")
    );
    let mut track = claxon::FlacReader::open(output.with_extension("echo").join("0.flac"))?;
    let audio = track.samples().collect::<Result<Vec<_>, _>>()?;
    assert_eq!((audio[95999], audio[96000]), (2000, 0));
    drop(track);
    drop(r);
    fs::remove_dir_all(&base)?;
    Ok(())
}
