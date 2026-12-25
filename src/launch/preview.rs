//! One display snapshot per Setup. Launch, Save and draft validation always
//! resolve the document independently, including all inherited settings.
use super::*;
use crate::config::inputs::Inputs;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(test)]
thread_local! {
    pub(super) static RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Check metadata only on demand. A long interaction with unchanged inputs
// should never periodically run the full resolver or wake an idle UI.
const RECHECK: Duration = Duration::from_millis(500);

struct Dependencies {
    inputs: Inputs,
    checked: Instant,
}

impl Dependencies {
    fn capture<T>(resolve: impl FnOnce() -> T) -> (T, Self) {
        let (value, inputs) = Inputs::capture(resolve);
        (
            value,
            Self {
                inputs,
                checked: Instant::now(),
            },
        )
    }

    fn current(&mut self) -> bool {
        if self.checked.elapsed() < RECHECK {
            return true;
        }
        self.checked = Instant::now();
        self.inputs.unchanged()
    }
}

pub(super) struct CpuHint {
    id: Option<String>,
    text: String,
    dependencies: Dependencies,
}

pub(super) struct CachedForm {
    dependencies: Dependencies,
    form: Arc<Form>,
}

pub(super) struct Form {
    path: PathBuf,
    raw: toml::Value,
    pub(super) summary: String,
    pub(super) values: Vec<String>,
    pub(super) prefix_enabled: bool,
    pub(super) cores_enabled: bool,
    pub(super) supports_probe: bool,
    pub(super) chip_file: String,
    pub(super) svd_file: String,
}

impl Form {
    fn new(setup: &Setup) -> Self {
        let doc = &setup.document;
        let project = doc.project();
        let resolved = project.as_ref();
        let chip_path = resolved.ok().and_then(|p| p.chip_profile_path.as_deref());
        let supports_probe = doc.supports_probe();
        let (chip_file, svd_file) = match resolved {
            Ok(p) => (
                chip_path
                    .map(portable_path)
                    .unwrap_or_else(|| "(none; uses legacy Tools profile)".into()),
                if p.program.svd.as_os_str().is_empty() {
                    "(none)".into()
                } else {
                    portable_path(&p.program.svd)
                },
            ),
            Err(error) => (error.clone(), error.clone()),
        };
        Self {
            path: doc.path.clone(),
            raw: doc.raw.clone(),
            summary: Setup::core_summary(&project),
            prefix_enabled: resolved.is_ok_and(Project::source_mapping_enabled),
            cores_enabled: !setup.selection().chip.is_empty(),
            supports_probe,
            chip_file,
            svd_file,
            values: setup.form_values(project, supports_probe),
        }
    }
}

impl Setup {
    pub(super) fn cpu_hint(&mut self, id: Option<String>) -> String {
        if let Some(hint) = &mut self.cpu_hint
            && hint.id == id
            && hint.dependencies.current()
        {
            return hint.text.clone();
        }
        let (text, dependencies) = Dependencies::capture(|| self.field_help_text(CPU));
        self.cpu_hint = Some(CpuHint {
            id,
            text: text.clone(),
            dependencies,
        });
        text
    }

    pub(crate) fn invalidate_preview(&mut self) {
        self.preview = None;
        self.cpu_hint = None;
    }

    // The frame holds its own reference while laying out the mutable widgets.
    pub(super) fn form_preview(&mut self) -> Arc<Form> {
        if let Some(cached) = &mut self.preview
            && cached.form.path == self.document.path
            && cached.form.raw == self.document.raw
            && cached.dependencies.current()
        {
            return Arc::clone(&cached.form);
        }
        let (form, dependencies) = Dependencies::capture(|| Arc::new(Form::new(self)));
        self.cpu_hint = None;
        self.preview = Some(CachedForm {
            form: Arc::clone(&form),
            dependencies,
        });
        form
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::tests::{Fixture, key};
    use ratatui::{Terminal, backend::TestBackend};

    fn recheck(setup: &mut Setup) {
        setup.preview.as_mut().unwrap().dependencies.checked -= RECHECK;
    }

    #[test]
    fn navigation_and_help_share_one_resolution_until_the_draft_changes() {
        let fixture = Fixture::new();
        let mut doc = Document::empty(fixture.0.join("debug.toml"));
        doc.raw = toml::from_str("version=3\n[debug]\nchip='tha5102'\ncores=[0]\n[tools]\nprofile='builtin:arm-openocd'\nprobe='cmsis-dap'\n[registers]\ncpu='cortex-r52+'").unwrap();
        let mut setup = Setup::new(doc);
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        RESOLUTIONS.set(0);
        for _ in 0..12 {
            setup.key(key(KeyCode::Down));
            terminal.draw(|f| setup.draw(f)).unwrap();
        }
        assert!(setup.field_help_text(CHIP_PROFILE).contains("tha5102.toml"));
        assert!(setup.field_help_text(SVD).contains("(none)"));
        assert!(!setup.field_enabled(ELF_PREFIX));
        recheck(&mut setup);
        terminal.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(RESOLUTIONS.get(), 1);
        setup.document.set("source_remap", "enabled", true.into());
        assert!(setup.field_enabled(ELF_PREFIX));
        terminal.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(setup.values()[SOURCE_REMAP], "Yes");
        assert_eq!(RESOLUTIONS.get(), 2);
        setup.invalidate_preview();
        terminal.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(RESOLUTIONS.get(), 3);
    }

    #[test]
    fn cpu_picker_reuses_only_the_highlighted_draft_hint() {
        let fixture = Fixture::new();
        let mut setup = Setup::new(Document::empty(fixture.0.join("debug.toml")));
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        setup.selected = CPU;
        setup.key(key(KeyCode::Enter));
        RESOLUTIONS.set(0);
        terminal.draw(|f| setup.draw(f)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(RESOLUTIONS.get(), 2);
        setup.key(key(KeyCode::Down));
        terminal.draw(|f| setup.draw(f)).unwrap();
        terminal.draw(|f| setup.draw(f)).unwrap();
        assert_eq!(RESOLUTIONS.get(), 3);
        setup.key(key(KeyCode::F(1)));
        assert_eq!(RESOLUTIONS.get(), 4);
    }

    #[test]
    fn profile_changes_path_switches_and_failed_drafts_refresh_the_form() {
        let first = Fixture::new();
        let second = Fixture::new();
        let env = "tools/debug-env.toml";
        fs::write(first.0.join(env), "[session]\non_exit='disconnect'").unwrap();
        let mut setup = Setup::new(Document::open(&first.0).unwrap());
        assert_eq!(setup.values()[ON_EXIT], "disconnect");
        setup.document.path = second.0.join("debug.toml");
        setup.document.set("tasks", "build", "unsaved".into());
        RESOLUTIONS.set(0);
        assert_eq!(setup.form_preview().summary, "Check Tools / profile");
        assert_eq!(setup.values()[BUILD], "unsaved");
        assert_eq!(RESOLUTIONS.get(), 1);
        let file = second.0.join(env);
        fs::write(&file, "[session]\non_exit='detach'").unwrap();
        recheck(&mut setup);
        assert_eq!(setup.values()[ON_EXIT], "detach");
        fs::write(&file, "[session]\non_exit='disconnect'").unwrap();
        recheck(&mut setup);
        assert_eq!(setup.values()[ON_EXIT], "disconnect");
        fs::remove_file(&file).unwrap();
        recheck(&mut setup);
        assert_eq!(setup.form_preview().summary, "Check Tools / profile");
        assert_eq!(RESOLUTIONS.get(), 4);
        setup.document.path = first.0.join("debug.toml");
        assert_eq!(setup.values()[ON_EXIT], "disconnect");
        assert_eq!(RESOLUTIONS.get(), 5);
    }

    #[test]
    fn inherited_profiles_refresh_on_demand_and_cannot_bypass_start_or_save() {
        let fixture = Fixture::new();
        let parent = fixture.0.join("base.toml");
        let valid = "extends='builtin:devices/tha5102.toml'\n[session]\non_exit='resume'";
        fs::write(&parent, valid).unwrap();
        fs::write(fixture.0.join("board.toml"), "extends='base.toml'").unwrap();
        let mut doc = Document::empty(fixture.0.join("debug.toml"));
        doc.raw = toml::from_str("version=3\n[debug]\nchip='tha5102'\ncores=[0]\n[tools]\nprofile='builtin:arm-openocd'\nchip_profile='board.toml'").unwrap();
        let mut setup = Setup::new(doc);
        assert_eq!(setup.values()[ON_EXIT], "resume");
        fs::remove_file(&parent).unwrap();
        assert!(setup.start().is_err());
        assert!(!setup.pending);
        assert!(setup.save_document().is_err());
        assert!(!setup.document.path.exists());
        assert_eq!(setup.form_preview().summary, "Check Tools / profile");
        fs::write(&parent, valid).unwrap();
        recheck(&mut setup);
        assert_eq!(setup.values()[ON_EXIT], "resume");
    }
}
