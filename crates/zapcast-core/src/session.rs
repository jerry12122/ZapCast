//! Viewer session manager shared by every protocol adapter (§5.1, §12.12).
//!
//! One active source at a time; a newer request preempts the current one. With
//! "confirm before casting" on, a request waits in `Pending` until the user answers.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    Native,
    AirPlay,
    /// A browser casting its screen or a phone camera over WebRTC.
    Web,
    /// Windows Miracast / Wi-Fi Display.
    Miracast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    /// Screen mirroring (video, usually with audio).
    Mirror,
    /// AirPlay audio-only playback (§12.12).
    AudioOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Unique per connection, assigned by the adapter.
    pub id: u64,
    pub protocol: Protocol,
    pub kind: MediaKind,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    Pending { request: Source, current: Option<Source> },
    Active(Source),
}

/// What the adapters and the UI must do after an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Tell the old source it was replaced (native: `preempted` message; AirPlay: disconnect).
    Preempt { old: Source, by: String },
    /// Start presenting this source.
    Present(Source),
    /// Ask the local user to accept or reject.
    AskConfirm(Source),
    /// Refuse this source (user said no, or a newer request replaced a pending one).
    Reject(Source),
    /// Nothing is playing: show the standby screen.
    ShowStandby,
}

/// The three standby-screen states (§12.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayState {
    Idle,
    Casting,
    AudioPlaying,
}

#[derive(Debug)]
pub struct SessionManager {
    state: State,
    pub confirm_required: bool,
}

