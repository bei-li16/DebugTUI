//! Full-screen backend. Ratatui asks for a draw and a cursor operation even
//! when no cells changed. Avoid sending a reset and Hide for such frames.
use crate::search_timing::{enabled, mark};
use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
};
use std::io::{self, BufWriter, Write};

#[cfg(windows)]
mod frames;
#[cfg(windows)]
mod windows_output;
#[cfg(windows)]
mod windows_size;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum FrameKind {
    #[default]
    Normal,
    SearchBusy,
    SearchResult,
}

struct Output<W> {
    inner: W,
    pending: bool,
    #[cfg(windows)]
    capture: Option<frames::Buffer>,
}

impl<W: Write> Write for Output<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        #[cfg(windows)]
        if let Some(bytes) = &self.capture {
            // Crossterm can flush a cursor move or a clear during a draw.
            // Keep those commands in the same ordered frame as the cells.
            return bytes.borrow_mut().write(data);
        }
        mark("write");
        let result = self.inner.write(data);
        mark("write_done");
        self.pending |= matches!(result, Ok(n) if n > 0);
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending {
            return Ok(());
        }
        mark("flush");
        let result = self.inner.flush();
        mark("flush_done");
        result?;
        self.pending = false;
        Ok(())
    }
}

pub(super) struct Screen<W: Write> {
    inner: CrosstermBackend<BufWriter<Output<W>>>,
    hidden: bool,
    #[cfg(windows)]
    window: Option<windows_size::Window>,
    #[cfg(windows)]
    frames: Option<frames::Frames>,
}

impl<W: Write> Screen<W> {
    #[cfg(windows)]
    pub(super) fn watch_size(&mut self, size: Size, bell: crate::wake::Doorbell) {
        // Retain the ordinary synchronous backend if a verifier cannot start.
        self.window = windows_size::Window::start(size, bell).ok();
    }

    #[cfg(windows)]
    pub(super) fn resized(&mut self, width: u16, height: u16) {
        if let Some(window) = &mut self.window {
            window.resize(width, height);
        }
    }

    #[cfg(windows)]
    pub(super) fn poll_size(&mut self) -> bool {
        self.window.as_mut().is_some_and(windows_size::Window::poll)
    }

    pub(super) fn new(inner: W) -> Self {
        Self::build(
            inner,
            #[cfg(windows)]
            None,
        )
    }

    fn build(inner: W, #[cfg(windows)] frames: Option<frames::Frames>) -> Self {
        // Keep a full redraw together. The terminal is dropped before the
        // guard restores the console modes.
        let out = Output {
            inner,
            pending: false,
            #[cfg(windows)]
            capture: frames.as_ref().map(|f| f.bytes.clone()),
        };
        Self {
            inner: CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, out)),
            hidden: false,
            #[cfg(windows)]
            window: None,
            #[cfg(windows)]
            frames,
        }
    }
}

impl Screen<io::Stdout> {
    pub(super) fn console(_bell: &crate::wake::Doorbell) -> Self {
        // Without ANSI support crossterm can issue direct WinAPI commands,
        // which cannot safely race a queued diff. Keep that path synchronous.
        #[cfg(windows)]
        if crossterm::ansi_support::supports_ansi()
            && let Ok(frames) = frames::Frames::start(windows_output::Console::new(), _bell.clone())
        {
            return Self::build(io::stdout(), Some(frames));
        }
        Self::new(io::stdout())
    }

    pub(super) fn ready(&mut self, _dirty: bool, _kind: FrameKind) -> io::Result<bool> {
        #[cfg(windows)]
        if let Some(frames) = &mut self.frames {
            return frames.prepare(_dirty, _kind);
        }
        Ok(true)
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(frames) = &mut self.frames {
            return frames.finish();
        }
        Ok(())
    }
}

impl<W: Write> Backend for Screen<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        if enabled() {
            // The diff is lazy. Separate it from ANSI encoding only while
            // profiling. Production still streams the iterator directly.
            mark("diff");
            let updates: Vec<_> = content.collect();
            mark("diff_done");
            if updates.is_empty() {
                mark("empty");
                return Ok(());
            }
            mark("encode");
            let result = self.inner.draw(updates.into_iter());
            mark("encode_done");
            return result;
        }
        let mut updates = content.peekable();
        if updates.peek().is_none() {
            return Ok(());
        }
        self.inner.draw(updates)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        if !self.hidden {
            self.inner.hide_cursor()?;
            self.hidden = true;
        }
        Ok(())
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.hidden = false;
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, pos: P) -> io::Result<()> {
        self.inner.set_cursor_position(pos)
    }
    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }
    fn clear_region(&mut self, region: ClearType) -> io::Result<()> {
        self.inner.clear_region(region)
    }
    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n)
    }
    fn size(&self) -> io::Result<Size> {
        #[cfg(windows)]
        if let Some(window) = &self.window {
            mark("terminal_size_cached");
            return Ok(window.size());
        }
        mark("terminal_size");
        let size = self.inner.size();
        mark("terminal_size_done");
        size
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)?;
        #[cfg(windows)]
        if let Some(frames) = &mut self.frames {
            frames.submit()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_empty_draws_emit_no_terminal_commands() {
        let mut bytes = Vec::new();
        {
            let mut screen = Screen::new(&mut bytes);
            for _ in 0..2 {
                screen.draw(std::iter::empty()).unwrap();
                screen.flush().unwrap();
            }
        }
        assert!(bytes.is_empty());
    }

    #[test]
    fn changed_cells_are_flushed_even_without_cursor_changes() {
        let mut bytes = Vec::new();
        let mut cell = Cell::default();
        cell.set_symbol("Z");
        {
            let mut screen = Screen::new(&mut bytes);
            screen.draw(std::iter::once((2, 1, &cell))).unwrap();
            screen.flush().unwrap();
            screen.draw(std::iter::empty()).unwrap();
            screen.flush().unwrap();
        }
        assert_eq!(bytes.iter().filter(|&&b| b == b'Z').count(), 1);
    }

    #[test]
    fn failed_flush_is_retried_and_successful_flush_is_not_repeated() {
        struct Sink(usize);
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0 += 1;
                if self.0 == 1 {
                    return Err(io::Error::other("busy"));
                }
                Ok(())
            }
        }
        let mut output = Output {
            inner: Sink(0),
            pending: false,
            #[cfg(windows)]
            capture: None,
        };
        output.flush().unwrap();
        output.write_all(b"text").unwrap();
        assert!(output.flush().is_err());
        output.flush().unwrap();
        output.flush().unwrap();
        assert_eq!(output.inner.0, 2);
    }
}
