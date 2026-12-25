//! The windows drawn over the desktop: keystrokes, zoom, spotlight and the
//! sheet used to choose a screen area.

use crate::capture::Picture;
use crate::config::{Area, Config, Flag, Num, MIN_AREA};
use crate::engine::{Kind, Line};
use crate::geom::Rect;
use crate::gfx::{Canvas, Font};
use crate::{instance, post_main, virtual_screen, WM_AREA_PICKED};
use std::cell::Cell;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

const YELLOW: u32 = 0xFFFF_D400;
const KEY_COLOUR: COLORREF = COLORREF(0x0003_0201); // made fully transparent
const GDI_YELLOW: COLORREF = COLORREF(0x0000_D4FF);

/// Never takes focus, never appears in Alt+Tab, and lets clicks straight through.
const OVERLAY_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0,
);

pub fn register_classes() {
    unsafe {
        for (name, proc, cursor) in [
            (w!("KeyVizOverlay"), plain_proc as unsafe extern "system" fn(_, _, _, _) -> _, IDC_ARROW),
            (w!("KeyVizSpotlight"), spotlight_proc, IDC_ARROW),
            (w!("KeyVizPicker"), picker_proc, IDC_CROSS),
        ] {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance(),
                lpszClassName: name,
                hCursor: LoadCursorW(None, cursor).unwrap_or_default(),
                ..Default::default()
            });
        }
    }
}

unsafe extern "system" fn plain_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

/// Draw off screen, then copy, so that nothing flickers.
unsafe fn paint_buffered(hwnd: HWND, draw: impl FnOnce(HDC, &RECT)) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let r = ps.rcPaint;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w > 0 && h > 0 {
        let mem = CreateCompatibleDC(Some(dc));
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let old = SelectObject(mem, bmp.into());
        let _ = SetViewportOrgEx(mem, -r.left, -r.top, None);
        FillRect(mem, &r, HBRUSH(GetStockObject(BLACK_BRUSH).0));
        draw(mem, &r);
        let _ = BitBlt(dc, r.left, r.top, w, h, Some(mem), r.left, r.top, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    }
    let _ = EndPaint(hwnd, &ps);
}

