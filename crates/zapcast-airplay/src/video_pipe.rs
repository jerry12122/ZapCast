//! AirPlay pictures from UxPlay into ZapCast, through local named pipes.
//!
//! uxplay-windows ships only a small set of GStreamer plugins: no RTP, no UDP. Its
//! H.264/H.265 parser option takes any pipeline text though, so ZapCast ends the
//! real pipeline in a `filesink` that writes to a named pipe. The rest of the
//! pipeline UxPlay appends is fed by an empty source and shows nothing.

/// Codec of one AirPlay mirror stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AirPlayCodec {
    H264,
    H265,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirPlayVideo {
    /// One whole Annex B access unit.
    Unit { codec: AirPlayCodec, data: Vec<u8> },
    /// The mirror stream stopped.
    End,
}

/// UxPlay's `-vp` value. UxPlay builds the H.265 pipeline from the same text with
/// every "h264" replaced by "h265", so the pipe name has to contain it.
pub fn parser_option(pipe_base: &str) -> String {
    format!(
        "h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! \
         filesink location=//./pipe/{pipe_base}-h264 buffer-mode=unbuffered sync=false async=false \
         fakesrc num-buffers=0"
    )
}

/// True when the bytes hold coded picture data, not only headers.
fn has_picture(codec: AirPlayCodec, data: &[u8]) -> bool {
    data.windows(4).any(|w| {
        w[..3] == [0, 0, 1]
            && match codec {
                AirPlayCodec::H264 => (1..=5).contains(&(w[3] & 0x1f)),
                AirPlayCodec::H265 => (w[3] >> 1) & 0x3f < 32,
            }
    })
}

/// Joins pipe writes into access units: headers wait for the picture they belong to.
struct Units {
    codec: AirPlayCodec,
    pending: Vec<u8>,
}

impl Units {
    fn new(codec: AirPlayCodec) -> Self {
        Units { codec, pending: Vec::new() }
    }

    fn push(&mut self, write: &[u8]) -> Option<AirPlayVideo> {
        self.pending.extend_from_slice(write);
        has_picture(self.codec, write).then(|| AirPlayVideo::Unit { codec: self.codec, data: std::mem::take(&mut self.pending) })
    }
}

#[cfg(windows)]
pub use server::PipeServer;

