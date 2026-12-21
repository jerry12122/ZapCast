//! Events the adapter reports to the viewer.

/// One decoded picture, RGBA, ready for the viewer canvas.
#[derive(Debug, Clone)]
pub struct MiracastFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Why a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    /// The sender stopped casting.
    Sender,
    /// ZapCast dropped the session (preempt, user ended, or stop).
    Local,
    /// The PIN was not entered in time, or the user rejected the prompt.
    Rejected,
    Unknown,
}

/// Connection and receiver events. The viewer maps these onto the session manager.
#[derive(Debug, Clone)]
pub enum MiracastEvent {
    /// Listening for senders.
    Listening,
    /// A sender is connecting; `pin` is set when Windows asked for PIN display.
    ClientConnecting { name: Option<String>, pin: Option<String> },
    /// The connection was accepted.
    ClientConnected { name: Option<String> },
    /// Media is flowing. `hosted` is true when pictures cannot be copied into ZapCast
    /// and the Windows pipeline is presenting them.
    MirrorStarted { hosted: bool },
    /// Newest decoded picture, when the adapter can read frames.
    Frame(MiracastFrame),
    ClientDisconnected { reason: DisconnectReason },
    /// The receiver stopped or failed after it had been running.
    Stopped { error: Option<String> },
    /// Hardware, driver, or policy problem with a user-facing explanation.
    Error { message: String },
    Log(String),
}
