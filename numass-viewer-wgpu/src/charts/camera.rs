use super::Chart;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    center: [f64; 2],
    half_extents: [f64; 2],
}

impl Chart {
    /// `None` means the next frame should fit its own data.
    pub fn manual_camera(&self) -> Option<Camera> {
        let (center, half_extents) = self.plot.manual_camera()?;
        Some(Camera {
            center,
            half_extents,
        })
    }

    /// Keep the previous view without changing this frame's double-click target.
    pub fn restore_camera(&mut self, camera: Camera) {
        self.plot.restore_camera(camera.center, camera.half_extents);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use iced::{
        Event, Point, Size, keyboard,
        mouse::{Button::*, Cursor, Event::*, ScrollDelta},
    };
    use numass_processing::debug_trace::{DebugTrace, TraceCurve, TraceHLine};

    use crate::charts::{Camera, Chart, tests::view::View};

    fn waveform(scale: f64, canvas: bool) -> Chart {
        let mut trace = DebugTrace::default();
        trace.curve(TraceCurve::new(vec![
            [0., -40. * scale],
            [100. * scale, 20. * scale],
        ]));
        let mut chart = Chart::waveform(trace, vec![], vec![], false, None).unwrap();
        chart.set_canvas(canvas);
        chart
    }

    fn zoom(view: &mut View, chart: &mut Chart) -> Camera {
        view.mouse(chart, ButtonPressed(Right), Point::new(173., 114.));
        view.mouse(chart, ButtonReleased(Right), Point::new(524., 330.));
        chart
            .manual_camera()
            .expect("box zoom should lock both axes")
    }

    #[tokio::test]
    async fn zoom_survives_rebuild_until_double_click_fits_the_new_frame() {
        for canvas in [true, false] {
            let mut view = View::new("tiny-skia").await;
            let mut first = waveform(1., canvas);
            view.redraw(&mut first);
            let saved = zoom(&mut view, &mut first);
            let visible = first.x_range().unwrap();

            let mut next = waveform(4., canvas);
            next.restore_camera(saved);
            view.redraw(&mut next);
            assert_eq!(next.x_range(), Some(visible));
            assert_eq!(next.manual_camera(), Some(saved));

            let at = Point::new(300., 220.);
            for _ in 0..2 {
                view.mouse(&mut next, ButtonPressed(Left), at);
                view.mouse(&mut next, ButtonReleased(Left), at);
            }
            assert_eq!(next.manual_camera(), None);
            let reset = next.x_range().unwrap();
            assert!(reset.contains(&400.));
            let after_reset = zoom(&mut view, &mut next);

            // An identical zoom on a fresh frame probes both reset axes, including Y.
            let mut fresh = waveform(4., canvas);
            view.redraw(&mut fresh);
            assert_eq!(fresh.manual_camera(), None);
            assert_eq!(fresh.x_range(), Some(reset));
            assert_eq!(zoom(&mut view, &mut fresh), after_reset);
        }
    }

    #[tokio::test]
    async fn y_only_wheel_zoom_locks_both_axes_for_a_guide_only_layer() {
        let mut view = View::new("tiny-skia").await;
        let mut chart = waveform(1., true);
        view.redraw(&mut chart);
        let x = chart.x_range().unwrap();
        let at = Point::new(300., 220.);
        let modifiers = keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT;
        view.send(
            &mut chart,
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)),
            Cursor::Available(at),
        );
        assert_eq!(chart.manual_camera(), None);
        let wheel = WheelScrolled {
            delta: ScrollDelta::Lines { x: 0., y: 1. },
        };
        view.mouse(&mut chart, wheel, at);
        let saved = chart.manual_camera().unwrap();
        assert_eq!(chart.x_range(), Some(x.clone()));
        assert!(saved.half_extents[1] < 30.);

        let mut trace = DebugTrace::default();
        trace.hline(TraceHLine::new(-120.));
        let mut guide = Chart::waveform(trace, vec![], vec![], false, None).unwrap();
        guide.set_canvas(true);
        guide.restore_camera(saved);
        view.redraw(&mut guide);
        assert_eq!(guide.manual_camera(), Some(saved));
        assert_eq!(guide.x_range(), Some(x));
    }

    #[tokio::test]
    async fn only_a_moving_pan_leaves_auto() {
        for canvas in [true, false] {
            let mut view = View::new("tiny-skia").await;
            let mut chart = waveform(1., canvas);
            assert_eq!(chart.manual_camera(), None);
            view.redraw(&mut chart);
            let auto = chart.x_range().unwrap();
            assert_eq!(chart.manual_camera(), None);
            view.size = Size::new(700., 420.);
            view.redraw(&mut chart);
            let start = Point::new(300., 200.);
            view.mouse(&mut chart, CursorMoved { position: start }, start);
            view.mouse(&mut chart, ButtonPressed(Left), start);
            view.mouse(&mut chart, CursorMoved { position: start }, start);
            assert_eq!(chart.manual_camera(), None);
            let end = Point::new(400., 260.);
            view.mouse(&mut chart, CursorMoved { position: end }, end);
            view.mouse(&mut chart, ButtonReleased(Left), end);
            assert_ne!(chart.x_range().unwrap(), auto);
            let camera: Camera = chart.manual_camera().expect("pan should lock both axes");
            assert_ne!(camera.center[1], -10.);

            // Navigation can also replace the entire Iced widget tree.
            let mut rebuilt = waveform(2., canvas);
            rebuilt.restore_camera(camera);
            assert_eq!(rebuilt.manual_camera(), Some(camera));
            view.cache = Default::default();
            view.redraw(&mut rebuilt);
            view.size = Size::new(920., 360.);
            view.redraw(&mut rebuilt);
            assert_eq!(rebuilt.x_range(), chart.x_range());
            assert_eq!(rebuilt.manual_camera(), Some(camera));
        }
    }
}
