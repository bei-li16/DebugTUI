//! Split positions belong to the running workspace. The layout pass publishes
//! exactly the separators that were drawn, including their current travel limits.
use super::*;
use event::MouseButton;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Split {
    Console,
    Columns,
    Variables,
    Stack,
    First,
    Second,
}
use Split::*;

impl Split {
    fn vertical(self) -> bool {
        matches!(self, Columns | First | Second)
    }
}

#[derive(Clone, Copy)]
struct Divider {
    id: Split,
    rect: Rect,
    origin: u16,
    span: u16,
    min: u16,
    max: u16,
}

#[derive(Default)]
pub(super) struct Splitters {
    // Keep the original numerator/denominator, never round a resized position
    // back into the preference. Shrinking a window must not lose its layout.
    positions: [Option<(u16, u16)>; 6],
    before_drag: Option<(u16, u16)>,
    visible: Vec<Divider>,
    held: Option<Divider>,
    area: Rect,
}

impl Splitters {
    pub(super) fn restore(&mut self, other: &Self) {
        self.positions = other.positions;
    }

    pub(super) fn begin(&mut self, area: Rect) {
        if area != self.area {
            self.cancel();
            self.area = area;
        }
        self.visible.clear();
    }

    pub(super) fn cancel(&mut self) {
        self.held = None;
    }

    pub(super) fn captured(&mut self, mouse: MouseEvent) -> bool {
        let Some(d) = self.held else { return false };
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let at = if d.id.vertical() {
                    mouse.column
                } else {
                    mouse.row
                };
                let start = if d.id.vertical() { d.rect.x } else { d.rect.y };
                let pos = at.saturating_sub(d.origin).clamp(d.min, d.max);
                // A plain click must not pin an adaptive default. Use the
                // release coordinate too, even if the terminal coalesced motion.
                self.positions[d.id as usize] = if at == start {
                    self.before_drag
                } else {
                    Some((pos, d.span))
                };
                if matches!(mouse.kind, MouseEventKind::Up(_)) {
                    self.cancel();
                }
                true
            }
            MouseEventKind::Down(_) | MouseEventKind::Moved => {
                self.cancel();
                false
            }
            _ => true,
        }
    }

    pub(super) fn press(&mut self, mouse: MouseEvent) -> bool {
        let MouseEventKind::Down(button) = mouse.kind else {
            return false;
        };
        let point = (mouse.column, mouse.row).into();
        let Some(&d) = self.visible.iter().find(|d| d.rect.contains(point)) else {
            return false;
        };
        match button {
            MouseButton::Left => {
                self.before_drag = self.positions[d.id as usize];
                self.held = Some(d);
            }
            MouseButton::Right => self.positions[d.id as usize] = None,
            _ => return false,
        }
        true
    }

    fn position(&self, id: Split, span: u16, default: u16) -> u16 {
        self.positions[id as usize].map_or(default, |(n, d)| {
            ((u32::from(span) * u32::from(n) + u32::from(d) / 2) / u32::from(d)) as u16
        })
    }

    fn add(&mut self, id: Split, area: Rect, pos: u16, min: u16, max: u16) {
        if min >= max {
            return;
        }
        let (rect, origin, span) = if id.vertical() {
            (
                Rect::new(area.x + pos, area.y, 1, area.height),
                area.x,
                area.width,
            )
        } else {
            (
                Rect::new(area.x, area.y + pos, area.width, 1),
                area.y,
                area.height,
            )
        };
        self.visible.push(Divider {
            id,
            rect,
            origin,
            span,
            min,
            max,
        });
    }

    // Console and Watch own the divider row. Stacked groups have a dedicated
    // gap. Keep titles, input fields and at least one content row visible.
    pub(super) fn rows(
        &mut self,
        id: Split,
        area: Rect,
        default: u16,
        min: u16,
        lower: u16,
    ) -> [Rect; 2] {
        let gap = u16::from(id == Stack);
        let max = area.height.saturating_sub(lower + gap);
        let pos = if min > max {
            default
        } else {
            self.position(id, area.height, default).clamp(min, max)
        };
        self.add(id, area, pos, min, max);
        [
            Rect {
                height: pos,
                ..area
            },
            Rect::new(
                area.x,
                area.y + pos + gap,
                area.width,
                area.height - pos - gap,
            ),
        ]
    }

    pub(super) fn columns(&mut self, area: Rect, default: u16) -> [Rect; 2] {
        let max = area.width - 1 - 31;
        let x = self.position(Columns, area.width, default).clamp(45, max);
        self.add(Columns, area, x, 45, max);
        [
            Rect { width: x, ..area },
            Rect::new(area.x + x + 1, area.y, area.width - x - 1, area.height),
        ]
    }

    pub(super) fn three(&mut self, area: Rect, first: u16, second: u16) -> [Rect; 3] {
        // Only the two neighbours move. In particular the second boundary is
        // relative to the workspace, not to the first one.
        let max = area.width - 1 - 30;
        let right = self
            .position(Second, area.width, second)
            .clamp(45 + 31, max);
        // A reset must yield to the other, explicitly positioned divider.
        let limit = if self.positions[First as usize].is_none() {
            right
        } else {
            max
        };
        let x = self
            .position(First, area.width, first)
            .clamp(45, limit - 31);
        let y = right.max(x + 31);
        self.add(First, area, x, 45, y - 31);
        self.add(Second, area, y, x + 31, max);
        [
            Rect { width: x, ..area },
            Rect::new(area.x + x + 1, area.y, y - x - 1, area.height),
            Rect::new(area.x + y + 1, area.y, area.width - y - 1, area.height),
        ]
    }

    pub(super) fn exclude_latest(&mut self, latest: Rect) {
        if let Some(d) = self.visible.iter_mut().find(|d| d.id == Console) {
            d.rect.width = latest.x.saturating_sub(d.rect.x);
        }
    }
}

pub(super) fn paint(f: &mut UiFrame, a: &App) -> Option<&'static str> {
    let mut hint = None;
    for d in &a.splits.visible {
        let rect = d.rect;
        let over = a.pointer_over(rect);
        let active = a.splits.held.map_or(over, |h| h.id == d.id);
        if active {
            hint = Some(if d.id.vertical() {
                " Drag left/right · Right-click to reset"
            } else {
                " Drag up/down · Right-click to reset"
            });
        }
        let vertical = d.id.vertical();
        let center = if vertical {
            rect.height / 2
        } else if d.id == Console {
            a.splits.area.width / 2
        } else {
            rect.width / 2
        };
        let len = if vertical { rect.height } else { rect.width };
        for i in 0..len {
            let grip = i.abs_diff(center) <= 1;
            if d.id == Console && !grip {
                continue;
            }
            let point = if vertical {
                (rect.x, rect.y + i)
            } else {
                (rect.x + i, rect.y)
            };
            let symbol = match (vertical, grip) {
                (true, true) => "┃",
                (true, false) => "│",
                (false, true) => "━",
                (false, false) => "─",
            };
            let color = if active {
                theme::ACCENT
            } else if grip {
                theme::MUTED
            } else {
                theme::BORDER
            };
            f.buffer_mut()[point].set_symbol(symbol).set_fg(color);
            if vertical && active {
                f.buffer_mut()[point].set_bg(theme::HOVER);
            }
        }
    }
    hint
}
