#!/usr/bin/env python3
"""
KeyViz - on-screen keystroke, mouse-action and zoom visualiser
================================================================

Shows, in a screen area you choose:
  * keystrokes and key combinations (Ctrl + Shift + S, Win, Alt + Tab ...)
  * ordinary typing, gathered into one line (Backspace edits it)
  * mouse clicks: Left / Right / Middle, Double and Triple clicks
  * mouse-wheel use (Scroll up/down/left/right with a count)
  * click-and-drag (with distance)

In a second screen area, also chosen by you, it shows a zoomed-in picture of
whatever was clicked. On Windows with the optional `uiautomation` package it
finds the actual on-screen element (button, menu item, cell ...) and frames
it. Drags show the whole drag path. There is also a "live magnifier" mode
that follows the cursor.

Spotlight: double-tap a key of your choice (Ctrl by default) and the whole
screen dims except for a circle that follows the mouse pointer, for a set
number of seconds. Double-tap again to switch it off early.

Minimising the settings window hides it in the system tray (notification
area). Click the tray icon to bring it back; right-click for a menu.

Global hotkeys
  Ctrl + Alt + K   pause / resume everything (use before typing passwords)
  Ctrl + Alt + Z   toggle the live magnifier

Install
  pip install -r requirements.txt
  (pynput, mss and Pillow are required; pystray gives the tray icon and
  uiautomation, Windows only, the element framing - both are optional)

Run
  python keyviz.py

Settings are saved to ~/.keyviz.json
"""

import ctypes
import itertools
import json
import math
import os
import queue
import sys
import threading
import time
import tkinter as tk
import traceback
from tkinter import font as tkfont
from tkinter import messagebox, ttk

IS_WIN = sys.platform.startswith("win")
IS_MAC = sys.platform == "darwin"

# Make coordinates line up between the hooks, the screen grabber and Tk on
# high-DPI Windows displays. Must happen before any window is created.
if IS_WIN:
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)  # per-monitor aware
    except Exception:
        try:
            ctypes.windll.user32.SetProcessDPIAware()
        except Exception:
            pass

try:
    from pynput import keyboard, mouse
    import mss
    from PIL import Image, ImageDraw, ImageTk
except ImportError as exc:  # pragma: no cover
    print("Missing dependency:", exc)
    print("Install with:  pip install pynput mss Pillow")
    sys.exit(1)

try:  # optional - system-tray icon
    import pystray
except Exception:
    pystray = None

try:  # optional - Windows UI Automation, used to find the clicked element
    import uiautomation as uia
except Exception:
    uia = None

CONFIG_PATH = os.path.join(os.path.expanduser("~"), ".keyviz.json")
TRANSPARENT = "#010203"  # colour key made fully transparent on Windows
DRAG_THRESHOLD = 8       # pixels of movement before a click becomes a drag
UI_FONT = "Segoe UI Semibold" if IS_WIN else ("Helvetica Neue" if IS_MAC else "DejaVu Sans")

DEFAULTS = {
    "key_area": None,          # [x, y, w, h] - filled in on first run
    "zoom_area": None,
    "zoom_factor": 3.0,
    "display_seconds": 2.5,
    "zoom_hold_seconds": 4.0,  # 0 = keep the last zoom until the next one
    "max_lines": 4,
    "font_size": 22,
    "align": "left",
    "show_keys": True,
    "show_typing": True,
    "show_mouse": True,
    "show_zoom": True,
    "use_element_bounds": True,
    "live_zoom": False,
    "show_outlines": False,
    "spotlight_enabled": True,
    "spotlight_key": "Ctrl",     # double-tap this key to start the spotlight
    "spotlight_seconds": 5.0,
    "spotlight_radius": 120,     # pixels
    "spotlight_dim": 65,         # how dark the rest of the screen goes, %
}
# Allowed (lowest, highest) values; used by the settings window and when loading
LIMITS = {
    "zoom_factor": (1.5, 10),
    "display_seconds": (0.5, 15),
    "zoom_hold_seconds": (0, 60),
    "font_size": (10, 60),
    "max_lines": (1, 10),
    "spotlight_seconds": (1, 120),
    "spotlight_radius": (30, 600),
    "spotlight_dim": (10, 95),
}
ALIGNMENTS = ["left", "centre", "right"]
MIN_AREA = (80, 50)        # smallest screen area that can be chosen, pixels
MAX_TYPING = 200           # characters of one typing line kept for Backspace
DOUBLE_TAP_SECONDS = 0.45  # max gap between the two taps
TAP_MAX_SECONDS = 0.35     # a key held longer than this is not a tap

# Pill colours (background, text) per kind of event
STYLE = {
    "combo":  ("#2a2a2e", "#ffffff"),
    "typing": ("#14532d", "#eafff0"),
    "mouse":  ("#1e3a8a", "#e8efff"),
    "scroll": ("#4c1d95", "#f3ecff"),
    "info":   ("#7c2d12", "#fff3e8"),
}


# --------------------------------------------------------------------------
# Helpers
# --------------------------------------------------------------------------
def clean_value(key, val):
    """Return val made safe for setting `key`; raise ValueError if it can't be."""
    default = DEFAULTS[key]
    if key in LIMITS:
        lo, hi = LIMITS[key]
        try:
            val = float(val)
        except TypeError:
            raise ValueError(key) from None
        if math.isnan(val):
            raise ValueError(key)
        return type(default)(min(max(val, lo), hi))
    if key in ("key_area", "zoom_area"):
        if val is None:
            return None
        if isinstance(val, list) and len(val) == 4 and all(type(v) is int for v in val) \
                and val[2] >= MIN_AREA[0] and val[3] >= MIN_AREA[1]:
            return val
        raise ValueError(key)
    if type(val) is not type(default) or val == "" or (key == "align" and val not in ALIGNMENTS):
        raise ValueError(key)
    return val


def load_config():
    """Saved settings; anything missing or damaged falls back to its default."""
    cfg = dict(DEFAULTS)
    try:
        with open(CONFIG_PATH, "r", encoding="utf-8") as fh:
            saved = json.load(fh)
    except (OSError, ValueError):
        return cfg
    if isinstance(saved, dict):
        for key in DEFAULTS.keys() & saved.keys():
            try:
                cfg[key] = clean_value(key, saved[key])
            except ValueError:
                print("Ignoring bad setting:", key)
    return cfg


def save_config(cfg):
    try:
        tmp = CONFIG_PATH + ".tmp"  # swap in whole, so a crash can't truncate it
        with open(tmp, "w", encoding="utf-8") as fh:
            json.dump(cfg, fh, indent=2)
        os.replace(tmp, CONFIG_PATH)
    except OSError as exc:
        print("Could not save settings:", exc)


def new_grabber():
    """A screen grabber (mss 10.2 renamed mss.mss to mss.MSS)."""
    return mss.MSS() if hasattr(mss, "MSS") else mss.mss()


def virtual_screen():
    """(left, top, width, height) of the whole desktop across all monitors.

    Always asked for afresh, because monitors can be plugged in while running.
    """
    if IS_WIN:
        metric = ctypes.windll.user32.GetSystemMetrics
        return metric(76), metric(77), metric(78), metric(79)  # SM_*VIRTUALSCREEN
    with new_grabber() as s:
        m = s.monitors[0]
        return m["left"], m["top"], m["width"], m["height"]


