//! Optional ConPTY search diagnostics. Only fixed stage names, timestamps,
//! durations, counts and native error codes are recorded. Flush after the UI
//! loop, so writing the trace is outside the measured interval.
#[cfg(windows)]
mod platform {
    use std::{
        fs::File,
        io::{BufWriter, Write},
        path::PathBuf,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(ticks: *mut i64) -> i32;
        fn GetLastError() -> u32;
    }

    const LIMIT: usize = 65_536;
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    struct Stage {
        ticks: i64,
        name: &'static str,
        batch: Option<(u64, usize)>,
    }
    static EVENTS: Mutex<Vec<Stage>> = Mutex::new(Vec::new());
    static WAITS: Mutex<Vec<WaitTrace>> = Mutex::new(Vec::new());

    pub(crate) struct Capture {
        stages: File,
        waits: PathBuf,
    }

    pub(crate) fn start() -> Option<Capture> {
        let dir = PathBuf::from(std::env::var_os("DEBUGTUI_SEARCH_TIMING_DIR")?);
        if !dir.is_absolute() {
            return None;
        }
        let path = dir.join(format!("stages-{}.csv", std::process::id()));
        let file = File::create_new(path).ok()?;
        ACTIVE.store(true, Ordering::Release);
        mark("pref_trace");
        Some(Capture {
            stages: file,
            waits: dir.join(format!("waits-{}.csv", std::process::id())),
        })
    }

    #[inline]
    pub(crate) fn enabled() -> bool {
        ACTIVE.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn mark(stage: &'static str) {
        if enabled()
            && let Some(ticks) = clock()
        {
            record(ticks, stage);
        }
    }

    fn clock() -> Option<i64> {
        let mut ticks = 0;
        // SAFETY: QPC writes one LARGE_INTEGER to this live, aligned i64.
        (unsafe { QueryPerformanceCounter(&mut ticks) } != 0).then_some(ticks)
    }

    #[cold]
    fn record(ticks: i64, stage: &'static str) {
        push(Stage {
            ticks,
            name: stage,
            batch: None,
        });
    }

    #[inline]
    pub(crate) fn batch(name: &'static str, batch: u64, keys: usize) {
        if enabled()
            && let Some(ticks) = clock()
        {
            push(Stage {
                ticks,
                name,
                batch: Some((batch, keys)),
            });
        }
    }

    #[cold]
    fn push(stage: Stage) {
        let mut events = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        if events.len() < LIMIT && ACTIVE.load(Ordering::Relaxed) {
            events.push(stage);
        }
    }

    const WAIT_TIMEOUT: u32 = 258;
    const WAIT_FAILED: u32 = u32::MAX;
    // Diagnostic threshold only. Never extend an actual deadline.
    const LATE: Duration = Duration::from_millis(10);

    fn outcome(result: u32) -> &'static str {
        match result {
            0 => "timer_event",
            1 => "timer_elapsed",
            WAIT_TIMEOUT => "timer_timeout",
            WAIT_FAILED => "timer_failed",
            _ => "timer_unexpected",
        }
    }

    /// One row per native UI wait. A return code alone cannot tell us whether
    /// the monotonic deadline was reached or a condition variable was needed.
    #[derive(Default)]
    pub(crate) struct WaitTrace {
        q: i64,
        returned: i64,
        done: i64,
        result: u32,
        error: Option<u32>,
        timeout_ms: u32,
        wait: Duration,
        remaining: Duration,
        condvar_count: u32,
        condvar: Duration,
        late: Duration,
    }

    #[inline]
    pub(crate) fn native_wait(
        timeout_ms: u32,
        wait: impl FnOnce() -> u32,
    ) -> (u32, Option<WaitTrace>) {
        if !enabled() {
            return (wait(), None);
        }
        measured_wait(timeout_ms, wait)
    }

    #[cold]
    fn measured_wait(timeout_ms: u32, wait: impl FnOnce() -> u32) -> (u32, Option<WaitTrace>) {
        let q = clock();
        let start = Instant::now();
        let result = wait();
        // SAFETY: Read this thread's error before any clock or cleanup call.
        let error = (result == WAIT_FAILED).then(|| unsafe { GetLastError() });
        let duration = start.elapsed();
        let (Some(q), Some(returned)) = (q, clock()) else {
            return (result, None);
        };
        record(returned, outcome(result));
        let trace = WaitTrace {
            q,
            returned,
            result,
            error,
            timeout_ms,
            wait: duration,
            ..WaitTrace::default()
        };
        (result, Some(trace))
    }

