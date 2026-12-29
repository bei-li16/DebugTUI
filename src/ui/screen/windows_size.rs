//! Keep Windows console I/O out of full-screen draws. Resize events already
//! carry the visible window size in our Crossterm backend. A coalesced check
//! after activity covers missed events, focus changes and restored windows.
use super::{Size, mark};
use crate::wake::Doorbell;
use std::{
    io,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub(super) struct Window {
    current: Size,
    last_event: Instant,
    requests: SyncSender<()>,
    results: Receiver<(Instant, Size)>,
}

fn usable(size: Size) -> bool {
    size.width != 0 && size.height != 0
}

impl Window {
    pub(super) fn start(current: Size, bell: Doorbell) -> io::Result<Self> {
        Self::spawn(current, bell, Duration::from_millis(250), || {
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
        let (reply, results) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("terminal-size".into())
            .spawn(move || {
                while pending.recv().is_ok() {
                    // At most one extra notification can accumulate. Coalesce it
                    // before sampling. No periodic wakeups on an idle terminal.
                    thread::sleep(delay);
                    if matches!(pending.try_recv(), Err(TryRecvError::Disconnected)) {
                        break;
                    }
                    let started = Instant::now();
                    mark("terminal_probe");
                    let sample = query();
                    mark("terminal_probe_done");
                    if let Ok(size) = sample
                        && usable(size)
                    {
                        if reply.send((started, size)).is_err() {
                            break;
                        }
                        bell.ring();
                    }
                }
            })?;
        Ok(Self {
            current,
            last_event: Instant::now(),
            requests,
            results,
        })
    }

    pub(super) fn size(&self) -> Size {
        // A full queue already guarantees a check. Never wait for CONOUT$
        // or for the verifier to finish a previous query on the UI thread.
        let _ = self.requests.try_send(());
        self.current
    }

    pub(super) fn resize(&mut self, width: u16, height: u16) {
        self.last_event = Instant::now();
        let size = Size::new(width, height);
        if usable(size) {
            self.current = size;
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        let before = self.current;
        while let Ok((started, size)) = self.results.try_recv() {
            // A slow query started before a newer Resize must not roll it back.
            if started > self.last_event {
                self.current = size;
            }
        }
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
        assert!(bell.wait(Some(Instant::now() + LIMIT)));
        assert!(!window.poll());
        assert_eq!(window.current, COMPACT);
        // A whole burst leaves one check to recover a missed resize.
        probe.recv_timeout(LIMIT).unwrap();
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
        let mut samples = [
            Err(io::Error::other("console unavailable")),
            Ok(Size::new(0, 24)),
            Ok(INITIAL),
        ]
        .into_iter();
        let mut window = Window::spawn(INITIAL, bell.clone(), Duration::ZERO, move || {
            let value = samples.next().unwrap();
            sent.send(()).unwrap();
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
        assert!(bell.wait(Some(Instant::now() + LIMIT)));
        assert!(!window.poll());
        assert_eq!(window.current, INITIAL);
    }
}
