//! The controls in the settings window. All sizes are for a 100% display and
//! are scaled up by `Panel::px`.

use crate::config::{Area, Config, Flag, Num, ALIGNMENTS, NUMS};
use crate::instance;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const ID_KEY_AREA: u16 = 100;
pub const ID_ZOOM_AREA: u16 = 101;
pub const ID_RECORD: u16 = 102;
pub const ID_PAUSE: u16 = 103;
pub const ID_TEST: u16 = 104;
pub const ID_QUIT: u16 = 105;
pub const ID_ALIGN: u16 = 106;
pub const ID_SPOT_KEY: u16 = 107;
const ID_FLAG: u16 = 200; // + position in FLAG_ROWS
const ID_NUM: u16 = 300; // + position in NUM_ROWS
const ID_SPIN: u16 = 400; // + position in NUM_ROWS

pub const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);
const WIDTH: i32 = 640;
const HEIGHT: i32 = 392;
const RIGHT: i32 = 330; // where the right-hand column starts

const FLAG_ROWS: [(Flag, &str, i32, i32); 8] = [
    (Flag::ShowOutlines, "Show area outlines", 24, 98),
    (Flag::ShowKeys, "Key combinations and special keys", 24, 160),
    (Flag::ShowTyping, "Ordinary typing (letters, numbers)", 24, 184),
    (Flag::ShowMouse, "Mouse clicks, drags and scrolling", 24, 208),
    (Flag::ShowZoom, "Zoom in on clicks and drags", 24, 232),
    (Flag::ElementBounds, "Frame the clicked element", 24, 256),
    (Flag::LiveZoom, "Live magnifier that follows the cursor", 24, 280),
    (Flag::Spotlight, "Enable spotlight", RIGHT + 12, 216),
];

const NUM_ROWS: [(Num, &str, i32); 8] = [
    (Num::ZoomFactor, "Zoom factor (×)", 32),
    (Num::DisplaySeconds, "Keystroke display time (s)", 58),
    (Num::ZoomHoldSeconds, "Zoom display time (s, 0 = keep)", 84),
    (Num::FontSize, "Font size", 110),
    (Num::MaxLines, "Lines shown at once", 136),
    (Num::SpotSeconds, "Time on screen (s)", 266),
    (Num::SpotRadius, "Circle radius (px)", 291),
    (Num::SpotDim, "Screen dimming (%)", 316),
];

const SPOT_KEYS: [&str; 10] = ["Ctrl", "Shift", "Alt", "Win", "Caps Lock", "Esc", "F8", "F9", "F10", "F12"];

pub fn flag_of(id: u16) -> Option<Flag> {
    FLAG_ROWS.get(id.checked_sub(ID_FLAG)? as usize).map(|r| r.0)
}

pub fn num_of(id: u16) -> Option<Num> {
    NUM_ROWS.get(id.checked_sub(ID_NUM)? as usize).map(|r| r.0)
}

pub fn spin_of(id: usize) -> Option<Num> {
    NUM_ROWS.get(id.checked_sub(ID_SPIN as usize)?).map(|r| r.0)
}

pub struct Panel {
    pub hwnd: HWND,
    dpi: i32,
    font: HFONT,
    key_label: HWND,
    zoom_label: HWND,
}

impl Panel {
    pub fn new(hwnd: HWND, cfg: &Config) -> Panel {
        let mut p =
            Panel { hwnd, dpi: 96, font: HFONT::default(), key_label: HWND::default(), zoom_label: HWND::default() };
        p.build(cfg);
        p
    }

    fn px(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }

