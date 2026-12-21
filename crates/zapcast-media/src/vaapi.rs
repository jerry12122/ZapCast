//! Linux VA-API encode: upload NV12 frames to a VAAPI surface, then encode.
//!
//! `h264_vaapi` / `hevc_vaapi` only accept `AV_PIX_FMT_VAAPI`. Capture still
//! delivers CPU BGRA; we scale to NV12 and `av_hwframe_transfer_data` onto the GPU.
#![cfg(target_os = "linux")]

use ffmpeg_next as ff;
use std::ffi::CString;
use std::path::PathBuf;

pub struct VaapiHwContext {
    device_ref: *mut ff::ffi::AVBufferRef,
    frames_ref: *mut ff::ffi::AVBufferRef,
}

unsafe impl Send for VaapiHwContext {}

impl VaapiHwContext {
    pub fn open(width: u32, height: u32) -> Result<Self, String> {
        let mut last = "no VA-API render node".to_string();
        for node in render_nodes() {
            match Self::open_on(&node, width, height) {
                Ok(ctx) => return Ok(ctx),
                Err(e) => last = e,
            }
        }
        // Last try: let FFmpeg pick the default device.
        match Self::open_on("", width, height) {
            Ok(ctx) => Ok(ctx),
            Err(e) => Err(format!("{last}; default device: {e}")),
        }
    }

    fn open_on(device: &str, width: u32, height: u32) -> Result<Self, String> {
        unsafe {
            let mut device_ref: *mut ff::ffi::AVBufferRef = std::ptr::null_mut();
            let c_dev = if device.is_empty() {
                None
            } else {
                CString::new(device).ok()
            };
            let ptr = c_dev
                .as_ref()
                .map(|s| s.as_ptr())
                .unwrap_or(std::ptr::null());
            let ret = ff::ffi::av_hwdevice_ctx_create(
                &mut device_ref,
                ff::ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                ptr,
                std::ptr::null_mut(),
                0,
            );
            if ret < 0 || device_ref.is_null() {
                return Err(format!(
                    "VA-API device {} failed ({ret})",
                    if device.is_empty() { "default" } else { device }
                ));
            }
            let frames_ref = ff::ffi::av_hwframe_ctx_alloc(device_ref);
            if frames_ref.is_null() {
                ff::ffi::av_buffer_unref(&mut device_ref);
                return Err("av_hwframe_ctx_alloc VAAPI failed".into());
            }
            let frames = (*frames_ref).data as *mut ff::ffi::AVHWFramesContext;
            (*frames).format = ff::ffi::AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*frames).sw_format = ff::ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*frames).width = width as i32;
            (*frames).height = height as i32;
            (*frames).initial_pool_size = 8;
            let finit = ff::ffi::av_hwframe_ctx_init(frames_ref);
            if finit < 0 {
                let mut f = frames_ref;
                ff::ffi::av_buffer_unref(&mut f);
                ff::ffi::av_buffer_unref(&mut device_ref);
                return Err(format!("av_hwframe_ctx_init VAAPI failed ({finit})"));
            }
            Ok(VaapiHwContext {
                device_ref,
                frames_ref,
            })
        }
    }

    pub fn device_ref(&self) -> *mut ff::ffi::AVBufferRef {
        self.device_ref
    }

    pub fn frames_ref(&self) -> *mut ff::ffi::AVBufferRef {
        self.frames_ref
    }

    /// Copy a CPU NV12 frame onto a VAAPI surface.
    pub fn upload(&self, src: &ff::frame::Video) -> Result<ff::frame::Video, String> {
        unsafe {
            let mut hw = ff::frame::Video::empty();
            let ret = ff::ffi::av_hwframe_get_buffer(self.frames_ref, hw.as_mut_ptr(), 0);
            if ret < 0 {
                return Err(format!("av_hwframe_get_buffer failed ({ret})"));
            }
            let tret = ff::ffi::av_hwframe_transfer_data(hw.as_mut_ptr(), src.as_ptr(), 0);
            if tret < 0 {
                return Err(format!("VA-API upload failed ({tret})"));
            }
            hw.set_pts(src.pts());
            hw.set_kind(src.kind());
            Ok(hw)
        }
    }
}

impl Drop for VaapiHwContext {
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

fn render_nodes() -> Vec<String> {
    let mut nodes = Vec::new();
    if let Ok(dir) = std::fs::read_dir("/dev/dri") {
        let mut found: Vec<PathBuf> = dir
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("renderD"))
            })
            .collect();
        found.sort();
        nodes.extend(found.into_iter().map(|p| p.to_string_lossy().into_owned()));
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_render_nodes_without_panicking() {
        let _ = render_nodes();
    }

    #[test]
    fn missing_device_is_an_error_not_a_panic() {
        // Cloud CI usually has no GPU; opening VA-API must fail cleanly.
        let result = VaapiHwContext::open(320, 240);
        if result.is_ok() {
            eprintln!("VA-API device opened on this host");
        } else {
            let err = result.err().unwrap();
            assert!(!err.is_empty());
        }
    }
}
