use crate::{
    audio::{self, Source},
    media::*,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    sync::atomic::Ordering::Relaxed,
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{JobObjects::*, LibraryLoader::*, RemoteDesktop::*, Threading::*},
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn displays() -> Vec<(String, usize, String)> {
    let names = crate::desktop::monitors();
    resolve_displays(handles(), &names)
}

fn resolve_displays(
    handles: Vec<(String, usize)>,
    names: &std::collections::HashMap<String, (String, String)>,
) -> Vec<(String, usize, String)> {
    handles
        .into_iter()
        .filter_map(|(source, h)| {
            let (key, label) = names.get(&source)?;
            Some((key.clone(), h, label.clone()))
        })
        .collect()
}

#[test]
fn monitor_renumbering() {
    let names = std::collections::HashMap::from([
        ("1".into(), ("secondary".into(), "Same model".into())),
        ("2".into(), ("main".into(), "Same model".into())),
    ]);
    let find = |handles| {
        resolve_displays(handles, &names)
            .into_iter()
            .find(|(id, _, _)| id == "main")
            .map(|(_, h, _)| h)
    };
    assert_eq!(find(vec![("1".into(), 11)]), None);
    assert_eq!(find(vec![("1".into(), 11), ("2".into(), 22)]), Some(22));
}

#[test]
#[ignore = "requires an interactive desktop"]
fn connected_displays() {
    let list = displays();
    assert!(!list.is_empty());
    println!("{list:?}");
}

fn handles() -> Vec<(String, usize)> {
    unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, p: LPARAM) -> i32 {
        unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(h, &mut info.monitorInfo) != 0 {
                let name = String::from_utf16_lossy(&info.szDevice)
                    .trim_matches('\0')
                    .to_owned();
                (*(p as *mut Vec<(String, usize)>)).push((name, h as usize));
            }
            1
        }
    }
    let mut list: Vec<(String, usize)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(collect),
            &mut list as *mut _ as isize,
        );
    }
    list
}
#[test]
#[ignore = "records the primary display and PC audio"]
fn smoke() -> Result<()> {
    use std::time::Duration;
    let dir = std::env::current_dir()?.join("target").join(id());
    let c = Settings {
        roots: vec![dir.clone()],
        sources: vec![
            Source::Pc("Default output".into()),
            Source::App("Discord.exe".into()),
        ],
        ..Settings::default()
    };
    let mut r = Recorder::start(&dir, &c, displays()[0].1, true, false)?;
    let mut shot = None;
    for _ in 0..100 {
        thread::sleep(Duration::from_millis(100));
        r.tick(&c)?;
        if shot.is_none() && r.state.elapsed() > 3.35 {
            shot = Some(r.freeze(&c, "Desktop".into(), r.state.elapsed())?);
        }
        if let Some(s) = &mut shot
            && s.ready(&r)?
        {
            break;
        }
    }
    println!(
        "live {}, cache {}",
        r.state.live.load(Relaxed),
        dir.display()
    );
    let path = shot.context("No time")?.save(2, &Job::default())?;
    let data = path.with_extension("echo");
    let mut clip: Clip = serde_json::from_slice(&fs::read(data.join("clip.json"))?)?;
    clip.from = 0.25;
    clip.to = 1.5;
    clip.apps = true;
    clip.gain[1] = 0;
    clip.render(
        &data,
        Some(&path),
        0.,
        &dir.join("trim.mp4"),
        &Job::default(),
    )?;
    Ok(())
}

