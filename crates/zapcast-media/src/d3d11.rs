//! D3D11 helpers for the Windows GPU capture-to-encode path.
//!
//! Capture copies each DXGI or WGC texture into an owned BGRA texture. Encode
//! then uses the D3D11 Video Processor to convert and scale that texture to NV12.
//! When the hardware encoder accepts `AV_PIX_FMT_D3D11`, the NV12 texture is
//! submitted without a CPU round trip. Otherwise NV12 is mapped back (still
//! skipping BGRA readback and `swscale`).

use crate::{GpuFrame, VideoFrame};
use ffmpeg_next as ff;
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::{Arc, Mutex};
use windows::core::{Interface, IUnknown};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, DXGI_ADAPTER_DESC};
use windows::Win32::Graphics::Dxgi::Common::*;

/// Shared D3D11 device/context plus a lazily created Video Processor.
#[derive(Clone)]
pub struct GpuPipeline {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    processor: Arc<Mutex<Option<VideoProcessor>>>,
}

impl GpuPipeline {
    pub fn new(device: ID3D11Device, context: ID3D11DeviceContext) -> anyhow::Result<Self> {
        enable_multithread(&context)?;
        Ok(GpuPipeline { device, context, processor: Arc::new(Mutex::new(None)) })
    }

    pub fn from_frame(frame: &GpuFrame) -> anyhow::Result<Self> {
        Self::new(frame.device.clone(), frame.context.clone())
    }

    /// Convert a BGRA texture to a newly allocated NV12 texture.
    pub fn convert_to_nv12(
        &self,
        input: &ID3D11Texture2D,
        input_width: u32,
        input_height: u32,
        output_width: u32,
        output_height: u32,
    ) -> anyhow::Result<ID3D11Texture2D> {
        let output = create_nv12_texture(&self.device, output_width, output_height, false)?;
        self.convert_into(input, input_width, input_height, &output, output_width, output_height)?;
        Ok(output)
    }

    /// Convert BGRA into an existing NV12 texture.
    pub fn convert_into(
        &self,
        input: &ID3D11Texture2D,
        input_width: u32,
        input_height: u32,
        output: &ID3D11Texture2D,
        output_width: u32,
        output_height: u32,
    ) -> anyhow::Result<()> {
        let mut guard = self.processor.lock().unwrap();
        let needs_new = match &*guard {
            Some(p) => !p.matches(input_width, input_height, output_width, output_height),
            None => true,
        };
        if needs_new {
            log::info!(
                "d3d11: Video Processor {}x{} BGRA → {}x{} NV12",
                input_width, input_height, output_width, output_height
            );
            *guard = Some(VideoProcessor::new(
                &self.device,
                &self.context,
                input_width,
                input_height,
                output_width,
                output_height,
            )?);
        }
        guard.as_ref().unwrap().convert_into(input, output)
    }
}

/// Enable ID3D11Multithread so capture and encode threads can share the context.
pub fn enable_multithread(context: &ID3D11DeviceContext) -> anyhow::Result<()> {
    let mt: ID3D11Multithread = context.cast().map_err(|e| anyhow::anyhow!("ID3D11Multithread: {e}"))?;
    unsafe {
        let _ = mt.SetMultithreadProtected(true);
    }
    Ok(())
}

/// Capture adapter that owns a D3D11 device.
#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub name: String,
    pub vendor_id: u32,
}

/// Read the DXGI adapter behind a D3D11 device.
pub fn adapter_info(device: &ID3D11Device) -> anyhow::Result<AdapterInfo> {
    let dxgi: IDXGIDevice = device.cast().map_err(|e| anyhow::anyhow!("IDXGIDevice: {e}"))?;
    let adapter = unsafe { dxgi.GetAdapter() }.map_err(|e| anyhow::anyhow!("GetAdapter: {e}"))?;
    let desc: DXGI_ADAPTER_DESC = unsafe { adapter.GetDesc() }.map_err(|e| anyhow::anyhow!("adapter GetDesc: {e}"))?;
    let name = String::from_utf16_lossy(&desc.Description)
        .trim_end_matches('\0')
        .to_string();
    Ok(AdapterInfo { name, vendor_id: desc.VendorId })
}

