use super::*;
use numass_processing::process::Algorithm;

fn applied(channels: Vec<Channel>, settings: &ViewerState) -> Inspection {
    let point = rsb_event::Point {
        channels,
        ..Default::default()
    };
    let mut inspection = Inspection::open(meta(), point, settings.preprocess.timestamps).unwrap();
    inspection.process(settings).unwrap();
    inspection
}

fn threshold(treshold: i16) -> Algorithm {
    Algorithm::Trapezoid {
        treshold,
        min_length: 1,
        skip: None,
        reset_detection: Default::default(),
    }
}

fn point_baseline() -> PreprocessStep {
    PreprocessStep::Baseline(Baseline::Point {
        min: 0.0,
        max: 30.0,
        step: 1.0,
    })
}

fn complete(result: Result<FramePreview, String>) -> FrameDetails {
    let preview = result.unwrap();
    assert_eq!(preview.requires_apply, None);
    preview.frame.details.expect("complete frame")
}

fn raw_only(preview: FramePreview, original: &FrameView, reason: &str) {
    let message = preview.requires_apply.expect("reason for raw fallback");
    assert!(
        message.contains(reason) && !message.starts_with("Requires Apply"),
        "{message}"
    );
    assert!(preview.frame.details.is_none());
    assert_eq!(preview.frame.trace, original.trace);
    assert_eq!(preview.frame.origin, original.origin);
    assert_eq!(preview.frame.time_ns, original.time_ns);
}

#[test]
fn unavailable_point_context_hides_all_draft_details_even_for_explicit_runs() {
    let mut draft = max_settings();
    draft.preprocess.steps.push(point_baseline());
    let inspection = applied(vec![channel(0, &[(10, 10), (20, 20)])], &draft);
    let original = inspection.frame(1).unwrap();
    draft.preprocess.steps.insert(0, PreprocessStep::Invert {});
    for run in [false, true] {
        raw_only(
            inspection.preview(1, &draft, run).unwrap(),
            &original,
            "point",
        );
    }
    draft.preprocess.steps.remove(0);
    draft.preprocess.timestamps.repair = true;
    raw_only(
        inspection.preview(1, &draft, true).unwrap(),
        &original,
        "timestamp",
    );
}

#[test]
fn preview_reuses_point_samples_for_a_new_algorithm() {
    let mut draft = max_settings();
    draft.preprocess.steps.push(point_baseline());
    let inspection = applied(vec![channel(0, &[(10, 10), (20, 10), (30, 20)])], &draft);
    draft.process.algorithm = threshold(9);
    let details = complete(inspection.preview(2, &draft, false));
    assert_eq!(details.processed[0].points, [[0.0, 9.5]]);
    assert_eq!(details.final_events[0].points, [[0.0, 9.5]]);
    assert_eq!(details.diagnostics.hlines.unwrap()[0].y, 9.0);
}

fn script(source: &str) -> PreprocessStep {
    PreprocessStep::Script {
        source: source.into(),
    }
}

#[test]
fn new_steps_can_continue_from_the_exact_applied_point_output() {
    let mut draft = max_settings();
    draft.preprocess.steps.push(point_baseline());
    let inspection = applied(vec![channel(0, &[(10, 10), (20, 10), (30, 20)])], &draft);
    let original = inspection.frame(2).unwrap();
    draft.preprocess.steps.push(PreprocessStep::Invert {});
    let local = complete(inspection.preview(2, &draft, false));
    assert_eq!(local.processed[0].points, [[0.0, -9.5]]);
    draft.preprocess.steps.push(script(
        "return function(frame) frame[0].samples[1] *= 2 end",
    ));
    raw_only(
        inspection.preview(2, &draft, false).unwrap(),
        &original,
        "Run on frame",
    );
    let run = complete(inspection.preview(2, &draft, true));
    assert_eq!(run.final_events[0].points, [[0.0, -19.0]]);
    draft.preprocess.steps.push(point_baseline());
    raw_only(
        inspection.preview(2, &draft, true).unwrap(),
        &original,
        "point",
    );
    assert_eq!(
        inspection.frame(2).unwrap().details.unwrap().processed[0].points,
        [[0.0, 9.5]]
    );
}