const ACTION: u32 = WM_APP + 2;
const TRAY: u32 = WM_APP + 1;
unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if native::event(h, msg, w, l) {
            return 0;
        }
        let code = match msg {
            WM_CLOSE => 90,
            WM_GETMINMAXINFO if GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME != 0 => {
                let info = &mut *(l as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT { x: 640, y: 440 };
                return 0;
            }
            WM_COMMAND => {
                if w >> 16 != 0 && w >> 16 != 1 {
                    return 0;
                }
                w & 65535
            }
            WM_WTSSESSION_CHANGE => match w {
                7 => 91,
                8 => 92,
                _ => return 0,
            },
            WM_POWERBROADCAST => match w {
                4 => 93,
                18 => 94,
                _ => return 1,
            },
            WM_DISPLAYCHANGE => 95,
            TRAY => match l as u32 {
                WM_LBUTTONUP => 1,
                WM_RBUTTONUP => 96,
                _ => return 0,
            },
            _ => return DefWindowProcW(h, msg, w, l),
        };
        PostMessageW(h, ACTION, code, 0);
        0
    }
}
#[derive(Clone, Copy)]
struct Window(HWND);
const MAIN_SIZE: (i32, i32) = (1360, 960);
fn fit_window(area: RECT, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    let width = width.min((w - 32).max(1));
    let height = height.min((h - 32).max(1));
    (
        area.left + (w - width) / 2,
        area.top + (h - height) / 2,
        width,
        height,
    )
}
#[test]
fn launch_bounds() {
    for (w, h, expected) in [
        (1920, 1040, (280, 40, 1360, 960)),
        (1366, 728, (16, 16, 1334, 696)),
    ] {
        assert_eq!(
            fit_window(
                RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h
                },
                MAIN_SIZE.0,
                MAIN_SIZE.1
            ),
            expected
        );
    }
}
impl Window {
    fn new(title: &str, width: i32, height: i32) -> Result<Self> {
        unsafe {
            let mut area = RECT::default();
            if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) == 0 {
                area.right = GetSystemMetrics(0);
                area.bottom = GetSystemMetrics(1);
            }
            let (x, y, width, height) = fit_window(area, width, height);
            let h = CreateWindowExW(
                0,
                wide("ProjectEchoWindow").as_ptr(),
                wide(title).as_ptr(),
                if title == "Save replay" {
                    WS_POPUP
                } else {
                    WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
                },
                x,
                y,
                width,
                height,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            ensure!(!h.is_null(), "Cannot open window");
            Ok(Self(h))
        }
    }
    fn show(self) {
        unsafe {
            ShowWindow(self.0, SW_RESTORE);
            SetForegroundWindow(self.0);
        }
    }
    fn hide(self) {
        unsafe {
            ShowWindow(self.0, SW_HIDE);
        }
    }
    fn tray(self, mode: u32, text: &str, recording: bool) {
        unsafe {
            let mut icon = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.0,
                uID: 1,
                uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
                uCallbackMessage: TRAY,
                hIcon: LoadIconW(
                    GetModuleHandleW(null()),
                    if recording { 102 as _ } else { 101 as _ },
                ),
                ..Default::default()
            };
            for (dest, c) in icon.szTip.iter_mut().take(127).zip(text.encode_utf16()) {
                *dest = c;
            }
            Shell_NotifyIconW(mode, &icon);
        }
    }
}
fn parse_shortcut(s: &str) -> Result<(u32, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut key = 0;
    for part in s.to_uppercase().split('+') {
        match part.trim() {
            "CTRL" => mods |= MOD_CONTROL,
            "SHIFT" => mods |= MOD_SHIFT,
            "ALT" => mods |= MOD_ALT,
            k if key == 0 && k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                key = k.as_bytes()[0] as u32
            }
            "SPACE" if key == 0 => key = VK_SPACE as u32,
            k if key == 0 && k.starts_with("NUMPAD") && k.len() == 7 => {
                key = VK_NUMPAD0 as u32 + k[6..].parse::<u32>()?;
            }
            k if key == 0 && k.starts_with('F') => {
                let n = k[1..].parse::<u32>()?;
                ensure!((1..=24).contains(&n), "Invalid function key");
                key = 111 + n;
            }
            _ => bail!("Use Ctrl, Shift or Alt plus one letter, digit or function key"),
        }
    }
    ensure!(
        key != 0 && (mods != MOD_NOREPEAT || (112..=135).contains(&key)),
        "Use a function key or add Ctrl, Alt or Shift"
    );
    ensure!(key != VK_F12 as u32, "Windows reserves F12 for debugging");
    Ok((mods, key))
}

#[test]
fn replay_shortcut_keys() {
    assert_eq!(
        parse_shortcut("Ctrl+Shift+F10").unwrap(),
        (MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, 121)
    );
    assert_eq!(parse_shortcut("F8").unwrap().1, 119);
    assert_eq!(parse_shortcut("Alt+Numpad2").unwrap().1, 98);
    assert_eq!(parse_shortcut("Ctrl+Space").unwrap().1, 32);
    for invalid in ["A", "Ctrl", "Ctrl+F12", "F25", "Alt+X+Z", "Ctrl+Numpad10"] {
        assert!(parse_shortcut(invalid).is_err());
    }
}

fn shortcut(h: HWND, s: &str) -> Result<()> {
    let (mods, key) = parse_shortcut(s)?;
    ensure!(
        unsafe { RegisterHotKey(h, 1, mods, key) } != 0,
        "Shortcut unavailable. Choose another combination."
    );
    Ok(())
}
impl Window {
    fn notify(self, title: &str, body: &str) {
        unsafe {
            let mut icon = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as _,
                hWnd: self.0,
                uID: 1,
                uFlags: NIF_INFO,
                dwInfoFlags: NIIF_NOSOUND | NIIF_INFO,
                ..Default::default()
            };
            for (dest, ch) in icon
                .szInfoTitle
                .iter_mut()
                .take(63)
                .zip(title.encode_utf16())
            {
                *dest = ch
            }
            for (dest, ch) in icon.szInfo.iter_mut().take(255).zip(body.encode_utf16()) {
                *dest = ch
            }
            Shell_NotifyIconW(NIM_MODIFY, &icon);
        }
    }
}
fn saved_sound() {
    use windows_sys::Win32::Media::Audio::*;
    static WAV: &[u8] = include_bytes!("../assets/saved.wav");
    unsafe {
        PlaySoundW(
            WAV.as_ptr().cast(),
            null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}
fn game(detector: &mut crate::desktop::Detector, c: &Settings, display: usize) -> String {
    unsafe {
        let window = GetForegroundWindow();
        let mut pid = 0;
        if MonitorFromWindow(window, MONITOR_DEFAULTTONULL) as usize == display {
            GetWindowThreadProcessId(window, &mut pid);
            return detector.detect(pid, &c.games);
        }
        "Desktop".into()
    }
}
fn startup(enable: bool) -> Result<()> {
    let path = PathBuf::from(std::env::var_os("APPDATA").context("Missing AppData")?)
        .join("Microsoft/Windows/Start Menu/Programs/Startup/ProjectEcho.cmd");
    if enable {
        fs::create_dir_all(path.parent().context("Missing Startup folder")?)?;
        fs::write(
            path,
            format!(
                "@start \"\" \"{}\" --tray\r\n",
                std::env::current_exe()?.display()
            ),
        )?;
    } else if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}
use serde_json::{Value, json};
use std::sync::mpsc;
mod gpu_memory;
mod metrics;
mod native;
mod player;
mod screens;
use metrics::Metrics;
use native::Panel;
type Catalog = std::sync::Arc<std::sync::Mutex<Vec<PathBuf>>>;
struct Work {
    job: Job,
    worker: thread::JoinHandle<Result<PathBuf>>,
}
#[derive(Default)]
struct StallRetries(std::collections::VecDeque<f64>);
impl StallRetries {
    fn allow(&mut self, now: f64) -> bool {
        self.0.retain(|t| now - t < 300.);
        if self.0.len() >= 2 {
            return false;
        }
        self.0.push_back(now);
        true
    }
}

struct App {
    main: Panel,
    picker: Panel,
    tx: mpsc::Sender<(bool, Value)>,
    rx: mpsc::Receiver<(bool, Value)>,
    base: PathBuf,
    c: Settings,
    fullscreen: Option<(i32, WINDOWPLACEMENT)>,
    recycling: bool,
    binding: bool,
    paused: bool,
    locked: bool,
    sleeping: bool,
    rec: Option<Recorder>,
    nv: bool,
    native_failures: u8,
    history: std::collections::VecDeque<std::sync::Arc<Part>>,
    stalled_since: Option<f64>,
    retries: StallRetries,
    display: usize,
    shot: Option<Snapshot>,
    requested: Option<ReplayLength>,
    work: Option<Work>,
    files: Catalog,
    detector: crate::desktop::Detector,
    metrics: Metrics,
    game: String,
    last: f64,
    page: String,
}
pub(crate) fn trace(base: &Path, event: &str) -> std::io::Result<()> {
    use std::io::Write;
    let path = base.join("capture.log");
    if path.metadata().is_ok_and(|m| m.len() >= 512 * 1024) {
        fs::rename(&path, base.join("capture.previous.log"))?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "[{}] {event}", clip_name())
}

fn capture_info(c: &Settings, nv: bool) -> String {
    let cache = c.cache_dir().unwrap_or_default();
    let mut free = 0;
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide(&cache.to_string_lossy()).as_ptr(),
            &mut free,
            null_mut(),
            null_mut(),
        )
    };
    let space = if ok == 0 {
        "unknown".into()
    } else {
        format!("{} MiB", free >> 20)
    };
    let connected = displays().iter().any(|(name, _, _)| name == &c.monitor);
    format!(
        "{} monitor={} connected={connected} {}p {}fps {}Mbps window={}min budget={}MiB cache={} free={space}",
        if nv {
            "FFmpeg preference=NVENC"
        } else {
            "FFmpeg preference=MF"
        },
        c.monitor,
        c.height,
        c.fps,
        c.rate,
        c.minutes,
        c.cache_budget() >> 20,
        cache.display()
    )
}

