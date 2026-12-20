//! Publisher → Viewer in one process over the real network stack, with the test pattern.
use std::time::{Duration, Instant};
use zapcast_app::publisher::{CastRequest, CastSession, PubState};
use zapcast_app::viewer::{Viewer, ViewerConfig};
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::{PinMode, TrustStore};
use zapcast_core::session::DisplayState;
use zapcast_media::capture::SourceKind;

fn viewer(pin_mode: PinMode, confirm: bool) -> Viewer {
    Viewer::start(ViewerConfig {
        device_id: "viewer-1".into(),
        name: "測試接收端".into(),
        confirm_required: confirm,
        pin_mode,
        fixed_pin: "1234".into(),
        nic: NicChoice::Auto,
        trusted: TrustStore::default(),
        uxplay: None,
        advertise: false,
        play_audio: false,
        web_receive: false,
        // Allow hardware decoding; on Linux CI this falls back to software.
        allow_hardware_decoding: true,
    })
    .expect("viewer")
}

fn request(v: &Viewer, id: &str, trusted: TrustStore) -> CastRequest {
    CastRequest {
        device_id: id.into(),
        device_name: format!("PC {id}"),
        viewer_id: "viewer-1".into(),
        viewer_name: "測試接收端".into(),
        addr: v.listen_addrs()[0],
        source: SourceKind::TestPattern,
        source_label: "pattern".into(),
        refresh_hz: 30,
        audio: false,
        cursor: false,
        allow_hardware: true,
        trusted,
    }
}

/// Both tests start viewers and encoders; run them one at a time so a slow CI machine
/// doesn't starve one of them.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn setup() -> std::sync::MutexGuard<'static, ()> {
    let _ = env_logger::builder().is_test(true).try_init();
    zapcast_media::init();
    zapcast_app::i18n::set(zapcast_app::i18n::Lang::ZhTw);
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait(mut f: impl FnMut() -> bool, secs: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn cast_preempt_and_pin() {
    let _g = setup();
    // 1. Plain cast: frames arrive and decode.
    let v = viewer(PinMode::Off, false);
    let a = CastSession::start(request(&v, "pc-a", TrustStore::default()));
    assert!(wait(|| v.shared.lock().unwrap().frame_seq > 10, 20), "no frames decoded; state {:?}", a.state());
    assert_eq!(a.state(), PubState::Casting);
    assert_eq!(v.shared.lock().unwrap().display, Some(DisplayState::Casting));

    // 2. A second publisher preempts the first (§5.1).
    let b = CastSession::start(request(&v, "pc-b", TrustStore::default()));
    assert!(wait(|| matches!(a.state(), PubState::Ended(_)), 10), "A not preempted");
    assert_eq!(a.shared.lock().unwrap().preempted_by.as_deref(), Some("PC pc-b"));
    assert!(wait(|| v.shared.lock().unwrap().active.as_ref().map(|s| s.name == "PC pc-b").unwrap_or(false), 10));
    b.stop();
    assert!(wait(|| v.shared.lock().unwrap().display == Some(DisplayState::Idle), 10), "viewer not back to standby");
    drop(v);

    // 3. Fixed PIN: wrong PIN fails, right PIN pairs, then the key is reused without a PIN.
    let v = viewer(PinMode::Fixed, false);
    let c = CastSession::start(request(&v, "pc-c", TrustStore::default()));
    assert!(wait(|| c.shared.lock().unwrap().pin_reply.is_some(), 10));
    c.shared.lock().unwrap().pin_reply.clone().unwrap().send(Some("0000".into())).unwrap();
    assert!(wait(|| matches!(c.state(), PubState::Ended(_)), 10));
    let d = CastSession::start(request(&v, "pc-c", TrustStore::default()));
    assert!(wait(|| d.shared.lock().unwrap().pin_reply.is_some(), 10));
    d.shared.lock().unwrap().pin_reply.clone().unwrap().send(Some("1234".into())).unwrap();
    assert!(wait(|| d.state() == PubState::Casting, 20), "paired cast did not start: {:?}", d.state());
    let (vid, name, key) = d.shared.lock().unwrap().new_trust.take().expect("key to save");
    d.stop();
    assert!(wait(|| matches!(d.state(), PubState::Ended(_)), 10));
    let mut store = TrustStore::default();
    store.insert(&vid, &name, &key);
    let e = CastSession::start(request(&v, "pc-c", store));
    assert!(wait(|| e.state() == PubState::Casting, 20), "trusted reconnect failed: {:?}", e.state());
    assert!(e.shared.lock().unwrap().pin_reply.is_none());
    e.stop();
}

#[test]
fn confirm_then_reject() {
    let _g = setup();
    let v = viewer(PinMode::Off, true);
    let a = CastSession::start(request(&v, "pc-x", TrustStore::default()));
    assert!(wait(|| v.shared.lock().unwrap().pending_confirm.is_some(), 30), "no confirm prompt; publisher state {:?}", a.state());
    let id = v.shared.lock().unwrap().pending_confirm.clone().unwrap().id;
    v.answer_confirm(id, false);
    assert!(wait(|| matches!(a.state(), PubState::Ended(_)), 20), "publisher still {:?}", a.state());
    match a.state() {
        PubState::Ended(r) => assert!(r.contains("拒絕"), "{r}"),
        _ => unreachable!(),
    }
}
