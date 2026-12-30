//! Windows backend: `Windows.Media.Miracast.MiracastReceiver`.
//!
//! The OS owns Wi-Fi Direct, RTSP, and decode. We apply the friendly name and PIN
//! mode, start a session, and forward connection events. When a `MediaSource`
//! arrives we play it and copy its pictures (see `windows_frames`).

use crate::config::{MiracastConfig, PairingMode};
use crate::diagnose::{parse_netsh_wlan_drivers, Probe};
use crate::event::{DisconnectReason, MiracastEvent};
use crate::state::Snapshot;
use crate::supervisor::{emit, BackendHandle};
use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Media::Miracast::{
    MiracastReceiver, MiracastReceiverAuthorizationMethod, MiracastReceiverConnection,
    MiracastReceiverConnectionCreatedEventArgs, MiracastReceiverDisconnectedEventArgs,
    MiracastReceiverListeningStatus, MiracastReceiverMediaSourceCreatedEventArgs,
    MiracastReceiverSession, MiracastReceiverSessionStartStatus, MiracastReceiverWiFiStatus,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

struct SessionHold {
    receiver: MiracastReceiver,
    session: MiracastReceiverSession,
    connection: Option<MiracastReceiverConnection>,
    pending_deferral: Option<windows::Foundation::Deferral>,
    /// Shows the current cast; dropping it ends playback.
    player: Option<windows_frames::Player>,
}

// WinRT Miracast objects are agile.
unsafe impl Send for SessionHold {}

pub fn probe() -> Probe {
    let mut probe = Probe {
        platform: "windows".into(),
        backend_available: true,
        wifi_direct: None,
        miracast_receive: None,
        wireless_display_feature: None,
        listening_status: None,
        wifi_status: None,
        reason: None,
        notes: Vec::new(),
    };

    if let Some(report) = netsh_drivers() {
        probe.wifi_direct = report.wifi_direct.or(report.wireless_display);
        probe.miracast_receive = report.wireless_display;
        probe.notes.extend(report.raw_hits);
    } else {
        probe.notes.push("netsh wlan show drivers did not run".into());
    }

    match winrt_status() {
        Ok((listening, wifi)) => {
            probe.listening_status = Some(listening_label(listening).into());
            probe.wifi_status = Some(wifi_label(wifi).into());
            match wifi {
                MiracastReceiverWiFiStatus::MiracastNotSupported => {
                    probe.miracast_receive = Some(false);
                    probe.reason = Some(
                        "This computer's Wi-Fi adapter does not support Miracast receive. Check the driver with netsh wlan show drivers."
                            .into(),
                    );
                }
                MiracastReceiverWiFiStatus::MiracastSupported | MiracastReceiverWiFiStatus::MiracastSupportNotOptimized => {
                    probe.miracast_receive = Some(true);
                    if wifi == MiracastReceiverWiFiStatus::MiracastSupportNotOptimized {
                        probe.notes.push("Wi-Fi adapter supports Miracast but is not optimized for it".into());
                    }
                }
                _ => {}
            }
            if listening == MiracastReceiverListeningStatus::DisabledByPolicy {
                probe.reason = Some("Miracast receive is disabled by Windows policy on this computer.".into());
            }
        }
        Err(e) => {
            probe.notes.push(format!("MiracastReceiver status: {e}"));
            if probe.miracast_receive == Some(false) {
                probe.reason = Some(
                    "Windows reports that this Wi-Fi adapter cannot receive Miracast. A Wi-Fi Direct capable adapter is required."
                        .into(),
                );
            } else if probe.reason.is_none() && probe.miracast_receive.is_none() {
                // The API may be missing on older Windows; keep going and let Start fail with a clear message.
                probe.notes.push("Could not read MiracastReceiver status; Start will report the OS error.".into());
            }
        }
    }

    if probe.miracast_receive == Some(false) && probe.reason.is_none() {
        probe.reason = Some(
            "The Wi-Fi driver reports that wireless display is not supported. Miracast receive needs a Wi-Fi Direct capable adapter."
                .into(),
        );
    }
    probe
}

pub fn start(
    cfg: MiracastConfig,
    tx: Sender<MiracastEvent>,
    snapshot: Arc<Mutex<Snapshot>>,
) -> Result<BackendHandle, String> {
    let hold = Arc::new(Mutex::new(None::<SessionHold>));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);

    let hold_thread = hold.clone();
    let stop_thread = stop_flag.clone();
    let tx_thread = tx.clone();
    let snapshot_thread = snapshot.clone();
    thread::Builder::new()
        .name("miracast-winrt".into())
        .spawn(move || {
            if let Err(e) = init_apartment() {
                let _ = ready_tx.send(Err(format!("WinRT init failed: {e}")));
                return;
            }
            match start_session(&cfg, tx_thread.clone(), snapshot_thread.clone(), hold_thread.clone()) {
                Ok(()) => {
                    let _ = ready_tx.send(Ok(()));
                    while !stop_thread.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(200));
                    }
                    close_session(&hold_thread);
                }
                Err(e) => {
                    emit(&tx_thread, &snapshot_thread, MiracastEvent::Error { message: e.clone() });
                    let _ = ready_tx.send(Err(e));
                }
            }
        })
        .map_err(|e| e.to_string())?;

    match ready_rx.recv_timeout(Duration::from_secs(15)) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            stop_flag.store(true, Ordering::Relaxed);
            return Err("Miracast receiver start timed out".into());
        }
    }

    let stop_flag_stop = stop_flag.clone();
    let hold_stop = hold.clone();
    let hold_kick = hold.clone();
    let hold_accept = hold.clone();
    let tx_kick = tx.clone();
    let snapshot_kick = snapshot.clone();
    Ok(BackendHandle {
        stop: Box::new(move || {
            stop_flag_stop.store(true, Ordering::Relaxed);
            close_session(&hold_stop);
        }),
        kick: Box::new(move || {
            disconnect_current(&hold_kick);
            emit(
                &tx_kick,
                &snapshot_kick,
                MiracastEvent::ClientDisconnected { reason: DisconnectReason::Local },
            );
        }),
        accept: Box::new(move |accept| {
            answer_pending(&hold_accept, accept);
        }),
    })
}

