//! Reduce console round trips for text already queued behind a key. Crossterm
//! reads one Windows record per call, including separate Shift and key-up
//! records. Keep it as the blocking reader and decoder for shortcuts,
//! non-ASCII text and every event outside the supported prefix.
use super::{KeyCode, KeyEvent, KeyModifiers};
use winapi::um::{
    consoleapi::ReadConsoleInputW,
    processenv::GetStdHandle,
    winbase::STD_INPUT_HANDLE,
    wincon::PeekConsoleInputW,
    wincontypes::{
        INPUT_RECORD, KEY_EVENT, LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED, RIGHT_ALT_PRESSED,
        RIGHT_CTRL_PRESSED, SHIFT_PRESSED,
    },
    winuser::{
        VK_CONTROL, VK_END, VK_HOME, VK_OEM_1, VK_OEM_3, VK_OEM_4, VK_OEM_8, VK_PACKET, VK_RETURN,
        VK_SHIFT, VK_SPACE,
    },
};

enum TextRecord {
    Key(KeyEvent),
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
    if key.bKeyDown == 0 {
        return TextRecord::Ignore;
    }
    let state = key.dwControlKeyState;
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

fn has_followup(records: &[INPUT_RECORD]) -> bool {
    // Ctrl+U is a decoder boundary, but it is still input following Find.
    records
        .iter()
        .any(|r| !matches!(classify(r), TextRecord::Ignore))
}

pub(super) fn drain_text(mut emit: impl FnMut(KeyEvent)) -> bool {
    // SAFETY: the terminal-input thread is the only reader. Peek without
    // waiting, then consume at most the supported prefix. Both calls write
    // into the same fixed array of plain Windows INPUT_RECORDs. The standard
    // handle is borrowed, and a non-console handle simply fails the peek.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut records: [INPUT_RECORD; 128] = unsafe { std::mem::zeroed() };
    let mut count = 0;
    if unsafe {
        PeekConsoleInputW(
            handle,
            records.as_mut_ptr(),
            records.len() as u32,
            &mut count,
        )
    } == 0
    {
        return false;
    }
    let queued = has_followup(&records[..count as usize]);
    let prefix = records[..count as usize]
        .iter()
        .take_while(|record| !matches!(classify(record), TextRecord::Boundary))
        .count();
    if prefix < 2
        || unsafe { ReadConsoleInputW(handle, records.as_mut_ptr(), prefix as u32, &mut count) }
            == 0
    {
        return queued;
    }
    for record in &records[..count as usize] {
        if let TextRecord::Key(key) = classify(record) {
            emit(key);
        }
    }
    queued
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
    fn shortcut_after_find_counts_as_input_but_key_releases_do_not() {
        let mut records = vec![
            key(0x53, 115, 0, false),
            key(VK_SHIFT, 0, SHIFT_PRESSED, false),
            key(VK_CONTROL, 0, LEFT_CTRL_PRESSED, true),
        ];
        assert!(!has_followup(&records));
        records.push(key(0x55, 21, LEFT_CTRL_PRESSED, true));
        assert!(has_followup(&records));
        assert!(has_followup(&[key(VK_RETURN, 13, 0, true)]));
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
            .take_while(|x| !matches!(x, TextRecord::Boundary))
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
            repeat,
            key(VK_HOME, 0, SHIFT_PRESSED, true),
            key(VK_PACKET, 0xd800, 0, true),
            key(VK_PACKET, 0x641c, 0, true),
            key(0x55, 21, LEFT_CTRL_PRESSED, true),
            key(0x35, 53, LEFT_ALT_PRESSED, true),
            key(0x51, 113, RIGHT_CTRL_PRESSED, true),
        ] {
            assert!(matches!(classify(&record), TextRecord::Boundary));
        }
    }
}
