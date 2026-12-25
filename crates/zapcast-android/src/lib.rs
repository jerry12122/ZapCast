//! Receiving a cast from a browser, for the Android app: `WebReceiver.kt` is the other half.
//!
//! Kotlin only ever holds a cast's number, never a pointer, so a call that comes too late finds
//! nothing instead of freed memory.
use crossbeam_channel::RecvTimeoutError;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring};
use jni::JNIEnv;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zapcast_web::{CastMode, CastState, IncomingCast, IngestEvent, SendServer};

static SERVER: Mutex<Option<Arc<SendServer>>> = Mutex::new(None);
static CASTS: Mutex<(jlong, Option<HashMap<jlong, Arc<IncomingCast>>>)> = Mutex::new((0, None));

fn cast(id: jlong) -> Option<Arc<IncomingCast>> {
    CASTS.lock().unwrap().1.as_ref()?.get(&id).cloned()
}

fn wait(ms: jint) -> Duration {
    Duration::from_millis(ms.max(0) as u64)
}

fn text(env: &mut JNIEnv, s: &JString) -> anyhow::Result<String> {
    Ok(env.get_string(s)?.into())
}

/// Serves the page. `code` may be null for a random one; `ips` is separated by commas.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_start(
    mut env: JNIEnv,
    _: JClass,
    name: JString,
    code: JString,
    dir: JString,
    ips: JString,
) {
    // Without this, why a browser was dropped is lost. Failed connections are left out: phones open several a second.
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("ZapCast")
            .with_max_level(log::LevelFilter::Debug)
            .with_filter(
                android_logger::FilterBuilder::new()
                    .parse("warn,zapcast_web=debug,zapcast_web::http=warn")
                    .build(),
            ),
    );
    let mut run = || -> anyhow::Result<()> {
        let name = text(&mut env, &name)?;
        let code = if code.is_null() {
            None
        } else {
            Some(text(&mut env, &code)?)
        };
        let dir = text(&mut env, &dir)?;
        let ips: Vec<IpAddr> = text(&mut env, &ips)?
            .split(',')
            .filter_map(|s| s.parse().ok())
            .collect();
        let srv = SendServer::start(
            &name,
            code,
            Path::new(&dir),
            &ips,
            zapcast_web::SEND_HTTP_PORT,
            zapcast_web::SEND_HTTPS_PORT,
        )?;
        *SERVER.lock().unwrap() = Some(Arc::new(srv));
        Ok(())
    };
    if let Err(e) = run() {
        let _ = env.throw_new("java/io/IOException", e.to_string());
    }
}

/// Ends the casts too.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_stop(_: JNIEnv, _: JClass) {
    let old = SERVER.lock().unwrap().take();
    if let Some(s) = old {
        s.close_all();
    }
}

/// The link for the QR code and the code to type, on a line each. Null when not running.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_info(
    mut env: JNIEnv,
    _: JClass,
    ip: JString,
) -> jstring {
    let srv = SERVER.lock().unwrap().clone();
    let info = srv.and_then(|s| {
        let ip = text(&mut env, &ip).ok()?.parse().ok()?;
        Some(format!("{}\n{}", s.guide_url(ip), s.access.code()))
    });
    match info.and_then(|i| env.new_string(i).ok()) {
        Some(s) => s.into_raw(),
        None => JObject::null().into_raw(),
    }
}

/// QR modules row by row, 1 for dark; a square, so its length gives the width.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_qr(
    mut env: JNIEnv,
    _: JClass,
    s: JString,
) -> jbyteArray {
    let dark = text(&mut env, &s)
        .ok()
        .and_then(|s| zapcast_web::qr(&s))
        .map(|(_, d)| d)
        .unwrap_or_default();
    bytes(&env, &dark.into_iter().map(u8::from).collect::<Vec<_>>())
}

fn bytes(env: &JNIEnv, data: &[u8]) -> jbyteArray {
    env.byte_array_from_slice(data)
        .map_or(std::ptr::null_mut(), |a| a.into_raw())
}

