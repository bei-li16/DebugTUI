//! On-demand register access. No discovery sweep and no implicit core control.
use super::*;
use crate::registers::provenance::{Access, Derivation, Phase, Provenance, Route};
use crate::registers::{
    Catalogue, Context, Implementation, RawValue, Reader, Reason, Register, Sample, SampleView,
    State, m_profile,
};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;

#[derive(Default)]
pub(super) struct ReadCache {
    values: BTreeMap<String, RawValue>,
    pub(super) provenance: BTreeMap<String, Provenance>,
    manual: bool,
    /// Evidence local to this probe or read batch, unpublished until it completes.
    pub(super) facts: Option<BTreeMap<String, u64>>,
}

/// Stop-local identity survives discarded probes and independent read caches.
/// Only a physical CPU read can establish D13 for a legacy route.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StopMidr {
    LegacyD13,
    External(u128),
    Physical(u128),
}

impl Engine {
    pub(super) fn stop_midr(&self) -> Option<StopMidr> {
        let (stop, identity) = self.r52_identity.as_ref()?;
        let current = self.register_context();
        (self.snapshot.state == state::STOPPED
            && stop.session == current.session
            && stop.generation == current.generation
            && stop.core == current.core)
            .then_some(*identity)
    }

    pub(super) fn invalidate_r52_identity(&mut self) {
        self.r52_reprobe_required = true;
        self.r52_identity = None;
        self.invalidate_register_boundary();
    }

    pub(super) fn check_midr(&mut self, raw: u128) -> Result<(), String> {
        let mismatch = match self.stop_midr() {
            Some(StopMidr::External(old) | StopMidr::Physical(old)) => raw != old,
            Some(StopMidr::LegacyD13) => !crate::registers::r52_identity::is_adapted_r52(raw),
            None => false,
        };
        if mismatch {
            self.invalidate_r52_identity();
            return Err(
                "Current Debug evidence changed (physical MIDR mismatch); samples discarded".into(),
            );
        }
        Ok(())
    }

    pub(super) fn observe_midr(&mut self, raw: u128, physical: bool) -> Result<(), String> {
        self.check_midr(raw)?;
        if physical || !matches!(self.stop_midr(), Some(StopMidr::Physical(_))) {
            let identity = if physical {
                StopMidr::Physical(raw)
            } else {
                StopMidr::External(raw)
            };
            self.r52_identity = Some((self.register_context(), identity));
        }
        Ok(())
    }

    fn legacy_cp15_allowed(&self, catalogue: &Catalogue, register: &Register) -> bool {
        use crate::registers::r52_identity::{is_adapted_r52, reviewed};
        if self.r52_reprobe_required
            || !reviewed(register)
            || catalogue.architecture != "armv8-r-aarch32"
        {
            return false;
        }
        match self.stop_midr() {
            Some(StopMidr::Physical(raw)) => is_adapted_r52(raw),
            // Preserve the original, explicitly selected D13 catalogue. An external
            // observation can veto this exception but cannot extend it to a child.
            _ => {
                let known_other_cpu = matches!(self.r52_identity.as_ref(),
                    Some((_, StopMidr::Physical(raw) | StopMidr::External(raw))) if !is_adapted_r52(*raw));
                !known_other_cpu
                    && catalogue.cpu == "cortex-r52"
                    && matches!(self.project.registers.cpu.as_str(), "" | "cortex-r52")
                    && register.definition_origin.as_ref().is_some_and(|origin| {
                        origin.inheritance.len() == 1 && origin.overrides.is_none()
                    })
            }
        }
    }
}
impl std::ops::Deref for ReadCache {
    type Target = BTreeMap<String, RawValue>;
    fn deref(&self) -> &Self::Target {
        &self.values
    }
}
impl std::ops::DerefMut for ReadCache {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.values
    }
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
pub(super) fn new_session() -> u64 {
    NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
}

impl Engine {
    pub(super) fn register_access_denial(
        &self,
        catalogue: &Catalogue,
        register: &Register,
        facts: &BTreeMap<String, u64>,
    ) -> Option<(Reason, String)> {
        let checked_r52 = self.project.registers.cp15_command
            == crate::registers::r52_core::COMMAND
            && catalogue
                .read_dependencies(register)
                .is_ok_and(|dependencies| {
                    dependencies.iter().all(|r| {
                        r.scope == crate::registers::Scope::Core
                            && (matches!(r.reader, Reader::Alias { .. })
                                || (r.bits == 32
                                    && crate::registers::r52_core::Request::from_reader(&r.reader)
                                        .is_some()))
                    })
                });
        if checked_r52 {
            catalogue.checked_el2_backend_denial(
                register,
                facts,
                self.snapshot.state == state::STOPPED,
            )
        } else {
            catalogue.access_denial(register, facts, self.snapshot.state == state::STOPPED, None)
        }
    }

    pub(super) fn register_topology(&self) -> crate::registers::Topology {
        let mut topology = self.project.registers.topology.clone();
        if topology.chip.is_empty() {
            topology.chip = self.project.debug.chip.clone();
        }
        topology
    }
    // Check only between complete operations. The MI/Tcl transport keeps using
    // the session's exit flag so cancellation cannot skip selector restoration.
    pub(super) fn check_register_read_cancelled(&self) -> Result<(), String> {
        if self.read_cancel.load(Ordering::Relaxed) || self.cancellation.load(Ordering::Relaxed) {
            if let Some(fault) = &self.register_access_fault {
                return Err(format!("Register read outcome unknown; reconnect: {fault}"));
            }
            return Err(
                "Register read cancelled; current transaction completed, new results discarded"
                    .into(),
            );
        }
        Ok(())
    }
    pub(super) fn invalidate_register_samples(&mut self) {
        let context = self.register_context();
        self.invalidate_mpu_view();
        if self
            .snapshot
            .register_probe
            .as_ref()
            .is_some_and(|p| p.context != context || self.snapshot.state != state::STOPPED)
        {
            self.snapshot.register_probe = None;
        }
        for sample in &mut self.snapshot.register_samples {
            if !matches!(
                self.snapshot.state.as_str(),
                state::STOPPED | state::RUNNING
            ) || !sample.runtime_matches(self.snapshot.state == state::STOPPED)
                || !sample.applies(&context, sample.owner.as_deref())
            {
                sample.stale();
            }
        }
        if matches!(self.register_catalogue, Ok(Some(_))) {
            for variable in &mut self.snapshot.registers {
                variable.error = !self.snapshot.register_samples.iter().any(|sample| {
                    sample.state == State::Valid
                        && sample.source == format!("gdb:{}", variable.name)
                });
            }
        }
    }

    pub(super) fn invalidate_mpu_view(&mut self) {
        if let Some(view) = self
            .snapshot
            .register_cache
            .as_ref()
            .filter(|v| v.state == State::Valid)
        {
            let facts = self.effective_register_facts();
            let valid = self.snapshot.state == state::STOPPED
                && view.valid_for(&self.register_context())
                && self
                    .register_catalogue
                    .as_ref()
                    .ok()
                    .and_then(|c| c.as_ref())
                    .is_some_and(|(c, _)| c.cpu == "cortex-m7")
                && facts.get("mcache.clidr").copied()
                    == view
                        .clidr
                        .value
                        .as_ref()
                        .and_then(|v| v.integer().ok())
                        .and_then(|v| u64::try_from(v).ok())
                && facts.get("mcache.ctr").copied()
                    == view
                        .ctr
                        .value
                        .as_ref()
                        .and_then(|v| v.integer().ok())
                        .and_then(|v| u64::try_from(v).ok());
            if !valid {
                self.snapshot.register_cache.as_mut().unwrap().stale();
            }
        }
        let Some(view) = self
            .snapshot
            .register_mpu
            .as_ref()
            .filter(|v| v.state == State::Valid)
        else {
            return;
        };
        let valid = self.snapshot.state == state::STOPPED
            && view.valid_for(&self.register_context())
            && self
                .register_catalogue
                .as_ref()
                .ok()
                .and_then(|c| c.as_ref())
                .is_some_and(|(c, _)| c.cpu == view.cpu)
            && self.effective_register_facts().get("mpu.regions") == Some(&u64::from(view.count));
        if !valid {
            self.snapshot.register_mpu.as_mut().unwrap().stale();
        }
    }

