//! The D3D11 capture-to-encode path on a real GPU. Skips itself on machines without one.
#![cfg(windows)]
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter3, IDXGIDevice, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO};
use zapcast_media::capture::draw_pattern;
use zapcast_media::d3d11::{gpu_frame_from_cpu, GpuPipeline};
use zapcast_media::decoder::VideoDecoder;
use zapcast_media::encoder::{EncoderConfig, VideoEncoder};
use zapcast_media::{CapturedFrame, GpuFrame, VideoFrame};

fn device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut d, mut c) = (None, None);
    unsafe {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, Some(&mut c)).ok()?;
    }
    Some((d?, c?))
}

fn gpu_frame(device: &ID3D11Device, context: &ID3D11DeviceContext, n: u64, w: u32, h: u32) -> CapturedFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    draw_pattern(w, h, n, &mut data);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr().cast(), SysMemPitch: w * 4, SysMemSlicePitch: 0 };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).unwrap() };
    CapturedFrame::Gpu(GpuFrame { texture: tex.unwrap(), device: device.clone(), context: context.clone(), width: w, height: h, pts_us: n * 16_667 })
}

/// Opening NVENC for D3D11 frames used to crash the whole process: the probe frame was a
/// CPU frame, and NVENC reads `hw_frames_ctx` from it without checking.
#[test]
fn gpu_frames_encode_and_decode_after_resize_and_cpu_fallback() {
    let Some((device, context)) = device() else {
        eprintln!("no D3D11 hardware device, skipped");
        return;
    };
    let (w, h) = (1920, 1080);
    let pipeline = GpuPipeline::new(device.clone(), context.clone()).unwrap();
    for hevc in [false, true] {
        let cfg = EncoderConfig { src_width: w, src_height: h, width: w, height: h, fps: 60, bitrate_kbps: 12_000 };
        let mut enc = VideoEncoder::open_with_gpu(cfg, hevc, true, false, Some(pipeline.clone())).unwrap();
        eprintln!("{} | {}", enc.candidate.ffmpeg_name, enc.gpu_status);
        let mut dec = VideoDecoder::new(enc.codec()).unwrap();
        let mut shown = 0;
        for n in 0..30 {
            for p in enc.encode_captured(gpu_frame(&device, &context, n, w, h)).unwrap() {
                shown += dec.decode(&p.data, p.pts_us).unwrap().len();
            }
        }
        assert!(shown >= 25, "{}: decoded only {shown} of 30", enc.candidate.ffmpeg_name);

        // ABR lowers the resolution by reopening on the same pipeline.
        let small = EncoderConfig { width: 1280, height: 720, ..cfg };
        let mut enc = enc.reopen(small).unwrap();
        let first = enc.encode_captured(gpu_frame(&device, &context, 31, w, h)).unwrap();
        assert!(first.first().is_some_and(|p| p.keyframe), "first packet after a resize must be a keyframe");

        // Capture can drop back to CPU frames in the middle of a cast.
        let cpu = gpu_frame(&device, &context, 32, w, h).to_cpu().unwrap();
        assert!(!enc.encode_captured(CapturedFrame::Cpu(cpu)).unwrap().is_empty());
    }
}

/// GPU memory this process uses, in MB.
fn gpu_memory(device: &ID3D11Device) -> u64 {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    unsafe {
        let adapter: IDXGIAdapter3 = device.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap().cast().unwrap();
        adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).unwrap();
    }
    info.CurrentUsage >> 20
}

/// Every converted frame used to stay in GPU memory: a 1440p cast filled an 8 GB card in
/// seconds. The colours were off too (dark grey became black).
#[test]
fn gpu_frames_are_released_and_keep_their_colours() {
    let Some((device, context)) = device() else {
        eprintln!("no D3D11 hardware device, skipped");
        return;
    };
    let (w, h) = (1920u32, 1080u32);
    let pipeline = GpuPipeline::new(device.clone(), context).unwrap();
    let cfg = EncoderConfig { src_width: w, src_height: h, width: w, height: h, fps: 60, bitrate_kbps: 12_000 };
    let mut enc = VideoEncoder::open_with_gpu(cfg, true, true, false, Some(pipeline.clone())).unwrap();
    let mut dec = VideoDecoder::new(enc.codec()).unwrap();
    let mut pts_us = 0;
    let mut before = 0;
    for rgb in [[220u8, 40, 40], [40, 200, 60], [50, 80, 220], [16, 16, 16], [250, 250, 250]] {
        let data = [rgb[2], rgb[1], rgb[0], 255].repeat((w * h) as usize);
        let mut shown = None;
        for _ in 0..30 {
            pts_us += 16_667;
            let f = VideoFrame { width: w, height: h, stride: w as usize * 4, data: data.clone(), pts_us };
            for p in enc.encode_captured(CapturedFrame::Gpu(gpu_frame_from_cpu(&pipeline, &f).unwrap())).unwrap() {
                shown = dec.decode(&p.data, p.pts_us).unwrap().pop().or(shown);
            }
        }
        let at = ((h / 2 * w + w / 2) * 4) as usize;
        let got = &shown.expect("no picture").data[at..at + 3];
        assert!(rgb.iter().zip(got).all(|(a, b)| a.abs_diff(*b) <= 8), "{rgb:?} came out as {got:?}");
        if before == 0 {
            before = gpu_memory(&device);
        }
    }
    // 120 leaked frames would be about 1000 MB.
    let grown = gpu_memory(&device).saturating_sub(before);
    assert!(grown < 300, "GPU memory grew by {grown} MB in 120 frames");
}
