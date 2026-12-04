//! Reading the currently programmed mapping back from the keyboard.
//!
//! Only `ch57x-1` keyboards (USB 1189:8840 / 8842 family) are known to
//! answer read requests. The protocol was reverse-engineered by
//! kamaaina/macropad_tool; this is an independent implementation:
//!
//! * request `03 fb fb fb` → answer `03 fb <number of keys> <number of knobs> …`
//! * request `03 fa <keys> <knobs> <layer>` (layer is 1-based) → one answer
//!   per bound key, laid out like the messages used to program the key:
//!   `03 fa <key id> <layer> <kind> <delay hi> <delay lo> … <count>@10 <data>@11…`

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, ensure};
use log::debug;
use rusb::{Context, DeviceHandle, Direction, TransferType};

use crate::config::KeyboardModel;
use crate::device::{find_device, find_interface_and_endpoint, send_to_device};
use crate::monitor::{Observed, hex};
use crate::options::DevelOptions;

const READ_TIMEOUT: Duration = Duration::from_millis(250);
const LAYERS: u8 = 3;

/// Bindings of one layer, by physical position.
#[derive(Debug, Clone, Default)]
pub struct ReadLayer {
    /// Indexed by physical button number (0-based, row-major).
    pub buttons: Vec<Option<String>>,
    /// `[ccw, press, cw]` for every knob.
    pub knobs: Vec<[Option<String>; 3]>,
}

/// What was read from the keyboard.
#[derive(Debug, Clone)]
pub struct ReadBack {
    pub model: KeyboardModel,
    pub keys: u8,
    pub knobs: u8,
    pub layers: Vec<ReadLayer>,
    /// All raw answers, for diagnostics.
    pub responses: Vec<Vec<u8>>,
    /// Non-fatal remarks.
    pub notes: Vec<String>,
}

/// Physical position a key id refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Button(usize),
    Knob(usize, usize),
}

/// Inverse of `Keyboard884x::to_key_id`.
fn key_position(id: u8, keys: u8, knobs: u8) -> Option<Position> {
    match id {
        0 => None,
        // 12 keys + 4 knobs keyboards use ids 13..=15 for the fourth knob.
        13..=15 if knobs == 4 && keys <= 12 => Some(Position::Knob(3, (id - 13) as usize)),
        1..=15 if id <= keys => Some(Position::Button((id - 1) as usize)),
        1..=15 => None,
        _ => {
            let n = id - 16;
            let (knob, action) = ((n / 3) as usize, (n % 3) as usize);
            (knob < knobs as usize).then_some(Position::Knob(knob, action))
        }
    }
}

/// Guesses (rows, columns) in normal orientation from the number of keys.
pub fn guess_layout(keys: u8) -> (u8, u8) {
    match keys {
        6 => (2, 3),
        9 => (3, 3),
        12 => (3, 4),
        15 => (3, 5),
        16 => (4, 4),
        n => (1, n.max(1)),
    }
}

