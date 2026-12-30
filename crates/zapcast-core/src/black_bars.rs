//! Black bars that are part of the received picture.
//!
//! A phone playing a wide video while held upright, or mirrored into a 16:9 frame, sends the
//! bars along; fitted to a screen of another shape the video ends up with black on all four
//! sides. This finds the bars so the receiver can enlarge the picture until they are gone.
//!
//! Enlarging wrongly is worse than leaving a bar, so it enlarges slowly and only on good
//! evidence, and goes back as soon as anything shows up in what it took for a bar.
//! `BlackBars.kt` in the Android app is the same thing; keep the two alike.

/// Brightest a bar gets: compression leaves a little noise in it.
const BLACK: u8 = 24;
/// Points looked at along one line.
const SAMPLES: usize = 128;
/// Lit points that make a line part of the picture. Phone encoders leave specks a few pixels
/// wide in a bar, where their slices meet; a word of text is more than this.
const LINE: usize = 3;
/// Bars thinner than this are not worth a change; differences below `SAME` are not one.
const MIN_BAR: f32 = 0.02;
const SAME: f32 = 0.012;
/// Smallest share of a side that can be the real picture. An upright phone in a 16:9 frame
/// showing a 16:9 video keeps a quarter.
const MIN_KEPT: f32 = 0.2;
const WAIT_MS: u64 = 2_000;
const MAX_WAIT_MS: u64 = 30_000;
/// Enlarging that did not last this long was probably a mistake (subtitles in the bar).
const BRIEF_MS: u64 = 10_000;

/// Share of the width (`x`) and height (`y`) that is black on *each* side. Always the same on
/// both, so the picture stays centred and uneven borders are cut by the narrower one.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bars {
    pub x: f32,
    pub y: f32,
}

impl Bars {
    fn same(self, o: Bars) -> bool {
        (self.x - o.x).abs() <= SAME && (self.y - o.y).abs() <= SAME
    }

    /// Something is visible where `o` has a bar.
    fn breaks(self, o: Bars) -> bool {
        self.x + SAME < o.x || self.y + SAME < o.y
    }

    /// How much larger than fitted to the area the picture can be drawn, about its centre.
    pub fn zoom(self, width: f32, height: f32, area_w: f32, area_h: f32) -> f32 {
        let fit = |w: f32, h: f32| (area_w / w).min(area_h / h);
        fit(width * (1.0 - 2.0 * self.x), height * (1.0 - 2.0 * self.y)) / fit(width, height)
    }
}

pub struct BlackBars {
    shown: Bars,
    changed_ms: u64,
    candidate: Option<(Bars, u64)>,
    wait_ms: u64,
}

impl Default for BlackBars {
    fn default() -> Self {
        Self { shown: Bars::default(), changed_ms: 0, candidate: None, wait_ms: WAIT_MS }
    }
}

impl BlackBars {
    /// Looks at one picture and returns the bars to hide from now on.
    pub fn observe(&mut self, now_ms: u64, width: usize, height: usize, luma: impl Fn(usize, usize) -> u8) -> Bars {
        // All black says nothing about where the picture ends: leave everything as it is.
        let Some((seen, sure)) = measure(width, height, luma) else { return self.shown };
        if seen.breaks(self.shown) {
            let brief = now_ms.saturating_sub(self.changed_ms) < BRIEF_MS;
            self.wait_ms = if brief { (self.wait_ms * 2).min(MAX_WAIT_MS) } else { WAIT_MS };
            self.shown = Bars::default();
            self.changed_ms = now_ms;
            self.candidate = None;
        }
        if self.candidate.is_some_and(|(c, _)| seen.breaks(c)) {
            self.candidate = None;
        }
        // A dark scene neither confirms the bars nor starts the wait again.
        if !sure || seen.same(self.shown) {
            return self.shown;
        }
        match self.candidate {
            Some((c, since)) if c.same(seen) => {
                // Black all round is also what a small window on a black page looks like.
                let wait = if seen.x > 0.0 && seen.y > 0.0 { self.wait_ms * 2 } else { self.wait_ms };
                if now_ms.saturating_sub(since) >= wait {
                    self.shown = seen;
                    self.changed_ms = now_ms;
                    self.candidate = None;
                }
            }
            _ => self.candidate = Some((seen, now_ms)),
        }
        self.shown
    }
}

