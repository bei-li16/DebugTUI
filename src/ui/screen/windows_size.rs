//! Keep Windows console I/O out of full-screen draws. Resize events already
//! carry the visible window size in our Crossterm backend. A coalesced check
//! after activity covers missed events, focus changes and restored windows.
use super::{Size, mark};
use crate::wake::Doorbell;
use std::{
    io,
    sync::{
        Arc, Mutex,
        mpsc::{self, RecvTimeoutError, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) struct Window {
    current: Size,
    state: Arc<Mutex<State>>,
    requests: SyncSender<()>,
}

const QUIET: Duration = Duration::from_millis(250);
const MAX_DELAY: Duration = Duration::from_secs(2);

struct State {
    latest: Size,
    revision: u64,
    activity: Option<(Instant, Instant)>,
}

impl State {
    fn new(latest: Size) -> Self {
        Self {
            latest,
            revision: 0,
            activity: None,
        }
    }

    // Only the first draw wakes the verifier. Later draws can postpone
    // its check but never move the hard limit for this burst.
    fn request(&mut self, now: Instant) -> bool {
        if let Some((_, last)) = &mut self.activity {
            *last = now;
            false
        } else {
            self.activity = Some((now, now));
            true
        }
    }

    fn due(&self, delay: Duration) -> Instant {
        let (first, last) = self.activity.expect("a draw requested a size check");
        (last + delay).min(first + MAX_DELAY)
    }

    // The latest observation is authoritative even if the UI has not
    // consumed it. A return to the original size must replace a pending
    // change too. Never hold this lock during a console call or a ring.
    fn publish(&mut self, revision: u64, size: Size) -> bool {
        if revision != self.revision || !usable(size) || self.latest == size {
            return false;
        }
        self.latest = size;
        true
    }
}

fn usable(size: Size) -> bool {
    size.width != 0 && size.height != 0
}

impl Window {
    pub(super) fn start(current: Size, bell: Doorbell) -> io::Result<Self> {
        Self::spawn(current, bell, QUIET, || {
            crossterm::terminal::size().map(|(w, h)| Size::new(w, h))
        })
    }

    fn spawn(
        current: Size,
        bell: Doorbell,
        delay: Duration,
        mut query: impl FnMut() -> io::Result<Size> + Send + 'static,
    ) -> io::Result<Self> {
        let (requests, pending) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(State::new(current)));
        let samples = state.clone();
        thread::Builder::new()
            .name("terminal-size".into())
            .spawn(move || {
                while pending.recv().is_ok() {
                    let revision = loop {
                        let mut state = samples.lock().unwrap();
                        let remaining = state.due(delay).saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            // Check before releasing the burst. Once cleared,
                            // a new draw can already be signalling the next.
                            if matches!(pending.try_recv(), Err(TryRecvError::Disconnected)) {
                                return;
                            }
                            state.activity = None;
                            break state.revision;
                        }
                        drop(state);
                        // The next burst cannot start until activity is
                        // cleared. A disconnect cancels this check on exit.
                        if let Err(RecvTimeoutError::Disconnected) = pending.recv_timeout(remaining)
                        {
                            return;
                        }
                    };
                    mark("terminal_probe");
                    let sample = query();
                    mark("terminal_probe_done");
                    let changed =
                        sample.is_ok_and(|size| samples.lock().unwrap().publish(revision, size));
                    if changed {
                        bell.ring();
                    }
                }
            })?;
        Ok(Self {
            current,
            state,
            requests,
        })
    }

    pub(super) fn size(&self) -> Size {
        if self.state.lock().unwrap().request(Instant::now()) {
            let _ = self.requests.try_send(());
        }
        self.current
    }

    pub(super) fn resize(&mut self, width: u16, height: u16) {
        let mut state = self.state.lock().unwrap();
        state.revision += 1;
        let size = Size::new(width, height);
        if usable(size) {
            self.current = size;
        }
        state.latest = self.current;
    }

    pub(super) fn poll(&mut self) -> bool {
        let before = self.current;
        self.current = self.state.lock().unwrap().latest;
        self.current != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INITIAL: Size = Size::new(120, 36);
    const COMPACT: Size = Size::new(80, 24);
    const LIMIT: Duration = Duration::from_secs(3);

    #[test]
    fn repeated_draws_extend_the_quiet_period_but_not_the_burst_limit() {
        let start = Instant::now();
        let mut state = State::new(INITIAL);
        assert!(state.request(start));
        assert_eq!(state.due(QUIET), start + QUIET);
        for i in 1..=20 {
            let draw = start + Duration::from_millis(i * 100);
            assert!(!state.request(draw));
            assert_eq!(state.due(QUIET), (draw + QUIET).min(start + MAX_DELAY));
        }
        assert_eq!(state.due(QUIET), start + MAX_DELAY);
    }

    #[test]
    fn a_reversal_before_poll_replaces_the_pending_size_without_an_extra_draw() {
        let mut state = State::new(INITIAL);
        assert!(!state.publish(0, INITIAL));
        assert!(state.publish(0, COMPACT));
        assert!(!state.publish(0, COMPACT));
        assert!(state.publish(0, INITIAL));
        assert_eq!(state.latest, INITIAL);
    }

    #[test]
    fn a_resize_supersedes_unconsumed_results_and_older_probes_even_after_reversal() {
        let mut window =
            Window::spawn(INITIAL, Doorbell::default(), QUIET, || unreachable!()).unwrap();
        assert!(window.state.lock().unwrap().publish(0, COMPACT));
        window.resize(80, 24);
        window.resize(120, 36);
        assert!(!window.state.lock().unwrap().publish(0, COMPACT));
        assert!(!window.poll());
        assert_eq!(window.current, INITIAL);
    }

    #[test]
    fn blocked_probe_neither_blocks_draws_nor_overwrites_a_later_resize() {
        let bell = Doorbell::default();
        let (started, probe) = mpsc::channel();
        let (send, values) = mpsc::channel();
        let mut window = Window::spawn(INITIAL, bell.clone(), Duration::ZERO, move || {
            started.send(()).unwrap();
            values.recv_timeout(LIMIT).unwrap()
        })
        .unwrap();
        assert_eq!(window.size(), INITIAL);
        probe.recv_timeout(LIMIT).unwrap();
        window.resize(80, 24);
        for _ in 0..200 {
            assert_eq!(window.size(), COMPACT);
        }
        send.send(Ok(INITIAL)).unwrap();
        // The start of the next probe confirms the old result was handled.
        probe.recv_timeout(LIMIT).unwrap();
        assert!(!bell.wait(Some(Instant::now())));
        assert!(!window.poll());
        assert_eq!(window.current, COMPACT);
        // A whole burst leaves one check to recover a missed resize.
        send.send(Ok(INITIAL)).unwrap();
        assert!(bell.wait(Some(Instant::now() + LIMIT)));
        assert!(window.poll());
        assert_eq!(window.current, INITIAL);
        assert!(!window.poll());
        drop(window);
        assert_eq!(
            probe.recv_timeout(LIMIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn invalid_events_and_failed_or_empty_probes_keep_the_last_usable_size() {
        let bell = Doorbell::default();
        let (sent, received) = mpsc::channel();
        let (resume, pause) = mpsc::channel();
        let mut samples = [
            Err(io::Error::other("console unavailable")),
            Ok(Size::new(0, 24)),
            Ok(INITIAL),
            Ok(COMPACT),
        ]
        .into_iter();
        let mut window = Window::spawn(INITIAL, bell.clone(), Duration::ZERO, move || {
            let value = samples.next().unwrap();
            sent.send(()).unwrap();
            if value.as_ref().is_ok_and(|size| *size == COMPACT) {
                pause.recv_timeout(LIMIT).unwrap();
            }
            value
        })
        .unwrap();
        window.resize(80, 0);
        window.resize(0, 36);
        assert_eq!(window.current, INITIAL);
        for _ in 0..3 {
            assert_eq!(window.size(), INITIAL);
            received.recv_timeout(LIMIT).unwrap();
        }
        // Synchronize with the worker after processing the unchanged result.
        // A changed result wakes the UI exactly once.
        assert_eq!(window.size(), INITIAL);
        received.recv_timeout(LIMIT).unwrap();
        assert!(!bell.wait(Some(Instant::now())));
        assert!(!window.poll());
        resume.send(()).unwrap();
        assert!(bell.wait(Some(Instant::now() + LIMIT)));
        assert!(window.poll());
        assert!(!window.poll());
        assert_eq!(window.current, COMPACT);
    }
}
