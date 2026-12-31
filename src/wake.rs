//! Lets a worker sleep until any of its producers has queued work.
//!
//! Each worker owns one doorbell and still receives on its ordinary channels.
//! Producers send first and ring second; the worker drains every channel after
//! each wake, so a ring that lands between draining and waiting is never lost.
use std::{
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::Instant,
};

#[cfg(windows)]
mod ui_timer;

// Give a long, uninterrupted UI debounce one scheduling opportunity before
// it is due. Anchor it to the existing deadline so an input or a worker
// notification cannot keep starting new checkpoints for the same read.
#[cfg(any(windows, test))]
fn read_checkpoint(now: Instant, deadline: Instant) -> Option<Instant> {
    use std::time::Duration;
    // Leave at least 8 ms on the first timer and 12 ms on the final timer.
    // Short waits (including those already split by a frame) stay single.
    let tail = Duration::from_millis(12);
    (deadline.saturating_duration_since(now) >= Duration::from_millis(8) + tail)
        .then(|| deadline - tail)
}

#[derive(Default)]
struct State {
    rung: bool,
    #[cfg(windows)]
    timed_wait: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    #[cfg(windows)]
    timer: Option<ui_timer::Timer>,
}

#[derive(Clone, Default)]
pub struct Doorbell(Arc<Shared>);

impl Doorbell {
    /// Only the terminal's single consumer needs short, precise frame and
    /// debounce deadlines. Worker bells and untimed waits keep using the CV.
    pub(crate) fn for_ui() -> Self {
        Self(Arc::new(Shared {
            #[cfg(windows)]
            timer: ui_timer::Timer::new(),
            ..Shared::default()
        }))
    }

    /// A full UI pass following a bounded drain is itself the response to
    /// earlier rings. Acknowledge before checking *any* of its inboxes, so
    /// a send racing with the checks still guarantees a subsequent wake.
    pub(crate) fn begin_drain(&self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rung = false;
    }

    pub fn ring(&self) {
        // A batch may enqueue many events before the consumer next waits.
        // The first transition already guarantees a drain of every channel.
        let mut pending = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        if pending.rung {
            return;
        }
        pending.rung = true;
        #[cfg(windows)]
        if pending.timed_wait
            && let Some(timer) = &self.0.timer
        {
            timer.interrupt();
            return;
        }
        drop(pending);
        self.0.wake.notify_all();
    }

    /// Sleeps until rung or until `deadline` (forever without one), then
    /// clears the bell. Returns false when the deadline passed unrung.
    pub fn wait(&self, deadline: Option<Instant>) -> bool {
        self.wait_until(deadline, false)
    }

    /// Only for an exact search awaiting an automatic read. The intermediate
    /// wake is private to the bell: no UI pass or early read is triggered.
    pub(crate) fn wait_for_read(&self, deadline: Instant) -> bool {
        self.wait_until(Some(deadline), true)
    }

    fn wait_until(&self, deadline: Option<Instant>, _read: bool) -> bool {
        let Shared { state, wake, .. } = &*self.0;
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        // Arm and change the wake destination under the same lock as ring().
        // The event stays signalled even if a producer beats the native wait.
        #[cfg(windows)]
        let mut trace: Option<crate::search_timing::WaitTrace> = None;
        #[cfg(windows)]
        if !guard.rung
            && let (Some(timer), Some(at)) = (&self.0.timer, deadline)
        {
            let checkpoint = if _read {
                read_checkpoint(Instant::now(), at)
            } else {
                None
            };
            for target in checkpoint.into_iter().chain([at]) {
                let Some(timeout) = timer.arm(target) else {
                    break;
                };
                guard.timed_wait = true;
                drop(guard);
                // Record both native waits against the *business* deadline.
                // If rearming fails, the last row still owns any CV fallback.
                if let Some(first) = trace.take() {
                    // Rearmed before the business deadline. A scheduling
                    // delay after the second arm belongs to the final wait.
                    first.save();
                }
                if target != at {
                    crate::search_timing::mark("read_checkpoint");
                }
                let (can_rearm, row) = timer.wait(timeout);
                guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                guard.timed_wait = false;
                trace = row;
                if let Some(row) = &mut trace {
                    row.recheck(at);
                    if target != at {
                        row.checkpoint();
                    }
                }
                if guard.rung || !can_rearm {
                    break;
                }
            }
        }
        // A native timeout is a hint. Recheck the monotonic deadline and fall
        // back to the CV for any remainder on early wake or API failure.
        while !guard.rung {
            guard = match deadline {
                None => wake.wait(guard).unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    // Only an actual CV call after a native UI wait counts.
                    #[cfg(windows)]
                    let supplement = trace.as_mut().map(|row| row.begin_condvar());
                    let resumed = wake
                        .wait_timeout(guard, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    #[cfg(windows)]
                    if let (Some(row), Some(start)) = (&mut trace, supplement) {
                        row.end_condvar(start);
                    }
                    resumed
                }
            };
        }
        let rung = guard.rung;
        guard.rung = false;
        drop(guard);
        #[cfg(windows)]
        if let (Some(row), Some(at)) = (trace, deadline) {
            row.finish(at);
        }
        rung
    }
}

