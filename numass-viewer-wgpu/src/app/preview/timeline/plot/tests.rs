use super::*;
use numass_viewer_core::inspection::timeline::{COLUMNS, FRAME_COLUMNS, FrameMark, ROWS};

const START: i128 = 10_000_000_000_000_000;

fn timeline(span: i128) -> Timeline {
    Timeline {
        domain: 0..START + span,
        window: START..START + span,
        acquisition_ns: (START + span) as u64,
        bad: vec![],
        stats: Default::default(),
        triggers: vec![],
        frames: vec![],
        events: vec![],
        amplitude: 0.0..10.,
        kev: false,
    }
}

#[test]
fn compact_split_shows_a_scale_not_just_zero() {
    for (lo, hi, height, counts) in [(0., 3., 24., true), (-400., 3900., 43., false)] {
        let marks = ticks(lo, hi, height, counts);
        assert!(marks.len() >= 2, "{marks:?}");
        assert!(
            marks
                .iter()
                .all(|&tick| iced_plot::default_formatter(tick) != "-0")
        );
    }
}

#[test]
fn compact_split_reserves_separate_tracks_and_one_time_axis() {
    let data = timeline(1000);
    for height in [110., 125., 155.] {
        let size = Size::new(240., height);
        let plot = Plot::new(&data, size, true).unwrap();
        let frames = plot.frames.as_ref().unwrap();
        assert!(plot.trigger.end - plot.trigger.start >= 18.);
        assert!(plot.bundle.start - plot.trigger.end >= 16.);
        assert!(plot.bundle.end - plot.bundle.start >= 24.);
        assert!(frames.start - plot.bundle.end >= 7.);
        assert!(frames.end - frames.start >= 14.);
        assert!(height - plot.bottom() >= 18.);
        let hidden = Plot::new(&data, size, false).unwrap();
        assert!(hidden.frames.is_none());
        assert_eq!(hidden.bundle.end, plot.bottom());
        assert_eq!(hidden.x(START + 1), plot.x(START + 1));
    }
    assert!(Plot::new(&data, Size::new(LEFT + RIGHT, 110.), true).is_none());
}

#[test]
fn picks_nearest_real_frame_with_matches_winning_only_ties() {
    let dot = |offset: i128, frame, matched| Dot {
        time_ns: START + offset,
        amplitude: 5.,
        channel: 7,
        frame: Some(frame),
        matched,
        count: 1,
    };
    let mut data = timeline(1000);
    data.events = vec![dot(498, 42, false), dot(502, 13, true), dot(1000, 99, true)];
    let size = Size::new(LEFT + 1000. + RIGHT, 155.);
    let event = |index| {
        Some(Target::Frame {
            index,
            channel: Some(7),
        })
    };
    for frames in [false, true] {
        let plot = Plot::new(&data, size, frames).unwrap();
        let y = plot.point(&data.events[0]).unwrap().y;
        let at = |x| pick(&data, size, Point::new(LEFT + x, y), frames);
        assert_eq!(at(500.), event(13));
        assert_eq!(at(498.), event(42));
        assert_eq!(at(491.), event(42));
        assert_eq!(at(490.), None);
        assert_eq!(at(999.), None);
    }
}

#[test]
fn frame_density_owns_its_column_not_the_gaps_or_nearby_tick() {
    let mut data = timeline(10 * FRAME_COLUMNS as i128);
    data.frames = vec![
        FrameMark {
            time_ns: START + 15,
            count: 12,
            frame: None,
        },
        FrameMark {
            time_ns: START + 21,
            count: 1,
            frame: Some(89),
        },
        FrameMark {
            time_ns: data.window.end - 5,
            count: 4,
            frame: None,
        },
    ];
    for width in [256., 2048.] {
        let size = Size::new(LEFT + width + RIGHT, 110.);
        let plot = Plot::new(&data, size, true).unwrap();
        let y = plot.bottom() - 6.;
        let at = |col: f32| {
            pick(
                &data,
                size,
                Point::new(LEFT + col * width / FRAME_COLUMNS as f32, y),
                true,
            )
        };
        assert_eq!(at(0.5), None);
        assert_eq!(at(1.), Some(Target::Density { count: 12 }));
        assert_eq!(at(1.99), Some(Target::Density { count: 12 }));
        assert_eq!(
            at(2.1),
            Some(Target::Frame {
                index: 89,
                channel: None
            })
        );
        assert_eq!(at(5.5), None);
        assert_eq!(
            at(FRAME_COLUMNS as f32 - 0.01),
            Some(Target::Density { count: 4 })
        );
    }
}

