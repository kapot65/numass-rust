use super::*;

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
        draft.update(Message::Min(min.into()));
        draft.update(Message::Max(max.into()));
        assert!(draft.settings().is_err(), "{min}..{max}");
    }
    draft.update(Message::Min("-0.25".into()));
    for bins in ["", "-1", "0", "1.5", &(MAX_BINS + 1).to_string()] {
        draft.update(Message::Bins(bins.into()));
        assert!(draft.settings().is_err(), "{bins}");
    }
    for bins in [1, MAX_BINS] {
        draft.update(Message::Bins(bins.to_string()));
        let histogram = draft.settings().unwrap().histogram;
        assert_eq!(histogram.range, -0.25..1.0);
        assert_eq!(histogram.bins, bins);
    }
}

#[test]
fn pipeline_edits_are_independent_and_ordered() {
    use numass_processing::process::TRAPEZOID_DEFAULT;
    let mut draft = Parameters::default();
    draft.update(Message::Algorithm(TRAPEZOID_DEFAULT));
    draft.update(Message::Kev(false));
    draft.update(Message::Preprocess(PreprocessParams::empty()));
    let drop = PostProcessStep::DropBadBlocks {};
    let group = PostProcessStep::GroupByTime { max_gap_ns: 5000 };
    draft.update(Message::Append(drop.clone()));
    draft.update(Message::Append(group.clone()));
    let snapshot = draft.settings().unwrap();
    assert_eq!(snapshot.process.algorithm, TRAPEZOID_DEFAULT);
    assert!(!snapshot.process.convert_to_kev);
    assert_eq!(snapshot.preprocess, PreprocessParams::empty());
    draft.update(Message::Remove(0));
    assert_eq!(snapshot.post_process.steps, [drop, group.clone()]);
    assert_eq!(draft.settings().unwrap().post_process.steps, [group]);
}

#[test]
fn script_is_optional_checked_and_appended_after_the_preset() {
    let mut draft = Parameters::default();
    draft.update(Message::EnableScript(true));
    draft.update(Message::CheckScript);
    assert_eq!(draft.diagnostic, Some(Ok(())));
    let snapshot = draft.settings().unwrap();
    assert!(matches!(
        snapshot.preprocess.steps.last(),
        Some(PreprocessStep::Script { .. })
    ));
    draft.update(Message::Script(text_editor::Action::Edit(
        text_editor::Edit::Insert(')'),
    )));
    assert_eq!(draft.diagnostic, None);
    draft.update(Message::CheckScript);
    assert!(matches!(draft.diagnostic, Some(Err(_))));
    assert!(draft.settings().unwrap_err().contains("Luau"));
    draft.update(Message::EnableScript(false));
    assert_eq!(draft.settings().unwrap(), ViewerState::default());
}

#[test]
fn json_is_a_validated_snapshot_and_returns_to_fields_without_duplicate_scripts() {
    let mut draft = Parameters::default();
    draft.update(Message::EnableScript(true));
    let original = draft.settings().unwrap();
    draft.update(Message::OpenJson);
    assert!(draft.json.is_some());
    assert_eq!(draft.settings().unwrap(), original);
    draft.update(Message::Json(text_editor::Action::Edit(
        text_editor::Edit::Insert('!'),
    )));
    assert!(draft.settings().is_err());
    draft.update(Message::CancelJson);
    assert_eq!(draft.settings().unwrap(), original);

    let mut custom = original;
    custom
        .post_process
        .steps
        .push(PostProcessStep::DropChannels {
            channels: vec![0, 3],
        });
    custom.histogram.bins = 0;
    let json =
        |s: &ViewerState| text_editor::Content::with_text(&serde_json::to_string(s).unwrap());
    draft.json = Some(json(&custom));
    assert!(draft.settings().is_err());
    custom.histogram.bins = 42;
    draft.json = Some(json(&custom));
    assert_eq!(draft.settings().unwrap(), custom);
    draft.update(Message::UseJson);
    assert!(draft.json.is_none());
    assert!(draft.script_enabled);
    assert_eq!(draft.settings().unwrap(), custom);
}

#[test]
fn defaults_match_processing() {
    assert_eq!(
        Parameters::default().settings().unwrap(),
        ViewerState::default()
    );
}
