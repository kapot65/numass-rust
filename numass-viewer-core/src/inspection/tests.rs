mod preview;

use super::*;
use numass_processing::numass::{
    Reply, ReplyStatus,
    protos::rsb_event::point::{Channel, channel::Block, channel::block::Frame},
};
#[cfg(not(target_arch = "wasm32"))]
use numass_processing::prepare::prepare_point;

fn meta() -> NumassMeta {
    NumassMeta::Reply(Reply::AcquirePoint {
        acquisition_time: 10.0,
        start_time: Default::default(),
        end_time: Default::default(),
        external_meta: None,
        config: None,
        zero_suppression: None,
        status: ReplyStatus::Ok,
    })
}

fn channel(id: u64, records: &[(u64, i16)]) -> Channel {
    Channel {
        id,
        blocks: records
            .iter()
            .map(|&(time, sample)| Block {
                frames: vec![Frame {
                    time,
                    data: sample.to_ne_bytes().to_vec(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn indexes_physical_frames_across_blocks_without_events() {
    let point = rsb_event::Point {
        channels: vec![channel(4, &[(90, -3), (30, 7)]), channel(1, &[(90, 5)])],
        ..Default::default()
    };
    let inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    assert_eq!(inspection.count(), 2);
    let last = inspection.frame(1).unwrap();
    assert_eq!((last.index, last.count, last.time_ns), (1, 2, 90));
    let mut expected = DebugTrace::default();
    trace_raw_frame(&[(1, &[5_i16][..]), (4, &[-3][..])].into(), &mut expected);
    assert_eq!(last.trace, expected);

    let first = inspection.frame(0).unwrap();
    assert_eq!((first.index, first.count, first.time_ns), (0, 2, 30));
    assert_eq!(first.trace.curves.unwrap().len(), 1);
    assert_eq!(inspection.frame(1).unwrap().trace, last.trace);
}

#[test]
fn locates_original_frame_after_underflow_repair_reorders_it() {
    let wrapped = 100_u64.wrapping_sub(10_000_000_000);
    let point = rsb_event::Point {
        channels: vec![channel(0, &[(0, 7), (wrapped, 7), (200, 7)])],
        ..Default::default()
    };
    let raw = Inspection::open(meta(), point.clone(), TimestampParams::empty()).unwrap();
    let selected = raw.frame(2).unwrap();
    assert_eq!(selected.time_ns, wrapped);
    assert_eq!(selected.origin, 1);

    let repaired = Inspection::open(meta(), point, TimestampParams::default()).unwrap();
    assert_eq!(repaired.locate(selected.origin), Some(1));
    let restored = repaired.frame(1).unwrap();
    assert_eq!(restored.time_ns, 100);
    assert_eq!(raw.locate(restored.origin), Some(2));
}

#[test]
fn repair_drops_origins_without_renumbering_survivors() {
    // The 20 s segment anchors at 200 ns (a duplicate) and exceeds the 11 s bound at 32 s.
    let records = [0, 200, 20_000_000_000, 30_000_000_000, 32_000_000_000, 100];
    let point = rsb_event::Point {
        channels: vec![channel(0, &records.map(|time| (time, 7)))],
        ..Default::default()
    };
    let raw = Inspection::open(meta(), point.clone(), TimestampParams::empty()).unwrap();
    let timestamps = TimestampParams {
        repair: true,
        drop_duplicates: true,
    };
    let repaired = Inspection::open(meta(), point, timestamps).unwrap();
    assert_eq!(repaired.count(), 4);
    assert_eq!(repaired.locate(raw.frame(3).unwrap().origin), None);
    assert_eq!(repaired.locate(raw.frame(5).unwrap().origin), None);
    assert_eq!(repaired.locate(raw.frame(4).unwrap().origin), Some(3));
    assert_eq!(repaired.frame(1).unwrap().origin, 5);
}

#[test]
fn locate_accepts_every_member_of_a_repaired_trigger() {
    let wrapped = 100_u64.wrapping_sub(10_000_000_000);
    let point = rsb_event::Point {
        channels: vec![
            channel(4, &[(0, 7), (100, 7)]),
            channel(1, &[(wrapped, 7), (200, 7)]),
        ],
        ..Default::default()
    };
    let raw = Inspection::open(meta(), point.clone(), TimestampParams::empty()).unwrap();
    let repaired = Inspection::open(meta(), point, TimestampParams::default()).unwrap();
    assert_eq!((raw.count(), repaired.count()), (4, 3));
    let grouped = repaired.frame(1).unwrap();
    assert_eq!((grouped.time_ns, grouped.origin), (100, 1));
    assert_eq!(repaired.locate(raw.frame(1).unwrap().origin), Some(1));
    assert_eq!(repaired.locate(raw.frame(3).unwrap().origin), Some(1));
    assert_eq!(repaired.locate(raw.frame(2).unwrap().origin), Some(2));
    assert_eq!(repaired.locate(u64::MAX), None);
}

fn max_settings() -> ViewerState {
    use numass_processing::{
        preprocess::PreprocessParams,
        process::{Algorithm, ProcessParams},
    };

    ViewerState {
        preprocess: PreprocessParams::empty(),
        process: ProcessParams {
            algorithm: Algorithm::Max {},
            convert_to_kev: false,
        },
        ..Default::default()
    }
}

#[test]
fn empty_frames_use_final_events_on_any_channel_before_band_filtering() {
    use numass_processing::postprocess::PostProcessStep;

    let point = rsb_event::Point {
        channels: vec![
            channel(0, &[(10, 1), (20, 1), (30, 10), (40, 2), (50, 11), (60, 1)]),
            channel(1, &[(20, 110), (30, 20)]),
        ],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    assert!(inspection.empty_frames().is_empty());
    let mut settings = max_settings();
    settings
        .post_process
        .steps
        .push(PostProcessStep::SuppressBelowAmplitude { threshold: 5.0 });
    inspection.process(&settings).unwrap();
    assert_eq!(inspection.select(Some(10.0..20.0)).frames, [2, 4]);
    assert_eq!(inspection.empty_frames(), [0, 3, 5]);
    settings.post_process.steps.clear();
    inspection.process(&settings).unwrap();
    assert!(inspection.empty_frames().is_empty());
}

#[test]
fn reselects_final_hits_by_half_open_band_on_physical_frames() {
    use numass_processing::postprocess::PostProcessStep;

    let point = rsb_event::Point {
        channels: vec![
            channel(1, &[(50, 110), (30, 20), (20, 10), (10, 1), (40, 10)]),
            channel(0, &[(20, 19)]),
        ],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings
        .post_process
        .steps
        .push(PostProcessStep::SuppressBelowAmplitude { threshold: 5.0 });
    inspection.process(&settings).unwrap();
    assert_eq!(inspection.count(), 5);
    assert_eq!(
        inspection.select(Some(10.0..20.0)),
        Selection {
            frames: vec![1, 3],
            events: 3
        }
    );
    assert_eq!(inspection.select(Some(21.0..100.0)), Selection::default());
    assert_eq!(
        inspection.select(None),
        Selection {
            frames: vec![1, 2, 3, 4],
            events: 5
        }
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn merged_frames_on_both_sides_of_a_batch_boundary_match_whole_point() {
    use numass_processing::{postprocess::PostProcessStep, storage, utils};

    let boundary = BATCH_FRAMES as u64;
    let records: Vec<_> = (0..=boundary).map(|time| (time, 1)).collect();
    let point = rsb_event::Point {
        channels: vec![
            channel(0, &records),
            channel(1, &[(boundary - 1, 10), (boundary, 20)]),
        ],
        ..Default::default()
    };
    let mut settings = max_settings();
    settings.preprocess.steps.push(PreprocessStep::Merge {});
    settings
        .post_process
        .steps
        .push(PostProcessStep::SuppressBelowAmplitude { threshold: 11.0 });
    let mut inspection = Inspection::open(meta(), point.clone(), TimestampParams::empty()).unwrap();
    assert_eq!(inspection.batch_end(0), BATCH_FRAMES);
    let (events, _) = storage::process_loaded_point(
        Some(meta()),
        point,
        &settings.preprocess,
        &settings.process,
        Some(&settings.post_process),
    )
    .unwrap();
    let expected = utils::events_to_histogram(events, settings.histogram.clone());
    let actual = inspection.process(&settings).unwrap();
    assert_eq!(actual.channels, expected.channels);
    assert!(inspection.applied.as_ref().unwrap().point.is_none());
    for (index, amplitude) in [(BATCH_FRAMES - 1, 11.0), (BATCH_FRAMES, 21.0)] {
        let details = inspection.frame(index).unwrap().details.unwrap();
        assert_eq!(details.processed.len(), 1);
        assert_eq!(details.processed[0].points, [[0.0, amplitude]]);
        assert_eq!(details.final_events[0].points, [[0.0, amplitude]]);
    }
    assert_eq!(
        inspection.select(None),
        Selection {
            frames: vec![BATCH_FRAMES as u32 - 1, BATCH_FRAMES as u32],
            events: 2,
        }
    );
    assert_eq!(
        inspection.select(Some(21.0..22.0)).frames,
        [BATCH_FRAMES as u32]
    );
}

#[test]
fn scripts_keep_one_closure_across_batch_boundaries() {
    let records: Vec<_> = (0..=BATCH_FRAMES as u64).map(|time| (time, 0)).collect();
    let point = rsb_event::Point {
        channels: vec![channel(0, &records)],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings.preprocess.steps.push(PreprocessStep::Script {
        source: r#"
            local first = true
            return function(frame)
                if first then frame[0].samples[1] = 1 end
                first = false
            end
        "#
        .into(),
    });
    inspection.process(&settings).unwrap();
    assert_eq!(inspection.select(Some(1.0..2.0)).frames, [0]);
    let tail = inspection.frame(BATCH_FRAMES).unwrap().details.unwrap();
    assert_eq!(tail.processed[0].points, [[0.0, 0.0]]);
    assert_eq!(tail.final_events[0].points, [[0.0, 0.0]]);
}

#[test]
fn script_trace_is_frame_only_with_metadata_and_cannot_replace_applied_data() {
    let point = rsb_event::Point {
        channels: vec![channel(0, &[(100, 1), (200, 7)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings.preprocess.steps = vec![PreprocessStep::Invert {}, PreprocessStep::Script {
        source: r#"
            local seen = false
            return function(frame, trace)
                local c = frame[0]
                c.delay = 9000
                if trace then
                    assert(not seen, 'replayed previous frames')
                    assert(static_params.acquisition_time == 10 and static_params.bad_blocks[1] == 0)
                    host.hline(trace, {y = c.samples[1], name = 'input'})
                    for i = 1, 2 do host.log(trace, {message = 'input ' .. c.samples[1], timestamp = '42'}) end
                    c.samples[1] = 999
                    c.delay = 0
                end
                seen = true
            end
        "#.into(),
    }];
    inspection.process(&settings).unwrap();
    settings.preprocess.steps.clear();
    let details = inspection.frame(1).unwrap().details.unwrap();
    assert_eq!(details.processed[0].points, [[72_000.0, -7.0]]);
    assert_eq!(details.final_events[0].points, [[72_000.0, -7.0]]);
    let trace = details.diagnostics;
    assert_eq!(
        trace.markers.as_ref().unwrap()[0].points,
        [[72_000.0, -7.0]]
    );
    assert_eq!(trace.hlines.as_ref().expect("script geometry")[0].y, -7.0);
    let log = trace.stdout.as_ref().unwrap();
    assert_eq!(
        log.iter().filter(|line| line.message == "input -7").count(),
        2,
        "preserve deliberate repetitions within a single script run"
    );
    assert_eq!(log[0].timestamp.as_deref(), Some("42"));
    assert!(log.iter().any(|line| line.message.contains("Max")));
    assert!(
        log.iter()
            .any(|line| line.message.contains("Final") && line.message.contains("-7 ADC"))
    );
    assert_eq!(
        inspection.frame(1).unwrap().details.unwrap().diagnostics,
        trace
    );
    assert_eq!(inspection.select(Some(-7.0..-6.0)).frames, [1]);
}

#[test]
fn script_after_point_baseline_warns_instead_of_using_one_frame_statistics() {
    let point = rsb_event::Point {
        channels: vec![channel(0, &[(10, 10), (20, 10), (30, 20)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings.preprocess.steps = vec![
        PreprocessStep::Script {
            source: "return function(frame, trace) host.log(trace, {message = 'before'}) end"
                .into(),
        },
        PreprocessStep::Baseline(Baseline::Point {
            min: 0.0,
            max: 30.0,
            step: 1.0,
        }),
        PreprocessStep::Script {
            source: r#"return function(frame, trace)
                host.log(trace, {message = 'after'})
                frame[0].samples[1] *= 2
            end"#
                .into(),
        },
    ];
    inspection.process(&settings).unwrap();
    let details = inspection.frame(2).unwrap().details.unwrap();
    assert_eq!(details.processed[0].points, [[0.0, 19.0]]);
    assert_eq!(details.final_events[0].points, [[0.0, 19.0]]);
    let log = details.diagnostics.stdout.unwrap();
    assert_eq!(log[0].message, "before");
    assert!(!log.iter().any(|line| line.message == "after"));
    assert!(
        log.iter()
            .any(|line| line.message.contains("Luau") && line.message.contains("Baseline::Point"))
    );
}

#[test]
fn single_frame_point_has_complete_baseline_context_for_luau() {
    let point = rsb_event::Point {
        channels: vec![channel(0, &[(10, 10)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings.preprocess.steps = vec![
        PreprocessStep::Baseline(Baseline::Point {
            min: 0.0,
            max: 30.0,
            step: 1.0,
        }),
        PreprocessStep::Script {
            source:
                "return function(frame, trace) host.log(trace, {message = frame[0].samples[1]}) end"
                    .into(),
        },
    ];
    inspection.process(&settings).unwrap();
    let details = inspection.frame(0).unwrap().details.unwrap();
    assert_eq!(details.diagnostics.stdout.unwrap()[0].message, "-0.5");
}

#[test]
fn failed_script_diagnostics_do_not_discard_extraction_or_poison_next_frame() {
    let point = rsb_event::Point {
        channels: vec![channel(0, &[(10, 3), (20, 4)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings.preprocess.steps.push(PreprocessStep::Script {
        source: r#"return function(frame, trace)
            if trace and frame[0].samples[1] == 3 then error('diagnostic failure') end
            host.log(trace, {message = 'ok'})
        end"#
            .into(),
    });
    inspection.process(&settings).unwrap();
    let first = inspection.frame(0).unwrap().details.unwrap();
    assert_eq!(first.processed[0].points, [[0.0, 3.0]]);
    assert_eq!(first.final_events[0].points, [[0.0, 3.0]]);
    assert_eq!(first.diagnostics.markers.unwrap()[0].points, [[0.0, 3.0]]);
    assert!(
        first
            .diagnostics
            .stdout
            .unwrap()
            .iter()
            .any(|line| line.message.contains("diagnostic failure"))
    );
    let second = inspection.frame(1).unwrap().details.unwrap();
    assert_eq!(second.diagnostics.stdout.unwrap()[0].message, "ok");
    assert_eq!(inspection.select(None).events, 2);
}

#[test]
fn point_baseline_uses_the_same_peak_across_batch_boundaries() {
    let mut records: Vec<_> = (0..BATCH_FRAMES as u64).map(|time| (time, 10)).collect();
    records.push((BATCH_FRAMES as u64, 20));
    let point = rsb_event::Point {
        channels: vec![channel(0, &records)],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings
        .preprocess
        .steps
        .push(PreprocessStep::Baseline(Baseline::Point {
            min: 0.0,
            max: 30.0,
            step: 1.0,
        }));
    inspection.process(&settings).unwrap();
    // The global peak is 10.5, not the tail's own 20.5.
    let tail = inspection.frame(BATCH_FRAMES).unwrap().details.unwrap();
    assert_eq!(tail.processed[0].points, [[0.0, 9.5]]);
    assert_eq!(tail.final_events[0].points, [[0.0, 9.5]]);
    assert_eq!(
        inspection.select(Some(9.5..10.0)).frames,
        [BATCH_FRAMES as u32]
    );
}

#[test]
fn sample_budget_keeps_large_multichannel_frames_intact() {
    let mut first = channel(0, &[(0, 1), (1, 2)]);
    first.blocks[0].frames[0].data.resize(BATCH_BYTES - 2, 0);
    let point = rsb_event::Point {
        channels: vec![first, channel(1, &[(0, 3)])],
        ..Default::default()
    };
    let inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    assert_eq!(inspection.batch_end(0), 1);
    assert_eq!(inspection.batch_end(1), 2);
}

#[test]
fn dropping_bad_blocks_preserves_physical_indices() {
    use numass_processing::postprocess::PostProcessStep;

    // The first second is sparse; the second has a trigger in every 10 ms bin.
    let mut records = vec![(0, 5)];
    records.extend((100..200).map(|bin| (bin * 10_000_000, 10)));
    let point = rsb_event::Point {
        channels: vec![channel(0, &records)],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings
        .post_process
        .steps
        .push(PostProcessStep::DropBadBlocks {});
    inspection.process(&settings).unwrap();
    assert_eq!(
        inspection.select(None),
        Selection {
            frames: (1..=100).collect(),
            events: 100
        }
    );
    assert_eq!(inspection.frame(0).unwrap().time_ns, 0);
}

#[test]
fn merge_links_use_calibrated_events_and_respect_bad_blocks() {
    use numass_processing::{
        postprocess::{MergeChannelRule, PostProcessStep},
        process::convert_to_kev,
    };

    let records: Vec<_> = std::iter::once((0, 10))
        .chain((100..200).map(|bin| (bin * 10_000_000, 10)))
        .collect();
    let point = rsb_event::Point {
        channels: vec![
            channel(0, &records),
            channel(1, &[(0, 20), (1_000_000_000, 20)]),
        ],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let mut settings = max_settings();
    settings.process.convert_to_kev = true;
    settings.post_process.steps = vec![
        PostProcessStep::MergeEvents {
            channel_rule: MergeChannelRule::AllChannels,
        },
        PostProcessStep::DropBadBlocks {},
    ];
    inspection.process(&settings).unwrap();
    let kept = inspection.frame(1).unwrap().details.unwrap();
    let absorbed = convert_to_kev(20.0, 1, &settings.process.algorithm).unwrap();
    let total = convert_to_kev(10.0, 0, &settings.process.algorithm).unwrap() + absorbed;
    assert_eq!(kept.diagnostics.markers.unwrap()[1].points, [[0.0, 20.0]]);
    assert_eq!(kept.final_events.len(), 1);
    assert_eq!(kept.final_events[0].points, [[0.0, total as f64]]);
    assert_eq!(kept.links.len(), 1);
    assert_eq!(kept.links[0].channel, Some(1));
    assert_eq!(
        kept.links[0].points,
        [[0.0, total as f64], [0.0, absorbed as f64]]
    );
    assert!(
        kept.diagnostics
            .stdout
            .unwrap()
            .iter()
            .any(|line| line.message.contains(&format!("{total} keV")))
    );
    let dropped = inspection.frame(0).unwrap().details.unwrap();
    assert_eq!(dropped.diagnostics.markers.unwrap().len(), 2);
    assert!(dropped.final_events.is_empty());
    assert!(dropped.links.is_empty());
    assert!(
        dropped
            .diagnostics
            .stdout
            .unwrap()
            .iter()
            .any(|line| line.message.contains("DropBadBlocks"))
    );
}

#[test]
fn failed_reprocessing_keeps_raw_but_not_stale_matches() {
    let point = rsb_event::Point {
        channels: vec![channel(7, &[(123, 5)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let raw = inspection.frame(0).unwrap();
    assert!(raw.details.is_none());
    let mut settings = max_settings();
    inspection.process(&settings).unwrap();
    assert_eq!(inspection.select(None).events, 1);
    let applied = inspection.frame(0).unwrap();
    assert_eq!(applied.trace, raw.trace);
    let details = applied.details.expect("successful processing");
    assert!(!details.kev);
    assert_eq!(details.final_events[0].channel, Some(7));
    assert_eq!(details.final_events[0].points, [[0.0, 5.0]]);
    settings.process.convert_to_kev = true;
    let error = inspection.process(&settings).unwrap_err();
    assert!(error.contains("calibration"), "{error}");
    let failed = inspection.frame(0).unwrap();
    assert_eq!(failed.trace, raw.trace);
    assert!(failed.details.is_none());
    assert_eq!(inspection.select(None), Selection::default());
}

#[test]
fn missing_frame_length_only_blocks_processing() {
    let point = rsb_event::Point {
        channels: vec![channel(0, &[]), channel(1, &[(123, 5)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let error = inspection.process(&max_settings()).unwrap_err();
    assert!(error.contains("frame length"), "{error}");
    assert_eq!(inspection.count(), 1);
    assert_eq!(inspection.frame(0).unwrap().time_ns, 123);
}

#[test]
fn wasm_budget_reserves_room_for_processed_samples_and_frame_maps() {
    assert!(check_wasm_budget(512 << 20, 500_000, 200_000).is_ok());
    assert!(check_wasm_budget(1_746_062_968, 500_000, 200_000).is_err());
    assert!(check_wasm_budget(2 << 30, 1, 1).is_err());
    assert!(check_wasm_budget(1 << 30, 4_000_000, 4_000_000).is_err());
}

fn real_point() -> (NumassMeta, rsb_event::Point) {
    use numass_processing::storage;

    let bytes =
        include_bytes!("../../../numass-processing/resources/test/p1(10s)(HV1=5000)+overflow.df");
    storage::read_acquired_point(bytes.as_slice())
        .unwrap()
        .unwrap()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn spectrum_matches_calibrated_batch_on_real_point() {
    use numass_processing::{
        postprocess::{MergeChannelRule, PostProcessStep},
        preprocess::PreprocessParams,
        process::{Algorithm, TRAPEZOID_DEFAULT},
        storage, utils,
    };

    let (meta, point) = real_point();
    let mut inspection =
        Inspection::open(meta.clone(), point.clone(), TimestampParams::default()).unwrap();
    let raw = inspection.frame(0).unwrap();
    for (preprocess, algorithm) in [
        (PreprocessParams::average(), Algorithm::Average {}),
        (PreprocessParams::trapezoid(), TRAPEZOID_DEFAULT),
    ] {
        let mut settings = ViewerState {
            preprocess,
            ..Default::default()
        };
        settings.process.algorithm = algorithm;
        settings
            .post_process
            .steps
            .push(PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            });
        let (events, _) = storage::process_loaded_point(
            Some(meta.clone()),
            point.clone(),
            &settings.preprocess,
            &settings.process,
            Some(&settings.post_process),
        )
        .unwrap();
        let energies: Vec<_> = events
            .values()
            .flatten()
            .filter_map(|(_, event)| match event {
                FrameEvent::Event { amplitude, .. } => Some(*amplitude),
                _ => None,
            })
            .collect();
        let expected = utils::events_to_histogram(events, settings.histogram.clone());
        assert!(!expected.channels.is_empty());
        let actual = inspection.process(&settings).unwrap();
        assert_eq!(actual.x, expected.x);
        assert_eq!(actual.step, expected.step);
        assert_eq!(actual.channels, expected.channels);
        assert_eq!(inspection.select(None).events, energies.len());
        // A single-float band distinguishes exact keV values even within one bin.
        for &energy in &energies {
            assert_eq!(
                inspection.select(Some(energy..energy.next_up())).events,
                energies.iter().filter(|&&value| value == energy).count(),
            );
        }
        assert_eq!(inspection.frame(0).unwrap().trace, raw.trace);
    }
}

#[test]
fn real_frame_details_match_delayed_waveforms_adc_extraction_and_calibrated_hits() {
    use numass_processing::{
        debug_trace::{trace_postprocess_events, trace_processed_frame},
        preprocess::{PreprocessParams, extract_waveforms},
        process::{Algorithm, TRAPEZOID_DEFAULT, extract_events, extract_frame},
    };

    let (meta, point) = real_point();
    let timestamps = TimestampParams::default();
    let reference = prepare_point(Some(&meta), point.clone(), timestamps).unwrap();
    let raw = extract_waveforms(&reference.point);
    let mut inspection = Inspection::open(meta.clone(), point.clone(), timestamps).unwrap();
    for (preprocess, algorithm) in [
        (PreprocessParams::average(), Algorithm::Average {}),
        (PreprocessParams::trapezoid(), TRAPEZOID_DEFAULT),
    ] {
        let mut settings = ViewerState {
            preprocess,
            ..Default::default()
        };
        settings.process.algorithm = algorithm;
        settings.process.convert_to_kev = true;
        let (events, params) = extract_events(
            Some(meta.clone()),
            point.clone(),
            &settings.preprocess,
            &settings.process,
        )
        .unwrap();
        let processed =
            apply_waveforms_borrowed(&raw, &settings.preprocess.steps, Some(&params)).unwrap();
        inspection.process(&settings).unwrap();
        assert_eq!(inspection.count(), 31);
        for (index, (&time, frame)) in processed.iter().enumerate() {
            let details = inspection.frame(index).unwrap().details.unwrap();
            assert!(details.kev);
            let mut waveform = DebugTrace::default();
            trace_processed_frame(frame, &mut waveform);
            assert_eq!(details.processed.len(), frame.len());
            assert_eq!(
                details.processed,
                waveform.curves.unwrap_or_default(),
                "frame {index}"
            );
            let algorithm = &settings.process.algorithm;
            let detection = detect_frame(&raw[&time], algorithm.reset_detection());
            let mut expected = DebugTrace::default();
            extract_frame(frame, &detection, algorithm, Some(&mut expected)).unwrap();
            let mut actual = details.diagnostics;
            assert!(actual.stdout.take().is_some_and(|log| !log.is_empty()));
            assert_eq!(actual, expected, "frame {index}");
            let mut post = DebugTrace::default();
            trace_postprocess_events(&events[&time], &mut post);
            assert_eq!(
                details.final_events,
                post.markers.unwrap_or_default(),
                "frame {index}"
            );
            assert!(details.links.is_empty());
        }
    }
}

#[test]
fn real_point_matches_direct_extraction_for_every_frame() {
    use numass_processing::preprocess::extract_waveforms;
    let (meta, point) = real_point();
    let timestamps = TimestampParams::default();
    let reference = prepare_point(Some(&meta), point.clone(), timestamps).unwrap();
    let frames = extract_waveforms(&reference.point);
    assert_eq!(frames.len(), 31);
    let inspection = Inspection::open(meta, point, timestamps).unwrap();
    for (index, (&time, raw)) in frames.iter().enumerate().rev() {
        let view = inspection.frame(index).unwrap();
        assert_eq!(
            (view.index, view.count, view.time_ns),
            (index, frames.len(), time)
        );
        let mut trace = DebugTrace::default();
        trace_raw_frame(raw, &mut trace);
        assert_eq!(view.trace, trace, "frame {index}");
    }
}

#[test]
fn rejects_empty_points_and_out_of_bounds_indices() {
    let error = Inspection::open(meta(), Default::default(), TimestampParams::default())
        .err()
        .expect("empty point");
    assert!(error.contains("no frames"), "{error}");

    let point = rsb_event::Point {
        channels: vec![channel(1, &[(10, 5)])],
        ..Default::default()
    };
    let inspection = Inspection::open(meta(), point, TimestampParams::default()).unwrap();
    for index in [1, usize::MAX] {
        let error = inspection.frame(index).unwrap_err();
        assert!(error.contains("out of bounds"), "{error}");
    }
}

#[test]
fn applies_timestamp_policy_before_grouping_channels() {
    let point = rsb_event::Point {
        channels: vec![channel(0, &[(20, 1), (20, 2)])],
        ..Default::default()
    };
    let error = Inspection::open(meta(), point.clone(), TimestampParams::default())
        .err()
        .expect("duplicate timestamp");
    assert!(error.contains("two frames"), "{error}");

    let timestamps = TimestampParams {
        repair: true,
        drop_duplicates: true,
    };
    let first = Inspection::open(meta(), point, timestamps)
        .unwrap()
        .frame(0)
        .unwrap();
    assert_eq!((first.count, first.time_ns), (1, 0));
    assert_eq!(first.trace.curves.unwrap()[0].points[0][1], 1.0);
}
