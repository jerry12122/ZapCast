//! The browser pages, built into the program.
pub const WATCH_HTML: &str = include_str!("../web/watch.html");
pub const SEND_HTML: &str = include_str!("../web/send.html");
pub const GUIDE_HTML: &str = include_str!("../web/guide.html");

/// Escape text for HTML element content and attribute values.
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// Fill `{{key}}` placeholders; values are escaped.
pub fn render(tpl: &str, vars: &[(&str, &str)]) -> String {
    let mut out = tpl.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), &escape(v));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_escapes() {
        assert_eq!(render("<b>{{name}}</b>", &[("name", "<Tom & \"Ann\">")]), "<b>&lt;Tom &amp; &quot;Ann&quot;&gt;</b>");
    }

    #[test]
    fn pages_have_placeholders() {
        assert!(WATCH_HTML.contains("{{name}}"));
        assert!(SEND_HTML.contains("{{name}}"));
        assert!(GUIDE_HTML.contains("{{https}}"));
    }

    #[test]
    fn watch_page_does_not_reset_the_video_on_every_track() {
        assert!(WATCH_HTML.contains("if (v.srcObject !== stream) v.srcObject = stream;"));
        assert!(!WATCH_HTML.contains("connectionState === \"failed\" || pc.connectionState === \"disconnected\""));
        assert!(WATCH_HTML.contains("pc.connectionState === \"disconnected\""));
    }

    #[test]
    fn send_page_prefers_baseline_h264_without_b_frames() {
        assert!(SEND_HTML.contains("42e01f"));
        assert!(SEND_HTML.contains("42001f"));
        assert!(SEND_HTML.contains("packetization-mode=1"));
    }

    #[test]
    fn screen_capture_is_capped_but_not_locked_to_an_early_size() {
        assert!(SEND_HTML.contains("frameRate: { ideal: 30, max: 30 }"));
        assert!(SEND_HTML.contains("width: { max: SCREEN.side }"));
        assert!(!SEND_HTML.contains("applyConstraints"));
        // The answer must not hold the browser to a 720p H.264 level.
        assert!(SEND_HTML.contains("allowFullSize(await r.text())"));
        // Camera keeps its own quality presets; the screen cap must not replace them.
        assert!(SEND_HTML.contains("q720: { width: 1280, height: 720, fps: 30, kbps: 3000 }"));
    }
}
