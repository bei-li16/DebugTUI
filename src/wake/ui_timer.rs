//! Interruptible per-UI-thread deadlines without changing system timer resolution.
use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use winapi::um::winnt::{STATUS_TIMEOUT, SYNCHRONIZE, TIMER_MODIFY_STATE};

const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 2;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(sa: *const c_void, manual: i32, initial: i32, name: *const u16) -> RawHandle;
    fn SetEvent(event: RawHandle) -> i32;
    fn ResetEvent(event: RawHandle) -> i32;
    fn CreateWaitableTimerExW(
        sa: *const c_void,
        name: *const u16,
        flags: u32,
        access: u32,
    ) -> RawHandle;
    fn SetWaitableTimer(
        timer: RawHandle,
        due: *const i64,
        period: i32,
        callback: Option<unsafe extern "system" fn(*mut c_void, u32, u32)>,
        argument: *mut c_void,
        resume: i32,
    ) -> i32;
    fn CancelWaitableTimer(timer: RawHandle) -> i32;
    fn WaitForMultipleObjects(n: u32, handles: *const RawHandle, all: i32, timeout: u32) -> u32;
}

pub(super) struct Timer {
    timer: OwnedHandle,
    event: OwnedHandle,
}

// Negative relative due times use 100 ns ticks. Round up rather than shortening
// a debounce window. Long idle deadlines can stay on the ordinary condvar.
fn relative(left: Duration) -> Option<i64> {
    if left.is_zero() || left > Duration::from_secs(1) {
        return None;
    }
    Some(-(left.as_nanos().div_ceil(100) as i64))
}

impl Timer {
    pub(super) fn new() -> Option<Self> {
        // SAFETY: both kernel objects are anonymous, private and non-inheritable.
        // Each successful create transfers a single handle to OwnedHandle.
        unsafe {
            let timer = CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                SYNCHRONIZE | TIMER_MODIFY_STATE,
            );
            if timer.is_null() {
                return None;
            }
            let timer = OwnedHandle::from_raw_handle(timer);
            let event = CreateEventW(null(), 0, 0, null());
            if event.is_null() {
                return None;
            }
            Some(Self {
                timer,
                event: OwnedHandle::from_raw_handle(event),
            })
        }
    }

    fn set(&self, due: i64) -> bool {
        // SAFETY: the timer is live, the aligned due time is copied synchronously,
        // and no APC or periodic callback is requested.
        unsafe { SetWaitableTimer(self.timer.as_raw_handle(), &due, 0, None, null_mut(), 0) != 0 }
    }

    pub(super) fn arm(&self, deadline: Instant) -> Option<u32> {
        let left = deadline.saturating_duration_since(Instant::now());
        let due = relative(left)?;
        // SAFETY: ring() and arm() share the doorbell lock. A racing event from
        // the *previous* timeout can only be cleared after its ring was consumed.
        if unsafe { ResetEvent(self.event.as_raw_handle()) } == 0 || !self.set(due) {
            return None;
        }
        crate::search_timing::mark("timer_arm");
        Some(left.as_nanos().div_ceil(1_000_000) as u32 + 1)
    }

    pub(super) fn interrupt(&self) {
        // SAFETY: the shared doorbell keeps this event live throughout the call.
        if unsafe { SetEvent(self.event.as_raw_handle()) } == 0 {
            // Also bound the native wait independently if signalling failed.
            self.set(-1);
        }
    }

    /// Only expiration and WAIT_TIMEOUT permit another native wait. A signal
    /// must go back to the consumer and API failures use the ordinary CV.
    pub(super) fn wait(&self, timeout: u32) -> (bool, Option<crate::search_timing::WaitTrace>) {
        let handles = [self.event.as_raw_handle(), self.timer.as_raw_handle()];
        let (result, trace) = crate::search_timing::native_wait(timeout, || {
            // SAFETY: both owned handles remain live. Only the UI thread waits.
            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout) }
        });
        if result != 1 {
            // SAFETY: the timer is private and won't be rearmed until we return.
            unsafe { CancelWaitableTimer(handles[1]) };
        }
        (matches!(result, 1 | STATUS_TIMEOUT), trace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_ticks_round_up_and_do_not_wrap_on_large_durations() {
        assert_eq!(relative(Duration::ZERO), None);
        assert_eq!(relative(Duration::from_nanos(1)), Some(-1));
        assert_eq!(relative(Duration::from_nanos(101)), Some(-2));
        assert_eq!(relative(Duration::from_millis(30)), Some(-300_000));
        assert_eq!(relative(Duration::from_millis(300)), Some(-3_000_000));
        assert_eq!(relative(Duration::MAX), None);
    }
}
