//! Background jobs for Windows extend-mode: detect the Virtual Display Driver,
//! create a virtual monitor, and clean it up. The UI thread only polls results.

use crate::settings::config_dir;
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::path::PathBuf;
use std::thread;
use zapcast_core::vdd::{DisplayMode, SESSION_MARKER_NAME};
use zapcast_media::capture::SourceKind;
use zapcast_media::vdd::{self, DriverStatus, VirtualDisplayGuard};

pub fn marker_path() -> PathBuf {
    config_dir().join(SESSION_MARKER_NAME)
}

pub enum Job {
    Detect,
    Recover,
    Create { mode: DisplayMode },
}

pub enum JobResult {
    Detect(DriverStatus),
    Created(Result<CreatedDisplay, String>),
}

pub struct CreatedDisplay {
    pub guard: VirtualDisplayGuard,
    pub source: SourceKind,
    pub label: String,
    pub refresh_hz: u32,
}

pub struct ExtendRuntime {
    tx: Sender<Job>,
    rx: Receiver<JobResult>,
}

impl ExtendRuntime {
    pub fn start() -> Self {
        let (tx, jobs) = unbounded();
        let (done, rx) = unbounded();
        thread::Builder::new()
            .name("vdd-runtime".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    match job {
                        Job::Detect => {
                            let _ = done.send(JobResult::Detect(vdd::detect()));
                        }
                        Job::Recover => {
                            vdd::recover_leftover(&marker_path());
                            let _ = done.send(JobResult::Detect(vdd::detect()));
                        }
                        Job::Create { mode } => {
                            let result = vdd::create_extended_display(mode, &marker_path()).map(|guard| {
                                let index = guard.monitor_index;
                                let refresh_hz = guard.refresh_hz;
                                CreatedDisplay {
                                    source: SourceKind::Monitor { index },
                                    label: format!("延伸螢幕（{}x{} {}Hz）", mode.width, mode.height, mode.refresh_hz),
                                    refresh_hz,
                                    guard,
                                }
                            }).map_err(|e| e.to_string());
                            let _ = done.send(JobResult::Created(result));
                        }
                    }
                }
            })
            .expect("spawn vdd runtime");
        Self { tx, rx }
    }

    pub fn detect(&self) {
        let _ = self.tx.send(Job::Detect);
    }

    pub fn recover(&self) {
        let _ = self.tx.send(Job::Recover);
    }

    pub fn create(&self, mode: DisplayMode) {
        let _ = self.tx.send(Job::Create { mode });
    }

    pub fn poll(&self) -> Vec<JobResult> {
        self.rx.try_iter().collect()
    }
}

/// Receiver size advertised over mDNS, or 1080p60 when the viewer is old / manual IP.
pub fn receiver_mode(display_txt: Option<&str>) -> DisplayMode {
    display_txt.and_then(zapcast_core::vdd::parse_disp_txt).unwrap_or(DisplayMode::FALLBACK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zapcast_core::vdd::cursor_for_cast;

    #[test]
    fn receiver_mode_falls_back_when_txt_missing() {
        assert_eq!(receiver_mode(None), DisplayMode::FALLBACK);
        assert_eq!(receiver_mode(Some("2560x1440@120")).width, 2560);
    }

    #[test]
    fn extend_cast_forces_cursor_on() {
        assert!(cursor_for_cast(false, true));
        assert!(!cursor_for_cast(false, false));
    }
}
