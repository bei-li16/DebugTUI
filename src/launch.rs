//! Project selection and launch configuration. ELF inspection uses an offline GDB.
use crate::{
    config::{Project, portable_path},
    theme::{self, SplitCached},
};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
};
use std::{
    env, fs,
    path::{Component, Path, PathBuf},
};

mod channels;
mod choices;
mod devices;
mod help;
mod images;
mod preview;
pub(crate) mod registers;
mod remap;
mod scroll;
use choices::{Choice, Picker};

const LABELS: [&str; 21] = [
    "Project",
    "Tools / profile",
    "Probe",
    "Chip",
    "Debug cores",
    "Chip config",
    "Program / ELF",
    "Source root",
    "Build command",
    "Download command",
    "On exit",
    "Log directory",
    "SVD file",
    "Source remap",
    "ELF path prefix",
    "CPU registers",
    "Register catalogue",
    "Memory channels",
    "Symbol images",
    "Start debugging",
    "Save config",
];
const HINTS: [&str; 21] = [
    "Project TOML stores ELF, Chip/Core, Probe and debugging preferences.\nEnter / F3: choose a configuration in this directory. F2: browse another file or directory.\nStartup loads debug.toml, offers other configurations, or creates a minimal file when none exists.",
    "Use builtin:arm-openocd with chip descriptions, or builtin:generic-gdb to attach to an existing GDB server.\nEnter: edit. F2: choose installed or external profiles. Generic GDB needs no chip description.\nProject paths stay relative to Project; bundled resources follow the installed executable.",
    "Enter / Left / Right: inherit profile, CMSIS-DAP, J-Link or ST-Link.\nSaved as [tools] probe; it selects an OpenOCD driver independently of Chip/Core.\nFor a legacy profile, choose the bundled profile in the offered list to apply this probe.",
    "Enter: choose an installed chip or Generic GDB (G) for a target without a description.\nFiles in user profiles/chips with [chip] metadata appear automatically; the old device index is also supported.\nGeneric connects to an existing server; Legacy keeps the selected tools and explicit cores. No hardware action until Start.",
    "Enter: select one or more core IDs supported by the chip.\nOne core creates one GDB session; multiple cores share the workspace coordinator.\nEndpoints and startup actions must be provided by the matching Tools / profile and project.",
    "Optional chip settings TOML, relative to Project. Enter: edit. F2: choose Automatic or a custom file.\nAutomatic follows Chip: user profiles/chips/<chip>.toml, then the built-in chip settings.\nClearing the custom path restores Automatic; use builtin: paths in extends for custom boards.",
    "ELF / executable provides symbols for C source, variables and breakpoints. A HEX file has no debug symbols.\nExample: ./build/firmware.elf, relative to Project. F2: browse. Use the ELF matching the flashed firmware.\nOptional for remote attachment; needed for source debugging. Selecting it does not flash the device.",
    "Local source lookup root and working directory for Build / Download commands.\nExample: . or ./firmware, relative to Project; blank uses the project directory. F2: browse.\nEnable Source remap to map a directory recorded in the ELF to this root.",
    "Shell command used by the workspace Build action; runs in Source root, not the tools directory.\nExamples: .\\build.bat or cmake --build build. Quote paths containing spaces.\nOptional: blank uses legacy [build] if present. Starting debugging does not run this command.",
    "Shell command used by Download; runs in Source root. Example: .\\flash.bat or .\\scripts\\flash.ps1.\nOptional: blank uses the profile's actions.download; without either, Download is unavailable.\nBuild/Download release debug connections and owned services before running the command.",
    "Project policy: [session].on_exit; applies to every configured core on session cleanup.\ndetach: detach GDB. resume: resume and release GDB (remote disconnect / local detach).\ndisconnect: release the connection without resuming. Final target state depends on the server/board.",
    "Left / Right: switch between disabled and debug-logs. Enter: edit a custom path; clear it to disable.\nF2: browse folders; Space selects the current folder. Relative paths are resolved against Project.\nNot set disables session file logging. Saving Setup only stores this choice; Console remains available.",
    "Optional CMSIS-SVD XML file describing peripheral registers and fields.\nEnter: edit. F2: choose a bundled SVD, external file, Automatic or Disabled.\nBundled files use builtin:svd/<file>; blank restores the chip default.",
    "Enter / Left / Right: enable or disable source path remapping for all cores.\nEnabling opens an offline ELF directory scan using the selected GDB; no board connection.\nNo disables ELF path prefix selection and editing; saved mapping rules are retained.",
    "Enter: choose an ELF directory to map to Source root. Available when Source remap is Yes.\nThe suffix below that directory is preserved. Preview shows covered files and local matches.\nSaved selection follows Source root changes. Manual [[source_map]] rules for other prefixes still apply first.",
    "Enter: choose a built-in or user CPU preset, Automatic, or the original GDB register list.\nA project catalogue file takes precedence over the CPU preset. Selection does not prove hardware or backend support.\nUser presets live in the local profiles/registers directory and are preserved during upgrades.",
    "Optional TOML architecture register catalogue. Enter: type a path. F2: browse.\nRelative paths are resolved against Project; a path inherited from Tools remains relative to that profile.\nBlank uses the selected CPU preset. Catalogue selection only changes the draft until Start.",
    "Enter: configure the target, TCL endpoint, label and core restrictions of each memory access channel.\nRunning reads must be supported by the chosen OpenOCD bus/AP target. Core access can remain stopped-only.\nApply creates a project override; Save config or Start persists it. The tools profile is never rewritten.",
    "Enter: configure resident ELF images, core restrictions and program domain.\nSource root inherits Setup unless overridden in Advanced settings. Ctrl+S saves the project directly.\nEditing the primary image's ELF also updates Program / ELF; symbols load before connecting.",
    "Start with the reviewed settings: Enter, F5 or Ctrl+R. The previous session is closed first.\nThe configuration is saved to Project before the new session starts.\nFor a new project, select Tools / profile, Probe, Chip, Debug cores and the matching ELF.",
    "Save config / Ctrl+S writes the draft to Project without starting GDB or connecting to hardware.\nA missing Project TOML is created; the referenced tools profile is never rewritten.\nStart also saves the configuration. Use Exit to leave without saving draft edits.",
];
// Only project fields are editable. Tool defaults remain in the selected profile;
// legacy project tool overrides are still loaded and preserved by Document.
const PROBE: usize = 2;
const CHIP_PROFILE: usize = 5;
const CHIP: usize = 3;
const CORES: usize = 4;
const ELF: usize = 6;
const SOURCE: usize = 7;
const BUILD: usize = 8;
const DOWNLOAD: usize = 9;
const ON_EXIT: usize = 10;
const LOG_DIR: usize = 11;
const SVD: usize = 12;
const SOURCE_REMAP: usize = 13;
const ELF_PREFIX: usize = 14;
const CPU: usize = 15;
const CATALOGUE: usize = 16;
const CHANNELS: usize = 17;
const IMAGES: usize = 18;
const START: usize = 19;
const SAVE: usize = 20;
const WORKSPACE: usize = 21;
const EXIT: usize = 22;

fn displayed_path(base: &Path, path: &Path) -> String {
    let value = relative_path(base, path);
    if Path::new(&value).is_absolute() || value.starts_with('.') {
        value
    } else {
        format!("./{value}")
    }
}

fn absolute(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_owned()
    } else {
        base.join(path)
    }
}

fn visible_tail(text: &str, cells: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.width() <= cells {
        return text.to_owned();
    }
    let mut used = 1;
    let tail: String = text
        .chars()
        .rev()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= cells
        })
        .collect();
    format!("…{}", tail.chars().rev().collect::<String>())
}

/// Prefer paths relative to the project so it can be moved with its tools.
pub fn relative_path(base: &Path, path: &Path) -> String {
    let base = PathBuf::from(portable_path(base));
    let path = PathBuf::from(portable_path(path));
    let a: Vec<_> = base.components().collect();
    let b: Vec<_> = path.components().collect();
    let common = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    if common == 0
        || a.iter()
            .chain(&b)
            .any(|c| matches!(c, Component::ParentDir))
    {
        return portable_path(&path);
    }
    let mut result = PathBuf::new();
    for _ in &a[common..] {
        result.push("..");
    }
    for c in &b[common..] {
        result.push(c.as_os_str());
    }
    if result.as_os_str().is_empty() {
        ".".into()
    } else {
        portable_path(&result)
    }
}

#[derive(Clone)]
pub struct Document {
    pub path: PathBuf,
    raw: toml::Value,
    original: Option<toml::Value>,
    pub discovered: bool,
}
impl Document {
    /// Interactive startup creates only a new minimal project, never replaces one.
    pub fn startup(path: &Path, discover: bool) -> Result<Self, String> {
        use std::io::Write;
        let mut doc = Self::open(path)?;
        if doc.path.exists() {
            return Ok(doc);
        }
        if discover {
            let picker = Picker::projects(doc.base())?;
            if picker.choices.len() == 1
                && let Choice::Project(path) = &picker.choices[0]
            {
                return Self::open(path);
            }
            if !picker.choices.is_empty() {
                return Ok(doc);
            }
        }
        let text = crate::bundled_tools::PROJECT_TEMPLATE;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&doc.path)
        {
            Ok(mut file) => file
                .write_all(text.as_bytes())
                .and_then(|_| file.sync_all())
                .map_err(|e| format!("Create project {}: {e}", doc.path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Self::open(&doc.path);
            }
            Err(e) => return Err(format!("Create project {}: {e}", doc.path.display())),
        }
        doc.raw = toml::from_str(text).map_err(|e| format!("Project template: {e}"))?;
        doc.original = Some(doc.raw.clone());
        doc.discovered = false;
        Ok(doc)
    }
    pub(crate) fn incomplete_builtin(&self) -> bool {
        self.raw
            .get("tools")
            .and_then(|t| t.get("profile"))
            .and_then(toml::Value::as_str)
            == Some(crate::bundled_tools::PROFILE)
            && self
                .raw
                .get("debug")
                .cloned()
                .and_then(|d| d.try_into::<crate::devices::Selection>().ok())
                .is_some_and(|s| s.chip.is_empty() && s.cores.is_empty())
    }
    fn validate_draft(&self) -> Result<(), String> {
        if self.incomplete_builtin() {
            let p: Project = self
                .raw
                .clone()
                .try_into()
                .map_err(|e| format!("Project: {e}"))?;
            crate::bundled_tools::validate_probe(&p.tools.probe)?;
            crate::bundled_tools::resolve_profile(&p.tools.profile, self.base())?;
            Ok(())
        } else {
            self.project().map(|_| ())
        }
    }
    fn select_register_cpu(&mut self, id: Option<&str>) {
        if let Some(id) = id {
            self.set("registers", "cpu", id.into());
            self.set("registers", "catalogue", "".into());
        } else if let Some(registers) = self
            .raw
            .get_mut("registers")
            .and_then(toml::Value::as_table_mut)
        {
            registers.remove("cpu");
            registers.remove("catalogue");
        }
    }
    pub fn is_modified(&self) -> bool {
        self.original.as_ref() != Some(&self.raw)
    }
    pub fn empty(path: PathBuf) -> Self {
        let mut doc = Self {
            path,
            raw: toml::Value::Table(toml::Table::new()),
            original: None,
            discovered: false,
        };
        doc.raw
            .as_table_mut()
            .unwrap()
            .insert("version".into(), toml::Value::Integer(2));
        doc
    }
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = absolute(&env::current_dir().map_err(|e| e.to_string())?, path);
        let path = if path.is_dir() {
            path.join("debug.toml")
        } else {
            path
        };
        let parent = fs::canonicalize(path.parent().ok_or("Project needs a parent directory")?)
            .map_err(|e| format!("Project directory: {e}"))?;
        let path = parent.join(path.file_name().ok_or("Project needs a file name")?);
        let mut doc = Self::empty(path);
        if doc.path.exists() {
            let raw = fs::read_to_string(&doc.path).map_err(|e| e.to_string())?;
            doc.raw = toml::from_str(raw.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("Project: {e}"))?;
            doc.original = Some(doc.raw.clone());
        }
        // Discover only the selected project's tools, never the TUI installation's tools.
        if doc.raw.get("tools").is_none()
            && doc.raw.get("gdb").is_none()
            && doc.base().join("tools/debug-env.toml").is_file()
        {
            doc.set("tools", "profile", "./tools/debug-env.toml".into());
            doc.discovered = true;
        }
        Ok(doc)
    }
    pub fn base(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }
    pub(crate) fn raw_tools_missing(&self) -> bool {
        self.raw.get("gdb").is_none()
            && self.raw.get("tools").is_none_or(|t| {
                ["profile", "root"].iter().all(|key| {
                    t.get(key)
                        .and_then(toml::Value::as_str)
                        .is_none_or(str::is_empty)
                })
            })
    }
    pub fn project(&self) -> Result<Project, String> {
        #[cfg(test)]
        preview::RESOLUTIONS.with(|count| count.set(count.get() + 1));
        Project::from_document(self.raw.clone(), Some(self.path.clone()), None)
    }
    pub(crate) fn enable_device_selection(&mut self) {
        self.raw
            .as_table_mut()
            .unwrap()
            .insert("version".into(), 3.into());
    }
    pub fn set(&mut self, section: &str, name: &str, value: toml::Value) {
        let table = self.raw.as_table_mut().unwrap();
        let target = table
            .entry(section)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if !target.is_table() {
            *target = toml::Value::Table(toml::Table::new());
        }
        target.as_table_mut().unwrap().insert(name.into(), value);
    }
    pub fn set_path(&mut self, section: &str, key: &str, path: &Path) {
        let mut value = relative_path(self.base(), path);
        if key == "executable" && !value.contains(['/', '\\']) {
            value = format!("./{value}");
        }
        self.set(section, key, value.into());
    }
    pub fn environment(&mut self, input: &str) {
        self.discovered = false;
        self.raw
            .as_table_mut()
            .unwrap()
            .insert("tools".into(), toml::Value::Table(toml::Table::new()));
        if !input.is_empty() {
            if input.starts_with("builtin:") {
                self.set("tools", "profile", input.into());
                return;
            }
            let path = absolute(self.base(), Path::new(input));
            let path = if path.is_dir() {
                path.join("debug-env.toml")
            } else {
                path
            };
            self.set_path("tools", "profile", &path);
        }
    }
    fn profile_path(&self) -> Result<PathBuf, String> {
        let tools: crate::config::Tools = self
            .raw
            .get("tools")
            .cloned()
            .and_then(|v| v.try_into().ok())
            .unwrap_or_default();
        if !tools.profile.as_os_str().is_empty() {
            crate::bundled_tools::resolve_profile(&tools.profile, self.base())
        } else {
            Ok(absolute(self.base(), &tools.root).join("debug-env.toml"))
        }
    }
    fn supports_probe(&self) -> bool {
        if self
            .raw
            .get("tools")
            .and_then(|tools| tools.get("profile"))
            .and_then(toml::Value::as_str)
            == Some(crate::bundled_tools::PROFILE)
        {
            return true;
        }
        self.profile_path()
            .ok()
            .and_then(|path| {
                crate::config::inputs::observe(&path);
                fs::read_to_string(path).ok()
            })
            .and_then(|text| {
                toml::from_str::<toml::Value>(text.trim_start_matches('\u{feff}')).ok()
            })
            .is_some_and(|v| v.get("chip_profiles").is_some())
    }
    fn select_profile(&mut self, input: &str) {
        let previous = self.raw.get("tools").cloned();
        self.environment(input);
        if input == crate::bundled_tools::GENERIC_PROFILE {
            // Selecting this mode explicitly opts out of all catalogue defaults.
            // Keep core identities so existing watch preferences and memory
            // channel ownership remain valid when switching an existing project.
            self.set("registers", "cpu", "".into());
            self.set("registers", "catalogue", "".into());
            if let Some(cores) = self
                .raw
                .get_mut("cores")
                .and_then(toml::Value::as_array_mut)
            {
                for core in cores {
                    if let Some(registers) = core
                        .get_mut("registers")
                        .and_then(toml::Value::as_table_mut)
                    {
                        registers.insert("cpu".into(), "".into());
                        registers.insert("catalogue".into(), "".into());
                    }
                }
            }
        }
        if input == crate::bundled_tools::PROFILE {
            for key in ["probe", "chip_profile"] {
                if let Some(value) = previous.as_ref().and_then(|p| p.get(key)) {
                    self.set("tools", key, value.clone());
                }
            }
            if self.raw.get("tools").and_then(|t| t.get("probe")).is_none() {
                let previous_path = previous
                    .as_ref()
                    .and_then(|p| p.get("profile"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default();
                let probe = crate::bundled_tools::PROBES
                    .iter()
                    .find(|name| previous_path.contains(**name))
                    .copied()
                    .unwrap_or("cmsis-dap");
                self.set("tools", "probe", probe.into());
            }
            // Migrate only an unmodified stock SVD. Customer content is retained.
            if let Some(svd) = self
                .raw
                .get("program")
                .and_then(|p| p.get("svd"))
                .and_then(toml::Value::as_str)
                && !svd.is_empty()
                && !svd.starts_with("builtin:")
                && let Some(name) = Path::new(svd).file_name()
                && let Ok(root) = crate::bundled_tools::root()
                && let (Ok(old), Ok(bundled)) = (
                    fs::read(absolute(self.base(), Path::new(svd))),
                    fs::read(root.join("svd").join(name)),
                )
                && old == bundled
            {
                self.set(
                    "program",
                    "svd",
                    format!("builtin:svd/{}", name.to_string_lossy()).into(),
                );
            }
        }
    }
    fn select_svd(&mut self, value: Option<&str>) -> Result<(), String> {
        if let Some(value) = value {
            if value.is_empty() || value.starts_with("builtin:") {
                if !value.is_empty() {
                    crate::bundled_tools::resolve_svd(Path::new(value), self.base())?;
                }
                self.set("program", "svd", value.into());
            } else {
                self.set_path("program", "svd", &absolute(self.base(), Path::new(value)));
            }
        } else if let Some(table) = self
            .raw
            .get_mut("program")
            .and_then(toml::Value::as_table_mut)
        {
            table.remove("svd");
        }
        Ok(())
    }
    fn select_chip_profile(&mut self, value: Option<&str>) {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            self.set_path(
                "tools",
                "chip_profile",
                &absolute(self.base(), Path::new(value)),
            );
        } else if let Some(tools) = self
            .raw
            .get_mut("tools")
            .and_then(toml::Value::as_table_mut)
        {
            tools.remove("chip_profile");
        }
    }
    pub fn save(&mut self) -> Result<(), String> {
        self.validate_draft()?;
        let _guard = crate::config::PREFERENCE_WRITE
            .lock()
            .map_err(|e| e.to_string())?;
        if self.path.exists() {
            let text = fs::read_to_string(&self.path).map_err(|e| e.to_string())?;
            let current: toml::Value =
                toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
            let mut current_settings = current.clone();
            let mut original_settings = self
                .original
                .clone()
                .ok_or("Project file appeared on disk; reload it before saving")?;
            // Runtime display preferences can change while the setup form is open.
            for key in ["watch", "breakpoints", "ui", "core_preferences"] {
                current_settings
                    .as_table_mut()
                    .ok_or("Project must be a table")?
                    .remove(key);
                original_settings
                    .as_table_mut()
                    .ok_or("Project must be a table")?
                    .remove(key);
                if let Some(value) = current.get(key) {
                    self.raw
                        .as_table_mut()
                        .unwrap()
                        .insert(key.into(), value.clone());
                }
            }
            // A worker saves its own Watch/breakpoint list under [[cores]].
            // Treat those lists like the root runtime preferences above.
            for settings in [&mut current_settings, &mut original_settings] {
                if let Some(cores) = settings
                    .get_mut("cores")
                    .and_then(toml::Value::as_array_mut)
                {
                    for core in cores {
                        if let Some(core) = core.as_table_mut() {
                            core.remove("watch");
                            core.remove("breakpoints");
                        }
                    }
                }
            }
            if let Some(cores) = self
                .raw
                .get_mut("cores")
                .and_then(toml::Value::as_array_mut)
            {
                for core in cores {
                    let current_core = current
                        .get("cores")
                        .and_then(toml::Value::as_array)
                        .and_then(|list| list.iter().find(|c| c.get("name") == core.get("name")));
                    if let Some(current_core) = current_core {
                        for key in ["watch", "breakpoints"] {
                            if let Some(value) = current_core.get(key) {
                                core.as_table_mut()
                                    .unwrap()
                                    .insert(key.into(), value.clone());
                            }
                        }
                    }
                }
            }
            if current_settings != original_settings {
                return Err("Project changed on disk; select it again before saving".into());
            }
        }
        let text = toml::to_string_pretty(&self.raw).map_err(|e| e.to_string())?;
        fs::write(&self.path, text).map_err(|e| format!("Save {}: {e}", self.path.display()))?;
        self.original = Some(self.raw.clone());
        Ok(())
    }
}

