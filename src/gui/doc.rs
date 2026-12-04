//! Editable in-memory representation of a mapping config file.
//!
//! The GUI keeps every action as a plain string (exactly what goes into the
//! YAML file). Validation is done by the real parser from the library, so
//! the GUI accepts exactly what the command-line tool accepts.

use std::fmt::Write as _;
use std::str::FromStr as _;

use anyhow::{Context as _, Result, anyhow};
use ch57x_keyboard_tool::config::{Config, KeyboardModel, Orientation};
use ch57x_keyboard_tool::keyboard::Macro;
use serde::Deserialize;

pub const MODELS: [KeyboardModel; 3] = [
    KeyboardModel::Ch57x_1,
    KeyboardModel::Ch57x_2,
    KeyboardModel::Ch57x_3,
];

pub fn model_hint(model: KeyboardModel) -> &'static str {
    match model {
        KeyboardModel::Ch57x_1 => "USB 1189:8840 / 8842 / 8850, 514c:8851",
        KeyboardModel::Ch57x_2 => "USB 1189:8890",
        KeyboardModel::Ch57x_3 => "USB 514c:8850 (4×4)",
    }
}

pub const ORIENTATIONS: [Orientation; 4] = [
    Orientation::Normal,
    Orientation::UpsideDown,
    Orientation::Clockwise,
    Orientation::CounterClockwise,
];

pub fn orientation_yaml(o: Orientation) -> &'static str {
    match o {
        Orientation::Normal => "normal",
        Orientation::UpsideDown => "upsidedown",
        Orientation::Clockwise => "clockwise",
        Orientation::CounterClockwise => "counterclockwise",
    }
}

pub fn orientation_label(o: Orientation) -> &'static str {
    match o {
        Orientation::Normal => "Normal (knobs on the right)",
        Orientation::UpsideDown => "Upside down (knobs on the left)",
        Orientation::Clockwise => "Clockwise (knobs at the bottom)",
        Orientation::CounterClockwise => "Counter-clockwise (knobs on top)",
    }
}

fn orientation_from_yaml(s: &str) -> Option<Orientation> {
    ORIENTATIONS.into_iter().find(|o| orientation_yaml(*o) == s.trim().to_ascii_lowercase())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnobPart {
    Ccw = 0,
    Press = 1,
    Cw = 2,
}

impl KnobPart {
    pub const ALL: [KnobPart; 3] = [KnobPart::Ccw, KnobPart::Press, KnobPart::Cw];

    pub fn label(self) -> &'static str {
        match self {
            KnobPart::Ccw => "Turn left (CCW)",
            KnobPart::Press => "Press",
            KnobPart::Cw => "Turn right (CW)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            KnobPart::Ccw => "CCW",
            KnobPart::Press => "Press",
            KnobPart::Cw => "CW",
        }
    }
}

/// A bindable position on the keyboard, in *display* coordinates
/// (i.e. as the user sees the keyboard in the chosen orientation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Button { row: usize, col: usize },
    Knob { index: usize, part: KnobPart },
}

