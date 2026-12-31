//! ADS-style register groups and fields, backed by visible on-demand requests.
use super::*;
use crate::registers::{Catalogue, Context, Implementation, Sample, State};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
mod capability_cache_tests;
#[cfg(test)]
mod framework_tests;
mod mpu;
mod provenance;
#[cfg(test)]
mod running_tests;
#[cfg(test)]
mod shared_tests;
mod status;
pub(super) use mpu::draw as draw_mpu;
pub(super) use status::draw as draw_status;

pub(super) const ACTIONS: &[(&str, &str)] = &[
    ("Edit value", "edit-value"),
    ("↻ Read", "register-refresh"),
    ("Cancel read", "register-cancel"),
    ("Status", "register-status"),
    ("Find", "register-search"),
    ("Group", "register-filter"),
    ("Target / All", "register-definitions"),
    ("Probe caps", "register-probe"),
    ("Read bank", "register-bank-read"),
    ("MPU regions", "mpu"),
    ("M7 cache", "cache"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Group(usize, usize),
    Register(usize, usize),
    Field(usize, usize, usize),
}

// Measure terminal cells, so customer names and Chinese descriptions cannot displace values.
fn column(text: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let truncated = UnicodeWidthStr::width(text) > width;
    let limit = width.saturating_sub(usize::from(truncated));
    let mut result = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cells = ch.width().unwrap_or(0);
        if used + cells > limit {
            break;
        }
        result.push(ch);
        used += cells;
    }
    if truncated && width > 0 {
        result.push('…');
        used += 1;
    }
    result.push_str(&" ".repeat(width.saturating_sub(used)));
    result
}

// Only coalesce automatic work that has not yet reached the worker. In-flight
// samples still pass through the normal context, provenance and access checks.
const SEARCH_SETTLE: Duration = Duration::from_millis(30);
const SAVE_SETTLE: Duration = Duration::from_millis(300);

enum Save {
    Due(Instant),
    Sent(u64),
}

#[derive(Default)]
pub(super) struct RegisterUpdates {
    read_after: Option<Instant>,
    // A hint for this pass only. A cache hit has no work at read_after,
    // but a later snapshot can invalidate the value before that deadline.
    read_satisfied: bool,
    // One chance to show a committed, already valid result before the
    // regular frame. The following Home can arrive in the same batch.
    cache_frame: bool,
    // Kept across core/catalogue switches. The authoritative, committed value
    // is project.ui.register_views[scope], never the in-progress Find buffer.
    saves: BTreeMap<String, Save>,
}
impl RegisterUpdates {
    pub(super) fn settling(&self) -> bool {
        self.read_after.is_some()
    }
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.read_after
            .into_iter()
            .chain(self.save_deadline())
            .min()
    }
    fn save_deadline(&self) -> Option<Instant> {
        self.saves
            .values()
            .filter_map(|s| match s {
                Save::Due(at) => Some(*at),
                Save::Sent(_) => None,
            })
            .min()
    }
    pub(super) fn wait_deadline(&self) -> Option<Instant> {
        if self.read_satisfied {
            self.save_deadline()
        } else {
            self.deadline()
        }
    }
    pub(super) fn release_read(&mut self, now: Instant) {
        self.read_satisfied = false;
        if self.read_after.is_some_and(|at| now >= at) {
            crate::search_timing::mark("due");
            self.read_after = None;
            // A late UI wake can span the entire debounce. Preserve the
            // one-shot paint hint until the visible rows are validated.
        }
    }
    pub(super) fn saved(&mut self, id: u64, ok: bool) {
        if ok {
            self.saves
                .retain(|_, save| !matches!(save, Save::Sent(n) if *n == id));
        }
    }
}

// Drawing hints only. Never postpone dispatch, validation or preference saves.
#[derive(Default, Clone, Copy)]
enum SearchPaint {
    #[default]
    Normal,
    Opening,
    QueuedOpening(Instant),
    Settling,
    Reading {
        request: u64,
        until: Instant,
        busy: BusyFrame,
    },
    Ready(usize),
}

#[derive(Clone, Copy)]
enum BusyFrame {
    Pending,
    Shown,
    SnapshotReceived,
}

// Only the transient "reading" frame for a single automatic match can
// wait up to three frame intervals. The result can paint immediately, and
// the busy indicator still has a fixed deadline if the probe stalls.
const SEARCH_BUSY_DELAY: Duration = Duration::from_millis(75);

// Index only the inputs, never the permission decision. The catalogue and its
// index are replaced together on a configuration change. Discovery and other
// derived facts are compared *after* resolving the current physical evidence.
#[derive(Default)]
struct PolicyInputs {
    by_fact: BTreeMap<String, Vec<usize>>,
    unindexed: BTreeSet<usize>,
}

impl PolicyInputs {
    fn new(catalogue: &Catalogue) -> Self {
        let mut index = Self::default();
        for (i, register) in catalogue.registers.iter().enumerate() {
            let Ok(chain) = catalogue.read_dependencies(register) else {
                index.unindexed.insert(i);
                continue;
            };
            for dependency in chain {
                for condition in &dependency.conditions {
                    index
                        .by_fact
                        .entry(condition.fact.clone())
                        .or_default()
                        .push(i);
                }
                for condition in dependency
                    .present_if
                    .iter()
                    .chain(&dependency.access_rule.need_enable)
                    .chain(&dependency.access_rule.requires)
                {
                    index.by_fact.entry(condition.key()).or_default().push(i);
                }
            }
        }
        index
    }

    fn affected(
        &self,
        before: &BTreeMap<String, u64>,
        after: &BTreeMap<String, u64>,
    ) -> BTreeSet<usize> {
        let mut result = self.unindexed.clone();
        for (key, indices) in &self.by_fact {
            if before.get(key) != after.get(key) {
                result.extend(indices);
            }
        }
        result
    }
}

pub(super) struct RegisterView {
    search_paint: SearchPaint,
    configuration: (String, PathBuf),
    catalogue: Option<Catalogue>,
    source: String,
    error: Option<String>,
    pub(super) rows: Vec<Row>,
    open: BTreeSet<String>,
    fields: BTreeSet<String>,
    // A shared owner does not make distinct worker sessions/routes interchangeable.
    values: BTreeMap<(String, String, String), Sample>,
    previous: BTreeMap<(String, String, String), Sample>,
    owner_generations: BTreeMap<String, u64>,
    attempts: BTreeSet<(u64, u64, String, u32, String)>,
    runtime_state: String,
    pending: Option<(u64, Context)>,
    bank_pending: Option<[String; 2]>,
    probe_pending: Option<(u64, Context)>,
    pub(super) read_request: Option<Request>,
    status_popup: Option<status::Popup>,
    query: String,
    // Immutable for the lifetime of the loaded catalogue. Never cache eligibility:
    // runtime facts and observed absences still apply on every rebuild.
    search_text: Vec<String>,
    positions: BTreeMap<String, usize>,
    search_dirty: bool,
    // Only query changes can reuse row indices. Structural changes go
    // through rebuild() and invalidate every entry. Never cache values here.
    recent_rows: Vec<(String, Vec<Row>)>,
    search_original: String,
    pub(super) searching: bool,
    filter: usize,
    all_definitions: bool,
    facts: BTreeMap<String, u64>,
    policy_inputs: Option<PolicyInputs>,
    runtime_absent: BTreeSet<String>,
    pub(super) preference_scope: String,
    display_formats: BTreeMap<String, crate::registers::display::Format>,
    mpu_popup: Option<mpu::Popup>,
    vfp_write_targets: BTreeSet<String>,
    vfp_control_targets: BTreeSet<String>,
}
impl RegisterView {
    pub(super) fn clear_search_paint(&mut self) {
        self.search_paint = SearchPaint::Normal;
    }
    pub(super) fn before_search_input(&mut self, key: bool) {
        // Preserve the original (non-sliding) deadline across Ctrl+U and
        // subsequent text events, but never across pointer or resize events.
        if !(key && self.searching && matches!(self.search_paint, SearchPaint::QueuedOpening(_))) {
            self.clear_search_paint();
        }
    }
    pub(super) fn after_search_key(&mut self, was_editing: bool, queued: bool) {
        if !was_editing && self.searching {
            self.search_paint = if queued {
                // The console already holds the next key. Give the input
                // reader at most one frame to cross the shortcut boundary.
                SearchPaint::QueuedOpening(Instant::now() + super::FRAME_INTERVAL)
            } else {
                SearchPaint::Opening
            };
        } else if !self.searching && matches!(self.search_paint, SearchPaint::QueuedOpening(_)) {
            self.clear_search_paint();
        }
    }
    pub(super) fn finish_search_frame(&mut self) {
        // A slow read can already have shown its busy frame. Keep its ID
        // until the response arrives, without extending the deadline.
        match &mut self.search_paint {
            SearchPaint::Reading { busy, .. } => {
                if matches!(busy, BusyFrame::Pending) {
                    *busy = BusyFrame::Shown;
                }
            }
            _ => self.clear_search_paint(),
        }
    }

    pub(super) fn cache_view_available(&self) -> bool {
        self.catalogue
            .as_ref()
            .is_some_and(|c| c.cpu == "cortex-m7")
    }
    pub(super) fn edit_candidate(
        &self,
        row: usize,
        context: &Context,
    ) -> Result<super::writes::Candidate, String> {
        let catalogue = self
            .catalogue
            .as_ref()
            .ok_or("Select a register catalogue first")?;
        let (index, field) = match self.rows.get(row) {
            Some(Row::Register(i, _)) => (*i, None),
            Some(Row::Field(i, f, _)) => (*i, Some(*f)),
            _ => return Err("Select a register or field to edit".into()),
        };
        let register = &catalogue.registers[index];
        let mut title = register.name.clone();
        let mut bits = register.bits;
        let mut value = String::new();
        // The actual topology is checked by the engine. A sample must still match this core/frame.
        let sample = self.values.values().find(|sample| {
            sample.id == register.id
                && sample.context.core == context.core
                && sample.state == State::Valid
                && sample.applies_at(context, sample.owner.as_deref(), &self.owner_generations)
        });
        let selection = if let Some(field) = field {
            let field = &register.fields[field];
            title.push('.');
            title.push_str(&field.name);
            bits = field.segments.iter().map(|s| s.width).sum();
            if let Some(sample) = sample.and_then(|s| s.value.as_ref()) {
                value = field.extract(sample).map(|v| v.hex).unwrap_or_default();
            }
            crate::writes::Selection::Field {
                name: field.name.clone(),
            }
        } else {
            if let Some(sample) = sample.and_then(|s| s.value.as_ref()) {
                value = sample.hex.clone();
            }
            crate::writes::Selection::Register
        };
        let reason = if register.writer.is_none() || register.write.is_none() {
            Some("No independent writer and write semantics are declared for this object.".into())
        } else if !register.access.writable() {
            Some("Register is read-only.".into())
        } else if self
            .catalogue
            .as_ref()
            .unwrap()
            .implementation(register, &self.facts)
            .0
            == Implementation::No
        {
            Some("Capability conditions exclude this register; see Status for their source.".into())
        } else if let Some(crate::registers::Writer::Vfp { name }) = &register.writer {
            match name.as_str() {
                "fpscr" if !self.vfp_control_targets.contains(&context.core) => Some("FPSCR needs a separate registers.vfp_control_write_command and physical TCL target.".into()),
                "fpscr" if field.is_none() => Some("Select one FPSCR control field: AHP, DN, FZ or RMode.".into()),
                "fpscr" => None,
                _ if !self.vfp_write_targets.contains(&context.core) => Some("Configure the independent registers.vfp_write_command and this core's TCL target before editing VFP storage.".into()),
                _ => None,
            }
        } else {
            None
        };
        Ok(super::writes::Candidate {
            target: json!({"kind":"register","id":register.id}),
            selection,
            title,
            bits,
            value,
            reason,
        })
    }
    pub(super) fn load(project: &Project) -> Self {
        let core = project
            .preference_core
            .as_deref()
            .or_else(|| project.cores.first().map(|core| core.name.as_str()))
            .unwrap_or("default");
        Self::load_config(&project.registers_for_core(core))
    }
    fn load_config(config: &crate::registers::Config) -> Self {
        let (catalogue, source, error) = match config.load() {
            Ok(Some((catalogue, source))) => (Some(catalogue), source, None),
            Ok(None) => (None, String::new(), None),
            Err(error) => (None, String::new(), Some(error)),
        };
        let mut view = Self {
            search_paint: SearchPaint::Normal,
            configuration: (config.cpu.clone(), config.catalogue.clone()),
            catalogue,
            source,
            error,
            rows: vec![],
            open: BTreeSet::from(["core".into()]),
            fields: BTreeSet::new(),
            values: BTreeMap::new(),
            owner_generations: BTreeMap::new(),
            previous: BTreeMap::new(),
            attempts: BTreeSet::new(),
            runtime_state: String::new(),
            pending: None,
            bank_pending: None,
            probe_pending: None,
            read_request: None,
            status_popup: None,
            query: String::new(),
            search_text: Vec::new(),
            positions: BTreeMap::new(),
            search_dirty: false,
            recent_rows: Vec::new(),
            search_original: String::new(),
            searching: false,
            filter: 0,
            all_definitions: false,
            facts: config.facts.clone(),
            policy_inputs: None,
            runtime_absent: BTreeSet::new(),
            preference_scope: String::new(),
            display_formats: BTreeMap::new(),
            mpu_popup: None,
            vfp_write_targets: config.vfp_storage_targets(),
            vfp_control_targets: config.vfp_control_targets(),
        };
        view.index_search_text();
        view.rebuild();
        view
    }
    fn index_search_text(&mut self) {
        self.positions.clear();
        self.search_text = self
            .catalogue
            .iter()
            .flat_map(|catalogue| &catalogue.registers)
            .enumerate()
            .map(|(index, r)| {
                self.positions.insert(r.id.clone(), index);
                format!("{} {} {}", r.name, r.description, r.id).to_lowercase()
            })
            .collect();
    }
    pub(super) fn enabled(&self) -> bool {
        self.catalogue.is_some() || self.error.is_some()
    }
    fn matches(&self, index: usize, query: &str) -> bool {
        if !query.is_empty() && !self.search_text[index].contains(query) {
            return false;
        }
        let register = &self.catalogue.as_ref().unwrap().registers[index];
        self.all_definitions
            || (self
                .catalogue
                .as_ref()
                .unwrap()
                .implementation(register, &self.facts)
                .0
                != Implementation::No
                && !self.runtime_absent.contains(&register.id))
    }
    fn group_matches(&self, index: usize, query: &str) -> bool {
        let Some(catalogue) = &self.catalogue else {
            return false;
        };
        let group = &catalogue.groups[index];
        catalogue
            .registers
            .iter()
            .enumerate()
            .any(|(i, r)| r.group == group.id && self.matches(i, query))
            || catalogue.groups.iter().enumerate().any(|(i, g)| {
                g.parent.as_deref() == Some(&group.id) && self.group_matches(i, query)
            })
    }
    fn append_group(&mut self, index: usize, depth: usize, query: &str) {
        let catalogue = self.catalogue.as_ref().unwrap();
        let group = catalogue.groups[index].id.clone();
        if !self.open.contains(&group) && self.query.is_empty() {
            if self.group_matches(index, query) {
                self.rows.push(Row::Group(index, depth));
            }
            return;
        }
        // For an expanded branch, its emitted rows already tell us whether
        // it matched. Don't search every description again for each ancestor.
        let start = self.rows.len();
        self.rows.push(Row::Group(index, depth));
        let registers: Vec<_> = catalogue
            .registers
            .iter()
            .enumerate()
            .filter(|(i, r)| r.group == group && self.matches(*i, query))
            .map(|(i, _)| i)
            .collect();
        let children: Vec<_> = catalogue
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.parent.as_deref() == Some(&group))
            .map(|(i, _)| i)
            .collect();
        for index in registers {
            self.rows.push(Row::Register(index, depth + 1));
            let register = &self.catalogue.as_ref().unwrap().registers[index];
            if self.fields.contains(&register.id) {
                for field in 0..register.fields.len() {
                    self.rows.push(Row::Field(index, field, depth + 2));
                }
            }
        }
        for child in children {
            self.append_group(child, depth + 1, query);
        }
        if self.rows.len() == start + 1 {
            self.rows.pop();
        }
    }
    fn refresh_search_rows(&mut self) {
        if self.search_dirty {
            self.commit_search_rows();
        }
    }
    fn commit_search_rows(&mut self) {
        // Alternating several exact filters is common. Cache only small
        // trees, in recency order. Actual reads, sample ownership and access
        // policy are still checked against the current context every time.
        if let Some(pos) = self.recent_rows.iter().position(|(q, _)| q == &self.query) {
            let entry = self.recent_rows.remove(pos);
            self.rows.clone_from(&entry.1);
            self.recent_rows.push(entry);
            self.search_dirty = false;
            crate::search_timing::mark("search_rows_reused");
            return;
        }
        self.build_rows();
        if (1..=128).contains(&self.query.len()) && (1..=32).contains(&self.rows.len()) {
            if self.recent_rows.len() == 16 {
                self.recent_rows.remove(0);
            }
            self.recent_rows
                .push((self.query.clone(), self.rows.clone()));
        }
    }
    fn rebuild(&mut self) {
        // Changes to the catalogue, expanded fields, filter, capabilities
        // or runtime availability can all change the visible tree.
        self.recent_rows.clear();
        self.build_rows();
    }
    fn build_rows(&mut self) {
        self.search_dirty = false;
        self.rows.clear();
        let Some(catalogue) = &self.catalogue else {
            return;
        };
        let filter = ["", "core", "simd", "system"][self.filter];
        let roots: Vec<_> = catalogue
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.parent.is_none() && (filter.is_empty() || g.id == filter))
            .map(|(i, _)| i)
            .collect();
        let query = self.query.to_lowercase();
        for root in roots {
            self.append_group(root, 0, &query);
        }
    }
    fn toggle(&mut self, row: usize, expand: Option<bool>) -> bool {
        let Some(row) = self.rows.get(row).cloned() else {
            return false;
        };
        let catalogue = self.catalogue.as_ref().unwrap();
        let (set, id) = match row {
            Row::Group(index, _) => (&mut self.open, catalogue.groups[index].id.clone()),
            Row::Register(index, _) if !catalogue.registers[index].fields.is_empty() => {
                (&mut self.fields, catalogue.registers[index].id.clone())
            }
            _ => return false,
        };
        let changed = if expand.unwrap_or(!set.contains(&id)) {
            set.insert(id)
        } else {
            set.remove(&id)
        };
        if changed {
            self.rebuild();
        }
        changed
    }
    fn register_index(&self, row: usize) -> Option<usize> {
        match self.rows.get(row)? {
            Row::Register(index, _) | Row::Field(index, _, _) => Some(*index),
            _ => None,
        }
    }
    fn owner(&self, project: &Project, context: &Context, index: usize) -> Option<String> {
        // Topology is project-wide. Per-core reader overrides do not change
        // ownership, so looking up a row needn't clone the routes and facts.
        let topology = &project.registers.topology;
        let scope = self.catalogue.as_ref()?.registers[index].scope;
        if scope == crate::registers::Scope::Chip && topology.chip.is_empty() {
            let mut topology = topology.clone();
            topology.chip = project.debug.chip.clone();
            return topology.owner(scope, &context.core);
        }
        topology.owner(scope, &context.core)
    }
    fn sample(&self, project: &Project, context: &Context, index: usize) -> Option<&Sample> {
        let id = &self.catalogue.as_ref()?.registers[index].id;
        self.values.get(&(
            self.owner(project, context, index)
                .unwrap_or_else(|| format!("unknown:{}", context.core)),
            id.clone(),
            context.core.clone(),
        ))
    }
}

