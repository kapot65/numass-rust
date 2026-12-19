use super::*;
use numass_processing::numass::{
    Reply, ReplyStatus,
    protos::rsb_event::point::{Channel, channel::Block, channel::block::Frame},
};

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
fn failed_reprocessing_keeps_raw_but_not_stale_matches() {
    let point = rsb_event::Point {
        channels: vec![channel(7, &[(123, 5)])],
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, TimestampParams::empty()).unwrap();
    let raw = inspection.frame(0).unwrap();
    let mut settings = max_settings();
    inspection.process(&settings).unwrap();
    assert_eq!(inspection.select(None).events, 1);
    settings.process.convert_to_kev = true;
    let error = inspection.process(&settings).unwrap_err();
    assert!(error.contains("calibration"), "{error}");
    assert_eq!(inspection.frame(0).unwrap().trace, raw.trace);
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
