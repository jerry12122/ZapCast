//! Receive a video stream from PipeWire and turn each buffer into a BGRA [`VideoFrame`].
//! Used by the portal backend (the compositor's screen-cast node), and by tests that
//! point it at any PipeWire video node.
use super::super::*;
use pipewire as pw;
use pw::spa;
use spa::param::video::{VideoFormat, VideoInfoRaw};
use std::os::fd::OwnedFd;
use std::time::Instant;

struct State {
    info: VideoInfoRaw,
    has_format: bool,
    tx: Sender<CaptureEvent>,
    min_gap: Duration,
    last: Option<Instant>,
    ended: bool,
}

/// Formats we ask for, in order of preference: all four are a plain copy away from BGRA.
const FORMATS: [VideoFormat; 4] = [
    VideoFormat::BGRx,
    VideoFormat::BGRA,
    VideoFormat::RGBx,
    VideoFormat::RGBA,
];

fn format_params(max_fps: u32) -> Vec<u8> {
    let obj = pw::spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        pw::spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        pw::spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        pw::spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            FORMATS[0],
            FORMATS[0],
            FORMATS[1],
            FORMATS[2],
            FORMATS[3]
        ),
        pw::spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            spa::utils::Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        pw::spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction {
                num: max_fps,
                denom: 1
            },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction {
                num: 1000,
                denom: 1
            }
        ),
    );
    pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &pw::spa::pod::Value::Object(obj),
    )
    .expect("serialize format")
    .0
    .into_inner()
}

