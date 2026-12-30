//! Plays the Miracast `MediaSource` and copies its pictures.
//!
//! A WinRT `MediaSource` does not open as a Media Foundation source, so a source
//! reader cannot pull samples from it. `MediaPlayer` is what Windows offers: it plays
//! the sound itself and, as a "frame server", draws each picture into our texture.

use crate::event::{MiracastEvent, MiracastFrame};
use crate::state::Snapshot;
use crate::supervisor::emit;
use crossbeam_channel::Sender;
use std::sync::{Arc, Mutex};
use windows::core::{Interface, Ref};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlayer, MediaPlayerFailedEventArgs};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface;

/// Plays until dropped.
pub struct Player(MediaPlayer);

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

pub fn play(source: &MediaSource, tx: Sender<MiracastEvent>, snapshot: Arc<Mutex<Snapshot>>) -> windows::core::Result<Player> {
    let player = Player(MediaPlayer::new()?);
    let p = &player.0;
    // The keyboard's media keys must not pause a cast.
    p.CommandManager()?.SetIsEnabled(false)?;
    p.SetRealTimePlayback(true)?;
    p.SetIsVideoFrameServerEnabled(true)?;

    let grabber = Mutex::new(Grabber::new()?);
    let (frame_tx, frame_snap) = (tx.clone(), snapshot.clone());
    p.VideoFrameAvailable(&TypedEventHandler::new(move |p: Ref<MediaPlayer>, _| {
        let Some(p) = p.as_ref() else { return Ok(()) };
        let mut g = grabber.lock().unwrap_or_else(|e| e.into_inner());
        match g.grab(p) {
            Ok(Some(frame)) => {
                if !std::mem::replace(&mut g.started, true) {
                    emit(&frame_tx, &frame_snap, MiracastEvent::Log(format!("first picture {}x{}", frame.width, frame.height)));
                }
                emit(&frame_tx, &frame_snap, MiracastEvent::Frame(frame));
            }
            Ok(None) => {}
            Err(e) => {
                if !std::mem::replace(&mut g.failed, true) {
                    emit(&frame_tx, &frame_snap, MiracastEvent::Log(format!("could not copy a picture: {e}")));
                }
            }
        }
        Ok(())
    }))?;
    p.MediaFailed(&TypedEventHandler::new(move |_, args: Ref<MediaPlayerFailedEventArgs>| {
        if let Some(a) = args.as_ref() {
            let why = format!("{:?} {} {}", a.Error(), a.ExtendedErrorCode().map(|c| c.message()).unwrap_or_default(), a.ErrorMessage().unwrap_or_default());
            emit(&tx, &snapshot, MiracastEvent::Stopped { error: Some(why) });
        }
        Ok(())
    }))?;
    p.SetSource(source)?;
    p.Play()?;
    Ok(player)
}

/// Copies the player's current picture into memory.
struct Grabber {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    target: Option<Target>,
    started: bool,
    failed: bool,
}

struct Target {
    size: (u32, u32),
    texture: ID3D11Texture2D,
    surface: IDirect3DSurface,
    readback: ID3D11Texture2D,
}

// The device is multithread-protected and the surface is agile; a mutex guards both.
unsafe impl Send for Target {}

impl Grabber {
    fn new() -> windows::core::Result<Self> {
        let create = |kind| unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
            Ok::<_, windows::core::Error>((device.unwrap(), context.unwrap()))
        };
        let (device, context) = create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| create(D3D_DRIVER_TYPE_WARP))?;
        // The player draws into our texture from its own threads.
        unsafe {
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        }
        Ok(Self { device, context, target: None, started: false, failed: false })
    }

    fn grab(&mut self, player: &MediaPlayer) -> windows::core::Result<Option<MiracastFrame>> {
        let session = player.PlaybackSession()?;
        // Changes when the phone is turned.
        let size @ (width, height) = (session.NaturalVideoWidth()?, session.NaturalVideoHeight()?);
        if width == 0 || height == 0 {
            return Ok(None);
        }
        if self.target.as_ref().is_none_or(|t| t.size != size) {
            self.target = Some(self.make_target(size)?);
        }
        let Some(t) = &self.target else { return Ok(None) };
        player.CopyFrameToVideoSurface(&t.surface)?;
        let mut rgba = vec![255u8; width as usize * height as usize * 4];
        unsafe {
            self.context.CopyResource(&t.readback, &t.texture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&t.readback, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let row = width as usize * 4;
            for (y, out) in rgba.chunks_exact_mut(row).enumerate() {
                let bgra = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), row);
                for (o, i) in out.chunks_exact_mut(4).zip(bgra.chunks_exact(4)) {
                    (o[0], o[1], o[2]) = (i[2], i[1], i[0]);
                }
            }
            self.context.Unmap(&t.readback, 0);
        }
        Ok(Some(MiracastFrame { width, height, rgba }))
    }

    fn make_target(&self, size: (u32, u32)) -> windows::core::Result<Target> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let staging = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
        unsafe {
            let (mut texture, mut readback) = (None, None);
            self.device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            self.device.CreateTexture2D(&staging, None, Some(&mut readback))?;
            let texture = texture.unwrap();
            let surface = CreateDirect3D11SurfaceFromDXGISurface(&texture.cast::<IDXGISurface>()?)?.cast()?;
            Ok(Target { size, texture, surface, readback: readback.unwrap() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Foundation::Uri;

    /// Miracast needs a second device, but any `MediaSource` takes the same path:
    /// `ZAPCAST_TEST_VIDEO=file:///C:/clip.mp4 cargo test -p zapcast-miracast -- --ignored`
    #[test]
    #[ignore = "needs a video file"]
    fn pictures_come_out_of_a_media_source() {
        let uri = std::env::var("ZAPCAST_TEST_VIDEO").expect("ZAPCAST_TEST_VIDEO");
        let source = MediaSource::CreateFromUri(&Uri::CreateUri(&uri.into()).unwrap()).unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let _player = play(&source, tx, Arc::default()).unwrap();
        let (mut frames, mut sizes) = (Vec::new(), Vec::new());
        let end = Instant::now() + Duration::from_secs(4);
        while Instant::now() < end {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(MiracastEvent::Frame(f)) => {
                    sizes.push((f.width, f.height));
                    frames.push(f.rgba[f.rgba.len() / 2 - f.width as usize * 2..][..4].to_vec());
                }
                Ok(e) => println!("{e:?}"),
                Err(_) => {}
            }
        }
        sizes.dedup();
        println!("{} pictures, sizes {sizes:?}, centre pixels {:?}", frames.len(), frames.iter().step_by(20).collect::<Vec<_>>());
        assert!(frames.len() > 30);
        assert!(frames.iter().any(|p| p[..3] != [0, 0, 0]), "pictures are all black");
    }
}
