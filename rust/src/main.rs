//! KeyViz: shows keystrokes, mouse actions and a magnified view of clicks.
//!
//! Three threads: `hooks` watches the input, `capture` photographs the screen,
//! and this one owns every window. The other two only `send` events here.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod config;
mod engine;
mod geom;
mod gfx;
mod hooks;
mod overlay;
mod panel;

use capture::{Job, Picture, Target};
use config::{Area, Config, Flag, Num, NUMS};
use engine::{Button, Cmd, Engine, Key, Kind};
use hooks::{ClickPicture, CLICK_PICTURE};
use overlay::{KeyOverlay, Spotlight, ZoomOverlay};
use panel::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{COLOR_BTNFACE, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_EVENTS: u32 = WM_APP + 1; // events are waiting in EVENTS
const WM_TRAY: u32 = WM_APP + 2; // the tray icon was clicked
const WM_SHOW: u32 = WM_APP + 3; // KeyViz was started a second time
pub const WM_AREA_PICKED: u32 = WM_APP + 4;

const TIMER_EXPIRE: usize = 1; // a line or picture is due to disappear
const TIMER_ANIMATE: usize = 2; // spotlight
const TIMER_LIVE: usize = 3; // live magnifier
const TIMER_RAISE: usize = 4; // stay above other always-on-top windows

const MENU_SHOW: usize = 1;
const MENU_PAUSE: usize = 2;
const MENU_LIVE: usize = 3;
const MENU_SPOTLIGHT: usize = 4;
const MENU_QUIT: usize = 5;

/// Sent to the main thread by the others.
pub enum Event {
    Key(Key, f64),
    Click { x: f64, y: f64, button: Button, down: bool, held: u8, id: Option<u64>, t: f64 },
    Scroll { dx: f64, dy: f64, held: u8, t: f64 },
    Picture(Picture),
}

static EVENTS: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());
static MAIN: AtomicIsize = AtomicIsize::new(0);

pub fn send(e: Event) {
    let mut q = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    q.push_back(e);
    if q.len() == 1 {
        post_main(WM_EVENTS);
    }
}

pub fn post_main(msg: u32) {
    let h = HWND(MAIN.load(Ordering::Relaxed) as _);
    unsafe {
        let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
    }
}

/// Seconds since KeyViz started.
pub fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

/// x, y, width and height of the whole desktop, across all monitors.
pub fn virtual_screen() -> Area {
    [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN]
        .map(|m| unsafe { GetSystemMetrics(m) })
}

