//! A thread that photographs the screen when something is clicked and asks
//! Windows UI Automation what the thing under the pointer is.

use crate::geom::{click_crop, drag_crop, Rect};
use crate::gfx::Shot;
use crate::{send, virtual_screen, Event};
use std::sync::mpsc::{channel, Sender};
use windows::core::Interface;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation, IUIAutomation2};

pub enum Target {
    Click(f64, f64),
    Drag((f64, f64), (f64, f64)),
}

pub struct Job {
    pub id: u64,
    pub target: Target,
    /// Size of screen that fills the zoom area at the chosen magnification
    pub want: (f64, f64),
    pub find_element: bool,
}

pub struct Picture {
    pub id: u64,
    pub shot: Shot,
    /// The part to show, in desktop coordinates like everything below
    pub view: Rect,
    pub point: Option<(f64, f64)>,
    pub elem: Option<Rect>,
    pub drag: Option<((f64, f64), (f64, f64))>,
    pub desc: String,
}

pub fn bounds() -> Rect {
    let [x, y, w, h] = virtual_screen().map(f64::from);
    Rect::new(x, y, x + w, y + h)
}

pub fn start() -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    std::thread::spawn(move || {
        let uia = automation();
        while let Ok(mut job) = rx.recv() {
            // Only the newest picture is ever shown, so after a burst of
            // clicks go straight to it instead of falling behind.
            while let Ok(newer) = rx.try_recv() {
                job = newer;
            }
            if let Some(p) = photograph(&job, uia.as_ref()) {
                send(Event::Picture(p));
            }
        }
    });
    tx
}

fn automation() -> Option<IUIAutomation> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        if let Ok(v2) = uia.cast::<IUIAutomation2>() {
            // don't hold the picture back for a program that has stopped responding
            let _ = v2.SetConnectionTimeout(500);
            let _ = v2.SetTransactionTimeout(500);
        }
        Some(uia)
    }
}

fn photograph(job: &Job, uia: Option<&IUIAutomation>) -> Option<Picture> {
    let bounds = bounds();
    let (ww, wh) = job.want;
    match job.target {
        Target::Drag(from, to) => {
            let view = drag_crop(from, to, job.want, &bounds);
            let shot = Shot::take(&view)?;
            Some(Picture { id: job.id, shot, view, point: None, elem: None, drag: Some((from, to)), desc: String::new() })
        }
        Target::Click(x, y) => {
            // Take a generous area at once, so the picture shows the screen as
            // it was when the button went down, and choose the crop later.
            let area = Rect::centred(x, y, (ww * 3.0).max(600.0), (wh * 3.0).max(450.0)).shift_inside(&bounds);
            let mut shot = Shot::take(&area)?;
            let found = uia.filter(|_| job.find_element).and_then(|u| element_at(u, x, y));
            let (rect, desc) = found.map_or((None, String::new()), |(r, d)| (Some(r), d));
            let (view, framed) = click_crop(x, y, rect, job.want, &bounds);
            if !shot.area.contains(&view.rounded()) {
                shot = Shot::take(&view)?;
            }
            Some(Picture { id: job.id, shot, view, point: Some((x, y)), elem: rect.filter(|_| framed), drag: None, desc })
        }
    }
}

fn element_at(uia: &IUIAutomation, x: f64, y: f64) -> Option<(Rect, String)> {
    unsafe {
        let el = uia.ElementFromPoint(POINT { x: x as i32, y: y as i32 }).ok()?;
        let r = el.CurrentBoundingRectangle().ok()?;
        let rect = Rect::new(r.left.into(), r.top.into(), r.right.into(), r.bottom.into());
        if rect.w() < 4.0 || rect.h() < 4.0 || !rect.has_point(x, y) {
            return None;
        }
        let name = String::from_utf16_lossy(&el.CurrentName().unwrap_or_default());
        let kind = String::from_utf16_lossy(&el.CurrentLocalizedControlType().unwrap_or_default());
        Some((rect, describe(&kind, &name)))
    }
}

/// For example: Button "Save"
fn describe(kind: &str, name: &str) -> String {
    let mut k = kind.chars();
    let kind: String = k.next().into_iter().flat_map(char::to_uppercase).chain(k).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return kind;
    }
    if name.chars().count() > 40 {
        return format!("{kind} \"{}…\"", name.chars().take(39).collect::<String>());
    }
    format!("{kind} \"{name}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions() {
        assert_eq!(describe("button", " Save\r\nas "), "Button \"Save as\"");
        assert_eq!(describe("pane", ""), "Pane");
        assert_eq!(describe("", ""), "");
        assert_eq!(describe("text", &"é".repeat(60)).chars().count(), 5 + 42);
    }
}