/// Turns one read answer into an action string in config syntax.
/// `None` means the key is not bound.
fn decode_entry(buf: &[u8]) -> Option<String> {
    let at = |i: usize| buf.get(i).copied().unwrap_or(0);
    match at(4) {
        // Keyboard: (modifiers, code) pairs until an empty pair.
        1 => {
            let mut accords = Vec::new();
            let mut i = 11;
            while i + 1 < buf.len() && accords.len() < 18 {
                let (modifiers, code) = (at(i), at(i + 1));
                if modifiers == 0 && code == 0 {
                    break;
                }
                accords.push(Observed::Key { modifiers, code: (code != 0).then_some(code) }.describe());
                i += 2;
            }
            if accords.is_empty() {
                return None;
            }
            let delay = u16::from_be_bytes([at(5), at(6)]);
            let prefix = if delay > 0 && delay <= 6000 { format!("{{delay({delay})}}") } else { String::new() };
            Some(format!("{prefix}{}", accords.join(",")))
        }
        // Media: little-endian usage code.
        2 => {
            let usage = u16::from_le_bytes([at(11), at(12)]);
            (usage != 0).then(|| Observed::Media(usage).describe())
        }
        // Mouse: [10] sub-type, [11] modifier, [12] buttons, [13] dx, [14] dy, [15] wheel.
        3 => {
            let modifier = match at(11) {
                1 => "ctrl-",
                2 => "shift-",
                4 => "alt-",
                _ => "",
            };
            let buttons = at(12) & 0x07;
            let (dx, dy, wheel) = (at(13) as i8, at(14) as i8, at(15) as i8);
            let names: Vec<&str> = ["left", "right", "middle"]
                .iter()
                .enumerate()
                .filter(|(bit, _)| buttons & (1 << bit) != 0)
                .map(|(_, n)| *n)
                .collect();
            let action = if buttons != 0 && (dx != 0 || dy != 0) {
                format!("drag({},{dx},{dy})", names.join("+"))
            } else if buttons != 0 {
                match buttons {
                    1 => "click".to_string(),
                    2 => "rclick".to_string(),
                    4 => "mclick".to_string(),
                    _ => format!("click({})", names.join("+")),
                }
            } else if wheel != 0 {
                match wheel {
                    1 => "wheelup".to_string(),
                    -1 => "wheeldown".to_string(),
                    n => format!("wheel({n})"),
                }
            } else if dx != 0 || dy != 0 {
                format!("move({dx},{dy})")
            } else {
                return None;
            };
            Some(format!("{modifier}{action}"))
        }
        0 => None,
        // Unknown kind: keep something visible (it won't validate) instead
        // of silently dropping the binding.
        kind => Some(format!("unknown-kind-{kind}")),
    }
}

/// Reads all layers from the connected keyboard.
pub fn read_mapping(devel_options: &DevelOptions, model: Option<KeyboardModel>) -> Result<ReadBack> {
    let (device, _desc, info) = find_device(devel_options, model).context("find USB device")?;
    ensure!(
        info.model == KeyboardModel::Ch57x_1,
        "reading the mapping back is only supported by ch57x-1 keyboards (USB 1189:8840/8842 family); \
         this one is {}. Use the key tester to find out what each key does.",
        info.model
    );

    let (iface, out_ep) = find_interface_and_endpoint(
        &device,
        devel_options.interface_number,
        devel_options.endpoint_address.unwrap_or(info.preferred_endpoint),
    )?;
    let (in_ep, max_packet) = find_in_endpoint(&device, iface)?;
    debug!("read-back: interface {iface}, OUT 0x{out_ep:02x}, IN 0x{in_ep:02x}");

    let mut handle = device.open().context("open USB device")?;
    let _ = handle.set_auto_detach_kernel_driver(true);
    handle.claim_interface(iface).context("claim interface")?;

    let result = read_with(&handle, out_ep, in_ep, max_packet.max(64));
    let _ = handle.release_interface(iface);
    let (keys, knobs, layers, responses, notes) = result?;

    Ok(ReadBack { model: info.model, keys, knobs, layers, responses, notes })
}

type ReadResult = (u8, u8, Vec<ReadLayer>, Vec<Vec<u8>>, Vec<String>);