impl SessionManager {
    pub fn new(confirm_required: bool) -> Self {
        SessionManager { state: State::Idle, confirm_required }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn active(&self) -> Option<&Source> {
        match &self.state {
            State::Active(s) => Some(s),
            State::Pending { current, .. } => current.as_ref(),
            State::Idle => None,
        }
    }

    pub fn display_state(&self) -> DisplayState {
        match self.active() {
            None => DisplayState::Idle,
            Some(s) if s.kind == MediaKind::AudioOnly => DisplayState::AudioPlaying,
            Some(_) => DisplayState::Casting,
        }
    }

    /// A source asks to start.
    pub fn request(&mut self, src: Source) -> Vec<Action> {
        let mut out = Vec::new();
        let current = match std::mem::replace(&mut self.state, State::Idle) {
            State::Idle => None,
            State::Active(s) => Some(s),
            State::Pending { request, current } => {
                out.push(Action::Reject(request));
                current
            }
        };
        if self.confirm_required {
            out.push(Action::AskConfirm(src.clone()));
            self.state = State::Pending { request: src, current };
        } else {
            out.extend(self.switch_to(current, src));
        }
        out
    }

    fn switch_to(&mut self, current: Option<Source>, src: Source) -> Vec<Action> {
        let mut out = Vec::new();
        if let Some(old) = current {
            if old.id != src.id {
                out.push(Action::Preempt { old, by: src.name.clone() });
            }
        }
        out.push(Action::Present(src.clone()));
        self.state = State::Active(src);
        out
    }

    /// The same connection changed what it sends, e.g. music on an iPhone turned into
    /// screen mirroring. Not a new request, so nobody is asked again.
    pub fn set_kind(&mut self, id: u64, kind: MediaKind) {
        let src = match &mut self.state {
            State::Active(s) => s,
            State::Pending { request, .. } if request.id == id => request,
            State::Pending { current: Some(c), .. } => c,
            _ => return,
        };
        if src.id == id {
            src.kind = kind;
        }
    }

    /// The local user answered the confirm prompt for `id`.
    pub fn answer(&mut self, id: u64, accept: bool) -> Vec<Action> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Pending { request, current } if request.id == id => {
                if accept {
                    self.switch_to(current, request)
                } else {
                    self.state = match current {
                        Some(c) => State::Active(c),
                        None => State::Idle,
                    };
                    vec![Action::Reject(request)]
                }
            }
            other => {
                self.state = other;
                vec![]
            }
        }
    }

    /// A source ended on its own (stop, disconnect, window closed, network gone).
    pub fn ended(&mut self, id: u64) -> Vec<Action> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Active(s) if s.id == id => vec![Action::ShowStandby],
            State::Active(s) => {
                self.state = State::Active(s);
                vec![]
            }
            State::Pending { request, current } => {
                if request.id == id {
                    self.state = match current {
                        Some(c) => State::Active(c),
                        None => State::Idle,
                    };
                    vec![]
                } else if current.as_ref().map(|c| c.id) == Some(id) {
                    self.state = State::Pending { request, current: None };
                    vec![Action::ShowStandby]
                } else {
                    self.state = State::Pending { request, current };
                    vec![]
                }
            }
            State::Idle => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(id: u64, p: Protocol, k: MediaKind) -> Source {
        Source { id, protocol: p, kind: k, name: format!("dev{id}") }
    }

    #[test]
    fn music_that_turns_into_mirroring_keeps_its_session() {
        let mut m = SessionManager::new(true);
        m.request(src(1, Protocol::AirPlay, MediaKind::AudioOnly));
        m.set_kind(1, MediaKind::Mirror);
        m.answer(1, true);
        assert_eq!(m.display_state(), DisplayState::Casting);
        m.set_kind(9, MediaKind::AudioOnly);
        assert_eq!(m.display_state(), DisplayState::Casting, "another id changes nothing");
    }

    #[test]
    fn newer_cast_preempts_older_across_protocols() {
        let mut m = SessionManager::new(false);
        let a = src(1, Protocol::Native, MediaKind::Mirror);
        let b = src(2, Protocol::AirPlay, MediaKind::Mirror);
        assert_eq!(m.request(a.clone()), vec![Action::Present(a.clone())]);
        assert_eq!(m.display_state(), DisplayState::Casting);
        assert_eq!(m.request(b.clone()), vec![Action::Preempt { old: a, by: "dev2".into() }, Action::Present(b.clone())]);
        // the preempted source's own end event is ignored
        assert_eq!(m.ended(1), vec![]);
        assert_eq!(m.active(), Some(&b));
        assert_eq!(m.ended(2), vec![Action::ShowStandby]);
        assert_eq!(m.display_state(), DisplayState::Idle);
    }

    #[test]
    fn audio_only_and_mirror_preempt_each_other() {
        let mut m = SessionManager::new(false);
        m.request(src(1, Protocol::AirPlay, MediaKind::AudioOnly));
        assert_eq!(m.display_state(), DisplayState::AudioPlaying);
        let acts = m.request(src(2, Protocol::Native, MediaKind::Mirror));
        assert!(matches!(acts[0], Action::Preempt { .. }));
        assert_eq!(m.display_state(), DisplayState::Casting);
    }

    #[test]
    fn miracast_preempts_and_is_preempted_like_the_other_protocols() {
        let mut m = SessionManager::new(false);
        let airplay = src(1, Protocol::AirPlay, MediaKind::Mirror);
        let miracast = src(2, Protocol::Miracast, MediaKind::Mirror);
        m.request(airplay.clone());
        assert_eq!(
            m.request(miracast.clone()),
            vec![Action::Preempt { old: airplay, by: "dev2".into() }, Action::Present(miracast.clone())]
        );
        let native = src(3, Protocol::Native, MediaKind::Mirror);
        assert_eq!(
            m.request(native.clone()),
            vec![Action::Preempt { old: miracast, by: "dev3".into() }, Action::Present(native)]
        );
    }

    #[test]
    fn confirm_flow_accept_and_reject() {
        let mut m = SessionManager::new(true);
        let a = src(1, Protocol::Native, MediaKind::Mirror);
        assert_eq!(m.request(a.clone()), vec![Action::AskConfirm(a.clone())]);
        assert_eq!(m.display_state(), DisplayState::Idle);
        assert_eq!(m.answer(1, true), vec![Action::Present(a.clone())]);
        let b = src(2, Protocol::Native, MediaKind::Mirror);
        m.request(b.clone());
        // current keeps playing while the prompt is up
        assert_eq!(m.active(), Some(&a));
        assert_eq!(m.answer(2, false), vec![Action::Reject(b)]);
        assert_eq!(m.active(), Some(&a));
        // a stale answer does nothing
        assert_eq!(m.answer(2, true), vec![]);
    }

    #[test]
    fn newer_request_replaces_pending_one() {
        let mut m = SessionManager::new(true);
        let a = src(1, Protocol::Native, MediaKind::Mirror);
        let b = src(2, Protocol::AirPlay, MediaKind::Mirror);
        m.request(a.clone());
        assert_eq!(m.request(b.clone()), vec![Action::Reject(a), Action::AskConfirm(b)]);
    }

    #[test]
    fn pending_requester_leaving_restores_previous() {
        let mut m = SessionManager::new(true);
        let a = src(1, Protocol::Native, MediaKind::Mirror);
        m.request(a.clone());
        m.answer(1, true);
        m.request(src(2, Protocol::Native, MediaKind::Mirror));
        assert_eq!(m.ended(2), vec![]);
        assert_eq!(m.state(), &State::Active(a));
    }
}