def screen_bounds():
    """The whole desktop as (left, top, right, bottom)."""
    x, y, w, h = virtual_screen()
    return x, y, x + w, y + h


def on_screen(area):
    """Is a usable part of this [x, y, w, h] area on the desktop?"""
    x, y, w, h = area
    l, t, r, b = screen_bounds()
    return min(x + w, r) - max(x, l) >= MIN_AREA[0] and min(y + h, b) - max(y, t) >= MIN_AREA[1]


def double_click_seconds():
    if IS_WIN:
        try:
            return ctypes.windll.user32.GetDoubleClickTime() / 1000.0
        except Exception:
            pass
    return 0.45


def win_held_modifiers():
    """Modifier keys physically held right now (Windows only), else None."""
    if not IS_WIN:
        return None
    gaks = ctypes.windll.user32.GetAsyncKeyState
    held = set()
    if gaks(0x11) & 0x8000:
        held.add("Ctrl")
    if gaks(0x12) & 0x8000:
        held.add("Alt")
    if gaks(0x10) & 0x8000:
        held.add("Shift")
    if gaks(0x5B) & 0x8000 or gaks(0x5C) & 0x8000:
        held.add("Win")
    # AltGr reaches us as left Ctrl + right Alt: report it as the one key it is
    if gaks(0xA5) & 0x8000 and gaks(0xA2) & 0x8000:
        held.add("AltGr")
        if not gaks(0xA3) & 0x8000:
            held.discard("Ctrl")
        if not gaks(0xA4) & 0x8000:
            held.discard("Alt")
    return held


def make_click_through(win):
    """Let mouse clicks pass straight through an overlay and never take focus."""
    if not IS_WIN:
        return
    try:
        win.update_idletasks()
        user32 = ctypes.windll.user32
        hwnd = user32.GetParent(win.winfo_id())
        GWL_EXSTYLE = -20
        style = user32.GetWindowLongW(hwnd, GWL_EXSTYLE)
        # LAYERED | TRANSPARENT | TOOLWINDOW | NOACTIVATE
        style |= 0x00080000 | 0x00000020 | 0x00000080 | 0x08000000
        user32.SetWindowLongW(hwnd, GWL_EXSTYLE, style)
    except Exception as exc:
        print("click-through not applied:", exc)


def rounded_rect(canvas, x1, y1, x2, y2, r, **kw):
    r = min(r, (x2 - x1) / 2, (y2 - y1) / 2)
    pts = [x1 + r, y1, x2 - r, y1, x2, y1, x2, y1 + r, x2, y2 - r, x2, y2,
           x2 - r, y2, x1 + r, y2, x1, y2, x1, y2 - r, x1, y1 + r, x1, y1]
    return canvas.create_polygon(pts, smooth=True, **kw)


def centred(cx, cy, w, h):
    return (cx - w / 2, cy - h / 2, cx + w / 2, cy + h / 2)


def fit_aspect(rect, aspect):
    """Grow the rect (about its centre) so width/height == aspect."""
    l, t, r, b = rect
    w, h = r - l, b - t
    cx, cy = (l + r) / 2, (t + b) / 2
    if w / max(h, 1) < aspect:
        w = h * aspect
    else:
        h = w / aspect
    return centred(cx, cy, w, h)


def shift_inside(rect, bounds):
    """Slide rect so it sits inside bounds (then clip if it is bigger)."""
    l, t, r, b = rect
    bl, bt, br, bb = bounds
    if l < bl:
        r, l = r + (bl - l), bl
    if r > br:
        l, r = l - (r - br), br
    if t < bt:
        b, t = b + (bt - t), bt
    if b > bb:
        t, b = t - (b - bb), bb
    return (max(l, bl), max(t, bt), min(r, br), min(b, bb))


def grab(sct, rect):
    l, t, r, b = (int(round(v)) for v in rect)
    shot = sct.grab({"left": l, "top": t, "width": max(1, r - l), "height": max(1, b - t)})
    return Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX"), (l, t)


# --------------------------------------------------------------------------
# Key naming
# --------------------------------------------------------------------------
K = keyboard.Key


def _keys(*names):
    return [getattr(K, n) for n in names if hasattr(K, n)]


ALT_NAME = "Option" if IS_MAC else "Alt"
WIN_NAME = "Cmd" if IS_MAC else ("Win" if IS_WIN else "Super")
MODIFIERS = {}
for _k in _keys("ctrl", "ctrl_l", "ctrl_r"):
    MODIFIERS[_k] = "Ctrl"
for _k in _keys("shift", "shift_l", "shift_r"):
    MODIFIERS[_k] = "Shift"
for _k in _keys("alt", "alt_l", "alt_r"):
    MODIFIERS[_k] = ALT_NAME
for _k in _keys("alt_gr"):
    MODIFIERS[_k] = "AltGr"
for _k in _keys("cmd", "cmd_l", "cmd_r"):
    MODIFIERS[_k] = WIN_NAME
MOD_ORDER = ["Ctrl", WIN_NAME, ALT_NAME, "AltGr", "Shift"]

SPECIAL = {}
for _name, _label in [
    ("space", "Space"), ("enter", "Enter ⏎"), ("backspace", "Backspace ⌫"),
    ("tab", "Tab ⇥"), ("esc", "Esc"), ("delete", "Del"), ("insert", "Ins"),
    ("up", "↑"), ("down", "↓"), ("left", "←"), ("right", "→"),
    ("home", "Home"), ("end", "End"), ("page_up", "PgUp"), ("page_down", "PgDn"),
    ("caps_lock", "Caps Lock"), ("print_screen", "PrtSc"), ("menu", "Menu"),
    ("num_lock", "Num Lock"), ("scroll_lock", "Scroll Lock"), ("pause", "Pause"),
    ("media_play_pause", "Play/Pause"), ("media_volume_mute", "Mute"),
    ("media_volume_up", "Volume +"), ("media_volume_down", "Volume −"),
    ("media_next", "Next track"), ("media_previous", "Previous track"),
]:
    if hasattr(K, _name):
        SPECIAL[getattr(K, _name)] = _label

OEM_VK = {0xBA: ";", 0xBB: "=", 0xBC: ",", 0xBD: "-", 0xBE: ".", 0xBF: "/",
          0xC0: "`", 0xDB: "[", 0xDC: "\\", 0xDD: "]", 0xDE: "'", 0xDF: "`",
          0x6A: "Num *", 0x6B: "Num +", 0x6D: "Num -", 0x6E: "Num .", 0x6F: "Num /"}
MEDIA_VK = {173: "Mute", 174: "Volume −", 175: "Volume +", 176: "Next track",
            177: "Previous track", 179: "Play/Pause"}


def key_label(key):
    """Readable label for a key as part of a combination (letters upper-case)."""
    if isinstance(key, K):
        if key in SPECIAL:
            return SPECIAL[key]
        name = key.name or "?"
        if name.startswith("f") and name[1:].isdigit():
            return name.upper()
        return name.replace("_", " ").title()
    ch = getattr(key, "char", None)
    vk = getattr(key, "vk", None)
    if ch and len(ch) == 1 and ch.isprintable():
        return ch.upper()
    if vk is not None:
        if 65 <= vk <= 90 or 48 <= vk <= 57:
            return chr(vk)
        if 96 <= vk <= 105:
            return f"Num {vk - 96}"
        if vk in OEM_VK:
            return OEM_VK[vk]
        if vk in MEDIA_VK:
            return MEDIA_VK[vk]
        return f"Key {vk}"
    return ch or "?"


