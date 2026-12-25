//! Watches the keyboard and mouse with low-level hooks.
//!
//! The hooks get a thread of their own that does almost nothing, because
//! Windows holds up every key press and mouse movement until they return.

use crate::capture::{Job, Target};
use crate::engine::{Button, Key, ALT, ALTGR, CTRL, SHIFT, WIN};
use crate::{now, send, Event};
use std::cell::{Cell, OnceCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How to photograph a click, or None when pictures aren't wanted. Kept up to
/// date by the main thread so the hook can order one without waiting for it.
#[derive(Clone, Copy)]
pub struct ClickPicture {
    pub want: (f64, f64),
    pub find_element: bool,
}

pub static CLICK_PICTURE: Mutex<Option<ClickPicture>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static JOBS: OnceCell<Sender<Job>> = const { OnceCell::new() };
    /// AltGr is down. Windows also reports a left Ctrl press for it.
    static ALTGR_DOWN: Cell<bool> = const { Cell::new(false) };
    /// What right Alt counted as when it was pressed. On release the made-up
    /// Ctrl has already gone, so it has to be remembered.
    static RIGHT_ALT: Cell<u8> = const { Cell::new(ALT) };
}

/// Start watching. Returns false if Windows refused.
pub fn start(jobs: Sender<Job>) -> bool {
    let (tx, rx) = channel();
    std::thread::spawn(move || unsafe {
        let _ = JOBS.with(|j| j.set(jobs));
        let module = Some(crate::instance());
        let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module, 0);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
        let _ = tx.send(keys.is_ok() && mouse.is_ok());
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
    });
    rx.recv().unwrap_or(false)
}

fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0.into()) < 0 }
}

fn held() -> u8 {
    let altgr = ALTGR_DOWN.get();
    let mut m = 0;
    for (down, bit) in [
        (is_down(VK_RCONTROL) || (is_down(VK_LCONTROL) && !altgr), CTRL),
        (is_down(VK_LMENU) || (is_down(VK_RMENU) && !altgr), ALT),
        (altgr, ALTGR),
        (is_down(VK_SHIFT), SHIFT),
        (is_down(VK_LWIN) || is_down(VK_RWIN), WIN),
    ] {
        if down {
            m |= bit;
        }
    }
    m
}

unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        on_key(k, matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN));
    }
    CallNextHookEx(None, code, w, l)
}

fn on_key(k: &KBDLLHOOKSTRUCT, down: bool) {
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    if vk == VK_LCONTROL && k.scanCode == 0x21D {
        // the made-up Ctrl that comes just before AltGr
        ALTGR_DOWN.set(down);
        return;
    }
    let held = held();
    let modifier = match vk {
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => CTRL,
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => SHIFT,
        VK_RMENU => {
            if down {
                RIGHT_ALT.set(if held & ALTGR != 0 { ALTGR } else { ALT });
            }
            RIGHT_ALT.get()
        }
        VK_MENU | VK_LMENU => ALT,
        VK_LWIN | VK_RWIN => WIN,
        _ => 0,
    };
    let (ch, base) = if modifier == 0 && down { characters(k, held) } else { (None, None) };
    send(Event::Key(Key { vk: k.vkCode, down, ch, base, modifier, held }, now()));
}

/// (what this key types now, what it is called) in the active window's layout.
fn characters(k: &KBDLLHOOKSTRUCT, held: u8) -> (Option<char>, Option<char>) {
    if k.vkCode == VK_PACKET.0 as u32 {
        let c = char::from_u32(k.scanCode); // typed by software, e.g. a touch keyboard
        return (c, c);
    }
    unsafe {
        let layout = Some(GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)));
        let mut state = [0u8; 256];
        let mut press = |vk: VIRTUAL_KEY| state[vk.0 as usize] = 0x80;
        if held & SHIFT != 0 {
            press(VK_SHIFT);
        }
        if held & (CTRL | ALTGR) != 0 {
            press(VK_CONTROL);
        }
        if held & (ALT | ALTGR) != 0 {
            press(VK_MENU);
        }
        state[VK_CAPITAL.0 as usize] = (GetKeyState(VK_CAPITAL.0.into()) & 1) as u8;
        let mut buf = [0u16; 8];
        // 4 = leave the keyboard state alone, or typing accents would break
        let n = ToUnicodeEx(k.vkCode, k.scanCode, &state, &mut buf, 4, layout);
        let n = if n < 0 { 1 } else { n as usize }; // negative: an accent waiting for its letter
        let ch = char::decode_utf16(buf[..n.min(8)].iter().copied()).next().and_then(Result::ok);
        let base = MapVirtualKeyExW(k.vkCode, MAPVK_VK_TO_CHAR, layout) & 0xFFFF;
        (ch.filter(|c| !c.is_control()), char::from_u32(base).filter(|c| !c.is_control()))
    }
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && w.0 as u32 != WM_MOUSEMOVE {
        on_mouse(&*(l.0 as *const MSLLHOOKSTRUCT), w.0 as u32);
    }
    CallNextHookEx(None, code, w, l)
}

fn on_mouse(d: &MSLLHOOKSTRUCT, msg: u32) {
    let (x, y) = (d.pt.x as f64, d.pt.y as f64);
    let high = (d.mouseData >> 16) as u16;
    let x_button = if high == 1 { Button::X1 } else { Button::X2 };
    let (button, down) = match msg {
        WM_LBUTTONDOWN => (Button::Left, true),
        WM_LBUTTONUP => (Button::Left, false),
        WM_RBUTTONDOWN => (Button::Right, true),
        WM_RBUTTONUP => (Button::Right, false),
        WM_MBUTTONDOWN => (Button::Middle, true),
        WM_MBUTTONUP => (Button::Middle, false),
        WM_XBUTTONDOWN => (x_button, true),
        WM_XBUTTONUP => (x_button, false),
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let n = high as i16 as f64 / 120.0;
            let (dx, dy) = if msg == WM_MOUSEWHEEL { (0.0, n) } else { (n, 0.0) };
            return send(Event::Scroll { dx, dy, held: held(), t: now() });
        }
        _ => return,
    };
    let picture = CLICK_PICTURE.lock().ok().and_then(|p| *p).filter(|_| down);
    let id = picture.map(|_| next_id());
    send(Event::Click { x, y, button, down, held: held(), id, t: now() });
    if let (Some(p), Some(id)) = (picture, id) {
        let job = Job { id, target: Target::Click(x, y), want: p.want, find_element: p.find_element };
        JOBS.with(|j| j.get().map(|j| j.send(job)));
    }
}
