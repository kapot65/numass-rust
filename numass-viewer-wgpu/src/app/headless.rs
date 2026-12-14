use super::{
    Message, Mode, Viewer,
    tests::{deliver, selected_point},
};
use iced::{Color, Event, Font, Pixels, Renderer, Size, Theme, mouse, window};
use iced_runtime::{
    UserInterface,
    core::{clipboard, renderer::Headless},
    user_interface::Cache,
};

fn render(viewer: &mut Viewer, renderer: &mut Renderer, cache: &mut Cache) -> Vec<u8> {
    let size = Size::new(1280, 800);
    // A layout event lets iced_plot publish the viewport and ticks before drawing.
    for _ in 0..2 {
        let mut ui = UserInterface::build(
            viewer.view(),
            Size::new(1280., 800.),
            std::mem::take(cache),
            renderer,
        );
        let mut messages = Vec::new();
        let _ = ui.update(
            &[Event::Window(window::Event::RedrawRequested(
                iced::time::Instant::now(),
            ))],
            mouse::Cursor::Unavailable,
            renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        ui.draw(
            renderer,
            &Theme::Dark,
            &Default::default(),
            mouse::Cursor::Unavailable,
        );
        *cache = ui.into_cache();
        for msg in messages {
            let _ = viewer.update(msg);
        }
    }
    renderer.screenshot(size, 1., Color::BLACK)
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter (hardware or software)"]
async fn render_real_point_with_wgpu() {
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("wgpu"))
        .await
        .expect("No headless wgpu adapter");
    assert_eq!(renderer.name(), "wgpu");
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    deliver(&mut viewer, task).await;
    let mut cache = Cache::default();
    let mut previous = Vec::new();
    for mode in [Mode::Histogram, Mode::Ppt, Mode::Ppv] {
        let _ = viewer.update(Message::Mode(mode));
        assert!(viewer.chart.is_some());
        let pixels = render(&mut viewer, &mut renderer, &mut cache);
        assert_eq!(pixels.len(), 1280 * 800 * 4);
        let plot: Vec<_> = pixels
            .as_chunks::<{ 1280 * 4 }>()
            .0
            .iter()
            .skip(130)
            .take(615)
            .flat_map(|row| &row[380 * 4..900 * 4])
            .copied()
            .collect();
        assert!(
            plot.as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0].abs_diff(pixel[2]) > 45),
            "no colored marks in {mode:?}"
        );
        assert!(previous != plot, "plot unchanged in {mode:?}");
        previous = plot;
    }
}