/// Rings when dropped. As the last field of a handle it fires after the
/// handle's channel senders are gone, so the woken worker sees the disconnect.
#[derive(Default)]
pub struct RingOnDrop(pub Doorbell);

impl Drop for RingOnDrop {
    fn drop(&mut self) {
        self.0.ring();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{thread, time::Duration};

    #[test]
    fn voluntary_drain_consumes_old_wake_but_preserves_concurrent_work() {
        let bell = Doorbell::for_ui();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(1).unwrap();
        bell.ring();
        bell.begin_drain();
        assert_eq!(rx.try_recv(), Ok(1));
        assert!(!bell.wait(Some(Instant::now())));
        bell.begin_drain();
        assert!(rx.try_recv().is_err());
        tx.send(2).unwrap();
        bell.ring();
        assert!(bell.wait(Some(Instant::now())));
        assert_eq!(rx.try_recv(), Ok(2));
    }

    #[test]
    fn read_checkpoint_is_bounded_and_does_not_slide_on_interrupts() {
        let start = Instant::now();
        let end = start + Duration::from_millis(30);
        let first = start + Duration::from_millis(18);
        assert_eq!(read_checkpoint(start, end), Some(first));
        assert_eq!(
            read_checkpoint(start + Duration::from_millis(10), end),
            Some(first)
        );
        for now in [start + Duration::from_millis(11), first, end] {
            assert_eq!(read_checkpoint(now, end), None);
        }
        assert_eq!(read_checkpoint(end, start), None);
    }

    #[test]
    fn read_wait_preserves_the_original_deadline_and_pending_rings() {
        // Include the no-timer fallback even on machines with native timers.
        for bell in [Doorbell::for_ui(), Doorbell::default()] {
            bell.ring();
            assert!(bell.wait_for_read(Instant::now() + Duration::from_millis(30)));
            let end = Instant::now() + Duration::from_millis(30);
            assert!(!bell.wait_for_read(end));
            assert!(Instant::now() >= end);
            assert!(!bell.wait_for_read(end));
        }
    }

    #[test]
    fn read_wake_cannot_lose_a_ring_across_the_checkpoint() {
        let bell = Doorbell::for_ui();
        let producer = bell.clone();
        let deadline = Instant::now() + Duration::from_millis(30);
        let thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(18));
            producer.ring();
        });
        let notified = bell.wait_for_read(deadline);
        thread.join().unwrap();
        // A delayed producer may ring after expiry. Its signal then belongs
        // to the next wait; neither a lost signal nor a duplicate is valid.
        assert_ne!(notified, bell.wait(Some(Instant::now())));
        assert!(!bell.wait(Some(Instant::now())));
    }

    #[test]
    fn ui_wait_keeps_pre_rings_and_rechecks_each_deadline() {
        let bell = Doorbell::for_ui();
        bell.ring();
        bell.ring();
        let now = Instant::now();
        assert!(bell.wait(Some(now)));
        assert!(!bell.wait(Some(now)));
        for ms in [1, 30] {
            let deadline = Instant::now() + Duration::from_millis(ms);
            assert!(!bell.wait(Some(deadline)));
            assert!(Instant::now() >= deadline);
        }
    }

    #[test]
    fn ui_timer_is_interruptible_and_an_old_timeout_cannot_release_the_next_wait() {
        let bell = Doorbell::for_ui();
        let ringer = bell.clone();
        let worker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            ringer.ring();
        });
        assert!(bell.wait(Some(Instant::now() + Duration::from_secs(1))));
        worker.join().unwrap();
        let deadline = Instant::now() + Duration::from_millis(10);
        assert!(!bell.wait(Some(deadline)));
        assert!(Instant::now() >= deadline);
        bell.ring();
        assert!(bell.wait(None));
    }

    #[test]
    fn rings_are_kept_until_waited_and_deadlines_end_quiet_waits() {
        let bell = Doorbell::default();
        bell.ring();
        bell.ring();
        assert!(bell.wait(None), "a ring before waiting is not lost");
        let start = Instant::now();
        assert!(!bell.wait(Some(start + Duration::from_millis(30))));
        assert!(start.elapsed() >= Duration::from_millis(30));
        assert!(!bell.wait(Some(start)), "a past deadline returns at once");
    }

    #[test]
    fn another_thread_wakes_a_waiter_and_drop_rings_last() {
        let bell = Doorbell::default();
        let ringer = bell.clone();
        let worker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            ringer.ring();
        });
        assert!(bell.wait(Some(Instant::now() + Duration::from_secs(10))));
        worker.join().unwrap();

        struct Handle {
            _sender: std::sync::mpsc::Sender<()>,
            _bell: RingOnDrop,
        }
        let (sender, receiver) = std::sync::mpsc::channel::<()>();
        let handle = Handle {
            _sender: sender,
            _bell: RingOnDrop(bell.clone()),
        };
        drop(handle);
        assert!(bell.wait(None));
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }
}