/// Copy a capture texture into an owned GPU frame. Used by DXGI Desktop
/// Duplication and by Windows.Graphics.Capture.
pub fn gpu_frame_from_texture(src: &ID3D11Texture2D, width: u32, height: u32, pts_us: u64) -> anyhow::Result<crate::GpuFrame> {
    let device = unsafe { src.GetDevice() }.map_err(|e| anyhow::anyhow!("texture GetDevice: {e}"))?;
    let context = unsafe { device.GetImmediateContext() }.map_err(|e| anyhow::anyhow!("GetImmediateContext: {e}"))?;
    enable_multithread(&context)?;
    let texture = copy_bgra_texture(&device, &context, src, width, height)?;
    Ok(crate::GpuFrame { texture, device, context, width, height, pts_us })
}

/// Upload a CPU picture as a GPU frame, for the encoder's first-frame probe.
pub fn gpu_frame_from_cpu(pipeline: &GpuPipeline, frame: &VideoFrame) -> anyhow::Result<GpuFrame> {
    let texture = create_bgra_texture(&pipeline.device, frame.width, frame.height)?;
    unsafe {
        pipeline.context.UpdateSubresource(&texture, 0, None, frame.data.as_ptr().cast(), frame.stride as u32, 0);
    }
    Ok(GpuFrame { texture, device: pipeline.device.clone(), context: pipeline.context.clone(), width: frame.width, height: frame.height, pts_us: frame.pts_us })
}

/// Copy a capture texture into a new DEFAULT BGRA texture owned by the pipeline.
pub fn copy_bgra_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    src: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> anyhow::Result<ID3D11Texture2D> {
    let texture = create_bgra_texture(device, width, height)?;
    unsafe {
        context.CopyResource(&texture, src);
    }
    Ok(texture)
}

fn create_bgra_texture(device: &ID3D11Device, width: u32, height: u32) -> anyhow::Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32 | D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    unsafe {
        let mut tex = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(|e| anyhow::anyhow!("CreateTexture2D BGRA: {e}"))?;
        tex.ok_or_else(|| anyhow::anyhow!("CreateTexture2D BGRA returned None"))
    }
}

fn create_nv12_texture(device: &ID3D11Device, width: u32, height: u32, staging: bool) -> anyhow::Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if staging { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        BindFlags: if staging { 0 } else { D3D11_BIND_RENDER_TARGET.0 as u32 },
        CPUAccessFlags: if staging { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        MiscFlags: 0,
    };
    unsafe {
        let mut tex = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(|e| anyhow::anyhow!("CreateTexture2D NV12: {e}"))?;
        tex.ok_or_else(|| anyhow::anyhow!("CreateTexture2D NV12 returned None"))
    }
}

/// Read a BGRA GPU frame back to CPU memory.
pub fn gpu_frame_to_cpu(frame: &GpuFrame) -> anyhow::Result<VideoFrame> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: frame.width,
        Height: frame.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let staging = unsafe {
        let mut tex = None;
        frame.device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(|e| anyhow::anyhow!("CreateTexture2D staging: {e}"))?;
        tex.ok_or_else(|| anyhow::anyhow!("CreateTexture2D staging returned None"))?
    };
    unsafe {
        frame.context.CopyResource(&staging, &frame.texture);
    }
    let mapped = unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        frame.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(|e| anyhow::anyhow!("Map staging: {e}"))?;
        mapped
    };
    let row_pitch = mapped.RowPitch as usize;
    let row_bytes = frame.width as usize * 4;
    let mut data = Vec::with_capacity(row_bytes * frame.height as usize);
    unsafe {
        let src = mapped.pData as *const u8;
        for y in 0..frame.height as usize {
            data.extend_from_slice(std::slice::from_raw_parts(src.add(y * row_pitch), row_bytes));
        }
        frame.context.Unmap(&staging, 0);
    }
    Ok(VideoFrame { width: frame.width, height: frame.height, stride: row_bytes, data, pts_us: frame.pts_us })
}

/// Map an NV12 texture to tightly packed CPU planes (Y then interleaved UV).
pub fn read_nv12_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> anyhow::Result<Vec<u8>> {
    let staging = create_nv12_texture(device, width, height, true)?;
    unsafe {
        context.CopyResource(&staging, texture);
    }
    let mapped = unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(|e| anyhow::anyhow!("Map NV12: {e}"))?;
        mapped
    };
    let y_size = (width * height) as usize;
    let mut data = Vec::with_capacity(y_size + y_size / 2);
    unsafe {
        let src = mapped.pData as *const u8;
        let pitch = mapped.RowPitch as usize;
        for row in 0..height as usize {
            data.extend_from_slice(std::slice::from_raw_parts(src.add(row * pitch), width as usize));
        }
        let uv_base = src.add(height as usize * pitch);
        for row in 0..(height as usize / 2) {
            data.extend_from_slice(std::slice::from_raw_parts(uv_base.add(row * pitch), width as usize));
        }
        context.Unmap(&staging, 0);
    }
    Ok(data)
}

