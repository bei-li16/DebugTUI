use super::*;
use MouseButton::{Left, Right};
use MouseEventKind::{Down, Drag, Moved, Up};

fn app() -> App {
    let mut a = App::new(Project::default(), true);
    a.fx.mode = crate::config::Motion::Off;
    a.project.ui.animations = crate::config::Motion::Off;
    a.select_pane(pane::REGS);
    a.snapshot.state = state::STOPPED.into();
    a.log("[gdb] Breakpoint 1 at main.c:18".into());
    a.log("[result] Target stopped. Registers and variables updated.".into());
    a.notice = "Breakpoint hit · main.c:18".into();
    a
}

fn render(a: &mut App, w: u16, h: u16, name: &str) {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| draw(f, a)).unwrap();
    if !name.is_empty()
        && let Ok(root) = std::env::var("DEBUGTUI_RENDER_DIR")
    {
        fs::create_dir_all(&root).unwrap();
        visual_tests::capture_buffer(Path::new(&root), name, t.backend().buffer());
    }
    for (i, d) in a.splits.visible.iter().enumerate() {
        for other in &a.splits.visible[..i] {
            assert!(!d.rect.intersects(other.rect));
        }
        for r in a
            .scrollbars
            .iter()
            .chain(a.view_rects.iter())
            .chain(a.action_hits.iter().map(|h| &h.0))
            .chain(a.pane_hits.iter().map(|h| &h.0))
            .chain([
                &a.console_view.latest,
                &a.console_input_rect,
                &a.watch_input_rect,
            ])
        {
            assert!(
                !d.rect.intersects(*r),
                "{:?} {:?} overlaps {r:?} at {w}x{h}",
                d.id,
                d.rect
            );
        }
    }
}

fn divider(a: &App, id: Split) -> Rect {
    a.splits
        .visible
        .iter()
        .find(|d| d.id == id)
        .unwrap_or_else(|| panic!("no {id:?} in {:?}", a.splits.area))
        .rect
}

fn mouse(a: &mut App, kind: MouseEventKind, x: u16, y: u16) {
    a.mouse(
        MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        None,
    );
}

fn drag(a: &mut App, id: Split, to: u16) {
    let r = divider(a, id);
    let pane = a.pane;
    mouse(a, Down(Left), r.x, r.y);
    assert!(a.splits.held.is_some());
    let (x, y) = if id.vertical() { (to, r.y) } else { (r.x, to) };
    mouse(a, Drag(Left), x, y);
    mouse(a, Up(Left), x, y);
    assert!(a.splits.held.is_none());
    assert_eq!(pane, a.pane);
}

#[test]
fn resize_round_trip_preserves_ratios_and_cancels_hidden_targets() {
    let mut a = app();
    render(&mut a, 144, 48, "split-before");
    let default = divider(&a, Columns);
    let local = divider(&a, Variables).y;
    let console = divider(&a, Console).y;
    drag(&mut a, Columns, 74);
    render(&mut a, 144, 48, "");
    assert_eq!(divider(&a, Columns).x, 74);
    drag(&mut a, Variables, local - 3);
    render(&mut a, 144, 48, "");
    assert_eq!(divider(&a, Variables).y, local - 3);
    drag(&mut a, Console, console - 4);
    render(&mut a, 144, 48, "split-after");
    assert_eq!(divider(&a, Console).y, console - 4);
    let changed = divider(&a, Variables);
    let r = divider(&a, Columns);
    mouse(&mut a, Down(Left), r.x, r.y);
    render(&mut a, 45, 12, "split-tiny");
    assert!(a.splits.held.is_none() && a.splits.visible.is_empty());
    mouse(&mut a, Up(Left), 0, 0);
    render(&mut a, 180, 50, "");
    assert_eq!(divider(&a, Columns).x, 93);
    a.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE), None);
    render(&mut a, 144, 48, "split-zoom");
    assert!(a.splits.visible.iter().all(|d| d.id == Console));
    a.command(None, ":zoom");
    render(&mut a, 144, 48, "split-restored");
    assert_eq!(divider(&a, Variables), changed);
    assert_eq!(divider(&a, Columns), r);
    mouse(&mut a, Down(Right), r.x, r.y);
    render(&mut a, 144, 48, "");
    assert_eq!(divider(&a, Columns).x, default.x);
    assert_eq!(divider(&a, Console).y, console - 4);
    assert_eq!(divider(&a, Variables).y, changed.y);
    a.command(None, ":layout-reset");
    render(&mut a, 144, 48, "");
    assert_eq!(divider(&a, Variables).y, local);
    assert_eq!(divider(&a, Console).y, console);
    assert_eq!(divider(&a, Columns), default);
}

