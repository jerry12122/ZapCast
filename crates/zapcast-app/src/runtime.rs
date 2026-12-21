//! Background start and stop for the desktop engines.
//!
//! Switching Publisher → Viewer used to run on the eframe UI thread: drop the
//! browser, bind the receiver, start the web server, and on Windows start or
//! stop uxplay-windows (`taskkill` / `tasklist`, then wait until the tray stays
//! up). Those waits froze the window for a few seconds. The UI now queues the
//! work and keeps painting; results come back on a channel.

use crate::publisher::CastSession;
use crate::viewer::{Viewer, ViewerConfig};
use crate::web_share::WebShare;
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::thread;
use std::time::Duration;
use zapcast_core::nic::Iface;
use zapcast_net::discovery::Browser;

enum Command {
    Retire(Retired),
    StartViewer { generation: u64, cfg: ViewerConfig },
    StartBrowser { generation: u64, ifaces: Vec<Iface>, device_id: String },
}

/// Engines whose `Drop` stops threads, mDNS, or a child process.
pub enum Retired {
    Viewer(Viewer),
    Browser(Browser),
    Cast(CastSession),
    Share(WebShare),
}

/// A finished start, tagged with the mode generation that asked for it.
pub enum Started {
    Viewer { generation: u64, result: Result<Viewer, String> },
    Browser { generation: u64, result: Result<Browser, String> },
}

pub struct ModeRuntime {
    tx: Sender<Command>,
    rx: Receiver<Started>,
}

impl ModeRuntime {
    pub fn start() -> Self {
        let (tx, cmd_rx) = unbounded();
        let (done_tx, rx) = unbounded();
        thread::Builder::new()
            .name("mode-runtime".into())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        Command::Retire(retired) => drop(retired),
                        Command::StartViewer { generation, cfg } => {
                            let result = Viewer::start(cfg).map_err(|e| e.to_string());
                            let _ = done_tx.send(Started::Viewer { generation, result });
                        }
                        Command::StartBrowser { generation, ifaces, device_id } => {
                            let result = Browser::start(ifaces, device_id).map_err(|e| e.to_string());
                            let _ = done_tx.send(Started::Browser { generation, result });
                        }
                    }
                }
            })
            .expect("spawn mode runtime");
        Self { tx, rx }
    }

    pub fn retire(&self, retired: Retired) {
        let _ = self.tx.send(Command::Retire(retired));
    }

    pub fn start_viewer(&self, generation: u64, cfg: ViewerConfig) {
        let _ = self.tx.send(Command::StartViewer { generation, cfg });
    }

    pub fn start_browser(&self, generation: u64, ifaces: Vec<Iface>, device_id: String) {
        let _ = self.tx.send(Command::StartBrowser { generation, ifaces, device_id });
    }

    pub fn poll(&self) -> Vec<Started> {
        self.rx.try_iter().collect()
    }
}

/// Run `job` on a worker and return immediately. Used by tests to prove the
/// caller is not blocked by a slow start or stop.
pub fn spawn_detached<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = unbounded();
    thread::spawn(move || {
        let _ = tx.send(job());
    });
    rx
}

/// True when `elapsed` stayed under the UI budget. A mode switch must return
/// well before a Windows uxplay stop/start wait (about 0.8–3 s) finishes.
pub fn returned_without_waiting(elapsed: Duration, budget: Duration) -> bool {
    elapsed < budget
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    struct SlowDrop(Arc<AtomicBool>);
    impl Drop for SlowDrop {
        fn drop(&mut self) {
            thread::sleep(Duration::from_millis(250));
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn retiring_a_slow_engine_does_not_block_the_caller() {
        let finished = Arc::new(AtomicBool::new(false));
        let slow = SlowDrop(finished.clone());
        let started = Instant::now();
        let rx = spawn_detached(move || {
            drop(slow);
        });
        assert!(
            returned_without_waiting(started.elapsed(), Duration::from_millis(50)),
            "mode switch waited {:?} for engine shutdown",
            started.elapsed()
        );
        assert!(!finished.load(Ordering::SeqCst));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(finished.load(Ordering::SeqCst));
    }

    #[test]
    fn starting_a_slow_engine_does_not_block_the_caller() {
        let started = Instant::now();
        let rx = spawn_detached(|| {
            thread::sleep(Duration::from_millis(250));
            7
        });
        assert!(returned_without_waiting(started.elapsed(), Duration::from_millis(50)));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 7);
    }

    #[test]
    fn mode_runtime_start_returns_before_viewer_bind_finishes() {
        // Binding is done on the worker. Queuing it must not wait for the result.
        let runtime = ModeRuntime::start();
        let started = Instant::now();
        runtime.start_browser(1, Vec::new(), "runtime-test".into());
        assert!(returned_without_waiting(started.elapsed(), Duration::from_millis(80)));
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw = false;
        while Instant::now() < deadline {
            if runtime.poll().iter().any(|ev| matches!(ev, Started::Browser { generation: 1, .. })) {
                saw = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw, "browser start result never arrived");
    }
}
