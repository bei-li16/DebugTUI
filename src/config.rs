use crate::search_timing::{PreferenceKind, PreferenceTrace};
use serde::{Deserialize, Serialize};
pub(crate) mod chip_profiles;
#[cfg(test)]
mod core_register_tests;
pub(crate) mod inputs;
pub(crate) mod register_sources;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};
// All per-core workers merge their preferences into the same project file.
pub(crate) static PREFERENCE_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct PreferenceGuard {
    _thread: std::sync::MutexGuard<'static, ()>,
    #[cfg(windows)]
    file: Option<fs::File>,
    #[cfg(windows)]
    lock_path: PathBuf,
}
#[cfg(windows)]
impl Drop for PreferenceGuard {
    fn drop(&mut self) {
        // A newly acquired share_mode(0) handle prevents another owner's cleanup
        // from deleting this file. A crashed process leaves no live OS lock.
        self.file.take();
        let _ = fs::remove_file(&self.lock_path);
    }
}
fn preference_guard(path: &Path) -> Result<PreferenceGuard, String> {
    let guard = PREFERENCE_WRITE.lock().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock_path = fs::canonicalize(path)
            .map_err(|e| e.to_string())?
            .with_extension("debugtui-preferences.lock");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&lock_path)
            {
                Ok(file) => {
                    return Ok(PreferenceGuard {
                        _thread: guard,
                        file: Some(file),
                        lock_path,
                    });
                }
                Err(error)
                    // A peer may have closed its exclusive handle and marked
                    // the lock file for deletion. Windows reports ACCESS_DENIED
                    // until that deletion completes; keep the same bounded retry.
                    if matches!(error.raw_os_error(), Some(5 | 32 | 33))
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::park_timeout(std::time::Duration::from_millis(5));
                }
                Err(error) => return Err(format!("Lock preferences {}: {error}", path.display())),
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(PreferenceGuard { _thread: guard })
    }
}
// An editor or a file watcher can briefly block replacement even though we
// own the preference lock. Keep the same synced temporary file and never
// retry a stale merge after an external edit.
#[cfg(windows)]
fn retry_preference_replace(
    temporary: &Path,
    path: &Path,
    original: &str,
    mut error: std::io::Error,
    trace: &mut PreferenceTrace,
) -> std::io::Result<()> {
    use std::io::Error;
    for delay in [2, 4, 8, 16, 20] {
        if !matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            break;
        }
        trace.retry(delay);
        std::thread::sleep(std::time::Duration::from_millis(delay));
        trace.mark("pref_retry_wake");
        match fs::read(path) {
            Ok(current) if current != original.as_bytes() => {
                trace.mark("pref_changed");
                return Err(Error::other("Project changed while saving preferences"));
            }
            Ok(_) => {}
            Err(e) => {
                trace.error("pref_verify_error", &e);
                error = e;
                continue;
            }
        }
        match replace_preferences(temporary, path, trace) {
            Ok(()) => return Ok(()),
            Err(e) => error = e,
        }
    }
    Err(error)
}
fn replace_preferences(
    temporary: &Path,
    path: &Path,
    trace: &PreferenceTrace,
) -> std::io::Result<()> {
    trace.mark("pref_replace");
    let result = fs::rename(temporary, path);
    #[cfg(windows)]
    if let Err(e) = &result {
        trace.error("pref_replace_error", e);
    }
    result
}
fn publish_preferences(
    path: &Path,
    raw: &toml::Value,
    _original: &str,
    trace: &mut PreferenceTrace,
) -> Result<(), String> {
    use std::io::Write;
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let text = toml::to_string_pretty(raw).map_err(|e| e.to_string())?;
    let temporary = path.with_extension(format!(
        "debugtui-preferences-{}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        trace.mark("pref_sync");
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let result = replace_preferences(&temporary, path, trace);
        #[cfg(windows)]
        let result =
            result.or_else(|e| retry_preference_replace(&temporary, path, _original, e, trace));
        result.map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    } else {
        trace.saved();
    }
    result
}

/// Legacy location strings remain valid; detailed records retain disabled and data breakpoints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BreakpointSpec {
    Location(String),
    Detailed(BreakpointOptions),
}
impl From<&str> for BreakpointSpec {
    fn from(location: &str) -> Self {
        Self::Location(location.into())
    }
}
impl BreakpointSpec {
    pub fn options(&self) -> BreakpointOptions {
        match self {
            Self::Location(location) => BreakpointOptions {
                location: location.clone(),
                ..Default::default()
            },
            Self::Detailed(options) => options.clone(),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BreakpointKind {
    #[default]
    Code,
    Hardware,
    Write,
    Read,
    Access,
}
impl BreakpointKind {
    pub fn is_data(self) -> bool {
        matches!(self, Self::Write | Self::Read | Self::Access)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Code => "Code",
            Self::Hardware => "Hardware",
            Self::Write => "Write",
            Self::Read => "Read",
            Self::Access => "Read/write",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BreakpointOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Stable identity shared by linked per-core breakpoint records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub location: String,
    pub kind: BreakpointKind,
    pub enabled: bool,
    pub condition: String,
    pub ignore_count: u32,
    pub temporary: bool,
}
impl Default for BreakpointOptions {
    fn default() -> Self {
        Self {
            image: None,
            group: None,
            location: String::new(),
            kind: BreakpointKind::Code,
            enabled: true,
            condition: String::new(),
            ignore_count: 0,
            temporary: false,
        }
    }
}

#[cfg(test)]
mod breakpoint_tests {
    use super::*;
    #[test]
    fn legacy_and_detailed_breakpoints_round_trip_per_core() {
        let p: Project = toml::from_str("breakpoints=['main', { location='counter', kind='read', enabled=false, condition='counter > 1', ignore_count=3 }]\n[[cores]]\nname='core0'\nendpoint='localhost:3333'\nbreakpoints=[{location='*(unsigned int *)0x20000000',kind='access',enabled=false}]\n").unwrap();
        let text = toml::to_string_pretty(&p).unwrap();
        let p2: Project = toml::from_str(&text).unwrap();
        assert_eq!(p.breakpoints, p2.breakpoints);
        assert_eq!(p.cores[0].breakpoints, p2.cores[0].breakpoints);
        assert_eq!(p.breakpoints[1].options().kind, BreakpointKind::Read);
        assert!(!p.breakpoints[1].options().enabled);
        assert!(toml::from_str::<Project>("breakpoints=[{location='x',kind='invalid'}]").is_err());
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    pub version: u32,
    pub debug: crate::devices::Selection,
    pub core_preferences: BTreeMap<String, BTreeMap<String, crate::devices::Preferences>>,
    pub tools: Tools,
    #[serde(skip)]
    pub(crate) chip_profile_path: Option<PathBuf>,
    pub gdb: Gdb,
    pub target: Target,
    pub service: Option<Service>,
    pub actions: Actions,
    pub program: Program,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::images::Image>,
    pub session: Session,
    pub watch: Vec<String>,
    pub breakpoints: Vec<BreakpointSpec>,
    pub source_map: Vec<SourceMap>,
    pub source_remap: SourceRemap,
    pub build: Option<Build>,
    pub tasks: Tasks,
    pub ui: Ui,
    pub cores: Vec<Core>,
    pub multicore: Multicore,
    pub live_watch: Option<LiveWatchConfig>,
    pub sync: Option<SyncConfig>,
    pub memory_access: Vec<MemoryAccess>,
    #[serde(skip)]
    pub memory_access_source: String,
    pub registers: crate::registers::Config,
    #[serde(skip)]
    pub register_sources: register_sources::Sources,
    pub writes: crate::writes::Config,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub(crate) preference_core: Option<String>,
}
/// Software group control. Hardware CTI routing remains in the environment.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Multicore {
    pub scope: ControlScope,
    pub halt_peers: bool,
    /// A shared reset is issued once, through this core's GDB connection.
    pub restart_core: String,
    pub restart: Vec<String>,
}
impl Default for Multicore {
    fn default() -> Self {
        Self {
            scope: ControlScope::Core,
            halt_peers: true,
            restart_core: String::new(),
            restart: vec![],
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlScope {
    All,
    #[default]
    Core,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Motion {
    Off,
    #[default]
    Subtle,
    Full,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Radix {
    Binary,
    Octal,
    #[default]
    Decimal,
    Hex,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ui {
    pub animations: Motion,
    pub unicode: bool,
    pub formats: BTreeMap<String, Radix>,
    pub refresh: BTreeMap<String, RefreshPolicy>,
    pub memory: BTreeMap<String, MemoryRange>,
    pub register_views: BTreeMap<String, crate::registers::display::Preferences>,
}
impl Default for Ui {
    fn default() -> Self {
        Self {
            animations: Motion::Subtle,
            unicode: true,
            formats: BTreeMap::new(),
            refresh: BTreeMap::new(),
            memory: BTreeMap::new(),
            register_views: BTreeMap::new(),
        }
    }
}
pub(crate) fn validate_register_views(
    views: &BTreeMap<String, crate::registers::display::Preferences>,
) -> Result<(), String> {
    if views.len() > 256
        || views.keys().any(|scope| {
            scope.is_empty() || scope.len() > 4096 || scope.chars().any(char::is_control)
        })
    {
        return Err("Invalid register preference scope".into());
    }
    for view in views.values() {
        view.validate()?;
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryRange {
    pub address: String,
    pub count: u64,
}
impl Default for MemoryRange {
    fn default() -> Self {
        Self {
            address: "$sp".into(),
            count: 256,
        }
    }
}
impl MemoryRange {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !(1..=4096).contains(&self.count)
            || self.address.is_empty()
            || self.address.len() > 256
            || self.address.chars().any(char::is_control)
        {
            return Err("Memory ranges need an address and 1..4096 bytes".into());
        }
        Ok(())
    }
}
/// Hardware mappings (DAP/AP/CTI) belong to the environment, never to the TUI.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryAccess {
    pub id: String,
    pub label: String,
    pub tcl_endpoint: String,
    pub target: String,
    pub while_running: bool,
    pub cores: Vec<String>,
}
pub(crate) fn validate_memory_access(
    accesses: &[MemoryAccess],
    cores: &[Core],
) -> Result<(), String> {
    let mut channels = std::collections::HashSet::new();
    for access in accesses {
        if !crate::devices::valid_id(&access.id)
            || !channels.insert(&access.id)
            || [
                &access.id,
                &access.label,
                &access.target,
                &access.tcl_endpoint,
            ]
            .iter()
            .any(|s| s.chars().any(char::is_control))
            || access.target.is_empty()
            || access.tcl_endpoint.is_empty()
        {
            return Err("memory_access needs unique simple ids, target and tcl_endpoint without control characters".into());
        }
        let mut assigned = std::collections::HashSet::new();
        if access.cores.iter().any(|name| {
            !assigned.insert(name)
                || !(cores.is_empty() && name == "default")
                    && !cores.iter().any(|core| &core.name == name)
        }) {
            return Err(format!(
                "Memory access {} references an unknown or duplicate core",
                access.id
            ));
        }
    }
    Ok(())
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RefreshPolicy {
    /// Empty means the current core's GDB connection (stopped only).
    pub channel: String,
    /// Zero disables polling. Nonzero values are milliseconds, 50..60000.
    pub interval_ms: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tools {
    pub root: PathBuf,
    pub profile: PathBuf,
    pub probe: String,
    pub chip_profile: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gdb {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub unset_env: Vec<String>,
    pub init: Vec<String>,
    /// Empty reads every named register. Targets may restrict automatic reads
    /// when optional register banks are inaccessible during early startup.
    pub registers: Vec<String>,
}
impl Default for Gdb {
    fn default() -> Self {
        Self {
            executable: "gdb".into(),
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            unset_env: vec![],
            init: vec![],
            registers: vec![],
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Target {
    pub mode: String,
    pub endpoint: String,
    pub after_connect: Vec<String>,
}
impl Default for Target {
    fn default() -> Self {
        Self {
            mode: "remote".into(),
            endpoint: String::new(),
            after_connect: vec![],
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Service {
    pub enabled: bool,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub unset_env: Vec<String>,
    pub ready: Vec<String>,
    pub timeout_ms: u64,
}
impl Default for Service {
    fn default() -> Self {
        Self {
            command: PathBuf::new(),
            enabled: true,
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            unset_env: vec![],
            ready: vec![],
            timeout_ms: 15000,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Actions {
    pub restart: Vec<String>,
    pub run: Vec<String>,
    pub download: Vec<String>,
    pub before_disconnect: Vec<String>,
    /// Synchronous remote resume and verification, replacing MI continue on exit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resume_on_exit: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Program {
    pub elf: PathBuf,
    pub source_root: PathBuf,
    pub svd: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Session {
    pub on_exit: String,
    pub timeout_ms: u64,
    #[serde(deserialize_with = "deserialize_log_dir")]
    pub log_dir: Option<PathBuf>,
}
fn deserialize_log_dir<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PathBuf>, D::Error> {
    // An explicit empty path overrides a profile's log directory without
    // turning into the project directory when relative paths are resolved.
    Ok(Option::<PathBuf>::deserialize(deserializer)?.filter(|p| !p.as_os_str().is_empty()))
}
impl Default for Session {
    fn default() -> Self {
        Self {
            on_exit: "detach".into(),
            timeout_ms: 8000,
            log_dir: None,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceMap {
    pub from: String,
    pub to: PathBuf,
}
/// Setup's selected ELF directory always maps to the current Source root.
/// None preserves the behavior of existing projects containing source_map.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceRemap {
    pub enabled: Option<bool>,
    pub from: String,
    pub aliases: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Core {
    pub name: String,
    pub endpoint: String,
    pub after_connect: Vec<String>,
    pub run: Vec<String>,
    pub init: Vec<String>,
    pub startup_order: i32,
    pub watch: Option<Vec<String>>,
    pub breakpoints: Option<Vec<BreakpointSpec>>,
    /// Omitted fields inherit the project register defaults; empty values are explicit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registers: Option<crate::registers::CoreConfig>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveWatchConfig {
    pub tcl_endpoint: String,
    pub bus_target: String,
    pub interval_ms: u64,
    pub elf: PathBuf,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncConfig {
    pub method: String,
    pub open: Vec<String>,
    pub tcl_endpoint: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: PathBuf,
}
/// User shell commands, always executed in program.source_root.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tasks {
    pub build: String,
    pub download: String,
    pub timeout_ms: u64,
}
impl Default for Tasks {
    fn default() -> Self {
        Self {
            build: String::new(),
            download: String::new(),
            timeout_ms: 300_000,
        }
    }
}
pub(crate) fn absolute(base: &Path, value: &Path) -> PathBuf {
    if value.is_absolute() {
        value.to_owned()
    } else {
        base.join(value)
    }
}
pub fn portable_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.strip_prefix("\\\\?\\").unwrap_or(&s).replace('\\', "/")
}
fn read_toml(path: &Path) -> Result<toml::Value, String> {
    read_toml_source(path).map(|(_, value)| value)
}
fn read_toml_source(path: &Path) -> Result<(String, toml::Value), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value = toml::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((text, value))
}
/// A tools profile may provide a chip description, never the project's ELF or
/// source tree. Apply the same rule before merging a selected backend.
pub(crate) fn validate_environment_program(environment: &toml::Value) -> Result<(), String> {
    if let Some(program) = environment.get("program") {
        for key in program
            .as_table()
            .ok_or("Environment [program] must be a TOML table")?
            .keys()
        {
            if key != "svd" {
                return Err(format!("Unsupported environment program field: {key}"));
            }
        }
        if program.get("svd").is_some_and(|value| !value.is_str()) {
            return Err("Environment program.svd must be a string".into());
        }
    }
    Ok(())
}
pub(crate) fn merge(base: &mut toml::Value, overlay: toml::Value) {
    if let (Some(dst), Some(src)) = (base.as_table_mut(), overlay.as_table()) {
        for (key, value) in src {
            if let Some(old) = dst.get_mut(key) {
                merge(old, value.clone());
            } else {
                dst.insert(key.clone(), value.clone());
            }
        }
    } else {
        *base = overlay;
    }
}
fn expand(value: &mut toml::Value, directory: &str) {
    match value {
        toml::Value::String(s) => *s = s.replace("${profile_dir}", directory),
        toml::Value::Array(v) => v.iter_mut().for_each(|v| expand(v, directory)),
        toml::Value::Table(v) => v.iter_mut().for_each(|(_, v)| expand(v, directory)),
        _ => {}
    }
}
fn resolve_launch_paths(value: &mut toml::Value, base: &Path) {
    if let Some(toml::Value::String(path)) = value
        .get_mut("registers")
        .and_then(|section| section.get_mut("catalogue"))
        && !path.is_empty()
    {
        *path = portable_path(&absolute(base, Path::new(path)));
    }
    if let Some(cores) = value.get_mut("cores").and_then(toml::Value::as_array_mut) {
        for core in cores {
            if let Some(toml::Value::String(path)) = core
                .get_mut("registers")
                .and_then(|registers| registers.get_mut("catalogue"))
                && !path.is_empty()
            {
                *path = portable_path(&absolute(base, Path::new(path)));
            }
        }
    }
    for (section, executable) in [("gdb", "executable"), ("service", "command")] {
        if let Some(table) = value.get_mut(section).and_then(toml::Value::as_table_mut) {
            for key in [executable, "cwd"] {
                if let Some(toml::Value::String(s)) = table.get_mut(key) {
                    // Bare names use PATH. Explicit relative paths use their defining file.
                    if key == "cwd" || s.contains('/') || s.contains('\\') {
                        *s = portable_path(&absolute(base, Path::new(s)));
                    }
                }
            }
        }
    }
}
impl Project {
    pub fn registers_for_core(&self, name: &str) -> crate::registers::Config {
        self.cores
            .iter()
            .find(|core| core.name == name)
            .and_then(|core| core.registers.as_ref())
            .map(|overrides| overrides.apply(&self.registers))
            .unwrap_or_else(|| self.registers.clone())
    }
    /// Canonical chip/core item, root fallback, legacy core item/root, then
    /// unscoped item/root. Absence means the built-in manual GDB policy.
    pub fn refresh_policy(
        &self,
        core: &str,
        item: &str,
        root: Option<&str>,
    ) -> Option<&RefreshPolicy> {
        // The common project has no policies; skip building lookup keys.
        if self.ui.refresh.is_empty() {
            return None;
        }
        let mut prefixes = vec![];
        if !self.debug.chip.is_empty() {
            prefixes.push(format!("chip:{}|{core}|", self.debug.chip));
        }
        prefixes.push(format!("{core}|"));
        prefixes.push(String::new());
        for prefix in prefixes {
            if let Some(policy) = self.ui.refresh.get(&format!("{prefix}{item}")) {
                return Some(policy);
            }
            if let Some(root) = root
                && let Some(policy) = self.ui.refresh.get(&format!("{prefix}{root}"))
            {
                return Some(policy);
            }
        }
        None
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::load_with_environment(Some(path), None)
    }
    pub fn load_with_environment(
        path: Option<&Path>,
        profile: Option<&Path>,
    ) -> Result<Self, String> {
        let path = path
            .map(fs::canonicalize)
            .transpose()
            .map_err(|e| e.to_string())?;
        let raw = if let Some(p) = &path {
            read_toml(p)?
        } else {
            toml::Value::Table(toml::Table::new())
        };
        Self::from_document(raw, path, profile)
    }
    /// Resolve an in-memory project without creating a file or starting processes.
    pub fn from_document(
        raw: toml::Value,
        path: Option<PathBuf>,
        profile: Option<&Path>,
    ) -> Result<Self, String> {
        Self::from_document_with_catalogue(raw, path, profile, None)
    }
    pub(crate) fn from_document_with_catalogue(
        mut raw: toml::Value,
        path: Option<PathBuf>,
        profile: Option<&Path>,
        catalogue: Option<&crate::devices::Catalogue>,
    ) -> Result<Self, String> {
        let project_channels = raw.get("memory_access").is_some();
        let base = path
            .as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_owned)
            .unwrap_or(env::current_dir().map_err(|e| e.to_string())?);
        if raw.get("server").is_some() {
            return Err("Legacy [server] configuration: move service/chip settings to tools/debug-env.toml and use [target]. See README migration notes.".into());
        }
        let tools: Tools = raw
            .get("tools")
            .cloned()
            .map(toml::Value::try_into)
            .transpose()
            .map_err(|e| format!("tools: {e}"))?
            .unwrap_or_default();
        let selected = if let Some(p) = profile {
            Some(crate::bundled_tools::resolve_profile(
                p,
                &env::current_dir().map_err(|e| e.to_string())?,
            )?)
        } else if !tools.profile.as_os_str().is_empty() {
            Some(crate::bundled_tools::resolve_profile(
                &tools.profile,
                &base,
            )?)
        } else if !tools.root.as_os_str().is_empty() {
            Some(absolute(&base, &tools.root).join("debug-env.toml"))
        } else {
            None
        };
        let mut environment = toml::Value::Table(toml::Table::new());
        let mut selected_path = None;
        if let Some(p) = selected {
            inputs::observe(&p);
            let p =
                fs::canonicalize(&p).map_err(|e| format!("Environment {}: {e}", p.display()))?;
            environment = read_toml(&p)?;
            for key in environment
                .as_table()
                .ok_or("Environment must be a TOML table")?
                .keys()
            {
                if !matches!(
                    key.as_str(),
                    "gdb"
                        | "program"
                        | "target"
                        | "service"
                        | "actions"
                        | "session"
                        | "sync"
                        | "memory_access"
                        | "registers"
                        | "writes"
                        | "multicore"
                        | "backend"
                        | "backends"
                        | "core_targets"
                        | "chip_profiles"
                        | "probe"
                ) {
                    return Err(format!("Unsupported environment section: {key}"));
                }
            }
            validate_environment_program(&environment)?;
            selected_path = Some(p);
        }
        crate::bundled_tools::apply_selection(
            &mut environment,
            &tools,
            &raw,
            &base,
            selected_path.as_deref(),
        )?;
        let root_registers = environment.get("registers").cloned();
        let plan = crate::devices::resolve_with_profile(
            &mut environment,
            &mut raw,
            catalogue,
            selected_path.as_deref(),
        )?;
        let mut register_sources = register_sources::Sources::default();
        let layers = plan
            .as_ref()
            .map(|plan| plan.register_layers.clone())
            .unwrap_or_else(|| {
                root_registers
                    .into_iter()
                    .map(|values| register_sources::Layer {
                        section: "registers".into(),
                        values,
                    })
                    .collect()
            });
        for layer in &layers {
            let chip_default = layer.section.starts_with("chip association:")
                || layer.section.starts_with("chip default:");
            let source = if chip_default || layer.section.starts_with("chip profile:") {
                layer.section.clone()
            } else {
                format!(
                    "profile:{} [{}]",
                    selected_path
                        .as_deref()
                        .map(portable_path)
                        .unwrap_or_else(|| "inline".into()),
                    layer.section
                )
            };
            let mut declaration = toml::Value::Table(toml::Table::from_iter([(
                "registers".into(),
                layer.values.clone(),
            )]));
            if let Some(profile) = &selected_path {
                let directory = profile.parent().unwrap();
                expand(&mut declaration, &portable_path(directory));
                resolve_launch_paths(&mut declaration, directory);
            }
            register_sources.overlay(&declaration["registers"], source);
        }
        if let Some(p) = &selected_path {
            let directory = p.parent().unwrap();
            expand(&mut environment, &portable_path(directory));
            resolve_launch_paths(&mut environment, directory);
            if let Some(toml::Value::String(svd)) = environment
                .get_mut("program")
                .and_then(|section| section.get_mut("svd"))
                && !svd.is_empty()
            {
                *svd = portable_path(&crate::bundled_tools::resolve_svd(
                    Path::new(svd),
                    directory,
                )?);
            }
        }
        resolve_launch_paths(&mut raw, &base);
        if let Some(mut values) = raw.get("registers").cloned() {
            // A chip default is inserted into raw by devices::resolve, but its
            // declaration is not a project override.
            if layers
                .iter()
                .any(|layer| layer.section.starts_with("chip association:"))
            {
                values.as_table_mut().unwrap().remove("cpu");
            }
            if layers
                .iter()
                .any(|layer| layer.section.starts_with("chip default:"))
            {
                values.as_table_mut().unwrap().remove("cpu");
                values.as_table_mut().unwrap().remove("catalogue");
            }
            register_sources.overlay(
                &values,
                format!(
                    "project:{} [registers]",
                    path.as_deref()
                        .map(portable_path)
                        .unwrap_or_else(|| "inline".into())
                ),
            );
        }
        merge(&mut environment, raw);
        let mut p: Self = environment
            .try_into()
            .map_err(|e| format!("Project: {e}"))?;
        if p.version > 3 {
            return Err(format!("Unsupported project format {}", p.version));
        }
        if !p.debug.chip.is_empty() && p.version < 3 {
            return Err("Chip/core selection requires project version = 3".into());
        }
        let chip_memory_source = plan
            .as_ref()
            .and_then(|plan| plan.memory_access_source.clone());
        p.chip_profile_path = plan
            .as_ref()
            .and_then(|plan| plan.chip_profile_path.clone());
        if let Some(plan) = plan {
            plan.apply(&mut p)?;
        }
        register_sources.capture_cores(
            &p,
            format!(
                "project:{}",
                path.as_deref()
                    .map(portable_path)
                    .unwrap_or_else(|| "inline".into())
            ),
        );
        p.register_sources = register_sources;
        p.memory_access_source = if project_channels {
            format!(
                "project:{}",
                path.as_deref()
                    .map(portable_path)
                    .unwrap_or_else(|| "inline".into())
            )
        } else if let Some(source) = chip_memory_source {
            source
        } else if let Some(profile) = &selected_path {
            format!("profile:{}", portable_path(profile))
        } else {
            "configuration".into()
        };
        if let Some(profile) = selected_path {
            p.tools.root = profile.parent().unwrap().to_owned();
            p.tools.profile = profile;
        }
        if !p.program.elf.as_os_str().is_empty() {
            p.program.elf = absolute(&base, &p.program.elf);
        }
        p.program.source_root = absolute(&base, &p.program.source_root);
        crate::images::absolute_paths(&mut p.images, &base, &p.program.source_root);
        if !p.program.svd.as_os_str().is_empty() {
            p.program.svd = crate::bundled_tools::resolve_svd(&p.program.svd, &base)?;
        }
        if let Some(live) = &mut p.live_watch {
            live.elf = absolute(&base, &live.elf);
        }
        for map in &mut p.source_map {
            map.to = absolute(&base, &map.to);
        }
        if let Some(b) = &mut p.build {
            b.cwd = absolute(&base, &b.cwd);
        }
        if let Some(d) = &mut p.session.log_dir {
            *d = absolute(&base, d);
        }
        p.path = path;
        p.validate()?;
        Ok(p)
    }
    pub fn validate(&self) -> Result<(), String> {
        crate::images::validate(self)?;
        self.registers.validate()?;
        self.writes.validate(&self.memory_access, &self.cores)?;
        if std::iter::once(&self.source_remap.from)
            .chain(&self.source_remap.aliases)
            .chain(self.source_map.iter().map(|map| &map.from))
            .any(|s| s.chars().any(char::is_control))
        {
            return Err("Source mapping prefixes must not contain control characters".into());
        }
        if !matches!(
            self.target.mode.as_str(),
            "remote" | "extended-remote" | "local"
        ) {
            return Err("target.mode must be remote, extended-remote or local".into());
        }
        if !matches!(
            self.session.on_exit.as_str(),
            "detach" | "resume" | "disconnect"
        ) {
            return Err("session.on_exit must be detach, resume or disconnect".into());
        }
        if self.session.timeout_ms == 0 {
            return Err("Session timeout must be positive".into());
        }
        if self.tasks.timeout_ms == 0 {
            return Err("Tasks timeout must be positive".into());
        }
        if [&self.tasks.build, &self.tasks.download]
            .iter()
            .any(|s| s.contains(['\0', '\r', '\n']))
        {
            return Err("Build / download commands must be single-line shell commands".into());
        }
        if self.gdb.executable.as_os_str().is_empty() {
            return Err("gdb.executable must not be empty".into());
        }
        if self.target.endpoint.chars().any(char::is_control) {
            return Err("Invalid target endpoint".into());
        }
        if let Some(s) = &self.service
            && s.enabled
        {
            if s.command.as_os_str().is_empty() || s.timeout_ms == 0 {
                return Err("service.command and positive timeout_ms are required".into());
            }
            if s.ready.iter().any(|s| s.is_empty()) {
                return Err("Service readiness markers must not be empty".into());
            }
        }
        for commands in [
            &self.gdb.init,
            &self.target.after_connect,
            &self.actions.restart,
            &self.actions.run,
            &self.actions.download,
            &self.actions.before_disconnect,
            &self.actions.resume_on_exit,
            &self.multicore.restart,
        ] {
            if commands
                .iter()
                .any(|s| s.trim().is_empty() || s.contains(['\n', '\r']))
            {
                return Err("Environment actions must be nonempty single-line GDB commands".into());
            }
        }
        if !self.multicore.restart.is_empty()
            && !self
                .cores
                .iter()
                .any(|c| c.name == self.multicore.restart_core)
        {
            return Err("multicore.restart requires restart_core naming a configured core".into());
        }
        let mut names = std::collections::HashSet::new();
        let mut endpoints = std::collections::HashSet::new();
        for core in &self.cores {
            self.registers_for_core(&core.name)
                .validate()
                .map_err(|error| format!("Core {} registers: {error}", core.name))?;
            if core.name.trim().is_empty() || core.name.chars().any(char::is_control) {
                return Err("Each core requires a nonempty name without control characters".into());
            }
            if !names.insert(&core.name) {
                return Err(format!("Duplicate core name: {}", core.name));
            }
            if core.endpoint.trim().is_empty() || core.endpoint.chars().any(char::is_control) {
                return Err(format!("Core {} requires an endpoint", core.name));
            }
            if self.target.mode != "local" && !endpoints.insert(&core.endpoint) {
                return Err(format!("Duplicate core endpoint: {}", core.endpoint));
            }
            for commands in [&core.after_connect, &core.run, &core.init] {
                if commands
                    .iter()
                    .any(|s| s.trim().is_empty() || s.contains(['\n', '\r']))
                {
                    return Err(format!(
                        "Core {} commands must be nonempty single-line GDB commands",
                        core.name
                    ));
                }
            }
        }
        validate_memory_access(&self.memory_access, &self.cores)?;
        validate_register_views(&self.ui.register_views)?;
        for range in self.ui.memory.values() {
            range.validate()?;
        }
        for policy in self.ui.refresh.values() {
            if policy.interval_ms != 0 && !(50..=60000).contains(&policy.interval_ms) {
                return Err("Refresh interval must be 0 (off) or 50..60000 ms".into());
            }
        }
        if let Some(lw) = &self.live_watch {
            if lw.tcl_endpoint.is_empty()
                || lw.bus_target.is_empty()
                || lw.elf.as_os_str().is_empty()
            {
                return Err("live_watch requires tcl_endpoint, bus_target, and elf".into());
            }
            if lw.interval_ms == 0 {
                return Err("live_watch.interval_ms must be positive".into());
            }
            if lw.bus_target.chars().any(char::is_control) {
                return Err("live_watch.bus_target must not contain control characters".into());
            }
        }
        if let Some(sync) = &self.sync {
            if !sync.open.is_empty() && self.cores.is_empty() {
                return Err("sync.open requires an explicit [[cores]] configuration".into());
            }
            if !matches!(sync.method.as_str(), "" | "tcl" | "cti") {
                return Err("sync.method must be tcl or cti (configured TCL commands)".into());
            }
            if !sync.open.is_empty() && sync.tcl_endpoint.is_empty() && self.live_watch.is_none() {
                return Err(
                    "sync.open requires sync.tcl_endpoint or live_watch.tcl_endpoint".into(),
                );
            }
            if sync
                .open
                .iter()
                .any(|s| s.trim().is_empty() || s.contains(['\n', '\r', '\x1a']))
            {
                return Err("sync.open commands must be nonempty single-line strings".into());
            }
        }
        Ok(())
    }
    pub fn prepare(&mut self) -> Result<(), String> {
        self.validate()?;
        for image in &mut self.images {
            image.elf = fs::canonicalize(&image.elf)
                .map_err(|e| format!("Image {} ({}): {e}", image.id, image.elf.display()))?;
        }
        if self.target.mode != "local" && self.target.endpoint.is_empty() && self.cores.is_empty() {
            return Err(
                "Set --connect HOST:PORT or target.endpoint; use --local for a local inferior"
                    .into(),
            );
        }
        if !self.program.elf.as_os_str().is_empty() {
            self.program.elf = fs::canonicalize(&self.program.elf)
                .map_err(|e| format!("Program {}: {e}", self.program.elf.display()))?;
            if !self.program.elf.is_file() {
                return Err("Program must be a file".into());
            }
            if self.program.source_root.as_os_str().is_empty() {
                self.program.source_root = self.program.elf.parent().unwrap().to_owned();
            }
        }
        Ok(())
    }
    pub fn has_build(&self) -> bool {
        !self.tasks.build.trim().is_empty() || self.build.is_some()
    }
    /// A configured build can create the ELF before a debugger is connected.
    pub fn prepare_workspace(&mut self) -> Result<bool, String> {
        if self.has_build()
            && !self.program.elf.as_os_str().is_empty()
            && !self.program.elf.is_file()
        {
            self.validate()?;
            return Ok(false);
        }
        self.prepare()?;
        Ok(true)
    }
    pub fn has_download(&self) -> bool {
        !self.tasks.download.trim().is_empty() || !self.actions.download.is_empty()
    }
    pub fn source_mapping_enabled(&self) -> bool {
        self.source_remap.enabled.unwrap_or(
            !self.source_remap.from.is_empty()
                || !self.source_map.is_empty()
                || self.images.iter().any(|i| !i.source_map.is_empty()),
        )
    }
    pub fn effective_source_maps(&self) -> Vec<SourceMap> {
        if !self.source_mapping_enabled() {
            return vec![];
        }
        let from = crate::source::normalized(&self.source_remap.from);
        let mut maps = self
            .source_map
            .iter()
            .filter(|m| {
                from.is_empty()
                    || crate::source::normalized(&m.from).trim_end_matches('/')
                        != from.trim_end_matches('/')
            })
            .cloned()
            .collect::<Vec<_>>();
        if !from.is_empty() {
            maps.extend(
                std::iter::once(&self.source_remap.from)
                    .chain(&self.source_remap.aliases)
                    .map(|from| SourceMap {
                        from: from.clone(),
                        to: self.program.source_root.clone(),
                    }),
            );
        }
        maps
    }
    pub fn source_path(&self, file: &str) -> Option<PathBuf> {
        if crate::images::scoped_expression(file)
            .ok()
            .is_some_and(|(id, _)| id.is_some())
        {
            return self.image_source_path(file, None);
        }
        let normalized = crate::source::normalized(file);
        for map in self.effective_source_maps() {
            let from = crate::source::normalized(&map.from);
            if !from.is_empty()
                && let Some(tail) = crate::source::suffix(&normalized, &from)
            {
                let result = map.to.join(tail);
                if result.is_file() {
                    return Some(result);
                }
            }
        }
        [
            PathBuf::from(&normalized),
            self.program.source_root.join(&normalized),
            self.program
                .elf
                .parent()
                .unwrap_or(Path::new("."))
                .join(&normalized),
        ]
        .into_iter()
        .find(|p| p.is_file())
    }
    pub fn image_source_path(&self, file: &str, image: Option<&str>) -> Option<PathBuf> {
        let (explicit, file) = crate::images::scoped_expression(file).ok()?;
        let id = explicit.or(image);
        if let Some(id) = id {
            if id == "main" && !self.images.iter().any(|i| i.id == id) {
                return self.source_path(file);
            }
            let mut definition = self.images.iter().find(|i| i.id == id)?.clone();
            if !self.source_mapping_enabled() {
                definition.source_map.clear();
            }
            let matched = definition.source_map.iter().any(|m| {
                crate::source::suffix(
                    &crate::source::normalized(file),
                    &crate::source::normalized(&m.from),
                )
                .is_some()
            });
            let own = crate::images::source_path(&definition, file);
            if matched || own.is_some() {
                return own;
            }
            let maps = self.effective_source_maps();
            if !maps.iter().any(|m| {
                crate::source::suffix(
                    &crate::source::normalized(file),
                    &crate::source::normalized(&m.from),
                )
                .is_some()
            }) {
                return None;
            }
            return crate::images::source_path(
                &crate::images::Image {
                    source_map: maps,
                    ..Default::default()
                },
                file,
            );
        }
        self.source_path(file)
    }
    pub fn save_preferences(
        &self,
        watch: Vec<String>,
        breakpoints: Vec<BreakpointSpec>,
    ) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut trace = PreferenceTrace::begin(PreferenceKind::Watch);
        let _guard = preference_guard(path)?;
        trace.mark("pref_locked");
        let (original, mut raw) = read_toml_source(path)?;
        let root = raw.as_table_mut().ok_or("Project must be a TOML table")?;
        let table = if let Some(name) = &self.preference_core
            && !self.debug.chip.is_empty()
        {
            let mut table = root;
            for key in ["core_preferences", &self.debug.chip, name] {
                table = table
                    .entry(key)
                    .or_insert_with(|| toml::Value::Table(Default::default()))
                    .as_table_mut()
                    .ok_or("Invalid chip/core preferences table")?;
            }
            table
        } else if let Some(name) = &self.preference_core {
            if !root.contains_key("cores") {
                root.insert(
                    "cores".into(),
                    toml::Value::try_from(&self.cores).map_err(|e| e.to_string())?,
                );
            }
            root.get_mut("cores")
                .and_then(toml::Value::as_array_mut)
                .and_then(|cores| {
                    cores
                        .iter_mut()
                        .find(|c| c.get("name").and_then(toml::Value::as_str) == Some(name))
                })
                .and_then(toml::Value::as_table_mut)
                .ok_or_else(|| format!("Core {name} changed on disk; preferences were not saved"))?
        } else {
            root
        };
        table.insert(
            "watch".into(),
            toml::Value::Array(watch.into_iter().map(toml::Value::String).collect()),
        );
        table.insert(
            "breakpoints".into(),
            toml::Value::try_from(breakpoints).map_err(|e| e.to_string())?,
        );
        publish_preferences(path, &raw, &original, &mut trace)
    }
    /// Serialized by the session worker; merge with the latest project, never a tools profile.
    pub fn save_ui(&self, ui: &Ui) -> Result<bool, String> {
        let Some(path) = &self.path else {
            return Ok(false);
        };
        let mut trace = PreferenceTrace::begin(PreferenceKind::Ui);
        let _guard = preference_guard(path)?;
        trace.mark("pref_locked");
        let (original, mut raw) = read_toml_source(path)?;
        let register_views = raw
            .get("ui")
            .and_then(|ui| ui.get("register_views"))
            .cloned();
        let mut ui_value = toml::Value::try_from(ui).map_err(|e| e.to_string())?;
        if let Some(register_views) = register_views {
            let views: BTreeMap<String, crate::registers::display::Preferences> = register_views
                .clone()
                .try_into()
                .map_err(|e| e.to_string())?;
            validate_register_views(&views)?;
            ui_value
                .as_table_mut()
                .unwrap()
                .insert("register_views".into(), register_views);
        }
        raw.as_table_mut()
            .ok_or("Project must be a TOML table")?
            .insert("ui".into(), ui_value);
        publish_preferences(path, &raw, &original, &mut trace)?;
        Ok(true)
    }
    /// Merge just one catalogue/chip/core view under the same preferences lock.
    pub fn save_register_view(
        &self,
        scope: &str,
        preferences: &crate::registers::display::Preferences,
    ) -> Result<bool, String> {
        validate_register_views(&BTreeMap::from([(scope.to_owned(), preferences.clone())]))?;
        let Some(path) = &self.path else {
            return Ok(false);
        };
        let mut trace = PreferenceTrace::begin(PreferenceKind::Register);
        let _guard = preference_guard(path)?;
        trace.mark("pref_locked");
        let (original, mut raw) = read_toml_source(path)?;
        let table = raw
            .as_table_mut()
            .ok_or("Project must be a TOML table")?
            .entry("ui")
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table_mut()
            .ok_or("UI must be a TOML table")?
            .entry("register_views")
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table_mut()
            .ok_or("Register views must be a TOML table")?;
        if table.len() >= 256 && !table.contains_key(scope) {
            return Err("Too many register preference scopes".into());
        }
        let value = toml::Value::try_from(preferences).map_err(|e| e.to_string())?;
        if table.get(scope) == Some(&value) {
            // Already persisted, including a save whose acknowledgement raced quit.
            trace.unchanged();
            return Ok(true);
        }
        table.insert(scope.into(), value);
        publish_preferences(path, &raw, &original, &mut trace)?;
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::search_timing::preference_events;
    fn artifact_root() -> PathBuf {
        env::var_os("DEBUGTUI_TEST_ARTIFACT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("artifacts"))
    }
    #[cfg(windows)]
    #[test]
    fn preference_trace_distinguishes_saved_unchanged_and_failed_register_views() {
        let dir = artifact_root().join(format!("preference-trace-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.toml");
        fs::write(&path, "version=1\n[target]\nmode='local'\n").unwrap();
        let project = Project::load(&path).unwrap();
        let save = || project.save_register_view("core-0", &Default::default());
        let rows = preference_events(|| {
            assert!(save().unwrap());
            assert!(save().unwrap());
            fs::write(&path, "invalid = [").unwrap();
            assert!(save().is_err());
        });
        assert_eq!(
            rows,
            [
                ("pref_begin", 1),
                ("pref_locked", 0),
                ("pref_sync", 0),
                ("pref_replace", 0),
                ("pref_saved", 0),
                ("pref_begin", 1),
                ("pref_locked", 0),
                ("pref_unchanged", 0),
                ("pref_begin", 1),
                ("pref_locked", 0),
                ("pref_failed", 0),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn preference_replace_retries_a_blocked_rename_but_preserves_external_edits() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = artifact_root().join(format!("preference-rename-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.toml");
        let temp = dir.join("next.tmp");
        let original = "version = 1\n";
        let edited = "version = 2\n";
        let updated = "version = 3\n";
        fs::write(&path, original).unwrap();
        fs::write(&temp, updated).unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        let rows = preference_events(|| {
            let mut trace = PreferenceTrace::begin(PreferenceKind::Ui);
            let blocked = replace_preferences(&temp, &path, &trace).unwrap_err();
            drop(reader);
            retry_preference_replace(&temp, &path, original, blocked, &mut trace).unwrap();
            trace.saved();
        });
        assert_eq!(rows[0..2], [("pref_begin", 2), ("pref_replace", 0)]);
        assert!(matches!(rows[2], ("pref_replace_error", 5 | 32 | 33)));
        assert_eq!(
            rows[3..],
            [
                ("pref_retry_wait", 2),
                ("pref_retry_wake", 1),
                ("pref_replace", 1),
                ("pref_saved", 1),
            ]
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);

        fs::write(&path, edited).unwrap();
        fs::write(&temp, updated).unwrap();
        for code in [5, 32, 33] {
            let blocked = std::io::Error::from_raw_os_error(code);
            let mut trace = PreferenceTrace::begin(PreferenceKind::Ui);
            let err =
                retry_preference_replace(&temp, &path, original, blocked, &mut trace).unwrap_err();
            assert!(err.to_string().contains("Project changed"));
            assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        }
        let missing = std::io::Error::from_raw_os_error(2);
        let mut trace = PreferenceTrace::begin(PreferenceKind::Ui);
        let err = retry_preference_replace(&temp, &path, edited, missing, &mut trace).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(2));
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        fs::remove_file(&temp).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn preference_replace_persistent_lock_preserves_project_and_cleans_temporary() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = artifact_root().join(format!("preference-busy-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.toml");
        let original = "version = 1\n";
        fs::write(&path, original).unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        let update = toml::from_str("version = 2").unwrap();
        let rows = preference_events(|| {
            let mut trace = PreferenceTrace::begin(PreferenceKind::Watch);
            assert!(publish_preferences(&path, &update, original, &mut trace).is_err());
        });
        assert_eq!(rows.first(), Some(&("pref_begin", 3)));
        assert_eq!(rows.last(), Some(&("pref_failed", 5)));
        assert_eq!(
            rows.iter()
                .filter_map(|&(event, ms)| (event == "pref_retry_wait").then_some(ms))
                .collect::<Vec<_>>(),
            [2, 4, 8, 16, 20]
        );
        assert_eq!(
            rows.iter().filter(|r| r.0 == "pref_replace_error").count(),
            6
        );
        drop(reader);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }
    #[test]
    fn scoped_register_preferences_merge_concurrent_clients_and_preserve_root_ui() {
        let base = artifact_root().join(format!("register-preferences-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let path = base.join("project.toml");
        fs::write(&path, "version=1\n[target]\nmode='local'\n[ui]\nanimations='full'\n[ui.formats]\n'watch:counter'='binary'\n").unwrap();
        let project = Project::load(&path).unwrap();
        let scope0 = "[\"THA6\",\"core0\",\"cortex-r52\"]";
        let scope1 = "[\"THA6\",\"core1\",\"cortex-r52\"]";
        let mut view0 = crate::registers::display::Preferences {
            filter: 3,
            ..Default::default()
        };
        view0.formats.insert(
            "[\"d0\",null]".into(),
            crate::registers::display::Format::Float { bits: 64 },
        );
        let view1 = crate::registers::display::Preferences {
            filter: 2,
            all_definitions: true,
            ..Default::default()
        };
        std::thread::scope(|threads| {
            let first = threads.spawn(|| project.save_register_view(scope0, &view0).unwrap());
            let second = threads.spawn(|| project.save_register_view(scope1, &view1).unwrap());
            assert!(first.join().unwrap() && second.join().unwrap());
        });
        let loaded = Project::load(&path).unwrap();
        assert_eq!(loaded.ui.register_views[scope0], view0);
        assert_eq!(loaded.ui.register_views[scope1], view1);
        assert_eq!(loaded.ui.animations, Motion::Full);
        assert_eq!(loaded.ui.formats["watch:counter"], Radix::Binary);
        // This client predates both scoped updates; saving general settings must
        // not replace the newer scope records with its stale/empty map.
        let mut stale_ui = project.ui.clone();
        stale_ui.unicode = false;
        assert!(project.save_ui(&stale_ui).unwrap());
        let loaded = Project::load(&path).unwrap();
        assert_eq!(loaded.ui.register_views[scope0], view0);
        assert_eq!(loaded.ui.register_views[scope1], view1);
        assert!(!loaded.ui.unicode);
        let before = fs::read(&path).unwrap();
        assert!(project.save_register_view("", &view0).is_err());
        view0.filter = 255;
        assert!(project.save_register_view(scope0, &view0).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    #[test]
    fn generic_modes() {
        let mut p = Project::default();
        for mode in ["remote", "extended-remote", "local"] {
            p.target.mode = mode.into();
            for policy in ["detach", "resume", "disconnect"] {
                p.session.on_exit = policy.into();
                assert!(p.validate().is_ok());
            }
        }
        p.target.mode = "unknown".into();
        assert!(p.validate().is_err());
    }
    #[test]
    fn maps_windows_paths() {
        assert_eq!(
            portable_path(Path::new(r"\\?\G:\a b\工程.elf")),
            "G:/a b/工程.elf"
        );
    }
    #[test]
    fn setup_source_mapping_overrides_the_same_legacy_prefix_with_a_trailing_separator() {
        let mut project = Project::default();
        project.program.source_root = "local".into();
        project.source_map.push(SourceMap {
            from: r"C:\ci\app\".into(),
            to: "old".into(),
        });
        project.source_remap.from = "C:/ci/app".into();
        let maps = project.effective_source_maps();
        assert_eq!(maps.len(), 1);
        assert_eq!(maps[0].to, PathBuf::from("local"));
        project.source_remap.enabled = Some(false);
        assert!(project.effective_source_maps().is_empty());
        assert_eq!(project.source_map.len(), 1);
    }
    #[test]
    fn standalone_needs_no_tools_or_symbols() {
        let mut p = Project::default();
        p.target.mode = "local".into();
        assert!(p.prepare().is_ok());
        assert!(p.service.is_none());
        assert!(p.actions.restart.is_empty());
    }
    #[test]
    fn environment_overlay_preserves_paths_and_preferences() {
        let base = env::temp_dir().join(format!("debugtui-env-{}", std::process::id()));
        fs::create_dir_all(base.join("tools")).unwrap();
        fs::write(base.join("tools/debug-env.toml"),"[gdb]\nexecutable='./custom-gdb'\nargs=['--data-directory=${profile_dir}/data']\n[target]\nmode='extended-remote'\nendpoint='localhost:3333'\n[actions]\nrestart=['monitor custom-reset']\n").unwrap();
        let path = base.join("project.toml");
        fs::write(&path,"version=2\n[tools]\nroot='tools'\n[target]\nendpoint='localhost:4444'\n[program]\nelf='../app.elf'\n").unwrap();
        let p = Project::load(&path).unwrap();
        assert_eq!(p.target.endpoint, "localhost:4444");
        assert_eq!(p.target.mode, "extended-remote");
        assert!(p.gdb.executable.ends_with("tools/custom-gdb"));
        assert!(!p.gdb.args[0].contains("${profile_dir}"));
        p.save_preferences(vec!["counter".into()], vec!["main".into()])
            .unwrap();
        let saved = read_toml(&path).unwrap();
        assert!(saved.get("gdb").is_none());
        assert_eq!(saved["tools"]["root"].as_str(), Some("tools"));
        assert_eq!(saved["program"]["elf"].as_str(), Some("../app.elf"));
        let profile_before = fs::read(base.join("tools/debug-env.toml")).unwrap();
        let mut ui = Ui {
            animations: Motion::Full,
            unicode: false,
            ..Default::default()
        };
        ui.formats.insert("watch:counter".into(), Radix::Binary);
        ui.memory.insert(
            "chip:fixture|core1|memory:range".into(),
            MemoryRange {
                address: "0x20000000".into(),
                count: 128,
            },
        );
        ui.refresh.insert(
            "single|watch:counter".into(),
            RefreshPolicy {
                channel: "bus".into(),
                interval_ms: 100,
            },
        );
        let mut open_setup = crate::launch::Document::open(&path).unwrap();
        open_setup.set("target", "endpoint", "localhost:5555".into());
        assert!(p.save_ui(&ui).unwrap());
        open_setup.save().unwrap();
        p.save_preferences(vec!["counter".into()], vec!["main".into()])
            .unwrap();
        let reloaded = Project::load(&path).unwrap();
        assert_eq!(reloaded.ui.animations, Motion::Full);
        assert_eq!(reloaded.target.endpoint, "localhost:5555");
        assert!(!reloaded.ui.unicode);
        assert_eq!(
            reloaded.ui.formats.get("watch:counter"),
            Some(&Radix::Binary)
        );
        assert_eq!(reloaded.watch, vec!["counter"]);
        assert_eq!(reloaded.ui.refresh["single|watch:counter"].interval_ms, 100);
        assert_eq!(reloaded.ui.memory, ui.memory);
        assert_eq!(
            profile_before,
            fs::read(base.join("tools/debug-env.toml")).unwrap()
        );
        fs::remove_file(path).unwrap();
        fs::remove_file(base.join("tools/debug-env.toml")).unwrap();
        fs::remove_dir(base.join("tools")).unwrap();
        fs::remove_dir(base).unwrap();
    }
    #[test]
    fn single_core_backward_compatible() {
        let mut p = Project::default();
        p.target.mode = "extended-remote".into();
        p.target.endpoint = "localhost:3333".into();
        assert!(p.validate().is_ok());
        assert!(p.cores.is_empty());
        assert!(p.live_watch.is_none());
        assert!(p.sync.is_none());
    }
    #[test]
    fn register_configuration_paths_cover_tools_root_explicit_environment_and_project_overrides() {
        let base = artifact_root().join(format!(
            "register config paths {} {:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(base.join("tools 目录")).unwrap();
        fs::create_dir(base.join("project 目录")).unwrap();
        let local = base.join("project 目录/customer.toml");
        let inherited = base.join("tools 目录/profile.toml");
        fs::write(
            &local,
            include_str!("../profiles/registers/cortex-r52.toml"),
        )
        .unwrap();
        fs::write(
            &inherited,
            include_str!("../profiles/registers/cortex-m4.toml"),
        )
        .unwrap();
        let default_profile = base.join("tools 目录/debug-env.toml");
        let explicit_profile = base.join("tools 目录/explicit.toml");
        fs::write(&default_profile,"[registers]\ncatalogue='profile.toml'\n[registers.components.bus]\nbase=536870912\nchannel='ap0'\nlittle_endian=true\n").unwrap();
        fs::write(
            &explicit_profile,
            "[registers]\ncatalogue='${profile_dir}/../project 目录/customer.toml'\n",
        )
        .unwrap();
        let path = base.join("debug.toml");
        fs::write(&path,"version=2\n[tools]\nroot='tools 目录'\n[registers.components.bus]\nchannel='project-ap'\n").unwrap();
        let p = Project::load(&path).unwrap();
        assert_eq!(p.registers.load().unwrap().unwrap().0.cpu, "cortex-m4");
        assert_eq!(
            fs::canonicalize(&p.registers.catalogue).unwrap(),
            fs::canonicalize(&inherited).unwrap()
        );
        assert_eq!(p.registers.components["bus"].base, 536870912);
        assert_eq!(p.registers.components["bus"].channel, "project-ap");
        assert!(p.registers.components["bus"].little_endian);
        fs::write(
            &path,
            "version=2\n[tools]\nprofile='missing-profile.toml'\n",
        )
        .unwrap();
        let explicit =
            Project::load_with_environment(Some(&path), Some(&explicit_profile)).unwrap();
        assert_eq!(
            explicit.registers.load().unwrap().unwrap().0.cpu,
            "cortex-r52"
        );
        assert_eq!(
            fs::canonicalize(&explicit.registers.catalogue).unwrap(),
            fs::canonicalize(&local).unwrap()
        );
        fs::write(&path,"version=2\n[tools]\nprofile='tools 目录/debug-env.toml'\n[registers]\ncatalogue='project 目录/customer.toml'\n").unwrap();
        let project = Project::load(&path).unwrap();
        assert_eq!(
            fs::canonicalize(project.registers.catalogue).unwrap(),
            fs::canonicalize(&local).unwrap()
        );
        assert_eq!(
            fs::read_to_string(&default_profile).unwrap(),
            "[registers]\ncatalogue='profile.toml'\n[registers.components.bus]\nbase=536870912\nchannel='ap0'\nlittle_endian=true\n"
        );
    }
    #[test]
    fn register_catalogue_paths_follow_the_declaring_profile_or_project() {
        let base = env::temp_dir().join(format!("debugtui-register-paths-{}", std::process::id()));
        fs::create_dir_all(base.join("tools/registers")).unwrap();
        fs::write(
            base.join("tools/registers/profile.toml"),
            include_str!("../profiles/registers/cortex-m4.toml"),
        )
        .unwrap();
        fs::write(
            base.join("local-registers.toml"),
            include_str!("../profiles/registers/cortex-r52.toml"),
        )
        .unwrap();
        let profile = base.join("tools/debug-env.toml");
        fs::write(
            &profile,
            "[registers]\ncpu='cortex-m4'\ncatalogue='registers/profile.toml'\n",
        )
        .unwrap();
        let profile_before = fs::read(&profile).unwrap();
        let path = base.join("debug.toml");
        fs::write(&path, "version=2\n[tools]\nprofile='tools/debug-env.toml'\n[registers]\ncatalogue='local-registers.toml'\n").unwrap();
        let project = Project::load(&path).unwrap();
        assert_eq!(
            project.registers.catalogue,
            base.join("local-registers.toml")
        );
        assert_eq!(
            project.registers.load().unwrap().unwrap().0.cpu,
            "cortex-r52"
        );
        project
            .save_preferences(vec!["counter".into()], vec![])
            .unwrap();
        assert_eq!(fs::read(&profile).unwrap(), profile_before);
        fs::write(
            &path,
            "version=2\n[tools]\nprofile='tools/debug-env.toml'\n",
        )
        .unwrap();
        let inherited = Project::load(&path).unwrap();
        assert_eq!(
            inherited.registers.catalogue,
            base.join("tools/registers/profile.toml")
        );
        fs::write(&path, "[registers]\nunknown_setting=true\n").unwrap();
        assert!(Project::load(&path).is_err());
        for file in [
            &path,
            &profile,
            &base.join("local-registers.toml"),
            &base.join("tools/registers/profile.toml"),
        ] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(base.join("tools/registers")).unwrap();
        fs::remove_dir(base.join("tools")).unwrap();
        fs::remove_dir(base).unwrap();
    }
    #[test]
    fn environment_svd_paths_allow_project_overrides_and_explicit_clear() {
        let base = artifact_root().join(format!("svd-paths-{}", std::process::id()));
        fs::create_dir_all(base.join("tools/chip")).unwrap();
        fs::create_dir_all(base.join("project/chip")).unwrap();
        let profile = base.join("tools/debug-env.toml");
        let path = base.join("project/debug.toml");
        let project = "version=2\n[tools]\nprofile='../tools/debug-env.toml'\n";
        fs::write(&path, project).unwrap();
        for svd in ["./chip/test.svd", "${profile_dir}/chip/test.svd"] {
            fs::write(&profile, format!("[program]\nsvd='{svd}'\n")).unwrap();
            let inherited = Project::load(&path).unwrap();
            assert_eq!(
                fs::canonicalize(inherited.program.svd.parent().unwrap()).unwrap(),
                fs::canonicalize(base.join("tools/chip")).unwrap()
            );
            assert!(inherited.program.svd.ends_with("chip/test.svd"));
            let explicit = Project::load_with_environment(None, Some(&profile)).unwrap();
            assert_eq!(explicit.program.svd, inherited.program.svd);
        }
        fs::write(&path, format!("{project}[program]\nsvd='chip/local.svd'\n")).unwrap();
        let overridden = Project::load(&path).unwrap();
        assert_eq!(
            fs::canonicalize(overridden.program.svd.parent().unwrap()).unwrap(),
            fs::canonicalize(base.join("project/chip")).unwrap()
        );
        fs::write(&path, format!("{project}[program]\nsvd=''\n")).unwrap();
        assert!(
            Project::load(&path)
                .unwrap()
                .program
                .svd
                .as_os_str()
                .is_empty()
        );
        for key in ["elf", "source_root", "unknown"] {
            fs::write(&profile, format!("[program]\n{key}='project-only'\n")).unwrap();
            assert!(
                Project::load(&path)
                    .unwrap_err()
                    .contains(&format!("Unsupported environment program field: {key}"))
            );
        }
    }
    #[test]
    fn bundled_common_profile_requires_chip_selection_and_svd_description_parses() {
        let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools");
        let path = tools.join("debug-env.toml");
        let raw: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(raw.get("backends").is_none());
        assert!(raw.get("program").is_none());
        assert_eq!(
            raw["chip_profiles"]["directory"].as_str(),
            Some("./devices")
        );
        assert!(
            Project::load_with_environment(None, Some(&path))
                .unwrap_err()
                .contains("select Chip")
        );
        let device = crate::svd::Device::load_shared(&tools.join("svd/STM32F429.svd")).unwrap();
        assert_eq!(device.name, "STM32F429");
        assert_eq!(device.peripherals.len(), 84);
    }
    #[test]
    fn environment_memory_channels_are_portable_and_validate_core_restrictions() {
        let p = Project::from_document(
            toml::from_str("version=3\n[tools]\nprofile='tools/debug-env.toml'\n[debug]\nchip='stm32f429'\ncores=[0]").unwrap(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(p.memory_access.len(), 2);
        assert!(p.memory_access[0].while_running);
        assert!(
            p.service
                .as_ref()
                .unwrap()
                .command
                .ends_with("tools/bin/openocd/bin/openocd.exe")
        );
        let mut p = p;
        p.memory_access[0].cores = vec!["absent-core".into()];
        assert!(p.validate().is_err());
        p.memory_access[0].cores.clear();
        p.memory_access[1].id = p.memory_access[0].id.clone();
        assert!(p.validate().is_err());
    }
    #[test]
    fn multicore_requires_unique_targets_and_allows_omitted_root_endpoint() {
        let mut p = Project {
            cores: vec![
                Core {
                    name: "cpu0".into(),
                    endpoint: "localhost:3333".into(),
                    ..Default::default()
                },
                Core {
                    name: "cpu1".into(),
                    endpoint: "localhost:3334".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(p.prepare().is_ok());
        p.cores[1].endpoint = "localhost:3333".into();
        assert!(p.validate().is_err());
        p.cores[1].endpoint = "localhost:3334".into();
        p.cores[1].name = "cpu0".into();
        assert!(p.validate().is_err());
    }
    #[test]
    fn concurrent_core_preferences_preserve_other_cores_and_root_settings() {
        let path = env::temp_dir().join(format!("debugtui-cores-{}.toml", std::process::id()));
        fs::write(&path,"watch=['root']\nbreakpoints=['main']\n[[cores]]\nname='cpu0'\nendpoint='localhost:3333'\n[[cores]]\nname='cpu1'\nendpoint='localhost:3334'\n").unwrap();
        let p = Project::load(&path).unwrap();
        let mut setup = crate::launch::Document::open(&path).unwrap();
        let workers: Vec<_> = (0..2)
            .map(|i| {
                let mut p = p.clone();
                p.preference_core = Some(format!("cpu{i}"));
                std::thread::spawn(move || {
                    p.save_preferences(vec![format!("counter{i}")], vec![])
                        .unwrap()
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        setup.save().unwrap();
        let p = Project::load(&path).unwrap();
        assert_eq!(p.watch, vec!["root"]);
        assert_eq!(p.breakpoints, vec![BreakpointSpec::from("main")]);
        assert_eq!(p.cores[0].watch, Some(vec!["counter0".into()]));
        assert_eq!(p.cores[1].watch, Some(vec!["counter1".into()]));
        assert_eq!(p.cores[0].breakpoints, Some(vec![]));
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn multi_core_config_parses() {
        let toml_text = r#"
version = 2
[gdb]
executable = "arm-none-eabi-gdb"
[program]
elf = "./build/app.elf"
[[cores]]
name = "core.0"
endpoint = "localhost:3333"
after_connect = ["monitor chipreset"]
run = ["tbreak _main", "continue"]
startup_order = 1
[[cores]]
name = "core.1"
endpoint = "localhost:3334"
startup_order = 0
[live_watch]
tcl_endpoint = "localhost:6666"
bus_target = "AHB_3"
interval_ms = 200
elf = "./build/app.elf"
[sync]
method = "cti"
open = ["targets APB_1; mww 0x80420140 0x3"]
"#;
        let raw: toml::Value = toml::from_str(toml_text).unwrap();
        let p: Project = raw.try_into().unwrap();
        assert_eq!(p.cores.len(), 2);
        assert_eq!(p.cores[0].name, "core.0");
        assert_eq!(p.cores[0].endpoint, "localhost:3333");
        assert_eq!(p.cores[1].startup_order, 0);
        assert!(p.live_watch.is_some());
        assert_eq!(p.live_watch.as_ref().unwrap().bus_target, "AHB_3");
        assert!(p.sync.is_some());
        assert!(p.validate().is_ok());
    }
    #[test]
    fn refresh_policy_uses_chip_core_leaf_root_and_legacy_precedence() {
        for index in 0..4 {
            let mut project = Project::default();
            project.debug.chip = "chip-a".into();
            let core = format!("core{index}");
            let root = "watch:object";
            let leaf = "watch-child:[\"object\",[1],false]";
            let keys = [
                format!("chip:chip-a|{core}|{leaf}"),
                format!("chip:chip-a|{core}|{root}"),
                format!("{core}|{leaf}"),
                format!("{core}|{root}"),
                leaf.into(),
                root.into(),
            ];
            for (rank, key) in keys.iter().enumerate() {
                project.ui.refresh.insert(
                    key.clone(),
                    RefreshPolicy {
                        channel: format!("route-{rank}"),
                        interval_ms: 50 + rank as u64,
                    },
                );
            }
            for (rank, key) in keys.iter().enumerate() {
                assert_eq!(
                    project
                        .refresh_policy(&core, leaf, Some(root))
                        .unwrap()
                        .channel,
                    format!("route-{rank}")
                );
                project.ui.refresh.remove(key);
            }
            assert!(project.refresh_policy(&core, leaf, Some(root)).is_none());
            project.ui.refresh.insert(
                format!("chip:chip-a|{core}|{root}"),
                RefreshPolicy {
                    channel: "chip-only".into(),
                    interval_ms: 0,
                },
            );
            project.debug.chip = "chip-b".into();
            assert!(project.refresh_policy(&core, leaf, Some(root)).is_none());
        }
    }
    #[test]
    fn memory_channel_default_owner_is_only_valid_in_a_single_core_project() {
        let mut channel = MemoryAccess {
            id: "bus".into(),
            target: "soc.bus".into(),
            tcl_endpoint: "localhost:6666".into(),
            cores: vec!["default".into()],
            ..Default::default()
        };
        assert!(validate_memory_access(std::slice::from_ref(&channel), &[]).is_ok());
        channel.cores.push("default".into());
        assert!(validate_memory_access(std::slice::from_ref(&channel), &[]).is_err());
        channel.cores = vec!["single".into()];
        assert!(validate_memory_access(std::slice::from_ref(&channel), &[]).is_err());
        channel.cores = vec!["default".into()];
        let cores = vec![Core {
            name: "core0".into(),
            ..Default::default()
        }];
        assert!(validate_memory_access(std::slice::from_ref(&channel), &cores).is_err());
        channel.cores = vec!["core0".into()];
        assert!(validate_memory_access(std::slice::from_ref(&channel), &cores).is_ok());
    }
}