#[test]
fn applied_luau_logs_do_not_replace_samples_or_mask_preview_errors() {
    let mut draft = max_settings();
    draft.preprocess.steps.push(script(
        r#"
        return function(frame, trace)
            if trace then
                assert(frame[0].samples[1] ~= 3, 'trace failed')
                host.log(trace, {message = 'applied'})
                frame[0].samples[1] = 999
            end
        end
    "#,
    ));
    let inspection = applied(vec![channel(0, &[(10, 3), (20, 7)])], &draft);
    draft.process.algorithm = threshold(5);
    let details = complete(inspection.preview(1, &draft, false));
    assert_eq!(details.diagnostics.stdout.unwrap()[0].message, "applied");
    assert_eq!(details.final_events[0].points, [[0.0, 7.0]]);
    assert_eq!(details.processed[0].points, [[0.0, 7.0]]);
    assert!(
        inspection
            .preview(0, &draft, false)
            .unwrap_err()
            .contains("trace failed")
    );
    draft.preprocess.steps.insert(0, PreprocessStep::Invert {});
    raw_only(
        inspection.preview(1, &draft, false).unwrap(),
        &inspection.frame(1).unwrap(),
        "Run on frame",
    );
}

#[test]
fn a_local_edit_after_unchanged_luau_does_not_require_a_manual_run() {
    let mut draft = max_settings();
    draft.preprocess.steps = vec![
        script("return function(frame) frame[0].samples[1] += static_params.acquisition_time end"),
        PreprocessStep::Invert {},
    ];
    let inspection = applied(vec![channel(0, &[(10, 3), (20, 7)])], &draft);
    draft.preprocess.steps[1] = PreprocessStep::Baseline(Baseline::Constant([1.0; 7]));
    let details = complete(inspection.preview(1, &draft, false));
    assert_eq!(details.processed[0].points, [[0.0, 16.0]]);
}

#[test]
fn explicit_run_starts_a_fresh_vm_even_for_the_applied_script() {
    let mut draft = max_settings();
    draft.preprocess.steps.push(script(
        r#"
        local n = 0
        return function(frame)
            n += 1
            frame[0].samples[1] += n
        end
    "#,
    ));
    let inspection = applied(vec![channel(0, &[(10, 3), (20, 7)])], &draft);
    let amplitude = |run| complete(inspection.preview(1, &draft, run)).final_events[0].points[0][1];
    assert_eq!(amplitude(false), 9.0);
    assert_eq!(amplitude(true), 8.0);
    assert_eq!(amplitude(false), 9.0);
}

#[test]
fn changed_luau_runs_only_on_request_with_real_params_and_combined_trace() {
    let mut draft = max_settings();
    draft.preprocess.steps = vec![script(
        "return function(frame) frame[0].samples[1] += 1 end",
    )];
    let inspection = applied(vec![channel(0, &[(10, 3), (20, 7)])], &draft);
    let original = inspection.frame(1).unwrap();
    draft.preprocess.steps[0] = script(
        r#"
        return function(frame, trace)
            local c = frame[0]
            assert(trace and c.samples[1] == 7, 'expected only the current frame with trace')
            assert(static_params.acquisition_time == 10 and static_params.bad_blocks[1] == 0)
            c.samples[1] *= 2
            host.log(trace, {message = 'isolated'})
            host.hline(trace, {y = c.samples[1]})
        end
    "#,
    );
    raw_only(
        inspection.preview(1, &draft, false).unwrap(),
        &original,
        "Run on frame",
    );
    let details = complete(inspection.preview(1, &draft, true));
    assert_eq!(details.processed[0].points, [[0.0, 14.0]]);
    assert_eq!(details.final_events[0].points, [[0.0, 14.0]]);
    assert_eq!(details.diagnostics.hlines.unwrap()[0].y, 14.0);
    assert_eq!(
        details.diagnostics.markers.unwrap()[0].points,
        [[0.0, 14.0]]
    );
    let log = details.diagnostics.stdout.unwrap();
    assert_eq!(log[0].message, "isolated");
    assert!(log.iter().any(|entry| entry.message.contains("Max")));
    assert_eq!(inspection.select(Some(8.0..9.0)).frames, [1]);
    let error = inspection.preview(0, &draft, true).unwrap_err();
    assert!(error.contains("expected only the current frame"), "{error}");
}

