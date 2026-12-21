//! One-click diagnostic bundle: logs, environment, NICs, encoders, sanitized settings.
use crate::logs::{self, LOG_NAME, PREV_LOG_NAME};
use crate::settings::{config_dir, Settings};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

const REDACTED: &str = "[redacted]";

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    app_version: String,
    os: String,
    arch: String,
    family: String,
    nics: Vec<NicReport>,
    selected_nics: Vec<String>,
    available_encoders: Vec<String>,
    selected_encoder: Option<String>,
    skipped_encoders: Vec<(String, String)>,
    settings: serde_json::Value,
    miracast: zapcast_miracast::Probe,
}

#[derive(Debug, Serialize)]
struct NicReport {
    name: String,
    ip: String,
    loopback: bool,
    class: String,
    advertisable: bool,
}

/// Settings with PINs, trust-store keys and anything that looks like a token removed.
pub fn sanitized_settings(settings: &Settings) -> serde_json::Value {
    let mut v = serde_json::to_value(settings).unwrap_or(serde_json::Value::Null);
    redact_value(&mut v);
    v
}

fn redact_value(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                if is_secret_key(&k) {
                    map.insert(k, serde_json::Value::String(REDACTED.into()));
                } else if let Some(child) = map.get_mut(&k) {
                    redact_value(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_value(item);
            }
        }
        _ => {}
    }
}

fn is_secret_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    k.contains("pin")
        || k.contains("key")
        || k.contains("secret")
        || k.contains("token")
        || k.contains("password")
        || k.contains("auth")
        || k == "proof"
        || k == "mac"
        || k == "code"
        || k.ends_with("_code")
}

/// Strip secrets that may have been written into a log line.
pub fn redact_log_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        out.push_str(&redact_line(line));
        out.push('\n');
    }
    out
}

fn redact_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if lower.contains("fixed_pin")
        || lower.contains("key_hex")
        || lower.contains("\"pin\"")
        || lower.contains("auth_nonce")
        || lower.contains("pair_nonce")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("\"code\"")
        || lower.contains("code:")
        || lower.contains("web code")
        || lower.contains("pairing code")
    {
        // Keep the key, drop the value.
        if let Some((k, _)) = line.split_once(':') {
            return format!("{k}: {REDACTED}");
        }
        return REDACTED.into();
    }
    redact_link_token(line)
}

