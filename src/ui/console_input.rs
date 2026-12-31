//! Batch only a verified console prefix. Crossterm retains ownership of
//! shortcuts, non-ASCII text, mouse/focus state and other complex events.
use super::{Input, KeyCode, KeyEvent, KeyModifiers, event};
use crate::search_timing::mark;
use std::{
    fs::{File, OpenOptions},
    os::windows::io::AsRawHandle,
};
use winapi::um::{
    consoleapi::ReadConsoleInputW,
    synchapi::WaitForSingleObject,
    winbase::{INFINITE, WAIT_OBJECT_0},
    wincon::PeekConsoleInputW,
    wincontypes::{
        CAPSLOCK_ON, INPUT_RECORD, KEY_EVENT, LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED,
        RIGHT_ALT_PRESSED, RIGHT_CTRL_PRESSED, SHIFT_PRESSED,
    },
    winuser::{
        GetForegroundWindow, GetKeyboardLayout, GetWindowThreadProcessId, ToUnicodeEx, VK_CONTROL,
        VK_END, VK_HOME, VK_MENU, VK_OEM_1, VK_OEM_3, VK_OEM_4, VK_OEM_8, VK_PACKET, VK_RETURN,
        VK_SHIFT, VK_SPACE,
    },
};

enum TextRecord {
    Key(KeyEvent),
    CtrlU(u16),
    Ignore,
    Boundary,
}

fn classify(record: &INPUT_RECORD) -> TextRecord {
    if record.EventType != KEY_EVENT {
        return TextRecord::Boundary;
    }
    // SAFETY: KEY_EVENT selects KeyEvent and we use the wide console API.
    let key = unsafe { record.Event.KeyEvent() };
    let code = unsafe { *key.uChar.UnicodeChar() };
    let vk = i32::from(key.wVirtualKeyCode);
    if vk == VK_SHIFT || vk == VK_CONTROL {
        return TextRecord::Ignore;
    }
    if code > 0x7e || key.wRepeatCount != 1 {
        return TextRecord::Boundary;
    }
    if vk == VK_MENU {
        return TextRecord::Boundary;
    }
    if key.bKeyDown == 0 {
        return TextRecord::Ignore;
    }
    let state = key.dwControlKeyState;
    // A complete Find packet often contains Ctrl+U. A control character
    // alone is ambiguous; verify the active layout before consuming it.
    let modifiers = state
        & (LEFT_ALT_PRESSED
            | RIGHT_ALT_PRESSED
            | LEFT_CTRL_PRESSED
            | RIGHT_CTRL_PRESSED
            | SHIFT_PRESSED
            | CAPSLOCK_ON);
    if vk == i32::from(b'U')
        && code == 0x15
        && matches!(modifiers, LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)
    {
        return TextRecord::CtrlU(key.wVirtualScanCode);
    }
    if state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED | LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0
    {
        return TextRecord::Boundary;
    }
    let mut modifiers = KeyModifiers::NONE;
    modifiers.set(KeyModifiers::SHIFT, state & SHIFT_PRESSED != 0);
    // Keep a confirmation and following navigation in the same input batch.
    // Otherwise a queued second Find can miss the first filter's read deadline.
    let code = match vk {
        VK_RETURN if modifiers.is_empty() => KeyCode::Enter,
        VK_HOME if modifiers.is_empty() => KeyCode::Home,
        VK_END if modifiers.is_empty() => KeyCode::End,
        VK_SPACE
        | 0x30..=0x39
        | 0x41..=0x5a
        | VK_OEM_1..=VK_OEM_3
        | VK_OEM_4..=VK_OEM_8
        | VK_PACKET
            if code >= 0x20 =>
        {
            KeyCode::Char(code as u8 as char)
        }
        _ => return TextRecord::Boundary,
    };
    TextRecord::Key(KeyEvent::new(code, modifiers))
}

fn maps_to_u(scan: u16) -> bool {
    // Match crossterm's unmodified foreground-layout translation. Do not
    // consume a dead key, a composed string or a different layout's command.
    let mut buf = [0u16; 8];
    let state = [0u8; 256];
    // SAFETY: input and output arrays have the sizes required by ToUnicodeEx.
    // Flag 4 asks Windows to leave its keyboard translation state untouched.
    let n = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        ToUnicodeEx(
            u32::from(b'U'),
            scan.into(),
            state.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            4,
            GetKeyboardLayout(thread),
        )
    };
    n == 1 && matches!(buf[0], 0x55 | 0x75)
}

