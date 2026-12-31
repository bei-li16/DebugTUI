use super::*;

fn terminal(a: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
    t.draw(|f| draw(f, a)).unwrap();
    t
}

#[test]
fn theme_preserves_hit_areas_focus_and_execution_context() {
    let (engine, requests) = session::test_channel();
    let mut a = App::new(Project::default(), true);
    // Static theme assertions are independent of transient hover interpolation.
    a.project.ui.animations = crate::config::Motion::Off;
    a.fx.mode = crate::config::Motion::Off;
    a.snapshot.state = state::STOPPED.into();
    for (w, h) in [(45, 12), (80, 24), (120, 36), (180, 50)] {
        let t = terminal(&mut a, w, h);
        assert_eq!(
            a.action_hits
                .iter()
                .filter(|(_, command)| !matches!(*command, "watch-access" | "edit-value"))
                .count(),
            if h == 12 { 7 } else { 13 }
        );
        assert!(a.source_rect.height > 0);
        for (hit, _) in &a.action_hits {
            assert!(hit.right() <= w && hit.bottom() <= h);
        }
        assert!(a.console_input_rect.height > 0);
        let input = a.console_input_rect;
        a.editing = true;
        let focused = terminal(&mut a, w, h);
        assert_ne!(
            t.backend().buffer()[(input.x, input.y)].bg,
            focused.backend().buffer()[(input.x, input.y)].bg
        );
        a.editing = false;
        let hit = a
            .action_hits
            .iter()
            .find(|(_, cmd)| *cmd == "continue")
            .unwrap()
            .0;
        let buffer = t.backend().buffer();
        if w >= 150 && h >= 36 {
            assert_eq!(hit.height, 3);
            for x in hit.x..hit.right() {
                assert_eq!(buffer[(x, hit.y)].symbol(), " ");
                assert_eq!(buffer[(x, hit.bottom() - 1)].symbol(), " ");
            }
        } else {
            assert_eq!(hit.height, 1);
        }
        let mid = hit.y + hit.height / 2;
        assert_eq!(buffer[(hit.x, mid)].symbol(), " ");
        assert_eq!(buffer[(hit.right() - 1, mid)].symbol(), " ");
        a.mouse(
            MouseEvent {
                kind: MouseEventKind::Moved,
                column: hit.x,
                row: hit.y,
                modifiers: KeyModifiers::NONE,
            },
            Some(&engine),
        );
        let hover = terminal(&mut a, w, h);
        assert_eq!(
            hover.backend().buffer()[(hit.x + 1, hit.y + hit.height / 2)].bg,
            theme::BUTTON_HOVER
        );
        for x in hit.x..hit.right() {
            assert_eq!(hover.backend().buffer()[(x, mid)].bg, theme::BUTTON_HOVER);
        }
        assert!(requests.try_recv().is_err()); // Hover feedback never sends a debug command.
        a.pointer = None;
    }
    let t = terminal(&mut a, 160, 45);
    let y = a.source_rect.y + a.snapshot.frame.line as u16 - 1 - a.source_top as u16;
    assert_eq!(
        t.backend().buffer()[(a.source_rect.right() - 2, y)].bg,
        theme::PC
    );
    a.palette = true;
    let t = terminal(&mut a, 160, 45);
    assert_eq!(t.backend().buffer()[(0, 0)].fg, theme::DIM);
    let row = a.palette_hits[0].0;
    assert_eq!(t.backend().buffer()[(row.x, row.y)].bg, theme::SELECTED);
    let right = row.right() - 2;
    assert_eq!(t.backend().buffer()[(right, row.y + 1)].symbol(), " ");
    assert_eq!(t.backend().buffer()[(right, row.y + 1)].bg, theme::PANEL);
}

#[test]
fn command_palette_explains_pane_reset_and_marks_truncated_hints() {
    let mut a = App::new(Project::default(), true);
    a.palette = true;
    for width in [80, 120] {
        let t = terminal(&mut a, width, 36);
        let b = t.backend().buffer();
        let command_row = |name: &str| {
            let (hit, _) = a
                .palette_hits
                .iter()
                .find(|(_, i)| COMMANDS[*i] == name)
                .unwrap();
            (hit.x..hit.right())
                .map(|x| b[(x, hit.y)].symbol())
                .collect::<String>()
        };
        assert!(command_row("layout-reset").contains("Restore default pane sizes"));
        let value = command_row("edit-value");
        assert!(value.ends_with(' '));
        assert_eq!(value.trim_end().ends_with('…'), width == 80);
    }
}

