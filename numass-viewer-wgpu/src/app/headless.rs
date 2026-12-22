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
async fn settings_toggle_remains_reachable_in_a_narrow_window() {
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("tiny-skia"))
        .await
        .unwrap();
    let viewer = selected_point().await;
    let mut ui = UserInterface::build(
        viewer.view(),
        Size::new(800., 600.),
        Cache::default(),
        &mut renderer,
    );
    let mut messages = Vec::new();
    let _ = ui.update(
        &[
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ],
        mouse::Cursor::Available(iced::Point::new(750., 24.)),
        &mut renderer,
        &mut clipboard::Null,
        &mut messages,
    );
    assert!(
        messages
            .iter()
            .any(|m| matches!(m, Message::ToggleSettings))
    );
}

#[tokio::test]
async fn failed_file_details_are_hidden_until_errors_is_opened() {
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("tiny-skia"))
        .await
        .unwrap();
    let mut viewer = selected_point().await;
    let _pending = viewer.update(Message::Apply);
    let _ = viewer.update(Message::Loaded(viewer.run.id, 0, Err("bad data".into())));
    assert!(viewer.chart.is_none());
    let mut cache = Cache::default();
    assert_eq!(viewer.run.errors.len(), 1);
    assert!(!viewer.run.errors_open);
    let before = render(&mut viewer, &mut renderer, &mut cache);
    let _ = viewer.update(Message::ToggleErrors);
    let expanded = render(&mut viewer, &mut renderer, &mut cache);
    assert!(
        before != expanded,
        "opening Errors must show the failed file"
    );
    let _ = viewer.update(Message::ToggleErrors);
    assert!(before == render(&mut viewer, &mut renderer, &mut cache));
}