/// Web receive links carry the access token as `?k=` / `&k=`.
fn redact_link_token(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &line[i..];
        let marker = if rest.starts_with("?k=") {
            Some(3)
        } else if rest.starts_with("&k=") {
            Some(3)
        } else {
            None
        };
        if let Some(n) = marker {
            out.push_str(&rest[..n]);
            out.push_str(REDACTED);
            i += n;
            while i < bytes.len() {
                let c = bytes[i];
                if c == b'&' || c == b' ' || c == b'"' || c == b'\'' || c == b')' || c == b']' {
                    break;
                }
                i += 1;
            }
            continue;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn nic_class_name(c: zapcast_core::nic::IfaceClass) -> &'static str {
    use zapcast_core::nic::IfaceClass::*;
    match c {
        Wired => "wired",
        Wifi => "wifi",
        Other => "other",
        Virtual => "virtual",
    }
}

fn probe_encoder() -> (Option<String>, Vec<(String, String)>) {
    let cfg = zapcast_media::encoder::EncoderConfig {
        src_width: 320,
        src_height: 240,
        width: 320,
        height: 240,
        fps: 30,
        bitrate_kbps: 1000,
    };
    match zapcast_media::encoder::VideoEncoder::open_probe(cfg, true, true) {
        Ok(enc) => {
            log::info!(
                "diagnostics: encoder probe selected {} ({})",
                enc.candidate.ffmpeg_name,
                enc.gpu_status
            );
            (Some(enc.candidate.ffmpeg_name.to_string()), enc.skipped)
        }
        Err(_) => (None, Vec::new()),
    }
}

/// `allow_probe` must be false while a cast or browser share already holds an
/// encoder: consumer GPUs often allow only one NVENC session.
pub(crate) fn build_report(
    settings: &Settings,
    current_encoder: Option<&str>,
    allow_probe: bool,
) -> Report {
    let nics = zapcast_net::interfaces()
        .into_iter()
        .map(|i| {
            let class = zapcast_core::nic::classify(&i);
            NicReport {
                name: i.name.clone(),
                ip: i.ip.to_string(),
                loopback: i.is_loopback,
                class: nic_class_name(class).into(),
                advertisable: zapcast_core::nic::advertisable(&i),
            }
        })
        .collect();
    let selected_nics = zapcast_net::selected_interfaces(&settings.nic)
        .into_iter()
        .map(|i| format!("{} ({})", i.name, i.ip))
        .collect();
    let available_encoders = zapcast_media::encoder::available_encoders()
        .into_iter()
        .map(str::to_string)
        .collect();
    let (selected_encoder, skipped_encoders) = if allow_probe {
        probe_encoder()
    } else {
        (current_encoder.map(str::to_string), Vec::new())
    };
    Report {
        app_version: env!("CARGO_PKG_VERSION").into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        family: std::env::consts::FAMILY.into(),
        nics,
        selected_nics,
        available_encoders,
        selected_encoder,
        skipped_encoders,
        settings: sanitized_settings(settings),
        miracast: zapcast_miracast::probe(),
    }
}

fn read_redacted(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut buf = String::new();
    f.read_to_string(&mut buf).ok()?;
    Some(redact_log_text(&buf))
}

/// Write `ZapCast-diagnostics-<unix>.zip` into the config directory and return its path.
/// Pass the encoder already open for a cast, and `allow_probe = false`, while casting.
pub fn export_bundle(
    settings: &Settings,
    current_encoder: Option<&str>,
    allow_probe: bool,
) -> anyhow::Result<PathBuf> {
    export_bundle_to(settings, &config_dir(), current_encoder, allow_probe)
}

pub fn export_bundle_to(
    settings: &Settings,
    dir: &Path,
    current_encoder: Option<&str>,
    allow_probe: bool,
) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let zip_path = dir.join(format!("ZapCast-diagnostics-{stamp}.zip"));
    let file = File::create(&zip_path)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let report = build_report(settings, current_encoder, allow_probe);
    zip.start_file("report.json", opts)?;
    zip.write_all(serde_json::to_string_pretty(&report)?.as_bytes())?;

    if let Some(cur) = read_redacted(&logs::log_path(dir)) {
        zip.start_file(LOG_NAME, opts)?;
        zip.write_all(cur.as_bytes())?;
    }
    if let Some(prev) = read_redacted(&logs::prev_log_path(dir)) {
        zip.start_file(PREV_LOG_NAME, opts)?;
        zip.write_all(prev.as_bytes())?;
    }
    zip.finish()?;
    Ok(zip_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zapcast_core::pairing::{PinMode, TrustStore};

    fn settings_with_secrets() -> Settings {
        let mut s = Settings::default();
        s.pin_mode = PinMode::Fixed;
        s.fixed_pin = "2468".into();
        s.trusted_publishers = TrustStore::default();
        s.trusted_publishers.insert("pub-1", "Laptop", &[0x11; 32]);
        s.paired_viewers.insert("view-1", "TV", &[0x22; 32]);
        s
    }

    #[test]
    fn sanitized_settings_never_leak_pin_or_trust_keys() {
        let s = settings_with_secrets();
        let raw = serde_json::to_string(&s).unwrap();
        assert!(raw.contains("2468"));
        assert!(raw.contains(&hex_of(&[0x11; 32])));
        let clean = sanitized_settings(&s);
        let text = serde_json::to_string(&clean).unwrap();
        assert!(!text.contains("2468"), "{text}");
        assert!(!text.contains(&hex_of(&[0x11; 32])), "{text}");
        assert!(!text.contains(&hex_of(&[0x22; 32])), "{text}");
        assert!(text.contains(REDACTED), "{text}");
        // Device name is not a secret and should remain.
        assert!(text.contains(&s.device_name), "{text}");
        // First-run state is not a secret.
        assert!(text.contains("setup_seen"), "{text}");
    }

    #[test]
    fn sanitized_settings_redact_web_code_and_token_keys() {
        assert!(is_secret_key("code"));
        assert!(is_secret_key("token"));
        assert!(is_secret_key("web_code"));
        assert!(!is_secret_key("setup_seen"));
        assert!(!is_secret_key("device_name"));
        let mut v = serde_json::json!({
            "code": "2468",
            "token": "0123456789abcdef",
            "setup_seen": true,
            "device_name": "客廳"
        });
        redact_value(&mut v);
        let text = v.to_string();
        assert!(!text.contains("2468"), "{text}");
        assert!(!text.contains("0123456789abcdef"), "{text}");
        assert!(text.contains("客廳"), "{text}");
        assert!(text.contains("true"), "{text}");
    }

    #[test]
    fn log_redaction_strips_pin_and_keys() {
        let log = "info start\nfixed_pin: 2468\nkey_hex: aabbcc\nplain line\n";
        let clean = redact_log_text(log);
        assert!(!clean.contains("2468"), "{clean}");
        assert!(!clean.contains("aabbcc"), "{clean}");
        assert!(clean.contains("plain line"));
        assert!(clean.contains(REDACTED));
    }

    #[test]
    fn log_redaction_strips_web_code_and_link_token() {
        let log = "web receive ready\ncode: 2468\n\"code\": \"1357\"\nopen http://192.168.1.20:47810/?k=0123456789abcdef\nplain line\n";
        let clean = redact_log_text(log);
        assert!(!clean.contains("2468"), "{clean}");
        assert!(!clean.contains("1357"), "{clean}");
        assert!(!clean.contains("0123456789abcdef"), "{clean}");
        assert!(clean.contains("?k=[redacted]"), "{clean}");
        assert!(clean.contains("plain line"));
    }

    #[test]
    fn report_skips_encoder_probe_when_already_casting() {
        let s = Settings::default();
        let report = build_report(&s, Some("h264_nvenc"), false);
        assert_eq!(report.selected_encoder.as_deref(), Some("h264_nvenc"));
        assert!(report.skipped_encoders.is_empty());
    }

    #[test]
    fn export_zip_contains_report_and_redacts_secrets() {
        let dir = std::env::temp_dir().join(format!(
            "zapcast-diag-{}-{}",
            std::process::id(),
            zapcast_core::now_us()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LOG_NAME), "hello\nfixed_pin: 2468\n").unwrap();
        fs::write(dir.join(PREV_LOG_NAME), "old crash\nkey_hex: deadbeef\n").unwrap();
        let s = settings_with_secrets();
        let zip_path = export_bundle_to(&s, &dir, None, true).unwrap();
        assert!(zip_path.exists());
        let f = File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(f).unwrap();
        let mut report = String::new();
        archive
            .by_name("report.json")
            .unwrap()
            .read_to_string(&mut report)
            .unwrap();
        assert!(report.contains("app_version"));
        assert!(report.contains(std::env::consts::OS));
        assert!(!report.contains("2468"), "{report}");
        assert!(!report.contains(&hex_of(&[0x11; 32])), "{report}");
        let mut cur = String::new();
        archive
            .by_name(LOG_NAME)
            .unwrap()
            .read_to_string(&mut cur)
            .unwrap();
        assert!(cur.contains("hello"));
        assert!(!cur.contains("2468"), "{cur}");
        let mut prev = String::new();
        archive
            .by_name(PREV_LOG_NAME)
            .unwrap()
            .read_to_string(&mut prev)
            .unwrap();
        assert!(prev.contains("old crash"));
        assert!(!prev.contains("deadbeef"), "{prev}");
        let _ = fs::remove_dir_all(&dir);
    }

    fn hex_of(k: &[u8; 32]) -> String {
        k.iter().map(|b| format!("{b:02x}")).collect()
    }
}
