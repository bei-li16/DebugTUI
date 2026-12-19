//! Architecture register descriptions. Access routes and implementation facts are
//! independent: a name in a catalogue never proves hardware or reader support.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const MAX_CATALOGUE_BYTES: u64 = 4 * 1024 * 1024;
fn false_flag(flag: &bool) -> bool {
    !flag
}
pub const OPENOCD_ADAPTER_PROTOCOL: &str =
    "debugtui-armv8-1 mrrc isb scratch-readback stop-on-fault";
pub mod banked;
pub mod capabilities;
mod catalogue_loader;
mod core_config;
pub mod discovery;
pub mod m_cache;
pub mod m_profile;
pub mod running;
pub use core_config::CoreConfig;
pub mod core_private;
pub mod display;
pub mod eligibility;
pub mod gic;
pub mod matrix;
pub mod metadata;
pub mod mmio_probe;
#[cfg(test)]
mod mmio_tests;
pub mod mpu;
pub mod pmu;
pub mod policy;
pub mod provenance;
pub mod r52_core;
pub mod r52_debug;
pub mod r52_identity;
pub mod selector;
pub mod statistics;
pub mod stm;
pub mod timer;
pub mod vfp;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub cpu: String,
    pub catalogue: PathBuf,
    pub topology: Topology,
    /// Explicitly supplied capability facts; their source is shown as configuration.
    pub facts: BTreeMap<String, u64>,
    pub components: BTreeMap<String, Component>,
    /// Explicit component routes keyed by core:/cluster:/chip: owner identity.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub component_owners: BTreeMap<String, BTreeMap<String, Component>>,
    /// Require fresh owner-scoped MMIO proof before reading component data.
    #[serde(skip_serializing_if = "false_flag")]
    pub mmio_probe: bool,
    pub tcl_endpoint: String,
    pub targets: BTreeMap<String, String>,
    /// Explicit backend command, verified for the configured OpenOCD build.
    pub cp15_command: String,
    /// Genuine MRRC from the pinned, explicitly selected ARMv8 adapter.
    pub cp15_64_command: String,
    /// Read-only PMU adapter with fresh current Debug EL and physical count.
    pub pmu_command: String,
    /// Observational physical ICC / Hyp ICH adapter with fresh capacities.
    pub gic_command: String,
    /// Checked Timer adapter with fresh external identity/current Debug EL evidence.
    pub timer_command: String,
    /// State-preserving R52 banked MRS adapter; no legacy get_reg fallback.
    pub banked_command: String,
    /// Explicit adapter with physical VFP enable, capacity and scratch checks.
    pub vfp_command: String,
    /// Independent opt-in writer. Reader availability never enables data writes.
    pub vfp_write_command: String,
    /// Independent FPSCR v3 opt-in; neither the reader nor v2 grants this access.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub vfp_control_write_command: String,
    /// Opt-in MCR or bounded native command for saved/restored selector transactions.
    pub selector_command: String,
    /// Genuine ISB; empty retains the guarded legacy CP15ISB route.
    pub isb_command: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub base: u64,
    pub channel: String,
    pub little_endian: bool,
}

