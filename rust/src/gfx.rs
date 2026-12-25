//! Drawing: a thin wrapper round GDI+ onto a bitmap that Windows blends over
//! the desktop with per-pixel transparency, plus screen capture.

use crate::geom::Rect;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::*;

const FORMAT_PARGB: i32 = 0x000E_200B; // PixelFormat32bppPARGB
const FORMAT_RGB: i32 = 0x0002_2009; // PixelFormat32bppRGB

/// Start GDI+. Call once, before anything else here.
pub fn init() {
    let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    let mut token = 0;
    unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
}

fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top row first
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A 32-bit bitmap selected into its own device context.
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits: *mut c_void = null_mut();
            match CreateDIBSection(Some(dc), &bitmap_info(w, h), DIB_RGB_COLORS, &mut bits, None, 0) {
                Result::Ok(bmp) => Some(Dib { dc, bmp, old: SelectObject(dc, bmp.into()), bits: bits.cast() }),
                Err(_) => {
                    let _ = DeleteDC(dc);
                    None
                }
            }
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A picture of part of the screen.
pub struct Shot {
    dib: Dib,
    w: i32,
    h: i32,
    /// Where it was on the desktop
    pub area: Rect,
}

// The bitmap is only ever used by one thread at a time.
unsafe impl Send for Shot {}

impl Shot {
    pub fn take(area: &Rect) -> Option<Shot> {
        let a = area.rounded();
        let (w, h) = ((a.w() as i32).max(1), (a.h() as i32).max(1));
        let dib = Dib::new(w, h)?;
        unsafe {
            let screen = GetDC(None);
            let ok = BitBlt(dib.dc, 0, 0, w, h, Some(screen), a.l as i32, a.t as i32, SRCCOPY);
            ReleaseDC(None, screen);
            ok.ok()?;
        }
        Some(Shot { dib, w, h, area: Rect::new(a.l, a.t, a.l + w as f64, a.t + h as f64) })
    }
}

pub struct Font {
    font: *mut GpFont,
    pub height: f32,
}

impl Font {
    /// Bold Segoe UI Semibold, `points` high on the main display.
    pub fn new(points: f32) -> Font {
        unsafe {
            let px = points * GetDpiForSystem() as f32 / 72.0;
            let mut family = null_mut();
            for name in ["Segoe UI Semibold", "Segoe UI", "Arial"] {
                if GdipCreateFontFamilyFromName(&HSTRING::from(name), null_mut(), &mut family) == Ok {
                    break;
                }
            }
            let (mut font, mut height) = (null_mut(), px * 1.3);
            GdipCreateFont(family, px, FontStyleBold.0, UnitPixel, &mut font);
            GdipDeleteFontFamily(family);
            GdipGetFontHeight(font, null(), &mut height);
            Font { font, height }
        }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { GdipDeleteFont(self.font) };
    }
}