/// Start a thread that reads PipeWire node `node` (over the portal's `fd` when given,
/// else the user's PipeWire daemon) until `stop` is set or the stream ends.
/// Returns once the stream is connected. `keep` is dropped when the thread ends
/// (the portal session lives in it).
pub fn spawn(
    fd: Option<OwnedFd>,
    node: Option<u32>,
    opts: CaptureOptions,
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
    keep: Box<dyn Send>,
) -> anyhow::Result<()> {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(pw::init);
    let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
    std::thread::Builder::new()
        .name("pipewire-video".into())
        .spawn(move || {
            let _keep = keep;
            let ended_tx = tx.clone();
            let run = || -> anyhow::Result<()> {
                let mainloop = pw::main_loop::MainLoopRc::new(None)?;
                let context = pw::context::ContextRc::new(&mainloop, None)?;
                let core = match fd {
                    Some(fd) => context.connect_fd_rc(fd, None)?,
                    None => context.connect_rc(None)?,
                };
                let stream = pw::stream::StreamRc::new(
                    core,
                    "zapcast-capture",
                    pw::properties::properties! {
                        *pw::keys::MEDIA_TYPE => "Video",
                        *pw::keys::MEDIA_CATEGORY => "Capture",
                        *pw::keys::MEDIA_ROLE => "Screen",
                    },
                )?;
                let state = State {
                    info: VideoInfoRaw::default(),
                    has_format: false,
                    tx,
                    min_gap: Duration::from_micros(1_000_000 / opts.max_fps.clamp(1, 240) as u64),
                    last: None,
                    ended: false,
                };
                let ml = mainloop.clone();
                let ml2 = mainloop.clone();
                let _listener = stream
                    .add_local_listener_with_user_data(state)
                    .state_changed(move |_, st, _old, new| {
                        log::debug!("pipewire video stream: {new:?}");
                        if matches!(
                            new,
                            pw::stream::StreamState::Error(_)
                                | pw::stream::StreamState::Unconnected
                        ) && !st.ended
                        {
                            // The user pressed "stop sharing", the window closed, or the node went away.
                            st.ended = true;
                            let _ = st.tx.send(CaptureEvent::Ended);
                            ml.quit();
                        }
                    })
                    .param_changed(|_, st, id, param| {
                        let Some(param) = param else { return };
                        if id != spa::param::ParamType::Format.as_raw() {
                            return;
                        }
                        let Ok((mt, ms)) = spa::param::format_utils::parse_format(param) else {
                            return;
                        };
                        if mt != spa::param::format::MediaType::Video
                            || ms != spa::param::format::MediaSubtype::Raw
                        {
                            return;
                        }
                        st.has_format = st.info.parse(param).is_ok();
                        log::info!(
                            "pipewire video: {:?} {}x{}",
                            st.info.format(),
                            st.info.size().width,
                            st.info.size().height
                        );
                    })
                    .process(move |stream, st| {
                        let Some(mut buffer) = stream.dequeue_buffer() else {
                            return;
                        };
                        if !st.has_format {
                            return;
                        }
                        let now = Instant::now();
                        if st.last.is_some_and(|l| now.duration_since(l) < st.min_gap)
                            || st.tx.is_full()
                        {
                            return; // over the fps cap, or the encoder is busy: drop it
                        }
                        let rgb = match st.info.format() {
                            VideoFormat::BGRx | VideoFormat::BGRA => false,
                            VideoFormat::RGBx | VideoFormat::RGBA => true,
                            _ => return,
                        };
                        let (w, h) = (
                            st.info.size().width as usize,
                            st.info.size().height as usize,
                        );
                        let datas = buffer.datas_mut();
                        let Some(d) = datas.first_mut() else { return };
                        let (offset, size, stride) = (
                            d.chunk().offset() as usize,
                            d.chunk().size() as usize,
                            d.chunk().stride(),
                        );
                        let stride = if stride > 0 { stride as usize } else { w * 4 };
                        let mapped = map_plane(d);
                        let Some(bytes) = mapped.as_ref().and_then(MappedPlane::as_deref) else {
                            return;
                        };
                        let end = if size == 0 {
                            bytes.len()
                        } else {
                            (offset + size).min(bytes.len())
                        };
                        let Some(src) = bytes.get(offset.min(end)..end) else {
                            return;
                        };
                        let Some(data) = to_bgra(src, w, h, stride, rgb) else {
                            return;
                        };
                        st.last = Some(now);
                        let f = VideoFrame {
                            width: w as u32,
                            height: h as u32,
                            stride: w * 4,
                            data,
                            pts_us: zapcast_core::now_us(),
                        };
                        if !offer(&st.tx, f) {
                            st.ended = true;
                            ml2.quit();
                        }
                    })
                    .register()?;
                let params = format_params(opts.max_fps.clamp(1, 240));
                let mut params = [spa::pod::Pod::from_bytes(&params)
                    .ok_or_else(|| anyhow::anyhow!("bad format pod"))?];
                stream.connect(
                    spa::utils::Direction::Input,
                    node,
                    pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
                    &mut params,
                )?;
                let _ = ready_tx.send(Ok(()));
                let ml = mainloop.clone();
                let timer = mainloop.loop_().add_timer(move |_| {
                    if stop.load(Ordering::Relaxed) {
                        ml.quit();
                    }
                });
                timer
                    .update_timer(
                        Some(Duration::from_millis(100)),
                        Some(Duration::from_millis(100)),
                    )
                    .into_result()?;
                mainloop.run();
                let _ = stream.disconnect();
                Ok(())
            };
            if let Err(e) = run() {
                log::warn!("pipewire video: {e}");
                if ready_tx.send(Err(e)).is_err() {
                    let _ = ended_tx.send(CaptureEvent::Ended);
                }
            }
        })?;
    ready_rx.recv()?
}

/// CPU-visible bytes for one PipeWire plane.
///
/// Memory buffers (`MemPtr` / mapped `MemFd`) stay on the existing path.
/// DMA-BUF planes are `mmap`'d so compositors that only offer DMA-BUF still
/// produce frames. Mapping is a copy into a temporary buffer; the encoder
/// still receives BGRA.
fn map_plane(d: &mut spa::buffer::Data) -> Option<MappedPlane> {
    if let Some(bytes) = d.data() {
        return Some(MappedPlane::Borrowed(bytes.to_vec()));
    }
    let kind = d.type_();
    if kind != spa::buffer::DataType::DmaBuf && kind != spa::buffer::DataType::MemFd {
        return None;
    }
    let fd = d.fd();
    if fd < 0 {
        return None;
    }
    let raw = d.as_raw();
    let map_off = raw.mapoffset as usize;
    let maxsize = raw.maxsize as usize;
    if maxsize == 0 {
        return None;
    }
    mmap_fd(fd, map_off, maxsize).map(MappedPlane::Mapped)
}