def hotkey_letter(key, mods):
    """"K" or "Z" if this press is one of the global hotkeys, else None."""
    if not (mods >= {"Ctrl", ALT_NAME} or "AltGr" in mods):
        return None
    if IS_MAC:  # Option changes the character, so go by the physical key
        return {40: "K", 6: "Z"}.get(getattr(key, "vk", None))
    label = key_label(key)
    return label if label in ("K", "Z") else None


def trigger_name(key):
    """Name used for the spotlight key (left/right modifiers count as one)."""
    return MODIFIERS.get(key) or key_label(key)


def typed_char(key):
    """The character a plain key press types, or None."""
    if key == K.space:
        return " "
    ch = getattr(key, "char", None)
    if ch and len(ch) == 1 and ch.isprintable():
        return ch
    return None


def button_name(button):
    return {mouse.Button.left: "Left", mouse.Button.right: "Right",
            mouse.Button.middle: "Middle (wheel)"}.get(button, button.name.title())


# --------------------------------------------------------------------------
# Region picker
# --------------------------------------------------------------------------
def select_region(root, message):
    """Full-desktop translucent sheet; drag a rectangle. Returns (x,y,w,h) or None."""
    vx, vy, vw, vh = virtual_screen()
    top = tk.Toplevel(root)
    top.overrideredirect(True)
    top.geometry(f"{vw}x{vh}{vx:+d}{vy:+d}")
    top.attributes("-topmost", True)
    try:
        top.attributes("-alpha", 0.35)
    except tk.TclError:
        pass
    c = tk.Canvas(top, bg="black", highlightthickness=0, cursor="crosshair")
    c.pack(fill="both", expand=True)
    # message on the primary monitor (which sits at desktop 0,0)
    c.create_text(-vx + 40, -vy + 40, anchor="nw", text=message, fill="white",
                  font=(UI_FONT, 20))
    state = {"start": None, "rect": None, "result": None}

    def press(e):
        state["start"] = (e.x_root, e.y_root)
        state["rect"] = c.create_rectangle(e.x, e.y, e.x, e.y, outline="#ffd400",
                                           width=3, fill="white")

    def motion(e):
        if state["start"]:
            sx, sy = state["start"]
            c.coords(state["rect"], sx - vx, sy - vy, e.x_root - vx, e.y_root - vy)

    def release(e):
        if not state["start"]:
            return
        sx, sy = state["start"]
        x, y = min(sx, e.x_root), min(sy, e.y_root)
        w, h = abs(e.x_root - sx), abs(e.y_root - sy)
        if w >= MIN_AREA[0] and h >= MIN_AREA[1]:
            state["result"] = (int(x), int(y), int(w), int(h))
            top.destroy()
        else:  # too small - try again
            c.delete(state["rect"])
            state["start"] = None

    c.bind("<ButtonPress-1>", press)
    c.bind("<B1-Motion>", motion)
    c.bind("<ButtonRelease-1>", release)
    top.bind("<Escape>", lambda e: top.destroy())
    top.focus_force()
    try:
        top.grab_set()
    except tk.TclError:
        pass
    root.wait_window(top)
    return state["result"]


# --------------------------------------------------------------------------
# Overlay windows
# --------------------------------------------------------------------------
class Overlay(tk.Toplevel):
    def __init__(self, app, area, alpha=0.95):
        super().__init__(app.root)
        self.app = app
        self.overrideredirect(True)
        self.attributes("-topmost", True)
        bg = TRANSPARENT if IS_WIN else "#111111"
        self.configure(bg=bg)
        if IS_WIN:
            self.attributes("-transparentcolor", TRANSPARENT)
        try:
            self.attributes("-alpha", alpha)
        except tk.TclError:
            pass
        self.canvas = tk.Canvas(self, bg=bg, highlightthickness=0, bd=0)
        self.canvas.pack(fill="both", expand=True)
        self.shown = True
        self.set_area(area)
        make_click_through(self)

    def set_area(self, area):
        x, y, w, h = area
        self.w, self.h = w, h
        self.geometry(f"{w}x{h}{x:+d}{y:+d}")

    def set_visible(self, visible):
        # On Windows the empty overlay is invisible and click-through, so it
        # can stay up. Elsewhere hide it when there is nothing to show.
        if IS_WIN or visible == self.shown:
            return
        self.shown = visible
        if visible:
            self.deiconify()
            self.attributes("-topmost", True)
        else:
            self.withdraw()

    def outline(self, label):
        c = self.canvas
        c.create_rectangle(2, 2, self.w - 3, self.h - 3, outline="#ffd400", width=2, dash=(8, 4))
        c.create_text(10, 8, anchor="nw", text=label, fill="#ffd400", font=(UI_FONT, 11))


class KeyOverlay(Overlay):
    def __init__(self, app):
        super().__init__(app, app.cfg["key_area"], alpha=0.93)
        self.font = tkfont.Font(family=UI_FONT, size=app.cfg["font_size"], weight="bold")

    def render(self, lines):
        cfg = self.app.cfg
        self.font.configure(size=int(cfg["font_size"]))
        c = self.canvas
        c.delete("all")
        if cfg["show_outlines"]:
            self.outline("Keystroke area")
        pad, gap = 8, 6
        padx = max(10, int(cfg["font_size"] * 0.6))
        pady = max(4, int(cfg["font_size"] * 0.25))
        y = self.h - pad
        for line in reversed(lines):
            bg, fg = STYLE.get(line.kind, STYLE["combo"])
            tid = c.create_text(0, 0, text=line.display(), font=self.font, fill=fg, anchor="nw")
            x0, y0, x1, y1 = c.bbox(tid)
            pw, ph = (x1 - x0) + 2 * padx, (y1 - y0) + 2 * pady
            if y - ph < 0:
                c.delete(tid)
                break
            if cfg["align"] == "right":
                x = self.w - pad - pw
            elif cfg["align"] == "centre":
                x = (self.w - pw) / 2
            else:
                x = pad
            rounded_rect(c, x, y - ph, x + pw, y, ph / 2.4, fill=bg, outline="#000000")
            c.coords(tid, x + padx, y - ph + pady)
            c.tag_raise(tid)
            y -= ph + gap
        self.set_visible(bool(lines) or cfg["show_outlines"])


