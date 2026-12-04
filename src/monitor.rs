//! Diagnostics: reading HID input reports the keyboard sends to the
//! computer, and turning them into events which can be compared with the
//! configured mapping.
//!
//! While monitoring, the keyboard's HID interfaces are claimed by this
//! program, so key presses are *not* delivered to the operating system.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use rusb::{Direction, TransferType};
use strum::{EnumMessage as _, IntoEnumIterator as _};

use crate::config::KeyboardModel;
use crate::keyboard::{Macro, MediaCode, Modifier, MouseAction, MouseEvent, WellKnownCode, KeyboardEvent};
use crate::options::DevelOptions;

/// Something the keyboard did, as seen by the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    /// Key press with modifiers (HID modifier bits), `code` is a HID usage
    /// code or `None` for modifier-only presses.
    Key { modifiers: u8, code: Option<u8> },
    /// Consumer-control (media) usage code.
    Media(u16),
    /// Mouse buttons (bit 0 = left, 1 = right, 2 = middle).
    Click(u8),
    Wheel(i8),
    Move(i8, i8),
}

impl Observed {
    /// Events a macro is expected to produce, in order.
    pub fn from_macro(m: &Macro) -> Vec<Observed> {
        match m {
            Macro::Keyboard(KeyboardEvent(_, accords)) => accords
                .iter()
                .map(|a| Observed::Key {
                    modifiers: a.modifiers.as_u8(),
                    code: a.code.map(|c| c.value()),
                })
                .collect(),
            Macro::Media(code) => vec![Observed::Media(*code as u16)],
            Macro::Mouse(MouseEvent(action, _)) => match *action {
                MouseAction::Click(buttons) => vec![Observed::Click(buttons.as_u8())],
                MouseAction::Drag(buttons, _, _) => vec![Observed::Click(buttons.as_u8())],
                MouseAction::Wheel(n) => vec![Observed::Wheel(n)],
                MouseAction::Move(x, y) => vec![Observed::Move(x, y)],
            },
        }
    }

    /// Loose comparison used to recognize which key was pressed:
    /// left/right modifiers are treated as equal, wheel is compared by
    /// direction only.
    pub fn matches(&self, other: &Observed) -> bool {
        fn fold(m: u8) -> u8 {
            (m & 0x0f) | (m >> 4)
        }
        match (self, other) {
            (Observed::Key { modifiers: a, code: ca }, Observed::Key { modifiers: b, code: cb }) => {
                fold(*a) == fold(*b) && ca == cb
            }
            (Observed::Wheel(a), Observed::Wheel(b)) => a.signum() == b.signum(),
            (a, b) => a == b,
        }
    }

    /// Human-readable form using the same names as the config file.
    pub fn describe(&self) -> String {
        match *self {
            Observed::Key { modifiers, code } => {
                let mut parts: Vec<String> = Modifier::iter()
                    .enumerate()
                    .filter(|(bit, _)| modifiers & (1 << bit) != 0)
                    .map(|(_, m)| m.get_serializations().first().copied().unwrap_or("?").to_string())
                    .collect();
                if let Some(code) = code {
                    parts.push(key_name(code));
                }
                if parts.is_empty() { "(nothing)".to_string() } else { parts.join("-") }
            }
            Observed::Media(usage) => MediaCode::iter()
                .find(|m| *m as u16 == usage)
                .and_then(|m| m.get_serializations().first().copied())
                .map(str::to_string)
                .unwrap_or_else(|| format!("media 0x{usage:03x}")),
            Observed::Click(buttons) => {
                let names: Vec<&str> = ["left", "right", "middle"]
                    .iter()
                    .enumerate()
                    .filter(|(bit, _)| buttons & (1 << bit) != 0)
                    .map(|(_, n)| *n)
                    .collect();
                format!("click({})", names.join("+"))
            }
            Observed::Wheel(n) => format!("wheel({n})"),
            Observed::Move(x, y) => format!("move({x},{y})"),
        }
    }
}

pub fn key_name(code: u8) -> String {
    WellKnownCode::iter()
        .find(|c| *c as u8 == code)
        .map(|c| c.to_string())
        .unwrap_or_else(|| format!("<{code}>"))
}

/// One raw input report.
#[derive(Debug, Clone)]
pub struct Report {
    pub interface: u8,
    pub endpoint: u8,
    pub data: Vec<u8>,
    /// What the decoder thinks this report is.
    pub kind: &'static str,
    /// Events extracted from it (may be empty, e.g. for key releases).
    pub events: Vec<Observed>,
    /// Set when the report didn't come from a USB endpoint (e.g. Windows
    /// Raw Input); describes where it came from.
    pub device: Option<String>,
}

