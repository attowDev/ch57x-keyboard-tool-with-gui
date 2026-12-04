use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use ch57x_keyboard_tool::config::{KeyboardModel, Orientation};
use ch57x_keyboard_tool::device::{self, PacketGroup};
use ch57x_keyboard_tool::monitor::{MEDIA_KEYS_AVAILABLE, hex};
use ch57x_keyboard_tool::keyboard::{MediaCode, Modifier, WellKnownCode};
use ch57x_keyboard_tool::options::{DevelOptions, hex_or_decimal, parse_address};
use ch57x_keyboard_tool::readback::{self, ReadBack};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use strum::{EnumMessage as _, IntoEnumIterator as _};

use crate::doc::{self, Doc, KnobPart, LayerDoc, Slot, check_macro};
use crate::tester::{Note, Source, Tester};

const KEY_SIZE: Vec2 = Vec2::new(104.0, 58.0);
const KNOB_KEY_SIZE: Vec2 = Vec2::new(78.0, 34.0);
const MAX_LAYERS: usize = 16;

fn error_color() -> Color32 {
    Color32::from_rgb(230, 80, 80)
}
fn ok_color() -> Color32 {
    Color32::from_rgb(90, 190, 110)
}
fn warn_color() -> Color32 {
    Color32::from_rgb(230, 180, 60)
}
fn flash_color() -> Color32 {
    Color32::from_rgb(60, 210, 120)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DebugTab {
    Input,
    Packets,
}

// ---------------------------------------------------------------------------
// Log

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

struct LogLine {
    level: Level,
    text: String,
}

// ---------------------------------------------------------------------------
// Background jobs (USB access is blocking, keep UI responsive)

type JobResult = Result<Vec<String>, String>;

struct Job {
    label: String,
    rx: Receiver<JobResult>,
}

// ---------------------------------------------------------------------------
// Action builder state

#[derive(Clone, Copy, PartialEq, Eq)]
enum MouseKind {
    Click,
    Wheel,
    Move,
    Drag,
}

struct Builder {
    modifiers: Vec<(Modifier, bool)>,
    key: Option<WellKnownCode>,
    custom_code: Option<u8>,
    key_filter: String,
    delay: u16,
    media: MediaCode,
    mouse_kind: MouseKind,
    mouse_buttons: [bool; 3],
    mouse_modifier: usize, // 0 = none, 1 = ctrl, 2 = shift, 3 = alt
    dx: i8,
    dy: i8,
    wheel: i8,
}

const MOUSE_BUTTONS: [&str; 3] = ["left", "right", "middle"];
const MOUSE_MODIFIERS: [&str; 4] = ["(none)", "ctrl", "shift", "alt"];

impl Default for Builder {
    fn default() -> Self {
        Self {
            modifiers: Modifier::iter().map(|m| (m, false)).collect(),
            key: None,
            custom_code: None,
            key_filter: String::new(),
            delay: 0,
            media: MediaCode::VolumeUp,
            mouse_kind: MouseKind::Click,
            mouse_buttons: [true, false, false],
            mouse_modifier: 0,
            dx: 0,
            dy: 0,
            wheel: 1,
        }
    }
}

fn modifier_name(m: Modifier) -> &'static str {
    m.get_serializations().first().copied().unwrap_or("?")
}

fn media_name(m: MediaCode) -> &'static str {
    m.get_serializations().first().copied().unwrap_or("?")
}

impl Builder {
    /// Single accord like `ctrl-shift-a`, `<101>` or `alt`.
    fn accord(&self) -> String {
        let mut parts: Vec<String> = self
            .modifiers
            .iter()
            .filter(|(_, on)| *on)
            .map(|(m, _)| modifier_name(*m).to_string())
            .collect();
        if let Some(code) = self.custom_code {
            parts.push(format!("<{code}>"));
        } else if let Some(key) = self.key {
            parts.push(key.to_string());
        }
        parts.join("-")
    }

    fn mouse(&self) -> String {
        let buttons: Vec<&str> = MOUSE_BUTTONS
            .iter()
            .zip(self.mouse_buttons)
            .filter(|(_, on)| *on)
            .map(|(name, _)| *name)
            .collect();
        let buttons = if buttons.is_empty() { "left".to_string() } else { buttons.join("+") };
        let action = match self.mouse_kind {
            MouseKind::Click => {
                if buttons == "left" {
                    "click".to_string()
                } else {
                    format!("click({buttons})")
                }
            }
            MouseKind::Wheel => match self.wheel {
                1 => "wheelup".to_string(),
                -1 => "wheeldown".to_string(),
                n => format!("wheel({n})"),
            },
            MouseKind::Move => format!("move({},{})", self.dx, self.dy),
            MouseKind::Drag => format!("drag({buttons},{},{})", self.dx, self.dy),
        };
        if self.mouse_modifier == 0 {
            action
        } else {
            format!("{}-{action}", MOUSE_MODIFIERS[self.mouse_modifier])
        }
    }
}

// ---------------------------------------------------------------------------
// Advanced USB options as editable strings

#[derive(Default)]
struct UsbInputs {
    vendor_id: String,
    product_id: String,
    address: String,
    endpoint: String,
    interface: String,
}

impl UsbInputs {
    fn to_options(&self) -> Result<DevelOptions, String> {
        fn opt<T>(s: &str, what: &str, f: impl Fn(&str) -> Option<T>) -> Result<Option<T>, String> {
            let s = s.trim();
            if s.is_empty() {
                return Ok(None);
            }
            f(s).map(Some).ok_or_else(|| format!("invalid {what}: `{s}`"))
        }
        let byte = |s: &str| hex_or_decimal(s).ok().and_then(|v| u8::try_from(v).ok());
        Ok(DevelOptions {
            vendor_id: opt(&self.vendor_id, "vendor ID", |s| hex_or_decimal(s).ok())?,
            product_id: opt(&self.product_id, "product ID", |s| hex_or_decimal(s).ok())?,
            address: opt(&self.address, "address (expected bus:device)", |s| parse_address(s).ok())?,
            endpoint_address: opt(&self.endpoint, "endpoint address", byte)?,
            interface_number: opt(&self.interface, "interface number", byte)?,
        })
    }
}

// ---------------------------------------------------------------------------
// LED settings

const LED_MODES: [&str; 5] = ["off", "backlight", "shock", "shock2", "press"];
const LED_COLORS: [&str; 8] = ["red", "orange", "yellow", "green", "cyan", "blue", "purple", "white"];

struct LedState {
    layer: u8,
    mode: usize,
    color: usize,
    mode_8890: u8,
}

impl Default for LedState {
    fn default() -> Self {
        Self { layer: 0, mode: 1, color: 4, mode_8890: 1 }
    }
}

