//! One console read plus its immediately available prefix is published as a
//! single message. Keep the tail across frame, navigation and fairness breaks.
#[cfg(not(windows))]
use super::event;
use super::{Input, KeyEvent, KeyEventKind};
use crate::{search_timing, wake::Doorbell};
use std::sync::mpsc::{self, TryRecvError};

type Event = Result<Input, String>;

struct Batch {
    id: u64,
    first: Event,
    more_records: bool,
    tail: Vec<KeyEvent>,
}

#[derive(Default)]
struct Pending {
    id: u64,
    count: usize,
    more_records: bool,
    tail: std::vec::IntoIter<KeyEvent>,
}

impl Pending {
    fn queued(&self) -> bool {
        self.more_records || self.tail.len() != 0
    }
}

pub(super) struct Inputs {
    rx: mpsc::Receiver<Batch>,
    pending: Pending,
}

impl Inputs {
    pub(super) fn start(bell: Doorbell) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("terminal-input".into())
            .spawn(move || {
                let mut id = 0u64;
                #[cfg(windows)]
                let mut reader = super::console_input::Reader::new();
                loop {
                    #[cfg(windows)]
                    let (first, more_records, tail) = reader.read();
                    #[cfg(not(windows))]
                    let (first, more_records, tail) =
                        (event::read().map_err(|e| e.to_string()), false, Vec::new());
                    if matches!(&first, Ok(Input::Key(k)) if k.kind == KeyEventKind::Release) {
                        continue;
                    }
                    let failed = first.is_err();
                    id += 1;
                    let count = tail.len() + 1;
                    search_timing::batch("input", id, count);
                    if tx
                        .send(Batch {
                            id,
                            first,
                            more_records,
                            tail,
                        })
                        .is_err()
                    {
                        break;
                    }
                    search_timing::batch("ring", id, count);
                    bell.ring();
                    if failed {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            rx,
            pending: Pending::default(),
        })
    }

    pub(super) fn try_recv(&mut self) -> Result<(Event, bool), TryRecvError> {
        if let Some(key) = self.pending.tail.next() {
            return Ok((Ok(Input::Key(key)), self.pending.queued()));
        }
        let batch = self.rx.try_recv()?;
        self.pending = Pending {
            id: batch.id,
            count: batch.tail.len() + 1,
            more_records: batch.more_records,
            tail: batch.tail.into_iter(),
        };
        Ok((batch.first, self.pending.queued()))
    }

    // A peek can precede a draw. Mark the actual consumption separately.
    pub(super) fn mark_dequeue(&self) {
        search_timing::batch("dequeue", self.pending.id, self.pending.count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::KeyModifiers;
    use crossterm::event::KeyCode;

    #[test]
    fn trailing_find_is_immediate_unless_text_or_a_decoder_boundary_follows() {
        let home = KeyEvent::new(KeyCode::Home, KeyModifiers::NONE);
        let find = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        let clear = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        for (tail, more_records, expect_queued) in [
            (vec![find], false, false),
            (vec![find, clear], false, true),
            (vec![find], true, true),
        ] {
            let (tx, rx) = mpsc::channel();
            let mut inputs = Inputs {
                rx,
                pending: Pending::default(),
            };
            tx.send(Batch {
                id: 1,
                first: Ok(Input::Key(home)),
                more_records,
                tail,
            })
            .unwrap();
            assert_eq!(inputs.try_recv(), Ok((Ok(Input::Key(home)), true)));
            assert_eq!(inputs.try_recv(), Ok((Ok(Input::Key(find)), expect_queued)));
            if !more_records && expect_queued {
                assert_eq!(inputs.try_recv(), Ok((Ok(Input::Key(clear)), false)));
            }
        }
    }

    #[test]
    fn prefetched_tail_survives_a_yield_and_precedes_the_next_message_and_eof() {
        let (tx, rx) = mpsc::channel();
        let mut inputs = Inputs {
            rx,
            pending: Pending::default(),
        };
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let tail = vec![
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            key(KeyCode::Char('x')),
            key(KeyCode::Enter),
            key(KeyCode::Home),
        ];
        tx.send(Batch {
            id: 1,
            first: Ok(Input::Key(key(KeyCode::Char('s')))),
            more_records: true,
            tail: tail.clone(),
        })
        .unwrap();
        tx.send(Batch {
            id: 2,
            first: Err("done".into()),
            more_records: false,
            tail: vec![],
        })
        .unwrap();
        drop(tx);
        assert!(inputs.try_recv().unwrap().1);
        for k in tail {
            assert_eq!(inputs.try_recv(), Ok((Ok(Input::Key(k)), true)));
            assert_eq!((inputs.pending.id, inputs.pending.count), (1, 5));
        }
        assert_eq!(inputs.try_recv(), Ok((Err("done".into()), false)));
        assert_eq!(inputs.try_recv(), Err(TryRecvError::Disconnected));
    }
}