    pub(super) fn invalidate_register_boundary(&mut self) {
        self.write_drafts.clear();
        self.watch_bindings.clear();
        self.snapshot.memory_selection_epoch = self.snapshot.memory_selection_epoch.wrapping_add(1);
        self.reg_names.clear();
        self.snapshot.generation += 1;
        self.snapshot.register_probe = None;
        self.invalidate_register_samples();
        self.snapshot.assembly.clear();
        self.snapshot.memory.clear();
        self.publish();
    }

    pub(super) fn register_sample_origin(
        &self,
        register: &Register,
        catalogue: &Catalogue,
    ) -> (SampleView, String, Option<String>) {
        let mut root = register;
        let mut aliases = Vec::new();
        for _ in 0..catalogue.registers.len() {
            let Reader::Alias { source, offset } = &root.reader else {
                break;
            };
            aliases.push(format!("alias:{source}@{offset}"));
            let Some(parent) = catalogue.register(source) else {
                return (SampleView::SelectedFrame, route_name(register), None);
            };
            root = parent;
        }
        let (view, route, gdb_name) = match &root.reader {
            reader
                if !self.project.registers.gic_command.is_empty()
                    && crate::registers::gic::route(reader).is_some() =>
            {
                (
                    SampleView::PhysicalCore,
                    format!("openocd:{}", self.project.registers.gic_command),
                    None,
                )
            }
            reader
                if !self.project.registers.pmu_command.is_empty()
                    && crate::registers::pmu::route(reader).is_some() =>
            {
                (
                    SampleView::PhysicalCore,
                    format!("openocd:{}", self.project.registers.pmu_command),
                    None,
                )
            }
            reader
                if !self.project.registers.timer_command.is_empty()
                    && crate::registers::timer::route(reader).is_some() =>
            {
                (
                    SampleView::PhysicalCore,
                    format!("openocd:{}", self.project.registers.timer_command),
                    None,
                )
            }
            Reader::Gdb { name } => (
                SampleView::SelectedFrame,
                format!("gdb:{name}"),
                Some(name.clone()),
            ),
            Reader::Cp15_64 { .. } if self.project.registers.cp15_64_command.is_empty() => (
                SampleView::SelectedFrame,
                format!("gdb:{}", root.id),
                Some(root.id.clone()),
            ),
            Reader::Cp15_64 { .. } => (
                SampleView::PhysicalCore,
                format!("openocd:{}", self.project.registers.cp15_64_command),
                None,
            ),
            Reader::Cp15 { .. }
                if self.project.registers.cp15_command == crate::registers::r52_core::COMMAND =>
            {
                (
                    SampleView::PhysicalCore,
                    format!("openocd:{}", self.project.registers.cp15_command),
                    None,
                )
            }
            Reader::Alias { .. } => (SampleView::SelectedFrame, route_name(root), None),
            _ => (SampleView::PhysicalCore, route_name(root), None),
        };
        aliases.push(route);
        (view, aliases.join(" <- "), gdb_name)
    }

    pub(super) fn selected_register_frame(&mut self) -> Result<(String, u32, String), String> {
        let thread = self.write_thread()?;
        let record = self.mi("-stack-info-frame")?;
        let frame = record
            .data
            .field("frame")
            .ok_or("GDB omitted the selected stack frame")?;
        let level = frame
            .string("level")
            .parse()
            .map_err(|_| "GDB omitted a valid frame level")?;
        let address = frame.string("addr");
        self.snapshot.frame = Frame::from_mi(frame);
        Ok((thread, level, address))
    }