/// The bars of one picture, and whether its edges are clear enough to go by. None when all black.
fn measure(width: usize, height: usize, luma: impl Fn(usize, usize) -> u8) -> Option<(Bars, bool)> {
    let lit = |x: usize, y: usize| luma(x, y) > BLACK;
    let step = |n: usize| (n / SAMPLES).max(1);
    let row = |y: usize| (0..width).step_by(step(width)).filter(|&x| lit(x, y)).nth(LINE - 1).is_some();
    let col = |x: usize| (0..height).step_by(step(height)).filter(|&y| lit(x, y)).nth(LINE - 1).is_some();
    let top = (0..height).find(|&y| row(y))?;
    let bottom = (0..height).rfind(|&y| row(y))?;
    let left = (0..width).find(|&x| col(x))?;
    let right = (0..width).rfind(|&x| col(x))?;
    let share = |a: usize, b: usize, n: usize| {
        let s = a.min(n - 1 - b) as f32 / n as f32;
        if s < MIN_BAR { 0.0 } else { s }
    };
    let bars = Bars { x: share(left, right, width), y: share(top, bottom, height) };

    // A video ends in a straight line lit along most of its length. A lamp in a dark scene or
    // text on a black page does not.
    let clear = |n: usize, hits: usize| hits * 2 >= n;
    let row_clear = |y: usize| {
        let xs = (left..=right).step_by(step(right - left + 1));
        clear(xs.clone().count(), xs.filter(|&x| lit(x, y)).count())
    };
    let col_clear = |x: usize| {
        let ys = (top..=bottom).step_by(step(bottom - top + 1));
        clear(ys.clone().count(), ys.filter(|&y| lit(x, y)).count())
    };
    // Just inside the edge, past where scaling and compression blend it into the bar.
    let (dx, dy) = ((right - left) / 100, (bottom - top) / 100);
    let sure = (bars.y == 0.0 || (row_clear(top + dy) && row_clear(bottom - dy)))
        && (bars.x == 0.0 || (col_clear(left + dx) && col_clear(right - dx)))
        && 1.0 - 2.0 * bars.x >= MIN_KEPT
        && 1.0 - 2.0 * bars.y >= MIN_KEPT;
    Some((bars, sure))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 180;

    /// Feeds the same picture every 200 ms and returns what is hidden at the end.
    fn play(b: &mut BlackBars, now: &mut u64, ms: u64, luma: impl Fn(usize, usize) -> u8) -> Bars {
        let mut out = b.shown;
        for _ in 0..ms / 200 {
            *now += 200;
            out = b.observe(*now, W, H, &luma);
        }
        out
    }

    /// A lit rectangle, `x` and `y` in from each side, on black with some noise.
    fn rect(x: usize, y: usize) -> impl Fn(usize, usize) -> u8 {
        move |px, py| if (x..W - x).contains(&px) && (y..H - y).contains(&py) { 120 } else { (px * 7 % 16) as u8 }
    }

    const NONE: Bars = Bars { x: 0.0, y: 0.0 };

    #[test]
    fn steady_bars_are_hidden_after_a_wait() {
        let (mut b, mut t) = (BlackBars::default(), 0);
        assert_eq!(play(&mut b, &mut t, 1_000, rect(0, 40)), NONE);
        let bars = play(&mut b, &mut t, 2_000, rect(0, 40));
        assert!((bars.y - 40.0 / 180.0).abs() < 0.01 && bars.x == 0.0, "{bars:?}");
    }

    #[test]
    fn bars_on_all_four_sides_take_longer() {
        let (mut b, mut t) = (BlackBars::default(), 0);
        assert_eq!(play(&mut b, &mut t, 3_000, rect(120, 67)), NONE);
        let bars = play(&mut b, &mut t, 2_000, rect(120, 67));
        assert!(bars.x > 0.36 && bars.y > 0.36, "{bars:?}");
        let zoom = bars.zoom(W as f32, H as f32, 1920.0, 1080.0);
        assert!((3.8..4.0).contains(&zoom), "{zoom}");
    }

    #[test]
    fn a_black_screen_changes_nothing() {
        let (mut b, mut t) = (BlackBars::default(), 0);
        assert_eq!(play(&mut b, &mut t, 60_000, |_, _| 10), NONE);
        let bars = play(&mut b, &mut t, 3_000, rect(0, 40));
        assert_eq!(play(&mut b, &mut t, 60_000, |_, _| 10), bars);
        // Whatever comes after the black is seen whole at once.
        assert_eq!(play(&mut b, &mut t, 200, |_, _| 120), NONE);
    }

    #[test]
    fn dark_scenes_and_black_pages_are_not_bars() {
        let (mut b, mut t) = (BlackBars::default(), 0);
        let lamp = |x: usize, y: usize| if x.abs_diff(160).pow(2) + y.abs_diff(90).pow(2) < 900 { 200 } else { 5 };
        assert_eq!(play(&mut b, &mut t, 60_000, lamp), NONE);
        let text = |x: usize, y: usize| if (40..140).contains(&y) && y % 12 < 6 && (30..290).contains(&x) && x % 5 == 0 { 200 } else { 0 };
        assert_eq!(play(&mut b, &mut t, 60_000, text), NONE);
        // Content on one side only is not a bar either: there is nothing to cut evenly.
        assert_eq!(play(&mut b, &mut t, 60_000, |x, _| if x < 150 { 120 } else { 0 }), NONE);
    }

    #[test]
    fn a_dark_scene_keeps_the_bars_hidden() {
        let (mut b, mut t) = (BlackBars::default(), 0);
        let bars = play(&mut b, &mut t, 3_000, rect(0, 40));
        let dim = |x: usize, y: usize| if (80..100).contains(&y) && (150..170).contains(&x) { 60 } else { 4 };
        assert_eq!(play(&mut b, &mut t, 30_000, dim), bars);
    }

    #[test]
    fn subtitles_in_the_bar_bring_it_back_and_slow_the_next_try() {
        let (mut b, mut t) = (BlackBars::default(), 0);
        assert_ne!(play(&mut b, &mut t, 3_000, rect(0, 40)), NONE);
        let video = rect(0, 40);
        let subtitled = move |x: usize, y: usize| if (155..165).contains(&y) && (100..220).contains(&x) && x % 3 == 0 { 220 } else { video(x, y) };
        assert_eq!(play(&mut b, &mut t, 200, subtitled), NONE);
        assert_eq!(play(&mut b, &mut t, 3_000, rect(0, 40)), NONE);
        assert_ne!(play(&mut b, &mut t, 2_000, rect(0, 40)), NONE);
    }

    #[test]
    fn encoder_specks_in_a_bar_do_not_count() {
        // As sent by Chrome: 8 pixels lit in one row of an upright 1170x2532 screen.
        let video = |x: usize, y: usize| if (937..1595).contains(&y) || ((y == 634 || y == 1902) && (400..408).contains(&x)) { 110 } else { 1 };
        let (bars, sure) = measure(1170, 2532, video).unwrap();
        assert!(sure && (bars.y - 0.37).abs() < 0.001, "{bars:?}");
    }

    #[test]
    fn only_the_shape_that_fits_the_screen_better_gets_larger() {
        // An upright phone showing a wide video, on a wide screen.
        let phone = Bars { x: 0.0, y: 0.36 };
        assert!(phone.zoom(1080.0, 2400.0, 1920.0, 1080.0) > 3.0);
        // A cinema film on a 16:9 screen already has its full width.
        assert_eq!(Bars { x: 0.0, y: 0.12 }.zoom(1920.0, 1080.0, 1920.0, 1080.0), 1.0);
    }
}
