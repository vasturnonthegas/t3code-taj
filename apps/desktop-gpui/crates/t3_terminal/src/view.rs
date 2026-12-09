//! Draws one session's grid: merged background runs, style runs of text, cursor, scroll thumb.
//! It repaints only when the session notifies (new output, input, resize); the cursor is steady.

use std::cell::Cell as StdCell;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, Font, FontStyle,
    FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Render, Role, ScrollDelta, ScrollEvent, SharedString, StrikethroughStyle,
    TextAlign, TextRun, UnderlineStyle, Window, actions, canvas, div, fill, font, point, px, rgb,
    size,
};
use t3_ui::ActivePalette as _;

use crate::keys::key_input;
use crate::session::TerminalSession;
use crate::vt::{CursorStyle, Rgb, Screen};

actions!(terminal, [Copy, Paste, SelectAll]);

pub const KEY_CONTEXT: &str = "Terminal";
pub const FONT_FAMILY: &str = "Menlo";
pub const FONT_SIZE: Pixels = px(12.);
const LINE_HEIGHT_SCALE: f32 = 1.3;
const PADDING: Pixels = px(8.);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub cell: gpui_kit::Size<Pixels>,
    pub origin: Point<Pixels>,
}

impl Metrics {
    fn cell_at(&self, position: Point<Pixels>, screen: &Screen) -> (u16, u32) {
        let x = ((position.x - self.origin.x) / self.cell.width)
            .floor()
            .max(0.) as u16;
        let y = ((position.y - self.origin.y) / self.cell.height)
            .floor()
            .max(0.) as u32;
        (
            x.min(screen.cols.saturating_sub(1)),
            y.min(u32::from(screen.rows.saturating_sub(1))),
        )
    }
}

pub struct TerminalView {
    session: Entity<TerminalSession>,
    focus: FocusHandle,
    metrics: Rc<StdCell<Option<Metrics>>>,
    selecting: Option<(u16, u32)>,
    scroll_remainder: f32,
}

impl TerminalView {
    pub fn new(session: Entity<TerminalSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            focus: cx.focus_handle(),
            metrics: Rc::default(),
            selecting: None,
            scroll_remainder: 0.,
        }
    }

    pub fn session(&self) -> &Entity<TerminalSession> {
        &self.session
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = key_input(&event.keystroke) else {
            return;
        };
        let handled = self
            .session
            .update(cx, |session, cx| session.key(&input, cx));
        if handled {
            cx.stop_propagation();
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(metrics) = self.metrics.get() else {
            return;
        };
        let cell = self.session.update(cx, |session, cx| {
            let cell = metrics.cell_at(event.position, &session.screen());
            session.clear_selection(cx);
            cell
        });
        self.selecting = Some(cell);
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(anchor), Some(metrics), Some(MouseButton::Left)) =
            (self.selecting, self.metrics.get(), event.pressed_button)
        else {
            return;
        };
        self.session.update(cx, |session, cx| {
            let head = metrics.cell_at(event.position, &session.screen());
            if head != anchor {
                session.select(anchor, head, cx);
            }
        });
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = None;
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line = self
            .metrics
            .get()
            .map_or(px(16.), |metrics| metrics.cell.height);
        let rows = match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y / line,
        } + self.scroll_remainder;
        let whole = rows.trunc();
        self.scroll_remainder = rows - whole;
        if whole == 0. {
            return;
        }
        // Wheel up shows older output: negative viewport delta. Alt screens get arrow keys.
        self.session.update(cx, |session, cx| {
            if session.is_alternate_screen() {
                let key = if whole > 0. { "up" } else { "down" };
                if let Ok(stroke) = gpui_kit::Keystroke::parse(key)
                    && let Some(input) = key_input(&stroke)
                {
                    for _ in 0..whole.abs() as usize {
                        session.key(&input, cx);
                    }
                }
            } else {
                session.scroll(-(whole as i32), cx);
            }
        });
        cx.stop_propagation();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .session
            .update(cx, |session, _| session.selection_text());
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.session
                .update(cx, |session, cx| session.paste(&text, cx));
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.select_all(cx));
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn hsla(color: Rgb) -> Hsla {
    rgb(u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)).into()
}

