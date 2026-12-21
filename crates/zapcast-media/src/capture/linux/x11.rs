//! Linux on X11: read the screen with MIT-SHM `GetImage` (plain `GetImage` when the
//! server has no shared memory, e.g. over SSH), draw the cursor from XFixes.
//! Screens come from RandR monitors, windows from the window manager's
//! `_NET_CLIENT_LIST`. No permission needed on X11.
//!
//! Window capture prefers the Composite overlay pixmap (`NameWindowPixmap`) so a
//! window covered by another window still shows its own pixels. If Composite is
//! missing, capture falls back to reading the window drawable.
use super::super::*;
use std::time::Instant;
use x11rb::connection::Connection;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _, ImageFormat};
use x11rb::rust_connection::RustConnection;

pub struct X11;

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: i16,
    y: i16,
    w: u16,
    h: u16,
}

fn monitors(
    conn: &RustConnection,
    root: xproto::Window,
    screen: &xproto::Screen,
) -> Vec<(String, Rect)> {
    let via_randr = (|| -> anyhow::Result<Vec<(String, Rect)>> {
        conn.randr_query_version(1, 5)?.reply()?;
        let r = conn.randr_get_monitors(root, true)?.reply()?;
        let mut v = Vec::new();
        for m in r.monitors {
            let name = conn
                .get_atom_name(m.name)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|a| String::from_utf8_lossy(&a.name).into_owned())
                .unwrap_or_default();
            v.push((
                name,
                Rect {
                    x: m.x,
                    y: m.y,
                    w: m.width,
                    h: m.height,
                },
            ));
        }
        Ok(v)
    })();
    match via_randr {
        Ok(v) if !v.is_empty() => v,
        _ => vec![(
            String::new(),
            Rect {
                x: 0,
                y: 0,
                w: screen.width_in_pixels,
                h: screen.height_in_pixels,
            },
        )],
    }
}

fn atom(conn: &RustConnection, name: &str) -> Option<xproto::Atom> {
    conn.intern_atom(false, name.as_bytes())
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
}

fn window_title(
    conn: &RustConnection,
    w: xproto::Window,
    net_wm_name: xproto::Atom,
    utf8: xproto::Atom,
) -> String {
    let get = |prop, ty| {
        conn.get_property(false, w, prop, ty, 0, 1024)
            .ok()?
            .reply()
            .ok()
            .filter(|r| !r.value.is_empty())
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
    };
    get(net_wm_name, utf8)
        .or_else(|| get(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()))
        .unwrap_or_default()
}

