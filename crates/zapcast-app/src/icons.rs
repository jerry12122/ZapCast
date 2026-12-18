//! Line icons (v6 set): drawn on a 24-unit grid with a 1.6-unit stroke and
//! scaled to any size, so light and dark mode only change the colour.
use eframe::egui::{self, Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::f32::consts::{FRAC_PI_2, PI};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Tv,
    Monitor,
    Laptop,
    Phone,
    Screen,
    Window,
    Cast,
    Receive,
    AirPlay,
    Gear,
    Refresh,
    Search,
    Lock,
    Shield,
    Wifi,
    Globe,
    Volume,
    Mute,
    Fullscreen,
    Stop,
    Timer,
    Download,
    CheckCircle,
    Warn,
    XCircle,
    Check,
    ChevronDown,
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl Icon {
    pub const ALL: [Icon; 31] = [
        Icon::Tv,
        Icon::Monitor,
        Icon::Laptop,
        Icon::Phone,
        Icon::Screen,
        Icon::Window,
        Icon::Cast,
        Icon::Receive,
        Icon::AirPlay,
        Icon::Gear,
        Icon::Refresh,
        Icon::Search,
        Icon::Lock,
        Icon::Shield,
        Icon::Wifi,
        Icon::Globe,
        Icon::Volume,
        Icon::Mute,
        Icon::Fullscreen,
        Icon::Stop,
        Icon::Timer,
        Icon::Download,
        Icon::CheckCircle,
        Icon::Warn,
        Icon::XCircle,
        Icon::Check,
        Icon::ChevronDown,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Restore,
        Icon::Close,
    ];
}

/// Pen that maps 24-grid coordinates into `rect`.
struct Pen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    k: f32,
    stroke: Stroke,
}

impl Pen<'_> {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x, y) * self.k
    }

    fn poly(&self, pts: &[(f32, f32)]) {
        let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.path(pts, false);
    }

    fn closed(&self, pts: &[(f32, f32)]) {
        let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.path(pts, true);
    }

    fn path(&self, pts: Vec<Pos2>, closed: bool) {
        // Round caps: a dot at each open end hides the square stroke ends.
        if !closed {
            if let (Some(a), Some(b)) = (pts.first(), pts.last()) {
                self.painter.circle_filled(*a, self.stroke.width / 2.0, self.stroke.color);
                self.painter.circle_filled(*b, self.stroke.width / 2.0, self.stroke.color);
            }
        }
        let shape = if closed { egui::epaint::PathShape::closed_line(pts, self.stroke) } else { egui::epaint::PathShape::line(pts, self.stroke) };
        self.painter.add(Shape::Path(shape));
    }

    /// Points along an arc (angles in radians, 0 = +x, clockwise on screen).
    fn arc_pts(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Vec<(f32, f32)> {
        let n = ((a1 - a0).abs() * r * 1.5).ceil().max(6.0) as usize;
        (0..=n).map(|i| a0 + (a1 - a0) * i as f32 / n as f32).map(|a| (cx + r * a.cos(), cy + r * a.sin())).collect()
    }

    fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        self.poly(&self.arc_pts(cx, cy, r, a0, a1));
    }

    fn circle(&self, cx: f32, cy: f32, r: f32) {
        self.painter.circle_stroke(self.p(cx, cy), r * self.k, self.stroke);
    }

    fn dot(&self, cx: f32, cy: f32, r: f32) {
        self.painter.circle_filled(self.p(cx, cy), r * self.k, self.stroke.color);
    }

    fn rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let rect = Rect::from_min_size(self.p(x, y), Vec2::new(w, h) * self.k);
        self.painter.rect_stroke(rect, egui::CornerRadius::same((r * self.k).round() as u8), self.stroke, egui::StrokeKind::Middle);
    }

    /// Rounded-corner open outline: corners at the given points, radius r.
    fn rounded(&self, pts: &[(f32, f32)], r: f32) {
        let mut out: Vec<(f32, f32)> = vec![pts[0]];
        for w in pts.windows(3) {
            let (a, b, c) = (w[0], w[1], w[2]);
            let d1 = norm((b.0 - a.0, b.1 - a.1));
            let d2 = norm((c.0 - b.0, c.1 - b.1));
            let s = (b.0 - d1.0 * r, b.1 - d1.1 * r);
            let e = (b.0 + d2.0 * r, b.1 + d2.1 * r);
            for i in 0..=6 {
                let t = i as f32 / 6.0;
                // Quadratic curve through the corner.
                let x = (1.0 - t).powi(2) * s.0 + 2.0 * (1.0 - t) * t * b.0 + t * t * e.0;
                let y = (1.0 - t).powi(2) * s.1 + 2.0 * (1.0 - t) * t * b.1 + t * t * e.1;
                out.push((x, y));
            }
        }
        out.push(*pts.last().unwrap());
        self.poly(&out);
    }
}