#[test]
fn overflow_detection_uses_raw_codes_before_rounding_and_baseline() {
    use numass_processing::process::SkipOption;

    let mut draft = max_settings();
    let inspection = applied(vec![channel(1, &[(10, 8189), (20, 8190)])], &draft);
    draft
        .preprocess
        .steps
        .push(PreprocessStep::Baseline(Baseline::Constant([100.0; 7])));
    draft.process.algorithm = threshold(5);
    if let Algorithm::Trapezoid { skip, .. } = &mut draft.process.algorithm {
        *skip = Some(SkipOption::Bad);
    }
    let details = |index| complete(inspection.preview(index, &draft, false));
    assert!(details(0).final_events.is_empty());
    assert_eq!(details(1).final_events.len(), 1);
}

#[test]
fn calibrated_postprocessing_matches_apply_including_dropped_frames() {
    use numass_processing::postprocess::{MergeChannelRule, PostProcessStep};

    let mut records = vec![(0, 5)];
    records.extend((100..200).map(|bin| (bin * 10_000_000, 10)));
    let channels = vec![
        channel(0, &records),
        channel(1, &[(0, 20), (1_000_000_000, 20)]),
    ];
    let mut draft = max_settings();
    let inspection = applied(channels.clone(), &draft);
    draft.process.convert_to_kev = true;
    draft.post_process.steps = vec![
        PostProcessStep::MergeEvents {
            channel_rule: MergeChannelRule::AllChannels,
        },
        PostProcessStep::DropBadBlocks {},
    ];
    let reference = applied(channels, &draft);
    for index in [0, 1] {
        let expected = reference.frame(index).unwrap().details.unwrap();
        let actual = complete(inspection.preview(index, &draft, false));
        assert!(actual.kev);
        assert_eq!(actual.final_events.len(), index);
        assert_eq!(actual.final_events, expected.final_events);
        assert_eq!(actual.links, expected.links);
        assert_eq!(actual.diagnostics, expected.diagnostics);
    }
}

#[test]
fn local_calibration_errors_do_not_invalidate_the_applied_point() {
    let mut draft = max_settings();
    let inspection = applied(vec![channel(7, &[(10, 5)])], &draft);
    draft.process.convert_to_kev = true;
    let error = inspection.preview(0, &draft, false).unwrap_err();
    assert!(error.contains("calibration"), "{error}");
    assert_eq!(inspection.select(None).events, 1);
    assert!(inspection.preview(1, &draft, false).is_err());
}

#[test]
fn threshold_replaces_only_current_frame_results() {
    let mut draft = max_settings();
    draft.process.algorithm = threshold(5);
    let inspection = applied(vec![channel(0, &[(10, 6), (20, 12)])], &draft);
    let selection = inspection.select(None);
    assert_eq!(selection.events, 2);
    draft.process.algorithm = threshold(10);
    let preview = inspection.preview(0, &draft, false).unwrap();
    assert_eq!(preview.requires_apply, None);
    let details = preview.frame.details.unwrap();
    assert!(details.final_events.is_empty());
    assert_eq!(details.diagnostics.hlines.unwrap()[0].y, 10.0);
    let next = inspection.preview(1, &draft, false).unwrap().frame;
    assert_eq!(next.details.unwrap().final_events[0].points, [[0.0, 12.0]]);
    let original = inspection.frame(0).unwrap();
    assert_eq!(preview.frame.trace, original.trace);
    assert_eq!(
        original.details.unwrap().final_events[0].points,
        [[0.0, 6.0]]
    );
    assert_eq!(inspection.select(None), selection);
}
