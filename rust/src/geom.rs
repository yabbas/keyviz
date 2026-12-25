//! Rectangle arithmetic for choosing which part of the screen to magnify.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub l: f64,
    pub t: f64,
    pub r: f64,
    pub b: f64,
}

impl Rect {
    pub fn new(l: f64, t: f64, r: f64, b: f64) -> Self {
        Rect { l, t, r, b }
    }

    pub fn centred(cx: f64, cy: f64, w: f64, h: f64) -> Self {
        Rect::new(cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0)
    }

    pub fn w(&self) -> f64 {
        self.r - self.l
    }

    pub fn h(&self) -> f64 {
        self.b - self.t
    }

    pub fn centre(&self) -> (f64, f64) {
        ((self.l + self.r) / 2.0, (self.t + self.b) / 2.0)
    }

    pub fn grow(&self, by: f64) -> Self {
        Rect::new(self.l - by, self.t - by, self.r + by, self.b + by)
    }

    pub fn has_point(&self, x: f64, y: f64) -> bool {
        self.l <= x && x <= self.r && self.t <= y && y <= self.b
    }

    pub fn contains(&self, o: &Rect) -> bool {
        o.l >= self.l && o.t >= self.t && o.r <= self.r && o.b <= self.b
    }

    /// Grow about the centre so that width / height == aspect.
    pub fn fit_aspect(&self, aspect: f64) -> Self {
        let (cx, cy) = self.centre();
        if self.w() / self.h().max(1.0) < aspect {
            Rect::centred(cx, cy, self.h() * aspect, self.h())
        } else {
            Rect::centred(cx, cy, self.w(), self.w() / aspect)
        }
    }

    /// Slide inside `o`, then clip if this is the bigger of the two.
    pub fn shift_inside(&self, o: &Rect) -> Self {
        let mut s = *self;
        let dx = if s.l < o.l { o.l - s.l } else { (o.r - s.r).min(0.0) };
        let dy = if s.t < o.t { o.t - s.t } else { (o.b - s.b).min(0.0) };
        s.l = (s.l + dx).max(o.l);
        s.r = (s.r + dx).min(o.r);
        s.t = (s.t + dy).max(o.t);
        s.b = (s.b + dy).min(o.b);
        s
    }

    pub fn rounded(&self) -> Self {
        Rect::new(self.l.round(), self.t.round(), self.r.round(), self.b.round())
    }
}

/// What to magnify for a click: the crop, and whether `elem` should be framed.
/// `want` is the size that fills the zoom area at the chosen magnification.
pub fn click_crop(x: f64, y: f64, elem: Option<Rect>, want: (f64, f64), bounds: &Rect) -> (Rect, bool) {
    let (ww, wh) = want;
    let mut crop = Rect::centred(x, y, ww, wh);
    let mut framed = false;
    if let Some(e) = elem {
        if e.w() <= ww && e.h() <= wh {
            // small: centre it at full zoom
            let (cx, cy) = e.centre();
            crop = Rect::centred(cx, cy, ww, wh);
            framed = true;
        } else if e.w() <= ww * 2.5 && e.h() <= wh * 2.5 {
            // medium: zoom out just enough to show all of it
            crop = e.grow(12.0).fit_aspect(ww / wh);
            framed = true;
        }
    }
    (crop.shift_inside(bounds), framed)
}

pub fn drag_crop(from: (f64, f64), to: (f64, f64), want: (f64, f64), bounds: &Rect) -> Rect {
    let path = Rect::new(from.0.min(to.0), from.1.min(to.1), from.0.max(to.0), from.1.max(to.1)).grow(40.0);
    let (cx, cy) = path.centre();
    Rect::centred(cx, cy, path.w().max(want.0), path.h().max(want.1))
        .fit_aspect(want.0 / want.1)
        .shift_inside(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: Rect = Rect { l: -1920.0, t: 0.0, r: 1920.0, b: 1080.0 };

    #[test]
    fn stays_on_screen() {
        let r = Rect::centred(1915.0, 5.0, 100.0, 60.0).shift_inside(&SCREEN);
        assert_eq!(r, Rect::new(1820.0, 0.0, 1920.0, 60.0));
        let r = Rect::centred(-1915.0, 1075.0, 100.0, 60.0).shift_inside(&SCREEN);
        assert_eq!(r, Rect::new(-1920.0, 1020.0, -1820.0, 1080.0));
        assert_eq!(SCREEN.grow(50.0).shift_inside(&SCREEN), SCREEN);
    }

    #[test]
    fn frames_small_and_medium_elements_only() {
        let want = (200.0, 100.0);
        let small = Rect::new(500.0, 500.0, 560.0, 520.0);
        let (c, framed) = click_crop(505.0, 505.0, Some(small), want, &SCREEN);
        assert!(framed && c.centre() == (530.0, 510.0) && c.w() == 200.0);
        let medium = Rect::new(500.0, 500.0, 800.0, 550.0);
        let (c, framed) = click_crop(505.0, 505.0, Some(medium), want, &SCREEN);
        assert!(framed && c.contains(&medium) && (c.w() / c.h() - 2.0).abs() < 1e-9);
        let (c, framed) = click_crop(505.0, 505.0, Some(SCREEN), want, &SCREEN);
        assert!(!framed && c.centre() == (505.0, 505.0));
    }

    #[test]
    fn drag_shows_whole_path() {
        let c = drag_crop((100.0, 100.0), (900.0, 300.0), (200.0, 100.0), &SCREEN);
        assert!(c.has_point(100.0, 100.0) && c.has_point(900.0, 300.0));
    }
}
