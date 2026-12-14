use super::*;
use numass_processing::{
    postprocess::post_process,
    preprocess::{PreprocessStep, frame_at},
    process::extract_events,
    utils::events_to_histogram,
};

const POINTS: [&str; 2] = ["p1(10s)(HV1=5000)+overflow.df", "p4(30s)(HV1=18300)"];

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../numass-processing/resources/test")
        .join(name)
}

#[tokio::test]
async fn histogram_matches_direct_processing_on_real_points() {
    let mut settings = ViewerState::default();
    settings.histogram.bins = 127;
    for name in POINTS {
        let path = fixture(name);
        let actual = histogram(&path, &settings).await.unwrap();
        let extracted = extract_events(
            storage::load_meta_sync(&path).unwrap(),
            storage::load_point_sync(&path).unwrap(),
            &settings.preprocess,
            &settings.process,
        )
        .unwrap();
        let (events, point) = post_process(extracted, &settings.post_process).unwrap();
        let expected = events_to_histogram(events, settings.histogram.clone());
        assert_eq!(actual.histogram.x, expected.x, "{name}");
        assert_eq!(actual.histogram.channels, expected.channels, "{name}");
        assert_eq!(actual.histogram.step, expected.step);
        assert_eq!(actual.point.hv, point.hv);
        assert_eq!(actual.point.start_time, point.start_time);
        assert_eq!(actual.point.acquisition_time, point.acquisition_time);
        assert_eq!(actual.point.frame_len, point.frame_len);
        assert_eq!(actual.point.bad_blocks, point.bad_blocks);
    }
}

#[test]
fn truncated_stream_is_not_a_complete_point() {
    let mut bytes = std::fs::read(fixture(POINTS[0])).unwrap();
    // A clean protobuf boundary is not necessarily the end of the DF payload.
    let len = u32::from_be_bytes(bytes[22..26].try_into().unwrap());
    bytes[22..26].copy_from_slice(&(len + 1).to_be_bytes());
    assert!(storage::read_acquired_point(bytes.as_slice()).is_err());
}

#[tokio::test]
async fn missing_file_is_not_a_non_point() {
    let path = fixture("missing.df");
    assert!(
        histogram_if_point(&path, &ViewerState::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn preview_traces_one_raw_coincidence_without_running_scripts() {
    let path = fixture(POINTS[0]);
    let mut settings = ViewerState::default();
    settings.preprocess.steps = vec![PreprocessStep::Script {
        source: "return function() error('raw preview ran a script') end".into(),
    }];
    let actual = sample_frame(&path, &settings).await.unwrap();

    let point = storage::load_point_sync(&path).unwrap();
    // The overflow fixture has four channels at this timestamp, after single-channel frames.
    let raw = frame_at(&point, 6_219_264_040).unwrap();
    assert_eq!(raw.len(), 4);
    let mut expected = DebugTrace::default();
    trace_raw_frame(&raw, &mut expected);
    assert_eq!(actual, expected);
}
