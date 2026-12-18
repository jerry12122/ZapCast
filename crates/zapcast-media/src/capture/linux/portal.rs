//! Linux on Wayland: programs may not read the screen themselves, so ZapCast asks the
//! xdg-desktop-portal ScreenCast interface. The desktop (GNOME, KDE, …) shows its own
//! dialog where the user picks a screen or window; that choice is the permission.
//! The portal then hands over a PipeWire node that `pipewire_video` reads.
use super::super::*;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use futures_lite::future::block_on;

pub struct Portal;

/// Keeps the portal connection open and closes the session (and the desktop's "sharing" indicator) when dropped.
struct OpenSession {
    proxy: Screencast,
    session: Option<Session<Screencast>>,
}

impl Drop for OpenSession {
    fn drop(&mut self) {
        if let Some(s) = self.session.take() {
            let _ = block_on(s.close());
        }
    }
}

fn is_cancel(e: &ashpd::Error) -> bool {
    matches!(e, ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled))
}

impl CaptureBackend for Portal {
    fn name(&self) -> &'static str {
        "portal-pipewire"
    }

    fn picker(&self) -> Picker {
        Picker::SystemDialog
    }

    fn list(&self) -> Vec<SourceInfo> {
        vec![SourceInfo { kind: SourceKind::SystemPicker, label: "選擇螢幕或視窗（系統對話框）".into(), refresh_hz: 60 }]
    }

    fn start(&self, kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
        anyhow::ensure!(matches!(kind, SourceKind::SystemPicker), "on Wayland the desktop's dialog chooses what to cast");
        let (open, node, fd) = block_on(async {
            let proxy = Screencast::new().await.map_err(|e| anyhow::anyhow!("沒有螢幕分享服務（xdg-desktop-portal）：{e}"))?;
            let session = proxy.create_session(Default::default()).await?;
            let open = OpenSession { proxy, session: Some(session) };
            let (proxy, session) = (&open.proxy, open.session.as_ref().unwrap());
            let modes = proxy.available_cursor_modes().await.unwrap_or(CursorMode::HIDDEN);
            let cursor = if opts.cursor && modes.contains(CursorMode::EMBEDDED) { CursorMode::EMBEDDED } else { CursorMode::HIDDEN };
            let types = proxy.available_source_types().await.unwrap_or(SourceType::MONITOR);
            let types = types & (SourceType::MONITOR | SourceType::WINDOW);
            proxy
                .select_sources(session, SelectSourcesOptions::default().set_cursor_mode(cursor).set_sources(if types.is_empty() { SourceType::MONITOR } else { types }).set_multiple(false).set_persist_mode(PersistMode::DoNot))
                .await?
                .response()?;
            let streams = match proxy.start(session, None, Default::default()).await?.response() {
                Ok(s) => s,
                Err(e) if is_cancel(&e) => anyhow::bail!("已取消選擇要投影的畫面"),
                Err(e) => return Err(e.into()),
            };
            let node = streams.streams().first().map(|s| s.pipe_wire_node_id()).ok_or_else(|| anyhow::anyhow!("沒有選到畫面"))?;
            let fd = proxy.open_pipe_wire_remote(session, Default::default()).await?;
            Ok::<_, anyhow::Error>((open, node, fd))
        })?;
        super::pipewire_video::spawn(Some(fd), Some(node), opts, tx, stop, Box::new(open))
    }
}