struct App {
    cfg: Config,
    engine: Engine,
    panel: Panel,
    key_area: Area,
    zoom_area: Area,
    key_win: KeyOverlay,
    zoom_win: ZoomOverlay,
    spotlight: Option<Spotlight>,
    jobs: Sender<Job>,
    picture: Option<Picture>,
    picture_id: u64,
    picture_until: Option<f64>,
    caption: String,
    /// Which area is being chosen: true for zoom
    picking: Option<bool>,
    icon: HICON,
    in_tray: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Use the app, unless it is already in use. That happens when changing a
/// control makes Windows report the change back to us, which can be ignored.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

impl App {
    fn new(hwnd: HWND, jobs: Sender<Job>) -> windows::core::Result<App> {
        let mut cfg = Config::load();
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        // the defaults also replace areas on a monitor that is no longer there
        let usable = |a: Option<Area>| a.filter(overlay::on_screen);
        let key_area = usable(cfg.key_area).unwrap_or([40, sh - 300, sw * 45 / 100, 220]);
        let zoom_area = usable(cfg.zoom_area).unwrap_or([sw - 480, 40, 440, 320]);
        (cfg.key_area, cfg.zoom_area) = (Some(key_area), Some(zoom_area));
        let mut app = App {
            engine: Engine::new(unsafe { GetDoubleClickTime() } as f64 / 1000.0),
            panel: Panel::new(hwnd, &cfg),
            key_win: KeyOverlay::new(&cfg, key_area)?,
            zoom_win: ZoomOverlay::new(zoom_area)?,
            cfg,
            key_area,
            zoom_area,
            spotlight: None,
            jobs,
            picture: None,
            picture_id: 0,
            picture_until: None,
            caption: String::new(),
            picking: None,
            icon: gfx::app_icon(32),
            in_tray: false,
        };
        unsafe {
            for size in [ICON_SMALL, ICON_BIG] {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(size as usize)), Some(LPARAM(app.icon.0 as isize)));
            }
        }
        app.add_tray_icon();
        app.zoom_win.clear(&app.cfg);
        app.update();
        Ok(app)
    }

    fn hwnd(&self) -> HWND {
        self.panel.hwnd
    }

    // ------------------------------------------------------------- events

    fn handle(&mut self, e: Event) {
        if let Event::Picture(p) = e {
            // settings may have changed, or KeyViz been paused, since the click
            if p.id == self.picture_id && self.pictures_wanted() {
                self.zoom_win.render(&p, &self.caption, true);
                let hold = self.cfg.get(Num::ZoomHoldSeconds);
                self.picture_until = (hold > 0.0).then(|| now() + hold);
                self.picture = Some(p);
            }
            return;
        }
        if self.picking.is_some() {
            return;
        }
        let cfg = &self.cfg;
        let cmd = match e {
            Event::Key(k, t) => self.engine.key(cfg, &k, t),
            Event::Scroll { dx, dy, held, t } => {
                self.engine.scroll(cfg, dx, dy, held, t);
                None
            }
            Event::Click { x, y, button, down, held, id, t } => {
                if let Some(id) = id {
                    self.picture_id = id;
                }
                self.engine.click(cfg, x, y, button, down, held, t)
            }
            Event::Picture(_) => None,
        };
        match cmd {
            None => {}
            Some(Cmd::TogglePause) => self.toggle_pause(),
            Some(Cmd::ToggleLiveZoom) => self.set_flag(Flag::LiveZoom, !self.cfg.on(Flag::LiveZoom)),
            Some(Cmd::ToggleSpotlight) => {
                if self.spotlight.take().is_none() {
                    self.start_spotlight();
                }
            }
            Some(Cmd::SpotlightKey(k)) => {
                self.cfg.spotlight_key = k;
                self.cfg.save();
            }
            Some(Cmd::Caption(text)) => {
                self.caption = text;
                if let Some(p) = self.picture.as_ref().filter(|p| p.id == self.picture_id) {
                    self.zoom_win.render(p, &self.caption, true);
                }
            }
            Some(Cmd::Drag { from, to, caption }) => {
                if self.pictures_wanted() {
                    self.picture_id = hooks::next_id();
                    self.caption = caption;
                    let target = Target::Drag(from, to);
                    let _ = self.jobs.send(Job { id: self.picture_id, target, want: self.want(), find_element: false });
                }
            }
        }
    }

    /// Bring everything on screen, and the timers, up to date.
    fn update(&mut self) {
        let t = now();
        self.engine.expire(&self.cfg, t);
        if std::mem::take(&mut self.engine.dirty) {
            self.key_win.render(&self.cfg, &self.engine.lines);
        }
        if self.picture_until.is_some_and(|u| t >= u) {
            self.clear_picture();
        }
        if let Ok(mut p) = CLICK_PICTURE.lock() {
            let find_element = self.cfg.on(Flag::ElementBounds);
            *p = self.pictures_wanted().then(|| ClickPicture { want: self.want(), find_element });
        }
        // With nothing on screen no timer runs, and KeyViz uses no CPU at all.
        let due = self.engine.next_expiry(&self.cfg).into_iter().chain(self.picture_until).reduce(f64::min);
        self.timer(TIMER_EXPIRE, due.map(|d| ((d - t) * 1000.0).max(0.0) as u32 + 10));
        self.timer(TIMER_ANIMATE, self.spotlight.is_some().then_some(10));
        self.timer(TIMER_LIVE, self.live().then_some(40));
        let showing = self.key_win.win.shown || self.zoom_win.win.shown || self.spotlight.is_some();
        self.timer(TIMER_RAISE, showing.then_some(2000));
    }

    fn timer(&self, id: usize, every: Option<u32>) {
        thread_local!(static SET: RefCell<[Option<u32>; 5]> = const { RefCell::new([None; 5]) });
        // Setting a timer restarts it, so leave the repeating ones alone.
        let old = SET.with_borrow_mut(|s| std::mem::replace(&mut s[id], every));
        unsafe {
            match every {
                Some(ms) if id == TIMER_EXPIRE || old.is_none() => {
                    SetTimer(Some(self.hwnd()), id, ms, None);
                }
                None if old.is_some() => {
                    let _ = KillTimer(Some(self.hwnd()), id);
                }
                _ => {}
            }
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_ANIMATE => {
                let t = now();
                if self.spotlight.as_mut().is_some_and(|s| s.update(&self.cfg, t)) {
                    return;
                }
                self.spotlight = None;
            }
            TIMER_LIVE => return self.live_zoom(),
            TIMER_RAISE => {
                if let Some(s) = &self.spotlight {
                    s.raise();
                }
                self.key_win.win.raise();
                self.zoom_win.win.raise();
                return;
            }
            _ => {}
        }
        self.update();
    }

    // --------------------------------------------------------------- zoom

    /// Size of the piece of screen that fills the zoom area.
    fn want(&self) -> (f64, f64) {
        let f = self.cfg.get(Num::ZoomFactor);
        (self.zoom_area[2] as f64 / f, self.zoom_area[3] as f64 / f)
    }

    fn can_zoom(&self) -> bool {
        self.cfg.on(Flag::ShowZoom) && !self.engine.paused && self.picking.is_none()
    }

    fn pictures_wanted(&self) -> bool {
        self.can_zoom() && !self.cfg.on(Flag::LiveZoom)
    }

    fn live(&self) -> bool {
        self.can_zoom() && self.cfg.on(Flag::LiveZoom)
    }

    fn live_zoom(&mut self) {
        let mut p = POINT::default();
        if !self.live() || unsafe { GetCursorPos(&mut p) }.is_err() {
            return;
        }
        let (x, y) = (p.x as f64, p.y as f64);
        let (w, h) = self.want();
        let view = geom::Rect::centred(x, y, w, h).shift_inside(&capture::bounds());
        if let Some(shot) = gfx::Shot::take(&view) {
            let pic = Picture { id: 0, shot, view, point: Some((x, y)), elem: None, drag: None, desc: String::new() };
            self.zoom_win.render(&pic, "Live", false);
        }
    }

    fn clear_picture(&mut self) {
        self.picture = None;
        self.picture_until = None;
        self.zoom_win.clear(&self.cfg);
    }

    // ------------------------------------------------------------ actions

    fn start_spotlight(&mut self) {
        self.spotlight = Spotlight::start(&self.cfg, now());
        self.key_win.win.raise(); // keep these readable
        self.zoom_win.win.raise();
    }

    fn toggle_pause(&mut self) {
        let paused = !self.engine.paused;
        self.engine.set_paused(&self.cfg, paused, now());
        self.clear_picture();
        if paused {
            self.spotlight = None;
        }
        self.tray(NIM_MODIFY);
    }

    fn set_flag(&mut self, flag: Flag, on: bool) {
        self.cfg.set_on(flag, on);
        self.cfg.save();
        self.engine.dirty = true;
        match flag {
            Flag::Spotlight if !on => self.spotlight = None,
            Flag::LiveZoom | Flag::ShowZoom | Flag::ShowOutlines => self.clear_picture(),
            _ => {}
        }
    }

    fn set_num(&mut self, n: Num, v: f64) {
        let old = self.cfg.get(n);
        self.cfg.set(n, v);
        if self.cfg.get(n) != old {
            self.cfg.save();
            self.engine.dirty = true;
        }
    }

    fn pick(&mut self, zoom: bool) {
        if self.picking.is_none() && overlay::pick_area(zoom) {
            self.picking = Some(zoom);
            self.spotlight = None;
            self.key_win.win.hide();
            self.zoom_win.win.hide();
        }
    }

    fn picked(&mut self) {
        let Some(zoom) = self.picking.take() else { return };
        if let Some(a) = overlay::take_picked() {
            if zoom {
                self.zoom_area = a;
                self.cfg.zoom_area = Some(a);
                self.zoom_win.win.set_area(a);
            } else {
                self.key_area = a;
                self.cfg.key_area = Some(a);
                self.key_win.win.set_area(a);
            }
            self.cfg.save();
        }
        self.engine.reset_input();
        self.engine.dirty = true;
        self.clear_picture();
    }

    fn test(&mut self) {
        let t = now();
        for (k, s, n) in [
            (Kind::Combo, "Ctrl + C", 1.0),
            (Kind::Typing, "Hello, Year 10!", 1.0),
            (Kind::Mouse, "Left Double Click", 1.0),
            (Kind::Scroll, "Scroll ↓", 3.0),
        ] {
            self.engine.add_line(&self.cfg, k, s.into(), n, t);
        }
        if self.cfg.on(Flag::Spotlight) {
            self.spotlight = None;
            self.start_spotlight();
        }
    }

    /// A control in the settings window was used.
    fn command(&mut self, id: u16, code: u32) {
        match (id, code) {
            (ID_KEY_AREA, BN_CLICKED) => self.pick(false),
            (ID_ZOOM_AREA, BN_CLICKED) => self.pick(true),
            (ID_RECORD, BN_CLICKED) => self.engine.recording = !self.engine.recording,
            (ID_PAUSE, BN_CLICKED) => self.toggle_pause(),
            (ID_TEST, BN_CLICKED) => self.test(),
            (ID_ALIGN, CBN_SELCHANGE) => {
                self.cfg.align = self.panel.combo_text(ID_ALIGN);
                self.cfg.save();
                self.engine.dirty = true;
            }
            (ID_SPOT_KEY, CBN_SELCHANGE) => {
                self.cfg.spotlight_key = self.panel.combo_text(ID_SPOT_KEY);
                self.cfg.save();
            }
            _ => {
                if let Some(f) = flag_of(id).filter(|_| code == BN_CLICKED) {
                    self.set_flag(f, self.panel.checked(f));
                } else if let Some(n) = num_of(id) {
                    match code {
                        EN_CHANGE => {
                            if let Some(v) = self.panel.number(n) {
                                self.set_num(n, v);
                            }
                        }
                        // when typing is finished, show the value really in use
                        EN_KILLFOCUS => self.panel.show_num(&self.cfg, n),
                        _ => return,
                    }
                } else {
                    return;
                }
            }
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        self.panel.refresh(&self.cfg, &self.key_area, &self.zoom_area, self.engine.paused, self.engine.recording);
        self.update();
    }

    /// An arrow beside a number box was pressed.
    fn spin(&mut self, n: Num, steps: i32) {
        self.set_num(n, self.cfg.get(n) + steps as f64 * NUMS[n as usize].step);
        self.panel.show_num(&self.cfg, n);
        self.update();
    }

    // --------------------------------------------------------------- tray

    fn tray(&self, action: NOTIFY_ICON_MESSAGE) -> bool {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd(),
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = if self.engine.paused { "KeyViz (paused)" } else { "KeyViz" };
        for (to, c) in d.szTip.iter_mut().zip(tip.encode_utf16()) {
            *to = c;
        }
        unsafe { Shell_NotifyIconW(action, &d).as_bool() }
    }

    fn add_tray_icon(&mut self) {
        self.in_tray = self.tray(NIM_ADD);
    }
}

