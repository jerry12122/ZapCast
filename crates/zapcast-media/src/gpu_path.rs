//! Platform-neutral decisions for the Windows GPU capture-to-encode path.
//!
//! The actual D3D11 work lives behind `cfg(windows)`. These helpers stay
//! available on every OS so fallback reasons can be unit-tested on Linux CI.

use crate::GpuPathStatus;

/// Inputs that decide whether the GPU path should be attempted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuPathRequest {
    pub windows: bool,
    pub allow_hardware: bool,
    pub test_pattern: bool,
    pub hardware_encoder: bool,
    pub capture_delivered_gpu: bool,
    pub video_processor_ok: bool,
    /// Diagnostics encoder probe: no capture is running, so a CPU fallback here
    /// is not evidence that a live cast delivered CPU frames.
    pub probe: bool,
}

/// PCI vendor IDs used to detect hybrid-GPU capture/encode mismatches.
pub const VENDOR_NVIDIA: u32 = 0x10DE;
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_AMD_ALT: u32 = 0x1022;
pub const VENDOR_INTEL: u32 = 0x8086;

/// Whether a hardware encoder can consume D3D11 frames from this capture adapter.
/// `None` means the encoder picks its own device (Media Foundation) and should be tried.
pub fn d3d11_frames_compatible(
    encoder_vendor: zapcast_core::codec::Vendor,
    adapter_vendor_id: u32,
) -> Option<bool> {
    use zapcast_core::codec::Vendor;
    match encoder_vendor {
        Vendor::Nvidia => Some(adapter_vendor_id == VENDOR_NVIDIA),
        Vendor::Amd => Some(adapter_vendor_id == VENDOR_AMD || adapter_vendor_id == VENDOR_AMD_ALT),
        Vendor::Intel => Some(adapter_vendor_id == VENDOR_INTEL),
        Vendor::MediaFoundation => None,
        Vendor::Apple | Vendor::Vaapi | Vendor::Software => Some(false),
    }
}

/// Decide whether the active pipeline can use GPU zero-copy, and why not.
pub fn decide_gpu_path(req: GpuPathRequest) -> GpuPathStatus {
    if !req.windows {
        return GpuPathStatus::Fallback("not Windows".into());
    }
    if req.probe {
        return GpuPathStatus::Fallback("encoder probe (no capture pipeline)".into());
    }
    if req.test_pattern {
        return GpuPathStatus::Fallback("test pattern uses CPU frames".into());
    }
    if !req.allow_hardware {
        return GpuPathStatus::Fallback("hardware encoding disabled".into());
    }
    if !req.hardware_encoder {
        return GpuPathStatus::Fallback("software encoder selected".into());
    }
    if !req.capture_delivered_gpu {
        return GpuPathStatus::Fallback("capture delivered CPU frames".into());
    }
    if !req.video_processor_ok {
        return GpuPathStatus::Fallback("D3D11 Video Processor unavailable".into());
    }
    GpuPathStatus::Active {
        detail: "zero-copy".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> GpuPathRequest {
        GpuPathRequest {
            windows: true,
            allow_hardware: true,
            test_pattern: false,
            hardware_encoder: true,
            capture_delivered_gpu: true,
            video_processor_ok: true,
            probe: false,
        }
    }

    #[test]
    fn gpu_path_active_when_all_conditions_met() {
        assert_eq!(
            decide_gpu_path(base()),
            GpuPathStatus::Active {
                detail: "zero-copy".into()
            }
        );
    }

    #[test]
    fn fallback_reasons_are_specific() {
        let mut r = base();
        r.windows = false;
        assert_eq!(
            decide_gpu_path(r),
            GpuPathStatus::Fallback("not Windows".into())
        );

        let mut r = base();
        r.test_pattern = true;
        assert!(
            matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("test pattern"))
        );

        let mut r = base();
        r.allow_hardware = false;
        assert!(matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("disabled")));

        let mut r = base();
        r.hardware_encoder = false;
        assert!(matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("software")));

        let mut r = base();
        r.capture_delivered_gpu = false;
        assert!(
            matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("CPU frames"))
        );

        let mut r = base();
        r.video_processor_ok = false;
        assert!(
            matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("Video Processor"))
        );

        let mut r = base();
        r.probe = true;
        r.capture_delivered_gpu = false;
        assert!(matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("probe")));
        assert!(
            !matches!(decide_gpu_path(r), GpuPathStatus::Fallback(s) if s.contains("capture delivered CPU frames"))
        );
    }

    #[test]
    fn hybrid_gpu_adapter_mismatch_is_detected() {
        use zapcast_core::codec::Vendor;
        assert_eq!(
            d3d11_frames_compatible(Vendor::Nvidia, VENDOR_NVIDIA),
            Some(true)
        );
        assert_eq!(
            d3d11_frames_compatible(Vendor::Nvidia, VENDOR_INTEL),
            Some(false)
        );
        assert_eq!(
            d3d11_frames_compatible(Vendor::Intel, VENDOR_INTEL),
            Some(true)
        );
        assert_eq!(d3d11_frames_compatible(Vendor::Amd, VENDOR_AMD), Some(true));
        assert_eq!(
            d3d11_frames_compatible(Vendor::MediaFoundation, VENDOR_INTEL),
            None
        );
        assert_eq!(
            d3d11_frames_compatible(Vendor::Software, VENDOR_NVIDIA),
            Some(false)
        );
    }
}