fn init_apartment() -> windows::core::Result<()> {
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
}

fn start_session(
    cfg: &MiracastConfig,
    tx: Sender<MiracastEvent>,
    snapshot: Arc<Mutex<Snapshot>>,
    hold: Arc<Mutex<Option<SessionHold>>>,
) -> Result<(), String> {
    let receiver = MiracastReceiver::new().map_err(|e| format!("MiracastReceiver is not available: {e}"))?;
    let settings = receiver.GetDefaultSettings().map_err(|e| format!("GetDefaultSettings failed: {e}"))?;
    settings
        .SetFriendlyName(&HSTRING::from(cfg.name.as_str()))
        .map_err(|e| format!("SetFriendlyName failed: {e}"))?;
    settings.SetModelName(&HSTRING::from("ZapCast")).ok();
    settings.SetModelNumber(&HSTRING::from(env!("CARGO_PKG_VERSION"))).ok();
    let auth = match cfg.pairing {
        PairingMode::Open => MiracastReceiverAuthorizationMethod::None,
        PairingMode::PinDisplay => MiracastReceiverAuthorizationMethod::PinDisplayRequired,
    };
    settings.SetAuthorizationMethod(auth).map_err(|e| format!("SetAuthorizationMethod failed: {e}"))?;
    settings.SetRequireAuthorizationFromKnownTransmitters(false).ok();
    receiver
        .DisconnectAllAndApplySettings(&settings)
        .map_err(|e| format!("DisconnectAllAndApplySettings failed: {e}"))?;

    // Desktop apps pass no CoreApplicationView; packaged x64 hosts accept null.
    let session = receiver
        .CreateSession(None)
        .map_err(|e| format!("CreateSession failed (MiracastReceiver needs a desktop session that can host WinRT views): {e}"))?;
    session.SetAllowConnectionTakeover(true).ok();
    session.SetMaxSimultaneousConnections(1).ok();

    let tx_conn = tx.clone();
    let snap_conn = snapshot.clone();
    let hold_conn = hold.clone();
    session
        .ConnectionCreated(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<MiracastReceiverConnectionCreatedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    on_connection_created(args, &tx_conn, &snap_conn, &hold_conn);
                }
                Ok(())
            },
        ))
        .map_err(|e| format!("ConnectionCreated handler failed: {e}"))?;

    let tx_media = tx.clone();
    let snap_media = snapshot.clone();
    let hold_media = hold.clone();
    session
        .MediaSourceCreated(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<MiracastReceiverMediaSourceCreatedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    on_media_source(args, &tx_media, &snap_media, &hold_media);
                }
                Ok(())
            },
        ))
        .map_err(|e| format!("MediaSourceCreated handler failed: {e}"))?;

    let tx_disc = tx.clone();
    let snap_disc = snapshot.clone();
    let hold_disc = hold.clone();
    session
        .Disconnected(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<MiracastReceiverDisconnectedEventArgs>| {
                let _ = args;
                if let Ok(mut g) = hold_disc.lock() {
                    if let Some(h) = g.as_mut() {
                        h.connection = None;
                        h.player = None;
                    }
                }
                emit(
                    &tx_disc,
                    &snap_disc,
                    MiracastEvent::ClientDisconnected { reason: DisconnectReason::Sender },
                );
                Ok(())
            },
        ))
        .map_err(|e| format!("Disconnected handler failed: {e}"))?;

    let start = session.Start().map_err(|e| format!("MiracastReceiverSession.Start failed: {e}"))?;
    match start.Status().unwrap_or(MiracastReceiverSessionStartStatus::UnknownFailure) {
        MiracastReceiverSessionStartStatus::Success => {}
        MiracastReceiverSessionStartStatus::MiracastNotSupported => {
            return Err(
                "Windows reports Miracast is not supported on this device. The Wi-Fi adapter and driver must support Wi-Fi Direct receive, and this needs a 64-bit build."
                    .into(),
            );
        }
        MiracastReceiverSessionStartStatus::AccessDenied => {
            return Err(
                "Windows denied starting the Miracast receiver. Allow ZapCast through the firewall and check that Miracast is not blocked by policy."
                    .into(),
            );
        }
        other => {
            let extra = start.ExtendedError().ok().map(|e| e.message().to_string()).unwrap_or_default();
            return Err(format!("Miracast receiver did not start ({other:?}) {extra}"));
        }
    }

    *hold.lock().unwrap() = Some(SessionHold { receiver, session, connection: None, pending_deferral: None, player: None });
    emit(&tx, &snapshot, MiracastEvent::Listening);
    Ok(())
}

