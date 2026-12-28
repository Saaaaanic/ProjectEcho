use super::{
    Catalog, Clip, Settings, Source, Value, audio, json, parse_shortcut,
    player::{Covers, Player},
};
use egui::*;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, Instant},
};

const BG: Color32 = Color32::from_rgb(16, 17, 20);
const PANEL: Color32 = Color32::from_rgb(25, 26, 32);
const LINE: Color32 = Color32::from_rgb(48, 49, 58);
const V: Color32 = Color32::from_rgb(167, 139, 250);
const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const TEXT: Color32 = Color32::from_rgb(244, 244, 245);
const DIM: Color32 = Color32::from_rgb(164, 165, 180);
const SELECT: Color32 = Color32::from_rgb(46, 39, 66);
const RED: Color32 = Color32::from_rgb(255, 154, 161);

pub fn style(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
        .join("Fonts");
    for (name, file, family) in [
        ("Segoe", "segoeui.ttf", FontFamily::Proportional),
        ("Bold", "seguisb.ttf", FontFamily::Name("bold".into())),
        ("Icons", "segmdl2.ttf", FontFamily::Name("icons".into())),
    ] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts
                .font_data
                .insert(name.into(), FontData::from_owned(bytes).into());
            let mut list = fonts.families[&FontFamily::Proportional].clone();
            list.insert(0, name.into());
            fonts.families.insert(family, list);
        } else {
            fonts
                .families
                .insert(family, fonts.families[&FontFamily::Proportional].clone());
        }
    }
    ctx.set_fonts(fonts);
    ctx.style_mut(|s| {
        s.visuals = Visuals::dark();
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = PANEL;
        s.visuals.extreme_bg_color = BG;
        s.visuals.selection.bg_fill = SELECT;
        s.visuals.selection.stroke = Stroke::new(1.5_f32, V);
        s.visuals.hyperlink_color = V;
        for (i, w) in [
            &mut s.visuals.widgets.noninteractive,
            &mut s.visuals.widgets.inactive,
            &mut s.visuals.widgets.hovered,
            &mut s.visuals.widgets.active,
            &mut s.visuals.widgets.open,
        ]
        .into_iter()
        .enumerate()
        {
            w.corner_radius = CornerRadius::same(6);
            w.bg_fill = if i < 2 { LINE } else { SELECT };
            w.weak_bg_fill = if i < 2 {
                Color32::from_rgb(34, 35, 43)
            } else {
                Color32::from_rgb(54, 50, 73)
            };
            w.bg_stroke = Stroke::new(1_f32, if i < 2 { LINE } else { V });
            w.fg_stroke = Stroke::new(1.4_f32, TEXT);
            w.expansion = 0.;
        }
        s.spacing.item_spacing = vec2(10., 10.);
        s.spacing.button_padding = vec2(12., 7.);
        s.spacing.interact_size.y = 32.;
        s.spacing.combo_width = 168.;
        s.spacing.slider_width = 175.;
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(14.));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
    });
}
fn text_field(value: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(value)
        .font(FontId::proportional(15.))
        .margin(Margin::symmetric(12, 9))
        .min_size(vec2(80., 38.))
}
fn check<'a>(checked: &'a mut bool, label: &'a str) -> impl Widget + 'a {
    move |ui: &mut Ui| {
        ui.scope(|ui| {
            let spacing = ui.spacing_mut();
            spacing.icon_width = 22.;
            spacing.icon_width_inner = 13.;
            spacing.icon_spacing = 10.;
            spacing.interact_size.y = 38.;
            let widgets = &mut ui.visuals_mut().widgets;
            for w in [
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
            ] {
                w.corner_radius = 4.into();
                w.bg_fill = if *checked { V } else { BG };
                w.bg_stroke = Stroke::new(1.5_f32, if *checked { V } else { DIM });
                w.fg_stroke = Stroke::new(2.4_f32, if *checked { BG } else { TEXT });
            }
            ui.checkbox(checked, RichText::new(label).color(TEXT).size(15.))
        })
        .inner
    }
}
fn bold(t: impl Into<String>, size: f32) -> RichText {
    RichText::new(t)
        .font(FontId::new(size, FontFamily::Name("bold".into())))
        .color(TEXT)
}
fn glyph(c: char, size: f32, color: Color32) -> RichText {
    RichText::new(c)
        .font(FontId::new(size, FontFamily::Name("icons".into())))
        .color(color)
}
fn dim(t: impl Into<String>) -> RichText {
    RichText::new(t).size(13.).color(DIM)
}
fn primary(label: &str) -> Button<'_> {
    Button::new(bold(label, 14.).color(BG))
        .fill(V)
        .stroke(Stroke::NONE)
}
fn card() -> Frame {
    Frame::new()
        .fill(PANEL)
        .corner_radius(11)
        .stroke((1., LINE))
        .inner_margin(16)
}
fn right(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), add);
}
fn time(s: f64) -> String {
    let s = s.max(0.).round() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}
