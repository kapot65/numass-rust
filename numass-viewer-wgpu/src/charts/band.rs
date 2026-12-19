use std::ops::Range;

use iced::{
    Color, Element, Event, Fill, Point, Rectangle, Renderer, Size, Theme, mouse, widget::canvas,
    window,
};
use iced_plot::PlotOverlay;

use super::{BandMessage, Chart};

impl Chart {
    pub fn band_view(&self) -> Element<'_, BandMessage> {
        // Use the inner plot bounds, below the legend and above either renderer.
        let overlay = canvas(BandOverlay(self)).width(Fill).height(Fill);
        self.plot.view_with_shapes(
            std::iter::empty(),
            std::iter::once(PlotOverlay::new(overlay, [0.5, 0.5]).with_axes_transform()),
            BandMessage::Plot,
        )
    }
}

struct BandOverlay<'a>(&'a Chart);

impl BandOverlay<'_> {
    fn drag(&self, start: f32, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Range<f32>> {
        let end = cursor.position_in(bounds)?.x;
        if (end - start).abs() <= self.0.plot.get_controls().drag_delta_threshold() {
            return None;
        }
        let x = self.0.x_range()?;
        let amplitude = |px: f32| {
            (x.start + f64::from(px) / f64::from(bounds.width) * (x.end - x.start)) as f32
        };
        let band = amplitude(start.min(end))..amplitude(start.max(end));
        (!band.is_empty()).then_some(band)
    }
}

impl canvas::Program<BandMessage> for BandOverlay<'_> {
    type State = Option<f32>;

    fn update(
        &self,
        start: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<BandMessage>> {
        use mouse::{Button::Left, Event::*};

        match event {
            Event::Mouse(ButtonPressed(Left)) => {
                *start = cursor.position_in(bounds).map(|p| p.x);
            }
            Event::Mouse(ButtonReleased(Left)) => {
                if let Some(band) = self.drag(start.take()?, bounds, cursor) {
                    return Some(canvas::Action::publish(BandMessage::Select(band)));
                }
                return Some(canvas::Action::request_redraw());
            }
            Event::Mouse(CursorMoved { .. }) if start.is_some() => {
                return Some(canvas::Action::request_redraw());
            }
            Event::Window(window::Event::Unfocused)
            | Event::Mouse(ButtonPressed(_) | WheelScrolled { .. }) => {
                start.take()?;
                return Some(canvas::Action::request_redraw());
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        start: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let band = start
            .and_then(|px| self.drag(px, bounds, cursor))
            .or_else(|| self.0.band());
        let (Some(band), Some(x)) = (band, self.0.x_range()) else {
            return Vec::new();
        };
        let pixel =
            |value: f32| ((f64::from(value) - x.start) / (x.end - x.start)) as f32 * bounds.width;
        let left = pixel(band.start);
        let right = pixel(band.end);
        let visible = left.max(0.)..right.min(bounds.width);
        if visible.is_empty() {
            return Vec::new();
        }
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let color = theme.palette().primary;
        frame.fill_rectangle(
            Point::new(visible.start, 0.),
            Size::new(visible.end - visible.start, bounds.height),
            Color { a: 0.2, ..color },
        );
        for edge in [left, right] {
            if (0.0..=bounds.width).contains(&edge) {
                frame.fill_rectangle(
                    Point::new(edge - 1., 0.),
                    Size::new(2., bounds.height),
                    color,
                );
            }
        }
        vec![frame.into_geometry()]
    }
}