/// A text run: consecutive cells drawn with one style, starting at `col`.
struct Run {
    col: u16,
    text: String,
    fg: Rgb,
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
}

/// Groups a row into style runs. Non-ASCII glyphs get their own run at their own column, so
/// fallback-font advances never push later cells off the grid.
fn text_runs(screen: &Screen, row: usize, cursor_col: Option<u16>) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut isolate_next = false;
    for (col, cell) in screen.lines[row].cells.iter().enumerate() {
        if cell.wide == 2 {
            isolate_next = true;
            continue;
        }
        let text = if cell.text.is_empty() {
            " "
        } else {
            &cell.text
        };
        let wide_or_unicode = !text.is_ascii() || cell.wide == 1;
        // The cursor cell draws its own glyph in the inverted color.
        let isolated = wide_or_unicode || cursor_col == Some(col as u16);
        let same_style = |run: &Run| {
            run.fg == cell.fg
                && run.bold == cell.bold
                && run.italic == cell.italic
                && run.underline == cell.underline
                && run.strikethrough == cell.strikethrough
        };
        match runs.last_mut() {
            Some(run) if !isolated && !isolate_next && same_style(run) => run.text.push_str(text),
            _ => runs.push(Run {
                col: col as u16,
                text: text.to_string(),
                fg: cell.fg,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
                strikethrough: cell.strikethrough,
            }),
        }
        isolate_next = isolated;
    }
    runs.retain(|run| !run.text.trim().is_empty() || run.underline || run.strikethrough);
    runs
}

/// View state painted over the grid.
#[derive(Clone, Copy)]
struct Overlay {
    focused: bool,
    selection: Hsla,
    /// Start and length as fractions of the height, plus color; only while scrolled back.
    scroll_thumb: Option<(f32, f32, Hsla)>,
}

fn paint_screen(
    bounds: Bounds<Pixels>,
    screen: &Screen,
    metrics: Metrics,
    overlay: Overlay,
    window: &mut Window,
    cx: &mut App,
) {
    let Overlay {
        focused,
        selection,
        scroll_thumb,
    } = overlay;
    let cell = metrics.cell;
    let base = font(FONT_FAMILY);
    window.paint_quad(fill(bounds, hsla(screen.bg)));
    for (row, line) in screen.lines.iter().enumerate() {
        let y = metrics.origin.y + cell.height * row as f32;
        let mut col = 0;
        while col < line.cells.len() {
            let first = &line.cells[col];
            let color = if first.selected { None } else { Some(first.bg) };
            let mut end = col + 1;
            while end < line.cells.len() {
                let next = &line.cells[end];
                if next.selected != first.selected || (!next.selected && next.bg != first.bg) {
                    break;
                }
                end += 1;
            }
            let span = Bounds::new(
                point(metrics.origin.x + cell.width * col as f32, y),
                size(cell.width * (end - col) as f32, cell.height),
            );
            match color {
                Some(bg) if bg != screen.bg => window.paint_quad(fill(span, hsla(bg))),
                Some(_) => {}
                None => window.paint_quad(fill(span, selection)),
            }
            col = end;
        }
    }

    let cursor = screen
        .cursor
        .filter(|(x, y)| *x < screen.cols && *y < screen.rows);
    if let Some((x, y)) = cursor {
        let origin = point(
            metrics.origin.x + cell.width * f32::from(x),
            metrics.origin.y + cell.height * f32::from(y),
        );
        let wide = screen.lines[y as usize].cells[x as usize].wide == 1;
        let width = if wide { cell.width * 2. } else { cell.width };
        let color = hsla(screen.cursor_color);
        let block = Bounds::new(origin, size(width, cell.height));
        match (screen.cursor_style, focused) {
            (CursorStyle::Block, true) => window.paint_quad(fill(block, color)),
            (CursorStyle::Bar, _) => {
                window.paint_quad(fill(Bounds::new(origin, size(px(2.), cell.height)), color))
            }
            (CursorStyle::Underline, _) => window.paint_quad(fill(
                Bounds::new(
                    point(origin.x, origin.y + cell.height - px(2.)),
                    size(width, px(2.)),
                ),
                color,
            )),
            _ => window.paint_quad(gpui_kit::outline(
                block,
                color,
                gpui_kit::BorderStyle::Solid,
            )),
        }
    }
    let inverted_cursor = cursor.filter(|_| focused && screen.cursor_style == CursorStyle::Block);

    let text_y_offset = (cell.height - FONT_SIZE * LINE_HEIGHT_SCALE) / 2.;
    for row in 0..screen.lines.len() {
        let cursor_col = inverted_cursor
            .filter(|(_, y)| usize::from(*y) == row)
            .map(|(x, _)| x);
        for run in text_runs(screen, row, cursor_col) {
            let color = if cursor_col == Some(run.col) {
                hsla(screen.bg)
            } else {
                hsla(run.fg)
            };
            let style = TextRun {
                len: run.text.len(),
                font: Font {
                    weight: if run.bold {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    },
                    style: if run.italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    },
                    ..base.clone()
                },
                color,
                background_color: None,
                underline: run.underline.then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: false,
                }),
                strikethrough: run.strikethrough.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
            };
            let line = window.text_system().shape_line(
                SharedString::from(run.text),
                FONT_SIZE,
                &[style],
                None,
            );
            let origin = point(
                metrics.origin.x + cell.width * f32::from(run.col),
                metrics.origin.y + cell.height * row as f32 + text_y_offset,
            );
            let _ = line.paint(
                origin,
                FONT_SIZE * LINE_HEIGHT_SCALE,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    if let Some((start, length, color)) = scroll_thumb {
        let track = bounds.size.height - px(8.);
        let thumb = Bounds::new(
            point(
                bounds.right() - px(6.),
                bounds.top() + px(4.) + track * start,
            ),
            size(px(3.), (track * length).max(px(16.))),
        );
        window.paint_quad(fill(thumb, color).corner_radii(px(1.5)));
    }
}

