use super::screens::Screen;
use super::*;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};
use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*, Dxgi::*};
use windows_sys::Win32::{
    System::{DataExchange::*, Memory::*},
    UI::HiDpi::GetDpiForWindow,
};

type Surface = Rc<RefCell<Host>>;
thread_local! {
    static PANELS: RefCell<HashMap<usize,Weak<RefCell<Host>>>>=RefCell::new(HashMap::new());
}
const FRAME: usize = 75;
pub(super) struct Panel {
    pub window: Window,
    pub ready: bool,
    host: Option<Surface>,
}
impl Panel {
    pub fn new(window: Window) -> Self {
        Self {
            window,
            ready: false,
            host: None,
        }
    }
    pub fn open(
        &mut self,
        files: Catalog,
        tx: mpsc::Sender<(bool, Value)>,
        overlay: bool,
    ) -> Result<()> {
        if self.host.is_none() {
            let hwnd = self.window.0;
            let host = Rc::new(RefCell::new(Host::new(hwnd, files, tx, overlay)?));
            PANELS.with(|p| p.borrow_mut().insert(hwnd as usize, Rc::downgrade(&host)));
            host.borrow().emit(json!({"action":"ready"}));
            self.host = Some(host);
        }
        self.window.show();
        unsafe {
            InvalidateRect(self.window.0, null(), 0);
        }
        Ok(())
    }
    pub fn send(&self, event: &str, data: Value) {
        if let Some(h) = &self.host {
            h.borrow_mut().screen.receive(event, data);
            unsafe {
                InvalidateRect(self.window.0, null(), 0);
            }
        }
    }
    pub fn close(&mut self) {
        let h = self.window.0;
        PANELS.with(|p| p.borrow_mut().remove(&(h as usize)));
        unsafe {
            KillTimer(h, FRAME);
        }
        self.window.hide();
        self.ready = false;
        self.host = None;
    }
}