impl CaptureBackend for X11 {
    fn name(&self) -> &'static str {
        "x11-shm"
    }

    fn picker(&self) -> Picker {
        Picker::Enumerate
    }

    fn list(&self) -> Vec<SourceInfo> {
        let Ok((conn, n)) = RustConnection::connect(None) else {
            return Vec::new();
        };
        let screen = conn.setup().roots[n].clone();
        let root = screen.root;
        let mut v = Vec::new();
        for (i, (name, r)) in monitors(&conn, root, &screen).into_iter().enumerate() {
            let name = if name.is_empty() {
                String::new()
            } else {
                format!(" {name}")
            };
            v.push(SourceInfo {
                kind: SourceKind::Monitor { index: i },
                label: format!("螢幕 {}{}（{}x{}）", i + 1, name, r.w, r.h),
                refresh_hz: 60,
            });
        }
        let (Some(list), Some(net_wm_name), Some(utf8), Some(pid_atom)) = (
            atom(&conn, "_NET_CLIENT_LIST"),
            atom(&conn, "_NET_WM_NAME"),
            atom(&conn, "UTF8_STRING"),
            atom(&conn, "_NET_WM_PID"),
        ) else {
            return v;
        };
        let Some(clients) = conn
            .get_property(false, root, list, AtomEnum::WINDOW, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
        else {
            return v;
        };
        let me = std::process::id();
        for w in clients.value32().into_iter().flatten() {
            let title = window_title(&conn, w, net_wm_name, utf8);
            let pid = conn
                .get_property(false, w, pid_atom, AtomEnum::CARDINAL, 0, 1)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32().and_then(|mut i| i.next()))
                .unwrap_or(0);
            let viewable = conn
                .get_window_attributes(w)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == xproto::MapState::VIEWABLE);
            if title.trim().is_empty() || pid == me || !viewable {
                continue;
            }
            v.push(SourceInfo {
                kind: SourceKind::Window { id: w as u64, pid },
                label: format!("視窗：{title}"),
                refresh_hz: 60,
            });
        }
        v
    }

    fn start(
        &self,
        kind: &SourceKind,
        opts: CaptureOptions,
        tx: Sender<CaptureEvent>,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<()> {
        let (conn, n) = RustConnection::connect(None)?;
        let screen = conn.setup().roots[n].clone();
        let root = screen.root;
        let target = match kind {
            SourceKind::Monitor { index } => {
                let ms = monitors(&conn, root, &screen);
                let r = ms
                    .get(*index)
                    .or(ms.first())
                    .map(|m| m.1)
                    .ok_or_else(|| anyhow::anyhow!("no screen"))?;
                Target::Area(r)
            }
            SourceKind::Window { id, .. } => {
                let w = *id as xproto::Window;
                conn.get_geometry(w)?
                    .reply()
                    .map_err(|_| anyhow::anyhow!("window is gone"))?;
                Target::Window(w)
            }
            SourceKind::SystemPicker => {
                anyhow::bail!("X11 lists its sources; there is no system picker")
            }
            SourceKind::TestPattern => unreachable!(),
        };
        // The pixel layout must be 32 bits per pixel, little-endian BGRx (every desktop today).
        let depth = match target {
            Target::Area(_) => screen.root_depth,
            Target::Window(w) => conn.get_geometry(w)?.reply()?.depth,
        };
        let bpp = conn
            .setup()
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map(|f| f.bits_per_pixel)
            .unwrap_or(0);
        anyhow::ensure!(
            bpp == 32 && conn.setup().image_byte_order == xproto::ImageOrder::LSB_FIRST,
            "unsupported X11 pixel format (depth {depth}, {bpp} bpp)"
        );
        let cursor = opts.cursor
            && conn
                .xfixes_query_version(4, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some();
        let shm = Shm::new(&conn)
            .map_err(|e| log::info!("X11: no shared memory ({e}), using plain GetImage"))
            .ok();
        let mut composite = match target {
            Target::Window(w) => CompositeCapture::attach(&conn, w)
                .map_err(|e| {
                    log::info!(
                        "X11: Composite window pixmap unavailable ({e}); covered windows may show"
                    )
                })
                .ok(),
            Target::Area(_) => None,
        };
        if composite.is_some() {
            log::info!("X11: capturing window from Composite pixmap");
        }
        let fps = opts.max_fps.clamp(1, 120);
        std::thread::Builder::new()
            .name("x11-capture".into())
            .spawn(move || {
                let period = Duration::from_micros(1_000_000 / fps as u64);
                let mut shm = shm;
                let mut next = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    match grab(
                        &conn,
                        root,
                        target,
                        shm.as_mut(),
                        cursor,
                        composite.as_mut(),
                    ) {
                        Ok(Some(f)) => {
                            if !offer(&tx, f) {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            log::info!("X11 capture ended: {e}");
                            let _ = tx.send(CaptureEvent::Ended);
                            break;
                        }
                    }
                    next += period;
                    match next.checked_duration_since(Instant::now()) {
                        Some(d) => std::thread::sleep(d),
                        None => next = Instant::now(),
                    }
                }
                if let Some(s) = shm {
                    s.close(&conn);
                }
                if let Some(c) = composite {
                    c.detach(&conn);
                }
            })?;
        Ok(())
    }
}

/// Off-screen pixmap of one window, updated by the Composite extension.
struct CompositeCapture {
    window: xproto::Window,
    pixmap: xproto::Pixmap,
    size: (u16, u16),
}

impl CompositeCapture {
    fn attach(conn: &RustConnection, window: xproto::Window) -> anyhow::Result<Self> {
        conn.composite_query_version(0, 4)?.reply()?;
        conn.composite_redirect_window(window, Redirect::AUTOMATIC)?
            .check()?;
        let pixmap = name_pixmap(conn, window)?;
        let g = conn.get_geometry(pixmap)?.reply()?;
        Ok(CompositeCapture {
            window,
            pixmap,
            size: (g.width, g.height),
        })
    }

    fn refresh(&mut self, conn: &RustConnection) -> anyhow::Result<xproto::Pixmap> {
        let g = conn
            .get_geometry(self.window)?
            .reply()
            .map_err(|_| anyhow::anyhow!("window is gone"))?;
        if (g.width, g.height) != self.size {
            let _ = conn.free_pixmap(self.pixmap);
            self.pixmap = name_pixmap(conn, self.window)?;
            self.size = (g.width, g.height);
        }
        Ok(self.pixmap)
    }

    fn detach(self, conn: &RustConnection) {
        let _ = conn.free_pixmap(self.pixmap);
        let _ = conn
            .composite_unredirect_window(self.window, Redirect::AUTOMATIC)
            .map(|c| c.check());
    }
}

fn name_pixmap(conn: &RustConnection, window: xproto::Window) -> anyhow::Result<xproto::Pixmap> {
    let pixmap = conn.generate_id()?;
    conn.composite_name_window_pixmap(window, pixmap)?.check()?;
    Ok(pixmap)
}

#[derive(Debug, Clone, Copy)]
enum Target {
    Area(Rect),
    Window(xproto::Window),
}

/// One shared-memory segment attached to the X server, grown as needed.
struct Shm {
    seg: u32,
    id: i32,
    ptr: *mut u8,
    size: usize,
}

// The pointer is only used by the capture thread that owns the segment.
unsafe impl Send for Shm {}

impl Shm {
    fn new(conn: &RustConnection) -> anyhow::Result<Self> {
        conn.shm_query_version()?.reply()?;
        Self::alloc(conn, 1920 * 1080 * 4)
    }

    fn alloc(conn: &RustConnection, size: usize) -> anyhow::Result<Self> {
        // SAFETY: plain SysV shared memory calls; the segment is removed right after the
        // X server attaches (it lives until both sides detach).
        unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, size, libc::IPC_CREAT | 0o600);
            anyhow::ensure!(id >= 0, "shmget failed");
            let ptr = libc::shmat(id, std::ptr::null(), 0);
            if ptr as isize == -1 {
                libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut());
                anyhow::bail!("shmat failed");
            }
            let seg = conn.generate_id()?;
            let attached = conn
                .shm_attach(seg, id as u32, false)
                .map_err(anyhow::Error::from)
                .and_then(|c| c.check().map_err(anyhow::Error::from));
            libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut());
            if let Err(e) = attached {
                libc::shmdt(ptr);
                return Err(e);
            }
            Ok(Shm {
                seg,
                id,
                ptr: ptr as *mut u8,
                size,
            })
        }
    }

    fn ensure(&mut self, conn: &RustConnection, size: usize) -> anyhow::Result<()> {
        if size > self.size {
            let bigger = Self::alloc(conn, size)?;
            std::mem::replace(self, bigger).close(conn);
        }
        Ok(())
    }

    fn close(self, conn: &RustConnection) {
        let _ = conn.shm_detach(self.seg).map(|c| c.check());
        // SAFETY: we attached this pointer in `alloc` and nobody else uses it.
        unsafe { libc::shmdt(self.ptr as *const libc::c_void) };
        let _ = self.id;
    }
}

