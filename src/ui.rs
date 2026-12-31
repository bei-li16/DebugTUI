#[cfg(test)]
use crate::session;
use crate::{
    config::Project,
    coordinator,
    launch::{Document, Launch, Setup},
    session::{EngineHandle, Event, Frame, Request, Snapshot, Variable, method, state},
    theme::{self, SplitCached},
};
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, Event as Input, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers, MouseEvent, MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Frame as UiFrame, Terminal,
    backend::TestBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    fs,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const PANES: [&str; 11] = [
    "Source",
    "Watch",
    "Stack",
    "System Regs",
    "Memory",
    "Asm",
    "Breaks",
    "Files",
    "Log",
    "Locals",
    "Peripherals",
];
/// Panel indices into `PANES` and every per-panel array.
mod pane {
    pub(super) const SOURCE: usize = 0;
    pub(super) const WATCH: usize = 1;
    pub(super) const STACK: usize = 2;
    pub(super) const REGS: usize = 3;
    pub(super) const MEMORY: usize = 4;
    pub(super) const ASM: usize = 5;
    pub(super) const BREAKS: usize = 6;
    pub(super) const FILES: usize = 7;
    pub(super) const LOG: usize = 8;
    pub(super) const LOCALS: usize = 9;
    pub(super) const PERIPHERALS: usize = 10;
}
mod breakpoints;
mod completion;
mod console;
#[cfg(windows)]
mod console_input;
mod cores;
mod effects;
mod formats;
mod guest;
mod highlight;
#[cfg(test)]
mod layout_audit_tests;
#[cfg(test)]
mod live_watch_tests;
mod memory;
mod memory_access;
mod monitor;
mod peripherals;
mod registers;
mod screen;
mod splitters;
mod terminal_input;

const FRAME_INTERVAL: Duration = Duration::from_millis(25);

fn logged_channel(channel: &str) -> bool {
    !matches!(
        channel,
        "mi>"
            | "mi<"
            | "guest-mi>"
            | "guest-mi<"
            | "guest-rsp>"
            | "guest-memory>"
            | "symbol-mi>"
            | "symbol-mi<"
            | "global-mi>"
            | "global-mi<"
    )
}
mod render;
mod search;
mod source_tabs;
mod source_text;
#[cfg(test)]
pub(crate) mod visual_tests;
mod watch;
mod writes;
pub use render::draw;
use source_tabs::SourceTabs;
use theme::section;

