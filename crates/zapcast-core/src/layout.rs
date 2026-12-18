//! Letterboxing (§12.4): keep the source aspect ratio, never crop, center it.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn letterbox(src_w: u32, src_h: u32, dst_w: f32, dst_h: f32) -> Rect {
    if src_w == 0 || src_h == 0 || dst_w <= 0.0 || dst_h <= 0.0 {
        return Rect { x: 0.0, y: 0.0, w: dst_w.max(0.0), h: dst_h.max(0.0) };
    }
    let scale = (dst_w / src_w as f32).min(dst_h / src_h as f32);
    let w = src_w as f32 * scale;
    let h = src_h as f32 * scale;
    Rect { x: (dst_w - w) / 2.0, y: (dst_h - h) / 2.0, w, h }
}

/// Resolution after the ABR asks for a cut: 3/4 per step, even numbers, at least 640 px wide.
pub fn reduced_size(w: u32, h: u32) -> (u32, u32) {
    let nw = ((w * 3 / 4).max(640.min(w))) & !1;
    let nh = ((h as u64 * nw as u64 / w.max(1) as u64) as u32) & !1;
    (nw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pillarbox_portrait_source() {
        let r = letterbox(1080, 1920, 1920.0, 1080.0);
        assert!((r.h - 1080.0).abs() < 0.01);
        assert!((r.w - 607.5).abs() < 0.01);
        assert!((r.x - 656.25).abs() < 0.01);
        assert_eq!(r.y, 0.0);
    }

    #[test]
    fn letterbox_wide_source() {
        let r = letterbox(2560, 1080, 1920.0, 1080.0);
        assert_eq!(r.w, 1920.0);
        assert!(r.y > 0.0);
    }

    #[test]
    fn reduce_keeps_aspect_and_even() {
        assert_eq!(reduced_size(1920, 1080), (1440, 810));
        let (w, h) = reduced_size(3840, 2160);
        assert_eq!((w % 2, h % 2), (0, 0));
    }
}
