//! Key tester: shows which key of the macro pad was pressed by comparing
//! what the computer receives with the actions in the mapping.
//!
//! Two sources are supported:
//! * this window's keyboard input — works everywhere without any setup,
//!   but only sees regular keys (no media keys, no mouse actions);
//! * raw USB HID reports read directly from the keyboard — sees
//!   everything, including raw bytes, but takes the keyboard away from the
//!   OS while running.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use ch57x_keyboard_tool::config::KeyboardModel;
use ch57x_keyboard_tool::keyboard::WellKnownCode;
use ch57x_keyboard_tool::monitor::{MEDIA_KEYS_AVAILABLE, Monitor, MonitorMessage, Observed, hex};
use ch57x_keyboard_tool::options::DevelOptions;
use eframe::egui;

use crate::doc::{Doc, Slot, check_macro};

/// How long a pressed key stays highlighted.
const FLASH: Duration = Duration::from_millis(900);
/// Max gap between events of one sequence macro (keyboard sends them fast).
const SEQUENCE_GAP: Duration = Duration::from_millis(500);
const HISTORY_LIMIT: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Window,
    Usb,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Window => "window",
            Source::Usb => "USB",
        }
    }
}

pub struct Entry {
    pub time: f32,
    pub source: Source,
    pub raw: String,
    pub kind: &'static str,
    pub decoded: String,
    pub matched: String,
}

pub enum Note {
    Info(String),
    Error(String),
}

pub struct Tester {
    pub source: Source,
    pub window_active: bool,
    pub follow_layer: bool,
    pub show_empty: bool,
    pub history: Vec<Entry>,
    pub last: Option<String>,
    /// Input events received by the window test since it started.
    pub window_events: usize,
    monitor: Option<Monitor>,
    /// The monitor is the Windows media key listener of the window test,
    /// not the USB monitor.
    monitor_is_media: bool,
    rx: Option<Receiver<MonitorMessage>>,
    started: Instant,
    recent: Vec<(Instant, Observed)>,
    flashes: Vec<(usize, Slot, Instant)>,
}

impl Default for Tester {
    fn default() -> Self {
        Self {
            source: Source::Window,
            window_active: false,
            follow_layer: true,
            show_empty: false,
            history: Vec::new(),
            last: None,
            window_events: 0,
            monitor: None,
            monitor_is_media: false,
            rx: None,
            started: Instant::now(),
            recent: Vec::new(),
            flashes: Vec::new(),
        }
    }
}

impl Tester {
    pub fn is_active(&self) -> bool {
        self.window_active || self.usb_running()
    }

    pub fn usb_running(&self) -> bool {
        self.monitor.is_some() && !self.monitor_is_media
    }

    pub fn active_source(&self) -> Option<Source> {
        if self.window_active {
            Some(Source::Window)
        } else if self.usb_running() {
            Some(Source::Usb)
        } else {
            None
        }
    }

    /// Starts the window test. On Windows this also listens for the
    /// keyboard's media keys, which never reach the window itself.
    pub fn start_window(&mut self, devel: DevelOptions, ctx: &egui::Context) {
        self.stop_usb();
        if MEDIA_KEYS_AVAILABLE {
            self.attach(ctx, |tx| Monitor::start_media_keys(devel, tx));
            self.monitor_is_media = true;
        }
        self.window_active = true;
        self.window_events = 0;
        self.recent.clear();
        self.last = None;
    }

    pub fn start_usb(&mut self, devel: DevelOptions, model: Option<KeyboardModel>, ctx: &egui::Context) {
        self.window_active = false;
        self.stop_usb();
        self.attach(ctx, |tx| Monitor::start(devel, model, tx));
        self.monitor_is_media = false;
        self.recent.clear();
        self.last = None;
    }

