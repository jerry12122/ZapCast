//! Audio: Opus 48 kHz stereo 10 ms frames (§4.2), system-audio capture (see
//! [`crate::loopback`]), and playback where audio follows video (§6).
//!
//! On Windows 10 2004+ (Build 19041+), casting a single window can capture only
//! that process tree with WASAPI Process Loopback so unrelated apps and
//! notifications stay out of the stream. Full-monitor casts keep system-wide
//! loopback. See [`start_capture_with_config`].
use crossbeam_channel::Sender;
#[cfg(windows)]
use crossbeam_channel::bounded;
use ffmpeg_next as ff;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use zapcast_core::audio_sync::{correction, Resampler, SyncAction};

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Samples per channel in one 10 ms frame.
pub const FRAME: usize = 480;

/// 10 ms of interleaved stereo f32 with its capture time.
#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub pts_us: u64,
    pub samples: Vec<f32>,
}

pub struct OpusEncoder {
    enc: ff::encoder::Audio,
    frame: ff::frame::Audio,
}

impl OpusEncoder {
    pub fn new(bitrate: usize) -> anyhow::Result<Self> {
        crate::init();
        let codec = ff::encoder::find_by_name("libopus").ok_or_else(|| anyhow::anyhow!("libopus missing from FFmpeg"))?;
        let mut e = ff::codec::context::Context::new_with_codec(codec).encoder().audio()?;
        e.set_rate(RATE as i32);
        e.set_format(ff::format::Sample::F32(ff::format::sample::Type::Packed));
        e.set_channel_layout(ff::ChannelLayout::STEREO);
        e.set_bit_rate(bitrate);
        e.set_time_base((1, RATE as i32));
        let mut opts = ff::Dictionary::new();
        opts.set("frame_duration", "10");
        opts.set("application", "lowdelay");
        let enc = e.open_with(opts)?;
        let mut frame = ff::frame::Audio::new(ff::format::Sample::F32(ff::format::sample::Type::Packed), FRAME, ff::ChannelLayout::STEREO);
        frame.set_rate(RATE);
        Ok(OpusEncoder { enc, frame })
    }

    /// Encode exactly one 10 ms chunk; returns zero or more Opus packets.
    pub fn encode(&mut self, c: &AudioChunk) -> anyhow::Result<Vec<Vec<u8>>> {
        anyhow::ensure!(c.samples.len() == FRAME * CHANNELS, "need 10 ms of stereo audio");
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(c.samples.as_ptr() as *const u8, c.samples.len() * 4) };
        self.frame.data_mut(0)[..bytes.len()].copy_from_slice(bytes);
        self.frame.set_pts(Some((c.pts_us as i64) * RATE as i64 / 1_000_000));
        self.enc.send_frame(&self.frame)?;
        let mut out = Vec::new();
        let mut pkt = ff::Packet::empty();
        while self.enc.receive_packet(&mut pkt).is_ok() {
            if let Some(d) = pkt.data() {
                out.push(d.to_vec());
            }
        }
        Ok(out)
    }
}

pub struct OpusDecoder {
    dec: ff::decoder::Audio,
    frame: ff::frame::Audio,
}

impl OpusDecoder {
    pub fn new() -> anyhow::Result<Self> {
        crate::init();
        let codec = ff::decoder::find(ff::codec::Id::OPUS).ok_or_else(|| anyhow::anyhow!("no Opus decoder"))?;
        let mut ctx = ff::codec::context::Context::new_with_codec(codec);
        unsafe {
            let p = ctx.as_mut_ptr();
            (*p).sample_rate = RATE as i32;
            ff::ffi::av_channel_layout_default(&mut (*p).ch_layout, 2);
        }
        Ok(OpusDecoder { dec: ctx.decoder().audio()?, frame: ff::frame::Audio::empty() })
    }