impl App {
    fn active_register_config(&self) -> Cow<'_, crate::registers::Config> {
        // A generic or single-profile project can borrow the routes and facts
        // directly. Always resolve overrides when a project defines them.
        if self
            .project
            .cores
            .iter()
            .all(|core| core.registers.is_none())
        {
            return Cow::Borrowed(&self.project.registers);
        }
        let core = self
            .snapshot
            .core
            .as_ref()
            .map(|core| core.name.as_str())
            .or(self.project.preference_core.as_deref())
            .or_else(|| self.project.cores.first().map(|core| core.name.as_str()))
            .unwrap_or("default");
        Cow::Owned(self.project.registers_for_core(core))
    }
    pub(super) fn sync_register_configuration(&mut self) {
        let config = self.active_register_config();
        if self.register_view.configuration.0 != config.cpu
            || self.register_view.configuration.1 != config.catalogue
        {
            if let Some(request) = &self.register_view.read_request {
                request.cancel_read();
            }
            self.register_view = RegisterView::load_config(&config);
            self.selections[pane::REGS] = 0;
            if self.pane == pane::REGS {
                self.selection = 0;
            }
        } else {
            let storage = config.vfp_storage_targets();
            let control = config.vfp_control_targets();
            self.register_view.vfp_write_targets = storage;
            self.register_view.vfp_control_targets = control;
        }
    }
    pub(super) fn sync_register_sample_validity(&mut self) {
        if self.register_view.runtime_state != self.snapshot.state {
            // A stopped attempt cannot suppress the first safe AP read after run.
            self.register_view.attempts.clear();
            self.register_view.runtime_state = self.snapshot.state.clone();
        }
        let context = self.register_context();
        let generations = &self.snapshot.register_owner_generations;
        if generations != &self.register_view.owner_generations {
            let mut topology = self.project.registers.topology.clone();
            if topology.chip.is_empty() {
                topology.chip = self.project.debug.chip.clone();
            }
            let catalogue = self.register_view.catalogue.as_ref();
            let positions = &self.register_view.positions;
            let previous = &self.register_view.owner_generations;
            self.register_view.attempts.retain(|(_, _, core, _, id)| {
                !catalogue
                    .and_then(|c| positions.get(id).map(|&index| &c.registers[index]))
                    .and_then(|register| topology.owner(register.scope, core))
                    .is_some_and(|owner| generations.get(&owner) != previous.get(&owner))
            });
            self.register_view.owner_generations.clone_from(generations);
        }
        self.register_view
            .attempts
            .retain(|(session, generation, core, frame, _)| {
                (*session, *generation, core.as_str(), *frame)
                    == (
                        context.session,
                        context.generation,
                        context.core.as_str(),
                        context.frame,
                    )
            });
        // Most snapshots have no explicit invalidations. Don't rescan every
        // valid sample in the snapshot once per cached value on each wake.
        let invalidations: Vec<_> = self
            .snapshot
            .register_samples
            .iter()
            .filter(|s| s.state == State::Stale)
            .collect();
        for (key, sample) in &mut self.register_view.values {
            if sample.context.core != context.core || sample.state != State::Valid {
                continue;
            }
            let engine_invalidated = invalidations.iter().any(|item| {
                item.id == sample.id && item.owner == sample.owner && item.context == sample.context
            });
            if !matches!(
                self.snapshot.state.as_str(),
                state::STOPPED | state::RUNNING
            ) || !sample.runtime_matches(self.snapshot.state == state::STOPPED)
                || engine_invalidated
                || !sample.applies_at(&context, sample.owner.as_deref(), generations)
            {
                self.register_view
                    .previous
                    .insert(key.clone(), sample.clone());
                sample.stale();
            }
        }
    }
    fn sync_register_absence(&mut self) {
        let context = self.register_context();
        // Idle ticks need only reconsider observed absences. Resolving the
        // owner of every catalogue entry here clones the per-core routing
        // configuration even when no register has ever been read.
        let candidates: BTreeSet<_> = self
            .register_view
            .values
            .values()
            .filter(|sample| {
                sample.implementation == Implementation::No
                    || sample.reason == crate::registers::Reason::HardwareNotImplemented
            })
            .map(|sample| sample.id.as_str())
            .collect();
        let absent = self
            .register_view
            .catalogue
            .as_ref()
            .filter(|_| self.snapshot.state == state::STOPPED)
            .map(|_| {
                candidates
                    .into_iter()
                    .filter_map(|id| {
                        let &index = self.register_view.positions.get(id)?;
                        let sample = self.register_view.sample(&self.project, &context, index)?;
                        (sample.applies_at(
                            &context,
                            self.register_view
                                .owner(&self.project, &context, index)
                                .as_deref(),
                            &self.register_view.owner_generations,
                        ) && (sample.implementation == Implementation::No
                            || sample.reason == crate::registers::Reason::HardwareNotImplemented))
                            .then(|| id.to_owned())
                    })
                    .collect()
            })
            .unwrap_or_default();
        if self.register_view.runtime_absent != absent {
            self.register_view.runtime_absent = absent;
            self.register_view.rebuild();
            self.selections[pane::REGS] = self
                .selected(pane::REGS)
                .min(self.register_view.rows.len().saturating_sub(1));
            if self.pane == pane::REGS {
                self.selection = self.selections[pane::REGS];
            }
        }
    }
    pub(super) fn queued_search_key(&self, key: &KeyEvent) -> bool {
        !self.quitting
            && self.setup.is_none()
            && self.side_pane == pane::REGS
            && self.view_rects[pane::REGS].height > 0
            && (self.register_view.searching
                || (self.register_updates.settling()
                    && matches!(key.code, KeyCode::Home | KeyCode::Enter))
                || (self.pane == pane::REGS
                    && !self.console_view.focused
                    && self.register_view.enabled()
                    && key.modifiers.is_empty()
                    && key.code == KeyCode::Char('s')))
    }
    pub(super) fn hold_search_read(&self, queued: Option<&KeyEvent>, already_held: bool) -> bool {
        !already_held
            && self.register_updates.settling()
            && queued.is_some_and(|key| self.queued_search_key(key))
    }
    pub(super) fn search_frame_kind(&self) -> screen::FrameKind {
        match self.register_view.search_paint {
            SearchPaint::Ready(_) => screen::FrameKind::SearchResult,
            SearchPaint::Reading { .. } if self.reading_search_result() => {
                screen::FrameKind::SearchBusy
            }
            _ => screen::FrameKind::Normal,
        }
    }
    pub(super) fn reading_search_result(&self) -> bool {
        !self.quitting
            && self.setup.is_none()
            && self.side_pane == pane::REGS
            && self.view_rects[pane::REGS].height > 0
            && !self.register_view.searching
            && self.snapshot.state == state::STOPPED
            && self.pending_commands.len() == 1
            && matches!(self.register_view.search_paint, SearchPaint::Reading { request, .. }
                if self.register_view.pending.as_ref().is_some_and(|(id, ctx)|
                    *id == request && *ctx == self.register_context()))
    }
    // The worker publishes a snapshot before the read reply. On a slow read
    // the busy indicator can already be visible, but only the reply can
    // populate the UI value. Keep the dirty frame for at most one more frame
    // interval, once, without delaying the first busy frame or any input.
    pub(super) fn coalesce_search_snapshot(&mut self) {
        let SearchPaint::Reading {
            request,
            busy: BusyFrame::Shown,
            ..
        } = self.register_view.search_paint
        else {
            return;
        };
        if !self.reading_search_result() {
            return;
        }
        let view = &self.register_view;
        let context = self.register_context();
        if self.snapshot.register_samples.iter().any(|sample| {
            sample.id.eq_ignore_ascii_case(&view.query)
                && sample.state == State::Valid
                && sample.value.is_some()
                && sample.context == context
                && sample.runtime_matches(true)
                && view.positions.get(&sample.id).is_some_and(|&index| {
                    sample.applies_at(
                        &context,
                        view.owner(&self.project, &context, index).as_deref(),
                        &view.owner_generations,
                    )
                })
        }) {
            self.register_view.search_paint = SearchPaint::Reading {
                request,
                until: Instant::now() + super::FRAME_INTERVAL,
                busy: BusyFrame::SnapshotReceived,
            };
            crate::search_timing::mark("coalesce_snapshot");
        }
    }
    pub(super) fn register_draw_at(&self, normal: Instant, now: Instant, queued: bool) -> Instant {
        let view = &self.register_view;
        if self.quitting
            || self.setup.is_some()
            || self.side_pane != pane::REGS
            || self.view_rects[pane::REGS].height == 0
        {
            return normal;
        }
        if queued {
            return normal;
        }
        match view.search_paint {
            SearchPaint::Opening if view.searching => now,
            SearchPaint::QueuedOpening(until)
                if view.searching
                    && self.snapshot.state == state::STOPPED
                    && self.pending_commands.is_empty() =>
            {
                normal.max(until)
            }
            // Don't start a paint of an empty result just before the existing
            // read deadline. Dispatch still rechecks the current permissions.
            SearchPaint::Settling
                if !view.searching
                    && self.snapshot.state == state::STOPPED
                    && self.pending_commands.is_empty() =>
            {
                self.register_updates
                    .read_after
                    .map_or(normal, |at| normal.max(at))
            }
            SearchPaint::Reading { until, .. } if self.reading_search_result() => normal.max(until),
            SearchPaint::Ready(index)
                if !view.searching && self.snapshot.state == state::STOPPED =>
            {
                let top = self.view_tops[pane::REGS];
                let visible = view
                    .rows
                    .iter()
                    .skip(top)
                    .take(usize::from(self.view_rects[pane::REGS].height))
                    .any(|row| matches!(row, Row::Register(i, _) if *i == index));
                if visible
                    && view.category(&self.project, &self.register_context(), index, true)
                        == status::Category::Valid
                {
                    now
                } else {
                    normal
                }
            }
            _ => normal,
        }
    }

    pub(super) fn register_read_pending(&self) -> bool {
        self.register_view.pending.is_some() || self.register_view.probe_pending.is_some()
    }
    pub(super) fn cancel_register_read(&mut self) -> bool {
        if !self.register_read_pending() {
            return false;
        }
        self.register_view.clear_search_paint();
        if let Some(request) = &self.register_view.read_request {
            request.cancel_read();
            if let Some((_, context)) = self
                .register_view
                .pending
                .as_ref()
                .or(self.register_view.probe_pending.as_ref())
            {
                let ids: Vec<String> = if request.method == method::REGISTERS_PROBE {
                    crate::registers::capabilities::PROBE_IDS
                        .iter()
                        .map(|id| (*id).into())
                        .collect()
                } else if let Some(ids) = &self.register_view.bank_pending {
                    ids.to_vec()
                } else {
                    vec![]
                };
                for id in ids {
                    self.register_view.attempts.insert((
                        context.session,
                        context.generation,
                        context.core.clone(),
                        context.frame,
                        id,
                    ));
                }
            }
            self.notice =
                "Cancelling register read; waiting for the current transaction to finish.".into();
        }
        true
    }
    fn finish_register_read(&mut self, id: u64) -> bool {
        if self
            .register_view
            .read_request
            .as_ref()
            .is_some_and(|r| r.id == id)
        {
            return self
                .register_view
                .read_request
                .take()
                .unwrap()
                .read_cancel
                .load(std::sync::atomic::Ordering::Relaxed);
        }
        false
    }
    pub(super) fn sync_register_preferences(&mut self) {
        let Some(catalogue) = &self.register_view.catalogue else {
            return;
        };
        let mut context = self.register_context();
        if self.snapshot.core.is_none()
            && let Some(core) = self.project.cores.first()
        {
            context.core = core.name.clone();
        }
        let chip = if self.project.debug.chip.is_empty() {
            let endpoint = self
                .snapshot
                .core
                .as_ref()
                .map(|core| core.endpoint.as_str())
                .or_else(|| {
                    self.project
                        .cores
                        .first()
                        .map(|core| core.endpoint.as_str())
                })
                .unwrap_or(&self.project.target.endpoint);
            format!("unidentified:{}:{endpoint}", self.project.target.mode)
        } else {
            self.project.debug.chip.clone()
        };
        let scope = serde_json::to_string(&(
            &chip,
            &context.core,
            &catalogue.cpu,
            &catalogue.architecture,
            &self.register_view.source,
            catalogue.version,
        ))
        .unwrap();
        if scope == self.register_view.preference_scope {
            return;
        }
        let migrate = self.project.ui.register_views.is_empty();
        let mut preferences = self
            .project
            .ui
            .register_views
            .get(&scope)
            .cloned()
            .filter(|p| p.validate().is_ok())
            .unwrap_or_default();
        preferences
            .open
            .retain(|id| catalogue.groups.iter().any(|group| &group.id == id));
        preferences
            .fields
            .retain(|id| catalogue.register(id).is_some_and(|r| !r.fields.is_empty()));
        preferences.formats.retain(|object, format| {
            let Ok((id, field)) = serde_json::from_str::<(String, Option<String>)>(object) else {
                return false;
            };
            let Some(register) = catalogue.register(&id) else {
                return false;
            };
            let bits = if let Some(field) = &field {
                let Some(field) = register.fields.iter().find(|f| &f.name == field) else {
                    return false;
                };
                field.segments.iter().map(|segment| segment.width).sum()
            } else {
                register.bits
            };
            crate::registers::display::choices(bits, field.is_some())
                .iter()
                .any(|(choice, _)| choice == format)
        });
        if migrate {
            for (index, register) in catalogue.registers.iter().enumerate() {
                let Some(owner) = self.register_view.owner(&self.project, &context, index) else {
                    continue;
                };
                for field in std::iter::once(None).chain(register.fields.iter().map(Some)) {
                    let name = field
                        .map(|field| format!("{}.{}", register.name, field.name))
                        .unwrap_or_else(|| register.name.clone());
                    let key = format!(
                        "register:{}:{}:{}:{name}",
                        self.project.debug.chip, catalogue.cpu, owner
                    );
                    let legacy = format!("register:{}", register.id);
                    if let Some(radix) = self.project.ui.formats.get(&key).or_else(|| {
                        if field.is_none() {
                            self.project.ui.formats.get(&legacy)
                        } else {
                            None
                        }
                    }) {
                        let object =
                            serde_json::to_string(&(&register.id, field.map(|field| &field.name)))
                                .unwrap();
                        preferences.formats.entry(object).or_insert(
                            crate::registers::display::Format::Unsigned { radix: *radix },
                        );
                    }
                }
            }
        }
        self.project
            .ui
            .register_views
            .insert(scope.clone(), preferences.clone());
        self.register_view.preference_scope = scope;
        self.register_view.open = preferences.open;
        self.register_view.fields = preferences.fields;
        self.register_view.filter = usize::from(preferences.filter);
        self.register_view.all_definitions = preferences.all_definitions;
        self.register_view.query = preferences.query;
        self.register_view.display_formats = preferences.formats;
        self.register_view.searching = false;
        self.register_view.mpu_popup = None;
        if self
            .formats
            .popup
            .as_ref()
            .is_some_and(|item| item.register.is_some())
        {
            self.formats.popup = None;
        }
        self.register_view.rebuild();
        self.view_tops[pane::REGS] = 0;
        self.selections[pane::REGS] = 0;
        if self.pane == pane::REGS {
            self.selection = 0;
        }
    }
    pub(super) fn save_register_preferences(&mut self, engine: Option<&EngineHandle>) {
        self.stage_register_preferences(engine, false);
    }
    fn stage_register_preferences(&mut self, engine: Option<&EngineHandle>, search: bool) {
        let preferences = crate::registers::display::Preferences {
            open: self.register_view.open.clone(),
            fields: self.register_view.fields.clone(),
            filter: self.register_view.filter as u8,
            all_definitions: self.register_view.all_definitions,
            // A mouse click can persist the tree while Find still contains a draft.
            query: if self.register_view.searching {
                self.register_view.search_original.clone()
            } else {
                self.register_view.query.clone()
            },
            formats: self.register_view.display_formats.clone(),
        };
        if let Err(error) = preferences.validate() {
            self.notice = error;
            return;
        }
        let scope = self.register_view.preference_scope.clone();
        if scope.is_empty() {
            return;
        }
        if search && self.project.ui.register_views.get(&scope) == Some(&preferences) {
            return;
        }
        self.project
            .ui
            .register_views
            .insert(scope.clone(), preferences);
        if let Some(engine) = engine {
            if search {
                self.register_updates
                    .saves
                    .insert(scope, Save::Due(Instant::now() + SAVE_SETTLE));
            } else {
                self.send_register_save(engine, scope);
            }
        }
    }
    fn send_register_save(&mut self, engine: &EngineHandle, scope: String) {
        let id = self.next_id;
        self.next_id += 1;
        let preferences = &self.project.ui.register_views[&scope];
        self.register_updates
            .saves
            .insert(scope.clone(), Save::Sent(id));
        match engine.send(Request::new(
            id,
            method::REGISTER_PREFERENCES,
            json!({"scope":scope,"preferences":preferences}),
        )) {
            Ok(()) => {
                self.formats.pending_save.insert(id);
            }
            Err(error) => {
                self.notice = format!("Cannot save register display preferences: {error}")
            }
        }
    }
    pub(super) fn flush_register_saves(&mut self, engine: Option<&EngineHandle>, now: Instant) {
        let Some(engine) = engine else { return };
        let due: Vec<_> = self
            .register_updates
            .saves
            .iter()
            .filter(|(_, s)| matches!(s, Save::Due(at) if now >= *at))
            .map(|(scope, _)| scope.clone())
            .collect();
        for scope in due {
            self.send_register_save(engine, scope);
        }
    }
    pub(super) fn finish_register_saves(&mut self) -> Result<(), String> {
        for scope in self.register_updates.saves.keys() {
            self.project
                .save_register_view(scope, &self.project.ui.register_views[scope])?;
        }
        self.register_updates.saves.clear();
        Ok(())
    }
    pub(super) fn register_display_format(
        &self,
        object: &str,
    ) -> crate::registers::display::Format {
        self.register_view
            .display_formats
            .get(object)
            .copied()
            .unwrap_or_default()
    }
    pub(super) fn set_register_display_format(
        &mut self,
        scope: &str,
        object: String,
        format: crate::registers::display::Format,
        engine: Option<&EngineHandle>,
    ) {
        if scope != self.register_view.preference_scope {
            return;
        }
        self.register_view.display_formats.insert(object, format);
        self.save_register_preferences(engine);
    }
    pub(super) fn read_register_bank(&mut self, engine: Option<&EngineHandle>) {
        if self.demo
            || engine.is_none()
            || self.snapshot.state != state::STOPPED
            || self.register_view.pending.is_some()
            || self.register_view.probe_pending.is_some()
        {
            return;
        }
        let Some(index) = self.register_view.register_index(self.selected(pane::REGS)) else {
            return;
        };
        let id = &self.register_view.catalogue.as_ref().unwrap().registers[index].id;
        let Some((kind, index)) = crate::registers::selector::register_selection(id) else {
            self.notice =
                "Select an indexed MPU region or PMU event counter to read its bank.".into();
            return;
        };
        let context = self.register_context();
        if context.frame != 0
            || self
                .snapshot
                .register_probe
                .as_ref()
                .is_none_or(|p| p.context != context)
        {
            self.notice =
                "Probe this physical core at frame 0 before reading a selector bank.".into();
            return;
        }
        if self.active_register_config().selector_command.is_empty() {
            self.notice =
                "A verified selector command must be declared; direct Read remains available."
                    .into();
            return;
        }
        let request_id = self.next_id;
        self.register_view.pending = Some((request_id, context.clone()));
        self.register_view.bank_pending = Some(kind.ids(index));
        self.submit(
            engine,
            method::REGISTERS_SELECT,
            json!({"context":context,"kind":kind,"index":index}),
        );
        if !self.pending_commands.contains(&request_id) {
            self.register_view.pending = None;
            self.register_view.bank_pending = None;
        }
    }
    pub(super) fn sync_register_capabilities(&mut self) {
        let config = self.active_register_config();
        let context = self.register_context();
        let facts = if self.snapshot.state == state::STOPPED
            && let Some(catalogue) = &self.register_view.catalogue
        {
            let mut topology = Cow::Borrowed(&config.topology);
            if topology.chip.is_empty() && !self.project.debug.chip.is_empty() {
                topology.to_mut().chip.clone_from(&self.project.debug.chip);
            }
            catalogue.observation_facts_for_owners(
                &config.facts,
                self.snapshot.register_probe.as_ref(),
                &self.snapshot.register_samples,
                &context,
                &topology,
            )
        } else {
            self.snapshot
                .register_probe
                .as_ref()
                .filter(|p| p.context == context && self.snapshot.state == state::STOPPED)
                .map(|p| p.effective(&config.facts))
                .unwrap_or_else(|| config.facts.clone())
        };
        if facts != self.register_view.facts {
            crate::search_timing::mark("policy");
            let stopped = self.snapshot.state == state::STOPPED;
            let mut changed = BTreeSet::new();
            let mut denied = BTreeSet::new();
            if let Some(catalogue) = &self.register_view.catalogue {
                let inputs = self
                    .register_view
                    .policy_inputs
                    .get_or_insert_with(|| PolicyInputs::new(catalogue));
                for index in inputs.affected(&self.register_view.facts, &facts) {
                    let register = &catalogue.registers[index];
                    let policy = |facts: &BTreeMap<String, u64>| {
                        (
                            catalogue.implementation(register, facts).0,
                            catalogue
                                .access_denial(register, facts, stopped, None)
                                .map(|(reason, _)| reason),
                            catalogue.automatic_read(register, facts),
                        )
                    };
                    let before = policy(&self.register_view.facts);
                    let after = policy(&facts);
                    if before != after {
                        changed.insert(register.id.clone());
                        if after.0 == Implementation::No || after.1.is_some() {
                            denied.insert(register.id.clone());
                        }
                    }
                }
            }
            crate::search_timing::mark("policy_done");
            let core = &context.core;
            self.register_view.facts = facts;
            for sample in self.register_view.values.values_mut() {
                if &sample.context.core == core && denied.contains(&sample.id) {
                    sample.stale();
                }
            }
            // New observations can unlock a previously attempted register.
            // Unchanged eligibility keeps both valid data and retry suppression.
            self.register_view
                .attempts
                .retain(|(_, _, attempted_core, _, id)| {
                    attempted_core != core || !changed.contains(id)
                });
            if !changed.is_empty() || self.register_view.search_dirty {
                self.register_view.rebuild();
                self.selections[pane::REGS] = self
                    .selected(pane::REGS)
                    .min(self.register_view.rows.len().saturating_sub(1));
                if self.pane == pane::REGS {
                    self.selection = self.selections[pane::REGS];
                }
            }
        }
        if let Some(probe) = &self.snapshot.register_probe
            && probe.context == context
            && self.snapshot.state == state::STOPPED
        {
            for sample in &probe.samples {
                if sample.context != context {
                    continue;
                }
                let Some(&index) = self.register_view.positions.get(&sample.id) else {
                    continue;
                };
                let owner = self.register_view.owner(&self.project, &context, index);
                if owner != sample.owner {
                    continue;
                }
                let Some(owner) = owner else {
                    continue;
                };
                let key = (owner, sample.id.clone(), context.core.clone());
                if self
                    .register_view
                    .values
                    .get(&key)
                    .is_none_or(|old| old.timestamp_ms <= sample.timestamp_ms)
                {
                    self.register_view.values.insert(key, sample.clone());
                }
                self.register_view.attempts.insert((
                    context.session,
                    context.generation,
                    context.core.clone(),
                    context.frame,
                    sample.id.clone(),
                ));
            }
        }
    }
    pub(super) fn probe_registers(&mut self, engine: Option<&EngineHandle>) {
        if self.demo
            || engine.is_none()
            || !self.register_view.enabled()
            || self.snapshot.state != state::STOPPED
            || self.register_view.pending.is_some()
            || self.register_view.probe_pending.is_some()
        {
            return;
        }
        let context = self.register_context();
        if context.frame != 0 {
            self.notice = "Select physical frame 0 before probing capabilities.".into();
            return;
        }
        let id = self.next_id;
        self.register_view.probe_pending = Some((id, context.clone()));
        self.submit(engine, method::REGISTERS_PROBE, json!({"context":context}));
        if !self.pending_commands.contains(&id) {
            self.register_view.probe_pending = None;
        }
    }
    pub(super) fn register_probe_response(
        &mut self,
        id: u64,
        result: &Value,
        error: Option<&str>,
    ) -> bool {
        let Some((pending, context)) = self.register_view.probe_pending.clone() else {
            return false;
        };
        if pending != id {
            return false;
        }
        self.register_view.probe_pending = None;
        let cancelled = self.finish_register_read(id);
        self.pending_commands.remove(&id);
        self.fx.response(id, error.is_none() && !cancelled);
        if cancelled {
            self.notice = error
                .unwrap_or("Register read cancelled; late results discarded.")
                .into();
            return true;
        }
        if context != self.register_context() || self.snapshot.state != state::STOPPED {
            return true;
        }
        if let Some(error) = error {
            self.notice = format!("Capability probe: {error}");
            return true;
        }
        if let Ok(probe) = crate::registers::capabilities::Probe::deserialize(&result["probe"])
            && probe.context == context
        {
            self.notice = format!(
                "Capability probe: {} facts · {} · {}. Raw evidence in Log.",
                probe.facts.len(),
                probe.outcomes(),
                probe
                    .identity
                    .as_ref()
                    .map(|i| format!(
                        "{} {}",
                        i.model.as_deref().unwrap_or("Unknown CPU"),
                        i.revision_name
                    ))
                    .unwrap_or_else(|| "Unknown CPU".into())
            );
            self.snapshot.register_probe = Some(probe);
            self.sync_register_capabilities();
        } else {
            self.notice = "Invalid or expired capability probe response".into();
        }
        true
    }
    pub(super) fn register_context(&self) -> Context {
        Context {
            session: self.snapshot.register_session,
            generation: self
                .snapshot
                .register_generation
                .unwrap_or(self.snapshot.generation),
            core: self
                .snapshot
                .core
                .as_ref()
                .map(|core| core.name.clone())
                .unwrap_or_else(|| "default".into()),
            frame: self.snapshot.frame.level,
        }
    }
    pub(super) fn register_action_labels(&self) -> Vec<&'static str> {
        ACTIONS.iter().map(|(label, _)| *label).collect()
    }
    pub(super) fn start_register_search(&mut self) {
        if !self.register_view.enabled() {
            return;
        }
        self.select_pane(pane::REGS);
        if !self.register_view.searching {
            self.register_view
                .search_original
                .clone_from(&self.register_view.query);
        }
        self.register_view.searching = true;
        crate::search_timing::mark("open");
    }
    pub(super) fn filter_registers(&mut self, engine: Option<&EngineHandle>) {
        self.register_view.filter = (self.register_view.filter + 1) % 4;
        self.register_view.rebuild();
        self.selection = 0;
        self.view_tops[pane::REGS] = 0;
        self.save_register_preferences(engine);
    }
    pub(super) fn toggle_register_definitions(&mut self, engine: Option<&EngineHandle>) {
        self.register_view.all_definitions = !self.register_view.all_definitions;
        self.register_view.rebuild();
        self.selection = 0;
        self.view_tops[pane::REGS] = 0;
        self.save_register_preferences(engine);
    }
    pub(super) fn register_key(&mut self, key: KeyEvent, engine: Option<&EngineHandle>) -> bool {
        if !self.register_view.enabled() {
            return false;
        }
        if self.register_view.searching {
            match key.code {
                KeyCode::Esc => {
                    self.register_view.query = self.register_view.search_original.clone();
                    self.register_view.searching = false;
                }
                KeyCode::Enter => {
                    self.register_view.searching = false;
                    crate::search_timing::mark("enter");
                    self.register_updates.read_after = Some(Instant::now() + SEARCH_SETTLE);
                    self.register_updates.read_satisfied = false;
                    self.register_updates.cache_frame = true;
                    self.stage_register_preferences(engine, true);
                }
                KeyCode::Backspace => {
                    self.register_view.query.pop();
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.register_view.query.clear()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.register_view.query.push(c)
                }
                _ => {
                    // Navigation can follow text in the same input batch,
                    // before a frame has rendered the shorter result list.
                    self.register_view.refresh_search_rows();
                    return false;
                }
            }
            // The terminal may have an entire filter queued. Build intermediate
            // rows only when we actually display them. Enter/Esc must commit
            // the final rows before the next visible-read pass.
            if self.register_view.searching {
                self.register_view.search_dirty = true;
            } else {
                self.register_view.commit_search_rows();
            }
            self.selection = 0;
            self.view_tops[pane::REGS] = 0;
            return true;
        }
        if !key.modifiers.is_empty() {
            return false;
        }
        let mut changed = false;
        match key.code {
            KeyCode::Esc if self.cancel_register_read() => {}
            KeyCode::Enter | KeyCode::Char(' ') => {
                changed = self.register_view.toggle(self.selected(pane::REGS), None);
            }
            KeyCode::Left => {
                changed = self
                    .register_view
                    .toggle(self.selected(pane::REGS), Some(false))
            }
            KeyCode::Right => {
                changed = self
                    .register_view
                    .toggle(self.selected(pane::REGS), Some(true))
            }
            KeyCode::Char('r') => {
                self.refresh_register(engine);
            }
            KeyCode::Char('s') => self.start_register_search(),
            KeyCode::Char('v') => self.filter_registers(engine),
            KeyCode::Char('a') => self.toggle_register_definitions(engine),
            KeyCode::Char('t') => self.open_register_status(),
            _ => return false,
        }
        self.selection = self
            .selection
            .min(self.register_view.rows.len().saturating_sub(1));
        if changed {
            self.save_register_preferences(engine);
        }
        true
    }
    pub(super) fn register_mouse(
        &mut self,
        mouse: MouseEvent,
        engine: Option<&EngineHandle>,
    ) -> bool {
        let rect = self.view_rects[pane::REGS];
        if self.side_pane != pane::REGS
            || !self.register_view.enabled()
            || !rect.contains((mouse.column, mouse.row).into())
            || mouse.kind != MouseEventKind::Down(event::MouseButton::Left)
        {
            return false;
        }
        let row = self.view_tops[pane::REGS] + usize::from(mouse.row - rect.y);
        if row >= self.register_view.rows.len() {
            return false;
        }
        self.select_pane(pane::REGS);
        self.selection = row;
        self.selections[pane::REGS] = row;
        let depth = match self.register_view.rows[row] {
            Row::Group(_, d) | Row::Register(_, d) | Row::Field(_, _, d) => d,
        };
        if mouse.column <= rect.x.saturating_add((depth * 2 + 2) as u16)
            && self.register_view.toggle(row, None)
        {
            self.save_register_preferences(engine);
        }
        true
    }
    fn request_registers(
        &mut self,
        engine: Option<&EngineHandle>,
        ids: Vec<String>,
        manual: bool,
    ) -> bool {
        if ids.is_empty()
            || engine.is_none()
            || self.demo
            || !matches!(
                self.snapshot.state.as_str(),
                state::STOPPED | state::RUNNING
            )
            || self.register_view.pending.is_some()
            || self.register_view.probe_pending.is_some()
        {
            return false;
        }
        let context = self.register_context();
        for id in &ids {
            self.register_view.attempts.insert((
                context.session,
                context.generation,
                context.core.clone(),
                context.frame,
                id.clone(),
            ));
        }
        crate::search_timing::mark("request");
        self.register_view.pending = Some((self.next_id, context.clone()));
        let request_id = self.next_id;
        self.submit(
            engine,
            method::REGISTERS_READ,
            json!({"ids":ids,"context":context,"manual":manual}),
        );
        if !self.pending_commands.contains(&request_id) {
            self.register_view.pending = None;
            return false;
        }
        if !manual
            && self.snapshot.state == state::STOPPED
            && let [id] = ids.as_slice()
            && self.register_view.query.eq_ignore_ascii_case(id)
        {
            self.register_view.search_paint = SearchPaint::Reading {
                request: request_id,
                until: Instant::now() + SEARCH_BUSY_DELAY,
                busy: BusyFrame::Pending,
            };
        }
        true
    }
    pub(super) fn register_read_deadline(&self) -> Option<Instant> {
        if matches!(self.register_view.search_paint, SearchPaint::Settling) {
            self.register_updates.read_after
        } else {
            None
        }
    }
    pub(super) fn refresh_register(&mut self, engine: Option<&EngineHandle>) -> bool {
        let Some(index) = self.register_view.register_index(self.selected(pane::REGS)) else {
            self.notice = "Select a register or field to read.".into();
            return false;
        };
        let id = self.register_view.catalogue.as_ref().unwrap().registers[index]
            .id
            .clone();
        self.request_registers(engine, vec![id], true)
    }
    pub(super) fn ensure_registers(&mut self, engine: Option<&EngineHandle>) -> bool {
        self.register_updates.read_satisfied = false;
        self.sync_register_sample_validity();
        self.sync_register_absence();
        let cache_frame = std::mem::take(&mut self.register_updates.cache_frame);
        if matches!(self.register_view.search_paint, SearchPaint::Settling) {
            self.register_view.clear_search_paint();
        }
        if self.side_pane != pane::REGS
            // Editing a filter changes visible definitions several times. Wait
            // for Enter/Escape before reading that final set of registers.
            || self.register_view.searching
            || self.register_view.mpu_popup.is_some()
            || self.register_view.status_popup.is_some()
            || !self.register_view.enabled()
            || self.register_view.pending.is_some()
            || self.register_view.probe_pending.is_some()
            || self.view_rects[pane::REGS].height == 0
        {
            return false;
        }
        let Some(catalogue) = &self.register_view.catalogue else {
            return false;
        };
        let context = self.register_context();
        let mut ids = BTreeSet::new();
        let settling = self.register_updates.settling();
        let mut cached = None;
        let running =
            (self.snapshot.state == state::RUNNING).then(|| self.active_register_config());
        for row in self.view_tops[pane::REGS]
            ..self.view_tops[pane::REGS] + usize::from(self.view_rects[pane::REGS].height)
        {
            let Some(index) = self.register_view.register_index(row) else {
                continue;
            };
            let register = &catalogue.registers[index];
            // During debounce only consider a paint hint for an exact,
            // stopped search. Never enqueue, cache or consume an attempt here.
            if settling
                && (self.snapshot.state != state::STOPPED
                    || !self.register_view.query.eq_ignore_ascii_case(&register.id))
            {
                return false;
            }
            if catalogue.automatic_read(register, &self.register_view.facts)
                && (self.snapshot.state == state::STOPPED
                    || running.as_ref().is_some_and(|runtime_config| {
                        crate::registers::running::denial(
                            catalogue,
                            register,
                            runtime_config,
                            &self.project.memory_access,
                            &context.core,
                            self.register_view
                                .owner(&self.project, &context, index)
                                .as_deref(),
                        )
                        .is_none()
                    }))
                && catalogue
                    .access_denial(
                        register,
                        &self.register_view.facts,
                        self.snapshot.state == state::STOPPED,
                        None,
                    )
                    .is_none()
                && !self.register_view.runtime_absent.contains(&register.id)
            {
                if self.register_view.category(
                    &self.project,
                    &context,
                    index,
                    self.snapshot.state == state::STOPPED,
                ) == status::Category::Valid
                {
                    if settling
                        || (cache_frame
                            && self.snapshot.state == state::STOPPED
                            && self.register_view.query.eq_ignore_ascii_case(&register.id))
                    {
                        cached = Some(index);
                    }
                    continue;
                }
                if !self.register_view.attempts.contains(&(
                    context.session,
                    context.generation,
                    context.core.clone(),
                    context.frame,
                    register.id.clone(),
                )) {
                    ids.insert(register.id.clone());
                }
            }
        }
        if let Some(index) = cached
            && ids.is_empty()
        {
            // A paint hint never satisfies a different read or bypasses
            // category, ownership or access checks, even after a late wake.
            self.register_updates.read_satisfied = settling;
            if cache_frame {
                crate::search_timing::mark("cached");
                self.register_view.search_paint = SearchPaint::Ready(index);
            }
            return false;
        }
        if settling {
            if ids.len() == 1 && engine.is_some() {
                self.register_view.search_paint = SearchPaint::Settling;
            }
            return false;
        }
        self.request_registers(engine, ids.into_iter().take(128).collect(), false)
    }
    pub(super) fn register_response(
        &mut self,
        id: u64,
        result: &Value,
        error: Option<&str>,
    ) -> bool {
        let Some((pending, context)) = self.register_view.pending.clone() else {
            return false;
        };
        if pending != id {
            return false;
        }
        self.register_view.pending = None;
        let search = matches!(self.register_view.search_paint, SearchPaint::Reading { request, .. } if request == id);
        self.register_view.clear_search_paint();
        let cancelled = self.finish_register_read(id);
        let bank = self.register_view.bank_pending.take();
        self.mpu_read_response(
            id,
            if cancelled {
                error.or(Some("Register read cancelled; new results discarded."))
            } else {
                error
            },
        );
        self.pending_commands.remove(&id);
        self.fx.response(id, error.is_none() && !cancelled);
        if cancelled {
            self.notice = error
                .unwrap_or("Register read cancelled; late results discarded.")
                .into();
            return true;
        }
        if context != self.register_context() {
            return true;
        }
        if let Some(error) = error {
            if let Some(ids) = bank {
                for id in ids {
                    let key = (
                        format!("core:{}", context.core),
                        id.clone(),
                        context.core.clone(),
                    );
                    let previous = self.register_view.values.get(&key).cloned();
                    let mut sample = previous.clone().unwrap_or_else(|| Sample {
                        id: id.clone(),
                        state: State::Unavailable,
                        implementation: Implementation::Unknown,
                        reason: crate::registers::Reason::Unknown,
                        detail: String::new(),
                        value: None,
                        owner: Some(key.0.clone()),
                        context: context.clone(),
                        view: crate::registers::SampleView::PhysicalCore,
                        owner_generation: None,
                        provenance: None,
                        last_value_provenance: None,
                        eligibility: None,
                        last_value_eligibility: None,
                        timestamp_ms: 0,
                        source: "selector".into(),
                    });
                    sample.state = State::Unavailable;
                    sample.context = context.clone();
                    // A whole-request error has no new value-route evidence.
                    // Keep the previous raw value's origin separately.
                    sample.provenance = None;
                    sample.eligibility = None;
                    if let Some(old) = &previous {
                        sample.inherit_value_origin(old);
                    }
                    sample.reason = match error
                        .strip_prefix("Selector read ")
                        .and_then(|text| text.split_once(": "))
                        .map(|(reason, _)| reason)
                    {
                        Some("HardwareNotImplemented") => {
                            crate::registers::Reason::HardwareNotImplemented
                        }
                        Some("ReaderUnsupported") => crate::registers::Reason::ReaderUnsupported,
                        Some("AccessRestricted") => crate::registers::Reason::AccessRestricted,
                        Some("FeatureDisabled") => crate::registers::Reason::FeatureDisabled,
                        Some("TransportError") => crate::registers::Reason::TransportError,
                        Some("WriteOnly") => crate::registers::Reason::WriteOnly,
                        _ if error.contains("synchronization unsupported") => {
                            crate::registers::Reason::ReaderUnsupported
                        }
                        _ => crate::registers::Reason::Unknown,
                    };
                    if sample.reason == crate::registers::Reason::TransportError {
                        sample.state = State::Error;
                    }
                    sample.detail = match previous {
                        Some(old) if old.value.is_some() => {
                            format!("{error}; last sample at {} ms", old.timestamp_ms)
                        }
                        _ => error.into(),
                    };
                    self.register_view.values.insert(key, sample);
                    self.register_view.attempts.insert((
                        context.session,
                        context.generation,
                        context.core.clone(),
                        context.frame,
                        id,
                    ));
                }
            }
            self.notice = format!("Register read: {error}");
            return true;
        }
        let samples = result
            .get("samples")
            .map_or_else(|| Ok(Vec::new()), Vec::<Sample>::deserialize);
        if let Ok(samples) = samples {
            for mut sample in samples {
                if sample.context != context {
                    continue;
                }
                let Some(&index) = self.register_view.positions.get(&sample.id) else {
                    continue;
                };
                let expected_owner = self.register_view.owner(&self.project, &context, index);
                if sample.owner != expected_owner {
                    continue;
                }
                if sample.state == State::Valid
                    && (!matches!(
                        self.snapshot.state.as_str(),
                        state::STOPPED | state::RUNNING
                    ) || !sample.runtime_matches(self.snapshot.state == state::STOPPED)
                        || !sample.applies_at(
                            &context,
                            expected_owner.as_deref(),
                            &self.register_view.owner_generations,
                        ))
                {
                    continue;
                }
                let owner = sample
                    .owner
                    .clone()
                    .unwrap_or_else(|| format!("unknown:{}", context.core));
                let key = (owner, sample.id.clone(), context.core.clone());
                if let Some(old) = self.register_view.values.remove(&key)
                    && old.state == State::Valid
                {
                    self.register_view.previous.insert(key.clone(), old);
                }
                if search
                    && sample.state == State::Valid
                    && sample.value.is_some()
                    && self.register_view.query.eq_ignore_ascii_case(&sample.id)
                {
                    self.register_view.search_paint = SearchPaint::Ready(index);
                    crate::search_timing::mark("accepted");
                }
                if sample.value.is_none()
                    && let Some(previous) = self.register_view.previous.get(&key)
                {
                    sample.value = previous.value.clone();
                    sample.inherit_value_origin(previous);
                    sample.detail = format!(
                        "{}; last valid sample at {} ms",
                        sample.detail, previous.timestamp_ms
                    );
                }
                self.register_view.values.insert(key, sample);
            }
        } else {
            self.notice = "Invalid register response".into();
        }
        self.register_view
            .attempts
            .retain(|(session, generation, core, frame, _)| {
                (*session, *generation, core.as_str(), *frame)
                    == (
                        context.session,
                        context.generation,
                        context.core.as_str(),
                        context.frame,
                    )
            });
        true
    }
    pub(super) fn register_format_item(&self, row: usize) -> Option<formats::Item> {
        let index = self.register_view.register_index(row)?;
        let catalogue = self.register_view.catalogue.as_ref()?;
        let register = &catalogue.registers[index];
        let context = self.register_context();
        let owner = self.register_view.owner(&self.project, &context, index)?;
        let sample = self.register_view.sample(&self.project, &context, index)?;
        let raw = sample.value.as_ref()?;
        let (name, raw, field_name) = if let Row::Field(_, field, _) = self.register_view.rows[row]
        {
            let field = &register.fields[field];
            (
                format!("{}.{}", register.name, field.name),
                field.extract(raw).ok()?,
                Some(field.name.as_str()),
            )
        } else {
            (register.name.clone(), raw.clone(), None)
        };
        Some(formats::Item {
            register: Some(formats::RegisterBinding {
                scope: self.register_view.preference_scope.clone(),
                object: serde_json::to_string(&(&register.id, field_name)).ok()?,
                bits: raw.bits,
                field: field_name.is_some(),
            }),
            rect: Rect::default(),
            pane: pane::REGS,
            row,
            key: format!(
                "register:{}:{}:{}:{}",
                self.project.debug.chip, catalogue.cpu, owner, name
            ),
            name,
            raw: raw.hex,
            default: crate::config::Radix::Hex,
        })
    }
    pub(super) fn draw_registers(&mut self, f: &mut UiFrame, rect: Rect) {
        self.sync_register_sample_validity();
        self.sync_register_preferences();
        self.sync_register_absence();
        self.register_view.refresh_search_rows();
        if let Some(error) = &self.register_view.error {
            theme::empty(f, rect, "Register catalogue error", error);
            return;
        }
        if self.register_view.catalogue.is_none() || rect.height == 0 {
            return;
        }
        let context = self.register_context();
        let wide = rect.width >= 50;
        let name_width = (usize::from(rect.width).saturating_sub(16) / 3).clamp(12, 32);
        let value_width = usize::from(rect.width).saturating_sub(name_width + 16);
        let filter = ["All", "Core", "SIMD", "System"][self.register_view.filter];
        let header = if self.register_view.searching {
            format!("Find: {}▏", self.register_view.query)
        } else if wide {
            format!(
                "{}   {} {} {}",
                column(&format!("Name · {filter}"), name_width),
                column("Value", value_width),
                column("Size", 5),
                column("Access", 6)
            )
        } else {
            format!("Name / Value · {filter}")
        };
        f.render_widget(
            Paragraph::new(header).style(Style::default().fg(theme::ACCENT)),
            Rect::new(rect.x, rect.y, rect.width, 1),
        );
        let details_height = if rect.height >= 7 { 2 } else { 0 };
        let summary_height = u16::from(rect.height >= 4);
        if summary_height > 0 {
            let counts = self.register_view.counts(
                &self.project,
                &context,
                self.snapshot.state == state::STOPPED,
            );
            f.render_widget(
                Paragraph::new(counts.compact()).style(Style::default().fg(theme::MUTED)),
                Rect::new(rect.x, rect.y + 1, rect.width, 1),
            );
        }
        let rows_y = rect.y + 1 + summary_height;
        let height = rect
            .height
            .saturating_sub(1 + summary_height + details_height);
        self.view_rects[pane::REGS] = Rect::new(rect.x, rows_y, rect.width, height);
        self.fit_view_height(pane::REGS, height);
        let catalogue = self.register_view.catalogue.as_ref().unwrap();
        let mut lines = Vec::new();
        for (row_index, row) in self
            .register_view
            .rows
            .iter()
            .enumerate()
            .skip(self.view_tops[pane::REGS])
            .take(height as usize)
        {
            let (text, color) = match row {
                Row::Group(index, depth) => {
                    let group = &catalogue.groups[*index];
                    (
                        format!(
                            "{}{} {}",
                            "  ".repeat(*depth),
                            if self.register_view.open.contains(&group.id)
                                || !self.register_view.query.is_empty()
                            {
                                "▾"
                            } else {
                                "▸"
                            },
                            group.name
                        ),
                        theme::ACCENT,
                    )
                }
                Row::Register(index, depth) | Row::Field(index, _, depth) => {
                    let register = &catalogue.registers[*index];
                    let sample = self.register_view.sample(&self.project, &context, *index);
                    let category = self.register_view.category(
                        &self.project,
                        &context,
                        *index,
                        self.snapshot.state == state::STOPPED,
                    );
                    let current = category == status::Category::Valid;
                    let field = if let Row::Field(_, field, _) = row {
                        Some(&register.fields[*field])
                    } else {
                        None
                    };
                    let raw = sample
                        .and_then(|sample| sample.value.as_ref())
                        .and_then(|raw| {
                            field.map_or_else(|| Some(raw.clone()), |field| field.extract(raw).ok())
                        });
                    let value = raw.as_ref().map(|raw| {
                        let object =
                            serde_json::to_string(&(&register.id, field.map(|field| &field.name)))
                                .unwrap();
                        let value = self
                            .register_display_format(&object)
                            .render(raw)
                            .unwrap_or_else(|_| raw.hex.clone());
                        field
                            .and_then(|field| field.enum_name(raw))
                            .map(|name| format!("{value} ({name})"))
                            .unwrap_or(value)
                    });
                    let name = field
                        .map(|field| field.name.as_str())
                        .unwrap_or(&register.name);
                    let marker = if field.is_none() && !register.fields.is_empty() {
                        if self.register_view.fields.contains(&register.id) {
                            "▾"
                        } else {
                            "▸"
                        }
                    } else {
                        "·"
                    };
                    let confidence = if field.is_none()
                        && matches!(
                            register.confidence,
                            crate::registers::metadata::Confidence::Low
                                | crate::registers::metadata::Confidence::Medium
                        ) {
                        format!(" [{}]", register.confidence.label())
                    } else {
                        String::new()
                    };
                    let name = format!("{}{marker} {name}{confidence}", "  ".repeat(*depth));
                    let shown_name_width = if wide {
                        name_width
                    } else {
                        unicode_width::UnicodeWidthStr::width(name.as_str())
                            .min(usize::from(rect.width).saturating_sub(13))
                    };
                    let shown_value_width = if wide {
                        value_width
                    } else {
                        usize::from(rect.width).saturating_sub(shown_name_width + 3)
                    };
                    if let Some(mut item) = self.register_format_item(row_index) {
                        let prefix_width = shown_name_width + 3;
                        item.rect = Rect::new(
                            rect.x.saturating_add(prefix_width as u16),
                            rows_y + (row_index - self.view_tops[pane::REGS]) as u16,
                            shown_value_width as u16,
                            1,
                        );
                        if item.rect.width > 0 {
                            self.formats.hits.push(item);
                        }
                    }
                    let value =
                        self.register_view
                            .row_value(*index, category, value, shown_value_width);
                    let bits = field
                        .map(|field| field.segments.iter().map(|s| s.width).sum())
                        .unwrap_or(register.bits);
                    let access = if category == status::Category::AccessRestricted
                        && catalogue.declared_read_denial(register).is_some()
                    {
                        "Denied"
                    } else {
                        field
                            .and_then(|field| field.access)
                            .unwrap_or(register.access)
                            .label()
                    };
                    let text = format!(
                        "{} = {}{}",
                        column(&name, shown_name_width),
                        column(&value, shown_value_width),
                        if wide {
                            format!(" {} {}", column(&bits.to_string(), 5), column(access, 6))
                        } else {
                            String::new()
                        }
                    );
                    let previous = self
                        .register_view
                        .owner(&self.project, &context, *index)
                        .and_then(|owner| {
                            self.register_view.previous.get(&(
                                owner,
                                register.id.clone(),
                                context.core.clone(),
                            ))
                        })
                        .filter(|old| {
                            old.state == State::Valid
                                && old.context.session == context.session
                                && old.context.core == context.core
                                && old.context.frame == context.frame
                        })
                        .and_then(|old| old.value.as_ref())
                        .and_then(|old| {
                            field.map_or_else(|| Some(old.clone()), |f| f.extract(old).ok())
                        });
                    let changed = current && previous.is_some() && previous != raw;
                    (
                        text,
                        if !current {
                            theme::MUTED
                        } else if changed {
                            theme::AMBER
                        } else {
                            theme::TEXT
                        },
                    )
                }
            };
            let hit = Rect::new(
                rect.x,
                rows_y + (row_index - self.view_tops[pane::REGS]) as u16,
                rect.width,
                1,
            );
            let style = self
                .row_style(
                    row_index == self.selected(pane::REGS) && self.pane == pane::REGS,
                    hit,
                )
                .fg(color);
            lines.push(Line::styled(text, style));
        }
        theme::lines(f, lines, Rect::new(rect.x, rows_y, rect.width, height));
        if details_height > 0 {
            let detail = if let Some(index) =
                self.register_view.register_index(self.selected(pane::REGS))
            {
                let register = &catalogue.registers[index];
                let owner = self
                    .register_view
                    .owner(&self.project, &context, index)
                    .unwrap_or_else(|| "Unknown owner".into());
                let sample = self.register_view.sample(&self.project, &context, index);
                let description = if let Some(Row::Field(_, field, _)) =
                    self.register_view.rows.get(self.selected(pane::REGS))
                {
                    register.fields[*field].description.as_str()
                } else {
                    register.description.as_str()
                };
                let (bits, access) = if let Some(Row::Field(_, field, _)) =
                    self.register_view.rows.get(self.selected(pane::REGS))
                {
                    let field = &register.fields[*field];
                    (
                        field.segments.iter().map(|s| s.width).sum(),
                        field.access.unwrap_or(register.access),
                    )
                } else {
                    (register.bits, register.access)
                };
                let declared = if catalogue.declared_read_denial(register).is_some() {
                    "declared "
                } else {
                    ""
                };
                format!(
                    "{} · {} bits {declared}{} · {:?} / {}\n{} {}",
                    catalogue.cpu,
                    bits,
                    access.label(),
                    register.scope,
                    owner,
                    sample
                        .map(|sample| format!(
                            "{} · {} · {}",
                            self.register_view
                                .category(
                                    &self.project,
                                    &context,
                                    index,
                                    self.snapshot.state == state::STOPPED
                                )
                                .label(),
                            sample.source,
                            sample.detail
                        ))
                        .unwrap_or_else(|| register.access_condition.clone()),
                    description
                )
            } else {
                format!(
                    "{} · {} · {} entries\nEnter/Space expand · r read · Esc cancel · t status · s find · v group · a target/all",
                    catalogue.cpu,
                    self.register_view.source,
                    catalogue.registers.len()
                )
            };
            f.render_widget(
                Paragraph::new(detail)
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(theme::MUTED)),
                Rect::new(
                    rect.x,
                    rect.bottom() - details_height,
                    rect.width,
                    details_height,
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::{RawValue, Reason};
    use std::sync::{Arc, atomic::AtomicBool, mpsc};
    pub(super) fn app() -> App {
        let mut project = Project::default();
        project.registers.catalogue =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/registers/cortex-r52.toml");
        let mut app = App::new(project, false);
        app.snapshot.state = state::STOPPED.into();
        app.snapshot.register_session = 17;
        app.snapshot.generation = 3;
        app.select_pane(pane::REGS);
        app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 5);
        app
    }
    pub(super) fn engine() -> (EngineHandle, mpsc::Receiver<Request>) {
        let (commands, requests) = mpsc::channel();
        let (_, events) = mpsc::sync_channel(512);
        (
            EngineHandle {
                commands,
                events,
                cancellation: Arc::new(AtomicBool::new(false)),
                bell: Default::default(),
            },
            requests,
        )
    }
    pub(super) fn sample(app: &App, id: &str, value: &str) -> Sample {
        Sample {
            id: id.into(),
            state: State::Valid,
            implementation: Implementation::Unknown,
            reason: Reason::Unknown,
            detail: String::new(),
            value: Some(RawValue::parse(value, 32).unwrap()),
            owner: Some("core:default".into()),
            context: app.register_context(),
            view: if id == "midr" {
                crate::registers::SampleView::PhysicalCore
            } else {
                crate::registers::SampleView::SelectedFrame
            },
            owner_generation: None,
            provenance: (id == "midr").then(|| {
                crate::registers::r52_identity::test_provenance(&app.register_context(), id)
                    .unwrap()
            }),
            last_value_provenance: None,
            eligibility: None,
            last_value_eligibility: None,
            timestamp_ms: 23,
            source: format!("gdb:{id}"),
        }
    }
    fn scb_app() -> App {
        let mut project = Project::default();
        project.registers.catalogue =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/registers/stm32f429.toml");
        let mut app = App::new(project, false);
        app.snapshot.state = state::STOPPED.into();
        app.select_pane(pane::REGS);
        app.zoom = true;
        app.register_view.query = "scb".into();
        app.register_view.rebuild();
        app
    }
    fn assert_register_row_visible(app: &App, terminal: &Terminal<TestBackend>, expected: &str) {
        let top = app.view_tops[pane::REGS];
        let rect = app.view_rects[pane::REGS];
        let selected = app.selected(pane::REGS);
        assert!(
            (top..top + usize::from(rect.height)).contains(&selected),
            "{expected}: selected {selected} outside visible rows {top}..{}",
            top + usize::from(rect.height)
        );
        let y = rect.y + (selected - top) as u16;
        let line: String = (rect.x..rect.right())
            .map(|x| terminal.backend().buffer()[(x, y)].symbol())
            .collect();
        assert!(
            line.contains(expected),
            "expected {expected} in selected row: {line}"
        );
    }
    #[test]
    fn scb_tail_navigation_keeps_selected_register_in_rendered_rows() {
        for (width, height) in [(80, 24), (120, 36), (200, 20)] {
            for navigation in [KeyCode::End, KeyCode::PageDown, KeyCode::Down] {
                let mut app = scb_app();
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
                for _ in 0..app.register_view.rows.len() {
                    app.key(KeyEvent::new(navigation, KeyModifiers::NONE), None);
                    terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
                }
                assert_eq!(app.selection, app.register_view.rows.len() - 1);
                assert_register_row_visible(&app, &terminal, "SCB.CPACR");
                // A subsequent redraw must not clamp the tail out of view again.
                terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
                assert_register_row_visible(&app, &terminal, "SCB.CPACR");
            }
        }
    }
    #[test]
    fn scb_tail_fields_and_scrollbar_reach_last_row() {
        let mut app = scb_app();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), None);
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), None);
        terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), None);
        terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
        assert_register_row_visible(&app, &terminal, "CP11");
        let (top, thumb, _) = app.scrollbar_thumb(pane::REGS);
        assert_eq!(top + thumb, usize::from(app.scrollbars[pane::REGS].height));
        app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE), None);
        terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
        app.drag_scrollbar(pane::REGS, app.scrollbars[pane::REGS].bottom() - 1, 0);
        terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
        let rect = app.view_rects[pane::REGS];
        let line: String = (rect.x..rect.right())
            .map(|x| terminal.backend().buffer()[(x, rect.bottom() - 1)].symbol())
            .collect();
        assert!(
            line.contains("CP11"),
            "scrollbar must expose final field: {line}"
        );
    }
    #[test]
    fn fpscr_editor_exposes_only_the_opted_in_core_field() {
        let mut app = app();
        app.project.registers.catalogue = app
            .project
            .registers
            .catalogue
            .with_file_name("cortex-r52-fpscr.toml");
        app.project.registers.vfp_command = "aarch64 vfp".into();
        app.project.registers.vfp_write_command = "aarch64 vfp_write".into();
        app.project.registers.tcl_endpoint = "127.0.0.1:6666".into();
        app.project
            .registers
            .targets
            .insert("default".into(), "cpu0".into());
        let context = app.register_context();
        let mut view = RegisterView::load(&app.project);
        view.query = "fpscr".into();
        view.fields.insert("fpscr".into());
        view.rebuild();
        let row = view
            .rows
            .iter()
            .position(|row| matches!(row, Row::Field(_, 3, _)))
            .unwrap();
        let candidate = view.edit_candidate(row, &context).unwrap();
        assert_eq!(candidate.title, "FPSCR.RMode");
        assert_eq!(candidate.bits, 2);
        assert!(
            candidate
                .reason
                .unwrap()
                .contains("vfp_control_write_command")
        );
        app.project.registers.vfp_control_write_command = "aarch64 vfp_control_write".into();
        assert!(app.project.registers.vfp_control_targets().is_empty());
        app.project.registers.cp15_command = crate::registers::r52_core::COMMAND.into();
        view.vfp_control_targets = app.project.registers.vfp_control_targets();
        let field = view.edit_candidate(row, &context).unwrap();
        assert!(field.reason.is_none());
        let whole = view
            .rows
            .iter()
            .position(|row| matches!(row, Row::Register(..)))
            .unwrap();
        assert!(
            view.edit_candidate(whole, &context)
                .unwrap()
                .reason
                .unwrap()
                .contains("Select one FPSCR control field")
        );
        let peer = Context {
            core: "peer".into(),
            ..context.clone()
        };
        assert!(
            view.edit_candidate(row, &peer)
                .unwrap()
                .reason
                .unwrap()
                .contains("physical TCL target")
        );
        view.facts.insert("vfp.present".into(), 0);
        assert!(
            view.edit_candidate(row, &context)
                .unwrap()
                .reason
                .unwrap()
                .contains("Capability conditions")
        );
    }

    #[test]
    fn vfp_editor_uses_native_width_and_requires_this_cores_independent_writer() {
        for (name, bits, raw) in [
            ("s31", 32, "0x7fa12345"),
            ("d31", 64, "0xfff0123456789abc"),
            ("q15", 128, "0x8123456789abcdef7ff0123456789abc"),
        ] {
            for enabled in [false, true] {
                for (width, height) in [(45, 12), (80, 24)] {
                    let mut project = app().project;
                    project.registers.vfp_command = "aarch64 vfp".into();
                    project.registers.tcl_endpoint = "127.0.0.1:6666".into();
                    project
                        .registers
                        .targets
                        .insert("default".into(), "cpu0".into());
                    if enabled {
                        project.registers.vfp_write_command = "aarch64 vfp_write".into();
                    }
                    let mut app = App::new(project, false);
                    app.snapshot.state = state::STOPPED.into();
                    app.select_pane(pane::REGS);
                    app.register_view.query = name.into();
                    app.register_view.rebuild();
                    app.selection = (0..app.register_view.rows.len())
                        .find(|i| {
                            app.register_view
                                .edit_candidate(*i, &app.register_context())
                                .is_ok_and(|c| c.target["id"] == name)
                        })
                        .unwrap();
                    let candidate = app
                        .register_view
                        .edit_candidate(app.selection, &app.register_context())
                        .unwrap();
                    assert_eq!(candidate.bits, bits);
                    assert_eq!(candidate.reason.is_none(), enabled);
                    if enabled {
                        let peer = Context {
                            core: "core1".into(),
                            ..app.register_context()
                        };
                        assert!(
                            app.register_view
                                .edit_candidate(app.selection, &peer)
                                .unwrap()
                                .reason
                                .unwrap()
                                .contains("this core's TCL target")
                        );
                    }
                    let (engine, requests) = engine();
                    app.key(
                        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
                        Some(&engine),
                    );
                    app.write_paste(raw);
                    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                    terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
                    if width == 45 {
                        app.write_key(
                            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                            Some(&engine),
                        );
                    } else {
                        let buffer = terminal.backend().buffer();
                        let (x, y) = (0..height)
                            .find_map(|y| {
                                let row: String =
                                    (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                                row.find("Preview").map(|x| (x as u16, y))
                            })
                            .unwrap();
                        app.write_mouse(
                            MouseEvent {
                                kind: MouseEventKind::Down(event::MouseButton::Left),
                                column: x,
                                row: y,
                                modifiers: KeyModifiers::NONE,
                            },
                            Some(&engine),
                        );
                    }
                    if enabled {
                        let request = requests.try_recv().unwrap();
                        assert_eq!(request.method, method::WRITE_PREVIEW);
                        assert_eq!(request.params["target"]["id"], name);
                        assert_eq!(request.params["input"]["text"], raw);
                        assert_eq!(request.params["context"], json!(app.register_context()));
                    } else {
                        assert!(requests.try_recv().is_err());
                    }
                }
            }
        }
    }
    #[test]
    fn register_view_preferences_migrate_once_and_restore_by_chip_core_and_catalogue() {
        let mut project = app().project;
        project.ui.register_views.clear();
        project.debug.chip = "chip-A".into();
        project
            .ui
            .formats
            .insert("register:r0".into(), crate::config::Radix::Decimal);
        let mut app = App::new(project, false);
        let object = serde_json::to_string(&("r0", Option::<String>::None)).unwrap();
        assert_eq!(
            app.register_display_format(&object),
            crate::registers::display::Format::Unsigned {
                radix: crate::config::Radix::Decimal
            }
        );
        app.register_view.open.insert("simd".into());
        app.register_view.fields.insert("cpsr".into());
        app.register_view.filter = 3;
        app.register_view.all_definitions = true;
        app.register_view.query = "cpsr".into();
        app.save_register_preferences(None);
        let core0_scope = app.register_view.preference_scope.clone();
        app.snapshot.core = Some(crate::session::CoreStatus {
            index: 1,
            name: "core1".into(),
            endpoint: "localhost:3334".into(),
            state: state::STOPPED.into(),
        });
        app.sync_register_preferences();
        assert_ne!(app.register_view.preference_scope, core0_scope);
        assert_eq!(
            app.register_display_format(&object),
            crate::registers::display::Format::default()
        );
        assert_eq!(app.register_view.filter, 0);
        app.snapshot.core = None;
        app.sync_register_preferences();
        assert!(app.register_view.open.contains("simd"));
        assert!(app.register_view.fields.contains("cpsr"));
        assert_eq!(app.register_view.query, "cpsr");
        assert_eq!(app.register_view.filter, 3);
        assert!(app.register_view.all_definitions);
        let source = app.register_view.source.clone();
        app.register_view.source = "user:other-register-catalogue.toml".into();
        app.sync_register_preferences();
        assert_eq!(
            app.register_display_format(&object),
            crate::registers::display::Format::default()
        );
        app.register_view.source = source;
        app.project.debug.chip = "chip-B".into();
        app.sync_register_preferences();
        assert_eq!(app.register_view.filter, 0);
        assert_eq!(
            app.register_display_format(&object),
            crate::registers::display::Format::default()
        );
        app.project.debug.chip = "chip-A".into();
        app.sync_register_preferences();
        assert_eq!(app.register_view.preference_scope, core0_scope);
        let serialized = toml::to_string(&app.project).unwrap();
        let reloaded: Project = toml::from_str(&serialized).unwrap();
        let app = App::new(reloaded, false);
        assert_eq!(app.register_view.preference_scope, core0_scope);
        assert_eq!(app.register_view.filter, 3);
        assert_eq!(app.register_view.query, "cpsr");
    }
    #[test]
    fn register_float_vector_menu_uses_keyboard_mouse_and_never_reads_or_changes_samples() {
        let mut app = app();
        let (engine, requests) = engine();
        app.register_view.open = app
            .register_view
            .catalogue
            .as_ref()
            .unwrap()
            .groups
            .iter()
            .map(|g| g.id.clone())
            .collect();
        app.register_view.rebuild();
        let mut value = sample(&app, "d0", "0x0");
        value.value = Some(RawValue::parse("0x800000003f800000", 64).unwrap());
        let before = value.value.clone();
        app.register_view.values.insert(
            ("core:default".into(), "d0".into(), "default".into()),
            value,
        );
        app.selection = app.register_view.rows.iter().position(|row|matches!(row, Row::Register(i,_) if app.register_view.catalogue.as_ref().unwrap().registers[*i].id=="d0")).unwrap();
        app.open_format(None);
        let format = crate::registers::display::Format::Vector {
            lane_bits: 32,
            interpretation: crate::registers::display::Lane::Float,
        };
        let selected = crate::registers::display::choices(64, false)
            .iter()
            .position(|(f, _)| *f == format)
            .unwrap();
        for _ in 0..selected {
            app.format_key(
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                Some(&engine),
            );
        }
        for (width, height) in [(100, 28), (44, 12)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| formats::popup(f, &mut app)).unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(text.contains("32-bit float"), "{width}x{height}: {text}");
            assert!(text.contains("-0.0"), "{width}x{height}: {text}");
        }
        assert!(requests.try_recv().is_err());
        let hit = app
            .formats
            .menu_hits
            .iter()
            .find(|(_, i)| *i == selected)
            .unwrap()
            .0;
        app.mouse(
            MouseEvent {
                kind: MouseEventKind::Down(event::MouseButton::Left),
                column: hit.x,
                row: hit.y,
                modifiers: KeyModifiers::NONE,
            },
            Some(&engine),
        );
        let request = requests.try_recv().unwrap();
        assert_eq!(request.method, method::REGISTER_PREFERENCES);
        let object = serde_json::to_string(&("d0", Option::<String>::None)).unwrap();
        assert_eq!(app.register_display_format(&object), format);
        assert_eq!(
            app.register_view.values[&("core:default".into(), "d0".into(), "default".into())].value,
            before
        );
        assert!(requests.try_recv().is_err());
        app.open_format(None);
        app.format_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(requests.try_recv().is_err());
        app.open_format(None);
        app.project.debug.chip = "another-chip".into();
        app.sync_register_preferences();
        assert!(app.formats.popup.is_none());
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn expanded_groups_and_committed_search_save_only_view_preferences() {
        let mut app = app();
        let (engine, requests) = engine();
        app.selection = 0;
        app.register_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(
            requests.try_recv().unwrap().method,
            method::REGISTER_PREFERENCES
        );
        app.register_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(requests.try_recv().is_err());
        app.start_register_search();
        app.register_key(
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
            Some(&engine),
        );
        app.register_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(app.register_view.query.is_empty());
        assert!(requests.try_recv().is_err());
        app.start_register_search();
        app.register_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
            Some(&engine),
        );
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(requests.try_recv().is_err());
        app.flush_register_saves(Some(&engine), Instant::now() + SAVE_SETTLE);
        let request = requests.try_recv().unwrap();
        assert_eq!(request.method, method::REGISTER_PREFERENCES);
        assert_eq!(request.params["preferences"]["query"], "p");
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn capability_probe_is_explicit_single_flight_and_uses_physical_stop_generation() {
        let mut app = app();
        app.snapshot.generation = 900;
        app.snapshot.register_generation = Some(3);
        let (engine, requests) = engine();
        assert!(requests.try_recv().is_err());
        app.probe_registers(Some(&engine));
        let request = requests.try_recv().unwrap();
        assert_eq!(request.method, method::REGISTERS_PROBE);
        assert_eq!(request.params["context"]["generation"], 3);
        app.probe_registers(Some(&engine));
        assert!(!app.ensure_registers(Some(&engine)));
        assert!(requests.try_recv().is_err());
        app.register_probe_response(request.id, &json!({}), Some("unavailable"));
        assert!(app.register_view.probe_pending.is_none());
        assert!(app.notice.contains("unavailable"));
        assert!(requests.try_recv().is_err(), "Failures must not retry");
        app.snapshot.frame.level = 1;
        app.probe_registers(Some(&engine));
        assert!(requests.try_recv().is_err());
        assert!(app.notice.contains("frame 0"));
    }
    #[test]
    fn selector_action_is_single_flight_and_failure_marks_only_its_pair_unavailable() {
        let mut app = app();
        let (engine, requests) = engine();
        app.register_view.open.insert("system".into());
        app.register_view.open.insert("mpu_el1".into());
        app.register_view.rebuild();
        app.selection = app.register_view.rows.iter().position(|row| matches!(row,
            Row::Register(i, _) if app.register_view.catalogue.as_ref().unwrap().registers[*i].id == "prbar23")).unwrap();
        app.command(Some(&engine), ":register-bank-read");
        assert!(requests.try_recv().is_err());
        assert!(app.notice.contains("Probe"));
        app.snapshot.register_probe = Some(crate::registers::capabilities::Probe {
            context: app.register_context(),
            thread: "1".into(),
            identity: None,
            facts: BTreeMap::new(),
            samples: vec![],
            nvic: None,
            gdb_names: vec![],
            notes: vec![],
        });
        app.command(Some(&engine), ":register-bank-read");
        assert!(requests.try_recv().is_err());
        assert!(app.notice.contains("verified selector command"));
        app.project.registers.selector_command = "arm mcr".into();
        for id in ["r0", "prbar23", "prlar23"] {
            let mut value = sample(&app, id, "0x1234");
            if id == "prlar23" {
                let mut provenance = crate::registers::provenance::Provenance::declared(
                    &crate::registers::Reader::Cp15 {
                        cp: 15,
                        op1: 0,
                        crn: 6,
                        crm: 3,
                        op2: 1,
                    },
                );
                provenance.access = Some(crate::registers::provenance::Access {
                    completed_ms: None,
                    r52_core: None,
                    timer: None,
                    pmu: None,
                    gic: None,
                    banked: None,
                    vfp: None,
                    vfp_pair: None,
                    route: crate::registers::provenance::Route::TclRegister {
                        endpoint: "127.0.0.1:6666".into(),
                        target: "cpu0".into(),
                        operation: "arm mrc".into(),
                    },
                    phase: crate::registers::provenance::Phase::Responded,
                    command: "last accepted request".into(),
                    context: value.context.clone(),
                    timestamp_ms: 23,
                });
                value.provenance = Some(provenance);
            }
            app.register_view
                .values
                .insert(("core:default".into(), id.into(), "default".into()), value);
        }
        app.command(Some(&engine), ":register-bank-read");
        let request = requests.try_recv().unwrap();
        assert_eq!(request.method, method::REGISTERS_SELECT);
        assert_eq!(request.params["kind"], "mpu_el1");
        assert_eq!(request.params["index"], 23);
        app.command(Some(&engine), ":register-bank-read");
        assert!(requests.try_recv().is_err());
        app.register_response(
            request.id,
            &json!({}),
            Some("data failed; selector restored"),
        );
        for id in ["prbar23", "prlar23"] {
            let value =
                &app.register_view.values[&("core:default".into(), id.into(), "default".into())];
            assert_eq!(value.state, State::Unavailable);
            assert_eq!(value.value.as_ref().unwrap().hex, "0x00001234");
            assert!(value.detail.contains("last sample at 23 ms"));
            assert!(
                value.provenance.is_none(),
                "whole-request errors cannot relabel old source as the latest attempt"
            );
            if id == "prlar23" {
                assert_eq!(
                    value
                        .value_provenance()
                        .unwrap()
                        .access
                        .as_ref()
                        .unwrap()
                        .command,
                    "last accepted request"
                );
            } else {
                assert!(matches!(
                    value.last_value_provenance,
                    Some(crate::registers::provenance::RetainedOrigin::Unknown)
                ));
            }
        }
        assert_eq!(
            app.register_view.values[&("core:default".into(), "r0".into(), "default".into())].state,
            State::Valid
        );
        assert!(app.register_view.bank_pending.is_none());
        assert!(app.pending_commands.is_empty());
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn a_late_selector_failure_cannot_damage_another_physical_stop() {
        let mut app = app();
        let original = sample(&app, "prbar1", "0x42");
        let key = ("core:default".into(), "prbar1".into(), "default".into());
        app.register_view
            .values
            .insert(key.clone(), original.clone());
        app.register_view.pending = Some((44, app.register_context()));
        app.register_view.bank_pending = Some(crate::registers::selector::Kind::MpuEl1.ids(1));
        app.pending_commands.insert(44);
        app.snapshot.generation += 1;
        app.register_response(44, &json!({}), Some("previous stop error"));
        let stored = &app.register_view.values[&key];
        assert_eq!(stored.state, original.state);
        assert_eq!(stored.context, original.context);
        assert!(app.register_view.bank_pending.is_none());
        assert!(app.pending_commands.is_empty());
    }
    #[test]
    fn late_capability_probe_response_cannot_change_another_stop_frame_or_session() {
        for change in 0..3 {
            let mut app = app();
            let (engine, requests) = engine();
            app.probe_registers(Some(&engine));
            let request = requests.try_recv().unwrap();
            match change {
                0 => app.snapshot.generation += 1,
                1 => app.snapshot.frame.level = 1,
                _ => app.snapshot.register_session += 1,
            }
            assert!(app.register_probe_response(request.id, &json!({"probe":{}}), None));
            assert!(app.snapshot.register_probe.is_none());
            assert!(app.register_view.probe_pending.is_none());
            assert!(app.pending_commands.is_empty());
            assert!(requests.try_recv().is_err());
        }
    }
    #[test]
    fn capability_facts_are_context_scoped_and_never_persist_as_customer_configuration() {
        let mut app = app();
        app.project
            .registers
            .facts
            .insert("icc.physical.prebits".into(), 7);
        app.register_view.facts = app.project.registers.facts.clone();
        let old = sample(&app, "r0", "0x42");
        app.register_view
            .values
            .insert(("core:default".into(), "r0".into(), "default".into()), old);
        let mut probe = crate::registers::capabilities::Probe {
            context: app.register_context(),
            thread: "1".into(),
            identity: None,
            facts: BTreeMap::new(),
            samples: vec![
                sample(&app, "midr", "0x411fd134"),
                sample(&app, "cpsr", "0x1a"),
                sample(&app, "icc_ctlr", "0x400"),
            ],
            nvic: None,
            gdb_names: vec![],
            notes: vec![],
        };
        probe.samples[1].view = crate::registers::SampleView::PhysicalCore;
        probe.samples[1].provenance =
            crate::registers::r52_identity::test_provenance(&probe.context, "cpsr");
        let entry = probe
            .samples
            .iter_mut()
            .find(|s| s.id == "icc_ctlr")
            .unwrap();
        let wire = "view physical_icc midr 0x411fd134 dscr 0x01000200 dspsr 0xa2000410 dlr 0x81234568 id_pfr1 0x10111011 icc_hsre 0x0000000f icc_sre 0x00000007 icc_ctlr 0x00000400 ich_vtr 0x90180003 hcr 0x00000038 ich_hcr 0x00007c01 hstr 0x00001000 value 0x00000400";
        let mut provenance = crate::registers::provenance::Provenance::declared(
            &crate::registers::Catalogue::builtin("cortex-r52")
                .unwrap()
                .register("icc_ctlr")
                .unwrap()
                .reader,
        );
        provenance.access = Some(crate::registers::provenance::Access {
            banked: None,
            vfp: None,
            vfp_pair: None,
            gic: Some(
                crate::registers::gic::Response::parse(wire, "icc_ctlr", 32)
                    .unwrap()
                    .evidence,
            ),
            r52_core: None,
            timer: None,
            pmu: None,
            route: crate::registers::provenance::Route::TclRegister {
                endpoint: "localhost:1".into(),
                target: "cpu0".into(),
                operation: "GIC read icc_ctlr".into(),
            },
            phase: crate::registers::provenance::Phase::Responded,
            command: "aarch64 gic icc_ctlr".into(),
            context: probe.context.clone(),
            timestamp_ms: 31,
            completed_ms: Some(32),
        });
        entry.source = "openocd:aarch64 gic".into();
        entry.view = crate::registers::SampleView::PhysicalCore;
        entry.provenance = Some(provenance);
        probe.decode();
        let (engine, requests) = engine();
        app.probe_registers(Some(&engine));
        let request = requests.try_recv().unwrap();
        app.register_probe_response(request.id, &json!({"probe":probe}), None);
        assert_eq!(app.register_view.facts["icc.physical.prebits"], 5);
        assert_eq!(app.project.registers.facts["icc.physical.prebits"], 7);
        // Unrelated identity/ICC evidence does not invalidate this core value.
        assert_eq!(
            app.register_view.values[&("core:default".into(), "r0".into(), "default".into())].state,
            State::Valid
        );
        assert_eq!(
            app.register_view.values[&("core:default".into(), "cpsr".into(), "default".into())]
                .state,
            State::Valid
        );
        assert_eq!(
            app.register_view.values[&("core:default".into(), "icc_ctlr".into(), "default".into())]
                .value
                .as_ref()
                .unwrap()
                .hex,
            "0x00000400"
        );
        assert!(app.notice.contains("Raw evidence in Log"));
        assert!(requests.try_recv().is_err());
        app.snapshot.generation += 1;
        app.sync_register_sample_validity();
        app.sync_register_capabilities();
        assert_eq!(app.register_view.facts["icc.physical.prebits"], 7);
        assert_eq!(app.project.registers.facts["icc.physical.prebits"], 7);
        assert_eq!(
            app.register_view.values[&("core:default".into(), "r0".into(), "default".into())].state,
            State::Stale
        );
    }
    fn draw_and_recheck(app: &mut App, terminal: &mut Terminal<TestBackend>) -> bool {
        let mut recheck = false;
        terminal.draw(|f| recheck = app.draw_frame(f)).unwrap();
        recheck
    }

    #[test]
    fn first_register_layout_schedules_visible_reads_even_with_restored_find() {
        for query in ["", "SCB.CPUID", "SysTick.CTRL"] {
            let mut app = scb_app();
            let scope = app.register_view.preference_scope.clone();
            app.project.ui.register_views.get_mut(&scope).unwrap().query = query.into();
            app.register_view.preference_scope.clear();
            app.sync_register_preferences();
            assert_eq!(app.register_view.query, query);
            let (engine, requests) = engine();
            let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
            assert!(!draw_and_recheck(&mut app, &mut terminal));
            terminal.backend_mut().resize(120, 36);
            assert_eq!(app.view_rects[pane::REGS].height, 0);
            assert!(!app.ensure_visible_data(Some(&engine)));
            // No input, animation or worker event to wake a stopped session.
            assert!(draw_and_recheck(&mut app, &mut terminal));
            let allowed = query != "SysTick.CTRL";
            assert_eq!(app.ensure_visible_data(Some(&engine)), allowed);
            if allowed {
                let read = requests.try_recv().unwrap();
                assert_eq!(read.method, method::REGISTERS_READ);
                if query.is_empty() {
                    assert!(
                        read.params["ids"]
                            .as_array()
                            .unwrap()
                            .contains(&json!("r0"))
                    );
                } else {
                    assert_eq!(read.params["ids"], json!(["scb.cpuid"]));
                }
            }
            assert!(!draw_and_recheck(&mut app, &mut terminal));
            assert!(!app.ensure_visible_data(Some(&engine)));
            assert!(requests.try_recv().is_err());
        }
    }

    #[test]
    fn register_layout_rechecks_on_show_and_resize_but_not_while_hidden_or_stable() {
        let mut app = scb_app();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        app.select_pane(pane::SOURCE);
        assert!(!draw_and_recheck(&mut app, &mut terminal));
        app.select_pane(pane::REGS);
        assert!(draw_and_recheck(&mut app, &mut terminal));
        assert!(!draw_and_recheck(&mut app, &mut terminal));
        terminal.backend_mut().resize(100, 36);
        assert!(draw_and_recheck(&mut app, &mut terminal));
        assert!(!draw_and_recheck(&mut app, &mut terminal));
    }

    #[test]
    fn queued_find_navigation_uses_filtered_rows_before_the_next_frame() {
        for navigation in [KeyCode::End, KeyCode::PageDown] {
            let mut app = scb_app();
            let (engine, requests) = engine();
            let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
            draw_and_recheck(&mut app, &mut terminal);
            app.start_register_search();
            for c in ".CPUID".chars() {
                app.key(
                    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                    Some(&engine),
                );
            }
            assert!(app.register_view.search_dirty);
            app.key(KeyEvent::new(navigation, KeyModifiers::NONE), Some(&engine));
            assert!(!app.register_view.search_dirty);
            assert_eq!(app.selection + 1, app.register_view.rows.len());
            draw_and_recheck(&mut app, &mut terminal);
            assert_register_row_visible(&app, &terminal, "SCB.CPUID");
            assert!(!app.ensure_visible_data(Some(&engine)));
            assert!(requests.try_recv().is_err());
        }
    }

    #[test]
    fn queued_find_edits_update_rows_on_preview_or_commit_and_cancel_restores_rows() {
        let mut app = scb_app();
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let (engine, requests) = engine();
        let original = app.register_view.rows.len();
        app.start_register_search();
        for c in ".CPUID".chars() {
            app.register_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                Some(&engine),
            );
            assert!(app.register_view.search_dirty);
            assert_eq!(app.register_view.rows.len(), original);
        }
        assert!(draw_and_recheck(&mut app, &mut terminal));
        assert!(!app.register_view.search_dirty);
        assert!(app.register_view.rows.len() < original);
        assert!(!app.ensure_visible_data(Some(&engine)));
        app.register_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(app.register_view.rows.len(), original);
        app.start_register_search();
        for c in ".VTOR".chars() {
            app.register_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                Some(&engine),
            );
        }
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(!app.register_view.search_dirty);
        assert!(!app.ensure_visible_data(Some(&engine)));
        app.register_updates
            .release_read(app.register_updates.deadline().unwrap());
        assert!(app.ensure_visible_data(Some(&engine)));
        assert_eq!(
            requests.try_recv().unwrap().params["ids"],
            json!(["scb.vtor"])
        );
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn home_after_find_keeps_the_scrollbar_idle_and_still_clamps_selection() {
        let mut app = scb_app();
        app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 2);
        app.start_register_search();
        app.register_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), None);
        let scroll = format!("scroll:{}", pane::REGS);
        app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE), None);
        assert_eq!(app.view_tops[pane::REGS], 0);
        assert_eq!(app.fx.amount(&scroll), 0.0);
        app.selection = 3;
        app.set_view_top(pane::REGS, 0);
        assert_eq!(app.selection, 1);
        assert_eq!(app.fx.amount(&scroll), 0.0);
        app.set_view_top(pane::REGS, 1);
        assert!(app.fx.amount(&scroll) > 0.0);
    }

    #[test]
    fn alternating_filters_reuse_indices_until_the_tree_changes() {
        let mut app = scb_app();
        let view = &mut app.register_view;
        view.query = "SCB.CPUID".into();
        view.commit_search_rows();
        let rows = view.rows.clone();
        assert!(!rows.is_empty());
        view.query = "SCB".into();
        view.commit_search_rows();
        view.query = "SCB.CPUID".into();
        view.commit_search_rows();
        assert_eq!(view.recent_rows.last().unwrap().0, "SCB.CPUID");
        assert_eq!(view.rows, rows);
        // A runtime absence or capability change rebuilds the tree. A
        // previously seen query must not resurrect the removed register.
        view.all_definitions = false;
        let index = rows
            .iter()
            .find_map(|r| match r {
                Row::Register(index, _) => Some(*index),
                _ => None,
            })
            .unwrap();
        view.runtime_absent
            .insert(view.catalogue.as_ref().unwrap().registers[index].id.clone());
        view.rebuild();
        assert!(view.recent_rows.is_empty());
        view.commit_search_rows();
        assert!(
            !view
                .rows
                .iter()
                .any(|r| matches!(r, Row::Register(i, _) if *i==index))
        );
    }

    #[test]
    fn repeated_filter_reuses_the_displayed_tree_and_escape_restores_it() {
        let mut app = scb_app();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.start_register_search();
        app.register_view.query = "SCB.CPUID".into();
        app.register_key(key(KeyCode::Enter), None);
        let count = app.register_view.rows.len();
        assert!(count > 0);
        app.start_register_search();
        app.register_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            None,
        );
        for c in "SCB.CPUID".chars() {
            app.register_key(key(KeyCode::Char(c)), None);
        }
        assert!(app.register_view.search_dirty);
        app.register_key(key(KeyCode::Enter), None);
        assert!(!app.register_view.search_dirty);
        assert_eq!(app.register_view.rows.len(), count);
        app.start_register_search();
        app.register_key(key(KeyCode::Char('x')), None);
        app.register_view.refresh_search_rows();
        assert!(app.register_view.rows.is_empty());
        app.register_key(key(KeyCode::Esc), None);
        assert_eq!(app.register_view.query, "SCB.CPUID");
        assert_eq!(app.register_view.rows.len(), count);
    }

    #[test]
    fn find_opens_early_only_once_and_only_without_followup_input() {
        let mut app = app();
        app.start_register_search();
        app.register_view.after_search_key(false, true); // Ctrl+U still in the console
        let now = Instant::now();
        let normal = now + Duration::from_millis(25);
        assert_eq!(app.register_draw_at(normal, now, false), normal);
        app.register_view.after_search_key(false, false);
        assert_eq!(app.register_draw_at(normal, now, true), normal); // in UI channel
        assert_eq!(app.register_draw_at(normal, now, false), now);
        app.register_view.finish_search_frame();
        app.register_view.after_search_key(true, false);
        assert_eq!(app.register_draw_at(normal, now, false), normal);
    }

    #[test]
    fn queued_opening_defers_only_one_preview_and_never_delays_commit() {
        let mut app = scb_app();
        app.snapshot.state = state::STOPPED.into();
        app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 15);
        app.start_register_search();
        let now = Instant::now();
        app.register_view.after_search_key(false, true);
        let until = app.register_draw_at(now, now, false);
        assert!(until >= now + Duration::from_millis(25));
        for queued in [true, false, true] {
            app.register_view.before_search_input(true);
            app.register_view.after_search_key(true, queued);
            assert_eq!(app.register_draw_at(now, now, false), until);
        }
        assert_eq!(app.register_draw_at(now, until, false), until);
        app.pending_commands.insert(91);
        assert_eq!(app.register_draw_at(now, now, false), now);
        app.pending_commands.clear();
        app.register_view.before_search_input(false);
        assert_eq!(app.register_draw_at(now, now, false), now);
        app.register_view.after_search_key(false, true);
        app.register_view.searching = false;
        app.register_view.after_search_key(true, true);
        assert!(matches!(
            app.register_view.search_paint,
            SearchPaint::Normal
        ));
    }

    #[test]
    fn queued_search_only_skips_a_due_frame_while_the_backlog_is_bounded() {
        let mut app = scb_app();
        app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 15);
        app.pane = pane::REGS;
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(app.queued_search_key(&key('s')));
        assert!(!app.queued_search_key(&key('x')));
        app.start_register_search();
        assert!(app.queued_search_key(&key('x')));
        let due = Instant::now();
        assert_eq!(app.register_draw_at(due, due, true), due);
        assert_eq!(app.register_draw_at(due, due, false), due);
        app.quitting = true;
        assert!(!app.queued_search_key(&key('s')));
    }

    #[test]
    fn overdue_search_gives_a_queued_replacement_one_bounded_input_pass() {
        let mut app = scb_app();
        app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 15);
        app.pane = pane::REGS;
        let search = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert!(!app.hold_search_read(Some(&search), false));
        let at = Instant::now();
        app.register_updates.read_after = Some(at);
        assert!(app.hold_search_read(Some(&search), false));
        assert!(!app.hold_search_read(Some(&search), true));
        assert!(!app.hold_search_read(Some(&esc), false));
        assert!(!app.hold_search_read(None, false));
        assert_eq!(app.register_updates.deadline(), Some(at));
    }

    #[test]
    fn late_cache_commit_still_paints_without_starting_another_read() {
        let (engine, requests) = engine();
        let (mut app, read) = pending_exact_search();
        let value = sample(&app, "scb.cpuid", "0x410fc241");
        assert!(app.register_response(read.id, &json!({"samples":[value]}), None));
        app.register_view.finish_search_frame();
        app.start_register_search();
        app.register_view.query = "SCB.CPUID".into();
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        let due = app.register_updates.deadline().unwrap();
        let save = app.register_updates.save_deadline();
        app.register_updates.release_read(due);
        assert!(!app.ensure_registers(Some(&engine)));
        assert_eq!(
            app.register_draw_at(due + Duration::from_millis(25), due, false),
            due
        );
        assert_eq!(app.register_updates.wait_deadline(), save);
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn exact_cache_hit_paints_once_without_dispatch_or_consuming_deadlines() {
        let (engine, requests) = engine();
        let (mut app, read) = pending_exact_search();
        let value = sample(&app, "scb.cpuid", "0x410fc241");
        assert!(app.register_response(read.id, &json!({"samples":[value]}), None));
        app.register_view.finish_search_frame();
        app.start_register_search();
        app.register_view.query = "SCB.CPUID".into();
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        let deadline = app.register_updates.deadline().unwrap();
        let now = Instant::now();
        let next = now + Duration::from_millis(25);
        assert!(!app.ensure_registers(Some(&engine)));
        assert_eq!(app.register_draw_at(next, now, true), next);
        assert_eq!(app.register_draw_at(next, now, false), now);
        app.register_view.finish_search_frame();
        assert!(!app.ensure_registers(Some(&engine)));
        assert_eq!(app.register_draw_at(next, now, false), next);
        assert_eq!(app.register_updates.deadline(), Some(deadline));
        let save = app.register_updates.save_deadline();
        assert!(save.is_some_and(|at| at > deadline));
        assert_eq!(app.register_updates.wait_deadline(), save);
        // A change before the original deadline must immediately re-enable
        // the wake, without issuing an early read or postponing the save.
        app.register_updates
            .release_read(deadline - Duration::from_millis(1));
        assert_eq!(app.register_updates.wait_deadline(), Some(deadline));
        assert!(!app.ensure_registers(Some(&engine)));
        assert_eq!(app.register_updates.wait_deadline(), save);
        app.register_updates.release_read(deadline);
        assert!(!app.ensure_registers(Some(&engine)));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn sample_loss_rearms_the_original_read_after_a_cached_search() {
        let (engine, requests) = engine();
        let (mut app, read) = pending_exact_search();
        let value = sample(&app, "scb.cpuid", "0x410fc241");
        app.register_response(read.id, &json!({"samples":[value]}), None);
        app.start_register_search();
        app.register_view.query = "SCB.CPUID".into();
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        let deadline = app.register_updates.read_after.unwrap();
        assert!(!app.ensure_registers(Some(&engine)));
        assert_ne!(app.register_updates.wait_deadline(), Some(deadline));
        app.register_view.values.clear();
        app.register_view.attempts.clear();
        assert!(!app.ensure_registers(Some(&engine)));
        assert_eq!(app.register_updates.wait_deadline(), Some(deadline));
        assert!(requests.try_recv().is_err());
        app.register_updates.release_read(deadline);
        assert!(app.ensure_registers(Some(&engine)));
        assert_eq!(requests.try_recv().unwrap().method, method::REGISTERS_READ);
    }

    #[test]
    fn no_wait_for_a_protected_partial_or_already_valid_search() {
        let (engine, requests) = engine();
        for query in ["SysTick.CTRL", "ETM.LAR", "SCB", "SCB.CPUID"] {
            let mut app = scb_app();
            app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 15);
            if query == "SCB.CPUID" {
                let (ready, read) = pending_exact_search();
                app = ready;
                let value = sample(&app, "scb.cpuid", "0x410fc241");
                assert!(app.register_response(read.id, &json!({"samples":[value]}), None));
                app.register_view.finish_search_frame();
            }
            app.start_register_search();
            app.register_view.query = query.into();
            app.register_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                Some(&engine),
            );
            let now = Instant::now();
            assert!(!app.ensure_registers(Some(&engine)));
            assert_eq!(app.register_read_deadline(), None, "{query}");
            assert_eq!(app.register_draw_at(now, now, false), now, "{query}");
            assert!(requests.try_recv().is_err());
        }
    }

    fn pending_exact_search() -> (App, Request) {
        let mut app = scb_app();
        let (engine, requests) = engine();
        app.view_rects[pane::REGS] = Rect::new(0, 0, 80, 15);
        app.start_register_search();
        app.register_view.query = "SCB.CPUID".into();
        let before = Instant::now();
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        let read_at = app.register_updates.deadline().unwrap();
        assert!(read_at >= before + Duration::from_millis(30));
        app.register_updates
            .release_read(read_at - Duration::from_nanos(1));
        assert!(!app.ensure_registers(Some(&engine)));
        assert_eq!(app.register_read_deadline(), Some(read_at));
        let frame = before + Duration::from_millis(25);
        assert_eq!(app.register_draw_at(frame, frame, false), read_at);
        assert!(requests.try_recv().is_err());
        app.register_updates.release_read(read_at);
        assert_eq!(app.register_read_deadline(), None);
        assert!(app.ensure_registers(Some(&engine)));
        let read = requests.try_recv().unwrap();
        assert_eq!(read.params["ids"], json!(["scb.cpuid"]));
        assert!(app.register_updates.deadline().unwrap() >= before + Duration::from_millis(300));
        assert!(requests.try_recv().is_err());
        (app, read)
    }

    #[test]
    fn only_a_visible_single_pending_search_can_yield_its_busy_frame() {
        let (mut app, req) = pending_exact_search();
        assert!(app.reading_search_result());
        app.pending_commands.insert(req.id + 1);
        assert!(!app.reading_search_result());
        app.pending_commands.remove(&(req.id + 1));
        app.snapshot.generation += 1;
        assert!(!app.reading_search_result());
        app.snapshot.generation -= 1;
        assert!(app.reading_search_result());
        assert!(app.register_response(req.id, &Value::Null, Some("access failed")));
        assert!(!app.reading_search_result());
    }

    #[test]
    fn a_busy_search_joins_the_matching_snapshot_and_reply_for_at_most_one_frame() {
        let (mut app, req) = pending_exact_search();
        app.register_view.finish_search_frame();
        let value = sample(&app, "scb.cpuid", "0x410fc241");
        let mut snapshot = Box::new(app.snapshot.clone());
        snapshot.register_samples.push(value.clone());
        let before = Instant::now();
        assert!(!app.update(Event::Snapshot { snapshot }));
        let now = Instant::now();
        let until = app.register_draw_at(before, now, false);
        assert!(until >= before + super::super::FRAME_INTERVAL);
        assert!(until <= now + super::super::FRAME_INTERVAL);
        assert_eq!(app.register_draw_at(before, now, true), before);
        assert!(app.register_view.values.is_empty());
        // A second snapshot must not slide the deadline, even if we drew
        // another frame while waiting. A valid reply still paints at once.
        app.register_view.finish_search_frame();
        app.coalesce_search_snapshot();
        assert_eq!(app.register_draw_at(before, until, false), until);
        assert!(app.register_response(req.id, &json!({"samples":[value]}), None));
        assert_eq!(app.register_draw_at(until, now, false), now);
    }

    #[test]
    fn search_snapshot_keeps_first_busy_deadline_and_does_not_mask_errors() {
        let (mut app, req) = pending_exact_search();
        let now = Instant::now();
        let busy = app.register_draw_at(now, now, false);
        let value = sample(&app, "scb.cpuid", "0x410fc241");
        app.snapshot.register_samples.push(value);
        app.coalesce_search_snapshot();
        assert_eq!(app.register_draw_at(now, now, false), busy);
        app.register_view.finish_search_frame();
        app.snapshot.register_samples[0].owner = Some("wrong owner".into());
        app.coalesce_search_snapshot();
        assert_eq!(app.register_draw_at(now, now, false), busy);
        app.snapshot.register_samples[0].owner = Some("core:default".into());
        app.coalesce_search_snapshot();
        assert!(app.register_response(req.id, &Value::Null, Some("access failed")));
        assert_eq!(app.register_draw_at(now, now, false), now);
        assert!(app.notice.contains("access failed"));
    }

    #[test]
    fn exact_search_coalesces_busy_frame_but_wakes_once_for_a_valid_value() {
        for slow in [false, true] {
            let (mut app, req) = pending_exact_search();
            let SearchPaint::Reading { until, .. } = app.register_view.search_paint else {
                panic!("missing automatic search read")
            };
            let start = until - SEARCH_BUSY_DELAY;
            let normal = start + Duration::from_millis(25);
            assert_eq!(app.register_draw_at(normal, start, false), until);
            assert_eq!(app.register_draw_at(normal, start, true), normal);
            assert_eq!(app.register_draw_at(normal, until, false), until);
            let now = if slow {
                app.register_view.finish_search_frame();
                until + Duration::from_millis(1)
            } else {
                start + Duration::from_millis(1)
            };
            let value = sample(&app, "scb.cpuid", "0x410fc241");
            assert!(app.register_response(req.id, &json!({"samples":[value]}), None));
            let next = now + Duration::from_millis(20);
            assert_eq!(app.register_draw_at(next, now, true), next);
            assert_eq!(app.register_draw_at(next, now, false), now);
            app.register_view.finish_search_frame();
            assert_eq!(app.register_draw_at(next, now, false), next);
        }
    }

    #[test]
    fn search_draw_hint_cannot_escape_its_query_context_or_visible_rows() {
        for case in [
            "cancel",
            "new query",
            "hidden",
            "scrolled",
            "stale",
            "owner",
            "empty",
            "error",
            "editing",
            "changed after response",
        ] {
            let (mut app, req) = pending_exact_search();
            let mut result = sample(&app, "scb.cpuid", "0x410fc241");
            match case {
                "cancel" => assert!(app.cancel_register_read()),
                "new query" => app.register_view.query = "SCB.VTOR".into(),
                "hidden" => app.side_pane = pane::WATCH,
                "scrolled" => app.view_tops[pane::REGS] = app.register_view.rows.len(),
                "stale" => app.snapshot.generation += 1,
                "owner" => result.owner = Some("another owner".into()),
                "empty" => result.value = None,
                "editing" => app.start_register_search(),
                _ => {}
            }
            let error = (case == "error").then_some("read failed");
            assert!(app.register_response(req.id, &json!({"samples":[result]}), error));
            if case == "changed after response" {
                app.snapshot.register_session += 1;
            }
            let now = Instant::now();
            let normal = now + Duration::from_millis(25);
            assert_eq!(app.register_draw_at(normal, now, false), normal, "{case}");
        }
    }

    #[test]
    fn manual_and_multi_register_reads_keep_the_default_frame_schedule() {
        for manual in [true, false] {
            let mut app = scb_app();
            let (engine, _requests) = engine();
            app.register_view.query = "SCB.CPUID".into();
            let mut ids = vec!["scb.cpuid".into()];
            if !manual {
                ids.push("scb.vtor".into());
            }
            assert!(app.request_registers(Some(&engine), ids, manual));
            assert!(matches!(
                app.register_view.search_paint,
                SearchPaint::Normal
            ));
        }
    }

    #[test]
    fn editing_register_search_defers_io_until_the_final_filter_is_accepted() {
        for accept in [false, true] {
            let mut app = scb_app();
            let (engine, requests) = engine();
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
            app.start_register_search();
            for key in [
                KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE),
            ] {
                app.register_key(key, Some(&engine));
                terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
                assert!(
                    !app.ensure_registers(Some(&engine)),
                    "Intermediate search dispatched IO"
                );
                assert!(requests.try_recv().is_err());
            }
            app.register_key(
                KeyEvent::new(
                    if accept { KeyCode::Enter } else { KeyCode::Esc },
                    KeyModifiers::NONE,
                ),
                Some(&engine),
            );
            terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
            if accept {
                assert!(!app.ensure_registers(Some(&engine)));
                let at = app.register_updates.deadline().unwrap();
                app.register_updates.release_read(at);
            }
            assert!(app.ensure_registers(Some(&engine)));
            app.flush_register_saves(Some(&engine), Instant::now() + SAVE_SETTLE);
            let sent: Vec<_> = requests.try_iter().collect();
            let read = sent
                .iter()
                .find(|request| request.method == method::REGISTERS_READ)
                .unwrap();
            assert_eq!(
                read.params["ids"],
                json!(["scb.aircr", "scb.cpuid", "scb.icsr", "scb.vtor"])
            );
            assert_eq!(
                sent.iter()
                    .filter(|request| request.method == method::REGISTER_PREFERENCES)
                    .count(),
                usize::from(accept)
            );
            assert!(!app.ensure_registers(Some(&engine)));
        }
    }
    #[test]
    fn burst_search_reads_only_the_last_filter_before_saving_its_preferences() {
        let mut app = scb_app();
        let (engine, requests) = engine();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| super::super::draw(f, &mut app)).unwrap();
        for query in ["SCB.VTOR", "SCB.ICSR", "SCB.CPUID"] {
            app.start_register_search();
            app.register_view.query = query.into();
            app.register_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                Some(&engine),
            );
            assert!(!app.ensure_registers(Some(&engine)));
            assert!(requests.try_recv().is_err());
        }
        let at = app.register_updates.deadline().unwrap();
        app.register_updates.release_read(at);
        assert!(app.ensure_registers(Some(&engine)));
        let read = requests.try_recv().unwrap();
        assert_eq!(read.method, method::REGISTERS_READ);
        assert_eq!(read.params["ids"], json!(["scb.cpuid"]));
        let save_at = app.register_updates.deadline().unwrap();
        assert!(save_at > at);
        // A new, uncommitted edit must not be captured by the old timer.
        app.start_register_search();
        app.register_view.query = "unsaved".into();
        app.flush_register_saves(Some(&engine), save_at);
        let save = requests.try_recv().unwrap();
        assert_eq!(save.method, method::REGISTER_PREFERENCES);
        assert_eq!(save.params["preferences"]["query"], "SCB.CPUID");
        assert_eq!(app.register_updates.deadline(), None);
        app.register_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(app.register_view.query, "SCB.CPUID");
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn saving_tree_during_find_keeps_the_last_confirmed_query() {
        let mut app = scb_app();
        let (engine, requests) = engine();
        app.start_register_search();
        app.register_view.query = "SCB".into();
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        app.start_register_search();
        app.register_view.query = "SCB.VTOR".into();
        app.start_register_search();
        app.save_register_preferences(Some(&engine));
        let saved = requests.try_recv().unwrap();
        assert_eq!(saved.method, method::REGISTER_PREFERENCES);
        assert_eq!(saved.params["preferences"]["query"], "SCB");
        app.register_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(app.register_view.query, "SCB");
        let scope = &app.register_view.preference_scope;
        assert_eq!(app.project.ui.register_views[scope].query, "SCB");
        app.flush_register_saves(Some(&engine), Instant::now() + SAVE_SETTLE);
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn register_save_survives_old_ack_and_exit_before_the_next_deadline() {
        let mut app = scb_app();
        let (engine, requests) = engine();
        let root = std::env::temp_dir().join(format!("debugtui-reg-save-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("debug.toml");
        std::fs::write(&file, "version = 3\n").unwrap();
        app.project.path = Some(file.clone());
        app.save_register_preferences(Some(&engine));
        let sent = requests.try_recv().unwrap();
        let scope = app.register_view.preference_scope.clone();
        app.start_register_search();
        app.register_view.query = "SCB.VTOR".into();
        app.register_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        app.register_updates.saved(sent.id, true);
        app.finish_register_saves().unwrap();
        assert!(app.register_updates.saves.is_empty());
        let doc = std::fs::read_to_string(&file)
            .unwrap()
            .parse::<toml::Table>()
            .unwrap();
        assert_eq!(
            doc["ui"]["register_views"][&scope]["query"].as_str(),
            Some("SCB.VTOR")
        );
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn only_visible_expanded_registers_are_read_and_pending_does_not_accumulate() {
        let mut app = app();
        let (engine, requests) = engine();
        assert!(app.ensure_registers(Some(&engine)));
        let request = requests.try_recv().unwrap();
        assert_eq!(request.method, method::REGISTERS_READ);
        assert_eq!(request.params["ids"], json!(["r0", "r1", "r2", "r3"]));
        assert!(!app.ensure_registers(Some(&engine)));
        app.register_response(request.id, &json!({"samples":[]}), None);
        assert!(!app.ensure_registers(Some(&engine)));
        app.register_view.toggle(0, Some(false));
        app.snapshot.generation += 1;
        assert!(!app.ensure_registers(Some(&engine)));
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn late_response_after_core_or_session_change_is_discarded() {
        for change in ["core", "session", "generation"] {
            let mut app = app();
            let (engine, requests) = engine();
            assert!(app.ensure_registers(Some(&engine)));
            let request = requests.try_recv().unwrap();
            let old = sample(&app, "r0", "0x12345678");
            match change {
                "session" => app.snapshot.register_session += 1,
                "generation" => app.snapshot.generation += 1,
                _ => {
                    app.snapshot.core = Some(crate::session::CoreStatus {
                        index: 1,
                        name: "core1".into(),
                        endpoint: "localhost:3334".into(),
                        state: state::STOPPED.into(),
                    })
                }
            }
            app.register_response(request.id, &json!({"samples":[old]}), None);
            assert!(app.register_view.values.is_empty());
            assert!(app.register_view.pending.is_none());
            assert!(app.pending_commands.is_empty());
        }
    }
    #[test]
    fn keyboard_mouse_fields_and_search_cancel_do_not_issue_reads() {
        let mut app = app();
        let cpsr=app.register_view.rows.iter().position(|row|matches!(row,Row::Register(index,_) if app.register_view.catalogue.as_ref().unwrap().registers[*index].id=="cpsr")).unwrap();
        app.selection = cpsr;
        assert!(app.register_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), None));
        assert!(
            app.register_view
                .rows
                .iter()
                .any(|row| matches!(row, Row::Field(_, _, _)))
        );
        app.start_register_search();
        app.register_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE), None);
        assert_eq!(app.register_view.query, "p");
        app.register_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), None);
        assert!(app.register_view.query.is_empty());
        let mouse = MouseEvent {
            kind: MouseEventKind::Down(event::MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert!(app.register_mouse(mouse, None));
        assert!(!app.register_view.open.contains("core"));
        assert!(app.pending_commands.is_empty());
    }
    #[test]
    fn target_filter_hides_unimplemented_ap_entries_but_architecture_view_explains_them() {
        let mut app = app();
        app.register_view
            .facts
            .insert("icc.physical.prebits".into(), 5);
        app.register_view.query = "icc_ap0r".into();
        app.register_view.rebuild();
        assert_eq!(
            app.register_view
                .rows
                .iter()
                .filter(|row| matches!(row, Row::Register(_, _)))
                .count(),
            1
        );
        app.toggle_register_definitions(None);
        assert_eq!(
            app.register_view
                .rows
                .iter()
                .filter(|row| matches!(row, Row::Register(_, _)))
                .count(),
            4
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 15)).unwrap();
        terminal
            .draw(|frame| app.draw_registers(frame, frame.area()))
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("Not implemented"));
    }
    #[test]
    fn cpsr_enum_and_stale_values_render_in_wide_and_narrow_views() {
        let mut app = app();
        let cpsr=app.register_view.rows.iter().position(|row|matches!(row,Row::Register(index,_) if app.register_view.catalogue.as_ref().unwrap().registers[*index].id=="cpsr")).unwrap();
        app.register_view.toggle(cpsr, Some(true));
        app.view_tops[pane::REGS] = cpsr;
        let value = sample(&app, "cpsr", "0x20000013");
        app.register_view.values.insert(
            ("core:default".into(), "cpsr".into(), "default".into()),
            value,
        );
        for (width, height) in [(100, 24), (35, 12)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| app.draw_registers(frame, frame.area()))
                .unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(text.contains("CPSR"));
            if width == 100 {
                assert!(text.contains("AArch32_SVC"));
                assert!(text.contains("Size") && text.contains("Access"));
            }
        }
        app.snapshot.state = state::RUNNING.into();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        terminal
            .draw(|frame| app.draw_registers(frame, frame.area()))
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("Stale"));
        assert!(text.contains("0x20000013"));
    }
}
