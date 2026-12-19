use std::ops::Range;

use iced::{
    Color, Event, Font, Pixels, Point, Renderer, Size, Theme,
    mouse::{self, Button::*, Cursor, Event::*},
    window,
};
use iced_runtime::{
    UserInterface,
    core::{clipboard, renderer::Headless},
    user_interface::Cache,
};

use super::{BandMessage, Chart, ViewerState, point};

struct Histogram {
    chart: Chart,
    renderer: Renderer,
    cache: Cache,
}

impl Histogram {
    async fn new(canvas: bool, backend: &str) -> Self {
        let mut chart =
            Chart::channels(&point(1., 0, 1.).histogram, &ViewerState::default()).unwrap();
        chart.set_canvas(canvas);
        let renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some(backend))
            .await
            .unwrap();
        let mut hist = Self {
            chart,
            renderer,
            cache: Cache::default(),
        };
        // Let iced_plot publish its first camera and layout before the overlay is built.
        hist.redraw();
        hist
    }

    fn send(&mut self, event: Event, cursor: Cursor) -> Vec<Range<f32>> {
        let mut ui = UserInterface::build(
            self.chart.band_view(),
            Size::new(800., 500.),
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let mut messages = Vec::new();
        let _ = ui.update(
            &[event],
            cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        self.cache = ui.into_cache();
        let mut selections = Vec::new();
        for message in messages {
            match message {
                BandMessage::Plot(msg) => self.chart.update(msg),
                BandMessage::Select(band) => selections.push(band),
            }
        }
        selections
    }

    fn mouse(&mut self, event: mouse::Event, x: f32, y: f32) -> Vec<Range<f32>> {
        self.send(Event::Mouse(event), Cursor::Available(Point::new(x, y)))
    }

    fn redraw(&mut self) {
        let event = window::Event::RedrawRequested(iced::time::Instant::now());
        assert!(
            self.send(Event::Window(event), Cursor::Unavailable)
                .is_empty()
        );
    }

    fn render(&mut self) -> Vec<u8> {
        self.redraw();
        let mut ui = UserInterface::build(
            self.chart.band_view(),
            Size::new(800., 500.),
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        ui.draw(
            &mut self.renderer,
            &Theme::Dark,
            &Default::default(),
            Cursor::Unavailable,
        );
        self.cache = ui.into_cache();
        self.renderer
            .screenshot(Size::new(800, 500), 1., Color::BLACK)
    }
}

#[tokio::test]
async fn selects_once_on_left_release_without_panning() {
    for canvas in [true, false] {
        let mut hist = Histogram::new(canvas, "tiny-skia").await;
        let initial = hist.chart.x_range().unwrap();
        let motion = CursorMoved {
            position: Point::new(400., 250.),
        };
        assert!(hist.mouse(ButtonPressed(Left), 600., 250.).is_empty());
        assert!(hist.mouse(motion, 400., 250.).is_empty());
        let selected = hist.mouse(ButtonReleased(Left), 200., 250.);
        assert_eq!(selected.len(), 1);
        assert!(selected[0].start < 0.6 && selected[0].end > 1.4);
        assert_eq!(hist.chart.x_range(), Some(initial));
        assert_eq!(hist.chart.band(), None);
        assert!(hist.mouse(ButtonReleased(Left), 200., 250.).is_empty());
    }
}

#[tokio::test]
async fn legend_click_jitter_and_pan_do_not_select() {
    let mut hist = Histogram::new(true, "tiny-skia").await;
    assert!(hist.mouse(ButtonPressed(Left), 70., 15.).is_empty());
    assert!(hist.mouse(ButtonReleased(Left), 400., 250.).is_empty());
    assert!(hist.mouse(ButtonPressed(Left), 400., 250.).is_empty());
    assert!(hist.mouse(ButtonReleased(Left), 402., 250.).is_empty());
    let initial = hist.chart.x_range().unwrap();
    assert!(hist.mouse(ButtonPressed(Middle), 400., 250.).is_empty());
    let motion = CursorMoved {
        position: Point::new(500., 250.),
    };
    assert!(hist.mouse(motion, 500., 250.).is_empty());
    assert!(hist.mouse(ButtonReleased(Middle), 500., 250.).is_empty());
    assert!(hist.chart.x_range().unwrap().start < initial.start);
}

fn shading_tracks_zoom(mut hist: Histogram) {
    let plain = hist.render();
    hist.chart.set_band(Some(0.75..1.25));
    let shaded = hist.render();
    // The first draw resolves the theme; check the vertical Count title on the next one.
    let ink_rows = shaded.as_chunks::<{ 800 * 4 }>().0[200..300]
        .iter()
        .filter(|row| row[..22 * 4].as_chunks::<4>().0.iter().any(|p| p[0] > 120))
        .count();
    assert!(
        ink_rows > 22,
        "vertical Y title covers only {ink_rows} rows"
    );
    let pixel = |x: usize| (250 * 800 + x) * 4..(250 * 800 + x + 1) * 4;
    assert_ne!(plain[pixel(400)], shaded[pixel(400)]);
    assert_eq!(plain[pixel(260)], shaded[pixel(260)]);
    assert_eq!(plain[pixel(560)], shaded[pixel(560)]);
    assert!(hist.mouse(ButtonPressed(Right), 250., 150.).is_empty());
    assert!(hist.mouse(ButtonReleased(Right), 570., 350.).is_empty());
    let zoomed = hist.render();
    hist.chart.set_band(None);
    let cleared = hist.render();
    assert_ne!(zoomed[pixel(260)], cleared[pixel(260)]);
    assert_ne!(zoomed[pixel(560)], cleared[pixel(560)]);
}

#[tokio::test]
async fn canvas_shading_tracks_zoom() {
    shading_tracks_zoom(Histogram::new(true, "tiny-skia").await);
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter (hardware or software)"]
async fn gpu_shading_tracks_zoom() {
    shading_tracks_zoom(Histogram::new(false, "wgpu").await);
}
