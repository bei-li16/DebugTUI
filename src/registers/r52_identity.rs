//! R52-family identity from the physical MIDR. A single source of truth for
//! every adapted-R52 gate; new model numbers are added here only with the
//! corresponding manual page recorded.
//!
//! - 0x410fd130: Cortex-R52 (TRM 100026_0104_01_en; part 0xd13).
//! - 0x410fd160: Cortex-R52+ r0p1 (TRM 102199_0001_03_en §4.3; part 0xd16).
//!   See reference/cortex-r52-plus-system-registers-audit.md. Both models
//!   share the Debug EL, MPU, timer, GIC CPU interface and MVFR encodings.
//!   PMCR and GIC IIDR must still match the observed model.

use super::{
    Catalogue, Context, RawValue, Reader, Sample, SampleView, State,
    provenance::{Acquisition, Phase, Route},
    r52_core,
};
use serde::Serialize;

pub const R52_MIDR_MASK: u128 = 0xff0f_fff0;
pub const R52_MIDR: u128 = 0x410f_d130;
pub const R52_PLUS_MIDR: u128 = 0x410f_d160;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum R52Family {
    /// Cortex-R52 (part 0xd13).
    R52,
    /// Cortex-R52+ (part 0xd16); opens only audited paths.
    R52Plus,
}

impl R52Family {
    pub fn label(self) -> &'static str {
        match self {
            Self::R52 => "Cortex-R52",
            Self::R52Plus => "Cortex-R52+",
        }
    }
    /// Legacy MRC/MCR and the VFP pair writer remain D13-only.
    pub fn audited_r52(self) -> bool {
        matches!(self, Self::R52)
    }
}

/// Classify a physical MIDR. Variant/revision bits are masked, matching the
/// existing gates.
pub fn midr_family(midr: u128) -> Option<R52Family> {
    if midr > u128::from(u32::MAX) {
        return None;
    }
    match midr & R52_MIDR_MASK {
        R52_MIDR => Some(R52Family::R52),
        R52_PLUS_MIDR => Some(R52Family::R52Plus),
        _ => None,
    }
}

/// The legacy strict test: an adapted original R52 only.
pub fn is_adapted_r52(midr: u128) -> bool {
    midr_family(midr).is_some_and(R52Family::audited_r52)
}

/// Fixed CPU actions must retain the reviewed encoding, width, owner and read policy.
pub(crate) fn reviewed(register: &super::Register) -> bool {
    super::Catalogue::builtin_ref("cortex-r52")
        .ok()
        .and_then(|catalogue| catalogue.register(&register.id))
        .is_some_and(|expected| {
            expected.reader == register.reader
                && expected.bits == register.bits
                && expected.scope == register.scope
                && expected.read_side_effect == register.read_side_effect
                && register.access.readable()
        })
}

// Existing catalogues can declare these exact GDB names directly. This
// does not turn a redirected definition or a named value into a Tcl receipt.
fn named_probe_reader(id: &str, reader: &Reader) -> bool {
    matches!(
        id,
        "midr" | "id_pfr1" | "id_dfr0" | "mpuir" | "hmpuir" | "cpacr" | "pmcr"
    ) && matches!(reader, Reader::Gdb { name } if name == id)
}

pub(crate) fn probe_definition(register: &super::Register) -> bool {
    !register.read_side_effect
        && (reviewed(register)
            || (register.bits == 32
                && register.scope == super::Scope::Core
                && register.access.readable()
                && named_probe_reader(&register.id, &register.reader)))
}

