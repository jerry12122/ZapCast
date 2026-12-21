//! Start, stop, and kick the platform backend. Mirrors `zapcast_airplay::Supervisor`.

use crate::config::MiracastConfig;
use crate::event::MiracastEvent;
use crate::state::{apply, Phase, Snapshot};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Runs the Miracast receiver on a background thread.
pub struct Supervisor {
    cfg: MiracastConfig,
    tx: Sender<MiracastEvent>,
    rx: Receiver<MiracastEvent>,
    snapshot: Arc<Mutex<Snapshot>>,
    inner: Mutex<Inner>,
}

struct Inner {
    running: bool,
    stop: Option<Box<dyn FnOnce() + Send>>,
    kick: Option<Box<dyn Fn() + Send + Sync>>,
    accept: Option<Box<dyn Fn(bool) + Send + Sync>>,
}

impl Supervisor {
    pub fn new(cfg: MiracastConfig) -> Self {
        let (tx, rx) = unbounded();
        Supervisor {
            cfg,
            tx,
            rx,
            snapshot: Arc::new(Mutex::new(Snapshot::default())),
            inner: Mutex::new(Inner { running: false, stop: None, kick: None, accept: None }),
        }
    }

    pub fn events(&self) -> Receiver<MiracastEvent> {
        self.rx.clone()
    }

    pub fn config(&self) -> &MiracastConfig {
        &self.cfg
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().unwrap().clone()
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().unwrap().running
    }

    /// Start listening. Fails immediately on platforms without a backend, or when
    /// Windows reports that Miracast receive is not supported.
    pub fn start(&self) -> Result<(), String> {
        self.stop();
        let probe = crate::diagnose::probe();
        if !probe.can_receive() {
            let reason = probe.reason.unwrap_or_else(|| "Miracast receive is not supported on this computer".into());
            emit(&self.tx, &self.snapshot, MiracastEvent::Error { message: reason.clone() });
            return Err(reason);
        }
        *self.snapshot.lock().unwrap() = Snapshot { phase: Phase::Starting, last_error: None };
        let started = start_backend(self.cfg.clone(), self.tx.clone(), self.snapshot.clone())?;
        let mut inner = self.inner.lock().unwrap();
        inner.running = true;
        inner.stop = Some(started.stop);
        inner.kick = Some(started.kick);
        inner.accept = Some(started.accept);
        Ok(())
    }

    /// Drop the current sender but keep listening (preemption).
    pub fn kick(&self) {
        if let Some(kick) = self.inner.lock().unwrap().kick.as_ref() {
            kick();
        }
    }

    /// Accept or reject a pending connection when "ask me first" is on.
    pub fn answer(&self, accept: bool) {
        if let Some(answer) = self.inner.lock().unwrap().accept.as_ref() {
            answer(accept);
        }
    }

    pub fn stop(&self) {
        let stop = {
            let mut inner = self.inner.lock().unwrap();
            inner.running = false;
            inner.kick = None;
            inner.accept = None;
            inner.stop.take()
        };
        if let Some(stop) = stop {
            stop();
        }
        let mut snap = self.snapshot.lock().unwrap();
        if !matches!(snap.phase, Phase::Error { .. }) {
            snap.phase = Phase::Off;
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) struct BackendHandle {
    pub stop: Box<dyn FnOnce() + Send>,
    pub kick: Box<dyn Fn() + Send + Sync>,
    pub accept: Box<dyn Fn(bool) + Send + Sync>,
}

pub(crate) fn emit(tx: &Sender<MiracastEvent>, snapshot: &Arc<Mutex<Snapshot>>, event: MiracastEvent) {
    apply(&mut snapshot.lock().unwrap(), &event);
    let _ = tx.send(event);
}

fn start_backend(
    cfg: MiracastConfig,
    tx: Sender<MiracastEvent>,
    snapshot: Arc<Mutex<Snapshot>>,
) -> Result<BackendHandle, String> {
    #[cfg(windows)]
    {
        crate::windows::start(cfg, tx, snapshot)
    }
    #[cfg(not(windows))]
    {
        let _ = (cfg, tx, snapshot);
        Err("Miracast receive is only available on Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PairingMode;

    #[test]
    fn start_on_unsupported_platform_fails_cleanly() {
        if crate::diagnose::probe().can_receive() {
            return;
        }
        let s = Supervisor::new(MiracastConfig { name: "Desk".into(), pairing: PairingMode::Open });
        let err = s.start().expect_err("unsupported platforms must refuse to start");
        assert!(!err.is_empty());
        assert!(!s.is_running());
        let snap = s.snapshot();
        assert!(matches!(snap.phase, crate::state::Phase::Error { .. }));
    }
}