    /// Decode one packet to interleaved stereo f32.
    pub fn decode(&mut self, data: &[u8]) -> anyhow::Result<Vec<f32>> {
        self.dec.send_packet(&ff::Packet::copy(data))?;
        let mut out = Vec::new();
        while self.dec.receive_frame(&mut self.frame).is_ok() {
            let n = self.frame.samples();
            let ch = (self.frame.channels() as usize).max(1);
            match self.frame.format() {
                ff::format::Sample::F32(ff::format::sample::Type::Planar) => {
                    let l: &[f32] = self.frame.plane(0);
                    let r: &[f32] = if ch > 1 { self.frame.plane(1) } else { self.frame.plane(0) };
                    for i in 0..n {
                        out.push(l[i]);
                        out.push(r[i]);
                    }
                }
                ff::format::Sample::F32(ff::format::sample::Type::Packed) => {
                    let p: &[f32] = self.frame.plane(0);
                    for i in 0..n {
                        out.push(p[i * ch]);
                        out.push(p[i * ch + (ch > 1) as usize]);
                    }
                }
                other => anyhow::bail!("unexpected Opus output format {other:?}"),
            }
        }
        Ok(out)
    }
}

/// Mix any channel count down to stereo.
pub fn to_stereo(input: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        0 => {}
        1 => input.iter().for_each(|s| {
            out.push(*s);
            out.push(*s);
        }),
        2 => out.extend_from_slice(input),
        n => {
            for f in input.chunks_exact(n) {
                out.push(f[0]);
                out.push(f[1]);
            }
        }
    }
}

/// Collects stereo 48 kHz samples and cuts them into 10 ms chunks with timestamps.
pub struct Chunker {
    buf: Vec<f32>,
    /// Monotonic time of the first sample in `buf`.
    start_us: Option<u64>,
}

impl Chunker {
    pub fn new() -> Self {
        Chunker { buf: Vec::new(), start_us: None }
    }

    /// `now_us` is the time the last sample of `stereo` was captured.
    pub fn push(&mut self, stereo: &[f32], now_us: u64) -> Vec<AudioChunk> {
        let frames_before = (self.buf.len() / CHANNELS) as u64;
        let incoming = (stereo.len() / CHANNELS) as u64;
        if self.start_us.is_none() {
            self.start_us = Some(now_us.saturating_sub((frames_before + incoming) * 1_000_000 / RATE as u64));
        }
        self.buf.extend_from_slice(stereo);
        let mut out = Vec::new();
        while self.buf.len() >= FRAME * CHANNELS {
            let samples: Vec<f32> = self.buf.drain(..FRAME * CHANNELS).collect();
            let pts = self.start_us.unwrap();
            out.push(AudioChunk { pts_us: pts, samples });
            self.start_us = Some(pts + 10_000);
        }
        // Re-anchor to the clock if the capture device drifted more than 20 ms.
        let expected_now = self.start_us.unwrap() + (self.buf.len() / CHANNELS) as u64 * 1_000_000 / RATE as u64;
        if expected_now.abs_diff(now_us) > 20_000 {
            self.start_us = Some(now_us.saturating_sub((self.buf.len() / CHANNELS) as u64 * 1_000_000 / RATE as u64));
        }
        out
    }
}

impl Default for Chunker {
    fn default() -> Self {
        Self::new()
    }
}

/// Configuration for audio capture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioCaptureConfig {
    /// Target process ID for per-app audio capture (Windows only).
    /// When `Some(pid)` with `pid > 0`, Windows 10 2004+ tries WASAPI Process Loopback.
    /// Falls back to system-wide capture if unsupported, activation fails, or `pid == 0`.
    pub target_pid: Option<u32>,
    /// Window handle used to resolve UWP / Store apps whose PID is ApplicationFrameHost.exe.
    pub target_hwnd: Option<u64>,
}

