//! Terminal-native visual language. No assets, fonts or rendering dependencies.
use ratatui::{
    Frame,
    layout::{Alignment, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph},
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// `Layout::split` with a per-thread cache. ratatui keeps its own cache behind
/// its default `layout-cache` feature, which this build leaves off, so every
/// uncached split re-runs the constraint solver: hundreds of allocations, and
/// the same few layouts are solved again every frame.
pub trait SplitCached {
    fn split_cached(self, area: Rect) -> Rc<[Rect]>;
}
type Splits = HashMap<(Rect, Layout), Rc<[Rect]>>;
impl SplitCached for Layout {
    fn split_cached(self, area: Rect) -> Rc<[Rect]> {
        thread_local! {
            static SPLITS: RefCell<Splits> = RefCell::new(HashMap::new());
        }
        SPLITS.with_borrow_mut(|splits| {
            let key = (area, self);
            if let Some(rects) = splits.get(&key) {
                return rects.clone();
            }
            // Resizing creates new keys; start over rather than grow forever.
            if splits.len() >= 256 {
                splits.clear();
            }
            let rects = key.1.split(area);
            splits.insert(key, rects.clone());
            rects
        })
    }
}

// Warm charcoal surfaces. Keep a separate hue for program execution so the
// selected row, current instruction and a changed value can coexist.
pub const CANVAS: Color = Color::Rgb(21, 20, 18);
pub const PANEL: Color = Color::Rgb(30, 29, 26);
pub const RAISED: Color = Color::Rgb(42, 40, 35);
pub const HOVER: Color = Color::Rgb(56, 53, 45);
pub const SELECTED: Color = Color::Rgb(76, 56, 29);
pub const BORDER: Color = Color::Rgb(83, 78, 67);
pub const TEXT: Color = Color::Rgb(237, 230, 211);
pub const MUTED: Color = Color::Rgb(192, 183, 163);
pub const DIM: Color = Color::Rgb(154, 147, 130);
pub const ACCENT: Color = Color::Rgb(249, 193, 92);
pub const GREEN: Color = Color::Rgb(116, 218, 178);
pub const AMBER: Color = Color::Rgb(255, 159, 103);
pub const RED: Color = Color::Rgb(255, 130, 116);
pub const VIOLET: Color = Color::Rgb(214, 176, 232);
pub const TYPE: Color = Color::Rgb(135, 207, 197);
pub const STRING: Color = Color::Rgb(187, 211, 128);
pub const COMMENT: Color = Color::Rgb(162, 171, 144);
pub const PC: Color = Color::Rgb(30, 62, 49);
pub const BUTTON: Color = Color::Rgb(48, 46, 40);
pub const BUTTON_HOVER: Color = Color::Rgb(75, 67, 52);
pub const BUTTON_DISABLED: Color = Color::Rgb(36, 35, 31);
pub const BUTTON_EDGE: Color = Color::Rgb(90, 84, 70);

pub fn inverse(color: Color) -> Style {
    Style::default()
        .fg(CANVAS)
        .bg(color)
        .add_modifier(Modifier::BOLD)
}

pub fn base() -> Style {
    Style::default().fg(TEXT).bg(CANVAS)
}
pub fn surface(f: &mut Frame, rect: Rect, color: Color) {
    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default().style(Style::default().fg(TEXT).bg(color)),
        rect,
    );
}
pub fn lines(f: &mut Frame, lines: Vec<Line<'static>>, rect: Rect) {
    for (index, line) in lines.iter().take(rect.height as usize).enumerate() {
        f.buffer_mut().set_style(
            Rect::new(rect.x, rect.y + index as u16, rect.width, 1),
            line.style,
        );
    }
    f.render_widget(Paragraph::new(lines), rect);
}
/// Wrap descriptions by terminal cells, including long paths and CJK text.
pub fn wrapped_lines(lines: Vec<String>, width: usize) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthChar;
    let mut result = vec![];
    for line in lines {
        let mut text = String::new();
        let mut used = 0;
        for c in line.chars() {
            let n = c.width().unwrap_or(0);
            if used + n > width && !text.is_empty() {
                result.push(Line::from(std::mem::take(&mut text)));
                used = 0;
            }
            text.push(c);
            used += n;
        }
        result.push(Line::from(text));
    }
    result
}
pub fn section(title: impl Into<Line<'static>>) -> Block<'static> {
    Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(BORDER))
        .title(title)
        .title_style(Style::default().fg(MUTED))
}
pub fn card(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    Block::bordered()
        .style(Style::default().fg(TEXT).bg(PANEL))
        .border_style(Style::default().fg(if focused { ACCENT } else { BORDER }))
        .title(title)
        .title_style(
            Style::default()
                .fg(if focused { ACCENT } else { TEXT })
                .add_modifier(Modifier::BOLD),
        )
}
pub fn selected(active: bool) -> Style {
    row(active, false)
}
/// Keyboard selection remains visible when the pointer crosses another row.
pub fn row(selected: bool, hovered: bool) -> Style {
    Style::default()
        .fg(if selected { ACCENT } else { TEXT })
        .bg(if selected {
            SELECTED
        } else if hovered {
            HOVER
        } else {
            PANEL
        })
}
pub fn chip(active: bool, hover: bool) -> Style {
    control(true, active, hover, TEXT)
}