struct Graphics {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain,
    renderer: egui_directx11::Renderer,
    size: (u32, u32),
}
impl Graphics {
    fn new(h: HWND) -> Result<Self> {
        unsafe {
            let hwnd = windows::Win32::Foundation::HWND(h);
            let factory: IDXGIFactory = CreateDXGIFactory()?;
            let adapter = factory.EnumAdapters(0)?;
            let (mut device, mut context, mut chain) = (None, None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.context("D3D11 device unavailable")?;
            let context = context.context("D3D11 context unavailable")?;
            let desc = DXGI_SWAP_CHAIN_DESC {
                BufferDesc: DXGI_MODE_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ..Default::default()
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                OutputWindow: hwnd,
                Windowed: true.into(),
                SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                ..Default::default()
            };
            factory.CreateSwapChain(&device, &desc, &mut chain).ok()?;
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            let renderer = egui_directx11::Renderer::new(&device)?;
            Ok(Self {
                renderer,
                device,
                context,
                chain: chain.context("Cannot create window surface")?,
                size: (0, 0),
            })
        }
    }
    fn paint(
        &mut self,
        size: (u32, u32),
        ctx: &egui::Context,
        out: egui::FullOutput,
        scale: f32,
    ) -> Result<()> {
        unsafe {
            if self.size != size {
                self.context.ClearState();
                self.chain.ResizeBuffers(
                    2,
                    size.0,
                    size.1,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
                self.size = size;
            }
            let back: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut view = None;
            self.device
                .CreateRenderTargetView(&back, None, Some(&mut view))?;
            let target = view.context("Missing UI render target")?;
            self.context
                .ClearRenderTargetView(&target, &[0.063, 0.067, 0.078, 1.0]);
            let (output, _, _) = egui_directx11::split_output(out);
            self.renderer
                .render(&self.context, &target, ctx, output, scale)?;
            #[cfg(all(test, feature = "native-ui-tests"))]
            if let Some(name) = SNAPSHOT.with(|slot| slot.take()) {
                self.snapshot(&back, &name)?;
            }
            self.chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}
struct Host {
    hwnd: HWND,
    graphics: Graphics,
    ctx: egui::Context,
    input: RawInput,
    screen: Screen,
    tx: mpsc::Sender<(bool, Value)>,
    overlay: bool,
    scale: f32,
    high: Option<u16>,
}
impl Host {
    fn new(
        hwnd: HWND,
        files: Catalog,
        tx: mpsc::Sender<(bool, Value)>,
        overlay: bool,
    ) -> Result<Self> {
        let ctx = egui::Context::default();
        screens::style(&ctx);
        Ok(Self {
            hwnd,
            graphics: Graphics::new(hwnd)?,
            ctx,
            input: RawInput::default(),
            screen: Screen::new(files, overlay),
            tx,
            overlay,
            scale: 1.,
            high: None,
        })
    }
    fn emit(&self, v: Value) {
        if self.tx.send((self.overlay, v)).is_ok() {
            unsafe {
                PostMessageW(self.hwnd, ACTION, 99, 0);
            }
        }
    }
    fn draw(&mut self) -> Result<()> {
        let h = self.hwnd;
        let mut r = RECT::default();
        unsafe {
            KillTimer(h, FRAME);
            GetClientRect(h, &mut r);
        }
        if r.right <= 0 || r.bottom <= 0 || unsafe { IsIconic(h) != 0 } {
            return Ok(());
        }
        self.scale = unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.;
        let input = &mut self.input;
        input.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(r.right as f32, r.bottom as f32) / self.scale,
        ));
        if let Some(info) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            info.native_pixels_per_point = Some(self.scale);
        }
        input.time = Some(audio::clock());
        input.focused = unsafe { GetForegroundWindow() == h };
        input.modifiers = modifiers();
        let out = self.ctx.run(input.take(), |ctx| self.screen.draw(ctx));
        for v in std::mem::take(&mut self.screen.actions) {
            self.emit(v);
        }
        let cursor = match out.platform_output.cursor_icon {
            egui::CursorIcon::PointingHand => IDC_HAND,
            egui::CursorIcon::Text => IDC_IBEAM,
            egui::CursorIcon::ResizeHorizontal => IDC_SIZEWE,
            _ => IDC_ARROW,
        };
        unsafe {
            let mut point = POINT::default();
            if GetCursorPos(&mut point) != 0 && WindowFromPoint(point) == h {
                ScreenToClient(h, &mut point);
                if PtInRect(&r, point) != 0 {
                    SetCursor(LoadCursorW(null_mut(), cursor));
                }
            }
        }
        for cmd in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = cmd {
                clipboard(h, Some(t));
            }
        }
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
            let delay = v.repaint_delay.as_millis();
            if delay < 60000 {
                unsafe {
                    SetTimer(h, FRAME, delay.max(15) as u32, None);
                }
            }
        }
        self.graphics.paint(
            (r.right as u32, r.bottom as u32),
            &self.ctx,
            out,
            self.scale,
        )
    }
}
fn modifiers() -> Modifiers {
    let down = |k: u16| unsafe { GetKeyState(k as i32) < 0 };
    Modifiers {
        ctrl: down(VK_CONTROL),
        command: down(VK_CONTROL),
        alt: down(VK_MENU),
        shift: down(VK_SHIFT),
        mac_cmd: false,
    }
}
fn clipboard(h: HWND, write: Option<&str>) -> Option<String> {
    unsafe {
        if OpenClipboard(h) == 0 {
            return None;
        }
        let mut result = None;
        if let Some(text) = write {
            let words = wide(text);
            let mem = GlobalAlloc(GMEM_MOVEABLE, words.len() * 2);
            if !mem.is_null() {
                let p = GlobalLock(mem);
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(words.as_ptr(), p.cast(), words.len());
                    GlobalUnlock(mem);
                    EmptyClipboard();
                }
                if p.is_null() || SetClipboardData(13, mem).is_null() {
                    GlobalFree(mem);
                }
            }
        } else {
            let mem = GetClipboardData(13);
            if !mem.is_null() {
                let p = GlobalLock(mem);
                if !p.is_null() {
                    let words = std::slice::from_raw_parts(p.cast::<u16>(), GlobalSize(mem) / 2);
                    result = Some(String::from_utf16_lossy(
                        words.split(|x| *x == 0).next().unwrap_or_default(),
                    ));
                    GlobalUnlock(mem);
                }
            }
        }
        CloseClipboard();
        result
    }
}
fn egui_key(k: u16) -> Option<Key> {
    Some(match k {
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        VK_SPACE => Key::Space,
        VK_ESCAPE => Key::Escape,
        VK_DELETE => Key::Delete,
        VK_BACK => Key::Backspace,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_LEFT => Key::ArrowLeft,
        VK_RIGHT => Key::ArrowRight,
        VK_UP => Key::ArrowUp,
        VK_DOWN => Key::ArrowDown,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        48..=57 | 65..=90 => return Key::from_name(&(k as u8 as char).to_string()),
        _ => return None,
    })
}
pub(super) fn event(h: HWND, msg: u32, w: usize, l: isize) -> bool {
    let Some(host) = PANELS.with(|p| p.borrow().get(&(h as usize)).and_then(Weak::upgrade)) else {
        return false;
    };
    let Ok(mut host) = host.try_borrow_mut() else {
        return false;
    };
    let mods = modifiers();
    let pos = egui::pos2(
        l as i16 as f32 / host.scale,
        (l >> 16) as i16 as f32 / host.scale,
    );
    unsafe {
        match msg {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                BeginPaint(h, &mut paint);
                if let Err(e) = host.draw() {
                    host.emit(json!({"action":"renderError","reason":e.to_string()}));
                }
                EndPaint(h, &paint);
                return true;
            }
            WM_TIMER if w == FRAME => {
                KillTimer(h, FRAME);
            }
            WM_SIZE | WM_SHOWWINDOW => {}
            WM_MOUSEMOVE => host.input.events.push(Event::PointerMoved(pos)),
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let pressed = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN);
                if pressed {
                    SetFocus(h);
                    SetCapture(h);
                } else {
                    ReleaseCapture();
                }
                let button = if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONUP) {
                    PointerButton::Primary
                } else {
                    PointerButton::Secondary
                };
                host.input.events.push(Event::PointerMoved(pos));
                host.input.events.push(Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: mods,
                });
            }
            WM_MOUSEWHEEL => host.input.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., (w >> 16) as i16 as f32 * 0.45),
                modifiers: mods,
            }),
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                let k = w as u16;
                if k == VK_F4 && mods.alt {
                    return false;
                }
                if pressed && host.screen.binding {
                    host.screen.bind(k, mods);
                } else if let Some(key) = egui_key(k) {
                    if mods.ctrl && pressed && matches!(key, Key::C | Key::V | Key::X) {
                        let event = match key {
                            Key::C => Event::Copy,
                            Key::X => Event::Cut,
                            _ => Event::Paste(clipboard(h, None).unwrap_or_default()),
                        };
                        host.input.events.push(event);
                    } else {
                        host.input.events.push(Event::Key {
                            key,
                            physical_key: Some(key),
                            pressed,
                            repeat: l & (1 << 30) != 0,
                            modifiers: mods,
                        });
                    }
                }
            }
            WM_KILLFOCUS => {
                host.screen.stop_binding();
                host.input.events.push(Event::PointerGone);
            }
            WM_CHAR if !mods.ctrl && w >= 32 && w != 127 => {
                let unit = w as u16;
                if (0xd800..=0xdbff).contains(&unit) {
                    host.high = Some(unit);
                } else {
                    let text = String::from_utf16_lossy(
                        &host
                            .high
                            .take()
                            .into_iter()
                            .chain([unit])
                            .collect::<Vec<_>>(),
                    );
                    host.input.events.push(Event::Text(text));
                }
            }
            _ => return false,
        }
        InvalidateRect(h, null(), 0);
    }
    false
}