pub struct Launch {
    pub document: Document,
}

struct Editor {
    text: String,
    cursor: usize,
}
impl Editor {
    fn new(text: String) -> Self {
        let cursor = text.len();
        Self { text, cursor }
    }
    fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }
    fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Left => {
                self.cursor = self.text[..self.cursor]
                    .char_indices()
                    .last()
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            }
            KeyCode::Right => {
                self.cursor += self.text[self.cursor..]
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .unwrap_or(0)
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let previous = self.text[..self.cursor].char_indices().last().unwrap().0;
                self.text.replace_range(previous..self.cursor, "");
                self.cursor = previous;
            }
            KeyCode::Delete if self.cursor < self.text.len() => {
                let end = self.cursor + self.text[self.cursor..].chars().next().unwrap().len_utf8();
                self.text.replace_range(self.cursor..end, "");
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.insert(&c.to_string())
            }
            _ => {}
        }
    }
}

struct Browser {
    directory: PathBuf,
    entries: Vec<PathBuf>,
    selected: usize,
    toml_only: bool,
    directories_only: bool,
}
impl Browser {
    fn open(path: &Path, toml_only: bool, directories_only: bool) -> Result<Self, String> {
        let directory = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(Path::new("."))
        };
        let mut b = Self {
            directory: fs::canonicalize(directory).map_err(|e| e.to_string())?,
            entries: vec![],
            selected: 0,
            toml_only,
            directories_only,
        };
        b.reload()?;
        Ok(b)
    }
    fn reload(&mut self) -> Result<(), String> {
        let mut entries = fs::read_dir(&self.directory)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|path| {
                path.is_dir()
                    || (!self.directories_only
                        && (!self.toml_only
                            || path
                                .extension()
                                .is_some_and(|e| e.eq_ignore_ascii_case("toml"))))
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|p| {
            (
                !p.is_dir(),
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase(),
            )
        });
        if let Some(parent) = self.directory.parent() {
            entries.insert(0, parent.to_owned());
        }
        self.entries = entries;
        self.selected = 0;
        Ok(())
    }
}