/// Waits for a browser to start casting. Returns its number, or 0.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_next(
    _: JNIEnv,
    _: JClass,
    ms: jint,
) -> jlong {
    let srv = SERVER.lock().unwrap().clone();
    let Some(c) = srv.and_then(|s| s.incoming.recv_timeout(wait(ms)).ok()) else {
        return 0;
    };
    let mut casts = CASTS.lock().unwrap();
    casts.0 += 1;
    let id = casts.0;
    casts
        .1
        .get_or_insert_with(HashMap::new)
        .insert(id, Arc::new(c));
    id
}

/// What the browser calls itself; may be empty.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_name(
    env: JNIEnv,
    _: JClass,
    id: jlong,
) -> jstring {
    let name = cast(id).map(|c| c.name.clone()).unwrap_or_default();
    env.new_string(name)
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_isCamera(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) -> jboolean {
    cast(id).is_some_and(|c| c.mode == CastMode::Camera) as jboolean
}

/// Tells the browser it is on screen.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_live(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    if let Some(c) = cast(id) {
        let mut s = c.state.lock().unwrap();
        if !s.is_over() {
            *s = CastState::Live;
        }
        c.ingest.request_keyframe();
    }
}

#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_keyframe(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    if let Some(c) = cast(id) {
        c.ingest.request_keyframe();
    }
}

/// Ends a cast and forgets it. `reason` is shown in the browser.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_close(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    rejected: jboolean,
    reason: JString,
) {
    let c = CASTS.lock().unwrap().1.as_mut().and_then(|m| m.remove(&id));
    let Some(c) = c else { return };
    let reason = text(&mut env, &reason).unwrap_or_default();
    let mut s = c.state.lock().unwrap();
    if !s.is_over() {
        *s = if rejected != 0 {
            CastState::Rejected(reason)
        } else {
            CastState::Ended(reason)
        };
    }
    c.ingest.close();
}

/// Waits for the next thing a cast sends. Null when it is over, empty when nothing came;
/// otherwise what `pack` makes.
#[no_mangle]
pub extern "system" fn Java_com_zapcast_android_receiver_WebNative_poll(
    env: JNIEnv,
    _: JClass,
    id: jlong,
    ms: jint,
) -> jbyteArray {
    let over = std::ptr::null_mut();
    let Some(c) = cast(id) else { return over };
    if c.state.lock().unwrap().is_over() {
        return over;
    }
    match c.ingest.events.recv_timeout(wait(ms)) {
        Ok(IngestEvent::Closed) | Err(RecvTimeoutError::Disconnected) => over,
        Ok(e) => bytes(&env, &pack(e)),
        Err(RecvTimeoutError::Timeout) => bytes(&env, &[]),
    }
}

/// A letter for the kind (`K`ey picture, other `V`ideo, `A`udio), 8 bytes of time in
/// microseconds, big-endian, and the data.
fn pack(e: IngestEvent) -> Vec<u8> {
    let (kind, us, data) = match e {
        // The RTP time is the order pictures are shown in, which the decoder goes by.
        IngestEvent::Video {
            data,
            keyframe,
            rtp_us,
            ..
        } => (if keyframe { b'K' } else { b'V' }, rtp_us, data),
        IngestEvent::Audio { data, pts_us } => (b'A', pts_us, data),
        IngestEvent::Connected | IngestEvent::Closed => return Vec::new(),
    };
    let mut out = Vec::with_capacity(9 + data.len());
    out.push(kind);
    out.extend(us.to_be_bytes());
    out.extend(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_what_kotlin_reads() {
        let v = pack(IngestEvent::Video {
            data: vec![7, 8],
            keyframe: true,
            pts_us: 1,
            rtp_us: 0x0102,
        });
        assert_eq!(v, [b'K', 0, 0, 0, 0, 0, 0, 1, 2, 7, 8]);
        assert_eq!(
            pack(IngestEvent::Audio {
                data: vec![9],
                pts_us: 3
            }),
            [b'A', 0, 0, 0, 0, 0, 0, 0, 3, 9]
        );
        assert!(pack(IngestEvent::Connected).is_empty());
    }
}