fn prefix(records: &[INPUT_RECORD], mut validate: impl FnMut(u16) -> bool) -> (usize, bool) {
    let mut queued = false;
    let mut validated = None;
    for (i, record) in records.iter().enumerate() {
        match classify(record) {
            TextRecord::Ignore => continue,
            TextRecord::Key(_) => (),
            TextRecord::CtrlU(scan) if validated == Some(scan) || validate(scan) => {
                validated = Some(scan);
            }
            // A boundary still tells the UI there is follow-up input.
            _ => return (i, true),
        }
        queued = true;
    }
    (records.len(), queued)
}

// Only this thread reads the console. Never mix this path with event::poll,
// which can remove an event from the console and cache it in Crossterm.
pub(super) struct Reader {
    console: Option<File>,
    // A non-key event can interrupt a UTF-16 surrogate pair in the decoder.
    // Let it see the next key as well, even if that key looks like ASCII.
    decoder_pending: bool,
}

type Message = (Result<Input, String>, bool, Vec<KeyEvent>);

impl Reader {
    pub(super) fn new() -> Self {
        // Use the same console as Crossterm even when stdin is redirected.
        // Retain a shared handle for the lifetime of the input thread.
        Self {
            console: OpenOptions::new()
                .read(true)
                .write(true)
                .open(r"\\.\CONIN$")
                .ok(),
            decoder_pending: false,
        }
    }

    pub(super) fn read(&mut self) -> Message {
        if !self.decoder_pending
            && let Some(console) = &self.console
            && let Some((key, queued, tail)) = read_keys(console)
        {
            return (Ok(Input::Key(key)), queued, tail);
        }
        mark("input_read");
        mark("fallback_read");
        let input = event::read().map_err(|e| e.to_string());
        mark("fallback_read_done");
        mark("input_read_done");
        self.decoder_pending = !matches!(input, Ok(Input::Key(_)));
        (input, false, Vec::new())
    }
}

// The 128-event UI pass counts decoded keys. A shifted character can
// occupy four console records (modifier down, key down/up, modifier up).
// Read a bounded prefix large enough to keep the commit with a text burst;
// the UI still yields after 128 events and keeps any tail in order.
const CONSOLE_RECORDS: usize = 256;

fn read_keys(console: &File) -> Option<Keys> {
    let handle = console.as_raw_handle().cast();
    // SAFETY: INPUT_RECORD is a plain Windows record, zero is valid.
    let mut records: [INPUT_RECORD; CONSOLE_RECORDS] = unsafe { std::mem::zeroed() };
    loop {
        mark("input_read");
        mark("console_wait");
        // SAFETY: the shared CONIN$ handle stays open throughout this call.
        let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
        mark("console_wait_done");
        mark("input_read_done");
        if wait != WAIT_OBJECT_0 {
            return None;
        }
        mark("input_batch");
        let result = take_prefix(console, &mut records);
        mark("input_batch_done");
        match result {
            Prefix::Keys(keys) => return Some(keys),
            Prefix::Fallback => return None,
            // Key-up or bare modifier only. Wait for more input without
            // sending an empty message or making a partial frame dirty.
            Prefix::Ignored => continue,
        }
    }
}

type Keys = (KeyEvent, bool, Vec<KeyEvent>);

enum Prefix {
    Keys(Keys),
    Ignored,
    Fallback,
}

fn take_prefix(console: &File, records: &mut [INPUT_RECORD]) -> Prefix {
    let handle = console.as_raw_handle().cast();
    let mut available = 0;
    mark("console_peek");
    // SAFETY: same live console, one reader, and space for the specified count.
    let ok = unsafe {
        PeekConsoleInputW(
            handle,
            records.as_mut_ptr(),
            records.len() as u32,
            &mut available,
        )
    };
    mark("console_peek_done");
    if ok == 0 || available == 0 {
        return Prefix::Fallback;
    }
    let (length, _) = prefix(&records[..available as usize], maps_to_u);
    if length == 0 {
        // Leave the first unsupported record in place for Crossterm.
        return Prefix::Fallback;
    }
    let mut count = 0;
    mark("console_take");
    // SAFETY: consume only the verified prefix of the peeked records, never
    // the following shortcut, mouse, focus, resize or Unicode event.
    let ok = unsafe { ReadConsoleInputW(handle, records.as_mut_ptr(), length as u32, &mut count) };
    mark("console_take_done");
    if ok == 0 || count == 0 {
        return Prefix::Fallback;
    }
    keys(&records[..count as usize], count < available).map_or(Prefix::Ignored, Prefix::Keys)
}

