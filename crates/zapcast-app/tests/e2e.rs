//! Publisher → Viewer in one process over the real network stack, with the test pattern.
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use zapcast_app::publisher::{CastRequest, CastSession, PubState};
use zapcast_app::viewer::{Viewer, ViewerConfig};
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::{self, PinMode, TrustStore};
use zapcast_core::proto::{Message, VideoCodec, PROTO_MAJOR, PROTO_MINOR};
use zapcast_core::session::DisplayState;
use zapcast_media::capture::SourceKind;
use zapcast_net::signaling::{self, Conn};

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
        miracast: false,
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
    assert!(
        wait(|| v.shared.lock().unwrap().frame_seq > 10, 20),
        "no frames decoded; state {:?}",
        a.state()
    );
    assert_eq!(a.state(), PubState::Casting);
    assert_eq!(
        v.shared.lock().unwrap().display,
        Some(DisplayState::Casting)
    );

    // 2. A second publisher preempts the first (§5.1).
    let b = CastSession::start(request(&v, "pc-b", TrustStore::default()));
    assert!(
        wait(|| matches!(a.state(), PubState::Ended(_)), 10),
        "A not preempted"
    );
    assert_eq!(
        a.shared.lock().unwrap().preempted_by.as_deref(),
        Some("PC pc-b")
    );
    assert!(wait(
        || v.shared
            .lock()
            .unwrap()
            .active
            .as_ref()
            .map(|s| s.name == "PC pc-b")
            .unwrap_or(false),
        10
    ));
    b.stop();
    assert!(
        wait(
            || v.shared.lock().unwrap().display == Some(DisplayState::Idle),
            10
        ),
        "viewer not back to standby"
    );
    drop(v);

    // 3. Fixed PIN: wrong PIN fails, right PIN pairs, then the key is reused without a PIN.
    let v = viewer(PinMode::Fixed, false);
    let c = CastSession::start(request(&v, "pc-c", TrustStore::default()));
    assert!(wait(|| c.shared.lock().unwrap().pin_reply.is_some(), 10));
    c.shared
        .lock()
        .unwrap()
        .pin_reply
        .clone()
        .unwrap()
        .send(Some("0000".into()))
        .unwrap();
    assert!(wait(|| matches!(c.state(), PubState::Ended(_)), 10));
    let d = CastSession::start(request(&v, "pc-c", TrustStore::default()));
    assert!(wait(|| d.shared.lock().unwrap().pin_reply.is_some(), 10));
    d.shared
        .lock()
        .unwrap()
        .pin_reply
        .clone()
        .unwrap()
        .send(Some("1234".into()))
        .unwrap();
    assert!(
        wait(|| d.state() == PubState::Casting, 20),
        "paired cast did not start: {:?}",
        d.state()
    );
    let (vid, name, key) = d
        .shared
        .lock()
        .unwrap()
        .new_trust
        .take()
        .expect("key to save");
    d.stop();
    assert!(wait(|| matches!(d.state(), PubState::Ended(_)), 10));
    let mut store = TrustStore::default();
    store.insert(&vid, &name, &key);
    let e = CastSession::start(request(&v, "pc-c", store));
    assert!(
        wait(|| e.state() == PubState::Casting, 20),
        "trusted reconnect failed: {:?}",
        e.state()
    );
    assert!(e.shared.lock().unwrap().pin_reply.is_none());
    e.stop();
}

#[test]
fn confirm_then_reject() {
    let _g = setup();
    let v = viewer(PinMode::Off, true);
    let a = CastSession::start(request(&v, "pc-x", TrustStore::default()));
    assert!(
        wait(|| v.shared.lock().unwrap().pending_confirm.is_some(), 30),
        "no confirm prompt; publisher state {:?}",
        a.state()
    );
    let id = v.shared.lock().unwrap().pending_confirm.clone().unwrap().id;
    v.answer_confirm(id, false);
    assert!(
        wait(|| matches!(a.state(), PubState::Ended(_)), 20),
        "publisher still {:?}",
        a.state()
    );
    match a.state() {
        PubState::Ended(r) => assert!(r.contains("拒絕"), "{r}"),
        _ => unreachable!(),
    }
}