/// Diagnostic info about the audio capture method being used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCaptureMethod {
    /// System-wide capture (all computer audio).
    SystemLoopback,
    /// Per-process WASAPI loopback (Windows 10 2004+ only).
    ProcessLoopback { pid: u32 },
}

impl std::fmt::Display for AudioCaptureMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SystemLoopback => write!(f, "system loopback"),
            Self::ProcessLoopback { pid } => write!(f, "process loopback (PID {pid})"),
        }
    }
}

/// Why process loopback was not used. Platform-neutral so it can be unit-tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessLoopbackSkip {
    NotWindows,
    NoTargetPid,
    PidZero,
    OsTooOld { build: u32 },
}

impl std::fmt::Display for ProcessLoopbackSkip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotWindows => write!(f, "process loopback is Windows-only"),
            Self::NoTargetPid => write!(f, "no target process (full-monitor or test capture)"),
            Self::PidZero => write!(f, "window PID is 0"),
            Self::OsTooOld { build } => write!(f, "Windows build {build} is older than 19041 (Windows 10 2004)"),
        }
    }
}

/// Windows 10 2004 / May 2020 Update, first build with WASAPI Process Loopback.
pub const PROCESS_LOOPBACK_MIN_BUILD: u32 = 19041;

/// Decide whether a capture request should try per-process loopback.
pub fn process_loopback_plan(config: &AudioCaptureConfig, windows: bool, os_build: Option<u32>) -> Result<u32, ProcessLoopbackSkip> {
    if !windows {
        return Err(ProcessLoopbackSkip::NotWindows);
    }
    let Some(pid) = config.target_pid else {
        return Err(ProcessLoopbackSkip::NoTargetPid);
    };
    if pid == 0 {
        return Err(ProcessLoopbackSkip::PidZero);
    }
    if let Some(build) = os_build {
        if build < PROCESS_LOOPBACK_MIN_BUILD {
            return Err(ProcessLoopbackSkip::OsTooOld { build });
        }
    }
    Ok(pid)
}

/// True when `path` is ApplicationFrameHost.exe (UWP / Store window host).
pub fn is_application_frame_host(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    name.eq_ignore_ascii_case("ApplicationFrameHost.exe")
}

/// How long an unresolved process-loopback capture may stay silent before
/// falling back to system capture. Resolved app PIDs stay on process loopback
/// even if the window is quiet, so a paused browser does not pick up other apps.
pub const SILENCE_FALLBACK_MS: u64 = 4_000;

/// Silence fallback is only for a window PID we could not map to the audio process.
pub fn silence_fallback_allowed(pid_unresolved: bool) -> bool {
    pid_unresolved
}

/// Peak absolute sample below which a chunk is treated as silence.
pub const SILENCE_PEAK: f32 = 0.0005;

pub fn chunk_is_silent(samples: &[f32]) -> bool {
    samples.iter().all(|s| s.abs() < SILENCE_PEAK)
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    method: AudioCaptureMethod,
}