    impl WaitTrace {
        pub(crate) fn recheck(&mut self, deadline: Instant) {
            self.remaining = deadline.saturating_duration_since(Instant::now());
        }

        // Capture before arming the final timer. Keep the row pending so
        // that an arm failure still attaches CV supplementation to it.
        pub(crate) fn checkpoint(&mut self) {
            self.done = clock().unwrap_or(self.returned);
        }

        pub(crate) fn begin_condvar(&mut self) -> Instant {
            mark("timer_condvar");
            self.condvar_count += 1;
            Instant::now()
        }

        pub(crate) fn end_condvar(&mut self, start: Instant) {
            self.condvar += start.elapsed();
        }

        fn check_late(&mut self, deadline: Instant, now: Instant) -> bool {
            self.late = now.saturating_duration_since(deadline);
            self.late >= LATE
        }

        pub(crate) fn finish(mut self, deadline: Instant) {
            let late = self.check_late(deadline, Instant::now());
            let Some(done) = clock() else { return };
            self.done = done;
            if late {
                record(done, "timer_late");
            }
            self.save();
        }

        pub(crate) fn save(self) {
            let mut waits = WAITS.lock().unwrap_or_else(|e| e.into_inner());
            if waits.len() < LIMIT && enabled() {
                waits.push(self);
            }
        }
    }

    fn write_waits(out: &mut impl Write, waits: &[WaitTrace]) -> std::io::Result<()> {
        writeln!(
            out,
            "q,returned,done,event,result,error,timeout_ms,wait_ns,remaining_ns,condvar_count,condvar_ns,late_ns"
        )?;
        for row in waits {
            writeln!(
                out,
                "{},{},{},{},{},{},{},{},{},{},{},{}",
                row.q,
                row.returned,
                row.done,
                outcome(row.result),
                row.result,
                row.error.map(|e| e.to_string()).unwrap_or_default(),
                row.timeout_ms,
                row.wait.as_nanos(),
                row.remaining.as_nanos(),
                row.condvar_count,
                row.condvar.as_nanos(),
                row.late.as_nanos(),
            )?;
        }
        Ok(())
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            ACTIVE.store(false, Ordering::Release);
            let mut events = std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
            let waits = std::mem::take(&mut *WAITS.lock().unwrap_or_else(|e| e.into_inner()));
            events.sort_by_key(|e| e.ticks);
            let mut out = BufWriter::new(&self.stages);
            let _ = writeln!(out, "q,event,batch,keys");
            for Stage {
                ticks: q,
                name: event,
                batch,
            } in events
            {
                let written = match batch {
                    Some((id, keys)) => writeln!(out, "{q},{event},{id},{keys}"),
                    None => writeln!(out, "{q},{event},,"),
                };
                if written.is_err() {
                    break;
                }
            }
            if let Ok(file) = File::create_new(&self.waits) {
                let _ = write_waits(&mut BufWriter::new(file), &waits);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn timeouts_and_unexpected_results_do_not_inherit_an_os_error() {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetLastError(code: u32);
            }
            for (code, event, error) in [
                (0, "timer_event", None),
                (1, "timer_elapsed", None),
                (258, "timer_timeout", None),
                (u32::MAX, "timer_failed", Some(6)),
                (2, "timer_unexpected", None),
            ] {
                let (result, trace) = measured_wait(31, || {
                    // SAFETY: simulates a native call on this test thread only.
                    unsafe { SetLastError(6) };
                    code
                });
                let row = trace.unwrap();
                assert_eq!(result, code);
                assert_eq!(outcome(row.result), event);
                assert_eq!(row.error, error);
                assert!(row.returned >= row.q);
                assert_eq!(row.condvar_count, 0);
            }
        }

        #[test]
        fn supplement_and_deadline_miss_are_independent_of_native_result() {
            let mut row = WaitTrace {
                result: WAIT_TIMEOUT,
                ..WaitTrace::default()
            };
            let at = Instant::now();
            row.recheck(at);
            assert_eq!(row.remaining, Duration::ZERO);
            assert_eq!(row.condvar_count, 0);
            assert!(!row.check_late(at + LATE, at));
            assert_eq!(row.late, Duration::ZERO);
            assert!(!row.check_late(at, at + Duration::from_nanos(9_999_999)));
            assert!(row.check_late(at, at + Duration::from_millis(10)));
            for _ in 0..2 {
                let start = row.begin_condvar();
                row.end_condvar(start);
            }
            assert_eq!(row.condvar_count, 2);
            assert_eq!(outcome(row.result), "timer_timeout");
        }

        #[test]
        fn wait_details_use_qpc_and_nanoseconds_with_optional_error() {
            let rows = [
                WaitTrace {
                    q: 1,
                    returned: 2,
                    done: 3,
                    result: WAIT_TIMEOUT,
                    timeout_ms: 31,
                    wait: Duration::from_millis(30),
                    ..WaitTrace::default()
                },
                WaitTrace {
                    result: WAIT_FAILED,
                    error: Some(6),
                    remaining: Duration::from_micros(12),
                    condvar_count: 1,
                    condvar: Duration::from_micros(13),
                    late: Duration::from_nanos(1000),
                    ..WaitTrace::default()
                },
            ];
            let mut bytes = Vec::new();
            write_waits(&mut bytes, &rows).unwrap();
            let text = String::from_utf8(bytes).unwrap();
            let lines: Vec<_> = text.lines().collect();
            assert_eq!(lines.len(), 3);
            assert_eq!(
                lines[0],
                "q,returned,done,event,result,error,timeout_ms,wait_ns,remaining_ns,condvar_count,condvar_ns,late_ns"
            );
            assert_eq!(lines[1], "1,2,3,timer_timeout,258,,31,30000000,0,0,0,0");
            assert_eq!(
                lines[2],
                "0,0,0,timer_failed,4294967295,6,0,0,12000,1,13000,1000"
            );
        }
    }
}

