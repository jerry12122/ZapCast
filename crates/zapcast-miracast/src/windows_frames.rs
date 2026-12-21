//! Best-effort decode of the Miracast `MediaSource` through Media Foundation.
//!
//! If WinRT `MediaSource` cannot be opened as `IMFMediaSource`, or the sample
//! layout is not packed BGRA/RGBA of a known size, the caller falls back to
//! hosted presentation ("Windows is showing the Miracast picture").

use crate::event::MiracastEvent;
use crate::state::Snapshot;
use crate::supervisor::emit;
use crossbeam_channel::Sender;
use std::sync::{Arc, Mutex};
use windows::core::Interface;
use windows::Media::Core::MediaSource;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaSource, IMFMediaType, IMFSourceReader, MFCreateMediaType, MFCreateSourceReaderFromMediaSource,
    MFMediaType_Video, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_FULL, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Start a reader thread. Returns Err when frames cannot be pulled.
pub fn start_reader(
    source: MediaSource,
    tx: Sender<MiracastEvent>,
    snapshot: Arc<Mutex<Snapshot>>,
) -> Result<(), String> {
    let media_source = source
        .cast::<IMFMediaSource>()
        .map_err(|e| format!("MediaSource is not an IMFMediaSource: {e}"))?;
    // Probe that a reader can be created before we claim frames will arrive.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MFSTARTUP_FULL, 0).map_err(|e| e.to_string())?;
        let reader: IMFSourceReader =
            MFCreateSourceReaderFromMediaSource(&media_source, None).map_err(|e| e.to_string())?;
        configure_rgb32(&reader)?;
    }
    let media_source = SendSource(media_source);
    std::thread::Builder::new()
        .name("miracast-frames".into())
        .spawn(move || {
            let media_source = media_source;
            if let Err(e) = read_loop(media_source.0, tx.clone(), snapshot.clone()) {
                emit(&tx, &snapshot, MiracastEvent::Log(format!("Miracast frame reader stopped: {e}")));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Media Foundation interfaces are agile enough for our reader thread.
struct SendSource(IMFMediaSource);
unsafe impl Send for SendSource {}

unsafe fn configure_rgb32(reader: &IMFSourceReader) -> Result<(u32, u32), String> {
    let media_type: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
    media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
    media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(|e| e.to_string())?;
    reader
        .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &media_type)
        .map_err(|e| e.to_string())?;
    reader
        .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
        .map_err(|e| e.to_string())?;
    frame_size(reader)
}

unsafe fn frame_size(reader: &IMFSourceReader) -> Result<(u32, u32), String> {
    let current = reader
        .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
        .map_err(|e| e.to_string())?;
    let packed = current.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|e| e.to_string())?;
    let width = (packed >> 32) as u32;
    let height = packed as u32;
    if width == 0 || height == 0 {
        return Err("Miracast media type has no frame size".into());
    }
    Ok((width, height))
}

fn read_loop(
    media_source: IMFMediaSource,
    tx: Sender<MiracastEvent>,
    snapshot: Arc<Mutex<Snapshot>>,
) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MFSTARTUP_FULL, 0).map_err(|e| e.to_string())?;
        let reader: IMFSourceReader =
            MFCreateSourceReaderFromMediaSource(&media_source, None).map_err(|e| e.to_string())?;
        let (width, height) = configure_rgb32(&reader)?;
        loop {
            let mut stream = 0u32;
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample = None;
            reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    Some(&mut stream),
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .map_err(|e| e.to_string())?;
            let Some(sample) = sample else { continue };
            if let Ok(frame) = sample_to_rgba(&sample, width, height) {
                emit(&tx, &snapshot, MiracastEvent::Frame(frame));
            }
        }
    }
}

fn sample_to_rgba(
    sample: &windows::Win32::Media::MediaFoundation::IMFSample,
    width: u32,
    height: u32,
) -> Result<crate::event::MiracastFrame, String> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(|e| e.to_string())?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(|e| e.to_string())?;
        let bytes = std::slice::from_raw_parts(ptr, len as usize);
        let need = (width as usize) * (height as usize) * 4;
        let mut rgba = vec![0u8; need];
        let ok = bytes.len() >= need;
        if ok {
            for i in 0..(width as usize * height as usize) {
                // RGB32 in Media Foundation is BGRA.
                rgba[i * 4] = bytes[i * 4 + 2];
                rgba[i * 4 + 1] = bytes[i * 4 + 1];
                rgba[i * 4 + 2] = bytes[i * 4];
                rgba[i * 4 + 3] = 255;
            }
        }
        let _ = buffer.Unlock();
        if !ok {
            return Err("Miracast sample is smaller than the RGB32 frame".into());
        }
        Ok(crate::event::MiracastFrame { width, height, rgba })
    }
}