#[cfg(all(test, feature = "native-ui-tests"))]
thread_local! {static SNAPSHOT:std::cell::Cell<Option<String>>=const{std::cell::Cell::new(None)};}
#[cfg(all(test, feature = "native-ui-tests"))]
impl Graphics {
    fn snapshot(&self, texture: &ID3D11Texture2D, name: &str) -> Result<()> {
        use std::{io::Write, process::Stdio};
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut copy))?;
            let copy = copy.context("No staging texture")?;
            self.context.CopyResource(&copy, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let mut bytes = Vec::new();
            for y in 0..desc.Height {
                bytes.extend_from_slice(std::slice::from_raw_parts(
                    mapped
                        .pData
                        .cast::<u8>()
                        .add((y * mapped.RowPitch) as usize),
                    desc.Width as usize * 4,
                ));
            }
            self.context.Unmap(&copy, 0);
            ensure!(
                bytes.as_chunks::<4>().0.iter().any(|p| p[0] > 180),
                "Empty frame"
            );
            let mut ff = tool("ffmpeg")?
                .args([
                    "-y",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgba",
                    "-s",
                    &format!("{}x{}", desc.Width, desc.Height),
                    "-i",
                    "pipe:0",
                    "-frames:v",
                    "1",
                    &format!("target/native-{name}.png"),
                ])
                .stdin(Stdio::piped())
                .spawn()?;
            ff.stdin.take().context("missing pipe")?.write_all(&bytes)?;
            ensure!(ff.wait()?.success(), "Failed to save test frame");
        }
        Ok(())
    }
}
#[cfg(all(test, feature = "native-ui-tests"))]
#[test]
#[ignore = "uses Direct3D and bundled FFmpeg with generated content only"]
fn native_screens() -> Result<()> {
    unsafe {
        wasapi::initialize_sta().ok()?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: windows_sys::w!("ProjectEchoWindow"),
            ..Default::default()
        };
        ensure!(RegisterClassW(&class) != 0, "Cannot register test window");
        let sample = std::env::current_dir()?.join("target/test-preview.mp4");
        ensure!(
            tool("ffmpeg")?
                .args([
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=1280x720:r=30:duration=2",
                    "-c:v",
                    "libx264"
                ])
                .arg(&sample)
                .status()?
                .success(),
            "Test media"
        );
        let mut settings = Settings {
            monitor: "Monitor".into(),
            ..Default::default()
        };
        settings.sources.push(Source::Mic("Test microphone".into()));
        settings.gain.push(85);
        let files = std::sync::Arc::new(std::sync::Mutex::new(vec![sample.clone()]));
        let (tx, rx) = mpsc::channel();
        for overlay in [false, true] {
            let w = if overlay {
                Window::new("Save replay", 536, 378)?
            } else {
                Window::new("QA", MAIN_SIZE.0, MAIN_SIZE.1)?
            };
            let mut host = Host::new(w.0, files.clone(), tx.clone(), overlay)?;
            host.screen.receive("config",json!({"config":settings,"monitors":[{"key":"Monitor","label":"Display"}],"inputs":["Test microphone"],"outputs":["Default output"]}));
            host.screen.receive("status",json!({"game":"Desktop","state":"Recording","encoder":"Native NVENC","live":3,"seconds":197,"metrics":{"vram":154000000,"sharedGpu":44500000,"repeats":111,"resident":58000000,"memory":153000000,"cpu":1.2,"systemCpu":23.1,"private":290000000,"free":120000000000u64,"replay":611000000,"ramUsed":12200000000u64,"ramTotal":25600000000u64,"commitUsed":16000000000u64,"commitLimit":31000000000u64}}));
            host.screen.receive("clips",json!([{"game":"Desktop","key":0,"date":1,"bytes":1234567,"clip":{"title":"Test capture","length":2.0,"fps":30,"from":0.0,"to":2.0,"sources":settings.sources,"gain":settings.gain,"apps":false}}]));
            if overlay {
                host.screen.receive(
                    "picker",
                    json!({"game":"Desktop","seconds":197,"config":settings}),
                );
            }
            for page in if overlay {
                vec!["picker"]
            } else {
                vec![
                    "overview",
                    "library",
                    "mixer",
                    "settings",
                    "Audio",
                    "Games",
                    "Recording",
                    "editor",
                    "fullscreen",
                    "compact",
                ]
            } {
                if page == "compact" {
                    SetWindowPos(
                        w.0,
                        null_mut(),
                        0,
                        0,
                        700,
                        600,
                        SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                if matches!(page, "editor" | "fullscreen") {
                    host.screen.test_editor(page == "fullscreen");
                } else if matches!(page, "Audio" | "Games" | "Recording") {
                    host.screen.test_category(page);
                } else if !overlay {
                    host.screen.receive(
                        "page",
                        json!(if page == "compact" { "overview" } else { page }),
                    );
                }
                for _ in 0..8 {
                    host.draw()?;
                    thread::sleep(std::time::Duration::from_millis(55));
                }
                if page == "fullscreen" {
                    assert_eq!(host.screen.test_frame(), [1280, 720]);
                }
                if page == "editor" {
                    assert_eq!(host.screen.test_frame(), [960, 540]);
                }
                SNAPSHOT.with(|slot| slot.set(Some(page.to_owned())));
                host.draw()?;
            }
            if overlay {
                host.input.events.push(Event::Key {
                    key: Key::Enter,
                    physical_key: Some(Key::Enter),
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                });
                host.draw()?;
                let (picker, msg) = rx.try_recv()?;
                assert!(picker);
                assert_eq!(msg["action"], "save");
                assert_eq!(msg["seconds"], 30);
            } else {
                let (_, exit) = rx.try_recv()?;
                assert_eq!(exit, json!({"action":"fullscreen","active":false}));
                host.screen.receive("page", json!("settings"));
                host.draw()?;
                host.screen.binding = true;
                host.screen.bind(0x77, Modifiers::default());
                assert!(!host.screen.binding);
                host.draw()?;
                let (_, msg) = rx.try_recv()?;
                assert_eq!(msg["action"], "binding");
            }
            drop(host);
            DestroyWindow(w.0);
        }
        wasapi::deinitialize();
        fs::remove_file(sample)?;
    }
    Ok(())
}
