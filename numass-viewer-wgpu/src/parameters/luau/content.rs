use iced::{
    Color, Font, Pixels, Point, Rectangle, Size,
    advanced::{
        Renderer as _,
        renderer::Quad,
        text::{self, Editor},
    },
    widget::text_editor::{Action, Content, Cursor, Position},
};
use numass_viewer_api::luau::Diagnostic;
use std::cell::RefCell;

type LayoutEditor = <iced::Renderer as text::Renderer>::Editor;
pub(super) const SIZE: f32 = 13.;
pub(super) const PADDING: f32 = 5.;

// Content hides its shaped buffer; cloning it also loses scroll and selection.
// Replay the same actions in Iced's layout engine for read-only glyph hit tests.
pub(super) struct ScriptContent {
    content: Content,
    layout: RefCell<LayoutEditor>,
}

impl std::ops::Deref for ScriptContent {
    type Target = Content;
    fn deref(&self) -> &Content {
        &self.content
    }
}

impl ScriptContent {
    pub fn new(source: &str) -> Self {
        Self {
            content: Content::with_text(source),
            layout: RefCell::new(LayoutEditor::with_text(source)),
        }
    }

    pub fn perform(&mut self, action: Action) {
        self.layout.get_mut().perform(action.clone());
        self.content.perform(action);
    }

    pub fn move_to(&mut self, cursor: Cursor) {
        self.layout.get_mut().move_to(cursor);
        self.content.move_to(cursor);
    }

    pub fn layout(&self, size: Size) {
        self.layout.borrow_mut().update(
            iced::Rectangle::with_size(size)
                .shrink(iced::Padding::new(PADDING))
                .size(),
            Font::MONOSPACE,
            Pixels(SIZE),
            text::LineHeight::default(),
            text::Wrapping::WordOrGlyph,
            &mut text::highlighter::PlainText,
        );
    }

    pub fn draw_diagnostics(
        &self,
        renderer: &mut iced::Renderer,
        bounds: Rectangle,
        viewport: &Rectangle,
        diagnostics: &[Diagnostic],
    ) {
        if diagnostics.is_empty() {
            return;
        }
        let text = bounds.shrink(iced::Padding::new(PADDING));
        let Some(clip) = text.intersection(viewport) else {
            return;
        };
        renderer.with_layer(clip, |renderer| {
            self.diagnostic_spans(diagnostics, None, |index, span| {
                let color = if diagnostics[index].warning {
                    Color::from_rgb8(245, 195, 45)
                } else {
                    Color::from_rgb8(240, 65, 65)
                };
                let left = text.x + span.x;
                let bottom = text.y + span.y + span.height;
                for offset in 0..span.width.ceil() as usize {
                    let rise = [0., 1., 2., 1.][offset % 4];
                    let bounds = Rectangle {
                        x: left + offset as f32,
                        y: bottom - 1.5 - rise,
                        width: (span.width - offset as f32).min(1.),
                        height: 1.5,
                    };
                    renderer.fill_quad(
                        Quad {
                            bounds,
                            snap: false,
                            ..Quad::default()
                        },
                        color,
                    );
                }
            });
        });
    }

    pub fn diagnostic_at(&self, point: Point, diagnostics: &[Diagnostic]) -> Option<usize> {
        let local = Point::new(point.x - PADDING, point.y - PADDING);
        if diagnostics.is_empty()
            || !Rectangle::with_size(self.layout.borrow().bounds()).contains(local)
        {
            return None;
        }
        let mut hit = None;
        self.diagnostic_spans(diagnostics, Some(local.y), |index, span| {
            if hit.is_none() && span.contains(local) {
                hit = Some(index);
            }
        });
        hit
    }