fn capture_error(base: &Path, err: anyhow::Error, details: &str) -> anyhow::Error {
    match trace(base, &format!("STOP {err:#} | {details}")) {
        Ok(()) => anyhow::anyhow!("Capture stopped. {err:#}. See Settings > General > Open log."),
        Err(e) => anyhow::anyhow!("Capture stopped. {err:#}. Could not write capture.log ({e})"),
    }
}

impl App {
    fn fullscreen(&mut self, active: bool) {
        let h = self.main.window.0;
        unsafe {
            if active && self.fullscreen.is_none() {
                let mut placement = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(h, &mut placement) == 0
                    || GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info)
                        == 0
                {
                    return;
                }
                let style = GetWindowLongW(h, GWL_STYLE);
                self.fullscreen = Some((style, placement));
                let r = info.rcMonitor;
                SetWindowLongW(h, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW as i32));
                SetWindowPos(
                    h,
                    HWND_TOP,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_FRAMECHANGED,
                );
            } else if !active && let Some((style, placement)) = self.fullscreen.take() {
                SetWindowLongW(h, GWL_STYLE, style);
                SetWindowPlacement(h, &placement);
                SetWindowPos(
                    h,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
    fn close_main(&mut self) {
        self.binding = false;
        self.fullscreen(false);
        self.main.close();
        self.metrics = Default::default();
    }

    fn open(&mut self, page: &str) -> Result<()> {
        if unsafe { GetForegroundWindow() } != self.main.window.0 {
            self.game = game(&mut self.detector, &self.c, self.display);
        }
        self.page = page.to_string();
        self.main.open(self.files.clone(), self.tx.clone(), false)?;
        self.main.send("page", json!(page));
        Ok(())
    }
    fn config(&self) {
        let mut outputs = vec!["Default output".to_string()];
        outputs.extend(audio::names(wasapi::Direction::Render).unwrap_or_default());
        let inputs = audio::names(wasapi::Direction::Capture).unwrap_or_default();
        let available = displays();
        let monitors: Vec<_> = available
            .iter()
            .enumerate()
            .map(|(i, (key, _, name))| {
                let label = if name.is_empty() {
                    format!("Monitor {}", i + 1)
                } else {
                    name.clone()
                };
                let label = if available.iter().filter(|(_, _, s)| s == name).count() > 1 {
                    format!("{label} ({})", i + 1)
                } else {
                    label
                };
                json!({"key":key,"label":label})
            })
            .collect();
        self.main.send("config",json!({"config":self.c,"outputs":outputs,"inputs":inputs,"monitors":monitors,"page":self.page}));
    }
    fn browse(&self) -> Result<()> {
        let mut list = Vec::new();
        let mut files = self
            .files
            .lock()
            .map_err(|_| anyhow::anyhow!("Library unavailable"))?;
        let cache = self.c.cache_dir()?;
        for root in &self.c.roots {
            for folder in fs::read_dir(root).into_iter().flatten().flatten() {
                if folder.path() == cache || !folder.file_type()?.is_dir() {
                    continue;
                }
                let game = folder.file_name();
                for item in fs::read_dir(folder.path()).into_iter().flatten().flatten() {
                    let path = item.path();
                    if path.extension().is_none_or(|s| s != "mp4") {
                        continue;
                    }
                    let Ok(bytes) = fs::read(path.with_extension("echo").join("clip.json")) else {
                        continue;
                    };
                    let Ok(clip) = serde_json::from_slice::<Clip>(&bytes) else {
                        continue;
                    };
                    if !clip.length.is_finite()
                        || clip.length <= 0.
                        || clip.from < 0.
                        || clip.to <= clip.from
                        || clip.to > clip.length + 0.001
                        || clip.gain.len() != clip.sources.len()
                        || clip.sources.len() > 10
                        || clip.fps == 0
                    {
                        continue;
                    }
                    let Some(meta) = item.metadata().ok() else {
                        continue;
                    };
                    let date = meta
                        .modified()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    let key = files.iter().position(|v| v == &path).unwrap_or_else(|| {
                        files.push(path);
                        files.len() - 1
                    });
                    list.push(json!({"key":key,"game":game.to_string_lossy(),"date":date,"bytes":meta.len(),"clip":clip}));
                }
            }
        }
        drop(files);
        self.main.send("clips", json!(list));
        Ok(())
    }
    fn apply(&mut self, mut c: Settings) -> Result<()> {
        ensure!(
            matches!(c.height, 720 | 1080 | 1440)
                && (4..=50).contains(&c.rate)
                && (15..=120).contains(&c.fps)
                && (1..=10).contains(&c.minutes)
                && c.cache_limit_mib != Some(0)
                && !c.monitor.is_empty(),
            "Choose a display and valid recording settings"
        );
        ensure!(
            matches!(c.sources.first(), Some(Source::Pc(_)))
                && c.sources.len() <= 10
                && c.gain.len() == c.sources.len()
                && c.gain.iter().all(|v| *v <= 300),
            "Choose up to ten sources"
        );
        ensure!(
            c.sources.iter().all(|s| !s.label().trim().is_empty()),
            "Audio source names cannot be empty"
        );
        let folder = c
            .roots
            .last()
            .cloned()
            .context("Choose a clips directory")?;
        ensure!(
            folder.is_absolute() && !folder.starts_with(self.base.join("cache")),
            "Choose an absolute clips folder outside the replay cache"
        );
        let cache = c.cache_dir()?;
        ensure!(
            !folder.starts_with(&cache),
            "Choose a clips folder outside the replay cache"
        );
        fs::create_dir_all(&folder)?;
        if self.c.cache_dir().ok().as_ref() != Some(&cache) {
            ensure!(
                self.work.is_none() && self.shot.is_none(),
                "Finish saving before moving the replay cache"
            );
            fs::create_dir_all(&cache).context("Replay folder unavailable")?;
            let test = cache.join(format!("write-{}", id()));
            fs::File::create_new(&test).context("Replay folder is not writable")?;
            fs::remove_file(test)?;
        }
        c.roots = self.c.roots.clone();
        c.roots.retain(|p| p != &folder);
        c.roots.push(folder);
        for row in c.games.split(';').filter(|s| !s.trim().is_empty()) {
            let (exe, name) = row.split_once('=').context("Use game.exe=Game Name")?;
            ensure!(
                !exe.trim().is_empty()
                    && !name.trim().trim_matches('.').is_empty()
                    && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']),
                "Invalid game folder"
            );
        }
        let h = self.main.window.0;
        unsafe {
            UnregisterHotKey(h, 1);
        }
        if let Err(err) = shortcut(h, &c.key)
            .and_then(|_| startup(c.startup))
            .and_then(|_| json(&self.base.join("settings.json"), &c))
        {
            unsafe {
                UnregisterHotKey(h, 1);
            }
            let _ = shortcut(h, &self.c.key);
            return Err(err);
        }
        let moved = self.c.cache_dir().ok().as_ref() != Some(&cache);
        let restart = moved
            || self.c.native_capture != c.native_capture
            || self.c.capture_border != c.capture_border
            || self.c.monitor != c.monitor
            || self.c.height != c.height
            || self.c.rate != c.rate
            || self.c.fps != c.fps
            || self.c.sources != c.sources;
        if restart {
            self.native_failures = 0;
            self.nv = false;
            self.reset();
            self.paused = false;
        }
        if moved {
            clean_abandoned(&cache);
        }
        self.detector = Default::default();
        self.c = c;
        self.config();
        self.browse()?;
        self.main.send("notice", json!("Settings saved"));
        Ok(())
    }
    fn edit(&mut self, v: &Value, export: bool) -> Result<()> {
        let path = self
            .files
            .lock()
            .ok()
            .and_then(|f| f.get(v["key"].as_u64()? as usize).cloned())
            .context("Clip unavailable")?;
        let data = path.with_extension("echo");
        let meta = data.join("clip.json");
        let mut clip: Clip = serde_json::from_slice(&fs::read(&meta)?)?;
        let edit: Clip = serde_json::from_value(v["clip"].clone())?;
        let fps = clip.fps as f64;
        clip.from = (edit.from * fps).round() / fps;
        clip.to = (edit.to * fps).round() / fps;
        ensure!(
            clip.from >= 0.
                && clip.from < clip.to
                && clip.to <= clip.length
                && edit.gain.len() == clip.sources.len()
                && edit.gain.iter().all(|n| *n <= 300),
            "Check trim and mix"
        );
        clip.gain = edit.gain;
        clip.apps = edit.apps;
        clip.title = edit.title;
        json(&meta, &clip)?;
        self.browse()?;
        if export {
            let name: String = clip
                .title
                .chars()
                .filter(|c| !r#"\/:*?"<>|"#.contains(*c))
                .take(80)
                .collect();
            let dest = path.with_file_name(format!(
                "{}-{}.mp4",
                if name.is_empty() { "Export" } else { &name },
                id()
            ));
            self.work(move |job| {
                clip.render(&data, Some(&path), 0., &dest, job)?;
                Ok(dest)
            })?;
        } else {
            self.main.send("notice", json!("Edits saved"))
        }
        Ok(())
    }
    fn work(&mut self, f: impl FnOnce(&Job) -> Result<PathBuf> + Send + 'static) -> Result<()> {
        ensure!(
            self.work.is_none() && self.shot.is_none(),
            "Finish the current save first"
        );
        let job = Job::default();
        let worker = job.clone();
        self.work = Some(Work {
            job,
            worker: thread::spawn(move || f(&worker)),
        });
        Ok(())
    }
    fn pick(&mut self, delay: f64) -> Result<()> {
        if self.work.is_some() {
            bail!("A clip is already being processed")
        }
        if self.shot.is_none() {
            let r = self.rec.as_ref().context("Start recording first")?;
            let endpoint = r.state.elapsed() - delay;
            let mut game = game(&mut self.detector, &self.c, self.display);
            if unsafe { GetForegroundWindow() } == self.main.window.0 {
                game = self.game.clone();
            }
            self.shot = Some(r.freeze(&self.c, game, endpoint)?);
        }
        unsafe {
            SetWindowPos(
                self.picker.window.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
        }
        self.picker.open(self.files.clone(), self.tx.clone(), true)
    }
    fn reset(&mut self) {
        self.history.clear();
        self.stalled_since = None;
        self.rec = None;
        self.shot = None;
        self.requested = None;
        if self.work.is_none() {
            self.picker.close();
        }
    }
    fn tick(&mut self) -> Result<()> {
        if self.work.as_ref().is_some_and(|w| w.worker.is_finished()) {
            let work = self.work.take().context("Missing save")?;
            self.picker.close();
            self.main.send("progress", Value::Null);
            let result = work
                .worker
                .join()
                .map_err(|_| anyhow::anyhow!("Save worker stopped"))?;
            if work.job.cancel.load(Relaxed) {
                self.main.send("notice", json!("Cancelled"));
            } else {
                let path = match result {
                    Ok(p) => p,
                    Err(err) => {
                        let _ = trace(&self.base, &format!("SAVE FAILED {err:#}"));
                        self.main.window.notify("Save failed", &format!("{err:#}"));
                        self.main.send("notice", json!(format!("{err:#}")));
                        return Ok(());
                    }
                };
                saved_sound();
                let filename = path.file_name().unwrap_or_default().to_string_lossy();
                if unsafe { GetForegroundWindow() } != self.main.window.0 {
                    self.main.window.notify("Clip saved", &filename);
                }

                if self.main.ready {
                    self.browse()?;
                    self.main.send("notice", json!(format!("Saved {filename}")));
                }
            }
        }
        if let Some(w) = &self.work {
            let p = json!(w.job.percent.load(Relaxed));
            self.main.send("progress", p);
        }
        if !self.paused && !self.locked && !self.sleeping {
            if self.rec.is_none()
                && let Some((_, h, _)) = displays()
                    .into_iter()
                    .find(|(s, _, _)| s == &self.c.monitor)
            {
                self.display = h;
                self.paused = true;
                let native = self.c.native_capture && self.native_failures < 2;
                let cache = self.c.cache_dir()?;
                let mut recorder = Recorder::start(&cache, &self.c, h, self.nv, native)
                    .map_err(|e| capture_error(&self.base, e, &capture_info(&self.c, self.nv)))?;
                let _ = trace(
                    &self.base,
                    &format!(
                        "START pid={} backend={} {}",
                        recorder.process().id(),
                        recorder.backend(),
                        capture_info(&self.c, self.nv)
                    ),
                );
                if !self.history.is_empty() {
                    recorder.restore_history(std::mem::take(&mut self.history));
                    let _ = trace(
                        &self.base,
                        &format!(
                            "Restored {}s of replay before restart",
                            recorder.available()
                        ),
                    );
                }
                self.rec = Some(recorder);
                self.paused = false;
            }
            if let Some(r) = &mut self.rec {
                if let Err(err) = r.tick(&self.c) {
                    let recovering =
                        r.native && (err.is::<CaptureStall>() || err.is::<WorkerExit>());
                    let fallback = !r.native
                        && !r.nv
                        && r.next == 0
                        && err.root_cause().downcast_ref::<std::io::Error>().is_none();
                    let retry = !r.native
                        && !fallback
                        && (err.is::<CaptureStall>() || err.is::<FfmpegExit>())
                        && self.retries.allow(audio::clock());
                    let details = format!(
                        "{} {} {}",
                        r.backend(),
                        capture_info(&self.c, r.nv),
                        r.failure_report()
                    );
                    let pending = self.shot.is_some();
                    let history = r.take_history();
                    self.reset();
                    if recovering || fallback || retry {
                        self.history = history;
                    }
                    if pending {
                        self.main.window.notify(
                            "Replay interrupted",
                            "Capture stopped before the selected replay was ready.",
                        );
                    }
                    if recovering {
                        self.native_failures += 1;
                        let msg = if self.native_failures == 1 {
                            "Retrying native capture"
                        } else {
                            self.nv = true;
                            "Switching to FFmpeg"
                        };
                        let _ = trace(&self.base, &format!("{msg} after {err:#} | {details}"));
                        self.main.window.notify(
                            msg,
                            "Completed replay segments retained. A recording gap may occur.",
                        );
                        return Ok(());
                    }
                    if fallback || retry {
                        let action = if fallback {
                            "RETRY with NVENC"
                        } else {
                            "RESTART capture"
                        };
                        let _ = trace(&self.base, &format!("{action} after {err:#} | {details}"));
                        if fallback {
                            self.nv = true;
                        }
                        if retry {
                            self.main.window.notify(
                                "Restarting capture",
                                "Completed replay segments retained.",
                            );
                        }
                        return Ok(());
                    }
                    self.paused = true;
                    return Err(capture_error(&self.base, err, &details));
                }
                if r.next >= 300 && self.native_failures == 1 && r.native {
                    let _ = trace(&self.base, "Native capture stable for five minutes");
                    self.native_failures = 0;
                }
                let idle = r.idle_seconds();
                if idle >= 10. {
                    if self.stalled_since.is_none() {
                        self.stalled_since = Some(audio::clock() - idle);
                        let _ = trace(
                            &self.base,
                            &format!(
                                "WAIT idle={idle:.2}s {} {}",
                                r.progress_detail(),
                                capture_info(&self.c, r.nv)
                            ),
                        );
                    }
                } else if let Some(start) = self.stalled_since.take() {
                    let _ = trace(
                        &self.base,
                        &format!(
                            "RECOVERED after {:.2}s {}",
                            audio::clock() - start,
                            r.progress_detail()
                        ),
                    );
                }
                if let Some(shot) = &mut self.shot {
                    let before = shot.available();
                    if shot.ready(r)? {
                        let available = shot.available();
                        if before != available {
                            let _ = trace(
                                &self.base,
                                &format!(
                                    "Replay cache limit: offered={before}s final={available}s"
                                ),
                            );
                            self.picker.send("available", json!(available));
                        }
                        if let Some(request) = self.requested.take() {
                            if let Some(n) = request.resolve(available) {
                                let s = self.shot.take().context("Missing replay")?;
                                self.work(move |job| {
                                    s.save(n, job).with_context(|| {
                                        format!("Saving {n}s of {available}s failed")
                                    })
                                })?;
                            } else {
                                self.picker
                                    .open(self.files.clone(), self.tx.clone(), true)?;
                                self.picker.send("notice", json!(format!("Only {available}s fit in the replay cache. Choose a shorter clip.")));
                            }
                        }
                    }
                }
            }
        }
        if audio::clock() - self.last < 0.9 {
            return Ok(());
        }
        self.last = audio::clock();
        let r = self.rec.as_ref();
        let seconds = r.map_or(0, Recorder::available);
        let state = if self.c.monitor.is_empty() {
            "Setup required"
        } else if self.paused || self.sleeping || self.locked {
            "Paused"
        } else if r.is_none() {
            "Waiting for display"
        } else if self.stalled_since.is_some() {
            "Waiting for frames"
        } else if seconds == 0 {
            "Starting"
        } else {
            "Recording"
        };
        self.main.window.tray(
            NIM_MODIFY,
            &format!("ProjectEcho · {state} · {seconds}s"),
            seconds > 0 && self.stalled_since.is_none(),
        );
        if self.main.ready {
            if unsafe { GetForegroundWindow() } != self.main.window.0 && self.shot.is_none() {
                self.game = game(&mut self.detector, &self.c, self.display);
            }
            let metrics = self.metrics.sample(r, &self.c.cache_dir()?);
            self.main.send("status",json!({"state":state,"game":self.game,"seconds":seconds,"encoder":r.map(Recorder::backend),"live":r.map_or(0,|r|r.state.live.load(Relaxed)),"metrics":metrics}));
        }
        Ok(())
    }
    fn message(&mut self, picker: bool, v: Value) -> Result<bool> {
        match v["action"].as_str().unwrap_or_default() {
            "renderError" => {
                if picker {
                    self.shot = None;
                    self.picker.close();
                } else {
                    self.close_main();
                }
                bail!(
                    "Unable to draw ProjectEcho: {}",
                    v["reason"].as_str().unwrap_or_default()
                );
            }
            "ready" if picker => {
                self.picker.ready = true;
                if let Some(s) = &self.shot {
                    self.picker.send(
                        "picker",
                        json!({"seconds":s.available(),"game":s.game,"config":self.c}),
                    );
                }
            }
            "ready" => {
                self.main.ready = true;
                self.config();
                self.browse()?;
                self.last = 0.;
            }
            "binding" if !picker => self.binding = v["active"] == true,
            "pause" => return self.action(self.main.window.0, 3),
            "pick" => self.pick(0.)?,
            "cancel" => return self.action(self.picker.window.0, 17),
            "save" => {
                let n = v["seconds"].as_u64().unwrap_or(0) as usize;
                self.shot.as_ref().context("No replay")?;
                self.requested = Some(if v["all"] == true {
                    ReplayLength::All
                } else {
                    ReplayLength::Exact(n)
                });
                self.picker.close();
            }
            "refresh" => self.browse()?,
            "settings" => self.apply(serde_json::from_value(v["config"].clone())?)?,
            "edit" | "export" => self.edit(&v, v["action"] == "export")?,
            "recycle" if !picker => {
                ensure!(
                    !self.recycling && self.work.is_none(),
                    "Wait for the current operation to finish"
                );
                let mut keys: Vec<usize> = serde_json::from_value(v["keys"].clone())?;
                keys.sort_unstable();
                keys.dedup();
                ensure!(!keys.is_empty(), "Choose clips first");
                let paths = {
                    let files = self
                        .files
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Library unavailable"))?;
                    keys.iter()
                        .map(|&i| files.get(i).cloned().context("Clip unavailable"))
                        .collect::<Result<Vec<_>>>()?
                };
                let owner = self.main.window.0 as usize;
                let tx = self.tx.clone();
                self.recycling = true;
                thread::spawn(move || {
                    let result = wasapi::initialize_sta()
                        .ok()
                        .map_err(anyhow::Error::from)
                        .and_then(|_| {
                            let result = crate::desktop::recycle(&paths);
                            unsafe {
                                wasapi::deinitialize();
                            }
                            result
                        });
                    let message = match result {
                        Ok(()) => format!("Moved {} to the Recycle Bin", paths.len()),
                        Err(e) => format!("{e:#}"),
                    };
                    if tx
                        .send((false, json!({"action":"recycled","message":message})))
                        .is_ok()
                    {
                        unsafe {
                            PostMessageW(owner as _, ACTION, 99, 0);
                        }
                    }
                });
            }
            "recycled" => {
                self.recycling = false;
                self.browse()?;
                self.main.send("notice", v["message"].clone());
            }
            "chooseFolder" | "chooseCache" => {
                let cache = v["action"] == "chooseCache";
                let owner = self.main.window.0 as usize;
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let Ok(()) = wasapi::initialize_sta().ok() else {
                        return;
                    };
                    let answer = crate::desktop::folder(owner);
                    unsafe {
                        wasapi::deinitialize();
                    }
                    let reply = match answer {
                        Ok(Some(path)) => {
                            json!({"action":"folderPicked","path":path,"cache":cache})
                        }
                        Ok(None) => return,
                        Err(err) => json!({"action":"folderError","reason":err.to_string()}),
                    };
                    if tx.send((false, reply)).is_ok() {
                        unsafe {
                            PostMessageW(owner as _, ACTION, 99, 0);
                        }
                    }
                });
            }
            "folderPicked" => self.main.send(
                if v["cache"] == true {
                    "cacheFolder"
                } else {
                    "folder"
                },
                v["path"].clone(),
            ),
            "folderError" => self.main.send("notice", v["reason"].clone()),
            "folder" => {
                let path = self.c.roots.last().context("Choose a directory")?;
                fs::create_dir_all(path)?;
                Command::new("explorer.exe").arg(path).spawn()?;
            }
            "diagnostics" if !picker => {
                let path = self.base.join("capture.log");
                if !path.exists() {
                    trace(&self.base, "Log opened")?;
                }
                Command::new("notepad.exe").arg(path).spawn()?;
            }
            "exit" => return self.action(self.main.window.0, 4),
            "fullscreen" if !picker => self.fullscreen(v["active"] == true),
            "hide" => self.close_main(),
            _ => (),
        }
        Ok(true)
    }
    fn action(&mut self, h: HWND, a: usize) -> Result<bool> {
        match a {
            1 => self.open("overview")?,
            22 => self.open("settings")?,
            21 => self.open("library")?,
            2 => self.pick(0.)?,
            3 => {
                if self.c.monitor.is_empty() {
                    self.open("settings")?
                } else {
                    self.paused = !self.paused;
                    self.native_failures = 0;
                    self.retries.0.clear();
                    let _ = trace(&self.base, if self.paused { "Paused" } else { "Resumed" });
                    self.reset();
                }
            }
            4 => {
                ensure!(
                    self.work.is_none() && !self.recycling,
                    "Wait for the current job before exiting"
                );
                return Ok(false);
            }
            17 => {
                self.shot = None;
                self.requested = None;
                if let Some(w) = &self.work {
                    w.job.cancel.store(true, Relaxed);
                } else {
                    self.picker.close();
                }
            }
            90 => {
                if h == self.picker.window.0 {
                    return self.action(h, 17);
                }
                self.close_main();
            }
            99 => {
                while let Ok((picker, data)) = self.rx.try_recv() {
                    if !self.message(picker, data)? {
                        return Ok(false);
                    }
                }
            }
            91..=95 => {
                let event = match a {
                    91 => "Locked",
                    92 => "Unlocked",
                    93 => "Sleep",
                    94 => "Wake",
                    _ => "Display changed",
                };
                let _ = trace(
                    &self.base,
                    &format!("{event} | {}", capture_info(&self.c, self.nv)),
                );
                match a {
                    91 => self.locked = true,
                    92 => self.locked = false,
                    93 => self.sleeping = true,
                    94 => self.sleeping = false,
                    _ => {}
                }
                self.reset();
                if a == 95 && self.main.ready {
                    self.config();
                }
            }
            96 => unsafe {
                let menu = CreatePopupMenu();
                for (id, name) in [
                    (2, "Save replay"),
                    (3, "Pause / resume"),
                    (1, "Overview"),
                    (21, "Library"),
                    (22, "Settings"),
                    (4, "Exit"),
                ] {
                    AppendMenuW(menu, MF_STRING, id, wide(name).as_ptr());
                }
                let mut p = POINT::default();
                GetCursorPos(&mut p);
                SetForegroundWindow(h);
                TrackPopupMenu(menu, TPM_RIGHTBUTTON, p.x, p.y, 0, h, null());
                DestroyMenu(menu);
            },
            _ => (),
        }
        Ok(true)
    }
}
fn alert(text: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide("ProjectEcho").as_ptr(),
            MB_OK | MB_ICONWARNING | MB_TOPMOST,
        );
    }
}
pub fn run() {
    if let Err(e) = launch() {
        alert(&format!("{e:#}"));
    }
}
fn launch() -> Result<()> {
    unsafe {
        let base =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Missing user directory")?)
                .join("ProjectEcho");
        let mutex = CreateMutexW(
            null(),
            0,
            wide(&format!(
                "Local\\ProjectEcho-{}",
                std::env::var("USERNAME")?
            ))
            .as_ptr(),
        );
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let h = FindWindowW(
                wide("ProjectEchoWindow").as_ptr(),
                wide("ProjectEcho").as_ptr(),
            );
            PostMessageW(h, ACTION, 1, 0);
            return Ok(());
        }
        ensure!(!mutex.is_null(), "Cannot secure replay cache");
        let job = CreateJobObjectW(null(), null());
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        ensure!(
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as _,
                size_of_val(&info) as _
            ) != 0
                && AssignProcessToJobObject(job, GetCurrentProcess()) != 0,
            "Cannot supervise capture process"
        );
        wasapi::initialize_sta().ok()?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(null()),
            hbrBackground: CreateSolidBrush(0x00141110),
            hIcon: LoadIconW(GetModuleHandleW(null()), 101 as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: windows_sys::w!("ProjectEchoWindow"),
            ..Default::default()
        };
        ensure!(RegisterClassW(&class) != 0, "Window registration failed");
        let main = Window::new("ProjectEcho", MAIN_SIZE.0, MAIN_SIZE.1)?;
        let picker = Window::new("Save replay", 536, 378)?;
        let dark = 1i32;
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            main.0,
            20,
            &dark as *const _ as _,
            4,
        );
        SetWindowDisplayAffinity(picker.0, WDA_EXCLUDEFROMCAPTURE);
        let cache = base.join("cache");
        if cache.exists() {
            for entry in fs::read_dir(&cache)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if entry.file_type()?.is_dir() && name.parse::<u128>().is_ok() {
                    fs::remove_dir_all(entry.path())?;
                } else if matches!(name.as_ref(), "preview.mp4" | "preview.partial.mp4") {
                    fs::remove_file(entry.path())?;
                }
            }
        }

        let config = base.join("settings.json");
        let first = !config.exists();
        let mut c: Settings = if first {
            Settings::default()
        } else {
            serde_json::from_slice(&fs::read(config)?)?
        };
        // A legacy GDI number can point to an unrelated screen after reboot.
        let first = first || c.monitor.starts_with(r"\\.\DISPLAY");
        if first {
            c.monitor.clear();
        }
        clean_abandoned(&c.cache_dir()?);
        let (tx, rx) = mpsc::channel();
        let mut app = App {
            main: Panel::new(main),
            picker: Panel::new(picker),
            tx,
            rx,
            base,
            c,
            fullscreen: None,
            recycling: false,
            binding: false,
            paused: first,
            locked: false,
            sleeping: false,
            rec: None,
            nv: false,
            native_failures: 0,
            history: Default::default(),
            stalled_since: None,
            retries: StallRetries::default(),
            display: 0,
            shot: None,
            requested: None,
            work: None,
            files: Default::default(),
            detector: Default::default(),
            metrics: Default::default(),
            game: "Desktop".into(),
            last: 0.,
            page: "overview".into(),
        };
        let _ = trace(
            &app.base,
            &format!(
                "ProjectEcho {} | {}",
                env!("CARGO_PKG_VERSION"),
                capture_info(&app.c, app.nv)
            ),
        );
        main.tray(NIM_ADD, "ProjectEcho", false);
        if first || !std::env::args().any(|a| a == "--tray") {
            app.open("overview")?;
        }
        if !first && let Err(e) = shortcut(main.0, &app.c.key) {
            app.open("settings")?;
            alert(&e.to_string());
        }
        WTSRegisterSessionNotification(main.0, 0);
        SetTimer(main.0, 1, 250, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let result = match msg.message {
                WM_TIMER if msg.hwnd == main.0 && msg.wParam == 1 => app.tick().map(|_| true),
                WM_HOTKEY if app.binding && GetForegroundWindow() == main.0 => {
                    app.main.send("boundKey", json!(app.c.key));
                    continue;
                }
                WM_HOTKEY => {
                    let now = windows_sys::Win32::System::SystemInformation::GetTickCount();
                    app.pick(now.wrapping_sub(msg.time) as f64 / 1000.)
                        .map(|_| true)
                }
                ACTION => app.action(msg.hwnd, msg.wParam),
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    continue;
                }
            };
            match result {
                Ok(false) => break,
                Err(err) => {
                    if app.picker.ready {
                        app.picker.send("notice", json!(err.to_string()));
                        continue;
                    }
                    if app.main.ready {
                        app.main.send("notice", json!(err.to_string()));
                        continue;
                    }
                    thread::spawn(move || alert(&format!("{err:#}")));
                }
                _ => (),
            }
        }
        main.tray(NIM_DELETE, "", false);
        WTSUnRegisterSessionNotification(main.0);
        UnregisterHotKey(main.0, 1);
        drop(app);
        wasapi::deinitialize();
        Ok(())
    }
}