enum MappedPlane {
    Borrowed(Vec<u8>),
    Mapped(MmapGuard),
}

impl MappedPlane {
    fn as_deref(&self) -> Option<&[u8]> {
        match self {
            MappedPlane::Borrowed(v) => Some(v),
            MappedPlane::Mapped(m) => Some(m.bytes()),
        }
    }
}

struct MmapGuard {
    ptr: *mut libc::c_void,
    map_len: usize,
    view_off: usize,
    view_len: usize,
}

impl MmapGuard {
    fn bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts((self.ptr as *const u8).add(self.view_off), self.view_len)
        }
    }
}

impl Drop for MmapGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.ptr != libc::MAP_FAILED {
            unsafe {
                libc::munmap(self.ptr, self.map_len);
            }
        }
    }
}

fn mmap_fd(fd: i32, map_off: usize, maxsize: usize) -> Option<MmapGuard> {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    let page = if page == 0 { 4096 } else { page };
    let aligned = map_off - (map_off % page);
    let view_off = map_off - aligned;
    let map_len = view_off + maxsize;
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            map_len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd,
            aligned as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        log::debug!("pipewire: mmap fd {fd} failed");
        return None;
    }
    Some(MmapGuard {
        ptr,
        map_len,
        view_off,
        view_len: maxsize,
    })
}

/// Map a DMA-BUF / memfd the same way capture does. Exposed for unit tests.
#[cfg(test)]
pub(crate) fn mmap_copy_for_test(fd: i32, map_off: usize, maxsize: usize) -> Option<Vec<u8>> {
    mmap_fd(fd, map_off, maxsize).map(|g| g.bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Needs a PipeWire daemon with a video source node, e.g.
    /// `gst-launch-1.0 videotestsrc ! video/x-raw,format=BGRx ! pipewiresink mode=provide`,
    /// then `ZAPCAST_PIPEWIRE_NODE=<node id> cargo test`. The portal hands us the same
    /// kind of node, so this covers everything after the dialog. Without a session
    /// manager, link the ports by hand with `pw-link` once the test starts.
    #[test]
    fn reads_frames_from_a_pipewire_node() {
        let Some(node) = std::env::var("ZAPCAST_PIPEWIRE_NODE")
            .ok()
            .and_then(|n| n.parse().ok())
        else {
            eprintln!("skipped: set ZAPCAST_PIPEWIRE_NODE to a video source node id");
            return;
        };
        let (tx, rx) = crossbeam_channel::bounded(4);
        let stop = Arc::new(AtomicBool::new(false));
        spawn(
            None,
            Some(node),
            CaptureOptions {
                cursor: false,
                cursor_overlay: false,
                max_fps: 30,
                gpu_frames: false,
            },
            tx,
            stop.clone(),
            Box::new(()),
        )
        .unwrap();
        let mut got = 0;
        let t = Instant::now();
        while got < 10 && t.elapsed() < Duration::from_secs(5) {
            if let Ok(CaptureEvent::Frame(f)) = rx.recv_timeout(Duration::from_secs(1)) {
                let f = f.to_cpu().unwrap();
                assert!(f.width > 0 && f.height > 0);
                assert_eq!(f.data.len(), f.stride * f.height as usize);
                assert!(
                    f.data.chunks_exact(4).all(|p| p[3] == 255),
                    "alpha is opaque"
                );
                got += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(got, 10, "frames from PipeWire");
    }

    #[test]
    fn mmap_reads_a_memfd_plane() {
        let fd = unsafe { libc::memfd_create(c"zapcast-dmabuf-test".as_ptr(), 0) };
        assert!(fd >= 0, "memfd_create");
        let payload: Vec<u8> = (0..64).collect();
        let written = unsafe { libc::write(fd, payload.as_ptr() as *const _, payload.len()) };
        assert_eq!(written, payload.len() as isize);
        let mapped = mmap_copy_for_test(fd, 0, payload.len()).expect("mmap memfd");
        unsafe { libc::close(fd) };
        assert_eq!(mapped, payload);
        assert!(mmap_copy_for_test(-1, 0, 16).is_none());
    }
}
