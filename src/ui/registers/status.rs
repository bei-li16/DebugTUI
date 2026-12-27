//! Counts of expanded register rows, using the same context rules as their values.
use super::*;
use crate::registers::Reason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Category {
    NotRead,
    Valid,
    NotImplemented,
    Unavailable,
    ReaderUnsupported,
    AccessRestricted,
    Error,
    WriteOnly,
    Stale,
}
const CATEGORIES: [Category; 9] = [
    Category::NotRead,
    Category::Valid,
    Category::NotImplemented,
    Category::Unavailable,
    Category::ReaderUnsupported,
    Category::AccessRestricted,
    Category::Error,
    Category::WriteOnly,
    Category::Stale,
];
impl Category {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NotRead => "Not read",
            Self::Valid => "Valid",
            Self::NotImplemented => "Not implemented",
            Self::Unavailable => "Unavailable",
            Self::ReaderUnsupported => "Reader unsupported",
            Self::AccessRestricted => "Access restricted",
            Self::Error => "Error",
            Self::WriteOnly => "Write only",
            Self::Stale => "Stale",
        }
    }
}
pub(super) struct Counts {
    pub total: usize,
    pub shown: usize,
    pub readable: usize,
    categories: [usize; 9],
}
impl Counts {
    pub(super) fn get(&self, category: Category) -> usize {
        self.categories[category as usize]
    }
    pub(super) fn compact(&self) -> String {
        format!(
            "Total {}  Shown {}  Valid {}",
            self.total,
            self.shown,
            self.get(Category::Valid)
        )
    }
}
impl RegisterView {
    pub(super) fn row_value(
        &self,
        index: usize,
        category: Category,
        value: Option<String>,
        width: usize,
    ) -> String {
        let label = category.label();
        if let Some(value) = value {
            if category == Category::Valid {
                return value;
            }
            // Never truncate a retained value in a way that hides its warning.
            let marked = format!("{value} [{label}]");
            if unicode_width::UnicodeWidthStr::width(marked.as_str()) <= width {
                return marked;
            }
        } else if category == Category::NotRead {
            let catalogue = self.catalogue.as_ref().unwrap();
            let register = &catalogue.registers[index];
            if let Ok(dependencies) = catalogue.read_dependencies(register) {
                let hint = if dependencies.iter().any(|r| r.read_side_effect) {
                    Some("Read side effects")
                } else if dependencies.iter().any(|r| {
                    (!r.conditions.is_empty() || r.present_if.is_some())
                        && r.implementation(&self.facts).0 == Implementation::Unknown
                }) {
                    Some("Unknown capability")
                } else {
                    None
                };
                if let Some(hint) = hint {
                    let message = format!("{label} [{hint}]");
                    if message.len() <= width {
                        return message;
                    }
                }
            }
        }
        label.into()
    }
    pub(super) fn category(
        &self,
        project: &Project,
        context: &Context,
        index: usize,
        stopped: bool,
    ) -> Category {
        let register = &self.catalogue.as_ref().unwrap().registers[index];
        if let Some((reason, _)) = self
            .catalogue
            .as_ref()
            .unwrap()
            .declared_read_denial(register)
        {
            return if reason == Reason::AccessRestricted {
                Category::AccessRestricted
            } else {
                Category::ReaderUnsupported
            };
        }
        if self
            .catalogue
            .as_ref()
            .unwrap()
            .implementation(register, &self.facts)
            .0
            == Implementation::No
        {
            return Category::NotImplemented;
        }
        if !self.catalogue.as_ref().unwrap().read_policy(register).0 {
            return Category::WriteOnly;
        }
        let Some(sample) = self.sample(project, context, index) else {
            return Category::NotRead;
        };
        if (sample.state == State::Valid && !sample.runtime_matches(stopped))
            || !sample.applies_at(
                context,
                self.owner(project, context, index).as_deref(),
                &self.owner_generations,
            )
        {
            return Category::Stale;
        }
        if sample.implementation == Implementation::No
            || sample.reason == Reason::HardwareNotImplemented
        {
            return Category::NotImplemented;
        }
        if sample.reason == Reason::ReaderUnsupported {
            return Category::ReaderUnsupported;
        }
        if sample.reason == Reason::AccessRestricted {
            return Category::AccessRestricted;
        }
        match sample.state {
            State::Valid if sample.value.is_some() => Category::Valid,
            State::Valid | State::Error => Category::Error,
            State::NotRead => Category::NotRead,
            State::Unavailable | State::Unsupported => Category::Unavailable,
            State::Stale => Category::Stale,
        }
    }
    pub(super) fn counts(&self, project: &Project, context: &Context, stopped: bool) -> Counts {
        let mut counts = Counts {
            total: self.catalogue.as_ref().map_or(0, |c| c.registers.len()),
            shown: 0,
            readable: 0,
            categories: [0; 9],
        };
        for row in &self.rows {
            let Row::Register(index, _) = row else {
                continue;
            };
            let category = self.category(project, context, *index, stopped);
            counts.shown += 1;
            counts.categories[category as usize] += 1;
            if self
                .catalogue
                .as_ref()
                .unwrap()
                .read_policy(&self.catalogue.as_ref().unwrap().registers[*index])
                .0
                && category != Category::NotImplemented
            {
                counts.readable += 1;
            }
        }
        counts
    }
}
pub(super) struct Popup {
    scroll: usize,
    max_scroll: usize,
    close: Rect,
}
#[cfg(test)]
impl Popup {
    pub(super) fn at_end(&self) -> bool {
        self.scroll >= self.max_scroll
    }
}
impl App {
    pub(in crate::ui) fn open_register_status(&mut self) {
        if self.register_view.enabled() {
            self.register_view.status_popup = Some(Popup {
                scroll: 0,
                max_scroll: 0,
                close: Rect::default(),
            });
        }
    }
    pub(in crate::ui) fn register_status_key(&mut self, key: KeyEvent) -> bool {
        let Some(popup) = self.register_view.status_popup.as_mut() else {
            return false;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('t') => {
                self.register_view.status_popup = None
            }
            KeyCode::Up => popup.scroll = popup.scroll.saturating_sub(1),
            KeyCode::Down => popup.scroll = (popup.scroll + 1).min(popup.max_scroll),
            KeyCode::PageUp => popup.scroll = popup.scroll.saturating_sub(6),
            KeyCode::PageDown => popup.scroll = (popup.scroll + 6).min(popup.max_scroll),
            KeyCode::Home => popup.scroll = 0,
            KeyCode::End => popup.scroll = popup.max_scroll,
            _ => {}
        }
        true
    }
    pub(in crate::ui) fn register_status_mouse(&mut self, mouse: MouseEvent) -> bool {
        let Some(popup) = self.register_view.status_popup.as_mut() else {
            return false;
        };
        match mouse.kind {
            MouseEventKind::ScrollDown => popup.scroll = (popup.scroll + 3).min(popup.max_scroll),
            MouseEventKind::ScrollUp => popup.scroll = popup.scroll.saturating_sub(3),
            MouseEventKind::Down(event::MouseButton::Left)
                if popup.close.contains((mouse.column, mouse.row).into()) =>
            {
                self.register_view.status_popup = None
            }
            _ => {}
        }
        true
    }
}
pub(in crate::ui) fn draw(f: &mut UiFrame, app: &mut App) {
    if app.register_view.status_popup.is_none() {
        return;
    }
    let context = app.register_context();
    let counts =
        app.register_view
            .counts(&app.project, &context, app.snapshot.state == state::STOPPED);
    let mut text = vec![
        format!("Catalogue total: {}", counts.total),
        format!("Shown registers: {}", counts.shown),
        format!("Readable definitions: {}", counts.readable),
    ];
    text.extend(
        CATEGORIES
            .iter()
            .map(|c| format!("{}: {}", c.label(), counts.get(*c))),
    );
    text.push("Shown excludes collapsed groups and fields. Valid requires the current owner and stop context.".into());
    if let Some(catalogue) = &app.register_view.catalogue {
        if let Some(probe) = app
            .snapshot
            .register_probe
            .as_ref()
            .filter(|p| p.context == context)
        {
            text.push(probe.outcome_line());
            let stats = crate::registers::statistics::summarize(catalogue, &probe.samples);
            text.push(format!(
                "Current capability probe: {} definitions / {} requests / {} responded / {} no IO",
                stats.definitions, stats.unique_requests, stats.responded_requests, stats.no_io
            ));
        }
        text.push(catalogue.confidence_summary());
        let current: Vec<_> = app
            .snapshot
            .register_samples
            .iter()
            .filter(|s| s.context == context)
            .cloned()
            .collect();
        let stats = crate::registers::statistics::summarize(catalogue, &current);
        text.push(format!(
            "Latest current samples by acquisition: {:?}",
            stats.acquisitions
        ));
        text.push(format!(
            "Latest current samples by cause: {:?}",
            stats.causes
        ));
        text.push("Probe and latest samples overlap; counts are not lifetime IO totals. A skipped automatic read does not erase a prior probe/manual request.".into());
    }
    text.push(format!(
        "Core {} / frame {} / stop {} / session {}",
        context.core, context.frame, context.generation, context.session
    ));
    if let Some(index) = app.register_view.register_index(app.selected(pane::REGS)) {
        let register = &app.register_view.catalogue.as_ref().unwrap().registers[index];
        let category = app.register_view.category(
            &app.project,
            &context,
            index,
            app.snapshot.state == state::STOPPED,
        );
        text.push(format!(
            "Selected: {} · {} bits · declared {} · {}",
            register.name,
            register.bits,
            register.access.label(),
            category.label()
        ));
        text.push(format!(
            "Owner: {} · {:?}",
            app.register_view
                .owner(&app.project, &context, index)
                .unwrap_or_else(|| "unknown".into()),
            register.scope
        ));
        let catalogue = app.register_view.catalogue.as_ref().unwrap();
        let mut topology = app.active_register_config().topology.clone();
        if topology.chip.is_empty() {
            topology.chip = app.project.debug.chip.clone();
        }
        text.extend(register.definition_details());
        text.extend(
            catalogue
                .eligibility_with_owners(
                    register,
                    &app.active_register_config().facts,
                    app.snapshot
                        .register_probe
                        .as_ref()
                        .filter(|_| app.snapshot.state == state::STOPPED),
                    if app.snapshot.state == state::STOPPED {
                        &app.snapshot.register_samples
                    } else {
                        &[]
                    },
                    &context,
                    &topology,
                )
                .with_catalogue_source(&app.register_view.source)
                .lines("Current condition evaluation"),
        );
        if let Some(sample) = app.register_view.sample(&app.project, &context, index) {
            text.push(format!("Sample core: {}", sample.context.core));
            if register.scope != crate::registers::Scope::Core {
                text.push(format!(
                    "Owner lifetime: {} · current {}",
                    sample
                        .owner_generation
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "unverified".into()),
                    sample
                        .owner
                        .as_ref()
                        .and_then(|owner| app.snapshot.register_owner_generations.get(owner))
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "unverified".into())
                ));
            }
            text.push(match sample.view {
                crate::registers::SampleView::SelectedFrame => format!(
                    "Sampling view: selected stack frame {}",
                    sample.context.frame
                ),
                crate::registers::SampleView::PhysicalCore => {
                    "Sampling view: physical core state".into()
                }
                crate::registers::SampleView::RunningMemory => "Sampling view: running AP memory; value belongs to its recorded request interval".into(),
            });
            text.push("Raw (current / last-known):".into());
            text.push(
                sample
                    .value
                    .as_ref()
                    .map(|v| v.hex.clone())
                    .unwrap_or_else(|| "none".into()),
            );
            text.push(format!(
                "sample at {} ms · {:?}",
                sample.timestamp_ms, sample.state
            ));
            if let Some(previous) = app.register_view.previous.get(&(
                sample.owner.clone().unwrap_or_default(),
                sample.id.clone(),
                sample.context.core.clone(),
            )) {
                text.push(format!("Last valid sample at {} ms", previous.timestamp_ms));
            }
            text.push(format!("Reader source: {}", sample.source));
            if let Some(provenance) = &sample.provenance {
                text.extend(super::provenance::details(
                    "Latest read attempt",
                    provenance,
                ));
            } else {
                text.push("Value route evidence: unavailable".into());
            }
            match &sample.last_value_provenance {
                Some(crate::registers::provenance::RetainedOrigin::Known(provenance)) => {
                    text.extend(super::provenance::details(
                        "Retained raw value origin",
                        provenance,
                    ));
                }
                Some(crate::registers::provenance::RetainedOrigin::Unknown) => {
                    text.push(
                        "Retained raw value origin: unknown; the latest attempt is not its source"
                            .into(),
                    );
                }
                None => {}
            }
            text.push(format!("Reason: {:?} · {}", sample.reason, sample.detail));
            if let Some(evidence) = &sample.eligibility {
                text.extend(evidence.lines("Latest attempt condition evaluation"));
            } else {
                text.push("Latest attempt condition evidence: unavailable (older producer or whole-request failure)".into());
            }
            match &sample.last_value_eligibility {
                Some(crate::registers::eligibility::Retained::Known(evidence)) => {
                    text.extend(evidence.lines("Retained raw value condition evaluation"))
                }
                Some(crate::registers::eligibility::Retained::Unknown) => {
                    text.push("Retained raw value condition evidence: unknown".into())
                }
                None => {}
            }
        }
        text.push(format!("Access condition: {}", register.access_condition));
        if register.id.starts_with("nvic.") {
            let nvic = app
                .snapshot
                .register_probe
                .as_ref()
                .filter(|probe| probe.context == context && app.snapshot.state == state::STOPPED)
                .and_then(|probe| probe.nvic.as_ref());
            text.push(match nvic.and_then(|n| n.priority_bits.as_ref()) {
                Some(priority) => format!(
                    "NVIC priority bits: {} · {} (declaration; no write probe)",
                    priority.value, priority.source
                ),
                None => {
                    "NVIC priority bits: Unknown; no current usable SVD or explicit declaration"
                        .into()
                }
            });
            if let Some(nvic) = nvic {
                text.push(format!(
                    "Priority declarations: configured={:?}, SVD={:?}",
                    nvic.configured_priority_bits, nvic.svd_priority_bits
                ));
                text.push(format!("SVD interrupt entries: {} · {}. ICTR supplies an upper bound, not actual IRQs.",
                    nvic.interrupts.as_ref().map(|irqs| irqs.len().to_string()).unwrap_or_else(|| "Unknown".into()),
                    nvic.svd_source.as_deref().unwrap_or("Unknown")));
                if let Some(irq) = register
                    .id
                    .strip_prefix("nvic.ipr")
                    .and_then(|number| number.parse::<u32>().ok())
                    && let Some(interrupts) = &nvic.interrupts
                {
                    for entry in interrupts.iter().filter(|entry| entry.value == irq) {
                        text.push(format!(
                            "IRQ {irq}: {} / {} · {}",
                            entry.peripheral, entry.name, entry.description
                        ));
                    }
                }
                text.extend(nvic.notes.iter().cloned());
            }
        }
        if let Some(Row::Field(_, field, _)) = app.register_view.rows.get(app.selected(pane::REGS))
        {
            let field = &register.fields[*field];
            text.push(register.description.clone());
            text.push(format!("Field {}: {}", field.name, field.description));
            let bits: u16 = field.segments.iter().map(|segment| segment.width).sum();
            text.push(format!(
                "Field width: {bits} bits · {}",
                field.access.unwrap_or(register.access).label()
            ));
            text.push(format!(
                "Segments (logical low bits first): {}",
                field
                    .segments
                    .iter()
                    .map(|segment| format!(
                        "[{}:{}]",
                        segment.offset + segment.width - 1,
                        segment.offset
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            if let Some(value) = app
                .register_view
                .sample(&app.project, &context, index)
                .and_then(|sample| sample.value.as_ref())
                .and_then(|raw| field.extract(raw).ok())
            {
                text.push(format!(
                    "Field raw (current / last-known): {} · {}",
                    value.hex,
                    field.enum_name(&value).unwrap_or("no matching enum")
                ));
            }
            for entry in &field.enums {
                text.push(format!("Enum {} = {}", entry.value, entry.name));
            }
        } else {
            text.push(register.description.clone());
        }
    }
    text.extend(app.project.register_configuration_lines(&context.core));
    if let Some(catalogue) = &app.register_view.catalogue
        && let Some(warning) = crate::launch::registers::mismatch(
            "configured CPU",
            &app.active_register_config().cpu,
            &catalogue.cpu,
        )
    {
        text.push(warning);
        text.push("The selected catalogue definition takes precedence over the CPU preset.".into());
    }
    text.push(format!("Catalogue: {}", app.register_view.source));
    if let Some(catalogue) = &app.register_view.catalogue {
        text.push(format!(
            "Catalogue CPU: {} / architecture {}",
            catalogue.cpu, catalogue.architecture
        ));
        let configured_cpu = app.active_register_config().cpu;
        text.push(format!(
            "Configured CPU choice: {}",
            if configured_cpu.is_empty() {
                "unspecified; catalogue file or GDB defaults"
            } else {
                &configured_cpu
            }
        ));
        let observed = app
            .snapshot
            .register_probe
            .as_ref()
            .filter(|probe| probe.context == context && app.snapshot.state == state::STOPPED)
            .and_then(|probe| probe.identity.as_ref())
            .and_then(|identity| identity.model.as_deref())
            .unwrap_or("unknown; no current identity evidence");
        text.push(format!("Observed CPU: {observed}"));
        if observed != "unknown; no current identity evidence"
            && let Some(warning) =
                crate::launch::registers::mismatch("observed CPU", observed, &catalogue.cpu)
        {
            text.push(warning);
        }
    }
    let area = f.area();
    let width = area.width.min(72);
    let height = area.height.min(22);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    theme::overlay(f, rect);
    let block = theme::card(" Register status ", true);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    if inner.height < 2 || inner.width == 0 {
        return;
    }
    let lines = super::mpu::wrap(text, usize::from(inner.width));
    let body = Rect::new(inner.x, inner.y, inner.width, inner.height - 1);
    let popup = app.register_view.status_popup.as_mut().unwrap();
    popup.max_scroll = lines.len().saturating_sub(usize::from(body.height));
    popup.scroll = popup.scroll.min(popup.max_scroll);
    f.render_widget(
        Paragraph::new(lines)
            .scroll((popup.scroll as u16, 0))
            .style(Style::default().fg(theme::TEXT)),
        body,
    );
    popup.close = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
    app.hover_probes.borrow_mut().push(popup.close);
    let hover = app.pointer.is_some_and(|p| popup.close.contains(p));
    f.render_widget(
        Paragraph::new("↑↓ scroll · Esc / Close").style(theme::row(false, hover).fg(theme::ACCENT)),
        popup.close,
    );
}

#[cfg(test)]
mod tests;
