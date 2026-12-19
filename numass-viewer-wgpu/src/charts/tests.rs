use super::*;
use iced_plot::Series;
use numass_processing::debug_trace::{DebugTrace, trace_raw_frame};
use numass_processing::{
    histogram::PointHistogram,
    preprocess::StaticPointParams,
    types::{Time, second},
};

fn point(hv: f32, millis: i64, seconds: f64) -> Arc<PointHistogramResult> {
    let mut histogram = PointHistogram::new(0.0..2.0, 2);
    histogram.add(0, 0.5);
    histogram.add(2, 0.5);
    Arc::new(PointHistogramResult {
        histogram,
        point: StaticPointParams {
            hv,
            start_time: chrono::DateTime::from_timestamp_millis(millis)
                .unwrap()
                .naive_utc(),
            acquisition_time: Time::new::<second>(seconds),
            frame_len: Time::default(),
            bad_blocks: Default::default(),
        },
    })
}

#[test]
fn histogram_band_is_explicit_and_independent_of_the_viewport() {
    let mut chart = Chart::batch(&ViewerState::default()).unwrap();
    chart.x.set(5.0, 2.0);
    assert_eq!(chart.band(), None);
    chart.set_band(Some(3.5..5.0));
    chart.x.set(10.0, 1.0);
    assert_eq!(chart.band(), Some(3.5..5.0));
    chart.set_band(None);
    assert_eq!(chart.band(), None);
}

#[cfg(not(target_arch = "wasm32"))]
mod band;

#[test]
fn empty_inputs_do_not_build_empty_series() {
    let state = ViewerState::default();
    assert!(Chart::channels(&PointHistogram::new(0.0..2.0, 2), &state).is_err());
    for mode in [Mode::Ppt, Mode::Ppv] {
        assert!(Chart::scatter(mode, &Points::new(), &state).is_err());
    }
    let skipped = BTreeMap::from([("skipped".into(), point(100.0, 0, 0.0))]);
    for mode in [Mode::Ppt, Mode::Ppv] {
        assert!(Chart::scatter(mode, &skipped, &state).is_err());
    }
    assert_eq!(
        Chart::curves(DebugTrace::default()).err().as_deref(),
        Some("No waveform samples in this frame")
    );
    assert!(Chart::stress(0).is_err());
}

#[test]
#[ignore = "Stage 0: measures CPU construction, not rendering or GPU upload"]
fn stress_construction() {
    for samples in [100_000, 1_000_000] {
        let start = std::time::Instant::now();
        let chart = Chart::stress(samples).unwrap();
        eprintln!("{samples} samples: {:?}", start.elapsed());
        let series_id = chart.plot.series_ids()[0];
        let at = |point_index| {
            chart.plot.point_position(PointId {
                series_id,
                point_index,
            })
        };
        assert_eq!(at(samples - 1).unwrap()[0], (samples - 1) as f64);
        assert!(at(samples).is_none());
        let _view = chart.view();
    }
}

#[test]
fn raw_trace_uses_original_nanosecond_coordinates() {
    let mut trace = DebugTrace::default();
    let waveform = [12_i16, -20, 32];
    trace_raw_frame(&BTreeMap::from([(3, waveform.as_slice())]), &mut trace);
    let original = trace.curves.as_ref().unwrap()[0].points[1];
    let chart = Chart::curves(trace).unwrap();
    let id = PointId {
        series_id: chart.plot.series_ids()[0],
        point_index: 1,
    };
    assert_eq!(chart.plot.point_position(id), Some(original));
    let _view = chart.view();
}

#[test]
fn histogram_steps_follow_bin_edges_and_merge_only_within_each_file() {
    let mut points = Points::from([("a/file".into(), point(10.0, 0, 0.0))]);
    let state = ViewerState::default();
    let by_channel = Chart::channels(&points.values().next().unwrap().histogram, &state).unwrap();
    assert_eq!(by_channel.plot.series_ids().len(), 2);
    for series_id in by_channel.plot.series_ids() {
        for (point_index, expected) in [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [2.0, 0.0]]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                by_channel.plot.point_position(PointId {
                    series_id,
                    point_index
                }),
                Some(expected)
            );
        }
    }
    points.insert("b/file".into(), point(20.0, 0, 1.0));
    let mut by_file = Chart::batch(&state).unwrap();
    for (index, (path, result)) in points.iter().enumerate() {
        by_file
            .add_file(index, path, &result.histogram, true)
            .unwrap();
    }
    assert_eq!(by_file.plot.series_ids().len(), 2);
    for series_id in by_file.plot.series_ids() {
        let id = PointId {
            series_id,
            point_index: 0,
        };
        assert_eq!(by_file.plot.point_position(id), Some([0.0, 2.0]));
        by_file.on_pick(HoverPickEvent::Pick(id));
        assert_eq!(by_file.selected(), None);
    }
}

