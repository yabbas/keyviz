//! Turns raw key and mouse events into the lines shown on screen, and spots
//! hotkeys and double-taps. No Windows calls here, so all of it can be tested.
//! Times are in seconds from any fixed starting point.

use crate::config::{Config, Flag, Num};

// Modifier bits, in the order they are written
pub const CTRL: u8 = 1;
pub const WIN: u8 = 2;
pub const ALT: u8 = 4;
pub const ALTGR: u8 = 8;
pub const SHIFT: u8 = 16;
const MOD_NAMES: [(u8, &str); 5] = [(CTRL, "Ctrl"), (WIN, "Win"), (ALT, "Alt"), (ALTGR, "AltGr"), (SHIFT, "Shift")];

const DRAG_THRESHOLD: f64 = 8.0;
const DOUBLE_TAP_SECONDS: f64 = 0.45; // longest gap between the two taps
const TAP_MAX_SECONDS: f64 = 0.35; // a key held longer than this is not a tap
const MAX_TYPING: usize = 200; // characters kept for Backspace
const VK_BACK: u32 = 0x08;
const VK_K: u32 = 0x4B;
const VK_Z: u32 = 0x5A;

pub fn mod_prefix(mods: u8) -> String {
    MOD_NAMES.iter().filter(|m| mods & m.0 != 0).map(|m| format!("{} + ", m.1)).collect()
}

/// A key press or release.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub vk: u32,
    pub down: bool,
    /// What the key types with the current Shift / AltGr / Caps Lock
    pub ch: Option<char>,
    /// What is printed on the key in the current keyboard layout
    pub base: Option<char>,
    /// This key as a modifier bit, or 0
    pub modifier: u8,
    /// Modifiers physically held just before this event
    pub held: u8,
}

pub fn key_label(k: &Key) -> String {
    let name = match k.vk {
        0x08 => "Backspace ⌫",
        0x09 => "Tab ⇥",
        0x0D => "Enter ⏎",
        0x13 => "Pause",
        0x14 => "Caps Lock",
        0x1B => "Esc",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2C => "PrtSc",
        0x2D => "Ins",
        0x2E => "Del",
        0x5D => "Menu",
        0x90 => "Num Lock",
        0x91 => "Scroll Lock",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        0xAD => "Mute",
        0xAE => "Volume −",
        0xAF => "Volume +",
        0xB0 => "Next track",
        0xB1 => "Previous track",
        0xB3 => "Play/Pause",
        _ => "",
    };
    if !name.is_empty() {
        return name.into();
    }
    match k.vk {
        0x60..=0x69 => return format!("Num {}", k.vk - 0x60),
        0x70..=0x87 => return format!("F{}", k.vk - 0x6F),
        _ => {}
    }
    match k.base.or(k.ch).filter(|c| !c.is_control()) {
        Some(c) => c.to_uppercase().collect(),
        None => format!("Key {}", k.vk),
    }
}