fn size(bytes: f64) -> String {
    if bytes >= 1073741824. {
        format!("{:.1} GiB", bytes / 1073741824.)
    } else {
        format!("{:.0} MiB", bytes / 1048576.)
    }
}
fn bar(ui: &mut Ui, v: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.), Sense::hover());
    ui.painter().rect_filled(r, 3., LINE);
    ui.painter().rect_filled(
        Rect::from_min_size(r.min, vec2(r.width() * v.clamp(0., 1.), 5.)),
        3.,
        V,
    );
}
fn combo(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    current: &mut String,
    choices: &[String],
    width: f32,
) {
    ComboBox::from_id_salt(id)
        .width(width)
        .truncate()
        .selected_text(&*current)
        .show_ui(ui, |ui| {
            for s in choices {
                ui.selectable_value(current, s.clone(), s);
            }
        });
}
#[derive(Clone, serde::Deserialize)]
struct Entry {
    key: usize,
    game: String,
    date: u64,
    bytes: u64,
    clip: Clip,
    #[serde(skip)]
    path: PathBuf,
}
impl Entry {
    fn title(&self) -> String {
        if !self.clip.title.trim().is_empty() {
            return self.clip.title.clone();
        }
        let s = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let name = s.strip_prefix("Echo-").unwrap_or(&s);
        if name.is_ascii() && name.len() >= 19 {
            format!(
                "{}  ·  {} {}",
                self.game,
                &name[..10],
                name[11..19].replace('-', ":")
            )
        } else {
            name.to_string()
        }
    }
}
#[derive(Default)]
struct Library {
    list: Vec<Entry>,
    query: String,
    game: String,
    order: String,
    selected: BTreeSet<usize>,
    confirm: bool,
    covers: Covers,
}
#[derive(Default)]
struct Editor {
    entry: Option<Entry>,
    player: Player,
    strip: super::player::Filmstrip,
    seek_to: Option<f64>,
}
#[derive(Default)]
struct Devices {
    monitors: Vec<(String, String)>,
    outputs: Vec<String>,
    inputs: Vec<String>,
    apps: Vec<String>,
    mic: String,
    app: String,
}
pub(super) struct Screen {
    files: Catalog,
    pub actions: Vec<Value>,
    overlay: bool,
    page: String,
    category: String,
    config: Settings,
    draft: Settings,
    devices: Devices,
    status: Value,
    library: Library,
    editor: Editor,
    progress: Option<u64>,
    notice: Option<(Instant, String)>,
    duration: u64,
    save_all: bool,
    available: u64,
    game: String,
    pub binding: bool,
    histories: [std::collections::VecDeque<f32>; 6],
    levels: Vec<u32>,
}
impl Screen {
    pub fn new(files: Catalog, overlay: bool) -> Self {
        Self {
            files,
            actions: vec![],
            overlay,
            page: "overview".into(),
            category: "General".into(),
            config: Settings::default(),
            draft: Settings::default(),
            devices: Devices::default(),
            status: Value::Null,
            library: Library::default(),
            editor: Editor::default(),
            progress: None,
            notice: None,
            duration: 30,
            save_all: false,
            available: 0,
            game: String::new(),
            binding: false,
            histories: Default::default(),
            levels: vec![],
        }
    }
    fn send(&mut self, action: &str) {
        self.actions.push(json!({"action":action}));
    }
    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((Instant::now(), text.into()));
    }
    fn reset(&mut self) {
        self.draft = self.config.clone();
        if self.draft.monitor.is_empty()
            && let Some((key, _)) = self.devices.monitors.first()
        {
            self.draft.monitor = key.clone();
        }
        self.draft.gain.resize(self.draft.sources.len(), 100);
        self.levels.clear();
    }
    fn go(&mut self, page: &str) {
        self.stop_binding();
        if self.editor.player.fullscreen {
            self.actions
                .push(json!({"action":"fullscreen","active":false}));
        }
        self.editor = Editor::default();
        self.page = page.to_owned();
        self.reset();
        self.category = if self.config.monitor.is_empty() {
            "Recording"
        } else {
            "General"
        }
        .into();
        self.library.selected.clear();
        self.library.confirm = false;
    }
    pub fn receive(&mut self, event: &str, data: Value) {
        match event {
            "page" => self.go(data.as_str().unwrap_or("overview")),
            "config" => {
                let Ok(c) = serde_json::from_value::<Settings>(data["config"].clone()) else {
                    return;
                };
                self.config = c;
                self.devices.monitors = data["monitors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| Some((m["key"].as_str()?.into(), m["label"].as_str()?.into())))
                    .collect();
                self.devices.inputs =
                    serde_json::from_value(data["inputs"].clone()).unwrap_or_default();
                self.devices.outputs =
                    serde_json::from_value(data["outputs"].clone()).unwrap_or_default();
                self.devices.mic = self.devices.inputs.first().cloned().unwrap_or_default();
                if self.config.monitor.is_empty() {
                    self.page = "settings".into();
                    self.category = "Recording".into();
                }
                self.reset();
            }
            "status" => {
                for (i, k) in ["cpu", "memory", "vram", "ramUsed", "commitUsed", "free"]
                    .iter()
                    .enumerate()
                {
                    if let Some(n) = data["metrics"][*k].as_f64() {
                        let h = &mut self.histories[i];
                        h.push_back(n as f32);
                        if h.len() > 32 {
                            h.pop_front();
                        }
                    }
                }
                self.status = data;
            }
            "clips" => {
                if let Ok(mut list) = serde_json::from_value::<Vec<Entry>>(data)
                    && let Ok(files) = self.files.lock()
                {
                    list.retain_mut(|e| {
                        if let Some(path) = files.get(e.key) {
                            e.path = path.clone();
                            true
                        } else {
                            false
                        }
                    });
                    list.sort_by_key(|e| std::cmp::Reverse(e.date));
                    self.library
                        .selected
                        .retain(|k| list.iter().any(|e| e.key == *k));
                    if !list.iter().any(|e| e.game == self.library.game) {
                        self.library.game.clear();
                    }
                    self.library.list = list;
                }
            }
            "folder" => {
                if let (Some(s), Some(p)) = (data.as_str(), self.draft.roots.last_mut()) {
                    *p = s.into();
                }
            }
            "cacheFolder" => self.draft.cache_folder = data.as_str().map(Into::into),
            "notice" => self.notify(data.as_str().unwrap_or_default()),
            "progress" => self.progress = data.as_u64(),
            "boundKey" => {
                self.draft.key = data.as_str().unwrap_or_default().into();
                self.stop_binding();
            }
            "available" => {
                self.available = data.as_u64().unwrap_or_default();
                if !self.save_all && self.duration > self.available {
                    self.notify("The last segment filled the cache. Check the shorter duration before saving.");
                }
                if self.save_all || self.duration > self.available {
                    self.duration = self.available;
                }
            }
            "picker" => {
                self.save_all = false;
                self.available = data["seconds"].as_u64().unwrap_or(0);
                self.duration = self.available.min(30);
                self.game = data["game"].as_str().unwrap_or("Desktop").into();
                if let Ok(c) = serde_json::from_value(data["config"].clone()) {
                    self.config = c;
                }
            }
            _ => {}
        }
    }
    pub fn stop_binding(&mut self) {
        if self.binding {
            self.binding = false;
            self.actions
                .push(json!({"action":"binding","active":false}));
        }
    }
    pub fn bind(&mut self, k: u16, m: Modifiers) {
        let key = match k {
            27 => return self.stop_binding(),
            16..=18 => return,
            48..=57 | 65..=90 => (k as u8 as char).to_string(),
            112..=135 => format!("F{}", k - 111),
            96..=105 => format!("Numpad{}", k - 96),
            32 => "Space".into(),
            _ => return self.notify("Use a function key or a modified letter or digit"),
        };
        let key = format!(
            "{}{}{}{}",
            if m.ctrl { "Ctrl+" } else { "" },
            if m.shift { "Shift+" } else { "" },
            if m.alt { "Alt+" } else { "" },
            key
        );
        if let Err(e) = parse_shortcut(&key) {
            self.notify(e.to_string());
            return;
        }
        self.draft.key = key;
        self.stop_binding();
    }
    pub fn draw(&mut self, ctx: &Context) {
        if self.overlay {
            CentralPanel::default()
                .frame(Frame::new().fill(BG).inner_margin(20))
                .show(ctx, |ui| self.picker(ui));
        } else if self.editor.player.fullscreen {
            CentralPanel::default()
                .frame(Frame::new().fill(Color32::BLACK).inner_margin(8))
                .show(ctx, |ui| self.editor(ui));
        } else {
            let compact = ctx.screen_rect().width() < 930.;
            SidePanel::left("sidebar")
                .exact_width(if compact { 70. } else { 198. })
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(21, 22, 27))
                        .inner_margin(12)
                        .stroke((1., LINE)),
                )
                .show(ctx, |ui| {
                    ui.add_space(12.);
                    ui.horizontal(|ui| {
                        ui.add_space(5.);
                        let (r, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
                        for (i, h) in [11., 24., 18., 9.].iter().enumerate() {
                            ui.painter().rect_filled(
                                Rect::from_center_size(
                                    r.center() + vec2(i as f32 * 6. - 9., 0.),
                                    vec2(4., *h),
                                ),
                                3.,
                                V,
                            );
                        }
                        if !compact {
                            ui.label(bold("ProjectEcho", 19.));
                        }
                    });
                    ui.add_space(22.);
                    for (id, name, c) in [
                        ("overview", "Overview", '\u{e80f}'),
                        ("library", "Clip library", '\u{e8b7}'),
                        ("mixer", "Audio mixer", '\u{e995}'),
                        ("settings", "Settings", '\u{e713}'),
                    ] {
                        let active = self.page == id || (id == "library" && self.page == "editor");
                        let (r, response) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::click());
                        if active || response.hovered() {
                            ui.painter()
                                .rect_filled(r, 7., if active { SELECT } else { LINE });
                        }
                        let color = if active { V } else { DIM };
                        ui.painter().text(
                            r.left_center() + vec2(21., 0.),
                            Align2::CENTER_CENTER,
                            c,
                            FontId::new(16., FontFamily::Name("icons".into())),
                            color,
                        );
                        if !compact {
                            ui.painter().text(
                                r.left_center() + vec2(42., 0.),
                                Align2::LEFT_CENTER,
                                name,
                                FontId::proportional(15.),
                                if active { TEXT } else { DIM },
                            );
                        }
                        if response.on_hover_text(name).clicked() {
                            self.go(id);
                        }
                    }
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        if !compact {
                            ui.label(dim(concat!("ProjectEcho   v", env!("CARGO_PKG_VERSION"))));
                        }
                        for (id, name, c) in [
                            ("hide", "Hide to tray", '\u{e921}'),
                            ("folder", "Clips folder", '\u{e8da}'),
                        ] {
                            if ui
                                .add(
                                    Button::new(if compact {
                                        glyph(c, 16., DIM)
                                    } else {
                                        dim(name)
                                    })
                                    .frame(false),
                                )
                                .on_hover_text(name)
                                .clicked()
                            {
                                self.send(id);
                            }
                        }
                        ui.separator();
                    });
                });
            CentralPanel::default()
                .frame(
                    Frame::new()
                        .fill(BG)
                        .inner_margin(if compact { 16 } else { 28 }),
                )
                .show(ctx, |ui| {
                    ScrollArea::vertical()
                        .id_salt(&self.page)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            match self.page.as_str() {
                                "library" => self.library(ui),
                                "editor" => self.editor(ui),
                                "settings" => self.settings(ui),
                                "mixer" => self.mixer(ui),
                                _ => self.overview(ui),
                            }
                        });
                });
        }
        if let Some((at, msg)) = &self.notice
            && at.elapsed() < Duration::from_secs(5)
        {
            Area::new("notice".into())
                .anchor(Align2::CENTER_BOTTOM, vec2(0., -16.))
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    card().stroke((1., V)).show(ui, |ui| {
                        ui.set_max_width(430.);
                        ui.label(msg);
                    });
                });
            ctx.request_repaint_after(Duration::from_secs(5).saturating_sub(at.elapsed()));
        }
    }

    fn picker(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(glyph('\u{e8c6}', 18., V));
            ui.label(bold("Save replay", 21.));
            right(ui, |ui| {
                ui.label(dim(&self.game));
            });
        });
        ui.separator();
        let max = self.available;
        if max == 0 {
            ui.label("Waiting for footage…");
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.send("cancel");
            }
            return;
        }
        let mut save = false;
        ui.vertical_centered(|ui| {
            ui.label(dim(format!(
                "{} available at the shortcut",
                time(max as f64)
            )));
            ui.label(bold(time(self.duration as f64), 33.).color(V));
        });
        ui.spacing_mut().slider_width = (ui.available_width() - 100.).max(60.);
        if ui
            .add(Slider::new(&mut self.duration, 1..=max).suffix(" s"))
            .changed()
        {
            self.save_all = false;
        }
        ui.horizontal(|ui| {
            for (n, label) in [
                (15, "15s"),
                (30, "30s"),
                (60, "1m"),
                (120, "2m"),
                (300, "5m"),
                (max, "All"),
            ] {
                if label == "All" && [15, 30, 60, 120, 300].contains(&max) {
                    continue;
                }
                if ui
                    .add_enabled(n <= max, Button::new(label).selected(self.duration == n))
                    .clicked()
                {
                    self.duration = n;
                    self.save_all = label == "All";
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(dim(format!(
                "{}p  ·  {} FPS",
                self.config.height, self.config.fps
            )));
            right(ui, |ui| {
                ui.label(dim(format!(
                    "≈ {} MB video",
                    self.duration * self.config.rate as u64 / 8
                )));
            });
        });
        save |= ui
            .add_sized([ui.available_width(), 40.], primary("Save clip"))
            .clicked();
        ui.vertical_centered(|ui| {
            ui.label(dim("Enter to save    ·    Esc to dismiss"));
        });
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            self.send("cancel");
        } else if save || ui.input(|i| i.key_pressed(Key::Enter)) {
            self.actions
                .push(json!({"action":"save","seconds":self.duration,"all":self.save_all}));
        }
    }
    fn overview(&mut self, ui: &mut Ui) {
        let s = &self.status;
        let state = s["state"].as_str().unwrap_or("Starting");
        let game = s["game"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Desktop");
        let n = s["seconds"].as_u64().unwrap_or_default();
        let max = self.config.minutes as u64 * 60;
        ui.horizontal(|ui| {
            ui.label(bold("Overview", 27.));
            right(ui, |ui| {
                let color = if state == "Recording" { GREEN } else { DIM };
                Frame::new()
                    .fill(color.gamma_multiply(0.13))
                    .inner_margin(Margin::symmetric(12, 7))
                    .corner_radius(7)
                    .show(ui, |ui| {
                        ui.colored_label(color, format!("●  {state}"));
                    });
            });
        });
        ui.add_space(6.);
        let mut cmd = "";
        card().inner_margin(21).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(dim("CURRENT SESSION"));
            ui.horizontal(|ui| {
                Frame::new()
                    .fill(SELECT)
                    .corner_radius(10)
                    .inner_margin(13)
                    .show(ui, |ui| {
                        ui.label(glyph(
                            if game == "Desktop" {
                                '\u{e7f4}'
                            } else {
                                '\u{e7fc}'
                            },
                            25.,
                            V,
                        ));
                    });
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 180.).max(130.));
                    ui.spacing_mut().item_spacing.y = 3.;
                    ui.add(Label::new(bold(game, 22.)).truncate());
                    ui.label(dim(format!(
                        "{}p  ·  {} FPS  ·  {}",
                        self.config.height,
                        self.config.fps,
                        s["encoder"].as_str().unwrap_or("Hardware")
                    )));
                });
                right(ui, |ui| {
                    if self.config.monitor.is_empty() {
                        if ui.add(primary("Set up recording")).clicked() {
                            cmd = "settings"
                        }
                    } else {
                        if ui
                            .add_enabled(
                                n > 0 && self.progress.is_none(),
                                primary("  Save replay  "),
                            )
                            .clicked()
                        {
                            cmd = "pick"
                        }
                        let paused = state == "Paused";
                        if ui
                            .button(glyph(
                                if paused { '\u{e768}' } else { '\u{e769}' },
                                15.,
                                TEXT,
                            ))
                            .on_hover_text(if paused { "Resume" } else { "Pause" })
                            .clicked()
                        {
                            cmd = "pause"
                        }
                    }
                });
            });
            ui.add_space(5.);
            ui.horizontal(|ui| {
                ui.label(dim("Replay buffer"));
                right(ui, |ui| {
                    ui.label(bold(
                        format!("{}  /  {}", time(n as f64), time(max as f64)),
                        13.,
                    ));
                });
            });
            bar(ui, n as f32 / max.max(1) as f32);
            ui.horizontal(|ui| {
                ui.label(glyph('\u{e995}', 14., DIM));
                let live = s["live"].as_u64().unwrap_or_default().count_ones();
                ui.label(dim(format!(
                    "{live}/{} audio sources",
                    self.config.sources.len()
                )));
                right(ui, |ui| {
                    for key in self.config.key.split('+').rev() {
                        ui.label(
                            RichText::new(key)
                                .small()
                                .background_color(LINE)
                                .color(TEXT),
                        );
                    }
                    ui.label(dim("Save replay"));
                });
            });
        });
        let m = &s["metrics"];
        let cols = if ui.available_width() < 650. { 2 } else { 3 };
        let items = [
            ("Recorder CPU", "cpu", '\u{e9d9}'),
            ("Recorder RAM", "memory", '\u{e950}'),
            ("Recorder VRAM", "vram", '\u{e81e}'),
            ("System RAM", "ramUsed", '\u{e950}'),
            ("System virtual memory", "commitUsed", '\u{e81e}'),
            ("Cache drive free", "free", '\u{eda2}'),
        ];
        for row in 0..6 / cols {
            ui.columns(cols, |columns| {
                for (j, col) in columns.iter_mut().enumerate() {
                    let i = row * cols + j;
                    let (label, key, icon) = items[i];
                    let number = m[key].as_f64();
                    let limit = match i {
                        3 => m["ramTotal"].as_f64(),
                        4 => m["commitLimit"].as_f64(),
                        _ => None,
                    };
                    let fmt = |v: Option<f64>, pct: bool| {
                        v.map(|n| if pct { format!("{n:.1}%") } else { size(n) })
                            .unwrap_or_else(|| "—".into())
                    };
                    let detail = match i {
                        0 => format!("System {}", fmt(m["systemCpu"].as_f64(), true)),
                        1 => format!(
                            "Private RAM {}  ·  Commit {}",
                            fmt(m["resident"].as_f64(), false),
                            fmt(m["private"].as_f64(), false)
                        ),
                        2 => format!(
                            "Shared GPU {}{}",
                            fmt(m["sharedGpu"].as_f64(), false),
                            m["repeats"]
                                .as_u64()
                                .map(|n| format!("  ·  {n} repeats"))
                                .unwrap_or_default()
                        ),
                        3 | 4 => match (number, limit) {
                            (Some(v), Some(l)) if l > 0. => {
                                format!("of {}  ·  {:.1}%", size(l), v / l * 100.)
                            }
                            _ => "—".into(),
                        },
                        _ => format!("Replay ≈ {}", fmt(m["replay"].as_f64(), false)),
                    };
                    card().inner_margin(14).show(col, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.horizontal(|ui| {
                            ui.label(glyph(icon, 14., DIM));
                            ui.add(Label::new(dim(label)).truncate())
                                .on_hover_text(label);
                        });
                        ui.horizontal(|ui| {
                            ui.label(bold(fmt(number, i == 0), 21.));
                            if ui.available_width() > 57. {
                                if let Some(total) = limit {
                                    bar(ui, (number.unwrap_or(0.) / total.max(1.)) as f32);
                                } else {
                                    let hist = &self.histories[i];
                                    let (r, _) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 22.),
                                        Sense::hover(),
                                    );
                                    let lo = hist.iter().copied().fold(f32::INFINITY, f32::min);
                                    let hi = hist.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                                    if hist.len() > 1 {
                                        let pts = hist
                                            .iter()
                                            .enumerate()
                                            .map(|(j, y)| {
                                                pos2(
                                                    r.right()
                                                        - (hist.len() - 1 - j) as f32 * r.width()
                                                            / 31.,
                                                    r.bottom()
                                                        - 2.
                                                        - (y - lo) / (hi - lo).max(0.001) * 17.,
                                                )
                                            })
                                            .collect();
                                        ui.painter().add(Shape::line(pts, Stroke::new(1.5_f32, V)));
                                    }
                                }
                            }
                        });
                        ui.label(dim(detail));
                    });
                }
            });
        }
        ui.add_space(7.);
        ui.horizontal(|ui| {
            ui.label(bold("Recent clips", 19.));
            right(ui, |ui| {
                if ui.link("View library").clicked() {
                    cmd = "library"
                }
            });
        });
        if cmd == "library" || cmd == "settings" {
            self.go(cmd);
            return;
        }
        if !cmd.is_empty() {
            self.send(cmd);
        }
        let indices = (0..self.library.list.len().min(3)).collect::<Vec<_>>();
        self.tiles(ui, &indices, false);
    }
    fn library(&mut self, ui: &mut Ui) {
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.label(bold("Clip library", 27.));
            right(ui, |ui| {
                refresh = ui.button("Refresh").clicked();
            });
        });
        if refresh {
            self.send("refresh");
        }
        let lib = &mut self.library;
        let games = lib
            .list
            .iter()
            .map(|c| c.game.clone())
            .collect::<BTreeSet<_>>();
        if lib.order.is_empty() {
            lib.order = "Newest first".into();
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    text_field(&mut lib.query)
                        .hint_text("Search clips or games")
                        .desired_width(230.),
                )
                .changed()
            {
                lib.selected.clear();
            }
            let prev = lib.game.clone();
            ComboBox::from_id_salt("game")
                .width(150.)
                .selected_text(if prev.is_empty() { "All games" } else { &prev })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut lib.game, String::new(), "All games");
                    for game in &games {
                        ui.selectable_value(&mut lib.game, game.clone(), game);
                    }
                });
            if prev != lib.game {
                lib.selected.clear();
            }
            combo(
                ui,
                "order",
                &mut lib.order,
                &[
                    "Newest first".into(),
                    "Oldest first".into(),
                    "Largest first".into(),
                    "Longest first".into(),
                ],
                130.,
            );
        });
        lib.covers.poll(ui.ctx());
        if lib.query.is_empty() && lib.game.is_empty() && !games.is_empty() {
            ui.add_space(5.);
            ui.label(bold("Collections", 18.));
            ui.horizontal_wrapped(|ui| {
                for game in games {
                    let mut batch = lib.list.iter().filter(|c| c.game == game);
                    let Some(entry) = batch.next() else { continue };
                    let (r, response) = ui.allocate_exact_size(vec2(165., 102.), Sense::click());
                    if ui.is_rect_visible(r) {
                        paint_cover(
                            ui,
                            r,
                            lib.covers.get(entry.key, &entry.path, ui.ctx()),
                            response.hovered(),
                        );
                        ui.painter().rect_filled(
                            Rect::from_min_max(r.left_bottom() - vec2(0., 38.), r.max),
                            6.,
                            Color32::from_black_alpha(192),
                        );
                        ui.painter().text(
                            r.left_bottom() + vec2(10., -19.),
                            Align2::LEFT_CENTER,
                            format!("{game}  ·  {}", 1 + batch.count()),
                            FontId::proportional(14.),
                            TEXT,
                        );
                    }
                    if response.clicked() {
                        lib.game = game;
                        lib.selected.clear();
                    }
                }
            });
        }
        let query = lib.query.trim().to_lowercase();
        let mut indices: Vec<_> = lib
            .list
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                (lib.game.is_empty() || lib.game == c.game)
                    && (query.is_empty()
                        || format!("{} {}", c.title(), c.game)
                            .to_lowercase()
                            .contains(&query))
            })
            .map(|(i, _)| i)
            .collect();
        match lib.order.as_str() {
            "Oldest first" => indices.reverse(),
            "Largest first" => indices.sort_by_key(|i| std::cmp::Reverse(lib.list[*i].bytes)),
            "Longest first" => indices.sort_by(|i, j| {
                lib.list[*j]
                    .clip
                    .length
                    .total_cmp(&lib.list[*i].clip.length)
            }),
            _ => {}
        }
        ui.horizontal(|ui| {
            ui.label(bold(
                format!(
                    "{} clip{}",
                    indices.len(),
                    if indices.len() == 1 { "" } else { "s" }
                ),
                18.,
            ));
            right(ui, |ui| {
                if !lib.selected.is_empty()
                    && ui
                        .button(
                            RichText::new(format!("Delete ({})", lib.selected.len())).color(RED),
                        )
                        .clicked()
                {
                    lib.confirm = true;
                }
                let all = indices.len() == lib.selected.len();
                if !indices.is_empty()
                    && ui
                        .button(if all { "Clear selection" } else { "Select all" })
                        .clicked()
                {
                    lib.selected.clear();
                    if !all {
                        lib.selected
                            .extend(indices.iter().map(|i| lib.list[*i].key));
                    }
                }
            });
        });
        if lib.confirm {
            Modal::new("remove-clips".into()).show(ui.ctx(),|ui|{
                ui.set_width(390.);
                ui.label(bold("Move clips to the Recycle Bin?",19.));
                ui.label(dim("Includes original videos, audio tracks and edits. Separate exports stay in place."));
                ScrollArea::vertical().max_height(130.).show(ui,|ui|{
                    for c in &lib.list{if lib.selected.contains(&c.key){ui.label(c.title());}}
                });
                ui.horizontal(|ui|{
                    if ui.button("Cancel").clicked()||ui.input(|i|i.key_pressed(Key::Escape)){lib.confirm=false;}
                    if ui.button(RichText::new("Move to Recycle Bin").color(RED)).clicked(){
                        self.actions.push(json!({"action":"recycle","keys":lib.selected}));lib.selected.clear();lib.confirm=false;
                    }
                });
            });
        }
        self.tiles(ui, &indices, true);
    }
    fn tiles(&mut self, ui: &mut Ui, indices: &[usize], select: bool) {
        if indices.is_empty() {
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(12.);
                    ui.label(glyph('\u{e8b2}', 25., V));
                    ui.label(bold(
                        if self.library.list.is_empty() {
                            "No clips yet"
                        } else {
                            "No matching clips"
                        },
                        18.,
                    ));
                    ui.label(dim(if self.library.list.is_empty() {
                        "Save a replay to start your collection."
                    } else {
                        "Try a different search or game."
                    }));
                    ui.add_space(12.);
                });
            });
            return;
        }
        let mut open = None;
        let lib = &mut self.library;
        lib.covers.poll(ui.ctx());
        let count = if ui.available_width() < 640. { 2 } else { 3 };
        for row in indices.chunks(count) {
            ui.columns(count, |cols| {
                for (&idx, ui) in row.iter().zip(cols) {
                    let c = &lib.list[idx];
                    let width = ui.available_width();
                    let (r, response) =
                        ui.allocate_exact_size(vec2(width, width * 9. / 16.), Sense::click());
                    if ui.is_rect_visible(r) {
                        paint_cover(
                            ui,
                            r,
                            lib.covers.get(c.key, &c.path, ui.ctx()),
                            response.hovered(),
                        );
                        ui.painter().rect_filled(
                            Rect::from_min_size(r.max - vec2(64., 32.), vec2(56., 24.)),
                            5.,
                            Color32::from_black_alpha(205),
                        );
                        ui.painter().text(
                            r.max - vec2(36., 20.),
                            Align2::CENTER_CENTER,
                            time(c.clip.length),
                            FontId::proportional(13.),
                            TEXT,
                        );
                    }
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        open = Some(c.clone());
                    }
                    ui.horizontal(|ui| {
                        if select {
                            let mut marked = lib.selected.contains(&c.key);
                            if ui.add(check(&mut marked, "")).changed() {
                                if marked {
                                    lib.selected.insert(c.key);
                                } else {
                                    lib.selected.remove(&c.key);
                                }
                            }
                        }
                        if ui
                            .add(
                                Label::new(bold(c.title(), 14.))
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .clicked()
                        {
                            open = Some(c.clone());
                        }
                    });
                    ui.label(dim(format!(
                        "{}  ·  {} FPS  ·  {}",
                        c.game,
                        c.clip.fps,
                        size(c.bytes as f64)
                    )));
                }
            });
        }
        if let Some(c) = open {
            self.page = "editor".into();
            self.levels.clear();
            self.editor
                .player
                .seek(&c.path, &c.clip, c.clip.from, false);
            self.editor.strip.load(c.path.clone(), c.clip.length);
            self.editor.entry = Some(c);
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        ui.label(bold("Settings", 27.));
        ui.horizontal_wrapped(|ui| {
            for tab in ["General", "Recording", "Audio", "Storage", "Games"] {
                if ui.selectable_label(self.category == tab, tab).clicked() {
                    self.stop_binding();
                    self.category = tab.into();
                }
            }
        });
        let mut action = "";
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            self.settings_fields(ui, &mut action);
        });
        if !action.is_empty() {
            self.send(action);
        }
        ui.horizontal(|ui| {
            right(ui, |ui| {
                if ui
                    .add_enabled(
                        !self.binding,
                        primary(if self.config.monitor.is_empty() {
                            "Start recording"
                        } else {
                            "Apply changes"
                        }),
                    )
                    .clicked()
                {
                    self.apply();
                }
                if ui.button("Discard changes").clicked() {
                    self.stop_binding();
                    self.reset();
                }
            })
        });
    }
    fn settings_fields(&mut self, ui: &mut Ui, action: &mut &'static str) {
        let d = &mut self.draft;
        match self.category.as_str() {
            "General" => {
                field(
                    ui,
                    "Start at sign-in",
                    "Record in the tray when Windows starts.",
                    |ui| {
                        ui.add(check(&mut d.startup, "Enabled"));
                    },
                );
                field(
                    ui,
                    "Save replay shortcut",
                    "Press a combination or a function key.",
                    |ui| {
                        if ui
                            .button(if self.binding { "Cancel" } else { "Record" })
                            .clicked()
                        {
                            self.binding = !self.binding;
                            self.actions
                                .push(json!({"action":"binding","active":self.binding}));
                        }
                        ui.label(
                            bold(if self.binding { "Listening…" } else { &d.key }, 14.).color(V),
                        );
                    },
                );
                field(
                    ui,
                    "Capture diagnostics",
                    "Recent recording events and encoder errors.",
                    |ui| {
                        if ui.button("Open log").clicked() {
                            *action = "diagnostics";
                        }
                    },
                );
                field(
                    ui,
                    "Close ProjectEcho",
                    "Stop recording and exit the tray.",
                    |ui| {
                        if ui.button("Exit app").clicked() {
                            *action = "exit";
                        }
                    },
                );
            }
            "Recording" => {
                field(ui, "Display", "Capture one monitor.", |ui| {
                    let name = self
                        .devices
                        .monitors
                        .iter()
                        .find(|(k, _)| *k == d.monitor)
                        .map_or("Display disconnected", |(_, s)| s);
                    ComboBox::from_id_salt("display")
                        .width(208.)
                        .truncate()
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for (k, v) in &self.devices.monitors {
                                ui.selectable_value(&mut d.monitor, k.clone(), v);
                            }
                        });
                });
                field(
                    ui,
                    "Native NVIDIA recorder",
                    "Experimental SDR capture. Falls back to FFmpeg if unavailable.",
                    |ui| {
                        ui.add(check(&mut d.native_capture, "Enabled"));
                    },
                );
                field(
                    ui,
                    "Show capture border",
                    "Windows may still require the yellow outline.",
                    |ui| {
                        ui.add(check(&mut d.capture_border, "Enabled"));
                    },
                );
                field(ui, "Resolution", "Output video height.", |ui| {
                    ComboBox::from_id_salt("height")
                        .selected_text(format!("{}p", d.height))
                        .show_ui(ui, |ui| {
                            for n in [720, 1080, 1440] {
                                ui.selectable_value(&mut d.height, n, format!("{n}p"));
                            }
                        });
                });
                for (title, hint, value, range, unit) in [
                    (
                        "Frame rate",
                        "Frames per second.",
                        &mut d.fps,
                        15..=120,
                        " FPS",
                    ),
                    (
                        "Bitrate",
                        "Higher values use more space.",
                        &mut d.rate,
                        4..=50,
                        " Mb/s",
                    ),
                    (
                        "Replay history",
                        "Keep up to ten minutes.",
                        &mut d.minutes,
                        1..=10,
                        " min",
                    ),
                ] {
                    field(ui, title, hint, |ui| {
                        ui.spacing_mut().slider_width = 145.;
                        ui.add(Slider::new(value, range).suffix(unit));
                    });
                }
                ui.label(dim(format!(
                    "Recommended replay cache for {} min including audio: {}. Adjust in Storage.",
                    d.minutes,
                    size(f64::from(d.recommended_cache_mib()) * 1048576.)
                )));
            }
            "Audio" => sources(ui, d, &mut self.devices),
            "Storage" => {
                field(
                    ui,
                    "Clips folder",
                    "Earlier folders stay in your library.",
                    |ui| {
                        if ui.button("Choose folder").clicked() {
                            *action = "chooseFolder";
                        }
                    },
                );
                if let Some(p) = d.roots.last() {
                    ui.label(RichText::new(p.display().to_string()).color(V));
                }
                field(
                    ui,
                    "Replay cache",
                    "Changing this clears unsaved history.",
                    |ui| {
                        if ui.button("Choose folder").clicked() {
                            *action = "chooseCache";
                        }
                        if ui.button("Use clips drive").clicked() {
                            d.cache_folder = None;
                        }
                    },
                );
                if let Ok(p) = d.cache_dir() {
                    ui.label(RichText::new(p.display().to_string()).color(V));
                }
                let recommended = d.recommended_cache_mib();
                let mut automatic = d.cache_limit_mib.is_none();
                field(
                    ui,
                    "Cache size",
                    "Uses bitrate, replay length and audio tracks.",
                    |ui| {
                        if ui.add(check(&mut automatic, "Automatic")).changed() {
                            d.cache_limit_mib = (!automatic).then_some(recommended);
                        }
                    },
                );
                if let Some(limit) = &mut d.cache_limit_mib {
                    field(
                        ui,
                        "Custom limit",
                        "Click to type or drag to adjust.",
                        |ui| {
                            ui.add_sized(
                                [145., 32.],
                                DragValue::new(limit)
                                    .range(1..=u32::MAX)
                                    .speed(8.)
                                    .suffix(" MiB"),
                            );
                        },
                    );
                    if *limit < recommended {
                        ui.label(RichText::new(format!("A full {} min replay may need {} MiB. Older footage may expire sooner.",d.minutes,recommended)).color(V));
                    }
                }
                let budget = d.cache_budget() as f64;
                ui.label(dim(format!("Up to {} for history, {} total if a pending save holds older footage. Space is used as needed. History shortens below 512 MiB free.",size(budget),size(2.*budget))));
            }
            _ => {
                ui.label(bold("Game detection", 18.));
                ui.label(dim("Installed games are recognized automatically. Optional overrides use one executable and game name per row."));
                let mut rows: Vec<_> = d
                    .games
                    .split(';')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.split_once('=').unwrap_or((s, "")))
                    .map(|(a, b)| (a.to_owned(), b.to_owned()))
                    .collect();
                let mut remove = None;
                for (i, (exe, title)) in rows.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 162.) * 0.5;
                        ui.add(text_field(exe).hint_text("game.exe").desired_width(w));
                        ui.add(text_field(title).hint_text("Game name").desired_width(w));
                        if ui.button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    rows.remove(i);
                }
                if ui.button("+  Add override").clicked() {
                    rows.push(Default::default());
                }
                d.games = rows
                    .into_iter()
                    .map(|(a, b)| format!("{a}={b}"))
                    .collect::<Vec<_>>()
                    .join(";");
            }
        }
    }
    fn apply(&mut self) {
        self.actions
            .push(json!({"action":"settings","config":self.draft}));
    }
    fn mixer(&mut self, ui: &mut Ui) {
        ui.label(bold("Audio mixer", 27.));
        ui.horizontal(|ui| {
            ui.label(bold("Replay mix", 18.));
            right(ui, |ui| {
                if ui.button("Manage sources").clicked() {
                    self.category = "Audio".into();
                    self.page = "settings".into();
                }
            });
        });
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            microphone(ui, &mut self.draft, &mut self.devices);
            ui.separator();
            mix(
                ui,
                &self.draft.sources,
                &mut self.draft.gain,
                &mut self.draft.apps,
                &mut self.levels,
                Some((
                    &self.config,
                    self.status["live"].as_u64().unwrap_or_default(),
                )),
            );
        });
        ui.horizontal_wrapped(|ui| {
            if ui.add(primary("Save mix")).clicked() {
                self.apply();
            }
            ui.label(dim("Applies to new clips. Original tracks stay editable."));
        });
    }
    fn editor(&mut self, ui: &mut Ui) {
        let e = &mut self.editor;
        let Some(c) = e.entry.as_mut() else { return };
        let edit = &mut c.clip;
        let mut back = false;
        if !e.player.fullscreen {
            ui.horizontal(|ui| {
                back = ui.button("←  Library").clicked();
                ui.add(
                    text_field(&mut edit.title)
                        .desired_width((ui.available_width() - 240.).max(80.))
                        .hint_text(c.game.as_str()),
                );
                right(ui, |ui| {
                    for (action, title) in [("export", "Export MP4"), ("edit", "Save edits")] {
                        if ui
                            .add_enabled(
                                self.progress.is_none(),
                                if action == "export" {
                                    primary(title)
                                } else {
                                    Button::new(title)
                                },
                            )
                            .clicked()
                        {
                            self.actions
                                .push(json!({"action":action,"key":c.key,"clip":edit}));
                        }
                    }
                });
            });
            if let Some(percent) = self.progress {
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.actions.push(json!({"action":"cancel"}));
                    }
                    ui.add(
                        ProgressBar::new(percent as f32 / 100.)
                            .fill(V)
                            .show_percentage(),
                    );
                });
            }
        }
        let player = &mut e.player;
        player.poll(ui.ctx(), edit.to);
        if let Some(err) = player.warning.take() {
            self.notice = Some((Instant::now(), err));
        }
        let mut full = false;
        let mut toggle = false;
        let mut seek = None;
        let mut mix_changed = false;
        let mut video = |ui: &mut Ui| {
            let width = ui.available_width();
            let height = if player.fullscreen {
                (ui.available_height() - 54.).max(60.)
            } else {
                (width * 9. / 16.).min(ui.ctx().screen_rect().height() * 0.55)
            };
            let (r, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
            ui.painter().rect_filled(r, 7., Color32::BLACK);
            if let Some(tex) = &player.frame {
                let aspect = tex.aspect_ratio();
                let w = width.min(height * aspect);
                ui.painter().image(
                    tex.id(),
                    Rect::from_center_size(r.center(), vec2(w, w / aspect)),
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    Color32::WHITE,
                );
            }
            if response.double_clicked() {
                full = true;
                toggle = true; // Undo the play/pause click that started the double click.
            } else if response.clicked() {
                toggle = true;
            }
            ui.horizontal(|ui| {
                if ui
                    .button(glyph(
                        if player.playing {
                            '\u{e769}'
                        } else {
                            '\u{e768}'
                        },
                        14.,
                        TEXT,
                    ))
                    .clicked()
                {
                    toggle = true;
                }
                ui.label(dim(format!(
                    "{} / {}",
                    time(player.position),
                    time(edit.length)
                )));
                ui.spacing_mut().slider_width = (ui.available_width() - 55.).max(40.);
                let mut t = e.seek_to.unwrap_or(player.position);
                let scrub = ui.add(Slider::new(&mut t, 0.0..=edit.length).show_value(false));
                if scrub.changed() {
                    e.seek_to = Some(t);
                }
                if (scrub.drag_stopped() || !scrub.dragged()) && e.seek_to.is_some() {
                    seek = e.seek_to.take();
                }
                if ui
                    .button(glyph('\u{e740}', 15., TEXT))
                    .on_hover_text("Toggle fullscreen")
                    .clicked()
                {
                    full = true;
                }
            });
        };
        let wide = ui.available_width() >= 830. && !player.fullscreen;
        if wide {
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width() - 305., 0.),
                    Layout::top_down(Align::Min),
                    &mut video,
                );
                ui.vertical(|ui| {
                    card().show(ui, |ui| {
                        ui.set_width(258.);
                        ui.label(bold("Audio mix", 17.));
                        mix_changed = mix(
                            ui,
                            &edit.sources,
                            &mut edit.gain,
                            &mut edit.apps,
                            &mut self.levels,
                            None,
                        );
                    });
                });
            });
        } else {
            video(ui);
        }
        let frame = 1. / edit.fps as f64;
        if !player.fullscreen {
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(bold("Trim", 16.));
                    ui.label(dim(format!("{} selected", time(edit.to - edit.from))));
                    right(ui, |ui| {
                        if ui.button("Reset").clicked() {
                            edit.from = 0.;
                            edit.to = edit.length;
                        }
                        if ui.button("Set end").clicked() {
                            edit.to = player
                                .position
                                .clamp((edit.from + frame).min(edit.length), edit.length);
                        }
                        if ui.button("Set start").clicked() {
                            edit.from = player.position.clamp(0., (edit.to - frame).max(0.));
                        }
                    });
                });
                let (r, resp) = ui
                    .allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click_and_drag());
                let x = |t: f64| r.left() + r.width() * (t / edit.length) as f32;
                ui.painter().rect_filled(r, 6., LINE);
                e.strip.draw(ui, r);
                ui.painter().rect_filled(
                    Rect::from_min_max(pos2(x(edit.from), r.top()), pos2(x(edit.to), r.bottom())),
                    5.,
                    Color32::from_rgba_unmultiplied(101, 65, 161, 70),
                );
                for t in [edit.from, edit.to] {
                    ui.painter().vline(x(t), r.y_range(), Stroke::new(4_f32, V));
                }
                ui.painter()
                    .vline(x(player.position), r.y_range(), Stroke::new(2_f32, TEXT));
                if let Some(p) = resp.interact_pointer_pos() {
                    let t = (((p.x - r.left()) / r.width()).clamp(0., 1.) as f64 * edit.length
                        / frame)
                        .round()
                        * frame;
                    if resp.clicked() {
                        seek = Some(t);
                    }
                    if resp.dragged() {
                        if (t - edit.from).abs() < (t - edit.to).abs() {
                            edit.from = t.min(edit.to - frame).max(0.);
                        } else {
                            edit.to = t.max(edit.from + frame).min(edit.length);
                        }
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(dim("Start"));
                    if ui
                        .add(
                            DragValue::new(&mut edit.from)
                                .speed(frame)
                                .fixed_decimals(3)
                                .range(0.0..=(edit.to - frame).max(0.))
                                .suffix(" s"),
                        )
                        .changed()
                    {
                        seek = Some(edit.from);
                    }
                    ui.label(dim("End"));
                    ui.add(
                        DragValue::new(&mut edit.to)
                            .speed(frame)
                            .fixed_decimals(3)
                            .range((edit.from + frame).min(edit.length)..=edit.length)
                            .suffix(" s"),
                    );
                });
            });
            if !wide {
                card().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(bold("Audio mix", 17.));
                    mix_changed = mix(
                        ui,
                        &edit.sources,
                        &mut edit.gain,
                        &mut edit.apps,
                        &mut self.levels,
                        None,
                    );
                });
            }
        }
        let esc = ui.input(|i| i.key_pressed(Key::Escape));
        if !ui.ctx().wants_keyboard_input() {
            toggle |= ui.input(|i| i.key_pressed(Key::Space));
            for (key, delta) in [(Key::ArrowLeft, -5.), (Key::ArrowRight, 5.)] {
                if ui.input(|i| i.key_pressed(key)) {
                    seek = Some(player.position + delta);
                }
            }
        }
        if full || (esc && player.fullscreen) {
            player.fullscreen = !player.fullscreen;
            seek = Some(player.position);
            self.actions
                .push(json!({"action":"fullscreen","active":player.fullscreen}));
        }
        if toggle {
            if player.playing {
                if full {
                    player.seek(&c.path, edit, player.position, false);
                } else {
                    player.stop();
                }
            } else {
                let pos = if player.position < edit.from || player.position >= edit.to - frame {
                    edit.from
                } else {
                    player.position
                };
                player.seek(&c.path, edit, pos, true);
            }
        } else if let Some(t) = seek {
            player.seek(&c.path, edit, t, player.playing);
        } else if mix_changed && player.playing {
            player.seek(&c.path, edit, player.position, true);
        }
        if back {
            self.go("library");
        }
    }
}
fn paint_cover(ui: &Ui, r: Rect, tex: Option<TextureId>, hover: bool) {
    ui.painter().rect_filled(r, 8., PANEL);
    if let Some(id) = tex {
        ui.painter().image(
            id,
            r,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
    }
    if hover {
        ui.painter()
            .rect_stroke(r, 6., Stroke::new(2_f32, V), StrokeKind::Inside);
    }
}
fn field(ui: &mut Ui, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() * 0.45).min(390.));
            ui.spacing_mut().item_spacing.y = 2.;
            ui.label(bold(title, 15.));
            ui.label(dim(hint));
        });
        right(ui, control);
    });
    ui.separator();
}
fn microphone(ui: &mut Ui, d: &mut Settings, devices: &mut Devices) {
    let idx = d.sources.iter().position(|s| matches!(s, Source::Mic(_)));
    let mut enabled = idx.is_some();
    if let Some(i) = idx {
        devices.mic = d.sources[i].label().into();
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(bold("Microphone", 15.));
        if devices.inputs.is_empty() {
            ui.label(dim("No input detected"));
        } else {
            combo(
                ui,
                "mic",
                &mut devices.mic,
                &devices.inputs,
                ui.available_width().clamp(140., 300.),
            );
        }
        if ui
            .add_enabled(
                enabled || (!devices.mic.is_empty() && d.sources.len() < 10),
                check(&mut enabled, "Record"),
            )
            .changed()
        {
            if let Some(i) = idx {
                d.sources.remove(i);
                d.gain.remove(i);
            } else {
                d.sources.push(Source::Mic(devices.mic.clone()));
                d.gain.push(100);
            }
        } else if let Some(i) = idx
            && !d
                .sources
                .iter()
                .any(|s| s == &Source::Mic(devices.mic.clone()))
        {
            d.sources[i] = Source::Mic(devices.mic.clone());
        }
    });
}
fn sources(ui: &mut Ui, d: &mut Settings, devices: &mut Devices) {
    if let Some(Source::Pc(pc)) = d.sources.first_mut() {
        field(ui, "PC output", "System playback device.", |ui| {
            combo(
                ui,
                "output",
                pc,
                &devices.outputs,
                ui.available_width().min(300.),
            )
        });
    }
    ui.label(bold("Microphones and line inputs", 16.));
    for name in &devices.inputs {
        let source = Source::Mic(name.clone());
        let index = d.sources.iter().position(|s| s == &source);
        let mut enabled = index.is_some();
        if ui
            .add_enabled(enabled || d.sources.len() < 10, check(&mut enabled, name))
            .changed()
        {
            if let Some(i) = index {
                d.sources.remove(i);
                d.gain.remove(i);
            } else {
                d.sources.push(source);
                d.gain.push(100);
            }
        }
    }
    ui.separator();
    ui.label(bold("Application audio", 16.));
    if devices.apps.is_empty() {
        devices.apps = audio::processes().into_iter().map(|(_, n)| n).collect();
        devices.apps.sort();
        devices.apps.dedup();
    }
    ui.horizontal_wrapped(|ui| {
        combo(ui, "apps", &mut devices.app, &devices.apps, 190.);
        ui.add(
            text_field(&mut devices.app)
                .hint_text("Discord.exe")
                .desired_width(206.),
        );
        if ui.button("Refresh").clicked() {
            devices.apps.clear();
        }
        if ui
            .add_enabled(
                !devices.app.trim().is_empty() && d.sources.len() < 10,
                Button::new("Add app"),
            )
            .clicked()
        {
            let source = Source::App(devices.app.trim().into());
            if !d.sources.contains(&source) {
                d.sources.push(source);
                d.gain.push(100);
            }
        }
    });
    let mut remove = None;
    for (i, s) in d.sources.iter().enumerate().skip(1) {
        ui.horizontal(|ui| {
            ui.label(s.label());
            right(ui, |ui| {
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        });
    }
    if let Some(i) = remove {
        d.sources.remove(i);
        d.gain.remove(i);
    }
}
fn mix(
    ui: &mut Ui,
    sources: &[Source],
    gain: &mut [u32],
    apps: &mut bool,
    levels: &mut Vec<u32>,
    live: Option<(&Settings, u64)>,
) -> bool {
    let old = *apps;
    ComboBox::from_id_salt("mix")
        .width(ui.available_width())
        .selected_text(if *apps {
            "Selected apps + microphones"
        } else {
            "Full PC + microphones"
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(apps, false, "Full PC + microphones");
            ui.selectable_value(apps, true, "Selected apps + microphones");
        });
    levels.resize(sources.len(), 100);
    let mut changed = old != *apps;
    for (i, (s, g)) in sources.iter().zip(gain).enumerate() {
        ui.separator();
        let included = s.included(*apps);
        ui.horizontal(|ui| {
            ui.label(glyph(
                match s {
                    Source::Mic(_) => '\u{e720}',
                    Source::Pc(_) => '\u{e767}',
                    Source::App(_) => '\u{e7fc}',
                },
                15.,
                if included { V } else { DIM },
            ));
            let status = if !included {
                "Excluded"
            } else if let Some((c, mask)) = live {
                match c.sources.iter().position(|x| x == s) {
                    None => "Pending",
                    Some(k) if mask & (1 << k) != 0 => "Live",
                    _ => "Offline",
                }
            } else {
                ""
            };
            ui.add_sized(
                [ui.available_width() - 70., 22.],
                Label::new(s.label()).truncate(),
            )
            .on_hover_text(s.label());
            ui.label(dim(status));
        });
        ui.add_enabled_ui(included, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 146.).max(60.);
                let slider = ui.add(Slider::new(g, 0..=300).suffix("%"));
                changed |= slider.drag_stopped() || (slider.changed() && !slider.dragged());
                if ui.button(if *g == 0 { "Unmute" } else { "Mute" }).clicked() {
                    if *g > 0 {
                        levels[i] = *g;
                        *g = 0;
                    } else {
                        *g = levels[i].max(1);
                    }
                    changed = true;
                }
            });
        });
    }
    changed
}
#[cfg(all(test, feature = "native-ui-tests"))]
impl Screen {
    pub fn test_category(&mut self, tab: &str) {
        self.go("settings");
        self.category = tab.into();
    }
    pub fn test_frame(&self) -> [usize; 2] {
        self.editor.player.frame.as_ref().unwrap().size()
    }
    pub fn test_editor(&mut self, fullscreen: bool) {
        self.go("editor");
        let c = self.library.list[0].clone();
        let mut video_only = c.clip.clone();
        video_only.sources.clear();
        self.editor.player.fullscreen = fullscreen;
        self.editor
            .player
            .seek(&c.path, &video_only, 0., !fullscreen);
        self.editor.strip.load(c.path.clone(), c.clip.length);
        self.editor.entry = Some(c);
    }
}
