//! Single producer, one pending frame in addition to the frame being written.
//! A search result may append its diff to one unclaimed busy indication.
//! Never discard a submitted diff or touch bytes already taken by the writer.
use super::FrameKind;
use crate::{search_timing, wake::Doorbell};
use std::{
    cell::RefCell,
    io::{self, Write},
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};

pub(super) type Buffer = Rc<RefCell<Vec<u8>>>;

struct Frame {
    id: u64,
    bytes: Vec<u8>,
    kind: FrameKind,
}

impl Frame {
    fn can_append(&self, next: FrameKind) -> bool {
        self.kind == FrameKind::SearchBusy && next == FrameKind::SearchResult
    }
}

#[derive(Default)]
struct State {
    pending: Option<Frame>,
    spare: Vec<u8>,
    waiting: bool,
    closing: bool,
    error: Option<io::Error>,
}

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    ready: Condvar,
}

pub(super) struct Frames {
    pub(super) bytes: Buffer,
    serial: u64,
    kind: FrameKind,
    queue: Arc<Queue>,
    worker: Option<JoinHandle<()>>,
}

impl Frames {
    pub(super) fn start(out: impl Write + Send + 'static, bell: Doorbell) -> io::Result<Self> {
        let queue = Arc::new(Queue::default());
        let tx = queue.clone();
        let worker = thread::Builder::new()
            .name("terminal-output".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tx.run(out, &bell)))
                        .unwrap_or_else(|_| {
                            Err(io::Error::other("Terminal output worker panicked"))
                        });
                if let Err(error) = result {
                    tx.state.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
                    bell.ring();
                }
            })?;
        Ok(Self {
            bytes: Buffer::default(),
            serial: 0,
            kind: FrameKind::Normal,
            queue,
            worker: Some(worker),
        })
    }

    // Arm the wake while holding the same lock the consumer uses to take
    // the frame. A slot cannot become available between checking and arming.
    pub(super) fn prepare(&mut self, dirty: bool, kind: FrameKind) -> io::Result<bool> {
        self.kind = kind;
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = state.error.take() {
            return Err(error);
        }
        if state.pending.as_ref().is_some_and(|f| !f.can_append(kind)) {
            state.waiting |= dirty;
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) fn submit(&mut self) -> io::Result<()> {
        let kind = std::mem::take(&mut self.kind);
        let mut bytes = self.bytes.borrow_mut();
        if bytes.is_empty() {
            return Ok(());
        }
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = state.error.take() {
            return Err(error);
        }
        if state.closing || state.pending.as_ref().is_some_and(|f| !f.can_append(kind)) {
            return Err(io::Error::other("Terminal output slot unavailable"));
        }
        self.serial += 1;
        if let Some(pending) = &mut state.pending {
            // The writer has not claimed the previous diff. Ratatui already
            // used it as the base, so preserve it verbatim before the result.
            // The resulting slot is no longer appendable. Its original wake
            // is still armed. If the writer won the race, use a new slot below.
            search_timing::batch("frame_join", pending.id, pending.bytes.len());
            pending.bytes.extend_from_slice(&bytes);
            bytes.clear();
            pending.id = self.serial;
            pending.kind = kind;
            search_timing::batch("frame_submit", pending.id, pending.bytes.len());
            return Ok(());
        }
        let frame = std::mem::replace(&mut *bytes, std::mem::take(&mut state.spare));
        search_timing::batch("frame_submit", self.serial, frame.len());
        state.pending = Some(Frame {
            id: self.serial,
            bytes: frame,
            kind,
        });
        drop(state);
        self.queue.ready.notify_one();
        Ok(())
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        if let Some(worker) = self.worker.take() {
            self.queue
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .closing = true;
            self.queue.ready.notify_one();
            worker
                .join()
                .map_err(|_| io::Error::other("Terminal output worker failed"))?;
        }
        self.prepare(false, FrameKind::Normal).map(|_| ())
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

impl Queue {
    fn run(&self, mut out: impl Write, bell: &Doorbell) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        loop {
            while state.pending.is_none() && !state.closing {
                state = self.ready.wait(state).unwrap();
            }
            let Some(Frame { id, mut bytes, .. }) = state.pending.take() else {
                return Ok(());
            };
            let wake = std::mem::take(&mut state.waiting);
            drop(state);
            if wake {
                bell.ring();
            }
            let size = bytes.len();
            let trace = |name| search_timing::batch(name, id, size);
            trace("frame_begin");
            trace("write");
            out.write_all(&bytes)?;
            trace("write_done");
            trace("flush");
            out.flush()?;
            trace("flush_done");
            trace("frame_done");

            bytes.clear();
            state = self.state.lock().unwrap();
            state.spare = bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    struct Blocked {
        sent: mpsc::Sender<Vec<u8>>,
        resume: mpsc::Receiver<()>,
    }

    impl Write for Blocked {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.sent.send(bytes.to_vec()).unwrap();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.resume
                .recv_timeout(Duration::from_secs(10))
                .map_err(|_| io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    fn slow_flush_allows_one_ordered_successor_then_arms_a_single_wake() {
        let (sent, rx) = mpsc::channel();
        let (go, resume) = mpsc::channel();
        let bell = Doorbell::default();
        let mut frames = Frames::start(Blocked { sent, resume }, bell.clone()).unwrap();
        frames.submit().unwrap();
        frames.bytes.borrow_mut().extend(b"one");
        frames.submit().unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), b"one");
        assert!(frames.prepare(true, FrameKind::Normal).unwrap());
        frames.bytes.borrow_mut().extend(b"two");
        frames.submit().unwrap();
        assert!(!frames.prepare(true, FrameKind::Normal).unwrap());
        go.send(()).unwrap();
        assert!(bell.wait(Some(Instant::now() + Duration::from_secs(5))));
        assert!(frames.prepare(true, FrameKind::Normal).unwrap());
        go.send(()).unwrap();
        frames.finish().unwrap();
        assert_eq!(rx.try_recv().unwrap(), b"two");
        assert!(rx.try_recv().is_err());
        assert!(!bell.wait(Some(Instant::now())));
    }

    #[test]
    fn only_an_unclaimed_busy_diff_can_join_one_result() {
        let (sent, rx) = mpsc::channel();
        let (go, resume) = mpsc::channel();
        let bell = Doorbell::default();
        let mut frames = Frames::start(Blocked { sent, resume }, bell.clone()).unwrap();
        frames.bytes.borrow_mut().extend(b"previous");
        frames.submit().unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"previous"
        );

        assert!(frames.prepare(true, FrameKind::SearchBusy).unwrap());
        frames.bytes.borrow_mut().extend(b"cursor+busy");
        frames.submit().unwrap();
        assert!(!frames.prepare(true, FrameKind::Normal).unwrap());
        assert!(!frames.prepare(true, FrameKind::SearchBusy).unwrap());
        assert!(frames.prepare(true, FrameKind::SearchResult).unwrap());
        frames.bytes.borrow_mut().extend(b"+result");
        frames.submit().unwrap();
        assert!(!frames.prepare(true, FrameKind::SearchResult).unwrap());
        go.send(()).unwrap();
        assert!(bell.wait(Some(Instant::now() + Duration::from_secs(5))));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"cursor+busy+result"
        );
        go.send(()).unwrap();
        frames.finish().unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn writer_claim_between_prepare_and_submit_keeps_both_diffs() {
        let (sent, rx) = mpsc::channel();
        let (go, resume) = mpsc::channel();
        let mut frames = Frames::start(Blocked { sent, resume }, Doorbell::default()).unwrap();
        frames.bytes.borrow_mut().extend(b"previous");
        frames.submit().unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"previous"
        );
        assert!(frames.prepare(true, FrameKind::SearchBusy).unwrap());
        frames.bytes.borrow_mut().extend(b"busy");
        frames.submit().unwrap();
        assert!(frames.prepare(true, FrameKind::SearchResult).unwrap());
        go.send(()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), b"busy");
        frames.bytes.borrow_mut().extend(b"result");
        frames.submit().unwrap();
        go.send(()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), b"result");
        go.send(()).unwrap();
        frames.finish().unwrap();
    }

    #[test]
    fn failed_last_flush_wakes_idle_ui_and_reaches_shutdown() {
        let (sent, _rx) = mpsc::channel();
        let (_, resume) = mpsc::channel();
        let bell = Doorbell::default();
        let mut frames = Frames::start(Blocked { sent, resume }, bell.clone()).unwrap();
        frames.bytes.borrow_mut().extend(b"last");
        frames.submit().unwrap();
        assert!(bell.wait(Some(Instant::now() + Duration::from_secs(5))));
        assert_eq!(
            frames.finish().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