fn on_connection_created(
    args: &MiracastReceiverConnectionCreatedEventArgs,
    tx: &Sender<MiracastEvent>,
    snapshot: &Arc<Mutex<Snapshot>>,
    hold: &Arc<Mutex<Option<SessionHold>>>,
) {
    let connection = match args.Connection() {
        Ok(c) => c,
        Err(e) => {
            emit(tx, snapshot, MiracastEvent::Error { message: format!("Miracast connection missing: {e}") });
            return;
        }
    };
    let name = connection.Transmitter().ok().and_then(|t| t.Name().ok()).map(|s| s.to_string()).filter(|s| !s.is_empty());
    let pin = args.Pin().ok().map(|s| s.to_string()).filter(|s| !s.is_empty());
    let deferral = args.GetDeferral().ok();
    if let Ok(mut g) = hold.lock() {
        if let Some(h) = g.as_mut() {
            h.connection = Some(connection);
            h.pending_deferral = deferral;
        }
    }
    emit(tx, snapshot, MiracastEvent::ClientConnecting { name: name.clone(), pin });
    // Auto-accept unless the viewer later calls answer(false). Completing here
    // would skip "ask me first"; keep the deferral until answer() or a timeout
    // on the viewer side. If GetDeferral failed, the connection is accepted
    // when this handler returns.
    if hold.lock().ok().and_then(|g| g.as_ref().and_then(|h| h.pending_deferral.as_ref().map(|_| ()))).is_none() {
        emit(tx, snapshot, MiracastEvent::ClientConnected { name });
    }
}

