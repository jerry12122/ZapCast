//! WASAPI Process Loopback (Windows 10 2004 / build 19041+).
//!
//! Captures only the target process tree. UWP / Store windows whose PID is
//! ApplicationFrameHost.exe are remapped to the CoreWindow child process.
use crate::audio::AudioChunk;
use crate::loopback::Feed;
use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::{Interface, Ref, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, BLOB, COINIT_MULTITHREADED};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW, GetWindowThreadProcessId};

const VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK: &str = "VAD\\Process_Loopback";
const REFTIMES_PER_SEC: i64 = 10_000_000;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
}

/// Real Windows build from RtlGetVersion (GetVersionExW lies without a manifest).
pub fn os_build() -> Option<u32> {
    unsafe {
        let mut info: OSVERSIONINFOW = std::mem::zeroed();
        info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        if RtlGetVersion(&mut info) >= 0 {
            Some(info.dwBuildNumber)
        } else {
            None
        }
    }
}

fn process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

struct ChildSearch {
    host_pid: u32,
    found: u32,
}

unsafe extern "system" fn enum_child(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let search = &mut *(lparam.0 as *mut ChildSearch);
    let mut class = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut class);
    if n > 0 {
        let name = String::from_utf16_lossy(&class[..n as usize]);
        if name == "Windows.UI.Core.CoreWindow" {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && pid != search.host_pid {
                search.found = pid;
                return windows::core::BOOL(0);
            }
        }
    }
    windows::core::BOOL(1)
}

/// Result of mapping a window PID onto the process that should be captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedCapturePid {
    pub pid: u32,
    /// True when the audio process could not be confirmed: the image path
    /// could not be read, or the PID is ApplicationFrameHost.exe and no
    /// CoreWindow child was found. Silence fallback is allowed only then.
    pub unresolved: bool,
}

/// If `pid` is ApplicationFrameHost.exe, return the hosted UWP app PID.
pub fn resolve_capture_pid(pid: u32, hwnd: Option<u64>) -> ResolvedCapturePid {
    let Some(path) = process_image_path(pid) else {
        log::warn!("audio capture: could not read image path for window PID {pid}; silence fallback is allowed");
        return ResolvedCapturePid { pid, unresolved: true };
    };
    if !crate::audio::is_application_frame_host(&path) {
        return ResolvedCapturePid { pid, unresolved: false };
    }
    let Some(raw) = hwnd.filter(|h| *h != 0) else {
        log::warn!("audio capture: window PID {pid} is ApplicationFrameHost.exe but no HWND was given; process loopback may be silent");
        return ResolvedCapturePid { pid, unresolved: true };
    };
    let mut search = ChildSearch { host_pid: pid, found: 0 };
    unsafe {
        let _ = EnumChildWindows(Some(HWND(raw as *mut _)), Some(enum_child), LPARAM(&mut search as *mut _ as isize));
    }
    if search.found != 0 {
        log::info!("audio capture: ApplicationFrameHost PID {pid} remapped to UWP app PID {}", search.found);
        ResolvedCapturePid { pid: search.found, unresolved: false }
    } else {
        log::warn!("audio capture: ApplicationFrameHost PID {pid} has no CoreWindow child; process loopback may be silent");
        ResolvedCapturePid { pid, unresolved: true }
    }
}

#[windows::core::implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationHandler {
    done: Mutex<Option<std::sync::mpsc::Sender<windows::core::Result<IAudioClient>>>>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(&self, operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let result = (|| {
            let op = operation.ok()?;
            unsafe {
                let mut activate_result = windows::core::HRESULT(0);
                let mut activated: Option<windows::core::IUnknown> = None;
                op.GetActivateResult(&mut activate_result, &mut activated)?;
                activate_result.ok()?;
                let unk = activated.ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(0x80004003u32 as i32)))?;
                unk.cast::<IAudioClient>()
            }
        })();
        if let Some(tx) = self.done.lock().unwrap().take() {
            let _ = tx.send(result);
        }
        Ok(())
    }
}

/// Start process loopback on a background thread. Returns the stop flag once
/// capture is running, or an error if activation failed.
pub fn try_start(tx: Sender<AudioChunk>, pid: u32) -> anyhow::Result<Arc<AtomicBool>> {
    if os_build().is_some_and(|b| b < crate::audio::PROCESS_LOOPBACK_MIN_BUILD) {
        anyhow::bail!("Windows build does not support WASAPI Process Loopback");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
    std::thread::Builder::new().name("audio-process-loopback".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        match activate_and_capture(tx, pid, st, &ready_tx) {
            Ok(()) => {}
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }
        unsafe {
            CoUninitialize();
        }
    })?;
    ready_rx.recv()??;
    Ok(stop)
}

