use iced::{
    Color, Element, Event, Font, Pixels, Point, Renderer, Size, Theme, mouse, mouse::Cursor, window,
};
use iced_runtime::{
    UserInterface,
    core::{clipboard, renderer::Headless},
    user_interface::Cache,
};

use super::Chart;

pub(super) fn redraw_event() -> Event {
    Event::Window(window::Event::RedrawRequested(iced::time::Instant::now()))
}

pub struct View {
    renderer: Renderer,
    pub cache: Cache,
    pub size: Size,
}

impl View {
    pub async fn new(backend: &str) -> Self {
        Self {
            renderer: Renderer::new(Font::DEFAULT, Pixels(16.), Some(backend))
                .await
                .unwrap(),
            cache: Cache::default(),
            size: Size::new(800., 500.),
        }
    }

    pub(super) fn frame<M>(
        &mut self,
        content: Element<'_, M>,
        event: Option<Event>,
        cursor: Cursor,
        draw: bool,
    ) -> Vec<M> {
        let mut ui = UserInterface::build(
            content,
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let mut messages = Vec::new();
        if let Some(event) = event {
            let _ = ui.update(
                &[event],
                cursor,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut messages,
            );
        }
        if draw {
            ui.draw(
                &mut self.renderer,
                &Theme::Dark,
                &Default::default(),
                cursor,
            );
        }
        self.cache = ui.into_cache();
        messages
    }

    pub fn send(&mut self, chart: &mut Chart, event: Event, cursor: Cursor) {
        for msg in self.frame(chart.view(), Some(event), cursor, false) {
            chart.update(msg);
        }
    }

    pub fn mouse(&mut self, chart: &mut Chart, event: mouse::Event, at: Point) {
        self.send(chart, Event::Mouse(event), Cursor::Available(at));
    }

    pub fn redraw(&mut self, chart: &mut Chart) {
        self.send(chart, redraw_event(), Cursor::Unavailable);
    }

    pub(super) fn render(&mut self, chart: &mut Chart, cursor: Cursor) -> Vec<u8> {
        for msg in self.frame(chart.view(), Some(redraw_event()), cursor, true) {
            chart.update(msg);
        }
        self.screenshot()
    }

    pub(super) fn screenshot(&mut self) -> Vec<u8> {
        let size = Size::new(self.size.width as u32, self.size.height as u32);
        self.renderer.screenshot(size, 1., Color::BLACK)
    }
}
