//! Presentation decisions for the desktop window.
//!
//! The Windows build draws with eframe's glow/OpenGL backend. These helpers keep
//! the UI from spinning the swap chain, from sending the same viewport command
//! every frame, and from rebuilding the video texture when the picture size did
//! not change.

use std::time::Duration;

/// How the egui video texture should be updated for a newly decoded picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureAction {
    /// Same size: upload pixels into the existing texture.
    Update,
    /// First picture, or the size changed: allocate a new texture.
    Rebuild,
}

/// Choose whether a decoded picture can reuse the current texture.
pub fn texture_action(existing: Option<[usize; 2]>, incoming: [usize; 2]) -> TextureAction {
    match existing {
        Some(size) if size == incoming => TextureAction::Update,
        _ => TextureAction::Rebuild,
    }
}

/// `ViewportCommand::Fullscreen` is only needed when the desired state changes.
/// Sending the same value again makes Windows DWM recompose the whole window.
pub fn fullscreen_command(current: bool, want: bool) -> Option<bool> {
    (current != want).then_some(want)
}

/// Ignore OS key-repeat. egui's `key_pressed` counts repeats, so holding F11
/// would otherwise toggle fullscreen on every repeat and flash the whole window.
pub fn fresh_key_press(pressed: bool, repeat: bool) -> bool {
    pressed && !repeat
}

/// How long the viewer UI should wait before the next frame.
///
/// Live video is paced to about 60 Hz. A zero delay used to chain
/// `request_repaint()` whenever a new picture was already waiting. Camera casts
/// leave gaps, so the chain breaks. Screen casts keep a new picture ready on
/// every frame, and that chain redraws the Windows glow window without a cap —
/// the same whole-UI flicker idle standby had before the redraw was paced.
/// The picture uploaded in this frame is already on screen; the next one waits
/// for the paced frame.
pub fn viewer_repaint_delay(_new_picture: bool, live_or_starting: bool) -> Duration {
    if live_or_starting {
        Duration::from_millis(16)
    } else {
        Duration::from_millis(100)
    }
}

/// Longest side kept for the desktop texture. Up to 4K the picture is uploaded as it
/// is: shrinking it here blurs text and takes longer than the bigger upload (24 ms
/// against 3 ms for 1440p), which held a 1440p cast well under 60 fps.
pub const MAX_PRESENT_SIDE: u32 = 3840;

/// A picture prepared for the egui texture. `data` is `None` when the source
/// buffer can be uploaded unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRgba {
    pub width: u32,
    pub height: u32,
    pub data: Option<Vec<u8>>,
}

/// Crop to even dimensions and, if needed, shrink so the long side is at most
/// [`MAX_PRESENT_SIDE`]. Screen capture can deliver an odd size or a tall phone
/// frame; camera presets are already even and capped. Returns `None` when the
/// buffer does not match `width * height * 4` or the picture is smaller than 2×2.
pub fn prepare_rgba(width: u32, height: u32, data: &[u8]) -> Option<PreparedRgba> {
    if width < 2 || height < 2 {
        return None;
    }
    let src_w = width as usize;
    let src_h = height as usize;
    if data.len() != src_w.checked_mul(src_h)?.checked_mul(4)? {
        return None;
    }
    let even_w = width & !1;
    let even_h = height & !1;
    let long = even_w.max(even_h);
    let (out_w, out_h) = if long > MAX_PRESENT_SIDE {
        let scale = MAX_PRESENT_SIDE as f32 / long as f32;
        let w = ((even_w as f32 * scale).round() as u32).max(2) & !1;
        let h = ((even_h as f32 * scale).round() as u32).max(2) & !1;
        (w.max(2), h.max(2))
    } else {
        (even_w, even_h)
    };
    if out_w == width && out_h == height {
        return Some(PreparedRgba { width, height, data: None });
    }
    let cropped = crop_rgba(data, src_w, even_w as usize, even_h as usize);
    let pixels = if out_w == even_w && out_h == even_h {
        cropped
    } else {
        scale_rgba(&cropped, even_w as usize, even_h as usize, out_w as usize, out_h as usize)
    };
    Some(PreparedRgba { width: out_w, height: out_h, data: Some(pixels) })
}

