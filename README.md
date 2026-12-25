# KeyViz

An on-screen keystroke, mouse and zoom visualiser for teaching, demos and screen
recordings. People watching can see what you press, what you click, and a
magnified picture of where you clicked.

![KeyViz settings window](docs/settings.png)

## What it does

- **Keystrokes**: key combinations such as `Ctrl + Shift + S`, special keys, and ordinary
  typing gathered into one line
- **Mouse**: single, double and triple clicks, drags with their distance, and scrolling
- **Zoom**: a magnified picture of whatever you clicked, or of the whole path of a drag.
  On Windows it can also frame and name the button or menu item.
- **Live magnifier**: a zoomed view that follows the pointer
- **Spotlight**: double-tap a key (`Ctrl` by default) to dim the screen except for a circle
  around the pointer

The overlays stay on top. On Windows, clicks pass straight through them.

## Two versions

- **Python** (`keyviz.py`): the original, described below.
- **Rust** ([`rust/`](rust/README.md)): a native Windows program that needs no Python and uses
  no CPU when idle. It has the same features and shares the same settings.
  **[Download keyviz.exe](https://github.com/yabbas/keyviz/releases/latest)** and run it: there is
  nothing to install.

## Install

You need Python 3.8 or later with Tkinter, which the standard Windows installer includes.

```
git clone https://github.com/yabbas/keyviz.git
cd keyviz
python -m pip install -r requirements.txt
```

`pynput`, `mss` and `Pillow` are required. The other two packages are optional:

| Package | Without it |
| --- | --- |
| `pystray` | No tray icon; minimising works like any other window |
| `uiautomation` (Windows) | Clicks are still magnified, but not framed or named |

## Run

```
python keyviz.py
```

To run it on Windows without a console window, use `pythonw keyviz.py`.

1. Click **Set keystroke area…** and drag a rectangle where keystrokes should appear.
2. Do the same with **Set zoom area…** for the magnified picture.
3. Click **Test** to see some examples.
4. Minimise the window. It hides in the system tray and the overlays carry on working.
   Click the tray icon to bring it back, or right-click it for a menu.

Closing the window quits KeyViz.

## Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl + Alt + K` | Pause or resume everything |
| `Ctrl + Alt + Z` | Turn the live magnifier on or off |
| Double-tap `Ctrl` | Turn the spotlight on or off (the key can be changed) |

## Privacy

> **Pause KeyViz (`Ctrl + Alt + K`) before typing a password.** It shows everything you
> type, including in password boxes, to anyone who can see your screen.

Keystrokes and pictures are held in memory only while they are needed for display. They are
never saved to disk or sent anywhere. Only your settings are saved.

## Settings

Changes are saved straight away to `.keyviz.json` in your home folder. Delete that file
while KeyViz is closed to go back to the defaults.

| Setting | Default | Range |
| --- | --- | --- |
| Zoom factor | 3 | 1.5–10 |
| Keystroke display time | 2.5 s | 0.5–15 |
| Zoom display time | 4 s | 0–60 (0 keeps the picture until the next one) |
| Font size | 22 | 10–60 |
| Lines shown at once | 4 | 1–10 |
| Spotlight time | 5 s | 1–120 |
| Spotlight radius | 120 px | 30–600 |
| Spotlight dimming | 65% | 10–95 |

If a saved area is on a monitor that is no longer connected, it moves back to its default
position.

## Troubleshooting

- **Nothing appears while an administrator program is in front.** Windows hides that input
  from ordinary programs. Run KeyViz as administrator too.
- **The live magnifier shows a picture inside a picture.** The pointer is close to the zoom
  area, so KeyViz is magnifying itself. Move the zoom area to a corner you don't use.
- **"Missing dependency" on start.** Install the requirements with the same Python that you
  use to run KeyViz: `python -m pip install -r requirements.txt`.
- **macOS and Linux.** The code has support for both, but only Windows 11 has been tested.
  macOS will ask for Accessibility, Input Monitoring and Screen Recording permission. On
  Linux, use an X11 session rather than Wayland. The overlays there have a solid background
  and can block clicks.

## How it works

Everything in the Python version is in `keyviz.py`. The Rust version has [its own notes](rust/README.md#how-it-works).

| Part | Job |
| --- | --- |
| `App` | Owns the state. Turns queued events into lines, clicks, drags and hotkeys |
| pynput listeners | Run on their own threads and only add events to `App.q` |
| `CaptureWorker` | A thread that captures the screen on a click and finds the clicked element |
| `KeyOverlay`, `ZoomOverlay`, `Spotlight` | The windows drawn over the screen |
| `Panel`, `Tray` | The settings window and the tray icon |

Tkinter isn't thread-safe, so only `App.tick`, on the main thread, touches the windows.
Other threads must go through the queue. To add a setting, put it in `DEFAULTS` (and
`LIMITS` if it is a number), then add a control for it in `Panel`.

## Licence

[MIT](LICENSE): you can use, change and share KeyViz freely, as long as you keep the copyright notice.