/// Read one frame; `Ok(None)` when the window is not on screen right now.
fn grab(
    conn: &RustConnection,
    root: xproto::Window,
    target: Target,
    shm: Option<&mut Shm>,
    cursor: bool,
    composite: Option<&mut CompositeCapture>,
) -> anyhow::Result<Option<VideoFrame>> {
    let (drawable, r, origin) = match target {
        Target::Area(r) => (root, r, (r.x as i32, r.y as i32)),
        Target::Window(w) => {
            let g = conn
                .get_geometry(w)?
                .reply()
                .map_err(|_| anyhow::anyhow!("window is gone"))?;
            let attrs = conn
                .get_window_attributes(w)?
                .reply()
                .map_err(|_| anyhow::anyhow!("window is gone"))?;
            if attrs.map_state != xproto::MapState::VIEWABLE {
                return Ok(None); // minimised or on another workspace
            }
            let at = conn.translate_coordinates(w, root, 0, 0)?.reply()?;
            let drawable = if let Some(comp) = composite {
                match comp.refresh(conn) {
                    Ok(pix) => pix,
                    Err(e) => {
                        log::debug!("X11 Composite pixmap refresh failed ({e}); reading the window drawable");
                        w
                    }
                }
            } else {
                w
            };
            (
                drawable,
                Rect {
                    x: 0,
                    y: 0,
                    w: g.width,
                    h: g.height,
                },
                (at.dst_x as i32, at.dst_y as i32),
            )
        }
    };
    if r.w == 0 || r.h == 0 {
        return Ok(None);
    }
    let pts = zapcast_core::now_us();
    let size = r.w as usize * r.h as usize * 4;
    let mut data = match shm {
        Some(s) => {
            s.ensure(conn, size)?;
            conn.shm_get_image(
                drawable,
                r.x,
                r.y,
                r.w,
                r.h,
                !0,
                ImageFormat::Z_PIXMAP.into(),
                s.seg,
                0,
            )?
            .reply()?;
            // SAFETY: the server wrote `size` bytes into our segment before replying.
            unsafe { std::slice::from_raw_parts(s.ptr, size) }.to_vec()
        }
        None => {
            let img = conn
                .get_image(ImageFormat::Z_PIXMAP, drawable, r.x, r.y, r.w, r.h, !0)?
                .reply()?;
            anyhow::ensure!(img.data.len() >= size, "short image");
            let mut d = img.data;
            d.truncate(size);
            d
        }
    };
    data.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    if cursor {
        if let Ok(c) = conn
            .xfixes_get_cursor_image()
            .map_err(anyhow::Error::from)
            .and_then(|c| c.reply().map_err(anyhow::Error::from))
        {
            let cx = c.x as i32 - c.xhot as i32 - origin.0;
            let cy = c.y as i32 - c.yhot as i32 - origin.1;
            draw_cursor(
                &mut data,
                r.w as usize,
                r.h as usize,
                cx,
                cy,
                c.width as usize,
                c.height as usize,
                &c.cursor_image,
            );
        }
    }
    Ok(Some(VideoFrame {
        width: r.w as u32,
        height: r.h as u32,
        stride: r.w as usize * 4,
        data,
        pts_us: pts,
    }))
}