fn keys(records: &[INPUT_RECORD], more: bool) -> Option<Keys> {
    let mut keys = records.iter().filter_map(|r| match classify(r) {
        TextRecord::Key(key) => Some(key),
        TextRecord::CtrlU(_) => Some(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        _ => None,
    });
    let first = keys.next()?;
    let tail: Vec<_> = keys.collect();
    // Report only records beyond this prefix. Inputs tracks the remaining
    // decoded keys as it consumes the batch, including after a UI yield.
    Some((first, more, tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use winapi::um::wincontypes::MOUSE_EVENT;

    fn key(vk: i32, code: u16, state: u32, down: bool) -> INPUT_RECORD {
        // SAFETY: zero is valid for all the fields. Initialize the key variant.
        unsafe {
            let mut input: INPUT_RECORD = std::mem::zeroed();
            input.EventType = KEY_EVENT;
            let k = input.Event.KeyEvent_mut();
            k.bKeyDown = i32::from(down);
            k.wVirtualKeyCode = vk as u16;
            k.wRepeatCount = 1;
            k.dwControlKeyState = state;
            *k.uChar.UnicodeChar_mut() = code;
            input
        }
    }

    #[test]
    fn a_lone_find_is_immediate_and_ignorable_records_do_not_notify() {
        let records = [
            key(VK_SHIFT, 0, 0, false),
            key(0x53, 115, 0, true),
            key(0x53, 115, 0, false),
            key(VK_CONTROL, 0, LEFT_CTRL_PRESSED, true),
        ];
        let find = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        assert_eq!(keys(&records, false), Some((find, false, vec![])));
        assert_eq!(keys(&records, true), Some((find, true, vec![])));
        assert!(keys(&records[2..], false).is_none());
    }

    #[test]
    fn trailing_find_and_releases_leave_no_following_console_input() {
        let records = [
            key(VK_HOME, 0, 0, true),
            key(0x53, 115, 0, true),
            key(0x53, 115, 0, false),
        ];
        let (first, more, tail) = keys(&records, false).unwrap();
        assert_eq!(first.code, KeyCode::Home);
        assert!(!more);
        assert_eq!(
            tail,
            [KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)]
        );
    }

    #[test]
    fn prefix_from_first_record_does_not_consume_the_following_decoder_event() {
        let records = [
            key(0x53, 115, 0, true),
            key(0x55, 21, LEFT_CTRL_PRESSED, true),
            key(0x41, 65, SHIFT_PRESSED, true),
            key(VK_RETURN, 13, 0, true),
            key(VK_HOME, 0, 0, true),
            key(VK_PACKET, 0xd800, 0, true),
        ];
        let (n, _) = prefix(&records, |_| true);
        assert_eq!(n, 5);
        let (first, queued, tail) = keys(&records[..n], n < records.len()).unwrap();
        assert_eq!(first.code, KeyCode::Char('s'));
        assert!(queued);
        assert_eq!(
            tail,
            [
                KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT),
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            ]
        );
        assert_eq!(prefix(&records[1..], |_| false).0, 0);
    }

    #[test]
    fn shortcut_after_find_counts_as_input_but_key_releases_do_not() {
        let mut records = vec![
            key(0x53, 115, 0, false),
            key(VK_SHIFT, 0, SHIFT_PRESSED, false),
            key(VK_CONTROL, 0, LEFT_CTRL_PRESSED, true),
        ];
        assert_eq!(prefix(&records, |_| false), (3, false));
        records.push(key(0x55, 21, LEFT_CTRL_PRESSED, true));
        assert_eq!(prefix(&records, |_| false), (3, true));
        assert_eq!(prefix(&[key(VK_RETURN, 13, 0, true)], |_| false), (1, true));
    }

    #[test]
    fn clear_text_and_confirm_stay_together_only_on_a_matching_layout() {
        let records = [
            key(0x55, 21, LEFT_CTRL_PRESSED, true),
            key(0x55, 21, LEFT_CTRL_PRESSED, false),
            key(0x41, 65, SHIFT_PRESSED, true),
            key(VK_RETURN, 13, 0, true),
            key(VK_HOME, 0, 0, true),
            key(0x55, 21, RIGHT_CTRL_PRESSED, true),
            key(0x1b, 27, 0, true),
        ];
        let mut calls = 0;
        assert_eq!(
            prefix(&records, |_| {
                calls += 1;
                true
            }),
            (6, true)
        );
        assert_eq!(calls, 1);
        assert_eq!(prefix(&records, |_| false), (0, true));
        for state in [
            SHIFT_PRESSED,
            RIGHT_ALT_PRESSED,
            LEFT_ALT_PRESSED,
            CAPSLOCK_ON,
            RIGHT_CTRL_PRESSED,
        ] {
            assert_eq!(
                prefix(&[key(0x55, 21, state | LEFT_CTRL_PRESSED, true)], |_| true),
                (0, true)
            );
        }
    }

    #[test]
    fn shifted_text_does_not_split_confirmation_and_navigation_at_128_raw_records() {
        let mut records = Vec::new();
        for _ in 0..32 {
            records.extend([
                key(VK_SHIFT, 0, SHIFT_PRESSED, true),
                key(0x41, 65, SHIFT_PRESSED, true),
                key(0x41, 65, SHIFT_PRESSED, false),
                key(VK_SHIFT, 0, 0, false),
            ]);
        }
        records.extend([
            key(VK_RETURN, 13, 0, true),
            key(VK_HOME, 0, 0, true),
            key(VK_PACKET, 0xd800, 0, true),
        ]);
        let visible = &records[..CONSOLE_RECORDS.min(records.len())];
        let (take, _) = prefix(visible, |_| true);
        assert_eq!(take, 130);
        let (first, queued, tail) = keys(&visible[..take], true).unwrap();
        assert_eq!(first.code, KeyCode::Char('A'));
        assert!(queued);
        assert_eq!(tail.len(), 33);
        assert_eq!(tail[31].code, KeyCode::Enter);
        assert_eq!(tail[32].code, KeyCode::Home);
        assert!(matches!(classify(&visible[take]), TextRecord::Boundary));
    }

    #[test]
    fn queued_text_keeps_case_confirmation_and_navigation_in_order_until_a_shortcut() {
        let records = [
            key(VK_SHIFT, 0, SHIFT_PRESSED, true),
            key(0x41, 65, SHIFT_PRESSED, true),
            key(0x41, 65, SHIFT_PRESSED, false),
            key(VK_SHIFT, 0, 0, false),
            key(0xbe, 46, 0, true),
            key(0x32, 50, 0, true),
            key(VK_RETURN, 13, 0, true),
            key(VK_HOME, 0, 0, true),
            key(0x53, 115, 0, true),
            key(0x55, 21, LEFT_CTRL_PRESSED, true),
            key(0x42, 98, 0, true),
        ];
        let keys: Vec<_> = records
            .iter()
            .map(classify)
            .take_while(|x| matches!(x, TextRecord::Key(_) | TextRecord::Ignore))
            .filter_map(|x| {
                if let TextRecord::Key(key) = x {
                    Some(key)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            keys,
            [
                KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT),
                KeyEvent::new(KeyCode::Char('.'), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            ]
        );
    }

    #[test]
    fn non_text_shortcuts_surrogates_and_repeats_are_left_for_crossterm() {
        let mut mouse = key(0, 0, 0, false);
        mouse.EventType = MOUSE_EVENT;
        let mut repeat = key(0x41, 97, 0, true);
        unsafe { repeat.Event.KeyEvent_mut().wRepeatCount = 2 };
        for record in [
            mouse,
            key(VK_MENU, 65, 0, false),
            repeat,
            key(VK_HOME, 0, SHIFT_PRESSED, true),
            key(VK_PACKET, 0xd800, 0, true),
            key(VK_PACKET, 0x641c, 0, true),
            key(0x54, 21, LEFT_CTRL_PRESSED, true),
            key(0x35, 53, LEFT_ALT_PRESSED, true),
            key(0x51, 113, RIGHT_CTRL_PRESSED, true),
        ] {
            assert!(matches!(classify(&record), TextRecord::Boundary));
        }
    }
}