fn norm(v: (f32, f32)) -> (f32, f32) {
    let l = (v.0 * v.0 + v.1 * v.1).sqrt().max(1e-6);
    (v.0 / l, v.1 / l)
}

/// Paint `icon` centred in `rect` with the standard stroke.
pub fn paint(painter: &Painter, icon: Icon, rect: Rect, color: Color32) {
    paint_width(painter, icon, rect, color, 1.6);
}

/// Paint with a custom stroke width (in 24-grid units).
pub fn paint_width(painter: &Painter, icon: Icon, rect: Rect, color: Color32, width: f32) {
    let side = rect.width().min(rect.height());
    let k = side / 24.0;
    let origin = rect.center() - Vec2::splat(side / 2.0);
    let pen = Pen { painter, origin, k, stroke: Stroke::new((width * k).max(1.0), color) };
    draw(&pen, icon);
}

fn draw(g: &Pen, icon: Icon) {
    use Icon::*;
    match icon {
        Tv => {
            g.rrect(3.0, 7.0, 18.0, 12.0, 2.5);
            g.poly(&[(8.0, 3.0), (12.0, 7.0), (16.0, 3.0)]);
            g.poly(&[(9.0, 21.5), (15.0, 21.5)]);
        }
        Monitor => {
            g.rrect(2.5, 3.5, 19.0, 13.5, 2.5);
            g.poly(&[(8.0, 21.0), (16.0, 21.0)]);
            g.poly(&[(12.0, 17.0), (12.0, 21.0)]);
        }
        Laptop => {
            g.rrect(4.0, 5.0, 16.0, 11.0, 2.0);
            g.poly(&[(2.0, 19.5), (22.0, 19.5)]);
        }
        Phone => {
            g.rrect(6.5, 2.5, 11.0, 19.0, 2.5);
            g.poly(&[(11.0, 18.0), (13.0, 18.0)]);
        }
        Screen => {
            g.rounded(&[(3.0, 8.0), (3.0, 4.0), (7.0, 4.0)], 1.5);
            g.rounded(&[(17.0, 4.0), (21.0, 4.0), (21.0, 8.0)], 1.5);
            g.rounded(&[(21.0, 16.0), (21.0, 20.0), (17.0, 20.0)], 1.5);
            g.rounded(&[(7.0, 20.0), (3.0, 20.0), (3.0, 16.0)], 1.5);
            g.rrect(8.0, 9.0, 8.0, 6.0, 1.5);
        }
        Window => {
            g.rrect(3.0, 4.0, 18.0, 16.0, 2.5);
            g.poly(&[(3.0, 9.0), (21.0, 9.0)]);
            g.dot(6.0, 6.5, 0.8);
            g.dot(8.5, 6.5, 0.8);
        }
        Cast => {
            g.rounded(&[(2.5, 9.0), (2.5, 4.0), (21.5, 4.0), (21.5, 20.0), (14.0, 20.0)], 2.5);
            g.arc(2.5, 20.0, 8.0, -FRAC_PI_2, 0.0);
            g.arc(2.5, 20.0, 4.0, -FRAC_PI_2, 0.0);
            g.dot(3.0, 19.5, 1.0);
        }
        Receive => {
            g.rrect(2.5, 3.5, 19.0, 13.5, 2.5);
            g.poly(&[(8.0, 21.0), (16.0, 21.0)]);
            g.poly(&[(12.0, 6.5), (12.0, 13.0)]);
            g.poly(&[(9.0, 10.0), (12.0, 13.0), (15.0, 10.0)]);
        }
        AirPlay => {
            g.rounded(&[(6.0, 17.0), (2.5, 17.0), (2.5, 3.5), (21.5, 3.5), (21.5, 17.0), (18.0, 17.0)], 2.5);
            g.closed(&[(12.0, 15.0), (16.5, 21.0), (7.5, 21.0)]);
        }
        Gear => {
            g.circle(12.0, 12.0, 3.0);
            g.circle(12.0, 12.0, 6.5);
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                g.poly(&[(12.0 + 7.8 * a.cos(), 12.0 + 7.8 * a.sin()), (12.0 + 9.8 * a.cos(), 12.0 + 9.8 * a.sin())]);
            }
        }
        Refresh => {
            g.arc(12.0, 12.0, 8.5, -PI * 0.28, PI * 1.62);
            g.poly(&[(20.5, 3.5), (20.5, 8.0), (16.0, 8.0)]);
        }
        Search => {
            g.circle(11.0, 11.0, 7.0);
            g.poly(&[(16.0, 16.0), (21.0, 21.0)]);
        }
        Lock => {
            g.rrect(4.5, 11.0, 15.0, 10.0, 2.5);
            let mut pts = vec![(8.0, 11.0)];
            pts.extend(g.arc_pts(12.0, 7.0, 4.0, PI, 2.0 * PI));
            pts.push((16.0, 11.0));
            g.poly(&pts);
            g.poly(&[(12.0, 15.0), (12.0, 17.0)]);
        }
        Shield => {
            let mut pts = vec![(12.0, 2.5), (20.0, 5.5), (20.0, 11.0)];
            for i in 1..=8 {
                let t = i as f32 / 8.0;
                pts.push(((1.0 - t).powi(2) * 20.0 + 2.0 * (1.0 - t) * t * 20.0 + t * t * 12.0, (1.0 - t).powi(2) * 11.0 + 2.0 * (1.0 - t) * t * 18.0 + t * t * 21.5));
            }
            for i in 1..=8 {
                let t = i as f32 / 8.0;
                pts.push(((1.0 - t).powi(2) * 12.0 + 2.0 * (1.0 - t) * t * 4.0 + t * t * 4.0, (1.0 - t).powi(2) * 21.5 + 2.0 * (1.0 - t) * t * 18.0 + t * t * 11.0));
            }
            pts.push((4.0, 5.5));
            g.closed(&pts);
            g.poly(&[(9.0, 12.0), (11.0, 14.0), (15.0, 10.0)]);
        }
        Wifi => {
            for r in [4.5, 9.0, 13.5] {
                g.arc(12.0, 19.5, r, -PI * 0.75, -PI * 0.25);
            }
            g.dot(12.0, 19.5, 1.2);
        }
        Globe => {
            g.circle(12.0, 12.0, 9.0);
            g.poly(&[(3.0, 12.0), (21.0, 12.0)]);
            let pts: Vec<(f32, f32)> = (0..=40).map(|i| i as f32 / 40.0 * 2.0 * PI).map(|a| (12.0 + 4.0 * a.cos(), 12.0 + 9.0 * a.sin())).collect();
            g.closed(&pts);
        }
        Volume => {
            g.closed(&[(3.5, 9.0), (7.5, 9.0), (12.5, 5.0), (12.5, 19.0), (7.5, 15.0), (3.5, 15.0)]);
            g.arc(13.0, 12.0, 3.5, -PI / 4.0, PI / 4.0);
            g.arc(13.0, 12.0, 7.0, -PI / 4.0, PI / 4.0);
        }
        Mute => {
            g.closed(&[(3.5, 9.0), (7.5, 9.0), (12.5, 5.0), (12.5, 19.0), (7.5, 15.0), (3.5, 15.0)]);
            g.poly(&[(16.0, 9.5), (21.0, 14.5)]);
            g.poly(&[(21.0, 9.5), (16.0, 14.5)]);
        }
        Fullscreen => {
            g.rounded(&[(3.0, 8.0), (3.0, 3.0), (8.0, 3.0)], 1.5);
            g.rounded(&[(16.0, 3.0), (21.0, 3.0), (21.0, 8.0)], 1.5);
            g.rounded(&[(21.0, 16.0), (21.0, 21.0), (16.0, 21.0)], 1.5);
            g.rounded(&[(8.0, 21.0), (3.0, 21.0), (3.0, 16.0)], 1.5);
        }
        Stop => g.rrect(5.0, 5.0, 14.0, 14.0, 3.0),
        Timer => {
            g.circle(12.0, 13.5, 8.0);
            g.poly(&[(12.0, 13.5), (12.0, 9.5)]);
            g.poly(&[(10.0, 2.5), (14.0, 2.5)]);
            g.poly(&[(12.0, 2.5), (12.0, 5.5)]);
        }
        Download => {
            g.poly(&[(12.0, 3.0), (12.0, 15.0)]);
            g.poly(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)]);
            g.poly(&[(5.0, 20.5), (19.0, 20.5)]);
        }
        CheckCircle => {
            g.circle(12.0, 12.0, 9.0);
            g.poly(&[(8.0, 12.0), (11.0, 15.0), (16.0, 9.5)]);
        }
        Warn => {
            g.closed(&[(12.0, 3.0), (22.0, 20.5), (2.0, 20.5)]);
            g.poly(&[(12.0, 9.5), (12.0, 14.0)]);
            g.dot(12.0, 17.2, 1.0);
        }
        XCircle => {
            g.circle(12.0, 12.0, 9.0);
            g.poly(&[(9.0, 9.0), (15.0, 15.0)]);
            g.poly(&[(15.0, 9.0), (9.0, 15.0)]);
        }
        Check => g.poly(&[(5.0, 12.5), (10.0, 17.0), (19.0, 7.5)]),
        ChevronDown => g.poly(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
        Minimize => g.poly(&[(5.0, 12.0), (19.0, 12.0)]),
        Maximize => g.rrect(5.5, 5.5, 13.0, 13.0, 2.0),
        Restore => {
            g.rrect(4.5, 8.0, 11.5, 11.5, 2.0);
            g.rounded(&[(8.0, 5.0), (19.5, 5.0), (19.5, 16.0)], 2.0);
        }
        Close => {
            g.poly(&[(6.0, 6.0), (18.0, 18.0)]);
            g.poly(&[(18.0, 6.0), (6.0, 18.0)]);
        }
    }
}
