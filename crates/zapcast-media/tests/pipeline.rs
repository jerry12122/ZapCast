//! End-to-end checks that run without a GPU: software encoder → UDP → decoder, and Opus.
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use zapcast_core::packet::StreamKind;
use zapcast_media::audio::{AudioChunk, Chunker, OpusDecoder, OpusEncoder, FRAME};
use zapcast_media::capture::draw_pattern;
use zapcast_media::decoder::VideoDecoder;
use zapcast_media::encoder::{EncoderConfig, VideoEncoder};
use zapcast_media::{CapturedFrame, GpuPathStatus, VideoFrame};
use zapcast_net::udp::{MediaReceiver, MediaSender};

fn frame(n: u64, w: u32, h: u32) -> VideoFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    draw_pattern(w, h, n, &mut data);
    VideoFrame { width: w, height: h, stride: w as usize * 4, data, pts_us: n * 16_667 }
}

#[test]
fn fallback_chain_reaches_software_and_streams_over_udp() {
    let (w, h) = (640, 360);
    let cfg = EncoderConfig { src_width: w, src_height: h, width: w, height: h, fps: 60, bitrate_kbps: 4000 };
    // No GPU here: hardware candidates must be skipped, software must open.
    let mut enc = VideoEncoder::open(cfg, true, true).expect("some encoder");
    assert!(!enc.candidate.is_hardware(), "cloud box has no GPU, got {}", enc.candidate.ffmpeg_name);
    let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
    let rx = MediaReceiver::bind(lo, 1).unwrap();
    let mut tx = MediaSender::new(lo, SocketAddr::new(lo, rx.port), 1).unwrap();
    let mut dec = VideoDecoder::new(enc.codec()).unwrap();
    let mut shown = 0;
    let mut first_key = None;
    for n in 0..30 {
        for p in enc.encode(&frame(n, w, h)).unwrap() {
            if first_key.is_none() {
                first_key = Some(p.keyframe);
            }
            tx.send(StreamKind::Video, p.pts_us, p.keyframe, &p.data).unwrap();
        }
        while let Ok(f) = rx.video_rx.recv_timeout(Duration::from_millis(50)) {
            for pic in dec.decode(&f.data, f.pts_us).unwrap() {
                assert_eq!((pic.width, pic.height), (w, h));
                shown += 1;
            }
        }
    }
    assert_eq!(first_key, Some(true), "first packet must be a keyframe");
    assert!(shown >= 25, "decoded only {shown} frames");
    // keyframe on request
    enc.request_keyframe();
    let pk = enc.encode(&frame(31, w, h)).unwrap();
    assert!(pk.iter().any(|p| p.keyframe));
    // bitrate change keeps working
    enc.set_bitrate(2000).unwrap();
    assert!(!enc.encode(&frame(32, w, h)).unwrap().is_empty() || !enc.encode(&frame(33, w, h)).unwrap().is_empty());
}

/// Browsers get constrained-baseline H.264 in Annex B with SPS/PPS before each IDR.
#[test]
fn browser_encoder_is_baseline_annex_b() {
    let (w, h) = (640, 360);
    let cfg = EncoderConfig { src_width: w, src_height: h, width: w, height: h, fps: 30, bitrate_kbps: 2000 };
    let mut enc = VideoEncoder::open_for_browser(cfg, false).unwrap();
    assert_eq!(enc.codec(), zapcast_core::proto::VideoCodec::H264);
    let first = enc.encode(&frame(0, w, h)).unwrap().into_iter().next().expect("a packet");
    assert!(first.keyframe);
    assert!(first.data.starts_with(&[0, 0, 0, 1]) || first.data.starts_with(&[0, 0, 1]), "Annex B");
    // Find the SPS and check profile_idc 66 (baseline).
    let sps = first.data.windows(5).position(|w| (w[..3] == [0, 0, 1]) && (w[3] & 0x1f) == 7).expect("SPS in keyframe");
    assert_eq!(first.data[sps + 4], 66, "baseline profile");
    let mut dec = VideoDecoder::new(enc.codec()).unwrap();
    assert!(!dec.decode(&first.data, first.pts_us).unwrap().is_empty() || {
        let p = enc.encode(&frame(1, w, h)).unwrap();
        p.iter().any(|p| !dec.decode(&p.data, p.pts_us).unwrap().is_empty())
    });
    enc.request_keyframe();
    assert!(enc.encode(&frame(2, w, h)).unwrap().iter().any(|p| p.keyframe));
}