class ZoomOverlay(Overlay):
    def __init__(self, app):
        super().__init__(app, app.cfg["zoom_area"], alpha=1.0)
        self.photo = None
        self.cap_font = (UI_FONT, 12, "bold")

    def clear(self):
        self.canvas.delete("all")
        self.photo = None
        if self.app.cfg["show_outlines"]:
            self.outline("Zoom area")
            self.set_visible(True)
        else:
            self.set_visible(False)

    def render(self, res, caption, resample=Image.LANCZOS):
        img = res["img"]
        ox, oy = res["origin"]
        iw, ih = img.size
        s = min(self.w / iw, self.h / ih)
        nw, nh = max(1, int(iw * s)), max(1, int(ih * s))
        out = img.resize((nw, nh), resample)
        d = ImageDraw.Draw(out)

        def tr(px, py):
            return ((px - ox) * s, (py - oy) * s)

        if res.get("elem"):
            l, t, r, b = res["elem"]
            d.rectangle([*tr(l, t), *tr(r, b)], outline=(0, 200, 255), width=3)
        if res.get("drag"):
            x1, y1, x2, y2 = res["drag"]
            (ax, ay), (bx, by) = tr(x1, y1), tr(x2, y2)
            d.line([ax, ay, bx, by], fill=(255, 140, 0), width=5)
            d.ellipse([ax - 7, ay - 7, ax + 7, ay + 7], fill=(255, 140, 0))
            ang = math.atan2(by - ay, bx - ax)
            head = [(bx, by),
                    (bx - 20 * math.cos(ang - 0.45), by - 20 * math.sin(ang - 0.45)),
                    (bx - 20 * math.cos(ang + 0.45), by - 20 * math.sin(ang + 0.45))]
            d.polygon(head, fill=(255, 140, 0))
        elif res.get("point"):
            cx, cy = tr(*res["point"])
            r = 16
            d.ellipse([cx - r, cy - r, cx + r, cy + r], outline=(0, 0, 0), width=6)
            d.ellipse([cx - r, cy - r, cx + r, cy + r], outline=(255, 210, 0), width=3)
            d.ellipse([cx - 3, cy - 3, cx + 3, cy + 3], fill=(255, 210, 0))

        self.photo = ImageTk.PhotoImage(out)
        c = self.canvas
        c.delete("all")
        x0, y0 = (self.w - nw) // 2, (self.h - nh) // 2
        c.create_image(x0, y0, anchor="nw", image=self.photo)
        c.create_rectangle(x0 + 1, y0 + 1, x0 + nw - 2, y0 + nh - 2, outline="#ffd400", width=3)
        text = caption + (f"  •  {res['desc']}" if res.get("desc") else "")
        if text.strip():
            tid = c.create_text(x0 + 10, y0 + nh - 10, anchor="sw", text=text,
                                fill="white", font=self.cap_font)
            bx0, by0, bx1, by1 = c.bbox(tid)
            c.tag_lower(c.create_rectangle(bx0 - 6, by0 - 3, bx1 + 6, by1 + 3,
                                           fill="#000000", outline=""), tid)
            c.tag_raise(tid)
        self.set_visible(True)


class Spotlight(tk.Toplevel):
    """Full-desktop dimmer with a clear circle that follows the pointer."""

    def __init__(self, app):
        super().__init__(app.root)
        self.app = app
        self.overrideredirect(True)
        self.attributes("-topmost", True)
        self.configure(bg="black")
        if IS_WIN:  # the circle is painted in the colour key, so it is a real hole
            self.attributes("-transparentcolor", TRANSPARENT)
        self.canvas = tk.Canvas(self, bg="black", highlightthickness=0, bd=0)
        self.canvas.pack(fill="both", expand=True)
        self.hole = self.canvas.create_oval(0, 0, 0, 0, outline="#ffd400", width=4,
                                            fill=TRANSPARENT if IS_WIN else "")
        self.active, self.until, self.alpha = False, 0.0, None
        self.vx = self.vy = 0
        self.withdraw()

    def start(self):
        cfg = self.app.cfg
        self.until = time.monotonic() + float(cfg["spotlight_seconds"])
        if not self.active:
            self.vx, self.vy, vw, vh = virtual_screen()  # monitors may have changed
            self.geometry(f"{vw}x{vh}{self.vx:+d}{self.vy:+d}")
            self.attributes("-alpha", 0.0)  # or it flashes solid black first
            self.deiconify()
            self.attributes("-topmost", True)
            make_click_through(self)
            self.active, self.alpha = True, None
            self.update_spot(time.monotonic())
            for w in (self.app.key_win, self.app.zoom_win):  # keep these readable
                w.lift()

    def stop(self):
        if self.active:
            self.active = False
            self.withdraw()

    def toggle(self):
        self.stop() if self.active else self.start()

    def update_spot(self, now):
        if not self.active:
            return
        remaining = self.until - now
        if remaining <= 0:
            self.stop()
            return
        dim = max(0.05, min(0.95, float(self.app.cfg["spotlight_dim"]) / 100))
        alpha = round(dim * min(1.0, remaining / 0.4), 2)  # fade out at the end
        if alpha != self.alpha:
            self.alpha = alpha
            try:
                self.attributes("-alpha", alpha)
            except tk.TclError:
                pass
        x, y = self.app.mouse_ctl.position
        x, y, r = x - self.vx, y - self.vy, int(self.app.cfg["spotlight_radius"])
        self.canvas.coords(self.hole, x - r, y - r, x + r, y + r)


# --------------------------------------------------------------------------
# Screen capture worker (own thread: grabs the screen at the moment of the click
# and asks UI Automation which element is under the cursor)
# --------------------------------------------------------------------------
class CaptureWorker(threading.Thread):
    def __init__(self, app):
        super().__init__(daemon=True)
        self.app = app
        self.jobs = queue.Queue()

    def submit(self, job):
        self.jobs.put(job)

    def run(self):
        if uia is not None:
            try:
                with uia.UIAutomationInitializerInThread():
                    self._loop()
                return
            except Exception as exc:
                print("UI Automation unavailable:", exc)
        self._loop()

    def _loop(self):
        with new_grabber() as sct:
            while True:
                job = self.jobs.get()
                # Only the newest picture is ever shown, so after a burst of
                # clicks skip straight to it instead of falling behind.
                while job is not None and not self.jobs.empty():
                    job = self.jobs.get()
                if job is None:
                    return
                try:
                    bounds = screen_bounds()
                    res = self._point(sct, bounds, job) if job["type"] == "point" \
                        else self._drag(sct, bounds, job)
                    res["id"] = job["id"]
                    self.app.q.put(("zoom", res))
                except Exception as exc:
                    print("capture failed:", exc)

    def _want_size(self):
        _, _, zw, zh = self.app.cfg["zoom_area"]
        f = max(1.0, float(self.app.cfg["zoom_factor"]))
        return zw / f, zh / f, zw / zh

    def _point(self, sct, bounds, job):
        x, y = job["x"], job["y"]
        ww, wh, aspect = self._want_size()
        # Grab a generous area straight away so the picture shows the screen
        # exactly as it was when the button went down.
        area = shift_inside(centred(x, y, max(ww * 3, 600), max(wh * 3, 450)), bounds)
        big, (gl, gt) = grab(sct, area)
        crop = centred(x, y, ww, wh)
        elem, desc = None, ""
        if uia is not None and self.app.cfg["use_element_bounds"]:
            try:
                ctrl = uia.ControlFromPoint(int(x), int(y))
                r = ctrl.BoundingRectangle
                el = (r.left, r.top, r.right, r.bottom)
                ew, eh = el[2] - el[0], el[3] - el[1]
                if ew >= 4 and eh >= 4 and el[0] <= x <= el[2] and el[1] <= y <= el[3]:
                    if ew <= ww and eh <= wh:          # small: centre it at full zoom
                        crop = centred((el[0] + el[2]) / 2, (el[1] + el[3]) / 2, ww, wh)
                        elem = el
                    elif ew <= ww * 2.5 and eh <= wh * 2.5:  # medium: frame it whole
                        crop = fit_aspect((el[0] - 12, el[1] - 12, el[2] + 12, el[3] + 12), aspect)
                        elem = el
                    name = (ctrl.Name or "").strip().replace("\n", " ")
                    kind = ctrl.ControlTypeName.replace("Control", "")
                    if len(name) > 40:
                        name = name[:39] + "…"
                    desc = f'{kind} "{name}"' if name else kind
            except Exception:
                pass
        crop = shift_inside(crop, bounds)
        if crop[0] >= area[0] and crop[1] >= area[1] and crop[2] <= area[2] and crop[3] <= area[3]:
            box = tuple(int(round(v)) for v in (crop[0] - gl, crop[1] - gt, crop[2] - gl, crop[3] - gt))
            img, origin = big.crop(box), (box[0] + gl, box[1] + gt)
        else:
            img, origin = grab(sct, crop)
        return {"img": img, "origin": origin, "point": (x, y), "elem": elem, "desc": desc}

    def _drag(self, sct, bounds, job):
        x1, y1, x2, y2 = job["x1"], job["y1"], job["x2"], job["y2"]
        ww, wh, aspect = self._want_size()
        pad = 40
        l, t, r, b = min(x1, x2) - pad, min(y1, y2) - pad, max(x1, x2) + pad, max(y1, y2) + pad
        cx, cy = (l + r) / 2, (t + b) / 2
        rect = centred(cx, cy, max(r - l, ww), max(b - t, wh))
        rect = shift_inside(fit_aspect(rect, aspect), bounds)
        img, origin = grab(sct, rect)
        return {"img": img, "origin": origin, "point": None, "elem": None, "desc": "",
                "drag": (x1, y1, x2, y2)}