fn stripped_caps() -> Vec<String> {
    vec!["hevc".into(), "h264".into(), "opus".into()]
}

fn pair_as_publisher(conn: &mut Conn, device_id: &str, pin: &str) -> [u8; 32] {
    conn.send(Message::Hello {
        proto_major: PROTO_MAJOR,
        proto_minor: PROTO_MINOR,
        device_id: device_id.into(),
        name: "downgrade-pub".into(),
        caps: stripped_caps(),
    })
    .unwrap();
    let nonce = match conn.recv().unwrap() {
        Message::Welcome {
            proto_minor,
            pair_nonce,
            caps,
            ..
        } => {
            assert_eq!(proto_minor, PROTO_MINOR);
            assert!(
                caps.iter().any(|c| c == "enc-v1"),
                "viewer still advertises enc-v1 on welcome"
            );
            pair_nonce.expect("fixed PIN pairing nonce")
        }
        other => panic!("expected welcome, got {other:?}"),
    };
    let key = pairing::derive_key(pin, &nonce, device_id);
    conn.send(Message::Pair {
        nonce: nonce.clone(),
        proof: pairing::proof(&key, &nonce),
    })
    .unwrap();
    match conn.recv().unwrap() {
        Message::PairResult { ok: true } => {}
        other => panic!("pairing failed: {other:?}"),
    }
    conn.set_auth(key, nonce);
    key
}

fn send_start(conn: &mut Conn) {
    conn.send(Message::Start {
        codec: VideoCodec::H264,
        width: 640,
        height: 360,
        fps: 30,
        bitrate_kbps: 2000,
        audio: false,
        source_label: "downgrade".into(),
        proto_minor: Some(PROTO_MINOR),
    })
    .unwrap();
}

#[test]
fn paired_stripped_enc_v1_is_rejected_by_viewer() {
    let _g = setup();
    let v = viewer(PinMode::Fixed, false);
    let mut conn = Conn::connect(v.listen_addrs()[0], Duration::from_secs(5)).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    pair_as_publisher(&mut conn, "pc-downgrade", "1234");
    send_start(&mut conn);
    let deadline = Instant::now() + Duration::from_secs(10);
    let start_ok = loop {
        assert!(Instant::now() < deadline, "viewer did not answer Start");
        match conn.recv() {
            Ok(Message::StartOk {
                enc_pubkey,
                proto_minor,
                ..
            }) => break (enc_pubkey, proto_minor),
            Ok(Message::Ping { t1 }) => conn.send(Message::Pong { t1, t2: 0, t3: 0 }).unwrap(),
            Ok(_) => {}
            Err(e) => panic!("waiting for StartOk: {e}"),
        }
    };
    assert_eq!(start_ok.1, Some(PROTO_MINOR));
    assert!(
        start_ok.0.is_some(),
        "paired 1.1 viewer must require encryption even if hello omitted enc-v1"
    );
}