fn restore(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Show the tray menu. The app must not be borrowed while the menu is open,
/// or the overlays would stop until it closed.
fn tray_menu(hwnd: HWND) {
    let Some((paused, live, spot)) =
        with_app(|a| (a.engine.paused, a.cfg.on(Flag::LiveZoom), a.cfg.on(Flag::Spotlight) && !a.engine.paused))
    else {
        return;
    };
    let tick = |on| if on { MF_CHECKED } else { MF_UNCHECKED };
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, MENU_SHOW, w!("Show KeyViz"));
        let _ = AppendMenuW(menu, MF_STRING | tick(paused), MENU_PAUSE, w!("Paused"));
        let _ = AppendMenuW(menu, MF_STRING | tick(live), MENU_LIVE, w!("Live magnifier"));
        let _ = AppendMenuW(menu, MF_STRING | if spot { MF_ENABLED } else { MF_GRAYED }, MENU_SPOTLIGHT, w!("Spotlight now"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
        let _ = SetMenuDefaultItem(menu, MENU_SHOW as u32, 0);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(hwnd); // so that clicking elsewhere closes it
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        id.0 as usize
    };
    match chosen {
        MENU_SHOW => restore(hwnd),
        MENU_QUIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        0 => {}
        _ => {
            with_app(|a| {
                match chosen {
                    MENU_PAUSE => a.toggle_pause(),
                    MENU_LIVE => a.set_flag(Flag::LiveZoom, !live),
                    _ => a.start_spotlight(),
                }
                a.refresh();
            });
        }
    }
}

unsafe extern "system" fn main_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
    match m {
        WM_EVENTS => {
            let events = std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
            with_app(|a| {
                // these can only change through a hotkey or a recorded key
                let before = (a.engine.paused, a.engine.recording, a.cfg.on(Flag::LiveZoom));
                events.into_iter().for_each(|e| a.handle(e));
                if before != (a.engine.paused, a.engine.recording, a.cfg.on(Flag::LiveZoom)) {
                    a.refresh();
                } else {
                    a.update();
                }
            });
        }
        WM_TIMER => {
            with_app(|a| a.on_timer(w.0));
        }
        WM_COMMAND => {
            let (id, code) = (w.0 as u16, (w.0 >> 16) as u16 as u32);
            if (id, code) == (ID_QUIT, BN_CLICKED) {
                let _ = DestroyWindow(h);
            } else {
                with_app(|a| a.command(id, code));
            }
        }
        WM_NOTIFY => {
            let n = &*(l.0 as *const NMHDR);
            if n.code == UDN_DELTAPOS {
                if let Some(num) = spin_of(n.idFrom) {
                    let steps = (*(l.0 as *const NMUPDOWN)).iDelta;
                    with_app(|a| a.spin(num, steps));
                }
                return LRESULT(1); // the value is ours, not the control's
            }
        }
        WM_TRAY => match l.0 as u32 & 0xFFFF {
            WM_LBUTTONUP => restore(h),
            WM_RBUTTONUP => tray_menu(h),
            _ => {}
        },
        WM_SHOW => restore(h),
        WM_AREA_PICKED => {
            with_app(|a| {
                a.picked();
                a.refresh();
            });
        }
        WM_SIZE if w.0 as u32 == SIZE_MINIMIZED => {
            // Hide in the tray, unless there is no icon to bring it back with.
            if with_app(|a| a.in_tray) == Some(true) {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        WM_DPICHANGED => {
            let r = &*(l.0 as *const RECT);
            with_app(|a| {
                a.panel.build(&a.cfg);
                let (cx, cy) = a.panel.window_size();
                let _ = SetWindowPos(h, None, r.left, r.top, cx, cy, SWP_NOZORDER | SWP_NOACTIVATE);
                a.refresh();
            });
        }
        WM_DESTROY => {
            with_app(|a| {
                a.cfg.save();
                a.tray(NIM_DELETE);
            });
            PostQuitMessage(0);
        }
        // Explorer restarted, so the tray icon has to be put back
        _ if m == *TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated"))) => {
            with_app(App::add_tray_icon);
        }
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}

fn fail(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("KeyViz"), MB_ICONERROR) };
}