#[test]
fn resolution_cut_encodes_smaller_picture() {
    let cfg = EncoderConfig { src_width: 640, src_height: 360, width: 480, height: 270, fps: 30, bitrate_kbps: 2000 };
    let mut enc = VideoEncoder::open(cfg, false, false).unwrap();
    let mut dec = VideoDecoder::new(enc.codec()).unwrap();
    let mut got = None;
    for n in 0..10 {
        for p in enc.encode(&frame(n, 640, 360)).unwrap() {
            if let Some(pic) = dec.decode(&p.data, p.pts_us).unwrap().pop() {
                got = Some((pic.width, pic.height));
            }
        }
    }
    assert_eq!(got, Some((480, 270)));
}

#[test]
fn opus_roundtrip_10ms_frames() {
    let mut e = OpusEncoder::new(128_000).unwrap();
    let mut d = OpusDecoder::new().unwrap();
    let mut decoded = 0;
    for n in 0..50u64 {
        let samples: Vec<f32> = (0..FRAME * 2).map(|i| ((n as usize * FRAME + i / 2) as f32 * 0.05).sin() * 0.3).collect();
        for pkt in e.encode(&AudioChunk { pts_us: n * 10_000, samples }).unwrap() {
            assert!(pkt.len() < 400);
            decoded += d.decode(&pkt).unwrap().len();
        }
    }
    assert!(decoded >= 40 * FRAME * 2, "decoded {decoded} samples");
}

#[test]
fn chunker_cuts_10ms_with_continuous_pts() {
    let mut c = Chunker::new();
    let mut out = c.push(&vec![0.0; 700 * 2], 1_000_000);
    out.extend(c.push(&vec![0.0; 300 * 2], 1_000_000 + 6_250));
    assert_eq!(out.len(), 2);
    assert_eq!(out[1].pts_us - out[0].pts_us, 10_000);
    assert!(out.iter().all(|c| c.samples.len() == FRAME * 2));
}

#[test]
fn captured_frame_cpu_accessors() {
    let f = frame(0, 640, 480);
    let mut captured = CapturedFrame::Cpu(f.clone());
    assert_eq!(captured.width(), 640);
    assert_eq!(captured.height(), 480);
    assert_eq!(captured.pts_us(), f.pts_us);
    assert!(!captured.is_gpu());
    captured.set_pts_us(42);
    assert_eq!(captured.pts_us(), 42);
    let back = captured.to_cpu().unwrap();
    assert_eq!(back.width, f.width);
    assert_eq!(back.data, f.data);
}

#[test]
fn gpu_path_status_display_and_check() {
    let active = GpuPathStatus::Active { detail: "D3D11 hardware frames".into() };
    assert!(active.is_active());
    assert_eq!(format!("{active}"), "GPU: D3D11 hardware frames");

    let fallback = GpuPathStatus::Fallback("test reason".into());
    assert!(!fallback.is_active());
    assert!(format!("{fallback}").contains("test reason"));
}

#[test]
fn encode_captured_uses_cpu_fallback_on_linux() {
    let (w, h) = (320, 240);
    let cfg = EncoderConfig { src_width: w, src_height: h, width: w, height: h, fps: 30, bitrate_kbps: 2000 };
    let mut enc = VideoEncoder::open(cfg, false, false).expect("software encoder");
    assert!(!enc.gpu_status.is_active(), "unexpected GPU path on Linux: {:?}", enc.gpu_status);

    let captured = CapturedFrame::Cpu(frame(0, w, h));
    let pkts = enc.encode_captured(captured).unwrap();
    assert!(!pkts.is_empty());
    assert!(pkts[0].keyframe);
}
