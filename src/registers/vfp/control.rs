//! One FPSCR arithmetic field, with a protocol independent of storage pairs.
use super::{Evidence, RawValue, Response, WriteResponse, exact_raw, features};
use crate::{
    registers::{
        Access, Catalogue, Condition, Reader, Register, Scope, Segment, r52_debug, r52_identity,
    },
    writes::{self, Outcome, Prepared, Selection},
};

pub(crate) const COMMAND: &str = "aarch64 vfp_control_write";
pub(crate) const HANDSHAKE: &str = "aarch64 debugtui_vfp_control_write_protocol";
pub(crate) const PROTOCOL: &str = "debugtui-armv8-vfp-control-write-1 fpscr raw32 vmsr vmrs fresh-merge external-identity current-el scratch-readback no-enable stop-on-fault expected-proof";

// TRM 100026_0104_01_en pp.563–565; 102199_0001_03_en pp.567–569.
// No cumulative flags, enables, reserved fields or VMSR to FPEXC.
const FIELDS: [(&str, u16, u16); 4] = [
    ("AHP", 26, 1),
    ("DN", 25, 1),
    ("FZ", 24, 1),
    ("RMode", 22, 2),
];

pub(crate) fn validate_catalogue(
    catalogue: &Catalogue,
    reg: &Register,
    spec: &writes::Register,
) -> Result<(), String> {
    if !matches!(catalogue.cpu.as_str(), "cortex-r52" | "cortex-r52+")
        || catalogue.architecture != "armv8-r-aarch32"
        || reg.id != "fpscr"
        || reg.name != "FPSCR"
        || reg.group != "vfp"
        || !matches!(&reg.reader, Reader::Vfp { name } if name == "fpscr")
        || reg.scope != Scope::Core
        || reg.access != Access::Rw
        || reg.bits != 32
        || reg.read_side_effect
        || reg.fields_missing
        || !reg.write_fields.is_empty()
        || reg.present_if.is_some()
        || !reg.access_rule.is_empty()
        || !matches!(reg.conditions.as_slice(), [Condition {fact, min: 1, max: None}] if fact == "vfp.present")
        || spec.bits != 32
        || spec.access != writes::Access::ReadWrite
        || spec.effect != writes::Effect::Modify
        || spec.constraint != writes::Constraint::None
        || spec.read_side_effect
        || spec.reserved != writes::Reserved::Preserve
        || spec.read_only_write != writes::ReadOnlyWrite::Unknown
        || !matches!(spec.verification, writes::Verification::Modified)
        || reg.fields.len() != FIELDS.len()
        || spec.fields.len() != FIELDS.len()
    {
        return Err(
            "FPSCR writer requires the reviewed core-local arithmetic control layout".into(),
        );
    }
    for (name, offset, width) in FIELDS {
        let layout = |segments: &[Segment]| matches!(segments, [s] if s.offset == offset && s.width == width);
        let display = reg.fields.iter().any(|f| {
            f.name == name && layout(&f.segments) && f.access.is_none() && f.enums.is_empty()
        });
        let write = spec.fields.iter().any(|f| {
            f.name == name
                && layout(&f.segments)
                && f.access.is_none()
                && f.effect.is_none()
                && f.constraint.is_none()
                && f.enums.is_empty()
        });
        if !display || !write {
            return Err(format!(
                "FPSCR display and write metadata must agree on {name}"
            ));
        }
    }
    spec.validate()
}

/// The server sends only positioning bits; the backend merges its own fresh VMRS.
pub(crate) fn field_bits(plan: &Prepared) -> Result<RawValue, String> {
    let Selection::Field { name } = &plan.selection else {
        return Err("FPSCR requires one complete arithmetic control field".into());
    };
    let &(_, offset, width) = FIELDS
        .iter()
        .find(|(n, _, _)| n == name)
        .ok_or("Unknown FPSCR control field")?;
    let mask = RawValue::from_integer(((1u128 << width) - 1) << offset, 32)?;
    if plan.value.bits != width
        || plan.selected_mask != mask
        || plan.verification_mask != mask
        || !plan.needs_fresh_read
    {
        return Err("Invalid FPSCR field plan".into());
    }
    RawValue::from_integer(plan.value.integer()? << offset, 32)
}