fn activate_client(pid: u32) -> anyhow::Result<IAudioClient> {
    let mut activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: Default::default(),
    };
    activation_params.Anonymous.ProcessLoopbackParams.TargetProcessId = pid;
    activation_params.Anonymous.ProcessLoopbackParams.ProcessLoopbackMode = PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;

    let mut prop = PROPVARIANT::default();
    unsafe {
        let inner = &mut *prop.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &mut activation_params as *mut _ as *mut u8,
        };
    }

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler { done: Mutex::new(Some(done_tx)) }.into();
    let device_id = HSTRING::from(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK);
    unsafe {
        ActivateAudioInterfaceAsync(PCWSTR(device_id.as_ptr()), &IAudioClient::IID, Some(&prop), &handler)?;
    }
    match done_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(e)) => anyhow::bail!("ActivateAudioInterfaceAsync failed: {e}"),
        Err(_) => anyhow::bail!("timeout waiting for process loopback activation"),
    }
}

fn activate_and_capture(tx: Sender<AudioChunk>, pid: u32, stop: Arc<AtomicBool>, ready: &Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let audio_client = activate_client(pid)?;
    unsafe {
        let mix_format = audio_client.GetMixFormat()?;
        anyhow::ensure!(!mix_format.is_null(), "process loopback returned a null mix format");
        let format = &*mix_format;
        let sample_rate = format.nSamplesPerSec;
        let channels = format.nChannels as usize;
        let bits_per_sample = format.wBitsPerSample;
        let block_align = format.nBlockAlign as usize;
        let is_float = if format.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
            true
        } else if format.wFormatTag == WAVE_FORMAT_EXTENSIBLE && format.cbSize >= 22 {
            let sub = std::ptr::addr_of!((*(mix_format as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned();
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            false
        };
        log::debug!("process loopback format: {sample_rate} Hz, {channels} ch, {bits_per_sample} bits, float={is_float}");

        audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, REFTIMES_PER_SEC / 10, 0, mix_format, None)?;
        CoTaskMemFree(Some(mix_format as *const _));

        let capture_client: IAudioCaptureClient = audio_client.GetService()?;
        audio_client.Start()?;
        let _ = ready.send(Ok(()));

        let mut feed = Feed::new(sample_rate, channels, tx);
        let mut sample_buf = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            loop {
                let mut buffer: *mut u8 = std::ptr::null_mut();
                let mut frames_available = 0u32;
                let mut flags = 0u32;
                match capture_client.GetBuffer(&mut buffer, &mut frames_available, &mut flags, None, None) {
                    Ok(()) => {
                        if frames_available == 0 {
                            break;
                        }
                        sample_buf.clear();
                        let frames = frames_available as usize;
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || buffer.is_null() {
                            sample_buf.resize(frames * channels, 0.0);
                        } else {
                            let bytes = frames * block_align;
                            let data = std::slice::from_raw_parts(buffer, bytes);
                            if is_float && bits_per_sample == 32 {
                                let samples = std::slice::from_raw_parts(data.as_ptr() as *const f32, frames * channels);
                                sample_buf.extend_from_slice(samples);
                            } else if bits_per_sample == 16 {
                                let samples = std::slice::from_raw_parts(data.as_ptr() as *const i16, frames * channels);
                                sample_buf.extend(samples.iter().map(|s| *s as f32 / 32768.0));
                            } else if bits_per_sample == 32 {
                                let samples = std::slice::from_raw_parts(data.as_ptr() as *const i32, frames * channels);
                                sample_buf.extend(samples.iter().map(|s| *s as f32 / 2_147_483_648.0));
                            } else {
                                log::warn!("unsupported process loopback format: {bits_per_sample} bits, float={is_float}");
                                sample_buf.resize(frames * channels, 0.0);
                            }
                        }
                        capture_client.ReleaseBuffer(frames_available)?;
                        feed.push(&sample_buf);
                    }
                    Err(_) => break,
                }
            }
        }
        audio_client.Stop()?;
    }
    Ok(())
}
