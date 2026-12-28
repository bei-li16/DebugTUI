//! Optional ConPTY search diagnostics. Store only fixed stage names and QPC
//! ticks, never keystrokes, register data or project paths. Flush after the UI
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
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(ticks: *mut i64) -> i32;
    }

    const LIMIT: usize = 65_536;
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static EVENTS: Mutex<Vec<(i64, &'static str)>> = Mutex::new(Vec::new());

    pub(crate) struct Capture(File);

    pub(crate) fn start() -> Option<Capture> {
        let dir = PathBuf::from(std::env::var_os("DEBUGTUI_SEARCH_TIMING_DIR")?);
        if !dir.is_absolute() {
            return None;
        }
        let path = dir.join(format!("stages-{}.csv", std::process::id()));
        let file = File::create_new(path).ok()?;
        ACTIVE.store(true, Ordering::Release);
        Some(Capture(file))
    }

    #[inline]
    pub(crate) fn enabled() -> bool {
        ACTIVE.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn mark(stage: &'static str) {
        if enabled() {
            record(stage);
        }
    }

    #[cold]
    fn record(stage: &'static str) {
        let mut ticks = 0;
        // SAFETY: QPC writes one LARGE_INTEGER to this live, aligned i64.
        if unsafe { QueryPerformanceCounter(&mut ticks) } == 0 {
            return;
        }
        let mut events = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        if events.len() < LIMIT && ACTIVE.load(Ordering::Relaxed) {
            events.push((ticks, stage));
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            ACTIVE.store(false, Ordering::Release);
            let mut events = std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
            events.sort_by_key(|&(q, _)| q);
            let mut out = BufWriter::new(&self.0);
            let _ = writeln!(out, "q,event");
            for (q, event) in events {
                if writeln!(out, "{q},{event}").is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use platform::{enabled, mark, start};

#[cfg(not(windows))]
pub(crate) fn mark(_: &'static str) {}

#[cfg(not(windows))]
pub(crate) fn enabled() -> bool {
    false
}