pub struct Setup {
    pub document: Document,
    preview: Option<preview::CachedForm>,
    cpu_hint: Option<preview::CpuHint>,
    pub message: String,
    pub pending: bool,
    pub workspace_requested: bool,
    pub quit_requested: bool,
    working_directory: PathBuf,
    selected: usize,
    editor: Option<Editor>,
    browser: Option<Browser>,
    picker: Option<Picker>,
    mapping: Option<remap::Mapping>,
    devices: Option<devices::Devices>,
    channels: Option<channels::Channels>,
    symbol_images: Option<images::Images>,
    register_details: Option<registers::Details>,
    register_observation: Option<registers::Observation>,
    hover: Option<help::Hover>,
    pointer: Option<ratatui::layout::Position>,
    field_help: Option<help::Popup>,
    action_hits: Vec<(Rect, usize)>,
    row_hits: Vec<(Rect, usize)>,
    help_hits: Vec<(Rect, usize)>,
    field_scroll: scroll::FieldScroll,
}
impl Setup {
    pub fn new(document: Document) -> Self {
        let working_directory = env::current_dir().unwrap_or_else(|_| document.base().to_owned());
        let working_directory = fs::canonicalize(&working_directory).unwrap_or(working_directory);
        let projects = Picker::projects(document.base()).ok();
        // Offer discovery on a fresh default draft, not whenever an edited,
        // unsaved configuration is reopened from the workspace.
        let fresh = document.raw.as_table().is_some_and(|table| {
            table
                .keys()
                .all(|key| matches!(key.as_str(), "version" | "tools"))
        });
        let picker = if !document.path.exists() && fresh {
            projects.filter(|p| !p.choices.is_empty())
        } else {
            None
        };
        let message = if picker.is_some() {
            "Choose a project TOML to load its settings, or Esc to keep the new debug.toml draft."
        } else if !document.path.exists() {
            "New project: configure Tools / profile, Chip, Debug cores and ELF; use Project to choose an existing configuration."
        } else if document.incomplete_builtin() {
            "Choose Probe, Chip and Debug cores, then select the project ELF. Bundled tools need no project copy."
        } else {
            "Review the configuration. Enter on Project switches TOML files; Start begins debugging."
        }
        .into();
        Self {
            document,
            preview: None,
            cpu_hint: None,
            message,
            pending: false,
            selected: 0,
            workspace_requested: false,
            quit_requested: false,
            working_directory,
            editor: None,
            browser: None,
            picker,
            mapping: None,
            devices: None,
            channels: None,
            symbol_images: None,
            register_details: None,
            register_observation: None,
            hover: None,
            pointer: None,
            field_help: None,
            action_hits: vec![],
            row_hits: vec![],
            help_hits: vec![],
            field_scroll: scroll::FieldScroll::default(),
        }
    }
    fn selection(&self) -> crate::devices::Selection {
        self.document
            .raw
            .get("debug")
            .cloned()
            .and_then(|v| v.try_into().ok())
            .unwrap_or_default()
    }
    fn device_action(&mut self, action: devices::Action) {
        match action {
            devices::Action::None => return,
            devices::Action::Cancel => {}
            devices::Action::Legacy => {
                self.document.raw.as_table_mut().unwrap().remove("debug");
            }
            devices::Action::Generic => {
                self.document
                    .select_profile(crate::bundled_tools::GENERIC_PROFILE);
            }
            devices::Action::Select(selection) => {
                if self
                    .document
                    .raw
                    .get("tools")
                    .and_then(|t| t.get("profile"))
                    .and_then(toml::Value::as_str)
                    == Some(crate::bundled_tools::GENERIC_PROFILE)
                {
                    self.document.select_profile(crate::bundled_tools::PROFILE);
                    self.document.select_register_cpu(None);
                }
                self.document
                    .raw
                    .as_table_mut()
                    .unwrap()
                    .insert("version".into(), 3.into());
                self.document
                    .raw
                    .as_table_mut()
                    .unwrap()
                    .insert("debug".into(), toml::Value::try_from(selection).unwrap());
                self.selected = CORES;
            }
        }
        self.devices = None;
        self.message = match self.document.project() {
            Ok(_) => "Chip/core selection updated. Start applies it; Ctrl+S saves.".into(),
            Err(e) => format!("Selection saved in draft. Check Tools / profile: {e}"),
        };
    }
    fn channel_action(&mut self, action: channels::Action) -> Result<(), String> {
        match action {
            channels::Action::None => return Ok(()),
            channels::Action::Cancel => self.channels = None,
            channels::Action::Apply(channels) => {
                let mut document = self.document.clone();
                document.raw.as_table_mut().unwrap().insert(
                    "memory_access".into(),
                    toml::Value::try_from(channels).map_err(|e| e.to_string())?,
                );
                if let Err(error) = document.project() {
                    if let Some(dialog) = &mut self.channels {
                        dialog.message = error.clone();
                    }
                    return Err(error);
                }
                self.document = document;
                self.channels = None;
            }
        }
        self.message =
            "Memory access draft updated. Save config persists it; Start applies it to a session."
                .into();
        Ok(())
    }
    fn image_action(&mut self, action: images::Action) -> Result<(), String> {
        match action {
            images::Action::None => return Ok(()),
            images::Action::Cancel => {
                self.symbol_images = None;
                self.message = "Symbol image edits cancelled; project unchanged.".into();
                return Ok(());
            }
            images::Action::Apply {
                mut images,
                primary_elf,
                save,
            } => {
                for image in &mut images {
                    if image.elf.is_absolute() {
                        image.elf = relative_path(self.document.base(), &image.elf).into();
                    }
                    if image.source_root.is_absolute() {
                        image.source_root =
                            relative_path(self.document.base(), &image.source_root).into();
                    }
                    for map in &mut image.source_map {
                        if map.to.is_absolute() {
                            map.to = relative_path(self.document.base(), &map.to).into();
                        }
                    }
                }
                let mut document = self.document.clone();
                if let Some(elf) = primary_elf {
                    document.set_path("program", "elf", &absolute(document.base(), &elf));
                }
                document.raw.as_table_mut().unwrap().insert(
                    "images".into(),
                    toml::Value::try_from(images).map_err(|e| e.to_string())?,
                );
                if let Err(error) = document.project() {
                    if let Some(dialog) = &mut self.symbol_images {
                        dialog.message = error.clone();
                    }
                    return Err(error);
                }
                if save {
                    if let Err(error) = document.save() {
                        if let Some(dialog) = &mut self.symbol_images {
                            dialog.message = error.clone();
                        }
                        return Err(error);
                    }
                    self.message = format!("Saved {}", document.path.display());
                } else {
                    self.message = "Symbol image draft updated. Ctrl+S saves; Start loads symbols before connecting.".into();
                }
                self.document = document;
                self.symbol_images = None;
            }
        }
        Ok(())
    }
    fn values(&mut self) -> Vec<String> {
        self.form_preview().values.clone()
    }
    fn form_values(&self, project: Result<Project, String>, supports_probe: bool) -> Vec<String> {
        let p = project.unwrap_or_else(|_| {
            // Keep project fields visible while the user changes chip and then
            // chooses a matching backend profile. Launch validation stays strict.
            let mut preview: Project = self.document.raw.clone().try_into().unwrap_or_default();
            for path in [
                &mut preview.program.elf,
                &mut preview.program.source_root,
                &mut preview.program.svd,
                &mut preview.registers.catalogue,
            ] {
                if !path.as_os_str().is_empty() {
                    *path = absolute(self.document.base(), path);
                }
            }
            if let Some(path) = &mut preview.session.log_dir {
                *path = absolute(self.document.base(), path);
            }
            preview
        });
        let path = |p: &Path| {
            if p.as_os_str().is_empty() {
                String::new()
            } else {
                relative_path(self.document.base(), p)
            }
        };
        let profile = self
            .document
            .raw
            .get("tools")
            .and_then(|t| t.get("profile").or_else(|| t.get("root")))
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let remap_enabled = p.source_mapping_enabled();
        let generic = profile == crate::bundled_tools::GENERIC_PROFILE;
        vec![
            displayed_path(&self.working_directory, &self.document.path),
            profile,
            if p.tools.probe.is_empty() {
                "Inherit profile".into()
            } else {
                p.tools.probe
            },
            if generic {
                "Generic GDB (no chip description)".into()
            } else {
                self.selection().chip.clone()
            },
            if generic && self.selection().chip.is_empty() {
                "Single GDB session".into()
            } else if self.selection().chip.is_empty() {
                "(select Chip first)".into()
            } else {
                format!("{:?}", self.selection().cores)
            },
            self.document
                .raw
                .get("tools")
                .and_then(|t| t.get("chip_profile"))
                .and_then(toml::Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if let Some(file) = &p.chip_profile_path {
                        format!(
                            "Chip default: {}",
                            file.file_name().unwrap_or_default().to_string_lossy()
                        )
                    } else if supports_probe {
                        "Automatic (select Chip first)".into()
                    } else {
                        if generic {
                            "GDB target / no chip file".into()
                        } else {
                            "Legacy / uses Tools profile".into()
                        }
                    }
                }),
            path(&p.program.elf),
            path(&p.program.source_root),
            p.tasks.build,
            p.tasks.download,
            p.session.on_exit,
            p.session.log_dir.as_deref().map(path).unwrap_or_default(),
            if let Some(value) = self
                .document
                .raw
                .get("program")
                .and_then(|p| p.get("svd"))
                .and_then(toml::Value::as_str)
                .filter(|v| v.starts_with("builtin:"))
            {
                value.into()
            } else if self
                .document
                .raw
                .get("program")
                .and_then(|p| p.get("svd"))
                .is_none()
                && !p.program.svd.as_os_str().is_empty()
            {
                format!(
                    "Chip default: {}",
                    p.program
                        .svd
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                )
            } else {
                path(&p.program.svd)
            },
            if remap_enabled { "Yes" } else { "No" }.into(),
            if p.source_remap.from.is_empty() {
                if p.source_map.is_empty() {
                    "(Enter: choose ELF directory to map to Source root)".into()
                } else {
                    format!(
                        "{} manual rule(s); Enter: map ELF directory to Source root",
                        p.source_map.len()
                    )
                }
            } else {
                format!("{} -> Source root", p.source_remap.from)
            },
            if p.registers.cpu.is_empty() {
                if p.registers.catalogue.as_os_str().is_empty() {
                    "GDB target description".into()
                } else {
                    "Catalogue file (no CPU preset)".into()
                }
            } else {
                p.registers.cpu
            },
            path(&p.registers.catalogue),
            format!("{} channels · Enter: configure", p.memory_access.len()),
            format!("{} resident images · Enter: configure", p.images.len()),
            "F5 / Enter".into(),
            "Ctrl+S / Enter".into(),
        ]
    }
    fn set_value(&mut self, value: &str) -> Result<(), String> {
        // Shell commands must retain their executable/argument quotes verbatim.
        let value = if matches!(self.selected, BUILD | DOWNLOAD) {
            value.trim()
        } else {
            value.trim().trim_matches('"')
        };
        if self.selected == 0 {
            let doc = Document::open(&absolute(&self.working_directory, Path::new(value)))?;
            // Validate before replacing the draft, so a mistaken Cargo.toml or broken
            // profile cannot discard the configuration the user was editing.
            doc.validate_draft()?;
            self.document = doc;
            return Ok(());
        }
        let mut doc = self.document.clone();
        match self.selected {
            1 => doc.select_profile(value),
            PROBE => {
                let value = if value == "Inherit profile" {
                    ""
                } else {
                    value
                };
                crate::bundled_tools::validate_probe(value)?;
                if !value.is_empty() && !doc.supports_probe() {
                    self.picker = Some(Picker::resources(&self.document, 1, Some(value))?);
                    self.message = format!(
                        "Select Bundled ARM / OpenOCD to use Probe {value}. Esc keeps the existing profile and probe."
                    );
                    return Ok(());
                }
                doc.set("tools", "probe", value.into());
            }
            CHIP_PROFILE => {
                doc.select_chip_profile(Some(value));
            }
            ELF | SOURCE => {
                let linked = if self.selected == ELF {
                    doc.project()
                        .map(|project| {
                            project
                                .images
                                .iter()
                                .enumerate()
                                .filter_map(|(index, image)| {
                                    (image.elf == project.program.elf).then_some(index)
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                } else {
                    vec![]
                };
                let key = if self.selected == ELF {
                    "elf"
                } else {
                    "source_root"
                };
                if value.is_empty() {
                    doc.set("program", key, "".into());
                } else {
                    let path = absolute(doc.base(), Path::new(value));
                    doc.set_path("program", key, &path);
                }
                let elf = doc.raw.get("program").and_then(|p| p.get("elf")).cloned();
                if let Some(elf) = elf
                    && let Some(images) = doc
                        .raw
                        .get_mut("images")
                        .and_then(toml::Value::as_array_mut)
                {
                    for index in linked {
                        images[index]
                            .as_table_mut()
                            .unwrap()
                            .insert("elf".into(), elf.clone());
                    }
                }
            }
            BUILD | DOWNLOAD => doc.set(
                "tasks",
                if self.selected == BUILD {
                    "build"
                } else {
                    "download"
                },
                value.into(),
            ),
            ON_EXIT => doc.set("session", "on_exit", value.into()),
            LOG_DIR => {
                if value.is_empty() {
                    // Preserve an explicit off choice even if the tools profile
                    // enables logging. An absent key would inherit that path.
                    doc.set("session", "log_dir", "".into());
                } else {
                    let path = absolute(doc.base(), Path::new(value));
                    if path.exists() && !path.is_dir() {
                        return Err("Log directory must be a folder, not a file.".into());
                    }
                    doc.set_path("session", "log_dir", &path);
                }
            }
            SVD => doc.select_svd((!value.is_empty()).then_some(value))?,
            CATALOGUE => {
                let (section, key) = ("registers", "catalogue");
                if value.is_empty() {
                    doc.set(section, key, "".into());
                } else {
                    let path = absolute(doc.base(), Path::new(value));
                    doc.set_path(section, key, &path);
                }
            }
            _ => {}
        }
        // Retain an invalid profile selection so its error is visible and can be corrected.
        if self.selected == 1 {
            self.document = doc;
            self.document.validate_draft()?;
        } else {
            doc.validate_draft()?;
            self.document = doc;
        }
        Ok(())
    }
    fn field_enabled(&mut self, index: usize) -> bool {
        if index == CORES {
            return !self.selection().chip.is_empty();
        }
        index != ELF_PREFIX || self.form_preview().prefix_enabled
    }
    fn focus(&mut self, selected: usize) {
        if self.selected != selected {
            self.selected = selected;
            if !self.message.starts_with("Error") {
                self.message.clear();
            }
        }
    }
    fn move_selection(&mut self, backwards: bool, fields_only: bool) {
        let count = if fields_only { START } else { EXIT + 1 };
        if self.selected >= count {
            // Arrow navigation from a clicked action returns to Project.
            self.focus(0);
            return;
        }
        let mut selected = self.selected;
        loop {
            selected = (selected + if backwards { count - 1 } else { 1 }) % count;
            if self.field_enabled(selected) {
                break;
            }
        }
        self.focus(selected);
    }
    fn cycle(&mut self, backwards: bool) -> Result<(), String> {
        if self.selected == LOG_DIR {
            let value = if self.values()[LOG_DIR].is_empty() {
                "debug-logs"
            } else {
                ""
            };
            self.set_value(value)?;
            self.message = if value.is_empty() {
                "File logging disabled. Ctrl+S saves; Start applies."
            } else {
                "File logs will use debug-logs. Enter: custom path; F2: choose folder; Ctrl+S: save."
            }
            .into();
            return Ok(());
        }
        if self.selected == SOURCE_REMAP {
            let enabled = !self.document.project()?.source_mapping_enabled();
            self.document.set("source_remap", "enabled", enabled.into());
            if enabled {
                self.open_mapping()?;
            } else {
                self.message =
                    "Source remapping disabled; saved rules retained. Start applies this change."
                        .into();
            }
            return Ok(());
        }
        let values: &[&str] = match self.selected {
            PROBE => &["Inherit profile", "cmsis-dap", "jlink", "stlink"],
            ON_EXIT => &["detach", "resume", "disconnect"],
            _ => return Ok(()),
        };
        let current = self.values()[self.selected].clone();
        let n = values
            .iter()
            .position(|v| current.starts_with(v))
            .unwrap_or(0);
        self.set_value(values[(n + if backwards { values.len() - 1 } else { 1 }) % values.len()])
    }
    pub fn paste(&mut self, text: &str) {
        self.hover = None;
        if let Some(images) = &mut self.symbol_images {
            images.paste(text);
            return;
        }
        if let Some(channels) = &mut self.channels {
            channels.paste(text);
            return;
        }
        if let Some(devices) = &mut self.devices {
            devices.paste(text);
            return;
        }
        if let Some(e) = &mut self.editor {
            e.insert(text);
        }
    }
    pub fn key(&mut self, key: KeyEvent) -> Option<Launch> {
        if key.kind != KeyEventKind::Release && key.code != KeyCode::F(1) {
            self.hover = None;
        }
        if key.kind != KeyEventKind::Release
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('q')
        {
            self.quit_requested = true;
            return None;
        }
        if self.pending || key.kind == KeyEventKind::Release {
            return None;
        }
        self.field_scroll.keyboard();
        let result = self.handle_key(key);
        match result {
            Ok(launch) => launch,
            Err(e) => {
                self.message = format!("Error: {e}");
                None
            }
        }
    }
    fn handle_key(&mut self, key: KeyEvent) -> Result<Option<Launch>, String> {
        let help_field = self
            .hover
            .take()
            .map(|hover| hover.field)
            .unwrap_or(self.selected);
        if let Some(help) = &mut self.field_help {
            if help.key(key.code) {
                self.field_help = None;
            }
            return Ok(None);
        }
        if let Some(details) = &mut self.register_details {
            if details.key(key.code) {
                self.register_details = None;
            }
            return Ok(None);
        }
        if key.code == KeyCode::F(1)
            && matches!(help_field, CPU | CATALOGUE)
            && self.channels.is_none()
            && self.devices.is_none()
            && self.mapping.is_none()
        {
            self.register_details = Some(registers::Details::new(
                self.catalogue_preview(),
                self.catalogue_preview_key(),
            ));
            return Ok(None);
        }
        if let Some(channels) = &mut self.channels {
            let action = channels.key(key);
            self.channel_action(action)?;
            return Ok(None);
        }
        if let Some(images) = &mut self.symbol_images {
            let action = images.key(key);
            self.image_action(action)?;
            return Ok(None);
        }
        if let Some(devices) = &mut self.devices {
            let action = devices.key(key);
            self.device_action(action);
            return Ok(None);
        }
        if let Some(mapping) = &mut self.mapping {
            let action = mapping.key(key.code);
            self.mapping_action(action);
            return Ok(None);
        }
        if key.code == KeyCode::F(3) {
            self.commit_editor()?;
            self.browser = None;
            self.open_projects()?;
            return Ok(None);
        }
        if let Some(picker) = &mut self.picker {
            match key.code {
                KeyCode::Esc => self.picker = None,
                KeyCode::Up | KeyCode::BackTab => {
                    picker.selected = picker.selected.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Tab => {
                    picker.selected =
                        (picker.selected + 1).min(picker.choices.len().saturating_sub(1))
                }
                KeyCode::Home => picker.selected = 0,
                KeyCode::End => picker.selected = picker.choices.len().saturating_sub(1),
                KeyCode::Enter => self.apply_choice()?,
                KeyCode::F(2) => {
                    let field = match picker.choices.get(picker.selected) {
                        Some(Choice::Cpu { .. }) => CATALOGUE,
                        Some(Choice::Resource { field, .. } | Choice::BrowseResource { field }) => {
                            *field
                        }
                        _ => 0,
                    };
                    self.picker = None;
                    self.selected = field;
                    self.open_browser()?;
                }
                _ => {}
            }
            return Ok(None);
        }
        if self.browser.is_none() {
            if key.code == KeyCode::F(5)
                || (key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('r') | KeyCode::Enter))
            {
                return self.start();
            }
            if key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL) {
                self.commit_editor()?;
                self.save_document()?;
                return Ok(None);
            }
        }
        if let Some(browser) = &mut self.browser {
            match key.code {
                KeyCode::Esc => self.browser = None,
                KeyCode::Up => browser.selected = browser.selected.saturating_sub(1),
                KeyCode::Down => {
                    browser.selected =
                        (browser.selected + 1).min(browser.entries.len().saturating_sub(1))
                }
                KeyCode::PageUp => browser.selected = browser.selected.saturating_sub(10),
                KeyCode::PageDown => {
                    browser.selected =
                        (browser.selected + 10).min(browser.entries.len().saturating_sub(1))
                }
                KeyCode::Backspace => {
                    if let Some(parent) = browser.directory.parent() {
                        *browser =
                            Browser::open(parent, browser.toml_only, browser.directories_only)?;
                    }
                }
                KeyCode::Enter => {
                    if let Some(path) = browser.entries.get(browser.selected).cloned() {
                        if path.is_dir() {
                            *browser =
                                Browser::open(&path, browser.toml_only, browser.directories_only)?;
                        } else {
                            self.choose_path(&path)?;
                        }
                    }
                }
                KeyCode::Char(' ') if matches!(self.selected, 0 | 1 | SOURCE | LOG_DIR) => {
                    let path = browser.directory.clone();
                    self.choose_path(&path)?;
                }
                _ => {}
            }
            return Ok(None);
        }
        if let Some(editor) = &mut self.editor {
            match key.code {
                KeyCode::Esc => self.editor = None,
                KeyCode::F(2) if self.selected == LOG_DIR => {
                    self.commit_editor()?;
                    self.open_browser()?;
                }
                KeyCode::Enter => {
                    let value = editor.text.clone();
                    self.set_value(&value)?;
                    self.editor = None;
                    self.message = "Updated. Click Start or press Ctrl+R; Ctrl+S saves.".into();
                }
                _ => editor.key(key),
            }
            return Ok(None);
        }
        if key.code == KeyCode::F(1) {
            let title = LABELS.get(help_field).copied().unwrap_or("Setup");
            self.field_help = Some(help::Popup::new(title, self.field_help_text(help_field)));
            return Ok(None);
        }
        match key.code {
            KeyCode::Enter if self.selected == 0 => self.open_projects()?,
            KeyCode::Up => self.move_selection(true, true),
            KeyCode::Down => self.move_selection(false, true),
            KeyCode::BackTab => self.move_selection(true, false),
            KeyCode::Tab => self.move_selection(false, false),
            KeyCode::F(2) if matches!(self.selected, 1 | SVD | CHIP_PROFILE) => {
                self.picker = Some(Picker::resources(&self.document, self.selected, None)?);
            }
            KeyCode::F(2)
                if matches!(
                    self.selected,
                    0 | 1 | CHIP_PROFILE | ELF | SOURCE | LOG_DIR | SVD | CATALOGUE
                ) =>
            {
                self.open_browser()?;
            }
            KeyCode::Left | KeyCode::Right => self.cycle(key.code == KeyCode::Left)?,
            KeyCode::Enter
                if self.selected == CHIP
                    || (self.selected == CORES && !self.selection().chip.is_empty()) =>
            {
                self.devices = Some(devices::Devices::new(
                    self.selection(),
                    self.selected == CORES,
                )?);
            }
            KeyCode::Enter if self.selected == CORES => {}
            KeyCode::Enter if self.selected == CPU => {
                self.cpu_hint = None;
                self.picker = Some(Picker::cpus()?);
            }
            KeyCode::Enter if self.selected == CHANNELS => {
                self.channels = Some(channels::Channels::new(
                    &self.document.project()?,
                    self.document.raw.get("memory_access").is_some(),
                ))
            }
            KeyCode::Enter if self.selected == IMAGES => {
                self.symbol_images = Some(images::Images::from_document(&self.document)?);
            }
            KeyCode::Enter if matches!(self.selected, SOURCE_REMAP | ON_EXIT | PROBE) => {
                self.cycle(false)?
            }
            KeyCode::Enter if self.selected == ELF_PREFIX && self.field_enabled(ELF_PREFIX) => {
                self.open_mapping()?
            }
            KeyCode::Enter if self.selected < START && self.field_enabled(self.selected) => {
                let text = if matches!(self.selected, SVD | CHIP_PROFILE) {
                    let (section, key) = if self.selected == SVD {
                        ("program", "svd")
                    } else {
                        ("tools", "chip_profile")
                    };
                    self.document
                        .raw
                        .get(section)
                        .and_then(|p| p.get(key))
                        .and_then(toml::Value::as_str)
                        .unwrap_or_default()
                        .into()
                } else {
                    self.values()[self.selected].clone()
                };
                self.editor = Some(Editor::new(text))
            }
            KeyCode::Enter if self.selected == START => return self.start(),
            KeyCode::Enter if self.selected == SAVE => self.save_document()?,
            KeyCode::Enter if self.selected == WORKSPACE => self.workspace_requested = true,
            KeyCode::Enter if self.selected == EXIT => self.quit_requested = true,
            KeyCode::Esc => self.workspace_requested = true,
            _ => {}
        }
        Ok(None)
    }
    fn open_browser(&mut self) -> Result<(), String> {
        let value = self.values()[self.selected].clone();
        let base = if self.selected == 0 {
            &self.working_directory
        } else {
            self.document.base()
        };
        let path = match self.selected {
            1 => crate::bundled_tools::resolve_profile(Path::new(&value), base)?,
            SVD => self
                .document
                .project()
                .map(|p| p.program.svd)
                .unwrap_or(crate::bundled_tools::resolve_svd(Path::new(&value), base)?),
            CHIP_PROFILE => self
                .document
                .project()
                .ok()
                .and_then(|p| p.chip_profile_path)
                .unwrap_or_else(|| self.document.base().to_owned()),
            _ => absolute(base, Path::new(&value)),
        };
        self.browser = Some(Browser::open(
            if path.exists() {
                &path
            } else {
                self.document.base()
            },
            matches!(self.selected, 0 | 1 | CHIP_PROFILE | CATALOGUE),
            self.selected == LOG_DIR,
        )?);
        Ok(())
    }
    fn open_mapping(&mut self) -> Result<(), String> {
        let project = self.document.project()?;
        if !project.source_mapping_enabled() {
            return Err("Enable Source remap before selecting an ELF path prefix.".into());
        }
        self.mapping = Some(remap::Mapping::new(project));
        self.message = "Choose the ELF directory that corresponds to Source root. Enter applies; Esc keeps current settings.".into();
        Ok(())
    }
    fn mapping_action(&mut self, action: remap::Action) {
        match action {
            remap::Action::None => {}
            remap::Action::Cancel => {
                self.mapping = None;
            }
            remap::Action::Apply(candidate) => {
                self.document
                    .set("source_remap", "from", candidate.from.clone().into());
                self.document.set(
                    "source_remap",
                    "aliases",
                    toml::Value::Array(
                        candidate
                            .aliases
                            .into_iter()
                            .map(toml::Value::String)
                            .collect(),
                    ),
                );
                self.mapping = None;
                self.selected = ELF_PREFIX;
                self.message = format!(
                    "Selected {} -> Source root; {}/{} files found. Ctrl+S saves; Start applies.",
                    candidate.from, candidate.matched, candidate.files
                );
            }
        }
    }
    pub fn tick(&mut self) -> bool {
        self.mapping.as_mut().is_some_and(remap::Mapping::tick)
    }
    /// A background ELF scan is running and `tick` must poll for its result.
    pub fn scanning(&self) -> bool {
        self.mapping.as_ref().is_some_and(remap::Mapping::scanning)
    }
    fn open_projects(&mut self) -> Result<(), String> {
        let mut picker = Picker::projects(self.document.base())?;
        self.focus(0);
        if picker.choices.is_empty() {
            self.message = "No configuration TOML found here. Keep configuring this draft, or press F2 on Project to browse another file or directory.".into();
            self.picker = None;
        } else {
            picker.selected = picker
                .choices
                .iter()
                .position(
                    |choice| matches!(choice, Choice::Project(path) if path == &self.document.path),
                )
                .unwrap_or(0);
            self.picker = Some(picker);
        }
        Ok(())
    }
    fn apply_choice(&mut self) -> Result<(), String> {
        let Some(choice) = self.picker.as_ref().and_then(|p| p.choices.get(p.selected)) else {
            return Ok(());
        };
        if let Choice::BrowseResource { field } = choice {
            self.selected = *field;
            self.picker = None;
            return self.open_browser();
        }
        let selection = match choice {
            Choice::Cpu { .. } => CPU,
            Choice::Resource { field, .. } => *field,
            _ => 0,
        };
        let (document, message) = match choice {
            Choice::Project(path) => (
                Document::open(path)?,
                "Project loaded. All fields refreshed; review settings before Start.",
            ),
            Choice::Cpu { id, .. } => {
                let mut document = self.document.clone();
                document.select_register_cpu(id.as_deref());
                (
                    document,
                    "Register catalogue selection applied to draft. Start applies; Ctrl+S saves.",
                )
            }
            Choice::Resource {
                field,
                value,
                probe,
                ..
            } => {
                let mut document = self.document.clone();
                if *field == 1 {
                    document.select_profile(value.as_deref().unwrap_or_default());
                    if let Some(probe) = probe {
                        document.set("tools", "probe", probe.clone().into());
                    }
                } else if *field == CHIP_PROFILE {
                    document.select_chip_profile(value.as_deref());
                } else {
                    document.select_svd(value.as_deref())?;
                }
                (
                    document,
                    "Resource selected. Project settings retained; Ctrl+S saves. No hardware access.",
                )
            }
            Choice::BrowseResource { .. } => unreachable!(),
        };
        document.validate_draft()?;
        self.document = document;
        self.message = message.into();
        self.picker = None;
        self.editor = None;
        self.selected = selection;
        Ok(())
    }
    fn commit_editor(&mut self) -> Result<(), String> {
        if let Some(editor) = &self.editor {
            let value = editor.text.clone();
            self.set_value(&value)?;
            self.editor = None;
        }
        Ok(())
    }
    fn start(&mut self) -> Result<Option<Launch>, String> {
        self.commit_editor()?;
        self.invalidate_preview();
        let mut project = self.document.project()?;
        if project.source_mapping_enabled() && project.effective_source_maps().is_empty() {
            return Err(
                "Choose an ELF path prefix or disable Source remap before starting.".into(),
            );
        }
        project.prepare_workspace().map_err(|error| {
            if project.target.mode != "local"
                && project.target.endpoint.is_empty()
                && project.cores.is_empty()
            {
                format!("{error}. Select Tools / profile with a configured [target], or configure project [[cores]].")
            } else {
                error
            }
        })?;
        if !project.program.svd.as_os_str().is_empty() {
            // Validates and warms the shared parse the workspace uses next.
            crate::svd::Device::load_shared(&project.program.svd)?;
        }
        self.pending = true;
        self.message = "Closing the previous session and preparing the selected project...".into();
        Ok(Some(Launch {
            document: self.document.clone(),
        }))
    }
    pub fn mouse(&mut self, mouse: MouseEvent) -> Option<Launch> {
        self.pointer = Some((mouse.column, mouse.row).into());
        if mouse.kind == MouseEventKind::Moved {
            if self.main_form() && self.editor.is_none() && !self.pending {
                let at = (mouse.column, mouse.row).into();
                if let Some((_, field)) = self
                    .help_hits
                    .iter()
                    .find(|(rect, _)| rect.contains(at))
                    .copied()
                {
                    if let Some(hover) = &mut self.hover
                        && hover.field == field
                    {
                        hover.at = at;
                    } else {
                        self.hover = Some(help::Hover {
                            field,
                            at,
                            popup: help::Popup::new(LABELS[field], self.field_help_text(field)),
                        });
                    }
                } else {
                    self.hover = None;
                }
            } else {
                self.hover = None;
            }
            return None;
        }
        self.hover = None;
        if let Some(help) = &mut self.field_help {
            if help.mouse(mouse) {
                self.field_help = None;
            }
            return None;
        }
        if let Some(details) = &mut self.register_details {
            if details.mouse(mouse) {
                self.register_details = None;
            }
            return None;
        }
        // Exit must remain available even for an invalid editor or an open picker.
        if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && self
                .action_hits
                .iter()
                .any(|(rect, id)| *id == EXIT && rect.contains((mouse.column, mouse.row).into()))
        {
            self.quit_requested = true;
            return None;
        }
        if self.pending {
            return None;
        }
        if let Some(channels) = &mut self.channels {
            let action = channels.mouse(mouse);
            if let Err(error) = self.channel_action(action) {
                self.message = error;
            }
            return None;
        }
        if let Some(images) = &mut self.symbol_images {
            let action = images.mouse(mouse);
            if let Err(error) = self.image_action(action) {
                self.message = error;
            }
            return None;
        }
        if let Some(devices) = &mut self.devices {
            let action = devices.mouse(mouse);
            self.device_action(action);
            return None;
        }
        if let Some(mapping) = &mut self.mapping {
            let action = mapping.mouse(mouse);
            self.mapping_action(action);
            return None;
        }
        let point = (mouse.column, mouse.row).into();
        if self.browser.is_none() && self.picker.is_none() && self.field_scroll.mouse(mouse) {
            return None;
        }
        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            if self.row_hits.iter().any(|(rect, _)| rect.contains(point)) {
                let code = if mouse.kind == MouseEventKind::ScrollDown {
                    KeyCode::Down
                } else {
                    KeyCode::Up
                };
                return self.key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            return None;
        }
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return None;
        }
        if let Some((_, action)) = self
            .action_hits
            .iter()
            .find(|(rect, _)| rect.contains(point))
            .copied()
        {
            if self.browser.is_some() || self.picker.is_some() {
                return None;
            }
            self.browser = None;
            self.picker = None;
            if let Err(error) = self.commit_editor() {
                self.message = format!("Error: {error}");
                return None;
            }
            self.focus(action);
            return self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        if let Some((_, index)) = self
            .row_hits
            .iter()
            .find(|(rect, _)| rect.contains(point))
            .copied()
        {
            if let Some(picker) = &mut self.picker {
                picker.selected = index;
            } else if let Some(browser) = &mut self.browser {
                browser.selected = index;
            } else {
                if !self.field_enabled(index) {
                    return None;
                }
                if let Err(error) = self.commit_editor() {
                    self.message = format!("Error: {error}");
                    return None;
                }
                self.focus(index);
            }
            return self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        None
    }
    fn save_document(&mut self) -> Result<(), String> {
        self.invalidate_preview();
        self.document.save()?;
        self.message = format!("Saved {}", self.document.path.display());
        Ok(())
    }
    fn choose_path(&mut self, path: &Path) -> Result<(), String> {
        let resource = if matches!(self.selected, 1 | SVD) {
            let path = if self.selected == 1 && path.is_dir() {
                path.join("debug-env.toml")
            } else {
                path.to_owned()
            };
            crate::bundled_tools::reference(&path).filter(|r| {
                (self.selected == 1
                    && (r == crate::bundled_tools::PROFILE
                        || r == crate::bundled_tools::GENERIC_PROFILE))
                    || (self.selected == SVD && r.starts_with("builtin:svd/"))
            })
        } else {
            None
        };
        let value = if let Some(resource) = resource {
            resource
        } else if self.selected == 0 {
            portable_path(path)
        } else {
            relative_path(self.document.base(), path)
        };
        self.set_value(&value)?;
        self.browser = None;
        self.message = "Selected. Click Start or press Ctrl+R; Ctrl+S saves.".into();
        Ok(())
    }
    fn core_summary(project: &Result<Project, String>) -> String {
        match project {
            Ok(project) if project.cores.is_empty() => "Single core".into(),
            Ok(project) => format!(
                "Cores: {}",
                project
                    .cores
                    .iter()
                    .map(|core| core.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Err(_) => "Check Tools / profile".into(),
        }
    }
    fn main_form(&self) -> bool {
        self.browser.is_none()
            && self.picker.is_none()
            && self.mapping.is_none()
            && self.devices.is_none()
            && self.channels.is_none()
            && self.symbol_images.is_none()
            && self.register_details.is_none()
            && self.field_help.is_none()
    }
    pub(crate) fn clear_hover(&mut self) {
        self.hover = None;
        self.pointer = None;
    }
    fn help_text(&mut self) -> String {
        if let Some(devices) = &self.devices {
            return devices.help();
        }
        if let Some(mapping) = &self.mapping {
            return mapping.help();
        }
        if let Some(picker) = &self.picker {
            let choice = picker.choices.get(picker.selected);
            if let Some(Choice::Cpu { id, .. }) = choice {
                // The highlighted preset previews a different, uncommitted draft.
                // F1 still reloads the full catalogue independently.
                let id = id.clone();
                return self.cpu_hint(id);
            }
            if !matches!(self.selected, CPU | CATALOGUE) {
                return choice.map(Choice::description).unwrap_or_default();
            }
        }
        self.field_help_text(self.selected)
    }
    fn field_help_text(&mut self, field: usize) -> String {
        if matches!(field, CPU | CATALOGUE) {
            let preview = self
                .catalogue_preview()
                .map(|lines| {
                    lines
                        .iter()
                        .filter(|line| {
                            line.starts_with("Source:")
                                || line.starts_with("CPU:")
                                || line.starts_with("Warning:")
                                || line.starts_with("Architecture:")
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_else(|error| format!("Catalogue error: {error}"));
            return format!(
                "F1: catalogue details / support conditions\n{preview}\n{}: {}",
                LABELS[field], HINTS[field]
            );
        }
        match field {
            CHIP_PROFILE => format!("Chip config: Enter edits a custom path; F2 chooses Automatic or browses a file.\nResolved file: {}\nAutomatic follows Chip; custom selections stay fixed. Clear the path to restore Automatic.",
                self.form_preview().chip_file),
            1 => {
                let path = self.document.profile_path();
                format!("Tools / profile: builtin:arm-openocd or external. Enter edits; F2 selects.\nResolved file: {}\nBundled references follow the installed executable; Ctrl+S saves the project.",
                    path.map(|p| portable_path(&p)).unwrap_or_else(|e| e))
            }
            SVD => format!("SVD: Enter edits; F2 chooses a bundled or external file, Automatic or Disabled.\nResolved file: {}\nAutomatic follows the selected chip; an explicit SVD selection stays fixed.",
                self.form_preview().svd_file),
            WORKSPACE => "Return to the workspace without restarting. Draft edits apply on Start; use Save to keep them on disk.".into(),
            EXIT => "Exit DebugTUI without saving draft edits. Works even when configuration is incomplete or invalid.\nIf a session is active, normal disconnect and owned-process cleanup still run. Shortcut: Ctrl+Q.".into(),
            _ => format!("{}: {}", LABELS[field], HINTS[field]),
        }
    }
    pub fn draw(&mut self, f: &mut Frame) {
        self.action_hits.clear();
        self.row_hits.clear();
        self.help_hits.clear();
        self.field_scroll.clear_hits();
        if let Some(help) = &mut self.field_help {
            help.draw_details(f);
            return;
        }
        if let Some(mut details) = self.register_details.take() {
            let key = self.catalogue_preview_key();
            if !details.matches(&key) {
                let scroll = details.scroll;
                details = registers::Details::new(self.catalogue_preview(), key);
                details.scroll = scroll;
            }
            details.draw(f);
            self.register_details = Some(details);
            return;
        }
        if let Some(channels) = &mut self.channels {
            channels.pointer = self.pointer;
            channels.draw(f);
            return;
        }
        if let Some(images) = &mut self.symbol_images {
            images.draw(f);
            return;
        }
        let screen = f.area();
        f.render_widget(Block::default().style(theme::base()), screen);
        let width = screen.width.min(122);
        let height = screen.height.min(35);
        let area = Rect::new(
            screen.x + (screen.width - width) / 2,
            screen.y + (screen.height - height) / 2,
            width,
            height,
        );
        if area.width < 45 || area.height < 12 {
            f.render_widget(
                Paragraph::new(format!(
                    "DebugTUI v{}\nEnlarge terminal to at least 45 x 12.\nCtrl+Q exits.",
                    env!("CARGO_PKG_VERSION")
                )),
                area,
            );
            return;
        }
        let compact = area.width < 95;
        let actions = [
            (
                if compact {
                    "Start"
                } else {
                    "▶ Start debugging"
                },
                START,
            ),
            (
                if compact {
                    "Save config"
                } else {
                    "Save config · Ctrl+S"
                },
                SAVE,
            ),
            (if compact { "Back" } else { "← Workspace" }, WORKSPACE),
            (if compact { "Exit" } else { "Exit · Ctrl+Q" }, EXIT),
        ];
        let button_height = if area.height >= 30 { 3 } else { 1 };
        let mut action_rows = 1;
        let mut used = 1;
        for (label, _) in actions {
            let width = unicode_width::UnicodeWidthStr::width(label) as u16 + 2;
            if used + width > area.width {
                action_rows += 1;
                used = 1;
            }
            used += width + 1;
        }
        // Field help floats above the form. Only picker instructions reserve
        // a larger footer, independently of the selected choice's text.
        let help_height = if area.height < 20 || self.main_form() {
            1
        } else {
            5
        };
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Length(action_rows * button_height),
                Constraint::Min(3),
                Constraint::Length(help_height),
                Constraint::Length(if area.height < 20 { 1 } else { 2 }),
                Constraint::Length(if area.height < 20 { 1 } else { 2 }),
            ])
            .split_cached(area);
        let form = self.form_preview();
        f.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    format!(
                        " ◈ DebugTUI v{}  /  Launch setup",
                        env!("CARGO_PKG_VERSION")
                    ),
                    Style::default()
                        .fg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::raw(format!(
                    " Configure project settings; select tools via profile. {}",
                    form.summary
                )),
            ]),
            rows[0],
        );
        let mut x = rows[1].x + 1;
        let mut y = rows[1].y;
        for (label, action) in actions {
            let text = format!(" {label} ");
            let width = unicode_width::UnicodeWidthStr::width(text.as_str()) as u16;
            if x + width > rows[1].right() {
                x = rows[1].x + 1;
                y += button_height;
            }
            let hit = Rect::new(
                x,
                y,
                width.min(rows[1].right().saturating_sub(x)),
                button_height,
            );
            let enabled = action == EXIT
                || (!self.pending
                    && self.mapping.is_none()
                    && self.devices.is_none()
                    && self.browser.is_none()
                    && self.picker.is_none());
            let tone = if action == START {
                theme::GREEN
            } else if action == EXIT {
                theme::RED
            } else {
                theme::TEXT
            };
            let style = theme::control(
                enabled,
                self.selected == action,
                self.pointer.is_some_and(|p| hit.contains(p)),
                tone,
            );
            theme::button(f, hit, label, style);
            self.action_hits.push((hit, action));
            x += width + 1;
        }
        if let Some(devices) = &mut self.devices {
            devices.pointer = self.pointer;
            devices.draw(f, rows[2]);
            f.render_widget(
                Paragraph::new(devices.help())
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(theme::MUTED)),
                rows[3],
            );
        } else if let Some(mapping) = &mut self.mapping {
            mapping.pointer = self.pointer;
            mapping.draw(f, rows[2]);
            f.render_widget(
                Paragraph::new(mapping.help())
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(theme::MUTED)),
                rows[3],
            );
        } else if let Some(picker) = &self.picker {
            let block = theme::card(format!("  {}  ", picker.title), true);
            let inner = block.inner(rows[2]);
            f.render_widget(block, rows[2]);
            let start = picker
                .selected
                .saturating_sub((inner.height as usize).saturating_sub(1));
            let lines = picker
                .choices
                .iter()
                .enumerate()
                .skip(start)
                .take(inner.height as usize)
                .map(|(i, choice)| {
                    Line::styled(
                        format!(
                            " {} {}",
                            if i == picker.selected { "›" } else { " " },
                            visible_tail(&choice.label(), inner.width.saturating_sub(4) as usize)
                        ),
                        theme::row(
                            i == picker.selected,
                            self.pointer.is_some_and(|p| {
                                Rect::new(inner.x, inner.y + (i - start) as u16, inner.width, 1)
                                    .contains(p)
                            }),
                        ),
                    )
                })
                .collect();
            theme::lines(f, lines, inner);
            self.row_hits.extend(
                (start..picker.choices.len())
                    .take(inner.height as usize)
                    .enumerate()
                    .map(|(row, index)| {
                        (
                            Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
                            index,
                        )
                    }),
            );
            f.render_widget(
                Paragraph::new(self.help_text())
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(theme::MUTED)),
                rows[3],
            );
        } else if let Some(browser) = &self.browser {
            let height = rows[2].height.saturating_sub(2) as usize;
            let start = browser.selected.saturating_sub(height.saturating_sub(1));
            let lines = browser
                .entries
                .iter()
                .enumerate()
                .skip(start)
                .map(|(i, p)| {
                    let name = if Some(p.as_path()) == browser.directory.parent() {
                        "..".into()
                    } else {
                        p.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    };
                    Line::styled(
                        format!(
                            "{} {} {name}",
                            if i == browser.selected { "›" } else { " " },
                            if p.is_dir() { "▸ dir " } else { "· file" }
                        ),
                        theme::row(
                            i == browser.selected,
                            self.pointer.is_some_and(|p| {
                                Rect::new(
                                    rows[2].x + 1,
                                    rows[2].y + 1 + (i - start) as u16,
                                    rows[2].width.saturating_sub(2),
                                    1,
                                )
                                .contains(p)
                            }),
                        ),
                    )
                })
                .collect::<Vec<_>>();
            let block = theme::card(
                format!(
                    "  {} / {}  ",
                    if browser.directories_only {
                        "Folders"
                    } else {
                        "Files"
                    },
                    portable_path(&browser.directory)
                ),
                true,
            );
            let inner = block.inner(rows[2]);
            f.render_widget(block, rows[2]);
            theme::lines(f, lines, inner);
            self.row_hits.extend(
                (start..browser.entries.len())
                    .take(inner.height as usize)
                    .enumerate()
                    .map(|(row, index)| {
                        (
                            Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
                            index,
                        )
                    }),
            );
            let hint = if browser.directories_only {
                " Enter: open folder   Space: select current folder\n Backspace: parent   Esc: cancel"
            } else {
                " Enter: open directory / select file   Space: select current directory\n Backspace: parent   Esc: cancel"
            };
            f.render_widget(Paragraph::new(hint).wrap(Wrap { trim: false }), rows[3]);
        } else {
            let block = theme::card(
                if self.document.path.is_file() {
                    "  ◇  Project configuration  "
                } else {
                    "  ◇  New project / unsaved draft  "
                },
                true,
            );
            self.field_scroll
                .layout(block.inner(rows[2]), START, self.selected);
            let inner = self.field_scroll.rect;
            let start = self.field_scroll.top;
            f.render_widget(block, rows[2]);
            let values = &form.values;
            let prefix_enabled = form.prefix_enabled;
            let cores_enabled = form.cores_enabled;
            let chip_required = cores_enabled || form.supports_probe;
            let profile_required = !values[1].is_empty() || self.document.raw_tools_missing();
            let prefix_required = prefix_enabled
                && self
                    .document
                    .raw
                    .get("source_map")
                    .and_then(toml::Value::as_array)
                    .is_none_or(Vec::is_empty);
            let lines = LABELS
                .iter()
                .enumerate()
                .take(START)
                .skip(start)
                .map(|(i, label)| {
                    let enabled =
                        (i != ELF_PREFIX || prefix_enabled) && (i != CORES || cores_enabled);
                    let selected = enabled && i == self.selected;
                    let required = match i {
                        0 | ELF => true,
                        1 => profile_required,
                        CHIP | CORES => chip_required,
                        ELF_PREFIX => prefix_required,
                        _ => false,
                    };
                    let value = if i == self.selected {
                        self.editor
                            .as_ref()
                            .map(|e| e.text.as_str())
                            .unwrap_or(&values[i])
                    } else {
                        &values[i]
                    };
                    let shown = if value.is_empty() {
                        match i {
                            1 => "(select debug-env.toml; legacy tools supported)",
                            CHIP => "(Legacy; Enter: choose / add chip)",
                            ELF => "(select ELF for source debugging)",
                            BUILD => "(optional; no build command)",
                            DOWNLOAD => "(optional; uses profile download)",
                            LOG_DIR => "(not set)",
                            SVD => "(optional; no peripheral descriptions)",
                            _ => "(not set)",
                        }
                    } else {
                        value
                    };
                    let prefix = format!("{} {label:<18} ", if selected { "›" } else { " " });
                    let available =
                        inner
                            .width
                            .saturating_sub(
                                unicode_width::UnicodeWidthStr::width(prefix.as_str()) as u16
                            ) as usize;
                    let shown = if let Some(e) = &self.editor
                        && i == self.selected
                    {
                        let before = &e.text[..e.cursor];
                        let tail: String = before
                            .chars()
                            .rev()
                            .take(available.saturating_sub(1) / 2)
                            .collect::<String>()
                            .chars()
                            .rev()
                            .collect();
                        format!("{tail}▏{}", &e.text[e.cursor..])
                    } else {
                        visible_tail(shown, available)
                    };
                    // Required labels stay red when focused; the background
                    // and stronger weight still identify keyboard focus.
                    Line::from(vec![
                        Span::styled(
                            prefix,
                            Style::default()
                                .fg(if !enabled {
                                    theme::DIM
                                } else if required {
                                    theme::RED
                                } else if selected {
                                    theme::ACCENT
                                } else {
                                    theme::MUTED
                                })
                                .add_modifier(if selected {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            shown,
                            Style::default().fg(if enabled { theme::TEXT } else { theme::DIM }),
                        ),
                    ])
                    .style(theme::row(
                        selected,
                        enabled
                            && self.pointer.is_some_and(|p| {
                                Rect::new(inner.x, inner.y + (i - start) as u16, inner.width, 1)
                                    .contains(p)
                            }),
                    ))
                })
                .collect::<Vec<_>>();
            theme::lines(f, lines, inner);
            self.field_scroll.draw(f);
            // Short terminals scroll the field list; say how many fields are
            // out of view on the card's own border instead of hiding them.
            let shown = (inner.height as usize).min(START - start);
            for (count, y, arrow) in [
                (start, rows[2].y, "▲"),
                (
                    START - start - shown,
                    rows[2].bottom().saturating_sub(1),
                    "▼",
                ),
            ] {
                let label = format!(" {arrow} {count} more ");
                let width = unicode_width::UnicodeWidthStr::width(label.as_str()) as u16;
                if count > 0 && rows[2].width > width + 4 {
                    f.render_widget(
                        Paragraph::new(label).style(Style::default().fg(theme::ACCENT)),
                        Rect::new(rows[2].right() - width - 2, y, width, 1),
                    );
                }
            }
            self.row_hits.extend(
                (start..START)
                    .take(inner.height as usize)
                    .enumerate()
                    .filter(|(_, index)| {
                        (*index != ELF_PREFIX || prefix_enabled)
                            && (*index != CORES || cores_enabled)
                    })
                    .map(|(row, index)| {
                        (
                            Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
                            index,
                        )
                    }),
            );
            self.help_hits
                .extend((start..START).take(inner.height as usize).enumerate().map(
                    |(row, index)| {
                        (
                            Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
                            index,
                        )
                    },
                ));
            f.render_widget(
                Paragraph::new(if area.width < 70 {
                    "Red: required; ELF: source debugging."
                } else {
                    "Red: required settings; ELF is required for source debugging."
                })
                .wrap(Wrap { trim: false })
                .style(Style::default().fg(theme::RED)),
                rows[3],
            );
        }
        f.render_widget(
            Paragraph::new(format!(" {}", self.message))
                .wrap(Wrap { trim: false })
                .style(Style::default().fg(if self.message.starts_with("Error") {
                    theme::RED
                } else {
                    theme::GREEN
                })),
            rows[4],
        );
        f.render_widget(Paragraph::new(if self.mapping.is_some() {
            " Up/Down / click: select  Left/Right: parent/child\n Enter: apply  R: rescan  Esc: cancel  Ctrl+Q: exit"
        } else if self.picker.is_some() {
            " Up/Down: select  Enter / click: apply  Esc: cancel\n F2: browse files  F3: configurations  Ctrl+Q: exit"
        } else if self.editor.is_some() {
            " Enter: apply  Esc: cancel  Ctrl+U: clear\n Ctrl+R / F5: apply and start  Ctrl+S: apply and save"
        } else if area.width < 70 {
            " ↑↓: fields  F1: help  Enter: edit\n F5: start  Ctrl+S: save  Ctrl+Q: exit"
        } else {
            " ↑↓: fields  Tab: all  F1: help  Enter: choose / edit  F2: browse  F3: configurations\n F5: start  Ctrl+S: save  Esc: workspace  Ctrl+Q: exit"
        }).style(Style::default().fg(theme::MUTED)), rows[5]);
        if self.main_form()
            && self.editor.is_none()
            && let Some(hover) = &mut self.hover
        {
            if self
                .help_hits
                .iter()
                .any(|(rect, field)| *field == hover.field && rect.contains(hover.at))
            {
                hover.popup.draw_hover(f, hover.at);
            } else {
                self.hover = None;
            }
        } else {
            self.hover = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    pub(super) struct Fixture(pub(super) PathBuf);
    impl Fixture {
        pub(super) fn new() -> Self {
            let root = env::temp_dir().join(format!(
                "debugtui-launch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("tools")).unwrap();
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    pub(super) fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn setup_action_hover_keeps_focus_and_draft_and_does_not_launch() {
        let fixture = Fixture::new();
        for (w, h) in [(45, 12), (80, 24), (120, 36)] {
            let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| setup.draw(f)).unwrap();
            let hit = setup
                .action_hits
                .iter()
                .find(|(_, id)| *id == SAVE)
                .unwrap()
                .0;
            let selected = setup.selected;
            let draft = setup.document.raw.clone();
            assert!(
                setup
                    .mouse(MouseEvent {
                        kind: MouseEventKind::Moved,
                        column: hit.x + 1,
                        row: hit.y + hit.height / 2,
                        modifiers: KeyModifiers::NONE
                    })
                    .is_none()
            );
            terminal.draw(|f| setup.draw(f)).unwrap();
            assert_eq!(
                terminal.backend().buffer()[(hit.x + 1, hit.y + hit.height / 2)].bg,
                theme::BUTTON_HOVER
            );
            assert_eq!(setup.selected, selected);
            assert_eq!(setup.document.raw, draft);
            assert!(!setup.workspace_requested && !setup.quit_requested);
            if let Ok(root) = env::var("DEBUGTUI_RENDER_DIR") {
                fs::create_dir_all(&root).unwrap();
                crate::ui::visual_tests::capture_buffer(
                    Path::new(&root),
                    &format!("audit-setup-hover-{w}x{h}"),
                    terminal.backend().buffer(),
                );
            }
            setup.clear_hover();
            terminal.draw(|f| setup.draw(f)).unwrap();
            assert_eq!(
                terminal.backend().buffer()[(hit.x + 1, hit.y + hit.height / 2)].bg,
                theme::BUTTON
            );
        }
    }

    #[test]
    fn new_project_logging_starts_disabled_and_toggle_edit_save_round_trip() {
        let fixture = Fixture::new();
        let document = Document::startup(&fixture.0, true).unwrap();
        assert!(document.raw["session"].get("log_dir").is_none());
        let mut setup = Setup::new(document);
        setup.selected = LOG_DIR;
        assert!(setup.values()[LOG_DIR].is_empty());
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("Log directory      (not set)"));

        setup.key(key(KeyCode::Right));
        assert_eq!(setup.values()[LOG_DIR], "debug-logs");
        assert!(!fixture.0.join("debug-logs").exists());
        setup.save_document().unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        setup.selected = LOG_DIR;
        assert_eq!(setup.values()[LOG_DIR], "debug-logs");
        setup.key(key(KeyCode::Left));
        assert!(setup.values()[LOG_DIR].is_empty());
        setup.key(key(KeyCode::Enter));
        assert!(setup.editor.as_ref().unwrap().text.is_empty());
        setup.paste("日志 folder/nested");
        setup.key(key(KeyCode::Enter));
        assert_eq!(setup.values()[LOG_DIR], "日志 folder/nested");
        setup.save_document().unwrap();
        let saved = Document::open(&fixture.0).unwrap();
        assert_eq!(
            saved.raw["session"]["log_dir"].as_str(),
            Some("日志 folder/nested")
        );
        assert!(!fixture.0.join("日志 folder").exists());
        setup.key(key(KeyCode::Enter));
        setup.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        setup.key(key(KeyCode::Enter));
        setup.save_document().unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        setup.selected = LOG_DIR;
        assert!(setup.values()[LOG_DIR].is_empty());
        assert_eq!(setup.document.raw["session"]["log_dir"].as_str(), Some(""));
        // Re-enabling always offers the standard folder, even after a custom path.
        setup.key(key(KeyCode::Left));
        assert_eq!(setup.values()[LOG_DIR], "debug-logs");
    }

    #[test]
    fn disabling_logging_overrides_inherited_paths_and_preserves_existing_projects() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("tools/debug-env.toml");
        let profile_text = "[session]\nlog_dir='profile-logs'\ntimeout_ms=12345\n";
        fs::write(&profile, profile_text).unwrap();
        let path = fixture.0.join("debug.toml");
        let project_text = "version=2\nwatch=['counter']\n[tools]\nprofile='tools/debug-env.toml'\n[session]\non_exit='resume'\nlog_dir='existing-logs'\n";
        fs::write(&path, project_text).unwrap();
        let mut setup = Setup::new(Document::open(&path).unwrap());
        setup.selected = LOG_DIR;
        assert_eq!(setup.values()[LOG_DIR], "existing-logs");
        assert_eq!(fs::read_to_string(&path).unwrap(), project_text);
        setup.key(key(KeyCode::Right));
        assert!(setup.document.project().unwrap().session.log_dir.is_none());
        setup.save_document().unwrap();
        let saved = Document::open(&path).unwrap();
        let project = saved.project().unwrap();
        assert!(project.session.log_dir.is_none());
        assert_eq!(project.session.timeout_ms, 12345);
        assert_eq!(project.session.on_exit, "resume");
        assert_eq!(project.watch, vec!["counter"]);
        assert_eq!(fs::read_to_string(&profile).unwrap(), profile_text);
        // Missing still inherits a configured profile; only explicit empty disables it.
        let mut inherited = saved;
        inherited.raw["session"]
            .as_table_mut()
            .unwrap()
            .remove("log_dir");
        let mut setup = Setup::new(inherited);
        setup.selected = LOG_DIR;
        assert_eq!(setup.values()[LOG_DIR], "profile-logs");
        setup.set_value("").unwrap();
        assert!(setup.document.project().unwrap().session.log_dir.is_none());
    }

    #[test]
    fn log_folder_browser_filters_files_cancels_and_selects_relative_unicode_directories() {
        let fixture = Fixture::new();
        let folder = fixture.0.join("日志 folder");
        fs::create_dir_all(folder.join("nested")).unwrap();
        let folder = fs::canonicalize(folder).unwrap();
        fs::write(folder.join("not-a-directory.txt"), "fixture").unwrap();
        fs::write(fixture.0.join("file.toml"), "version=2").unwrap();
        fs::write(fixture.0.join("debug.toml"), "version=2").unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        setup.selected = LOG_DIR;
        setup.key(key(KeyCode::F(2)));
        let browser = setup.browser.as_ref().unwrap();
        assert!(browser.directories_only);
        assert!(browser.entries.iter().all(|p| p.is_dir()));
        setup.key(key(KeyCode::Esc));
        assert!(setup.values()[LOG_DIR].is_empty());
        assert!(setup.set_value("file.toml").unwrap_err().contains("folder"));
        assert!(setup.values()[LOG_DIR].is_empty());
        setup.key(key(KeyCode::F(2)));
        let browser = setup.browser.as_mut().unwrap();
        browser.selected = browser.entries.iter().position(|p| p == &folder).unwrap();
        setup.key(key(KeyCode::Enter));
        assert_eq!(setup.browser.as_ref().unwrap().directory, folder);
        assert!(setup.browser.as_ref().unwrap().directories_only);
        assert!(
            setup
                .browser
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .all(|p| p.is_dir())
        );
        setup.key(key(KeyCode::Backspace));
        assert!(setup.browser.as_ref().unwrap().directories_only);
        setup.key(key(KeyCode::Esc));
        setup.key(key(KeyCode::Enter));
        setup.paste("日志 folder/nested");
        setup.key(key(KeyCode::F(2)));
        assert!(setup.editor.is_none());
        assert_eq!(
            setup.browser.as_ref().unwrap().directory,
            folder.join("nested")
        );
        setup.key(key(KeyCode::Backspace));
        setup.key(key(KeyCode::Char(' ')));
        assert!(setup.browser.is_none());
        assert_eq!(setup.values()[LOG_DIR], "日志 folder");
        setup.save_document().unwrap();
        let saved = Document::open(&fixture.0).unwrap();
        assert_eq!(saved.project().unwrap().session.log_dir, Some(folder));
    }

    #[test]
    fn cpu_choice_and_catalogue_browsing_are_drafts_preserve_profiles_and_show_the_source() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("tools/debug-env.toml");
        fs::write(&profile, "[registers]\ncatalogue='preset.toml'\n").unwrap();
        fs::write(
            fixture.0.join("tools/preset.toml"),
            include_str!("../profiles/registers/cortex-m4.toml"),
        )
        .unwrap();
        fs::write(
            fixture.0.join("r52.toml"),
            include_str!("../profiles/registers/cortex-r52.toml"),
        )
        .unwrap();
        let before = fs::read(&profile).unwrap();
        let mut document = Document::empty(fixture.0.join("debug.toml"));
        document.environment("tools/debug-env.toml");
        let mut setup = Setup::new(document);
        setup.selected = CPU;
        assert!(setup.help_text().contains("preset.toml"));
        setup.key(key(KeyCode::Enter));
        assert!(setup.picker.is_some());
        setup.key(key(KeyCode::Esc));
        assert!(
            setup
                .document
                .project()
                .unwrap()
                .registers
                .catalogue
                .ends_with("tools/preset.toml")
        );
        setup.key(key(KeyCode::Enter));
        setup.picker.as_mut().unwrap().selected = 1;
        setup.key(key(KeyCode::Enter));
        assert!(
            setup
                .document
                .project()
                .unwrap()
                .registers
                .load()
                .unwrap()
                .is_none()
        );
        assert!(setup.help_text().contains("Source: GDB target description"));
        assert!(!setup.document.path.exists());
        setup.selected = CATALOGUE;
        setup.open_browser().unwrap();
        assert!(setup.browser.as_ref().unwrap().toml_only);
        setup.choose_path(&fixture.0.join("r52.toml")).unwrap();
        assert_eq!(
            setup.document.raw["registers"]["catalogue"].as_str(),
            Some("r52.toml")
        );
        assert!(setup.help_text().contains("CPU: cortex-r52"));
        setup.save_document().unwrap();
        let reloaded = Document::open(&setup.document.path).unwrap();
        assert_eq!(
            reloaded
                .project()
                .unwrap()
                .registers
                .load()
                .unwrap()
                .unwrap()
                .0
                .cpu,
            "cortex-r52"
        );
        assert_eq!(fs::read(&profile).unwrap(), before);
    }

    #[test]
    fn generic_choice_preserves_existing_project_core_routes_and_can_return_to_chip_defaults() {
        let fixture = Fixture::new();
        let mut document = Document::empty(fixture.0.join("debug.toml"));
        document.raw = toml::from_str("version=3\n[debug]\nchip='stm32f429'\ncores=[0]\n[tools]\nprofile='builtin:arm-openocd'\nprobe='cmsis-dap'\n[program]\nelf='firmware.elf'\n[[memory_access]]\nid='core-tcl'\ncores=['core.0']\ntcl_endpoint='localhost:6666'\ntarget='stm32f4x.cpu'\nwhile_running=false\n").unwrap();
        let mut setup = Setup::new(document);
        setup.device_action(devices::Action::Generic);
        let p = setup.document.project().unwrap();
        assert!(p.registers.load().unwrap().is_none());
        assert!(p.service.is_none());
        assert_eq!(p.cores[0].name, "core.0");
        assert_eq!(p.memory_access[0].cores, ["core.0"]);
        assert!(p.program.elf.ends_with("firmware.elf"));
        assert!(setup.document.raw["tools"].get("probe").is_none());
        assert!(!setup.document.path.exists());
        setup.document.select_profile(crate::bundled_tools::PROFILE);
        setup.document.select_register_cpu(None);
        let p = setup.document.project().unwrap();
        assert!(p.registers.catalogue.ends_with("stm32f429.toml"));
        assert_eq!(p.registers.load().unwrap().unwrap().0.registers.len(), 617);
    }

    #[test]
    fn memory_channel_edit_cancel_and_save_preserve_the_inherited_tools_file() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("tools/debug-env.toml");
        fs::write(&profile, "[[memory_access]]\nid='bus'\nlabel='Debug AP'\ntcl_endpoint='localhost:6666'\ntarget='bus0'\nwhile_running=true\n").unwrap();
        let before = fs::read(&profile).unwrap();
        let mut document = Document::empty(fixture.0.join("debug.toml"));
        document.environment("tools/debug-env.toml");
        let mut setup = Setup::new(document);
        setup.selected = CHANNELS;
        setup.key(key(KeyCode::Enter));
        setup.key(key(KeyCode::Tab));
        setup.key(key(KeyCode::Enter));
        setup.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        setup.paste("discarded-id");
        setup.key(key(KeyCode::Enter));
        setup.key(key(KeyCode::Esc));
        assert!(setup.channels.is_none());
        assert_eq!(setup.document.project().unwrap().memory_access[0].id, "bus");
        assert!(setup.document.raw.get("memory_access").is_none());
        setup.key(key(KeyCode::Enter));
        for _ in 0..3 {
            setup.key(key(KeyCode::Tab));
        }
        setup.key(key(KeyCode::Enter));
        setup.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        setup.paste("127.0.0.1:7777");
        setup.key(key(KeyCode::Enter));
        setup.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(setup.channels.is_none());
        assert!(!setup.document.path.exists());
        assert_eq!(
            setup.document.project().unwrap().memory_access[0].tcl_endpoint,
            "127.0.0.1:7777"
        );
        setup.save_document().unwrap();
        assert_eq!(
            Document::open(&setup.document.path)
                .unwrap()
                .project()
                .unwrap()
                .memory_access[0]
                .target,
            "bus0"
        );
        assert_eq!(fs::read(&profile).unwrap(), before);
    }

    #[test]
    fn source_remap_toggle_selection_round_trip_and_source_root_changes() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("local/src")).unwrap();
        fs::write(
            fixture.0.join("local/src/main.c"),
            "int main(void) { return 0; }",
        )
        .unwrap();
        let mut document = Document::open(&fixture.0).unwrap();
        document.raw = toml::from_str("version=2\nwatch=['counter']\n[[source_map]]\nfrom='/legacy'\nto='local'\n[program]\nsource_root='local'\n[target]\nmode='local'\n").unwrap();
        let mut setup = Setup::new(document);
        assert!(setup.document.project().unwrap().source_mapping_enabled());
        setup.selected = SOURCE_REMAP;
        setup.key(key(KeyCode::Enter));
        assert!(!setup.document.project().unwrap().source_mapping_enabled());
        assert!(
            setup
                .document
                .project()
                .unwrap()
                .source_path("/legacy/src/main.c")
                .is_none()
        );
        setup.key(key(KeyCode::Enter));
        assert!(setup.mapping.is_some()); // Missing ELF is an actionable scan error, not a crash.
        setup.key(key(KeyCode::F(5))); // A modal cannot accidentally start hardware.
        assert!(!setup.pending);
        setup.key(key(KeyCode::Esc));
        setup.mapping_action(remap::Action::Apply(crate::source::Candidate {
            from: "C:/ci/project".into(),
            aliases: vec![r"C:\ci/project".into()],
            files: 1,
            matched: 1,
            samples: vec![],
        }));
        setup.save_document().unwrap();
        let project = Project::load(&setup.document.path).unwrap();
        assert_eq!(project.watch, ["counter"]);
        assert_eq!(project.source_map.len(), 1);
        for name in [
            "C:/ci/project/src/main.c",
            r"C:\ci\project\src\main.c",
            r"C:\ci/project\src/main.c",
        ] {
            assert_eq!(
                project.source_path(name).unwrap(),
                fs::canonicalize(fixture.0.join("local/src/main.c")).unwrap()
            );
        }
        assert!(
            project
                .source_path("C:/ci/project-other/src/main.c")
                .is_none()
        );
        fs::create_dir_all(fixture.0.join("relocated/src")).unwrap();
        fs::copy(
            fixture.0.join("local/src/main.c"),
            fixture.0.join("relocated/src/main.c"),
        )
        .unwrap();
        setup.selected = SOURCE;
        setup.set_value("relocated").unwrap();
        let project = setup.document.project().unwrap();
        assert_eq!(
            project.source_path("C:/ci/project/src/main.c").unwrap(),
            fs::canonicalize(fixture.0.join("relocated/src/main.c")).unwrap()
        );
        assert_eq!(
            project.source_path("/legacy/src/main.c").unwrap(),
            fs::canonicalize(fixture.0.join("local/src/main.c")).unwrap()
        );
        setup.selected = SOURCE_REMAP;
        setup.key(key(KeyCode::Enter));
        setup.save_document().unwrap();
        let project = Project::load(&setup.document.path).unwrap();
        assert!(project.effective_source_maps().is_empty());
        assert_eq!(project.source_remap.from, "C:/ci/project");
        assert_eq!(project.source_map.len(), 1);
    }

    #[test]
    fn disabled_elf_prefix_is_dimmed_and_ignored_by_keyboard_and_mouse() {
        let fixture = Fixture::new();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let buffer = terminal.backend().buffer();
        let lines: Vec<String> = buffer
            .content
            .chunks(120)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect();
        let row = |label: &str| lines.iter().position(|line| line.contains(label)).unwrap();
        assert!(row("SVD file") < row("Source remap"));
        assert_eq!(row("Source remap") + 1, row("ELF path prefix"));
        assert!(!lines.iter().any(|line| line.contains("Save to project")));
        assert!(lines.iter().any(|line| line.contains("Save config")));
        let y = row("ELF path prefix");
        assert!(lines[y].contains("(Enter: choose ELF directory to map to Source root)"));
        let x = lines[y].find("ELF path prefix").unwrap();
        assert_eq!(buffer.content[y * 120 + x].fg, theme::DIM);
        assert!(setup.row_hits.iter().all(|(_, id)| *id != ELF_PREFIX));
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x as u16,
            row: y as u16,
            modifiers: KeyModifiers::NONE,
        };
        let before = setup.document.raw.clone();
        let message = setup.message.clone();
        assert!(setup.mouse(click).is_none());
        assert_eq!(setup.selected, 0);
        assert_eq!(setup.message, message);
        setup.selected = SOURCE_REMAP;
        setup.key(key(KeyCode::Down));
        assert_eq!(setup.selected, CPU);
        setup.selected = SOURCE_REMAP;
        setup.key(key(KeyCode::Tab));
        assert_eq!(setup.selected, CPU);
        setup.key(key(KeyCode::Up));
        assert_eq!(setup.selected, SOURCE_REMAP);
        setup.selected = START;
        setup.key(key(KeyCode::BackTab));
        assert_eq!(setup.selected, IMAGES);
        let message = setup.message.clone();
        // Even a stale selection or mouse hit cannot open or edit a disabled field.
        setup
            .row_hits
            .push((Rect::new(x as u16, y as u16, 1, 1), ELF_PREFIX));
        setup.mouse(click);
        assert_eq!(setup.selected, IMAGES);
        setup.selected = ELF_PREFIX;
        for code in [KeyCode::Enter, KeyCode::F(2), KeyCode::Left, KeyCode::Right] {
            setup.key(key(code));
        }
        assert!(setup.editor.is_none() && setup.mapping.is_none() && setup.browser.is_none());
        assert_eq!(setup.message, message);
        assert_eq!(setup.document.raw, before);

        setup.selected = SOURCE_REMAP;
        setup.key(key(KeyCode::Enter));
        setup.key(key(KeyCode::Esc));
        setup.key(key(KeyCode::Down));
        assert_eq!(setup.selected, ELF_PREFIX);
        terminal.draw(|f| setup.draw(f)).unwrap();
        assert!(setup.row_hits.iter().any(|(_, id)| *id == ELF_PREFIX));
        assert_ne!(
            terminal.backend().buffer().content[y * 120 + x].fg,
            theme::DIM
        );
        setup.mouse(click);
        assert!(setup.mapping.is_some());
    }

    #[test]
    fn source_remap_error_modal_renders_cancels_and_never_launches() {
        let fixture = Fixture::new();
        for (width, height) in [(45, 12), (80, 24), (120, 36)] {
            let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
            setup.selected = SOURCE_REMAP;
            setup.key(key(KeyCode::Enter));
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| setup.draw(f)).unwrap();
            assert!(setup.mapping.is_some());
            setup.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
            assert!(!setup.document.path.exists());
            setup.key(key(KeyCode::F(3)));
            assert!(setup.mapping.is_some());
            setup.key(key(KeyCode::Esc));
            assert!(setup.mapping.is_none());
            assert!(setup.key(key(KeyCode::F(5))).is_none());
            assert!(setup.message.contains("Choose an ELF path prefix"));
            assert!(!setup.pending);
        }
    }

    #[test]
    fn project_local_profile_stays_relative_and_preserves_project_settings() {
        let fixture = Fixture::new();
        fs::write(
            fixture.0.join("tools/debug-env.toml"),
            "[gdb]\nexecutable='./gdb.exe'\n[target]\nendpoint='localhost:3333'\n",
        )
        .unwrap();
        let mut doc = Document::open(&fixture.0).unwrap();
        assert!(doc.discovered);
        let project = doc.project().unwrap();
        assert!(project.gdb.executable.ends_with("tools/gdb.exe"));
        doc.set_path("program", "elf", &fixture.0.join("app.elf"));
        doc.save().unwrap();
        let text = fs::read_to_string(&doc.path).unwrap();
        assert!(text.contains("./tools/debug-env.toml"));
        assert!(text.contains("app.elf"));
        assert!(!text.contains("executable"));
        assert!(!text.contains("debugtui-launch-"));
        // The running session can save its preferences before a project switch.
        project
            .save_preferences(vec!["counter".into()], vec!["main".into()])
            .unwrap();
        doc.set("target", "endpoint", "localhost:4444".into());
        doc.save().unwrap();
        let p = Project::load(&doc.path).unwrap();
        assert_eq!(p.watch, ["counter"]);
        assert_eq!(p.breakpoints, [crate::config::BreakpointSpec::from("main")]);
        assert_eq!(p.target.endpoint, "localhost:4444");
        // Unrelated external edits must not be overwritten by the form.
        fs::write(&doc.path, "version=2\nwatch=['changed']\n").unwrap();
        assert!(doc.save().unwrap_err().contains("changed on disk"));
    }

    #[test]
    fn setup_browses_project_selects_profile_and_returns_launch() {
        let fixture = Fixture::new();
        let doc = Document::open(&fixture.0).unwrap();
        let mut setup = Setup::new(doc);
        setup.selected = 0;
        setup.key(key(KeyCode::F(2)));
        assert!(setup.browser.is_some());
        setup.key(key(KeyCode::Char(' '))); // select current directory
        assert!(setup.browser.is_none());
        assert!(setup.key(key(KeyCode::F(5))).is_none());
        assert!(setup.message.starts_with("Error")); // no endpoint
        fs::write(
            fixture.0.join("debug-env.toml"),
            "[target]\nendpoint='localhost:3333'\n",
        )
        .unwrap();
        setup.selected = 1;
        setup.key(key(KeyCode::Enter));
        setup.paste("debug-env.toml");
        setup.key(key(KeyCode::Enter));
        let launch = setup.key(key(KeyCode::F(5))).unwrap();
        assert_eq!(
            launch.document.project().unwrap().target.endpoint,
            "localhost:3333"
        );
        assert!(!setup.document.path.exists()); // selecting / starting does not write early
    }

    #[test]
    fn svd_field_browses_saves_relative_and_clears_without_changing_tools() {
        let root = std::env::temp_dir().join(format!("debugtui-svd-{}", std::process::id()));
        fs::create_dir_all(root.join("chip")).unwrap();
        fs::write(
            root.join("chip/test.svd"),
            include_str!("../tests/fixtures/peripherals.svd"),
        )
        .unwrap();
        let mut setup = Setup::new(Document::empty(root.join("debug.toml")));
        setup.document.set("target", "mode", "local".into());
        setup.selected = SVD;
        setup.key(key(KeyCode::F(2)));
        assert!(setup.picker.is_some());
        setup.key(key(KeyCode::F(2)));
        assert!(setup.browser.is_some());
        setup.key(key(KeyCode::Esc));
        setup.choose_path(&root.join("chip/test.svd")).unwrap();
        setup.save_document().unwrap();
        let saved = Document::open(&root).unwrap();
        assert_eq!(saved.raw["program"]["svd"].as_str(), Some("chip/test.svd"));
        assert_eq!(
            saved.project().unwrap().program.svd,
            fs::canonicalize(root.join("chip/test.svd")).unwrap()
        );
        setup.set_value("chip/missing.svd").unwrap();
        assert!(setup.key(key(KeyCode::F(5))).is_none());
        assert!(setup.message.contains("SVD"));
        setup.set_value("").unwrap();
        setup.save_document().unwrap();
        assert!(
            Document::open(&root)
                .unwrap()
                .project()
                .unwrap()
                .program
                .svd
                .as_os_str()
                .is_empty()
        );
        fs::remove_file(root.join("debug.toml")).unwrap();
        fs::remove_file(root.join("chip/test.svd")).unwrap();
        fs::remove_dir(root.join("chip")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn selecting_a_new_project_drops_previous_environment_and_unicode_edit_is_safe() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.0.join("second")).unwrap();
        let mut first = Document::open(&fixture.0).unwrap();
        first.set(
            "gdb",
            "args",
            toml::Value::Array(vec!["--first-only".into()]),
        );
        let mut setup = Setup::new(first);
        setup.working_directory = fs::canonicalize(&fixture.0).unwrap();
        setup.selected = 0;
        setup.set_value("second").unwrap();
        assert!(setup.document.project().unwrap().gdb.args.is_empty());
        let mut editor = Editor::new("中文x".into());
        editor.key(key(KeyCode::Left));
        editor.key(key(KeyCode::Backspace));
        editor.insert("工程");
        assert_eq!(editor.text, "中工程x");
        editor.key(key(KeyCode::Home));
        editor.key(key(KeyCode::Delete));
        assert_eq!(editor.text, "工程x");
    }

    #[test]
    fn task_commands_preserve_quotes_source_root_and_profile_fallback() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("source root")).unwrap();
        fs::write(
            fixture.0.join("tools/debug-env.toml"),
            "[actions]\ndownload=['load']\n",
        )
        .unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        setup.selected = SOURCE;
        setup.set_value("source root").unwrap();
        setup.selected = BUILD;
        let command = r#""scripts/build app.bat" "argument with spaces""#;
        setup.set_value(command).unwrap();
        setup.selected = DOWNLOAD;
        setup.set_value("flash.bat && echo done").unwrap();
        setup.document.save().unwrap();
        let project = Document::open(&setup.document.path)
            .unwrap()
            .project()
            .unwrap();
        assert_eq!(project.tasks.build, command);
        assert_eq!(project.tasks.download, "flash.bat && echo done");
        assert_eq!(
            project.program.source_root,
            setup.document.base().join("source root")
        );
        assert_eq!(project.actions.download, ["load"]);
        setup.set_value("").unwrap();
        assert!(setup.document.project().unwrap().has_download());
        setup.selected = ELF;
        setup.set_value("not-built.elf").unwrap();
        assert!(setup.key(key(KeyCode::F(5))).is_some());
        assert!(
            !setup
                .document
                .project()
                .unwrap()
                .prepare_workspace()
                .unwrap()
        );
    }
    #[test]
    fn setup_renders_all_fields_and_browser_in_small_and_large_terminals() {
        let fixture = Fixture::new();
        for (width, height) in [(45, 12), (80, 24), (120, 36), (180, 50)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
            for (selected, label) in LABELS.iter().enumerate().take(START) {
                setup.selected = selected;
                terminal.draw(|f| setup.draw(f)).unwrap();
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect::<String>();
                assert!(
                    text.contains(label),
                    "missing field {} at {width}x{height}",
                    LABELS[selected]
                );
            }
            setup.selected = 0;
            setup.key(key(KeyCode::F(2)));
            terminal.draw(|f| setup.draw(f)).unwrap();
        }
    }

    #[test]
    fn catalogue_selection_status_clears_when_keyboard_or_mouse_changes_fields() {
        let fixture = Fixture::new();
        let mut document = Document::empty(fixture.0.join("debug.toml"));
        document.set("registers", "cpu", "".into());
        let mut setup = Setup::new(document);
        setup.selected = CPU;
        let mut picker = Picker::cpus().unwrap();
        picker.selected = picker
            .choices
            .iter()
            .position(|choice| matches!(choice, Choice::Cpu { id: Some(id), .. } if id.is_empty()))
            .unwrap();
        setup.picker = Some(picker);
        setup.key(key(KeyCode::Enter));
        let applied = setup.message.clone();
        assert!(applied.starts_with("Register catalogue selection applied"));
        let draft = setup.document.raw.clone();
        for direction in [KeyCode::Up, KeyCode::Down, KeyCode::Tab, KeyCode::BackTab] {
            setup.selected = CPU;
            setup.message = applied.clone();
            setup.key(key(direction));
            assert!(setup.message.is_empty());
            assert_eq!(setup.document.raw, draft);
        }
        setup.selected = CPU;
        setup.message = applied;
        let mut terminal = Terminal::new(TestBackend::new(122, 35)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let hit = setup
            .row_hits
            .iter()
            .find(|(_, field)| *field == ELF)
            .unwrap()
            .0;
        setup.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: hit.x,
            row: hit.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(setup.selected, ELF);
        assert!(setup.message.is_empty());
        assert!(setup.help_text().starts_with("Program / ELF:"));
        assert_eq!(setup.document.raw, draft);
    }

    #[test]
    fn setup_hover_shows_the_pointed_field_without_focus_edits_or_layout_changes() {
        let fixture = Fixture::new();
        for (width, height) in [(45, 12), (80, 24), (122, 35), (180, 50)] {
            let mut setup = Setup::new(Document::empty(fixture.0.join("debug.toml")));
            setup.picker = None;
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| setup.draw(f)).unwrap();
            let fields = setup.field_scroll.rect;
            let draft = setup.document.raw.clone();
            let message = setup.message.clone();
            let point = setup
                .help_hits
                .iter()
                .find(|(_, id)| *id == PROBE)
                .unwrap()
                .0;
            let buffer = terminal.backend().buffer();
            let row_text = |y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            };
            let legend_y = (0..height).find(|&y| row_text(y).contains("Red:")).unwrap();
            assert!(legend_y > fields.bottom());
            assert!(
                !buffer
                    .content
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("Saved as [tools]")
            );
            setup.mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: point.x,
                row: point.y,
                modifiers: KeyModifiers::NONE,
            });
            terminal.draw(|f| setup.draw(f)).unwrap();
            let hover = setup.hover.as_ref().unwrap();
            assert_eq!(hover.field, PROBE);
            assert_eq!(
                hover
                    .popup
                    .rect
                    .intersection(terminal.backend().buffer().area),
                hover.popup.rect
            );
            assert_eq!(setup.field_scroll.rect, fields);
            assert_eq!(setup.selected, 0);
            assert_eq!(setup.document.raw, draft);
            assert_eq!(setup.message, message);
            assert!(setup.editor.is_none() && !setup.pending);
            let shown: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(shown.contains("Enter / Left / Right"));

            // F1 opens the hovered field's full help without changing focus.
            setup.key(key(KeyCode::F(1)));
            assert!(setup.field_help.is_some());
            terminal.draw(|f| setup.draw(f)).unwrap();
            let shown: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(shown.contains("Probe / help"));
            setup.key(key(KeyCode::Esc));
            assert!(setup.field_help.is_none() && !setup.workspace_requested);
            assert_eq!(setup.document.raw, draft);
            assert_eq!(setup.selected, 0);
            terminal.draw(|f| setup.draw(f)).unwrap();
            setup.mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: point.x,
                row: point.y,
                modifiers: KeyModifiers::NONE,
            });
            setup.mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            });
            assert!(setup.hover.is_none());
        }
    }

    #[test]
    fn tha6206_setup_hover_covers_all_fields_including_disabled_prefix_and_edges() {
        let fixture = Fixture::new();
        let mut document = Document::empty(fixture.0.join("debug.toml"));
        document.environment(crate::bundled_tools::PROFILE);
        document.enable_device_selection();
        document.set("debug", "chip", "tha6206".into());
        document.set("debug", "cores", toml::Value::try_from(vec![0, 1]).unwrap());
        let mut setup = Setup::new(document);
        let draft = setup.document.raw.clone();
        let mut terminal = Terminal::new(TestBackend::new(122, 35)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let fields = setup.field_scroll.rect;
        for field in 0..START {
            for right_edge in [false, true] {
                let hit = setup
                    .help_hits
                    .iter()
                    .find(|(_, id)| *id == field)
                    .unwrap()
                    .0;
                let x = if right_edge { hit.right() - 1 } else { hit.x };
                setup.mouse(MouseEvent {
                    kind: MouseEventKind::Moved,
                    column: x,
                    row: hit.y,
                    modifiers: KeyModifiers::NONE,
                });
                terminal.draw(|f| setup.draw(f)).unwrap();
                let hover = setup.hover.as_ref().unwrap();
                assert_eq!(hover.field, field);
                assert_eq!(
                    hover
                        .popup
                        .rect
                        .intersection(terminal.backend().buffer().area),
                    hover.popup.rect
                );
                assert_eq!(setup.field_scroll.rect, fields);
                assert_eq!(setup.selected, 0);
                assert_eq!(setup.document.raw, draft);
                assert!(setup.editor.is_none() && !setup.pending);
                if let Some(directory) = env::var_os("DEBUGTUI_SETUP_SNAPSHOTS") {
                    let directory = PathBuf::from(directory);
                    fs::create_dir_all(&directory).unwrap();
                    let shown = terminal
                        .backend()
                        .buffer()
                        .content
                        .chunks(122)
                        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n");
                    fs::write(
                        directory.join(format!("hover-{field}-right-{right_edge}.txt")),
                        shown,
                    )
                    .unwrap();
                }
            }
        }
        assert!(!setup.field_enabled(ELF_PREFIX));
        setup.clear_hover();
        setup.selected = PROBE;
        setup.key(key(KeyCode::F(1)));
        assert!(setup.field_help.is_some());
        setup.key(key(KeyCode::Esc));
        terminal.draw(|f| setup.draw(f)).unwrap();
        let hit = setup.help_hits.iter().find(|(_, id)| *id == ELF).unwrap().0;
        setup.mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: hit.x,
            row: hit.y,
            modifiers: KeyModifiers::NONE,
        });
        setup.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: hit.x,
            row: hit.y,
            modifiers: KeyModifiers::NONE,
        });
        assert!(setup.hover.is_none());
        assert_eq!(setup.selected, ELF);
        assert!(setup.editor.is_some());
        setup.mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: hit.x,
            row: hit.y,
            modifiers: KeyModifiers::NONE,
        });
        assert!(setup.hover.is_none());
        assert_eq!(setup.document.raw, draft);
    }

    #[test]
    fn chip_config_shows_resolved_defaults_and_switches_between_custom_and_automatic() {
        let fixture = Fixture::new();
        let mut document = Document::empty(fixture.0.join("debug.toml"));
        document.environment(crate::bundled_tools::PROFILE);
        document.enable_device_selection();
        document.set("debug", "chip", "tha6206".into());
        document.set("debug", "cores", toml::Value::try_from(vec![0]).unwrap());
        let mut setup = Setup::new(document);
        let original = setup.document.raw.clone();
        assert_eq!(setup.values()[CHIP_PROFILE], "Chip default: tha6206.toml");
        assert_eq!(setup.document.raw, original);
        assert!(setup.help_text().starts_with("Project:"));
        setup.selected = CHIP_PROFILE;
        assert!(setup.help_text().contains("tha6206.toml"));
        setup.key(key(KeyCode::Enter));
        assert!(setup.editor.as_ref().unwrap().text.is_empty());
        setup.key(key(KeyCode::Enter));
        assert!(setup.document.raw["tools"].get("chip_profile").is_none());
        setup.device_action(devices::Action::Select(crate::devices::Selection {
            chip: "tha6412".into(),
            cores: vec![0],
        }));
        assert_eq!(setup.values()[CHIP_PROFILE], "Chip default: tha6412.toml");

        let board = fixture.0.join("board.toml");
        let board_text = "extends='builtin:devices/tha6206.toml'\n";
        fs::write(&board, board_text).unwrap();
        setup.selected = CHIP_PROFILE;
        setup.key(key(KeyCode::F(2)));
        let picker = setup.picker.as_mut().unwrap();
        picker.selected = picker
            .choices
            .iter()
            .position(|choice| matches!(choice, Choice::BrowseResource { .. }))
            .unwrap();
        setup.key(key(KeyCode::Enter));
        assert!(setup.browser.is_some());
        setup.choose_path(&board).unwrap();
        assert_eq!(setup.values()[CHIP_PROFILE], "board.toml");
        assert!(
            setup
                .document
                .project()
                .unwrap()
                .chip_profile_path
                .unwrap()
                .ends_with("board.toml")
        );
        setup.device_action(devices::Action::Select(crate::devices::Selection {
            chip: "tha6206".into(),
            cores: vec![0],
        }));
        assert_eq!(setup.values()[CHIP_PROFILE], "board.toml");
        setup.document.save().unwrap();
        let saved = Document::open(&setup.document.path).unwrap();
        assert_eq!(
            saved.raw["tools"]["chip_profile"].as_str(),
            Some("board.toml")
        );

        setup.selected = CHIP_PROFILE;
        setup.key(key(KeyCode::F(2)));
        assert!(matches!(
            setup.picker.as_ref().unwrap().choices.first(),
            Some(Choice::Resource { value: None, .. })
        ));
        setup.key(key(KeyCode::Enter));
        assert_eq!(setup.values()[CHIP_PROFILE], "Chip default: tha6206.toml");
        assert!(setup.document.raw["tools"].get("chip_profile").is_none());
        setup.document.save().unwrap();
        assert!(
            Document::open(&setup.document.path).unwrap().raw["tools"]
                .get("chip_profile")
                .is_none()
        );
        assert_eq!(fs::read_to_string(board).unwrap(), board_text);
    }

    #[test]
    fn setup_field_area_stays_fixed_when_navigating_between_short_and_long_help() {
        let fixture = Fixture::new();
        let catalogue = fixture.0.join("registers.toml");
        fs::write(
            &catalogue,
            include_str!("../profiles/registers/cortex-r52+.toml"),
        )
        .unwrap();
        for (width, height) in [(122, 35), (100, 35), (80, 24), (45, 12)] {
            let mut document = Document::empty(fixture.0.join("debug.toml"));
            document.set_path("registers", "catalogue", &catalogue);
            let mut setup = Setup::new(document);
            setup.selected = CHANNELS;
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| setup.draw(f)).unwrap();
            let fields = setup.field_scroll.rect;
            let bar = setup.field_scroll.bar;
            let all_visible = fields.height as usize >= START;
            if width == 122 {
                assert!(
                    all_visible,
                    "All setup fields should fit at {width}x{height}"
                );
            }
            for direction in [KeyCode::Up, KeyCode::Up, KeyCode::Down, KeyCode::Down] {
                setup.key(key(direction));
                terminal.draw(|f| setup.draw(f)).unwrap();
                assert_eq!(
                    setup.field_scroll.rect, fields,
                    "Field area moved at {width}x{height}"
                );
                assert_eq!(
                    setup.field_scroll.bar, bar,
                    "Scrollbar changed at {width}x{height}"
                );
                assert!(setup.row_hits.iter().any(|(_, id)| *id == setup.selected));
                if all_visible {
                    assert_eq!(setup.field_scroll.top, 0);
                    assert_eq!(setup.field_scroll.bar, Rect::default());
                    let buffer = terminal.backend().buffer();
                    for (row, label) in LABELS.iter().take(START).enumerate() {
                        let line = (fields.x..fields.right())
                            .map(|x| buffer[(x, fields.y + row as u16)].symbol())
                            .collect::<String>();
                        assert!(line.contains(label), "Missing field {label}: {line}");
                    }
                }
            }
        }
    }

    #[test]
    fn small_setup_says_how_many_fields_are_above_and_below_the_card() {
        let fixture = Fixture::new();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        let mut text = |setup: &mut Setup| {
            terminal.draw(|f| setup.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        setup.selected = 0;
        let top = text(&mut setup);
        assert!(
            top.contains("more") && top.contains('▼') && !top.contains('▲'),
            "{top}"
        );
        setup.selected = START - 1;
        let bottom = text(&mut setup);
        assert!(bottom.contains('▲') && !bottom.contains('▼'), "{bottom}");
    }

    #[test]
    fn setup_adds_five_visible_rows_and_scrolling_preserves_selection_and_drafts() {
        let fixture = Fixture::new();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        let mut short = Terminal::new(TestBackend::new(140, 30)).unwrap();
        short.draw(|f| setup.draw(f)).unwrap();
        let old_height = setup.field_scroll.rect.height;
        let mut tall = Terminal::new(TestBackend::new(140, 40)).unwrap();
        tall.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(setup.field_scroll.rect.height, old_height + 5);
        assert!(setup.field_scroll.rect.height as usize >= START);
        assert_eq!(setup.field_scroll.bar, Rect::default());
        let text: String = tall
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("CPU registers") && text.contains("Memory channels"));
        assert!(!text.contains("more"));
        // Help overlays let all fields fit at 30 rows. Use a shorter screen
        // for the independent scrollbar interaction checks below.
        short = Terminal::new(TestBackend::new(140, 24)).unwrap();
        short.draw(|f| setup.draw(f)).unwrap();
        let before = setup.document.raw.clone();
        let bar = setup.field_scroll.bar;
        let send = |setup: &mut Setup, kind, row| {
            assert!(
                setup
                    .mouse(MouseEvent {
                        kind,
                        column: bar.x,
                        row,
                        modifiers: KeyModifiers::NONE
                    })
                    .is_none()
            );
        };
        send(&mut setup, MouseEventKind::ScrollDown, bar.y);
        short.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(setup.field_scroll.top, 3);
        assert_eq!(setup.selected, 0); // Browsing must not choose or edit a field.
        assert_eq!(setup.document.raw, before);
        send(
            &mut setup,
            MouseEventKind::Down(MouseButton::Left),
            bar.bottom() - 1,
        );
        short.draw(|f| setup.draw(f)).unwrap();
        assert!(setup.row_hits.iter().any(|(_, id)| *id == CHANNELS));
        send(&mut setup, MouseEventKind::Drag(MouseButton::Left), 0);
        short.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(setup.field_scroll.top, 0);
        send(&mut setup, MouseEventKind::Up(MouseButton::Left), 0);
        send(
            &mut setup,
            MouseEventKind::Drag(MouseButton::Left),
            u16::MAX,
        );
        assert_eq!(setup.field_scroll.top, 0); // Released drag stays released.
        send(&mut setup, MouseEventKind::ScrollDown, bar.y);
        setup.key(key(KeyCode::Down));
        short.draw(|f| setup.draw(f)).unwrap();
        assert!(setup.row_hits.iter().any(|(_, id)| *id == setup.selected));

        setup.selected = ELF;
        setup.editor = Some(Editor::new("draft.elf".into()));
        let mut narrow = Terminal::new(TestBackend::new(80, 24)).unwrap();
        narrow.draw(|f| setup.draw(f)).unwrap();
        let rect = setup.field_scroll.rect;
        for _ in 0..20 {
            setup.mouse(MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            });
        }
        narrow.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(setup.selected, ELF);
        assert_eq!(setup.editor.as_ref().unwrap().text, "draft.elf");
        setup.key(key(KeyCode::Char('x')));
        narrow.draw(|f| setup.draw(f)).unwrap();
        assert!(setup.row_hits.iter().any(|(_, id)| *id == ELF));
        assert_eq!(setup.document.raw, before);
        setup.picker = Some(Picker::cpus().unwrap());
        narrow.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(setup.field_scroll.rect, Rect::default());
        assert_eq!(setup.field_scroll.bar, Rect::default());
    }

    #[test]
    fn setup_starts_on_project_and_arrows_visit_only_enabled_fields() {
        let fixture = Fixture::new();
        for remap in [false, true] {
            let mut document = Document::open(&fixture.0).unwrap();
            document.set("source_remap", "enabled", remap.into());
            let mut setup = Setup::new(document);
            assert_eq!(setup.selected, 0);
            let last = IMAGES;
            setup.key(key(KeyCode::Up));
            assert_eq!(setup.selected, last);
            setup.key(key(KeyCode::Down));
            assert_eq!(setup.selected, 0);
            for direction in [KeyCode::Down, KeyCode::Up] {
                for _ in 0..START * 2 {
                    setup.key(key(direction));
                    assert!(setup.selected < START);
                    assert!(setup.field_enabled(setup.selected));
                }
            }
            for action in START..=EXIT {
                for direction in [KeyCode::Down, KeyCode::Up] {
                    setup.selected = action;
                    setup.key(key(direction));
                    assert_eq!(setup.selected, 0);
                }
            }
            // Tab still provides keyboard access to the action buttons.
            setup.selected = last;
            setup.key(key(KeyCode::Tab));
            assert_eq!(setup.selected, START);
            setup.selected = 0;
            setup.key(key(KeyCode::BackTab));
            assert_eq!(setup.selected, EXIT);
        }
    }

    #[test]
    fn setup_actions_stay_at_top_and_start_by_click_from_any_field() {
        let fixture = Fixture::new();
        for (width, height) in [(45, 12), (80, 24), (120, 36)] {
            let mut doc = Document::open(&fixture.0).unwrap();
            doc.set("target", "endpoint", "localhost:3333".into());
            let mut setup = Setup::new(doc);
            assert_eq!(setup.selected, 0);
            setup.selected = SOURCE_REMAP;
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| setup.draw(f)).unwrap();
            let button = setup
                .action_hits
                .iter()
                .find(|(_, id)| *id == START)
                .unwrap()
                .0;
            assert!(setup.row_hits.iter().all(|(rect, _)| rect.y > button.y));
            assert_eq!(setup.action_hits.len(), 4);
            assert!(
                setup
                    .action_hits
                    .iter()
                    .all(|(rect, _)| rect.right() <= width && rect.bottom() <= height)
            );
            let click = MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: button.x,
                row: button.y,
                modifiers: KeyModifiers::NONE,
            };
            assert!(setup.mouse(click).is_some());
            assert!(setup.pending);
            assert!(setup.mouse(click).is_none());
        }
    }
    #[test]
    fn start_commits_edited_field_and_invalid_settings_keep_configuration_open() {
        let fixture = Fixture::new();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        assert!(setup.key(key(KeyCode::F(5))).is_none());
        assert!(!setup.pending);
        assert!(setup.message.starts_with("Error"));
        fs::write(
            fixture.0.join("debug-env.toml"),
            "[target]\nendpoint='localhost:4444'\n",
        )
        .unwrap();
        setup.selected = 1;
        setup.key(key(KeyCode::Enter));
        setup.paste("debug-env.toml");
        let launch = setup
            .key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
            .unwrap();
        assert_eq!(
            launch.document.project().unwrap().target.endpoint,
            "localhost:4444"
        );
        assert!(setup.editor.is_none());
        assert!(!launch.document.path.exists());
    }
    #[test]
    fn setup_workspace_button_and_escape_do_not_launch_or_save() {
        let fixture = Fixture::new();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        fs::write(
            fixture.0.join("debug-env.toml"),
            "[target]\nendpoint='localhost:3333'\n",
        )
        .unwrap();
        setup.selected = 1;
        setup.key(key(KeyCode::Enter));
        setup.paste("debug-env.toml");
        setup.key(key(KeyCode::Esc));
        assert!(!setup.workspace_requested);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let hit = setup
            .action_hits
            .iter()
            .find(|(_, id)| *id == WORKSPACE)
            .unwrap()
            .0;
        assert!(
            setup
                .mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: hit.x,
                    row: hit.y,
                    modifiers: KeyModifiers::NONE
                })
                .is_none()
        );
        assert!(setup.workspace_requested);
        assert!(!setup.pending);
        assert!(!setup.document.path.exists());
    }

    #[test]
    fn exit_button_works_with_invalid_edits_and_in_every_picker() {
        let fixture = Fixture::new();
        for (width, height) in [(45, 12), (80, 24), (120, 36)] {
            for state in 0..4 {
                let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
                match state {
                    0 => {
                        setup.selected = 1;
                        setup.editor = Some(Editor::new("missing-profile.toml".into()));
                    }
                    1 => setup.picker = Some(Picker::cpus().unwrap()),
                    2 => {
                        setup.selected = 0;
                        setup.open_browser().unwrap();
                    }
                    _ => setup.pending = true,
                }
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal.draw(|f| setup.draw(f)).unwrap();
                let hit = setup
                    .action_hits
                    .iter()
                    .find(|(_, id)| *id == EXIT)
                    .unwrap()
                    .0;
                assert!(hit.width >= 4 && hit.right() <= width && hit.bottom() <= height);
                assert!(
                    setup
                        .mouse(MouseEvent {
                            kind: MouseEventKind::Down(MouseButton::Left),
                            column: hit.x,
                            row: hit.y,
                            modifiers: KeyModifiers::NONE,
                        })
                        .is_none()
                );
                assert!(setup.quit_requested, "{width}x{height} state {state}");
                assert!(!setup.document.path.exists());
            }
        }
    }

    #[test]
    fn project_paths_round_trip_relative_to_startup_after_switching_directories() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.0.join("nested")).unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        setup.working_directory = fs::canonicalize(&fixture.0).unwrap();
        setup.selected = 0;
        assert_eq!(setup.values()[0], "./debug.toml");
        setup.set_value("./nested/debug-core1.toml").unwrap();
        assert_eq!(setup.values()[0], "./nested/debug-core1.toml");
        let path = setup.document.path.clone();
        setup.key(key(KeyCode::Enter));
        setup.key(key(KeyCode::Enter));
        assert_eq!(setup.document.path, path); // No nested/nested path on re-edit.
        setup.key(key(KeyCode::F(2)));
        assert_eq!(
            setup.browser.as_ref().unwrap().directory,
            fs::canonicalize(fixture.0.join("nested")).unwrap()
        );
        setup.key(key(KeyCode::Esc));
        setup.set_value("./debug.toml").unwrap();
        assert_eq!(setup.document.base(), setup.working_directory);
        assert!(!setup.document.path.exists());
    }

    #[test]
    fn discovered_projects_load_all_settings_without_writing_or_losing_a_valid_draft() {
        let fixture = Fixture::new();
        fs::write(
            fixture.0.join("Cargo.toml"),
            "[package]\nname='unrelated'\nversion='1.0.0'\n[target.'cfg(windows)'.dependencies]\n",
        )
        .unwrap();
        fs::write(
            fixture.0.join("debug-env.toml"),
            "[gdb]\nexecutable='profile-gdb'\n",
        )
        .unwrap();
        fs::write(fixture.0.join("debug-broken.toml"), "[invalid").unwrap();
        fs::write(fixture.0.join("debug-core0.toml"), "version=2\n[gdb]\nexecutable='first-gdb'\nargs=['--first']\n[target]\nendpoint='localhost:3333'\n[program]\nelf='first.elf'\n").unwrap();
        fs::write(fixture.0.join("custom.toml"), "[gdb]\nexecutable='second-gdb'\n[target]\nmode='extended-remote'\nendpoint='localhost:3334'\n[program]\nelf='second.elf'\nsource_root='src'\n").unwrap();
        let before = fs::read(fixture.0.join("debug-core0.toml")).unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        assert_eq!(setup.picker.as_ref().unwrap().choices.len(), 3);
        for name in ["debug-core0.toml", "custom.toml"] {
            setup.open_projects().unwrap();
            let picker = setup.picker.as_mut().unwrap();
            picker.selected = picker
                .choices
                .iter()
                .position(|c| c.label() == name)
                .unwrap();
            assert!(setup.key(key(KeyCode::Enter)).is_none());
            assert!(setup.picker.is_none());
            assert_eq!(setup.document.path.file_name().unwrap(), name);
        }
        let values = setup.values();
        assert_eq!(values[ELF], "second.elf");
        assert_eq!(values[SOURCE], "src");
        let project = setup.document.project().unwrap();
        assert_eq!(project.gdb.executable, PathBuf::from("second-gdb"));
        assert!(project.gdb.args.is_empty());
        assert_eq!(project.target.mode, "extended-remote");
        assert_eq!(project.target.endpoint, "localhost:3334");
        setup.open_projects().unwrap();
        let picker = setup.picker.as_mut().unwrap();
        picker.selected = picker
            .choices
            .iter()
            .position(|c| c.label() == "debug-broken.toml")
            .unwrap();
        setup.key(key(KeyCode::Enter));
        assert!(setup.message.starts_with("Error:"));
        assert_eq!(setup.values(), values);
        assert!(setup.picker.is_some());
        assert!(!fixture.0.join("debug.toml").exists());
        assert_eq!(
            fs::read(fixture.0.join("debug-core0.toml")).unwrap(),
            before
        );
    }

    #[test]
    fn project_enter_and_f3_switch_configurations_while_f4_preserves_the_draft() {
        let fixture = Fixture::new();
        let current = fixture.0.join("debug.toml");
        let core0 = fixture.0.join("debug-core0.toml");
        let text = "version=3\nwatch=['counter']\nbreakpoints=['main']\n[tools]\nprofile='builtin:arm-openocd'\n[debug]\nchip='tha6206'\ncores=[0,1]\n[program]\nelf='firmware.elf'\nsource_root='.'\n[tasks]\nbuild='build-board'\ndownload='flash-board'\n[[source_map]]\nfrom='/ci/build'\nto='.'\n";
        fs::write(&current, text).unwrap();
        let core0_text = text.replace("cores=[0,1]", "cores=[0]");
        fs::write(&core0, &core0_text).unwrap();
        let mut setup = Setup::new(Document::open(&current).unwrap());
        setup.document.set("tasks", "build", "unsaved-build".into());
        let draft = setup.document.raw.clone();
        setup.key(key(KeyCode::F(4)));
        assert!(setup.picker.is_none() && setup.editor.is_none());
        assert_eq!(setup.document.raw, draft);

        setup.key(key(KeyCode::Enter)); // Project row is the configuration chooser.
        let picker = setup.picker.as_ref().unwrap();
        assert_eq!(picker.choices.len(), 2);
        assert_eq!(picker.choices[picker.selected].label(), "debug.toml");
        setup.key(key(KeyCode::F(4)));
        assert_eq!(setup.picker.as_ref().unwrap().choices.len(), 2);
        setup.key(key(KeyCode::Esc));
        assert_eq!(setup.document.raw, draft);
        let mut terminal = Terminal::new(TestBackend::new(122, 35)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let project_hit = setup
            .row_hits
            .iter()
            .find(|(_, field)| *field == 0)
            .unwrap()
            .0;
        setup.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: project_hit.x,
            row: project_hit.y,
            modifiers: KeyModifiers::NONE,
        });
        assert!(setup.picker.is_some() && setup.editor.is_none());
        setup.key(key(KeyCode::Esc));
        assert_eq!(setup.document.raw, draft);
        setup.selected = ELF;
        setup.key(key(KeyCode::F(3)));
        assert_eq!(setup.selected, 0);
        let picker = setup.picker.as_mut().unwrap();
        picker.selected = picker
            .choices
            .iter()
            .position(|choice| choice.label() == "debug-core0.toml")
            .unwrap();
        setup.key(key(KeyCode::Enter));
        assert!(setup.picker.is_none());
        assert_eq!(setup.document.path, fs::canonicalize(&core0).unwrap());
        assert_eq!(setup.selection().cores, [0]);
        assert_eq!(setup.document.raw["watch"][0].as_str(), Some("counter"));
        assert_eq!(setup.document.raw["breakpoints"][0].as_str(), Some("main"));
        assert_eq!(
            setup.document.raw["tasks"]["build"].as_str(),
            Some("build-board")
        );
        setup.key(key(KeyCode::Enter));
        let picker = setup.picker.as_ref().unwrap();
        assert_eq!(picker.choices[picker.selected].label(), "debug-core0.toml");
        setup.key(key(KeyCode::Esc));
        setup.key(key(KeyCode::F(2)));
        assert!(setup.browser.is_some());
        setup.key(key(KeyCode::F(4)));
        assert!(setup.browser.is_some());
        setup.choose_path(&current).unwrap();
        assert_eq!(setup.selection().cores, [0, 1]);
        setup.selected = ELF;
        setup.key(key(KeyCode::Enter));
        let edited = setup.editor.as_ref().unwrap().text.clone();
        let draft = setup.document.raw.clone();
        setup.key(key(KeyCode::F(4)));
        assert_eq!(setup.editor.as_ref().unwrap().text, edited);
        assert_eq!(setup.document.raw, draft);
        assert!(!setup.pending);
        assert_eq!(fs::read_to_string(current).unwrap(), text);
        assert_eq!(fs::read_to_string(core0).unwrap(), core0_text);

        let empty = fixture.0.join("empty");
        fs::create_dir(&empty).unwrap();
        let mut setup = Setup::new(Document::open(&empty).unwrap());
        setup.key(key(KeyCode::Enter));
        assert!(setup.picker.is_none() && setup.editor.is_none());
        assert!(setup.message.starts_with("No configuration TOML"));
        assert!(!setup.document.path.exists());
        setup.key(key(KeyCode::F(2)));
        assert!(setup.browser.is_some());
    }

    #[test]
    fn local_tools_selection_inherits_profile_and_saves_without_rewriting_it() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.0.join(".vscode")).unwrap();
        let profile = fixture.0.join(".vscode/debug-env.toml");
        let content = "[gdb]\nexecutable='./gdb.exe'\n[target]\nendpoint='localhost:4444'\n[service]\ncommand='./server.exe'\n";
        fs::write(&profile, content).unwrap();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        setup.selected = 1;
        setup.key(key(KeyCode::F(2)));
        setup.key(key(KeyCode::F(2)));
        setup.choose_path(&profile).unwrap();
        assert_eq!(setup.values()[1], ".vscode/debug-env.toml");
        let project = setup.document.project().unwrap();
        assert_eq!(project.target.endpoint, "localhost:4444");
        assert!(project.service.as_ref().unwrap().enabled);
        setup.document.save().unwrap();
        assert_eq!(fs::read_to_string(&profile).unwrap(), content);
        assert!(
            !fs::read_to_string(&setup.document.path)
                .unwrap()
                .contains("executable")
        );
    }

    #[test]
    fn setup_help_and_pickers_render_at_supported_terminal_sizes() {
        let fixture = Fixture::new();
        for (width, height) in [(45, 12), (80, 24), (120, 36)] {
            let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
            setup.working_directory = fs::canonicalize(&fixture.0).unwrap();
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            for mode in ["empty", "configurations", "cancelled", "help"] {
                match mode {
                    "configurations" => {
                        setup.key(key(KeyCode::F(3)));
                    }
                    "cancelled" => {
                        setup.key(key(KeyCode::Esc));
                        setup.workspace_requested = false;
                    }
                    "help" => {
                        setup.selected = 1;
                        setup.key(key(KeyCode::F(1)));
                    }
                    _ => {}
                }
                terminal.draw(|f| setup.draw(f)).unwrap();
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .chunks(width as usize)
                    .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                if mode != "help" {
                    assert!(text.contains("Exit"));
                }
                if mode == "help" && width >= 120 {
                    assert!(text.contains("builtin:arm-openocd"));
                    assert!(text.contains("Resolved file:"));
                }
                if let Some(directory) = env::var_os("DEBUGTUI_SETUP_SNAPSHOTS") {
                    let directory = PathBuf::from(directory);
                    fs::create_dir_all(&directory).unwrap();
                    fs::write(directory.join(format!("{mode}-{width}x{height}.txt")), text)
                        .unwrap();
                }
            }
        }
    }

    #[test]
    fn project_form_preserves_plain_core0_core1_and_dual_core_configuration() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("debug-env.toml");
        let tools = "[gdb]\nexecutable='fixture-gdb'\nargs=['--quiet']\n[target]\nmode='extended-remote'\nendpoint='localhost:3333'\n[service]\nenabled=false\ncommand='fixture-openocd'\n[session]\ntimeout_ms=12345\non_exit='disconnect'\n";
        fs::write(&profile, tools).unwrap();
        for names in [vec![], vec!["core0"], vec!["core1"], vec!["core0", "core1"]] {
            let path = fixture.0.join("debug.toml");
            let mut text = "version=2\nwatch=['counter']\nbreakpoints=['main']\n[tools]\nprofile='./debug-env.toml'\n[program]\nelf='old.elf'\nsource_root='.'\n[actions]\nrun=['break main','continue']\n[multicore]\nscope='core'\nhalt_peers=true\n[[source_map]]\nfrom='/ci/build'\nto='.'\n".to_owned();
            for name in &names {
                let index = usize::from(*name == "core1");
                text += &format!(
                    "[[cores]]\nname='{name}'\nendpoint='localhost:{}'\nstartup_order={index}\ninit=['set pagination off']\nafter_connect=['monitor halt']\nrun=['break main']\nwatch=['{name}_counter']\nbreakpoints=['main']\n",
                    3333 + index
                );
            }
            fs::write(&path, text).unwrap();
            let mut setup = Setup::new(Document::open(&path).unwrap());
            let before = setup.document.raw.clone();
            assert_eq!(setup.values()[ON_EXIT], "disconnect"); // Legacy profile inheritance.
            setup.selected = ON_EXIT;
            setup.key(key(KeyCode::Enter)); // Writes only the project policy.
            assert_eq!(setup.values()[ON_EXIT], "detach");
            setup.selected = ELF;
            setup.set_value("new.elf").unwrap();
            // A live core may save Watch/breakpoints while Setup is open.
            let mut expected_cores = before.get("cores").cloned();
            if let Some(cores) = expected_cores.as_mut() {
                cores[0]["watch"] = toml::Value::Array(vec!["runtime_counter".into()]);
                cores[0]["breakpoints"] = toml::Value::Array(vec![]);
                let mut disk = before.clone();
                disk["cores"] = cores.clone();
                fs::write(&path, toml::to_string(&disk).unwrap()).unwrap();
            }
            setup.save_document().unwrap();
            let saved = Document::open(&path).unwrap();
            assert_eq!(saved.raw.get("cores"), expected_cores.as_ref());
            for key in [
                "tools",
                "multicore",
                "source_map",
                "actions",
                "watch",
                "breakpoints",
            ] {
                assert_eq!(
                    saved.raw.get(key),
                    before.get(key),
                    "{key} changed for {names:?}"
                );
            }
            for key in ["gdb", "target", "service"] {
                assert!(
                    saved.raw.get(key).is_none(),
                    "profile leaked into project: {key}"
                );
            }
            assert!(saved.raw["session"].get("timeout_ms").is_none());
            let project = saved.project().unwrap();
            assert_eq!(project.cores.len(), names.len());
            assert_eq!(project.session.on_exit, "detach");
            assert_eq!(project.session.timeout_ms, 12345);
            assert_eq!(project.gdb.args, ["--quiet"]);
            assert_eq!(fs::read_to_string(&profile).unwrap(), tools);
            // Switching tools must retain the project's core mapping and policy.
            fs::write(fixture.0.join("other-env.toml"), "[target]\nmode='extended-remote'\nendpoint='localhost:5555'\n[session]\ntimeout_ms=9000\non_exit='resume'\n").unwrap();
            setup.selected = 1;
            setup.set_value("other-env.toml").unwrap();
            setup.save_document().unwrap();
            let switched = setup.document.project().unwrap();
            assert_eq!(switched.target.endpoint, "localhost:5555");
            assert_eq!(switched.session.timeout_ms, 9000);
            assert_eq!(switched.session.on_exit, "detach");
            assert_eq!(setup.document.raw.get("cores"), expected_cores.as_ref());
        }
    }

    #[test]
    fn legacy_inline_tools_survive_form_edits_and_retired_f4() {
        let fixture = Fixture::new();
        let path = fixture.0.join("debug.toml");
        fs::write(&path, "version=2\n[gdb]\nexecutable='legacy-gdb'\nargs=['--quiet']\n[target]\nmode='extended-remote'\nendpoint='localhost:3334'\n[service]\nenabled=false\ncommand='legacy-server'\n[session]\ntimeout_ms=5432\non_exit='resume'\n").unwrap();
        let mut setup = Setup::new(Document::open(&path).unwrap());
        let original = setup.document.raw.clone();
        setup.selected = ON_EXIT;
        setup.cycle(false).unwrap();
        setup.save_document().unwrap();
        for key in ["gdb", "target", "service"] {
            assert_eq!(setup.document.raw[key], original[key]);
        }
        assert_eq!(
            setup.document.raw["session"]["timeout_ms"],
            original["session"]["timeout_ms"]
        );
        setup.key(key(KeyCode::F(4)));
        assert!(setup.picker.is_none());
        for key in ["gdb", "target", "service"] {
            assert_eq!(setup.document.raw[key], original[key]);
        }
        assert_eq!(setup.document.project().unwrap().session.timeout_ms, 5432);
    }

    #[test]
    fn startup_discovers_or_creates_and_probe_saves_without_touching_payload() {
        let f = Fixture::new();
        fs::write(f.0.join("Cargo.toml"), "[package]\nname='irrelevant'\n").unwrap();
        fs::write(f.0.join("settings.toml"), "version=1\n").unwrap();
        let doc = Document::startup(&f.0, true).unwrap();
        assert!(doc.path.is_file());
        assert_eq!(
            doc.raw["tools"]["profile"].as_str(),
            Some(crate::bundled_tools::PROFILE)
        );
        assert!(!f.0.join(".vscode").exists());
        let mut setup = Setup::new(doc);
        setup.selected = PROBE;
        setup.key(key(KeyCode::Right));
        assert_eq!(setup.values()[PROBE], "jlink");
        setup.save_document().unwrap();
        let saved = fs::read(&setup.document.path).unwrap();
        assert!(String::from_utf8_lossy(&saved).contains("jlink"));
        assert!(!setup.message.starts_with("Error:"), "{}", setup.message);
        assert!(Document::startup(&f.0, true).unwrap().incomplete_builtin());
        assert_eq!(saved, fs::read(&setup.document.path).unwrap());
        assert!(setup.start().is_err());
        let other = Fixture::new();
        fs::write(
            other.0.join("customer.toml"),
            "version=2\n[program]\nelf='app.elf'\n",
        )
        .unwrap();
        assert!(
            Document::startup(&other.0, true)
                .unwrap()
                .path
                .ends_with("customer.toml")
        );
        fs::write(
            other.0.join("second.toml"),
            "version=2\n[program]\nelf='second.elf'\n",
        )
        .unwrap();
        let doc = Document::startup(&other.0, true).unwrap();
        assert!(!doc.path.exists());
        assert!(Setup::new(doc).picker.is_some());
        fs::write(other.0.join("debug.toml"), "invalid = [").unwrap();
        assert!(Document::startup(&other.0, true).is_err());
        assert_eq!(
            fs::read_to_string(other.0.join("debug.toml")).unwrap(),
            "invalid = ["
        );
    }

    #[test]
    fn legacy_probe_picker_migrates_stock_resources_and_preserves_project_settings() {
        let f = Fixture::new();
        fs::create_dir(f.0.join(".vscode")).unwrap();
        let root = crate::bundled_tools::root().unwrap();
        fs::copy(
            root.join("svd/STM32F429.svd"),
            f.0.join(".vscode/STM32F429.svd"),
        )
        .unwrap();
        let legacy =
            "backend='stm32f4'\n[target]\nmode='extended-remote'\nendpoint='localhost:3333'\n";
        fs::write(f.0.join(".vscode/debug-env-cmsis-dap.toml"), legacy).unwrap();
        fs::write(f.0.join("debug.toml"), "version=3\nwatch=['counter']\n[tools]\nprofile='.vscode/debug-env-cmsis-dap.toml'\n[debug]\nchip='stm32f429'\ncores=[0]\n[program]\nelf='firmware.elf'\nsvd='.vscode/STM32F429.svd'\n[tasks]\nbuild='build.cmd'\n[session]\non_exit='detach'\n").unwrap();
        let mut setup = Setup::new(Document::open(&f.0).unwrap());
        let before = setup.document.raw.clone();
        let disk = fs::read(&setup.document.path).unwrap();
        setup.selected = PROBE;
        setup.key(key(KeyCode::Right));
        assert!(!setup.message.starts_with("Error:"), "{}", setup.message);
        assert!(
            setup.picker.as_ref().unwrap().choices[0]
                .description()
                .contains(&portable_path(&root.join("debug-env.toml")))
        );
        assert_eq!(setup.document.raw, before);
        setup.key(key(KeyCode::Esc));
        assert_eq!(setup.document.raw, before);
        setup.key(key(KeyCode::Right));
        setup.key(key(KeyCode::Enter));
        assert!(setup.picker.is_none(), "{}", setup.message);
        assert_eq!(setup.values()[1], crate::bundled_tools::PROFILE);
        assert_eq!(setup.values()[PROBE], "cmsis-dap");
        assert_eq!(setup.values()[SVD], "builtin:svd/STM32F429.svd");
        for key in ["debug", "watch", "tasks", "session"] {
            assert_eq!(setup.document.raw[key], before[key]);
        }
        assert_eq!(
            setup.document.raw["program"]["elf"],
            before["program"]["elf"]
        );
        assert_eq!(fs::read(&setup.document.path).unwrap(), disk);
        setup.selected = PROBE;
        for probe in ["jlink", "stlink", "Inherit profile", "cmsis-dap"] {
            setup.key(key(KeyCode::Right));
            assert_eq!(setup.values()[PROBE], probe, "{}", setup.message);
            assert!(setup.picker.is_none());
        }
        setup.save_document().unwrap();
        let saved = Document::open(&f.0).unwrap();
        let project = saved.project().unwrap();
        assert_eq!(
            portable_path(&project.program.svd),
            portable_path(&root.join("svd/STM32F429.svd"))
        );
        assert_eq!(
            fs::read_to_string(f.0.join(".vscode/debug-env-cmsis-dap.toml")).unwrap(),
            legacy
        );
    }

    #[test]
    fn resource_picker_preserves_custom_svd_and_supports_builtin_browse_auto_and_disable() {
        let f = Fixture::new();
        let root = crate::bundled_tools::root().unwrap();
        fs::write(f.0.join("STM32F429.svd"), "customer data").unwrap();
        let mut document = Document::startup(&f.0, true).unwrap();
        document.select_svd(Some("STM32F429.svd")).unwrap();
        document.select_profile(crate::bundled_tools::PROFILE);
        assert_eq!(
            document.raw["program"]["svd"].as_str(),
            Some("STM32F429.svd")
        );
        document.set("debug", "chip", "stm32f429".into());
        document.set("debug", "cores", toml::Value::Array(vec![0.into()]));
        let mut setup = Setup::new(document);
        setup.selected = SVD;
        setup.key(key(KeyCode::F(2)));
        let picker = setup.picker.as_mut().unwrap();
        picker.selected = picker.choices.iter().position(|c| matches!(c, Choice::Resource { value: Some(v), .. } if v == "builtin:svd/STM32F429.svd")).unwrap();
        setup.key(key(KeyCode::Enter));
        assert_eq!(setup.values()[SVD], "builtin:svd/STM32F429.svd");
        assert!(
            setup
                .help_text()
                .contains(&portable_path(&root.join("svd/STM32F429.svd")))
        );
        setup.key(key(KeyCode::F(2)));
        setup.key(key(KeyCode::F(2)));
        assert_eq!(
            fs::canonicalize(&setup.browser.as_ref().unwrap().directory).unwrap(),
            fs::canonicalize(root.join("svd")).unwrap()
        );
        setup.choose_path(&root.join("svd/STM32F429.svd")).unwrap();
        assert_eq!(
            setup.document.raw["program"]["svd"].as_str(),
            Some("builtin:svd/STM32F429.svd")
        );
        setup.key(key(KeyCode::F(2)));
        setup.key(key(KeyCode::Enter)); // Automatic
        assert!(setup.document.raw["program"].get("svd").is_none());
        assert!(setup.values()[SVD].starts_with("Chip default:"));
        setup.key(key(KeyCode::F(2)));
        let picker = setup.picker.as_mut().unwrap();
        picker.selected = picker
            .choices
            .iter()
            .position(|c| matches!(c, Choice::Resource { value: Some(v), .. } if v.is_empty()))
            .unwrap();
        setup.key(key(KeyCode::Enter));
        assert!(
            setup
                .document
                .project()
                .unwrap()
                .program
                .svd
                .as_os_str()
                .is_empty()
        );
        setup.selected = 1;
        setup.key(key(KeyCode::F(2)));
        let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("Bundled ARM / OpenOCD") && text.contains("Installed file:"));
        setup.key(key(KeyCode::F(2)));
        setup.choose_path(&root.join("debug-env.toml")).unwrap();
        assert_eq!(setup.values()[1], crate::bundled_tools::PROFILE);
        assert_eq!(
            fs::read_to_string(f.0.join("STM32F429.svd")).unwrap(),
            "customer data"
        );
    }

    #[test]
    fn rendered_setup_has_project_fields_only_and_exit_policy_has_no_browser() {
        let fixture = Fixture::new();
        let mut setup = Setup::new(Document::open(&fixture.0).unwrap());
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        for label in [
            "GDB executable",
            "GDB arguments",
            "Target mode",
            "Endpoint",
            "Start service",
            "Timeout (ms)",
        ] {
            assert!(!text.contains(label), "tool editor still visible: {label}");
        }
        assert!(text.contains("Single core"));
        assert!(text.contains("On exit"));
        setup.selected = ON_EXIT;
        setup.key(key(KeyCode::F(2)));
        assert!(setup.browser.is_none());
        setup.key(key(KeyCode::Right));
        assert_eq!(setup.document.project().unwrap().session.on_exit, "resume");
        setup.key(key(KeyCode::Left));
        assert_eq!(setup.document.project().unwrap().session.on_exit, "detach");
    }
}
