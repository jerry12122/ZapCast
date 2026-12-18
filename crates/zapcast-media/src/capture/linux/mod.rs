//! Linux: Wayland sessions go through the xdg-desktop-portal ScreenCast dialog and
//! PipeWire; X11 sessions read the screen directly. `ZAPCAST_CAPTURE=portal|x11`
//! overrides the choice (for testing and odd setups).
use super::*;

mod pipewire_video;
mod portal;
mod x11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Session {
    Wayland,
    X11,
    None,
}

fn session_kind(capture: Option<&str>, session_type: Option<&str>, wayland: bool, x11: bool) -> Session {
    match capture {
        Some("portal") => return Session::Wayland,
        Some("x11") => return Session::X11,
        _ => {}
    }
    // XWayland also sets DISPLAY, but X11 capture there only sees XWayland windows.
    if session_type == Some("wayland") || wayland {
        Session::Wayland
    } else if session_type == Some("x11") || x11 {
        Session::X11
    } else {
        Session::None
    }
}

pub fn backend() -> &'static dyn CaptureBackend {
    let env = |k| std::env::var(k).ok();
    match session_kind(env("ZAPCAST_CAPTURE").as_deref(), env("XDG_SESSION_TYPE").as_deref(), env("WAYLAND_DISPLAY").is_some(), env("DISPLAY").is_some()) {
        Session::Wayland => &portal::Portal,
        Session::X11 => &x11::X11,
        Session::None => &Unsupported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_portal_on_wayland_even_with_xwayland() {
        assert_eq!(session_kind(None, Some("wayland"), true, true), Session::Wayland);
        assert_eq!(session_kind(None, None, true, true), Session::Wayland);
        assert_eq!(session_kind(None, Some("x11"), false, true), Session::X11);
        assert_eq!(session_kind(None, None, false, true), Session::X11);
        assert_eq!(session_kind(None, Some("tty"), false, false), Session::None);
        assert_eq!(session_kind(Some("x11"), Some("wayland"), true, true), Session::X11);
        assert_eq!(session_kind(Some("portal"), None, false, true), Session::Wayland);
    }
}
