//! DXGI Desktop Duplication for full-monitor capture on Windows.
//!
//! DXGI is lower latency than WGC for a whole monitor and exposes pointer
//! position, visibility and shape, which the cursor overlay channel needs.
//! Callers fall back to WGC when duplication cannot start or stays lost.
//!
//! When the encoder asks for GPU frames, the desktop texture is copied on the
//! GPU before `ReleaseFrame`. Baking the cursor still uses the CPU path because
//! `blend_cursor` needs pixels.
//!
//! Bindings follow the `windows` 0.61 crate: out-parameters are raw pointers.

#![cfg(windows)]

use crate::cursor_shape::{convert_masked_color, convert_monochrome, copy_color};
use crate::{CapturedFrame, GpuFrame, VideoFrame};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_MORE_DATA,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_DESC, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use zapcast_core::cursor::{CursorPosition, CursorShape};

#[derive(Debug)]
pub enum DxgiError {
    AccessLost,
    Timeout,
    InitFailed(String),
    Other(String),
}

impl std::fmt::Display for DxgiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DxgiError::AccessLost => write!(f, "DXGI_ERROR_ACCESS_LOST"),
            DxgiError::Timeout => write!(f, "DXGI_ERROR_WAIT_TIMEOUT"),
            DxgiError::InitFailed(e) => write!(f, "DXGI init failed: {e}"),
            DxgiError::Other(e) => write!(f, "DXGI error: {e}"),
        }
    }
}

impl std::error::Error for DxgiError {}

pub struct DxgiCursor {
    pub position: CursorPosition,
    pub shape: Option<CursorShape>,
}

pub struct DxgiCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    last_frame: Option<VideoFrame>,
    last_gpu: Option<GpuFrame>,
    last_shape_id: u64,
    last_shape: Option<CursorShape>,
    last_position: CursorPosition,
    last_full_shape_at: Instant,
    pointer_shape_buffer: Vec<u8>,
    /// Raw `HMONITOR` bits so the capture struct stays usable if moved.
    hmonitor: usize,
    frame_held: bool,
}

/// Resend the full cursor bitmap this often so a lost UDP shape packet recovers.
const FULL_SHAPE_INTERVAL: Duration = Duration::from_secs(1);

