use super::{Control, Options, Panel, Timeline, plot};
use crate::app::{Message, preview::Band};
use iced::{
    Element, Event, Fill, Point, Rectangle, Renderer, Theme,
    advanced::text::Renderer as _,
    mouse,
    widget::{canvas, container, text},
    window,
};

impl Panel {
    pub(in crate::app::preview) fn view<'a>(
        &'a self,
        options: &Options,
        band: &Band,
        current: Option<usize>,
    ) -> Element<'a, Message> {
        let status = |s: String| container(text(s).size(14)).center(Fill).into();
        let Some(query) = self.query(options, band) else {
            return status("Trigger bin must be an integer from 1 to 1000 ms".into());
        };
        let Some((sent, result)) = self.ready.as_ref().filter(|(old, _)| {
            old.band == query.band
                && old.context == query.context
                && old.bin_ms == query.bin_ms
                && old.each == query.each
        }) else {
            return status("Building timeline…".into());
        };
        match result {
            Err(e) => status(format!("Timeline unavailable: {e}")),
            Ok(data) => plot::with_tooltip(
                canvas(Tracks {
                    panel: self,
                    frames: options.frames,
                    data,
                    bin_ms: sent.bin_ms,
                    selected: self.selected.filter(|(i, _)| Some(*i) == current),
                })
                .width(Fill)
                .height(Fill)
                .into(),
                self,
            ),
        }
    }
}

struct Tracks<'a> {
    panel: &'a Panel,
    data: &'a Timeline,
    bin_ms: u16,
    frames: bool,
    selected: Option<(usize, u64)>,
}

#[derive(Default)]
struct Gesture {
    pressed: Option<Point>,
    dragging: bool,
}

impl canvas::Program<Message> for Tracks<'_> {
    type State = Gesture;

    fn update(
        &self,
        state: &mut Gesture,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        use mouse::{Button::Left, Event::*, ScrollDelta};
        let width = bounds.width - plot::LEFT - plot::RIGHT;
        if width <= 0. {
            return None;
        }
        let publish =
            |control: Control| Some(canvas::Action::publish(control.message()).and_capture());
        let hover = |target| {
            (self.panel.hover.target != target).then(|| {
                canvas::Action::publish(Control::Hover(self.panel.revision, target).message())
            })
        };
        match event {
            Event::Mouse(CursorMoved { .. }) if state.pressed.is_none() => hover(
                cursor
                    .position_in(bounds)
                    .and_then(|point| plot::pick(self.data, bounds.size(), point, self.frames)),
            ),
            Event::Mouse(WheelScrolled { delta }) => {
                let anchor = (cursor.position_in(bounds)?.x - plot::LEFT) / width;
                if !(0.0..=1.).contains(&anchor) {
                    return None;
                }
                let steps = match delta {
                    ScrollDelta::Lines { y, .. } => *y,
                    ScrollDelta::Pixels { y, .. } => y / 50.,
                };
                publish(Control::Zoom(
                    f64::from(anchor),
                    0.75_f64.powf(f64::from(steps.clamp(-8., 8.))),
                ))
            }
            Event::Mouse(ButtonPressed(Left)) => {
                state.pressed = cursor.position_in(bounds);
                state.dragging = false;
                state.pressed.map(|_| canvas::Action::capture())
            }
            Event::Mouse(CursorMoved { .. }) => {
                let from = state.pressed?;
                let point = cursor.position_in(bounds)?;
                let dx = from.x - point.x;
                if !state.dragging && dx.abs() < 3. {
                    return None;
                }
                state.dragging = true;
                state.pressed = Some(point);
                publish(Control::Pan(f64::from(dx / width)))
            }
            Event::Mouse(ButtonReleased(Left)) => {
                let start = state.pressed.take()?;
                let point = cursor.position_in(bounds)?;
                if state.dragging || start.distance(point) > 4. {
                    return None;
                }
                match plot::pick(self.data, bounds.size(), point, self.frames)? {
                    plot::Target::Frame { index, .. } => {
                        publish(Control::Pick(self.panel.revision, index))
                    }
                    plot::Target::Density { .. } => publish(Control::Zoom(
                        f64::from((point.x - plot::LEFT) / width),
                        0.25,
                    )),
                }
            }
            Event::Window(window::Event::Unfocused) | Event::Mouse(CursorLeft) => {
                *state = Gesture::default();
                hover(None)
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _: &Gesture,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut geometry = vec![self.panel.cache.draw(renderer, bounds.size(), |frame| {
            plot::draw(
                frame,
                theme,
                renderer.default_font(),
                self.data,
                self.bin_ms,
                self.frames,
            );
        })];
        if let Some((index, time)) = self.selected {
            let mut overlay = canvas::Frame::new(renderer, bounds.size());
            plot::selection(&mut overlay, theme, self.data, index, time, self.frames);
            geometry.push(overlay.into_geometry());
        }
        geometry
    }
}