fn read_with(handle: &DeviceHandle<Context>, out_ep: u8, in_ep: u8, buf_size: usize) -> Result<ReadResult> {
    let mut responses = Vec::new();
    let mut notes = Vec::new();
    let mut buf = vec![0u8; buf_size];

    // Throw away anything left in the IN pipe.
    while receive(handle, in_ep, &mut buf, Duration::from_millis(20))?.is_some() {}

    // Ask for the number of keys and knobs.
    send_to_device(handle, out_ep, &padded(&[0x03, 0xfb, 0xfb, 0xfb]))?;
    let mut info = None;
    for _ in 0..4 {
        match receive(handle, in_ep, &mut buf, READ_TIMEOUT)? {
            Some(answer) => {
                responses.push(answer.clone());
                if answer.len() >= 4 && answer[1] == 0xfb {
                    info = Some(answer);
                    break;
                }
            }
            None => break,
        }
    }
    let info = info.ok_or_else(|| anyhow!("keyboard did not answer the info request (no 03 fb … reply)"))?;
    let (keys, knobs) = (info[2], info[3]);
    ensure!(
        (1..=16).contains(&keys) && knobs <= 4,
        "unexpected info answer: {}",
        hex(&info, true)
    );

    let mut layers = Vec::new();
    for layer in 1..=LAYERS {
        let mut read = ReadLayer {
            buttons: vec![None; keys as usize],
            knobs: vec![Default::default(); knobs as usize],
        };
        let mut answers = 0;
        // Some firmwares need the request twice; retry once if silent.
        for _attempt in 0..2 {
            send_to_device(handle, out_ep, &padded(&[0x03, 0xfa, keys, knobs, layer]))?;
            while let Some(answer) = receive(handle, in_ep, &mut buf, READ_TIMEOUT)? {
                responses.push(answer.clone());
                if answer.len() < 5 || answer[1] != 0xfa {
                    continue;
                }
                answers += 1;
                let action = decode_entry(&answer);
                match key_position(answer[2], keys, knobs) {
                    Some(Position::Button(i)) => read.buttons[i] = action,
                    Some(Position::Knob(k, a)) => read.knobs[k][a] = action,
                    None => notes.push(format!(
                        "layer {layer}: answer for unknown key id {} ignored: {}",
                        answer[2],
                        hex(&answer, true)
                    )),
                }
            }
            if answers > 0 {
                break;
            }
        }
        if answers == 0 {
            notes.push(format!("layer {layer}: keyboard sent nothing (layer empty or not supported)"));
        }
        layers.push(read);
    }

    Ok((keys, knobs, layers, responses, notes))
}

fn padded(msg: &[u8]) -> [u8; 64] {
    let mut buf = [0u8; 64];
    buf[..msg.len()].copy_from_slice(msg);
    buf
}

fn receive(handle: &DeviceHandle<Context>, ep: u8, buf: &mut [u8], timeout: Duration) -> Result<Option<Vec<u8>>> {
    match handle.read_interrupt(ep, buf, timeout) {
        Ok(n) => {
            debug!("recv: {:02x?}", &buf[..n]);
            Ok(Some(buf[..n].to_vec()))
        }
        Err(rusb::Error::Timeout) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read from endpoint 0x{ep:02x}")),
    }
}

fn find_in_endpoint(device: &rusb::Device<Context>, iface: u8) -> Result<(u8, usize)> {
    let conf = device.config_descriptor(0).context("get config #0 descriptor")?;
    let interface = conf
        .interfaces()
        .find(|i| i.number() == iface)
        .ok_or_else(|| anyhow!("interface #{iface} not found"))?;
    for desc in interface.descriptors() {
        for ep in desc.endpoint_descriptors() {
            if ep.direction() == Direction::In && ep.transfer_type() == TransferType::Interrupt {
                return Ok((ep.address(), ep.max_packet_size() as usize));
            }
        }
    }
    Err(anyhow!("interface #{iface} has no IN endpoint to read answers from"))
}