#[test]
fn execution_arrow_breakpoints_and_keyboard_focus_stay_distinct_across_cores() {
    let mut a = App::new(Project::default(), true);
    a.project.ui.animations = crate::config::Motion::Off;
    a.fx.mode = crate::config::Motion::Off;
    a.snapshot.state = state::STOPPED.into();
    let line = a.snapshot.frame.line;
    a.snapshot.breakpoints = [(line, true), (line + 1, false)]
        .into_iter()
        .map(|(line, enabled)| session::Breakpoint {
            file: a.snapshot.frame.file.clone(),
            line,
            enabled,
            ..Default::default()
        })
        .collect();
    for index in 0..2 {
        a.snapshot.cores.push(session::CoreStatus {
            index,
            name: format!("core.{index}"),
            endpoint: format!("localhost:{}", 3333 + index),
            state: state::STOPPED.into(),
        });
        a.snapshot.core = a.snapshot.cores.last().cloned();
        let t = terminal(&mut a, 160, 48);
        let b = t.backend().buffer();
        let x = a.source_rect.x;
        let y = a.source_rect.y + line as u16 - 1 - a.source_top as u16;
        for (dx, dy, symbol, color) in [
            (0, 0, "▶", theme::GREEN),
            (1, 0, "●", theme::RED),
            (1, 1, "○", theme::DIM),
        ] {
            let c = &b[(x + dx, y + dy)];
            assert_eq!((c.symbol(), c.fg), (symbol, color));
        }
        assert_eq!(b[(a.source_text.area.x, y)].bg, theme::PC);
        for (rect, pane) in &a.pane_hits {
            let cell = &b[(rect.x + 1, rect.y + rect.height / 2)];
            assert_eq!(cell.bg == theme::ACCENT, *pane == a.pane);
        }
    }
}

#[test]
fn toolbar_keeps_parent_background_during_hover_and_press_animation() {
    let mut a = App::new(Project::default(), true);
    a.fx.mode = crate::config::Motion::Full;
    let before = terminal(&mut a, 180, 50);
    let hit = a
        .action_hits
        .iter()
        .find(|(_, cmd)| *cmd == "continue")
        .unwrap()
        .0;
    a.pointer = Some(ratatui::layout::Position::new(hit.x, hit.y));
    a.fx.hover = Some((hit, Instant::now() - Duration::from_millis(80)));
    a.fx.pressed = Some(hit);
    a.fx.trigger("hover", 250);
    a.fx.trigger("press", 180);
    let animated = terminal(&mut a, 180, 50);
    for y in hit.y..hit.bottom() {
        for x in hit.x..hit.right() {
            if y == hit.y || y == hit.bottom() - 1 {
                assert_eq!(
                    animated.backend().buffer()[(x, y)].bg,
                    before.backend().buffer()[(x, y)].bg
                );
            }
        }
    }
    assert_ne!(
        animated.backend().buffer()[(hit.x + 1, hit.y + 1)].bg,
        before.backend().buffer()[(hit.x + 1, hit.y + 1)].bg
    );
}