#[derive(Debug)]
pub enum MonitorMessage {
    /// Monitoring started; lines describe what is listened to.
    Started(Vec<String>),
    Report(Report),
    /// Monitoring finished, with an error if it was not stopped by user.
    Stopped(Option<String>),
}

/// `true` where [`Monitor::start_media_keys`] works.
pub const MEDIA_KEYS_AVAILABLE: bool = cfg!(windows);

/// Running monitor. Dropping it stops monitoring and releases the device.
pub struct Monitor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub fn start(devel_options: DevelOptions, model: Option<KeyboardModel>, tx: Sender<MonitorMessage>) -> Monitor {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = std::thread::spawn(move || {
            let result = run(&devel_options, model, &tx, &thread_stop);
            let _ = tx.send(MonitorMessage::Stopped(result.err().map(|e| format!("{e:#}"))));
        });
        Monitor { stop, thread: Some(thread) }
    }

    pub(crate) fn from_thread(stop: Arc<AtomicBool>, thread: JoinHandle<()>) -> Monitor {
        Monitor { stop, thread: Some(thread) }
    }

    /// Windows only: receives the keyboard's media keys through Raw Input,
    /// without taking the keyboard away from the system. See
    /// [`MEDIA_KEYS_AVAILABLE`].
    pub fn start_media_keys(devel_options: DevelOptions, tx: Sender<MonitorMessage>) -> Monitor {
        #[cfg(windows)]
        {
            crate::winmedia::start(devel_options, tx)
        }
        #[cfg(not(windows))]
        {
            let _ = devel_options;
            let stop = Arc::new(AtomicBool::new(false));
            let thread = std::thread::spawn(move || {
                let _ = tx.send(MonitorMessage::Stopped(Some("media key listener is only available on Windows".into())));
            });
            Monitor::from_thread(stop, thread)
        }
    }

    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Endpoint {
    interface: u8,
    address: u8,
    protocol: u8,
    max_packet: usize,
}

fn run(
    devel_options: &DevelOptions,
    model: Option<KeyboardModel>,
    tx: &Sender<MonitorMessage>,
    stop: &AtomicBool,
) -> Result<()> {
    let (device, desc, _info) = crate::device::find_device(devel_options, model).context("find USB device")?;
    let conf = device.config_descriptor(0).context("get config #0 descriptor")?;

    let mut endpoints = Vec::new();
    for iface in conf.interfaces() {
        // First alternate setting is the active one for these devices.
        let Some(d) = iface.descriptors().next() else { continue };
        if d.class_code() != 0x03 {
            continue;
        }
        for ep in d.endpoint_descriptors() {
            if ep.direction() == Direction::In && ep.transfer_type() == TransferType::Interrupt {
                endpoints.push(Endpoint {
                    interface: iface.number(),
                    address: ep.address(),
                    protocol: d.protocol_code(),
                    max_packet: (ep.max_packet_size() as usize).clamp(8, 1024),
                });
            }
        }
    }
    if endpoints.is_empty() {
        bail!("device has no HID input endpoints");
    }

    let mut handle = device.open().context("open USB device")?;
    let _ = handle.set_auto_detach_kernel_driver(true);

    let mut claimed: Vec<u8> = Vec::new();
    let mut lines = vec![format!(
        "Device {:04x}:{:04x} at {}:{}",
        desc.vendor_id(),
        desc.product_id(),
        device.bus_number(),
        device.address()
    )];
    for ep in &endpoints {
        if claimed.contains(&ep.interface) {
            continue;
        }
        match handle.claim_interface(ep.interface) {
            Ok(()) => claimed.push(ep.interface),
            Err(e) => lines.push(format!("⚠️ could not claim interface {}: {e}", ep.interface)),
        }
    }
    endpoints.retain(|ep| claimed.contains(&ep.interface));
    if endpoints.is_empty() {
        bail!("could not claim any HID interface");
    }
    for ep in &endpoints {
        let protocol = match ep.protocol {
            1 => "boot keyboard",
            2 => "boot mouse",
            _ => "generic HID",
        };
        lines.push(format!("Listening: interface {} endpoint 0x{:02x} ({protocol})", ep.interface, ep.address));
    }
    let _ = tx.send(MonitorMessage::Started(lines));

    // One reader per endpoint, so that reports on one endpoint are not
    // delayed while waiting on another one.
    let shared = &handle;
    let result = std::thread::scope(|scope| {
        let readers: Vec<_> = endpoints
            .iter()
            .map(|ep| {
                let tx = tx.clone();
                scope.spawn(move || read_endpoint(shared, ep, &tx, stop))
            })
            .collect();
        let mut result = Ok(());
        for r in readers {
            match r.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    // Make other readers finish too.
                    stop.store(true, Ordering::Relaxed);
                    if result.is_ok() {
                        result = Err(e);
                    }
                }
                Err(_) => {
                    stop.store(true, Ordering::Relaxed);
                    result = Err(anyhow::anyhow!("reader thread panicked"));
                }
            }
        }
        result
    });

    for iface in claimed {
        let _ = handle.release_interface(iface);
    }
    result
}