impl DxgiCapture {
    /// Duplicate the DXGI output whose `DXGI_OUTPUT_DESC.Monitor` matches `hmonitor`.
    /// `hmonitor` comes from the same `Monitor::enumerate()` list the UI uses.
    pub fn new(hmonitor: usize) -> Result<Self, DxgiError> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| DxgiError::InitFailed(format!("CreateDXGIFactory1: {e}")))?;
            let (adapter, output) = output_for_hmonitor(&factory, HMONITOR(hmonitor as *mut _))?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| DxgiError::InitFailed(format!("IDXGIOutput1: {e}")))?;

            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device as *mut _),
                None,
                Some(&mut context as *mut _),
            )
            .map_err(|e| DxgiError::InitFailed(format!("D3D11CreateDevice: {e}")))?;
            let device = device.ok_or_else(|| DxgiError::InitFailed("no D3D11 device".into()))?;
            let context =
                context.ok_or_else(|| DxgiError::InitFailed("no D3D11 context".into()))?;
            if let Err(e) = crate::d3d11::enable_multithread(&context) {
                log::debug!("DXGI: ID3D11Multithread unavailable ({e})");
            }

            let duplication = output1.DuplicateOutput(&device).map_err(|e| {
                if e.code() == DXGI_ERROR_ACCESS_LOST {
                    DxgiError::AccessLost
                } else {
                    DxgiError::InitFailed(format!("DuplicateOutput: {e}"))
                }
            })?;
            let desc: DXGI_OUTDUPL_DESC = duplication.GetDesc();
            if desc.ModeDesc.Width == 0 || desc.ModeDesc.Height == 0 {
                return Err(DxgiError::InitFailed(
                    "desktop duplication reported an empty mode".into(),
                ));
            }
            // Duplication hands out the panel's own unrotated picture, so a portrait
            // screen would arrive lying on its side. WGC delivers it upright.
            if !matches!(desc.Rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED) {
                return Err(DxgiError::InitFailed("the screen is rotated".into()));
            }
            Ok(DxgiCapture {
                device,
                context,
                duplication,
                staging: None,
                last_frame: None,
                last_gpu: None,
                last_shape_id: 0,
                last_shape: None,
                last_position: CursorPosition {
                    x: 0,
                    y: 0,
                    visible: false,
                },
                last_full_shape_at: Instant::now() - FULL_SHAPE_INTERVAL,
                pointer_shape_buffer: vec![0u8; 256 * 256 * 4],
                hmonitor,
                frame_held: false,
            })
        }
    }

    pub fn acquire_frame(
        &mut self,
        timeout_ms: u32,
        want_cursor: bool,
    ) -> Result<(VideoFrame, Option<DxgiCursor>), DxgiError> {
        match self.acquire_captured_frame(timeout_ms, want_cursor, false)? {
            (CapturedFrame::Cpu(frame), cursor) => Ok((frame, cursor)),
            (CapturedFrame::Gpu(_), _) => Err(DxgiError::Other("CPU acquire returned a GPU frame".into())),
        }
    }

    /// Acquire the next desktop image. `want_gpu` copies the D3D11 texture on
    /// the GPU; a copy failure falls back to the CPU staging path.
    pub fn acquire_captured_frame(
        &mut self,
        timeout_ms: u32,
        want_cursor: bool,
        want_gpu: bool,
    ) -> Result<(CapturedFrame, Option<DxgiCursor>), DxgiError> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
            // Poll instead of passing the timeout on: AcquireNextFrame holds the device
            // lock while it waits, and every GPU call of the encoder then queues behind
            // it. On a still screen that made one encode take 300 ms instead of 3.
            while let Err(e) = self.duplication.AcquireNextFrame(
                0,
                &mut frame_info as *mut _,
                &mut resource as *mut _,
            ) {
                if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    if Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    return Err(DxgiError::Timeout);
                }
                if e.code() == DXGI_ERROR_ACCESS_LOST {
                    return Err(DxgiError::AccessLost);
                }
                return Err(DxgiError::Other(format!("AcquireNextFrame: {e}")));
            }
            self.frame_held = true;
            let result = self.copy_acquired_captured(&frame_info, resource, want_cursor, want_gpu);
            let _ = self.duplication.ReleaseFrame();
            self.frame_held = false;
            result
        }
    }

    fn copy_acquired_captured(
        &mut self,
        frame_info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<IDXGIResource>,
        want_cursor: bool,
        want_gpu: bool,
    ) -> Result<(CapturedFrame, Option<DxgiCursor>), DxgiError> {
        let cursor = if want_cursor {
            Some(self.read_cursor(frame_info)?)
        } else {
            None
        };
        // LastPresentTime == 0 means only the pointer moved. Reuse the last desktop image.
        if frame_info.LastPresentTime == 0 {
            if want_gpu {
                if let Some(prev) = &self.last_gpu {
                    let mut gpu = prev.clone();
                    gpu.pts_us = zapcast_core::now_us();
                    return Ok((CapturedFrame::Gpu(gpu), cursor));
                }
            } else if let Some(prev) = &self.last_frame {
                let mut frame = prev.clone();
                frame.pts_us = zapcast_core::now_us();
                return Ok((CapturedFrame::Cpu(frame), cursor));
            }
        }
        if want_gpu {
            match self.copy_desktop_gpu(resource.clone()) {
                Ok(gpu) => {
                    self.last_gpu = Some(gpu.clone());
                    self.last_frame = None;
                    return Ok((CapturedFrame::Gpu(gpu), cursor));
                }
                Err(e) => log::warn!("DXGI: GPU texture copy failed, falling back to CPU: {e}"),
            }
        }
        let frame = self.copy_desktop(resource)?;
        self.last_frame = Some(frame.clone());
        self.last_gpu = None;
        Ok((CapturedFrame::Cpu(frame), cursor))
    }

    fn copy_desktop_gpu(&self, resource: Option<IDXGIResource>) -> Result<GpuFrame, DxgiError> {
        let resource = resource.ok_or_else(|| DxgiError::Other("no desktop resource".into()))?;
        let texture: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| DxgiError::Other(format!("texture cast: {e}")))?;
        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut tex_desc as *mut _) };
        crate::d3d11::gpu_frame_from_texture(&texture, tex_desc.Width, tex_desc.Height, zapcast_core::now_us())
            .map_err(|e| DxgiError::Other(format!("GPU copy: {e}")))
    }

    fn copy_desktop(&mut self, resource: Option<IDXGIResource>) -> Result<VideoFrame, DxgiError> {
        unsafe {
            let resource =
                resource.ok_or_else(|| DxgiError::Other("no desktop resource".into()))?;
            let texture: ID3D11Texture2D = resource
                .cast()
                .map_err(|e| DxgiError::Other(format!("texture cast: {e}")))?;
            let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut tex_desc as *mut _);
            let staging = self.get_or_create_staging(&tex_desc)?;
            self.context.CopyResource(&staging, &texture);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped as *mut _))
                .map_err(|e| DxgiError::Other(format!("Map: {e}")))?;

            let (w, h) = (tex_desc.Width, tex_desc.Height);
            let row_pitch = mapped.RowPitch as usize;
            let stride = w as usize * 4;
            let mut data = vec![0u8; stride * h as usize];
            if !mapped.pData.is_null() {
                for y in 0..h as usize {
                    let src = std::slice::from_raw_parts(
                        (mapped.pData as *const u8).add(y * row_pitch),
                        stride.min(row_pitch),
                    );
                    data[y * stride..y * stride + src.len()].copy_from_slice(src);
                }
            }
            self.context.Unmap(&staging, 0);
            Ok(VideoFrame {
                width: w,
                height: h,
                stride,
                data,
                pts_us: zapcast_core::now_us(),
            })
        }
    }

    fn get_or_create_staging(
        &mut self,
        desc: &D3D11_TEXTURE2D_DESC,
    ) -> Result<ID3D11Texture2D, DxgiError> {
        if let Some(ref staging) = self.staging {
            let mut existing = D3D11_TEXTURE2D_DESC::default();
            unsafe { staging.GetDesc(&mut existing as *mut _) };
            if existing.Width == desc.Width && existing.Height == desc.Height {
                return Ok(staging.clone());
            }
        }
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe {
            self.device
                .CreateTexture2D(
                    &staging_desc as *const _,
                    None,
                    Some(&mut staging as *mut Option<ID3D11Texture2D>),
                )
                .map_err(|e| DxgiError::Other(format!("CreateTexture2D: {e}")))?;
        }
        let staging = staging.ok_or_else(|| DxgiError::Other("no staging texture".into()))?;
        self.staging = Some(staging.clone());
        Ok(staging)
    }

    fn read_cursor(
        &mut self,
        frame_info: &DXGI_OUTDUPL_FRAME_INFO,
    ) -> Result<DxgiCursor, DxgiError> {
        let visible = frame_info.PointerPosition.Visible.as_bool();
        let position = CursorPosition {
            x: frame_info.PointerPosition.Position.x,
            y: frame_info.PointerPosition.Position.y,
            visible,
        };
        self.last_position = position;
        let mut shape = if frame_info.PointerShapeBufferSize > 0 {
            self.read_shape(frame_info.PointerShapeBufferSize)
        } else {
            self.last_shape.as_ref().map(|s| {
                CursorShape::reference(s.shape_id, s.width, s.height, s.hotspot_x, s.hotspot_y)
            })
        };
        if self.last_full_shape_at.elapsed() >= FULL_SHAPE_INTERVAL {
            if let Some(full) = self.last_shape.clone() {
                shape = Some(full);
                self.last_full_shape_at = Instant::now();
            }
        } else if shape.as_ref().is_some_and(|s| !s.is_reference()) {
            self.last_full_shape_at = Instant::now();
        }
        Ok(DxgiCursor { position, shape })
    }

    /// Read the pointer bitmap. Shape failures keep the last good shape so a
    /// transient `GetFramePointerShape` error does not tear down duplication.
    fn read_shape(&mut self, buffer_size: u32) -> Option<CursorShape> {
        if buffer_size as usize > self.pointer_shape_buffer.len() {
            self.pointer_shape_buffer.resize(buffer_size as usize, 0);
        }
        let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        let mut required = 0u32;
        let mut attempts = 0u8;
        loop {
            attempts += 1;
            let result = unsafe {
                self.duplication.GetFramePointerShape(
                    self.pointer_shape_buffer.len() as u32,
                    self.pointer_shape_buffer.as_mut_ptr() as *mut _,
                    &mut required as *mut _,
                    &mut shape_info as *mut _,
                )
            };
            match result {
                Ok(()) => break,
                Err(e) if e.code() == DXGI_ERROR_MORE_DATA && attempts < 4 => {
                    let need = (required as usize)
                        .max(self.pointer_shape_buffer.len().saturating_mul(2))
                        .max(1);
                    self.pointer_shape_buffer.resize(need, 0);
                }
                Err(e) => {
                    log::debug!("GetFramePointerShape: {e}");
                    return self.last_shape.clone();
                }
            }
        }
        let used = required.min(self.pointer_shape_buffer.len() as u32) as usize;
        let raw = &self.pointer_shape_buffer[..used];
        let kind = shape_info.Type as i32;
        let (pixels, height) = if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 {
            (
                convert_monochrome(shape_info.Width, shape_info.Height, shape_info.Pitch, raw),
                shape_info.Height / 2,
            )
        } else if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 {
            (
                copy_color(shape_info.Width, shape_info.Height, shape_info.Pitch, raw),
                shape_info.Height,
            )
        } else if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 {
            (
                convert_masked_color(shape_info.Width, shape_info.Height, shape_info.Pitch, raw),
                shape_info.Height,
            )
        } else {
            return self.last_shape.clone();
        };
        if height == 0 || shape_info.Width == 0 {
            return self.last_shape.clone();
        }
        let hotspot_x = shape_info.HotSpot.x.max(0) as u32;
        let hotspot_y = shape_info.HotSpot.y.max(0) as u32;
        let shape = CursorShape::new(shape_info.Width, height, hotspot_x, hotspot_y, pixels);
        let out = if shape.shape_id == self.last_shape_id {
            CursorShape::reference(
                shape.shape_id,
                shape.width,
                shape.height,
                shape.hotspot_x,
                shape.hotspot_y,
            )
        } else {
            self.last_shape_id = shape.shape_id;
            self.last_shape = Some(shape.clone());
            shape
        };
        Some(out)
    }

    pub fn last_shape(&self) -> Option<&CursorShape> {
        self.last_shape.as_ref()
    }

    /// Full cursor update for a still desktop, so a dropped shape packet recovers
    /// even when DXGI reports no new pointer frame.
    pub fn overlay_keepalive(&mut self) -> Option<DxgiCursor> {
        if self.last_full_shape_at.elapsed() < FULL_SHAPE_INTERVAL {
            return None;
        }
        let shape = self.last_shape.clone()?;
        self.last_full_shape_at = Instant::now();
        Some(DxgiCursor {
            position: self.last_position,
            shape: Some(shape),
        })
    }

    pub fn reacquire(&mut self) -> Result<(), DxgiError> {
        if self.frame_held {
            unsafe {
                let _ = self.duplication.ReleaseFrame();
            }
            self.frame_held = false;
        }
        *self = Self::new(self.hmonitor)?;
        Ok(())
    }
}

impl Drop for DxgiCapture {
    fn drop(&mut self) {
        if self.frame_held {
            unsafe {
                let _ = self.duplication.ReleaseFrame();
            }
        }
    }
}

fn output_for_hmonitor(
    factory: &IDXGIFactory1,
    hmonitor: HMONITOR,
) -> Result<(IDXGIAdapter1, IDXGIOutput), DxgiError> {
    unsafe {
        for adapter_i in 0.. {
            let adapter = match factory.EnumAdapters1(adapter_i) {
                Ok(a) => a,
                Err(_) => break,
            };
            for output_i in 0.. {
                let output = match adapter.EnumOutputs(output_i) {
                    Ok(o) => o,
                    Err(_) => break,
                };
                let desc = output
                    .GetDesc()
                    .map_err(|e| DxgiError::InitFailed(format!("output desc: {e}")))?;
                if desc.Monitor == hmonitor {
                    return Ok((adapter, output));
                }
            }
        }
        Err(DxgiError::InitFailed(
            "no DXGI output matches the selected monitor".into(),
        ))
    }
}