pub fn control(enabled: bool, active: bool, hover: bool, tone: Color) -> Style {
    Style::default()
        .fg(if !enabled {
            DIM
        } else if active {
            ACCENT
        } else if hover {
            TEXT
        } else {
            tone
        })
        .bg(if !enabled {
            BUTTON_DISABLED
        } else if active {
            SELECTED
        } else if hover {
            BUTTON_HOVER
        } else {
            BUTTON
        })
        .add_modifier(if enabled && (active || hover) {
            Modifier::BOLD
        } else {
            Modifier::empty()
        })
}

/// A single line of ink even for a tall mouse target. This leaves breathing
/// room between groups without outlining every action with a separate box.
pub fn button(f: &mut Frame, rect: Rect, label: &str, style: Style) {
    if rect.is_empty() {
        return;
    }
    let strip = Rect::new(rect.x, rect.y + (rect.height - 1) / 2, rect.width, 1);
    f.render_widget(
        Paragraph::new(label)
            .alignment(Alignment::Center)
            .style(style),
        strip,
    );
}

/// Pane names retain side markers so navigation is distinct from actions
/// even in a monochrome terminal.
pub fn tab(f: &mut Frame, rect: Rect, label: &str, style: Style) {
    if rect.is_empty() {
        return;
    }
    let strip = Rect::new(rect.x, rect.y + (rect.height - 1) / 2, rect.width, 1);
    let edge = if style.bg == Some(ACCENT) || style.bg == Some(SELECTED) {
        ACCENT
    } else {
        BUTTON_EDGE
    };
    let block = Block::default()
        .borders(Borders::LEFT | Borders::RIGHT)
        .border_style(Style::default().fg(edge));
    let inner = block.inner(strip);
    f.render_widget(block, strip);
    button(f, inner, label, style);
}

/// Dim the actual rendered cells; leave every popup opaque and legible.
pub fn overlay(f: &mut Frame, rect: Rect) {
    let area = f.area();
    for cell in &mut f.buffer_mut().content {
        cell.fg = DIM;
        cell.bg = CANVAS;
        cell.modifier = Modifier::empty();
    }
    let shadow = Rect::new(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        rect.width,
        rect.height,
    )
    .intersection(area);
    surface(f, shadow, Color::Rgb(12, 11, 10));
    surface(f, rect, PANEL);
}

pub fn empty(f: &mut Frame, rect: Rect, title: &str, detail: &str) {
    let y = rect.y + u16::from(rect.height > 4);
    f.render_widget(
        Paragraph::new(vec![
            Line::styled(format!("  ◇  {title}"), Style::default().fg(MUTED)),
            Line::raw(""),
            Line::styled(format!("  {detail}"), Style::default().fg(DIM)),
        ])
        .wrap(ratatui::widgets::Wrap { trim: false }),
        Rect::new(rect.x, y, rect.width, rect.bottom().saturating_sub(y)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn text_and_debug_markers_retain_contrast_on_their_surfaces() {
        fn luminance(color: Color) -> f64 {
            let Color::Rgb(r, g, b) = color else {
                panic!("expected true color")
            };
            let linear = |v: u8| {
                let x = f64::from(v) / 255.0;
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }
        let check = |fg, bg| {
            let (a, b) = (luminance(fg), luminance(bg));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(
                ratio >= 4.5,
                "{fg:?} on {bg:?} has only {ratio:.2}:1 contrast"
            );
        };
        for bg in [PANEL, SELECTED, PC] {
            for fg in [
                TEXT, MUTED, ACCENT, TYPE, VIOLET, AMBER, STRING, COMMENT, GREEN, RED,
            ] {
                check(fg, bg);
            }
        }
        for bg in [PANEL, CANVAS, RAISED, BUTTON_DISABLED] {
            check(DIM, bg);
        }
        check(TEXT, BUTTON_HOVER);
        for bg in [ACCENT, GREEN, RED] {
            check(CANVAS, bg);
        }
    }

    #[test]
    fn button_fill_is_confined_to_middle_row_in_every_state_and_size() {
        for height in [1, 3] {
            for style in [
                control(true, false, false, TEXT),
                control(true, true, false, TEXT),
                control(true, false, true, TEXT),
                control(false, false, false, TEXT),
                control(true, true, false, TEXT).fg(CANVAS).bg(GREEN),
            ] {
                let mut terminal = Terminal::new(TestBackend::new(24, 6)).unwrap();
                let rect = Rect::new(2, 1, 12, height);
                terminal
                    .draw(|frame| {
                        surface(frame, frame.area(), PANEL);
                        button(frame, rect, "Action", style);
                    })
                    .unwrap();
                let buffer = terminal.backend().buffer();
                for y in rect.y..rect.bottom() {
                    for x in rect.x..rect.right() {
                        assert_eq!(
                            buffer[(x, y)].bg,
                            if y == rect.y + height / 2 {
                                style.bg.unwrap()
                            } else {
                                PANEL
                            }
                        );
                    }
                }
            }
        }
    }
}