    fn attach(&mut self, ctx: &egui::Context, start: impl FnOnce(mpsc::Sender<MonitorMessage>) -> Monitor) {
        let (tx, monitor_rx) = mpsc::channel();
        self.monitor = Some(start(tx));

        // Forward messages and wake the UI for each one, so the GUI doesn't
        // have to poll. Ends when the monitor thread drops its sender.
        let (forward_tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for message in monitor_rx {
                if forward_tx.send(message).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        self.rx = Some(rx);
    }

    pub fn stop(&mut self) {
        self.window_active = false;
        self.stop_usb();
    }

    fn stop_usb(&mut self) {
        if let Some(mut monitor) = self.monitor.take() {
            monitor.stop();
        }
        self.rx = None;
    }

    /// Highlight intensity 0..=1 for a key.
    pub fn flash_level(&self, layer: usize, slot: Slot) -> f32 {
        let now = Instant::now();
        self.flashes
            .iter()
            .filter(|(l, s, _)| *l == layer && *s == slot)
            .map(|(_, _, t)| 1.0 - (now.duration_since(*t).as_secs_f32() / FLASH.as_secs_f32()))
            .fold(0.0_f32, f32::max)
            .clamp(0.0, 1.0)
    }

    pub fn has_flashes(&self) -> bool {
        !self.flashes.is_empty()
    }

    /// Reads (and swallows) keyboard input of the window while the window
    /// test is active. Must be called before any widget is drawn so typed
    /// keys don't edit anything. Returns a layer to switch to, if any.
    pub fn capture_window(&mut self, ctx: &egui::Context, doc: &Doc, current_layer: usize) -> Option<usize> {
        self.expire();
        if !self.window_active {
            return None;
        }
        let captured: Vec<Captured> = ctx.input_mut(|i| {
            let current = modifier_bits(&i.modifiers);
            let mut out = Vec::new();
            for e in &i.events {
                match e {
                    // Key-repeat flag is ignored on purpose: egui marks a
                    // press as repeat if it missed the release, which would
                    // hide every later press of that key.
                    egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } => {
                        let k = (*physical_key).unwrap_or(*key);
                        let raw = format!("key {}{}", k.name(), describe_modifiers(modifiers));
                        out.push(match egui_key_to_hid(k) {
                            Some(code) => Captured::Event(
                                Observed::Key { modifiers: modifier_bits(modifiers), code: Some(code) },
                                raw,
                            ),
                            None => Captured::Unmapped(raw),
                        });
                    }
                    // egui turns clipboard shortcuts into these instead of key
                    // events (Paste only arrives if the clipboard isn't empty).
                    egui::Event::Copy => out.push(Captured::Event(clipboard_key(current, WellKnownCode::C), "copy".into())),
                    egui::Event::Cut => out.push(Captured::Event(clipboard_key(current, WellKnownCode::X), "cut".into())),
                    egui::Event::Paste(_) => {
                        out.push(Captured::Event(clipboard_key(current, WellKnownCode::V), "paste".into()))
                    }
                    egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => {
                        let dir: i8 = if delta.y > 0.0 { 1 } else { -1 };
                        out.push(Captured::Event(Observed::Wheel(dir), format!("mouse wheel {:+.1}", delta.y)));
                    }
                    _ => {}
                }
            }
            // Swallow keyboard input so it doesn't trigger shortcuts or
            // edit anything. Mouse wheel is left alone so scrolling works.
            i.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                )
            });
            out
        });

        let mut follow = None;
        for c in captured {
            self.window_events += 1;
            match c {
                Captured::Event(obs, raw) => {
                    let (matched, layer) = self.observe(obs, doc, current_layer);
                    self.push_entry(Source::Window, raw, "key", obs.describe(), matched);
                    follow = layer.or(follow);
                }
                Captured::Unmapped(raw) => {
                    self.last = Some(format!("{raw} — no config name for this key"));
                    self.push_entry(Source::Window, raw, "key", "?".to_string(), String::new());
                }
            }
        }
        follow
    }

    /// Processes messages from the USB monitor. Returns log notes and a
    /// layer to switch to, if any.
    pub fn poll_usb(&mut self, doc: &Doc, current_layer: usize) -> (Vec<Note>, Option<usize>) {
        let mut notes = Vec::new();
        let mut follow = None;
        let Some(rx) = &self.rx else { return (notes, follow) };
        let messages: Vec<MonitorMessage> = rx.try_iter().collect();

        for message in messages {
            match message {
                MonitorMessage::Started(lines) => {
                    if !self.monitor_is_media {
                        notes.push(Note::Info("USB monitor started. The keyboard won't type while it runs.".into()));
                    }
                    notes.extend(lines.into_iter().map(Note::Info));
                }
                MonitorMessage::Report(report) => {
                    let (source, raw) = match &report.device {
                        Some(device) => {
                            self.window_events += 1;
                            (Source::Window, format!("{device}: {}", hex(&report.data, false)))
                        }
                        None => (
                            Source::Usb,
                            format!("if{} ep{:02x}: {}", report.interface, report.endpoint, hex(&report.data, false)),
                        ),
                    };
                    if report.events.is_empty() {
                        if self.show_empty {
                            let decoded = if report.kind == "unknown" { "?".to_string() } else { "(release)".to_string() };
                            self.push_entry(source, raw, report.kind, decoded, String::new());
                        }
                        continue;
                    }
                    for obs in report.events {
                        let (matched, layer) = self.observe(obs, doc, current_layer);
                        self.push_entry(source, raw.clone(), report.kind, obs.describe(), matched);
                        follow = layer.or(follow);
                    }
                }
                MonitorMessage::Stopped(error) => {
                    let what = if self.monitor_is_media { "Media key listener" } else { "USB monitor" };
                    self.monitor = None;
                    self.rx = None;
                    match error {
                        Some(e) => notes.push(Note::Error(format!("{what} stopped: {e}"))),
                        None => notes.push(Note::Info(format!("{what} stopped."))),
                    }
                    break;
                }
            }
        }
        (notes, follow)
    }

    fn push_entry(&mut self, source: Source, raw: String, kind: &'static str, decoded: String, matched: String) {
        let time = self.started.elapsed().as_secs_f32();
        self.history.push(Entry { time, source, raw, kind, decoded, matched });
        if self.history.len() > HISTORY_LIMIT {
            self.history.drain(..HISTORY_LIMIT / 4);
        }
    }

    fn expire(&mut self) {
        let now = Instant::now();
        self.flashes.retain(|(_, _, t)| now.duration_since(*t) < FLASH);
    }

    /// Records an event and finds keys whose action ends with it.
    /// Returns a description of matched keys and a layer to follow.
    fn observe(&mut self, obs: Observed, doc: &Doc, current_layer: usize) -> (String, Option<usize>) {
        let now = Instant::now();
        self.recent.push((now, obs));
        if self.recent.len() > 16 {
            self.recent.remove(0);
        }

        let mut best: Vec<(usize, Slot)> = Vec::new();
        let mut best_len = 0;
        for (layer_idx, _) in doc.layers.iter().enumerate() {
            for slot in doc.slots(layer_idx) {
                let Some(text) = doc.slot(layer_idx, slot) else { continue };
                let Ok(Some(m)) = check_macro(text) else { continue };
                let expected = Observed::from_macro(&m);
                let n = expected.len();
                if n == 0 || n > self.recent.len() || n < best_len {
                    continue;
                }
                let tail = &self.recent[self.recent.len() - n..];
                let same = expected.iter().zip(tail).all(|(e, (_, o))| e.matches(o));
                let tight = tail.windows(2).all(|w| w[1].0.duration_since(w[0].0) <= SEQUENCE_GAP);
                if same && tight {
                    if n > best_len {
                        best.clear();
                        best_len = n;
                    }
                    best.push((layer_idx, slot));
                }
            }
        }

        if best.is_empty() {
            let text = format!("{} — no key has this action", obs.describe());
            self.last = Some(text);
            return ("—".to_string(), None);
        }

        for (layer, slot) in &best {
            self.flashes.push((*layer, *slot, now));
        }
        let names: Vec<String> = best
            .iter()
            .map(|(layer, slot)| format!("Layer {} · {}", layer + 1, slot.title()))
            .collect();
        let matched = names.join("  /  ");
        self.last = Some(format!("{} → {matched}", obs.describe()));

        let follow = if self.follow_layer && !best.iter().any(|(l, _)| *l == current_layer) {
            Some(best[0].0)
        } else {
            None
        };
        (matched, follow)
    }
}