/// Probe whether this device can create a Video Processor.
pub fn check_video_processor_support(device: &ID3D11Device) -> Result<(), String> {
    let video_device: ID3D11VideoDevice = device.cast().map_err(|e| format!("ID3D11VideoDevice unavailable: {e}"))?;
    let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
        InputWidth: 1280,
        InputHeight: 720,
        OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
        OutputWidth: 1280,
        OutputHeight: 720,
        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    };
    unsafe {
        video_device.CreateVideoProcessorEnumerator(&content_desc).map_err(|e| format!("Video Processor not supported: {e}"))?;
    }
    Ok(())
}

struct VideoProcessor {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    enumerator: ID3D11VideoProcessorEnumerator,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
}

impl VideoProcessor {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        input_width: u32,
        input_height: u32,
        output_width: u32,
        output_height: u32,
    ) -> anyhow::Result<Self> {
        let video_device: ID3D11VideoDevice = device.cast().map_err(|e| anyhow::anyhow!("ID3D11VideoDevice: {e}"))?;
        let video_context: ID3D11VideoContext = context.cast().map_err(|e| anyhow::anyhow!("ID3D11VideoContext: {e}"))?;
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            InputWidth: input_width,
            InputHeight: input_height,
            OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            OutputWidth: output_width,
            OutputHeight: output_height,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc).map_err(|e| anyhow::anyhow!("CreateVideoProcessorEnumerator: {e}"))? };
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0).map_err(|e| anyhow::anyhow!("CreateVideoProcessor: {e}"))? };

        let input_cs = color_space(true);
        let output_cs = color_space(false);
        unsafe {
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &input_cs);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &output_cs);
        }

        Ok(VideoProcessor {
            video_device,
            video_context,
            processor,
            enumerator,
            input_width,
            input_height,
            output_width,
            output_height,
        })
    }

    fn convert_into(&self, input: &ID3D11Texture2D, output: &ID3D11Texture2D) -> anyhow::Result<()> {
        let input_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let input_view = unsafe {
            let mut view = None;
            self.video_device
                .CreateVideoProcessorInputView(input, &self.enumerator, &input_view_desc, Some(&mut view))
                .map_err(|e| anyhow::anyhow!("CreateVideoProcessorInputView: {e}"))?;
            view.ok_or_else(|| anyhow::anyhow!("CreateVideoProcessorInputView returned None"))?
        };
        let output_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let output_view = unsafe {
            let mut view = None;
            self.video_device
                .CreateVideoProcessorOutputView(output, &self.enumerator, &output_view_desc, Some(&mut view))
                .map_err(|e| anyhow::anyhow!("CreateVideoProcessorOutputView: {e}"))?;
            view.ok_or_else(|| anyhow::anyhow!("CreateVideoProcessorOutputView returned None"))?
        };

        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(input_view)),
            ppFutureSurfaces: ptr::null_mut(),
            ppPastSurfacesRight: ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: ptr::null_mut(),
        };
        let done = unsafe { self.video_context.VideoProcessorBlt(&self.processor, &output_view, 0, std::slice::from_ref(&stream)) };
        // The struct does not release its views. A leaked view keeps the whole input
        // picture in GPU memory, about 15 MB per frame at 1440p.
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        done.map_err(|e| anyhow::anyhow!("VideoProcessorBlt: {e}"))
    }

    fn matches(&self, input_w: u32, input_h: u32, output_w: u32, output_h: u32) -> bool {
        self.input_width == input_w && self.input_height == input_h && self.output_width == output_w && self.output_height == output_h
    }
}

/// Pack `D3D11_VIDEO_PROCESSOR_COLOR_SPACE` bits: BT.601 (matrix bit 0), the same as
/// the CPU path, so both look alike on every viewer.
fn color_space(full_range: bool) -> D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
    let rgb_range = if full_range { 0 } else { 1 };
    let nominal = if full_range { D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255 } else { D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235 };
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (rgb_range << 1) | ((nominal.0 as u32) << 4) }
}