    pub(super) fn register_context(&self) -> Context {
        Context {
            session: self.register_session,
            generation: self.snapshot.generation,
            core: self
                .project
                .preference_core
                .clone()
                .unwrap_or_else(|| "default".into()),
            frame: self.snapshot.frame.level,
        }
    }
    pub(super) fn registers_list(&self) -> Result<Json, String> {
        let configured = self.register_catalogue.as_ref().map_err(Clone::clone)?;
        let mut topology = self.project.registers.topology.clone();
        if topology.chip.is_empty() {
            topology.chip = self.project.debug.chip.clone();
        }
        let mut listing = match configured {
            Some((catalogue, source)) => {
                json!({"catalogue":catalogue,"definition_origins":catalogue.definition_origins(),"source":source,"context":self.register_context(),"topology":topology,"topology_source":"configuration","facts":self.effective_register_facts(),"probe":self.snapshot.register_probe,"fact_source":if self.snapshot.register_probe.is_some(){"configuration_and_current_target_observation"}else{"configuration"}})
            }
            None => json!({"catalogue":null,"source":"gdb","context":self.register_context()}),
        };
        listing["configuration"] = serde_json::to_value(
            self.project
                .register_configuration(&self.register_context().core),
        )
        .unwrap();
        Ok(listing)
    }
    pub(super) fn read_registers(&mut self, params: &Json) -> Result<Json, String> {
        crate::search_timing::mark("worker");
        self.drain_memory_notices();
        if !matches!(
            self.snapshot.state.as_str(),
            state::STOPPED | state::RUNNING
        ) {
            return Err("Register reads require a connected stopped or running target".into());
        }
        let read_state = self.snapshot.state.clone();
        let read_epoch = self.memory_context_epoch;
        let context = self.register_context();
        if let Some(expected) = params.get("context") {
            let expected: Context = serde_json::from_value(expected.clone())
                .map_err(|e| format!("Register context: {e}"))?;
            if expected != context {
                return Err(
                    "Register request belongs to an expired core, frame or stop context".into(),
                );
            }
        }
        let ids = params
            .get("ids")
            .and_then(Json::as_array)
            .ok_or("Register IDs are required")?;
        if ids.is_empty() || ids.len() > 128 {
            return Err("Read 1..128 register IDs per request".into());
        }
        let ids: Vec<&str> = ids
            .iter()
            .map(|id| id.as_str().ok_or("Register ID must be text"))
            .collect::<Result<_, _>>()?;
        let (catalogue, catalogue_source) = self
            .register_catalogue
            .as_ref()
            .map_err(Clone::clone)?
            .as_ref()
            .ok_or("Select a register catalogue first")?
            .clone();
        // Validate the complete request before touching the target.
        for id in &ids {
            if catalogue.register(id).is_none() {
                return Err(format!("Unknown register ID {id}"));
            }
        }
        let manual = params
            .get("manual")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let mut values = ReadCache {
            manual,
            ..Default::default()
        };
        if self.r52_reprobe_required {
            return Err("Physical MIDR changed; probe the current context before reading".into());
        }
        // Read only requested, safe identity inputs ahead of their consumers.
        // Do not publish partial samples or change the response order.
        let mut order: Vec<_> = ids.into_iter().enumerate().collect();
        let input_count = if read_state == state::STOPPED && context.frame == 0 {
            m_profile::order_batch_inputs(&catalogue, &mut order)
        } else {
            0
        };
        let mut results: Vec<(usize, Sample)> = Vec::with_capacity(order.len());
        let mut observations = None;
        let topology = self.register_topology();
        let mut frame_proof = None;
        for (index, id) in order {
            self.check_register_read_cancelled()?;
            self.drain_memory_notices();
            if self.register_context() != context
                || self.snapshot.state != read_state
                || (read_state == state::RUNNING && self.memory_context_epoch != read_epoch)
            {
                break;
            }
            let register = catalogue.register(id).unwrap();
            if input_count > 0 && results.len() == input_count {
                // Include failed attempts: a newer failure revokes an older
                // observation, even when both timestamps fall in the same ms.
                let mut current = self.snapshot.register_samples.clone();
                current.extend(results.iter().map(|(_, sample)| sample.clone()));
                values.facts = Some(catalogue.observation_facts_for_owners(
                    &self.project.registers.facts,
                    self.snapshot.register_probe.as_ref(),
                    &current,
                    &context,
                    &topology,
                ));
                observations = Some(current);
            }
            let evidence = catalogue
                .eligibility_with_owners(
                    register,
                    &self.project.registers.facts,
                    self.snapshot.register_probe.as_ref(),
                    observations
                        .as_deref()
                        .unwrap_or(&self.snapshot.register_samples),
                    &context,
                    &topology,
                )
                .with_catalogue_source(&catalogue_source);
            let implementation = evidence.implementation;
            let (readable, side_effect) = catalogue.read_policy(register);
            let owner = topology.owner(register.scope, &context.core);
            let (view, source, gdb_name) = self.register_sample_origin(register, &catalogue);
            let facts = values
                .facts
                .clone()
                .unwrap_or_else(|| self.effective_register_facts());
            let access_denial = self
                .register_access_denial(&catalogue, register, &facts)
                .or_else(|| {
                    if read_state == state::RUNNING {
                        crate::registers::running::denial(
                            &catalogue,
                            register,
                            &self.project.registers,
                            &self.project.memory_access,
                            &context.core,
                            owner.as_deref(),
                        )
                    } else {
                        None
                    }
                });
            let mut sample = Sample {
                id: id.into(),
                state: State::NotRead,
                implementation,
                reason: Reason::Unknown,
                detail: evidence.detail.clone(),
                value: None,
                owner,
                context: context.clone(),
                timestamp_ms: Stamp::now().elapsed_ms(self.session_started),
                source,
                view,
                owner_generation: None,
                provenance: Some(Provenance::declared(&register.reader)),
                last_value_provenance: None,
                eligibility: Some(evidence),
                last_value_eligibility: None,
            };
            if let Some((reason, detail)) = catalogue.declared_read_denial(register) {
                sample.state = if reason == Reason::AccessRestricted {
                    State::Unavailable
                } else {
                    State::Unsupported
                };
                sample.reason = reason;
                sample.detail = detail;
            } else if implementation == Implementation::No {
                sample.state = State::Unsupported;
                sample.reason = Reason::HardwareNotImplemented;
            } else if !readable {
                sample.reason = Reason::WriteOnly;
                sample.detail = "Register or alias dependency is write-only; no read sent".into();
            } else if sample.owner.is_none() {
                sample.state = State::Unavailable;
                sample.detail = "Register owner is unknown; configure chip/cluster topology".into();
            } else if let Some((reason, detail)) = access_denial {
                sample.state = State::Unavailable;
                sample.reason = reason;
                sample.detail = detail;
            } else if implementation == Implementation::Unknown
                && catalogue.has_presence_rule(register)
            {
                sample.state = State::Unavailable;
                sample.detail = m_profile::presence_hint(&catalogue, register, &facts)
                    .unwrap_or_else(|| "Register presence is unknown; read the defining field or probe capabilities first".into());
            } else if side_effect && !manual {
                sample.detail = "Reading has side effects; explicit manual read required".into();
            } else if implementation == Implementation::Unknown
                && sample
                    .eligibility
                    .as_ref()
                    .is_some_and(|e| !e.conditions.is_empty())
                && !manual
            {
                sample.detail =
                    "Capability is unknown; verify it or request an explicit manual read".into();
            } else {
                if read_state == state::RUNNING {
                    sample.view = SampleView::RunningMemory;
                }
                // Missing target-description entries remain isolated Reader unsupported results.
                // Only an actual GDB value read requires a selected-frame proof.
                let available = gdb_name
                    .as_deref()
                    .map(|name| self.gdb_register_index(name).map(|_| ()))
                    .unwrap_or(Ok(()));
                let attempted = available.is_ok();
                if attempted && sample.view == SampleView::SelectedFrame && frame_proof.is_none() {
                    match self.selected_register_frame() {
                        Ok(proof) if proof.1 == context.frame => frame_proof = Some(proof),
                        result => {
                            self.invalidate_register_boundary();
                            self.refresh_pending = true;
                            return Err(format!(
                                "Selected register frame could not be verified; samples discarded: {result:?}"
                            ));
                        }
                    }
                }
                let result = available
                    .and_then(|()| self.read_register_value(register, &catalogue, &mut values));
                if let Some(provenance) = values.provenance.get(id) {
                    sample.provenance = Some(provenance.clone());
                }
                if attempted
                    && sample.view == SampleView::SelectedFrame
                    && self.snapshot.state == state::STOPPED
                    && self.register_context() == context
                {
                    let final_proof = self.selected_register_frame();
                    if final_proof.as_ref().ok() != frame_proof.as_ref() {
                        self.invalidate_register_boundary();
                        self.refresh_pending = true;
                        return Err(format!(
                            "GDB thread/frame changed during register read; samples discarded: {final_proof:?}"
                        ));
                    }
                }
                match result {
                    Ok(value)
                        if self.register_context() == context
                            && self.snapshot.state == read_state =>
                    {
                        sample.value = Some(value);
                        sample.state = State::Valid;
                        sample.detail.clear();
                    }
                    Ok(_) => {
                        sample.state = State::Stale;
                        sample.detail =
                            "Target context or running state changed during the read".into();
                    }
                    Err((reason, error)) => {
                        sample.reason = reason;
                        sample.detail = error;
                        sample.state = match reason {
                            Reason::HardwareNotImplemented => {
                                sample.implementation = Implementation::No;
                                State::Unsupported
                            }
                            Reason::ReaderUnsupported => State::Unsupported,
                            Reason::AccessRestricted
                            | Reason::FeatureDisabled
                            | Reason::Unknown => State::Unavailable,
                            _ => State::Error,
                        };
                    }
                }
            }
            if manual && let Some(provenance) = &mut sample.provenance {
                provenance.acquisition = crate::registers::provenance::Acquisition::ManualRead;
            }
            results.push((index, sample));
            if self.register_context() != context
                || self.snapshot.state != read_state
                || (read_state == state::RUNNING && self.memory_context_epoch != read_epoch)
            {
                break;
            }
        }
        self.check_register_read_cancelled()?;
        self.drain_memory_notices();
        results.sort_by_key(|(index, _)| *index);
        let mut samples: Vec<_> = results.into_iter().map(|(_, sample)| sample).collect();
        for sample in &mut samples {
            if !matches!(
                self.snapshot.state.as_str(),
                state::STOPPED | state::RUNNING
            ) || (read_state == state::RUNNING && self.memory_context_epoch != read_epoch)
                || !sample.runtime_matches(self.snapshot.state == state::STOPPED)
                || !sample.applies(&self.register_context(), sample.owner.as_deref())
            {
                sample.stale();
            }
        }
        // A mismatch has already invalidated and published the old generation.
        // Return the failing attempt to the caller without overwriting that evidence.
        if !self.r52_reprobe_required {
            crate::search_timing::mark("store");
            self.store_register_samples(&samples, &catalogue);
            crate::search_timing::mark("stored");
        }
        // Prepare the reply before waking the coordinator. Keep snapshot
        // first in the FIFO, without a statistics/serialization gap before
        // the response that lets the UI display the result.
        let result = json!({"context":context,"statistics":crate::registers::statistics::summarize(&catalogue, &samples),"samples":samples});
        if !self.r52_reprobe_required {
            self.publish();
        }
        Ok(result)
    }
    pub(super) fn store_register_samples(&mut self, samples: &[Sample], catalogue: &Catalogue) {
        for sample in samples {
            let previous = self
                .snapshot
                .register_samples
                .iter()
                .position(|old| old.id == sample.id);
            let mut stored = sample.clone();
            if stored.value.is_none()
                && let Some(index) = previous
            {
                stored.value = self.snapshot.register_samples[index].value.clone();
                stored.inherit_value_origin(&self.snapshot.register_samples[index]);
            }
            // Compatibility projection: core GDB values retain the old snapshot
            // shape, while precise values, state and provenance live in samples.
            if let Some(Register {
                reader: Reader::Gdb { name },
                ..
            }) = catalogue.register(&sample.id)
                && let Some(value) = &stored.value
            {
                let previous = self
                    .snapshot
                    .registers
                    .iter()
                    .position(|old| &old.name == name);
                let changed =
                    previous.is_some_and(|index| self.snapshot.registers[index].value != value.hex);
                let variable = Variable {
                    name: name.clone(),
                    value: value.hex.clone(),
                    changed,
                    error: stored.state != State::Valid,
                    ..Default::default()
                };
                if let Some(index) = previous {
                    self.snapshot.registers[index] = variable;
                } else {
                    self.snapshot.registers.push(variable);
                }
            }
            // Move the full sample, including access evidence, only after the
            // compatibility projection has finished borrowing the value.
            if let Some(index) = previous {
                self.snapshot.register_samples[index] = stored;
            } else {
                self.snapshot.register_samples.push(stored);
            }
        }
        self.invalidate_mpu_view();
    }
    pub(super) fn read_register_value(
        &mut self,
        register: &Register,
        catalogue: &Catalogue,
        values: &mut ReadCache,
    ) -> Result<RawValue, (Reason, String)> {
        self.check_register_read_cancelled()
            .map_err(|error| (Reason::Unknown, error))?;
        self.register_value_access = None;
        if let Some(denial) = catalogue.declared_read_denial(register) {
            return Err(denial);
        }
        if matches!(register.reader, Reader::DescriptionOnly { .. }) {
            return Err((
                Reason::WriteOnly,
                "Write-only location has no reader; no IO sent".into(),
            ));
        }
        if matches!(register.reader, Reader::DescriptionUnsupported { .. }) {
            return Err((
                Reason::ReaderUnsupported,
                "Described location has no applicable read route; no IO sent".into(),
            ));
        }
        if self.snapshot.state == state::RUNNING
            && let Some(denial) = crate::registers::running::denial(
                catalogue,
                register,
                &self.project.registers,
                &self.project.memory_access,
                &self.register_context().core,
                self.register_topology()
                    .owner(register.scope, &self.register_context().core)
                    .as_deref(),
            )
        {
            return Err(denial);
        }
        let facts = values
            .facts
            .clone()
            .unwrap_or_else(|| self.effective_register_facts());
        if let Some(denial) = self.register_access_denial(catalogue, register, &facts) {
            return Err(denial);
        }
        if catalogue.has_presence_rule(register)
            && catalogue.implementation(register, &facts).0 != Implementation::Yes
        {
            return Err((
                Reason::Unknown,
                "Register presence has not been proven; no read sent".into(),
            ));
        }
        if let Some(value) = values.get(&register.id) {
            self.register_value_access = values
                .provenance
                .get(&register.id)
                .and_then(|p| p.access.clone());
            return Ok(value.clone());
        }
        let result = (|| {
            if !self.project.registers.gic_command.is_empty()
                && let Some((name, bits)) = crate::registers::gic::route(&register.reader)
            {
                if register.bits != bits {
                    return Err((
                        Reason::ReaderUnsupported,
                        "GIC route requires its native register width".into(),
                    ));
                }
                return self.read_gic_register(name, bits);
            }
            if !self.project.registers.pmu_command.is_empty()
                && let Some((name, bits)) = crate::registers::pmu::route(&register.reader)
            {
                if register.bits != bits {
                    return Err((
                        Reason::ReaderUnsupported,
                        "PMU route requires its native register width".into(),
                    ));
                }
                return self.read_pmu_register(name, bits);
            }
            if !self.project.registers.timer_command.is_empty()
                && let Some((name, bits)) = crate::registers::timer::route(&register.reader)
            {
                if register.bits != bits {
                    return Err((
                        Reason::ReaderUnsupported,
                        "Timer route requires its native register width".into(),
                    ));
                }
                return self.read_timer_register(name, bits);
            }
            // The R52+ catalogue cannot opt into legacy CP15 before a probe.
            // A physical MIDR, when known, takes precedence over any catalogue.
            let config = &self.project.registers;
            let legacy = match register.reader {
                Reader::Cp15 { .. } => {
                    !config.cp15_command.is_empty()
                        && config.cp15_command != crate::registers::r52_core::COMMAND
                }
                Reader::Cp15_64 { .. } => !config.cp15_64_command.is_empty(),
                _ => false,
            };
            if legacy && !self.legacy_cp15_allowed(catalogue, register) {
                return Err((
                    Reason::ReaderUnsupported,
                    "Legacy CP15 access requires a reviewed D13 route and physical identity".into(),
                ));
            }
            Ok(match &register.reader {
                Reader::DescriptionOnly { .. } => {
                    return Err((
                        Reason::WriteOnly,
                        "Write-only location has no reader".into(),
                    ));
                }
                Reader::DescriptionUnsupported { .. } => {
                    return Err((
                        Reason::ReaderUnsupported,
                        "Described location has no applicable read route".into(),
                    ));
                }
                Reader::Gdb { name } => self.gdb_register_value(name, register.bits)?,
                Reader::Banked { name } => self.read_banked_register(name)?,
                Reader::Vfp { name } => self.read_vfp_register(name, values)?,
                Reader::CorePrivate { address } => {
                    // Any definition/alias at the indexed CCSIDR address uses the
                    // same protected transaction; never expose an unlabeled bank.
                    if catalogue.cpu == "cortex-m7"
                        && catalogue
                            .register("scb.ccsidr")
                            .is_some_and(|r| r.reader == register.reader)
                    {
                        return self.m_cache_selected_value();
                    }
                    let binding = crate::registers::core_private::binding(
                        &self.project.registers,
                        &self.project.memory_access,
                        &self.register_context().core,
                    )
                    .map_err(|error| (Reason::ReaderUnsupported, error))?
                    .clone();
                    if binding.channel.is_empty() {
                        let cores = self
                            .project
                            .cores
                            .iter()
                            .map(|c| (c.name.clone(), c.endpoint.clone()))
                            .collect();
                        crate::registers::core_private::gdb_endpoint(
                            &self.project.target.endpoint,
                            self.connected_gdb_endpoint.as_deref(),
                            &cores,
                            &self.register_context().core,
                        )
                        .map_err(|error| (Reason::ReaderUnsupported, error))?;
                    }
                    let result = self.read_memory_channel(&json!({"channel":binding.channel,"address":address,"bits":register.bits,"little_endian":binding.little_endian}))
                        .map_err(|error| (Reason::TransportError, error))?;
                    let value = result.get("value").and_then(Json::as_u64).ok_or_else(|| {
                        (
                            Reason::TransportError,
                            "CorePrivate response lacks exact value".into(),
                        )
                    })?;
                    RawValue::from_integer(u128::from(value), register.bits)
                        .map_err(|error| (Reason::TransportError, error))?
                }
                Reader::Alias { source, offset } => {
                    let parent = catalogue.register(source).ok_or_else(|| {
                        (
                            Reason::ReaderUnsupported,
                            format!("Unknown alias source {source}"),
                        )
                    })?;
                    // Alias requests cannot bypass a parent's access or implementation restrictions.
                    let (implementation, evidence) = catalogue.implementation(parent, &facts);
                    let (readable, side_effect) = catalogue.read_policy(parent);
                    if implementation == Implementation::No {
                        return Err((Reason::HardwareNotImplemented, evidence));
                    }
                    if !readable
                        || (side_effect && !values.manual)
                        || (!values.manual && !catalogue.automatic_read(parent, &facts))
                    {
                        return Err((
                            Reason::AccessRestricted,
                            "Alias source is not available for an automatic read".into(),
                        ));
                    }
                    self.read_register_value(parent, catalogue, values)?
                        .slice(*offset, register.bits)
                        .map_err(|error| (Reason::TransportError, error))?
                }
                Reader::Cp15 {
                    cp,
                    op1,
                    crn,
                    crm,
                    op2,
                } => {
                    if self.project.registers.cp15_command == crate::registers::r52_core::COMMAND {
                        let request = crate::registers::r52_core::Request::from_reader(&register.reader)
                            .filter(|_| register.bits == 32 && register.scope == crate::registers::Scope::Core)
                            .ok_or_else(|| (Reason::ReaderUnsupported,
                                "Definition has no bounded R52 identity/control/MPU route; no read sent".into()))?;
                        return self.read_r52_core_register(&request);
                    }
                    if self.project.registers.cp15_command.is_empty() {
                        return Err((
                            Reason::ReaderUnsupported,
                            "Configure a verified registers.cp15_command for this backend".into(),
                        ));
                    }
                    let command = format!(
                        "{} {cp} {op1} {crn} {crm} {op2}",
                        self.project.registers.cp15_command
                    );
                    let text = self.register_tcl_value(&command, &command)?;
                    RawValue::parse(&text, register.bits)
                        .map_err(|error| (Reason::TransportError, error))?
                }
                Reader::Cp15_64 { cp, op1, crm } => {
                    // A named GDB register may already provide a genuine MRRC-backed value.
                    // Never synthesize a 64-bit system register from unrelated 32-bit MRC reads.
                    if self.project.registers.cp15_64_command.is_empty() {
                        self.gdb_register_value(&register.id, register.bits)?
                    } else {
                        let command = format!(
                            "if {{[catch {{aarch64 debugtui_adapter}} __dt_adapter] || $__dt_adapter ne \"{}\"}} {{error \"MRRC adapter protocol unsupported\"}}; {} {cp} {op1} {crm}",
                            crate::registers::OPENOCD_ADAPTER_PROTOCOL,
                            self.project.registers.cp15_64_command
                        );
                        let label = format!(
                            "{} {cp} {op1} {crm}",
                            self.project.registers.cp15_64_command
                        );
                        let text = self.register_tcl_value(&command, &label).map_err(
                            |(reason, error)| {
                                if error.contains("adapter protocol unsupported") {
                                    (Reason::ReaderUnsupported, error)
                                } else {
                                    (reason, error)
                                }
                            },
                        )?;
                        let text = text.trim();
                        if text.len() != 18
                            || !text.starts_with("0x")
                            || !text[2..].bytes().all(|b| b.is_ascii_hexdigit())
                        {
                            return Err((
                                Reason::ReaderUnsupported,
                                "MRRC adapter must return exactly 16 hexadecimal digits".into(),
                            ));
                        }
                        RawValue::parse(text, register.bits)
                            .map_err(|error| (Reason::TransportError, error))?
                    }
                }
                Reader::Backend { name } => {
                    let text = self.register_tcl_value(
                        &format!(
                            "dict get [get_reg -force [list {}]] {}",
                            crate::live_watch::word(name),
                            crate::live_watch::word(name)
                        ),
                        &format!("get_reg {name}"),
                    )?;
                    RawValue::parse(&text, register.bits)
                        .map_err(|error| (Reason::TransportError, error))?
                }
                Reader::Mmio {
                    component,
                    offset,
                    require_owner_mapping,
                } => {
                    if self.project.registers.mmio_probe
                        && !crate::registers::stm::component(component)
                        && !self.snapshot.register_probe.as_ref().is_some_and(|probe| {
                            self.snapshot.state == state::STOPPED
                                && crate::registers::mmio_probe::applicable(
                                    probe,
                                    &self.register_context(),
                                    component,
                                )
                        })
                    {
                        return Err((Reason::ReaderUnsupported, "Current owner-scoped MMIO identity/capacity proof required; run registers_probe in this stopped physical context".into()));
                    }
                    let mut topology = self.project.registers.topology.clone();
                    if topology.chip.is_empty() {
                        topology.chip = self.project.debug.chip.clone();
                    }
                    let owner = topology.owner(register.scope, &self.register_context().core);
                    let binding = self
                        .project
                        .registers
                        .component(component, owner.as_deref(), *require_owner_mapping)
                        .map_err(|error| (Reason::ReaderUnsupported, error))?
                        .clone();
                    if crate::registers::stm::component(component)
                        && !self.snapshot.register_probe.as_ref().is_some_and(|probe| {
                            crate::registers::stm::data_allowed(
                                probe,
                                component,
                                *offset,
                                register.bits,
                            ) && crate::registers::stm::applicable(
                                probe,
                                &self.register_context(),
                                component,
                                owner.as_deref(),
                                &binding,
                            )
                        })
                    {
                        return Err((Reason::ReaderUnsupported,"STM requires a fresh owner-scoped component/control proof and a defined read-only configuration address; run registers_probe".into()));
                    }
                    let address = binding.base.checked_add(*offset).ok_or_else(|| {
                        (Reason::TransportError, "Component address overflows".into())
                    })?;
                    let result = self.read_memory_channel(&json!({"channel":binding.channel,"address":address,"bits":register.bits,"little_endian":binding.little_endian})).map_err(|error|(Reason::TransportError,error))?;
                    let raw = result
                        .get("value")
                        .and_then(Json::as_u64)
                        .map(u128::from)
                        .ok_or_else(|| {
                            (
                                Reason::TransportError,
                                "Memory response lacks an exact integer value".into(),
                            )
                        })?;
                    RawValue::from_integer(raw, register.bits)
                        .map_err(|error| (Reason::TransportError, error))?
                }
            })
        })();
        let mut provenance = Provenance::declared(&register.reader);
        provenance.access = self.register_value_access.clone();
        if let Reader::Alias { source, offset } = &register.reader {
            provenance.aliases = values
                .provenance
                .get(source)
                .map(|p| p.aliases.clone())
                .unwrap_or_default();
            provenance.aliases.push(Derivation {
                source: source.clone(),
                offset: *offset,
                bits: register.bits,
            });
        }
        values.provenance.insert(register.id.clone(), provenance);
        if let Ok(value) = &result {
            let receipt = self
                .register_value_access
                .as_ref()
                .and_then(Access::r52_midr);
            let direct_midr = matches!(
                register.reader,
                Reader::Cp15 {
                    cp: 15,
                    op1: 0,
                    crn: 0,
                    crm: 0,
                    op2: 0
                }
            );
            let named = catalogue.architecture == "armv8-r-aarch32"
                && self.register_context().frame == 0
                && register.id == "midr"
                && crate::registers::r52_identity::probe_definition(register)
                && matches!(register.reader, Reader::Gdb { .. });
            let external = register.id == "ed_midr"
                && self.snapshot.state == state::STOPPED
                && crate::registers::r52_identity::reviewed(register)
                && self.register_value_access.as_ref().is_some_and(|access| {
                    crate::registers::mmio_probe::external_midr_access(
                        &self.register_context(),
                        access,
                    )
                });
            if let Some(raw) =
                receipt.or_else(|| (direct_midr || external || named).then_some(value))
            {
                let observed = raw.integer().map_err(|e| (Reason::ReaderUnsupported, e))?;
                self.observe_midr(observed, !external && !named)
                    .map_err(|e| (Reason::ReaderUnsupported, e))?;
            } else if self.stop_midr().is_none()
                && matches!(
                    register.reader,
                    Reader::Cp15 { .. } | Reader::Cp15_64 { .. }
                )
                && matches!(
                    self.register_value_access.as_ref().map(|a| &a.route),
                    Some(Route::TclRegister { .. })
                )
            {
                self.r52_identity = Some((self.register_context(), StopMidr::LegacyD13));
            }
            values.insert(register.id.clone(), value.clone());
        }
        result
    }
    pub(super) fn gdb_register_value(
        &mut self,
        name: &str,
        bits: u16,
    ) -> Result<RawValue, (Reason, String)> {
        let index = self.gdb_register_index(name)?;
        self.check_register_read_cancelled()
            .map_err(|error| (Reason::Unknown, error))?;
        let command = format!("-data-list-register-values r {index}");
        self.plan_register_value_access(
            Route::GdbRegister {
                endpoint: self.connected_gdb_endpoint.clone(),
                configured_endpoint: self.project.target.endpoint.clone(),
                name: name.into(),
                index,
            },
            command.clone(),
        );
        let response = self
            .mi(&command)
            .map_err(|error| (Reason::Unknown, error))?;
        let value = response
            .data
            .field("register-values")
            .and_then(|values| {
                values
                    .items()
                    .iter()
                    .find(|value| value.string("number") == index.to_string())
            })
            .ok_or_else(|| (Reason::Unknown, format!("GDB did not return {name}")))?;
        RawValue::parse(&value.string("value"), bits).map_err(|error| (Reason::Unknown, error))
    }
    pub(super) fn gdb_register_index(&mut self, name: &str) -> Result<usize, (Reason, String)> {
        if self.reg_names.is_empty() {
            let response = self
                .mi("-data-list-register-names")
                .map_err(|error| (Reason::TransportError, error))?;
            self.reg_names = response
                .data
                .field("register-names")
                .map(|names| {
                    names
                        .items()
                        .iter()
                        .map(|name| name.text().to_owned())
                        .collect()
                })
                .unwrap_or_default();
        }
        self.reg_names
            .iter()
            .position(|entry| entry == name)
            .ok_or_else(|| {
                (
                    Reason::ReaderUnsupported,
                    format!("GDB target description does not expose {name}"),
                )
            })
    }
    pub(super) fn register_tcl_value(
        &mut self,
        operation: &str,
        label: &str,
    ) -> Result<String, (Reason, String)> {
        self.register_tcl_value_tracked(operation, label, &mut false)
    }
    /// True once entering transport: errors afterwards may follow a hardware write.
    pub(super) fn register_tcl_tracked(
        &mut self,
        operation: &str,
        submitted: &mut bool,
    ) -> Result<String, (Reason, String)> {
        self.register_tcl_value_tracked(operation, "OpenOCD register transaction", submitted)
    }
    fn register_tcl_value_tracked(
        &mut self,
        operation: &str,
        label: &str,
        submitted: &mut bool,
    ) -> Result<String, (Reason, String)> {
        *submitted = false;
        self.check_register_read_cancelled()
            .map_err(|error| (Reason::Unknown, error))?;
        if let Some(error) = &self.register_access_fault {
            return Err((
                Reason::TransportError,
                format!(
                    "Register channel stopped after an uncertain access; reconnect to recover: {error}"
                ),
            ));
        }
        let endpoint = self.project.registers.tcl_endpoint.clone();
        let core = self.register_context().core;
        let target = self.project.registers.targets.get(&core).ok_or_else(|| {
            (
                Reason::ReaderUnsupported,
                format!("No system-register target for {core}"),
            )
        })?;
        if endpoint.is_empty() {
            return Err((
                Reason::ReaderUnsupported,
                "No register TCL endpoint configured".into(),
            ));
        }
        // One server-side Tcl evaluation encloses selection, access and restoration.
        // OpenOCD cannot dispatch another client's command between these statements.
        let target_name = target.clone();
        let target = crate::live_watch::word(target);
        let script = format!(
            "set __dt_old [target current]; set __dt_rc [catch {{targets {target}; if {{[{target} curstate] ne \"halted\"}} {{error \"Physical core is not halted\"}}; {operation}}} __dt_result]; set __dt_restore [catch {{targets $__dt_old; if {{[target current] ne $__dt_old}} {{error \"Target restore readback mismatch\"}}}} __dt_restore_error]; if {{$__dt_restore}} {{error \"Target restoration failed: $__dt_restore_error\"}}; if {{$__dt_rc}} {{error $__dt_result}}; set __dt_result"
        );
        self.plan_register_value_access(
            Route::TclRegister {
                endpoint: endpoint.clone(),
                target: target_name,
                operation: label.into(),
            },
            script.clone(),
        );
        let mut stream = crate::live_watch::connect(&endpoint)
            .map_err(|error| (Reason::TransportError, error))?;
        let mut progress = crate::live_watch::TransactionProgress::default();
        let result = crate::live_watch::transact_tracked(&mut stream, &script, &mut progress);
        *submitted = progress.started.is_some();
        self.register_value_progress(&progress);
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                if error.contains("Target restoration failed")
                    || error.contains("Selector restoration failed")
                    || error.contains("Core state restoration failed")
                    || !error.starts_with("TCL command failed")
                {
                    self.register_access_fault = Some(error.clone());
                    Err((Reason::TransportError, error))
                } else {
                    Err((Reason::Unknown, error))
                }
            }
        }
    }
    pub(super) fn plan_register_value_access(&mut self, route: Route, command: String) {
        self.register_value_access = Some(Access {
            r52_core: None,
            timer: None,
            pmu: None,
            gic: None,
            banked: None,
            vfp: None,
            vfp_pair: None,
            completed_ms: None,
            route,
            command,
            phase: Phase::Planned,
            context: self.register_context(),
            timestamp_ms: Stamp::now().elapsed_ms(self.session_started),
        });
    }
    pub(super) fn register_value_progress(
        &mut self,
        progress: &crate::live_watch::TransactionProgress,
    ) {
        if let Some(access) = &mut self.register_value_access
            && let Some(started) = progress.started
        {
            access.phase = if progress.responded {
                Phase::Responded
            } else {
                Phase::Started
            };
            access.timestamp_ms = started
                .saturating_duration_since(self.session_started)
                .as_millis() as u64;
            access.completed_ms = progress.completed.map(|completed| {
                completed
                    .saturating_duration_since(self.session_started)
                    .as_millis() as u64
            });
        }
    }
}