/// Blend a premultiplied ARGB cursor onto a BGRA frame at (x, y).
#[allow(clippy::too_many_arguments)]
fn draw_cursor(
    frame: &mut [u8],
    fw: usize,
    fh: usize,
    x: i32,
    y: i32,
    cw: usize,
    ch: usize,
    argb: &[u32],
) {
    for j in 0..ch {
        let fy = y + j as i32;
        if fy < 0 || fy >= fh as i32 {
            continue;
        }
        for i in 0..cw {
            let fx = x + i as i32;
            if fx < 0 || fx >= fw as i32 {
                continue;
            }
            let Some(&p) = argb.get(j * cw + i) else {
                return;
            };
            let a = p >> 24;
            if a == 0 {
                continue;
            }
            let o = (fy as usize * fw + fx as usize) * 4;
            let inv = 255 - a;
            for (k, shift) in [0u32, 8, 16].into_iter().enumerate() {
                let src = (p >> shift) & 0xff;
                frame[o + k] = (src + (frame[o + k] as u32 * inv) / 255).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_blend_clips_and_mixes() {
        let mut f = vec![100u8; 4 * 4 * 4];
        // 2x2 cursor: opaque red, transparent, half-white (premultiplied), opaque blue.
        let cur = [0xffff0000, 0x00000000, 0x80808080, 0xff0000ff];
        draw_cursor(&mut f, 4, 4, 3, 3, 2, 2, &cur); // only the top-left pixel lands
        assert_eq!(&f[(3 * 4 + 3) * 4..(3 * 4 + 3) * 4 + 3], &[0, 0, 255]);
        let mut f = vec![100u8; 4 * 4 * 4];
        draw_cursor(&mut f, 4, 4, 0, 0, 2, 2, &cur);
        assert_eq!(
            &f[4..7],
            &[100, 100, 100],
            "transparent pixel keeps the frame"
        );
        assert_eq!(
            &f[16..19],
            &[128 + 49, 128 + 49, 128 + 49],
            "half alpha mixes"
        );
        assert_eq!(&f[20..23], &[255, 0, 0], "blue in BGRA");
    }

    /// Runs on a real X server (CI uses Xvfb): `ZAPCAST_X11_TEST=1 xvfb-run cargo test`.
    #[test]
    fn captures_the_screen_on_a_real_x_server() {
        if std::env::var_os("ZAPCAST_X11_TEST").is_none() || std::env::var_os("DISPLAY").is_none() {
            eprintln!("skipped: set ZAPCAST_X11_TEST=1 with an X server");
            return;
        }
        let list = X11.list();
        assert!(
            list.iter()
                .any(|s| matches!(s.kind, SourceKind::Monitor { .. })),
            "{list:?}"
        );
        let (tx, rx) = crossbeam_channel::bounded(4);
        let stop = Arc::new(AtomicBool::new(false));
        X11.start(
            &SourceKind::Monitor { index: 0 },
            CaptureOptions {
                cursor: true,
                cursor_overlay: false,
                max_fps: 30,
                gpu_frames: false,
            },
            tx,
            stop.clone(),
        )
        .unwrap();
        let mut got = 0;
        let t = Instant::now();
        while got < 10 && t.elapsed() < Duration::from_secs(5) {
            if let Ok(CaptureEvent::Frame(f)) = rx.recv_timeout(Duration::from_secs(1)) {
                let f = f.to_cpu().unwrap();
                assert!(f.width > 0 && f.height > 0);
                assert_eq!(f.data.len(), f.stride * f.height as usize);
                got += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(got, 10, "frames from X11");
    }
}