    // layout_runs already accounts for vertical scroll and splits wrapped lines.
    // Keep coordinates relative to the padded text origin for both consumers.
    fn diagnostic_spans(
        &self,
        diagnostics: &[Diagnostic],
        y: Option<f32>,
        mut visit: impl FnMut(usize, Rectangle),
    ) {
        let layout = self.layout.borrow();
        let area = layout.bounds();
        for run in layout.buffer().layout_runs() {
            if y.is_some_and(|y| !(run.line_top..run.line_top + run.line_height).contains(&y)) {
                continue;
            }
            for (index, diagnostic) in diagnostics.iter().enumerate() {
                let (from, to) = (diagnostic.from, diagnostic.to);
                if !(from.line..=to.line).contains(&run.line_i) {
                    continue;
                }
                let start = if run.line_i == from.line {
                    from.column
                } else {
                    0
                };
                let end = if run.line_i == to.line {
                    to.column
                } else {
                    usize::MAX
                };
                let mut emit = |x, width| {
                    let span = Rectangle {
                        x,
                        y: run.line_top,
                        width,
                        height: run.line_height,
                    };
                    visit(index, span);
                };

                // A newline or EOF has no glyph. Only mark the final visual row,
                // keeping the marker visible even when the row fills the editor.
                if start == run.text.len() && (start < end || from == to) {
                    if run.glyphs.is_empty() || run.glyphs.iter().any(|g| g.end == start) {
                        let width = SIZE / 2.;
                        let x = if run.rtl { 0. } else { run.line_w };
                        emit(x.min((area.width - width).max(0.)), width);
                    }
                    continue;
                }
                // A point diagnostic inside text owns the following glyph, not
                // the previous row when the caret sits on a wrap boundary.
                let end = if from == to {
                    start.saturating_add(1)
                } else {
                    end
                };
                if start >= end {
                    continue;
                }
                let mut left = f32::INFINITY;
                let mut right = f32::NEG_INFINITY;
                for glyph in run.glyphs {
                    if glyph.start < end && glyph.end > start {
                        left = left.min(glyph.x);
                        right = right.max(glyph.x + glyph.w);
                    }
                }
                if left <= right {
                    emit(left, (right - left).max(1.));
                }
            }
        }
    }

    pub fn symbol(&self, point: Point) -> Option<Position> {
        let (x, y) = (point.x - PADDING, point.y - PADDING);
        let layout = self.layout.borrow();
        let run = layout
            .buffer()
            .layout_runs()
            .find(|run| (run.line_top..run.line_top + run.line_height).contains(&y))?;
        let glyph = run.glyphs.iter().find(|g| (g.x..g.x + g.w).contains(&x))?;
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if !run.text.get(glyph.start..glyph.end)?.starts_with(word) {
            return None;
        }
        let column = run.text[..glyph.start].trim_end_matches(word).len();
        if run.text[column..].starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        Some(Position {
            line: run.line_i,
            column,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use numass_viewer_api::luau::Caret;

    fn diagnostic(from: (usize, usize), to: (usize, usize)) -> Diagnostic {
        Diagnostic {
            from: Caret {
                line: from.0,
                column: from.1,
            },
            to: Caret {
                line: to.0,
                column: to.1,
            },
            message: String::new(),
            warning: false,
        }
    }

    #[test]
    fn diagnostic_hits_use_half_open_byte_offsets_across_wraps() {
        let content = ScriptContent::new("éabcdefghijklmnop\nxyz");
        content.layout(Size::new(60., 200.));
        let diagnostics = [diagnostic((0, 2), (1, 1))];
        let layout = content.layout.borrow();
        assert!(layout.buffer().layout_runs().count() > 2);
        for run in layout.buffer().layout_runs() {
            for glyph in run.glyphs {
                let point = Point::new(
                    PADDING + glyph.x + glyph.w / 2.,
                    PADDING + run.line_top + run.line_height / 2.,
                );
                let inside = ((0, 2)..(1, 1)).contains(&(run.line_i, glyph.start));
                assert_eq!(
                    content.diagnostic_at(point, &diagnostics),
                    inside.then_some(0)
                );
            }
        }
    }

    #[test]
    fn empty_ranges_hit_blank_lines_and_end_of_line() {
        let content = ScriptContent::new("\nx");
        content.layout(Size::new(100., 80.));
        let diagnostics = [diagnostic((0, 0), (0, 0)), diagnostic((1, 1), (1, 1))];
        let layout = content.layout.borrow();
        for run in layout.buffer().layout_runs() {
            let point = Point::new(PADDING + run.line_w + 1., PADDING + run.line_top + 2.);
            assert_eq!(content.diagnostic_at(point, &diagnostics), Some(run.line_i));
        }
    }
}