#[test]
fn bundle_density_uses_the_whole_cell_not_a_box_centered_on_its_peak() {
    let mut data = timeline(100 * COLUMNS as i128);
    data.amplitude = 0.0..ROWS as f32;
    let peak = Dot {
        time_ns: START + 199,
        amplitude: 2.99,
        channel: 5,
        frame: None,
        matched: false,
        count: 17,
    };
    data.events = vec![
        Dot {
            time_ns: START + 200,
            frame: Some(91),
            matched: true,
            count: 1,
            ..peak.clone()
        },
        peak,
    ];
    let size = Size::new(LEFT + COLUMNS as f32 * 4. + RIGHT, 155.);
    let plot = Plot::new(&data, size, true).unwrap();
    let row = (plot.bundle.end - plot.bundle.start) / ROWS as f32;
    let at = |x: f32, amplitude: f32| {
        pick(
            &data,
            size,
            Point::new(LEFT + x, plot.bundle.end - row * amplitude),
            true,
        )
    };
    assert_eq!(at(4., 2.), Some(Target::Density { count: 17 }));
    assert_eq!(at(7.99, 2.99), Some(Target::Density { count: 17 }));
    assert_eq!(
        at(8., 2.99),
        Some(Target::Frame {
            index: 91,
            channel: Some(5)
        })
    );
    assert_eq!(at(3.99, 2.5), None);
    assert_eq!(at(4.1, 3.1), None);
    assert_eq!(at(4.1, 1.9), None);
}

#[test]
fn outer_edges_include_the_last_cell_but_not_out_of_window_marks() {
    let mut data = timeline(10_000_000_000);
    let end = data.window.end;
    let peak = Dot {
        time_ns: end - 1,
        amplitude: data.amplitude.end,
        channel: 0,
        frame: None,
        matched: true,
        count: 6,
    };
    data.events = vec![
        Dot {
            time_ns: end,
            count: 10,
            ..peak.clone()
        },
        Dot {
            amplitude: 0.,
            count: 3,
            ..peak.clone()
        },
        peak,
    ];
    data.frames = vec![FrameMark {
        time_ns: end - 1,
        frame: Some(34),
        count: 1,
    }];
    let size = Size::new(420., 110.);
    let plot = Plot::new(&data, size, true).unwrap();
    let right = size.width - RIGHT;
    assert_eq!(plot.visible_x(end - 1), Some(right));
    assert_eq!(plot.visible_x(end), None);
    let at = |y| pick(&data, size, Point::new(right, y), true);
    assert_eq!(at(plot.bundle.start), Some(Target::Density { count: 6 }));
    assert_eq!(at(plot.bundle.end), Some(Target::Density { count: 3 }));
    assert_eq!(
        at(plot.bottom()),
        Some(Target::Frame {
            index: 34,
            channel: None
        })
    );
}

#[test]
fn picks_empty_frames_at_true_times_only_inside_the_visible_track() {
    let mut data = timeline(1000);
    let tick = |offset: i128, index| FrameMark {
        time_ns: START + offset,
        frame: Some(index),
        count: 1,
    };
    data.frames = vec![tick(0, 12), tick(2, 34), tick(999, 56), tick(1000, 78)];
    let size = Size::new(LEFT + 1000. + RIGHT, 110.);
    let plot = Plot::new(&data, size, true).unwrap();
    let track = plot.frames.as_ref().unwrap();
    let y = (track.start + track.end) / 2.;
    let at = |x| pick(&data, size, Point::new(LEFT + x, y), true);
    let frame = |index| {
        Some(Target::Frame {
            index,
            channel: None,
        })
    };
    assert_eq!(at(0.), frame(12));
    assert_eq!(at(1.75), frame(34));
    assert_eq!(at(999.5), frame(56));
    assert_eq!(at(-0.5), None);
    assert_eq!(at(1000.5), None);
    assert_eq!(at(10.), None);
    assert_eq!(pick(&data, size, Point::new(LEFT, y), false), None);
    assert_eq!(
        pick(&data, size, Point::new(LEFT, track.start - 1.), true),
        None
    );
}
