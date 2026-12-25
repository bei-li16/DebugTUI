use super::*;

/// Check only owned servers. A quiet child can disappear without any GDB or
/// log activity, so the inbox needs a bounded deadline while it is running.
#[derive(Default)]
pub(crate) struct ServiceWatch(Option<Instant>);

impl ServiceWatch {
    pub(crate) fn exited(&mut self, child: Option<&mut Child>) -> bool {
        let Some(child) = child else {
            self.0 = None;
            return false;
        };
        let now = Instant::now();
        if self.0.is_some_and(|deadline| now < deadline) {
            return false;
        }
        let exited = matches!(child.try_wait(), Ok(Some(_)));
        self.0 = (!exited).then(|| now + Duration::from_millis(250));
        exited
    }
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Loss {
    Service,
    Target,
    Gdb,
}

impl Engine {
    pub(super) fn remote_diagnostic(&mut self, text: &str) {
        // Only GDB log records and MI errors are authoritative. A program
        // printing this text or a normal thread-group exit is not a link loss.
        let text = text.trim_start();
        if self.project.target.mode != "local"
            && ((text.starts_with("Remote communication error.")
                && text.contains("Target disconnected:"))
                || text.starts_with("Remote connection closed")
                || text.starts_with("Remote target disconnected"))
        {
            self.connection_lost(Loss::Target);
        }
    }

    pub(super) fn connection_lost(&mut self, loss: Loss) {
        if matches!(
            self.snapshot.state.as_str(),
            state::DISCONNECTING | state::DISCONNECTED
        ) {
            return;
        }
        if self.connection_loss.is_some() {
            if loss == Loss::Gdb {
                self.connection_loss = Some(loss);
            }
            return;
        }
        self.connection_loss = Some(loss);
        self.connected_gdb_endpoint = None;
        self.memory_connections.clear();
        self.memory_context_epoch = self.memory_context_epoch.wrapping_add(1);
        self.snapshot.memory_selection_epoch = self.snapshot.memory_selection_epoch.wrapping_add(1);
        self.watch_bindings.clear();
        self.guest_return = None;
        self.refresh_pending = false;
        self.execution_failure = None;
        self.snapshot.generation = self.snapshot.generation.wrapping_add(1);
        self.snapshot.stop_reason = "connection-lost".into();
        self.snapshot.frame = Frame::default();
        self.snapshot.stack.clear();
        self.snapshot.locals.clear();
        self.snapshot.watches.clear();
        self.snapshot.registers.clear();
        self.snapshot.memory.clear();
        self.snapshot.assembly.clear();
        self.state(state::FAULT);
        let reason = match loss {
            Loss::Gdb => "GDB closed the connection",
            Loss::Service => "Debug service exited unexpectedly",
            Loss::Target => "Remote target disconnected",
        };
        self.log(
            "error",
            format!("{reason}. Target state is unknown. Reconnect to recover."),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Engine {
        let (events, _) = mpsc::sync_channel(32);
        let mut engine = Engine::new(Project::default(), events, Arc::new(AtomicBool::new(false)));
        engine.snapshot.state = state::RUNNING.into();
        engine
    }

    fn receive(engine: &mut Engine, line: &str) {
        engine.record(Incoming::Record(mi::parse(line).unwrap().unwrap()));
    }

    #[test]
    fn openocd_eof_fences_the_running_snapshot_until_reconnect() {
        let mut engine = running();
        engine.snapshot.memory.push("stale".into());
        engine.refresh_pending = true;
        receive(&mut engine, r#"=thread-group-exited,id="i1""#);
        receive(
            &mut engine,
            r#"&"Remote communication error.  Target disconnected: No error.\n""#,
        );
        assert_eq!(engine.snapshot.state, state::FAULT);
        assert_eq!(engine.snapshot.stop_reason, "connection-lost");
        assert!(engine.snapshot.memory.is_empty());
        assert!(!engine.refresh_pending);
        let generation = engine.snapshot.generation;
        receive(&mut engine, r#"*running,thread-id="all""#);
        receive(&mut engine, r#"*stopped,reason="exited-normally""#);
        receive(&mut engine, r#"&"Remote connection closed\n""#);
        assert_eq!(engine.snapshot.state, state::FAULT);
        assert_eq!(engine.snapshot.generation, generation);
        engine.record(Incoming::Closed);
        assert!(matches!(engine.connection_loss, Some(Loss::Gdb)));
    }

    #[test]
    fn console_output_local_programs_and_normal_exit_are_not_link_failures() {
        let mut engine = running();
        receive(&mut engine, r#"@"Remote connection closed\n""#);
        receive(&mut engine, r#"~"Remote connection closed\n""#);
        receive(&mut engine, r#"&"Remote communication error. Retrying.\n""#);
        assert_eq!(engine.snapshot.state, state::RUNNING);
        receive(&mut engine, r#"=thread-group-exited,id="i1",exit-code="0""#);
        receive(&mut engine, r#"*stopped,reason="exited-normally""#);
        assert_eq!(engine.snapshot.state, state::READY);
        engine.project.target.mode = "local".into();
        receive(&mut engine, r#"&"Remote connection closed\n""#);
        assert!(engine.connection_loss.is_none());
    }
}