fn read_endpoint(
    handle: &rusb::DeviceHandle<rusb::Context>,
    ep: &Endpoint,
    tx: &Sender<MonitorMessage>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut decoder = Decoder::new(ep.protocol);
    let mut buf = vec![0u8; ep.max_packet];
    while !stop.load(Ordering::Relaxed) {
        match handle.read_interrupt(ep.address, &mut buf, Duration::from_millis(100)) {
            Ok(n) => {
                let data = buf[..n].to_vec();
                let (kind, events) = decoder.decode(&data);
                let report = Report { interface: ep.interface, endpoint: ep.address, data, kind, events, device: None };
                if tx.send(MonitorMessage::Report(report)).is_err() {
                    // Nobody listens anymore.
                    stop.store(true, Ordering::Relaxed);
                }
            }
            Err(rusb::Error::Timeout) | Err(rusb::Error::Interrupted) => {}
            Err(rusb::Error::NoDevice) => bail!("keyboard was disconnected"),
            Err(e) => return Err(e).with_context(|| format!("read endpoint 0x{:02x}", ep.address)),
        }
    }
    Ok(())
}

/// Turns raw reports into events. Report formats are not documented for
/// these keyboards, so it uses the interface protocol and report length to
/// guess; the raw bytes are always available for manual inspection.
pub struct Decoder {
    protocol: u8,
    prev_keys: Vec<u8>,
    pending_modifiers: Option<u8>,
    prev_buttons: u8,
}

/// Pseudo interface protocol for [`Decoder::consumer`].
const CONSUMER_PROTOCOL: u8 = 0xc0;

enum Kind {
    Keyboard(usize),
    Consumer(usize),
    Mouse(usize),
    Unknown,
}

impl Decoder {
    pub fn new(protocol: u8) -> Self {
        Self { protocol, prev_keys: Vec::new(), pending_modifiers: None, prev_buttons: 0 }
    }

    /// Decoder for reports known to come from a consumer-control (media
    /// keys) collection. Odd-length reports start with a report ID.
    pub fn consumer() -> Self {
        Self::new(CONSUMER_PROTOCOL)
    }

    fn classify(&self, d: &[u8]) -> Kind {
        match (self.protocol, d.len()) {
            (CONSUMER_PROTOCOL, n) if n >= 2 => Kind::Consumer(n % 2),
            (CONSUMER_PROTOCOL, _) => Kind::Unknown,
            (1, n) if n >= 8 => Kind::Keyboard(0),
            (2, n) if n >= 3 => Kind::Mouse(0),
            (_, 8) if d[1] == 0 => Kind::Keyboard(0),
            (_, n) if n >= 9 && n <= 17 && d[2] == 0 && d[0] != 0 => Kind::Keyboard(1),
            (_, 2) => Kind::Consumer(0),
            (_, 3) => Kind::Consumer(1),
            (_, 4 | 5) if d[0] != 0 => Kind::Mouse(1),
            _ => Kind::Unknown,
        }
    }