/// Snapshot of the physical proof, excluding the FPSCR value which may legitimately
/// change between preview, apply and the backend's own fresh merge. Only stable
/// EDSCR bits participate in equality; every full EDSCR is validated first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Proof {
    pub midr: u32,
    state: u32,
    dspsr: u32,
    dlr: u32,
    hcptr: u32,
    mvfr0: u32,
    mvfr1: u32,
    fpexc: u32,
}

impl Proof {
    fn checked(
        e: &Evidence,
        mvfr0: &RawValue,
        mvfr1: &RawValue,
        fpexc: &RawValue,
        value: &RawValue,
    ) -> Result<Self, String> {
        e.validate()?;
        let word = |v: &RawValue| -> Result<u32, String> {
            if v.bits != 32 {
                return Err("FPSCR requires RAW32 evidence".into());
            }
            Ok(v.integer()? as u32)
        };
        let proof = Self {
            midr: word(&e.midr)?,
            state: word(&e.dscr)? & r52_debug::STATE_MASK,
            dspsr: word(&e.dspsr)?,
            dlr: word(&e.dlr)?,
            hcptr: word(&e.hcptr)?,
            mvfr0: word(mvfr0)?,
            mvfr1: word(mvfr1)?,
            fpexc: word(fpexc)?,
        };
        let layout = features(proof.mvfr0.into(), proof.mvfr1.into())
            .ok_or("FPSCR requires confirmed MVFR features")?;
        // QC exists only on the SIMD implementation. Do not propagate reserved bits.
        let implemented = if layout.neon {
            0xffc0_009f
        } else {
            0xf7c0_009f
        };
        if proof.fpexc != 0x4000_0700 || word(value)? & !implemented != 0 {
            return Err("FPSCR enable, fixed bits or implemented layout not proven".into());
        }
        Ok(proof)
    }

    pub(crate) fn preflight(response: &Response, cpu: &str) -> Result<Self, String> {
        let proof = Self::checked(
            &response.evidence,
            &response.mvfr0,
            &response.mvfr1,
            &response.fpexc,
            &response.value,
        )?;
        if !match cpu {
            "cortex-r52" => r52_identity::is_adapted_r52(proof.midr.into()),
            "cortex-r52+" => proof.midr == 0x410f_d161,
            _ => false,
        } {
            return Err("FPSCR requires a matching physical R52 or audited R52+ r0p1 MIDR".into());
        }
        Ok(proof)
    }

    pub(crate) fn wire(&self) -> String {
        [
            self.midr, self.state, self.dspsr, self.dlr, self.hcptr, self.mvfr0, self.mvfr1,
            self.fpexc,
        ]
        .map(|word| format!("0x{word:08x}"))
        .join(" ")
    }

    pub(crate) fn require_field(&self, mask: &RawValue) -> Result<(), String> {
        // MVFR1.FPHP is [27:24]; 1 or 2 advertises an audited half-precision capability.
        if mask.integer()? == 0x0400_0000 && !matches!((self.mvfr1 >> 24) & 15, 1 | 2) {
            return Err("FPSCR.AHP requires an observed half-precision implementation".into());
        }
        Ok(())
    }

