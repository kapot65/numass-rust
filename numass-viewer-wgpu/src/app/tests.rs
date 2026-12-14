use super::*;
use iced::futures::StreamExt;
use iced_runtime::{Action, task::into_stream};
use numass_viewer_core::load;

pub(super) async fn deliver(viewer: &mut Viewer, task: Task<Message>) {
    if let Some(mut stream) = into_stream(task) {
        while let Some(action) = stream.next().await {
            if let Action::Output(message) = action {
                assert_eq!(viewer.update(message).units(), 0);
            }
        }
    }
}

pub(super) async fn selected_point() -> Viewer {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../numass-processing/resources/test/p1(10s)(HV1=5000)+overflow.df");
    let (mut viewer, list) = Viewer::new(path, Source::default());
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    assert_eq!(viewer.catalog.selected().len(), 1);
    viewer
}

#[tokio::test]
async fn custom_pipeline_matches_direct_processing_of_a_real_point() {
    use numass_processing::preprocess::{Baseline, PreprocessStep};
    let mut viewer = selected_point().await;
    let path = viewer.catalog.selected().pop().unwrap();
    let mut settings = ViewerState::default();
    settings.preprocess.steps = vec![
        PreprocessStep::Baseline(Baseline::Head { bins: 8 }),
        PreprocessStep::Invert {},
        PreprocessStep::Merge {},
    ];
    let expected = load::histogram(&path, &settings).await.unwrap();
    let _ = viewer.update(Message::Parameters(parameters::Message::Step(
        0,
        parameters::StepAction::Bins(8),
    )));
    let _ = viewer.update(Message::Parameters(parameters::Message::AddStep(
        PreprocessStep::Merge {},
    )));
    let task = viewer.update(Message::Apply);
    deliver(&mut viewer, task).await;
    assert_eq!(viewer.run.applied.preprocess, settings.preprocess);
    assert_eq!(
        viewer.run.points[&path].histogram.channels,
        expected.histogram.channels
    );
}

#[tokio::test]
async fn frame_is_not_exportable_and_cannot_replace_a_later_plot() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    assert!(!viewer.can_export());
    deliver(&mut viewer, task).await;
    assert!(viewer.can_export());
    let frame = viewer.update(Message::Sample);
    deliver(&mut viewer, frame).await;
    assert!(!viewer.can_export());
    assert!(viewer.chart.is_some());
    let _ = viewer.update(Message::Mode(Mode::Ppv));
    let frame = viewer.update(Message::Sample);
    let _ = viewer.update(Message::Mode(Mode::Ppt));
    deliver(&mut viewer, frame).await;
    assert!(viewer.can_export());
    assert_eq!(viewer.mode, Mode::Ppt);
}

#[tokio::test]
async fn reload_discards_old_listing_and_pending_results() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    let old = viewer.run.id;
    let list = viewer.update(Message::Reload);
    let _ = viewer.update(Message::Loaded(old, "old.df".into(), Err("stale".into())));
    deliver(&mut viewer, task).await;
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    assert_eq!(viewer.run.total, 0);
    assert!(viewer.run.errors.is_empty());
    assert!(viewer.catalog.selected().is_empty());
}

#[tokio::test]
async fn apply_plots_real_point_and_keeps_applied_settings_across_modes() {
    let mut viewer = selected_point().await;
    let _ = viewer.update(Message::Parameters(parameters::Message::Bins("127".into())));
    let task = viewer.update(Message::Apply);
    let _ = viewer.update(Message::Parameters(parameters::Message::Bins("42".into())));
    deliver(&mut viewer, task).await;
    assert_eq!(viewer.run.points.len(), 1);
    assert_eq!(
        viewer.run.points.values().next().unwrap().histogram.x.len(),
        127
    );
    for mode in [Mode::Ppt, Mode::Ppv, Mode::Histogram] {
        assert_eq!(viewer.update(Message::Mode(mode)).units(), 0);
        assert!(viewer.chart.is_some());
        assert_eq!(viewer.run.applied.histogram.bins, 127);
        let _view = viewer.view();
    }
}