impl ReadBack {
    /// Renders the result as a mapping config file, using the given
    /// layout (rows × columns in normal orientation). Falls back to a
    /// guessed layout if it doesn't match the number of keys.
    pub fn to_yaml(&self, layout: Option<(u8, u8)>) -> String {
        let (rows, cols) = match layout {
            Some((r, c)) if r as usize * c as usize == self.keys as usize => (r, c),
            _ => guess_layout(self.keys),
        };
        let q = |s: &Option<String>| match s {
            None => "null".to_string(),
            Some(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        };

        let mut out = String::new();
        out.push_str("# Read from the keyboard by ch57x-keyboard-tool.\n");
        let _ = writeln!(out, "model: {}", self.model);
        out.push_str("orientation: normal\n");
        let _ = writeln!(out, "rows: {rows}\ncolumns: {cols}\nknobs: {}", self.knobs);
        out.push_str("layers:\n");
        for layer in &self.layers {
            out.push_str("  - buttons:\n");
            for row in 0..rows as usize {
                let cells: Vec<String> = (0..cols as usize)
                    .map(|c| q(layer.buttons.get(row * cols as usize + c).unwrap_or(&None)))
                    .collect();
                let _ = writeln!(out, "      - [{}]", cells.join(", "));
            }
            if layer.knobs.is_empty() {
                out.push_str("    knobs: []\n");
            } else {
                out.push_str("    knobs:\n");
                for k in &layer.knobs {
                    let _ = writeln!(out, "      - ccw: {}\n        press: {}\n        cw: {}", q(&k[0]), q(&k[1]), q(&k[2]));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn msg(head: &[u8]) -> Vec<u8> {
        let mut v = head.to_vec();
        v.resize(64, 0);
        v
    }

    #[test]
    fn decodes_keyboard_entries() {
        // Known answers (layer 1): ctrl-a, shift-alt, ctrl-alt-b, empty, ctrl-alt-k,ctrl-alt-a
        let cases: &[(&[u8], Option<&str>)] = &[
            (&[0x03, 0xfa, 0x01, 0x01, 0x01, 0, 0, 0, 0, 0, 0x01, 0x01, 0x04], Some("ctrl-a")),
            (&[0x03, 0xfa, 0x02, 0x01, 0x01, 0, 0, 0, 0, 0, 0x01, 0x06, 0x00], Some("shift-alt")),
            (&[0x03, 0xfa, 0x03, 0x01, 0x01, 0, 0, 0, 0, 0, 0x01, 0x05, 0x05], Some("ctrl-alt-b")),
            (&[0x03, 0xfa, 0x04, 0x01, 0x01], None),
            (&[0x03, 0xfa, 0x05, 0x01, 0x01, 0, 0, 0, 0, 0, 0x01, 0x05, 0x0e, 0x05, 0x04], Some("ctrl-alt-k,ctrl-alt-a")),
        ];
        for (raw, expected) in cases {
            assert_eq!(decode_entry(&msg(raw)).as_deref(), *expected, "{raw:02x?}");
        }
    }

    #[test]
    fn decodes_media_and_mouse() {
        assert_eq!(decode_entry(&msg(&[0x03, 0xfa, 0x10, 0x03, 0x02, 0, 0, 0, 0, 0, 0x01, 0xea])).as_deref(), Some("volumedown"));
        assert_eq!(decode_entry(&msg(&[0x03, 0xfa, 0x10, 0x01, 0x03, 0, 0, 0, 0, 0, 0x03, 0, 0, 0, 0, 0x01])).as_deref(), Some("wheelup"));
        assert_eq!(decode_entry(&msg(&[0x03, 0xfa, 0x11, 0x01, 0x03, 0, 0, 0, 0, 0, 0x01, 0x01, 0x01])).as_deref(), Some("ctrl-click"));
    }

    #[test]
    fn key_ids_map_to_positions() {
        assert_eq!(key_position(1, 12, 2), Some(Position::Button(0)));
        assert_eq!(key_position(12, 12, 2), Some(Position::Button(11)));
        assert_eq!(key_position(13, 12, 2), None);
        assert_eq!(key_position(16, 12, 2), Some(Position::Knob(0, 0)));
        assert_eq!(key_position(20, 12, 2), Some(Position::Knob(1, 1)));
        assert_eq!(key_position(22, 12, 2), None);
        assert_eq!(key_position(14, 12, 4), Some(Position::Knob(3, 1)));
    }

    #[test]
    fn yaml_is_a_valid_config() {
        let rb = ReadBack {
            model: KeyboardModel::Ch57x_1,
            keys: 6,
            knobs: 1,
            layers: vec![ReadLayer {
                buttons: vec![Some("ctrl-a".into()), None, Some("volumeup".into()), None, None, Some("a,b".into())],
                knobs: vec![[Some("wheeldown".into()), Some("click".into()), Some("wheelup".into())]],
            }],
            responses: vec![],
            notes: vec![],
        };
        let yaml = rb.to_yaml(None);
        let config: Config = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!((config.rows, config.columns), (2, 3));
        config.render().unwrap();
    }
}