impl Config {
    fn vfp_targets(&self, enabled: bool) -> BTreeSet<String> {
        if enabled && self.vfp_command == "aarch64 vfp" && !self.tcl_endpoint.is_empty() {
            self.targets.keys().cloned().collect()
        } else {
            BTreeSet::new()
        }
    }
    pub(crate) fn vfp_storage_targets(&self) -> BTreeSet<String> {
        self.vfp_targets(self.vfp_write_command == "aarch64 vfp_write")
    }
    pub(crate) fn vfp_control_configured(&self) -> bool {
        self.vfp_control_write_command == vfp::control::COMMAND
            && self.vfp_command == "aarch64 vfp"
            && self.cp15_command == r52_core::COMMAND
    }
    pub(crate) fn vfp_control_targets(&self) -> BTreeSet<String> {
        self.vfp_targets(self.vfp_control_configured())
    }
    pub fn component(
        &self,
        name: &str,
        owner: Option<&str>,
        require_owner_mapping: bool,
    ) -> Result<&Component, String> {
        if let Some(bindings) = self.component_owners.get(name) {
            let owner = owner.ok_or_else(|| format!("Component {name} has no known owner"))?;
            return bindings
                .get(owner)
                .ok_or_else(|| format!("Component {name} has no board mapping for owner {owner}"));
        }
        if require_owner_mapping {
            return Err(format!(
                "Component {name} requires an explicit owner board mapping"
            ));
        }
        self.components
            .get(name)
            .ok_or_else(|| format!("Component {name} has no board mapping"))
    }
    pub fn load(&self) -> Result<Option<(Catalogue, String)>, String> {
        if !self.catalogue.as_os_str().is_empty() {
            return Ok(Some((
                Catalogue::load(&self.catalogue)?,
                format!("file:{}", self.catalogue.display()),
            )));
        }
        if self.cpu.is_empty() {
            return Ok(None);
        }
        if !crate::devices::valid_id(&self.cpu.replace('+', "plus")) {
            return Err("CPU catalogue name must be a simple identifier".into());
        }
        let user = crate::devices::catalogue_path()?
            .parent()
            .unwrap()
            .join("registers");
        self.load_cpu_directory(&user)
    }
    fn load_cpu_directory(&self, directory: &Path) -> Result<Option<(Catalogue, String)>, String> {
        let user = directory.join(format!("{}.toml", self.cpu));
        match fs::symlink_metadata(&user) {
            Ok(_) => {
                // An existing but unreadable, non-file or dangling override is
                // an error, not permission to silently choose another model.
                return Ok(Some((
                    Catalogue::load(&user)?,
                    format!("user:{}", user.display()),
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "User register catalogue {}: {error}",
                    user.display()
                ));
            }
        }
        Ok(Some((
            Catalogue::builtin(&self.cpu)?,
            format!("builtin:{}", self.cpu),
        )))
    }
    pub fn validate(&self) -> Result<(), String> {
        if self
            .facts
            .get("nvic.priority_bits")
            .is_some_and(|bits| !(3..=8).contains(bits))
        {
            return Err("registers.facts.nvic.priority_bits must be in the adapted Cortex-M3/M4/M7 range 3..8".into());
        }
        self.topology.validate()?;
        if self.component_owners.len() > 1024
            || self.component_owners.iter().any(|(name, bindings)| {
                !identifier(name)
                    || bindings.is_empty()
                    || bindings.len() > 1024
                    || bindings.iter().any(|(owner, binding)| {
                        let valid_owner = owner.split_once(':').is_some_and(|(scope, id)| {
                            matches!(scope, "core" | "cluster" | "chip")
                                && !id.is_empty()
                                && id.len() <= 256
                                && id.trim() == id
                                && !id.chars().any(char::is_control)
                        });
                        !valid_owner
                            || (!binding.channel.is_empty() && !identifier(&binding.channel))
                    })
            })
        {
            return Err("Invalid component owner mapping: use explicit core:/cluster:/chip: identities and complete routes".into());
        }
        if !matches!(
            self.cp15_command.as_str(),
            "" | "arm mrc" | "aarch64 mrc" | r52_core::COMMAND
        ) {
            return Err(
                "registers.cp15_command must be arm mrc, aarch64 mrc or aarch64 r52_read".into(),
            );
        }
        if !matches!(self.cp15_64_command.as_str(), "" | "aarch64 mrrc") {
            return Err("registers.cp15_64_command must be aarch64 mrrc".into());
        }
        if !matches!(self.gic_command.as_str(), "" | "aarch64 gic") {
            return Err("registers.gic_command must be aarch64 gic".into());
        }
        if !matches!(self.pmu_command.as_str(), "" | "aarch64 pmu") {
            return Err("registers.pmu_command must be aarch64 pmu".into());
        }
        if !matches!(self.timer_command.as_str(), "" | "aarch64 timer") {
            return Err("registers.timer_command must be aarch64 timer".into());
        }
        if !matches!(self.banked_command.as_str(), "" | "aarch64 banked") {
            return Err("registers.banked_command must be aarch64 banked".into());
        }
        if !matches!(self.vfp_command.as_str(), "" | "aarch64 vfp") {
            return Err("registers.vfp_command must be aarch64 vfp".into());
        }
        if !matches!(self.vfp_write_command.as_str(), "" | "aarch64 vfp_write")
            || (!self.vfp_write_command.is_empty() && self.vfp_command != "aarch64 vfp")
        {
            return Err(
                "registers.vfp_write_command requires aarch64 vfp_write and aarch64 vfp".into(),
            );
        }
        if !self.vfp_control_write_command.is_empty() && !self.vfp_control_configured() {
            return Err("registers.vfp_control_write_command requires aarch64 vfp_control_write, aarch64 vfp, and aarch64 r52_read".into());
        }
        if !self.isb_command.is_empty()
            && (self.isb_command != "aarch64 isb"
                || self.cp15_command != "aarch64 mrc"
                || self.selector_command != "aarch64 mcr")
        {
            return Err(
                "registers.isb_command requires aarch64 isb with the matching MRC/MCR family"
                    .into(),
            );
        }
        if !self.selector_command.is_empty()
            && !matches!(
                (self.cp15_command.as_str(), self.selector_command.as_str()),
                ("arm mrc", "arm mcr")
                    | ("aarch64 mrc", "aarch64 mcr")
                    | (r52_core::COMMAND, selector::NATIVE_COMMAND)
            )
        {
            return Err(
                "registers.selector_command must explicitly match the verified CP15 command family"
                    .into(),
            );
        }
        if self.tcl_endpoint.chars().any(char::is_control)
            || self.targets.iter().any(|(core, target)| {
                !identifier(core) || target.is_empty() || target.chars().any(char::is_control)
            })
            || self
                .facts
                .keys()
                .any(|name| !identifier(name) || name.starts_with(policy::FIELD_FACT_PREFIX))
            || self.components.iter().any(|(name, component)| {
                !identifier(name)
                    || (!component.channel.is_empty() && !identifier(&component.channel))
            })
            || self
                .topology
                .clusters
                .iter()
                .any(|(core, cluster)| !identifier(core) || !identifier(cluster))
            || (!self.topology.chip.is_empty() && !identifier(&self.topology.chip))
        {
            return Err("Invalid register access, capability or topology configuration".into());
        }
        self.load()?;
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    pub version: u32,
    pub cpu: String,
    pub architecture: String,
    #[serde(default)]
    pub description: String,
    /// Input-only declarations; a loaded catalogue contains the resolved definitions.
    #[serde(default, skip_serializing)]
    pub extends: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<metadata::Document>,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Bounded, read-only discovery resolved with the selected chip catalogue.
    #[serde(default, skip_serializing_if = "discovery::Discovery::is_empty")]
    pub discovery: discovery::Discovery,
    #[serde(default)]
    pub registers: Vec<Register>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Ro,
    #[default]
    Rw,
    Wo,
}
impl Access {
    pub fn readable(self) -> bool {
        self != Self::Wo
    }
    pub fn writable(self) -> bool {
        self != Self::Ro
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Ro => "RO",
            Self::Rw => "RW",
            Self::Wo => "WO",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Core,
    Cluster,
    Chip,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reader {
    Gdb {
        name: String,
    },
    Cp15 {
        cp: u8,
        op1: u8,
        crn: u8,
        crm: u8,
        op2: u8,
    },
    Cp15_64 {
        cp: u8,
        op1: u8,
        crm: u8,
    },
    Backend {
        name: String,
    },
    Banked {
        name: String,
    },
    Vfp {
        name: String,
    },
    Mmio {
        component: String,
        offset: u64,
        /// Architecture templates must never reuse a different owner's default base.
        #[serde(default, skip_serializing_if = "false_flag")]
        require_owner_mapping: bool,
    },
    /// Cortex-M PPB: absolute address through this physical core's own route.
    CorePrivate {
        address: u64,
    },
    /// Location metadata for a write-only interface. No read or write transport.
    DescriptionOnly {
        location: DescriptionLocation,
    },
    /// Hardware-readable location with no applicable tool read route. No IO.
    DescriptionUnsupported {
        location: DescriptionLocation,
    },
    Alias {
        source: String,
        offset: u16,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DescriptionLocation {
    CorePrivate {
        address: u64,
    },
    Mmio {
        component: String,
        offset: u64,
        #[serde(default, skip_serializing_if = "false_flag")]
        require_owner_mapping: bool,
    },
}

/// Independent of the reader; only a writer explicitly present in the catalogue is offered.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Writer {
    /// GDB's MI writer uses LONGEST, so it cannot represent a 128-bit vector.
    GdbInteger { name: String },
    /// Separate physical writers: v2 raw S/D/Q pairs, or v3 FPSCR arithmetic fields.
    Vfp { name: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub id: String,
    pub name: String,
    pub group: String,
    pub bits: u16,
    pub access: Access,
    pub reader: Reader,
    /// Full replacement of an inherited definition, never an implicit field merge.
    #[serde(default, rename = "override", skip_serializing)]
    pub override_definition: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<metadata::ManualSource>,
    #[serde(default, skip_serializing_if = "metadata::Confidence::is_unknown")]
    pub confidence: metadata::Confidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<metadata::HardwareVerification>,
    #[serde(default, skip_serializing_if = "false_flag")]
    pub fields_missing: bool,
    /// Assigned by the loader; supplied provenance is never accepted as evidence.
    #[serde(skip)]
    pub definition_origin: Option<metadata::DefinitionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer: Option<Writer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<crate::writes::Register>,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub access_condition: String,
    #[serde(default)]
    pub read_side_effect: bool,
    #[serde(default)]
    pub fields: Vec<Field>,
    /// Descriptive write-only payload view; never decoded from a read value or used
    /// as writer authorization. Separate from executable `write` metadata.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_fields: Vec<Field>,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present_if: Option<policy::FieldCondition>,
    #[serde(default, skip_serializing_if = "policy::AccessRule::is_empty")]
    pub access_rule: policy::AccessRule,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub offset: u16,
    pub width: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Least significant segment first, including discontiguous fields such as CPSR.IT.
    pub segments: Vec<Segment>,
    #[serde(default)]
    pub access: Option<Access>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enums: Vec<EnumValue>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumValue {
    pub value: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// Capability facts include their physical/virtual interface in the key.
    pub fact: String,
    pub min: u64,
    #[serde(default)]
    pub max: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Implementation {
    Yes,
    No,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    NotRead,
    Valid,
    Unavailable,
    Unsupported,
    Error,
    Stale,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    HardwareNotImplemented,
    ReaderUnsupported,
    AccessRestricted,
    FeatureDisabled,
    TransportError,
    WriteOnly,
    #[default]
    Unknown,
}

/// Raw values cross JSON as exact strings, including the high half of 128-bit values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawValue {
    pub bits: u16,
    pub hex: String,
}

fn mask(bits: u16) -> u128 {
    if bits == 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    }
}
fn valid_width(bits: u16) -> Result<(), String> {
    if (1..=128).contains(&bits) {
        Ok(())
    } else {
        Err("Bit width must be 1..128".into())
    }
}
impl RawValue {
    pub fn from_integer(value: u128, bits: u16) -> Result<Self, String> {
        valid_width(bits)?;
        if value & !mask(bits) != 0 {
            return Err(format!("Value exceeds {bits} bits"));
        }
        Ok(Self {
            bits,
            hex: format!("0x{value:0width$x}", width = usize::from(bits.div_ceil(4))),
        })
    }
    pub fn parse(text: &str, bits: u16) -> Result<Self, String> {
        valid_width(bits)?;
        let text = text.trim();
        let (digits, base) =
            if let Some(s) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                (s, 16)
            } else if let Some(s) = text.strip_prefix("0b") {
                (s, 2)
            } else if let Some(s) = text.strip_prefix("0o") {
                (s, 8)
            } else {
                (text, 10)
            };
        if digits.is_empty() || digits.starts_with(['+', '-']) {
            return Err("Expected unsigned raw register value".into());
        }
        let value = u128::from_str_radix(digits, base)
            .map_err(|e| format!("Invalid raw register value: {e}"))?;
        Self::from_integer(value, bits)
    }
    pub fn integer(&self) -> Result<u128, String> {
        // Deserialization is untrusted; validate rather than relying on construction.
        valid_width(self.bits)?;
        let parsed = Self::parse(&self.hex, self.bits)?;
        u128::from_str_radix(&parsed.hex[2..], 16).map_err(|e| e.to_string())
    }
    pub fn slice(&self, offset: u16, bits: u16) -> Result<Self, String> {
        valid_width(bits)?;
        if offset >= self.bits || offset.checked_add(bits).is_none_or(|end| end > self.bits) {
            return Err("Alias exceeds its source register".into());
        }
        Self::from_integer((self.integer()? >> offset) & mask(bits), bits)
    }
    pub fn from_bytes(bytes: &[u8], bits: u16, little: bool) -> Result<Self, String> {
        valid_width(bits)?;
        if bytes.len() != usize::from(bits.div_ceil(8)) {
            return Err("Raw byte count does not match width".into());
        }
        let mut raw = [0u8; 16];
        let value = if little {
            raw[..bytes.len()].copy_from_slice(bytes);
            u128::from_le_bytes(raw)
        } else {
            raw[16 - bytes.len()..].copy_from_slice(bytes);
            u128::from_be_bytes(raw)
        };
        Self::from_integer(value, bits)
    }
    pub fn bytes(&self, little: bool) -> Result<Vec<u8>, String> {
        let value = self.integer()?;
        let count = usize::from(self.bits.div_ceil(8));
        Ok(if little {
            value.to_le_bytes()[..count].to_vec()
        } else {
            value.to_be_bytes()[16 - count..].to_vec()
        })
    }
    pub fn float(&self) -> Result<String, String> {
        let n = self.integer()?;
        match self.bits {
            32 => Ok(format!("{}", f32::from_bits(n as u32))),
            64 => Ok(format!("{}", f64::from_bits(n as u64))),
            _ => Err("Floating-point interpretation requires 32 or 64 bits".into()),
        }
    }
}

impl Field {
    pub fn validate(&self, bits: u16) -> Result<(), String> {
        if self.name.trim().is_empty() || self.segments.is_empty() {
            return Err("Field needs a name and bit segments".into());
        }
        let mut used = 0u128;
        let mut width = 0u16;
        for segment in &self.segments {
            valid_width(segment.width)?;
            if segment.offset >= bits
                || segment
                    .offset
                    .checked_add(segment.width)
                    .is_none_or(|end| end > bits)
            {
                return Err(format!("Field {} exceeds register width", self.name));
            }
            let covered = mask(segment.width) << segment.offset;
            if used & covered != 0 {
                return Err(format!("Field {} has overlapping segments", self.name));
            }
            used |= covered;
            width += segment.width;
        }
        let mut enums = BTreeSet::new();
        for item in &self.enums {
            let value = RawValue::parse(&item.value, width)?.integer()?;
            if item.name.trim().is_empty() || !enums.insert(value) {
                return Err(format!("Invalid enum in field {}", self.name));
            }
        }
        Ok(())
    }
    pub fn extract(&self, raw: &RawValue) -> Result<RawValue, String> {
        self.validate(raw.bits)?;
        let value = raw.integer()?;
        let mut result = 0;
        let mut shift = 0;
        for segment in &self.segments {
            result |= ((value >> segment.offset) & mask(segment.width)) << shift;
            shift += segment.width;
        }
        RawValue::from_integer(result, shift)
    }
    pub fn enum_name(&self, raw: &RawValue) -> Option<&str> {
        let value = raw.integer().ok()?;
        self.enums
            .iter()
            .find(|entry| {
                RawValue::parse(&entry.value, raw.bits)
                    .and_then(|n| n.integer())
                    .ok()
                    == Some(value)
            })
            .map(|entry| entry.name.as_str())
    }
}

impl Register {
    pub fn implementation(&self, facts: &BTreeMap<String, u64>) -> (Implementation, String) {
        if let Some(condition) = &self.present_if {
            match condition.evaluate(facts) {
                Some(false) => {
                    return (
                        Implementation::No,
                        format!("{} excludes this register", condition.description()),
                    );
                }
                None => {
                    return (
                        Implementation::Unknown,
                        format!("Unknown presence: {}", condition.description()),
                    );
                }
                Some(true) => {}
            }
        }
        let mut missing = Vec::new();
        for condition in &self.conditions {
            match facts.get(&condition.fact) {
                Some(&value)
                    if value < condition.min || condition.max.is_some_and(|max| value > max) =>
                {
                    return (
                        Implementation::No,
                        format!("{}={value} excludes this register", condition.fact),
                    );
                }
                Some(_) => {}
                None => missing.push(condition.fact.as_str()),
            }
        }
        if !missing.is_empty() {
            (
                Implementation::Unknown,
                format!("Unknown capability: {}", missing.join(", ")),
            )
        } else if self.conditions.is_empty() && self.present_if.is_none() {
            (
                Implementation::Unknown,
                "Implementation is not established by access permission or a successful read"
                    .into(),
            )
        } else {
            (
                Implementation::Yes,
                "Capability conditions satisfied".into(),
            )
        }
    }
    pub fn auto_read(&self, implementation: Implementation) -> bool {
        self.access.readable()
            && self.access_rule.deny.is_none()
            && !matches!(self.reader, Reader::DescriptionUnsupported { .. })
            && !self.read_side_effect
            && implementation != Implementation::No
    }
}

fn identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/+".contains(&b))
}

impl Catalogue {
    pub fn builtin(cpu: &str) -> Result<Self, String> {
        Self::builtin_ref(cpu).cloned()
    }
    /// Compare a resolved definition with the immutable catalogue without cloning it per read.
    pub(crate) fn builtin_ref(cpu: &str) -> Result<&'static Self, String> {
        static R52: OnceLock<Result<Catalogue, String>> = OnceLock::new();
        static R52_PLUS: OnceLock<Result<Catalogue, String>> = OnceLock::new();
        static M4: OnceLock<Result<Catalogue, String>> = OnceLock::new();
        static M3: OnceLock<Result<Catalogue, String>> = OnceLock::new();
        static M7: OnceLock<Result<Catalogue, String>> = OnceLock::new();
        let (cache, text) = match cpu {
            "cortex-r52" => (&R52, include_str!("../profiles/registers/cortex-r52.toml")),
            "cortex-r52+" => (
                &R52_PLUS,
                include_str!("../profiles/registers/cortex-r52+.toml"),
            ),
            "cortex-m4" => (&M4, include_str!("../profiles/registers/cortex-m4.toml")),
            "cortex-m3" => (&M3, include_str!("../profiles/registers/cortex-m3.toml")),
            "cortex-m7" => (&M7, include_str!("../profiles/registers/cortex-m7.toml")),
            _ => {
                return Err(format!(
                    "Unknown CPU catalogue '{cpu}'; select an explicit register catalogue file"
                ));
            }
        };
        cache
            .get_or_init(|| catalogue_loader::builtin(cpu, text))
            .as_ref()
            .map_err(Clone::clone)
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        catalogue_loader::file(path)
            .map_err(|error| format!("Register catalogue {}: {error}", path.display()))
    }
    #[cfg(test)]
    fn read(reader: impl Read) -> Result<Self, String> {
        // Recheck while reading: the file can grow after metadata was sampled.
        let mut bytes = Vec::new();
        reader
            .take(MAX_CATALOGUE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_CATALOGUE_BYTES {
            return Err("Register catalogue exceeds 4 MiB".into());
        }
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("Register catalogue is not UTF-8: {e}"))?;
        Self::parse(&text)
    }
    pub fn parse(text: &str) -> Result<Self, String> {
        catalogue_loader::inline(text)
    }
    pub fn register(&self, id: &str) -> Option<&Register> {
        self.registers.iter().find(|r| r.id == id)
    }
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.version, 1 | 2) {
            return Err("Unsupported register catalogue version".into());
        }
        if !self.extends.is_empty() {
            return Err("Unresolved catalogue inheritance; use Catalogue::load or parse".into());
        }
        if let Some(meta) = &self.meta {
            meta.validate()?;
        }
        if !identifier(&self.cpu) || !identifier(&self.architecture) {
            return Err("Invalid CPU or architecture identifier".into());
        }
        if self.groups.len() > 256 || self.registers.len() > 4096 {
            return Err("Register catalogue has too many entries".into());
        }
        let mut groups = BTreeMap::new();
        for group in &self.groups {
            if !identifier(&group.id)
                || group.name.trim().is_empty()
                || groups.insert(&group.id, group).is_some()
            {
                return Err(format!("Invalid or duplicate group {}", group.id));
            }
        }
        for group in &self.groups {
            let mut path = BTreeSet::new();
            let mut current = group;
            while let Some(parent) = &current.parent {
                if !path.insert(&current.id) {
                    return Err(format!("Group cycle at {}", group.id));
                }
                current = groups
                    .get(parent)
                    .ok_or_else(|| format!("Unknown parent group {parent}"))?;
            }
        }
        let mut ids = BTreeSet::new();
        for register in &self.registers {
            register.validate_metadata(self.version)?;
            if !identifier(&register.id)
                || register.name.trim().is_empty()
                || !ids.insert(&register.id)
            {
                return Err(format!("Invalid or duplicate register {}", register.id));
            }
            if !groups.contains_key(&register.group) {
                return Err(format!("Unknown group {}", register.group));
            }
            if !matches!(register.bits, 8 | 16 | 32 | 64 | 128) {
                return Err(format!("Invalid width for {}", register.id));
            }
            match (&register.writer, &register.write) {
                (None, None) => {}
                (Some(Writer::Vfp { name }), Some(write)) if name == "fpscr" => {
                    vfp::control::validate_catalogue(self, register, write)?;
                }
                (Some(Writer::Vfp { name }), Some(write)) => {
                    let view = vfp::WriteView::parse(name)
                        .ok_or_else(|| format!("Invalid VFP writer for {}", register.id))?;
                    let reader_matches = match &register.reader {
                        Reader::Vfp { name: reader } => view.bits != 32 && reader == name,
                        Reader::Alias { source, offset } => {
                            view.bits == 32
                                && source == &view.reader_name()
                                && *offset == view.offset % 64
                                && self.register(source).is_some_and(|parent| {
                                    parent.bits == 64
                                        && parent.scope == Scope::Core
                                        && !parent.read_side_effect
                                        && matches!(&parent.reader, Reader::Vfp { name } if name == source)
                                })
                        }
                        _ => false,
                    };
                    if name != &register.id
                        || view.bits != register.bits
                        || write.bits != register.bits
                        || register.scope != Scope::Core
                        || register.access != Access::Rw
                        || register.read_side_effect
                        || write.read_side_effect
                        || !reader_matches
                        || write.access != crate::writes::Access::ReadWrite
                        || write.effect != crate::writes::Effect::Modify
                        || !write.fields.is_empty()
                        || !matches!(write.constraint, crate::writes::Constraint::None)
                        || !matches!(write.verification, crate::writes::Verification::Modified)
                    {
                        return Err(format!(
                            "VFP writer requires matching plain raw storage metadata: {}",
                            register.id
                        ));
                    }
                    write
                        .validate()
                        .map_err(|e| format!("Write metadata for {}: {e}", register.id))?;
                }
                (Some(Writer::GdbInteger { name }), Some(write)) => {
                    if !identifier(name)
                        || register.bits > 64
                        || write.bits != register.bits
                        || register.scope != Scope::Core
                    {
                        return Err(format!("Invalid GDB integer writer for {}", register.id));
                    }
                    write
                        .validate()
                        .map_err(|e| format!("Write metadata for {}: {e}", register.id))?;
                    if !register.access.writable() {
                        return Err(format!("Read-only register {} has a writer", register.id));
                    }
                    if register.read_side_effect && !write.read_side_effect {
                        return Err(format!(
                            "Write metadata hides read side effects for {}",
                            register.id
                        ));
                    }
                }
                _ => {
                    return Err(format!(
                        "Register {} needs both writer and write metadata",
                        register.id
                    ));
                }
            }
            match &register.reader {
                Reader::DescriptionOnly { location }
                | Reader::DescriptionUnsupported { location } => {
                    if (matches!(register.reader, Reader::DescriptionOnly { .. })
                        && register.access != Access::Wo)
                        || (matches!(register.reader, Reader::DescriptionUnsupported { .. })
                            && register.access == Access::Wo)
                        || register.writer.is_some()
                        || register.write.is_some()
                        || register.read_side_effect
                    {
                        return Err(format!(
                            "Description-only {} must be WO without reader effects or writer metadata",
                            register.id
                        ));
                    }
                    let valid = match location {
                        DescriptionLocation::CorePrivate { address } => {
                            register.scope == Scope::Core
                                && matches!(register.bits, 8 | 16 | 32)
                                && address.is_multiple_of(u64::from(register.bits / 8))
                                && *address >= core_private::START
                                && address
                                    .checked_add(u64::from(register.bits / 8))
                                    .is_some_and(|end| end <= core_private::END)
                        }
                        DescriptionLocation::Mmio {
                            component, offset, ..
                        } => {
                            identifier(component)
                                && matches!(register.bits, 8 | 16 | 32 | 64)
                                && offset.is_multiple_of(u64::from(register.bits / 8))
                                && offset.checked_add(u64::from(register.bits / 8)).is_some()
                        }
                    };
                    if !valid {
                        return Err(format!(
                            "Invalid description-only location for {}",
                            register.id
                        ));
                    }
                }
                Reader::Vfp { name }
                    if vfp::Kind::parse(name).is_none_or(|kind| kind.bits() != register.bits)
                        || register.scope != Scope::Core
                        || register.read_side_effect =>
                {
                    return Err(format!("Invalid VFP reader for {}", register.id));
                }
                Reader::Banked { name }
                    if !banked::valid_name(name)
                        || register.bits != 32
                        || register.scope != Scope::Core
                        || register.read_side_effect =>
                {
                    return Err(format!(
                        "Invalid banked register reader for {}",
                        register.id
                    ));
                }
                Reader::Gdb { name } | Reader::Backend { name } if !identifier(name) => {
                    return Err(format!("Invalid backend register name for {}", register.id));
                }
                Reader::Cp15 {
                    cp,
                    op1,
                    crn,
                    crm,
                    op2,
                } if *cp > 15
                    || *op1 > 7
                    || *crn > 15
                    || *crm > 15
                    || *op2 > 7
                    || register.bits != 32 =>
                {
                    return Err(format!("Invalid 32-bit CP encoding for {}", register.id));
                }
                Reader::Cp15_64 { cp, op1, crm }
                    if *cp > 15 || *op1 > 15 || *crm > 15 || register.bits != 64 =>
                {
                    return Err(format!("Invalid 64-bit CP encoding for {}", register.id));
                }
                Reader::Mmio {
                    component, offset, ..
                } if !identifier(component)
                    || register.bits > 64
                    || offset % u64::from(register.bits / 8) != 0 =>
                {
                    return Err(format!("Invalid MMIO route for {}", register.id));
                }
                Reader::CorePrivate { address }
                    if register.scope != Scope::Core
                        || !matches!(register.bits, 8 | 16 | 32)
                        || !address.is_multiple_of(u64::from(register.bits / 8))
                        || *address < core_private::START
                        || address
                            .checked_add(u64::from(register.bits / 8))
                            .is_none_or(|end| end > core_private::END) =>
                {
                    return Err(format!("Invalid CorePrivate route for {}", register.id));
                }
                _ => {}
            }
            let mut fields = BTreeSet::new();
            for field in &register.fields {
                field.validate(register.bits)?;
                if !fields.insert(&field.name) {
                    return Err(format!("Duplicate field {}", field.name));
                }
            }
            if !register.write_fields.is_empty()
                && (register.access == Access::Ro
                    || register.writer.is_some()
                    || register.write.is_some())
            {
                return Err(format!(
                    "Descriptive write fields for {} require writable access without a writer or write plan",
                    register.id
                ));
            }
            let mut write_fields = BTreeSet::new();
            let mut write_mask = 0u128;
            for field in &register.write_fields {
                field.validate(register.bits)?;
                if field.access != Some(Access::Wo) || !write_fields.insert(&field.name) {
                    return Err(format!("Invalid descriptive write field {}", field.name));
                }
                for segment in &field.segments {
                    let segment_mask = mask(segment.width) << segment.offset;
                    if write_mask & segment_mask != 0 {
                        return Err(format!(
                            "Overlapping descriptive write field {}",
                            field.name
                        ));
                    }
                    write_mask |= segment_mask;
                }
            }
            for condition in &register.conditions {
                if !identifier(&condition.fact)
                    || condition.max.is_some_and(|max| max < condition.min)
                {
                    return Err(format!("Invalid condition for {}", register.id));
                }
            }
        }
        for register in &self.registers {
            let mut path = BTreeSet::new();
            let mut current = register;
            while let Reader::Alias { source, offset } = &current.reader {
                if !path.insert(&current.id) {
                    return Err(format!("Alias cycle at {}", register.id));
                }
                let parent = self
                    .register(source)
                    .ok_or_else(|| format!("Unknown alias source {source}"))?;
                if offset
                    .checked_add(current.bits)
                    .is_none_or(|end| end > parent.bits)
                    || parent.scope != current.scope
                {
                    return Err(format!(
                        "Alias {} exceeds source or changes scope",
                        current.id
                    ));
                }
                current = parent;
            }
        }
        self.validate_policy()?;
        self.discovery.validate(self)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Topology {
    pub chip: String,
    pub clusters: BTreeMap<String, String>,
}
impl Topology {
    pub fn validate(&self) -> Result<(), String> {
        let valid = |s: &str| s.len() <= 256 && s.trim() == s && !s.chars().any(char::is_control);
        if !valid(&self.chip)
            || self.clusters.len() > 1024
            || self.clusters.iter().any(|(core, cluster)| {
                core.is_empty() || cluster.is_empty() || !valid(core) || !valid(cluster)
            })
        {
            return Err("Invalid register topology: use explicit nonempty core/cluster identities without outer whitespace or control characters".into());
        }
        Ok(())
    }
    /// An unmapped producer may belong to any declared cluster; do not guess an exclusion.
    pub fn affected_shared_owners(&self, core: &str) -> BTreeSet<String> {
        let mut owners = BTreeSet::new();
        if let Some(owner) = self.owner(Scope::Chip, core) {
            owners.insert(owner);
        }
        if let Some(owner) = self.owner(Scope::Cluster, core) {
            owners.insert(owner);
        } else {
            owners.extend(
                self.clusters
                    .values()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!("cluster:{s}")),
            );
        }
        owners
    }
    pub fn owner(&self, scope: Scope, core: &str) -> Option<String> {
        match scope {
            Scope::Core => (!core.trim().is_empty()).then(|| format!("core:{core}")),
            Scope::Cluster => self
                .clusters
                .get(core)
                .filter(|s| !s.trim().is_empty())
                .map(|cluster| format!("cluster:{cluster}")),
            Scope::Chip => (!self.chip.trim().is_empty()).then(|| format!("chip:{}", self.chip)),
            Scope::Unknown => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Context {
    pub session: u64,
    pub generation: u64,
    pub core: String,
    pub frame: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleView {
    #[default]
    SelectedFrame,
    PhysicalCore,
    /// Explicit AP memory read acquired while this worker was running.
    RunningMemory,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sample {
    pub id: String,
    pub state: State,
    pub implementation: Implementation,
    pub reason: Reason,
    pub detail: String,
    pub value: Option<RawValue>,
    pub owner: Option<String>,
    pub context: Context,
    pub timestamp_ms: u64,
    pub source: String,
    /// Independent of the transport: a physical frame-0 probe may use GDB too.
    /// Older/unknown producers default to the conservative selected-frame view.
    #[serde(default)]
    pub view: SampleView,
    /// Shared coordinator lifetime; None for standalone/local worker samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<provenance::Provenance>,
    /// Kept separately when an unsuccessful attempt retains an earlier raw value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_value_provenance: Option<provenance::RetainedOrigin>,
    /// Conditions used for this attempt; separate from read permission and outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eligibility: Option<eligibility::Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_value_eligibility: Option<eligibility::Retained>,
}
impl Sample {
    pub fn runtime_matches(&self, stopped: bool) -> bool {
        if stopped {
            return self.view != SampleView::RunningMemory;
        }
        self.view == SampleView::RunningMemory
            && self
                .provenance
                .as_ref()
                .and_then(|p| p.access.as_ref())
                .is_some_and(|a| {
                    a.phase == provenance::Phase::Responded
                        && a.completed_ms.is_some_and(|end| end >= a.timestamp_ms)
                        && a.context == self.context
                        && matches!(a.route, provenance::Route::TclMemory { .. })
                })
    }
    pub fn value_provenance(&self) -> Option<&provenance::Provenance> {
        match &self.last_value_provenance {
            Some(provenance::RetainedOrigin::Known(source)) => Some(source),
            Some(provenance::RetainedOrigin::Unknown) => None,
            None => self.provenance.as_ref(),
        }
    }
    pub fn inherit_value_origin(&mut self, previous: &Self) {
        if self.value.is_some() {
            self.last_value_eligibility =
                Some(previous.last_value_eligibility.clone().unwrap_or_else(|| {
                    previous
                        .eligibility
                        .clone()
                        .map(|evidence| eligibility::Retained::Known(Box::new(evidence)))
                        .unwrap_or(eligibility::Retained::Unknown)
                }));
            self.last_value_provenance =
                Some(previous.last_value_provenance.clone().unwrap_or_else(|| {
                    previous
                        .provenance
                        .clone()
                        .map(|source| provenance::RetainedOrigin::Known(Box::new(source)))
                        .unwrap_or(provenance::RetainedOrigin::Unknown)
                }));
        }
    }
    /// UI/API caches must additionally check the shared owner's published lifetime.
    pub fn applies_at(
        &self,
        context: &Context,
        owner: Option<&str>,
        generations: &BTreeMap<String, u64>,
    ) -> bool {
        self.applies(context, owner)
            && match self.owner_generation {
                Some(generation) => {
                    self.owner.as_ref().and_then(|owner| generations.get(owner))
                        == Some(&generation)
                }
                None => {
                    !self.owner.as_deref().is_some_and(|owner| {
                        owner.starts_with("cluster:") || owner.starts_with("chip:")
                    }) || generations.is_empty()
                }
            }
    }
    pub fn stale(&mut self) {
        if self.state == State::Valid {
            self.state = State::Stale;
        }
    }
    pub fn applies(&self, context: &Context, owner: Option<&str>) -> bool {
        self.context.session == context.session
            && self.context.generation == context.generation
            && self.owner.as_deref() == owner
            && (self
                .owner
                .as_deref()
                .is_some_and(|s| !s.starts_with("core:"))
                || self.context.core == context.core)
            && (matches!(
                self.view,
                SampleView::PhysicalCore | SampleView::RunningMemory
            ) || (self.context.frame == context.frame && self.context.core == context.core))
    }
}

#[cfg(test)]
mod m_catalogue_tests;
#[cfg(test)]
mod r52_catalogue_tests;
#[cfg(test)]
mod tests;