#[test]
fn stacked_and_three_column_drags_are_independent_and_keep_all_views() {
    let mut a = app();
    render(&mut a, 176, 24, "split-wide-before");
    let outer = divider(&a, Second);
    drag(&mut a, First, 62);
    render(&mut a, 176, 24, "");
    assert_eq!(divider(&a, Second), outer);
    drag(&mut a, Second, 119);
    render(&mut a, 176, 24, "split-wide-after");
    assert_eq!(divider(&a, First).x, 62);
    assert_eq!(divider(&a, Second).x, 119);
    render(&mut a, 80, 44, "split-stack-before");
    drag(&mut a, Stack, 18);
    render(&mut a, 80, 44, "split-stack-after");
    assert_eq!(divider(&a, Stack).y, 18);
    assert!(a.source_rect.bottom() <= 18 && a.side_rect.y > 18);
    a.select_pane(pane::WATCH);
    render(&mut a, 80, 44, "split-stack-watch");
    assert_eq!(divider(&a, Stack).y, 18);
    assert!(
        a.pane_hits
            .iter()
            .any(|(r, id)| *id == pane::WATCH && r.y == 19)
    );
    render(&mut a, 176, 24, "");
    assert_eq!(divider(&a, First).x, 62);
    assert_eq!(divider(&a, Second).x, 119);
}

#[test]
fn release_outside_clamps_and_mouse_capture_never_leaks_to_other_controls() {
    let mut a = app();
    render(&mut a, 144, 48, "");
    let r = divider(&a, Columns);
    mouse(&mut a, Moved, r.x, r.y);
    assert!(!a.hover_unchanged(None));
    render(&mut a, 144, 48, "split-hover");
    mouse(&mut a, Down(Left), r.x, r.y);
    mouse(&mut a, Drag(Left), 4, 4);
    render(&mut a, 144, 48, "split-limit");
    assert_eq!(divider(&a, Columns).x, 45);
    mouse(&mut a, Up(Left), r.x, r.y);
    render(&mut a, 144, 48, "");
    assert_eq!(divider(&a, Columns), r);
    assert!(a.splits.positions.iter().all(Option::is_none));
    mouse(&mut a, Down(Left), r.x, r.y);
    mouse(&mut a, Up(Left), u16::MAX, u16::MAX);
    render(&mut a, 144, 48, "split-limit-right");
    assert_eq!(divider(&a, Columns).x, 112);
    mouse(&mut a, Moved, 55, 16);
    assert!(a.splits.held.is_none());
    let latest = a.console_view.latest;
    a.console_view.follow = false;
    mouse(&mut a, Down(Left), latest.x, latest.y);
    assert!(a.console_view.follow && a.splits.held.is_none());
    let r = divider(&a, Columns);
    a.help = true;
    mouse(&mut a, Down(Left), r.x, r.y);
    assert!(a.splits.held.is_none());
}

#[test]
fn source_popup_above_the_divider_consumes_clicks_and_reset_respects_neighbours() {
    let mut a = app();
    render(&mut a, 144, 48, "");
    let x = divider(&a, Columns).x;
    let y = a.source_rect.y + 1;
    mouse(&mut a, Down(Right), x - 4, y);
    render(&mut a, 144, 48, "");
    mouse(&mut a, Down(Left), x, y + 2);
    assert!(a.splits.held.is_none());
    mouse(&mut a, Down(Left), x, y + 2);
    assert!(a.splits.held.is_some());
    mouse(&mut a, Up(Left), x, y + 2);
    render(&mut a, 176, 24, "");
    drag(&mut a, First, 60);
    render(&mut a, 176, 24, "");
    drag(&mut a, Second, 99);
    render(&mut a, 176, 24, "");
    let first = divider(&a, First);
    mouse(&mut a, Down(Right), first.x, first.y);
    render(&mut a, 176, 24, "");
    assert_eq!(divider(&a, First).x, 68);
    assert_eq!(divider(&a, Second).x, 99);
}

#[test]
fn extreme_drags_do_not_cover_controls_or_starve_the_data_rows() {
    let mut a = app();
    for (w, h) in [
        (80, 44),
        (100, 30),
        (115, 36),
        (144, 48),
        (160, 24),
        (180, 50),
    ] {
        for to in [0, u16::MAX] {
            a.command(None, ":layout-reset");
            render(&mut a, w, h, "");
            for id in a.splits.visible.iter().map(|d| d.id).collect::<Vec<_>>() {
                drag(&mut a, id, to);
                render(&mut a, w, h, "");
                assert!(
                    a.source_rect.height > 0 && a.side_rect.height > 0,
                    "{w}x{h} {id:?} {to}"
                );
                if w >= 100 {
                    assert!(a.view_rects[pane::WATCH].height > 0, "{w}x{h} {id:?} {to}");
                }
                assert!(a.console_input_rect.height > 0);
            }
        }
    }
}
