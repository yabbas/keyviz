//! Settings, saved in the same `~/.keyviz.json` file as the Python version.

use serde_json::{json, Value};
use std::path::PathBuf;

pub const MIN_AREA: (i32, i32) = (80, 50);
pub const ALIGNMENTS: [&str; 3] = ["left", "centre", "right"];

/// On/off settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flag {
    ShowKeys,
    ShowTyping,
    ShowMouse,
    ShowZoom,
    ElementBounds,
    LiveZoom,
    ShowOutlines,
    Spotlight,
}

/// Number settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Num {
    ZoomFactor,
    DisplaySeconds,
    ZoomHoldSeconds,
    FontSize,
    MaxLines,
    SpotSeconds,
    SpotRadius,
    SpotDim,
}

/// (key in the file, default), in the order of `Flag`
pub const FLAGS: [(&str, bool); 8] = [
    ("show_keys", true),
    ("show_typing", true),
    ("show_mouse", true),
    ("show_zoom", true),
    ("use_element_bounds", true),
    ("live_zoom", false),
    ("show_outlines", false),
    ("spotlight_enabled", true),
];

pub struct NumSpec {
    pub key: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub whole: bool,
}

const fn num(key: &'static str, default: f64, min: f64, max: f64, step: f64, whole: bool) -> NumSpec {
    NumSpec { key, default, min, max, step, whole }
}

/// In the order of `Num`
pub const NUMS: [NumSpec; 8] = [
    num("zoom_factor", 3.0, 1.5, 10.0, 0.5, false),
    num("display_seconds", 2.5, 0.5, 15.0, 0.5, false),
    num("zoom_hold_seconds", 4.0, 0.0, 60.0, 1.0, false),
    num("font_size", 22.0, 10.0, 60.0, 1.0, true),
    num("max_lines", 4.0, 1.0, 10.0, 1.0, true),
    num("spotlight_seconds", 5.0, 1.0, 120.0, 1.0, false),
    num("spotlight_radius", 120.0, 30.0, 600.0, 10.0, true),
    num("spotlight_dim", 65.0, 10.0, 95.0, 5.0, true),
];

/// A screen area: x, y, width, height
pub type Area = [i32; 4];

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    flags: [bool; 8],
    nums: [f64; 8],
    pub key_area: Option<Area>,
    pub zoom_area: Option<Area>,
    pub align: String,
    pub spotlight_key: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            flags: FLAGS.map(|f| f.1),
            nums: NUMS.map(|n| n.default),
            key_area: None,
            zoom_area: None,
            align: "left".into(),
            spotlight_key: "Ctrl".into(),
        }
    }
}

impl Config {
    pub fn on(&self, f: Flag) -> bool {
        self.flags[f as usize]
    }

    pub fn set_on(&mut self, f: Flag, v: bool) {
        self.flags[f as usize] = v;
    }

    pub fn get(&self, n: Num) -> f64 {
        self.nums[n as usize]
    }

    /// Store a number, forced into its allowed range. NaN is ignored.
    pub fn set(&mut self, n: Num, v: f64) {
        let s = &NUMS[n as usize];
        if !v.is_nan() {
            let v = v.clamp(s.min, s.max);
            self.nums[n as usize] = if s.whole { v.trunc() } else { v };
        }
    }

    /// Anything missing or damaged falls back to its default.
    pub fn from_json(text: &str) -> Self {
        const ALL_NUMS: [Num; 8] = [
            Num::ZoomFactor, Num::DisplaySeconds, Num::ZoomHoldSeconds, Num::FontSize,
            Num::MaxLines, Num::SpotSeconds, Num::SpotRadius, Num::SpotDim,
        ];
        let mut cfg = Config::default();
        let Ok(v) = serde_json::from_str::<Value>(text) else { return cfg };
        for (i, (key, _)) in FLAGS.iter().enumerate() {
            if let Some(b) = v[*key].as_bool() {
                cfg.flags[i] = b;
            }
        }
        for n in ALL_NUMS {
            if let Some(x) = v[NUMS[n as usize].key].as_f64() {
                cfg.set(n, x);
            }
        }
        cfg.key_area = area(&v["key_area"]);
        cfg.zoom_area = area(&v["zoom_area"]);
        if let Some(s) = v["align"].as_str().filter(|s| ALIGNMENTS.contains(s)) {
            cfg.align = s.into();
        }
        if let Some(s) = v["spotlight_key"].as_str().filter(|s| !s.is_empty()) {
            cfg.spotlight_key = s.into();
        }
        cfg
    }

    pub fn to_json(&self) -> String {
        let mut m = serde_json::Map::new();
        m.insert("key_area".into(), json!(self.key_area));
        m.insert("zoom_area".into(), json!(self.zoom_area));
        for (i, (key, _)) in FLAGS.iter().enumerate() {
            m.insert((*key).into(), json!(self.flags[i]));
        }
        for (s, v) in NUMS.iter().zip(self.nums) {
            m.insert(s.key.into(), if s.whole { json!(v as i64) } else { json!(v) });
        }
        m.insert("align".into(), json!(self.align));
        m.insert("spotlight_key".into(), json!(self.spotlight_key));
        serde_json::to_string_pretty(&Value::Object(m)).unwrap_or_default()
    }

    pub fn load() -> Self {
        std::fs::read_to_string(path()).map(|t| Self::from_json(&t)).unwrap_or_default()
    }

    /// Written to a temporary file first, so a crash can't leave half a file.
    pub fn save(&self) {
        let tmp = path().with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, self.to_json()).and_then(|_| std::fs::rename(&tmp, path())) {
            eprintln!("Could not save settings: {e}");
        }
    }
}

fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".keyviz.json")
}

fn area(v: &Value) -> Option<Area> {
    let a = v.as_array().filter(|a| a.len() == 4)?;
    let mut out = [0; 4];
    for (o, v) in out.iter_mut().zip(a) {
        *o = i32::try_from(v.as_i64()?).ok()?;
    }
    (out[2] >= MIN_AREA.0 && out[3] >= MIN_AREA.1).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let mut c = Config::default();
        c.key_area = Some([-1900, 10, 400, 200]);
        c.set(Num::DisplaySeconds, 3.5);
        c.set(Num::FontSize, 30.0);
        c.set_on(Flag::LiveZoom, true);
        c.spotlight_key = "F9".into();
        assert_eq!(Config::from_json(&c.to_json()), c);
        assert!(c.to_json().contains("\"font_size\": 30,")); // whole, as Python expects
    }

    #[test]
    fn survives_damaged_files() {
        for bad in ["", "[]", "nonsense", "{\"key_area\": 5}", "{\"align\": \"up\", \"show_keys\": 1}"] {
            assert_eq!(Config::from_json(bad), Config::default(), "{bad}");
        }
        let c = Config::from_json(r#"{"max_lines": 0, "font_size": "big", "zoom_area": [0, 0, 5, 5], "spotlight_dim": 999}"#);
        assert_eq!((c.get(Num::MaxLines), c.get(Num::FontSize)), (1.0, 22.0));
        assert_eq!((c.zoom_area, c.get(Num::SpotDim)), (None, 95.0));
    }

    #[test]
    fn ignores_nan() {
        let mut c = Config::default();
        c.set(Num::ZoomFactor, f64::NAN);
        assert_eq!(c.get(Num::ZoomFactor), 3.0);
    }
}