    pub fn decode(&mut self, d: &[u8]) -> (&'static str, Vec<Observed>) {
        let mut events = Vec::new();
        match self.classify(d) {
            Kind::Keyboard(off) => {
                let modifiers = d[off];
                let keys: Vec<u8> = d[off + 2..].iter().copied().filter(|&k| k > 0x03).collect();
                if !keys.is_empty() {
                    for &k in &keys {
                        if !self.prev_keys.contains(&k) {
                            events.push(Observed::Key { modifiers, code: Some(k) });
                        }
                    }
                    self.pending_modifiers = None;
                } else if modifiers != 0 {
                    // Could be a modifier-only binding, or modifiers sent
                    // before the key. Decide on release.
                    self.pending_modifiers = Some(modifiers);
                } else if let Some(m) = self.pending_modifiers.take() {
                    events.push(Observed::Key { modifiers: m, code: None });
                }
                self.prev_keys = keys;
                ("keyboard", events)
            }
            Kind::Consumer(off) => {
                let lo = d[off] as u16;
                let hi = d.get(off + 1).copied().unwrap_or(0) as u16;
                let usage = lo | (hi << 8);
                if usage != 0 {
                    events.push(Observed::Media(usage));
                }
                ("media", events)
            }
            Kind::Mouse(off) => {
                let buttons = d[off] & 0x07;
                let x = d.get(off + 1).copied().unwrap_or(0) as i8;
                let y = d.get(off + 2).copied().unwrap_or(0) as i8;
                let wheel = d.get(off + 3).copied().unwrap_or(0) as i8;
                let pressed = buttons & !self.prev_buttons;
                if pressed != 0 {
                    events.push(Observed::Click(buttons));
                }
                if wheel != 0 {
                    events.push(Observed::Wheel(wheel));
                }
                if buttons == 0 && (x != 0 || y != 0) {
                    events.push(Observed::Move(x, y));
                }
                self.prev_buttons = buttons;
                ("mouse", events)
            }
            Kind::Unknown => ("unknown", events),
        }
    }
}

/// Formats bytes as hex, dropping trailing zeroes for readability.
pub fn hex(data: &[u8], trim_zeroes: bool) -> String {
    let end = if trim_zeroes {
        data.iter().rposition(|&b| b != 0).map(|p| p + 1).unwrap_or(0)
    } else {
        data.len()
    };
    let mut s: String = data[..end].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    if end < data.len() {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&format!("(+{} zero bytes)", data.len() - end));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_keyboard_reports() {
        let mut d = Decoder::new(1);
        // ctrl + a
        let (_, ev) = d.decode(&[0x01, 0, 0x04, 0, 0, 0, 0, 0]);
        assert_eq!(ev, vec![Observed::Key { modifiers: 1, code: Some(0x04) }]);
        // release
        let (_, ev) = d.decode(&[0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(ev.is_empty());
        // modifier-only press is reported on release
        let (_, ev) = d.decode(&[0x06, 0, 0, 0, 0, 0, 0, 0]);
        assert!(ev.is_empty());
        let (_, ev) = d.decode(&[0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(ev, vec![Observed::Key { modifiers: 6, code: None }]);
    }

    #[test]
    fn consumer_and_mouse_reports() {
        let mut d = Decoder::new(0);
        let (kind, ev) = d.decode(&[0x03, 0xe9, 0x00]);
        assert_eq!(kind, "media");
        assert_eq!(ev, vec![Observed::Media(0xe9)]);
        assert_eq!(ev[0].describe(), "volumeup");

        let (kind, ev) = d.decode(&[0x02, 0x00, 0x00, 0x00, 0x01]);
        assert_eq!(kind, "mouse");
        assert_eq!(ev, vec![Observed::Wheel(1)]);
    }

    #[test]
    fn consumer_reports() {
        let mut d = Decoder::consumer();
        assert_eq!(d.decode(&[0x03, 0xcd, 0x00]), ("media", vec![Observed::Media(0xcd)]));
        assert_eq!(d.decode(&[0xe2, 0x00]), ("media", vec![Observed::Media(0xe2)]));
        assert_eq!(d.decode(&[0x03, 0x00, 0x00]), ("media", vec![]));
        assert_eq!(Observed::Media(0xcd).describe(), "play");
    }

    #[test]
    fn macro_expectations() {
        let m: Macro = "ctrl-a,b".parse().unwrap();
        let ev = Observed::from_macro(&m);
        assert_eq!(ev.len(), 2);
        assert!(ev[0].matches(&Observed::Key { modifiers: 0x10, code: Some(0x04) }), "rctrl ~ ctrl");
        assert_eq!(ev[1].describe(), "b");

        let m: Macro = "wheelup".parse().unwrap();
        assert!(Observed::from_macro(&m)[0].matches(&Observed::Wheel(3)));
    }

    #[test]
    fn hex_format() {
        assert_eq!(hex(&[0x03, 0xfe, 0, 0], true), "03 fe (+2 zero bytes)");
        assert_eq!(hex(&[0x03, 0xfe], false), "03 fe");
    }
}
