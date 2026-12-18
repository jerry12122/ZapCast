//! System audio capture: what the computer is playing, never the microphone.
//!
//! | OS | How |
//! |---|---|
//! | Windows | WASAPI loopback of the default output (through cpal) |
//! | Linux | the monitor of the default output (`@DEFAULT_MONITOR@`) through the PulseAudio API, which PipeWire also serves |
//! | macOS 13+ | ScreenCaptureKit's system audio, without ZapCast's own sound |
//!
//! Every path converts to 48 kHz stereo f32 and cuts 10 ms [`AudioChunk`]s.
use crate::audio::{to_stereo, AudioChunk, Chunker, CHANNELS, RATE};
use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use zapcast_core::audio_sync::Resampler;

/// Mixes to stereo, resamples to 48 kHz and chunks into 10 ms pieces.
pub(crate) struct Feed {
    channels: usize,
    ratio: f64,
    resampler: Resampler,
    chunker: Chunker,
    stereo: Vec<f32>,
    resampled: Vec<f32>,
    tx: Sender<AudioChunk>,
}

impl Feed {
    pub(crate) fn new(in_rate: u32, channels: usize, tx: Sender<AudioChunk>) -> Self {
        Feed { channels, ratio: in_rate as f64 / RATE as f64, resampler: Resampler::new(CHANNELS), chunker: Chunker::new(), stereo: Vec::new(), resampled: Vec::new(), tx }
    }

    /// Interleaved samples whose last one was captured now.
    pub(crate) fn push(&mut self, interleaved: &[f32]) {
        self.stereo.clear();
        to_stereo(interleaved, self.channels, &mut self.stereo);
        let input: &[f32] = if self.ratio == 1.0 {
            &self.stereo
        } else {
            self.resampled.clear();
            self.resampler.process(&self.stereo, self.ratio, &mut self.resampled);
            &self.resampled
        };
        for c in self.chunker.push(input, zapcast_core::now_us()) {
            let _ = self.tx.try_send(c);
        }
    }
}

/// Start capturing on a background thread; returns once audio is flowing or failed.
/// Setting the returned flag stops it.
pub(crate) fn start(tx: Sender<AudioChunk>) -> anyhow::Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
    std::thread::Builder::new().name("audio-capture".into()).spawn(move || platform::run(tx, st, ready_tx))?;
    ready_rx.recv()??;
    Ok(stop)
}