# --------------------------------------------------------------------------
# Display lines
# --------------------------------------------------------------------------
class Line:
    def __init__(self, kind, text, count=1):
        self.kind, self.text = kind, text
        self.count = count  # touchpads scroll in fractions of a notch
        self.t = time.monotonic()

    def display(self):
        if self.kind == "typing":
            return self.text if len(self.text) <= 40 else "…" + self.text[-39:]
        n = int(self.count + 0.5)
        return self.text + (f"  ×{n}" if n > 1 else "")


# --------------------------------------------------------------------------
# Control panel
# --------------------------------------------------------------------------
class Panel:
    def __init__(self, app):
        self.app = app
        root = app.root
        root.title("KeyViz")
        root.resizable(False, False)
        cfg = app.cfg
        f = ttk.Frame(root, padding=12)
        f.grid(sticky="nsew")
        self.vars = {}

        areas = ttk.LabelFrame(f, text="Screen areas", padding=8)
        areas.grid(row=0, column=0, sticky="ew", pady=(0, 8))
        self.key_lbl = ttk.Label(areas, width=26)
        self.zoom_lbl = ttk.Label(areas, width=26)
        ttk.Button(areas, text="Set keystroke area…",
                   command=lambda: app.pick_area("key_area")).grid(row=0, column=0, sticky="ew")
        self.key_lbl.grid(row=0, column=1, padx=8, sticky="w")
        ttk.Button(areas, text="Set zoom area…",
                   command=lambda: app.pick_area("zoom_area")).grid(row=1, column=0, sticky="ew", pady=4)
        self.zoom_lbl.grid(row=1, column=1, padx=8, sticky="w")
        self._check(areas, "show_outlines", "Show area outlines").grid(row=2, column=0, columnspan=2, sticky="w")

        show = ttk.LabelFrame(f, text="What to show", padding=8)
        show.grid(row=1, column=0, sticky="ew", pady=(0, 8))
        items = [("show_keys", "Key combinations and special keys"),
                 ("show_typing", "Ordinary typing (letters, numbers)"),
                 ("show_mouse", "Mouse clicks, drags and scrolling"),
                 ("show_zoom", "Zoom in on clicks and drags"),
                 ("use_element_bounds", "Frame the clicked element (Windows)"),
                 ("live_zoom", "Live magnifier that follows the cursor")]
        for i, (k, text) in enumerate(items):
            cb = self._check(show, k, text)
            cb.grid(row=i, column=0, sticky="w")
            if k == "use_element_bounds" and uia is None:
                cb.state(["disabled"])
                cb.configure(text=text + " – needs uiautomation")

        look = ttk.LabelFrame(f, text="Appearance and timing", padding=8)
        look.grid(row=0, column=1, sticky="new", pady=(0, 8), padx=(10, 0))
        spins = [("zoom_factor", "Zoom factor (×)", 0.5),
                 ("display_seconds", "Keystroke display time (s)", 0.5),
                 ("zoom_hold_seconds", "Zoom display time (s, 0 = keep)", 1),
                 ("font_size", "Font size", 1),
                 ("max_lines", "Lines shown at once", 1)]
        for i, (k, text, inc) in enumerate(spins):
            self._spin(look, i, k, text, inc)
        ttk.Label(look, text="Alignment").grid(row=len(spins), column=0, sticky="w")
        av = tk.StringVar(value=cfg["align"])
        self.vars["align"] = av
        ttk.Combobox(look, textvariable=av, values=ALIGNMENTS,
                     state="readonly", width=7).grid(row=len(spins), column=1, sticky="e")
        av.trace_add("write", lambda *a: self._changed("align"))

        spot = ttk.LabelFrame(f, text="Spotlight (double-tap a key)", padding=8)
        spot.grid(row=1, column=1, sticky="new", pady=(0, 8), padx=(10, 0))
        self._check(spot, "spotlight_enabled", "Enable spotlight").grid(row=0, column=0, columnspan=3, sticky="w")
        ttk.Label(spot, text="Key to double-tap").grid(row=1, column=0, sticky="w")
        kv = tk.StringVar(value=cfg["spotlight_key"])
        self.vars["spotlight_key"] = kv
        keys = ["Ctrl", "Shift", ALT_NAME, WIN_NAME, "Caps Lock",
                "Esc", "F8", "F9", "F10", "F12"]
        ttk.Combobox(spot, textvariable=kv, values=keys, state="readonly", width=9) \
            .grid(row=1, column=1, sticky="e", pady=1)
        kv.trace_add("write", lambda *a: self._changed("spotlight_key"))
        self.record_btn = ttk.Button(spot, text="Record\u2026", width=10, command=app.record_spotlight_key)
        self.record_btn.grid(row=1, column=2, padx=(4, 0))
        for i, (k, text, inc) in enumerate([
                ("spotlight_seconds", "Time on screen (s)", 1),
                ("spotlight_radius", "Circle radius (px)", 10),
                ("spotlight_dim", "Screen dimming (%)", 5)], start=2):
            self._spin(spot, i, k, text, inc)

        btns = ttk.Frame(f)
        btns.grid(row=3, column=0, columnspan=2, sticky="ew")
        self.pause_btn = ttk.Button(btns, text="Pause", command=app.toggle_pause)
        self.pause_btn.pack(side="left")
        ttk.Button(btns, text="Test", command=app.demo).pack(side="left", padx=6)
        ttk.Button(btns, text="Quit", command=app.quit).pack(side="right")

        ttk.Label(f, foreground="#555",
                  text="Ctrl+Alt+K  pause/resume  •  Ctrl+Alt+Z  live magnifier") \
            .grid(row=4, column=0, columnspan=2, sticky="w", pady=(8, 0))
        self.refresh()

    def _check(self, parent, key, text):
        v = tk.BooleanVar(value=self.app.cfg[key])
        self.vars[key] = v
        v.trace_add("write", lambda *a: self._changed(key))
        return ttk.Checkbutton(parent, text=text, variable=v)

    def _spin(self, parent, row, key, text, step):
        value = self.app.cfg[key]
        v = (tk.IntVar if isinstance(value, int) else tk.DoubleVar)(value=value)
        self.vars[key] = v
        lo, hi = LIMITS[key]
        ttk.Label(parent, text=text).grid(row=row, column=0, sticky="w")
        box = ttk.Spinbox(parent, from_=lo, to=hi, increment=step, textvariable=v, width=7)
        box.grid(row=row, column=1, sticky="e", pady=1)
        v.trace_add("write", lambda *a: self._changed(key))
        # when typing is finished, show the value really in use
        box.bind("<FocusOut>", lambda e: v.set(self.app.cfg[key]))

    def _changed(self, key):
        try:
            val = clean_value(key, self.vars[key].get())
        except (tk.TclError, ValueError, OverflowError):
            return  # half-typed number
        if val == self.app.cfg[key]:
            return
        self.app.cfg[key] = val
        save_config(self.app.cfg)
        self.app.settings_changed(key)

    def refresh(self):
        x, y, w, h = self.app.cfg["key_area"]
        self.key_lbl.configure(text=f"{w}×{h} at ({x}, {y})")
        x, y, w, h = self.app.cfg["zoom_area"]
        self.zoom_lbl.configure(text=f"{w}×{h} at ({x}, {y})")
        self.pause_btn.configure(text="Resume" if self.app.paused else "Pause")
        self.record_btn.configure(text="Press key\u2026" if self.app.recording else "Record\u2026")