    pub(crate) fn receipt(&self, text: &str, plan: &Prepared) -> Result<WriteResponse, String> {
        self.require_field(&plan.selected_mask)?;
        let words: Vec<_> = text.split_whitespace().collect();
        if let [
            "outcome",
            "not_sent",
            "reason",
            reason @ ("context-changed" | "target-not-halted"),
        ] = words.as_slice()
        {
            return Ok(WriteResponse::NotSent((*reason).into()));
        }
        if let Some(refusal) = WriteResponse::refusal(&words)? {
            return Ok(refusal);
        }
        const KEYS: [&str; 21] = [
            "outcome",
            "mask",
            "before",
            "expected",
            "value",
            "midr",
            "dscr",
            "dspsr",
            "dlr",
            "hcptr",
            "mvfr0",
            "mvfr1",
            "fpexc",
            "midr_after",
            "dscr_after",
            "dspsr_after",
            "dlr_after",
            "hcptr_after",
            "mvfr0_after",
            "mvfr1_after",
            "fpexc_after",
        ];
        if words.len() != 2 * KEYS.len() || !words.iter().step_by(2).copied().eq(KEYS) {
            return Err("Malformed FPSCR v3 receipt".into());
        }
        let raw = |pair: usize| exact_raw(words[pair * 2 + 1], 32);
        let mask = raw(1)?;
        let before = raw(2)?;
        let expected = raw(3)?;
        let observed = raw(4)?;
        for (i, value) in [(5, &before), (13, &observed)] {
            let e = Evidence {
                midr: raw(i)?,
                dscr: raw(i + 1)?,
                dspsr: raw(i + 2)?,
                dlr: raw(i + 3)?,
                hcptr: raw(i + 4)?,
            };
            if Self::checked(&e, &raw(i + 5)?, &raw(i + 6)?, &raw(i + 7)?, value)? != *self {
                return Err("Physical FPSCR proof changed during write".into());
            }
        }
        if mask != plan.selected_mask || expected != plan.resolve(Some(&before))?.command {
            return Err("FPSCR receipt contradicts field mask or fresh merge".into());
        }
        let outcome = match (words[1], expected == observed) {
            ("verified", true) => Outcome::Verified,
            ("mismatch", false) => Outcome::Mismatch,
            _ => return Err("FPSCR result contradicts VMRS readback".into()),
        };
        Ok(WriteResponse::Completed {
            outcome,
            before,
            expected,
            observed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::Config;
    use std::path::Path;

    fn overlay(cpu: &str) -> Catalogue {
        Catalogue::load(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("profiles/registers")
                .join(format!("{cpu}-fpscr.toml")),
        )
        .unwrap()
    }

    #[test]
    fn fpscr_control_opt_in_round_trips_and_can_be_disabled_per_core() {
        let old: Config =
            toml::from_str("vfp_command='aarch64 vfp'\nvfp_write_command='aarch64 vfp_write'")
                .unwrap();
        assert!(old.vfp_control_write_command.is_empty());
        let old_text = toml::to_string(&old).unwrap();
        assert!(!old_text.contains("vfp_control_write_command"));
        let mut enabled = old.clone();
        enabled.vfp_control_write_command = COMMAND.into();
        assert!(enabled.validate().unwrap_err().contains("aarch64 r52_read"));
        enabled.cp15_command = crate::registers::r52_core::COMMAND.into();
        enabled.validate().unwrap();
        let text = toml::to_string(&enabled).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.vfp_control_write_command, COMMAND);
        let mut controls_only = parsed.clone();
        controls_only.vfp_write_command.clear();
        controls_only.validate().unwrap();
        let inherit = crate::registers::CoreConfig::default();
        assert_eq!(inherit.apply(&parsed).vfp_control_write_command, COMMAND);
        let disable: crate::registers::CoreConfig =
            toml::from_str("vfp_control_write_command=''").unwrap();
        let disabled = disable.apply(&parsed);
        assert!(disabled.vfp_control_write_command.is_empty());
        assert_eq!(disabled.vfp_write_command, "aarch64 vfp_write");
        for (registers, value) in [(old, ""), (enabled, COMMAND), (disabled, "")] {
            let project = crate::config::Project {
                registers,
                ..Default::default()
            };
            let report = project.register_configuration("default");
            let setting = report
                .settings
                .iter()
                .find(|s| s.path == ["vfp_control_write_command"])
                .unwrap();
            assert_eq!(setting.value, value);
        }
        controls_only.vfp_command.clear();
        assert!(controls_only.validate().is_err());
    }

    #[test]
    fn fpscr_overlays_change_only_the_audited_register_and_reject_conflicting_metadata() {
        for cpu in ["cortex-r52", "cortex-r52+"] {
            let base = Catalogue::builtin(cpu).unwrap();
            let mut configured = overlay(cpu);
            assert_eq!(base.registers.len(), configured.registers.len());
            for reg in &base.registers {
                let actual = configured.register(&reg.id).unwrap();
                if reg.id != "fpscr" {
                    assert_eq!(
                        serde_json::to_value(actual).unwrap(),
                        serde_json::to_value(reg).unwrap(),
                        "{}",
                        reg.id
                    );
                }
            }
            let fpscr = configured
                .registers
                .iter_mut()
                .find(|r| r.id == "fpscr")
                .unwrap();
            assert!(base.register("fpscr").unwrap().writer.is_none());
            assert_eq!(fpscr.fields.len(), 4);
            fpscr.write.as_mut().unwrap().fields[0].segments[0].offset = 21;
            assert!(configured.validate().unwrap_err().contains("AHP"));
        }
    }

    #[test]
    fn fpscr_v3_accepts_the_native_raw32_receipt_and_binds_every_field() {
        let catalogue = overlay("cortex-r52+");
        let spec = catalogue.register("fpscr").unwrap().write.as_ref().unwrap();
        let plan = spec
            .prepare(
                Selection::Field { name: "AHP".into() },
                &writes::Input {
                    kind: writes::InputKind::Unsigned,
                    text: "1".into(),
                    little_endian: None,
                },
                writes::OnceState::Unknown,
            )
            .unwrap();
        let before = concat!(
            "midr 0x410fd161 dscr 0x01050213 dspsr 0xa200041a dlr 0x81234568 ",
            "hcptr 0x00000000 mvfr0 0x10110222 mvfr1 0x12111111 fpexc 0x40000700",
        );
        let after = concat!(
            "midr_after 0x410fd161 dscr_after 0x01050213 dspsr_after 0xa200041a dlr_after 0x81234568 ",
            "hcptr_after 0x00000000 mvfr0_after 0x10110222 mvfr1_after 0x12111111 fpexc_after 0x40000700",
        );
        let preflight = Response::parse(
            &format!("{before} value 0xa040009f"),
            super::super::Kind::Control,
        )
        .unwrap();
        let proof = Proof::preflight(&preflight, "cortex-r52+").unwrap();
        let receipt = format!(
            "outcome verified mask 0x04000000 before 0xa840009f expected 0xac40009f value 0xac40009f {before} {after}"
        );
        assert!(matches!(
            proof.receipt(&receipt, &plan),
            Ok(WriteResponse::Completed {
                outcome: Outcome::Verified,
                ..
            })
        ));
        for (old, changed) in [
            ("mask 0x04000000", "mask 0x00400000"),
            ("before 0xa840009f", "before 0xa84000ff"),
            ("expected 0xac40009f", "expected 0xa440009f"),
            ("value 0xac40009f", "value 0xac40009e"),
            ("outcome verified", "outcome mismatch"),
            ("midr_after 0x410fd161", "midr_after 0x410fd162"),
            ("dscr_after 0x01050213", "dscr_after 0x01050113"),
            ("dspsr_after 0xa200041a", "dspsr_after 0xa200041f"),
            ("dlr_after 0x81234568", "dlr_after 0x8123456c"),
            ("hcptr_after 0x00000000", "hcptr_after 0x00000400"),
            ("mvfr0_after 0x10110222", "mvfr1_after 0x10110222"),
            ("mvfr1_after 0x12111111", "mvfr1_after 0x1"),
            ("fpexc_after 0x40000700", "fpexc_after 0x40000701"),
            ("fpexc_after 0x40000700", ""),
        ] {
            assert!(
                proof
                    .receipt(&receipt.replace(old, changed), &plan)
                    .is_err(),
                "{changed}"
            );
        }
        assert!(
            proof
                .receipt("outcome not_sent reason unknown-reason", &plan)
                .is_err()
        );
        assert!(matches!(
            proof.receipt("outcome not_sent reason pending-register-write", &plan),
            Ok(WriteResponse::NotSent(_))
        ));
    }
}