fn crop_rgba(data: &[u8], src_w: usize, out_w: usize, out_h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_w * out_h * 4);
    for y in 0..out_h {
        let start = y * src_w * 4;
        out.extend_from_slice(&data[start..start + out_w * 4]);
    }
    out
}

fn scale_rgba(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    let mut out = vec![0u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        let y0 = y * src_h / dst_h;
        let y1 = ((y + 1) * src_h / dst_h).max(y0 + 1).min(src_h);
        for x in 0..dst_w {
            let x0 = x * src_w / dst_w;
            let x1 = ((x + 1) * src_w / dst_w).max(x0 + 1).min(src_w);
            let mut sum = [0u32; 4];
            let mut n = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * src_w + sx) * 4;
                    sum[0] += src[i] as u32;
                    sum[1] += src[i + 1] as u32;
                    sum[2] += src[i + 2] as u32;
                    sum[3] += src[i + 3] as u32;
                    n += 1;
                }
            }
            let o = (y * dst_w + x) * 4;
            out[o] = (sum[0] / n) as u8;
            out[o + 1] = (sum[1] / n) as u8;
            out[o + 2] = (sum[2] / n) as u8;
            out[o + 3] = (sum[3] / n) as u8;
        }
    }
    out
}

/// Texture updates stay in place while a screen cast keeps delivering the same size.
pub fn screen_cast_texture_rebuilds(sizes: &[[usize; 2]]) -> usize {
    let mut current = None;
    let mut rebuilds = 0;
    for size in sizes {
        if texture_action(current, *size) == TextureAction::Rebuild {
            rebuilds += 1;
            current = Some(*size);
        }
    }
    rebuilds
}

/// Keep the newest picture that does not move backward in presentation time.
///
/// Browser decode can hand back more than one picture. Showing an older one
/// after a newer one looks like a flash of the whole cast view.
pub fn newest_in_order<T>(pictures: impl IntoIterator<Item = T>, pts: impl Fn(&T) -> u64, last_pts: &mut Option<u64>) -> Option<T> {
    let mut chosen = None;
    for picture in pictures {
        let t = pts(&picture);
        if last_pts.is_none_or(|prev| t >= prev) {
            *last_pts = Some(t);
            chosen = Some(picture);
        }
    }
    chosen
}