enum Captured {
    Event(Observed, String),
    Unmapped(String),
}

fn clipboard_key(modifiers: u8, key: WellKnownCode) -> Observed {
    // Clipboard events imply Ctrl (Cmd on macOS) even if modifier state
    // lags behind.
    let ctrl = if cfg!(target_os = "macos") { 0x08 } else { 0x01 };
    Observed::Key { modifiers: modifiers | ctrl, code: Some(key as u8) }
}

fn describe_modifiers(m: &egui::Modifiers) -> String {
    let mut s = String::new();
    for (on, name) in [(m.ctrl, "ctrl"), (m.shift, "shift"), (m.alt, "alt"), (m.mac_cmd, "cmd")] {
        if on {
            s.push_str(" +");
            s.push_str(name);
        }
    }
    s
}

fn modifier_bits(m: &egui::Modifiers) -> u8 {
    (m.ctrl as u8) | ((m.shift as u8) << 1) | ((m.alt as u8) << 2) | ((m.mac_cmd as u8) << 3)
}

/// Maps egui's (physical) key to a HID usage code.
fn egui_key_to_hid(k: egui::Key) -> Option<u8> {
    use WellKnownCode as W;
    use egui::Key as K;
    let w = match k {
        K::A => W::A,
        K::B => W::B,
        K::C => W::C,
        K::D => W::D,
        K::E => W::E,
        K::F => W::F,
        K::G => W::G,
        K::H => W::H,
        K::I => W::I,
        K::J => W::J,
        K::K => W::K,
        K::L => W::L,
        K::M => W::M,
        K::N => W::N,
        K::O => W::O,
        K::P => W::P,
        K::Q => W::Q,
        K::R => W::R,
        K::S => W::S,
        K::T => W::T,
        K::U => W::U,
        K::V => W::V,
        K::W => W::W,
        K::X => W::X,
        K::Y => W::Y,
        K::Z => W::Z,
        K::Num0 => W::N0,
        K::Num1 => W::N1,
        K::Num2 => W::N2,
        K::Num3 => W::N3,
        K::Num4 => W::N4,
        K::Num5 => W::N5,
        K::Num6 => W::N6,
        K::Num7 => W::N7,
        K::Num8 => W::N8,
        K::Num9 => W::N9,
        K::F1 => W::F1,
        K::F2 => W::F2,
        K::F3 => W::F3,
        K::F4 => W::F4,
        K::F5 => W::F5,
        K::F6 => W::F6,
        K::F7 => W::F7,
        K::F8 => W::F8,
        K::F9 => W::F9,
        K::F10 => W::F10,
        K::F11 => W::F11,
        K::F12 => W::F12,
        K::F13 => W::F13,
        K::F14 => W::F14,
        K::F15 => W::F15,
        K::F16 => W::F16,
        K::F17 => W::F17,
        K::F18 => W::F18,
        K::F19 => W::F19,
        K::F20 => W::F20,
        K::F21 => W::F21,
        K::F22 => W::F22,
        K::F23 => W::F23,
        K::F24 => W::F24,
        K::Enter => W::Enter,
        K::Escape => W::Escape,
        K::Backspace => W::Backspace,
        K::Tab => W::Tab,
        K::Space => W::Space,
        K::Minus => W::Minus,
        K::Equals => W::Equal,
        K::OpenBracket => W::LeftBracket,
        K::CloseBracket => W::RightBracket,
        K::Backslash => W::Backslash,
        K::Semicolon => W::Semicolon,
        K::Quote => W::Quote,
        K::Backtick => W::Grave,
        K::Comma => W::Comma,
        K::Period => W::Dot,
        K::Slash => W::Slash,
        K::Insert => W::Insert,
        K::Home => W::Home,
        K::PageUp => W::PageUp,
        K::Delete => W::Delete,
        K::End => W::End,
        K::PageDown => W::PageDown,
        K::ArrowRight => W::Right,
        K::ArrowLeft => W::Left,
        K::ArrowDown => W::Down,
        K::ArrowUp => W::Up,
        _ => return None,
    };
    Some(w as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::KnobPart;

    #[test]
    fn matches_keys_and_sequences() {
        let mut doc = Doc::new(1, 3, 1, 2);
        doc.layers[0].buttons[0][0] = "ctrl-c".into();
        doc.layers[0].buttons[0][1] = "h,i".into();
        doc.layers[1].buttons[0][2] = "i".into();
        doc.layers[0].knobs[0][KnobPart::Cw as usize] = "wheeldown".into();

        let mut t = Tester::default();
        let key = |m, c: WellKnownCode| Observed::Key { modifiers: m, code: Some(c as u8) };

        let (m, follow) = t.observe(key(1, WellKnownCode::C), &doc, 0);
        assert!(m.contains("row 1, column 1"), "{m}");
        assert_eq!(follow, None);

        t.observe(key(0, WellKnownCode::H), &doc, 0);
        let (m, _) = t.observe(key(0, WellKnownCode::I), &doc, 0);
        assert!(m.contains("Layer 1") && m.contains("column 2"), "sequence wins: {m}");

        // Single "i" lives in layer 2 only.
        t.recent.clear();
        let (m, follow) = t.observe(key(0, WellKnownCode::I), &doc, 0);
        assert!(m.contains("Layer 2"), "{m}");
        assert_eq!(follow, Some(1));

        let (m, _) = t.observe(Observed::Wheel(-1), &doc, 0);
        assert!(m.contains("Knob 1"), "{m}");
        assert!(t.flash_level(0, Slot::Knob { index: 0, part: KnobPart::Cw }) > 0.5);
    }
}