#[cfg(windows)]
pub(crate) use platform::{WaitTrace, batch, enabled, mark, native_wait, start};

#[cfg(not(windows))]
pub(crate) fn mark(_: &'static str) {}

#[cfg(not(windows))]
pub(crate) fn batch(_: &'static str, _: u64, _: usize) {}

#[cfg(not(windows))]
pub(crate) fn enabled() -> bool {
    false
}

/// The pref_* stages have their own batch ID space. The begin row identifies
/// the source, and the final row reports the number of retry waits entered.
pub(crate) enum PreferenceKind {
    Register = 1,
    Ui = 2,
    Watch = 3,
}

pub(crate) struct PreferenceTrace {
    id: u64,
    retries: usize,
    outcome: &'static str,
}

impl PreferenceTrace {
    pub(crate) fn begin(kind: PreferenceKind) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = if enabled() {
            NEXT.fetch_add(1, Ordering::Relaxed)
        } else {
            0
        };
        let trace = Self {
            id,
            retries: 0,
            outcome: "pref_failed",
        };
        trace.record("pref_begin", kind as usize);
        trace
    }

    fn record(&self, stage: &'static str, value: usize) {
        #[cfg(all(test, windows))]
        TEST_PREFERENCES.with_borrow_mut(|events| {
            if let Some(events) = events {
                events.push((stage, value));
            }
        });
        if self.id != 0 {
            batch(stage, self.id, value);
        }
    }

    pub(crate) fn mark(&self, stage: &'static str) {
        self.record(stage, self.retries);
    }

    #[cfg(windows)]
    pub(crate) fn error(&self, stage: &'static str, error: &std::io::Error) {
        self.record(stage, error.raw_os_error().unwrap_or_default() as usize);
    }

    #[cfg(windows)]
    pub(crate) fn retry(&mut self, delay_ms: u64) {
        self.retries += 1;
        self.record("pref_retry_wait", delay_ms as usize);
    }

    pub(crate) fn saved(&mut self) {
        self.outcome = "pref_saved";
    }

    pub(crate) fn unchanged(&mut self) {
        self.outcome = "pref_unchanged";
    }
}

impl Drop for PreferenceTrace {
    fn drop(&mut self) {
        // Covers early errors as well, including lock and TOML failures.
        self.mark(self.outcome);
    }
}

// Avoid enabling global QPC capture in parallel unit tests.
#[cfg(all(test, windows))]
type PreferenceEvents = Vec<(&'static str, usize)>;

#[cfg(all(test, windows))]
thread_local! {
    static TEST_PREFERENCES: std::cell::RefCell<Option<PreferenceEvents>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, windows))]
pub(crate) fn preference_events(test: impl FnOnce()) -> PreferenceEvents {
    TEST_PREFERENCES.set(Some(Vec::new()));
    test();
    TEST_PREFERENCES.take().unwrap()
}
