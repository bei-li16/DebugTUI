//! R52-family identity from the physical MIDR. A single source of truth for
//! every adapted-R52 gate; new model numbers are added here only with the
//! corresponding manual page recorded.
//!
//! - 0x410fd130: Cortex-R52 (TRM 100026_0104_01_en; part 0xd13).
//! - 0x410fd160: Cortex-R52+ r0p1 (TRM 102199_0001_03_en §4.3; part 0xd16).
//!   Chip-specific values (PMU counters, MPU regions, MMIO probe identity
//!   words) stay closed per-model until audited against the R52+ TRM; only
//!   architecture-defined encodings may open for both models.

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
    /// True only for the original R52. Callers gate chip-specific value
    /// paths (selector counts, MPU region words, MMIO probe identity) with
    /// this until the R52+ TRM audit opens them.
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