/// Validate retained evidence too, so a renamed register, a selected frame or an
/// unrelated native receipt cannot be promoted by a later decode or UI redraw.
pub(crate) fn physical_sample(
    sample: &Sample,
    context: &Context,
    midr: Option<u128>,
    capacity: Option<&RawValue>,
) -> bool {
    let id = sample.id.as_str();
    let Some(expected) = Catalogue::builtin_ref("cortex-r52")
        .ok()
        .and_then(|c| c.register(id))
    else {
        return false;
    };
    let Some(p) = &sample.provenance else {
        return false;
    };
    let Some(access) = &p.access else {
        return false;
    };
    let named = named_probe_reader(id, &p.catalogue_reader);
    if context.frame != 0
        || sample.context != *context
        || sample.view != SampleView::PhysicalCore
        || sample.state != State::Valid
        || sample.owner.as_deref() != Some(&format!("core:{}", context.core))
        || sample
            .value
            .as_ref()
            .is_none_or(|v| v.bits != 32 || v.integer().is_err())
        || (!named && p.catalogue_reader != expected.reader)
        || !p.aliases.is_empty()
        || access.banked.is_some()
        || access.timer.is_some()
        || access.vfp_pair.is_some()
        || [
            access.r52_core.is_some(),
            access.vfp.is_some(),
            access.gic.is_some(),
            access.pmu.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count()
            > 1
        || access.context != *context
        || access.phase != Phase::Responded
        || !access
            .completed_ms
            .is_some_and(|end| end >= access.timestamp_ms)
        || access
            .r52_midr()
            .is_some_and(|raw| raw.bits != 32 || raw.integer().ok() != midr)
    {
        return false;
    }
    let (operation, target) = match &access.route {
        Route::GdbRegister { name, .. } => {
            return name == id
                && p.acquisition == Acquisition::CapabilityProbe
                && sample.source == format!("gdb:{id}")
                && super::capabilities::PROBE_IDS.contains(&id)
                && access.r52_midr().is_none();
        }
        Route::TclRegister {
            operation,
            endpoint,
            target,
        } if !endpoint.is_empty() && !target.is_empty() && !named => (operation, target),
        _ => return false,
    };
    let selector = p.acquisition == Acquisition::SelectorBank
        && super::selector::register_selection(id).is_some_and(|(kind, index)| {
            let bank = if kind == super::selector::Kind::MpuEl2 {
                "hprselr"
            } else {
                "prselr"
            };
            operation == &format!("Selector {bank} index {index}")
                && sample.source == format!("openocd:selector:{target}:{bank}:{index}")
        });
    if let Some(proof) = &access.r52_core {
        return r52_core::Request::from_reader(&expected.reader).is_some_and(|request| {
            (selector
                || (sample.source == "openocd:aarch64 r52_read"
                    && operation == &format!("R52 read {id}")))
                && proof.validate(&request).is_ok()
                && (request.bank == r52_core::CapacityBank::None
                    || capacity == Some(&proof.capacity))
        });
    }
    if let Some(vfp) = &access.vfp {
        return operation == &format!("VFP read {id}")
            && sample.source == format!("openocd:aarch64 vfp:{id}")
            && vfp.validate().is_ok()
            && matches!(&expected.reader, Reader::Vfp { name } if name == id);
    }
    if access.pmu.is_some() || access.gic.is_some() {
        // The PMU and GIC decoders also check the exact view, fields and data value.
        return (id == "pmcr"
            && access.pmu.is_some()
            && sample.source == "openocd:aarch64 pmu"
            && operation == "PMU read pmcr")
            || (matches!(id, "icc_ctlr" | "ich_vtr")
                && sample.source == "openocd:aarch64 gic"
                && access.gic.is_some()
                && operation == &format!("GIC read {id}"));
    }
    let Reader::Cp15 {
        cp,
        op1,
        crn,
        crm,
        op2,
    } = expected.reader
    else {
        return false;
    };
    (id == "midr" || midr.is_some_and(is_adapted_r52))
        && access.r52_midr().is_none()
        && (selector
            || (sample.source == "openocd:cp15"
                && ["arm mrc", "aarch64 mrc"].iter().any(|command| {
                    operation == &format!("{command} {cp} {op1} {crn} {crm} {op2}")
                })))
}

#[cfg(test)]
pub(crate) fn test_provenance(
    context: &Context,
    id: &str,
) -> Option<super::provenance::Provenance> {
    use super::provenance::{Access, Provenance};
    let reader = &Catalogue::builtin_ref("cortex-r52")
        .ok()?
        .register(id)?
        .reader;
    let mut provenance = Provenance::declared(reader);
    let route = if super::capabilities::PROBE_IDS.contains(&id) {
        provenance.acquisition = Acquisition::CapabilityProbe;
        Route::GdbRegister {
            endpoint: Some("localhost:1".into()),
            configured_endpoint: "localhost:1".into(),
            name: id.into(),
            index: 0,
        }
    } else if let Reader::Cp15 {
        cp,
        op1,
        crn,
        crm,
        op2,
    } = reader
    {
        Route::TclRegister {
            endpoint: "localhost:2".into(),
            target: "cpu0".into(),
            operation: format!("arm mrc {cp} {op1} {crn} {crm} {op2}"),
        }
    } else {
        return None;
    };
    provenance.access = Some(Access {
        route,
        phase: Phase::Responded,
        context: context.clone(),
        timestamp_ms: 9,
        completed_ms: Some(10),
        command: id.into(),
        r52_core: None,
        banked: None,
        vfp: None,
        vfp_pair: None,
        timer: None,
        pmu: None,
        gic: None,
    });
    Some(provenance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_arm_armv8_r_d13_and_d16_are_read_models() {
        for (part, expected) in [(0xd13, R52Family::R52), (0xd16, R52Family::R52Plus)] {
            for variant in 0..16 {
                for revision in 0..16 {
                    let midr = 0x410f_0000 | (variant << 20) | (part << 4) | revision;
                    assert_eq!(midr_family(midr), Some(expected));
                    assert_eq!(is_adapted_r52(midr), expected == R52Family::R52);
                }
            }
        }
        for midr in [
            0,
            0x410f_d121,
            0x410f_d141,
            0x410f_d151,
            0x410f_d171,
            0x510f_d161,
            0x410e_d161,
            0x1_410f_d161,
            u128::MAX,
        ] {
            assert_eq!(midr_family(midr), None, "{midr:#x}");
            assert!(!is_adapted_r52(midr));
        }
    }
}