fn on_media_source(
    args: &MiracastReceiverMediaSourceCreatedEventArgs,
    tx: &Sender<MiracastEvent>,
    snapshot: &Arc<Mutex<Snapshot>>,
    hold: &Arc<Mutex<Option<SessionHold>>>,
) {
    match args.MediaSource().and_then(|source| windows_frames::play(&source, tx.clone(), snapshot.clone())) {
        Ok(player) => {
            if let Some(h) = hold.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                h.player = Some(player);
            }
            emit(tx, snapshot, MiracastEvent::MirrorStarted { hosted: false });
        }
        Err(e) => {
            disconnect_current(hold);
            emit(tx, snapshot, MiracastEvent::Stopped { error: Some(e.to_string()) });
        }
    }
}

fn answer_pending(hold: &Arc<Mutex<Option<SessionHold>>>, accept: bool) {
    let mut g = match hold.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let Some(h) = g.as_mut() else { return };
    if !accept {
        if let Some(c) = h.connection.take() {
            let _ = c.Disconnect(windows::Media::Miracast::MiracastReceiverDisconnectReason::Finished);
        }
    }
    if let Some(d) = h.pending_deferral.take() {
        let _ = d.Complete();
    }
}

fn disconnect_current(hold: &Arc<Mutex<Option<SessionHold>>>) {
    if let Ok(mut g) = hold.lock() {
        if let Some(h) = g.as_mut() {
            h.player = None;
            if let Some(c) = h.connection.take() {
                let _ = c.Disconnect(windows::Media::Miracast::MiracastReceiverDisconnectReason::Finished);
            }
            if let Some(d) = h.pending_deferral.take() {
                let _ = d.Complete();
            }
        }
    }
}

fn close_session(hold: &Arc<Mutex<Option<SessionHold>>>) {
    if let Ok(mut g) = hold.lock() {
        if let Some(h) = g.take() {
            disconnect_hold(&h);
            let _ = h.session.Close();
            let _ = h.receiver;
        }
    }
}

fn disconnect_hold(h: &SessionHold) {
    if let Some(c) = &h.connection {
        let _ = c.Disconnect(windows::Media::Miracast::MiracastReceiverDisconnectReason::Finished);
    }
}

fn winrt_status() -> Result<(MiracastReceiverListeningStatus, MiracastReceiverWiFiStatus), String> {
    let _ = init_apartment();
    let receiver = MiracastReceiver::new().map_err(|e| e.to_string())?;
    let status = receiver.GetStatus().map_err(|e| e.to_string())?;
    Ok((
        status.ListeningStatus().map_err(|e| e.to_string())?,
        status.WiFiStatus().map_err(|e| e.to_string())?,
    ))
}

fn listening_label(s: MiracastReceiverListeningStatus) -> &'static str {
    match s {
        MiracastReceiverListeningStatus::NotListening => "not-listening",
        MiracastReceiverListeningStatus::Listening => "listening",
        MiracastReceiverListeningStatus::ConnectionPending => "connection-pending",
        MiracastReceiverListeningStatus::Connected => "connected",
        MiracastReceiverListeningStatus::DisabledByPolicy => "disabled-by-policy",
        MiracastReceiverListeningStatus::TemporarilyDisabled => "temporarily-disabled",
        _ => "unknown",
    }
}

fn wifi_label(s: MiracastReceiverWiFiStatus) -> &'static str {
    match s {
        MiracastReceiverWiFiStatus::MiracastSupportUndetermined => "undetermined",
        MiracastReceiverWiFiStatus::MiracastNotSupported => "not-supported",
        MiracastReceiverWiFiStatus::MiracastSupportNotOptimized => "supported-not-optimized",
        MiracastReceiverWiFiStatus::MiracastSupported => "supported",
        _ => "unknown",
    }
}

fn netsh_drivers() -> Option<crate::diagnose::DriverReport> {
    use std::os::windows::process::CommandExt;
    // Without this a GUI app flashes a console window for every run.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("netsh").args(["wlan", "show", "drivers"]).creation_flags(CREATE_NO_WINDOW).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Some(parse_netsh_wlan_drivers(&text))
}

use crate::windows_frames;
