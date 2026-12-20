use super::luau::Action;
use super::*;

#[test]
fn dirty_fields_compare_values_and_order_without_checking_luau() {
    let mut applied = ViewerState::default();
    applied.preprocess.steps = vec![
        PreprocessStep::Script { source: ")".into() },
        PreprocessStep::Invert {},
    ];
    let mut draft = Parameters::default();
    draft.reset(applied.clone());
    assert!(draft.settings().is_err());
    assert!(!draft.differs_from(&applied));
    let _ = draft.update(Message::Min(" -50.00 ".into()));
    assert!(!draft.differs_from(&applied));
    let _ = draft.update(Message::Bins("".into()));
    assert!(draft.differs_from(&applied));
    let _ = draft.update(Message::Bins(applied.histogram.bins.to_string()));
    let id = draft.steps[0].id;
    let _ = draft.update(Message::Step(id, StepAction::Down));
    assert!(draft.differs_from(&applied));
    applied.preprocess.steps.swap(0, 1);
    assert!(!draft.differs_from(&applied));
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('('))),
    ));
    assert!(draft.differs_from(&applied));
}

#[test]
fn histogram_requires_finite_ordered_bounds_and_bounded_bins() {
    let mut draft = Parameters::default();
    for (min, max) in [
        ("", "1"),
        ("NaN", "1"),
        ("-inf", "0"),
        ("0", "inf"),
        ("1", "1"),
        ("2", "1"),
    ] {
        let _ = draft.update(Message::Min(min.into()));
        let _ = draft.update(Message::Max(max.into()));
        assert!(draft.settings().is_err(), "{min}..{max}");
    }
    let _ = draft.update(Message::Min("-0.25".into()));
    for bins in ["", "-1", "0", "1.5", &(MAX_BINS + 1).to_string()] {
        let _ = draft.update(Message::Bins(bins.into()));
        assert!(draft.settings().is_err(), "{bins}");
    }
    for bins in [1, MAX_BINS] {
        let _ = draft.update(Message::Bins(bins.to_string()));
        let histogram = draft.settings().unwrap().histogram;
        assert_eq!(histogram.range, -0.25..1.0);
        assert_eq!(histogram.bins, bins);
    }
}

#[test]
fn pipeline_edits_are_independent_and_ordered() {
    use numass_processing::process::TRAPEZOID_DEFAULT;
    let mut draft = Parameters::default();
    let _ = draft.update(Message::Algorithm(TRAPEZOID_DEFAULT));
    let _ = draft.update(Message::Kev(false));
    let _ = draft.update(Message::Preprocess(PreprocessParams::empty()));
    let drop = PostProcessStep::DropBadBlocks {};
    let suppress = PostProcessStep::SuppressBelowAmplitude { threshold: 0.0 };
    let _ = draft.update(Message::Append(drop.clone()));
    let _ = draft.update(Message::Append(suppress.clone()));
    let snapshot = draft.settings().unwrap();
    assert_eq!(snapshot.process.algorithm, TRAPEZOID_DEFAULT);
    assert!(!snapshot.process.convert_to_kev);
    assert_eq!(snapshot.preprocess, PreprocessParams::empty());
    let _ = draft.update(Message::Remove(0));
    assert_eq!(snapshot.post_process.steps, [drop, suppress.clone()]);
    assert_eq!(draft.settings().unwrap().post_process.steps, [suppress]);
}

#[test]
fn editing_a_script_clears_the_previous_json_export_error() {
    let mut draft = Parameters::default();
    let _ = draft.update(Message::AddStep(PreprocessStep::Script {
        source: String::new(),
    }));
    let id = draft.steps.last().unwrap().id;
    let _ = draft.update(Message::OpenJson);
    assert!(draft.json_error.is_some());
    for action in [
        Action::Leave,
        Action::Check,
        Action::Edit(text_editor::Action::SelectAll),
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Backspace)),
    ] {
        let _ = draft.update(Message::Luau(id, action));
        assert!(draft.json_error.is_some());
    }
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('r'))),
    ));
    assert!(draft.json_error.is_none());
}

#[test]
fn script_is_optional_checked_and_appended_after_the_preset() {
    let mut draft = Parameters::default();
    let _ = draft.update(Message::AddStep(PreprocessStep::Script {
        source: numass_processing::preprocess::AVERAGE_SCRIPT.into(),
    }));
    let id = draft.steps.last().unwrap().id;
    let _ = draft.update(Message::Luau(id, Action::Check));
    assert_eq!(
        draft
            .steps
            .last()
            .unwrap()
            .script
            .as_ref()
            .unwrap()
            .diagnostic(),
        Some(Ok(()))
    );
    let snapshot = draft.settings().unwrap();
    assert!(matches!(
        snapshot.preprocess.steps.last(),
        Some(PreprocessStep::Script { .. })
    ));
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Insert(')'))),
    ));
    assert_eq!(
        draft
            .steps
            .last()
            .unwrap()
            .script
            .as_ref()
            .unwrap()
            .diagnostic(),
        None
    );
    let _ = draft.update(Message::Luau(id, Action::Check));
    assert!(matches!(
        draft
            .steps
            .last()
            .unwrap()
            .script
            .as_ref()
            .unwrap()
            .diagnostic(),
        Some(Err(_))
    ));
    assert!(draft.settings().unwrap_err().contains("Luau"));
    let _ = draft.update(Message::Step(id, StepAction::Remove));
    assert_eq!(draft.settings().unwrap(), ViewerState::default());
}

