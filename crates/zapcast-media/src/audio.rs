//! Audio: Opus 48 kHz stereo 10 ms frames (§4.2), system-audio capture (WASAPI loopback
//! on Windows through cpal), and playback where audio follows video (§6).
use crossbeam_channel::Sender;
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

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Capture what the computer is playing (Windows: loopback of the default output).
/// Elsewhere this records the default input device.
pub fn start_capture(tx: Sender<AudioChunk>) -> anyhow::Result<AudioCapture> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
    std::thread::Builder::new().name("audio-capture".into()).spawn(move || {
        let run = || -> anyhow::Result<cpal::Stream> {
            let host = cpal::default_host();
            let (device, config) = if cfg!(windows) {
                let d = host.default_output_device().ok_or_else(|| anyhow::anyhow!("no output device"))?;
                let c = d.default_output_config()?;
                (d, c)
            } else {
                let d = host.default_input_device().ok_or_else(|| anyhow::anyhow!("no input device"))?;
                let c = d.default_input_config()?;
                (d, c)
            };
            let in_rate = config.sample_rate().0;
            let channels = config.channels() as usize;
            let mut resampler = Resampler::new(CHANNELS);
            let mut chunker = Chunker::new();
            let ratio = in_rate as f64 / RATE as f64;
            let mut stereo = Vec::new();
            let mut resampled = Vec::new();
            let mut handle = move |data: &[f32]| {
                stereo.clear();
                resampled.clear();
                to_stereo(data, channels, &mut stereo);
                resampler.process(&stereo, ratio, &mut resampled);
                for c in chunker.push(&resampled, zapcast_core::now_us()) {
                    let _ = tx.try_send(c);
                }
            };
            let err = |e| log::warn!("audio capture: {e}");
            let stream = match config.sample_format() {
                cpal::SampleFormat::F32 => device.build_input_stream(&config.config(), move |d: &[f32], _: &cpal::InputCallbackInfo| handle(d), err, None)?,
                cpal::SampleFormat::I16 => {
                    let mut tmp = Vec::new();
                    device.build_input_stream(&config.config(), move |d: &[i16], _: &cpal::InputCallbackInfo| {
                        tmp.clear();
                        tmp.extend(d.iter().map(|s| *s as f32 / 32768.0));
                        handle(&tmp)
                    }, err, None)?
                }
                f => anyhow::bail!("unsupported capture format {f:?}"),
            };
            stream.play()?;
            Ok(stream)
        };
        match run() {
            Ok(stream) => {
                let _ = ready_tx.send(Ok(()));
                while !st.load(Ordering::Relaxed) {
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
    Ok(AudioCapture { stop })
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
