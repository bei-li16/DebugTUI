//! Leases and physical context guards shared by explicitly verified adapters.
use super::*;
use crate::registers::Reason;

fn raw_word(word: &str) -> Option<u32> {
    let digits = word.strip_prefix("0x")?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

impl Engine {
    pub(super) fn physical_adapter_read(
        &mut self,
        operation: &str,
        label: &str,
    ) -> Result<String, (Reason, String)> {
        let context = self.register_context();
        if context.frame != 0 {
            return Err((
                Reason::AccessRestricted,
                format!("{label} requires current physical frame 0"),
            ));
        }
        let services = crate::debug_access::for_project(&self.project)
            .map_err(|error| (Reason::TransportError, error))?;
        let mut leases = services
            .iter()
            .map(|service| service.acquire(false))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| (Reason::TransportError, error))?;
        self.check_register_read_cancelled()
            .map_err(|error| (Reason::Unknown, error))?;
        let thread = self
            .write_thread()
            .map_err(|error| (Reason::AccessRestricted, error))?;
        let frame = self
            .mi("-stack-info-frame")
            .map_err(|error| (Reason::TransportError, error))?;
        if frame
            .data
            .field("frame")
            .is_none_or(|frame| frame.string("level") != "0")
        {
            return Err((
                Reason::AccessRestricted,
                "Actual GDB frame is not current physical frame 0".into(),
            ));
        }
        let response = self.register_tcl_value(operation, label);
        if let Some(error) = self.register_access_fault.clone() {
            for lease in &mut leases {
                lease.quarantine(&error);
            }
            self.snapshot.register_probe = None;
            self.state(state::FAULT);
            return Err((Reason::TransportError, error));
        }
        // Every native read starts with `midr RAW` (GIC prefixes `view NAME`).
        // A conflicting header can only veto I/O. The protocol-specific parser and
        // final context guards must still succeed before we retain any identity.
        if let Ok(text) = &response {
            let mut words = text.split_whitespace();
            let key = match words.next() {
                Some("view") => words.nth(1),
                key => key,
            };
            if key == Some("midr")
                && let Some(raw) = words.next().and_then(raw_word)
            {
                self.check_midr(raw.into())
                    .map_err(|error| (Reason::ReaderUnsupported, error))?;
                // The MIDR operation also reports the CPU word independently of
                // the external header. A split identity invalidates even a first read.
                if label == "R52 read midr"
                    && let Some(cpu) = words.next_back().and_then(raw_word)
                    && words.next_back() == Some("value")
                    && cpu != raw
                {
                    self.invalidate_r52_identity();
                    return Err((
                        Reason::ReaderUnsupported,
                        "CPU and external MIDR mismatch".into(),
                    ));
                }
            }
        }
        let final_thread = self.write_thread().map_err(|error| {
            self.snapshot.register_probe = None;
            (Reason::AccessRestricted, error)
        })?;
        let final_frame = self.mi("-stack-info-frame").map_err(|error| {
            self.snapshot.register_probe = None;
            (Reason::TransportError, error)
        })?;
        if thread != final_thread
            || self.register_context() != context
            || final_frame
                .data
                .field("frame")
                .is_none_or(|frame| frame.string("level") != "0")
        {
            self.snapshot.register_probe = None;
            return Err((
                Reason::AccessRestricted,
                format!("Physical context changed during {label}; sample discarded"),
            ));
        }
        response
    }
}