impl Slot {
    pub fn title(self) -> String {
        match self {
            Slot::Button { row, col } => format!("Button — row {}, column {}", row + 1, col + 1),
            Slot::Knob { index, part } => format!("Knob {} — {}", index + 1, part.label()),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LayerDoc {
    /// Buttons in display orientation; empty string means "not bound".
    pub buttons: Vec<Vec<String>>,
    /// `[ccw, press, cw]` for every knob, in display order.
    pub knobs: Vec<[String; 3]>,
}

#[derive(Debug, Clone)]
pub struct Doc {
    pub model: Option<KeyboardModel>,
    pub orientation: Orientation,
    pub rows: u8,
    pub columns: u8,
    pub knobs: u8,
    pub layers: Vec<LayerDoc>,
}

/// Well-known keyboard variants used for "File → New".
pub struct Preset {
    pub label: &'static str,
    pub rows: u8,
    pub columns: u8,
    pub knobs: u8,
}

pub const PRESETS: &[Preset] = &[
    Preset { label: "12 keys + 2 knobs (3×4)", rows: 3, columns: 4, knobs: 2 },
    Preset { label: "9 keys + 2 knobs (3×3)", rows: 3, columns: 3, knobs: 2 },
    Preset { label: "15 keys + 3 knobs (3×5)", rows: 3, columns: 5, knobs: 3 },
    Preset { label: "6 keys + 1 knob (2×3)", rows: 2, columns: 3, knobs: 1 },
    Preset { label: "4 keys + 3 knobs (1×4)", rows: 1, columns: 4, knobs: 3 },
    Preset { label: "3 keys + 1 knob (1×3)", rows: 1, columns: 3, knobs: 1 },
    Preset { label: "4 keys, no knobs (1×4)", rows: 1, columns: 4, knobs: 0 },
    Preset { label: "16 keys, no knobs (4×4)", rows: 4, columns: 4, knobs: 0 },
];

impl Default for Doc {
    fn default() -> Self {
        Self::new(3, 4, 2, 3)
    }
}

impl Doc {
    pub fn new(rows: u8, columns: u8, knobs: u8, layers: usize) -> Self {
        let mut doc = Doc {
            model: None,
            orientation: Orientation::Normal,
            rows,
            columns,
            knobs,
            layers: vec![LayerDoc::default(); layers.max(1)],
        };
        doc.normalize();
        doc
    }

    /// (rows, columns) of the button grid as displayed.
    pub fn display_dims(&self) -> (usize, usize) {
        if self.orientation.is_horizontal() {
            (self.rows as usize, self.columns as usize)
        } else {
            (self.columns as usize, self.rows as usize)
        }
    }

    /// Makes every layer match current dimensions, padding with empty
    /// bindings or truncating extra ones.
    pub fn normalize(&mut self) {
        let (rows, cols) = self.display_dims();
        let knobs = self.knobs as usize;
        for layer in &mut self.layers {
            layer.buttons.resize_with(rows, Vec::new);
            for row in &mut layer.buttons {
                row.resize_with(cols, String::new);
            }
            layer.knobs.resize_with(knobs, Default::default);
        }
    }

    pub fn slot(&self, layer: usize, slot: Slot) -> Option<&String> {
        let layer = self.layers.get(layer)?;
        match slot {
            Slot::Button { row, col } => layer.buttons.get(row)?.get(col),
            Slot::Knob { index, part } => layer.knobs.get(index).map(|k| &k[part as usize]),
        }
    }

    pub fn slot_mut(&mut self, layer: usize, slot: Slot) -> Option<&mut String> {
        let layer = self.layers.get_mut(layer)?;
        match slot {
            Slot::Button { row, col } => layer.buttons.get_mut(row)?.get_mut(col),
            Slot::Knob { index, part } => layer.knobs.get_mut(index).map(|k| &mut k[part as usize]),
        }
    }

    /// Changes orientation keeping every binding on the same *physical* key.
    pub fn set_orientation(&mut self, new: Orientation) {
        if new == self.orientation {
            return;
        }
        let (rows, cols) = (self.rows as usize, self.columns as usize);
        let old = self.orientation;
        for layer in &mut self.layers {
            let physical = to_physical(old, rows, cols, &layer.buttons);
            layer.buttons = from_physical(new, rows, cols, &physical);

            if knobs_reversed(old) != knobs_reversed(new) {
                layer.knobs.reverse();
            }
        }
        self.orientation = new;
        self.normalize();
    }

    /// All bindable positions of a layer.
    pub fn slots(&self, layer: usize) -> Vec<Slot> {
        let Some(l) = self.layers.get(layer) else { return Vec::new() };
        let mut slots = Vec::new();
        for (row, cells) in l.buttons.iter().enumerate() {
            for col in 0..cells.len() {
                slots.push(Slot::Button { row, col });
            }
        }
        for index in 0..l.knobs.len() {
            for part in KnobPart::ALL {
                slots.push(Slot::Knob { index, part });
            }
        }
        slots
    }

    /// Number of bindings in a layer which do not parse.
    pub fn invalid_count(&self, layer: usize) -> usize {
        let Some(layer) = self.layers.get(layer) else { return 0 };
        layer
            .buttons
            .iter()
            .flatten()
            .chain(layer.knobs.iter().flatten())
            .filter(|s| check_macro(s).is_err())
            .count()
    }

    /// Serializes document into the YAML format understood by the
    /// command-line tool.
    pub fn to_yaml(&self) -> String {
        let mut out = String::new();
        out.push_str("# Generated by ch57x-keyboard-gui.\n");
        out.push_str("# See doc/actions.md for the action syntax.\n");
        if let Some(model) = self.model {
            let _ = writeln!(out, "model: {model}");
        }
        let _ = writeln!(out, "orientation: {}", orientation_yaml(self.orientation));
        let _ = writeln!(out, "rows: {}", self.rows);
        let _ = writeln!(out, "columns: {}", self.columns);
        let _ = writeln!(out, "knobs: {}", self.knobs);
        out.push_str("layers:\n");
        for layer in &self.layers {
            out.push_str("  - buttons:\n");
            for row in &layer.buttons {
                let cells: Vec<String> = row.iter().map(|s| yaml_value(s)).collect();
                let _ = writeln!(out, "      - [{}]", cells.join(", "));
            }
            if layer.knobs.is_empty() {
                out.push_str("    knobs: []\n");
            } else {
                out.push_str("    knobs:\n");
                for knob in &layer.knobs {
                    let _ = writeln!(out, "      - ccw: {}", yaml_value(&knob[0]));
                    let _ = writeln!(out, "        press: {}", yaml_value(&knob[1]));
                    let _ = writeln!(out, "        cw: {}", yaml_value(&knob[2]));
                }
            }
        }
        out
    }

    /// Parses document through the library's config loader.
    pub fn to_config(&self) -> Result<Config> {
        serde_yaml::from_str(&self.to_yaml()).context("parse generated config")
    }

    /// Full validation, identical to `ch57x-keyboard-tool validate`.
    pub fn validate(&self) -> Result<()> {
        let config = self.to_config()?;
        config.render().context("render mapping config")?;
        Ok(())
    }

    /// Loads a YAML mapping file. Returns the document and a list of
    /// warnings about things which had to be adjusted.
    pub fn from_yaml(text: &str) -> Result<(Doc, Vec<String>)> {
        let raw: InConfig = serde_yaml::from_str(text).context("parse YAML")?;
        let mut warnings = Vec::new();

        let model = match raw.model.as_deref() {
            None => None,
            Some(s) => Some(
                KeyboardModel::from_str(s.trim())
                    .map_err(|_| anyhow!("unknown keyboard model `{s}`"))?,
            ),
        };
        let orientation = match raw.orientation.as_deref() {
            None => {
                warnings.push("`orientation` is missing, assuming `normal`".to_string());
                Orientation::Normal
            }
            Some(s) => orientation_from_yaml(s).ok_or_else(|| anyhow!("unknown orientation `{s}`"))?,
        };

        let mut doc = Doc {
            model,
            orientation,
            rows: raw.rows,
            columns: raw.columns,
            knobs: raw.knobs,
            layers: Vec::new(),
        };
        let (rows, cols) = doc.display_dims();

        for (i, layer) in raw.layers.into_iter().enumerate() {
            if layer.buttons.len() != rows || layer.buttons.iter().any(|r| r.len() != cols) {
                warnings.push(format!(
                    "layer {}: button grid does not match {rows}×{cols}, it was padded/truncated",
                    i + 1
                ));
            }
            if layer.knobs.len() != doc.knobs as usize {
                warnings.push(format!(
                    "layer {}: expected {} knob(s), found {}; adjusted",
                    i + 1,
                    doc.knobs,
                    layer.knobs.len()
                ));
            }
            doc.layers.push(LayerDoc {
                buttons: layer
                    .buttons
                    .iter()
                    .map(|row| row.iter().map(scalar_to_string).collect())
                    .collect(),
                knobs: layer
                    .knobs
                    .iter()
                    .map(|k| [scalar_to_string(&k.ccw), scalar_to_string(&k.press), scalar_to_string(&k.cw)])
                    .collect(),
            });
        }
        if doc.layers.is_empty() {
            warnings.push("file has no layers, added an empty one".to_string());
            doc.layers.push(LayerDoc::default());
        }
        doc.normalize();
        Ok((doc, warnings))
    }
}

type CheckResult = std::result::Result<Option<Macro>, String>;

thread_local! {
    /// Parse results by action text. Every key is checked on every frame
    /// (outline colour, layer tab errors, key tester), so caching saves
    /// re-running the parser for strings that rarely change.
    static CHECK_CACHE: std::cell::RefCell<std::collections::HashMap<String, CheckResult>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Checks a single action string. Empty string is valid (unbound key).
pub fn check_macro(s: &str) -> CheckResult {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    CHECK_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(result) = cache.get(s) {
            return result.clone();
        }
        let result = parse_macro(s);
        // Typing creates a new entry per keystroke; keep memory bounded.
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(s.to_string(), result.clone());
        result
    })
}

fn parse_macro(s: &str) -> CheckResult {
    s.parse::<Macro>().map(Some).map_err(|e| {
        if e.input.is_empty() {
            "incomplete action".to_string()
        } else {
            format!("can't understand “{}”", e.input)
        }
    })
}

fn yaml_value(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return "null".to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn scalar_to_string(v: &serde_yaml::Value) -> String {
    use serde_yaml::Value;
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        // Not valid in a config anyway; keep something visible so the user
        // sees the error instead of silently losing data.
        other => serde_yaml::to_string(other).unwrap_or_default().trim().to_string(),
    }
}

#[derive(Deserialize)]
struct InConfig {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    orientation: Option<String>,
    rows: u8,
    columns: u8,
    knobs: u8,
    #[serde(default)]
    layers: Vec<InLayer>,
}

#[derive(Deserialize)]
struct InLayer {
    #[serde(default)]
    buttons: Vec<Vec<serde_yaml::Value>>,
    #[serde(default)]
    knobs: Vec<InKnob>,
}

#[derive(Deserialize)]
struct InKnob {
    #[serde(default)]
    ccw: serde_yaml::Value,
    #[serde(default)]
    press: serde_yaml::Value,
    #[serde(default)]
    cw: serde_yaml::Value,
}

// Same transformation as `config::reorient_grid`: maps a physical position
// (row-major over `rows`×`cols`) to a display position.
fn physical_to_display(o: Orientation, r: usize, c: usize, rows: usize, cols: usize) -> (usize, usize) {
    match o {
        Orientation::Normal => (r, c),
        Orientation::UpsideDown => (rows - r - 1, cols - c - 1),
        Orientation::Clockwise => (c, rows - r - 1),
        Orientation::CounterClockwise => (cols - c - 1, r),
    }
}

fn knobs_reversed(o: Orientation) -> bool {
    matches!(o, Orientation::UpsideDown | Orientation::Clockwise)
}

fn to_physical(o: Orientation, rows: usize, cols: usize, display: &[Vec<String>]) -> Vec<String> {
    (0..rows * cols)
        .map(|i| {
            let (r, c) = physical_to_display(o, i / cols, i % cols, rows, cols);
            display.get(r).and_then(|row| row.get(c)).cloned().unwrap_or_default()
        })
        .collect()
}

fn from_physical(o: Orientation, rows: usize, cols: usize, physical: &[String]) -> Vec<Vec<String>> {
    let (drows, dcols) = if o.is_horizontal() { (rows, cols) } else { (cols, rows) };
    let mut display = vec![vec![String::new(); dcols]; drows];
    for (i, value) in physical.iter().enumerate() {
        let (r, c) = physical_to_display(o, i / cols, i % cols, rows, cols);
        display[r][c] = value.clone();
    }
    display
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_round_trip() {
        let text = include_str!("../../example-mapping.yaml");
        let (doc, warnings) = Doc::from_yaml(text).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        doc.validate().unwrap();
        let (again, _) = Doc::from_yaml(&doc.to_yaml()).unwrap();
        assert_eq!(doc.to_yaml(), again.to_yaml());
    }

    #[test]
    fn orientation_keeps_physical_keys() {
        let mut doc = Doc::new(2, 3, 2, 1);
        let mut n = 0;
        for row in &mut doc.layers[0].buttons {
            for cell in row {
                n += 1;
                *cell = n.to_string();
            }
        }
        doc.layers[0].knobs[0][1] = "a".into();
        let original = doc.to_config().unwrap().render().unwrap();

        for o in [Orientation::Clockwise, Orientation::UpsideDown, Orientation::CounterClockwise, Orientation::Normal] {
            doc.set_orientation(o);
            let rendered = doc.to_config().unwrap().render().unwrap();
            assert_eq!(original[0].buttons, rendered[0].buttons, "orientation {o:?}");
            assert_eq!(original[0].knobs[0].press, rendered[0].knobs[0].press, "orientation {o:?}");
        }
    }

    #[test]
    fn check_macro_reports_errors() {
        assert!(check_macro("").unwrap().is_none());
        assert!(check_macro("ctrl-a").unwrap().is_some());
        assert!(check_macro("volumeup").unwrap().is_some());
        assert!(check_macro("ctrl-nosuchkey").is_err());
    }
}