#[test]
fn widget_events_publish_initial_range_pick_and_pan() {
    use iced::{Event, Rectangle, Size, mouse, widget::shader::Program};

    let points = BTreeMap::from([
        ("a/skipped".into(), point(0.0, 0, 0.0)),
        ("b/actual".into(), point(15_000.0, 0, 1.0)),
    ]);
    let mut chart = Chart::scatter(Mode::Ppv, &points, &ViewerState::default()).unwrap();
    let bounds = Rectangle::with_size(Size::new(800.0, 500.0));
    let position = bounds.center();
    let mut state = Default::default();
    let mut send = |chart: &mut Chart, event| {
        let action = Program::update(
            &chart.plot,
            &mut state,
            &Event::Mouse(event),
            bounds,
            mouse::Cursor::Available(position),
        );
        if let Some(msg) = action.and_then(|action| action.into_inner().0) {
            chart.update(msg);
        }
    };
    assert_eq!(chart.x_range(), None);
    send(&mut chart, mouse::Event::CursorMoved { position });
    let range = chart.x_range().unwrap();
    assert!(range.contains(&15_000.0));
    assert_eq!(chart.selected(), None);
    send(&mut chart, mouse::Event::ButtonPressed(mouse::Button::Left));
    send(
        &mut chart,
        mouse::Event::ButtonReleased(mouse::Button::Left),
    );
    assert_eq!(chart.selected(), Some(Path::new("b/actual")));
    send(
        &mut chart,
        mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x: 80.0, y: 0.0 },
        },
    );
    let panned = chart.x_range().unwrap();
    assert!(panned.start < range.start && panned.end < range.end);

    // Iced retains the shader state when replacing a chart in the same widget slot.
    let mut replacement = Chart::channels(
        &points.values().next().unwrap().histogram,
        &ViewerState::default(),
    )
    .unwrap();
    send(&mut replacement, mouse::Event::CursorMoved { position });
    assert!(replacement.x_range().is_some_and(|r| r.contains(&1.0)));
}

#[test]
fn ppt_orders_real_paths_and_preserves_milliseconds_at_large_epochs() {
    let midnight = 4_102_444_800_000; // 2100-01-01 UTC
    let points = BTreeMap::from([
        ("a/later".into(), point(40.0, midnight, 1.0)),
        ("b/skipped".into(), point(20.0, 0, 0.0)),
        ("c/earlier".into(), point(f32::NAN, midnight - 1, 2.0)),
    ]);
    let mut chart = Chart::scatter(Mode::Ppt, &points, &ViewerState::default()).unwrap();
    let first = PointId {
        series_id: chart.plot.series_ids()[0],
        point_index: 0,
    };
    let next = PointId {
        point_index: 1,
        ..first
    };
    assert_eq!(chart.plot.point_position(first), Some([0.0, 1.0]));
    assert_eq!(chart.plot.point_position(next), Some([0.001, 2.0]));
    chart.on_pick(HoverPickEvent::Pick(first));
    assert_eq!(chart.selected(), Some(Path::new("c/earlier")));
    chart.on_pick(HoverPickEvent::Pick(next));
    assert_eq!(chart.selected(), Some(Path::new("a/later")));
    chart.on_pick(HoverPickEvent::ClearPick);
    assert_eq!(chart.selected(), None);
}

#[test]
fn reload_preserves_panned_time_axis_and_remaps_the_picked_file() {
    use iced::{Event, Rectangle, Size, mouse, widget::shader::Program};
    let mut points = Points::from([
        ("early".into(), point(10.0, 1000, 1.0)),
        ("picked".into(), point(20.0, 3000, 1.0)),
        ("late".into(), point(30.0, 5000, 1.0)),
    ]);
    let mut chart = Chart::scatter(Mode::Ppt, &points, &ViewerState::default()).unwrap();
    let bounds = Rectangle::with_size(Size::new(800.0, 500.0));
    let mut state = Default::default();
    let mut send = |chart: &mut Chart, event| {
        if let Some(msg) = Program::update(
            &chart.plot,
            &mut state,
            &Event::Mouse(event),
            bounds,
            mouse::Cursor::Available(bounds.center()),
        )
        .and_then(|action| action.into_inner().0)
        {
            chart.update(msg);
        }
    };
    let motion = mouse::Event::CursorMoved {
        position: bounds.center(),
    };
    send(&mut chart, motion);
    send(
        &mut chart,
        mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x: 80.0, y: 0.0 },
        },
    );
    let range = chart.x_range().unwrap();
    let series_id = chart.plot.series_ids()[0];
    chart.on_pick(HoverPickEvent::Pick(PointId {
        series_id,
        point_index: 1,
    }));
    points.remove(Path::new("early"));
    assert!(chart.retain_points(&points));
    send(&mut chart, motion);
    assert_eq!(chart.x_range().unwrap(), range);
    assert_eq!(chart.selected(), Some(Path::new("picked")));
    assert_eq!(
        chart.plot.point_position(PointId {
            series_id,
            point_index: 0
        }),
        Some([2.0, 2.0])
    );
    points.remove(Path::new("picked"));
    assert!(chart.retain_points(&points));
    assert_eq!(chart.selected(), None);
}

#[test]
fn ppv_pick_uses_plotted_rows_not_input_indices() {
    let points = BTreeMap::from([
        ("a/skipped".into(), point(0.0, 0, 0.0)),
        ("b/point".into(), point(1.0, 0, 2.0)),
        ("c/skipped".into(), point(f32::NAN, 0, 1.0)),
        ("d/point".into(), point(2.0, 0, 4.0)),
    ]);
    let mut chart = Chart::scatter(Mode::Ppv, &points, &ViewerState::default()).unwrap();
    let id = PointId {
        series_id: chart.plot.series_ids()[0],
        point_index: 1,
    };
    assert_eq!(chart.plot.point_position(id), Some([2.0, 0.5]));
    chart.on_pick(HoverPickEvent::Pick(id));
    assert_eq!(chart.selected(), Some(Path::new("d/point")));
    chart.on_pick(HoverPickEvent::Hover(PointId {
        point_index: 0,
        ..id
    }));
    assert_eq!(chart.selected(), Some(Path::new("d/point")));
    chart.on_pick(HoverPickEvent::Pick(id));
    assert_eq!(chart.selected(), None);
    chart.on_pick(HoverPickEvent::Pick(PointId {
        point_index: 2,
        ..id
    }));
    chart.on_pick(HoverPickEvent::Pick(PointId {
        series_id: Series::circles(vec![], 1.0).id,
        ..id
    }));
    assert_eq!(chart.selected(), None);
}