#[test]
fn search_and_watch_inputs_hover_without_focusing_editing_or_debug_requests() {
    let (engine, requests) = session::test_channel();
    for (width, height) in [(80, 24), (120, 36), (180, 50)] {
        let mut a = App::new(Project::default(), true);
        a.project.ui.animations = crate::config::Motion::Off;
        a.fx.mode = crate::config::Motion::Off;
        // Narrow/short terminals show only the selected panel group.
        a.pane = pane::WATCH;
        a.watch_input = "keep_watch_draft".into();
        a.symbol_search.query = "keep_symbol_query".into();
        let initial = terminal(&mut a, width, height);
        for (name, rect) in [
            ("symbols", a.symbol_search.bar),
            ("watch", a.watch_input_rect),
        ] {
            assert!(
                rect.width > 2 && rect.height > 0,
                "{name} at {width}x{height}: {rect:?}"
            );
            let point = (rect.x + 1, rect.y + rect.height / 2);
            let before = a.pointer;
            a.mouse(
                MouseEvent {
                    kind: MouseEventKind::Moved,
                    column: point.0,
                    row: point.1,
                    modifiers: KeyModifiers::NONE,
                },
                Some(&engine),
            );
            assert!(
                !a.hover_unchanged(before),
                "{name} must request an immediate redraw on entry"
            );
            let hovered = terminal(&mut a, width, height);
            assert_eq!(hovered.backend().buffer()[point].bg, theme::HOVER);
            assert_ne!(initial.backend().buffer()[point].bg, theme::HOVER);
            assert_eq!(
                hovered.backend().buffer()[(rect.x, rect.y + rect.height / 2)].fg,
                theme::ACCENT
            );
            assert!(!a.editing && !a.watch_editing && !a.symbol_search.open);
            assert_eq!(a.watch_input, "keep_watch_draft");
            assert_eq!(a.symbol_search.query, "keep_symbol_query");
            if width == 180
                && let Ok(root) = std::env::var("DEBUGTUI_RENDER_DIR")
            {
                fs::create_dir_all(&root).unwrap();
                capture(
                    Path::new(&root),
                    &format!("input-hover-{name}"),
                    &mut a,
                    width,
                    height,
                );
            }
            let before = a.pointer;
            a.mouse(
                MouseEvent {
                    kind: MouseEventKind::Moved,
                    column: 0,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                },
                Some(&engine),
            );
            assert!(!a.hover_unchanged(before));
            let left = terminal(&mut a, width, height);
            assert_eq!(
                left.backend().buffer()[point].bg,
                initial.backend().buffer()[point].bg
            );
        }
        a.watch_editing = true;
        a.pointer = None;
        let focused = terminal(&mut a, width, height);
        let input = a.watch_input_rect;
        let point = (input.x + 1, input.y + input.height / 2);
        a.pointer = Some((a.watch_input_rect.x + 1, a.watch_input_rect.y).into());
        let focused_hover = terminal(&mut a, width, height);
        // Focus decoration remains the same when the pointer enters the editor.
        assert_eq!(
            focused.backend().buffer()[point].bg,
            focused_hover.backend().buffer()[point].bg
        );
        assert_ne!(focused_hover.backend().buffer()[point].bg, theme::HOVER);
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn wide_workspace_aligns_project_core_search_and_shared_execution_toolbar() {
    let mut a = App::new(Project::default(), true);
    a.snapshot.cores = (0..2)
        .map(|index| session::CoreStatus {
            index,
            name: format!("core.{index}"),
            endpoint: format!("localhost:{}", 3333 + index),
            state: state::STOPPED.into(),
        })
        .collect();
    a.snapshot.core = Some(a.snapshot.cores[0].clone());
    a.project.cores = vec![crate::config::Core::default(); 2];
    for width in [150, 180, 240] {
        let _ = terminal(&mut a, width, 50);
        let project = a
            .action_hits
            .iter()
            .find(|(_, cmd)| *cmd == "setup")
            .unwrap()
            .0;
        assert_eq!(project.y, a.symbol_search.bar.y);
        assert!(a.core_hits.iter().all(|(hit, _)| hit.y == project.y));
        assert!(
            a.core_hits
                .iter()
                .all(|(hit, _)| hit.x >= project.right() && hit.right() <= a.symbol_search.bar.x)
        );
        assert!(
            a.action_hits
                .iter()
                .filter(|(_, command)| !matches!(*command, "watch-access" | "edit-value"))
                .all(|(hit, _)| hit.bottom() <= a.source_rect.y)
        );
        let source_tab = a
            .pane_hits
            .iter()
            .find(|(_, pane)| *pane == pane::SOURCE)
            .unwrap()
            .0;
        let register_tab = a
            .pane_hits
            .iter()
            .find(|(_, pane)| *pane == pane::REGS)
            .unwrap()
            .0;
        assert_eq!(source_tab.y, register_tab.y);
        assert!(a.source_rect.height >= 20);
    }
    if let Ok(root) = std::env::var("DEBUGTUI_RENDER_DIR") {
        capture(Path::new(&root), "multicore", &mut a, 180, 50);
    }
}

// Optional color-preserving output for visual QA. Not included in runtime packages.
pub(super) fn capture(root: &Path, name: &str, a: &mut App, width: u16, height: u16) {
    let t = terminal(a, width, height);
    capture_buffer(root, name, t.backend().buffer());
}
pub(crate) fn capture_buffer(root: &Path, name: &str, buffer: &ratatui::buffer::Buffer) {
    let width = buffer.area.width;
    let height = buffer.area.height;
    let cells: Vec<_> = buffer.content.iter().map(|c| {
        let color = |color| match color { Color::Rgb(r,g,b) => format!("#{r:02x}{g:02x}{b:02x}"), _ => "inherit".into() };
        json!({"s":c.symbol(), "fg":color(c.fg), "bg":color(c.bg), "bold":c.modifier.contains(Modifier::BOLD)})
    }).collect();
    fs::write(
        root.join(format!("{name}.json")),
        serde_json::to_vec(&json!({"width":width,"height":height,"cells":cells})).unwrap(),
    )
    .unwrap();
}

#[test]
fn export_color_previews_when_requested() {
    let Ok(root) = std::env::var("DEBUGTUI_RENDER_DIR") else {
        return;
    };
    let root = Path::new(&root);
    fs::create_dir_all(root).unwrap();
    let mut a = App::new(Project::default(), true);
    a.load_source("Core/Src/main.c");
    a.load_source("BSP/Src/led.c");
    a.activate_source(0);
    a.snapshot.registers = (0..13)
        .map(|i| Variable {
            name: format!("r{i}"),
            value: format!("0x{:08x}", i * 256),
            changed: i == 2,
            ..Default::default()
        })
        .chain(a.snapshot.registers.clone())
        .collect();
    a.log("[gdb] Breakpoint 1, update_value at sample.c:18".into());
    a.log("[result 4] Target stopped. Registers and variables updated.".into());
    a.notice = "Breakpoint hit · sample.c:18".into();
    a.snapshot.breakpoints = [(18, true), (19, false)]
        .into_iter()
        .map(|(line, enabled)| session::Breakpoint {
            file: a.snapshot.frame.file.clone(),
            line,
            enabled,
            ..Default::default()
        })
        .collect();
    capture(root, "workspace", &mut a, 160, 42);
    capture(root, "narrow", &mut a, 80, 24);
    capture(root, "compact", &mut a, 45, 12);
    a.editing = true;
    a.input = "p/x counter".into();
    capture(root, "console", &mut a, 160, 42);
    a.editing = false;
    a.palette = true;
    capture(root, "commands", &mut a, 120, 36);
    a.palette = false;
    a.help = true;
    capture(root, "shortcuts", &mut a, 120, 36);
    a.help = false;
    a.open_source_list();
    capture(root, "files", &mut a, 120, 36);
    a.sources.list_open = false;
    a.select_pane(pane::ASM);
    capture(root, "assembly", &mut a, 160, 42);
    a.open_setup();
    capture(root, "setup", &mut a, 140, 40);
    capture(root, "setup-narrow", &mut a, 80, 24);
    capture(root, "setup-compact", &mut a, 45, 12);
    a.setup = None;
    a.project.ui.animations = crate::config::Motion::Full;
    a.fx.mode = crate::config::Motion::Full;
    a.select_pane(pane::SOURCE);
    a.activate_source(0);
    a.source_top = 8;
    a.fx.request(&Request::new(400, method::STEP, serde_json::Value::Null));
    let mut running = a.snapshot.clone();
    running.state = state::RUNNING.into();
    a.update(Event::Snapshot {
        snapshot: Box::new(running),
    });
    capture(root, "running", &mut a, 160, 42);
    let mut stopped = a.snapshot.clone();
    stopped.state = state::STOPPED.into();
    stopped.generation += 1;
    stopped.frame.line = 19;
    stopped.stop_reason = "breakpoint-hit".into();
    stopped.watches[0].value = "12346".into();
    stopped.watches[0].changed = true;
    a.update(Event::Snapshot {
        snapshot: Box::new(stopped),
    });
    capture(root, "effects-initial", &mut a, 160, 42);
    for ms in [0, 80, 160, 240, 320, 400, 550, 750, 1000] {
        a.fx.age_for_preview(ms);
        capture(root, &format!("effects-{ms:04}"), &mut a, 160, 42);
    }
    a.formats.appearance = true;
    capture(root, "appearance", &mut a, 100, 25);
    a.formats.appearance = false;
    let item = a
        .formats
        .hits
        .iter()
        .find(|i| i.pane == pane::WATCH)
        .unwrap()
        .clone();
    a.open_format(Some(item));
    a.formats.index = 0;
    capture(root, "format-menu", &mut a, 110, 28);
}
