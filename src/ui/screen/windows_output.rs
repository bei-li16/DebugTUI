//! Emit a complete, small ANSI diff in one console call. Returning from each
//! console call can cost another scheduling turn on a saturated Windows host.
//! Keep the ordinary stdout path for pipes and non-console terminals.
use std::{
    io::{self, Write},
    os::windows::io::AsRawHandle,
};
use winapi::um::consoleapi::{GetConsoleMode, WriteConsoleW};

pub(super) struct Console {
    stdout: io::Stdout,
    wide: Option<Vec<u16>>,
}

impl Console {
    pub(super) fn new() -> Self {
        let stdout = io::stdout();
        let mut mode = 0;
        // SAFETY: stdout owns the handle, and mode is a writable DWORD.
        let console = unsafe { GetConsoleMode(stdout.as_raw_handle().cast(), &mut mode) } != 0;
        Self {
            stdout,
            wide: console.then(Vec::new),
        }
    }
}

// The producer always submits complete UTF-8 frames. Never split a character
// to fit an output chunk, and never retransmit an already written prefix.
fn write_wide(
    buffer: &mut Vec<u16>,
    bytes: &[u8],
    mut write: impl FnMut(&[u16]) -> io::Result<usize>,
) -> io::Result<()> {
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    buffer.clear();
    buffer.extend(text.encode_utf16());
    let mut rest = buffer.as_slice();
    while !rest.is_empty() {
        let mut end = rest.len().min(8192);
        if (0xd800..=0xdbff).contains(&rest[end - 1]) {
            end -= 1;
        }
        // write_all would retry the entire UTF-8 frame on Interrupted. Once
        // a prefix is on screen, retry only the remaining UTF-16 units here.
        let n = match write(&rest[..end]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 || n > end {
            return Err(io::ErrorKind::WriteZero.into());
        }
        rest = &rest[n..];
    }
    Ok(())
}

impl Write for Console {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(wide) = &mut self.wide else {
            return self.stdout.write(data);
        };
        let handle = self.stdout.as_raw_handle().cast();
        write_wide(wide, data, |text| {
            let mut sent = 0;
            // SAFETY: the output thread holds stdout throughout the call.
            // text contains exactly the specified number of live UTF-16 units.
            let ok = unsafe {
                WriteConsoleW(
                    handle,
                    text.as_ptr().cast(),
                    text.len() as u32,
                    &mut sent,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(sent as usize)
        })?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.wide.is_some() {
            Ok(())
        } else {
            self.stdout.flush()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_frames_preserve_ansi_and_unicode_across_chunks_and_partial_writes() {
        let mut buffer = Vec::new();
        let data = format!("{}🦀\x1b[32m寄存器\x1b[0m", "A".repeat(8191));
        let mut output = Vec::new();
        write_wide(&mut buffer, data.as_bytes(), |part| {
            assert!(part.len() <= 8192);
            assert!(String::from_utf16(part).is_ok());
            let n = if output.is_empty() {
                assert_eq!(part.len(), 8191);
                3
            } else {
                part.len()
            };
            output.extend_from_slice(&part[..n]);
            Ok(n)
        })
        .unwrap();
        assert_eq!(String::from_utf16(&output).unwrap(), data);
    }

    #[test]
    fn interrupted_short_write_retries_only_the_unwritten_tail() {
        let mut buffer = Vec::new();
        let mut calls = 0;
        write_wide(&mut buffer, b"abc", |part| {
            calls += 1;
            match calls {
                1 => Ok(1),
                2 => Err(io::ErrorKind::Interrupted.into()),
                3 => {
                    assert_eq!(part, &[98, 99]);
                    Ok(2)
                }
                _ => panic!("unexpected write"),
            }
        })
        .unwrap();
        assert_eq!(calls, 3);
    }

    #[test]
    fn partial_error_does_not_replay_a_console_prefix() {
        let mut buffer = Vec::new();
        let mut calls = 0;
        let err = write_wide(&mut buffer, b"abc", |part| {
            calls += 1;
            if calls == 1 {
                return Ok(1);
            }
            assert_eq!(part, &[98, 99]);
            Err(io::ErrorKind::BrokenPipe.into())
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(calls, 2);
        assert_eq!(
            write_wide(&mut buffer, b"x", |_| Ok(0)).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
    }
}