fn raise(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

// ---------------------------------------------------------------- overlays

/// A see-through window showing whatever is drawn on its canvas.
pub struct Overlay {
    hwnd: HWND,
    area: Area,
    alpha: u8,
    canvas: Option<Canvas>,
    pub shown: bool,
}

impl Overlay {
    fn new(area: Area, alpha: u8) -> windows::core::Result<Overlay> {
        let hwnd = unsafe {
            CreateWindowExW(OVERLAY_STYLE, w!("KeyVizOverlay"), w!("KeyViz overlay"), WS_POPUP, area[0], area[1],
                            area[2], area[3], None, None, Some(instance()), None)?
        };
        Ok(Overlay { hwnd, area, alpha, canvas: None, shown: false })
    }

    pub fn set_area(&mut self, area: Area) {
        self.area = area;
        self.canvas = None;
    }

    pub fn hide(&mut self) {
        if self.shown {
            self.shown = false;
            self.canvas = None; // nothing to keep in memory while hidden
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn raise(&self) {
        if self.shown {
            raise(self.hwnd);
        }
    }

    fn draw(&mut self, f: impl FnOnce(&Canvas)) {
        if self.canvas.is_none() {
            self.canvas = Canvas::new(self.area[2], self.area[3]);
        }
        let Some(c) = &self.canvas else { return };
        c.clear();
        f(c);
        c.present(self.hwnd, self.area[0], self.area[1], self.alpha);
        if !self.shown {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            raise(self.hwnd);
        }
    }
}

fn outline(c: &Canvas, label: &str, font: &Font) {
    c.rect(2.0, 2.0, c.w as f32 - 4.0, c.h as f32 - 4.0, YELLOW, 2.0, true);
    c.text(label, font, 10.0, 8.0, YELLOW);
}

pub struct KeyOverlay {
    pub win: Overlay,
    font: Font,
    points: f64,
    small: Font,
}

impl KeyOverlay {
    pub fn new(cfg: &Config, area: Area) -> windows::core::Result<Self> {
        let points = cfg.get(Num::FontSize);
        Ok(KeyOverlay { win: Overlay::new(area, 237)?, font: Font::new(points as f32), points, small: Font::new(11.0) })
    }

    pub fn render(&mut self, cfg: &Config, lines: &[Line]) {
        if lines.is_empty() && !cfg.on(Flag::ShowOutlines) {
            return self.win.hide();
        }
        if self.points != cfg.get(Num::FontSize) {
            self.points = cfg.get(Num::FontSize);
            self.font = Font::new(self.points as f32);
        }
        let (font, small) = (&self.font, &self.small);
        self.win.draw(|c| draw_lines(c, cfg, lines, font, small));
    }
}

/// Newest line at the bottom, going up until there is no more room.
fn draw_lines(c: &Canvas, cfg: &Config, lines: &[Line], font: &Font, small: &Font) {
    if cfg.on(Flag::ShowOutlines) {
        outline(c, "Keystroke area", small);
    }
    const EDGE: f32 = 8.0;
    let em = font.height / 1.33;
    let (padx, pady) = ((em * 0.45).max(10.0), (em * 0.19).max(4.0));
    let height = (font.height + 2.0 * pady).round();
    let mut y = c.h as f32 - EDGE;
    for line in lines.iter().rev() {
        if y - height < 0.0 {
            break;
        }
        let (back, fore) = match line.kind {
            Kind::Combo => (0xFF2A2A2E, 0xFFFFFFFF),
            Kind::Typing => (0xFF14532D, 0xFFEAFFF0),
            Kind::Mouse => (0xFF1E3A8A, 0xFFE8EFFF),
            Kind::Scroll => (0xFF4C1D95, 0xFFF3ECFF),
            Kind::Info => (0xFF7C2D12, 0xFFFFF3E8),
        };
        let text = line.display();
        let width = (c.text_width(&text, font) + 2.0 * padx).ceil();
        let x = match cfg.align.as_str() {
            "right" => c.w as f32 - EDGE - width,
            "centre" => ((c.w as f32 - width) / 2.0).round(),
            _ => EDGE,
        };
        c.round_rect(x, y - height, width, height, height / 3.2, back);
        c.text(&text, font, x + padx, y - height + pady, fore);
        y -= height + 6.0;
    }
}

pub struct ZoomOverlay {
    pub win: Overlay,
    caption_font: Font,
    small: Font,
}

impl ZoomOverlay {
    pub fn new(area: Area) -> windows::core::Result<Self> {
        Ok(ZoomOverlay { win: Overlay::new(area, 255)?, caption_font: Font::new(12.0), small: Font::new(11.0) })
    }

    /// Show no picture: just the outline of the area if that is switched on.
    pub fn clear(&mut self, cfg: &Config) {
        if cfg.on(Flag::ShowOutlines) {
            let small = &self.small;
            self.win.draw(|c| outline(c, "Zoom area", small));
        } else {
            self.win.hide();
        }
    }

    pub fn render(&mut self, pic: &Picture, caption: &str, best: bool) {
        let font = &self.caption_font;
        self.win.draw(|c| draw_picture(c, pic, caption, font, best));
    }
}

fn draw_picture(c: &Canvas, pic: &Picture, caption: &str, font: &Font, best: bool) {
    let v = pic.view.rounded();
    let s = (c.w as f64 / v.w()).min(c.h as f64 / v.h());
    let (w, h) = ((v.w() * s).floor() as f32, (v.h() * s).floor() as f32);
    let (x0, y0) = (((c.w as f32 - w) / 2.0).floor(), ((c.h as f32 - h) / 2.0).floor());
    c.shot(&pic.shot, &v, x0, y0, w, h, best);
    let to = |x: f64, y: f64| (x0 + ((x - v.l) * s) as f32, y0 + ((y - v.t) * s) as f32);

    if let Some(e) = &pic.elem {
        let (a, b) = (to(e.l, e.t), to(e.r, e.b));
        c.rect(a.0, a.1, b.0 - a.0, b.1 - a.1, 0xFF00C8FF, 3.0, false);
    }
    if let Some((from, end)) = pic.drag {
        const ORANGE: u32 = 0xFFFF8C00;
        let (a, b) = (to(from.0, from.1), to(end.0, end.1));
        let angle = (b.1 - a.1).atan2(b.0 - a.0);
        let barb = |da: f32| (b.0 - 20.0 * (angle + da).cos(), b.1 - 20.0 * (angle + da).sin());
        c.line(a, (b.0 - 10.0 * angle.cos(), b.1 - 10.0 * angle.sin()), ORANGE, 5.0);
        c.dot(a.0, a.1, 7.0, ORANGE);
        c.polygon(&[b, barb(-0.45), barb(0.45)], ORANGE);
    } else if let Some(p) = pic.point {
        let (x, y) = to(p.0, p.1);
        c.ring(x, y, 16.0, 0xFF000000, 6.0);
        c.ring(x, y, 16.0, 0xFFFFD200, 3.0);
        c.dot(x, y, 3.0, 0xFFFFD200);
    }
    c.rect(x0 + 1.5, y0 + 1.5, w - 3.0, h - 3.0, YELLOW, 3.0, false);

    let text = if pic.desc.is_empty() { caption.to_string() } else { format!("{caption}  •  {}", pic.desc) };
    if !text.is_empty() {
        let (tx, ty) = (x0 + 12.0, y0 + h - 12.0 - font.height);
        c.fill_rect(tx - 5.0, ty - 3.0, c.text_width(&text, font) + 10.0, font.height + 6.0, 0xFF000000);
        c.text(&text, font, tx, ty, 0xFFFFFFFF);
    }
}

// --------------------------------------------------------------- spotlight

thread_local! {
    /// The clear circle in window coordinates: centre x, centre y, radius
    static HOLE: Cell<(i32, i32, i32)> = const { Cell::new((0, 0, 0)) };
}

fn hole_rect((x, y, r): (i32, i32, i32)) -> RECT {
    let r = r + 4;
    RECT { left: x - r, top: y - r, right: x + r, bottom: y + r }
}

unsafe extern "system" fn spotlight_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_buffered(h, |dc, _| {
                let (x, y, r) = HOLE.get();
                let pen = CreatePen(PS_SOLID, 4, GDI_YELLOW);
                let brush = CreateSolidBrush(KEY_COLOUR);
                let (op, ob) = (SelectObject(dc, pen.into()), SelectObject(dc, brush.into()));
                let _ = Ellipse(dc, x - r, y - r, x + r, y + r);
                SelectObject(dc, op);
                SelectObject(dc, ob);
                let _ = DeleteObject(pen.into());
                let _ = DeleteObject(brush.into());
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

/// Dims the whole desktop except for a circle that follows the pointer.
pub struct Spotlight {
    hwnd: HWND,
    until: f64,
    alpha: u8,
    origin: (i32, i32),
}

impl Spotlight {
    pub fn start(cfg: &Config, now: f64) -> Option<Spotlight> {
        let [x, y, w, h] = virtual_screen();
        let hwnd = unsafe {
            CreateWindowExW(OVERLAY_STYLE, w!("KeyVizSpotlight"), w!("KeyViz spotlight"), WS_POPUP, x, y, w, h, None,
                            None, Some(instance()), None)
                .ok()?
        };
        let mut s = Spotlight { hwnd, until: now + cfg.get(Num::SpotSeconds), alpha: 0, origin: (x, y) };
        unsafe {
            // invisible until painted, or it would flash solid black
            let _ = SetLayeredWindowAttributes(hwnd, KEY_COLOUR, 0, LWA_COLORKEY | LWA_ALPHA);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        s.update(cfg, now);
        Some(s)
    }

    pub fn raise(&self) {
        raise(self.hwnd);
    }

    /// Follow the pointer. Returns false when the time is up.
    pub fn update(&mut self, cfg: &Config, now: f64) -> bool {
        let left = self.until - now;
        if left <= 0.0 {
            return false;
        }
        let mut p = POINT::default();
        unsafe {
            if GetCursorPos(&mut p).is_ok() {
                let new = (p.x - self.origin.0, p.y - self.origin.1, cfg.get(Num::SpotRadius) as i32);
                let old = HOLE.replace(new);
                if old != new {
                    let _ = InvalidateRect(Some(self.hwnd), Some(&hole_rect(old)), false);
                    let _ = InvalidateRect(Some(self.hwnd), Some(&hole_rect(new)), false);
                }
                let _ = UpdateWindow(self.hwnd);
            }
            let fade = (left / 0.4).min(1.0); // fade out at the end
            let alpha = (cfg.get(Num::SpotDim) / 100.0 * fade * 255.0) as u8;
            if alpha != self.alpha {
                self.alpha = alpha;
                let _ = SetLayeredWindowAttributes(self.hwnd, KEY_COLOUR, alpha, LWA_COLORKEY | LWA_ALPHA);
            }
        }
        true
    }
}

impl Drop for Spotlight {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

// ------------------------------------------------------------- area picker

#[derive(Clone, Copy, Default)]
struct Picking {
    start: Option<(i32, i32)>,
    now: (i32, i32),
    origin: (i32, i32),
    zoom: bool,
}

thread_local! {
    static PICK: Cell<Picking> = Cell::new(Picking::default());
    static PICKED: Cell<Option<Area>> = const { Cell::new(None) };
}

/// The area just chosen, or None if the user cancelled.
pub fn take_picked() -> Option<Area> {
    PICKED.take()
}

/// Cover the desktop with a sheet on which to drag a rectangle. Sends
/// WM_AREA_PICKED to the main window when finished.
pub fn pick_area(zoom: bool) -> bool {
    let [x, y, w, h] = virtual_screen();
    PICK.set(Picking { origin: (x, y), zoom, ..Default::default() });
    PICKED.set(None);
    unsafe {
        let Ok(hwnd) = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("KeyVizPicker"),
                                       w!("Choose an area"), WS_POPUP, x, y, w, h, None, None, Some(instance()), None)
        else {
            return false;
        };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 115, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    true
}

fn span(p: &Picking) -> Option<RECT> {
    let s = p.start?;
    Some(RECT { left: s.0.min(p.now.0), top: s.1.min(p.now.1), right: s.0.max(p.now.0), bottom: s.1.max(p.now.1) })
}

unsafe fn redraw(h: HWND, r: Option<RECT>) {
    if let Some(r) = r {
        let r = RECT { left: r.left - 4, top: r.top - 4, right: r.right + 4, bottom: r.bottom + 4 };
        let _ = InvalidateRect(Some(h), Some(&r), false);
    }
}

unsafe extern "system" fn picker_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32);
    let mut p = PICK.get();
    match m {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => paint_buffered(h, |dc, _| {
            if let Some(r) = span(&p) {
                let pen = CreatePen(PS_SOLID, 3, GDI_YELLOW);
                let old = (SelectObject(dc, pen.into()), SelectObject(dc, GetStockObject(WHITE_BRUSH)));
                let _ = Rectangle(dc, r.left, r.top, r.right, r.bottom);
                SelectObject(dc, old.0);
                SelectObject(dc, old.1);
                let _ = DeleteObject(pen.into());
            }
            let dpi = GetDpiForSystem() as i32;
            let font = CreateFontW(-20 * dpi / 72, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                                   CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            let which = if p.zoom { "ZOOM" } else { "KEYSTROKE" };
            let text = HSTRING::from(format!("Drag a rectangle for the {which} area   (Esc to cancel)"));
            // on the main monitor, which starts at desktop 0,0
            let _ = TextOutW(dc, 40 - p.origin.0, 40 - p.origin.1, &text);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
        }),
        WM_LBUTTONDOWN => {
            SetCapture(h);
            p.start = Some(at);
            p.now = at;
            PICK.set(p);
        }
        WM_MOUSEMOVE if p.start.is_some() => {
            redraw(h, span(&p));
            p.now = at;
            PICK.set(p);
            redraw(h, span(&p));
        }
        WM_LBUTTONUP if p.start.is_some() => {
            let _ = ReleaseCapture();
            redraw(h, span(&p));
            p.now = at;
            let r = span(&p).unwrap_or_default();
            p.start = None;
            PICK.set(p);
            let (w, hh) = (r.right - r.left, r.bottom - r.top);
            if w >= MIN_AREA.0 && hh >= MIN_AREA.1 {
                PICKED.set(Some([r.left + p.origin.0, r.top + p.origin.1, w, hh]));
                let _ = DestroyWindow(h);
            } // else too small: try again
        }
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => {
            let _ = DestroyWindow(h);
        }
        WM_DESTROY => post_main(WM_AREA_PICKED),
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}

/// Is a usable part of this area on the desktop?
pub fn on_screen(a: &Area) -> bool {
    let [x, y, w, h] = virtual_screen();
    let s = Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64);
    let (l, t) = (a[0] as f64, a[1] as f64);
    (l + a[2] as f64).min(s.r) - l.max(s.l) >= MIN_AREA.0 as f64
        && (t + a[3] as f64).min(s.b) - t.max(s.t) >= MIN_AREA.1 as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use crate::gfx::{self, Shot};

    /// Draws both overlays with every kind of mark and saves them in
    /// target/, to be looked at. The pictures include a corner of the desktop.
    #[test]
    fn draws_overlays() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        gfx::init();
        let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let mut cfg = Config::default();
        cfg.set(Num::MaxLines, 10.0);
        cfg.set_on(Flag::ShowOutlines, true);
        let mut e = Engine::new(0.5);
        for (k, s, n) in [
            (Kind::Info, "KeyViz on", 1.0),
            (Kind::Combo, "Ctrl + Backspace ⌫", 1.0),
            (Kind::Combo, "Shift + Tab ⇥", 2.0),
            (Kind::Typing, "Hello, Year 10! € ", 1.0),
            (Kind::Mouse, "Left Double Click", 1.0),
            (Kind::Scroll, "Scroll ↓", 3.0),
            (Kind::Combo, "Enter ⏎", 1.0),
        ] {
            e.add_line(&cfg, k, s.into(), n, 0.0);
        }
        let c = Canvas::new(900, 700).unwrap();
        c.clear();
        draw_lines(&c, &cfg, &e.lines, &Font::new(22.0), &Font::new(11.0));
        assert_eq!(c.alpha_at(30, 680), 255); // solid pill
        assert_eq!(c.alpha_at(880, 350), 0); // clear beside it
        c.save_png(&out.join("keys.png"));

        for (name, drag) in [("click.png", false), ("drag.png", true)] {
            let shot = Shot::take(&Rect::new(0.0, 0.0, 180.0, 130.0)).unwrap();
            let pic = Picture {
                id: 1,
                shot,
                view: Rect::new(10.0, 10.0, 160.0, 115.0),
                point: (!drag).then_some((80.0, 60.0)),
                elem: (!drag).then_some(Rect::new(50.0, 45.0, 120.0, 75.0)),
                drag: drag.then_some(((30.0, 30.0), (130.0, 80.0))),
                desc: if drag { "".into() } else { "Button \"Save\"".into() },
            };
            let c = Canvas::new(560, 384).unwrap();
            c.clear();
            draw_picture(&c, &pic, "Left Click", &Font::new(12.0), true);
            assert_eq!(c.alpha_at(280, 190), 255);
            c.fill_rect(400.0, 5.0, 150.0, 30.0, 0xFF808080);
            c.save_png(&out.join(name));
        }
        let c = Canvas::new(128, 128).unwrap();
        gfx::draw_icon(&c);
        c.save_png(&out.join("icon.png"));
    }
}