/// FFmpeg D3D11VA device + NV12 frames pool wrapping an existing capture device.
pub struct D3d11HwContext {
    device_ref: *mut ff::ffi::AVBufferRef,
    frames_ref: *mut ff::ffi::AVBufferRef,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for D3d11HwContext {}

#[repr(C)]
struct Avd3d11vaDeviceContext {
    device: *mut std::ffi::c_void,
    device_context: *mut std::ffi::c_void,
    video_device: *mut std::ffi::c_void,
    video_context: *mut std::ffi::c_void,
    lock: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
    unlock: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
    lock_ctx: *mut std::ffi::c_void,
}

impl D3d11HwContext {
    pub fn new(pipeline: &GpuPipeline, width: u32, height: u32) -> anyhow::Result<Self> {
        unsafe {
            let device_ref = ff::ffi::av_hwdevice_ctx_alloc(ff::ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA);
            anyhow::ensure!(!device_ref.is_null(), "av_hwdevice_ctx_alloc D3D11VA failed");
            let hwctx = (*((*device_ref).data as *mut ff::ffi::AVHWDeviceContext)).hwctx as *mut Avd3d11vaDeviceContext;
            anyhow::ensure!(!hwctx.is_null(), "D3D11VA hwctx is null");

            add_ref(pipeline.device.as_raw());
            add_ref(pipeline.context.as_raw());
            (*hwctx).device = pipeline.device.as_raw();
            (*hwctx).device_context = pipeline.context.as_raw();

            let init = ff::ffi::av_hwdevice_ctx_init(device_ref);
            if init < 0 {
                let mut d = device_ref;
                ff::ffi::av_buffer_unref(&mut d);
                anyhow::bail!("av_hwdevice_ctx_init D3D11VA failed: {init}");
            }

            let frames_ref = ff::ffi::av_hwframe_ctx_alloc(device_ref);
            if frames_ref.is_null() {
                let mut d = device_ref;
                ff::ffi::av_buffer_unref(&mut d);
                anyhow::bail!("av_hwframe_ctx_alloc failed");
            }
            let frames = (*frames_ref).data as *mut ff::ffi::AVHWFramesContext;
            (*frames).format = ff::ffi::AVPixelFormat::AV_PIX_FMT_D3D11;
            (*frames).sw_format = ff::ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*frames).width = width as i32;
            (*frames).height = height as i32;
            // 0 allocates individual textures so CopyResource can target them directly.
            (*frames).initial_pool_size = 0;
            let finit = ff::ffi::av_hwframe_ctx_init(frames_ref);
            if finit < 0 {
                let mut f = frames_ref;
                let mut d = device_ref;
                ff::ffi::av_buffer_unref(&mut f);
                ff::ffi::av_buffer_unref(&mut d);
                anyhow::bail!("av_hwframe_ctx_init D3D11 NV12 failed: {finit}");
            }
            Ok(D3d11HwContext { device_ref, frames_ref, width, height })
        }
    }

    pub fn frames_ref(&self) -> *mut ff::ffi::AVBufferRef {
        self.frames_ref
    }

    pub fn device_ref(&self) -> *mut ff::ffi::AVBufferRef {
        self.device_ref
    }

    /// Allocate a D3D11 NV12 frame from the pool and copy `nv12` into it.
    pub fn wrap_nv12_texture(&self, pipeline: &GpuPipeline, nv12: &ID3D11Texture2D, pts_us: u64, force_key: bool) -> anyhow::Result<ff::frame::Video> {
        unsafe {
            let mut hw = ff::frame::Video::empty();
            let rc = ff::ffi::av_hwframe_get_buffer(self.frames_ref, hw.as_mut_ptr(), 0);
            anyhow::ensure!(rc == 0, "av_hwframe_get_buffer failed: {rc}");
            let dst_ptr = (*hw.as_ptr()).data[0] as *mut std::ffi::c_void;
            anyhow::ensure!(!dst_ptr.is_null(), "D3D11 frame texture is null");
            let dst = ID3D11Texture2D::from_raw_borrowed(&dst_ptr).ok_or_else(|| anyhow::anyhow!("borrow D3D11 frame texture"))?;
            pipeline.context.CopyResource(dst, nv12);
            hw.set_pts(Some(pts_us as i64));
            if force_key {
                hw.set_kind(ff::picture::Type::I);
            } else {
                hw.set_kind(ff::picture::Type::None);
            }
            Ok(hw)
        }
    }
}

impl Drop for D3d11HwContext {
    fn drop(&mut self) {
        unsafe {
            if !self.frames_ref.is_null() {
                ff::ffi::av_buffer_unref(&mut self.frames_ref);
            }
            if !self.device_ref.is_null() {
                ff::ffi::av_buffer_unref(&mut self.device_ref);
            }
        }
    }
}

unsafe fn add_ref(ptr: *mut std::ffi::c_void) {
    if ptr.is_null() {
        return;
    }
    if let Some(unk) = IUnknown::from_raw_borrowed(&ptr) {
        std::mem::forget(unk.clone());
    }
}