#[test]
#[ignore = "registers a temporary Windows hotkey"]
fn shortcut_conflict() {
    let key = "Ctrl+Alt+Shift+F22";
    shortcut(null_mut(), key).unwrap();
    let conflict = thread::spawn(move || shortcut(null_mut(), key).is_err()).join();
    unsafe {
        UnregisterHotKey(null_mut(), 1);
    }
    assert!(conflict.unwrap());
    shortcut(null_mut(), key).unwrap();
    unsafe {
        UnregisterHotKey(null_mut(), 1);
    }
}

#[test]
fn capture_logs_rotate_and_keep_the_latest_failure() {
    let dir = std::env::temp_dir().join(format!("echo-trace-{}", id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("capture.log");
    fs::File::create(&path)
        .unwrap()
        .set_len(512 * 1024)
        .unwrap();
    let err = capture_error(&dir, anyhow::anyhow!("FFmpeg exited"), "encoder error");
    assert!(err.to_string().contains("Open log"));
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("STOP FFmpeg exited | encoder error")
    );
    fs::remove_file(dir.join("capture.previous.log")).unwrap();
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn repeated_stalls_have_a_rolling_retry_limit() {
    let mut retries = StallRetries::default();
    assert!(retries.allow(30.));
    assert!(retries.allow(60.));
    assert!(!retries.allow(90.));
    assert!(retries.allow(330.));
    assert!(!retries.allow(331.));
}

#[cfg(test)]
pub(crate) fn test_metrics(r: &Recorder) -> Result<()> {
    let v = Metrics::default().sample(Some(r), &std::env::current_dir()?);
    println!("Native test metrics: {v}");
    ensure!(
        v["vram"].as_u64().unwrap_or_default() > 0,
        "GPU counter unavailable"
    );
    Ok(())
}