pub(super) fn route_name(register: &Register) -> String {
    match &register.reader {
        Reader::Gdb { name } => format!("gdb:{name}"),
        Reader::Alias { source, .. } => format!("alias:{source}"),
        Reader::Mmio { component, .. } => format!("mmio:{component}"),
        Reader::CorePrivate { .. } => "mmio:ppb".into(),
        Reader::DescriptionOnly { .. } => "description_only:no_reader".into(),
        Reader::DescriptionUnsupported { .. } => "description_unsupported:no_reader".into(),
        Reader::Backend { name } => format!("openocd:{name}"),
        Reader::Banked { name } => format!("openocd:aarch64 banked:{name}"),
        Reader::Vfp { name } => format!("openocd:aarch64 vfp:{name}"),
        Reader::Cp15 { .. } => "openocd:cp15".into(),
        Reader::Cp15_64 { .. } => "gdb:cp15_64".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    fn engine() -> Engine {
        let mut project = Project::default();
        project.registers.cpu = "cortex-r52".into();
        project.registers.cp15_command = "aarch64 mrc".into();
        project
            .registers
            .targets
            .insert("default".into(), "cpu0".into());
        let (events, _) = mpsc::sync_channel(512);
        let mut engine = Engine::new(project, events, Arc::new(AtomicBool::new(false)));
        engine.snapshot.state = state::STOPPED.into();
        engine
    }

    #[test]
    fn failed_gdb_sample_retains_the_last_value_only_in_the_published_view() {
        let mut engine = engine();
        let catalogue = Catalogue::builtin("cortex-m4").unwrap();
        let mut sample: Sample = serde_json::from_value(json!({
            "id":"r0","state":"valid","implementation":"unknown","reason":"unknown","detail":"",
            "value":{"bits":32,"hex":"0x01020304"},"owner":"core:default",
            "context":{"core":"default"},"timestamp_ms":23,"source":"gdb:r0"
        }))
        .unwrap();
        engine.store_register_samples(std::slice::from_ref(&sample), &catalogue);
        assert!(!engine.snapshot.registers[0].error);
        sample.state = State::Unavailable;
        sample.value = None;
        engine.store_register_samples(std::slice::from_ref(&sample), &catalogue);
        assert!(sample.value.is_none());
        assert_eq!(engine.snapshot.register_samples.len(), 1);
        assert_eq!(engine.snapshot.registers.len(), 1);
        let retained = &engine.snapshot.register_samples[0];
        assert_eq!(retained.state, State::Unavailable);
        assert_eq!(retained.value.as_ref().unwrap().hex, "0x01020304");
        assert!(retained.last_value_provenance.is_some());
        assert_eq!(engine.snapshot.registers[0].value, "0x01020304");
        assert!(engine.snapshot.registers[0].error);
    }

    #[test]
    fn raw_identity_survives_frame_selection_and_conflict_is_published_at_once() {
        let mut engine = engine();
        let (endpoint, worker) = server("__DEBUGTUI_RPC__0:0x411fd134\x1a");
        engine.project.registers.tcl_endpoint = endpoint;
        let read = engine.read_registers(&json!({"ids":["midr"]})).unwrap();
        assert_eq!(read["samples"][0]["state"], "valid");
        worker.join().unwrap();
        let (events, receiver) = mpsc::sync_channel(8);
        engine.events = events;
        engine.snapshot.frame.level = 1;
        assert!(engine.observe_midr(0x411fd135, false).is_err());
        let Event::Snapshot { snapshot } = receiver.try_recv().unwrap() else {
            panic!("missing invalidation")
        };
        assert_eq!(snapshot.register_samples[0].state, State::Stale);
        engine.snapshot.frame.level = 0;
        assert!(engine.r52_reprobe_required);
        assert!(engine.read_registers(&json!({"ids":["midr"]})).is_err());
        engine.snapshot.generation += 1;
        assert!(engine.stop_midr().is_none());
        engine.observe_midr(0x410fd161, true).unwrap();
        engine.register_session = new_session();
        assert!(engine.stop_midr().is_none());
    }

    #[test]
    fn unsupported_aliases_reject_automatic_and_manual_reads_before_transport() {
        let catalogue = Catalogue::parse(r#"
version = 1
cpu = "cortex-m4"
architecture = "armv7e-m"
[[groups]]
id = "debug"
name = "Debug"
[[registers]]
id = "unsupported"
name = "Unsupported location"
group = "debug"
bits = 32
access = "rw"
scope = "core"
reader = { kind = "description_unsupported", location = { kind = "core_private", address = 0xE0041FB0 } }
conditions = [{ fact = "optional.present", min = 1, max = 1 }]
[[registers]]
id = "alias"
name = "Alias"
group = "debug"
bits = 32
access = "ro"
scope = "core"
reader = { kind = "alias", source = "unsupported", offset = 0 }
[[registers]]
id = "nested"
name = "Nested alias"
group = "debug"
bits = 32
access = "ro"
scope = "core"
reader = { kind = "alias", source = "alias", offset = 0 }
"#).unwrap();
        let mut engine = engine();
        engine.project.registers.cpu = "cortex-m4".into();
        engine.project.registers.tcl_endpoint = "invalid://must-not-connect".into();
        engine
            .project
            .registers
            .facts
            .insert("optional.present".into(), 1);
        for id in ["alias", "nested"] {
            for manual in [false, true] {
                let mut cache = ReadCache {
                    manual,
                    ..Default::default()
                };
                let (reason, detail) = engine
                    .read_register_value(catalogue.register(id).unwrap(), &catalogue, &mut cache)
                    .unwrap_err();
                assert_eq!(reason, Reason::ReaderUnsupported);
                if manual {
                    assert!(detail.contains("no IO sent"));
                }
                assert!(
                    engine.register_value_access.is_none(),
                    "{id}, manual={manual}"
                );
                assert!(cache.values.is_empty());
                // Rejected alias requests retain diagnostic provenance, but no
                // transport access can have been planned, started or completed.
                assert!(cache.provenance.values().all(|p| p.access.is_none()));
            }
        }
    }

    #[test]
    fn description_only_command_never_reaches_a_register_or_memory_transport() {
        let catalogue = Catalogue::parse(
            r#"
version = 1
cpu = "cortex-m4"
architecture = "armv7e-m"
[[groups]]
id = "debug"
name = "Debug"
[[registers]]
id = "dcrsr"
name = "DCRSR"
group = "debug"
bits = 32
access = "wo"
scope = "core"
reader = { kind = "description_only", location = { kind = "core_private", address = 0xE000EDF4 } }
"#,
        )
        .unwrap();
        let mut engine = engine();
        engine.project.registers.tcl_endpoint = "invalid://must-not-connect".into();
        let result = engine.read_register_value(
            catalogue.register("dcrsr").unwrap(),
            &catalogue,
            &mut ReadCache::default(),
        );
        let (reason, detail) = result.unwrap_err();
        assert_eq!(reason, Reason::WriteOnly);
        assert!(detail.contains("no IO sent"));
        assert!(engine.register_value_access.is_none());
        let mut unsupported = catalogue.clone();
        let register = unsupported
            .registers
            .iter_mut()
            .find(|r| r.id == "dcrsr")
            .unwrap();
        register.access = crate::registers::Access::Rw;
        register.reader = Reader::DescriptionUnsupported {
            location: crate::registers::DescriptionLocation::CorePrivate {
                address: 0xE0041FB0,
            },
        };
        unsupported.validate().unwrap();
        let result = engine.read_register_value(
            unsupported.register("dcrsr").unwrap(),
            &unsupported,
            &mut ReadCache::default(),
        );
        let (reason, detail) = result.unwrap_err();
        assert_eq!(reason, Reason::ReaderUnsupported);
        assert!(detail.contains("no IO sent"));
        assert!(engine.register_value_access.is_none());
    }
    fn server(response: &'static str) -> (String, thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap().to_string();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut packet = Vec::new();
            let mut byte = [0];
            while stream.read_exact(&mut byte).is_ok() && byte[0] != 0x1a {
                packet.push(byte[0]);
            }
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8(packet).unwrap()
        });
        (endpoint, worker)
    }
    #[test]
    fn catalogues_and_requests_validate_before_any_target_access() {
        let mut engine = engine();
        let listing = engine.registers_list().unwrap();
        assert_eq!(listing["catalogue"]["cpu"], "cortex-r52");
        assert!(
            engine
                .read_registers(&json!({"ids":["sctlr","missing"]}))
                .is_err()
        );
        let old = Context {
            session: engine.register_session + 1,
            ..engine.register_context()
        };
        assert!(
            engine
                .read_registers(&json!({"ids":["sctlr"],"context":old}))
                .is_err()
        );
        engine.snapshot.state = state::RUNNING.into();
        let result = engine.read_registers(&json!({"ids":["sctlr"]})).unwrap();
        assert_eq!(result["samples"][0]["state"], "unavailable");
        assert_eq!(result["samples"][0]["reason"], "access_restricted");
        assert!(
            result["samples"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("NeedHalt")
        );
        assert!(result["samples"][0]["value"].is_null());
        assert!(result["samples"][0]["provenance"]["access"].is_null());
        assert!(engine.register_value_access.is_none());
        assert_eq!(engine.snapshot.state, state::RUNNING);
        engine.snapshot.state = state::DISCONNECTED.into();
        assert!(engine.read_registers(&json!({"ids":["sctlr"]})).is_err());
    }
    #[test]
    fn register_display_preferences_require_no_gdb_and_validate_before_persistence() {
        let mut engine = engine();
        engine.snapshot.state = state::RUNNING.into();
        let context = engine.register_context();
        let preferences = crate::registers::display::Preferences::default();
        assert_eq!(
            engine
                .execute(
                    method::REGISTER_PREFERENCES,
                    &json!({"scope":"chip/core/catalogue","preferences":preferences})
                )
                .unwrap()["saved"],
            false
        );
        assert_eq!(engine.snapshot.state, state::RUNNING);
        assert_eq!(engine.register_context(), context);
        assert!(
            engine
                .execute(
                    method::REGISTER_PREFERENCES,
                    &json!({"scope":"","preferences":preferences})
                )
                .is_err()
        );
        assert!(
            engine
                .execute(
                    method::REGISTER_PREFERENCES,
                    &json!({"scope":"chip/core/catalogue","preferences":{"filter":200}})
                )
                .is_err()
        );
        assert!(engine.execute(method::REGISTER_PREFERENCES, &json!({"scope":"chip/core/catalogue","preferences":preferences,"command":"continue"})).is_err());
        assert_eq!(engine.project.ui.register_views.len(), 1);
    }
    #[test]
    fn cp15_routes_physical_core_and_restores_target_in_one_packet() {
        let mut engine = engine();
        let (endpoint, worker) = server("__DEBUGTUI_RPC__0:0x12345678\x1a");
        engine.project.registers.tcl_endpoint = endpoint;
        let result = engine
            .read_registers(&json!({"ids":["sctlr"],"context":engine.register_context()}))
            .unwrap();
        assert_eq!(result["samples"][0]["state"], "valid");
        assert_eq!(result["samples"][0]["value"]["hex"], "0x12345678");
        assert_eq!(result["samples"][0]["owner"], "core:default");
        let access = &result["samples"][0]["provenance"]["access"];
        assert_eq!(access["route"]["kind"], "tcl_register");
        assert_eq!(access["route"]["target"], "cpu0");
        assert_eq!(
            access["route"]["endpoint"],
            engine.project.registers.tcl_endpoint
        );
        assert_eq!(access["route"]["operation"], "aarch64 mrc 15 0 1 0 0");
        assert_eq!(access["phase"], "responded");
        let packet = worker.join().unwrap();
        assert!(packet.contains("aarch64 mrc 15 0 1 0 0"));
        assert!(packet.contains("target current"));
        assert!(packet.contains("curstate"));
        assert!(packet.contains("targets \\$__dt_old"));
    }
    #[test]
    fn generic_backend_reader_records_its_target_request_without_claiming_banked_access() {
        let mut engine = engine();
        let (endpoint, worker) = server("__DEBUGTUI_RPC__0:0x01020304\x1a");
        engine.project.registers.tcl_endpoint = endpoint;
        let (catalogue, _) = engine
            .register_catalogue
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap();
        Arc::make_mut(catalogue).registers[0].reader = Reader::Backend {
            name: "custom".into(),
        };
        let result = engine.read_registers(&json!({"ids":["r0"]})).unwrap();
        let sample = &result["samples"][0];
        assert_eq!(sample["state"], "valid");
        assert_eq!(sample["value"]["hex"], "0x01020304");
        assert_eq!(sample["provenance"]["catalogue_reader"]["kind"], "backend");
        let access = &sample["provenance"]["access"];
        assert_eq!(access["phase"], "responded");
        assert_eq!(access["route"]["target"], "cpu0");
        assert_eq!(access["route"]["operation"], "get_reg custom");
        let packet = worker.join().unwrap();
        assert!(packet.contains("get_reg -force") && packet.contains("custom"));
        assert!(!packet.contains("aarch64 banked"));
    }
    #[test]
    fn restoration_failure_quarantines_channel_until_reconnect() {
        let mut engine = engine();
        let (endpoint, worker) =
            server("__DEBUGTUI_RPC__1:Target restoration failed: unavailable\x1a");
        engine.project.registers.tcl_endpoint = endpoint;
        let first = engine.read_registers(&json!({"ids":["sctlr"]})).unwrap();
        worker.join().unwrap();
        assert_eq!(first["samples"][0]["reason"], "transport_error");
        assert!(engine.register_access_fault.is_some());
        let second = engine.read_registers(&json!({"ids":["sctlr"]})).unwrap();
        assert!(
            second["samples"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("reconnect")
        );
        let mut other_core = self::engine();
        other_core.project.registers.tcl_endpoint = engine.project.registers.tcl_endpoint.clone();
        let shared = other_core
            .read_registers(&json!({"ids":["sctlr"]}))
            .unwrap();
        assert!(
            shared["samples"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("reconnect")
        );
        assert!(
            other_core
                .mi("-exec-continue")
                .unwrap_err()
                .contains("reconnect")
        );
        other_core
            .project
            .memory_access
            .push(crate::config::MemoryAccess {
                id: "ap".into(),
                target: "bus0".into(),
                tcl_endpoint: engine.project.registers.tcl_endpoint.clone(),
                ..Default::default()
            });
        assert!(
            other_core
                .read_memory_channel(
                    &json!({"channel":"ap","address":0,"bits":32,"little_endian":true})
                )
                .unwrap_err()
                .contains("reconnect")
        );
        crate::debug_access::recover(&other_core.project).unwrap();
    }
    #[test]
    fn absent_unknown_and_side_effect_items_do_not_probe_backend() {
        let mut engine = engine();
        engine
            .project
            .registers
            .facts
            .insert("icc.physical.prebits".into(), 5);
        let result = engine
            .read_registers(&json!({"ids":["icc_ap0r1","d0","icc_iar0"]}))
            .unwrap();
        assert_eq!(result["samples"][0]["implementation"], "no");
        assert_eq!(result["samples"][0]["reason"], "hardware_not_implemented");
        assert_eq!(result["samples"][1]["state"], "not_read");
        assert_eq!(result["samples"][2]["state"], "not_read");
        assert!(engine.register_access_fault.is_none());
    }
    #[test]
    fn timer_unknown_presence_never_dispatches_automatic_mrc_or_mrrc_reads() {
        let mut engine = engine();
        let catalogue = engine
            .register_catalogue
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .0
            .clone();
        let ids: Vec<_> = catalogue
            .registers
            .iter()
            .filter(|r| r.group == "timer")
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(ids.len(), 15);
        let result = engine.read_registers(&json!({"ids":ids})).unwrap();
        for sample in result["samples"].as_array().unwrap() {
            assert_eq!(sample["state"], "not_read", "{}", sample["id"]);
            assert_eq!(sample["implementation"], "unknown");
            assert!(sample["value"].is_null());
            assert!(sample["provenance"]["access"].is_null());
        }
        assert!(engine.register_access_fault.is_none());
    }
    #[test]
    fn unsupported_64bit_register_never_issues_two_mrc_commands() {
        let mut engine = engine();
        engine
            .project
            .registers
            .facts
            .insert("timer.present".into(), 1);
        engine.reg_names = vec!["r0".into(), String::new(), "pc".into()];
        let result = engine.read_registers(&json!({"ids":["cntpct"]})).unwrap();
        assert_eq!(result["samples"][0]["reason"], "reader_unsupported");
    }
    #[test]
    fn explicit_mrrc_requires_full_width_and_preserves_high_bits_with_exact_source() {
        for (reply, expected) in [
            (
                "__DEBUGTUI_RPC__0:0xfedcba9876543210\x1a",
                Some("0xfedcba9876543210"),
            ),
            (
                "__DEBUGTUI_RPC__0:0x0000000000000001\x1a",
                Some("0x0000000000000001"),
            ),
            ("__DEBUGTUI_RPC__0:0x76543210\x1a", None),
            ("__DEBUGTUI_RPC__0:0x00000000000000zz\x1a", None),
        ] {
            let mut engine = engine();
            engine.project.registers.cp15_64_command = "aarch64 mrrc".into();
            let (endpoint, worker) = server(reply);
            engine.project.registers.tcl_endpoint = endpoint;
            let result = engine
                .read_registers(&json!({"ids":["cntpct"],"manual":true}))
                .unwrap();
            let sample = &result["samples"][0];
            assert_eq!(sample["source"], "openocd:aarch64 mrrc");
            if let Some(expected) = expected {
                assert_eq!(sample["state"], "valid");
                assert_eq!(sample["value"]["hex"], expected);
                assert_eq!(sample["value"]["bits"], 64);
            } else {
                assert_eq!(sample["reason"], "reader_unsupported");
                assert!(sample["value"].is_null());
            }
            let packet = worker.join().unwrap();
            assert_eq!(packet.matches("aarch64 mrrc 15 0 14").count(), 1);
            assert!(packet.contains("aarch64 debugtui_adapter"));
            assert!(!packet.contains("aarch64 mrc "));
            assert!(engine.register_access_fault.is_none());
        }
    }
    #[test]
    fn mrrc_uncertain_core_state_fault_stops_the_channel_and_shared_gdb_access() {
        let mut engine = engine();
        engine.project.registers.cp15_64_command = "aarch64 mrrc".into();
        let (endpoint, worker) =
            server("__DEBUGTUI_RPC__1:Core state restoration failed: outcome unknown\x1a");
        engine.project.registers.tcl_endpoint = endpoint;
        let result = engine
            .read_registers(&json!({"ids":["cntpct"],"manual":true}))
            .unwrap();
        worker.join().unwrap();
        assert_eq!(result["samples"][0]["reason"], "transport_error");
        assert!(engine.register_access_fault.is_some());
        assert!(
            engine
                .mi("-exec-continue")
                .unwrap_err()
                .contains("reconnect")
        );
        let again = engine
            .read_registers(&json!({"ids":["cntpct"],"manual":true}))
            .unwrap();
        assert!(
            again["samples"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("reconnect")
        );
    }
}