    /// The whole window's size, borders included.
    pub fn window_size(&self) -> (i32, i32) {
        let mut r = RECT { left: 0, top: 0, right: self.px(WIDTH), bottom: self.px(HEIGHT) };
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut r, STYLE, false, WINDOW_EX_STYLE(0), self.dpi as u32);
        }
        (r.right - r.left, r.bottom - r.top)
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&self, class: PCWSTR, text: &str, style: i32, id: u16, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style as u32);
        let ex = if style.contains(WS_BORDER) { WS_EX_CLIENTEDGE } else { WINDOW_EX_STYLE(0) };
        unsafe {
            let h = CreateWindowExW(ex, class, &HSTRING::from(text), style & !WS_BORDER, self.px(x), self.px(y),
                                    self.px(w), self.px(h), Some(self.hwnd), Some(HMENU(id as usize as _)),
                                    Some(instance()), None)
                .unwrap_or_default();
            SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), None);
            h
        }
    }

    fn label(&self, text: &str, x: i32, y: i32, w: i32) -> HWND {
        self.add(w!("STATIC"), text, 0, 0, x, y, w, 18)
    }

    fn group(&self, text: &str, x: i32, y: i32, w: i32, h: i32) {
        self.add(w!("BUTTON"), text, BS_GROUPBOX, 0, x, y, w, h);
    }

    /// (Re)create every control, for the display the window is on now.
    pub fn build(&mut self, cfg: &Config) {
        const TAB: i32 = WS_TABSTOP.0 as i32;
        unsafe {
            while let Ok(child) = GetWindow(self.hwnd, GW_CHILD) {
                if DestroyWindow(child).is_err() {
                    break;
                }
            }
            self.dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
            let _ = DeleteObject(self.font.into());
            self.font = CreateFontW(-9 * self.dpi / 72, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                                    CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        }
        let button = w!("BUTTON");
        self.group("Screen areas", 12, 10, 306, 118);
        self.add(button, "Set keystroke area…", TAB, ID_KEY_AREA, 24, 32, 130, 26);
        self.key_label = self.label("", 162, 37, 150);
        self.add(button, "Set zoom area…", TAB, ID_ZOOM_AREA, 24, 64, 130, 26);
        self.zoom_label = self.label("", 162, 69, 150);
        self.group("What to show", 12, 138, 306, 172);
        for (i, (_, text, x, y)) in FLAG_ROWS.iter().enumerate() {
            self.add(button, text, TAB | BS_AUTOCHECKBOX, ID_FLAG + i as u16, *x, *y, 280, 20);
        }

        self.group("Appearance and timing", RIGHT, 10, 298, 188);
        self.group("Spotlight (double-tap a key)", RIGHT, 200, 298, 146);
        for (i, (n, text, y)) in NUM_ROWS.iter().enumerate() {
            let i = i as u16;
            self.label(text, RIGHT + 12, y + 3, 190);
            let edit = self.add(w!("EDIT"), "", TAB | WS_BORDER.0 as i32 | ES_AUTOHSCROLL, ID_NUM + i, RIGHT + 210, *y, 74, 23);
            let spin = self.add(UPDOWN_CLASSW, "", (UDS_ALIGNRIGHT | UDS_ARROWKEYS) as i32, ID_SPIN + i, 0, 0, 0, 0);
            unsafe {
                // spin_step() works out each new value, so the range is unused
                SendMessageW(spin, UDM_SETBUDDY, Some(WPARAM(edit.0 as usize)), None);
                SendMessageW(spin, UDM_SETRANGE32, Some(WPARAM(-1000i32 as usize)), Some(LPARAM(1000)));
            }
            self.show_num(cfg, *n);
        }
        let combo = TAB | CBS_DROPDOWNLIST | WS_VSCROLL.0 as i32;
        self.label("Alignment", RIGHT + 12, 165, 190);
        self.add(w!("COMBOBOX"), "", combo, ID_ALIGN, RIGHT + 210, 162, 74, 200);
        self.label("Key to double-tap", RIGHT + 12, 242, 110);
        self.add(w!("COMBOBOX"), "", combo, ID_SPOT_KEY, RIGHT + 122, 239, 82, 240);
        self.add(button, "Record…", TAB, ID_RECORD, RIGHT + 210, 238, 74, 25);

        self.add(button, "Pause", TAB, ID_PAUSE, 12, 322, 84, 28);
        self.add(button, "Test", TAB, ID_TEST, 102, 322, 84, 28);
        self.add(button, "Quit", TAB, ID_QUIT, WIDTH - 96, 354, 84, 28);
        self.label("Ctrl+Alt+K  pause/resume  •  Ctrl+Alt+Z  live magnifier", 12, 362, 400);

        for a in ALIGNMENTS {
            self.combo_add(ID_ALIGN, a);
        }
        for k in SPOT_KEYS {
            self.combo_add(ID_SPOT_KEY, k);
        }
    }

    fn item(&self, id: u16) -> HWND {
        unsafe { GetDlgItem(Some(self.hwnd), id.into()).unwrap_or_default() }
    }

    fn set_text(&self, h: HWND, text: &str) {
        if window_text(h) != text {
            unsafe {
                let _ = SetWindowTextW(h, &HSTRING::from(text));
            }
        }
    }

    fn combo_add(&self, id: u16, text: &str) {
        let s = HSTRING::from(text);
        unsafe { SendMessageW(self.item(id), CB_ADDSTRING, None, Some(LPARAM(s.as_ptr() as isize))) };
    }

    fn combo_select(&self, id: u16, text: &str) {
        let s = HSTRING::from(text);
        let find = || unsafe {
            SendMessageW(self.item(id), CB_FINDSTRINGEXACT, Some(WPARAM(usize::MAX)), Some(LPARAM(s.as_ptr() as isize)))
        };
        if find().0 < 0 {
            self.combo_add(id, text); // a recorded key that isn't in the list
        }
        unsafe { SendMessageW(self.item(id), CB_SETCURSEL, Some(WPARAM(find().0 as usize)), None) };
    }

    pub fn combo_text(&self, id: u16) -> String {
        unsafe {
            let h = self.item(id);
            let i = SendMessageW(h, CB_GETCURSEL, None, None);
            let mut buf = [0u16; 128];
            if i.0 < 0 || SendMessageW(h, CB_GETLBTEXTLEN, Some(WPARAM(i.0 as usize)), None).0 >= 127 {
                return String::new();
            }
            let n = SendMessageW(h, CB_GETLBTEXT, Some(WPARAM(i.0 as usize)), Some(LPARAM(buf.as_mut_ptr() as isize)));
            String::from_utf16_lossy(&buf[..n.0.max(0) as usize])
        }
    }

    pub fn checked(&self, flag: Flag) -> bool {
        let i = FLAG_ROWS.iter().position(|r| r.0 == flag).unwrap_or(0);
        unsafe { SendMessageW(self.item(ID_FLAG + i as u16), BM_GETCHECK, None, None).0 == 1 }
    }

    /// The number typed in a box, or None while it is half typed.
    pub fn number(&self, n: Num) -> Option<f64> {
        window_text(self.item(num_id(n))).trim().replace(',', ".").parse().ok()
    }

    pub fn show_num(&self, cfg: &Config, n: Num) {
        self.set_text(self.item(num_id(n)), &format_num(cfg.get(n), NUMS[n as usize].whole));
    }

    /// Make every control except the number boxes match the settings.
    pub fn refresh(&self, cfg: &Config, key: &Area, zoom: &Area, paused: bool, recording: bool) {
        for (i, (f, ..)) in FLAG_ROWS.iter().enumerate() {
            let on = WPARAM(cfg.on(*f) as usize);
            unsafe { SendMessageW(self.item(ID_FLAG + i as u16), BM_SETCHECK, Some(on), None) };
        }
        self.combo_select(ID_ALIGN, &cfg.align);
        self.combo_select(ID_SPOT_KEY, &cfg.spotlight_key);
        for (h, a) in [(self.key_label, key), (self.zoom_label, zoom)] {
            self.set_text(h, &format!("{}×{} at ({}, {})", a[2], a[3], a[0], a[1]));
        }
        self.set_text(self.item(ID_PAUSE), if paused { "Resume" } else { "Pause" });
        self.set_text(self.item(ID_RECORD), if recording { "Press key…" } else { "Record…" });
    }
}

fn num_id(n: Num) -> u16 {
    ID_NUM + NUM_ROWS.iter().position(|r| r.0 == n).unwrap_or(0) as u16
}

fn format_num(v: f64, whole: bool) -> String {
    if whole {
        format!("{v:.0}")
    } else {
        format!("{v:?}") // always with a decimal point: 3.0
    }
}

pub fn window_text(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}