/// After we ask the OS to change fullscreen, the viewport flag can lag.
/// Follow the OS only once that request has had time to land, and only when
/// the two sides still disagree. Never re-send the command every frame.
pub fn follow_os_fullscreen(app_fullscreen: bool, viewport_fullscreen: Option<bool>, request_age: Option<Duration>) -> Option<bool> {
    let viewport = viewport_fullscreen?;
    if request_age.is_some_and(|age| age < Duration::from_millis(500)) {
        return None;
    }
    (viewport != app_fullscreen).then_some(viewport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_size_updates_texture_in_place() {
        assert_eq!(texture_action(Some([1280, 720]), [1280, 720]), TextureAction::Update);
        assert_eq!(texture_action(Some([1280, 720]), [720, 1280]), TextureAction::Rebuild);
        assert_eq!(texture_action(None, [640, 360]), TextureAction::Rebuild);
    }

    #[test]
    fn repeated_fullscreen_requests_do_not_resend() {
        let mut on = false;
        let mut sent = Vec::new();
        for _ in 0..8 {
            if let Some(cmd) = fullscreen_command(on, true) {
                sent.push(cmd);
                on = cmd;
            }
        }
        assert_eq!(sent, vec![true]);
        for _ in 0..8 {
            if let Some(cmd) = fullscreen_command(on, true) {
                sent.push(cmd);
            }
        }
        assert_eq!(sent, vec![true]);
        assert_eq!(fullscreen_command(true, false), Some(false));
    }

    #[test]
    fn fullscreen_does_not_oscillate_when_request_is_stable() {
        let mut on = false;
        let mut history = Vec::new();
        // One user toggle, then many frames that keep asking for the same state.
        if let Some(cmd) = fullscreen_command(on, true) {
            on = cmd;
        }
        history.push(on);
        for _ in 0..12 {
            if let Some(cmd) = fullscreen_command(on, on) {
                on = cmd;
            }
            history.push(on);
        }
        assert!(history.iter().all(|&v| v));
    }

    #[test]
    fn key_repeat_is_not_a_fresh_press() {
        assert!(fresh_key_press(true, false));
        assert!(!fresh_key_press(true, true));
        assert!(!fresh_key_press(false, false));
    }

    #[test]
    fn idle_viewer_does_not_busy_repaint() {
        assert_eq!(viewer_repaint_delay(false, false), Duration::from_millis(100));
        assert_eq!(viewer_repaint_delay(false, true), Duration::from_millis(16));
        assert_eq!(viewer_repaint_delay(true, true), Duration::from_millis(16));
        // Thirty idle frames must stay on the slow poll, not collapse to zero.
        let delays: Vec<_> = (0..30).map(|_| viewer_repaint_delay(false, false)).collect();
        assert!(delays.iter().all(|d| *d == Duration::from_millis(100)));
    }

    #[test]
    fn screen_cast_burst_does_not_chain_zero_delay_repaints() {
        // A screen cast can hand the UI a new picture on every frame. Sixty of
        // those must stay on the 16 ms pace, not collapse to an immediate redraw.
        let delays: Vec<_> = (0..60).map(|_| viewer_repaint_delay(true, true)).collect();
        assert!(delays.iter().all(|d| *d == Duration::from_millis(16)));
        assert!(delays.iter().all(|d| !d.is_zero()));
    }

    #[test]
    fn stable_screen_cast_size_does_not_rebuild_the_texture() {
        let raw = vec![7u8; 1920 * 1082 * 4];
        let mut sizes = Vec::new();
        for _ in 0..90 {
            let prepared = prepare_rgba(1920, 1082, &raw).unwrap();
            assert_eq!((prepared.width, prepared.height), (1920, 1082));
            assert!(prepared.data.is_none());
            sizes.push([prepared.width as usize, prepared.height as usize]);
        }
        assert_eq!(screen_cast_texture_rebuilds(&sizes), 1);
    }

    #[test]
    fn odd_or_oversized_screen_frames_become_a_stable_even_picture() {
        let raw = vec![3u8; 1081 * 4001 * 4];
        let first = prepare_rgba(1081, 4001, &raw).unwrap();
        assert_eq!(first.width % 2, 0);
        assert_eq!(first.height % 2, 0);
        assert!(first.width.max(first.height) <= MAX_PRESENT_SIDE);
        let again = prepare_rgba(1081, 4001, &raw).unwrap();
        assert_eq!((first.width, first.height), (again.width, again.height));
        let sizes = vec![[first.width as usize, first.height as usize]; 30];
        assert_eq!(screen_cast_texture_rebuilds(&sizes), 1);
    }

    #[test]
    fn older_picture_is_not_shown_after_a_newer_one() {
        let mut last = None;
        let shown = newest_in_order([(20, "new"), (10, "old")], |p| p.0, &mut last);
        assert_eq!(shown, Some((20, "new")));
        assert_eq!(last, Some(20));
        let skipped = newest_in_order([(15, "late")], |p| p.0, &mut last);
        assert_eq!(skipped, None);
        assert_eq!(last, Some(20));
    }

    #[test]
    fn viewport_sync_waits_for_the_os_and_does_not_fight() {
        assert_eq!(follow_os_fullscreen(true, Some(false), Some(Duration::from_millis(50))), None);
        assert_eq!(follow_os_fullscreen(true, Some(false), Some(Duration::from_millis(600))), Some(false));
        assert_eq!(follow_os_fullscreen(true, Some(true), Some(Duration::from_millis(600))), None);
        assert_eq!(follow_os_fullscreen(false, None, None), None);
    }
}