const MAIN_PANES: [usize; 4] = [pane::SOURCE, pane::ASM, pane::FILES, pane::LOG];
const SIDE_PANES: [usize; 5] = [
    pane::REGS,
    pane::PERIPHERALS,
    pane::STACK,
    pane::MEMORY,
    pane::BREAKS,
];
const VARIABLE_PANES: [usize; 2] = [pane::WATCH, pane::LOCALS];
/// Tab order; Alt+1..9, Alt+0 and Alt+- jump to these views directly.
const PANE_ORDER: [usize; 11] = [
    pane::SOURCE,
    pane::ASM,
    pane::FILES,
    pane::LOG,
    pane::REGS,
    pane::PERIPHERALS,
    pane::STACK,
    pane::MEMORY,
    pane::BREAKS,
    pane::WATCH,
    pane::LOCALS,
];
fn pane_shortcut(key: &KeyEvent) -> Option<usize> {
    if key.modifiers != KeyModifiers::ALT {
        return None;
    }
    let KeyCode::Char(ch) = key.code else {
        return None;
    };
    let index = match ch {
        '1'..='9' => ch as usize - '1' as usize,
        '0' => 9,
        '-' => 10,
        _ => return None,
    };
    Some(PANE_ORDER[index])
}
const COMMANDS: [&str; 59] = [
    "edit-value",
    "cores",
    "core NAME_OR_INDEX",
    "scope all|core",
    "scope-toggle",
    "appearance",
    "animations MODE",
    "format",
    "zoom",
    "layout-reset",
    "setup",
    "connect",
    "reconnect",
    "run",
    "continue",
    "pause",
    "step",
    "next",
    "stepi",
    "finish",
    "restart",
    "download",
    "disconnect",
    "watch EXPRESSION",
    "unwatch EXPRESSION",
    "break LOCATION",
    "data-break [read|write|access] EXPRESSION",
    "break-new",
    "break-data",
    "break-edit",
    "break-toggle",
    "enable NUMBER|all",
    "disable NUMBER|all",
    "delete NUMBER",
    "memory ADDRESS [COUNT]",
    "memory-access",
    "memory-refresh",
    "disasm [ADDRESS]",
    "files",
    "symbols",
    "open PATH",
    "frame NUMBER",
    "find TEXT",
    "elf PATH",
    "images",
    "guest IMAGE",
    "guest-return IMAGE",
    "guest-return-cancel",
    "refresh",
    "register-probe",
    "register-cancel",
    "register-status",
    "register-bank-read",
    "mpu",
    "cache",
    "peripheral-refresh",
    "build",
    "help",
    "quit",
];
const DEMO_SOURCE: &str = "/* DebugTUI demo: no target connected */\n#include <stdint.h>\n\n\nvolatile uint32_t counter;\nvolatile uint8_t flag = 1;\n\nvoid process_items(void)\n{\n    for (unsigned i = 0; i < 100; ++i) {\n        update_value(\"sample\\n\");\n        counter++;\n    }\n}\n\nvoid update_value(const char *format)\n{\n    uint8_t ret = 0;\n    flag = 0;\n    /* Place a data breakpoint on flag. */\n}\n";
/// The Shortcuts help page: titled groups of (keys, action) rows. A row
/// without keys is a note for the whole group.
const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Debugging",
        &[
            ("F5", "Continue"),
            (
                "F6 / Ctrl+C",
                "Pause; with Source text selected, Ctrl+C copies instead",
            ),
            ("F10 / F11", "Step Over / Step In (GDB next / step)"),
            ("Shift+F11", "Step Out (GDB finish)"),
            ("F9", "Add or remove a breakpoint on the Source line"),
            ("F2", "Setup: choose a project and debugging environment"),
            (
                "Ctrl+Q / Exit",
                "End debugging and close the TUI, following session.on_exit",
            ),
            ("Esc", "Cancel / close a dialog"),
            (
                "",
                "Toolbar: Run, Continue, Pause, Reset, Reconnect, Step In, Step Over, Step Out, Exit, Help. Unavailable actions are dimmed.",
            ),
            (
                "",
                "Run, reset and download behavior comes from the environment. Running views show the last stopped snapshot.",
            ),
        ],
    ),
    (
        "Multi-core",
        &[
            ("Ctrl+T / Cores", "Select the core; view colors follow it"),
            (
                "",
                "Run All starts each core once, then resumes it. Scope: All / Core controls Continue (F5) and Pause (F6).",
            ),
            (
                "",
                "All scope: a breakpoint halts running peers and selects the triggering core. Step / Next / Finish operate on the selected core; peers stay stopped.",
            ),
            (
                "",
                "Reset Chip always pauses and resets the whole group, even in Core scope.",
            ),
            (
                "",
                "Software group commands are ordered; they are not hardware lockstep / CTI synchronization.",
            ),
        ],
    ),
    (
        "Views",
        &[
            (
                "Tab / Shift+Tab",
                "Next / previous view, moving keyboard focus",
            ),
            (
                "Alt+1..9 Alt+0 Alt+-",
                "Source, Asm, Files, Log, Regs, Peripherals, Stack, Memory, Breaks, Watch, Locals",
            ),
            (
                "z / :zoom",
                "The focused panel group fills the workspace; z again restores it",
            ),
            (
                "Click a tab",
                "Change only that group; Source stays visible",
            ),
            ("Arrows / PgUp / PgDn", "Scroll or select; also Home / End"),
            ("Wheel / scrollbar", "Browse a view; drag the scrollbar"),
            (
                "Drag a divider",
                "Resize panes. Right-click to reset one, :layout-reset for all",
            ),
            ("Enter / click", "Open a file / select a stack frame"),
            (
                "",
                "Left: Source / Asm / Files / Log. Right top: System Regs / Peripherals / Stack / Memory / Breaks. Right bottom: Watch / Locals.",
            ),
            (
                "",
                "Narrow terminals show the focused group; Tab reaches all views.",
            ),
        ],
    ),
    (
        "Source",
        &[
            ("Ctrl+PgUp / Ctrl+PgDn", "Previous / next open file"),
            ("Ctrl+W / ×", "Close the file"),
            ("Ctrl+O / [Files N]", "List the open files"),
            ("< / > / tab wheel", "Browse tabs hidden by the width"),
            (
                "Drag / double-click",
                "Select text / a word; Shift+arrows extend the selection",
            ),
            (
                "Ctrl+C / Copy",
                "Copy the selected source: tabs kept, no line numbers or breakpoints",
            ),
            (
                "Ctrl+Enter",
                "Add to Watch: the selected expression, on the current core",
            ),
            ("Right-click", "Copy / Add to Watch menu"),
            ("Esc", "Clear the selection"),
            (
                "Home / End",
                "Start / end of the line; with Ctrl, of the file",
            ),
            ("", "Source files stay open in tabs and are read-only."),
        ],
    ),
    (
        "Find",
        &[
            (
                "Ctrl+F / Find",
                "Filter Files by name (case-insensitive fuzzy search)",
            ),
            (
                "Ctrl+K / Symbols",
                "Search ELF functions, global / static variables and types",
            ),
            (
                "Enter / click",
                "Open the result in Source, using the project's source mappings",
            ),
        ],
    ),
    (
        "Breakpoints",
        &[
            ("Insert / + Code", "Add a code breakpoint"),
            ("d / + Data", "Add a read, write or read/write watchpoint"),
            (
                "e / Edit / right-click",
                "Enabled state, condition and ignore count; hardware and temporary code breakpoints",
            ),
            (
                "c / Cores",
                "Cores of a code breakpoint; new source breakpoints use this core only",
            ),
            ("Space / Enter / [x]", "Disable or enable without deleting"),
            ("Delete", "Remove the breakpoint"),
            (
                "",
                "Edits and deletion of a linked breakpoint include all its cores; Enable all also includes linked peers.",
            ),
            (
                "",
                "Disabled records, core membership and data breakpoints are saved. Hit totals come from GDB.",
            ),
            (
                "",
                "Write watchpoints stop on value changes; Read and Read/write require hardware support.",
            ),
        ],
    ),
    (
        "Watch and Locals",
        &[
            (
                "Enter / + Add",
                "Add the global variable or C expression typed below the list (click watch> to type)",
            ),
            ("Enter / arrow", "Expand structures, pointers and arrays"),
            ("Left / Right", "Collapse / expand"),
            ("Enter on Load more", "Show more array elements"),
            (
                "f / right-click",
                "Format: binary, octal, decimal or hexadecimal, per value",
            ),
            (
                "r (after f)",
                "Memory access / Live refresh, also for Peripherals",
            ),
            (
                "Delete / x",
                "Remove the selected item; while typing, Delete edits the input",
            ),
            (
                "",
                "Data defaults to decimal; registers and SVD fields to hexadecimal.",
            ),
            (
                "",
                "Live refresh: choose a channel and a 50..60000 ms interval; Read once works without polling. Only visible values are polled; LIVE marks fresh samples.",
            ),
            (
                "",
                "GDB access requires a stopped core; only explicitly capable bus channels read while running. Watch addresses resolve while stopped.",
            ),
            (
                "",
                "Variable and member completion uses the current ELF / GDB when stopped.",
            ),
        ],
    ),
    (
        "Memory and Peripherals",
        &[
            (
                "Memory access",
                "Choose address, byte count and channel; Read refreshes the range",
            ),
            (
                ":memory ADDR [COUNT]",
                "Read with the selected channel; GDB accepts $sp while stopped",
            ),
            (
                "Click / Enter",
                "Expand peripheral groups and fields; Left / Right collapse / expand",
            ),
            ("r / Refresh", "Read the selected peripheral register"),
            (
                "",
                "Bus channels need a literal address and never halt the target to read.",
            ),
            (
                "",
                "Configure the SVD file in F2 Setup. Only visible registers in expanded groups refresh after stops. Write-only registers are skipped; read side effects require manual refresh.",
            ),
        ],
    ),
    (
        "Console and commands",
        &[
            (
                "/",
                "GDB command input (or click it), e.g. p/x variable or info registers",
            ),
            (":", "A :command, e.g. :memory $sp 256"),
            (
                "Ctrl+P / Help",
                "Command list: type to filter; click or Enter runs; commands with arguments open the command line",
            ),
            (
                "? / Esc",
                "Open / close these shortcuts; Tab switches to Commands",
            ),
            (
                "Up / Down",
                "Choose a completion; with none, recall history",
            ),
            ("Tab / click", "Fill the completion; Enter submits"),
            ("Shift+PgUp", "Scroll back through the Console"),
            ("Esc", "Leave the input"),
            (
                ":appearance",
                "Off / Subtle / Full animation and Unicode / ASCII effects",
            ),
            ("", "Asm loads at $pc on entry and updates after each stop."),
            (
                "",
                "Examples: :watch counter, :unwatch counter, :data-break read counter, :data-break access *(uint32_t *)0x20000000, :break main, :delete 2, :disable all, :frame 1, :disasm $pc, :open source.c, :elf app.elf",
            ),
        ],
    ),
    (
        "Project",
        &[
            ("F2 / Setup", "Return to configuration without quitting"),
            (
                "Enter / Ctrl+R / F5",
                "In Setup: close the previous session and start the new one",
            ),
            ("Esc / Workspace", "In Setup: return without restarting"),
            (
                "Build / Download",
                "Run the project's commands in Source root; output goes to Console",
            ),
            (
                "",
                "Connected sessions are released for Build / Download, then restored after success.",
            ),
        ],
    ),
];
pub struct App {
    project: Project,
    document: Document,
    setup: Option<Setup>,
    launch: Option<Launch>,
    snapshot: Snapshot,
    peripherals: peripherals::Peripherals,
    register_view: registers::RegisterView,
    register_updates: registers::RegisterUpdates,
    pane: usize,
    main_pane: usize,
    side_pane: usize,
    variable_pane: usize,
    selections: [usize; 11],
    selection: usize,
    source: Vec<String>,
    source_comments: Vec<bool>,
    source_file: String,
    source_line: usize,
    source_top: usize,
    sources: SourceTabs,
    source_text: source_text::SourceText,
    file_search: search::FileSearch,
    symbol_search: search::SymbolSearch,
    logs: VecDeque<String>,
    console: VecDeque<String>,
    console_view: console::ConsoleView,
    input: String,
    editing: bool,
    watch_input: String,
    watch_editing: bool,
    watch_input_rect: Rect,
    pending_watch: Option<(u64, String)>,
    watch: watch::WatchView,
    completion: completion::Completion,
    history: Vec<String>,
    history_index: usize,
    palette: bool,
    palette_index: usize,
    /// Typed filter for the command list; empty lists every command.
    palette_query: String,
    help: bool,
    confirm: Option<Request>,
    next_id: u64,
    notice: String,
    demo: bool,
    quitting: bool,
    terminal_too_small: bool,
    source_rect: Rect,
    side_rect: Rect,
    console_input_rect: Rect,
    view_rects: [Rect; 11],
    view_heights: [u16; 11],
    view_tops: [usize; 11],
    log_follow: bool,
    pane_hits: Vec<(Rect, usize)>,
    action_hits: Vec<(Rect, &'static str)>,
    palette_hits: Vec<(Rect, usize)>,
    help_tab_hits: Vec<(Rect, bool)>,
    scrollbars: [Rect; 11],
    scroll_drag: Option<(usize, u16)>,
    splits: splitters::Splitters,
    view_stamps: [Option<String>; 11],
    view_errors: [Option<String>; 11],
    pending_view: Option<(u64, usize)>,
    pending_commands: HashSet<u64>,
    pending_elf: Option<u64>,
    pending_task: Option<u64>,
    help_scroll: u16,
    /// The focused panel group fills the workspace body (`z`, `:zoom`).
    zoom: bool,
    pointer: Option<ratatui::layout::Position>,
    /// Areas whose drawing depended on the pointer in the last frame. A mouse
    /// move that changes none of them cannot change what is on screen.
    hover_probes: RefCell<Vec<Rect>>,
    /// Canonical source keys by file string; see `source_key`.
    source_keys: RefCell<std::collections::HashMap<String, String>>,
    fx: effects::Effects,
    formats: formats::Formats,
    core_info: Option<(String, usize, usize)>,
    core_hits: Vec<(Rect, usize)>,
    monitor: monitor::Monitor,
    memory_panel: memory::MemoryView,
    write_editor: writes::Editor,
    breaks: breakpoints::Breaks,
    guest_view: guest::GuestView,
}
impl App {
    pub fn new(project: Project, demo: bool) -> Self {
        let mut a = Self {
            document: Document::empty(project.path.clone().unwrap_or_else(|| {
                std::env::current_dir()
                    .unwrap_or_default()
                    .join("debug.toml")
            })),
            setup: None,
            launch: None,
            peripherals: peripherals::Peripherals::load_in_background(&project.program.svd),
            register_view: registers::RegisterView::load(&project),
            register_updates: Default::default(),
            project,
            snapshot: Snapshot::default(),
            pane: pane::SOURCE,
            main_pane: pane::SOURCE,
            side_pane: pane::REGS,
            variable_pane: pane::WATCH,
            selections: [0; 11],
            selection: 0,
            source: vec![],
            source_comments: vec![],
            source_file: String::new(),
            source_line: 0,
            source_top: 0,
            sources: SourceTabs::default(),
            source_text: source_text::SourceText::default(),
            file_search: search::FileSearch::default(),
            symbol_search: search::SymbolSearch::default(),
            guest_view: guest::GuestView::default(),
            logs: VecDeque::new(),
            console: VecDeque::new(),
            input: String::new(),
            editing: false,
            watch_input: String::new(),
            watch_editing: false,
            watch_input_rect: Rect::default(),
            pending_watch: None,
            watch: watch::WatchView::default(),
            completion: completion::Completion::default(),
            history: vec![],
            history_index: 0,
            palette: false,
            palette_index: 0,
            palette_query: String::new(),
            help: false,
            confirm: None,
            next_id: 1,
            notice: "F2 / :setup selects a project and debug environment; ? for help".into(),
            demo,
            quitting: false,
            terminal_too_small: false,
            source_rect: Rect::default(),
            side_rect: Rect::default(),
            console_input_rect: Rect::default(),
            console_view: console::ConsoleView::default(),
            view_rects: [Rect::default(); 11],
            view_heights: [0; 11],
            view_tops: [0; 11],
            log_follow: true,
            pane_hits: vec![],
            action_hits: vec![],
            palette_hits: vec![],
            help_tab_hits: vec![],
            scrollbars: [Rect::default(); 11],
            scroll_drag: None,
            splits: Default::default(),
            view_stamps: Default::default(),
            view_errors: Default::default(),
            pending_view: None,
            pending_commands: HashSet::new(),
            pending_elf: None,
            pending_task: None,
            help_scroll: 0,
            zoom: false,
            pointer: None,
            hover_probes: RefCell::default(),
            source_keys: RefCell::default(),
            fx: effects::Effects::default(),
            formats: formats::Formats::default(),
            core_info: None,
            core_hits: vec![],
            monitor: Default::default(),
            memory_panel: Default::default(),
            write_editor: Default::default(),
            breaks: Default::default(),
        };
        a.fx.mode = a.project.ui.animations;
        if demo {
            a.source = DEMO_SOURCE.lines().map(str::to_owned).collect();
            a.source_comments = highlight::comment_starts(&a.source);
            a.source_file = "demo/sample.c".into();
            a.source_line = 17;
            a.source_top = 9;
            a.remember_demo_source();
            a.snapshot.state = "DEMO / STOPPED".into();
            a.snapshot.stop_reason = "breakpoint-hit".into();
            a.snapshot.frame = Frame {
                debug_file: String::new(),
                level: 0,
                function: "update_value".into(),
                file: a.source_file.clone(),
                line: 18,
                address: "0x0800068c".into(),
            };
            a.snapshot.stack = vec![
                a.snapshot.frame.clone(),
                Frame {
                    debug_file: String::new(),
                    level: 1,
                    function: "process_items".into(),
                    line: 11,
                    file: a.source_file.clone(),
                    address: "0x080007e2".into(),
                },
            ];
            a.snapshot.watches = vec![
                Variable {
                    name: "counter".into(),
                    value: "12345".into(),
                    ..Default::default()
                },
                Variable {
                    name: "flag".into(),
                    value: "1".into(),
                    changed: true,
                    error: false,
                    ..Default::default()
                },
                Variable {
                    name: "checksum".into(),
                    value: "0xef4018".into(),
                    ..Default::default()
                },
            ];
            a.snapshot.locals = vec![
                Variable {
                    name: "ret".into(),
                    value: "0".into(),
                    ..Default::default()
                },
                Variable {
                    name: "format".into(),
                    value: "0x08006824 \"process_items\\n\"".into(),
                    ..Default::default()
                },
            ];
            a.snapshot.registers = vec![
                Variable {
                    name: "pc".into(),
                    value: "0x0800068c".into(),
                    ..Default::default()
                },
                Variable {
                    name: "sp".into(),
                    value: "0x20001868".into(),
                    ..Default::default()
                },
            ];
            a.snapshot.assembly = vec![
                "0x0800068c  push {r7, lr}".into(),
                "0x0800068e  mov r7, sp".into(),
                "0x08000690  movs r3, #0".into(),
                "0x08000692  strb r3, [r7, #7]".into(),
            ];
            a.log("[demo] Terminal UI preview; commands will not access hardware.".into());
            a.notice = "DEMO — Tab switches panels; Ctrl+P opens commands; q exits".into();
        }
        a.sync_register_preferences();
        a
    }
    /// Start over for a newly launched project. Everything is rebuilt as `new`
    /// builds it, so state added later resets by default; only what belongs to
    /// this terminal session carries over.
    fn switch_project(&mut self, project: Project, document: Document) {
        let demo = self.demo;
        let old = std::mem::replace(self, App::new(project, demo));
        self.document = document;
        self.logs = old.logs;
        self.console = old.console;
        self.console_view = old.console_view;
        self.input = old.input;
        self.history = old.history;
        self.history_index = old.history_index;
        self.palette = old.palette;
        self.palette_index = old.palette_index;
        self.palette_query = old.palette_query;
        self.help = old.help;
        self.help_scroll = old.help_scroll;
        // Request ids stay unique across debugger workers.
        self.next_id = old.next_id;
        self.notice = old.notice;
        self.quitting = old.quitting;
        self.zoom = old.zoom;
        self.splits.restore(&old.splits);
        self.pointer = old.pointer;
        self.fx.focused = old.fx.focused;
        // The last frame's geometry, until the next draw replaces it.
        self.source_rect = old.source_rect;
        self.side_rect = old.side_rect;
        self.console_input_rect = old.console_input_rect;
        self.watch_input_rect = old.watch_input_rect;
        self.view_rects = old.view_rects;
        self.view_heights = old.view_heights;
        self.scrollbars = old.scrollbars;
        self.pane_hits = old.pane_hits;
        self.action_hits = old.action_hits;
        self.palette_hits = old.palette_hits;
        self.help_tab_hits = old.help_tab_hits;
        self.hover_probes = old.hover_probes;
    }
    fn log(&mut self, text: String) {
        self.log_at(text, &crate::logging::Stamp::now().wall);
    }
    fn log_at(&mut self, text: String, timestamp: &str) {
        let text: String = text.chars().take(4000).collect();
        let console = !text.starts_with("[server]") && !text.starts_with("[diagnostic]");
        let clock = timestamp.get(11..23).unwrap_or(timestamp);
        let text = format!("[{clock}] {text}");
        if console {
            let evicted = self.console.len() >= console::HISTORY_LIMIT;
            if evicted {
                self.console.pop_front();
            }
            self.console_view.appended(evicted);
            self.console.push_back(text.clone());
        }
        if self.logs.len() >= 1000 {
            self.logs.pop_front();
            self.view_tops[pane::LOG] = self.view_tops[pane::LOG].saturating_sub(1);
        }
        self.logs.push_back(text);
    }
    // Keep the diagnostic history even when it cannot change a visible cell.
    fn event_needs_frame(&self, event: &Event) -> bool {
        match event {
            // A confirmed preference write only retires its request. Errors
            // and session-only results still update the notice on screen.
            Event::Response {
                id,
                ok: true,
                result,
                error: None,
            } if self.formats.pending_save.contains(id)
                && result.get("saved").and_then(Value::as_bool) == Some(true) =>
            {
                false
            }
            Event::Log { channel, .. } if !logged_channel(channel) => false,
            Event::Log { channel, .. } if matches!(channel.as_str(), "diagnostic" | "server") => {
                self.main_pane == pane::LOG
            }
            _ => true,
        }
    }
    fn update(&mut self, event: Event) -> bool {
        match event {
            Event::LiveWatch { sample } => self.apply_live_watch(sample),
            Event::Snapshot { snapshot } => {
                crate::search_timing::mark("snapshot");
                let mut snapshot = snapshot;
                if let Some(image) = snapshot
                    .image_state
                    .as_ref()
                    .and_then(|s| s.selected_frame.image.as_deref())
                {
                    snapshot.frame.file = crate::images::qualified_source(
                        Some(image),
                        if snapshot.frame.file.is_empty()
                            || crate::images::scoped_expression(&snapshot.frame.file)
                                .ok()
                                .is_some_and(|(id, _)| id.is_some())
                            || snapshot.frame.debug_file.is_empty()
                        {
                            &snapshot.frame.file
                        } else {
                            &snapshot.frame.debug_file
                        },
                    );
                }
                self.guest_snapshot(&snapshot);
                // Files may have appeared or moved since the last stop.
                self.source_keys.get_mut().clear();
                self.write_snapshot(&snapshot);
                self.memory_snapshot(&snapshot);
                let core_changed = snapshot.core.as_ref().map(|c| c.index)
                    != self.snapshot.core.as_ref().map(|c| c.index);
                if core_changed {
                    self.source_text.reset(self.source_line);
                    self.symbol_search.invalidate();
                }
                if snapshot.state != self.snapshot.state
                    && matches!(
                        snapshot.state.as_str(),
                        state::DISCONNECTED | state::STARTING_GDB | state::FAULT
                    )
                {
                    self.symbol_search.invalidate();
                }
                self.core_info = snapshot
                    .core
                    .as_ref()
                    .map(|c| (c.name.clone(), c.index, snapshot.cores.len()));
                self.fx.snapshot(&self.snapshot, &snapshot);
                self.reconcile_watch_selection(&snapshot);
                self.reconcile_break_selection(&snapshot, core_changed);
                let memory_owner_changed = core_changed
                    || snapshot
                        .image_state
                        .as_ref()
                        .map(crate::images::State::cache_key)
                        != self
                            .snapshot
                            .image_state
                            .as_ref()
                            .map(crate::images::State::cache_key)
                    || snapshot.memory_selection_epoch != self.snapshot.memory_selection_epoch
                    || snapshot.register_session != self.snapshot.register_session
                    || snapshot.core.as_ref().map(|c| (&c.name, &c.endpoint))
                        != self.snapshot.core.as_ref().map(|c| (&c.name, &c.endpoint));
                if memory_owner_changed {
                    self.view_stamps.fill(None);
                    self.peripherals.clear_values();
                    self.monitor.invalidate();
                } else if matches!(
                    snapshot.state.as_str(),
                    state::DISCONNECTED | state::STARTING_GDB | state::FAULT
                ) {
                    self.view_stamps.fill(None);
                    self.peripherals.invalidate();
                    self.monitor.invalidate_bindings();
                }
                let moved = core_changed
                    || snapshot.generation != self.snapshot.generation
                    || snapshot.frame.file != self.snapshot.frame.file
                    || snapshot.frame.line != self.snapshot.frame.line
                    || snapshot.frame.level != self.snapshot.frame.level;
                if moved
                    && (snapshot.state == state::STOPPED || core_changed)
                    && !snapshot.frame.file.is_empty()
                {
                    self.sources.frame_key = self.source_key(&snapshot.frame.file);
                    self.load_source(&snapshot.frame.file);
                    self.source_line = snapshot.frame.line.saturating_sub(1) as usize;
                    self.source_top = self.source_line.saturating_sub(8);
                    self.source_text.reset(self.source_line);
                } else if moved && (snapshot.state == state::STOPPED || core_changed) {
                    // Preserve open tabs, but never present the old source as the
                    // current stop when the new PC has no source information.
                    self.sources.frame_key.clear();
                    self.hide_source();
                }
                self.snapshot = *snapshot;
                crate::search_timing::mark("snapshot_assigned");
                self.sync_register_configuration();
                self.sync_register_sample_validity();
                self.sync_register_preferences();
                crate::search_timing::mark("caps");
                self.sync_register_capabilities();
                crate::search_timing::mark("caps_done");
                self.coalesce_search_snapshot();
            }
            Event::Log {
                channel,
                text,
                timestamp,
                ..
            } => {
                if channel == "progress"
                    && let Ok(v) = serde_json::from_str::<Value>(&text)
                    && let Some(task) = &mut self.fx.task
                {
                    task.progress = v
                        .get("percent")
                        .and_then(Value::as_u64)
                        .filter(|n| *n <= 100);
                }
                if logged_channel(&channel) {
                    for line in text.lines() {
                        self.log_at(format!("[{channel}] {line}"), &timestamp);
                    }
                }
            }
            Event::Response {
                id,
                ok,
                result,
                error,
            } => {
                if self.guest_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self.register_probe_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self.write_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self.memory_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self.register_read_pending() {
                    crate::search_timing::mark("response_check");
                }
                if self.register_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self.symbol_response(id, &result, error.as_deref()) {
                    return false;
                }
                self.break_response(id, ok, error.as_deref());
                if self.monitor_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self.formats.pending_save.remove(&id) {
                    crate::search_timing::mark("preference_ack");
                    self.register_updates.saved(id, ok);
                    if !ok {
                        self.notice = format!(
                            "Error: display settings were not saved: {}",
                            error.unwrap_or_default()
                        );
                    } else if result.get("saved").and_then(Value::as_bool) == Some(false) {
                        self.notice.push_str(" · session only (no saved project)");
                    }
                    // open_setup reloads the file on demand unless it has local
                    // edits. Avoid disk I/O on the UI thread for each save.
                    return false;
                }
                self.fx.response(id, ok);
                if self.watch.pending_remove == Some(id) {
                    self.watch.pending_remove = None;
                }
                if self.completion_response(id, &result, error.as_deref()) {
                    return false;
                }
                if self
                    .pending_watch
                    .as_ref()
                    .is_some_and(|(pending, _)| *pending == id)
                {
                    let (_, expression) = self.pending_watch.take().unwrap();
                    if ok && self.watch_input.trim() == expression {
                        self.watch_input.clear();
                    }
                    if ok {
                        let bottom = self
                            .view_len(pane::WATCH)
                            .saturating_sub(self.view_rects[pane::WATCH].height as usize);
                        self.set_view_top(pane::WATCH, bottom);
                    }
                }
                let background_view = self.pending_view.is_some_and(|(pending, _)| pending == id);
                self.peripherals.response(id, &result, error.as_deref());
                self.pending_commands.remove(&id);
                if self.pending_elf == Some(id) {
                    self.pending_elf = None;
                    if ok && let Some(path) = result.get("elf").and_then(Value::as_str) {
                        self.project.program.elf = PathBuf::from(path);
                    }
                }
                if self.pending_task == Some(id) {
                    self.pending_task = None;
                }
                if let Some((pending, pane)) = self.pending_view
                    && pending == id
                {
                    self.view_errors[pane] = if ok || pane == pane::PERIPHERALS {
                        None
                    } else {
                        error.clone()
                    };
                    self.pending_view = None;
                }
                self.notice = if ok {
                    format!("Command {id} completed")
                } else {
                    format!("Error: {}", error.unwrap_or_default())
                };
                if !background_view && !result.is_null() && result.to_string().len() < 3000 {
                    self.log(format!("[result {id}] {result}"));
                }
            }
            Event::Exit => return true,
        }
        false
    }
    fn submit(&mut self, engine: Option<&EngineHandle>, method: &str, params: Value) {
        if method == method::SET_ELF && self.pending_elf.is_some() {
            self.notice = "Changing ELF; wait for completion.".into();
            return;
        }
        if method == method::UNWATCH && self.watch.pending_remove.is_some() {
            self.notice = "Removing Watch expression; wait for completion.".into();
            return;
        }
        if self.pending_task.is_some() && method != method::QUIT {
            self.notice = "Build / Download is in progress. Ctrl+Q cancels and exits.".into();
            return;
        }
        if self.demo {
            if method == method::QUIT {
                self.quitting = true;
                return;
            }
            self.notice = format!("DEMO: {method} (no hardware action)");
            self.log(self.notice.clone());
            return;
        }
        if (method == method::DOWNLOAD && !self.project.has_download())
            || (method == method::BUILD && !self.project.has_build())
            || (method == method::RESTART && !self.has_reset())
        {
            self.notice = format!("{method} is not configured. Open F2 Setup to configure it.");
            return;
        }
        let request = Request::new(self.next_id, method, params);
        if request.is_register_read() {
            self.register_view.read_request = Some(request.clone());
        }
        self.next_id += 1;
        if method == method::DOWNLOAD {
            self.confirm = Some(request);
            return;
        }
        self.send(engine, request);
    }
    fn send(&mut self, engine: Option<&EngineHandle>, request: Request) {
        self.completion.invalidate();
        if matches!(
            request.method.as_str(),
            method::CONNECT
                | method::RECONNECT
                | method::DISCONNECT
                | method::SET_ELF
                | method::BUILD
                | method::DOWNLOAD
        ) {
            self.symbol_search.invalidate();
        }
        self.fx.request(&request);
        if matches!(request.method.as_str(), method::BUILD | method::DOWNLOAD) {
            self.pending_task = Some(request.id);
        }
        if request.method == method::QUIT {
            self.quitting = true;
        }
        self.notice = format!("{}…", request.method);
        if let Some(engine) = engine {
            let id = request.id;
            if request.method == method::SET_ELF {
                self.pending_elf = Some(id);
            }
            if request.method == method::UNWATCH {
                self.watch.pending_remove = Some(id);
            }
            self.pending_commands.insert(id);
            if let Err(e) = engine.send(request) {
                self.pending_commands.remove(&id);
                if self.pending_elf == Some(id) {
                    self.pending_elf = None;
                }
                if self.watch.pending_remove == Some(id) {
                    self.watch.pending_remove = None;
                }
                if self.pending_task == Some(id) {
                    self.pending_task = None;
                }
                self.fx.response(id, false);
                self.notice = format!("Session worker unavailable: {e}");
            }
        }
    }
    fn command(&mut self, engine: Option<&EngineHandle>, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return;
        }
        self.log(format!("> {input}"));
        if !input.starts_with(':') {
            self.submit(engine, method::CONSOLE, json!({"command":input}));
            return;
        }
        let (name, arg) = input[1..]
            .split_once(char::is_whitespace)
            .unwrap_or((&input[1..], ""));
        let arg = arg.trim();
        let unquote = |s: &str| s.trim().trim_matches('"').to_string();
        match name {
            "edit-value" => self.open_edit_value(),
            "register-refresh" => { self.refresh_register(engine); }
            "register-search" => self.start_register_search(),
            "register-filter" => self.filter_registers(engine),
            "register-definitions" => self.toggle_register_definitions(engine),
            "register-probe" => self.probe_registers(engine),
            "register-cancel" => { self.cancel_register_read(); }
            "register-status" => self.open_register_status(),
            "register-bank-read" => self.read_register_bank(engine),
            "mpu" => self.open_mpu_view(arg),
            "cache" => self.open_cache_view(arg),
            "scope" => self.submit(engine, method::CONTROL_SCOPE, json!({"scope":arg})),
            "scope-toggle" => self.submit(engine, method::CONTROL_SCOPE, json!({"scope":if self.group_control() { "core" } else { "all" }})),
            "appearance" => self.open_appearance(),
            "zoom" => self.zoom = !self.zoom,
            "layout-reset" => self.splits = Default::default(),
            "format" => self.open_format(None),
            "animations" => {
                self.project.ui.animations = match arg {
                    "off" => crate::config::Motion::Off,
                    "subtle" => crate::config::Motion::Subtle,
                    "full" => crate::config::Motion::Full,
                    _ => {
                        self.notice = "Use :animations off|subtle|full".into();
                        return;
                    }
                };
                self.fx.mode = self.project.ui.animations;
                self.notice = format!("Animations: {arg}");
                self.save_ui(engine);
            }
            "setup" => self.open_setup(),
            "connect" | "reconnect" | "run" | "disconnect" | "continue" | "pause" | "step"
            | "next" | "stepi" | "finish" | "restart" | "download" | "refresh" | "build"
            | "quit" => {
                if name == "refresh" {
                    self.view_stamps.fill(None);
                    self.peripherals.invalidate();
                }
                self.submit(engine, name, json!({}))
            }
            "peripheral-refresh" => self.refresh_peripheral(engine),
            "watch-access" => { self.select_pane(pane::WATCH); self.open_monitor(pane::WATCH, self.selection); }
            "peripheral-access" => { self.select_pane(pane::PERIPHERALS); self.open_monitor(pane::PERIPHERALS, self.selection); }
            "memory-access" => { self.select_pane(pane::MEMORY); self.open_memory_access(); }
            "memory-refresh" => { self.select_pane(pane::MEMORY); self.request_memory_dump(engine, true); }
            "select_core" | "core" => {
                let params = match arg.parse::<usize>() {
                    Ok(index) => json!({"index":index}),
                    Err(_) => json!({"name":arg}),
                };
                self.submit(engine, method::SELECT_CORE, params);
            }
            "cores" => self.submit(engine, method::CORES, json!({})),
            "watch" | "unwatch" => self.submit(engine, name, json!({"expression":arg})),
            "data-break" => {
                let (first, rest) = arg.split_once(' ').unwrap_or((arg, ""));
                let (access, expression) = if matches!(first, "read" | "write" | "access" | "read-write") { (first, rest) } else { ("write", arg) };
                self.submit(engine, method::DATA_BREAK, json!({"expression":expression,"access":access}));
            }
            "break-new" => self.open_break_editor(false, false),
            "break-data" => self.open_break_editor(true, false),
            "break-edit" => self.open_break_editor(false, true),
            "break-toggle" => self.toggle_selected_break(engine),
            "break-remove" => self.remove_selected_break(engine),
            "break-cores" => self.open_break_cores(),
            "break-enable-all" | "break-disable-all" => self.break_send(engine, method::ENABLE_BREAK, json!({"all":true,"enabled":name == "break-enable-all"})),
            "enable" | "disable" => self.submit(engine, method::ENABLE_BREAK, json!({"number":if arg == "all" { "" } else { arg }, "all":arg == "all", "enabled":name == "enable"})),
            "break" => self.submit(engine, method::BREAK, json!({"location":unquote(arg)})),
            "delete" => self.submit(engine, method::DELETE_BREAK, json!({"number":arg})),
            "frame" => self.submit(
                engine,
                method::FRAME,
                json!({"level":arg.parse::<u64>().unwrap_or(0)}),
            ),
            "memory" => {
                self.memory_command(engine, arg);
            }
            "disasm" => {
                self.select_pane(pane::ASM);
                self.view_stamps[pane::ASM] = Some(self.view_stamp());
                self.submit(engine, method::DISASSEMBLE, json!({"address":arg}));
            }
            "symbols" => self.open_symbol_search(),
            "files" => {
                self.select_pane(pane::FILES);
                self.view_stamps[pane::FILES] = Some("files".into());
                self.submit(engine, method::FILES, json!({}));
            }
            "open" => {
                let path = unquote(arg);
                self.load_source(&path);
                self.select_pane(pane::SOURCE);
                if let Some(image)=self.browsed_image() {self.notice=format!("Browsing {image}; physical execution context is unchanged");}
            }
            "find" => {
                if !arg.is_empty() {
                    let count = self.source.len();
                    if let Some(index) = (1..=count)
                        .map(|n| (self.source_line + n) % count)
                        .find(|&i| self.source[i].contains(arg))
                    {
                        self.source_line = index;
                        self.source_top = index.saturating_sub(4);
                        self.source_text.reset(index);
                        self.select_pane(pane::SOURCE);
                        self.notice = format!("Found {arg} at line {}", index + 1);
                    } else {
                        self.notice = format!("No match: {arg}");
                    }
                }
            }
            "elf" => {
                let path = unquote(arg);
                self.submit(engine, method::SET_ELF, json!({"path":path}));
            }
            "images" => self.submit(engine, "images", json!({})),
            "guest" => self.open_guest(engine, arg),
            "guest-return" => self.submit(engine, "return_guest", json!({"image":arg})),
            "guest-return-cancel" => self.submit(engine, "cancel_guest_return", json!({})),
            "help" => self.open_help(true),
            _ => self.notice = format!("Unknown workstation command: {name}. Use ? for help."),
        }
    }
    fn toggle_break(&mut self, engine: Option<&EngineHandle>) {
        if self.source_file.is_empty() {
            self.notice = "Open a source file first".into();
            return;
        }
        let location = format!(
            "{}:{}",
            self.source_file.replace('\\', "/"),
            self.source_line + 1
        );
        let source_key = self.source_key(&self.source_file);
        if let Some(b) = self.snapshot.breakpoints.iter().find(|b| {
            b.location
                .replace('\\', "/")
                .eq_ignore_ascii_case(&location)
                || b.source_sites().any(|(file, line, _)| {
                    line as usize == self.source_line + 1 && self.source_key(file) == source_key
                })
        }) {
            let number = b.id.clone();
            if b.enabled {
                self.submit(engine, method::DELETE_BREAK, json!({"number":number}));
            } else {
                self.submit(
                    engine,
                    method::ENABLE_BREAK,
                    json!({"number":number,"enabled":true}),
                );
            }
        } else {
            self.submit(engine, method::BREAK, json!({"location":location}));
        }
    }
    fn move_selection(&mut self, delta: isize) {
        self.formats.selected = None;
        self.fx.trigger(format!("scroll:{}", self.pane), 650);
        if self.pane == pane::SOURCE {
            self.source_line = self
                .source_line
                .saturating_add_signed(delta)
                .min(self.source.len().saturating_sub(1));
            if self.source_line < self.source_top {
                self.source_top = self.source_line;
            }
            let height = self.source_rect.height.max(1) as usize;
            if self.source_line >= self.source_top + height {
                self.source_top = self.source_line + 1 - height;
            }
        } else if matches!(
            self.pane,
            pane::WATCH
                | pane::STACK
                | pane::REGS
                | pane::MEMORY
                | pane::BREAKS
                | pane::FILES
                | pane::LOCALS
                | pane::PERIPHERALS
        ) {
            let max = self.view_len(self.pane);
            self.selection = self
                .selection
                .saturating_add_signed(delta)
                .min(max.saturating_sub(1));
            let height = self.view_rects[self.pane].height.max(1) as usize;
            let top = self.view_tops[self.pane];
            if self.selection < top {
                self.view_tops[self.pane] = self.selection;
            } else if self.selection >= top + height {
                self.view_tops[self.pane] = self.selection + 1 - height;
            }
        } else {
            self.set_view_top(
                self.pane,
                self.view_tops[self.pane].saturating_add_signed(delta),
            );
        }
    }
    fn key(&mut self, key: KeyEvent, engine: Option<&EngineHandle>) -> bool {
        self.splits.cancel();
        if key.kind == KeyEventKind::Release || self.quitting {
            return false;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('q') {
            if self.demo {
                return true;
            }
            self.submit(engine, method::QUIT, json!({}));
            return false;
        }
        if self.terminal_too_small && key.code != KeyCode::Esc {
            return false;
        }
        if let Some(setup) = &mut self.setup {
            self.launch = setup.key(key);
            if setup.quit_requested {
                self.launch = None;
                self.submit(engine, method::QUIT, json!({}));
            } else if setup.workspace_requested {
                self.document = setup.document.clone();
                self.setup = None;
            }
            return false;
        }
        if self.guest_key(key, engine) {
            return false;
        }
        if self.register_status_key(key)
            || self.mpu_key(key, engine)
            || self.write_key(key, engine)
            || self.memory_key_event(key, engine)
            || self.monitor_key_event(key, engine)
        {
            return false;
        }
        if self.break_dialog_key(key, engine) {
            return false;
        }
        if self.format_key(key, engine) {
            return false;
        }
        if self.help {
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') => self.help = false,
                KeyCode::Tab | KeyCode::BackTab => self.open_help(false),
                // Drawing clamps the scroll to the page length.
                KeyCode::Down => self.help_scroll = self.help_scroll.saturating_add(1),
                KeyCode::Up => self.help_scroll = self.help_scroll.saturating_sub(1),
                KeyCode::PageDown => self.help_scroll = self.help_scroll.saturating_add(8),
                KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(8),
                KeyCode::Home => self.help_scroll = 0,
                KeyCode::End => self.help_scroll = u16::MAX,
                _ => {}
            }
            return false;
        }
        if self.confirm.is_some() {
            if key.code == KeyCode::Char('y') {
                let request = self.confirm.take().unwrap();
                self.send(engine, request);
            } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('n')) {
                self.confirm = None;
            }
            return false;
        }
        if self.sources.list_open {
            self.source_list_key(key);
            return false;
        }
        if self.symbol_search_key(key, engine) {
            return false;
        }
        if self.palette {
            match key.code {
                KeyCode::Esc => self.palette = false,
                KeyCode::Tab | KeyCode::BackTab => self.open_help(true),
                KeyCode::Down => self.move_palette(1),
                KeyCode::Up => self.move_palette(-1),
                KeyCode::Enter => {
                    if self.palette_commands().contains(&self.palette_index) {
                        self.activate_palette(engine);
                    }
                }
                KeyCode::Backspace => {
                    self.palette_query.pop();
                    self.palette_filtered();
                }
                KeyCode::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && self.palette_query.chars().count() < 64 =>
                {
                    self.palette_query.push(ch);
                    self.palette_filtered();
                }
                _ => {}
            }
            return false;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('k') {
            self.open_symbol_search();
            return false;
        }
        if self.file_search_key(key) {
            return false;
        }
        if self.console_key(key) {
            return false;
        }
        if self.source_text_key(key, engine) {
            return false;
        }
        if !self.input_active() && key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('t') => {
                    if let Some((_, idx, count)) = &self.core_info {
                        let next = (*idx + 1) % count;
                        self.submit(engine, method::SELECT_CORE, json!({"index":next}));
                    }
                    return false;
                }
                KeyCode::PageUp => {
                    self.cycle_source(-1);
                    return false;
                }
                KeyCode::PageDown => {
                    self.cycle_source(1);
                    return false;
                }
                KeyCode::Char('w') if self.main_pane == pane::SOURCE => {
                    if let Some(index) = self.sources.active {
                        self.close_source(index);
                    }
                    return false;
                }
                KeyCode::Char('o') => {
                    self.open_source_list();
                    return false;
                }
                _ => {}
            }
        }
        let workspace_shortcut = matches!(key.code, KeyCode::F(_))
            || (key.code == KeyCode::Char('p') && key.modifiers.contains(KeyModifiers::CONTROL))
            || pane_shortcut(&key).is_some();
        if self.register_view.searching && !workspace_shortcut && self.register_key(key, engine) {
            return false;
        }
        if self.input_active() && !workspace_shortcut {
            self.input_key(key, engine);
            return false;
        }
        if self.pane == pane::BREAKS
            && !self.console_view.focused
            && self.break_panel_key(key, engine)
        {
            return false;
        }
        if self.pane == pane::REGS && !self.console_view.focused && self.register_key(key, engine) {
            return false;
        }
        if let Some(pane) = pane_shortcut(&key) {
            self.editing = false;
            self.watch_editing = false;
            self.completion.invalidate();
            self.select_pane(pane);
            return false;
        }
        match key.code {
            KeyCode::Char('z') if key.modifiers.is_empty() => self.zoom = !self.zoom,
            KeyCode::Char('f') if key.modifiers.is_empty() => self.open_format(None),
            KeyCode::Char('e')
                if key.modifiers.is_empty()
                    && matches!(
                        self.pane,
                        pane::WATCH | pane::REGS | pane::MEMORY | pane::LOCALS | pane::PERIPHERALS
                    ) =>
            {
                self.open_edit_value()
            }
            KeyCode::F(2) => self.open_setup(),
            KeyCode::F(5) => self.submit(engine, method::CONTINUE, json!({})),
            KeyCode::F(6) => self.submit(engine, method::PAUSE, json!({})),
            KeyCode::F(9) => self.toggle_break(engine),
            KeyCode::F(10) => self.submit(engine, method::NEXT, json!({})),
            KeyCode::F(11) => self.submit(
                engine,
                if key.modifiers.contains(KeyModifiers::SHIFT) {
                    "finish"
                } else {
                    "step"
                },
                json!({}),
            ),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.submit(engine, method::PAUSE, json!({}))
            }
            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.palette_index = 0;
                self.open_help(false);
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.focus_input(false);
                self.input = ":find ".into();
            }
            KeyCode::Char(':') => {
                self.focus_input(false);
                self.input = ":".into();
            }
            KeyCode::Char('/') => {
                self.focus_input(false);
                self.input.clear();
            }
            KeyCode::Char('?') => self.open_help(true),
            KeyCode::Char('q') => {
                if self.demo {
                    return true;
                }
                self.submit(engine, method::QUIT, json!({}));
            }
            KeyCode::Tab => {
                self.cycle_pane(1);
            }
            KeyCode::BackTab => {
                self.cycle_pane(-1);
            }
            KeyCode::Down => self.move_selection(1),
            KeyCode::Char('r') if self.pane == pane::PERIPHERALS => self.refresh_peripheral(engine),
            KeyCode::Left if self.pane == pane::PERIPHERALS => self.toggle_peripheral(Some(false)),
            KeyCode::Right if self.pane == pane::PERIPHERALS => self.toggle_peripheral(Some(true)),
            KeyCode::Left if self.pane == pane::WATCH => {
                self.toggle_watch(Some(false), engine);
            }
            KeyCode::Right if self.pane == pane::WATCH => {
                self.toggle_watch(Some(true), engine);
            }
            KeyCode::Left if self.pane == pane::LOCALS => {
                self.toggle_local(Some(false), engine);
            }
            KeyCode::Right if self.pane == pane::LOCALS => {
                self.toggle_local(Some(true), engine);
            }
            KeyCode::Up => self.move_selection(-1),
            KeyCode::PageDown => self.move_selection(12),
            KeyCode::PageUp => self.move_selection(-12),
            KeyCode::Home => {
                self.selection = 0;
                self.set_view_top(self.pane, 0);
                if self.pane == pane::LOG {
                    self.log_follow = false;
                }
                if self.pane == pane::SOURCE {
                    self.source_line = 0;
                    self.source_top = 0;
                }
            }
            KeyCode::End => self.move_selection(isize::MAX),
            KeyCode::Enter => {
                if self.pane == pane::PERIPHERALS {
                    self.toggle_peripheral(None);
                } else if (self.pane == pane::WATCH && self.toggle_watch(None, engine))
                    || (self.pane == pane::LOCALS && self.toggle_local(None, engine))
                {
                } else if self.pane == pane::FILES {
                    if let Some(file) = self
                        .filtered_files()
                        .get(self.selection)
                        .and_then(|&index| self.snapshot.files.get(index))
                        .cloned()
                    {
                        self.load_source(&file);
                        self.select_pane(pane::SOURCE);
                    }
                } else if self.pane == pane::STACK
                    && let Some(frame) = self.snapshot.stack.get(self.selection)
                {
                    let level = frame.level;
                    self.submit(engine, method::FRAME, json!({"level":level}));
                } else if !matches!(self.pane, pane::STACK | pane::FILES) {
                    self.focus_input(self.pane == pane::WATCH);
                }
            }
            KeyCode::Delete
                if self.pane == pane::BREAKS
                    && !self.console_view.focused
                    && key.kind == KeyEventKind::Press =>
            {
                self.remove_selected_break(engine);
            }
            KeyCode::Delete
                if self.pane == pane::WATCH
                    && !self.console_view.focused
                    && key.kind == KeyEventKind::Press =>
            {
                self.remove_selected_watch(engine);
            }
            _ => {}
        }
        false
    }
    fn select_pane(&mut self, pane: usize) {
        if pane != pane::FILES {
            self.file_search.editing = false;
        }
        self.console_view.focused = false;
        self.selections[self.pane] = self.selection;
        self.pane = pane;
        self.selection = self.selections[pane];
        if MAIN_PANES.contains(&pane) {
            self.main_pane = pane;
        } else if SIDE_PANES.contains(&pane) {
            self.side_pane = pane;
        } else {
            self.variable_pane = pane;
        }
    }
    fn selected(&self, pane: usize) -> usize {
        if self.pane == pane {
            self.selection
        } else {
            self.selections[pane]
        }
    }
    /// The earliest future moment a timer-driven step needs the loop: debounced
    /// queries, interval refreshes or polling a background ELF scan. Steps
    /// already due were attempted this pass; whatever blocked them ends with an
    /// event that wakes the loop anyway.
    fn next_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        // Background ELF scans and SVD parses report through channels: poll.
        let background = (self.setup.as_ref().is_some_and(Setup::scanning)
            || self.peripherals.loading())
        .then(|| now + Duration::from_millis(50));
        [
            self.completion_deadline(),
            self.symbol_search_deadline(),
            self.monitor_deadline(),
            background,
        ]
        .into_iter()
        .flatten()
        .filter(|&at| at > now)
        .min()
    }
    /// Hover test for drawing; records the area so pointer moves that cross no
    /// recorded edge can skip redrawing.
    fn pointer_over(&self, rect: Rect) -> bool {
        self.hover_probes.borrow_mut().push(rect);
        self.pointer.is_some_and(|p| rect.contains(p))
    }
    fn row_style(&self, selected: bool, rect: Rect) -> Style {
        theme::row(selected, self.pointer_over(rect))
    }
    /// True when moving the pointer from `before` changed no hover state drawn
    /// in the last frame.
    fn hover_unchanged(&self, before: Option<ratatui::layout::Position>) -> bool {
        let inside =
            |p: Option<ratatui::layout::Position>, r: &Rect| p.is_some_and(|p| r.contains(p));
        self.hover_probes
            .borrow()
            .iter()
            .all(|r| inside(before, r) == inside(self.pointer, r))
    }
    fn cycle_pane(&mut self, delta: isize) {
        let panes = PANE_ORDER;
        let index = panes.iter().position(|&p| p == self.pane).unwrap_or(0);
        self.select_pane(panes[(index as isize + delta).rem_euclid(panes.len() as isize) as usize]);
    }
    fn view_stamp(&self) -> String {
        format!(
            "{:?}:{}:{}:{}",
            self.snapshot.core.as_ref().map(|c| c.index),
            self.snapshot.generation,
            self.snapshot.frame.address,
            self.snapshot.frame.level
        )
    }

    // Visible reads are scheduled before layout. A newly visible row cannot
    // rely on another key, an animation tick or a worker event to wake us.
    fn draw_frame(&mut self, frame: &mut UiFrame) -> bool {
        let viewport = |app: &Self| {
            let height = app.view_rects[pane::REGS].height;
            (app.side_pane == pane::REGS && height > 0 && app.register_view.enabled())
                .then_some((app.view_tops[pane::REGS], height))
        };
        let before = viewport(self);
        crate::search_timing::mark("compose");
        draw(frame, self);
        crate::search_timing::mark("composed");
        let after = viewport(self);
        after.is_some() && after != before
    }

    // Fetch expensive views only when visible, once per stopped location. Responses
    // arrive through the same worker as user actions; rendering never blocks on GDB.
    fn ensure_visible_data(&mut self, engine: Option<&EngineHandle>) -> bool {
        if self.flush_write_cancels(engine) {
            return true;
        }
        let image_navigation =
            !self.project.images.is_empty() && matches!(self.main_pane, pane::FILES | pane::ASM);
        if self.demo
            || self.setup.is_some()
            || self.quitting
            || self.pending_view.is_some()
            || self.memory_panel.busy()
            || self.memory_panel.modal()
            || self.write_editor.modal()
            || self.monitor.busy()
            || self.completion.busy()
            || self.symbol_search.busy()
            || !self.pending_commands.is_empty()
            || (self.snapshot.state != state::STOPPED
                && !(self.snapshot.state == state::RUNNING && self.side_pane == pane::REGS)
                && !(self.snapshot.state == state::READY && self.main_pane == pane::FILES)
                && !image_navigation)
        {
            return false;
        }
        if self.snapshot.state == state::STOPPED && self.ensure_peripherals(engine) {
            return true;
        }
        if matches!(
            self.snapshot.state.as_str(),
            state::STOPPED | state::RUNNING
        ) && self.ensure_registers(engine)
        {
            return true;
        }
        let mut panes = vec![];
        if self.source_rect.width > 0 {
            panes.push(self.main_pane);
        }
        if self.side_rect.width > 0 {
            panes.push(self.side_pane);
        }
        for pane in panes {
            if self.snapshot.state != state::STOPPED
                && pane != pane::FILES
                && !(image_navigation && pane == pane::ASM)
            {
                continue;
            }
            let (method, params) = match pane {
                pane::ASM => ("disassemble", json!({"address":"$pc"})),
                pane::FILES => ("files", json!({})),
                _ => continue,
            };
            let stamp = if pane == pane::FILES {
                "files".into()
            } else {
                if image_navigation {
                    format!("{}:{}", self.view_stamp(), self.snapshot.state)
                } else {
                    self.view_stamp()
                }
            };
            if self.view_stamps[pane].as_ref() == Some(&stamp) {
                continue;
            }
            self.view_stamps[pane] = Some(stamp);
            self.view_errors[pane] = None;
            if pane == pane::ASM {
                self.snapshot.assembly.clear();
                self.view_tops[pane::ASM] = 0;
            }
            self.pending_view = Some((self.next_id, pane));
            self.submit(engine, method, params);
            return true;
        }
        false
    }
    fn open_help(&mut self, shortcuts: bool) {
        if !shortcuts && !self.palette {
            self.palette_query.clear();
        }
        self.help = shortcuts;
        self.palette = !shortcuts;
    }
    /// COMMANDS indices matching the typed filter, best match first.
    fn palette_commands(&self) -> Vec<usize> {
        if self.palette_query.trim().is_empty() {
            return (0..COMMANDS.len()).collect();
        }
        let mut matcher = crate::search::Matcher::new(&self.palette_query);
        let mut found: Vec<_> = COMMANDS
            .iter()
            .enumerate()
            .filter_map(|(i, command)| matcher.score(command).map(|score| (score, i)))
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, i)| i).collect()
    }
    /// After the filter changes, keep the selection if it still matches.
    fn palette_filtered(&mut self) {
        let commands = self.palette_commands();
        if !commands.contains(&self.palette_index) {
            self.palette_index = commands.first().copied().unwrap_or(0);
        }
    }
    fn move_palette(&mut self, delta: isize) {
        let commands = self.palette_commands();
        if commands.is_empty() {
            return;
        }
        let at = commands
            .iter()
            .position(|&i| i == self.palette_index)
            .unwrap_or(0) as isize;
        self.palette_index = commands[(at + delta).rem_euclid(commands.len() as isize) as usize];
    }
    fn activate_palette(&mut self, engine: Option<&EngineHandle>) {
        let command = COMMANDS[self.palette_index];
        self.palette = false;
        if command.contains(' ') {
            self.input = format!(":{} ", command.split_whitespace().next().unwrap());
            self.focus_input(false);
        } else {
            self.command(engine, &format!(":{command}"));
        }
    }
    fn group_control(&self) -> bool {
        !self.project.cores.is_empty()
            && self
                .snapshot
                .control_scope
                .unwrap_or(self.project.multicore.scope)
                == crate::config::ControlScope::All
    }
    fn has_reset(&self) -> bool {
        !self.project.multicore.restart.is_empty()
            || (!self.group_control() && !self.project.actions.restart.is_empty())
    }
    fn action_enabled(&self, command: &str) -> bool {
        if self.quitting {
            return false;
        }
        if self.demo {
            return true;
        }
        if self.pending_task.is_some() && !matches!(command, "commandlist" | "quit") {
            return false;
        }
        if command.starts_with("break-") {
            return self.break_action_enabled(command);
        }
        if command == "scope-toggle" {
            return !self.project.cores.is_empty();
        }
        if (self.group_control() && matches!(command, "run" | "continue" | "pause" | "restart"))
            || (command == "run" && !self.project.cores.is_empty())
        {
            let cores = &self.snapshot.cores;
            let connected = !cores.is_empty()
                && cores.iter().all(|c| {
                    matches!(
                        c.state.as_str(),
                        state::READY | state::STOPPED | state::RUNNING
                    )
                });
            return connected
                && match command {
                    "pause" => cores.iter().any(|c| c.state == state::RUNNING),
                    "restart" => self.has_reset(),
                    _ => cores.iter().any(|c| c.state != state::RUNNING),
                };
        }
        match command {
            "edit-value" => matches!(
                self.pane,
                pane::WATCH | pane::REGS | pane::MEMORY | pane::LOCALS | pane::PERIPHERALS
            ),
            "commandlist" | "quit" | "setup" => true,
            "watch-access" => !self.snapshot.watches.is_empty(),
            "memory-access" => true,
            "memory-refresh" => {
                matches!(
                    self.snapshot.state.as_str(),
                    state::STOPPED | state::RUNNING
                ) && !self.memory_panel.busy()
            }
            "peripheral-access" => self
                .peripheral_monitor_item(self.selections[pane::PERIPHERALS])
                .is_some(),
            "build" => {
                self.project.has_build()
                    && matches!(
                        self.snapshot.state.as_str(),
                        state::STOPPED | state::READY | state::DISCONNECTED | state::FAULT
                    )
            }
            "download" => {
                if !self.project.tasks.download.trim().is_empty() {
                    matches!(
                        self.snapshot.state.as_str(),
                        state::STOPPED | state::READY | state::DISCONNECTED | state::FAULT
                    )
                } else {
                    self.project.has_download() && self.snapshot.state == state::STOPPED
                }
            }
            "reconnect" => {
                !self.snapshot.state.starts_with("STARTING")
                    && self.snapshot.state != state::CONNECTING
            }
            "pause" => self.snapshot.state == state::RUNNING,
            "register-probe" | "register-bank-read" => {
                self.register_view.enabled() && self.snapshot.state == state::STOPPED
            }
            "register-cancel" => self.register_read_pending(),
            "register-status" => self.register_view.enabled(),
            "register-search" | "register-filter" | "register-definitions" => {
                self.register_view.enabled()
            }
            "mpu" => self.register_view.enabled(),
            "cache" => self.register_view.cache_view_available(),
            "register-refresh" => {
                self.register_view.enabled()
                    && matches!(
                        self.snapshot.state.as_str(),
                        state::STOPPED | state::RUNNING
                    )
                    && self.pending_commands.is_empty()
            }
            "peripheral-refresh" => {
                self.side_pane == pane::PERIPHERALS
                    && self.snapshot.state == state::STOPPED
                    && self.pending_commands.is_empty()
            }
            "run" | "continue" => {
                matches!(self.snapshot.state.as_str(), state::STOPPED | state::READY)
            }
            "restart" => {
                (self.snapshot.state == state::STOPPED
                    || (self.snapshot.state == state::RUNNING
                        && !self.project.multicore.restart.is_empty()))
                    && self.has_reset()
            }
            _ => self.snapshot.state == state::STOPPED,
        }
    }
    fn view_len(&self, pane: usize) -> usize {
        match pane {
            pane::SOURCE => self.source.len(),
            pane::WATCH => watch::row_count(&self.snapshot.watches),
            pane::STACK => self.snapshot.stack.len(),
            pane::REGS if self.register_view.enabled() => self.register_view.rows.len(),
            pane::REGS => self.snapshot.registers.len(),
            pane::MEMORY => self.memory_byte_count().div_ceil(self.memory_columns()),
            pane::ASM => self.snapshot.assembly.len(),
            pane::BREAKS => self.snapshot.breakpoints.len(),
            pane::FILES => self.filtered_files().len(),
            pane::LOG => self.logs.len(),
            pane::PERIPHERALS => self.peripherals.len(),
            _ => watch::row_count(&self.snapshot.locals),
        }
    }
    fn set_view_top(&mut self, pane: usize, top: usize) {
        let visible = self.view_rects[pane].height.max(1) as usize;
        let len = self.view_len(pane);
        let max = len.saturating_sub(visible);
        let top = top.min(max);
        // Find already reset the viewport. A following Home must still clamp
        // selection, but should not animate a stationary scrollbar for 650 ms.
        let previous = if pane == pane::SOURCE {
            self.source_top
        } else {
            self.view_tops[pane]
        };
        if previous != top {
            self.fx.trigger(format!("scroll:{pane}"), 650);
        }
        if pane == pane::SOURCE {
            self.source_top = top;
            self.source_line = self
                .source_line
                .clamp(top, (top + visible - 1).min(len.saturating_sub(1)));
        } else {
            self.view_tops[pane] = top;
            if matches!(
                pane,
                pane::WATCH
                    | pane::STACK
                    | pane::REGS
                    | pane::MEMORY
                    | pane::BREAKS
                    | pane::FILES
                    | pane::LOCALS
                    | pane::PERIPHERALS
            ) {
                let selected = self
                    .selected(pane)
                    .clamp(top, (top + visible - 1).min(len.saturating_sub(1)));
                self.selections[pane] = selected;
                if self.pane == pane {
                    self.selection = selected;
                }
            }
            if pane == pane::LOG {
                self.log_follow = top == max;
            }
        }
    }
    /// Preserve an already-visible keyboard selection when a viewport shrinks.
    /// A manually scrolled view whose selection is elsewhere keeps its position.
    fn fit_view_height(&mut self, pane: usize, height: u16) {
        let previous = self.view_heights[pane];
        if height > 0 {
            self.view_heights[pane] = height;
        }
        let top = self.view_tops[pane];
        let selected = self.selected(pane);
        let max = self.view_len(pane).saturating_sub(usize::from(height));
        self.view_tops[pane] = if self.pane == pane
            && !matches!(pane, pane::ASM | pane::LOG)
            && height > 0
            && previous > height
            && (top..top.saturating_add(usize::from(previous))).contains(&selected)
        {
            top.min(selected)
                .max(
                    selected
                        .saturating_add(1)
                        .saturating_sub(usize::from(height)),
                )
                .min(max)
        } else {
            top.min(max)
        };
    }
    fn scrollbar_thumb(&self, pane: usize) -> (usize, usize, usize) {
        let height = self.scrollbars[pane].height as usize;
        let visible = self.view_rects[pane].height as usize;
        let len = self.view_len(pane);
        let max = len.saturating_sub(visible);
        let thumb = (height * visible / len.max(1)).clamp(1, height.max(1));
        let travel = height.saturating_sub(thumb);
        let position = if pane == pane::SOURCE {
            self.source_top
        } else {
            self.view_tops[pane]
        };
        let top = (position.min(max) * travel).checked_div(max).unwrap_or(0);
        (top, thumb, max)
    }
    fn drag_scrollbar(&mut self, pane: usize, row: u16, offset: u16) {
        let (_, thumb, max) = self.scrollbar_thumb(pane);
        let travel = (self.scrollbars[pane].height as usize).saturating_sub(thumb);
        let position = row
            .saturating_sub(self.scrollbars[pane].y)
            .saturating_sub(offset) as usize;
        let top = (position.min(travel) * max)
            .checked_div(travel)
            .unwrap_or(0);
        self.set_view_top(pane, top);
    }
    fn mouse(&mut self, mouse: MouseEvent, engine: Option<&EngineHandle>) {
        if self.guest_mouse(mouse, engine) {
            return;
        }
        self.pointer = Some((mouse.column, mouse.row).into());
        if self.splits.captured(mouse) {
            return;
        }
        if self.quitting || self.terminal_too_small {
            return;
        }
        if let Some(setup) = &mut self.setup {
            self.launch = setup.mouse(mouse);
            if setup.quit_requested {
                self.launch = None;
                self.submit(engine, method::QUIT, json!({}));
            } else if setup.workspace_requested {
                self.document = setup.document.clone();
                self.setup = None;
            }
            return;
        }
        if self.confirm.is_some() {
            return;
        }
        let point = (mouse.column, mouse.row).into();
        if self.register_status_mouse(mouse)
            || self.mpu_mouse(mouse, engine)
            || self.write_mouse(mouse, engine)
            || self.memory_mouse(mouse, engine)
            || self.monitor_mouse(mouse, engine)
        {
            return;
        }
        if self.break_dialog_mouse(mouse, engine) {
            return;
        }
        if self.formats.popup.is_some() || self.formats.appearance {
            self.format_mouse(mouse, engine);
            return;
        }
        if self.help || self.palette {
            if mouse.kind == MouseEventKind::Down(event::MouseButton::Left)
                && let Some((_, shortcuts)) =
                    self.help_tab_hits.iter().find(|(r, _)| r.contains(point))
            {
                self.open_help(*shortcuts);
                return;
            }
            if self.help {
                match mouse.kind {
                    MouseEventKind::ScrollDown => {
                        self.help_scroll = self.help_scroll.saturating_add(3)
                    }
                    MouseEventKind::ScrollUp => {
                        self.help_scroll = self.help_scroll.saturating_sub(3)
                    }
                    _ => {}
                }
                return;
            }
        }
        if !self.help && !self.palette && !self.sources.list_open && self.search_mouse(mouse) {
            return;
        }
        if !self.help && !self.palette && self.completion.area.contains(point) {
            match mouse.kind {
                MouseEventKind::Down(event::MouseButton::Left) => {
                    if let Some((_, index)) = self
                        .completion
                        .hits
                        .iter()
                        .find(|(rect, _)| rect.contains(point))
                    {
                        self.completion.selected = *index;
                        self.accept_completion();
                    }
                }
                MouseEventKind::ScrollDown => {
                    self.completion.selected = (self.completion.selected + 1)
                        .min(self.completion.items.len().saturating_sub(1));
                }
                MouseEventKind::ScrollUp => {
                    self.completion.selected = self.completion.selected.saturating_sub(1)
                }
                _ => {}
            }
            return;
        }
        if !self.help && !self.palette && !self.sources.list_open {
            if self.source_text_mouse(mouse, engine) {
                return;
            }
            // A source context menu can extend across the split beneath it.
            if self.splits.press(mouse) {
                self.scroll_drag = None;
                return;
            }
            if self.break_panel_mouse(mouse, engine) {
                return;
            }
            if mouse.kind == MouseEventKind::Down(event::MouseButton::Left)
                && let Some((_, index)) = self.core_hits.iter().find(|(r, _)| r.contains(point))
            {
                self.submit(engine, method::SELECT_CORE, json!({"index":index}));
                return;
            }
            if self.watch_mouse(mouse, engine) {
                return;
            }
            if self.register_mouse(mouse, engine) {
                return;
            }
            if self.format_mouse(mouse, engine) {
                return;
            }
            let hit = self
                .action_hits
                .iter()
                .map(|(r, _)| *r)
                .chain(self.pane_hits.iter().map(|(r, _)| *r))
                .find(|r| r.contains(point));
            if mouse.kind == MouseEventKind::Moved {
                if hit != self.fx.hover.map(|(r, _)| r) {
                    self.fx.hover = hit.map(|r| (r, Instant::now()));
                    self.fx.trigger("hover", 250);
                }
            } else if mouse.kind == MouseEventKind::Down(event::MouseButton::Left) {
                self.fx.pressed = hit;
                self.fx.trigger("press", 180);
            }
        }
        if !self.help && !self.palette && !self.sources.list_open && self.console_mouse(mouse) {
            return;
        }
        if self.source_tabs_mouse(mouse) {
            return;
        }
        if self.palette {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    let commands = self.palette_commands();
                    let at = commands.iter().position(|&i| i == self.palette_index);
                    if let Some(&next) = at.and_then(|at| commands.get(at + 1)) {
                        self.palette_index = next;
                    }
                }
                MouseEventKind::ScrollUp => {
                    let commands = self.palette_commands();
                    let at = commands.iter().position(|&i| i == self.palette_index);
                    if let Some(&previous) = at.filter(|&at| at > 0).map(|at| &commands[at - 1]) {
                        self.palette_index = previous;
                    }
                }
                MouseEventKind::Down(event::MouseButton::Left) => {
                    if let Some((_, index)) = self
                        .palette_hits
                        .iter()
                        .find(|(rect, _)| rect.contains(point))
                    {
                        self.palette_index = *index;
                        self.activate_palette(engine);
                    }
                }
                _ => {}
            }
            return;
        }
        match mouse.kind {
            MouseEventKind::Up(event::MouseButton::Left) => self.scroll_drag = None,
            MouseEventKind::Drag(event::MouseButton::Left) => {
                if let Some((pane, offset)) = self.scroll_drag {
                    self.drag_scrollbar(pane, mouse.row, offset);
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let delta = if mouse.kind == MouseEventKind::ScrollDown {
                    3
                } else {
                    -3
                };
                if let Some(pane) = (0..PANES.len()).find(|&pane| {
                    self.view_rects[pane].contains(point) || self.scrollbars[pane].contains(point)
                }) {
                    self.select_pane(pane);
                    let top = if pane == pane::SOURCE {
                        self.source_top
                    } else {
                        self.view_tops[pane]
                    };
                    self.set_view_top(pane, top.saturating_add_signed(delta));
                }
            }
            MouseEventKind::Down(event::MouseButton::Left) => {
                if self.watch_input_rect.contains(point) {
                    self.focus_input(true);
                    return;
                }
                if self.console_input_rect.contains(point) {
                    self.focus_input(false);
                    return;
                }
                self.editing = false;
                self.watch_editing = false;
                self.completion.invalidate();
                if let Some((_, pane)) =
                    self.pane_hits.iter().find(|(rect, _)| rect.contains(point))
                {
                    self.select_pane(*pane);
                } else if let Some((_, action)) = self
                    .action_hits
                    .iter()
                    .find(|(rect, _)| rect.contains(point))
                {
                    let action = *action;
                    if action == "edit-value"
                        && let Some((_, pane)) = self
                            .write_editor
                            .entry_hits
                            .iter()
                            .find(|(r, _)| r.contains(point))
                    {
                        self.select_pane(*pane);
                    }
                    if self.action_enabled(action) {
                        if action == "commandlist" {
                            self.palette_index = 0;
                            self.open_help(false);
                        } else {
                            self.command(engine, &format!(":{action}"));
                        }
                    }
                } else if let Some(pane) =
                    self.scrollbars.iter().position(|rect| rect.contains(point))
                {
                    self.select_pane(pane);
                    let (top, thumb, _) = self.scrollbar_thumb(pane);
                    let click = mouse.row.saturating_sub(self.scrollbars[pane].y) as usize;
                    let offset = if (top..top + thumb).contains(&click) {
                        click - top
                    } else {
                        thumb / 2
                    } as u16;
                    self.scroll_drag = Some((pane, offset));
                    self.drag_scrollbar(pane, mouse.row, offset);
                } else if let Some(pane) =
                    self.view_rects.iter().position(|rect| rect.contains(point))
                {
                    self.select_pane(pane);
                    let rect = self.view_rects[pane];
                    if pane == pane::SOURCE {
                        self.source_line = (self.source_top
                            + mouse.row.saturating_sub(self.source_rect.y) as usize)
                            .min(self.source.len().saturating_sub(1));
                        if mouse.column
                            < self.source_rect.x
                                + source_text::gutter(self.source.len()).saturating_sub(2)
                        {
                            self.toggle_break(engine);
                        }
                    } else if matches!(
                        pane,
                        pane::WATCH
                            | pane::STACK
                            | pane::REGS
                            | pane::MEMORY
                            | pane::BREAKS
                            | pane::FILES
                            | pane::LOCALS
                            | pane::PERIPHERALS
                    ) {
                        let clicked =
                            self.view_tops[pane] + mouse.row.saturating_sub(rect.y) as usize;
                        if clicked >= self.view_len(pane) {
                            return;
                        }
                        self.selection = clicked;
                        if matches!(pane, pane::STACK | pane::FILES | pane::PERIPHERALS) {
                            self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), engine);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn open_setup(&mut self) {
        if !self.document.is_modified()
            && let Ok(document) = Document::open(&self.document.path)
        {
            self.document = document;
        }
        let mut setup = Setup::new(self.document.clone());
        if !matches!(
            self.snapshot.state.as_str(),
            state::DISCONNECTED | state::FAULT
        ) {
            setup.message =
                "Session remains active while configuring. Start closes it, then connects with these settings."
                    .into();
        }
        self.setup = Some(setup);
    }
}

fn center(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableFocusChange,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}
pub fn run(
    document: Document,
    demo: bool,
    auto_connect: bool,
    initial_error: Option<String>,
) -> Result<(), String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(
            "Interactive mode requires a terminal. Use --headless --stdio for automation.".into(),
        );
    }
    enable_raw_mode().map_err(|e| e.to_string())?;
    let _guard = TerminalGuard;
    #[cfg(windows)]
    let _trace = crate::search_timing::start();
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableFocusChange,
        EnableBracketedPaste
    )
    .map_err(|e| e.to_string())?;
    let bell = crate::wake::Doorbell::for_ui();
    let mut terminal = Terminal::new(screen::Screen::console(&bell)).map_err(|e| e.to_string())?;
    let (mut project, error) = match document.project() {
        Ok(project) => (project, initial_error),
        Err(_) if document.incomplete_builtin() => (Project::default(), initial_error),
        Err(e) => (Project::default(), Some(e)),
    };
    if !document.path.is_file() {
        project.path = None;
    }
    let readiness = project.clone().prepare_workspace();
    let ready = readiness.is_ok();
    let connect_ready = readiness.unwrap_or(false);
    let mut app = App::new(project.clone(), demo);
    app.document = document;
    if !demo && (!auto_connect || !ready || error.is_some()) {
        app.open_setup();
        if let Some(e) = error {
            app.setup.as_mut().unwrap().message = format!("Error: {e}");
        }
    }
    // Input, worker events and timers all wake one bell, so the loop sleeps
    // until something is due instead of polling every 20 ms.
    #[cfg(windows)]
    {
        // Terminal::new already established the initial visible dimensions.
        let area = terminal.get_frame().area();
        terminal.backend_mut().watch_size(
            ratatui::layout::Size::new(area.width, area.height),
            bell.clone(),
        );
    }
    let mut inputs = terminal_input::Inputs::start(bell.clone())?;
    let mut engine = if demo {
        None
    } else {
        Some(coordinator::spawn_with(project.clone(), bell.clone()))
    };
    if !demo && app.setup.is_none() {
        if connect_ready {
            app.submit(engine.as_ref(), method::CONNECT, json!({}));
        } else {
            app.notice = "ELF not built. Use Build, then Reconnect to start debugging.".into();
        }
    }
    const SWITCH_QUIT: u64 = u64::MAX - 1;
    let mut pending_launch: Option<Launch> = None;
    let mut switch_error = None;
    let mut dirty = true;
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let mut deferred = false;
    let mut queued_event = None;
    let mut held_read = false;
    let mut last_task_clock = Instant::now();
    let mut settle_at: Option<Instant> = None;
    'ui: loop {
        if app.demo && app.quitting {
            break 'ui;
        }
        let mut worker_exited = false;
        // Set while a source may still hold queued work: loop, don't sleep.
        let mut backlog = false;
        if let Some(engine) = &engine {
            backlog = true;
            for _ in 0..128 {
                match queued_event
                    .take()
                    .map_or_else(|| engine.events.try_recv(), Ok)
                {
                    Ok(event) => {
                        if let Event::Response {
                            id,
                            ok: false,
                            error,
                            ..
                        } = &event
                            && *id == SWITCH_QUIT
                        {
                            switch_error = error.clone();
                        }
                        if matches!(event, Event::Exit) {
                            // Quit can cancel queued worker commands. The old project's
                            // writer is now stopped, including during a workspace switch.
                            app.finish_register_saves()?;
                        }
                        if matches!(event, Event::Exit) && pending_launch.is_some() && !app.quitting
                        {
                            worker_exited = true;
                            break;
                        }
                        let repaint = app.event_needs_frame(&event);
                        if app.update(event) {
                            if app.snapshot.state == state::FAULT
                                || app.snapshot.cores.iter().any(|c| c.state == state::FAULT)
                            {
                                return Err(
                                    "Session ended with errors; target state must be checked"
                                        .into(),
                                );
                            }
                            break 'ui;
                        }
                        dirty |= repaint;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        backlog = false;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        return Err("Debug session worker exited unexpectedly".into());
                    }
                }
            }
        }
        if worker_exited {
            engine.take();
            let mut launch = pending_launch.take().unwrap();
            let prepared = (|| -> Result<Project, String> {
                if let Some(e) = switch_error.take() {
                    return Err(e);
                }
                launch.document.save()?;
                let mut project = launch.document.project()?;
                project.prepare_workspace()?;
                Ok(project)
            })();
            match prepared {
                Ok(project) => {
                    app.switch_project(project.clone(), launch.document);
                    let connect_ready = project.clone().prepare_workspace().unwrap_or(false);
                    engine = Some(coordinator::spawn_with(project, bell.clone()));
                    if connect_ready {
                        app.submit(engine.as_ref(), method::CONNECT, json!({}));
                    } else {
                        app.notice =
                            "ELF not built. Use Build, then Reconnect to start debugging.".into();
                    }
                }
                Err(e) => {
                    if let Some(setup) = &mut app.setup {
                        setup.pending = false;
                        setup.message = format!("Error: {e}");
                    }
                    engine = Some(coordinator::spawn_with(app.project.clone(), bell.clone()));
                }
            }
            dirty = true;
        }
        if let Some(launch) = app.launch.take() {
            if let Some(engine) = &engine {
                engine.send(Request::new(SWITCH_QUIT, method::QUIT, json!({})))?;
                pending_launch = Some(launch);
            } else if let Some(setup) = &mut app.setup {
                setup.pending = false;
                setup.message = "DEMO: restart without --demo to connect a debugger.".into();
            }
        }
        if app.ensure_symbol_search(engine.as_ref()) {
            dirty = true;
        }
        if app.setup.as_mut().is_some_and(Setup::tick) {
            dirty = true;
        }
        if app.peripherals.poll() {
            dirty = true;
        }
        if app.ensure_completion(engine.as_ref()) {
            dirty = true;
        }
        // If scheduling took us past a search deadline, consume an already
        // queued replacement filter first. The bounded input pass forces
        // an immediate retry; do not move the read or preference deadline.
        let mut next_input = inputs.try_recv().ok();
        let queued_key = match &next_input {
            Some((Ok(Input::Key(key)), _)) => Some(key),
            _ => None,
        };
        held_read = app.hold_search_read(queued_key, held_read);
        if !held_read {
            app.register_updates.release_read(Instant::now());
        }
        if !held_read && app.ensure_visible_data(engine.as_ref()) {
            dirty = true;
        }
        app.flush_register_saves(engine.as_ref(), Instant::now());
        if app.ensure_memory_dump(engine.as_ref()) {
            dirty = true;
        }
        if app.ensure_monitors(engine.as_ref()) {
            dirty = true;
        }
        let active = app.setup.is_none()
            && (!app.pending_commands.is_empty()
                || app.pending_view.is_some()
                || app.snapshot.state == state::RUNNING);
        if app.fx.tick(app.project.ui.animations, active) {
            if !dirty {
                crate::search_timing::mark("effect_tick");
            }
            dirty = true;
        }
        // Elapsed task time is real information, also updated with decoration disabled.
        if app.fx.focused
            && app.pending_task.is_some()
            && last_task_clock.elapsed() >= Duration::from_secs(1)
        {
            last_task_clock = Instant::now();
            dirty = true;
        }
        // One frame after pointer motion settles: a safety net for any state a
        // move changed outside the hover areas recorded while drawing.
        if settle_at.is_some_and(|at| Instant::now() >= at) {
            dirty = true;
        }
        // Input may have arrived while reconciling the current snapshot.
        if next_input.is_none() {
            next_input = inputs.try_recv().ok();
        }
        #[cfg(windows)]
        if terminal.backend_mut().poll_size() {
            if let Some(setup) = &mut app.setup {
                setup.clear_hover();
            }
            dirty = true;
        }
        let now = Instant::now();
        let draw_at = app.register_draw_at(last_draw + FRAME_INTERVAL, now, next_input.is_some());
        // An overdue frame can belong to the previous filter even when
        // the next Find is already waiting. Drain at most one input batch
        // before it. Consuming the peeked key guarantees an immediate loop.
        // A pending busy indicator can share its write with the result.
        // Otherwise wait for the writer's signal without polling an expired
        // draw time. Continue servicing input, deadlines and engine events.
        let kind = if dirty {
            app.search_frame_kind()
        } else {
            screen::FrameKind::Normal
        };
        let output_ready = terminal
            .backend_mut()
            .ready(dirty, kind)
            .map_err(|e| e.to_string())?;
        let due = dirty && output_ready && now >= draw_at;
        // The worker can complete while we reconcile a snapshot or prepare
        // this frame. Before a blocking busy-frame flush, check once more.
        // Always drain in FIFO order at the top of the next pass. Never skip
        // a peeked input or defer twice in a row under a stream of events.
        if due
            && !deferred
            && !backlog
            && next_input.is_none()
            && kind == screen::FrameKind::SearchBusy
            && let Some(engine) = &engine
            && let Ok(event) = engine.events.try_recv()
        {
            queued_event = Some(event);
            deferred = true;
            crate::search_timing::mark("defer_busy");
            bell.begin_drain();
            continue;
        }
        deferred = due
            && !deferred
            && match &next_input {
                Some((Ok(Input::Key(key)), _)) => app.queued_search_key(key),
                #[cfg(windows)]
                Some((Ok(Input::Resize(_, _)), _)) => true,
                _ => false,
            };
        if deferred {
            crate::search_timing::mark("defer");
        } else if due {
            crate::search_timing::mark("paint");
            terminal
                .draw(|f| backlog |= app.draw_frame(f))
                .map_err(|e| e.to_string())?;
            crate::search_timing::mark("paint_done");
            app.register_view.finish_search_frame();
            dirty = false;
            settle_at = None;
            last_draw = Instant::now();
        }
        // Consume queued Find edits together instead of repainting partial
        // filters. Bound the batch so worker events and timers still run.
        for _ in 0..128 {
            let (input, queued) = match next_input
                .take()
                .map(Ok)
                .unwrap_or_else(|| inputs.try_recv())
            {
                Ok(input) => input,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err("Terminal input reader stopped".into());
                }
            };
            backlog = true;
            inputs.mark_dequeue();
            let input = input?;
            app.register_view
                .before_search_input(matches!(input, Input::Key(_)));
            match input {
                Input::Key(key) => {
                    let editing = app.register_view.searching;
                    if app.key(key, engine.as_ref()) {
                        break 'ui;
                    }
                    app.register_view.after_search_key(editing, queued);
                    dirty = true;
                    if !app.quitting
                        && (app.register_view.searching
                            || (app.register_updates.settling()
                                && matches!(key.code, KeyCode::Enter | KeyCode::Home)))
                    {
                        continue;
                    }
                }
                Input::Resize(width, height) => {
                    app.splits.cancel();
                    #[cfg(windows)]
                    terminal.backend_mut().resized(width, height);
                    #[cfg(not(windows))]
                    let _ = (width, height);
                    if let Some(setup) = &mut app.setup {
                        setup.clear_hover();
                    }
                    dirty = true;
                }
                Input::FocusLost => {
                    app.splits.cancel();
                    app.fx.focus(false);
                    if let Some(setup) = &mut app.setup {
                        setup.clear_hover();
                    }
                    dirty = true;
                }
                Input::FocusGained => {
                    app.fx.focus(true);
                    if let Some(setup) = &mut app.setup {
                        setup.invalidate_preview();
                    }
                    dirty = true;
                }
                Input::Paste(text) => {
                    if let Some(setup) = &mut app.setup {
                        setup.paste(&text);
                        dirty = true;
                    } else if app.write_paste(&text) || app.memory_paste(&text) {
                        dirty = true;
                    } else if app.breaks.modal() {
                        app.break_paste(&text);
                        dirty = true;
                    } else if app.search_paste(&text) {
                        dirty = true;
                    } else if app.sources.list_open {
                        app.sources
                            .query
                            .extend(text.chars().filter(|c| !c.is_control()));
                        app.sources.list_index = 0;
                        dirty = true;
                    } else if app.watch_editing {
                        app.watch_input
                            .extend(text.chars().filter(|c| !c.is_control()));
                        dirty = true;
                    } else if app.editing {
                        app.input.extend(text.chars().filter(|c| !c.is_control()));
                        dirty = true;
                    }
                }
                Input::Mouse(mouse) => {
                    let pointer = app.pointer;
                    let hover = app.fx.hover.map(|(r, _)| r);
                    app.mouse(mouse, engine.as_ref());
                    // Moving across text or within one control changes nothing
                    // drawn: skip the frame instead of redrawing at up to 40 FPS.
                    if mouse.kind == MouseEventKind::Moved
                        && app.setup.is_none()
                        && hover == app.fx.hover.map(|(r, _)| r)
                        && app.hover_unchanged(pointer)
                    {
                        settle_at = Some(Instant::now() + Duration::from_millis(150));
                    } else {
                        dirty = true;
                    }
                }
            }
            break;
        }
        if backlog {
            bell.begin_drain();
        } else {
            let mut deadline = app.next_deadline();
            let mut sooner = |at: Instant| deadline = Some(deadline.map_or(at, |d| d.min(at)));
            if let Some(at) = app.register_updates.wait_deadline() {
                sooner(at);
            }
            if dirty && output_ready {
                sooner(draw_at);
            }
            // A passed settle time has already marked the frame dirty above.
            if let Some(at) = settle_at.filter(|&at| at > Instant::now()) {
                sooner(at);
            }
            if app.fx.focused && app.pending_task.is_some() {
                sooner(last_task_clock + Duration::from_secs(1));
            }
            if let Some(at) = app.fx.next_tick(app.project.ui.animations, active) {
                sooner(at);
            }
            crate::search_timing::mark("wait");
            let signalled = match deadline {
                Some(at) if app.register_read_deadline() == Some(at) => bell.wait_for_read(at),
                _ => bell.wait(deadline),
            };
            crate::search_timing::mark(if signalled { "wake" } else { "timeout" });
        }
    }
    // Observe even the last queued failure before the console is restored.
    terminal.backend_mut().finish().map_err(|e| e.to_string())
}
pub fn snapshot(path: &Path) -> Result<(), String> {
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).map_err(|e| e.to_string())?;
    let mut app = App::new(Project::default(), true);
    terminal
        .draw(|f| draw(f, &mut app))
        .map_err(|e| e.to_string())?;
    let b = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..36 {
        for x in 0..120 {
            text.push_str(b[(x, y)].symbol());
        }
        text.push('\n');
    }
    fs::write(path, text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmed_preference_write_retires_without_an_empty_frame() {
        let mut app = App::new(Project::default(), false);
        let reply = |id, ok, saved| Event::Response {
            id,
            ok,
            result: json!({"saved": saved}),
            error: (!ok).then(|| "denied".into()),
        };
        app.formats.pending_save.extend([4, 5, 6, 7]);
        let initial = app.notice.clone();
        assert!(app.event_needs_frame(&reply(3, true, true)));
        assert!(!app.event_needs_frame(&reply(4, true, true)));
        assert!(!app.update(reply(4, true, true)));
        assert!(!app.formats.pending_save.contains(&4));
        assert!(app.event_needs_frame(&reply(4, true, true)));
        assert_eq!(app.notice, initial);
        assert!(app.event_needs_frame(&reply(5, true, false)));
        assert!(!app.update(reply(5, true, false)));
        assert!(app.notice.contains("session only"));
        assert!(app.event_needs_frame(&reply(6, false, false)));
        assert!(!app.update(reply(6, false, false)));
        assert!(app.notice.contains("denied"));
        assert!(app.event_needs_frame(&Event::Response {
            id: 7,
            ok: true,
            result: json!({}),
            error: None
        }));
    }

    #[test]
    fn diagnostic_log_updates_history_without_repainting_a_hidden_log() {
        let mut app = App::new(Project::default(), false);
        let log = |channel: &str| Event::Log {
            channel: channel.into(),
            text: "sample".into(),
            timestamp: String::new(),
            elapsed_ms: 0,
        };
        assert!(!app.event_needs_frame(&log("diagnostic")));
        let mut lines = log("server");
        if let Event::Log { text, .. } = &mut lines {
            text.push_str("\nsecond line\n");
        }
        assert!(!app.event_needs_frame(&lines));
        let before = app.console.len();
        assert!(!app.update(lines));
        assert_eq!(app.console.len(), before);
        let console = app.console.len();
        assert!(!app.update(log("diagnostic")));
        assert!(app.logs.back().unwrap().contains("sample"));
        assert_eq!(app.console.len(), console);
        assert!(app.event_needs_frame(&log("server-stderr")));
        assert!(app.event_needs_frame(&log("progress")));
        assert!(app.event_needs_frame(&Event::Exit));
        app.main_pane = pane::LOG;
        assert!(app.event_needs_frame(&log("server")));
        assert!(app.event_needs_frame(&log("diagnostic")));
        assert!(!app.event_needs_frame(&log("mi>")));
    }

    #[test]
    fn setup_exit_button_uses_normal_quit_without_starting_a_session() {
        for state in [state::DISCONNECTED, state::RUNNING] {
            let (engine, requests) = session::test_channel();
            let mut app = App::new(Project::default(), false);
            app.snapshot.state = state.into();
            app.open_setup();
            let text = render(&mut app, 80, 24);
            let (row, line) = text
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains(" Back ") && line.contains(" Exit "))
                .unwrap();
            let column = line.find("Exit").unwrap();
            let column = unicode_width::UnicodeWidthStr::width(&line[..column]) as u16;
            mouse_at(
                &mut app,
                MouseEventKind::Down(event::MouseButton::Left),
                column,
                row as u16,
                Some(&engine),
            );
            assert_eq!(requests.try_recv().unwrap().method, method::QUIT);
            assert!(requests.try_recv().is_err());
            assert!(app.quitting);
            assert!(app.launch.is_none());
        }
    }
    #[test]
    fn visible_setup_button_returns_without_quitting_and_keeps_the_draft() {
        let (engine, requests) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        a.snapshot.state = state::RUNNING.into();
        let text = render(&mut a, 80, 24);
        assert!(text.contains("← Setup"));
        let hit = a
            .action_hits
            .iter()
            .find(|(_, action)| *action == "setup")
            .unwrap()
            .0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            hit.x,
            hit.y,
            Some(&engine),
        );
        assert!(a.setup.is_some());
        assert!(!a.quitting);
        assert!(requests.try_recv().is_err());
        a.setup
            .as_mut()
            .unwrap()
            .document
            .set("target", "endpoint", "localhost:4444".into());
        a.key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(a.setup.is_none());
        assert_eq!(a.snapshot.state, state::RUNNING);
        a.open_setup();
        assert_eq!(
            a.setup
                .as_ref()
                .unwrap()
                .document
                .project()
                .unwrap()
                .target
                .endpoint,
            "localhost:4444"
        );
        assert!(requests.try_recv().is_err());
    }
    #[test]
    fn elf_path_changes_only_after_success_and_failed_requests_keep_old_path() {
        let mut a = App::new(Project::default(), false);
        a.project.program.elf = "old.elf".into();
        let (engine, requests) = crate::session::test_channel();
        a.command(Some(&engine), ":elf wrong.elf");
        let request = requests.try_recv().unwrap();
        assert_eq!(a.project.program.elf, PathBuf::from("old.elf"));
        a.command(Some(&engine), ":elf concurrent.elf");
        assert!(requests.try_recv().is_err());
        a.update(Event::Response {
            id: request.id,
            ok: false,
            result: Value::Null,
            error: Some("Use F2 Setup".into()),
        });
        assert_eq!(a.project.program.elf, PathBuf::from("old.elf"));
        a.command(Some(&engine), ":elf new.elf");
        let request = requests.try_recv().unwrap();
        a.update(Event::Response {
            id: request.id,
            ok: true,
            result: json!({"elf":"new.elf"}),
            error: None,
        });
        assert_eq!(a.project.program.elf, PathBuf::from("new.elf"));
        drop(requests);
        a.command(Some(&engine), ":elf unavailable.elf");
        assert!(a.pending_elf.is_none());
        assert_eq!(a.project.program.elf, PathBuf::from("new.elf"));
    }
    #[test]
    fn core_switch_refreshes_header_and_clears_inspector_caches() {
        let mut a = App::new(Project::default(), true);
        a.view_stamps.fill(Some("old-core".into()));
        let mut snapshot = a.snapshot.clone();
        let core = crate::session::CoreStatus {
            index: 1,
            name: "cpu1".into(),
            endpoint: "localhost:3334".into(),
            state: state::STOPPED.into(),
        };
        snapshot.core = Some(core.clone());
        snapshot.cores = vec![
            crate::session::CoreStatus {
                index: 0,
                name: "cpu0".into(),
                endpoint: "localhost:3333".into(),
                state: state::RUNNING.into(),
            },
            core,
        ];
        let before = a.view_stamp();
        a.update(Event::Snapshot {
            snapshot: Box::new(snapshot),
        });
        assert_ne!(a.view_stamp(), before);
        assert!(a.view_stamps.iter().all(Option::is_none));
        assert_eq!(a.core_info, Some(("cpu1".into(), 1, 2)));
        let text = render(&mut a, 160, 45);
        assert!(text.contains("localhost:3334"));
        assert!(text.contains("cpu1"));
        a.update(Event::Snapshot {
            snapshot: Box::default(),
        });
        assert!(a.core_info.is_none());
    }
    #[test]
    fn project_switch_resets_project_state_and_keeps_terminal_session() {
        let mut a = App::new(Project::default(), false);
        a.log("[ui] before the switch".into());
        a.history.push("info registers".into());
        a.input = "p counter".into();
        a.next_id = 41;
        a.zoom = true;
        a.fx.focused = false;
        a.notice = "Launching".into();
        a.snapshot.state = state::STOPPED.into();
        a.snapshot.watches = vec![Variable {
            name: "counter".into(),
            value: "1".into(),
            ..Default::default()
        }];
        a.source = vec!["int main(void) {}".into()];
        a.source_file = "old/main.c".into();
        a.pane = pane::WATCH;
        a.side_pane = pane::PERIPHERALS;
        a.selections[pane::WATCH] = 3;
        a.view_tops[pane::LOG] = 5;
        a.watch_editing = true;
        a.watch_input = "old_draft".into();
        a.pending_commands.insert(7);
        a.pending_task = Some(8);
        a.setup = Some(Setup::new(a.document.clone()));
        a.source_keys
            .get_mut()
            .insert("old/main.c".into(), "old/main.c".into());
        let logs = a.logs.clone();
        let console = a.console.clone();
        let mut project = Project::default();
        project.ui.animations = crate::config::Motion::Off;
        let document = Document::empty(PathBuf::from("next/debug.toml"));
        a.switch_project(project, document);
        assert_eq!(a.document.path, PathBuf::from("next/debug.toml"));
        assert_eq!(a.fx.mode, crate::config::Motion::Off);
        // Terminal session.
        assert_eq!(a.logs, logs);
        assert_eq!(a.console, console);
        assert_eq!(a.history, ["info registers"]);
        assert_eq!(a.input, "p counter");
        assert_eq!(a.next_id, 41);
        assert!(a.zoom);
        assert!(!a.fx.focused);
        assert_eq!(a.notice, "Launching");
        // Project and debugger session.
        assert!(a.setup.is_none());
        assert_eq!(a.snapshot.state, state::DISCONNECTED);
        assert!(a.snapshot.watches.is_empty());
        assert!(a.source.is_empty() && a.source_file.is_empty());
        assert_eq!(
            (a.pane, a.main_pane, a.side_pane),
            (pane::SOURCE, pane::SOURCE, pane::REGS)
        );
        assert_eq!(a.variable_pane, pane::WATCH);
        assert!(a.selections.iter().chain(&a.view_tops).all(|&v| v == 0));
        assert!(!a.watch_editing && a.watch_input.is_empty());
        assert!(a.pending_commands.is_empty() && a.pending_task.is_none());
        assert!(a.source_keys.get_mut().is_empty());
        assert!(a.log_follow);
    }
    fn render(a: &mut App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, a)).unwrap();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }
    fn mouse_at(a: &mut App, kind: MouseEventKind, x: u16, y: u16, engine: Option<&EngineHandle>) {
        a.mouse(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            engine,
        );
    }
    #[test]
    fn command_palette_filters_as_you_type_and_runs_the_selected_match() {
        let (engine, requests) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        a.snapshot.state = state::STOPPED.into();
        let key = |a: &mut App, code| a.key(KeyEvent::new(code, KeyModifiers::NONE), Some(&engine));
        a.key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            Some(&engine),
        );
        assert!(a.palette);
        for ch in "fin".chars() {
            key(&mut a, KeyCode::Char(ch));
        }
        let text = render(&mut a, 120, 36);
        assert!(text.contains("Filter: fin"), "{text}");
        assert!(text.contains("finish") && text.contains("find TEXT"));
        assert!(!text.contains("download"));
        assert_eq!(COMMANDS[a.palette_index], "finish");
        key(&mut a, KeyCode::Down);
        assert_eq!(COMMANDS[a.palette_index], "find TEXT");
        key(&mut a, KeyCode::Up);
        key(&mut a, KeyCode::Enter);
        assert!(!a.palette);
        assert_eq!(requests.try_recv().unwrap().method, method::FINISH);
        a.open_help(false);
        assert!(a.palette_query.is_empty(), "reopening starts unfiltered");
        for ch in "zzq".chars() {
            key(&mut a, KeyCode::Char(ch));
        }
        assert!(render(&mut a, 120, 36).contains("No command matches"));
        key(&mut a, KeyCode::Enter);
        assert!(a.palette && requests.try_recv().is_err());
        key(&mut a, KeyCode::Backspace);
        assert_eq!(a.palette_query, "zz");
    }
    #[test]
    fn short_wide_and_tall_narrow_terminals_keep_source_and_variables_visible() {
        let mut a = App::new(Project::default(), true);
        // An editor's bottom panel: Source, inspector and Watch side by side.
        render(&mut a, 200, 20);
        assert!(a.source_rect.height > 0 && a.side_rect.height > 0);
        assert!(a.view_rects[pane::WATCH].height > 0, "Watch is visible");
        assert!(
            a.view_rects[pane::WATCH].x > a.side_rect.right(),
            "Watch is its own column"
        );
        // An editor's side panel: Source above, Watch below; the inspector
        // replaces Watch below only while it has focus.
        render(&mut a, 80, 44);
        assert!(a.source_rect.height > 0);
        assert!(
            a.view_rects[pane::WATCH].y > a.source_rect.bottom(),
            "Watch sits below Source"
        );
        a.select_pane(pane::REGS);
        render(&mut a, 80, 44);
        assert!(a.source_rect.height > 0, "Source stays visible");
        assert!(a.side_rect.y > a.source_rect.bottom() && a.view_rects[pane::WATCH].height == 0);
        // Ordinary sizes keep their layouts.
        a.select_pane(pane::SOURCE);
        render(&mut a, 80, 24);
        assert_eq!(
            a.view_rects[pane::WATCH].height,
            0,
            "80x24 still shows one group"
        );
    }
    #[test]
    fn zoom_fills_the_body_with_the_focused_group_and_alt_keys_jump_to_views() {
        let mut a = App::new(Project::default(), true);
        let key = |a: &mut App, code, modifiers| a.key(KeyEvent::new(code, modifiers), None);
        render(&mut a, 120, 36);
        let normal = a.source_rect;
        assert!(a.side_rect.width > 0);
        key(&mut a, KeyCode::Char('z'), KeyModifiers::NONE);
        render(&mut a, 120, 36);
        assert!(a.source_rect.width > normal.width, "Source fills the body");
        assert_eq!(a.side_rect.width, 0, "the inspector is hidden while zoomed");
        key(&mut a, KeyCode::Char('0'), KeyModifiers::ALT);
        assert_eq!(a.pane, pane::WATCH, "Alt+0 focuses Watch");
        render(&mut a, 120, 36);
        assert_eq!(a.source_rect.width, 0, "the zoomed body follows focus");
        assert!(a.view_rects[pane::WATCH].width > normal.width);
        key(&mut a, KeyCode::Char('z'), KeyModifiers::NONE);
        render(&mut a, 120, 36);
        assert!(a.side_rect.width > 0 && a.source_rect.width > 0);
        for (ch, pane) in [
            ('1', pane::SOURCE),
            ('2', pane::ASM),
            ('4', pane::LOG),
            ('5', pane::REGS),
            ('9', pane::BREAKS),
            ('-', pane::LOCALS),
        ] {
            key(&mut a, KeyCode::Char(ch), KeyModifiers::ALT);
            assert_eq!(a.pane, pane, "Alt+{ch}");
        }
        a.command(None, ":zoom");
        assert!(a.zoom);
    }
    #[test]
    fn pointer_moves_redraw_only_when_a_drawn_hover_state_changes() {
        let mut a = App::new(Project::default(), true);
        a.snapshot.state = state::STOPPED.into();
        render(&mut a, 120, 36);
        let text = a.source_rect;
        let (x, y) = (text.x + text.width / 2, text.y + 2);
        mouse_at(&mut a, MouseEventKind::Moved, x, y, None);
        render(&mut a, 120, 36);
        let before = a.pointer;
        mouse_at(&mut a, MouseEventKind::Moved, x + 3, y + 1, None);
        assert!(
            a.hover_unchanged(before),
            "moving over source text draws nothing new"
        );
        let button = a
            .action_hits
            .iter()
            .find(|(_, command)| *command == "continue")
            .unwrap()
            .0;
        mouse_at(&mut a, MouseEventKind::Moved, button.x, button.y, None);
        assert!(
            !a.hover_unchanged(before),
            "entering a button changes its style"
        );
        render(&mut a, 120, 36);
        let on_button = a.pointer;
        mouse_at(&mut a, MouseEventKind::Moved, button.x + 1, button.y, None);
        assert!(
            a.hover_unchanged(on_button),
            "moving within one button is invisible"
        );
    }
    #[test]
    fn inspector_tabs_keep_source_visible_without_duplicate_stack() {
        let mut a = App::new(Project::default(), true);
        for pane in SIDE_PANES {
            render(&mut a, 160, 45);
            let rect = a.pane_hits.iter().find(|(_, i)| *i == pane).unwrap().0;
            mouse_at(
                &mut a,
                MouseEventKind::Down(event::MouseButton::Left),
                rect.x,
                rect.y,
                None,
            );
            let text = render(&mut a, 160, 45);
            assert_eq!(a.main_pane, pane::SOURCE);
            assert_eq!(a.side_pane, pane);
            assert!(text.contains("counter++;"));
            assert!(!text.contains("Call Stack"));
            assert!(a.side_rect.x > a.source_rect.right());
        }
    }
    #[test]
    fn variable_tabs_are_below_registers_and_keep_independent_focus() {
        let mut a = App::new(Project::default(), true);
        let text = render(&mut a, 160, 45);
        assert!(text.contains(&format!("DebugTUI v{}", env!("CARGO_PKG_VERSION"))));
        let hit = |app: &App, pane| app.pane_hits.iter().find(|(_, id)| *id == pane).unwrap().0;
        let regs = hit(&a, 3);
        assert!(regs.x < hit(&a, 2).x);
        assert!(hit(&a, 1).y > regs.y);
        assert!(hit(&a, 1).x < hit(&a, 9).x);
        assert!(text.contains("12345"));
        let locals = hit(&a, 9);
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            locals.x,
            locals.y,
            None,
        );
        let text = render(&mut a, 160, 45);
        assert!(text.contains("process_items\\n"));
        assert!(!text.contains("12345"));
        assert_eq!(a.side_pane, pane::REGS);
        assert_eq!(a.main_pane, pane::SOURCE);
        assert!(a.view_rects[pane::LOCALS].height > 0);
        assert_eq!(a.view_rects[pane::WATCH].height, 0);
        // A short or narrow terminal must still let Tab reach the variables.
        for (w, h) in [(80, 24), (120, 12)] {
            render(&mut a, w, h);
            assert!(a.view_rects[pane::LOCALS].height > 0);
            assert!(a.console_input_rect.height > 0);
        }
    }
    #[test]
    fn assembly_files_and_log_scrollbars_browse_all_rows_and_remember_position() {
        let mut a = App::new(Project::default(), true);
        a.snapshot.assembly = (0..200).map(|i| format!("instruction-{i:03}")).collect();
        a.snapshot.files = (0..200).map(|i| format!("file-{i:03}.c")).collect();
        a.logs = (0..200).map(|i| format!("log-{i:03}")).collect();
        render(&mut a, 140, 40);
        let source_top = a.source_top;
        for (pane, first, last) in [
            (5, "instruction-000", "instruction-199"),
            (7, "file-000.c", "file-199.c"),
            (8, "log-000", "log-199"),
        ] {
            a.select_pane(pane);
            render(&mut a, 140, 40);
            let bar = a.scrollbars[pane];
            assert_eq!(bar.height, a.view_rects[pane].height);
            assert!(bar.height > 0);
            mouse_at(
                &mut a,
                MouseEventKind::Down(event::MouseButton::Left),
                bar.x,
                bar.y,
                None,
            );
            mouse_at(
                &mut a,
                MouseEventKind::Drag(event::MouseButton::Left),
                bar.x,
                0,
                None,
            );
            assert!(render(&mut a, 140, 40).contains(first));
            mouse_at(
                &mut a,
                MouseEventKind::Drag(event::MouseButton::Left),
                bar.x,
                bar.bottom() + 20,
                None,
            );
            let text = render(&mut a, 140, 40);
            assert!(text.contains(last));
            assert!(!text.contains(first));
            mouse_at(
                &mut a,
                MouseEventKind::Up(event::MouseButton::Left),
                bar.x,
                bar.y,
                None,
            );
            let top = a.view_tops[pane];
            mouse_at(&mut a, MouseEventKind::ScrollUp, bar.x, bar.y, None);
            assert_eq!(a.view_tops[pane], top - 3);
            a.select_pane(pane::SOURCE);
            render(&mut a, 140, 40);
            a.select_pane(pane);
            render(&mut a, 140, 40);
            assert_eq!(a.view_tops[pane], top - 3);
            assert_eq!(a.source_top, source_top); // browsing other views never moves source
        }
        a.select_pane(pane::FILES);
        let text = render(&mut a, 140, 40);
        let rect = a.view_rects[pane::FILES];
        let clicked = a.view_tops[pane::FILES] + 2;
        assert!(text.contains(&format!("file-{clicked:03}.c")));
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            rect.x + 3,
            rect.y + 2,
            None,
        );
        assert_eq!(a.source_file, format!("file-{clicked:03}.c"));
        assert_eq!(a.main_pane, pane::SOURCE);
    }
    #[test]
    fn log_scrollback_stays_put_until_end_resumes_following() {
        let mut a = App::new(Project::default(), true);
        a.logs = (0..1000).map(|i| format!("record-{i:04}")).collect();
        a.select_pane(pane::LOG);
        assert!(render(&mut a, 120, 36).contains("record-0999"));
        a.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE), None);
        assert!(render(&mut a, 120, 36).contains("record-0000"));
        a.move_selection(20);
        let text = render(&mut a, 120, 36);
        assert!(text.contains("record-0020"));
        a.log("record-1000".into());
        assert!(render(&mut a, 120, 36).contains("record-0020"));
        assert!(!a.log_follow);
        a.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), None);
        a.log("record-1001".into());
        assert!(render(&mut a, 120, 36).contains("record-1001"));
        assert!(a.log_follow);
    }
    #[test]
    fn console_input_click_submit_history_and_debug_shortcuts() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        a.snapshot.state = state::STOPPED.into();
        assert!(render(&mut a, 120, 36).contains("gdb>"));
        let input = a.console_input_rect;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            input.x + 8,
            input.y,
            Some(&engine),
        );
        for ch in "p/x counter".chars() {
            a.key(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                Some(&engine),
            );
        }
        a.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        let request = commands.try_recv().unwrap();
        assert_eq!(request.method, method::CONSOLE);
        assert_eq!(request.params["command"], "p/x counter");
        assert!(a.editing);
        assert!(a.input.is_empty());
        for ch in ":watch counter".chars() {
            a.key(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                Some(&engine),
            );
        }
        a.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Some(&engine),
        );
        let request = commands.try_recv().unwrap();
        assert_eq!(request.method, method::WATCH);
        assert_eq!(request.params["expression"], "counter");
        a.key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(a.input, ":watch counter");
        a.key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(a.input, "p/x counter");
        a.key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            Some(&engine),
        );
        a.key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(a.input.is_empty());
        a.key(
            KeyEvent::new(KeyCode::F(10), KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(commands.try_recv().unwrap().method, method::NEXT);
        assert!(a.editing);
        a.input = "中".repeat(150) + " tail";
        assert!(render(&mut a, 80, 24).contains("tail"));
        a.key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(!a.editing);
        assert!(commands.try_recv().is_err());
    }
    #[test]
    fn stop_without_symbols_does_not_keep_previous_source_location() {
        let mut a = App::new(Project::default(), true);
        let mut stopped = a.snapshot.clone();
        stopped.state = state::STOPPED.into();
        stopped.generation += 1;
        stopped.stop_reason = "signal-received".into();
        stopped.frame = Frame {
            address: "0x00006978".into(),
            function: "??".into(),
            ..Default::default()
        };
        a.update(Event::Snapshot {
            snapshot: Box::new(stopped),
        });
        let text = render(&mut a, 160, 40);
        assert!(text.contains("PC 0x00006978"));
        assert!(text.contains("No source location"));
        assert!(!text.contains("counter++;"));
        assert!(!text.contains("sample.c:0"));
        // Browsing another file must not change the displayed stopped location.
        a.source_file = "browsed.c".into();
        a.source = vec!["void browsed(void);".into()];
        let text = render(&mut a, 160, 40);
        assert!(text.contains("void browsed"));
        assert!(text.lines().nth(1).unwrap().contains("PC 0x00006978"));
    }
    #[test]
    fn scrollbar_click_drag_and_wheel_reach_both_ends() {
        let mut a = App::new(Project::default(), true);
        a.source = (0..500).map(|i| format!("line {i}")).collect();
        a.source_top = 0;
        a.source_line = 0;
        render(&mut a, 140, 40);
        let bar = a.scrollbars[pane::SOURCE];
        let max = a.source.len() - a.source_rect.height as usize;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            bar.x,
            bar.y,
            None,
        );
        mouse_at(
            &mut a,
            MouseEventKind::Drag(event::MouseButton::Left),
            bar.x,
            bar.bottom() + 20,
            None,
        );
        assert_eq!(a.source_top, max);
        mouse_at(
            &mut a,
            MouseEventKind::Drag(event::MouseButton::Left),
            bar.x,
            0,
            None,
        );
        assert_eq!(a.source_top, 0);
        mouse_at(
            &mut a,
            MouseEventKind::Up(event::MouseButton::Left),
            bar.x,
            0,
            None,
        );
        assert!(a.scroll_drag.is_none());
        let source = a.source_rect;
        mouse_at(
            &mut a,
            MouseEventKind::ScrollDown,
            source.x + 12,
            source.y,
            None,
        );
        assert_eq!(a.source_top, 3);
        mouse_at(
            &mut a,
            MouseEventKind::ScrollUp,
            source.x + 12,
            source.y,
            None,
        );
        assert_eq!(a.source_top, 0);
        assert!(render(&mut a, 140, 40).contains("line 0"));
    }
    #[test]
    fn toolbar_dispatches_commands_and_palette_is_clickable() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        a.project.actions.restart = vec!["monitor reset".into()];
        a.snapshot.state = state::STOPPED.into();
        render(&mut a, 120, 36);
        for action in [
            "run",
            "continue",
            "restart",
            "reconnect",
            "step",
            "next",
            "finish",
        ] {
            let hit = a
                .action_hits
                .iter()
                .find(|(_, id)| *id == action)
                .unwrap()
                .0;
            mouse_at(
                &mut a,
                MouseEventKind::Down(event::MouseButton::Left),
                hit.x,
                hit.y,
                Some(&engine),
            );
            assert_eq!(commands.try_recv().unwrap().method, action);
        }
        let pause = a
            .action_hits
            .iter()
            .find(|(_, id)| *id == "pause")
            .unwrap()
            .0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            pause.x,
            pause.y,
            Some(&engine),
        );
        assert!(commands.try_recv().is_err());
        a.snapshot.state = state::RUNNING.into();
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            pause.x,
            pause.y,
            Some(&engine),
        );
        assert_eq!(commands.try_recv().unwrap().method, method::PAUSE);
        let hit = a
            .action_hits
            .iter()
            .find(|(_, id)| *id == "commandlist")
            .unwrap()
            .0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            hit.x,
            hit.y,
            Some(&engine),
        );
        assert!(a.palette);
        render(&mut a, 120, 36);
        let index = COMMANDS
            .iter()
            .position(|c| *c == "watch EXPRESSION")
            .unwrap();
        let hit = a.palette_hits.iter().find(|(_, i)| *i == index).unwrap().0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            hit.x,
            hit.y,
            Some(&engine),
        );
        assert!(!a.palette);
        assert!(a.editing);
        assert_eq!(a.input, ":watch ");
    }
    #[test]
    fn exit_button_cancels_worker_once_in_each_state_and_exits_demo() {
        for (w, h) in [(45, 12), (120, 36)] {
            for state in [
                state::DISCONNECTED,
                state::STARTING_GDB,
                state::CONNECTING,
                state::READY,
                state::STOPPED,
                state::RUNNING,
                state::FAULT,
            ] {
                let (engine, commands) = session::test_channel();
                let mut a = App::new(Project::default(), false);
                a.snapshot.state = state.into();
                render(&mut a, w, h);
                let hit = a
                    .action_hits
                    .iter()
                    .find(|(_, id)| *id == "quit")
                    .unwrap()
                    .0;
                mouse_at(
                    &mut a,
                    MouseEventKind::Down(event::MouseButton::Left),
                    hit.x,
                    hit.y,
                    Some(&engine),
                );
                assert_eq!(commands.try_recv().unwrap().method, method::QUIT, "{state}");
                assert!(
                    engine
                        .cancellation
                        .load(std::sync::atomic::Ordering::Relaxed)
                );
                assert!(a.quitting);
                mouse_at(
                    &mut a,
                    MouseEventKind::Down(event::MouseButton::Left),
                    hit.x,
                    hit.y,
                    Some(&engine),
                );
                a.key(
                    KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL),
                    Some(&engine),
                );
                assert!(commands.try_recv().is_err());
                assert!(!a.action_enabled("quit"));
            }
        }
        let mut a = App::new(Project::default(), true);
        render(&mut a, 80, 24);
        let hit = a
            .action_hits
            .iter()
            .find(|(_, id)| *id == "quit")
            .unwrap()
            .0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            hit.x,
            hit.y,
            None,
        );
        assert!(a.quitting);
    }
    #[test]
    fn shortcuts_page_groups_keys_and_scrolls_to_the_last_group() {
        let mut a = App::new(Project::default(), true);
        a.key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE), None);
        assert!(a.help);
        let text = render(&mut a, 120, 36);
        // Keys and their action share a row.
        assert!(
            text.lines()
                .any(|l| l.contains("F10 / F11") && l.contains("Step Over / Step In")),
            "{text}"
        );
        assert!(!text.contains("Connected sessions are released"));
        a.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), None);
        let text = render(&mut a, 120, 36);
        assert!(text.contains("Connected sessions are released"), "{text}");
        let max = a.help_scroll;
        assert!(max > 30, "a fixed 30-line limit hid the end of the page");
        assert!(text.contains(&format!("{}-{}/{}", max + 1, max + 30, max + 30)));
        a.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), None);
        render(&mut a, 120, 36);
        assert_eq!(a.help_scroll, max);
        a.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), None);
        assert_eq!(a.help_scroll, max - 1);
        // Narrow pages put the keys above their action.
        a.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE), None);
        let text = render(&mut a, 45, 16);
        let lines: Vec<&str> = text.lines().collect();
        let row = lines.iter().position(|l| l.contains("F10 / F11")).unwrap();
        assert!(!lines[row].contains("Step Over") && lines[row + 1].contains("Step Over"));
    }
    #[test]
    fn help_tabs_switch_without_dispatching_debug_commands() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        for (w, h) in [(45, 12), (120, 36)] {
            a.open_help(false);
            a.palette_index = COMMANDS.iter().position(|c| *c == "step").unwrap();
            let text = render(&mut a, w, h);
            assert!(text.contains("Commands") && text.contains("Shortcuts"));
            let hit = a
                .help_tab_hits
                .iter()
                .find(|(_, shortcuts)| *shortcuts)
                .unwrap()
                .0;
            mouse_at(
                &mut a,
                MouseEventKind::Down(event::MouseButton::Left),
                hit.x,
                hit.y,
                Some(&engine),
            );
            assert!(a.help && !a.palette);
            a.key(
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                Some(&engine),
            );
            assert!(a.palette && !a.help);
            render(&mut a, w, h);
            let selected = a
                .palette_hits
                .iter()
                .find(|(_, i)| *i == a.palette_index)
                .unwrap()
                .0;
            assert!(selected.bottom() < h);
            a.key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                Some(&engine),
            );
            assert_eq!(commands.try_recv().unwrap().method, method::STEP);
            assert!(commands.try_recv().is_err());
            a.command(Some(&engine), ":help");
            assert!(a.help && !a.palette);
            render(&mut a, w, h);
            let hit = a
                .help_tab_hits
                .iter()
                .find(|(_, shortcuts)| !shortcuts)
                .unwrap()
                .0;
            mouse_at(
                &mut a,
                MouseEventKind::Down(event::MouseButton::Left),
                hit.x,
                hit.y,
                Some(&engine),
            );
            assert!(a.palette && !a.help);
            a.key(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                Some(&engine),
            );
            assert!(!a.palette && !a.help);
            assert!(commands.try_recv().is_err());
        }
    }
    #[test]
    fn project_actions_are_separate_and_gate_tasks_and_download_confirmation() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        assert!(!a.action_enabled("build"));
        assert!(!a.action_enabled("download"));
        a.project.tasks.build = "build.bat".into();
        a.project.tasks.download = "flash.bat".into();
        for (w, h) in [(45, 12), (80, 24), (160, 42)] {
            render(&mut a, w, h);
            let run_row = a
                .action_hits
                .iter()
                .find(|(_, id)| *id == "continue")
                .unwrap()
                .0
                .y;
            for cmd in ["build", "download"] {
                let hit = a.action_hits.iter().find(|(_, id)| *id == cmd).unwrap().0;
                assert!(hit.y < run_row && hit.right() <= w);
                assert!(a.action_enabled(cmd));
            }
        }
        let build = a
            .action_hits
            .iter()
            .find(|(_, id)| *id == "build")
            .unwrap()
            .0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            build.x,
            build.y,
            Some(&engine),
        );
        let request = commands.try_recv().unwrap();
        assert_eq!(request.method, method::BUILD);
        assert!(!a.action_enabled("download"));
        assert!(a.action_enabled("quit"));
        a.submit(Some(&engine), method::BUILD, json!({}));
        assert!(commands.try_recv().is_err());
        a.update(Event::Response {
            id: request.id,
            ok: false,
            result: Value::Null,
            error: Some("Build failed".into()),
        });
        assert!(a.action_enabled("build"));
        let download = a
            .action_hits
            .iter()
            .find(|(_, id)| *id == "download")
            .unwrap()
            .0;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            download.x,
            download.y,
            Some(&engine),
        );
        assert!(commands.try_recv().is_err());
        assert!(a.confirm.is_some());
        a.key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
            Some(&engine),
        );
        assert!(a.confirm.is_none());
        assert!(commands.try_recv().is_err());
        a.submit(Some(&engine), method::DOWNLOAD, json!({}));
        a.key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            Some(&engine),
        );
        assert_eq!(commands.try_recv().unwrap().method, method::DOWNLOAD);
    }
    #[test]
    fn download_progress_waits_for_the_matching_command_result() {
        let mut app = App::new(Project::default(), false);
        app.fx
            .request(&Request::new(42, method::DOWNLOAD, serde_json::Value::Null));
        for percent in [25, 100] {
            app.update(Event::Log {
                channel: "progress".into(),
                text: json!({"percent": percent}).to_string(),
                timestamp: String::new(),
                elapsed_ms: 0,
            });
            let (label, _) = app.fx.task_label(state::DOWNLOADING).unwrap();
            assert!(label.contains(&format!("{percent}%")));
            assert!(label.contains(state::DOWNLOADING));
        }
        app.update(Event::Response {
            id: 41,
            ok: true,
            result: Value::Null,
            error: None,
        });
        let (label, _) = app.fx.task_label(state::DOWNLOADING).unwrap();
        assert!(label.contains(state::DOWNLOADING));
        app.update(Event::Response {
            id: 42,
            ok: false,
            result: Value::Null,
            error: Some("load failed".into()),
        });
        let (label, _) = app.fx.task_label(state::STOPPED).unwrap();
        assert!(label.contains("failed"));
        assert!(!label.contains("completed"));
    }
    #[test]
    fn assembly_loads_on_entry_and_stop_without_repeated_requests() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        a.snapshot.state = state::STOPPED.into();
        a.snapshot.frame.address = "0x08000000".into();
        render(&mut a, 120, 36);
        assert!(!a.ensure_visible_data(Some(&engine)));
        a.select_pane(pane::ASM);
        render(&mut a, 120, 36);
        assert!(a.ensure_visible_data(Some(&engine)));
        let request = commands.try_recv().unwrap();
        assert_eq!(request.method, method::DISASSEMBLE);
        assert_eq!(request.params["address"], "$pc");
        assert!(!a.ensure_visible_data(Some(&engine)));
        a.update(Event::Response {
            id: request.id,
            ok: true,
            result: json!({}),
            error: None,
        });
        assert!(!a.ensure_visible_data(Some(&engine)));
        a.snapshot.generation += 1;
        a.snapshot.frame.address = "0x08000004".into();
        assert!(a.ensure_visible_data(Some(&engine)));
        let request = commands.try_recv().unwrap();
        a.update(Event::Response {
            id: request.id,
            ok: false,
            result: Value::Null,
            error: Some("Cannot access memory".into()),
        });
        assert!(render(&mut a, 120, 36).contains("Cannot access memory"));
        assert!(!a.ensure_visible_data(Some(&engine)));
        a.snapshot.state = state::RUNNING.into();
        a.snapshot.generation += 1;
        assert!(!a.ensure_visible_data(Some(&engine)));
    }
    #[test]
    fn lazy_views_wait_for_reset_to_finish_before_reading_pc() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), false);
        a.project.actions.restart = vec!["monitor reset".into()];
        a.snapshot.state = state::STOPPED.into();
        a.select_pane(pane::ASM);
        render(&mut a, 120, 36);
        a.command(Some(&engine), ":restart");
        let reset = commands.try_recv().unwrap();
        assert!(!a.ensure_visible_data(Some(&engine)));
        a.snapshot.frame.address = "0x08000100".into();
        a.update(Event::Response {
            id: reset.id,
            ok: true,
            result: json!({}),
            error: None,
        });
        assert!(a.ensure_visible_data(Some(&engine)));
        assert_eq!(commands.try_recv().unwrap().method, method::DISASSEMBLE);
        assert!(!a.ensure_visible_data(Some(&engine)));
    }
    #[test]
    fn mouse_selects_sidebar_frame_and_does_not_toggle_source_breakpoint() {
        let (engine, commands) = session::test_channel();
        let mut a = App::new(Project::default(), true);
        a.demo = false;
        a.snapshot.state = state::STOPPED.into();
        a.select_pane(pane::STACK);
        render(&mut a, 140, 40);
        let side = a.side_rect;
        mouse_at(
            &mut a,
            MouseEventKind::Down(event::MouseButton::Left),
            side.x,
            side.y + 1,
            Some(&engine),
        );
        let request = commands.try_recv().unwrap();
        assert_eq!(request.method, method::FRAME);
        assert_eq!(request.params["level"], 1);
        assert_eq!(a.main_pane, pane::SOURCE);
        assert!(commands.try_recv().is_err());
    }
    #[test]
    fn write_layout_previews_when_requested() {
        let Ok(path) = std::env::var("DEBUGTUI_RENDER_DIR") else {
            return;
        };
        fs::create_dir_all(&path).unwrap();
        let mut a = App::new(Project::default(), true);
        for (name, pane, w, h) in [
            ("workspace", 0, 160, 45),
            ("assembly", 5, 120, 36),
            ("stack", 2, 120, 36),
            ("compact", 0, 80, 24),
        ] {
            a.select_pane(pane);
            fs::write(
                Path::new(&path).join(format!("{name}.txt")),
                render(&mut a, w, h),
            )
            .unwrap();
        }
        a.palette = true;
        fs::write(
            Path::new(&path).join("commands.txt"),
            render(&mut a, 120, 36),
        )
        .unwrap();
    }
    #[test]
    fn renders_narrow_and_wide_layouts() {
        for (w, h) in [(45, 12), (80, 24), (120, 36), (180, 50)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut a = App::new(Project::default(), true);
            for pane in 0..PANES.len() {
                a.select_pane(pane);
                t.draw(|f| draw(f, &mut a)).unwrap();
                let text = t
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect::<String>();
                assert!(text.contains("DebugTUI"));
            }
            a.help = true;
            t.draw(|f| draw(f, &mut a)).unwrap();
        }
    }
    #[test]
    fn unicode_input_backspace_and_history() {
        let mut a = App::new(Project::default(), true);
        a.editing = true;
        a.input = "中文x".into();
        a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), None);
        assert_eq!(a.input, "中文");
        a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), None);
        assert!(!a.editing);
    }
    #[test]
    fn server_traffic_does_not_hide_gdb_console_results() {
        let mut a = App::new(Project::default(), false);
        a.log("[gdb] $1 = 0xef4018".into());
        for _ in 0..1100 {
            a.log("[server] Read register 'pc'".into());
        }
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &mut a)).unwrap();
        let rendered = t
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(rendered.contains("$1 = 0xef4018"));
        assert_eq!(a.logs.len(), 1000);
    }
}
