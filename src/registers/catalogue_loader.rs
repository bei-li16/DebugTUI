//! Bounded catalogue graph resolution; no implicit last-parent-wins overrides.
use super::*;
use metadata::DefinitionOrigin;

pub const MAX_INHERITANCE_DEPTH: usize = 3;
const MAX_GRAPH_NODES: usize = 16;
const MAX_GRAPH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Input<'a> {
    Toml(&'a str),
    Embedded {
        name: &'static str,
        payload: &'a [u8],
        source_bytes: usize,
    },
}

impl Input<'_> {
    fn source_len(self) -> usize {
        match self {
            Self::Toml(text) => text.len(),
            Self::Embedded { source_bytes, .. } => source_bytes,
        }
    }

    fn decode(self, label: &str) -> Result<Catalogue, String> {
        match self {
            Self::Toml(text) => toml::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|error| format!("{label}: {error}")),
            Self::Embedded { payload, .. } => match payload.split_first() {
                Some((b'J', json)) => {
                    serde_json::from_slice(json).map_err(|error| format!("{label}: {error}"))
                }
                Some((b'T', bytes)) => {
                    let text =
                        std::str::from_utf8(bytes).map_err(|error| format!("{label}: {error}"))?;
                    Input::Toml(text).decode(label)
                }
                _ => Err(format!("{label}: unknown embedded declaration encoding")),
            },
        }
    }
}