impl AudioCapture {
    /// Capture method chosen at start. An unresolved-PID silence fallback is
    /// logged when it happens; this value stays the method selected at start.
    pub fn method(&self) -> &AudioCaptureMethod {
        &self.method
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Capture what the computer is playing, never the microphone: WASAPI loopback on
/// Windows, the default output's monitor on Linux, ScreenCaptureKit on macOS 13+.
/// See [`crate::loopback`].
pub fn start_capture(tx: Sender<AudioChunk>) -> anyhow::Result<AudioCapture> {
    start_capture_with_config(tx, AudioCaptureConfig::default())
}

/// Capture audio with the given configuration.
///
/// Window casts on Windows 10 2004+ try WASAPI Process Loopback for `target_pid`.
/// UWP windows hosted by ApplicationFrameHost.exe are remapped to the real app
/// process. Silence fallback to [`crate::loopback`] is used only when that
/// mapping fails.
pub fn start_capture_with_config(tx: Sender<AudioChunk>, config: AudioCaptureConfig) -> anyhow::Result<AudioCapture> {
    #[cfg(windows)]
    {
        match process_loopback_plan(&config, true, crate::process_loopback::os_build()) {
            Ok(pid) => {
                let resolved = crate::process_loopback::resolve_capture_pid(pid, config.target_hwnd);
                let pid = resolved.pid;
                let (inner_tx, inner_rx) = bounded::<AudioChunk>(64);
                match crate::process_loopback::try_start(inner_tx, pid) {
                    Ok(process_stop) => {
                        log::info!("audio capture: process loopback active for PID {pid}");
                        match spawn_process_forward(tx.clone(), inner_rx, process_stop.clone(), silence_fallback_allowed(resolved.unresolved)) {
                            Ok(stop) => {
                                return Ok(AudioCapture { stop, method: AudioCaptureMethod::ProcessLoopback { pid } });
                            }
                            Err(e) => {
                                process_stop.store(true, Ordering::Relaxed);
                                log::warn!("audio capture: process loopback forwarder failed to start: {e}; falling back to system loopback");
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("audio capture: process loopback unavailable for PID {pid}: {e}; falling back to system loopback");
                    }
                }
            }
            Err(reason) => {
                if config.target_pid.is_some() {
                    log::info!("audio capture: using system loopback ({reason})");
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Err(reason) = process_loopback_plan(&config, false, None) {
            if config.target_pid.is_some() {
                log::info!("audio capture: {reason}; using system capture");
            }
        }
    }

    start_system_capture(tx)
}

fn start_system_capture(tx: Sender<AudioChunk>) -> anyhow::Result<AudioCapture> {
    log::info!("audio capture: system loopback active");
    Ok(AudioCapture { stop: crate::loopback::start(tx)?, method: AudioCaptureMethod::SystemLoopback })
}

/// Forward process-loopback chunks to the encoder.
///
/// When `watch_silence` is set, the window PID could not be mapped to the audio
/// process. A silent stream then falls back to system capture. A resolved app
/// PID keeps process loopback even if the window is quiet.
#[cfg(windows)]
fn spawn_process_forward(tx: Sender<AudioChunk>, inner_rx: crossbeam_channel::Receiver<AudioChunk>, process_stop: Arc<AtomicBool>, watch_silence: bool) -> anyhow::Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    std::thread::Builder::new().name("audio-process-forward".into()).spawn(move || {
        let started = std::time::Instant::now();
        let mut heard_sound = false;
        let mut system_stop: Option<Arc<AtomicBool>> = None;
        while !st.load(Ordering::Relaxed) {
            if system_stop.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            match inner_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(chunk) => {
                    if watch_silence && !chunk_is_silent(&chunk.samples) {
                        heard_sound = true;
                    }
                    let _ = tx.try_send(chunk);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
            if watch_silence && !heard_sound && started.elapsed() >= std::time::Duration::from_millis(SILENCE_FALLBACK_MS) {
                log::warn!("audio capture: unresolved process loopback stayed silent for {SILENCE_FALLBACK_MS} ms; falling back to system loopback");
                process_stop.store(true, Ordering::Relaxed);
                match crate::loopback::start(tx.clone()) {
                    Ok(s) => {
                        log::info!("audio capture: system loopback active (unresolved PID silence fallback)");
                        system_stop = Some(s);
                    }
                    Err(e) => {
                        log::warn!("audio capture: silence fallback to system loopback failed: {e}");
                        break;
                    }
                }
            }
        }
        process_stop.store(true, Ordering::Relaxed);
        if let Some(s) = system_stop {
            s.store(true, Ordering::Relaxed);
        }
    })?;
    Ok(stop)
}

/// Video reference for sync: which frame is on screen and when it was shown.
#[derive(Debug, Clone, Copy)]
struct VideoRef {
    pts_us: u64,
    shown_local_us: u64,
}

#[derive(Default)]
struct PlayerState {
    queue: VecDeque<AudioChunk>,
    /// Frames of the front chunk already consumed.
    offset: usize,
    video: Option<VideoRef>,
    pending: VecDeque<f32>,
    volume: f32,
    last_drift_us: i64,
}

impl PlayerState {
    fn playhead_pts(&self) -> Option<u64> {
        self.queue.front().map(|c| c.pts_us + self.offset as u64 * 1_000_000 / RATE as u64)
    }

    fn next_input(&mut self, max_frames: usize) -> Option<Vec<f32>> {
        let front = self.queue.front()?;
        let total = front.samples.len() / CHANNELS;
        let take = (total - self.offset).min(max_frames);
        let v = front.samples[self.offset * CHANNELS..(self.offset + take) * CHANNELS].to_vec();
        self.offset += take;
        if self.offset >= total {
            self.queue.pop_front();
            self.offset = 0;
        }
        Some(v)
    }
}

/// Plays decoded audio; speed follows the video clock (§6).
#[derive(Clone)]
pub struct AudioPlayer {
    state: Arc<Mutex<PlayerState>>,
    stop: Arc<AtomicBool>,
}

impl AudioPlayer {
    pub fn start() -> anyhow::Result<Self> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let state = Arc::new(Mutex::new(PlayerState { volume: 1.0, ..Default::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, sp) = (state.clone(), stop.clone());
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        std::thread::Builder::new().name("audio-play".into()).spawn(move || {
            let run = || -> anyhow::Result<cpal::Stream> {
                let host = cpal::default_host();
                let device = host.default_output_device().ok_or_else(|| anyhow::anyhow!("no output device"))?;
                let config = device.default_output_config()?;
                let out_rate = config.sample_rate().0;
                let out_ch = config.channels() as usize;
                let base = RATE as f64 / out_rate as f64;
                let mut resampler = Resampler::new(CHANNELS);
                let mut fill = move |out: &mut [f32]| {
                    let mut s = st.lock().unwrap();
                    let frames = out.len() / out_ch;
                    // Sync decision for this callback.
                    let mut rate = 1.0;
                    if let (Some(v), Some(ph)) = (s.video, s.playhead_pts()) {
                        let expected = v.pts_us as i64 + (zapcast_core::now_us() as i64 - v.shown_local_us as i64);
                        let drift = ph as i64 - expected;
                        s.last_drift_us = drift;
                        match correction(drift) {
                            SyncAction::Rate(r) => rate = r,
                            SyncAction::Reset if drift > 0 => {
                                // Audio is early: play silence until video catches up.
                                out.iter_mut().for_each(|x| *x = 0.0);
                                return;
                            }
                            SyncAction::Reset => {
                                // Audio is late: drop it up to the video position.
                                while s.playhead_pts().is_some_and(|p| (p as i64) < expected) {
                                    s.queue.pop_front();
                                    s.offset = 0;
                                }
                                s.pending.clear();
                            }
                        }
                    }
                    while s.pending.len() < frames * CHANNELS {
                        let Some(input) = s.next_input(FRAME) else { break };
                        let mut tmp = Vec::new();
                        resampler.process(&input, base * rate, &mut tmp);
                        s.pending.extend(tmp);
                    }
                    let vol = s.volume;
                    for f in 0..frames {
                        let (l, r) = if s.pending.len() >= 2 { (s.pending.pop_front().unwrap(), s.pending.pop_front().unwrap()) } else { (0.0, 0.0) };
                        for c in 0..out_ch {
                            out[f * out_ch + c] = vol * if c % 2 == 0 { l } else { r };
                        }
                    }
                };
                let err = |e| log::warn!("audio playback: {e}");
                let stream = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_output_stream(&config.config(), move |d: &mut [f32], _: &cpal::OutputCallbackInfo| fill(d), err, None)?,
                    cpal::SampleFormat::I16 => {
                        let mut tmp = Vec::new();
                        device.build_output_stream(&config.config(), move |d: &mut [i16], _: &cpal::OutputCallbackInfo| {
                            tmp.resize(d.len(), 0.0);
                            fill(&mut tmp);
                            for (o, s) in d.iter_mut().zip(&tmp) {
                                *o = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                            }
                        }, err, None)?
                    }
                    f => anyhow::bail!("unsupported output format {f:?}"),
                };
                stream.play()?;
                Ok(stream)
            };
            match run() {
                Ok(stream) => {
                    let _ = ready_tx.send(Ok(()));
                    while !sp.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })?;
        ready_rx.recv()??;
        Ok(AudioPlayer { state, stop })
    }

    pub fn push(&self, pts_us: u64, samples: Vec<f32>) {
        let mut s = self.state.lock().unwrap();
        s.queue.push_back(AudioChunk { pts_us, samples });
        // Cap the queue at 300 ms.
        while s.queue.len() > 30 {
            s.queue.pop_front();
            s.offset = 0;
        }
    }

    /// Call when a video frame is put on screen.
    pub fn video_shown(&self, pts_us: u64) {
        self.state.lock().unwrap().video = Some(VideoRef { pts_us, shown_local_us: zapcast_core::now_us() });
    }

    /// Last measured audio-minus-video gap in microseconds.
    pub fn drift_us(&self) -> i64 {
        self.state.lock().unwrap().last_drift_us
    }

    pub fn clear(&self) {
        let mut s = self.state.lock().unwrap();
        s.queue.clear();
        s.pending.clear();
        s.offset = 0;
        s.video = None;
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        if Arc::strong_count(&self.stop) == 1 {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_loopback_plan_requires_windows_pid_and_build() {
        let window = AudioCaptureConfig { target_pid: Some(4242), target_hwnd: Some(1) };
        assert_eq!(process_loopback_plan(&window, true, Some(19041)).unwrap(), 4242);
        assert_eq!(process_loopback_plan(&window, false, Some(19041)).unwrap_err(), ProcessLoopbackSkip::NotWindows);
        assert_eq!(process_loopback_plan(&AudioCaptureConfig::default(), true, Some(22000)).unwrap_err(), ProcessLoopbackSkip::NoTargetPid);
        assert_eq!(
            process_loopback_plan(&AudioCaptureConfig { target_pid: Some(0), target_hwnd: None }, true, Some(22000)).unwrap_err(),
            ProcessLoopbackSkip::PidZero
        );
        assert_eq!(process_loopback_plan(&window, true, Some(18363)).unwrap_err(), ProcessLoopbackSkip::OsTooOld { build: 18363 });
        // Unknown build still tries activation; failure falls back at runtime.
        assert_eq!(process_loopback_plan(&window, true, None).unwrap(), 4242);
    }

    #[test]
    fn application_frame_host_name_is_detected_from_paths() {
        assert!(is_application_frame_host(r"C:\Windows\System32\ApplicationFrameHost.exe"));
        assert!(is_application_frame_host("applicationframehost.exe"));
        assert!(!is_application_frame_host(r"C:\Program Files\WindowsApps\Spotify.exe"));
        assert!(!is_application_frame_host("chrome.exe"));
    }

    #[test]
    fn silent_chunks_are_detected() {
        assert!(chunk_is_silent(&[0.0, 0.0, 0.0001, -0.0001]));
        assert!(!chunk_is_silent(&[0.0, 0.2]));
    }

    #[test]
    fn silence_fallback_only_when_pid_unresolved() {
        assert!(!silence_fallback_allowed(false));
        assert!(silence_fallback_allowed(true));
    }

    #[test]
    fn audio_capture_method_display() {
        assert_eq!(AudioCaptureMethod::SystemLoopback.to_string(), "system loopback");
        assert_eq!(AudioCaptureMethod::ProcessLoopback { pid: 1234 }.to_string(), "process loopback (PID 1234)");
    }
}