impl LedState {
    /// Arguments for `device::set_led` (without the command name).
    fn args(&self, model: KeyboardModel) -> Result<Vec<String>, String> {
        match model {
            KeyboardModel::Ch57x_1 => {
                let mode = LED_MODES[self.mode];
                let color = LED_COLORS[self.color];
                let spec = match mode {
                    "off" => "off".to_string(),
                    "backlight" => format!("backlight {color}"),
                    _ if color == "white" => {
                        return Err(format!("`{mode}` mode does not support white, pick another color"));
                    }
                    _ => format!("{mode} {color}"),
                };
                Ok(vec![self.layer.to_string(), spec])
            }
            KeyboardModel::Ch57x_2 => Ok(vec![self.mode_8890.to_string()]),
            KeyboardModel::Ch57x_3 => Err("LED control is not supported for this model yet".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Confirmation for actions which would discard unsaved changes

#[derive(Clone, Copy)]
enum Pending {
    New(usize),
    Open,
    Read,
    Quit,
}

// ---------------------------------------------------------------------------

pub struct App {
    doc: Doc,
    path: Option<PathBuf>,
    dirty: bool,
    layer: usize,
    selected: Option<Slot>,
    builder: Builder,
    usb: UsbInputs,
    led: LedState,
    log: Vec<LogLine>,
    job: Option<Job>,
    show_yaml: bool,
    show_reference: bool,
    show_about: bool,
    pending: Option<Pending>,
    allow_close: bool,
    focus_editor: bool,
    tester: Tester,
    show_debug: bool,
    debug_tab: DebugTab,
    packets: Option<Result<Vec<PacketGroup>, String>>,
    read_rx: Option<Receiver<Result<ReadBack, String>>>,
    last_read: Option<Vec<Vec<u8>>>,
    /// Used by background threads to wake the UI when they finish.
    ctx: egui::Context,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        let mut app = Self {
            doc: Doc::default(),
            path: None,
            dirty: false,
            layer: 0,
            selected: Some(Slot::Button { row: 0, col: 0 }),
            builder: Builder::default(),
            usb: UsbInputs::default(),
            led: LedState::default(),
            log: Vec::new(),
            job: None,
            show_yaml: false,
            show_reference: false,
            show_about: false,
            pending: None,
            allow_close: false,
            focus_editor: false,
            tester: Tester::default(),
            show_debug: false,
            debug_tab: DebugTab::Input,
            packets: None,
            read_rx: None,
            last_read: None,
            ctx: cc.egui_ctx.clone(),
        };
        app.info("Ready. Pick your keyboard layout (File → New) or open an existing YAML mapping.");
        if let Some(path) = initial {
            app.load_from(path);
        }
        app
    }

    // ----- logging -------------------------------------------------------

    fn push_log(&mut self, level: Level, text: impl Into<String>) {
        self.log.push(LogLine { level, text: text.into() });
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }
    fn info(&mut self, t: impl Into<String>) {
        self.push_log(Level::Info, t)
    }
    fn ok(&mut self, t: impl Into<String>) {
        self.push_log(Level::Ok, t)
    }
    fn warn(&mut self, t: impl Into<String>) {
        self.push_log(Level::Warn, t)
    }
    fn error(&mut self, t: impl Into<String>) {
        let t = t.into();
        let hint = platform_hint(&t);
        self.push_log(Level::Error, t);
        if let Some(hint) = hint {
            self.push_log(Level::Info, hint);
        }
    }

    // ----- file handling ---------------------------------------------------

    fn file_dialog() -> rfd::FileDialog {
        rfd::FileDialog::new()
            .add_filter("YAML mapping", &["yaml", "yml"])
            .add_filter("All files", &["*"])
    }

    fn request(&mut self, action: Pending) {
        if self.dirty {
            self.pending = Some(action);
        } else {
            self.perform(action);
        }
    }

    fn perform(&mut self, action: Pending) {
        match action {
            Pending::New(i) => {
                let p = &doc::PRESETS[i];
                let model = self.doc.model;
                self.doc = Doc::new(p.rows, p.columns, p.knobs, 3);
                self.doc.model = model;
                self.path = None;
                self.dirty = false;
                self.layer = 0;
                self.selected = Some(Slot::Button { row: 0, col: 0 });
                self.info(format!("New mapping: {}", p.label));
            }
            Pending::Open => {
                if let Some(path) = Self::file_dialog().pick_file() {
                    self.load_from(path);
                }
            }
            Pending::Read => self.start_read(),
            Pending::Quit => {
                self.allow_close = true;
            }
        }
    }

    fn load_from(&mut self, path: PathBuf) {
        let result = std::fs::read_to_string(&path)
            .map_err(|e| format!("{e}"))
            .and_then(|text| Doc::from_yaml(&text).map_err(|e| format!("{e:#}")));
        match result {
            Ok((doc, warnings)) => {
                self.doc = doc;
                self.layer = 0;
                self.selected = Some(Slot::Button { row: 0, col: 0 });
                self.dirty = false;
                self.ok(format!("Opened {}", path.display()));
                for w in warnings {
                    self.warn(w);
                }
                self.path = Some(path);
            }
            Err(e) => self.error(format!("Failed to open {}: {e}", path.display())),
        }
    }

    fn save(&mut self, save_as: bool) {
        let path = match (&self.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => Self::file_dialog().set_file_name("mapping.yaml").save_file(),
        };
        let Some(path) = path else { return };
        match std::fs::write(&path, self.doc.to_yaml()) {
            Ok(()) => {
                self.ok(format!("Saved {}", path.display()));
                self.path = Some(path);
                self.dirty = false;
                if let Err(e) = self.doc.validate() {
                    self.warn(format!("Saved, but the mapping is not valid yet: {e:#}"));
                }
            }
            Err(e) => self.error(format!("Failed to save {}: {e}", path.display())),
        }
    }

    // ----- device operations -------------------------------------------

    fn busy(&self) -> bool {
        self.job.is_some() || self.read_rx.is_some()
    }

    // ----- reading the mapping back from the keyboard ---------------------

    fn start_read(&mut self) {
        if self.busy() {
            return self.error("Wait for the current USB operation to finish");
        }
        let usb = match self.usb.to_options() {
            Ok(o) => o,
            Err(e) => return self.error(e),
        };
        self.release_device();
        let model = self.doc.model;
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(readback::read_mapping(&usb, model).map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
        self.read_rx = Some(rx);
        self.info("Reading mapping from keyboard…");
    }

    fn poll_read(&mut self) {
        let Some(rx) = &self.read_rx else { return };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("worker thread crashed".to_string()),
        };
        self.read_rx = None;
        let rb = match result {
            Ok(rb) => rb,
            Err(e) => return self.error(format!("Reading from keyboard failed: {e}")),
        };

        // Keep the user's layout if it fits, otherwise guess one.
        let current = (self.doc.rows, self.doc.columns);
        let fits = current.0 as usize * current.1 as usize == rb.keys as usize;
        let layout = if fits { current } else { readback::guess_layout(rb.keys) };
        let orientation = self.doc.orientation;

        match Doc::from_yaml(&rb.to_yaml(Some(layout))) {
            Ok((mut doc, _)) => {
                doc.set_orientation(orientation);
                self.doc = doc;
                self.path = None;
                self.dirty = true;
                self.layer = 0;
                self.selected = Some(Slot::Button { row: 0, col: 0 });
                let bound = self
                    .doc
                    .layers
                    .iter()
                    .flat_map(|l| l.buttons.iter().flatten().chain(l.knobs.iter().flatten()))
                    .filter(|s| !s.trim().is_empty())
                    .count();
                self.ok(format!(
                    "Read {} key(s) + {} knob(s) from {} keyboard: {bound} binding(s) in {} layer(s). Save it to keep a copy.",
                    rb.keys,
                    rb.knobs,
                    rb.model,
                    self.doc.layers.len()
                ));
                if !fits {
                    self.warn(format!(
                        "Assumed a {}×{} layout. If keys look shifted, set Rows/Columns and read again.",
                        layout.0, layout.1
                    ));
                }
                for note in rb.notes {
                    self.warn(note);
                }
                for i in 0..self.doc.layers.len() {
                    let bad = self.doc.invalid_count(i);
                    if bad > 0 {
                        self.warn(format!(
                            "Layer {}: {bad} binding(s) could not be decoded exactly — see Debug → Packets for raw data.",
                            i + 1
                        ));
                    }
                }
            }
            Err(e) => self.error(format!("Could not load what was read: {e:#}")),
        }
        self.last_read = Some(rb.responses);
    }

    fn spawn(&mut self, label: impl Into<String>, f: impl FnOnce() -> JobResult + Send + 'static) {
        let label = label.into();
        self.info(format!("{label}…"));
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        self.job = Some(Job { label, rx });
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Ok(result) => {
                let label = job.label.clone();
                self.job = None;
                match result {
                    Ok(notes) => {
                        for n in notes {
                            if n.starts_with('⚠') {
                                self.warn(n);
                            } else {
                                self.ok(n);
                            }
                        }
                        self.ok(format!("{label}: done ✔"));
                    }
                    Err(e) => self.error(format!("{label} failed: {e}")),
                }
            }
            // The worker wakes the UI when it is done.
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                let label = job.label.clone();
                self.job = None;
                self.error(format!("{label} failed: worker thread crashed"));
            }
        }
    }

    /// The USB monitor holds the device open; stop it before other USB work.
    fn release_device(&mut self) {
        if self.tester.usb_running() {
            self.tester.stop();
            self.info("Stopped USB monitor to free the keyboard.");
        }
    }

    fn start_tester(&mut self) {
        match self.tester.source {
            Source::Window => {
                // Bad USB override fields only matter for filtering media keys.
                let usb = self.usb.to_options().unwrap_or_default();
                self.tester.start_window(usb, &self.ctx);
                self.info("Key test started: keep this window focused and press keys on the macro pad.");
            }
            Source::Usb => {
                if self.busy() {
                    return self.error("Wait for the current USB operation to finish");
                }
                let usb = match self.usb.to_options() {
                    Ok(o) => o,
                    Err(e) => return self.error(e),
                };
                self.info("Starting USB monitor…");
                self.tester.start_usb(usb, self.doc.model, &self.ctx);
            }
        }
    }

    fn stop_tester(&mut self) {
        let was_window = self.tester.window_active;
        self.tester.stop();
        if was_window {
            self.info("Key test stopped.");
        }
    }

    fn generate_packets(&mut self) {
        let result = match self.doc.model {
            None => Err("Select a keyboard model in the left panel first — packets depend on it.".to_string()),
            Some(model) => self
                .doc
                .to_config()
                .and_then(|config| device::dry_run(config, model))
                .map_err(|e| format!("{e:#}")),
        };
        self.packets = Some(result);
    }

    fn validate(&mut self) {
        match self.doc.validate() {
            Ok(()) => self.ok("Config is valid 👌"),
            Err(e) => self.error(format!("Config is not valid: {e:#}")),
        }
    }

    fn upload(&mut self) {
        let config = match self.doc.to_config() {
            Ok(c) => c,
            Err(e) => return self.error(format!("Config is not valid: {e:#}")),
        };
        let usb = match self.usb.to_options() {
            Ok(o) => o,
            Err(e) => return self.error(e),
        };
        self.release_device();
        self.spawn("Uploading to keyboard", move || {
            device::upload(config, &usb).map_err(|e| format!("{e:#}"))
        });
    }

    fn apply_led(&mut self) {
        let Some(model) = self.doc.model else {
            return self.error("Select a keyboard model first to configure LEDs");
        };
        let args = match self.led.args(model) {
            Ok(a) => a,
            Err(e) => return self.error(e),
        };
        let usb = match self.usb.to_options() {
            Ok(o) => o,
            Err(e) => return self.error(e),
        };
        self.release_device();
        self.spawn("Setting LED mode", move || {
            device::set_led(Some(model), args, &usb)
                .map(|()| vec!["LED mode applied.".to_string()])
                .map_err(|e| format!("{e:#}"))
        });
    }

    fn scan(&mut self) {
        self.release_device();
        self.spawn("Scanning USB devices", || {
            let devices = device::list_compatible_devices().map_err(|e| format!("{e:#}"))?;
            if devices.is_empty() {
                return Ok(vec!["⚠️ No compatible keyboard found. Is it connected with a USB cable?".to_string()]);
            }
            Ok(devices
                .iter()
                .map(|d| {
                    let models: Vec<String> = d.models.iter().map(|m| m.to_string()).collect();
                    format!(
                        "Found {:04x}:{:04x} at {}:{} — model {}",
                        d.vendor_id,
                        d.product_id,
                        d.bus,
                        d.address,
                        models.join(" or ")
                    )
                })
                .collect())
        });
    }

    // ----- editing helpers -----------------------------------------------

    fn selected_text(&self) -> Option<String> {
        self.selected.and_then(|s| self.doc.slot(self.layer, s).cloned())
    }

    fn set_selected_text(&mut self, text: String) {
        if let Some(slot) = self.selected {
            if let Some(cell) = self.doc.slot_mut(self.layer, slot) {
                if *cell != text {
                    *cell = text;
                    self.dirty = true;
                }
            }
        }
    }

    fn append_to_selected(&mut self, piece: &str) {
        if piece.is_empty() {
            return;
        }
        let current = self.selected_text().unwrap_or_default();
        let current = current.trim();
        let text = if current.is_empty() { piece.to_string() } else { format!("{current},{piece}") };
        self.set_selected_text(text);
    }

    fn select(&mut self, slot: Slot) {
        self.selected = Some(slot);
        self.focus_editor = true;
    }

    fn dims_changed(&mut self) {
        self.doc.normalize();
        self.dirty = true;
        // Keep selection inside the grid.
        if let Some(slot) = self.selected {
            if self.doc.slot(self.layer, slot).is_none() {
                self.selected = Some(Slot::Button { row: 0, col: 0 });
            }
        }
    }

    // ----- UI: menu & toolbar --------------------------------------------

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::menu::bar(ui, |ui| {
            ui.menu_button("File", |ui| {
                ui.menu_button("New", |ui| {
                    for (i, p) in doc::PRESETS.iter().enumerate() {
                        if ui.button(p.label).clicked() {
                            ui.close_menu();
                            self.request(Pending::New(i));
                        }
                    }
                });
                if ui.add(egui::Button::new("Open…").shortcut_text("Ctrl+O")).clicked() {
                    ui.close_menu();
                    self.request(Pending::Open);
                }
                if ui.button("Read from keyboard…").clicked() {
                    ui.close_menu();
                    self.request(Pending::Read);
                }
                if ui.add(egui::Button::new("Save").shortcut_text("Ctrl+S")).clicked() {
                    ui.close_menu();
                    self.save(false);
                }
                if ui.button("Save as…").clicked() {
                    ui.close_menu();
                    self.save(true);
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    ui.close_menu();
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("View", |ui| {
                ui.checkbox(&mut self.show_yaml, "YAML preview");
                ui.checkbox(&mut self.show_reference, "Key reference");
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Key reference").clicked() {
                    ui.close_menu();
                    self.show_reference = true;
                }
                ui.hyperlink_to("Action syntax (online)", "https://github.com/kriomant/ch57x-keyboard-tool/blob/master/doc/actions.md");
                if ui.button("About").clicked() {
                    ui.close_menu();
                    self.show_about = true;
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let busy = self.busy();
            if ui.button("✔ Validate").clicked() {
                self.validate();
            }
            let upload = ui
                .add_enabled(!busy, egui::Button::new(RichText::new("⬆ Upload to keyboard").strong()))
                .on_hover_text("Write all layers to the keyboard connected by USB cable");
            if upload.clicked() {
                self.upload();
            }
            let read = ui
                .add_enabled(!busy, egui::Button::new("⬇ Read from keyboard"))
                .on_hover_text("Load what is currently programmed (ch57x-1 / USB 1189:884x keyboards)");
            if read.clicked() {
                self.request(Pending::Read);
            }
            if ui.add_enabled(!busy, egui::Button::new("🔍 Scan devices")).clicked() {
                self.scan();
            }
            ui.separator();
            if self.tester.is_active() {
                if ui.button(RichText::new("⏹ Stop key test").color(flash_color())).clicked() {
                    self.stop_tester();
                }
            } else if ui
                .button("🎯 Test keys")
                .on_hover_text("Press keys on the macro pad and see which one it was")
                .clicked()
            {
                self.start_tester();
            }
            if ui.selectable_label(self.show_debug, "🐞 Debug").clicked() {
                self.show_debug = !self.show_debug;
            }
            if let Some(job) = &self.job {
                ui.spinner();
                ui.label(job.label.as_str());
            } else if self.read_rx.is_some() {
                ui.spinner();
                ui.label("Reading from keyboard");
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let name = self
                    .path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "untitled.yaml".to_string());
                let text = if self.dirty { format!("{name} ●") } else { name };
                ui.label(RichText::new(text).weak());
            });
        });
    }

    // ----- UI: left panel ---------------------------------------------------

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Keyboard");
        ui.add_space(4.0);

        egui::Grid::new("settings").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Model");
            let current = self.doc.model.map(|m| m.to_string()).unwrap_or_else(|| "Auto-detect".to_string());
            egui::ComboBox::from_id_salt("model")
                .selected_text(current)
                .width(150.0)
                .show_ui(ui, |ui| {
                    let mut model = self.doc.model;
                    ui.selectable_value(&mut model, None, "Auto-detect")
                        .on_hover_text("Detect from USB IDs. Fails if several models share the ID.");
                    for m in doc::MODELS {
                        ui.selectable_value(&mut model, Some(m), m.to_string()).on_hover_text(doc::model_hint(m));
                    }
                    if model != self.doc.model {
                        self.doc.model = model;
                        self.dirty = true;
                    }
                });
            ui.end_row();

            ui.label("Orientation");
            egui::ComboBox::from_id_salt("orientation")
                .selected_text(doc::orientation_label(self.doc.orientation))
                .width(150.0)
                .show_ui(ui, |ui| {
                    let mut o = self.doc.orientation;
                    for candidate in doc::ORIENTATIONS {
                        ui.selectable_value(&mut o, candidate, doc::orientation_label(candidate));
                    }
                    if o != self.doc.orientation {
                        self.doc.set_orientation(o);
                        self.dirty = true;
                        self.selected = Some(Slot::Button { row: 0, col: 0 });
                    }
                });
            ui.end_row();

            ui.label("Rows").on_hover_text("Counted in normal orientation (knobs on the right)");
            if ui.add(egui::DragValue::new(&mut self.doc.rows).range(1..=6)).changed() {
                self.dims_changed();
            }
            ui.end_row();

            ui.label("Columns").on_hover_text("Counted in normal orientation (knobs on the right)");
            if ui.add(egui::DragValue::new(&mut self.doc.columns).range(1..=6)).changed() {
                self.dims_changed();
            }
            ui.end_row();

            ui.label("Knobs");
            if ui.add(egui::DragValue::new(&mut self.doc.knobs).range(0..=4)).changed() {
                self.dims_changed();
            }
            ui.end_row();
        });

        ui.add_space(8.0);
        ui.separator();

        egui::CollapsingHeader::new("LED backlight").default_open(false).show(ui, |ui| {
            self.led_ui(ui);
        });

        egui::CollapsingHeader::new("Advanced USB options").default_open(false).show(ui, |ui| {
            ui.label(RichText::new("Leave empty unless auto-detection fails.").weak().small());
            egui::Grid::new("usb").num_columns(2).show(ui, |ui| {
                let fields: [(&str, &mut String, &str); 5] = [
                    ("Vendor ID", &mut self.usb.vendor_id, "0x1189"),
                    ("Product ID", &mut self.usb.product_id, "0x8890"),
                    ("Address", &mut self.usb.address, "bus:device"),
                    ("Endpoint", &mut self.usb.endpoint, "0x02"),
                    ("Interface", &mut self.usb.interface, "1"),
                ];
                for (label, value, hint) in fields {
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(110.0));
                    ui.end_row();
                }
            });
            if let Err(e) = self.usb.to_options() {
                ui.colored_label(error_color(), e);
            }
        });

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(4.0);
            ui.label(
                RichText::new(if cfg!(windows) {
                    "Windows: UsbDk must be installed."
                } else {
                    "Linux: run with sudo if USB access is denied."
                })
                .weak()
                .small(),
            );
            ui.label(RichText::new("Keyboard must be connected by USB cable to program it.").weak().small());
        });
    }

    fn led_ui(&mut self, ui: &mut egui::Ui) {
        let Some(model) = self.doc.model else {
            ui.label(RichText::new("Select a keyboard model above to configure LEDs.").weak());
            return;
        };
        match model {
            KeyboardModel::Ch57x_1 => {
                egui::Grid::new("led").num_columns(2).show(ui, |ui| {
                    ui.label("Layer");
                    egui::ComboBox::from_id_salt("led_layer")
                        .selected_text(format!("Layer {}", self.led.layer + 1))
                        .show_ui(ui, |ui| {
                            for l in 0..3u8 {
                                ui.selectable_value(&mut self.led.layer, l, format!("Layer {}", l + 1));
                            }
                        });
                    ui.end_row();

                    ui.label("Mode");
                    egui::ComboBox::from_id_salt("led_mode")
                        .selected_text(LED_MODES[self.led.mode])
                        .show_ui(ui, |ui| {
                            for (i, m) in LED_MODES.iter().enumerate() {
                                ui.selectable_value(&mut self.led.mode, i, *m);
                            }
                        });
                    ui.end_row();

                    if self.led.mode != 0 {
                        ui.label("Color");
                        egui::ComboBox::from_id_salt("led_color")
                            .selected_text(LED_COLORS[self.led.color])
                            .show_ui(ui, |ui| {
                                for (i, c) in LED_COLORS.iter().enumerate() {
                                    if *c == "white" && self.led.mode != 1 {
                                        continue;
                                    }
                                    ui.selectable_value(&mut self.led.color, i, *c);
                                }
                            });
                        ui.end_row();
                    }
                });
            }
            KeyboardModel::Ch57x_2 => {
                ui.horizontal(|ui| {
                    ui.label("Mode number");
                    ui.add(egui::DragValue::new(&mut self.led.mode_8890).range(0..=255));
                });
                ui.label(RichText::new("1 is usually “steady on”. Try others to find effects.").weak().small());
            }
            KeyboardModel::Ch57x_3 => {
                ui.label(RichText::new("LED control is not known for this model yet.").weak());
                return;
            }
        }
        if let Err(e) = self.led.args(model) {
            ui.colored_label(error_color(), e);
        }
        if ui.add_enabled(!self.busy(), egui::Button::new("💡 Apply LED mode")).clicked() {
            self.apply_led();
        }
    }

    // ----- UI: central keyboard view --------------------------------------

    fn layer_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for i in 0..self.doc.layers.len() {
                let bad = self.doc.invalid_count(i);
                let mut text = RichText::new(format!("Layer {}", i + 1));
                if bad > 0 {
                    text = text.color(error_color());
                }
                let tab = ui.selectable_label(self.layer == i, text);
                let tab = if bad > 0 { tab.on_hover_text(format!("{bad} invalid action(s)")) } else { tab };
                if tab.clicked() {
                    self.layer = i;
                }
            }
            ui.separator();
            let can_add = self.doc.layers.len() < MAX_LAYERS;
            if ui.add_enabled(can_add, egui::Button::new("➕ Add")).on_hover_text("Add an empty layer").clicked() {
                self.doc.layers.push(LayerDoc::default());
                self.doc.normalize();
                self.layer = self.doc.layers.len() - 1;
                self.dirty = true;
            }
            if ui.add_enabled(can_add, egui::Button::new("Duplicate")).on_hover_text("Copy this layer to a new one").clicked() {
                let copy = self.doc.layers[self.layer].clone();
                self.doc.layers.insert(self.layer + 1, copy);
                self.layer += 1;
                self.dirty = true;
            }
            let can_remove = self.doc.layers.len() > 1;
            if ui.add_enabled(can_remove, egui::Button::new("🗑 Remove")).on_hover_text("Delete this layer").clicked() {
                self.doc.layers.remove(self.layer);
                self.layer = self.layer.min(self.doc.layers.len() - 1);
                self.dirty = true;
            }
            if ui.button("Clear").on_hover_text("Unbind every key in this layer").clicked() {
                let layer = &mut self.doc.layers[self.layer];
                layer.buttons.iter_mut().flatten().for_each(String::clear);
                layer.knobs.iter_mut().flatten().for_each(String::clear);
                self.dirty = true;
            }
        });
    }

    fn keyboard_view(&mut self, ui: &mut egui::Ui) {
        let knobs_first = matches!(self.doc.orientation, Orientation::UpsideDown | Orientation::CounterClockwise);
        let horizontal = self.doc.orientation.is_horizontal();
        let has_knobs = self.doc.knobs > 0;

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                let body = |this: &mut Self, ui: &mut egui::Ui| {
                    if knobs_first && has_knobs {
                        this.knobs_view(ui, horizontal);
                        ui.add_space(12.0);
                    }
                    this.grid_view(ui);
                    if !knobs_first && has_knobs {
                        ui.add_space(12.0);
                        this.knobs_view(ui, horizontal);
                    }
                };
                if horizontal {
                    ui.horizontal_top(|ui| body(self, ui));
                } else {
                    ui.vertical(|ui| body(self, ui));
                }
            });
    }

    fn grid_view(&mut self, ui: &mut egui::Ui) {
        let (rows, cols) = self.doc.display_dims();
        egui::Grid::new("buttons").spacing([6.0, 6.0]).show(ui, |ui| {
            for row in 0..rows {
                for col in 0..cols {
                    let slot = Slot::Button { row, col };
                    let text = self.doc.slot(self.layer, slot).cloned().unwrap_or_default();
                    let flash = self.tester.flash_level(self.layer, slot);
                    if keycap(ui, &text, slot, self.selected == Some(slot), flash, KEY_SIZE).clicked() {
                        self.select(slot);
                    }
                }
                ui.end_row();
            }
        });
    }

    /// Knobs are listed left→right in horizontal orientations and
    /// top→bottom in vertical ones, the same as in the YAML file.
    fn knobs_view(&mut self, ui: &mut egui::Ui, horizontal: bool) {
        let draw = |this: &mut Self, ui: &mut egui::Ui| {
            for index in 0..this.doc.knobs as usize {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("Knob {}", index + 1)).strong());
                        for part in KnobPart::ALL {
                            let slot = Slot::Knob { index, part };
                            let text = this.doc.slot(this.layer, slot).cloned().unwrap_or_default();
                            ui.horizontal(|ui| {
                                ui.add_sized([40.0, KNOB_KEY_SIZE.y], egui::Label::new(RichText::new(part.short()).weak()));
                                let flash = this.tester.flash_level(this.layer, slot);
                                if keycap(ui, &text, slot, this.selected == Some(slot), flash, KNOB_KEY_SIZE).clicked() {
                                    this.select(slot);
                                }
                            });
                        }
                    });
                });
            }
        };
        if horizontal {
            ui.horizontal_top(|ui| draw(self, ui));
        } else {
            ui.vertical(|ui| draw(self, ui));
        }
    }

    // ----- UI: right panel (action editor) ---------------------------------

    fn editor_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Action");
        let Some(slot) = self.selected else {
            ui.label("Click a key or knob to edit its action.");
            return;
        };
        ui.label(RichText::new(format!("Layer {} · {}", self.layer + 1, slot.title())).weak());
        ui.add_space(4.0);

        let mut text = self.selected_text().unwrap_or_default();
        let edit = ui.add_enabled(
            !self.tester.window_active,
            egui::TextEdit::singleline(&mut text)
                .font(egui::TextStyle::Monospace)
                .hint_text("e.g. ctrl-c, volumeup, click")
                .desired_width(f32::INFINITY),
        );
        if self.focus_editor {
            edit.request_focus();
            self.focus_editor = false;
        }
        if edit.changed() {
            self.set_selected_text(text.clone());
        }

        match check_macro(&text) {
            Ok(None) => {
                ui.label(RichText::new("Not bound").weak());
            }
            Ok(Some(m)) => {
                ui.colored_label(ok_color(), format!("✔ {m}"));
            }
            Err(e) => {
                ui.colored_label(error_color(), format!("✖ {e}"));
            }
        }
        if ui.button("Clear").clicked() {
            self.set_selected_text(String::new());
        }

        ui.add_space(6.0);
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.builder_ui(ui);
        });
    }

    fn builder_ui(&mut self, ui: &mut egui::Ui) {
        // --- keys ---------------------------------------------------------
        egui::CollapsingHeader::new("⌨ Key or shortcut").default_open(true).show(ui, |ui| {
            ui.label("Modifiers");
            ui.horizontal_wrapped(|ui| {
                for (m, on) in &mut self.builder.modifiers {
                    ui.toggle_value(on, modifier_name(*m));
                }
            });

            ui.horizontal(|ui| {
                ui.label("Key");
                let selected = match (self.builder.custom_code, self.builder.key) {
                    (Some(c), _) => format!("<{c}>"),
                    (None, Some(k)) => k.to_string(),
                    (None, None) => "(none)".to_string(),
                };
                egui::ComboBox::from_id_salt("builder_key")
                    .selected_text(selected)
                    .height(320.0)
                    .show_ui(ui, |ui| {
                        let filter = self.builder.key_filter.to_ascii_lowercase();
                        if ui.selectable_label(self.builder.key.is_none() && self.builder.custom_code.is_none(), "(none)").clicked() {
                            self.builder.key = None;
                            self.builder.custom_code = None;
                        }
                        for k in WellKnownCode::iter() {
                            let name = k.to_string();
                            if !filter.is_empty() && !name.contains(&filter) {
                                continue;
                            }
                            if ui.selectable_label(self.builder.key == Some(k) && self.builder.custom_code.is_none(), name.as_str()).clicked() {
                                self.builder.key = Some(k);
                                self.builder.custom_code = None;
                            }
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label("Filter");
                ui.add(
                    egui::TextEdit::singleline(&mut self.builder.key_filter)
                        .hint_text("type to narrow the key list")
                        .desired_width(160.0),
                );
            });

            ui.horizontal(|ui| {
                let mut custom = self.builder.custom_code.is_some();
                if ui.checkbox(&mut custom, "Raw HID code").on_hover_text("For keys without a name, see USB HID usage tables").changed() {
                    self.builder.custom_code = if custom { Some(100) } else { None };
                }
                if let Some(code) = &mut self.builder.custom_code {
                    ui.add(egui::DragValue::new(code).range(0..=255));
                }
            });

            ui.horizontal(|ui| {
                ui.label("Delay");
                ui.add(egui::DragValue::new(&mut self.builder.delay).range(0..=6000).suffix(" ms"))
                    .on_hover_text("Delay between keys of a sequence (ch57x-1 only)");
            });

            let accord = self.builder.accord();
            ui.label(RichText::new(if accord.is_empty() { "—".to_string() } else { accord.clone() }).monospace());
            ui.horizontal(|ui| {
                if ui.add_enabled(!accord.is_empty(), egui::Button::new("Set")).on_hover_text("Replace the action").clicked() {
                    let value = if self.builder.delay > 0 {
                        format!("{{delay({})}}{accord}", self.builder.delay)
                    } else {
                        accord.clone()
                    };
                    self.set_selected_text(value);
                }
                if ui
                    .add_enabled(!accord.is_empty(), egui::Button::new("Append to sequence"))
                    .on_hover_text("Press this after the existing keys")
                    .clicked()
                {
                    self.append_to_selected(&accord);
                }
                if ui.button("Reset").clicked() {
                    for (_, on) in &mut self.builder.modifiers {
                        *on = false;
                    }
                    self.builder.key = None;
                    self.builder.custom_code = None;
                    self.builder.delay = 0;
                }
            });
        });

        // --- media ------------------------------------------------------
        egui::CollapsingHeader::new("🔊 Media key").default_open(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("builder_media")
                    .selected_text(media_name(self.builder.media))
                    .show_ui(ui, |ui| {
                        for m in MediaCode::iter() {
                            ui.selectable_value(&mut self.builder.media, m, media_name(m));
                        }
                    });
                if ui.button("Set").clicked() {
                    self.set_selected_text(media_name(self.builder.media).to_string());
                }
            });
            ui.label(RichText::new("Media keys can't be combined with other keys.").weak().small());
        });

        // --- mouse --------------------------------------------------------
        egui::CollapsingHeader::new("🖱 Mouse").default_open(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                let b = &mut self.builder;
                ui.selectable_value(&mut b.mouse_kind, MouseKind::Click, "Click");
                ui.selectable_value(&mut b.mouse_kind, MouseKind::Wheel, "Wheel");
                ui.selectable_value(&mut b.mouse_kind, MouseKind::Move, "Move");
                ui.selectable_value(&mut b.mouse_kind, MouseKind::Drag, "Drag");
            });
            let kind = self.builder.mouse_kind;
            if matches!(kind, MouseKind::Click | MouseKind::Drag) {
                ui.horizontal(|ui| {
                    for (i, name) in MOUSE_BUTTONS.iter().enumerate() {
                        ui.toggle_value(&mut self.builder.mouse_buttons[i], *name);
                    }
                });
            }
            if kind == MouseKind::Wheel {
                ui.horizontal(|ui| {
                    ui.label("Amount");
                    ui.add(egui::DragValue::new(&mut self.builder.wheel).range(-127..=127))
                        .on_hover_text("Positive scrolls up, negative scrolls down");
                });
            }
            if matches!(kind, MouseKind::Move | MouseKind::Drag) {
                ui.horizontal(|ui| {
                    ui.label("X");
                    ui.add(egui::DragValue::new(&mut self.builder.dx).range(-127..=127));
                    ui.label("Y");
                    ui.add(egui::DragValue::new(&mut self.builder.dy).range(-127..=127));
                });
            }
            ui.horizontal(|ui| {
                ui.label("Hold");
                egui::ComboBox::from_id_salt("mouse_mod")
                    .selected_text(MOUSE_MODIFIERS[self.builder.mouse_modifier])
                    .show_ui(ui, |ui| {
                        for (i, name) in MOUSE_MODIFIERS.iter().enumerate() {
                            ui.selectable_value(&mut self.builder.mouse_modifier, i, *name);
                        }
                    });
            });
            let action = self.builder.mouse();
            ui.label(RichText::new(&action).monospace());
            if ui.button("Set").clicked() {
                self.set_selected_text(action);
            }
        });

        ui.add_space(8.0);
        ui.label(RichText::new("Syntax tips").strong());
        ui.label(RichText::new(
            "• Combination: ctrl-shift-a\n\
             • Sequence (≤5 keys on most models): h,e,l,l,o\n\
             • Raw HID code: <101>\n\
             • Mouse: click, rclick, wheelup, move(5,0)\n\
             • Media: play, next, volumeup, mute"
        ).small());
    }

    // ----- windows ------------------------------------------------------------

    fn tester_banner(&mut self, ui: &mut egui::Ui, source: Source) {
        egui::Frame::group(ui.style())
            .stroke(Stroke::new(1.5_f32, flash_color()))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    let what = match source {
                        Source::Window => "Key test: press keys on the macro pad (keep this window focused). Editing is paused.",
                        Source::Usb => "USB monitor: press keys, turn knobs. The keyboard doesn't type while this runs.",
                    };
                    ui.label(RichText::new(what).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("⏹ Stop").clicked() {
                            self.stop_tester();
                        }
                    });
                });
                let last = self.tester.last.clone().unwrap_or_else(|| "Waiting for a key press…".to_string());
                ui.label(RichText::new(last).monospace().size(15.0));
                if source == Source::Window {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} input event(s) received. Nothing appears? {}",
                                self.tester.window_events,
                                if MEDIA_KEYS_AVAILABLE {
                                    "Shortcuts Windows itself uses (e.g. Print Screen) never reach this window."
                                } else {
                                    "Media keys and shortcuts your desktop uses (common on Wayland) never reach this window."
                                }
                            ))
                            .weak()
                            .small(),
                        );
                        if ui
                            .small_button("Use USB raw HID instead")
                            .on_hover_text("Reads the keyboard directly; sees every key, knob and media key")
                            .clicked()
                        {
                            self.tester.stop();
                            self.tester.source = Source::Usb;
                            self.start_tester();
                        }
                    });
                }
            });
    }

    fn debug_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_debug;
        egui::Window::new("🐞 Debug").open(&mut open).default_size([760.0, 460.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.debug_tab, DebugTab::Input, "Input monitor");
                ui.selectable_value(&mut self.debug_tab, DebugTab::Packets, "Packets");
            });
            ui.separator();
            match self.debug_tab {
                DebugTab::Input => self.debug_input_ui(ui),
                DebugTab::Packets => self.debug_packets_ui(ui),
            }
        });
        self.show_debug = open;
    }

    fn debug_input_ui(&mut self, ui: &mut egui::Ui) {
        let running = self.tester.is_active();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!running, |ui| {
                ui.radio_value(&mut self.tester.source, Source::Window, "This window");
                ui.radio_value(&mut self.tester.source, Source::Usb, "USB raw HID");
            });
            if running {
                if ui.button("⏹ Stop").clicked() {
                    self.stop_tester();
                }
            } else if ui.button("▶ Start").clicked() {
                self.start_tester();
            }
            ui.separator();
            ui.checkbox(&mut self.tester.follow_layer, "Follow layer")
                .on_hover_text("Switch to the layer of the pressed key");
            ui.checkbox(&mut self.tester.show_empty, "Show releases/unknown");
            if ui.button("Clear").clicked() {
                self.tester.history.clear();
            }
            if ui.button("📋 Copy").clicked() {
                let text: String = self
                    .tester
                    .history
                    .iter()
                    .map(|e| format!("{:9.3}\t{}\t{}\t{}\t{}\t{}\n", e.time, e.source.label(), e.kind, e.raw, e.decoded, e.matched))
                    .collect();
                ui.ctx().copy_text(text);
            }
        });
        ui.label(
            RichText::new(match self.tester.source {
                Source::Window => if MEDIA_KEYS_AVAILABLE {
                    "Reads key presses this window receives, plus the keyboard's media keys via Windows Raw Input. No setup needed."
                } else {
                    "Reads key presses this window receives. No setup needed; media keys and mouse actions are not visible."
                },
                Source::Usb => "Reads raw HID reports straight from the keyboard (needs the same USB access as uploading). \
                                The keyboard is detached from the OS while monitoring. Decoding is best-effort; raw bytes are always shown.",
            })
            .weak()
            .small(),
        );
        ui.separator();

        egui::ScrollArea::both().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            egui::Grid::new("debug_events").striped(true).num_columns(6).spacing([12.0, 2.0]).show(ui, |ui| {
                for h in ["Time", "Src", "Type", "Raw report", "Decoded", "Key"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for e in &self.tester.history {
                    ui.label(RichText::new(format!("{:.3}", e.time)).monospace().weak());
                    ui.label(e.source.label());
                    ui.label(e.kind);
                    ui.label(RichText::new(&e.raw).monospace());
                    ui.label(RichText::new(&e.decoded).monospace());
                    if e.matched.is_empty() || e.matched == "—" {
                        ui.label(RichText::new("—").weak());
                    } else {
                        ui.colored_label(ok_color(), e.matched.as_str());
                    }
                    ui.end_row();
                }
            });
        });
    }

    fn debug_packets_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("⟳ Generate").on_hover_text("Render packets for the current mapping").clicked() {
                self.generate_packets();
            }
            if let Some(Ok(groups)) = &self.packets {
                if ui.button("📋 Copy all").clicked() {
                    let mut text = String::new();
                    for g in groups {
                        text.push_str(&g.title);
                        text.push('\n');
                        for chunk in g.bytes.chunks(64) {
                            text.push_str("  ");
                            text.push_str(&hex(chunk, true));
                            text.push('\n');
                        }
                    }
                    ui.ctx().copy_text(text);
                }
                let total: usize = groups.iter().map(|g| g.bytes.len()).sum();
                ui.label(RichText::new(format!("{} bindings, {} messages", groups.len(), total / 64)).weak());
            }
        });
        ui.label(
            RichText::new(
                "Exactly what “Upload” writes (after one initial 64-byte zero message), without touching the device. \
                 Button/knob numbers are physical and 0-based. Regenerate after editing.",
            )
            .weak()
            .small(),
        );
        if let Some(responses) = &self.last_read {
            egui::CollapsingHeader::new(format!("Last read from keyboard ({} answers)", responses.len()))
                .default_open(self.packets.is_none())
                .show(ui, |ui| {
                    if ui.button("📋 Copy").clicked() {
                        let text: String = responses.iter().map(|r| format!("{}\n", hex(r, true))).collect();
                        ui.ctx().copy_text(text);
                    }
                    egui::ScrollArea::vertical().id_salt("read_raw").max_height(200.0).show(ui, |ui| {
                        for r in responses {
                            ui.label(RichText::new(hex(r, true)).monospace().small());
                        }
                    });
                });
        }
        ui.separator();
        match &self.packets {
            None => {
                ui.label("Press Generate.");
            }
            Some(Err(e)) => {
                ui.colored_label(error_color(), e.as_str());
            }
            Some(Ok(groups)) => {
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    for g in groups {
                        ui.label(RichText::new(&g.title).strong());
                        for (i, chunk) in g.bytes.chunks(64).enumerate() {
                            ui.label(RichText::new(format!("  #{i:<2} {}", hex(chunk, true))).monospace().small());
                        }
                        ui.add_space(4.0);
                    }
                });
            }
        }
    }

    fn yaml_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_yaml;
        egui::Window::new("YAML preview").open(&mut open).default_size([460.0, 520.0]).show(ctx, |ui| {
            let yaml = self.doc.to_yaml();
            if ui.button("📋 Copy").clicked() {
                ctx.copy_text(yaml.clone());
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut yaml.as_str())
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
        });
        self.show_yaml = open;
    }

    fn reference_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_reference;
        let mut insert: Option<String> = None;
        egui::Window::new("Key reference").open(&mut open).default_size([520.0, 520.0]).show(ctx, |ui| {
            ui.label(RichText::new("Click a name to append it to the selected key's sequence.").weak());
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(RichText::new("Modifiers").strong());
                ui.horizontal_wrapped(|ui| {
                    for m in Modifier::iter() {
                        let names = m.get_serializations().join(" / ");
                        if ui.small_button(names).clicked() {
                            insert = Some(modifier_name(m).to_string());
                        }
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Keys").strong());
                ui.horizontal_wrapped(|ui| {
                    for k in WellKnownCode::iter() {
                        let name = k.to_string();
                        if ui.small_button(name.as_str()).clicked() {
                            insert = Some(name);
                        }
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Media keys").strong());
                ui.horizontal_wrapped(|ui| {
                    for m in MediaCode::iter() {
                        if ui.small_button(m.get_serializations().join(" / ")).clicked() {
                            insert = Some(media_name(m).to_string());
                        }
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Mouse").strong());
                ui.horizontal_wrapped(|ui| {
                    for s in ["click", "rclick", "mclick", "wheelup", "wheeldown", "wheel(-100)", "click(left+right)", "move(5,0)", "drag(left,0,5)"] {
                        if ui.small_button(s).clicked() {
                            insert = Some(s.to_string());
                        }
                    }
                });
            });
        });
        self.show_reference = open;
        if let Some(s) = insert {
            self.append_to_selected(&s);
        }
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_about;
        egui::Window::new("About").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.heading("CH57x Keyboard Configurator");
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label("Graphical front-end for ch57x-keyboard-tool.");
            ui.hyperlink("https://github.com/kriomant/ch57x-keyboard-tool");
            ui.label(RichText::new("MIT OR Apache-2.0").weak());
        });
        self.show_about = open;
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(action) = self.pending else { return };
        let mut decision: Option<bool> = None;
        egui::Window::new("Unsaved changes")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("The current mapping has unsaved changes.");
                ui.horizontal(|ui| {
                    if ui.button("Save first").clicked() {
                        self.save(false);
                        decision = Some(!self.dirty);
                    }
                    if ui.button("Discard").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        self.pending = None;
                    }
                });
            });
        if let Some(go) = decision {
            self.pending = None;
            if go {
                self.dirty = false;
                self.perform(action);
                if matches!(action, Pending::Quit) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let save = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
        let open = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
        if ctx.input_mut(|i| i.consume_shortcut(&save)) {
            self.save(false);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&open)) {
            self.request(Pending::Open);
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_job();
        self.poll_read();

        // Key tester must see input before any widget does.
        let follow_window = self.tester.capture_window(ctx, &self.doc, self.layer);
        let (notes, follow_usb) = self.tester.poll_usb(&self.doc, self.layer);
        for note in notes {
            match note {
                Note::Info(t) => self.info(t),
                Note::Error(t) => self.error(t),
            }
        }
        if let Some(layer) = follow_window.or(follow_usb) {
            if layer < self.doc.layers.len() {
                self.layer = layer;
            }
        }
        // Only animate while a key is highlighted; new input wakes the UI
        // by itself (window events, or the monitor thread).
        if self.tester.has_flashes() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        self.shortcuts(ctx);
        self.handle_close(ctx);

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            self.menu_bar(ui);
            ui.add_space(2.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });

        egui::TopBottomPanel::bottom("log")
            .resizable(true)
            .default_height(130.0)
            .min_height(60.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Log").strong());
                    if ui.small_button("Clear").clicked() {
                        self.log.clear();
                    }
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log {
                            let color = match line.level {
                                Level::Info => ui.visuals().text_color(),
                                Level::Ok => ok_color(),
                                Level::Warn => warn_color(),
                                Level::Error => error_color(),
                            };
                            ui.label(RichText::new(&line.text).color(color).monospace());
                        }
                    });
            });

        egui::SidePanel::left("settings")
            .resizable(true)
            .default_width(250.0)
            .show(ctx, |ui| self.settings_panel(ui));

        egui::SidePanel::right("editor")
            .resizable(true)
            .default_width(320.0)
            .show(ctx, |ui| self.editor_panel(ui));

        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(source) = self.tester.active_source() {
                self.tester_banner(ui, source);
                ui.add_space(6.0);
            }
            self.layer_tabs(ui);
            ui.add_space(8.0);
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                self.keyboard_view(ui);
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Click a key or a knob action, then type the action or use the builder on the right.")
                        .weak(),
                );
            });
        });

        self.yaml_window(ctx);
        self.debug_window(ctx);
        self.reference_window(ctx);
        self.about_window(ctx);
        self.confirm_window(ctx);
    }
}

