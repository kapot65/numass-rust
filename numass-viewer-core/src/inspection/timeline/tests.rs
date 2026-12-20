use super::*;
use crate::inspection::{Hit, ViewerState};
use numass_processing::{
    numass::{
        NumassMeta, Reply, ReplyStatus,
        protos::rsb_event::{
            Point,
            point::{Channel, channel::Block, channel::block::Frame},
        },
    },
    postprocess::PostProcessStep,
    preprocess::{PreprocessParams, PreprocessStep, TimestampParams},
    process::{Algorithm, ProcessParams},
};

fn open(records: &[(u64, &[(u64, i16)])], timestamps: TimestampParams) -> Inspection {
    let meta = NumassMeta::Reply(Reply::AcquirePoint {
        acquisition_time: 2.0,
        start_time: Default::default(),
        end_time: Default::default(),
        external_meta: None,
        config: None,
        zero_suppression: None,
        status: ReplyStatus::Ok,
    });
    let channels = records
        .iter()
        .map(|&(id, records)| Channel {
            id,
            blocks: vec![Block {
                frames: records
                    .iter()
                    .map(|&(time, value)| Frame {
                        time,
                        data: value.to_ne_bytes().to_vec(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    Inspection::open(
        meta,
        Point {
            channels,
            ..Default::default()
        },
        timestamps,
    )
    .unwrap()
}

fn settings() -> ViewerState {
    let mut settings = ViewerState {
        preprocess: PreprocessParams::empty(),
        process: ProcessParams {
            algorithm: Algorithm::Max {},
            convert_to_kev: false,
        },
        ..Default::default()
    };
    settings.post_process.steps = vec![PostProcessStep::SuppressBelowAmplitude { threshold: 5.0 }];
    settings
}

fn query() -> TimelineQuery {
    TimelineQuery {
        window: None,
        bin_ms: 10,
        each: false,
        band: None,
        context: true,
    }
}

#[test]
fn frames_use_prepared_physical_indices_even_without_visible_hits() {
    let wrapped = 100_u64.wrapping_sub(2_000_000_000);
    let mut point = open(
        &[
            (0, &[(0, 10), (50, 1), (wrapped, 20), (110, 10)]),
            (1, &[(50, 2)]),
        ],
        TimestampParams::default(),
    );
    point.process(&settings()).unwrap();
    let view = point
        .timeline(&TimelineQuery {
            window: Some(50..110),
            band: Some(30.0..40.0),
            context: false,
            ..query()
        })
        .unwrap();
    assert!(view.events.is_empty());
    assert_eq!(point.empty_frames(), [1]);
    let empty = point
        .thumbnail(view.frames[0].frame.unwrap() as usize)
        .unwrap();
    assert_eq!((empty.index, empty.time_ns, empty.curves.len()), (1, 50, 2));
    assert_eq!(
        view.frames
            .iter()
            .map(|m| (m.time_ns, m.frame, m.count))
            .collect::<Vec<_>>(),
        [(50, Some(1), 1), (100, Some(2), 1)]
    );
}

#[test]
fn dense_frames_keep_gaps_and_exact_singletons_until_zoom() {
    let start = u64::MAX - 1024 * 4096;
    let mut records = vec![(start - 1, 1)];
    records.extend((0..2048).map(|i| (start + i, 1)));
    records.push((u64::MAX - 1, 1));
    let mut point = open(&[(0, &records)], TimestampParams::empty());
    point.process(&settings()).unwrap();
    let start = i128::from(start);
    let end = i128::from(u64::MAX);
    let mut q = TimelineQuery {
        window: Some(start..end),
        ..query()
    };
    let overview = point.timeline(&q).unwrap();
    assert_eq!(overview.frames.len(), 2);
    let cluster = &overview.frames[0];
    assert_eq!(
        (cluster.time_ns, cluster.frame, cluster.count),
        (start + 2048, None, 2048)
    );
    let rare = &overview.frames[1];
    assert_eq!(
        (rare.time_ns, rare.frame, rare.count),
        (end - 1, Some(2049), 1)
    );

    q.window = Some(start..end - 1);
    let zoom = point.timeline(&q).unwrap();
    assert_eq!(zoom.frames.len(), 2048);
    for (i, mark) in zoom.frames.iter().enumerate() {
        assert_eq!(
            (mark.time_ns, mark.frame, mark.count),
            (start + i as i128, Some(i as u32 + 1), 1)
        );
    }
}

#[test]
fn thumbnail_without_apply_returns_all_raw_channels_in_adc() {
    let point = open(
        &[(4, &[(10, 1), (20, 30001)]), (1, &[(20, -9)])],
        TimestampParams::empty(),
    );
    let thumbnail = point.thumbnail(1).unwrap();
    assert_eq!(
        (thumbnail.index, thumbnail.time_ns, thumbnail.processed),
        (1, 20, false)
    );
    let curves = &thumbnail.curves;
    assert_eq!(curves.len(), 2);
    assert_eq!(curves[0].channel, 1);
    assert_eq!(curves[0].points, [[0.0, -9.0]]);
    assert_eq!(curves[1].channel, 4);
    assert_eq!(curves[1].points, [[0.0, 30001.0]]);
    assert!(point.thumbnail(2).is_err());
}

#[test]
fn thumbnail_bounds_each_curve_without_losing_endpoints_or_reversing_peaks() {
    let mut point = open(
        &[(1, &[(50, 0)]), (3, &[(50, 0)])],
        TimestampParams::empty(),
    );
    for channel in &mut point.channels {
        let mut samples = vec![0_i16; 4002];
        samples[0] = 7;
        samples[172] = 600;
        samples[173] = -300;
        samples[3456] = -700;
        samples[3457] = 400;
        samples[4001] = 11;
        channel.data = bytemuck::cast_slice(&samples).to_vec();
    }
    let thumbnail = point.thumbnail(0).unwrap();
    assert_eq!(thumbnail.curves.len(), 2);
    for curve in thumbnail.curves {
        assert!(curve.points.len() <= 400);
        assert!(curve.points.windows(2).all(|p| p[0][0] < p[1][0]));
        let peaks: Vec<_> = curve.points.into_iter().filter(|p| p[1] != 0.0).collect();
        assert_eq!(
            peaks,
            [
                [0.0, 7.0],
                [172.0 * 8.0, 600.0],
                [173.0 * 8.0, -300.0],
                [3456.0 * 8.0, -700.0],
                [3457.0 * 8.0, 400.0],
                [4001.0 * 8.0, 11.0],
            ]
        );
    }
}

#[test]
fn thumbnail_replays_local_fir_with_delay_in_ns_and_samples_in_adc() {
    let mut point = open(&[(0, &[(100, 0)])], TimestampParams::empty());
    point.channels[0].data = bytemuck::cast_slice(&[0_i16, 40, 120, 240]).to_vec();
    let mut settings = settings();
    settings.process.convert_to_kev = true;
    settings.preprocess.steps = vec![PreprocessStep::Fir {
        left: 1,
        center: 0,
        right: 1,
    }];
    point.process(&settings).unwrap();
    assert!(point.applied.as_ref().unwrap().point.is_none());
    let thumbnail = point.thumbnail(0).unwrap();
    assert!(thumbnail.processed);
    assert_eq!(thumbnail.time_ns, 100);
    assert_eq!(
        thumbnail.curves[0].points,
        [[16.0, 20.0], [24.0, 40.0], [32.0, 60.0]]
    );
}

#[test]
fn thumbnail_uses_retained_script_samples_or_raw_never_single_frame_replay() {
    let mut point = open(&[(0, &[(100, 1), (200, 7)])], TimestampParams::empty());
    let mut settings = settings();
    settings.preprocess.steps = vec![PreprocessStep::Script {
        source: r#"
            local calls = 0
            return function(frame, trace)
                calls += 1
                frame[0].delay = calls
                frame[0].samples[1] = if trace then 999 else 10 * calls
            end
        "#
        .into(),
    }];
    point.process(&settings).unwrap();
    let thumbnail = point.thumbnail(1).unwrap();
    assert!(thumbnail.processed);
    assert_eq!(thumbnail.curves[0].points, [[16.0, 20.0]]);

    point
        .applied
        .as_mut()
        .unwrap()
        .point
        .as_mut()
        .unwrap()
        .remove(&200);
    let assert_raw = |point: &Inspection| {
        let fallback = point.thumbnail(1).unwrap();
        assert!(!fallback.processed);
        assert_eq!(fallback.curves[0].points, [[0.0, 7.0]]);
    };
    assert_raw(&point);
    point.applied.as_mut().unwrap().point = None;
    assert_raw(&point);
}

#[test]
fn thumbnail_falls_back_to_raw_when_fir_empties_the_samples() {
    let mut point = open(&[(0, &[(100, 17)])], TimestampParams::empty());
    let mut settings = settings();
    settings.preprocess.steps = vec![PreprocessStep::Fir {
        left: 1,
        center: 0,
        right: 1,
    }];
    point.process(&settings).unwrap();
    let thumbnail = point.thumbnail(0).unwrap();
    assert!(!thumbnail.processed);
    assert_eq!(thumbnail.curves[0].points, [[0.0, 17.0]]);
}

#[test]
fn zoom_and_band_filter_only_visible_dots_not_the_domain_or_selection() {
    let mut point = open(
        &[(0, &[(0, 5), (10, 10), (20, 20), (30, 30)])],
        TimestampParams::empty(),
    );
    point.process(&settings()).unwrap();
    let mut q = TimelineQuery {
        window: Some(2..22),
        band: Some(10.0..20.0),
        ..query()
    };
    let selection = point.select(q.band.clone());
    let view = point.timeline(&q).unwrap();
    assert_eq!(view.domain, -8..2_000_000_000);
    assert_eq!(view.window, 2..22);
    assert_eq!(
        view.events
            .iter()
            .map(|e| (e.frame, e.matched))
            .collect::<Vec<_>>(),
        [(Some(1), true), (Some(2), false)]
    );
    q.context = false;
    let filtered = point.timeline(&q).unwrap();
    assert_eq!(filtered.events.len(), 1);
    assert_eq!(filtered.events[0].frame, Some(selection.frames[0]));
    assert_eq!(point.select(q.band.clone()), selection);
    assert_eq!(filtered.domain, view.domain);
    q.window = Some(i128::MIN..0);
    assert_eq!(point.timeline(&q).unwrap().window, -8..0);
    q.window = Some(Range {
        start: i128::MAX,
        end: i128::MIN,
    });
    assert_eq!(point.timeline(&q).unwrap().window, view.domain);
}

#[test]
fn partial_bins_count_every_prepared_member_even_without_final_hits() {
    let mut point = open(
        &[
            (
                2,
                &[(0, 1), (9_999_999, 1), (30_000_000, 1), (40_000_000, 1)],
            ),
            (1, &[(0, 1), (39_000_000, 1)]),
        ],
        TimestampParams::empty(),
    );
    point.process(&settings()).unwrap();
    let mut q = TimelineQuery {
        window: Some(5_000_000..31_000_000),
        context: false,
        band: Some(50.0..60.0),
        ..query()
    };
    let bins = |q: &TimelineQuery| {
        point
            .timeline(q)
            .unwrap()
            .triggers
            .into_iter()
            .map(|t| (t.start_ns, t.channel, t.count))
            .collect::<Vec<_>>()
    };
    assert_eq!(bins(&q), [(0, None, 3), (30_000_000, None, 2)]);
    q.each = true;
    assert_eq!(
        bins(&q),
        [
            (0, Some(1), 1),
            (0, Some(2), 2),
            (30_000_000, Some(1), 1),
            (30_000_000, Some(2), 1)
        ]
    );
    q.each = false;
    q.window = Some(0..30_000_000);
    q.bin_ms = 0;
    assert_eq!(bins(&q), [(0, None, 2), (9_000_000, None, 1)]);
    assert!(point.timeline(&q).unwrap().amplitude.contains(&0.0));
}

#[test]
fn single_calibrated_hit_beyond_u64_keeps_nanosecond_precision() {
    let mut point = open(&[(0, &[(u64::MAX, 100)])], TimestampParams::empty());
    let mut settings = settings();
    settings.process.convert_to_kev = true;
    point.process(&settings).unwrap();
    let hit = &mut point.applied.as_mut().unwrap().hits[0];
    hit.position = 9;
    let amplitude = hit.amplitude;
    let time = i128::from(u64::MAX) + 1;
    let view = point
        .timeline(&TimelineQuery {
            window: Some(time..i128::MAX),
            ..query()
        })
        .unwrap();
    assert_eq!(view.domain, 0..time + 1);
    assert_eq!(view.window, time..time + 1);
    assert_eq!(view.events[0].time_ns, time);
    assert!(view.kev);
    assert!(view.amplitude.contains(&amplitude));
    assert_eq!(view.events[0].amplitude, amplitude);
    assert_eq!(point.timeline(&query()).unwrap().triggers.len(), 1);
}

#[test]
fn million_hits_preserve_density_context_and_rare_cells_until_zoom() {
    let mut point = open(
        &[(0, &[(8, 10), (1_000_000_008, 20)])],
        TimestampParams::empty(),
    );
    point.process(&settings()).unwrap();
    let hits = &mut point.applied.as_mut().unwrap().hits;
    *hits = (0..1_000_000)
        .map(|i| Hit {
            frame: 0,
            channel: 0,
            position: u64::from(i),
            ordinal: i,
            amplitude: if i == 9 {
                500.0
            } else if i % 2 == 0 {
                10.0
            } else {
                9.99
            },
        })
        .collect();
    hits.push(Hit {
        frame: 1,
        position: 0,
        amplitude: 10.0,
        channel: 0,
        ordinal: 0,
    });
    let mut q = TimelineQuery {
        band: Some(10.0..11.0),
        ..query()
    };
    let view = point.timeline(&q).unwrap();
    assert!(view.events.len() <= 512 * 64 * 2);
    assert_eq!(view.events.iter().map(|e| e.count).sum::<u32>(), 1_000_001);
    assert_eq!(
        view.events
            .iter()
            .filter(|e| e.matched)
            .map(|e| e.count)
            .sum::<u32>(),
        500_001
    );
    assert!(
        view.events
            .iter()
            .all(|e| e.count == 1 || e.frame.is_none())
    );
    assert!(
        view.events
            .iter()
            .any(|e| e.amplitude == 500.0 && !e.matched)
    );
    assert!(view.events.iter().any(|e| e.time_ns == 1_000_000_000));
    q.context = false;
    let filtered = point.timeline(&q).unwrap();
    assert!(filtered.events.iter().all(|e| e.matched));
    assert_eq!(
        filtered.events.iter().map(|e| e.count).sum::<u32>(),
        500_001
    );
    q.window = Some(8..12);
    let zoom = point.timeline(&q).unwrap();
    assert_eq!(
        zoom.events
            .iter()
            .map(|e| (e.time_ns, e.frame, e.count))
            .collect::<Vec<_>>(),
        [(8, Some(0), 1), (10, Some(0), 1)]
    );
}

#[test]
fn long_sparse_trigger_views_keep_actual_peak_bins_per_channel() {
    let peak = 20_000_000_000_000_u64;
    let mut records: Vec<_> = (0..40_000_u64).map(|i| (i * 1_000_000_000, 1)).collect();
    records.push((peak + 1, 1));
    let mut point = open(&[(0, &records), (1, &records)], TimestampParams::empty());
    point.process(&settings()).unwrap();
    let mut q = TimelineQuery {
        bin_ms: 1,
        each: true,
        ..query()
    };
    let view = point.timeline(&q).unwrap();
    assert!(view.triggers.len() <= 512 * 2);
    for id in 0..2 {
        assert!(
            view.triggers
                .iter()
                .any(|t| t.start_ns == i128::from(peak) && t.count == 2 && t.channel == Some(id))
        );
    }
    q.each = false;
    let sum = point.timeline(&q).unwrap();
    assert!(sum.triggers.len() <= 512);
    assert_eq!(sum.triggers.iter().map(|t| t.count).max(), Some(4));
    q.window = Some(i128::from(peak) - 1_000_000_000..i128::from(peak) + 1);
    assert_eq!(point.timeline(&q).unwrap().triggers.len(), 2);
}

#[test]
fn applied_hits_use_signed_time_and_prepared_metadata() {
    let wrapped = 100_u64.wrapping_sub(2_000_000_000);
    let mut point = open(
        &[(1, &[(0, 10), (50, 1), (wrapped, 20)])],
        TimestampParams::default(),
    );
    assert!(point.timeline(&query()).is_err());
    point.process(&settings()).unwrap();
    let view = point.timeline(&query()).unwrap();
    assert_eq!(view.acquisition_ns, 2_000_000_000);
    assert_eq!(view.domain, -8..2_000_000_000);
    assert_eq!(view.window, view.domain);
    assert_eq!(view.stats.repaired, 1);
    assert_eq!(view.bad, [0..1_000_000_000, 1_000_000_000..2_000_000_000]);
    assert!(!view.kev);
    assert!(view.amplitude.start <= 10.0 && view.amplitude.end >= 20.0);
    let events: Vec<_> = view
        .events
        .iter()
        .map(|e| {
            (
                e.time_ns,
                e.amplitude,
                e.channel,
                e.frame,
                e.matched,
                e.count,
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            (-8, 10.0, 1, Some(0), true, 1),
            (92, 20.0, 1, Some(2), true, 1)
        ]
    );
}