/// Cell size of the terminal font, rounded to whole pixels so rows and columns stay crisp.
fn cell_size(window: &Window) -> gpui_kit::Size<Pixels> {
    let text = window.text_system();
    let font_id = text.resolve_font(&font(FONT_FAMILY));
    let width = text
        .advance(font_id, FONT_SIZE, 'm')
        .map_or(px(7.), |advance| advance.width);
    size(width, (FONT_SIZE * LINE_HEIGHT_SCALE).round())
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let palette = *cx.palette();
        let (screen, scrollbar) = self
            .session
            .update(cx, |session, _| (session.screen(), session.scrollbar()));
        let session = self.session.clone();
        let metrics_slot = self.metrics.clone();
        let selection = palette.accent.opacity(0.35);
        let thumb = scrollbar
            .filter(|bar| !bar.at_bottom() && bar.total > 0)
            .map(|bar| {
                let total = bar.total as f32;
                (
                    bar.offset as f32 / total,
                    bar.len as f32 / total,
                    palette.text_muted.opacity(0.6),
                )
            });
        let label = self.session.read(cx).label.clone();
        div()
            .id("terminal.view")
            .accessibility_id("terminal.view")
            .role(Role::Terminal)
            .aria_label(SharedString::from(format!("Terminal {label}")))
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .size_full()
            .overflow_hidden()
            .bg(hsla(screen.bg))
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let cell = cell_size(window);
                        let origin = point(bounds.left() + PADDING, bounds.top() + PADDING / 2.);
                        let metrics = Metrics { cell, origin };
                        metrics_slot.set(Some(metrics));
                        let usable = bounds.size - size(PADDING * 2., PADDING);
                        let cols = (usable.width / cell.width).floor().clamp(2., 1000.) as u16;
                        let rows = (usable.height / cell.height).floor().clamp(1., 500.) as u16;
                        let cell_px = (f32::from(cell.width) as u32, f32::from(cell.height) as u32);
                        if session.read(cx).grid() != (cols, rows) {
                            cx.defer(move |cx| {
                                session.update(cx, |session, cx| {
                                    session.resize((cols, rows), cell_px, cx)
                                })
                            });
                        }
                        metrics
                    },
                    move |bounds, metrics, window, cx| {
                        let overlay = Overlay {
                            focused,
                            selection,
                            scroll_thumb: thumb,
                        };
                        paint_screen(bounds, &screen, metrics, overlay, window, cx)
                    },
                )
                .size_full(),
            )
    }
}
