//! Platform-neutral receiver state machine.

use crate::event::{DisconnectReason, MiracastEvent};

/// Where the receiver is in its lifetime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Off,
    Starting,
    Listening,
    Connecting { name: Option<String>, pin: Option<String> },
    Connected { name: Option<String>, hosted: bool },
    Error { message: String },
}

/// Snapshot the UI and diagnostics can read without talking to the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub phase: Phase,
    pub last_error: Option<String>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot { phase: Phase::Off, last_error: None }
    }
}

/// Apply one event. Unknown or out-of-order events leave the snapshot unchanged
/// except for `Error` and `Stopped`, which always take effect.
pub fn apply(snapshot: &mut Snapshot, event: &MiracastEvent) {
    match event {
        MiracastEvent::Listening => {
            snapshot.phase = Phase::Listening;
            snapshot.last_error = None;
        }
        MiracastEvent::ClientConnecting { name, pin } => {
            snapshot.phase = Phase::Connecting { name: name.clone(), pin: pin.clone() };
        }
        MiracastEvent::ClientConnected { name } => {
            let hosted = matches!(snapshot.phase, Phase::Connected { hosted: true, .. });
            snapshot.phase = Phase::Connected { name: name.clone(), hosted };
        }
        MiracastEvent::MirrorStarted { hosted } => {
            let name = match &snapshot.phase {
                Phase::Connected { name, .. } | Phase::Connecting { name, .. } => name.clone(),
                _ => None,
            };
            snapshot.phase = Phase::Connected { name, hosted: *hosted };
        }
        MiracastEvent::Frame(_) => {}
        MiracastEvent::ClientDisconnected { reason } => {
            if matches!(snapshot.phase, Phase::Connecting { .. } | Phase::Connected { .. }) {
                snapshot.phase = Phase::Listening;
            }
            if matches!(reason, DisconnectReason::Rejected) {
                snapshot.last_error = None;
            }
        }
        MiracastEvent::Stopped { error } => {
            snapshot.phase = match error {
                Some(message) => Phase::Error { message: message.clone() },
                None => Phase::Off,
            };
            snapshot.last_error = error.clone();
        }
        MiracastEvent::Error { message } => {
            snapshot.phase = Phase::Error { message: message.clone() };
            snapshot.last_error = Some(message.clone());
        }
        MiracastEvent::Log(_) => {}
    }
}

/// True when a sender is connected or waiting to be accepted.
pub fn is_session_active(phase: &Phase) -> bool {
    matches!(phase, Phase::Connecting { .. } | Phase::Connected { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_connect_disconnect_returns_to_listening() {
        let mut s = Snapshot::default();
        apply(&mut s, &MiracastEvent::Listening);
        assert_eq!(s.phase, Phase::Listening);
        apply(&mut s, &MiracastEvent::ClientConnecting { name: Some("Pixel".into()), pin: Some("12345670".into()) });
        assert!(is_session_active(&s.phase));
        apply(&mut s, &MiracastEvent::ClientConnected { name: Some("Pixel".into()) });
        apply(&mut s, &MiracastEvent::MirrorStarted { hosted: true });
        assert_eq!(s.phase, Phase::Connected { name: Some("Pixel".into()), hosted: true });
        apply(&mut s, &MiracastEvent::ClientDisconnected { reason: DisconnectReason::Sender });
        assert_eq!(s.phase, Phase::Listening);
        assert!(!is_session_active(&s.phase));
    }

    #[test]
    fn error_and_stop_are_recorded() {
        let mut s = Snapshot::default();
        apply(&mut s, &MiracastEvent::Error { message: "no adapter".into() });
        assert_eq!(s.phase, Phase::Error { message: "no adapter".into() });
        apply(&mut s, &MiracastEvent::Stopped { error: None });
        assert_eq!(s.phase, Phase::Off);
        assert!(s.last_error.is_none());
    }
}