#[test]
fn paired_stripped_enc_v1_is_rejected_by_publisher() {
    let _g = setup();
    let listener = signaling::listen(Ipv4Addr::LOCALHOST.into(), 0).unwrap();
    let addr = listener.local_addr().unwrap();
    let key = [0x5au8; 32];
    let nonce = pairing::random_nonce();
    let viewer_thread = std::thread::spawn({
        let nonce = nonce.clone();
        move || {
            let (stream, _) = listener.accept().unwrap();
            let mut conn = Conn::new(stream).unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            match conn.recv().unwrap() {
                Message::Hello {
                    proto_minor, caps, ..
                } => {
                    assert_eq!(proto_minor, PROTO_MINOR);
                    assert!(caps.iter().any(|c| c == "enc-v1"));
                }
                other => panic!("expected hello, got {other:?}"),
            }
            conn.send(Message::Welcome {
                proto_major: PROTO_MAJOR,
                proto_minor: PROTO_MINOR,
                name: "downgrade-view".into(),
                caps: stripped_caps(),
                pair_nonce: None,
                auth_nonce: Some(nonce.clone()),
            })
            .unwrap();
            conn.set_auth(key, nonce);
            loop {
                match conn.recv() {
                    Ok(Message::Start { proto_minor, .. }) => {
                        assert_eq!(proto_minor, Some(PROTO_MINOR));
                        break;
                    }
                    Ok(Message::Ping { t1 }) => {
                        conn.send(Message::Pong { t1, t2: 0, t3: 0 }).unwrap()
                    }
                    Ok(_) => {}
                    Err(e) => panic!("waiting for Start: {e}"),
                }
            }
            conn.send(Message::StartOk {
                udp_port: 9,
                session_id: 1,
                enc_pubkey: None,
                proto_minor: Some(PROTO_MINOR),
            })
            .unwrap();
            // Keep the socket open until the publisher gives up.
            let _ = conn.recv();
        }
    });

    let mut trusted = TrustStore::default();
    trusted.insert("viewer-1", "downgrade-view", &key);
    let session = CastSession::start(CastRequest {
        device_id: "pc-downgrade".into(),
        device_name: "PC downgrade".into(),
        viewer_id: "viewer-1".into(),
        viewer_name: "downgrade-view".into(),
        addr,
        source: SourceKind::TestPattern,
        source_label: "pattern".into(),
        refresh_hz: 30,
        audio: false,
        cursor: false,
        allow_hardware: true,
        trusted,
    });
    assert!(
        wait(|| matches!(session.state(), PubState::Ended(_)), 20),
        "publisher kept going after a plaintext StartOk: {:?}",
        session.state()
    );
    match session.state() {
        PubState::Ended(r) => assert!(
            r.contains("加密") || r.contains("公鑰"),
            "expected encryption refusal, got {r}"
        ),
        other => panic!("expected ended, got {other:?}"),
    }
    let _ = viewer_thread.join();
}

#[test]
fn encrypted_session_delivers_initial_keyframe() {
    let _g = setup();
    let v = viewer(PinMode::Fixed, false);
    let session = CastSession::start(request(&v, "pc-key", TrustStore::default()));
    assert!(wait(
        || session.shared.lock().unwrap().pin_reply.is_some(),
        10
    ));
    session
        .shared
        .lock()
        .unwrap()
        .pin_reply
        .clone()
        .unwrap()
        .send(Some("1234".into()))
        .unwrap();
    assert!(
        wait(|| session.state() == PubState::Casting, 20),
        "encrypted cast did not start: {:?}",
        session.state()
    );
    let casting_at = Instant::now();
    assert!(
        wait(|| v.shared.lock().unwrap().frame_seq > 0, 5),
        "initial encrypted keyframe was not decoded; state {:?}",
        session.state()
    );
    assert!(
        casting_at.elapsed() < Duration::from_secs(5),
        "first decoded frame arrived too late, likely after a lost keyframe retry"
    );
    let frame = v
        .shared
        .lock()
        .unwrap()
        .frame
        .clone()
        .expect("decoded frame");
    assert!(frame.width > 0 && frame.height > 0);
    session.stop();
}

#[test]
fn preempt_keeps_the_last_picture_until_the_next_source_decodes() {
    let _g = setup();
    let v = viewer(PinMode::Off, false);
    let a = CastSession::start(request(&v, "pc-a", TrustStore::default()));
    assert!(wait(|| v.shared.lock().unwrap().frame_seq > 5, 20), "no frames decoded; state {:?}", a.state());

    let b = CastSession::start(request(&v, "pc-b", TrustStore::default()));
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut saw_gap = false;
    while Instant::now() < deadline {
        let g = v.shared.lock().unwrap();
        if g.display == Some(DisplayState::Casting) && g.frame.is_none() {
            saw_gap = true;
            break;
        }
        let switched = g.active.as_ref().map(|s| s.name == "PC pc-b").unwrap_or(false) && g.frame_seq > 8;
        drop(g);
        if switched {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!saw_gap, "switching sources cleared the picture and would flash the standby screen");
    assert!(wait(|| v.shared.lock().unwrap().active.as_ref().map(|s| s.name == "PC pc-b").unwrap_or(false), 10));
    b.stop();
    a.stop();
}