enum CacheKey {
    Toml(String),
    Embedded(&'static str),
}

impl CacheKey {
    fn matches(&self, input: Input<'_>) -> bool {
        match (self, input) {
            (Self::Toml(cached), Input::Toml(text)) => cached == text,
            (Self::Embedded(cached), Input::Embedded { name, .. }) => *cached == name,
            _ => false,
        }
    }
}

struct CachedDeclarations {
    key: CacheKey,
    source_bytes: usize,
    catalogue: Catalogue,
}

/// Share only parsed declarations, before origins, inheritance or board/runtime
/// facts are attached. Files and their file-backed parents are read on each load.
/// Exact contents still detect same-size rewrites and restored mtimes.
fn declarations(input: Input<'_>, label: &str) -> Result<Catalogue, String> {
    use std::{
        collections::VecDeque,
        sync::{Mutex, OnceLock},
    };
    const MAX_ENTRIES: usize = 4;
    const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
    static CACHE: OnceLock<Mutex<VecDeque<CachedDeclarations>>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(index) = cache.iter().position(|entry| entry.key.matches(input)) {
        let entry = cache.remove(index).unwrap();
        let result = entry.catalogue.clone();
        cache.push_back(entry);
        return Ok(result);
    }
    // Serialize cold decoding to bound allocations across concurrent workers.
    // Inheritance and validation run after the cache lock is released.
    let parsed = input.decode(label)?;
    let source_bytes = input.source_len();
    while cache.len() >= MAX_ENTRIES
        || cache.iter().map(|entry| entry.source_bytes).sum::<usize>() + source_bytes
            > MAX_SOURCE_BYTES
    {
        if cache.pop_front().is_none() {
            break;
        }
    }
    let key = match input {
        Input::Toml(text) => CacheKey::Toml(text.into()),
        Input::Embedded { name, .. } => CacheKey::Embedded(name),
    };
    cache.push_back(CachedDeclarations {
        key,
        source_bytes,
        catalogue: parsed.clone(),
    });
    Ok(parsed)
}

#[derive(Default)]
struct Loader {
    stack: Vec<String>,
    nodes: usize,
    bytes: usize,
}

pub(super) fn file(path: &Path) -> Result<Catalogue, String> {
    Loader::default().file(path)
}
pub(super) fn inline(text: &str) -> Result<Catalogue, String> {
    Loader::default().resolve(Input::Toml(text), "inline".into(), None)
}
pub(super) fn builtin(cpu: &str) -> Result<Catalogue, String> {
    let input = embedded(cpu).ok_or_else(|| format!("Missing built-in catalogue '{cpu}'"))?;
    Loader::default().resolve(input, format!("builtin:{cpu}"), None)
}

fn embedded(name: &str) -> Option<Input<'static>> {
    macro_rules! declarations {
        ($name:literal) => {
            Input::Embedded {
                name: $name,
                payload: include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".catalogue")),
                // Resource budgets stay in terms of the declaring TOML input.
                source_bytes: include_bytes!(concat!("../../profiles/registers/", $name, ".toml"))
                    .len(),
            }
        };
    }
    Some(match name {
        "cortex-r52" => declarations!("cortex-r52"),
        "cortex-r52+" => declarations!("cortex-r52+"),
        "cortex-m4" => declarations!("cortex-m4"),
        "cortex-m3" => declarations!("cortex-m3"),
        "cortex-m7" => declarations!("cortex-m7"),
        "armv7m-common" => declarations!("armv7m-common"),
        _ => return None,
    })
}
impl Loader {
    fn file(&mut self, path: &Path) -> Result<Catalogue, String> {
        crate::config::inputs::observe(path);
        let path = fs::canonicalize(path)
            .map_err(|error| format!("Register catalogue {}: {error}", path.display()))?;
        let label = format!("file:{}", path.display());
        let metadata = fs::metadata(&path).map_err(|error| format!("{label}: {error}"))?;
        if !metadata.is_file() {
            return Err(format!("{label}: not a catalogue file"));
        }
        if metadata.len() > MAX_CATALOGUE_BYTES {
            return Err(format!("{label}: Register catalogue exceeds 4 MiB"));
        }
        let mut bytes = Vec::new();
        fs::File::open(&path)
            .map_err(|error| format!("{label}: {error}"))?
            .take(MAX_CATALOGUE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{label}: {error}"))?;
        if bytes.len() as u64 > MAX_CATALOGUE_BYTES {
            return Err(format!("{label}: Register catalogue exceeds 4 MiB"));
        }
        let text =
            String::from_utf8(bytes).map_err(|error| format!("{label}: not UTF-8: {error}"))?;
        self.resolve(Input::Toml(&text), label, path.parent())
    }
    fn parent(&mut self, name: &str, base: Option<&Path>) -> Result<Catalogue, String> {
        // Names search the declaring file's directory first, then embedded definitions.
        // Explicit paths never silently fall back to a built-in.
        if name.trim() != name || name.is_empty() || name.chars().any(char::is_control) {
            return Err("Invalid catalogue parent".into());
        }
        let named = !name.to_ascii_lowercase().ends_with(".toml")
            && crate::devices::valid_id(&name.replace('+', "plus"));
        if let Some(base) = base {
            let path = base.join(if named {
                format!("{name}.toml")
            } else {
                name.into()
            });
            crate::config::inputs::observe(&path);
            match fs::symlink_metadata(&path) {
                Ok(_) => return self.file(&path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && named => {}
                Err(error) => return Err(format!("Parent catalogue {}: {error}", path.display())),
            }
        } else if !named {
            return Err(format!(
                "Relative parent '{name}' requires a declaring catalogue file"
            ));
        }
        let input = embedded(name).ok_or_else(|| format!("Missing parent catalogue '{name}'"))?;
        self.resolve(input, format!("builtin:{name}"), None)
    }
    fn resolve(
        &mut self,
        input: Input<'_>,
        label: String,
        base: Option<&Path>,
    ) -> Result<Catalogue, String> {
        if self.stack.contains(&label) {
            return Err(format!(
                "Catalogue inheritance cycle: {} -> {label}",
                self.stack.join(" -> ")
            ));
        }
        if self.stack.len() >= MAX_INHERITANCE_DEPTH {
            return Err("Catalogue inheritance exceeds 3 layers".into());
        }
        let source_bytes = input.source_len();
        if source_bytes as u64 > MAX_CATALOGUE_BYTES {
            return Err("Register catalogue exceeds 4 MiB".into());
        }
        self.nodes += 1;
        self.bytes += source_bytes;
        if self.nodes > MAX_GRAPH_NODES || self.bytes > MAX_GRAPH_BYTES {
            return Err("Catalogue inheritance graph exceeds resource limits".into());
        }
        let mut child = declarations(input, &label)?;
        if let Some(meta) = &child.meta {
            meta.validate()?;
        }
        self.stack.push(label.clone());
        let parents = std::mem::take(&mut child.extends);
        if parents.len() > 4 || parents.iter().collect::<BTreeSet<_>>().len() != parents.len() {
            return Err(format!(
                "{label}: at most four distinct parents are allowed"
            ));
        }
        let mut groups: Vec<Group> = Vec::new();
        let mut registers: Vec<Register> = Vec::new();
        let mut discovery = super::discovery::Discovery::default();
        for parent in parents {
            let inherited = self.parent(&parent, base)?;
            discovery.merge(inherited.discovery)?;
            for group in inherited.groups {
                Self::merge_group(&mut groups, group, &label)?;
            }
            for mut register in inherited.registers {
                if registers.iter().any(|existing| existing.id == register.id) {
                    return Err(format!(
                        "{label}: ambiguous parent register {}",
                        register.id
                    ));
                }
                if let Some(origin) = &mut register.definition_origin {
                    origin.inheritance.insert(0, label.clone());
                }
                registers.push(register);
            }
        }
        let mut local_ids = BTreeSet::new();
        for mut register in std::mem::take(&mut child.registers) {
            if !local_ids.insert(register.id.clone()) {
                return Err(format!("{label}: duplicate local register {}", register.id));
            }
            if let Some(source) = &mut register.source {
                source.inherit_document(child.meta.as_ref());
            }
            register.validate_metadata(child.version)?;
            let existing = registers
                .iter()
                .position(|existing| existing.id == register.id);
            let overrides = match (existing, register.override_definition) {
                (Some(index), true) => registers[index]
                    .definition_origin
                    .as_ref()
                    .map(|origin| origin.declared_in.clone()),
                (Some(_), false) => {
                    return Err(format!(
                        "{label}: inherited register {} requires override = true",
                        register.id
                    ));
                }
                (None, true) => {
                    return Err(format!(
                        "{label}: override for {} has no inherited definition",
                        register.id
                    ));
                }
                (None, false) => None,
            };
            register.override_definition = false;
            register.definition_origin = Some(DefinitionOrigin {
                declared_in: label.clone(),
                inheritance: vec![label.clone()],
                overrides,
            });
            if let Some(index) = existing {
                registers[index] = register;
            } else {
                registers.push(register);
            }
        }
        let mut local_groups = BTreeSet::new();
        for group in std::mem::take(&mut child.groups) {
            if !local_groups.insert(group.id.clone()) {
                return Err(format!("{label}: duplicate local group {}", group.id));
            }
            Self::merge_group(&mut groups, group, &label)?;
        }
        child.groups = groups;
        child.registers = registers;
        discovery.merge(std::mem::take(&mut child.discovery))?;
        child.discovery = discovery;
        child
            .validate()
            .map_err(|error| format!("{label}: {error}"))?;
        self.stack.pop();
        Ok(child)
    }
    fn merge_group(groups: &mut Vec<Group>, group: Group, label: &str) -> Result<(), String> {
        if let Some(existing) = groups.iter().find(|existing| existing.id == group.id) {
            if existing != &group {
                return Err(format!("{label}: conflicting group {}", group.id));
            }
        } else {
            groups.push(group);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
