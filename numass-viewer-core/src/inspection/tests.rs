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
fn real_point_matches_direct_extraction_for_every_frame() {
    use numass_processing::{preprocess::extract_waveforms, storage};

    let bytes =
        include_bytes!("../../../numass-processing/resources/test/p1(10s)(HV1=5000)+overflow.df");
    let (meta, point) = storage::read_acquired_point(bytes.as_slice())
        .unwrap()
        .unwrap();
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