#[test]
fn dirty_json_tracks_the_active_text_and_context_until_discarded() {
    let mut draft = Parameters::default();
    let batch = draft.settings().unwrap();
    let _ = draft.update(Message::OpenJson);
    assert!(!draft.differs_from(&batch));
    let _ = draft.update(Message::Json(text_editor::Action::Edit(
        text_editor::Edit::Insert('!'),
    )));
    assert!(draft.differs_from(&batch));

    let mut point = batch.clone();
    point.histogram.bins += 1;
    let _ = draft.update(Message::Json(text_editor::Action::SelectAll));
    let _ = draft.update(Message::Json(text_editor::Action::Edit(
        text_editor::Edit::Paste(serde_json::to_string(&point).unwrap().into()),
    )));
    assert!(draft.differs_from(&batch));
    assert!(!draft.differs_from(&point));
    let _ = draft.update(Message::CancelJson);
    assert!(!draft.differs_from(&batch));
}

#[test]
fn json_is_a_validated_snapshot_and_returns_to_fields_without_duplicate_scripts() {
    let mut draft = Parameters::default();
    let _ = draft.update(Message::AddStep(PreprocessStep::Script {
        source: "return function(frame: Frame)\nend".into(),
    }));
    let original = draft.settings().unwrap();
    let _ = draft.update(Message::OpenJson);
    assert!(draft.json.is_some());
    assert_eq!(draft.settings().unwrap(), original);
    let _ = draft.update(Message::Json(text_editor::Action::Edit(
        text_editor::Edit::Insert('!'),
    )));
    assert!(draft.settings().is_err());
    let _ = draft.update(Message::CancelJson);
    assert_eq!(draft.settings().unwrap(), original);

    let mut custom = original;
    custom
        .post_process
        .steps
        .push(PostProcessStep::DropChannels {
            channels: vec![0, 3],
        });
    custom.histogram.bins = 0;
    let json = |s: &ViewerState| JsonDraft::new(&serde_json::to_string(s).unwrap());
    draft.json = Some(json(&custom));
    assert!(draft.settings().is_err());
    custom.histogram.bins = 42;
    draft.json = Some(json(&custom));
    assert_eq!(draft.settings().unwrap(), custom);
    let _ = draft.update(Message::UseJson);
    assert!(draft.json.is_none());
    assert!(draft.steps.last().unwrap().script.is_some());
    assert_eq!(draft.settings().unwrap(), custom);
}

#[test]
fn removed_postprocess_step_keeps_the_json_editor_open_with_an_error() {
    let mut draft = Parameters::default();
    let original = draft.settings().unwrap();
    let mut json = serde_json::to_value(&original).unwrap();
    json["post_process"]["steps"] = serde_json::json!([{"GroupByTime": {"max_gap_ns": 5000}}]);
    draft.json = Some(JsonDraft::new(&json.to_string()));
    let _ = draft.update(Message::UseJson);
    assert!(draft.json.is_some());
    assert!(draft.json_error.as_deref().unwrap().contains("GroupByTime"));
    assert!(draft.settings().is_err());
    let _ = draft.update(Message::CancelJson);
    assert_eq!(draft.settings().unwrap(), original);
}

#[test]
fn json_round_trip_keeps_scripts_editable_in_place_and_snapshots_owned() {
    let mut custom = ViewerState::default();
    let source = "return function(frame: Frame)\nend";
    custom.preprocess.steps = vec![
        PreprocessStep::Script {
            source: source.into(),
        },
        PreprocessStep::Invert {},
        PreprocessStep::Script {
            source: format!("-- second\n{source}\n"),
        },
    ];
    let mut draft = Parameters {
        json: Some(JsonDraft::new(&serde_json::to_string(&custom).unwrap())),
        ..Parameters::default()
    };
    let _ = draft.update(Message::UseJson);
    let applied = draft.settings().unwrap();
    assert_eq!(applied, custom);

    let id = draft.steps[0].id;
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::SelectAll),
    ));
    let replacement = format!("-- first\n{source}");
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Paste(
            replacement.clone().into(),
        ))),
    ));
    assert_eq!(applied, custom);
    custom.preprocess.steps[0] = PreprocessStep::Script {
        source: replacement,
    };
    assert_eq!(draft.settings().unwrap(), custom);
    let _ = draft.update(Message::OpenJson);
    assert_eq!(draft.settings().unwrap(), custom);
    let _ = draft.update(Message::UseJson);
    assert_eq!(draft.settings().unwrap(), custom);
}

