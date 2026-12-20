//! Raw VFP drafts use an independent, explicitly enabled physical writer.
use super::writes::{DRAFT_LIFETIME, MAX_DRAFTS, NEXT_DRAFT};
use super::*;
use crate::{
    registers::{
        Context, Implementation, RawValue, Register, Writer,
        vfp::{self, WriteResponse, WriteView, control},
    },
    writes::{Input, OnceState, Outcome, Prepared, Selection},
};
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq)]
struct Route {
    endpoint: String,
    target: String,
    reader: String,
    writer: String,
}
#[derive(Clone, Copy)]
enum Target {
    Pair(WriteView),
    Fpscr(control::Proof),
}

impl Route {
    fn protocol(&self) -> (&'static str, &'static str) {
        if self.writer == control::COMMAND {
            (control::HANDSHAKE, control::PROTOCOL)
        } else {
            ("aarch64 debugtui_vfp_write_protocol", vfp::WRITE_PROTOCOL)
        }
    }
}
pub(super) struct Draft {
    context: Context,
    epoch: u64,
    thread: String,
    elf: PathBuf,
    created: Instant,
    register: Register,
    target: Target,
    midr: u128,
    route: Route,
    plan: Prepared,
}
impl Engine {
    fn vfp_write_route(&self, name: &str) -> Result<Route, String> {
        let config = &self.project.registers;
        let writer = if name == "fpscr" {
            if !config.vfp_control_configured() {
                return Err("FPSCR requires registers.vfp_control_write_command and the native aarch64 r52_read and aarch64 vfp readers".into());
            }
            &config.vfp_control_write_command
        } else {
            if config.vfp_write_command != "aarch64 vfp_write"
                || config.vfp_command != "aarch64 vfp"
            {
                return Err("Configure registers.vfp_write_command = aarch64 vfp_write independently of the reader".into());
            }
            &config.vfp_write_command
        };
        if config.tcl_endpoint.is_empty() {
            return Err("VFP writer requires an explicit TCL endpoint".into());
        }
        Ok(Route {
            endpoint: config.tcl_endpoint.clone(),
            target: config
                .targets
                .get(&self.register_context().core)
                .ok_or("Declare this physical core's VFP target")?
                .clone(),
            reader: config.vfp_command.clone(),
            writer: writer.clone(),
        })
    }
    fn vfp_write_context(&mut self, expected: &Context, name: &str) -> Result<String, String> {
        self.stopped()?;
        if self.r52_reprobe_required {
            return Err(if name == "fpscr" {
                "A fresh physical R52 probe is required after MIDR conflict"
            } else {
                "A fresh physical D13 probe is required after MIDR conflict"
            }
            .into());
        }
        if self.cancellation.load(Ordering::Relaxed) {
            return Err("VFP write cancelled before sending".into());
        }
        if self.register_access_fault.is_some() {
            return Err("Debug access is faulted; reconnect before writing".into());
        }
        if expected != &self.register_context() || expected.frame != 0 {
            return Err("VFP write requires the current physical context at frame 0".into());
        }
        self.write_permission()?;
        let thread = self.write_thread()?;
        let frame = self.mi("-stack-info-frame")?;
        if frame
            .data
            .field("frame")
            .is_none_or(|frame| frame.string("level") != "0")
        {
            return Err("Actual GDB frame is not physical frame 0".into());
        }
        self.drain_memory_notices();
        self.stopped()?;
        if expected != &self.register_context() || self.cancellation.load(Ordering::Relaxed) {
            return Err("VFP context changed while checking the physical frame".into());
        }
        Ok(thread)
    }
    fn vfp_write_pair(
        &mut self,
        register: &Register,
        view: WriteView,
    ) -> Result<(RawValue, u128), String> {
        let mut values = super::registers::ReadCache::default();
        self.read_vfp_register(&view.reader_name(), &mut values)
            .map_err(|(_, error)| format!("D13 VFP preflight failed: {error}"))?;
        // Preview and apply each require their own D13 preflight before transmission.
        let evidence = self
            .register_value_access
            .as_ref()
            .and_then(|access| access.vfp.as_ref())
            .ok_or("VFP writer lacks fresh physical identity")?;
        let midr = evidence.midr.integer()?;
        let identity = evidence.require_writer_identity();
        self.observe_midr(midr, true)?;
        identity?;
        let m0 = values
            .get(&format!(":vfp_mvfr0:{}", view.pair))
            .ok_or("VFP evidence omitted MVFR0")?
            .integer()?;
        let m1 = values
            .get(&format!(":vfp_mvfr1:{}", view.pair))
            .ok_or("VFP evidence omitted MVFR1")?
            .integer()?;
        let features =
            vfp::features(m0 as u64, m1 as u64).ok_or("VFP capacity is not confirmed")?;
        let mut facts = self.effective_register_facts();
        // A successful physical data read independently proves capacity and EN.
        facts.extend([
            ("vfp.present".into(), 1),
            ("vfp.enabled".into(), 1),
            ("vfp.d_registers".into(), features.d_registers),
            ("vfp.neon".into(), u64::from(features.neon)),
            (
                "vfp.double_precision".into(),
                u64::from(features.double_precision),
            ),
        ]);
        let (implementation, evidence) = register.implementation(&facts);
        if implementation == Implementation::No
            || (implementation == Implementation::Unknown && !register.conditions.is_empty())
        {
            return Err(format!("VFP implementation is not confirmed: {evidence}"));
        }
        values
            .remove(&format!(":vfp_pair:{}", view.pair))
            .map(|pair| (pair, midr))
            .ok_or("VFP adapter omitted the physical pair".into())
    }
    fn fpscr_preflight(&mut self) -> Result<(RawValue, control::Proof), String> {
        let (catalogue, _) = self
            .register_catalogue
            .as_ref()
            .map_err(Clone::clone)?
            .as_ref()
            .ok_or("FPSCR catalogue is missing")?;
        let facts = self.effective_register_facts();
        for id in ["fpscr", "mvfr0", "mvfr1", "fpexc", "midr"] {
            let reg = catalogue
                .register(id)
                .ok_or("FPSCR proof definition missing")?;
            if !crate::registers::r52_identity::reviewed(reg)
                || catalogue.implementation(reg, &facts).0 == Implementation::No
                || (catalogue.has_presence_rule(reg)
                    && catalogue.implementation(reg, &facts).0 != Implementation::Yes)
            {
                return Err(format!(
                    "FPSCR requires a reviewed, available {id} definition"
                ));
            }
            if let Some((_, reason)) = catalogue.checked_el2_backend_denial(reg, &facts, true) {
                return Err(reason);
            }
        }
        let cpu = catalogue.cpu.clone();
        let identity = crate::registers::r52_core::Request::from_reader(
            &catalogue
                .register("midr")
                .ok_or("FPSCR proof definition missing")?
                .reader,
        )
        .ok_or("FPSCR requires a native CPU MIDR observation")?;
        let midr = self
            .read_r52_core_register(&identity)
            .map_err(|(_, error)| error)?;
        let observation = self
            .register_value_access
            .as_ref()
            .and_then(|a| a.r52_core.clone())
            .ok_or("FPSCR requires an external MIDR and halt proof")?;
        self.observe_midr(midr.integer()?, true)?;
        let response = self
            .fresh_vfp_response("fpscr", vfp::Kind::Control)
            .map_err(|(_, error)| error)?;
        self.observe_midr(response.evidence.midr.integer()?, true)?;
        if observation.dspsr != response.evidence.dspsr
            || observation.dlr != response.evidence.dlr
            || (observation.dscr.integer()? ^ response.evidence.dscr.integer()?)
                & u128::from(crate::registers::r52_debug::STATE_MASK)
                != 0
        {
            self.invalidate_register_boundary();
            return Err("CPU MIDR and FPSCR reads disagree on current Debug state".into());
        }
        let proof = control::Proof::preflight(&response, &cpu)?;
        Ok((response.value, proof))
    }
    pub(super) fn preview_vfp_write(
        &mut self,
        p: &Json,
        context: Context,
        register: &Register,
    ) -> Result<Json, String> {
        let Some(Writer::Vfp { name }) = &register.writer else {
            return Err("No VFP writer declared".into());
        };
        let route = self.vfp_write_route(name)?;
        let spec = register
            .write
            .as_ref()
            .ok_or("No VFP write semantics declared")?;
        let selection: Selection = serde_json::from_value(p["selection"].clone())
            .map_err(|e| format!("Write selection: {e}"))?;
        let input: Input =
            serde_json::from_value(p["input"].clone()).map_err(|e| format!("Write input: {e}"))?;
        let plan = spec.prepare(selection, &input, OnceState::Unknown)?;
        if name == "fpscr" {
            if input.kind != crate::writes::InputKind::Unsigned {
                return Err("Use an unsigned FPSCR field value".into());
            }
            control::field_bits(&plan)?;
        } else {
            plan.resolve(None)?; // Plain storage only; no unadapted write side effects.
        }
        self.write_drafts.3.retain(|_, draft| {
            draft.created.elapsed() < DRAFT_LIFETIME && draft.context == context
        });
        if self.write_drafts.len() >= MAX_DRAFTS {
            return Err("Too many outstanding write drafts; cancel unused drafts".into());
        }
        let services = crate::debug_access::for_project(&self.project)?;
        let _leases = services
            .iter()
            .map(|s| s.acquire(false))
            .collect::<Result<Vec<_>, _>>()?;
        self.drain_memory_notices();
        let epoch = self.memory_context_epoch;
        let thread = self.vfp_write_context(&context, name)?;
        let (handshake, expected) = route.protocol();
        let unsupported = if route.writer == control::COMMAND {
            "Independent FPSCR control writer protocol unsupported"
        } else {
            "Independent MIDR-bound VFP writer protocol unsupported"
        };
        let protocol = self
            .physical_adapter_read(handshake, "VFP writer capability")
            .map_err(|(_, error)| format!("{unsupported}: {error}"))?;
        if protocol != expected {
            return Err(unsupported.into());
        }
        let (before, midr, target) = if name == "fpscr" {
            let (before, proof) = self.fpscr_preflight()?;
            proof.require_field(&plan.selected_mask)?;
            plan.resolve(Some(&before))?;
            (before, u128::from(proof.midr), Target::Fpscr(proof))
        } else {
            let view = WriteView::parse(name).ok_or("Unadapted VFP writer")?;
            let (pair, midr) = self.vfp_write_pair(register, view)?;
            (pair, midr, Target::Pair(view))
        };
        if self.vfp_write_context(&context, name)? != thread
            || self.memory_context_epoch != epoch
            || self.vfp_write_route(name)? != route
        {
            return Err("VFP context or route changed during preview".into());
        }
        let token = format!(
            "{:x}-{:x}",
            context.session,
            NEXT_DRAFT.fetch_add(1, Ordering::Relaxed)
        );
        let mut result = json!({"draft":token,"target":{"kind":"register","id":register.id},"context":context,
            "owner":context.core,"scope":"core","thread":thread,"elf":self.project.program.elf,
            "channel":"register_tcl","endpoint":route.endpoint,"target_name":route.target,"writer":name,
            "expected_midr":format!("0x{midr:08x}"),"plan":plan,"atomic":false,
            "expires_in_ms":DRAFT_LIFETIME.as_millis(),"outcome":Outcome::NotSent});
        match target {
            Target::Pair(view) => {
                result["observed_before"] = json!(view.view(&before)?);
                result["physical_pair_before"] = json!(before);
                result["warning"] = json!(
                    "Writes this physical core only. S/D preserve fresh sibling bits; Q uses two non-atomic writes. Raw values preserve NaN payloads. Unknown results are never retried or rolled back."
                );
            }
            Target::Fpscr(_) => {
                result["observed_before"] = json!(before);
                result["field_bits"] = json!(control::field_bits(&plan)?);
                result["warning"] = json!(
                    "Changes one FPSCR arithmetic field on this core only. The adapter merges a fresh VMRS and checks its own readback. No FPU enable, retry or rollback."
                );
            }
        }
        self.write_drafts.3.insert(
            token,
            Draft {
                context,
                epoch,
                thread,
                elf: self.project.program.elf.clone(),
                created: Instant::now(),
                register: register.clone(),
                midr,
                target,
                route,
                plan,
            },
        );
        Ok(result)
    }
    pub(super) fn apply_vfp_write(&mut self, token: &str) -> Result<Json, String> {
        let Some(draft) = self.write_drafts.3.remove(token) else {
            return Err("VFP draft expired".into());
        };
        let Some(Writer::Vfp { name }) = &draft.register.writer else {
            return Err("VFP writer disappeared".into());
        };
        let mut result = json!({"draft":token,"target":{"kind":"register","id":draft.register.id},"context":draft.context,
            "owner":draft.context.core,"scope":"core","thread":draft.thread,"channel":"register_tcl",
            "endpoint":draft.route.endpoint,"target_name":draft.route.target,"writer":name,
            "selected_mask":draft.plan.selected_mask,"atomic":false,"outcome":Outcome::NotSent});
        let services = match crate::debug_access::for_project(&self.project) {
            Ok(services) => services,
            Err(error) => {
                result["error"] = json!(error);
                result["code"] = json!("service_unavailable");
                return Ok(result);
            }
        };
        let mut leases = match services
            .iter()
            .map(|s| s.acquire(false))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(leases) => leases,
            Err(error) => {
                result["error"] = json!(error);
                result["code"] = json!("service_unavailable");
                return Ok(result);
            }
        };
        let resolved = (|| {
            if draft.created.elapsed() >= DRAFT_LIFETIME
                || draft.elf != self.project.program.elf
                || draft.route != self.vfp_write_route(name)?
                || self.vfp_write_context(&draft.context, name)? != draft.thread
                || self.memory_context_epoch != draft.epoch
            {
                return Err("VFP draft belongs to an expired context, thread, ELF or route".into());
            }
            let resolved = match draft.target {
                Target::Pair(view) => {
                    let (_, midr) = self.vfp_write_pair(&draft.register, view)?;
                    if midr != draft.midr {
                        self.invalidate_r52_identity();
                        return Err("Physical MIDR changed since VFP preview".into());
                    }
                    draft.plan.resolve(None)?
                }
                Target::Fpscr(preview) => {
                    let (fresh, proof) = self.fpscr_preflight()?;
                    if proof != preview {
                        self.invalidate_register_boundary();
                        return Err("Physical FPSCR proof changed since preview".into());
                    }
                    proof.require_field(&draft.plan.selected_mask)?;
                    draft.plan.resolve(Some(&fresh))?
                }
            };
            if self.vfp_write_context(&draft.context, name)? != draft.thread
                || self.memory_context_epoch != draft.epoch
                || draft.context != self.register_context()
                || self.snapshot.state != state::STOPPED
                || self.cancellation.load(Ordering::Relaxed)
            {
                return Err("VFP context changed before sending".into());
            }
            Ok::<_, String>(resolved)
        })();
        let resolved = match resolved {
            Ok(resolved) => resolved,
            Err(error) => {
                result["error"] = json!(error);
                result["code"] = json!("precondition_failed");
                return Ok(result);
            }
        };
        result["verification_mask"] = json!(resolved.verification_mask);
        let payload = match draft.target {
            Target::Pair(_) => {
                result["command_value"] = json!(resolved.command);
                format!("{} 0x{:08x}", resolved.command.hex, draft.midr)
            }
            Target::Fpscr(proof) => {
                let bits = control::field_bits(&draft.plan)?;
                result["field_bits"] = json!(bits);
                result["verification_basis"] = json!("vfp_vmrs");
                result["physical_storage_verified"] = json!(false);
                format!(
                    "{} {} {}",
                    resolved.selected_mask.hex,
                    bits.hex,
                    proof.wire()
                )
            }
        };
        // Check the matching writer handshake in the same Tcl evaluation, not a prior RPC.
        let (handshake, protocol) = draft.route.protocol();
        let operation = format!(
            "if {{[catch {{{handshake}}} __dt_fp_write_protocol] || $__dt_fp_write_protocol ne \"{protocol}\"}} {{set __dt_fp_write_result \"outcome not_sent reason writer-unsupported\"}} else {{set __dt_fp_write_result [{} {} {payload}]}}; set __dt_fp_write_result",
            draft.route.writer,
            crate::live_watch::word(name)
        );
        let mut submitted = false;
        let response = self.register_tcl_tracked(&operation, &mut submitted);
        let parsed = match response {
            Ok(text) => match draft.target {
                Target::Pair(view) => WriteResponse::parse_for_target(
                    &text,
                    view,
                    &resolved.command,
                    Some(draft.midr),
                ),
                Target::Fpscr(proof) => proof.receipt(&text, &draft.plan),
            },
            Err((_, error)) if !submitted => {
                result["error"] = json!(error);
                result["code"] = json!("precondition_failed");
                return Ok(result);
            }
            Err((_, error)) => Err(error),
        };
        match parsed {
            Ok(WriteResponse::NotSent(reason)) => {
                result["code"] = json!("writer_refused");
                result["error"] = json!(reason);
                if matches!(reason.as_str(), "midr-changed") {
                    self.invalidate_r52_identity();
                } else if matches!(reason.as_str(), "context-changed" | "target-not-halted") {
                    self.invalidate_register_boundary();
                    result["context_after"] = json!(self.register_context());
                } else {
                    self.snapshot.register_probe = None;
                }
                return Ok(result);
            }
            Err(error) => {
                for lease in &mut leases {
                    lease.quarantine(&error);
                }
                self.register_access_fault = Some(error.clone());
                self.state(state::FAULT);
                result["error"] = json!(error);
                result["code"] = json!("write_result_unknown");
                result["outcome"] = json!(Outcome::Unknown);
            }
            Ok(WriteResponse::Completed {
                outcome,
                before,
                expected,
                observed,
            }) => {
                let mask = match draft.target {
                    Target::Pair(view) => {
                        result["physical_pair_before"] = json!(before);
                        result["physical_pair_expected"] = json!(expected);
                        result["physical_pair_observed"] = json!(observed);
                        result["observed"] = json!(view.view(&observed)?);
                        view.mask()
                    }
                    Target::Fpscr(_) => {
                        result["observed_before"] = json!(before);
                        result["command_value"] = json!(expected);
                        result["observed"] = json!(observed);
                        draft.plan.selected_mask.integer()?
                    }
                };
                result["neighbours_preserved"] =
                    json!((before.integer()? ^ observed.integer()?) & !mask == 0);
                // The backend returned a checked physical readback. Changed GDB/UI context
                // prevents publishing it as a current selected-thread sample.
                let after = (|| {
                    if self.write_thread()? != draft.thread
                        || self.register_context() != draft.context
                    {
                        return Err("VFP context changed after sending".into());
                    }
                    let frame = self.mi("-stack-info-frame")?;
                    if frame
                        .data
                        .field("frame")
                        .is_none_or(|frame| frame.string("level") != "0")
                    {
                        return Err("GDB frame changed after sending".into());
                    }
                    self.drain_memory_notices();
                    self.stopped()?;
                    if self.memory_context_epoch != draft.epoch
                        || self.register_context() != draft.context
                    {
                        return Err("VFP thread or context changed during readback".into());
                    }
                    Ok::<_, String>(())
                })();
                result["outcome"] = json!(if let Err(error) = after {
                    result["error"] = json!(error);
                    result["code"] = json!("verification_context_changed");
                    if outcome == Outcome::Verified {
                        Outcome::Accepted
                    } else {
                        outcome
                    }
                } else {
                    outcome
                });
            }
        }
        self.finish_write(&mut result);
        Ok(result)
    }
}
