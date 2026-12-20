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
/// A zero delay means "repaint as soon as the new picture is uploaded".
/// Idle standby must not busy-loop: on Windows, uncapped glow redraws of the
/// undecorated OpenGL window make the entire UI flicker.
pub fn viewer_repaint_delay(new_picture: bool, live_or_starting: bool) -> Duration {
    if new_picture {
        Duration::ZERO
    } else if live_or_starting {
        Duration::from_millis(16)
    } else {
        Duration::from_millis(100)
    }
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
        assert_eq!(viewer_repaint_delay(true, true), Duration::ZERO);
        // Thirty idle frames must stay on the slow poll, not collapse to zero.
        let delays: Vec<_> = (0..30).map(|_| viewer_repaint_delay(false, false)).collect();
        assert!(delays.iter().all(|d| *d == Duration::from_millis(100)));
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
