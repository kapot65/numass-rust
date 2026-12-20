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
    click_revision: Option<u64>,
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
                // While loading, the revision belongs to the request, not the visible plot.
                state.click_revision = self.panel.loading.is_none().then_some(self.panel.revision);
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
                let revision = state.click_revision.take()?;
                if state.dragging || revision != self.panel.revision || start.distance(point) > 4. {
                    return None;
                }
                match plot::pick(self.data, bounds.size(), point, self.frames)? {
                    plot::Target::Frame { index, .. } => publish(Control::Pick(revision, index)),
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

#[test]
fn click_requires_one_settled_projection() {
    use crate::app::preview::Action::Timeline as TimelineAction;
    use canvas::Program;
    use mouse::{Button::Left, Event::*};
    use numass_viewer_core::inspection::timeline::FrameMark;

    let mut panel = Panel::default();
    let mut data = Timeline {
        domain: 0..100,
        window: 0..100,
        acquisition_ns: 100,
        bad: vec![],
        stats: Default::default(),
        triggers: vec![],
        frames: vec![FrameMark {
            time_ns: 50,
            frame: Some(1),
            count: 1,
        }],
        events: vec![],
        amplitude: 0.0..1.,
        kev: false,
    };
    let bounds = Rectangle::with_size(iced::Size::new(plot::LEFT + 200. + plot::RIGHT, 200.));
    let point = Point::new(plot::LEFT + 100., 164.);
    let send = |state: &mut Gesture, panel: &Panel, data: &Timeline, event| {
        let cursor = mouse::Cursor::Available(match event {
            CursorMoved { position } => position,
            _ => point,
        });
        Tracks {
            panel,
            data,
            bin_ms: 10,
            frames: true,
            selected: None,
        }
        .update(state, &Event::Mouse(event), bounds, cursor)?
        .into_inner()
        .0
    };

    let mut drag = Gesture::default();
    send(&mut drag, &panel, &data, ButtonPressed(Left));
    let mut pan = |panel: &Panel, data: &Timeline, x| {
        let position = Point::new(x, point.y);
        let msg = send(&mut drag, panel, data, CursorMoved { position });
        assert!(matches!(
            msg,
            Some(Message::Inspector(TimelineAction(Control::Pan(_))))
        ));
    };
    let mut before = Gesture::default();
    send(&mut before, &panel, &data, ButtonPressed(Left));
    panel.revision += 1;
    panel.window = Some(0..50);
    let query = panel.query(&Options::default(), &None).unwrap();
    panel.loading = Some((panel.revision, query));
    let mut during = Gesture::default();
    send(&mut during, &panel, &data, ButtonPressed(Left));
    pan(&panel, &data, point.x + 10.);

    panel.loading = None;
    data.window = 0..50;
    data.frames[0].time_ns = 25;
    data.frames[0].frame = Some(0);
    pan(&panel, &data, point.x + 11.);
    let release = |state: &mut Gesture| send(state, &panel, &data, ButtonReleased(Left));
    let mut fresh = Gesture::default();
    send(&mut fresh, &panel, &data, ButtonPressed(Left));
    assert!(matches!(
        release(&mut fresh),
        Some(Message::Inspector(TimelineAction(Control::Pick(1, 0))))
    ));
    assert!(release(&mut before).is_none());
    assert!(release(&mut during).is_none());
}