#[cfg(windows)]
mod server {
    use super::*;
    use crossbeam_channel::Sender;
    use std::io::Read;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE};
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
    use windows::Win32::System::Pipes::*;

    /// Keeps the pipes open for as long as the receiver runs, across UxPlay restarts.
    pub struct PipeServer {
        base: String,
        stop: Arc<AtomicBool>,
    }

    /// UxPlay opens the next stream's pipe right after closing the last one, so a
    /// second instance of each is always waiting.
    const INSTANCES: usize = 2;

    impl PipeServer {
        pub fn start(base: &str, tx: Sender<AirPlayVideo>) -> std::io::Result<Self> {
            let me = PipeServer { base: base.to_string(), stop: Arc::new(AtomicBool::new(false)) };
            for codec in [AirPlayCodec::H264, AirPlayCodec::H265] {
                for _ in 0..INSTANCES {
                    // Create the first instance here so it exists before UxPlay starts.
                    let first = create(&pipe_path(base, codec))?;
                    let (path, stop, tx) = (pipe_path(base, codec), me.stop.clone(), tx.clone());
                    std::thread::Builder::new().name("airplay-video".into()).spawn(move || {
                        let mut pipe = Some(first);
                        while !stop.load(Ordering::Relaxed) {
                            let Some(p) = pipe.take().or_else(|| create(&path).ok()) else {
                                std::thread::sleep(std::time::Duration::from_millis(200));
                                continue;
                            };
                            serve(p, codec, &stop, &tx);
                        }
                    })?;
                }
            }
            Ok(me)
        }
    }

    impl Drop for PipeServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            // Connecting is what wakes a thread that waits for a client.
            for codec in [AirPlayCodec::H264, AirPlayCodec::H265] {
                for _ in 0..INSTANCES {
                    let _ = std::fs::OpenOptions::new().write(true).open(pipe_path(&self.base, codec));
                }
            }
        }
    }

    fn pipe_path(base: &str, codec: AirPlayCodec) -> String {
        let c = if codec == AirPlayCodec::H264 { "h264" } else { "h265" };
        format!(r"\\.\pipe\{base}-{c}")
    }

    fn create(path: &str) -> std::io::Result<std::fs::File> {
        // Message mode keeps UxPlay's writes apart, and it writes one access unit at a time.
        let mode = PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let h = unsafe { CreateNamedPipeW(&HSTRING::from(path), PIPE_ACCESS_INBOUND, mode, PIPE_UNLIMITED_INSTANCES, 0, 4 << 20, 0, None) };
        if h.is_invalid() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) })
    }

    fn serve(mut pipe: std::fs::File, codec: AirPlayCodec, stop: &AtomicBool, tx: &Sender<AirPlayVideo>) {
        use std::os::windows::io::AsRawHandle;
        if let Err(e) = unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) } {
            // NO_DATA: the client already wrote and left; what it wrote is still there to read.
            if e.code() != ERROR_PIPE_CONNECTED.to_hresult() && e.code() != ERROR_NO_DATA.to_hresult() {
                return;
            }
        }
        let mut units = Units::new(codec);
        let mut buf = vec![0u8; 1 << 20];
        let mut write = Vec::new();
        let mut any = false;
        while !stop.load(Ordering::Relaxed) {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => write.extend_from_slice(&buf[..n]),
                // The buffer is full and the message has bytes left.
                Err(e) if e.raw_os_error() == Some(ERROR_MORE_DATA.0 as i32) => {
                    write.extend_from_slice(&buf);
                    continue;
                }
                Err(e) => {
                    log::debug!("AirPlay pipe closed: {e}");
                    break;
                }
            }
            if let Some(unit) = units.push(&write) {
                any = true;
                if tx.send(unit).is_err() {
                    return;
                }
            }
            write.clear();
        }
        if any {
            let _ = tx.send(AirPlayVideo::End);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_wait_for_their_picture() {
        let mut u = Units::new(AirPlayCodec::H264);
        assert_eq!(u.push(&[0, 0, 0, 1, 9, 0xf0]), None);
        assert_eq!(u.push(&[0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2]), None);
        let Some(AirPlayVideo::Unit { data, .. }) = u.push(&[0, 0, 0, 1, 0x65, 7]) else { panic!("picture not emitted") };
        assert_eq!(data.len(), 6 + 12 + 6);
        assert!(u.push(&[0, 0, 0, 1, 0x41, 7]).is_some());

        let mut u = Units::new(AirPlayCodec::H265);
        assert_eq!(u.push(&[0, 0, 0, 1, 0x40, 1]), None, "VPS is a header");
        assert!(u.push(&[0, 0, 0, 1, 0x26, 1]).is_some(), "IDR slice is a picture");
    }

    #[cfg(windows)]
    #[test]
    fn pipe_delivers_units_and_accepts_the_next_stream() {
        use std::io::Write;
        let base = format!("zapcast-test-{}", std::process::id());
        let (tx, rx) = crossbeam_channel::unbounded();
        let srv = PipeServer::start(&base, tx).unwrap();
        // Bigger than one read, like a 4K keyframe.
        let mut big = vec![0u8, 0, 0, 1, 0x65];
        big.resize(2_500_000, 0xAA);
        for _ in 0..4 {
            let mut c = std::fs::OpenOptions::new().write(true).open(format!("//./pipe/{base}-h264")).expect("a pipe is always waiting");
            c.write_all(&big).unwrap();
            c.write_all(&[0, 0, 0, 1, 0x41, 7]).unwrap();
            drop(c);
            let t = std::time::Duration::from_secs(5);
            assert!(matches!(rx.recv_timeout(t).unwrap(), AirPlayVideo::Unit { data, .. } if data == big));
            assert!(matches!(rx.recv_timeout(t).unwrap(), AirPlayVideo::Unit { data, .. } if data.len() == 6));
            assert_eq!(rx.recv_timeout(t).unwrap(), AirPlayVideo::End);
        }
        drop(srv);
    }
}