#[test]
fn moving_identical_scripts_keeps_drafts_and_checks_with_their_rows() {
    let mut draft = Parameters::default();
    let _ = draft.update(Message::Preprocess(PreprocessParams::empty()));
    let script = PreprocessStep::Script {
        source: "return function(frame: Frame) end".into(),
    };
    for step in [script.clone(), PreprocessStep::Merge {}, script.clone()] {
        let _ = draft.update(Message::AddStep(step));
    }
    let first = draft.steps[0].id;
    let second = draft.steps[2].id;
    let _ = draft.update(Message::Luau(first, Action::Check));
    let _ = draft.update(Message::Luau(
        second,
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Insert(')'))),
    ));
    let _ = draft.update(Message::Luau(second, Action::Check));
    assert!(draft.settings().unwrap_err().contains("Luau step 3"));
    let _ = draft.update(Message::Step(second, StepAction::Up));
    let _ = draft.update(Message::Step(first, StepAction::Down));
    let _ = draft.update(Message::Step(second, StepAction::Up));
    assert!(draft.settings().unwrap_err().contains("Luau step 1"));
    assert!(matches!(
        draft.steps[0].script.as_ref().unwrap().diagnostic(),
        Some(Err(_))
    ));
    assert_eq!(
        draft.steps[1].script.as_ref().unwrap().diagnostic(),
        Some(Ok(()))
    );
    let _ = draft.update(Message::Step(second, StepAction::Remove));
    let _ = draft.update(Message::Step(second, StepAction::Remove));
    assert_eq!(
        draft.settings().unwrap().preprocess.steps,
        [script, PreprocessStep::Merge {}]
    );
    let _ = draft.update(Message::Preprocess(PreprocessParams::trapezoid()));
    assert_eq!(
        draft.settings().unwrap().preprocess,
        PreprocessParams::trapezoid()
    );
}

#[test]
fn edited_steps_match_a_concrete_waveform_pipeline() {
    use numass_processing::preprocess::{AVERAGE_SCRIPT, Baseline, apply_frame};
    use std::collections::BTreeMap;
    let mut draft = Parameters::default();
    let _ = draft.update(Message::Preprocess(PreprocessParams::empty()));
    let [fir, head, point, constant, invert, merge, script] = preprocessing::step_options();
    for choice in [fir, point, script, head, constant, invert, merge] {
        let _ = draft.update(Message::AddStep(choice.1));
    }
    let edit = |draft: &mut Parameters, index: usize, action| {
        let _ = draft.update(Message::Step(draft.steps[index].id, action));
    };
    edit(&mut draft, 0, StepAction::Left(1));
    edit(&mut draft, 0, StepAction::Center(0));
    edit(&mut draft, 0, StepAction::Right(2));
    edit(&mut draft, 1, StepAction::Min(-5.5));
    edit(&mut draft, 1, StepAction::Max(25.0));
    edit(&mut draft, 1, StepAction::Width(0.25));
    edit(&mut draft, 3, StepAction::Bins(2));
    let values = [1.5, -2.0, 0.25, 3.0, 10.0, 0.0, 4.0];
    for (channel, value) in values.into_iter().enumerate() {
        edit(&mut draft, 4, StepAction::Channel(channel, value));
    }
    edit(&mut draft, 5, StepAction::Up);
    let applied = draft.settings().unwrap().preprocess;
    assert_eq!(
        applied.steps,
        [
            PreprocessStep::Fir {
                left: 1,
                center: 0,
                right: 2
            },
            PreprocessStep::Baseline(Baseline::Point {
                min: -5.5,
                max: 25.0,
                step: 0.25
            }),
            PreprocessStep::Script {
                source: AVERAGE_SCRIPT.into()
            },
            PreprocessStep::Baseline(Baseline::Head { bins: 2 }),
            PreprocessStep::Invert {},
            PreprocessStep::Baseline(Baseline::Constant(values)),
            PreprocessStep::Merge {},
        ]
    );
    assert_eq!(applied.timestamps, PreprocessParams::empty().timestamps);
    let _ = draft.update(Message::OpenJson);
    let _ = draft.update(Message::UseJson);
    assert_eq!(draft.settings().unwrap().preprocess, applied);
    for _ in 0..3 {
        edit(&mut draft, 0, StepAction::Remove);
    }
    let frame = BTreeMap::from([(0u8, &[10i16, 12, 6][..]), (6, &[2, 6, 1][..])]);
    let output = apply_frame(&frame, &draft.settings().unwrap().preprocess.steps, None).unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(output[&0].samples.to_f32(), [-2.5, -8.5, 2.5]);
}

#[test]
fn reject_invalid_windows_before_processing() {
    use numass_processing::preprocess::Baseline;
    for invalid in [
        PreprocessStep::Fir {
            left: 0,
            center: 1,
            right: 0,
        },
        PreprocessStep::Baseline(Baseline::Point {
            min: 2.,
            max: 2.,
            step: 1.,
        }),
        PreprocessStep::Baseline(Baseline::Point {
            min: 2.,
            max: 3.,
            step: 0.,
        }),
    ] {
        let mut draft = Parameters::default();
        let _ = draft.update(Message::AddStep(invalid));
        assert!(draft.settings().is_err());
    }
}

#[test]
fn defaults_match_processing() {
    assert_eq!(
        Parameters::default().settings().unwrap(),
        ViewerState::default()
    );
}