#[cfg(any(windows, target_os = "macos"))]
fn wait(stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    pub fn run(tx: Sender<AudioChunk>, stop: Arc<AtomicBool>, ready: Sender<anyhow::Result<()>>) {
        let open = || -> anyhow::Result<cpal::Stream> {
            let host = cpal::default_host();
            // An input stream on an output device is WASAPI loopback.
            let device = host.default_output_device().ok_or_else(|| anyhow::anyhow!("no output device"))?;
            let config = device.default_output_config()?;
            let mut feed = Feed::new(config.sample_rate().0, config.channels() as usize, tx);
            let err = |e| log::warn!("audio capture: {e}");
            let stream = match config.sample_format() {
                cpal::SampleFormat::F32 => device.build_input_stream(&config.config(), move |d: &[f32], _: &cpal::InputCallbackInfo| feed.push(d), err, None)?,
                cpal::SampleFormat::I16 => {
                    let mut tmp = Vec::new();
                    device.build_input_stream(
                        &config.config(),
                        move |d: &[i16], _: &cpal::InputCallbackInfo| {
                            tmp.clear();
                            tmp.extend(d.iter().map(|s| *s as f32 / 32768.0));
                            feed.push(&tmp)
                        },
                        err,
                        None,
                    )?
                }
                f => anyhow::bail!("unsupported capture format {f:?}"),
            };
            stream.play()?;
            Ok(stream)
        };
        match open() {
            Ok(stream) => {
                let _ = ready.send(Ok(()));
                wait(&stop);
                drop(stream);
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use libpulse_binding::{def::BufferAttr, sample, stream::Direction};
    use libpulse_simple_binding::Simple;

    /// The PulseAudio name for "the monitor of whatever the default output is".
    pub const DEFAULT_MONITOR: &str = "@DEFAULT_MONITOR@";

    pub fn open(device: &str) -> anyhow::Result<Simple> {
        let spec = sample::Spec { format: sample::Format::F32le, rate: RATE, channels: CHANNELS as u8 };
        // Ask for 10 ms fragments so the capture adds as little delay as possible.
        let frag = (crate::audio::FRAME * CHANNELS * 4) as u32;
        let attr = BufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: frag };
        Simple::new(None, "ZapCast", Direction::Record, Some(device), "system audio", &spec, None, Some(&attr)).map_err(|e| anyhow::anyhow!("沒辦法錄電腦播放的聲音（PulseAudio／PipeWire）：{e}"))
    }

    pub fn run(tx: Sender<AudioChunk>, stop: Arc<AtomicBool>, ready: Sender<anyhow::Result<()>>) {
        let pa = match open(DEFAULT_MONITOR) {
            Ok(p) => p,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let _ = ready.send(Ok(()));
        let mut feed = Feed::new(RATE, CHANNELS, tx);
        let mut bytes = vec![0u8; crate::audio::FRAME * CHANNELS * 4];
        let mut samples = vec![0f32; crate::audio::FRAME * CHANNELS];
        while !stop.load(Ordering::Relaxed) {
            if let Err(e) = pa.read(&mut bytes) {
                log::warn!("system audio: {e}");
                break;
            }
            for (s, b) in samples.iter_mut().zip(bytes.chunks_exact(4)) {
                *s = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            feed.push(&samples);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use screencapturekit::prelude::*;
    use std::sync::Mutex;

    struct AudioOut(Mutex<Feed>);

    impl SCStreamOutputTrait for AudioOut {
        fn did_output_sample_buffer(&self, sample: CMSampleBuffer, of_type: SCStreamOutputType) {
            if !matches!(of_type, SCStreamOutputType::Audio) {
                return;
            }
            let Ok(list) = sample.audio_buffer_list() else { return };
            let mut interleaved = Vec::new();
            // ScreenCaptureKit delivers float32, usually one buffer per channel.
            match list.num_buffers() {
                0 => return,
                1 => {
                    let Some(b) = list.get(0) else { return };
                    let ch = (b.number_channels as usize).max(1);
                    interleaved.extend(b.data().chunks_exact(4).map(|x| f32::from_ne_bytes([x[0], x[1], x[2], x[3]])));
                    let mut feed = self.0.lock().unwrap();
                    if feed.channels != ch {
                        feed.channels = ch;
                    }
                    feed.push(&interleaved);
                    return;
                }
                n => {
                    let planes: Vec<Vec<f32>> = (0..n.min(2)).filter_map(|i| list.get(i)).map(|b| b.data().chunks_exact(4).map(|x| f32::from_ne_bytes([x[0], x[1], x[2], x[3]])).collect()).collect();
                    let len = planes.iter().map(|p| p.len()).min().unwrap_or(0);
                    for i in 0..len {
                        interleaved.push(planes[0][i]);
                        interleaved.push(planes[planes.len() - 1][i]);
                    }
                }
            }
            let mut feed = self.0.lock().unwrap();
            feed.channels = 2;
            feed.push(&interleaved);
        }
    }

    pub fn run(tx: Sender<AudioChunk>, stop: Arc<AtomicBool>, ready: Sender<anyhow::Result<()>>) {
        let open = || -> anyhow::Result<SCStream> {
            anyhow::ensure!(crate::capture::macos_screen_access(true), "{}", crate::capture::MACOS_PERMISSION_HINT);
            let content = SCShareableContent::get().map_err(|e| anyhow::anyhow!("{e}"))?;
            let display = content.displays().into_iter().next().ok_or_else(|| anyhow::anyhow!("no display"))?;
            let filter = SCContentFilter::create().with_display(&display).with_excluding_windows(&[]).build().map_err(|e| anyhow::anyhow!("{e}"))?;
            // Audio only: keep the video side as small and slow as ScreenCaptureKit allows.
            let config = SCStreamConfiguration::new()
                .with_width(2)
                .with_height(2)
                .with_minimum_frame_interval(&CMTime::new(1, 1))
                .with_captures_audio(true)
                .with_excludes_current_process_audio(true)
                .with_sample_rate(RATE as i32)
                .with_channel_count(CHANNELS as i32);
            let mut stream = SCStream::new(&filter, &config).map_err(|e| anyhow::anyhow!("{e}"))?;
            stream.add_output_handler(AudioOut(Mutex::new(Feed::new(RATE, CHANNELS, tx))), SCStreamOutputType::Audio).map_err(|e| anyhow::anyhow!("{e}"))?;
            stream.start_capture().map_err(|e| anyhow::anyhow!("系統聲音擷取失敗（需要 macOS 13 以上）：{e}"))?;
            Ok(stream)
        };
        match open() {
            Ok(stream) => {
                let _ = ready.send(Ok(()));
                wait(&stop);
                let _ = stream.stop_capture();
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::*;
    pub fn run(_: Sender<AudioChunk>, _: Arc<AtomicBool>, ready: Sender<anyhow::Result<()>>) {
        let _ = ready.send(Err(anyhow::anyhow!("system audio capture is not available on this system")));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Needs a PulseAudio or PipeWire server (CI starts PulseAudio with a null sink):
    /// `ZAPCAST_PULSE_TEST=1 cargo test`. Plays a tone and checks we hear it from the
    /// output's monitor, not from an input device.
    #[test]
    fn records_what_the_computer_plays() {
        if std::env::var_os("ZAPCAST_PULSE_TEST").is_none() {
            eprintln!("skipped: set ZAPCAST_PULSE_TEST=1 with a sound server");
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(500);
        let stop = start(tx).expect("system audio capture");
        // Play 1.5 s of a 440 Hz tone to the default output.
        let player = std::thread::spawn(|| {
            use libpulse_binding::{sample, stream::Direction};
            let spec = sample::Spec { format: sample::Format::F32le, rate: RATE, channels: 2 };
            let out = libpulse_simple_binding::Simple::new(None, "zapcast-test", Direction::Playback, None, "tone", &spec, None, None).unwrap();
            let mut buf = Vec::new();
            for i in 0..(RATE as usize * 3 / 2) {
                let s = (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.5;
                buf.extend_from_slice(&s.to_le_bytes());
                buf.extend_from_slice(&s.to_le_bytes());
            }
            out.write(&buf).unwrap();
            out.drain().unwrap();
        });
        let mut loud = 0;
        let t = std::time::Instant::now();
        while t.elapsed() < Duration::from_secs(4) {
            if let Ok(c) = rx.recv_timeout(Duration::from_millis(500)) {
                assert_eq!(c.samples.len(), crate::audio::FRAME * CHANNELS);
                let peak = c.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
                if peak > 0.2 {
                    loud += 1;
                }
            }
        }
        player.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        assert!(loud > 50, "heard the tone in only {loud} chunks");
    }
}