async fn tracked_renderer() -> (iced::wgpu::Instance, Renderer) {
    use iced::wgpu;
    use iced_wgpu::graphics::{Antialiasing, Shell};

    // Keep the instance to count live handles, not driver allocator reservations.
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
    let adapter = instance.request_adapter(&Default::default()).await.unwrap();
    let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
    let engine = iced_wgpu::Engine::new(
        &adapter,
        device,
        queue,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        Some(Antialiasing::MSAAx4),
        Shell::headless(),
    );
    let renderer = Renderer::Primary(iced_wgpu::Renderer::new(engine, Font::DEFAULT, Pixels(16.)));
    (instance, renderer)
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter (hardware or software)"]
async fn replacing_batch_releases_gpu_resources() {
    let (instance, mut renderer) = tracked_renderer().await;
    let mut viewer = super::tests::cached_batch(4).await;
    let mut cache = Cache::default();
    let mut sample = |viewer: &mut Viewer| {
        render(viewer, &mut renderer, &mut cache);
        let hub = instance.generate_report().unwrap().hub;
        (
            hub.textures.num_kept_from_user,
            hub.render_pipelines.num_kept_from_user,
        )
    };
    let initial = sample(&mut viewer);
    let counts = (0..4)
        .map(|_| {
            viewer.redraw();
            sample(&mut viewer)
        })
        .collect::<Vec<_>>();
    assert_eq!(counts, [initial; 4]);
    viewer.clear_chart();
    assert!(sample(&mut viewer).1 < initial.1);
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter (hardware or software)"]
async fn repeated_inspect_back_keeps_live_gpu_handles_stable() {
    use crate::inspection::Event as Reply;
    use iced::futures::StreamExt;
    use iced_runtime::{Action, task::into_stream};

    let (instance, mut renderer) = tracked_renderer().await;
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    deliver(&mut viewer, task).await;
    viewer.spectrum_open = true;
    let mut cache = Cache::default();
    let mut counts = Vec::new();
    for _ in 0..5 {
        let mut stream = into_stream(viewer.update(Message::Inspect)).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let (mut frame, mut timeline) = (false, false);
            while !frame || !timeline {
                let Some(Action::Output(message)) = stream.next().await else {
                    panic!("inspection stopped")
                };
                match &message {
                    Message::Inspection(_, Reply::Frame(_)) => frame = true,
                    Message::Inspection(_, Reply::Timeline { result: Ok(_), .. }) => {
                        timeline = true
                    }
                    Message::Inspection(_, Reply::Failed(reason)) => panic!("{reason}"),
                    _ => {}
                }
                let _ = viewer.update(message);
                let _ = viewer.update(Message::FirstFrame);
            }
        })
        .await
        .unwrap();
        render(&mut viewer, &mut renderer, &mut cache);
        let _ = viewer.update(Message::Back);
        drop(stream);
        assert!(viewer.preview.is_none() && viewer.chart.is_some());
        render(&mut viewer, &mut renderer, &mut cache);
        let hub = instance.generate_report().unwrap().hub;
        counts.push((
            hub.buffers.num_kept_from_user,
            hub.textures.num_kept_from_user,
            hub.render_pipelines.num_kept_from_user,
        ));
    }
    // Retained renderer caches are fine; growth on each return is not.
    assert_eq!(counts[1..], [counts[1]; 4], "after Back: {counts:?}");
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter (hardware or software)"]
async fn scroll_to_last_legend_checkbox_with_wgpu() {
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("wgpu"))
        .await
        .unwrap();
    let mut viewer = super::tests::cached_batch(177).await;
    let _ = viewer.update(Message::ToggleLegend);
    let mut cache = Cache::default();
    let pixels = render(&mut viewer, &mut renderer, &mut cache);
    // At 1280x800 the bottom of the chart pane contains the scrollable list.
    // Exercise Iced's actual hit testing, not just the list of legend labels.
    let send = |viewer: &mut Viewer, renderer: &mut Renderer, cache: &mut Cache, event, x, y| {
        let mut ui = UserInterface::build(
            viewer.view(),
            Size::new(1280., 800.),
            std::mem::take(cache),
            renderer,
        );
        let mut messages = vec![];
        let _ = ui.update(
            &[Event::Mouse(event)],
            mouse::Cursor::Available(iced::Point::new(x, y)),
            renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        *cache = ui.into_cache();
        for message in messages {
            let _ = viewer.update(message);
        }
    };
    send(
        &mut viewer,
        &mut renderer,
        &mut cache,
        mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x: 0., y: -10000. },
        },
        377.,
        700.,
    );
    let scrolled = render(&mut viewer, &mut renderer, &mut cache);

    assert!(
        pixels[640 * 1280 * 4..750 * 1280 * 4] != scrolled[640 * 1280 * 4..750 * 1280 * 4],
        "legend did not scroll"
    );
    // Open the last row, then recreate the legend and run Back's scroll operation.
    for event in [
        mouse::Event::ButtonPressed(mouse::Button::Left),
        mouse::Event::ButtonReleased(mouse::Button::Left),
    ] {
        send(&mut viewer, &mut renderer, &mut cache, event, 377., 747.);
    }
    assert_eq!(
        viewer.preview.as_ref().unwrap().path,
        viewer.run.files[&176].path
    );
    render(&mut viewer, &mut renderer, &mut cache);
    use iced::futures::StreamExt;
    use iced_runtime::{Action, task::into_stream};
    let _ = viewer.update(Message::Back);
    render(&mut viewer, &mut renderer, &mut cache);
    let mut actions = into_stream(viewer.update(Message::FirstFrame)).unwrap();
    let Some(Action::Widget(mut restore)) = actions.next().await else {
        panic!("expected legend scroll restoration");
    };
    let mut ui = UserInterface::build(viewer.view(), Size::new(1280., 800.), cache, &mut renderer);
    ui.operate(&renderer, restore.as_mut());
    cache = ui.into_cache();
    render(&mut viewer, &mut renderer, &mut cache);
    send(
        &mut viewer,
        &mut renderer,
        &mut cache,
        mouse::Event::ButtonPressed(mouse::Button::Left),
        444.,
        747.,
    );
    assert!(!viewer.catalog.is_checked(viewer.run.files[&176].node));
    assert_eq!(viewer.run.points(&viewer.catalog).len(), 176);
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