# --------------------------------------------------------------------------
# System tray
# --------------------------------------------------------------------------
def tray_image(size=64):
    """A small keycap-and-pointer icon drawn in code (no image file needed)."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    u = size / 64
    d.rounded_rectangle([2 * u, 6 * u, 54 * u, 58 * u], radius=10 * u, fill=(30, 58, 138))
    d.rounded_rectangle([9 * u, 11 * u, 47 * u, 45 * u], radius=6 * u, fill=(59, 100, 210))
    d.rectangle([20 * u, 20 * u, 26 * u, 38 * u], fill="white")        # a "K"
    d.polygon([(26 * u, 29 * u), (36 * u, 20 * u), (40 * u, 20 * u), (29 * u, 30 * u)], fill="white")
    d.polygon([(26 * u, 29 * u), (29 * u, 28 * u), (40 * u, 38 * u), (36 * u, 38 * u)], fill="white")
    d.polygon([(40 * u, 34 * u), (40 * u, 62 * u), (47 * u, 55 * u), (52 * u, 63 * u),   # pointer
               (56 * u, 61 * u), (51 * u, 53 * u), (61 * u, 53 * u)],
              fill=(255, 212, 0), outline=(0, 0, 0))
    return img


class Tray:
    """Tray icon. pystray runs on its own thread, so every menu action is
    handed to the Tk thread through the app's event queue."""

    def __init__(self, app):
        self.app = app
        self.icon = None
        if pystray is None:
            return
        ui = lambda fn: (lambda icon, item: app.q.put(("ui", fn)))
        menu = pystray.Menu(
            pystray.MenuItem("Show KeyViz", ui(app.restore), default=True),
            pystray.MenuItem("Paused", ui(app.toggle_pause), checked=lambda item: app.paused),
            pystray.MenuItem("Live magnifier", ui(lambda: app.set_option("live_zoom", not app.cfg["live_zoom"])),
                             checked=lambda item: app.cfg["live_zoom"]),
            pystray.MenuItem("Spotlight now", ui(app.spotlight.start),
                             enabled=lambda item: app.cfg["spotlight_enabled"]),
            pystray.Menu.SEPARATOR,
            pystray.MenuItem("Quit", ui(app.quit)),
        )
        try:
            self.icon = pystray.Icon("KeyViz", tray_image(), "KeyViz", menu)
            self.icon.run_detached()
        except Exception as exc:
            print("Tray icon unavailable:", exc)
            self.icon = None

    @property
    def available(self):
        return self.icon is not None

    def refresh(self):
        if self.icon is not None:
            try:
                self.icon.title = "KeyViz (paused)" if self.app.paused else "KeyViz"
                self.icon.update_menu()
            except Exception:
                pass

    def stop(self):
        if self.icon is not None:
            try:
                self.icon.stop()
            except Exception:
                pass