/// Colours are 0xAARRGGBB.
pub struct Canvas {
    dib: Dib,
    pub w: i32,
    pub h: i32,
    bitmap: *mut GpBitmap,
    g: *mut GpGraphics,
    format: *mut GpStringFormat,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        let dib = Dib::new(w, h)?;
        let (mut bitmap, mut g, mut generic, mut format) = (null_mut(), null_mut(), null_mut(), null_mut());
        unsafe {
            GdipCreateBitmapFromScan0(w, h, w * 4, FORMAT_PARGB, Some(dib.bits), &mut bitmap);
            GdipGetImageGraphicsContext(bitmap.cast(), &mut g);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(g, TextRenderingHintAntiAlias);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
            GdipStringFormatGetGenericTypographic(&mut generic);
            GdipCloneStringFormat(generic, &mut format);
            // count trailing spaces, and never wrap
            GdipSetStringFormatFlags(format, 0x0800 | 0x1000 | 0x4000);
        }
        Some(Canvas { dib, w, h, bitmap, g, format })
    }

    pub fn clear(&self) {
        unsafe { GdipGraphicsClear(self.g, 0) };
    }

    fn brush<R>(&self, colour: u32, f: impl FnOnce(*mut GpBrush) -> R) -> R {
        unsafe {
            let mut b = null_mut();
            GdipCreateSolidFill(colour, &mut b);
            let r = f(b.cast());
            GdipDeleteBrush(b.cast());
            r
        }
    }

    fn pen<R>(&self, colour: u32, width: f32, f: impl FnOnce(*mut GpPen) -> R) -> R {
        unsafe {
            let mut p = null_mut();
            GdipCreatePen1(colour, width, UnitPixel, &mut p);
            let r = f(p);
            GdipDeletePen(p);
            r
        }
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, colour: u32) {
        self.brush(colour, |b| unsafe { GdipFillRectangle(self.g, b, x, y, w, h) });
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, colour: u32, width: f32, dashed: bool) {
        self.pen(colour, width, |p| unsafe {
            if dashed {
                GdipSetPenDashStyle(p, DashStyleDash);
            }
            GdipDrawRectangle(self.g, p, x, y, w, h)
        });
    }

    pub fn round_rect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, colour: u32) {
        let d = (r * 2.0).min(w).min(h);
        self.brush(colour, |b| unsafe {
            let mut path = null_mut();
            GdipCreatePath(FillModeAlternate, &mut path);
            GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
            GdipFillPath(self.g, b, path);
            GdipDeletePath(path)
        });
    }

    pub fn ring(&self, cx: f32, cy: f32, r: f32, colour: u32, width: f32) {
        self.pen(colour, width, |p| unsafe { GdipDrawEllipse(self.g, p, cx - r, cy - r, r * 2.0, r * 2.0) });
    }

    pub fn dot(&self, cx: f32, cy: f32, r: f32, colour: u32) {
        self.brush(colour, |b| unsafe { GdipFillEllipse(self.g, b, cx - r, cy - r, r * 2.0, r * 2.0) });
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), colour: u32, width: f32) {
        self.pen(colour, width, |p| unsafe { GdipDrawLine(self.g, p, a.0, a.1, b.0, b.1) });
    }

    pub fn polygon(&self, points: &[(f32, f32)], colour: u32) {
        let pts: Vec<PointF> = points.iter().map(|p| PointF { X: p.0, Y: p.1 }).collect();
        self.brush(colour, |b| unsafe {
            GdipFillPolygon(self.g, b, pts.as_ptr(), pts.len() as i32, FillModeAlternate)
        });
    }

    pub fn text_width(&self, text: &str, font: &Font) -> f32 {
        let s: Vec<u16> = text.encode_utf16().collect();
        let layout = RectF { X: 0.0, Y: 0.0, Width: 1e5, Height: 1e5 };
        let (mut out, mut chars, mut lines) = (RectF::default(), 0, 0);
        unsafe {
            GdipMeasureString(self.g, PCWSTR(s.as_ptr()), s.len() as i32, font.font, &layout, self.format,
                              &mut out, &mut chars, &mut lines);
        }
        out.Width
    }

    pub fn text(&self, text: &str, font: &Font, x: f32, y: f32, colour: u32) {
        let s: Vec<u16> = text.encode_utf16().collect();
        let layout = RectF { X: x, Y: y, Width: 1e5, Height: 1e5 };
        self.brush(colour, |b| unsafe {
            GdipDrawString(self.g, PCWSTR(s.as_ptr()), s.len() as i32, font.font, &layout, self.format, b)
        });
    }

    /// Draw the `src` part (desktop coordinates) of a screen picture, scaled.
    pub fn shot(&self, shot: &Shot, src: &Rect, x: f32, y: f32, w: f32, h: f32, best: bool) {
        unsafe {
            let mut img = null_mut();
            GdipCreateBitmapFromScan0(shot.w, shot.h, shot.w * 4, FORMAT_RGB, Some(shot.dib.bits), &mut img);
            let mode = if best { InterpolationModeHighQualityBicubic } else { InterpolationModeBilinear };
            GdipSetInterpolationMode(self.g, mode);
            GdipDrawImageRectRect(self.g, img.cast(), x, y, w, h,
                                  (src.l - shot.area.l) as f32, (src.t - shot.area.t) as f32,
                                  src.w() as f32, src.h() as f32, UnitPixel, null(), 0, null_mut());
            GdipDisposeImage(img.cast());
        }
    }

    /// Put the finished picture on screen as the contents of a layered window.
    pub fn present(&self, hwnd: HWND, x: i32, y: i32, alpha: u8) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let (at, size, from) = (POINT { x, y }, SIZE { cx: self.w, cy: self.h }, POINT::default());
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = UpdateLayeredWindow(hwnd, None, Some(&at), Some(&size), Some(self.dib.dc), Some(&from),
                                        COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    pub fn icon(&self) -> HICON {
        let mut icon = HICON::default();
        unsafe { GdipCreateHICONFromBitmap(self.bitmap, &mut icon) };
        icon
    }

    #[cfg(test)]
    pub fn save_png(&self, path: &std::path::Path) {
        let png = windows::core::GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
        let s = unsafe { GdipSaveImageToFile(self.bitmap.cast(), &HSTRING::from(path), &png, null()) };
        assert_eq!(s, Ok);
    }

    #[cfg(test)]
    pub fn alpha_at(&self, x: i32, y: i32) -> u8 {
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            *self.dib.bits.add(((y * self.w + x) * 4 + 3) as usize)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteStringFormat(self.format);
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.bitmap.cast());
        }
    }
}

/// The app icon: a keycap with a "K" and a pointer.
pub fn app_icon(size: i32) -> HICON {
    let Some(c) = Canvas::new(size, size) else { return HICON::default() };
    draw_icon(&c);
    c.icon()
}

pub fn draw_icon(c: &Canvas) {
    let u = c.w as f32 / 64.0;
    let poly = |pts: &[(f32, f32)], colour| {
        c.polygon(&pts.iter().map(|p| (p.0 * u, p.1 * u)).collect::<Vec<_>>(), colour);
    };
    c.round_rect(2.0 * u, 6.0 * u, 52.0 * u, 52.0 * u, 10.0 * u, 0xFF1E3A8A);
    c.round_rect(9.0 * u, 11.0 * u, 38.0 * u, 34.0 * u, 6.0 * u, 0xFF3B64D2);
    c.fill_rect(20.0 * u, 20.0 * u, 6.0 * u, 18.0 * u, 0xFFFFFFFF);
    poly(&[(26.0, 29.0), (36.0, 20.0), (40.0, 20.0), (29.0, 30.0)], 0xFFFFFFFF);
    poly(&[(26.0, 29.0), (29.0, 28.0), (40.0, 38.0), (36.0, 38.0)], 0xFFFFFFFF);
    poly(&[(40.0, 34.0), (40.0, 62.0), (47.0, 55.0), (52.0, 63.0), (56.0, 61.0), (51.0, 53.0), (61.0, 53.0)],
         0xFFFFD400);
}