/// Draws one key. Shows the (possibly truncated) action, highlights
/// selection and marks invalid actions with a red border.
fn keycap(ui: &mut egui::Ui, text: &str, slot: Slot, selected: bool, flash: f32, size: Vec2) -> egui::Response {
    let trimmed = text.trim();
    let check = check_macro(trimmed);
    let max_chars = if size.x > 90.0 { 12 } else { 9 };
    let label = if trimmed.is_empty() {
        RichText::new("—").weak()
    } else {
        RichText::new(truncate(trimmed, max_chars)).monospace()
    };

    let visuals = ui.visuals();
    let mut button = egui::Button::new(label).min_size(size);
    if selected {
        button = button.fill(visuals.selection.bg_fill);
    }
    button = match (&check, selected) {
        (Err(_), _) => button.stroke(Stroke::new(2.0_f32, error_color())),
        (Ok(_), true) => button.stroke(visuals.selection.stroke),
        _ => button,
    };
    if flash > 0.0 {
        let base = if selected { visuals.selection.bg_fill } else { visuals.widgets.inactive.weak_bg_fill };
        button = button
            .fill(mix(base, flash_color(), flash))
            .stroke(Stroke::new(2.0_f32 + flash, flash_color()));
    }

    let response = ui.add(button);
    let hover = match check {
        Ok(None) => format!("{}\nNot bound", slot.title()),
        Ok(Some(_)) => format!("{}\n{trimmed}", slot.title()),
        Err(e) => format!("{}\n{trimmed}\n✖ {e}", slot.title()),
    };
    response.on_hover_text(hover)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

fn platform_hint(error: &str) -> Option<&'static str> {
    let e = error.to_ascii_lowercase();
    if cfg!(target_os = "linux") && (e.contains("access denied") || e.contains("insufficient permissions")) {
        return Some(
            "Hint: your user may not access USB devices directly. Start the GUI with `sudo ch57x-keyboard-gui` \
             (on Wayland: `sudo -E ch57x-keyboard-gui`).",
        );
    }
    if cfg!(windows) && (e.contains("not supported") || e.contains("not found") || e.contains("entity")) {
        return Some("Hint: on Windows install UsbDk (https://github.com/daynix/UsbDk/releases) and replug the keyboard.");
    }
    if e.contains("several different models") {
        return Some("Hint: select the keyboard model in the left panel instead of Auto-detect.");
    }
    None
}