fn main() {
    const CLASS: PCWSTR = w!("KeyVizSettings");
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _only_one = CreateMutexW(None, false, w!("Local\\KeyVizRust"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(CLASS, None) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(Some(h), WM_SHOW, WPARAM(0), LPARAM(0));
            }
            return;
        }
        now(); // start the clock
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_UPDOWN_CLASS | ICC_STANDARD_CLASSES,
        });
        gfx::init();
        overlay::register_classes();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(main_proc),
            hInstance: instance(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as _),
            ..Default::default()
        });
        let Ok(hwnd) = CreateWindowExW(WS_EX_CONTROLPARENT, CLASS, w!("KeyViz"), STYLE, CW_USEDEFAULT, CW_USEDEFAULT,
                                       100, 100, None, None, Some(instance()), None)
        else {
            return fail("KeyViz could not open its window.");
        };
        MAIN.store(hwnd.0 as isize, Ordering::Relaxed);
        let jobs = capture::start();
        match App::new(hwnd, jobs.clone()) {
            Ok(mut app) => {
                app.refresh();
                let (w, h) = app.panel.window_size();
                APP.set(Some(app));
                let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER);
            }
            Err(e) => return fail(&format!("KeyViz could not start: {e}")),
        }
        if !hooks::start(jobs) {
            return fail("Windows did not let KeyViz watch the keyboard and mouse.");
        }
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(hwnd, &m).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        APP.set(None); // close the overlays
    }
}
