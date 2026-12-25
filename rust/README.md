# KeyViz in Rust

A native Windows version of [KeyViz](../README.md). It does the same things, has the same
shortcuts and uses the same settings file, but it is a single small `.exe` that doesn't need
Python.

![Settings window](../docs/settings-rust.png)

## Download

Get `keyviz.exe` from the [latest release](https://github.com/yabbas/keyviz/releases/latest) and
run it. It isn't signed, so Windows may say it protected your PC: choose **More info**, then
**Run anyway**.

## Build it yourself

You need Windows 10 (1703) or later, [Rust](https://rustup.rs) and the C++ build tools that
the Rust installer offers to add.

```
cd rust
cargo build --release
target\release\keyviz.exe
```

The finished `keyviz.exe` can be copied anywhere and run on its own.

## Compared with the Python version

| | Python | Rust |
| --- | --- | --- |
| Runs on | Windows; macOS and Linux untested | Windows only |
| Needs | Python and up to five packages | Nothing |
| Idle CPU (one core) | about 0.5% | 0% |
| Live magnifier CPU (one core) | about 11% | 7–15%, so much the same |

CPU use was measured on one Windows 11 PC with a 4K display, so expect other figures elsewhere.

Other differences:

- Framing the clicked element is built in.
- Combinations use your keyboard layout's own key names, so `Ctrl + #` is right on a UK keyboard.
- Starting it a second time brings back the copy that is already running.

Don't run both versions at once, or everything will be shown twice. They share
`.keyviz.json` in your home folder, so your areas and settings carry over.

## Privacy

The same as the Python version: **pause with `Ctrl + Alt + K` before typing a password**.
Keystrokes and pictures stay in memory and are never saved or sent anywhere.

## How it works

| File | Job |
| --- | --- |
| `main.rs` | Start-up, the `App` that ties everything together, timers and the tray icon |
| `hooks.rs` | Watches the keyboard and mouse, on its own thread |
| `capture.rs` | Photographs clicks and finds the clicked element, on its own thread |
| `engine.rs` | Turns raw input into lines, clicks, drags, hotkeys and double-taps |
| `overlay.rs` | The keystroke, zoom, spotlight and area-choosing windows |
| `panel.rs` | The controls in the settings window |
| `gfx.rs` | Drawing with GDI+, and screen capture |
| `config.rs`, `geom.rs` | Settings; working out what to magnify |

Only the main thread touches windows. The others pass it events with `send`. It sleeps until
an event or timer arrives, which is why it uses no CPU when nothing is happening.

To add an on/off setting, add it to `Flag` and `FLAGS` in `config.rs` and to `FLAG_ROWS` in
`panel.rs`. Numbers work the same way with `Num`, `NUMS`, `ALL_NUMS` and `NUM_ROWS`.

## Tests

```
cargo test
```

One test draws the overlays and saves them as pictures in `target\` for you to look at. Two
of those include a small corner of your desktop. Git ignores that folder.