# --------------------------------------------------------------------------
# Application
# --------------------------------------------------------------------------
class App:
    def __init__(self):
        self.cfg = load_config()
        self.root = tk.Tk()
        sw, sh = self.root.winfo_screenwidth(), self.root.winfo_screenheight()
        # first run, or the area was on a monitor that is no longer there
        if not self.cfg["key_area"] or not on_screen(self.cfg["key_area"]):
            self.cfg["key_area"] = [40, sh - 300, int(sw * 0.45), 220]
        if not self.cfg["zoom_area"] or not on_screen(self.cfg["zoom_area"]):
            self.cfg["zoom_area"] = [sw - 480, 40, 440, 320]

        self.q = queue.Queue()
        self.lines = []
        self.mods, self.chord_mods, self.mod_used = set(), set(), False
        self.press, self.last_click = {}, None
        self.paused = self.selecting = self.recording = self.closed = False
        self.tap_down, self.tap_t0, self.last_tap = None, 0.0, -math.inf
        self.hotkey_down = False
        self.dirty = True
        self.dbl = double_click_seconds()
        self.zoom_res, self.zoom_caption, self.zoom_until = None, "", None
        self.current_zoom_id = None
        self._ids = itertools.count(1)
        self._last_live = self._last_lift = 0.0

        self.key_win = KeyOverlay(self)
        self.zoom_win = ZoomOverlay(self)
        self.zoom_win.clear()
        self.spotlight = Spotlight(self)
        self.panel = Panel(self)

        self.worker = CaptureWorker(self)
        self.worker.start()
        self.sct = new_grabber()
        self.mouse_ctl = mouse.Controller()
        self.kb_listener = keyboard.Listener(on_press=self._on_press, on_release=self._on_release)
        if IS_WIN:  # read the wheel ourselves: see _wheel_filter
            self.ms_listener = mouse.Listener(on_click=self._on_click,
                                              win32_event_filter=self._wheel_filter)
        else:
            self.ms_listener = mouse.Listener(on_click=self._on_click, on_scroll=self._on_scroll)
        self.kb_listener.start()
        self.ms_listener.start()

        self.tray = Tray(self)
        self.root.bind("<Unmap>", self._on_unmap)
        self.root.protocol("WM_DELETE_WINDOW", self.quit)
        self.root.after(16, self.tick)

    # ---- listener threads: record and hand over, nothing else -------------
    def _on_press(self, key):
        self.q.put(("key", key, True, time.monotonic(), win_held_modifiers()))

    def _on_release(self, key):
        self.q.put(("key", key, False, time.monotonic(), None))

    def _zoom_wanted(self):
        c = self.cfg
        return c["show_zoom"] and not c["live_zoom"] and not self.paused and not self.selecting

    def _on_click(self, x, y, button, pressed):
        jid = None
        if pressed and self._zoom_wanted():
            jid = next(self._ids)
            self.worker.submit({"type": "point", "x": x, "y": y, "id": jid})
        self.q.put(("click", x, y, button, pressed, time.monotonic(), jid, win_held_modifiers()))

    def _on_scroll(self, x, y, dx, dy):
        self.q.put(("scroll", x, y, dx, dy, time.monotonic(), win_held_modifiers()))

    def _wheel_filter(self, msg, data):
        """Windows: pynput rounds the wheel down to whole notches, which loses
        slow upward touchpad scrolling and inflates downward, so use raw data."""
        if msg in (0x020A, 0x020E):  # WM_MOUSEWHEEL, WM_MOUSEHWHEEL
            notches = ctypes.c_short(data.mouseData >> 16).value / 120
            dx, dy = (0, notches) if msg == 0x020A else (notches, 0)
            self._on_scroll(data.pt.x, data.pt.y, dx, dy)
        return True

    # ---- main (Tk) thread ---------------------------------------------------
    def tick(self):
        try:
            self._tick()
        except Exception:  # one bad event must not freeze the overlays for good
            traceback.print_exc()
        if not self.closed:
            busy = self.spotlight.active or self.cfg["live_zoom"]
            self.root.after(16 if busy else 30, self.tick)

    def _tick(self):
        try:
            while True:
                self.handle(self.q.get_nowait())
                if self.closed:
                    return
        except queue.Empty:
            pass
        now = time.monotonic()
        keep = [l for l in self.lines if now - l.t < float(self.cfg["display_seconds"])]
        if len(keep) != len(self.lines):
            self.lines, self.dirty = keep, True
        if self.dirty:
            self.dirty = False
            self.key_win.render(self.lines)
        if self.zoom_until and now > self.zoom_until and not self.cfg["live_zoom"]:
            self.zoom_until, self.zoom_res = None, None
            self.zoom_win.clear()
        if self.cfg["live_zoom"] and self.cfg["show_zoom"] and not self.paused \
                and not self.selecting and now - self._last_live > 0.04:
            self._last_live = now
            self.live_zoom()
        self.spotlight.update_spot(now)
        if now - self._last_lift > 2:  # stay above other always-on-top windows
            self._last_lift = now
            for w in (self.spotlight, self.key_win, self.zoom_win):
                if getattr(w, "shown", False) or getattr(w, "active", False):
                    w.attributes("-topmost", True)
                    w.lift()

    def handle(self, ev):
        kind = ev[0]
        if kind == "ui":  # action from the tray menu
            ev[1]()
            return
        if kind == "zoom":
            res = ev[1]
            # settings may have changed, or KeyViz been paused, since the click
            if res["id"] == self.current_zoom_id and self._zoom_wanted():
                self.zoom_res = res
                hold = float(self.cfg["zoom_hold_seconds"])
                self.zoom_until = time.monotonic() + hold if hold > 0 else None
                self.zoom_win.render(res, self.zoom_caption)
            return
        if self.selecting:
            return
        if kind == "key":
            self.handle_key(*ev[1:])
        elif self.paused:
            return
        elif kind == "click":
            self.handle_click(*ev[1:])
        elif kind == "scroll":
            self.handle_scroll(*ev[1:])

    def mod_prefix(self, snapshot=None):
        mods = snapshot if snapshot is not None else self.mods
        ordered = [m for m in MOD_ORDER if m in mods]
        return "".join(m + " + " for m in ordered)

    def add_line(self, kind, text, count=1):
        enabled = {"combo": "show_keys", "typing": "show_typing",
                   "mouse": "show_mouse", "scroll": "show_mouse"}.get(kind)
        line = Line(kind, text, count)
        if enabled and not self.cfg[enabled]:
            return line  # not displayed
        self.lines.append(line)
        del self.lines[:-int(self.cfg["max_lines"])]
        self.dirty = True
        return line

    def last_line(self, kind=None):
        if self.lines and (kind is None or self.lines[-1].kind == kind):
            return self.lines[-1]
        return None

    # keyboard -----------------------------------------------------------------
    def track_tap(self, key, pressed, t):
        """Spot a clean double-tap of the spotlight key."""
        name = trigger_name(key)
        if pressed:
            if name == self.tap_down:
                return  # auto-repeat while held
            if self.tap_down is not None or name != self.cfg["spotlight_key"]:
                self.last_tap = -math.inf  # another key got involved
            self.tap_down, self.tap_t0 = name, t
            return
        if name != self.tap_down:
            return
        self.tap_down = None
        if name == self.cfg["spotlight_key"] and t - self.tap_t0 <= TAP_MAX_SECONDS:
            if t - self.last_tap <= DOUBLE_TAP_SECONDS:
                self.last_tap = -math.inf
                if self.cfg["spotlight_enabled"]:
                    self.spotlight.toggle()
            else:
                self.last_tap = t
        else:
            self.last_tap = -math.inf

    def record_spotlight_key(self):
        self.recording = not self.recording
        self.panel.refresh()

    def handle_key(self, key, pressed, t, snapshot):
        if self.recording:
            if pressed:
                self.recording = False
                self.set_option("spotlight_key", trigger_name(key))
                self.panel.refresh()
            return
        if not self.paused:
            self.track_tap(key, pressed, t)
        mod = MODIFIERS.get(key)
        if mod or (not pressed and key_label(key) in ("K", "Z")):
            self.hotkey_down = False
        if mod:
            if pressed:
                if snapshot is not None:  # forget keys whose release we never saw
                    self.mods &= snapshot  # (Win + L, or an administrator prompt)
                if not self.mods:
                    self.chord_mods, self.mod_used = set(), False
                self.mods.add(mod)
                self.chord_mods.add(mod)
            else:
                self.mods.discard(mod)
                # a modifier tapped on its own (e.g. the Windows key)
                if not self.mods and not self.mod_used and self.chord_mods - {"Shift"} \
                        and not self.paused:
                    self.combo(self.mod_prefix(self.chord_mods)[:-3])
            return
        if not pressed:
            return
        if snapshot is not None:  # resynchronise with the real keyboard state
            self.mods = set(snapshot)
        self.mod_used = True
        label = key_label(key)

        hotkey = hotkey_letter(key, self.mods)
        if hotkey:
            if self.hotkey_down:
                return  # auto-repeat: holding the keys must not toggle again
            self.hotkey_down = True
            if hotkey == "K":
                self.toggle_pause()
            elif not self.paused:
                self.set_option("live_zoom", not self.cfg["live_zoom"])
            return
        if self.paused:
            return

        if not (self.mods - {"Shift", "AltGr"}):  # AltGr types characters too, e.g. €
            ch = typed_char(key)
            typing = self.last_line("typing")
            if ch is not None and self.cfg["show_typing"]:
                if typing:
                    typing.text = (typing.text + ch)[-MAX_TYPING:]
                    typing.t = t
                    self.dirty = True
                else:
                    self.add_line("typing", ch)
                return
            if ch is not None:
                return  # plain typing hidden by the user
            if key == K.backspace and typing and typing.text:
                typing.text = typing.text[:-1]
                typing.t = t
                if not typing.text:
                    self.lines.remove(typing)  # don't leave an empty box behind
                self.dirty = True
                return
        self.combo(self.mod_prefix() + label)

    def combo(self, text):
        last = self.last_line("combo")
        if last and last.text == text:
            last.count += 1
            last.t = time.monotonic()
            self.dirty = True
        else:
            self.add_line("combo", text)

    # mouse ------------------------------------------------------------------------
    def handle_click(self, x, y, button, pressed, t, jid, snapshot):
        if snapshot is not None:
            self.mods = set(snapshot)
        self.mod_used = True
        self.tap_down, self.last_tap = None, -math.inf
        name = button_name(button)
        if pressed:
            self.press[button] = (x, y, t, self.mod_prefix())
            if jid:
                self.current_zoom_id = jid
                self.zoom_caption = f"{self.mod_prefix()}{name} Click"
            return
        p = self.press.pop(button, None)
        if not p:
            return
        px, py, pt, prefix = p
        dist = math.hypot(x - px, y - py)
        if dist > DRAG_THRESHOLD:
            text = f"{prefix}{name} Drag  {int(dist)} px"
            self.add_line("mouse", text)
            self.last_click = None
            if self._zoom_wanted():
                jid = next(self._ids)
                self.current_zoom_id = jid
                self.zoom_caption = text
                self.worker.submit({"type": "drag", "x1": px, "y1": py, "x2": x, "y2": y, "id": jid})
            return
        lc = self.last_click
        if lc and lc["button"] == button and pt - lc["t"] <= self.dbl and lc["n"] < 3 \
                and math.hypot(px - lc["x"], py - lc["y"]) <= 6:
            lc.update(n=lc["n"] + 1, t=pt, x=px, y=py)
            text = f"{prefix}{name} {'Double' if lc['n'] == 2 else 'Triple'} Click"
            line = lc["line"]
            line.text, line.t = text, t
            if line not in self.lines and self.cfg["show_mouse"]:
                self.lines.append(line)
                del self.lines[:-int(self.cfg["max_lines"])]
            self.dirty = True
        else:
            text = f"{prefix}{name} Click"
            line = self.add_line("mouse", text)
            self.last_click = {"button": button, "t": pt, "x": px, "y": py, "n": 1, "line": line}
        self.zoom_caption = text
        if self.zoom_res and self.zoom_res["id"] == self.current_zoom_id:
            self.zoom_win.render(self.zoom_res, text)

    def handle_scroll(self, x, y, dx, dy, t, snapshot):
        if snapshot is not None:
            self.mods = set(snapshot)
        self.mod_used = True
        if not dx and not dy:
            return
        if dy:
            arrow, amount = ("↑" if dy > 0 else "↓"), abs(dy)
        else:
            arrow, amount = ("→" if dx > 0 else "←"), abs(dx)
        text = f"{self.mod_prefix()}Scroll {arrow}"
        last = self.last_line("scroll")
        if last and last.text == text and t - last.t < 1.0:
            last.count += amount
            last.t = t
            self.dirty = True
        else:
            self.add_line("scroll", text, amount)

    # live magnifier --------------------------------------------------------------
    def live_zoom(self):
        try:
            x, y = self.mouse_ctl.position
            _, _, zw, zh = self.cfg["zoom_area"]
            f = max(1.0, float(self.cfg["zoom_factor"]))
            img, origin = grab(self.sct, shift_inside(centred(x, y, zw / f, zh / f), screen_bounds()))
            # 25 pictures a second: use a faster filter than for still pictures
            self.zoom_win.render({"img": img, "origin": origin, "point": (x, y)}, "Live", Image.BILINEAR)
        except Exception as exc:
            print("live zoom failed:", exc)

    # actions ----------------------------------------------------------------------
    def set_option(self, key, value):
        self.panel.vars[key].set(value)  # the panel saves it and calls settings_changed

    def settings_changed(self, key):
        self.dirty = True
        if key in ("live_zoom", "spotlight_enabled"):  # both appear in the tray menu
            self.tray.refresh()
        if key == "spotlight_enabled" and not self.cfg[key]:
            self.spotlight.stop()
        if key in ("live_zoom", "show_zoom", "show_outlines"):
            self.zoom_res, self.zoom_until = None, None
            self.zoom_win.clear()

    def _on_unmap(self, event):
        # Minimise -> hide in the tray (only if the tray icon is working,
        # otherwise there would be no way to get the window back).
        if event.widget is self.root and self.tray.available:
            self.root.after(10, self._hide_if_minimised)

    def _hide_if_minimised(self):
        if self.root.state() == "iconic":
            self.root.withdraw()
            for w in (self.key_win, self.zoom_win):  # overlays carry on working
                if getattr(w, "shown", False):
                    w.deiconify()
                    w.attributes("-topmost", True)

    def restore(self):
        self.root.deiconify()
        self.root.state("normal")
        self.root.lift()
        self.root.attributes("-topmost", True)
        self.root.after(200, lambda: self.root.attributes("-topmost", False))
        self.root.focus_force()

    def toggle_pause(self):
        self.paused = not self.paused
        self.lines, self.press, self.last_click = [], {}, None
        if self.paused:
            self.zoom_res, self.zoom_until = None, None
            self.zoom_win.clear()
            self.spotlight.stop()
        self.lines.append(Line("info", "KeyViz paused" if self.paused else "KeyViz on"))
        self.dirty = True
        self.panel.refresh()
        self.tray.refresh()

    def pick_area(self, which):
        if self.selecting:
            return
        self.selecting = True
        self.spotlight.stop()
        self.key_win.withdraw()
        self.zoom_win.withdraw()
        label = "KEYSTROKE" if which == "key_area" else "ZOOM"
        rect = select_region(self.root, f"Drag a rectangle for the {label} area   (Esc to cancel)")
        if self.closed:  # quit from the tray while choosing
            return
        if rect:
            self.cfg[which] = list(rect)
            (self.key_win if which == "key_area" else self.zoom_win).set_area(rect)
            save_config(self.cfg)
        for w in (self.key_win, self.zoom_win):
            w.deiconify()
            w.shown = True
            w.attributes("-topmost", True)
            make_click_through(w)
        self.press, self.selecting = {}, False
        self.mods.clear()  # key releases were ignored while choosing
        self.zoom_res = None
        self.zoom_win.clear()
        self.dirty = True
        self.panel.refresh()

    def demo(self):
        for kind, text in [("combo", "Ctrl + C"), ("typing", "Hello, Year 10!"),
                           ("mouse", "Left Double Click"), ("scroll", "Scroll ↓")]:
            self.lines.append(Line(kind, text, 3 if kind == "scroll" else 1))
        del self.lines[:-int(self.cfg["max_lines"])]
        self.dirty = True
        if self.cfg["spotlight_enabled"]:
            self.spotlight.start()

    def quit(self):
        if self.closed:
            return
        self.closed = True
        save_config(self.cfg)
        for l in (self.kb_listener, self.ms_listener):
            try:
                l.stop()
            except Exception:
                pass
        self.worker.submit(None)
        self.tray.stop()
        self.sct.close()
        self.root.destroy()

    def run(self):
        self.root.mainloop()


if __name__ == "__main__":
    try:
        App().run()
    except tk.TclError as exc:
        messagebox.showerror("KeyViz", str(exc))
        raise