/// Name used for the spotlight key; left and right modifiers count as one.
fn trigger_name(k: &Key) -> String {
    match MOD_NAMES.iter().find(|m| m.0 == k.modifier) {
        Some(m) => m.1.into(),
        None => key_label(k),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Combo,
    Typing,
    Mouse,
    Scroll,
    Info,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub kind: Kind,
    pub text: String,
    /// Touchpads scroll in fractions of a notch
    count: f64,
    t: f64,
    id: u64,
}

impl Line {
    pub fn display(&self) -> String {
        if self.kind == Kind::Typing {
            let n = self.text.chars().count();
            if n > 40 {
                return format!("…{}", self.text.chars().skip(n - 39).collect::<String>());
            }
            return self.text.clone();
        }
        match (self.count + 0.5) as u64 {
            0 | 1 => self.text.clone(),
            n => format!("{}  ×{n}", self.text),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

impl Button {
    fn name(self) -> &'static str {
        ["Left", "Right", "Middle (wheel)", "X1", "X2"][self as usize]
    }
}

/// Something the application has to do in response to an event.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    TogglePause,
    ToggleLiveZoom,
    ToggleSpotlight,
    SpotlightKey(String),
    /// New caption for the picture of the latest click
    Caption(String),
    Drag { from: (f64, f64), to: (f64, f64), caption: String },
}

struct LastClick {
    button: Button,
    x: f64,
    y: f64,
    t: f64,
    n: u8,
    line: u64,
}

#[derive(Default)]
pub struct Engine {
    pub lines: Vec<Line>,
    pub dirty: bool,
    pub paused: bool,
    pub recording: bool,
    pub double_click: f64,
    next_id: u64,
    mods: u8,
    chord: u8,
    mod_used: bool,
    hotkey_down: bool,
    tap_down: Option<(String, f64)>,
    last_tap: Option<f64>,
    press: [Option<(f64, f64, f64, String)>; 5],
    last_click: Option<LastClick>,
}

impl Engine {
    pub fn new(double_click: f64) -> Self {
        Engine { double_click, dirty: true, ..Default::default() }
    }

    /// Add a line, unless the user has switched that kind off. Returns its id.
    pub fn add_line(&mut self, cfg: &Config, kind: Kind, text: String, count: f64, t: f64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let shown = match kind {
            Kind::Combo => cfg.on(Flag::ShowKeys),
            Kind::Typing => cfg.on(Flag::ShowTyping),
            Kind::Mouse | Kind::Scroll => cfg.on(Flag::ShowMouse),
            Kind::Info => true,
        };
        if shown {
            self.lines.push(Line { kind, text, count, t, id });
            let extra = self.lines.len().saturating_sub(cfg.get(Num::MaxLines) as usize);
            self.lines.drain(..extra);
            self.dirty = true;
        }
        id
    }

    fn last(&mut self, kind: Kind) -> Option<&mut Line> {
        self.lines.last_mut().filter(|l| l.kind == kind)
    }

    /// Drop lines that have been up long enough.
    pub fn expire(&mut self, cfg: &Config, now: f64) {
        let before = self.lines.len();
        let keep = cfg.get(Num::DisplaySeconds);
        self.lines.retain(|l| now - l.t < keep);
        self.dirty |= self.lines.len() != before;
    }

    /// When the next line is due to disappear.
    pub fn next_expiry(&self, cfg: &Config) -> Option<f64> {
        self.lines.iter().map(|l| l.t + cfg.get(Num::DisplaySeconds)).reduce(f64::min)
    }

    pub fn set_paused(&mut self, cfg: &Config, paused: bool, t: f64) {
        self.paused = paused;
        self.lines.clear();
        self.press = Default::default();
        self.last_click = None;
        let text = if paused { "KeyViz paused" } else { "KeyViz on" };
        self.add_line(cfg, Kind::Info, text.into(), 1.0, t);
    }

    /// Forget what is held down, after a spell of not listening.
    pub fn reset_input(&mut self) {
        self.mods = 0;
        self.press = Default::default();
        self.tap_down = None;
        self.last_tap = None;
    }

    pub fn key(&mut self, cfg: &Config, k: &Key, t: f64) -> Option<Cmd> {
        if self.recording {
            if !k.down {
                return None;
            }
            self.recording = false;
            return Some(Cmd::SpotlightKey(trigger_name(k)));
        }
        let tapped = !self.paused && self.track_tap(cfg, k, t);
        let cmd = self.key_line(cfg, k, t);
        cmd.or(tapped.then_some(Cmd::ToggleSpotlight))
    }

    /// Is this event the end of a clean double-tap of the spotlight key?
    fn track_tap(&mut self, cfg: &Config, k: &Key, t: f64) -> bool {
        let name = trigger_name(k);
        let ours = name == cfg.spotlight_key;
        if k.down {
            match &self.tap_down {
                Some((held, _)) if *held == name => return false, // auto-repeat
                None if ours => {}
                _ => self.last_tap = None, // another key got involved
            }
            self.tap_down = Some((name, t));
            return false;
        }
        let Some((_, since)) = self.tap_down.take_if(|(held, _)| *held == name) else { return false };
        if !ours || t - since > TAP_MAX_SECONDS {
            self.last_tap = None;
            return false;
        }
        if self.last_tap.is_some_and(|last| t - last <= DOUBLE_TAP_SECONDS) {
            self.last_tap = None;
            return cfg.on(Flag::Spotlight);
        }
        self.last_tap = Some(t);
        false
    }

    fn key_line(&mut self, cfg: &Config, k: &Key, t: f64) -> Option<Cmd> {
        if k.modifier != 0 {
            self.hotkey_down = false;
            if k.down {
                self.mods &= k.held; // forget keys whose release we never saw (Win + L)
                if self.mods == 0 {
                    self.chord = 0;
                    self.mod_used = false;
                }
                self.mods |= k.modifier;
                self.chord |= k.modifier;
            } else {
                self.mods &= !k.modifier;
                // a modifier tapped on its own, e.g. the Windows key
                if self.mods == 0 && !self.mod_used && self.chord & !SHIFT != 0 && !self.paused {
                    self.mod_used = true;
                    let text = mod_prefix(self.chord);
                    self.combo(cfg, text.trim_end_matches(" + ").into(), t);
                }
            }
            return None;
        }
        if !k.down {
            if k.vk == VK_K || k.vk == VK_Z {
                self.hotkey_down = false;
            }
            return None;
        }
        self.mods = k.held;
        self.mod_used = true;

        let hot = self.mods & (CTRL | ALT) == CTRL | ALT || (self.mods & ALTGR != 0 && k.ch.is_none());
        if hot && (k.vk == VK_K || k.vk == VK_Z) {
            // holding the keys auto-repeats, which must not toggle again
            if std::mem::replace(&mut self.hotkey_down, true) {
                return None;
            }
            return match k.vk {
                VK_K => Some(Cmd::TogglePause),
                _ if self.paused => None,
                _ => Some(Cmd::ToggleLiveZoom),
            };
        }
        if self.paused {
            return None;
        }

        if self.mods & !(SHIFT | ALTGR) == 0 {
            if let Some(c) = k.ch.filter(|c| !c.is_control()) {
                if cfg.on(Flag::ShowTyping) {
                    self.typed(cfg, c, t);
                }
                return None;
            }
            if k.vk == VK_BACK {
                if let Some(line) = self.last(Kind::Typing) {
                    line.text.pop();
                    line.t = t;
                    let empty = line.text.is_empty();
                    if empty {
                        self.lines.pop();
                    }
                    self.dirty = true;
                    return None;
                }
            }
        }
        self.combo(cfg, mod_prefix(self.mods) + &key_label(k), t);
        None
    }

    fn typed(&mut self, cfg: &Config, c: char, t: f64) {
        let Some(line) = self.last(Kind::Typing) else {
            self.add_line(cfg, Kind::Typing, c.into(), 1.0, t);
            return;
        };
        line.text.push(c);
        if line.text.chars().count() > MAX_TYPING {
            line.text.remove(0);
        }
        line.t = t;
        self.dirty = true;
    }

    fn combo(&mut self, cfg: &Config, text: String, t: f64) {
        self.add_or_count(cfg, Kind::Combo, text, 1.0, t, f64::INFINITY);
    }

    /// Add to the last line's count if it says the same thing, else add a line.
    fn add_or_count(&mut self, cfg: &Config, kind: Kind, text: String, n: f64, t: f64, within: f64) {
        if let Some(line) = self.last(kind).filter(|l| l.text == text && t - l.t < within) {
            line.count += n;
            line.t = t;
            self.dirty = true;
        } else {
            self.add_line(cfg, kind, text, n, t);
        }
    }

    /// A mouse button went down or up. A press returns the caption for its picture.
    pub fn click(&mut self, cfg: &Config, x: f64, y: f64, b: Button, down: bool, held: u8, t: f64) -> Option<Cmd> {
        self.mods = held;
        self.mod_used = true;
        self.tap_down = None;
        self.last_tap = None;
        if self.paused {
            return None;
        }
        if down {
            let prefix = mod_prefix(held);
            let caption = format!("{prefix}{} Click", b.name());
            self.press[b as usize] = Some((x, y, t, prefix));
            return Some(Cmd::Caption(caption));
        }
        let (px, py, pt, prefix) = self.press[b as usize].take()?;
        let dist = (x - px).hypot(y - py);
        if dist > DRAG_THRESHOLD {
            let text = format!("{prefix}{} Drag  {} px", b.name(), dist as i64);
            self.add_line(cfg, Kind::Mouse, text.clone(), 1.0, t);
            self.last_click = None;
            return Some(Cmd::Drag { from: (px, py), to: (x, y), caption: text });
        }
        let again = self.last_click.take().filter(|c| {
            c.button == b && c.n < 3 && pt - c.t <= self.double_click && (px - c.x).hypot(py - c.y) <= 6.0
        });
        let n = again.as_ref().map_or(1, |c| c.n + 1);
        let text = format!("{prefix}{}{} Click", b.name(), ["", " Double", " Triple"][n as usize - 1]);
        let old = again.and_then(|c| self.lines.iter_mut().find(|l| l.id == c.line));
        let line = if let Some(l) = old {
            l.text = text.clone();
            l.t = t;
            self.dirty = true;
            l.id
        } else {
            self.add_line(cfg, Kind::Mouse, text.clone(), 1.0, t)
        };
        self.last_click = Some(LastClick { button: b, x: px, y: py, t: pt, n, line });
        Some(Cmd::Caption(text))
    }

    /// The wheel turned by this many notches: up and right are positive.
    pub fn scroll(&mut self, cfg: &Config, dx: f64, dy: f64, held: u8, t: f64) {
        self.mods = held;
        self.mod_used = true;
        if self.paused || (dx == 0.0 && dy == 0.0) {
            return;
        }
        let (arrow, n) = match (dx, dy) {
            (_, dy) if dy > 0.0 => ("↑", dy),
            (_, dy) if dy < 0.0 => ("↓", -dy),
            (dx, _) if dx > 0.0 => ("→", dx),
            (dx, _) => ("←", -dx),
        };
        let text = format!("{}Scroll {arrow}", mod_prefix(held));
        self.add_or_count(cfg, Kind::Scroll, text, n, t, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct T {
        e: Engine,
        cfg: Config,
        t: f64,
    }

    impl T {
        fn new() -> Self {
            T { e: Engine::new(0.5), cfg: Config::default(), t: 100.0 }
        }
        fn ev(&mut self, vk: u32, ch: Option<char>, modifier: u8, held: u8, down: bool) -> Option<Cmd> {
            self.t += 0.05;
            let base = char::from_u32(vk).filter(|c| c.is_ascii_alphanumeric());
            self.e.key(&self.cfg, &Key { vk, down, ch, base, modifier, held }, self.t)
        }
        fn typ(&mut self, s: &str) {
            for c in s.chars() {
                self.ev(c.to_ascii_uppercase() as u32, Some(c), 0, 0, true);
            }
        }
        fn press(&mut self, vk: u32, held: u8) -> Option<Cmd> {
            self.ev(vk, None, 0, held, true)
        }
        fn tap(&mut self, m: u8) -> Option<Cmd> {
            self.ev(0xA2, None, m, 0, true);
            self.ev(0xA2, None, m, m, false)
        }
        fn click(&mut self, x: f64, down: bool) -> Option<Cmd> {
            self.t += 0.05;
            self.e.click(&self.cfg, x, 0.0, Button::Left, down, 0, self.t)
        }
        fn scroll(&mut self, dy: f64) {
            self.t += 0.05;
            self.e.scroll(&self.cfg, 0.0, dy, 0, self.t)
        }
        fn shown(&self) -> Vec<String> {
            self.e.lines.iter().map(Line::display).collect()
        }
    }

    #[test]
    fn typing_and_backspace() {
        let mut t = T::new();
        t.typ("hi!");
        t.press(VK_BACK, 0);
        assert_eq!(t.shown(), ["hi"]);
        t.press(VK_BACK, 0);
        t.press(VK_BACK, 0);
        assert!(t.shown().is_empty()); // no empty box left behind
        t.press(VK_BACK, 0);
        assert_eq!(t.shown(), ["Backspace ⌫"]);
    }

    #[test]
    fn long_typing_is_shortened() {
        let mut t = T::new();
        t.typ(&"é".repeat(300));
        assert_eq!(t.e.lines[0].text.chars().count(), MAX_TYPING);
        assert_eq!(t.shown()[0].chars().count(), 40);
    }

    #[test]
    fn combos_count_repeats() {
        let mut t = T::new();
        t.press(0x53, CTRL | SHIFT);
        t.press(0x53, CTRL | SHIFT);
        assert_eq!(t.shown(), ["Ctrl + Shift + S  ×2"]);
    }

    #[test]
    fn altgr_character_is_typing() {
        let mut t = T::new();
        t.ev(0x34, Some('€'), 0, ALTGR, true);
        assert_eq!((t.shown(), t.e.lines[0].kind), (vec!["€".to_string()], Kind::Typing));
        // AltGr + Z types ż on a Polish keyboard: not the magnifier hotkey
        assert_eq!(t.ev(VK_Z, Some('ż'), 0, ALTGR, true), None);
        assert_eq!(t.shown(), ["€ż"]);
    }

    #[test]
    fn lone_modifier_and_missed_release() {
        let mut t = T::new();
        t.tap(WIN);
        assert_eq!(t.shown(), ["Win"]);
        t.ev(0x5B, None, WIN, 0, true); // Win + L: its release is never seen
        t.press(0x4C, WIN);
        t.e.lines.clear();
        t.tap(CTRL);
        assert_eq!(t.shown(), ["Ctrl"]);
        t.e.lines.clear();
        t.tap(SHIFT);
        assert!(t.shown().is_empty());
    }

    #[test]
    fn held_pause_hotkey_toggles_once() {
        let mut t = T::new();
        assert_eq!(t.press(VK_K, CTRL | ALT), Some(Cmd::TogglePause));
        t.e.set_paused(&t.cfg.clone(), true, t.t);
        for _ in 0..5 {
            assert_eq!(t.press(VK_K, CTRL | ALT), None);
        }
        t.typ("secret");
        t.click(0.0, true);
        t.click(0.0, false);
        t.scroll(1.0);
        assert_eq!(t.press(VK_Z, CTRL | ALT), None);
        assert_eq!(t.shown(), ["KeyViz paused"]);
        t.ev(VK_K, None, 0, 0, false);
        assert_eq!(t.press(VK_K, CTRL | ALT), Some(Cmd::TogglePause));
    }

    #[test]
    fn double_tap() {
        let mut t = T::new();
        assert_eq!(t.tap(CTRL), None);
        assert_eq!(t.tap(CTRL), Some(Cmd::ToggleSpotlight));
        assert_eq!(t.tap(CTRL), None);
        t.typ("a"); // another key in between
        t.ev(0x41, None, 0, 0, false);
        assert_eq!(t.tap(CTRL), None);
        t.t += 1.0; // too slow
        assert_eq!(t.tap(CTRL), None);
    }

    #[test]
    fn records_a_key() {
        let mut t = T::new();
        t.e.recording = true;
        assert_eq!(t.press(0x78, 0), Some(Cmd::SpotlightKey("F9".into())));
        assert!(t.shown().is_empty() && !t.e.recording);
    }

    #[test]
    fn clicks_double_triple_and_drag() {
        let mut t = T::new();
        for want in ["Left Click", "Left Double Click", "Left Triple Click"] {
            t.click(0.0, true);
            assert_eq!(t.click(0.0, false), Some(Cmd::Caption(want.into())));
            assert_eq!(t.shown(), [want]);
        }
        t.click(0.0, true);
        assert!(matches!(t.click(300.0, false), Some(Cmd::Drag { .. })));
        assert_eq!(t.shown(), ["Left Triple Click", "Left Drag  300 px"]);
    }

    #[test]
    fn scrolling_adds_up() {
        let mut t = T::new();
        for _ in 0..8 {
            t.scroll(0.25);
        }
        assert_eq!(t.shown(), ["Scroll ↑  ×2"]);
        t.scroll(-0.25);
        t.scroll(0.0);
        assert_eq!(t.shown(), ["Scroll ↑  ×2", "Scroll ↓"]);
    }

    #[test]
    fn limits_hides_and_expires() {
        let mut t = T::new();
        t.cfg.set(Num::MaxLines, 2.0);
        for vk in 0x70..0x74 {
            t.press(vk, 0);
        }
        assert_eq!(t.shown(), ["F3", "F4"]);
        assert!(t.e.next_expiry(&t.cfg).unwrap() > t.t);
        t.e.expire(&t.cfg, t.t + 60.0);
        assert!(t.shown().is_empty() && t.e.next_expiry(&t.cfg).is_none());
        t.cfg.set_on(Flag::ShowTyping, false);
        t.cfg.set_on(Flag::ShowMouse, false);
        t.typ("abc");
        t.scroll(1.0);
        assert!(t.shown().is_empty());
    }
}
